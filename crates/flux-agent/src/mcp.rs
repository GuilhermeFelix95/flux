//! Cliente MCP mínimo (stdio): é por ele que as ferramentas do Flux chegam ao agente.

use std::{collections::HashMap, path::PathBuf, process::Stdio};

use anyhow::{Context, Result, anyhow};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::{Child, ChildStdin, Command},
    sync::mpsc,
};

/// Como iniciar um servidor MCP.
#[derive(Clone, Debug)]
pub struct Server {
    pub name: String,
    pub command: PathBuf,
    pub args: Vec<String>,
    pub env: HashMap<String, String>,
}

pub(crate) struct Client {
    pub name: String,
    /// Definições no formato da Responses API, fixas durante a sessão.
    /// O que o servidor pede ao modelo, como veio no `initialize`.
    pub instructions: String,
    pub tools: Vec<Value>,
    stdin: ChildStdin,
    lines: mpsc::UnboundedReceiver<String>,
    next: u64,
    /// Imagens do último resultado (capturas de tela), como `data:` URL.
    images: Vec<String>,
    _child: Child,
}

impl Client {
    pub async fn connect(server: &Server) -> Result<Self> {
        let mut child = Command::new(&server.command)
            .args(&server.args)
            .envs(&server.env)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .with_context(|| format!("não foi possível iniciar o MCP {}", server.name))?;
        let stdin = child.stdin.take().context("sem stdin")?;
        let mut stdout = BufReader::new(child.stdout.take().context("sem stdout")?).lines();
        // Uma tarefa lê as linhas: cancelar uma chamada não perde meia resposta.
        let (send, lines) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            while let Ok(Some(line)) = stdout.next_line().await {
                if send.send(line).is_err() {
                    break;
                }
            }
        });
        let mut client = Self {
            name: server.name.clone(),
            tools: Vec::new(),
            instructions: String::new(),
            stdin,
            lines,
            next: 0,
            images: Vec::new(),
            _child: child,
        };
        let hello = client
            .call_method(
                "initialize",
                json!({"protocolVersion": "2025-06-18", "capabilities": {},
                       "clientInfo": {"name": "flux-agent", "version": env!("CARGO_PKG_VERSION")}}),
            )
            .await?;
        client.instructions = hello["instructions"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        client
            .send(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}))
            .await?;
        let listed = client.call_method("tools/list", json!({})).await?;
        client.tools = listed["tools"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|tool| {
                json!({"type": "function", "name": tool["name"], "strict": false,
                       "description": tool["description"], "parameters": tool["inputSchema"]})
            })
            .collect();
        Ok(client)
    }

    /// Roda uma ferramenta; `Err` é o texto que o modelo deve ler.
    pub async fn call(&mut self, tool: &str, args: &Value) -> Result<String, String> {
        let result = self
            .call_method("tools/call", json!({"name": tool, "arguments": args}))
            .await
            .map_err(|error| format!("{error:#}"))?;
        let text: Vec<&str> = result["content"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|part| part["text"].as_str())
            .collect();
        let text = text.join("\n");
        self.images = images(&result);
        if result["isError"] == true {
            Err(text)
        } else {
            Ok(text)
        }
    }

    pub fn take_images(&mut self) -> Vec<String> {
        std::mem::take(&mut self.images)
    }

    async fn send(&mut self, message: &Value) -> Result<()> {
        let mut line = serde_json::to_vec(message)?;
        line.push(b'\n');
        self.stdin.write_all(&line).await?;
        self.stdin.flush().await?;
        Ok(())
    }

    async fn call_method(&mut self, method: &str, params: Value) -> Result<Value> {
        self.next += 1;
        let id = self.next;
        self.send(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}))
            .await?;
        while let Some(line) = self.lines.recv().await {
            let Ok(mut reply) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            // Respostas de chamadas canceladas e notificações são ignoradas.
            if reply["id"] != id {
                continue;
            }
            if let Some(error) = reply["error"]["message"].as_str() {
                return Err(anyhow!("{error}"));
            }
            return Ok(reply["result"].take());
        }
        Err(anyhow!("o servidor MCP {} encerrou", self.name))
    }
}

fn images(result: &Value) -> Vec<String> {
    result["content"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|part| part["type"] == "image")
        .filter_map(|part| {
            let mime = part["mimeType"].as_str().unwrap_or("image/png");
            Some(format!("data:{mime};base64,{}", part["data"].as_str()?))
        })
        .collect()
}
