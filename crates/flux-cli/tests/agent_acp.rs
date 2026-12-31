//! `flux agent acp` falado como o daemon fala: JSON-RPC por linha, com uma OpenAI de mentira.

use std::{
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
    thread,
};

use serde_json::{Value, json};

fn openai() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    thread::spawn(move || {
        let call = json!({"type": "function_call", "namespace": "code", "call_id": "c1",
            "name": "write", "arguments": r#"{"path":"novo.txt","content":"feito"}"#});
        let text = json!({"type": "message", "role": "assistant",
            "content": [{"type": "output_text", "text": "pronto"}]});
        let mut turns = [call, text].into_iter();
        for socket in listener.incoming() {
            let mut socket = socket.unwrap();
            let mut reader = BufReader::new(socket.try_clone().unwrap());
            let (mut first, mut length) = (String::new(), 0);
            reader.read_line(&mut first).unwrap();
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line == "\r\n" {
                    break;
                }
                if let Some(value) = line.to_lowercase().strip_prefix("content-length:") {
                    length = value.trim().parse().unwrap();
                }
            }
            reader.read_exact(&mut vec![0; length]).unwrap();
            let body = if first.starts_with("GET /v1/models") {
                json!({"data": [{"id": "gpt-6-teste"}]}).to_string()
            } else {
                let item = turns.next().unwrap();
                let mut events = String::new();
                if item["type"] == "message" {
                    let delta = json!({"type": "response.output_text.delta", "delta": "pronto"});
                    events.push_str(&format!("data: {delta}\n\n"));
                }
                let done = json!({"type": "response.output_item.done", "item": item});
                let end = json!({"type": "response.completed", "response": {"usage":
                    {"input_tokens": 100, "output_tokens": 10}}});
                events + &format!("data: {done}\n\ndata: {end}\n\n")
            };
            let reply = format!(
                "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            );
            socket.write_all(reply.as_bytes()).unwrap();
        }
    });
    url
}

struct Acp {
    child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
    seen: Vec<Value>,
}

impl Drop for Acp {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Acp {
    fn start(home: &std::path::Path, url: &str) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_flux"))
            .args(["agent", "acp"])
            .env("FLUX_AGENT_HOME", home)
            .env("FLUX_AGENT_BASE_URL", url)
            .env_remove("FLUX_AGENT_MODEL")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        Self {
            input: child.stdin.take().unwrap(),
            output: BufReader::new(child.stdout.take().unwrap()),
            child,
            seen: Vec::new(),
        }
    }

    fn send(&mut self, message: Value) {
        writeln!(self.input, "{message}").unwrap();
    }

    /// Pede e devolve a resposta, concedendo as permissões que chegarem no caminho.
    fn call(&mut self, id: u64, method: &str, params: Value) -> Value {
        self.send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        loop {
            let mut line = String::new();
            assert!(
                self.output.read_line(&mut line).unwrap() > 0,
                "o agente saiu"
            );
            let message: Value = serde_json::from_str(&line).unwrap();
            if message["method"] == "session/request_permission" {
                self.send(json!({"jsonrpc": "2.0", "id": message["id"], "result":
                    {"outcome": {"outcome": "selected", "optionId": "allow"}}}));
            }
            if message["id"] == id && message.get("method").is_none() {
                assert!(message.get("error").is_none(), "{message}");
                return message["result"].clone();
            }
            self.seen.push(message);
        }
    }

    fn session(&mut self, cwd: &std::path::Path) -> Value {
        self.call(1, "initialize", json!({"protocolVersion": 1}));
        self.call(2, "session/new", json!({"cwd": cwd, "mcpServers": []}))
    }

    fn said(&self) -> String {
        self.seen
            .iter()
            .filter(|m| m["params"]["update"]["sessionUpdate"] == "agent_message_chunk")
            .filter_map(|m| m["params"]["update"]["content"]["text"].as_str())
            .collect()
    }
}

#[test]
fn a_turn_asks_permission_writes_the_file_and_reports_usage() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("auth.json"),
        r#"{"type":"api_key","key":"teste"}"#,
    )
    .unwrap();
    let mut acp = Acp::start(dir.path(), &openai());
    let session = acp.session(dir.path());
    // Sem modelo padrão: antes da escolha, o agente só pede para escolher.
    assert_eq!(session["configOptions"][0]["currentValue"], "");
    let id = session["sessionId"].clone();
    let early = json!({"sessionId": id, "prompt": [{"type": "text", "text": "crie"}]});
    acp.call(3, "session/prompt", early);
    assert!(!acp.said().is_empty() && !dir.path().join("novo.txt").exists());
    acp.seen.clear();
    acp.call(
        4,
        "session/set_config_option",
        json!({"sessionId": id, "configId": "model", "value": "gpt-6-teste"}),
    );
    let prompt = json!({"sessionId": id, "prompt": [{"type": "text", "text": "crie"}]});
    assert_eq!(
        acp.call(5, "session/prompt", prompt)["stopReason"],
        "end_turn"
    );
    assert_eq!(
        std::fs::read_to_string(dir.path().join("novo.txt")).unwrap(),
        "feito"
    );
    assert_eq!(acp.said(), "pronto");
    let has = |kind: &str| {
        acp.seen
            .iter()
            .any(|m| m["params"]["update"]["sessionUpdate"] == kind)
    };
    assert!(has("tool_call") && has("tool_call_update") && has("usage_update"));
    assert!(
        acp.seen
            .iter()
            .any(|m| m["method"] == "session/request_permission")
    );
}

#[test]
fn without_an_account_it_says_how_to_connect() {
    let dir = tempfile::tempdir().unwrap();
    let mut acp = Acp::start(dir.path(), "http://127.0.0.1:9/v1");
    let id = acp.session(dir.path())["sessionId"].clone();
    let prompt = json!({"sessionId": id, "prompt": [{"type": "text", "text": "oi"}]});
    assert_eq!(
        acp.call(3, "session/prompt", prompt)["stopReason"],
        "end_turn"
    );
    assert!(acp.said().contains("agent login"), "{}", acp.said());
}
