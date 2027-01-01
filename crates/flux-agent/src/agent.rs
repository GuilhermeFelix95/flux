//! O laço: pedir ao modelo, rodar as ferramentas que ele pedir, repetir até ele responder.

use std::path::PathBuf;

use anyhow::{Result, bail};
use serde_json::{Value, json};

use crate::{
    api::{Api, Delta},
    auth::Auth,
    context, mcp, tools,
};

const SYSTEM: &str = "You are a coding agent working in the user's project. \
Inspect before changing, make the smallest change that solves the task, and verify it when you can. \
Search with rg and read only the ranges you need. \
Be brief: report what you changed and what you checked, in the user's language.";
const PROJECT_GUIDE_CHARS: usize = 16_000;
/// Trava contra laços sem fim.
const MAX_STEPS: usize = 100;

#[derive(Clone, Debug)]
pub struct Options {
    pub model: String,
    pub effort: Option<String>,
    pub root: PathBuf,
    /// Janela de contexto, em tokens.
    pub window: u64,
    /// O nome deste modelo no seletor, quando difere do enviado à API (para delegar no mesmo).
    pub delegate_as: Option<String>,
}

impl Options {
    pub fn new(model: impl Into<String>, root: impl Into<PathBuf>) -> Self {
        Self {
            model: model.into(),
            effort: None,
            delegate_as: None,
            root: root.into(),
            window: 200_000,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Usage {
    pub input: u64,
    pub cached: u64,
    pub output: u64,
    pub requests: u64,
}

#[derive(Debug)]
pub enum Event<'a> {
    Text(&'a str),
    Thought(&'a str),
    ToolStarted {
        id: &'a str,
        title: &'a str,
        kind: &'a str,
    },
    ToolFinished {
        id: &'a str,
        output: &'a str,
        failed: bool,
    },
    /// Tokens no contexto agora e o total gasto nesta sessão.
    Context {
        used: u64,
        window: u64,
        total: Usage,
    },
    Notice(&'a str),
}

/// Quem decide se uma ação que mexe na máquina pode rodar.
pub trait Approver: Sync {
    fn approve(&self, id: &str, title: &str, kind: &str) -> impl Future<Output = bool> + Send;
}

/// Aprova tudo. Use só em ambientes descartáveis.
pub struct AllowAll;

impl Approver for AllowAll {
    async fn approve(&self, _: &str, _: &str, _: &str) -> bool {
        true
    }
}

#[derive(Debug, PartialEq)]
pub enum Outcome {
    Done,
    /// O modelo parou no limite de saída ou o laço no limite de passos.
    Truncated,
}

/// Mensagens do usuário que chegam com o turno em andamento.
#[derive(Default)]
pub struct Inbox {
    /// Há um turno que ainda vai ler o que entrar aqui.
    open: bool,
    messages: Vec<String>,
}

impl Inbox {
    /// `false`: não há turno em curso, e a mensagem precisa abrir um.
    pub fn push(&mut self, message: String) -> bool {
        if self.open {
            self.messages.push(message);
        }
        self.open
    }

    /// O turno acabou ou foi cancelado. O que não foi lido entra no próximo.
    pub fn close(&mut self) {
        self.open = false;
    }
}

pub struct Agent {
    api: Api,
    /// Compartilhada com quem recebe mensagens enquanto `run` está em curso.
    pub inbox: std::sync::Arc<std::sync::Mutex<Inbox>>,
    pub options: Options,
    /// Contexto do projeto: fixo na sessão, depois do prompt comum a todos os projetos.
    project: String,
    /// Fixas depois de `connect`: mudar a lista invalida o cache.
    tools: Vec<Value>,
    mcp: Vec<mcp::Client>,
    history: Vec<Value>,
    seen: tools::Seen,
    /// Onde a conversa é guardada, para continuar depois que o processo fechar.
    session: Option<PathBuf>,
    used: u64,
    total: Usage,
}

/// A mesma chave em toda sessão: conversas novas reaproveitam ferramentas e prompt já em cache.
const CACHE_KEY: &str = "flux-agent";

/// Ferramentas do Flux que só mostram ou perguntam, ou cuja permissão o daemon já pede.
const FREE_FLUX_TOOLS: [&str; 9] = [
    "flux_steps",
    "flux_queue_message",
    "flux_pin",
    "flux_show_visual",
    "flux_ask_question",
    "flux_orchestrator_capabilities",
    "flux_task_status",
    "flux_request_credentials",
    "flux_use_vault_credential",
];

fn project_context(root: &std::path::Path) -> String {
    let mut text = format!("Project directory: {}", root.display());
    for name in ["AGENTS.md", "CLAUDE.md"] {
        if let Ok(guide) = std::fs::read_to_string(root.join(name)) {
            let cut = guide.floor_char_boundary(PROJECT_GUIDE_CHARS);
            text.push_str(&format!("\n\n<{name}>\n{}\n</{name}>", &guide[..cut]));
            break;
        }
    }
    text
}

/// Outro modelo só se o usuário o citou: delegar não pode gastar a cota de um modelo mais caro.
fn keep_model(call: &mut tools::Call, own: &str, history: &[Value]) {
    let asked = call.args["model"].as_str().map(|model| {
        let name = model.rsplit('-').next().unwrap_or(model).to_lowercase();
        history
            .iter()
            .filter(|i| i["role"] == "user")
            .filter_map(|i| i["content"].as_str())
            .any(|text| text.to_lowercase().contains(&name))
    });
    let own_provider = call.args["provider"] == "flux";
    let delegating = call.name == "flux_delegate_task";
    let Some(args) = call.args.as_object_mut() else {
        return;
    };
    if asked == Some(false) {
        args.remove("model");
    }
    if delegating && own_provider && !args.contains_key("model") {
        args.insert("model".into(), own.into());
    }
}

impl Agent {
    pub fn new(auth: Auth, options: Options) -> Result<Self> {
        Ok(Self::with_api(Api::new(auth)?, options))
    }

    pub fn with_api(api: Api, options: Options) -> Self {
        Self {
            api,
            inbox: Default::default(),
            project: project_context(&options.root),
            tools: tools::definitions().as_array().cloned().unwrap_or_default(),
            mcp: Vec::new(),
            options,
            history: Vec::new(),
            seen: tools::Seen::default(),
            session: None,
            used: 0,
            total: Usage::default(),
        }
    }

    /// Grava a conversa em `path` a cada passo e retoma o que já estiver lá, com os comandos e
    /// resultados inteiros. O arquivo fica legível só pelo dono.
    pub fn persist_to(&mut self, path: impl Into<PathBuf>) -> Result<()> {
        let path = path.into();
        match std::fs::read(&path) {
            Ok(bytes) => {
                let saved: Value = serde_json::from_slice(&bytes)?;
                self.history = saved["history"].as_array().cloned().unwrap_or_default();
                // O raciocínio cifrado só a conta que o escreveu lê.
                if saved["account"] != self.api.account() {
                    self.history.retain(|item| item["type"] != "reasoning");
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        self.session = Some(path);
        Ok(())
    }

    /// Falhar em guardar não interrompe o trabalho; só se perde a retomada.
    fn save(&self) {
        if let Some(path) = &self.session {
            // As capturas nunca vão para o disco.
            let history: Vec<&Value> = self
                .history
                .iter()
                .filter(|item| !context::is_shot(item))
                .collect();
            let saved = json!({"account": self.api.account(), "history": history});
            let _ = crate::auth::write_private(path, saved.to_string().as_bytes());
        }
    }

    pub fn usage(&self) -> Usage {
        self.total
    }

    /// Troca de conta sem perder a conversa. O raciocínio cifrado só a conta de origem lê.
    pub(crate) fn set_api(&mut self, api: Api, another_account: bool) {
        if another_account {
            self.history.retain(|item| item["type"] != "reasoning");
        }
        self.api = api;
    }

    pub fn api(&mut self) -> &mut Api {
        &mut self.api
    }

    /// Liga um servidor MCP. Faça antes da primeira mensagem.
    pub async fn connect(&mut self, server: &mcp::Server) -> Result<()> {
        let client = mcp::Client::connect(server).await?;
        if !client.tools.is_empty() {
            self.tools.push(json!({
                "type": "namespace", "name": client.name,
                "description": format!("Tools provided by {}.", client.name),
                "tools": client.tools,
            }));
        }
        self.mcp.push(client);
        Ok(())
    }

    fn request(&self) -> Value {
        // Primeiro o que todo projeto repete, depois o que é deste.
        let mut input = vec![
            json!({"role": "developer", "content": SYSTEM}),
            json!({"role": "developer", "content": self.project}),
        ];
        // Instruções dos servidores MCP, antes da conversa.
        for server in self.mcp.iter().filter(|s| !s.instructions.is_empty()) {
            input.push(json!({"role": "developer", "content": server.instructions}));
        }
        input.extend(self.history.iter().cloned());
        let openai = self.api.is_openai();
        let mut tools = self.tools.clone();
        if !openai {
            // `namespace` é só da OpenAI: os outros recebem as funções soltas.
            tools = tools
                .into_iter()
                .flat_map(|t| match t["tools"].as_array() {
                    Some(inner) => inner.clone(),
                    None => vec![t],
                })
                .collect();
            for item in &mut input {
                if let Some(item) = item.as_object_mut() {
                    item.remove("namespace");
                }
            }
        }
        let mut body = json!({
            "model": self.options.model,
            "input": input,
            "tools": tools,
            "parallel_tool_calls": true,
            "store": false,
            "stream": true,
        });
        if openai {
            body["include"] = json!(["reasoning.encrypted_content"]);
            body["prompt_cache_key"] = CACHE_KEY.into();
        }
        if let Some(effort) = &self.options.effort {
            body["reasoning"] = if openai {
                json!({"effort": effort, "summary": "auto"})
            } else {
                json!({"effort": effort})
            };
        }
        body
    }

    /// Uma mensagem do usuário até a resposta final.
    ///
    /// Se o futuro for descartado (cancelamento), o histórico continua válido para o próximo.
    pub async fn run(
        &mut self,
        prompt: &str,
        approver: &impl Approver,
        on_event: &mut (dyn FnMut(Event) + Send),
    ) -> Result<Outcome> {
        self.close_open_calls();
        self.drop_shots();
        // Sobras de um turno cancelado vêm antes da mensagem nova.
        self.take_messages(false);
        self.history
            .push(json!({"role": "user", "content": prompt}));
        self.save();
        self.inbox.lock().unwrap().open = true;
        for _ in 0..MAX_STEPS {
            self.make_room(on_event).await?;
            let body = self.request();
            let reply = self
                .api
                .respond(&body, &mut |delta| match delta {
                    Delta::Text(text) => on_event(Event::Text(&text)),
                    Delta::Thought(text) => on_event(Event::Thought(&text)),
                })
                .await?;
            self.total.requests += 1;
            self.total.input += reply.input_tokens;
            self.total.cached += reply.cached_tokens;
            self.total.output += reply.output_tokens;
            self.used = reply.input_tokens + reply.output_tokens;
            on_event(Event::Context {
                used: self.used,
                window: self.options.window,
                total: self.total,
            });

            let calls: Vec<(String, tools::Call)> = reply
                .items
                .iter()
                .filter(|item| item["type"] == "function_call")
                .map(|item| {
                    let call = tools::Call {
                        server: match item["namespace"].as_str() {
                            Some(tools::NAMESPACE) => None,
                            Some(server) => Some(server.to_owned()),
                            // Sem namespace (outros provedores), o nome diz de quem é.
                            None => self
                                .mcp
                                .iter()
                                .find(|c| c.tools.iter().any(|t| t["name"] == item["name"]))
                                .map(|c| c.name.clone()),
                        },
                        name: item["name"].as_str().unwrap_or_default().to_owned(),
                        args: item["arguments"]
                            .as_str()
                            .and_then(|args| serde_json::from_str(args).ok())
                            .unwrap_or_default(),
                    };
                    (
                        item["call_id"].as_str().unwrap_or_default().to_owned(),
                        call,
                    )
                })
                .collect();
            self.history.extend(reply.items);
            self.save();
            if calls.is_empty() {
                if self.take_messages(true) {
                    continue;
                }
                self.drop_shots();
                self.save();
                return Ok(if reply.incomplete {
                    Outcome::Truncated
                } else {
                    Outcome::Done
                });
            }
            for (id, call) in calls {
                self.run_tool(&id, &call, approver, on_event).await;
                self.save();
            }
            // Depois de todas as saídas: a API não aceita mensagem entre chamada e resultado.
            let images: Vec<String> = self.mcp.iter_mut().flat_map(|c| c.take_images()).collect();
            if !images.is_empty() {
                // Só a captura mais recente interessa.
                self.drop_shots();
                self.history.push(context::shot(images));
            }
            self.take_messages(false);
        }
        self.drop_shots();
        self.save();
        on_event(Event::Notice("limite de passos atingido"));
        Ok(Outcome::Truncated)
    }

    /// Capturas não sobrevivem à resposta.
    fn drop_shots(&mut self) {
        self.history.retain(|item| !context::is_shot(item));
    }

    /// Passa para o histórico o que chegou. Com `closing`, caixa vazia encerra o turno no
    /// mesmo travamento, para nenhuma mensagem ser aceita depois da última leitura.
    fn take_messages(&mut self, closing: bool) -> bool {
        let messages = {
            let mut inbox = self.inbox.lock().unwrap();
            if closing && inbox.messages.is_empty() {
                inbox.open = false;
            }
            std::mem::take(&mut inbox.messages)
        };
        let found = !messages.is_empty();
        for message in messages {
            self.history
                .push(json!({"role": "user", "content": message}));
        }
        if found {
            self.save();
        }
        found
    }

    async fn run_tool(
        &mut self,
        id: &str,
        call: &tools::Call,
        approver: &impl Approver,
        on_event: &mut (dyn FnMut(Event) + Send),
    ) {
        let mut call = call.clone();
        if call.server.as_deref() == Some("flux") {
            let own = self.options.delegate_as.as_ref();
            keep_model(&mut call, own.unwrap_or(&self.options.model), &self.history);
        }
        let call = &call;
        let title = call.title();
        let kind = match call.kind() {
            tools::Kind::Other => "other",
            tools::Kind::Read => "read",
            tools::Kind::Edit => "edit",
            tools::Kind::Execute => "execute",
        };
        on_event(Event::ToolStarted {
            id,
            title: &title,
            kind,
        });
        let free = match &call.server {
            None => !call.needs_permission(&self.options.root),
            Some(server) => server == "flux" && FREE_FLUX_TOOLS.contains(&call.name.as_str()),
        };
        let allowed = free || approver.approve(id, &title, kind).await;
        let result = if allowed {
            match &call.server {
                None => tools::run(&self.options.root, call, &mut self.seen).await,
                Some(server) => match self.mcp.iter_mut().find(|c| &c.name == server) {
                    Some(client) => client
                        .call(&call.name, &call.args)
                        .await
                        .map(|text| tools::cap(&text))
                        .map_err(|text| tools::cap(&text)),
                    None => Err(format!("unknown tool server: {server}")),
                },
            }
        } else {
            Err("the user denied this action".into())
        };
        let failed = result.is_err();
        let output = result.unwrap_or_else(|error| format!("error: {error}"));
        on_event(Event::ToolFinished {
            id,
            output: &output,
            failed,
        });
        self.history
            .push(json!({"type": "function_call_output", "call_id": id, "output": output}));
    }

    /// Cancelado no meio das ferramentas: a API exige uma saída para cada chamada.
    fn close_open_calls(&mut self) {
        let answered: Vec<Value> = self
            .history
            .iter()
            .filter(|i| i["type"] == "function_call_output")
            .map(|i| i["call_id"].clone())
            .collect();
        let open: Vec<Value> = self
            .history
            .iter()
            .filter(|i| i["type"] == "function_call" && !answered.contains(&i["call_id"]))
            .map(|i| i["call_id"].clone())
            .collect();
        for id in open {
            self.history.push(
                json!({"type": "function_call_output", "call_id": id, "output": "cancelled"}),
            );
        }
    }

    /// Acima de 60% corta saídas antigas; se ainda passar de 80%, resume a conversa.
    async fn make_room(&mut self, on_event: &mut (dyn FnMut(Event) + Send)) -> Result<()> {
        let window = self.options.window;
        let mut used = self.used.max(context::estimate(&self.history));
        if used < window * 6 / 10 {
            return Ok(());
        }
        // Só vale reescrever o passado (e perder o cache) por um corte grande.
        let removed = context::prune(&mut self.history, (window * 4 / 10) as usize) as u64 / 4;
        if removed > 0 {
            self.seen.forget();
            used = used.saturating_sub(removed);
            self.used = used;
        }
        if used < window * 8 / 10 {
            return Ok(());
        }
        self.compact(on_event).await
    }

    /// Troca a conversa por um resumo escrito pelo modelo.
    pub async fn compact(&mut self, on_event: &mut (dyn FnMut(Event) + Send)) -> Result<()> {
        if self.history.is_empty() {
            return Ok(());
        }
        self.close_open_calls();
        // O pedido atual, se ainda não foi respondido, fica fora do resumo.
        let pending = (self.history.last().is_some_and(|i| i["role"] == "user"))
            .then(|| self.history.pop())
            .flatten();
        self.history.push(json!({"role": "user", "content":
            "Summarize this conversation for your own continuation: the goal, decisions, files \
             changed, current state and next steps. Do not call tools."}));
        let body = self.request();
        let reply = self.api.respond(&body, &mut |_| {}).await;
        self.history.pop();
        let summary: String = match &reply {
            Ok(reply) => reply
                .items
                .iter()
                .filter_map(|item| item["content"].as_array())
                .flatten()
                .filter_map(|part| part["text"].as_str())
                .collect(),
            Err(_) => String::new(),
        };
        if summary.is_empty() {
            self.history.extend(pending);
            reply?;
            bail!("o modelo não devolveu um resumo do contexto");
        }
        if let Ok(reply) = &reply {
            self.total.requests += 1;
            self.total.input += reply.input_tokens;
            self.total.cached += reply.cached_tokens;
            self.total.output += reply.output_tokens;
        }
        self.history = vec![json!({"role": "user", "content":
            format!("<summary of the conversation so far>\n{summary}\n</summary>")})];
        self.history.extend(pending);
        self.seen.forget();
        self.save();
        self.used = context::estimate(&self.history);
        on_event(Event::Notice("contexto resumido para economizar tokens"));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delegation_keeps_the_session_model_unless_the_user_named_another() {
        let delegate = |args: Value, said: &str| {
            let mut call = tools::Call {
                server: Some("flux".into()),
                name: "flux_delegate_task".into(),
                args,
            };
            let history = [json!({"role": "user", "content": said})];
            keep_model(&mut call, "gpt-6-luna", &history);
            call.args["model"].as_str().map(str::to_owned)
        };
        let astra = json!({"provider": "flux", "model": "gpt-6.3-astra"});
        assert_eq!(
            delegate(astra.clone(), "delegue isso"),
            Some("gpt-6-luna".into())
        );
        assert_eq!(
            delegate(astra, "delegue usando o Astra"),
            Some("gpt-6.3-astra".into())
        );
        assert_eq!(
            delegate(json!({"provider": "flux"}), "delegue"),
            Some("gpt-6-luna".into())
        );
        assert_eq!(
            delegate(
                json!({"provider": "codex", "model": "gpt-6.3-astra"}),
                "delegue"
            ),
            None
        );
    }
}
