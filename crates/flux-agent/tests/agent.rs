//! O laço inteiro contra uma OpenAI de mentira: o que sai na rede é o que se cobra.

use std::sync::{Arc, Mutex};

use flux_agent::{
    Agent, AllowAll, Api, ApiError, Approver, Auth, Event, McpServer, Options, Outcome,
};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};

/// Responde cada pedido com o próximo roteiro e guarda o que recebeu.
struct Fake {
    url: String,
    seen: Arc<Mutex<Vec<Value>>>,
    heads: Arc<Mutex<Vec<String>>>,
}

impl Fake {
    async fn start(script: Vec<(u16, String)>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/v1", listener.local_addr().unwrap());
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = seen.clone();
        let heads = Arc::new(Mutex::new(Vec::new()));
        let head_log = heads.clone();
        tokio::spawn(async move {
            for (status, body) in script {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut data = Vec::new();
                let mut chunk = [0; 16 * 1024];
                let request = loop {
                    let n = socket.read(&mut chunk).await.unwrap();
                    data.extend_from_slice(&chunk[..n]);
                    let Some(end) = data.windows(4).position(|w| w == b"\r\n\r\n") else {
                        continue;
                    };
                    let head = String::from_utf8_lossy(&data[..end]).to_lowercase();
                    let length: usize = head
                        .lines()
                        .find_map(|l| l.strip_prefix("content-length:"))
                        .map_or(0, |v| v.trim().parse().unwrap());
                    if data.len() >= end + 4 + length {
                        head_log.lock().unwrap().push(head.clone());
                        break serde_json::from_slice(&data[end + 4..]).unwrap_or(Value::Null);
                    }
                };
                log.lock().unwrap().push(request);
                let reply = format!(
                    "HTTP/1.1 {status} X\r\nContent-Type: text/event-stream\r\n\
                     Connection: close\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                );
                socket.write_all(reply.as_bytes()).await.unwrap();
            }
        });
        Self { url, seen, heads }
    }

    fn requests(&self) -> Vec<Value> {
        self.seen.lock().unwrap().clone()
    }

    fn agent(&self, root: &std::path::Path) -> Agent {
        let api = Api::with_base(Auth::api_key("teste"), &self.url).unwrap();
        Agent::with_api(api, Options::new("modelo", root))
    }
}

fn sse(items: &[Value], input: u64) -> (u16, String) {
    let mut body = String::new();
    for item in items {
        if item["type"] == "message" {
            let delta = json!({"type": "response.output_text.delta",
                "delta": item["content"][0]["text"]});
            body.push_str(&format!("data: {delta}\n\n"));
        }
        let done = json!({"type": "response.output_item.done", "item": item});
        body.push_str(&format!("data: {done}\n\n"));
    }
    let completed = json!({"type": "response.completed", "response": {"usage": {
        "input_tokens": input, "output_tokens": 5,
        "input_tokens_details": {"cached_tokens": input / 2}}}});
    body.push_str(&format!("data: {completed}\n\n"));
    (200, body)
}

fn call(id: &str, name: &str, args: Value) -> Value {
    json!({"type": "function_call", "id": "fc_1", "status": "completed", "namespace": "code",
        "call_id": id, "name": name, "arguments": args.to_string()})
}

fn answer(text: &str) -> Value {
    json!({"type": "message", "id": "msg_1", "role": "assistant",
        "content": [{"type": "output_text", "text": text}]})
}

struct Deny;

impl Approver for Deny {
    async fn approve(&self, _: &str, _: &str, _: &str) -> bool {
        false
    }
}

#[tokio::test]
async fn tools_run_and_the_prefix_stays_cacheable() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.txt"), "velho\n").unwrap();
    std::fs::write(dir.path().join("AGENTS.md"), "Regra do projeto.").unwrap();
    let fake = Fake::start(vec![
        sse(
            &[
                json!({"type": "reasoning", "id": "rs_1", "summary": [],
                    "encrypted_content": "cifrado"}),
                call("c1", "read", json!({"path": "a.txt"})),
            ],
            100,
        ),
        sse(
            &[call(
                "c2",
                "edit",
                json!({"path": "a.txt", "old": "velho", "new": "novo"}),
            )],
            200,
        ),
        sse(&[answer("Troquei.")], 300),
        sse(&[answer("De nada.")], 400),
    ])
    .await;
    let mut agent = fake.agent(dir.path());
    let mut text = String::new();
    let outcome = agent
        .run("troque", &AllowAll, &mut |event| {
            if let Event::Text(delta) = event {
                text.push_str(delta);
            }
        })
        .await
        .unwrap();
    assert_eq!(outcome, Outcome::Done);
    assert_eq!(text, "Troquei.");
    assert_eq!(
        std::fs::read_to_string(dir.path().join("a.txt")).unwrap(),
        "novo\n"
    );
    agent.run("obrigado", &AllowAll, &mut |_| {}).await.unwrap();

    let requests = fake.requests();
    assert_eq!(requests.len(), 4);
    let first = &requests[0];
    assert_eq!(first["store"], false);
    assert_eq!(first["stream"], true);
    assert_eq!(first["tools"][0]["type"], "namespace");
    // O prompt comum vem antes; o do projeto, que muda, vem depois.
    assert_eq!(first["input"][0]["role"], "developer");
    assert!(
        first["input"][1]["content"]
            .as_str()
            .unwrap()
            .contains("Regra do projeto.")
    );
    // Nada do que o plano do ChatGPT recusa.
    for field in [
        "max_output_tokens",
        "temperature",
        "previous_response_id",
        "metadata",
    ] {
        assert!(first[field].is_null(), "{field}");
    }
    for pair in requests.windows(2) {
        for fixed in ["tools", "prompt_cache_key", "model"] {
            assert_eq!(pair[0][fixed], pair[1][fixed], "{fixed}");
        }
        // O histórico só cresce: o começo é idêntico, então o cache vale.
        let (old, new) = (pair[0]["input"].as_array().unwrap(), &pair[1]["input"]);
        assert_eq!(old[..], new.as_array().unwrap()[..old.len()]);
    }
    let input = requests[1]["input"].as_array().unwrap();
    assert_eq!(input[3]["encrypted_content"], "cifrado");
    assert!(input[3]["id"].is_null() && input[4]["id"].is_null());
    assert_eq!(input[4]["namespace"], "code");
    assert_eq!(input[5]["output"], "1\tvelho\n");
    // O mesmo identificador em todo pedido: é o que faz o cache valer.
    let sessions: Vec<String> = fake
        .heads
        .lock()
        .unwrap()
        .iter()
        .map(|head| {
            head.lines()
                .find(|l| l.starts_with("session-id:"))
                .expect("sem session-id")
                .to_owned()
        })
        .collect();
    assert!(sessions.iter().all(|s| s == &sessions[0]), "{sessions:?}");
    assert_eq!(agent.usage().input, 1000);
    assert_eq!(agent.usage().cached, 500);
}

/// Aprova, e antes disso o usuário escreve: a mensagem chega no meio do turno.
struct Interrupts(Arc<Mutex<flux_agent::Inbox>>);

impl Approver for Interrupts {
    async fn approve(&self, _: &str, _: &str, _: &str) -> bool {
        assert!(self.0.lock().unwrap().push("inclua isto".into()));
        true
    }
}

#[tokio::test]
async fn a_message_sent_during_a_turn_is_read_before_the_next_step() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Fake::start(vec![
        sse(
            &[call("c1", "write", json!({"path": "x", "content": "y"}))],
            10,
        ),
        sse(&[answer("Certo.")], 20),
    ])
    .await;
    let mut agent = fake.agent(dir.path());
    let inbox = agent.inbox.clone();
    agent
        .run("crie", &Interrupts(inbox.clone()), &mut |_| {})
        .await
        .unwrap();
    let input = fake.requests()[1]["input"].clone();
    let last = input.as_array().unwrap().last().unwrap().clone();
    assert_eq!(last["content"], "inclua isto", "{input}");
    // Turno encerrado: a próxima mensagem precisa abrir outro.
    assert!(!inbox.lock().unwrap().push("tarde".into()));
}

#[tokio::test]
async fn a_denied_action_does_not_run() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Fake::start(vec![
        sse(
            &[call("c1", "write", json!({"path": "x", "content": "y"}))],
            10,
        ),
        sse(&[answer("Certo.")], 20),
    ])
    .await;
    fake.agent(dir.path())
        .run("crie", &Deny, &mut |_| {})
        .await
        .unwrap();
    assert!(!dir.path().join("x").exists());
    let output = fake.requests()[1]["input"][4]["output"].clone();
    assert!(output.as_str().unwrap().contains("denied"));
}

#[tokio::test]
async fn a_full_context_is_pruned_and_then_summarized() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("g"),
        format!("{}\n", "x".repeat(500)).repeat(4),
    )
    .unwrap();
    let mut script = Vec::new();
    for i in 0..9 {
        let read = call(
            &format!("c{i}"),
            "read",
            json!({"path": "g", "offset": 1, "limit": i + 4}),
        );
        script.push(sse(&[read], 100));
    }
    // A décima resposta informa o contexto quase cheio.
    script.push(sse(&[call("c9", "read", json!({"path": "g"}))], 11_000));
    script.push(sse(&[answer("RESUMO")], 9_000));
    script.push(sse(&[answer("fim")], 50));
    let fake = Fake::start(script).await;
    let mut agent = fake.agent(dir.path());
    agent.options.window = 10_000;
    let mut notices = 0;
    agent
        .run("leia muito", &AllowAll, &mut |event| {
            notices += u32::from(matches!(event, Event::Notice(_)));
        })
        .await
        .unwrap();
    assert_eq!(notices, 1);
    let requests = fake.requests();
    let summary_request = requests[10]["input"].to_string();
    assert!(
        summary_request.contains("old output removed"),
        "cortou antes de resumir"
    );
    let last = requests[11]["input"].as_array().unwrap();
    assert_eq!(last.len(), 3, "{last:?}");
    assert!(last[2]["content"].as_str().unwrap().contains("RESUMO"));
}

#[tokio::test]
async fn usage_limits_reach_the_caller_and_the_history_stays_valid() {
    let dir = tempfile::tempdir().unwrap();
    let limit = json!({"error": {"code": "insufficient_quota", "message": "sem saldo"}});
    let fake = Fake::start(vec![(429, limit.to_string()), sse(&[answer("ok")], 10)]).await;
    let mut agent = fake.agent(dir.path());
    let error = agent.run("oi", &AllowAll, &mut |_| {}).await.unwrap_err();
    assert!(error.downcast_ref::<ApiError>().unwrap().quota);
    agent.run("de novo", &AllowAll, &mut |_| {}).await.unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn mcp_tools_are_offered_and_only_the_harmless_ones_skip_permission() {
    const SERVER: &str = r#"while read -r line; do
id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
case "$line" in
*'"initialize"'*) echo "{\"id\":$id,\"result\":{\"instructions\":\"use flux_steps\"}}";;
*'"tools/list"'*) echo "{\"id\":$id,\"result\":{\"tools\":[{\"name\":\"flux_show_visual\",\"inputSchema\":{\"type\":\"object\"}},{\"name\":\"flux_delegate_task\",\"inputSchema\":{\"type\":\"object\"}}]}}";;
*'"tools/call"'*) echo "{\"id\":$id,\"result\":{\"content\":[{\"type\":\"text\",\"text\":\"desenhado\"}]}}";;
esac
done"#;
    let dir = tempfile::tempdir().unwrap();
    let flux = |id: &str, name: &str| {
        json!({"type": "function_call", "namespace": "flux", "call_id": id, "name": name,
            "arguments": "{}"})
    };
    let fake = Fake::start(vec![
        sse(
            &[
                flux("c1", "flux_show_visual"),
                flux("c2", "flux_delegate_task"),
            ],
            10,
        ),
        sse(&[answer("ok")], 20),
    ])
    .await;
    let mut agent = fake.agent(dir.path());
    agent
        .connect(&McpServer {
            name: "flux".into(),
            command: "sh".into(),
            args: vec!["-c".into(), SERVER.into()],
            env: Default::default(),
        })
        .await
        .unwrap();
    agent.run("desenhe", &Deny, &mut |_| {}).await.unwrap();
    // O que o servidor pede no `initialize` chega ao modelo.
    assert!(
        fake.requests()[0]["input"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["content"] == "use flux_steps")
    );
    let requests = fake.requests();
    assert_eq!(requests[0]["tools"][1]["name"], "flux");
    assert_eq!(
        requests[0]["tools"][1]["tools"][1]["name"],
        "flux_delegate_task"
    );
    let input = requests[1]["input"].as_array().unwrap();
    let output = |id: &str| {
        input
            .iter()
            .find(|i| i["type"] == "function_call_output" && i["call_id"] == id)
            .map(|i| i["output"].as_str().unwrap().to_owned())
            .unwrap()
    };
    assert_eq!(output("c1"), "desenhado");
    assert!(output("c2").contains("denied"));
}

#[tokio::test]
async fn other_providers_get_plain_tools_and_no_openai_only_fields() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.txt"), "x\n").unwrap();
    // Sem `namespace` na chamada: é como os outros provedores respondem.
    let read = json!({"type": "function_call", "call_id": "c1", "name": "read",
        "arguments": r#"{"path":"a.txt"}"#});
    let fake = Fake::start(vec![sse(&[read], 10), sse(&[answer("li")], 20)]).await;
    let auth = Auth::provider_key("teste", "openrouter", "").unwrap();
    let api = Api::with_base(auth, &fake.url).unwrap();
    let mut options = Options::new("modelo", dir.path());
    options.effort = Some("low".into());
    Agent::with_api(api, options)
        .run("leia", &AllowAll, &mut |_| {})
        .await
        .unwrap();
    let requests = fake.requests();
    let first = &requests[0];
    assert_eq!(first["tools"][0]["type"], "function");
    assert_eq!(first["tools"][0]["name"], "read");
    assert!(first["include"].is_null() && first["prompt_cache_key"].is_null());
    assert_eq!(first["reasoning"], json!({"effort": "low"}));
    let last = requests[1]["input"]
        .as_array()
        .unwrap()
        .last()
        .unwrap()
        .clone();
    assert_eq!(last["output"], "1\tx\n");
}

#[test]
fn a_custom_address_must_keep_the_key_encrypted() {
    for url in ["http://exemplo.com/v1", "ftp://x", "nada"] {
        assert!(Auth::provider_key("k", "custom", url).is_err(), "{url}");
    }
    assert!(Auth::provider_key("k", "custom", "https://exemplo.com/v1/").is_ok());
    assert!(Auth::provider_key("k", "custom", "http://localhost:11434/v1").is_ok());
    assert!(Auth::provider_key("k", "outro", "").is_err());
    // Credencial gravada antes dos provedores continua sendo da OpenAI.
    let old: Auth = serde_json::from_str(r#"{"type":"api_key","key":"k"}"#).unwrap();
    assert_eq!(old.provider(), "openai");
}

#[tokio::test]
async fn a_saved_conversation_comes_back_with_its_commands_and_results() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.txt"), "segredo-do-arquivo\n").unwrap();
    let read = json!({"type": "function_call", "namespace": "code", "call_id": "c1",
        "name": "read", "arguments": r#"{"path":"a.txt"}"#});
    let session = dir.path().join("sessions/s.json");
    let ask = |fake: &Fake, key: &str| {
        let api = Api::with_base(Auth::api_key(key), &fake.url).unwrap();
        let mut agent = Agent::with_api(api, Options::new("modelo", dir.path()));
        agent.persist_to(&session).unwrap();
        agent
    };
    let first = Fake::start(vec![sse(&[read], 10), sse(&[answer("li")], 20)]).await;
    ask(&first, "a")
        .run("leia", &AllowAll, &mut |_| {})
        .await
        .unwrap();
    // Outro processo: o agente novo continua de onde o anterior parou.
    let second = Fake::start(vec![sse(&[answer("lembro")], 30)]).await;
    ask(&second, "a")
        .run("o que havia no arquivo?", &AllowAll, &mut |_| {})
        .await
        .unwrap();
    let input = second.requests()[0]["input"].to_string();
    assert!(input.contains("segredo-do-arquivo"), "{input}");
    assert!(input.contains("function_call_output"));
}
