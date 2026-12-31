//! O laço inteiro contra uma OpenAI de mentira: o que sai na rede é o que se cobra.

use std::sync::{Arc, Mutex};

use flux_agent::{Agent, AllowAll, Api, ApiError, Approver, Auth, Event, Options, Outcome};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};

/// Responde cada pedido com o próximo roteiro e guarda o que recebeu.
struct Fake {
    url: String,
    seen: Arc<Mutex<Vec<Value>>>,
}

impl Fake {
    async fn start(script: Vec<(u16, String)>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/v1", listener.local_addr().unwrap());
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = seen.clone();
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
        Self { url, seen }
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
    assert!(
        first["instructions"]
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
        for fixed in ["instructions", "tools", "prompt_cache_key", "model"] {
            assert_eq!(pair[0][fixed], pair[1][fixed], "{fixed}");
        }
        // O histórico só cresce: o começo é idêntico, então o cache vale.
        let (old, new) = (pair[0]["input"].as_array().unwrap(), &pair[1]["input"]);
        assert_eq!(old[..], new.as_array().unwrap()[..old.len()]);
    }
    let input = requests[1]["input"].as_array().unwrap();
    assert_eq!(input[1]["encrypted_content"], "cifrado");
    assert!(input[1]["id"].is_null() && input[2]["id"].is_null());
    assert_eq!(input[2]["namespace"], "code");
    assert_eq!(input[3]["output"], "1\tvelho\n");
    assert_eq!(agent.usage().input, 1000);
    assert_eq!(agent.usage().cached, 500);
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
    let output = fake.requests()[1]["input"][2]["output"].clone();
    assert!(output.as_str().unwrap().contains("denied"));
}

#[tokio::test]
async fn a_full_context_is_pruned_and_then_summarized() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("g"), "x".repeat(400)).unwrap();
    let mut script = Vec::new();
    for i in 0..9 {
        let read = call(
            &format!("c{i}"),
            "read",
            json!({"path": "g", "offset": 1, "limit": i + 1}),
        );
        script.push(sse(&[read], 100));
    }
    // A décima resposta informa o contexto quase cheio.
    script.push(sse(&[call("c9", "read", json!({"path": "g"}))], 9_000));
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
    assert_eq!(last.len(), 1, "{last:?}");
    assert!(last[0]["content"].as_str().unwrap().contains("RESUMO"));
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
