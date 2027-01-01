use super::*;
use base64::engine::general_purpose::STANDARD;
use flux_protocol::MAX_CHAT_ATTACHMENT_BYTES;
use std::{
    fs,
    os::unix::fs::{PermissionsExt, symlink},
    path::Path,
};

#[tokio::test]
async fn history_attachments_and_questions_are_scoped_and_lossless() {
    timeout(Duration::from_secs(30), exercise()).await.unwrap();
}

async fn exercise() {
    let root = tempfile::tempdir().unwrap();
    let project = root.path().join("project");
    fs::create_dir(&project).unwrap();
    let mock = std::env::current_exe()
        .unwrap()
        .ancestors()
        .map(|path| path.join("examples/mock_agent"))
        .find(|path| path.is_file())
        .expect("build the mock_agent example first");
    let mut config = Config::default();
    config.acp.default_provider = "mock".into();
    config.acp.providers.insert(
        "mock".into(),
        Provider {
            command: vec![
                mock.to_str().unwrap().into(),
                "--delay=10".into(),
                "--image".into(),
                "--tool-image".into(),
            ],
        },
    );
    let daemon = Daemon::new(
        Paths {
            config: root.path().join("config.toml"),
            runtime: root.path().join("runtime"),
            scrollback: root.path().join("state/scrollback"),
            worktrees: root.path().join("worktrees"),
        },
        config,
        db::open(&root.path().join("test.db")).unwrap(),
    );
    {
        let db = daemon.db();
        db.execute(
            "INSERT INTO projects VALUES ('p', 'Demo', ?1, 0, 0)",
            [project.to_str().unwrap()],
        )
        .unwrap();
        db.execute(
            "INSERT INTO workspaces VALUES ('w', 'p', 'Principal', NULL, ?1, 0, 0, 0, 0)",
            [project.to_str().unwrap()],
        )
        .unwrap();
    }
    manage(&daemon, "mobile.enable", json!({})).await;
    let settings = settings(&daemon).unwrap().unwrap();
    let url = format!("ws://{LISTEN_IP}:{}{PATH}", settings.port);
    let phone = Phone::new(&settings.key.public_key());
    let other_phone = Phone::new(&settings.key.public_key());
    let stranger = Phone::new(&settings.key.public_key());
    for device in [&phone, &other_phone] {
        daemon
            .db()
            .execute(
                "INSERT INTO mobile_devices VALUES (?1, 'Test')",
                [&device.id],
            )
            .unwrap();
    }
    let create = json!({"op":"chat.create","project_id":"p"});
    let thread = phone.call(&url, create.clone()).await["result"]["thread_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let other = phone.call(&url, create).await["result"]["thread_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let shared = daemon
        .agents
        .call(&daemon, "acp.thread_create", json!({"workspace_id":"w"}))
        .unwrap();
    let shared = shared["id"].as_str().unwrap();

    let begin = |thread: &str, name: &str, size| {
        json!({
            "op":"chat.attachment.begin","thread_id":thread,"name":name,"size_bytes":size
        })
    };
    let append = |thread: &str, id: &Value, offset, bytes: &[u8]| {
        json!({
            "op":"chat.attachment.append","thread_id":thread,"upload_id":id,"offset":offset,"data":encode(bytes)
        })
    };
    let prompt = |thread: &str, ids| json!({"op":"chat.prompt","thread_id":thread,"text":"","attachment_ids":ids});
    assert_eq!(
        stranger.call(&url, begin(shared, "note.txt", 1)).await["error"],
        "unauthorized"
    );
    for (name, size) in [
        ("../else.txt", 3),
        ("some.exe", 3),
        ("a.txt", 0),
        ("a.txt", MAX_CHAT_ATTACHMENT_BYTES + 1),
    ] {
        assert_eq!(
            phone.call(&url, begin(&thread, name, size)).await["error"],
            "invalid_attachment"
        );
    }
    let content = "🟢 Texto\n".repeat(3300).into_bytes();
    let upload = phone
        .call(&url, begin(shared, "note.txt", content.len() as u64))
        .await;
    let upload = &upload["result"]["upload_id"];
    assert!(upload.is_string());
    assert_eq!(
        other_phone
            .call(&url, append(shared, upload, 0, b"a"))
            .await["error"],
        "invalid_attachment"
    );
    assert_eq!(
        phone.call(&url, append(&other, upload, 0, b"a")).await["error"],
        "invalid_attachment"
    );
    assert_eq!(
        phone.call(&url, append(shared, upload, 1, b"a")).await["error"],
        "invalid_attachment"
    );
    assert_eq!(
        phone
            .call(&url, append(shared, upload, 0, &[0; 32769]))
            .await["error"],
        "invalid_attachment"
    );
    assert_eq!(
        phone.call(&url, prompt(shared, vec![upload])).await["error"],
        "invalid_attachment"
    );
    for (index, chunk) in content.chunks(32768).enumerate() {
        let offset = index * 32768;
        let appended = phone
            .call(&url, append(shared, upload, offset, chunk))
            .await;
        assert_eq!(
            appended["result"]["offset"],
            offset + chunk.len(),
            "{appended}"
        );
    }
    assert_eq!(
        phone.call(&url, prompt(shared, vec![upload, upload])).await["error"],
        "invalid_attachment"
    );
    assert_eq!(
        phone.call(&url, prompt(shared, vec![upload; 11])).await["error"],
        "attachment_limit"
    );
    assert_eq!(
        phone
            .call(&url, append(shared, upload, content.len(), b"x"))
            .await["error"],
        "invalid_attachment"
    );
    let mut png = std::io::Cursor::new(Vec::new());
    image::DynamicImage::new_rgb8(1, 1)
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    let png = png.into_inner();
    let picture = phone
        .call(&url, begin(shared, "pixel.png", png.len() as u64))
        .await;
    let picture = &picture["result"]["upload_id"];
    assert_eq!(
        phone.call(&url, append(shared, picture, 0, &png)).await["result"]["offset"],
        png.len()
    );
    let posted = phone
        .call(&url, prompt(shared, vec![upload, picture]))
        .await;
    let turn = posted["result"]["turn_id"]
        .as_str()
        .expect("submitted attachment-only prompt");
    assert_eq!(
        phone.call(&url, prompt(shared, vec![upload])).await["error"],
        "invalid_attachment"
    );
    let image_state = phone
        .state_until(&url, &json!(shared), |s| {
            s["turns"][0]["status"] == "completed"
        })
        .await;
    let descriptor = &image_state["turns"][0]["images"][0];
    assert_eq!(descriptor["source"], "attachment");
    assert_eq!(descriptor["label"], "pixel.png");
    assert!(descriptor.get("path").is_none());
    let image_request = json!({"op":"chat.image","thread_id":shared,"turn_id":turn,"image_id":descriptor["id"],"offset":0});
    assert_eq!(
        stranger.call(&url, image_request.clone()).await["error"],
        "unauthorized"
    );
    let raster = phone.call(&url, image_request.clone()).await;
    assert_eq!(raster["result"]["mime_type"], "image/png");
    let received = STANDARD
        .decode(raster["result"]["data"].as_str().unwrap())
        .unwrap();
    assert_eq!(image::load_from_memory(&received).unwrap().width(), 1);
    assert_eq!(raster["result"]["done"], true);
    let mut agent_request = image_request.clone();
    let agent_image = image_state["turns"][0]["images"]
        .as_array()
        .unwrap()
        .iter()
        .find(|image| image["source"] == "agent")
        .expect("inline ACP image received");
    agent_request["image_id"] = agent_image["id"].clone();
    assert_eq!(
        phone.call(&url, agent_request).await["result"]["mime_type"],
        "image/png"
    );
    let mut tool_request = image_request.clone();
    let tool_image = image_state["turns"][0]["images"]
        .as_array()
        .unwrap()
        .iter()
        .find(|image| image["source"] == "tool")
        .expect("inline ACP tool image received");
    tool_request["image_id"] = tool_image["id"].clone();
    assert_eq!(
        phone.call(&url, tool_request).await["result"]["mime_type"],
        "image/png"
    );
    let mut invalid = image_request.clone();
    invalid["thread_id"] = json!(other);
    assert_eq!(
        phone.call(&url, invalid.clone()).await["error"],
        "invalid_image"
    );
    invalid["thread_id"] = json!(shared);
    invalid["turn_id"] = json!("different-turn");
    assert_eq!(
        phone.call(&url, invalid.clone()).await["error"],
        "invalid_image"
    );
    invalid["turn_id"] = json!(turn);
    invalid["offset"] = json!(usize::MAX);
    assert_eq!(
        phone.call(&url, invalid.clone()).await["error"],
        "invalid_cursor"
    );
    invalid["thread_id"] = json!(thread);
    assert_eq!(
        other_phone.call(&url, invalid).await["error"],
        "inactive_chat"
    );
    let path: String = daemon
        .db()
        .query_row(
            "SELECT json_extract(payload, '$.attachments[0].path') FROM agent_events
         WHERE thread_id = ?1 AND turn_id = ?2 AND kind = 'attachments'",
            [shared, turn],
            |row| row.get(0),
        )
        .unwrap();
    let path = Path::new(&path);
    let attachments_dir = root.path().join("state/mobile-attachments");
    assert!(path.starts_with(attachments_dir.join(shared)));
    assert_eq!(fs::read(path).unwrap(), content);
    assert_eq!(
        fs::metadata(path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(fs::read_dir(&project).unwrap().count(), 0);

    let spoofed = phone.call(&url, begin(&thread, "fake.png", 5)).await;
    let spoofed = &spoofed["result"]["upload_id"];
    assert_eq!(
        phone
            .call(&url, append(&thread, spoofed, 0, b"wrong"))
            .await["result"]["offset"],
        5
    );
    assert_eq!(
        phone.call(&url, prompt(&thread, vec![spoofed])).await["error"],
        "invalid_attachment"
    );
    let escaping = phone.call(&url, begin(&other, "valid.txt", 2)).await;
    let escaping = &escaping["result"]["upload_id"];
    symlink(&project, attachments_dir.join(&other)).unwrap();
    assert_eq!(
        phone.call(&url, append(&other, escaping, 0, b"ok")).await["result"]["offset"],
        2
    );
    assert_eq!(
        phone.call(&url, prompt(&other, vec![escaping])).await["error"],
        "invalid_attachment"
    );
    assert_eq!(fs::read_dir(&project).unwrap().count(), 0);

    let large = "🔷\t\n\\\"\u{0000}".repeat(90_000);
    let forwarded = "ℹ mensagem encaminhada".repeat(150);
    let insert = |n| {
        daemon.db().execute(
        "INSERT INTO agent_turns (id, thread_id, turn_number, user_prompt, status, assistant_text, started_at)
         VALUES (?1, ?2, ?3, ?4, 'completed', ?5, 0)",
        rusqlite::params![format!("saved-{n}"), shared, n, format!("Prompt {n}"), if n == 15 { large.as_str() } else { "short" }],
    ).unwrap()
    };
    for number in 2..=15 {
        insert(number);
    }
    {
        let db = daemon.db();
        for number in 0..14 {
            db.execute(
                "INSERT INTO agent_events (thread_id, turn_id, kind, payload, created_at)
                VALUES (?1, 'saved-15', 'steer', ?2, 0)",
                rusqlite::params![
                    shared,
                    json!({"text":format!("{number} {forwarded}")}).to_string()
                ],
            )
            .unwrap();
        }
        db.execute(
            "INSERT INTO agent_events (thread_id, turn_id, kind, payload, created_at)
            VALUES (?1, 'saved-15', 'tool_call', ?2, 0)",
            rusqlite::params![
                shared,
                json!({"toolCallId":"opaque","kind":"read","status":"completed",
              "rawOutput":"private-output","locations":[{"path":"/private-example"}]})
                .to_string()
            ],
        )
        .unwrap();
    }
    let snapshot = phone
        .call(&url, json!({"op":"chat.state","thread_id":shared}))
        .await;
    let revision = &snapshot["result"]["history_revision"];
    assert!(revision.is_string());
    let history = |thread, cursor, after| {
        json!({
            "op":"chat.history","thread_id":thread,"revision":revision,"cursor":cursor,"after":after
        })
    };
    assert_eq!(
        stranger
            .call(&url, history(shared, Value::Null, None))
            .await["error"],
        "unauthorized"
    );
    assert_eq!(
        other_phone
            .call(&url, history(&thread, Value::Null, None))
            .await["error"],
        "inactive_chat"
    );
    assert_eq!(
        phone
            .call(
                &url,
                history(shared, json!({"turn":15,"offset":usize::MAX}), None)
            )
            .await["error"],
        "invalid_cursor"
    );
    let mut cursor = Value::Null;
    let mut seen = Vec::new();
    let mut bytes = Vec::new();
    let mut pages = 0;
    loop {
        let reply = phone.call(&url, history(shared, cursor, None)).await;
        assert!(reply.to_string().len() < MAX_RESPONSE);
        let page = &reply["result"];
        for part in page["parts"].as_array().unwrap() {
            bytes.extend(STANDARD.decode(part["data"].as_str().unwrap()).unwrap());
            if part["done"] == true {
                let saved: Value = serde_json::from_slice(&std::mem::take(&mut bytes)).unwrap();
                if part["turn"] == 15 {
                    assert_eq!(saved["text"], large);
                    assert_eq!(saved["forwarded"].as_array().unwrap().len(), 14);
                    assert_eq!(saved["forwarded"][13], format!("13 {forwarded}"));
                    assert_eq!(
                        saved["tools"],
                        json!([{"kind":"read","status":"completed"}])
                    );
                    assert!(!saved.to_string().contains("private-"));
                }
                if part["turn"] == 1 {
                    assert_eq!(saved["attachments"][0]["label"], "note.txt");
                    assert!(saved["attachments"][0].get("path").is_none());
                    assert_eq!(saved["attachments"][1]["mime_type"], "image/png");
                    assert_eq!(saved["images"][0]["id"], descriptor["id"]);
                }
                seen.push(part["turn"].as_u64().unwrap());
            }
        }
        pages += 1;
        if pages == 1 {
            insert(16);
        }
        cursor = page["next"].clone();
        if cursor.is_null() {
            break;
        }
        assert!(pages < 20);
    }
    assert_eq!(seen, (1..=15).rev().collect::<Vec<_>>());
    let newer = phone
        .call(&url, history(shared, Value::Null, Some(15)))
        .await;
    assert_eq!(newer["result"]["parts"].as_array().unwrap().len(), 1);
    assert_eq!(newer["result"]["parts"][0]["turn"], 16);
    assert!(newer["result"]["next"].is_null());
    daemon
        .agents
        .call(
            &daemon,
            "acp.thread_rewind",
            json!({"thread_id":shared,"turn":15}),
        )
        .unwrap();
    assert_eq!(
        phone.call(&url, history(shared, Value::Null, None)).await["error"],
        "history_changed"
    );
    let snapshot = phone
        .call(&url, json!({"op":"chat.state","thread_id":shared}))
        .await;
    assert_ne!(snapshot["result"]["history_revision"], *revision);
    assert_eq!(snapshot["result"]["history_head"], 14);

    let questions = json!([
        {"question":"Primeira?", "options":["Uma (Recomendada)", "Duas"]},
        {"question":"Segunda?", "options":["A", "B", "C"], "multi_select":true}
    ]);
    let start_question = || {
        let daemon = daemon.clone();
        let params = json!({"thread_id":thread,"questions":questions});
        tokio::spawn(async move { daemon.agents.ask_question(&daemon, params).await.unwrap() })
    };
    let asker = start_question();
    let state = phone
        .state_until(&url, &json!(thread), |s| s["question_id"].is_string())
        .await;
    let id = &state["question_id"];
    assert_eq!(state["waiting_desktop"], false);
    let lookup = |thread: &str| json!({"op":"chat.question","thread_id":thread,"question_id":id});
    let fetched = phone.call(&url, lookup(&thread)).await;
    let fetched: Value = serde_json::from_slice(
        &STANDARD
            .decode(fetched["result"]["data"].as_str().unwrap())
            .unwrap(),
    )
    .unwrap();
    assert_eq!(fetched["questions"][0]["options"], questions[0]["options"]);
    assert_eq!(fetched["questions"][1]["multi_select"], true);
    assert_eq!(
        phone.call(&url, lookup(&other)).await["error"],
        "question_failed"
    );
    assert_eq!(
        other_phone.call(&url, lookup(&thread)).await["error"],
        "inactive_chat"
    );
    let answer = |thread: &str, answers: Value| {
        json!({
            "op":"chat.question.answer","thread_id":thread,"question_id":id,"cancelled":false,"answers":answers
        })
    };
    let valid = json!([{"selected":[0]}, {"selected":[2,0],"custom":"Outro"}]);
    assert_eq!(
        phone.call(&url, answer(&other, valid.clone())).await["error"],
        "question_failed"
    );
    for invalid in [
        json!([{"selected":[6]}, {"selected":[]}]),
        json!([{"selected":[0,1]}, {"selected":[]}]),
        json!([{"selected":[0]}, {"selected":[1,1]}]),
        json!([{"selected":[0]}, {"selected":[],"custom":"🌎".repeat(260)}]),
    ] {
        assert_eq!(
            phone.call(&url, answer(&thread, invalid)).await["error"],
            "question_failed"
        );
    }
    assert!(
        phone
            .call(&url, answer(&thread, valid.clone()))
            .await
            .get("result")
            .is_some()
    );
    let result = asker.await.unwrap();
    assert_eq!(
        result["answers"][0]["selected"],
        json!(["Uma (Recomendada)"])
    );
    assert_eq!(
        result["answers"][1],
        json!({"question":"Segunda?","selected":["A","C"],"custom":"Outro"})
    );
    assert!(
        daemon
            .agents
            .call(&daemon, "acp.answer_question", result)
            .is_err()
    );
    assert_eq!(
        phone.call(&url, answer(&thread, valid.clone())).await["error"],
        "question_failed"
    );

    let asker = start_question();
    let state = phone
        .state_until(&url, &json!(thread), |s| s["question_id"].is_string())
        .await;
    let id = &state["question_id"];
    let desktop = {
        let daemon = daemon.clone();
        let answer = json!({"request_id":id,"cancelled":true,"answers":[]});
        tokio::task::spawn_blocking(move || {
            daemon.agents.call(&daemon, "acp.answer_question", answer)
        })
    };
    let mobile = json!({"op":"chat.question.answer","thread_id":thread,"question_id":id,"cancelled":false,"answers":valid});
    let (desktop, mobile) = tokio::join!(desktop, phone.call(&url, mobile));
    let desktop_won = desktop.unwrap().is_ok();
    assert_ne!(desktop_won, mobile.get("result").is_some());
    assert_eq!(asker.await.unwrap()["cancelled"], desktop_won);

    manage(&daemon, "mobile.revoke", json!({"id":phone.id})).await;
    assert_eq!(
        phone.call(&url, image_request).await["error"],
        "unauthorized"
    );
    assert_eq!(
        phone.call(&url, begin(shared, "note.txt", 1)).await["error"],
        "unauthorized"
    );
    assert_eq!(
        phone.call(&url, history(shared, Value::Null, None)).await["error"],
        "unauthorized"
    );
    daemon.mobile.shutdown().await;
}
