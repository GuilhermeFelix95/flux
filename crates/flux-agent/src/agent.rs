//! O laço: pedir ao modelo, rodar as ferramentas que ele pedir, repetir até ele responder.

use std::{
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
};

use anyhow::{Result, bail};
use serde_json::{Value, json};

use crate::{
    api::{Api, Delta},
    auth::Auth,
    context, tools,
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
}

impl Options {
    pub fn new(model: impl Into<String>, root: impl Into<PathBuf>) -> Self {
        Self {
            model: model.into(),
            effort: None,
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

pub struct Agent {
    api: Api,
    pub options: Options,
    instructions: String,
    cache_key: String,
    history: Vec<Value>,
    seen: tools::Seen,
    used: u64,
    total: Usage,
}

fn cache_key() -> String {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    format!(
        "flux-{}-{}-{}",
        crate::auth::now(),
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    )
}

/// Instruções fixas da sessão: não mudam, então o servidor as cobra como cache.
fn instructions(root: &std::path::Path) -> String {
    let mut text = format!("{SYSTEM}\nProject directory: {}", root.display());
    for name in ["AGENTS.md", "CLAUDE.md"] {
        if let Ok(guide) = std::fs::read_to_string(root.join(name)) {
            let cut = guide.floor_char_boundary(PROJECT_GUIDE_CHARS);
            text.push_str(&format!("\n\n<{name}>\n{}\n</{name}>", &guide[..cut]));
            break;
        }
    }
    text
}

impl Agent {
    pub fn new(auth: Auth, options: Options) -> Result<Self> {
        Ok(Self::with_api(Api::new(auth)?, options))
    }

    pub fn with_api(api: Api, options: Options) -> Self {
        Self {
            api,
            instructions: instructions(&options.root),
            options,
            cache_key: cache_key(),
            history: Vec::new(),
            seen: tools::Seen::default(),
            used: 0,
            total: Usage::default(),
        }
    }

    pub fn usage(&self) -> Usage {
        self.total
    }

    pub fn api(&mut self) -> &mut Api {
        &mut self.api
    }

    fn request(&self) -> Value {
        let mut body = json!({
            "model": self.options.model,
            "instructions": self.instructions,
            "input": self.history,
            "tools": tools::definitions(),
            "parallel_tool_calls": true,
            "store": false,
            "stream": true,
            "include": ["reasoning.encrypted_content"],
            "prompt_cache_key": self.cache_key,
        });
        if let Some(effort) = &self.options.effort {
            body["reasoning"] = json!({"effort": effort, "summary": "auto"});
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
        self.history
            .push(json!({"role": "user", "content": prompt}));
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
            if calls.is_empty() {
                return Ok(if reply.incomplete {
                    Outcome::Truncated
                } else {
                    Outcome::Done
                });
            }
            for (id, call) in calls {
                self.run_tool(&id, &call, approver, on_event).await;
            }
        }
        on_event(Event::Notice("limite de passos atingido"));
        Ok(Outcome::Truncated)
    }

    async fn run_tool(
        &mut self,
        id: &str,
        call: &tools::Call,
        approver: &impl Approver,
        on_event: &mut (dyn FnMut(Event) + Send),
    ) {
        let title = call.title();
        let kind = match call.kind() {
            tools::Kind::Read => "read",
            tools::Kind::Edit => "edit",
            tools::Kind::Execute => "execute",
        };
        on_event(Event::ToolStarted {
            id,
            title: &title,
            kind,
        });
        let allowed =
            !call.needs_permission(&self.options.root) || approver.approve(id, &title, kind).await;
        let result = if allowed {
            tools::run(&self.options.root, call, &mut self.seen).await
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
        let removed = context::prune(&mut self.history) as u64 / 4;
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
        self.used = context::estimate(&self.history);
        on_event(Event::Notice("contexto resumido para economizar tokens"));
        Ok(())
    }
}
