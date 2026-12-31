//! Cliente mínimo da Responses API: streaming, sem estado no servidor (`store: false`).

use std::time::Duration;

use anyhow::{Context, Result, bail};
use futures_util::StreamExt;
use serde_json::{Value, json};

use crate::{auth::Auth, oauth};

/// Falha que o usuário precisa entender; `quota` leva o Flux a trocar de conta.
#[derive(Debug)]
pub struct ApiError {
    pub message: String,
    pub quota: bool,
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ApiError {}

fn failure(code: &str, message: &str, status: u16) -> ApiError {
    let quota = status == 429
        || code == "insufficient_quota"
        || code == "subscription_sharing_usage_limit_exceeded";
    let detail = if message.is_empty() { code } else { message };
    ApiError {
        message: match status {
            401 => format!(
                "o provedor recusou a credencial (401 {detail}). Conecte de novo nas Configurações."
            ),
            _ => format!("o provedor recusou o pedido: {detail}"),
        },
        quota,
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Model {
    pub id: String,
    pub name: String,
    /// Janela de contexto, quando o provedor informa.
    pub window: Option<u64>,
    /// Níveis de esforço aceitos; vazio quando o provedor não informa.
    pub efforts: Vec<String>,
}

impl Model {
    /// O esforço pedido, ou o aceito mais próximo para cima (senão o maior que houver).
    pub(crate) fn fit_effort(&self, wanted: &str) -> String {
        const ORDER: [&str; 7] = ["none", "minimal", "low", "medium", "high", "xhigh", "max"];
        let from = ORDER.iter().position(|e| *e == wanted).unwrap_or(0);
        let has = |e: &&str| self.efforts.iter().any(|known| known == e);
        ORDER[from..]
            .iter()
            .copied()
            .find(has)
            .or_else(|| ORDER[..from].iter().rev().copied().find(has))
            .unwrap_or(wanted)
            .to_owned()
    }
}

/// Os modelos de todas as contas, como `conta:modelo` e com o nome da conta à vista. Uma conta
/// fora do ar não esconde as outras.
pub(crate) async fn account_models(home: &std::path::Path) -> Vec<Model> {
    // Todas ao mesmo tempo: a sonda do Flux não espera a soma delas.
    let mut listing = tokio::task::JoinSet::new();
    for (index, (auth, path)) in crate::auth::connections(home).into_iter().enumerate() {
        listing.spawn(async move {
            let (id, label) = (auth.id().to_owned(), auth.label());
            let mut api = Api::new(auth).ok()?.persist_to(path);
            let listed = tokio::time::timeout(Duration::from_secs(10), api.models()).await;
            let models = listed.ok()?.ok()?.into_iter().map(|model| Model {
                id: format!("{id}:{}", model.id),
                name: format!("{} · {label}", model.name),
                ..model
            });
            Some((index, models.collect::<Vec<_>>()))
        });
    }
    let mut accounts: Vec<_> = listing.join_all().await.into_iter().flatten().collect();
    accounts.sort_by_key(|(index, _)| *index);
    accounts
        .into_iter()
        .flat_map(|(_, models)| models)
        .collect()
}

/// A conta e o modelo de uma escolha `conta:modelo`. Sem a conta no nome, vale a primeira.
pub(crate) fn connect_to(home: &std::path::Path, choice: &str) -> Result<Option<(Api, String)>> {
    let mut accounts = crate::auth::connections(home);
    let named = choice.split_once(':').and_then(|(id, model)| {
        let index = accounts.iter().position(|(auth, _)| auth.id() == id)?;
        Some((index, model))
    });
    let (index, model) = named.unwrap_or((0, choice));
    if accounts.is_empty() {
        return Ok(None);
    }
    let (auth, path) = accounts.swap_remove(index);
    Ok(Some((Api::new(auth)?.persist_to(path), model.to_owned())))
}

pub(crate) enum Delta {
    Text(String),
    Thought(String),
}

pub(crate) struct Reply {
    /// Itens da resposta, na ordem, prontos para voltar em `input`.
    pub items: Vec<Value>,
    pub input_tokens: u64,
    pub cached_tokens: u64,
    pub output_tokens: u64,
    pub incomplete: bool,
}

/// Um UUID estável derivado de `key`, sem revelar o que ela é.
fn session_id(key: &str) -> String {
    let digest = ring::digest::digest(&ring::digest::SHA256, key.as_bytes());
    let hex: String = digest.as_ref()[..16]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    format!(
        "{}-{}-{}-{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..]
    )
}

pub struct Api {
    http: reqwest::Client,
    base: String,
    auth: Auth,
    /// Onde regravar a credencial renovada.
    store: Option<std::path::PathBuf>,
    /// Vai no cabeçalho `session-id`: sem ele o plano do ChatGPT quase nunca reaproveita o cache.
    session: String,
}

impl Api {
    pub fn new(auth: Auth) -> Result<Self> {
        let base = std::env::var("FLUX_AGENT_BASE_URL")
            .ok()
            .filter(|url| trusted_base(url))
            .unwrap_or_else(|| auth.base());
        Self::with_base(auth, base)
    }

    pub fn with_base(auth: Auth, base: impl Into<String>) -> Result<Self> {
        let http = reqwest::Client::builder()
            .user_agent(concat!("flux-agent/", env!("CARGO_PKG_VERSION")))
            .connect_timeout(Duration::from_secs(15))
            // Tempo máximo sem nenhum byte, não da resposta inteira.
            .read_timeout(Duration::from_secs(300))
            .build()?;
        Ok(Self {
            http,
            base: base.into(),
            auth,
            store: None,
            session: session_id("flux-agent"),
        })
    }

    pub fn persist_to(mut self, path: std::path::PathBuf) -> Self {
        self.store = Some(path);
        self
    }

    async fn renew(&mut self) -> Result<()> {
        if !self.auth.expired() {
            return Ok(());
        }
        let _lock = match &self.store {
            Some(path) => Some(oauth::lock(path)?),
            None => None,
        };
        // Outro processo pode ter renovado enquanto este esperava.
        if let Some(saved) = self.store.as_deref().map(Auth::load).transpose()?.flatten() {
            self.auth = saved;
        }
        if self.auth.expired() {
            self.auth = oauth::refresh(&self.http, &self.auth).await?;
            if let Some(path) = &self.store {
                self.auth.save(path)?;
            }
        }
        Ok(())
    }

    pub(crate) fn account(&self) -> &str {
        self.auth.id()
    }

    /// A própria OpenAI (chave ou ChatGPT); os outros provedores recebem um pedido mais simples.
    pub(crate) fn is_openai(&self) -> bool {
        self.auth.provider() == "openai"
    }

    /// Recusa uma chave errada antes de gravar, mesmo onde a lista de modelos é pública.
    pub(crate) async fn check_key(&mut self) -> Result<()> {
        let test_server = std::env::var_os("FLUX_AGENT_BASE_URL").is_some();
        let Some(provider) = self.auth.known().filter(|_| !test_server) else {
            return self.models().await.map(drop);
        };
        let response = self
            .http
            .get(provider.check)
            .bearer_auth(self.auth.bearer())
            .send()
            .await
            .with_context(|| format!("sem conexão com {}", provider.name))?;
        let status = response.status().as_u16();
        // O OpenCode responde 403 a uma chave boa sem permissão de listar modelos.
        let accepted = status == 200 || (status == 403 && provider.id.starts_with("opencode"));
        anyhow::ensure!(accepted, "{} recusou a chave ({status})", provider.name);
        Ok(())
    }

    /// Modelos que a conta pode usar.
    pub async fn models(&mut self) -> Result<Vec<Model>> {
        self.renew().await?;
        let response = self
            .http
            .get(format!("{}/models", self.base))
            .bearer_auth(self.auth.bearer())
            .send()
            .await
            .context("sem conexão com o provedor")?;
        let status = response.status().as_u16();
        let body: Value = response.json().await.unwrap_or_default();
        if status != 200 {
            let error = &body["error"];
            bail!(failure(
                error["code"].as_str().unwrap_or_default(),
                error["message"].as_str().unwrap_or_default(),
                status
            ));
        }
        Ok(parse_models(&body, self.auth.provider()))
    }

    pub(crate) async fn respond(
        &mut self,
        body: &Value,
        on_delta: &mut (dyn FnMut(Delta) + Send),
    ) -> Result<Reply> {
        self.renew().await?;
        let mut attempt = 0;
        let response = loop {
            let mut post = self
                .http
                .post(format!("{}/responses", self.base))
                .header("session-id", &self.session);
            if self.auth.provider().starts_with("opencode") {
                // O OpenCode Go exige, para rotear a conversa e reaproveitar o cache.
                post = post.header("x-opencode-session", &self.session);
            }
            let sent = post.bearer_auth(self.auth.bearer()).json(body).send().await;
            attempt += 1;
            let retry = match &sent {
                Ok(response) => matches!(response.status().as_u16(), 500 | 502 | 503 | 504),
                // Só repete o que certamente não chegou ao servidor.
                Err(error) => error.is_connect(),
            };
            if retry && attempt < 3 {
                tokio::time::sleep(Duration::from_millis(500 << attempt)).await;
                continue;
            }
            break sent.context("sem conexão com o provedor")?;
        };
        let status = response.status().as_u16();
        if status != 200 {
            let body: Value = response.json().await.unwrap_or_default();
            let error = &body["error"];
            bail!(failure(
                error["code"].as_str().unwrap_or_default(),
                error["message"]
                    .as_str()
                    .or_else(|| body["detail"].as_str())
                    .unwrap_or_default(),
                status
            ));
        }
        let mut stream = response.bytes_stream();
        let mut events = Events::default();
        let mut reply = Reply {
            items: Vec::new(),
            input_tokens: 0,
            cached_tokens: 0,
            output_tokens: 0,
            incomplete: false,
        };
        while let Some(chunk) = stream.next().await {
            for event in events.push(&chunk.context("a conexão caiu durante a resposta")?) {
                if apply(&event, &mut reply, on_delta)? {
                    return Ok(reply);
                }
            }
        }
        bail!("a resposta da OpenAI terminou pela metade");
    }
}

/// A credencial só sai para a OpenAI ou para a própria máquina (testes).
fn trusted_base(url: &str) -> bool {
    url::Url::parse(url).is_ok_and(|url| {
        matches!(url.host_str(), Some("127.0.0.1" | "localhost")) || url.as_str() == API_URL
    })
}

const API_URL: &str = "https://api.openai.com/v1";

fn parse_models(body: &Value, provider: &str) -> Vec<Model> {
    // Plano do ChatGPT: `models`, já na ordem de exibição.
    if let Some(models) = body["models"].as_array() {
        return models
            .iter()
            .filter(|m| m["visibility"].as_str().is_none_or(|v| v == "list"))
            .filter_map(|m| {
                let id = m["slug"].as_str()?;
                Some(Model {
                    id: id.to_owned(),
                    name: m["display_name"].as_str().unwrap_or(id).to_owned(),
                    window: m["context_window"].as_u64(),
                    efforts: Vec::new(),
                })
            })
            .collect();
    }
    let data = body["data"].as_array().cloned().unwrap_or_default();
    let window = |m: &Value| {
        m["limit"]["context"]
            .as_u64()
            .or_else(|| m["context_length"].as_u64())
    };
    let model = |m: &Value| {
        let id = m["id"].as_str()?;
        Some(Model {
            id: id.to_owned(),
            name: m["name"].as_str().unwrap_or(id).to_owned(),
            window: window(m),
            efforts: m["reasoning_efforts"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|e| e.as_str().map(str::to_owned))
                .collect(),
        })
    };
    if provider != "openai" {
        return data
            .iter()
            .filter(|m| m["type"].as_str().is_none_or(|kind| kind == "chat"))
            // Sem ferramentas não serve a um agente.
            .filter(|m| {
                m["supported_parameters"]
                    .as_array()
                    .is_none_or(|all| all.iter().any(|p| p == "tools"))
            })
            // Os gratuitos do OpenCode só respondem ao próprio OpenCode.
            .filter(|m| {
                !(provider.starts_with("opencode") && m["cost"]["text"]["input"]["price"] == 0)
            })
            .filter_map(model)
            .collect();
    }
    // Chave da OpenAI: a lista traz tudo; ficam os modelos de texto com ferramentas.
    let mut models: Vec<Model> = data
        .iter()
        .filter_map(model)
        .filter(|m| m.id.starts_with("gpt-5") || m.id.starts_with("gpt-6"))
        .filter(|m| {
            ![
                "audio",
                "image",
                "realtime",
                "search",
                "transcribe",
                "tts",
                "chat",
            ]
            .iter()
            .any(|kind| m.id.contains(kind))
        })
        .collect();
    models.sort_unstable_by(|a, b| b.id.cmp(&a.id));
    models
}

/// Junta os bytes em eventos `data:` completos.
#[derive(Default)]
struct Events {
    buffer: Vec<u8>,
}

impl Events {
    fn push(&mut self, bytes: &[u8]) -> Vec<Value> {
        self.buffer.extend_from_slice(bytes);
        let mut events = Vec::new();
        let mut start = 0;
        while let Some(end) = self.buffer[start..].iter().position(|b| *b == b'\n') {
            let line = &self.buffer[start..start + end];
            if let Some(data) = line.strip_prefix(b"data:")
                && let Ok(event) = serde_json::from_slice(data.trim_ascii())
            {
                events.push(event);
            }
            start += end + 1;
        }
        self.buffer.drain(..start);
        events
    }
}

/// `true` quando a resposta acabou.
fn apply(
    event: &Value,
    reply: &mut Reply,
    on_delta: &mut (dyn FnMut(Delta) + Send),
) -> Result<bool> {
    let text = || event["delta"].as_str().unwrap_or_default().to_owned();
    match event["type"].as_str().unwrap_or_default() {
        "response.output_text.delta" => on_delta(Delta::Text(text())),
        "response.reasoning_summary_text.delta" => on_delta(Delta::Thought(text())),
        "response.output_item.done" => {
            if let Some(item) = keep(&event["item"]) {
                reply.items.push(item);
            }
        }
        kind @ ("response.completed" | "response.incomplete") => {
            let usage = &event["response"]["usage"];
            reply.input_tokens = usage["input_tokens"].as_u64().unwrap_or(0);
            reply.cached_tokens = usage["input_tokens_details"]["cached_tokens"]
                .as_u64()
                .unwrap_or(0);
            reply.output_tokens = usage["output_tokens"].as_u64().unwrap_or(0);
            reply.incomplete = kind == "response.incomplete";
            return Ok(true);
        }
        "response.failed" | "error" => {
            let error = if event["response"]["error"].is_object() {
                &event["response"]["error"]
            } else if event["error"].is_object() {
                &event["error"]
            } else {
                event
            };
            bail!(failure(
                error["code"].as_str().unwrap_or_default(),
                error["message"].as_str().unwrap_or_default(),
                200
            ));
        }
        _ => {}
    }
    Ok(false)
}

/// Sem armazenamento no servidor, `id` e `status` não podem voltar; o raciocínio só volta cifrado.
fn keep(item: &Value) -> Option<Value> {
    let mut item = item.clone();
    let map = item.as_object_mut()?;
    map.remove("id");
    map.remove("status");
    if map.get("type") == Some(&json!("reasoning"))
        && !map.get("encrypted_content").is_some_and(Value::is_string)
    {
        return None;
    }
    Some(item)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Auth;

    #[test]
    fn events_survive_being_split_anywhere() {
        let stream = "event: x\ndata: {\"n\":1}\n\ndata: {\"texto\":\"ação\"}\n\ndata: [DONE]\n";
        for cut in 0..stream.len() {
            let mut events = Events::default();
            let mut got = events.push(&stream.as_bytes()[..cut]);
            got.extend(events.push(&stream.as_bytes()[cut..]));
            assert_eq!(got, [json!({"n": 1}), json!({"texto": "ação"})], "{cut}");
        }
    }

    #[test]
    fn model_lists_from_both_sign_ins() {
        let plan = json!({"models": [
            {"slug": "gpt-6.1-sol", "display_name": "Sol", "visibility": "list"},
            {"slug": "interno", "visibility": "hide"}
        ]});
        assert_eq!(parse_models(&plan, "openai").len(), 1);
        let key = json!({"data": [
            {"id": "gpt-5.4"}, {"id": "gpt-6.1"}, {"id": "gpt-6-audio"}, {"id": "whisper-1"}
        ]});
        let ids: Vec<_> = parse_models(&key, "openai")
            .into_iter()
            .map(|m| m.id)
            .collect();
        assert_eq!(ids, ["gpt-6.1", "gpt-5.4"]);
    }

    #[test]
    fn the_credential_only_goes_to_openai_or_this_machine() {
        assert!(trusted_base("http://127.0.0.1:9/v1"));
        assert!(trusted_base("https://api.openai.com/v1"));
        assert!(!trusted_base("https://example.com/v1"));
        assert!(!trusted_base("http://127.0.0.1.example.com/v1"));
    }

    #[test]
    fn usage_limits_are_marked_as_quota() {
        assert!(failure("subscription_sharing_usage_limit_exceeded", "", 200).quota);
        assert!(failure("", "", 429).quota);
        assert!(!failure("invalid_request", "x", 400).quota);
    }

    #[test]
    fn other_providers_list_only_chat_models_with_tools_that_accept_us() {
        let list = json!({"data": [
            {"id": "a", "name": "A", "type": "chat", "cost": {"text": {"input": {"price": 1}}},
             "limit": {"context": 128000}},
            {"id": "gratis", "type": "chat", "cost": {"text": {"input": {"price": 0}}}},
            {"id": "imagem", "type": "image"},
            {"id": "sem-ferramentas", "supported_parameters": ["temperature"]},
        ]});
        let models = parse_models(&list, "opencode");
        assert_eq!(models.len(), 1, "{models:?}");
        assert_eq!(
            (models[0].id.as_str(), models[0].window),
            ("a", Some(128000))
        );
    }

    #[test]
    fn an_effort_the_model_refuses_becomes_the_closest_one() {
        let list = json!({"data": [{"id": "deepseek",
            "reasoning_efforts": ["none", "low", "high", "max"]}]});
        let model = &parse_models(&list, "openkodo")[0];
        assert_eq!(model.fit_effort("medium"), "high");
        assert_eq!(model.fit_effort("low"), "low");
        assert_eq!(model.fit_effort("xhigh"), "max");
    }

    #[test]
    fn several_accounts_live_side_by_side_and_each_choice_goes_to_its_own() {
        let home = tempfile::tempdir().unwrap();
        // A conta única de antes vira uma das contas.
        Auth::api_key("antiga")
            .save(&home.path().join("auth.json"))
            .unwrap();
        let kodo = Auth::provider_key("k", "openkodo", "").unwrap();
        kodo.save(&crate::auth::file(home.path(), kodo.id()))
            .unwrap();
        let ids: Vec<_> = crate::auth::connections(home.path())
            .iter()
            .map(|(auth, _)| auth.id().to_owned())
            .collect();
        assert_eq!(ids, ["openai", "openkodo"]);
        assert!(!home.path().join("auth.json").exists());
        let (api, model) = connect_to(home.path(), "openkodo:x/y:free")
            .unwrap()
            .unwrap();
        assert_eq!((api.auth.id(), model.as_str()), ("openkodo", "x/y:free"));
        let (api, model) = connect_to(home.path(), "gpt-6-luna").unwrap().unwrap();
        assert_eq!((api.auth.id(), model.as_str()), ("openai", "gpt-6-luna"));
    }
}
