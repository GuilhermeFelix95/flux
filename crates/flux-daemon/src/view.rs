//! Repassa a tela do navegador ao app pelo transmissor do agent-browser
//! (WebSocket em `127.0.0.1`), e a entrada do usuário no sentido contrário.

use std::{fs, path::PathBuf, time::Duration};

use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio_tungstenite::{connect_async, tungstenite::Message};

fn event(method: &str, params: Value) -> Value {
    json!({"jsonrpc": "2.0", "method": method, "params": params})
}

/// Acompanha a sessão enquanto o painel estiver aberto; o navegador pode
/// abrir, fechar e reabrir nesse meio tempo. Não inicia nenhum processo.
pub async fn watch(
    port_file: PathBuf,
    out: mpsc::Sender<Value>,
    mut input: mpsc::Receiver<String>,
) {
    let mut showing = false;
    while !out.is_closed() {
        let port = fs::read_to_string(&port_file)
            .ok()
            .and_then(|s| s.trim().parse::<u16>().ok());
        if let Some(port) = port
            && let Ok((socket, _)) = connect_async(format!("ws://127.0.0.1:{port}")).await
        {
            let (mut send, mut receive) = socket.split();
            let config = json!({"type":"config", "pacing":"ack", "maxFps":30});
            if send.send(config.to_string().into()).await.is_err() {
                tokio::time::sleep(Duration::from_millis(500)).await;
                continue;
            }
            loop {
                tokio::select! {
                    message = receive.next() => {
                        let text = match message {
                            Some(Ok(Message::Text(text))) => text,
                            Some(Ok(_)) => continue,
                            _ => break,
                        };
                        let Ok(mut frame) = serde_json::from_str::<Value>(&text) else { continue };
                        let url = match frame["type"].as_str() {
                            Some("url") => frame["url"].as_str(),
                            Some("tabs") => frame["tabs"].as_array()
                                .and_then(|tabs| tabs.iter().find(|tab| tab["active"] == true))
                                .and_then(|tab| tab["url"].as_str()),
                            _ => None,
                        };
                        if let Some(url) = url
                            && ["https://", "http://", "file://"].iter().any(|prefix| url.starts_with(prefix))
                            && out.send(event("browser.url", json!({"url":url}))).await.is_err()
                        {
                            return;
                        }
                        if frame["type"] != "frame" {
                            continue;
                        }
                        let params = json!({
                            "data": frame["data"].take(),
                            "width": frame["metadata"]["deviceWidth"],
                            "height": frame["metadata"]["deviceHeight"],
                        });
                        if out.send(event("browser.frame", params)).await.is_err() {
                            return;
                        }
                        showing = true;
                        // Só confirma depois de enfileirar: app lento recebe menos quadros.
                        if let Some(seq) = frame["seq"].as_u64() {
                            let ack = json!({"type": "ack", "seq": seq}).to_string();
                            if send.send(ack.into()).await.is_err() {
                                break;
                            }
                        }
                    }
                    text = input.recv() => {
                        let Some(text) = text else { return };
                        if send.send(text.into()).await.is_err() {
                            break;
                        }
                    }
                }
            }
        }
        // Entrada sem navegador não vale para o próximo.
        while input.try_recv().is_ok() {}
        if showing {
            showing = false;
            let _ = out.send(event("browser.closed", json!({}))).await;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn relays_frames_with_ack_input_and_closing() {
        let tmp = tempfile::tempdir().unwrap();
        let port_file = tmp.path().join("default.stream");
        let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        fs::write(&port_file, server.local_addr().unwrap().port().to_string()).unwrap();
        let (out, mut events) = mpsc::channel(8);
        let (input, received) = mpsc::channel(8);
        let task = tokio::spawn(watch(port_file.clone(), out, received));

        let stream = server.accept().await.unwrap().0;
        let mut socket = tokio_tungstenite::accept_async(stream).await.unwrap();
        let config = socket.next().await.unwrap().unwrap().to_string();
        assert_eq!(
            serde_json::from_str::<Value>(&config).unwrap()["pacing"],
            "ack"
        );
        let tabs = json!({"type":"tabs","tabs":[{"active":true,"url":"https://example.com"}]});
        socket.send(tabs.to_string().into()).await.unwrap();
        assert_eq!(
            events.recv().await.unwrap()["params"]["url"],
            "https://example.com"
        );
        let frame = json!({"type": "frame", "data": "abc", "seq": 7,
            "metadata": {"deviceWidth": 800, "deviceHeight": 600}});
        socket.send(frame.to_string().into()).await.unwrap();

        let got = events.recv().await.unwrap();
        eprintln!("evento: {got}");
        assert_eq!(got["method"], "browser.frame");
        assert_eq!(
            got["params"],
            json!({"data": "abc", "width": 800, "height": 600})
        );
        let ack = socket.next().await.unwrap().unwrap().to_string();
        assert_eq!(serde_json::from_str::<Value>(&ack).unwrap()["seq"], 7);

        input.send("clique".into()).await.unwrap();
        assert_eq!(socket.next().await.unwrap().unwrap().to_string(), "clique");

        fs::remove_file(&port_file).unwrap();
        drop(socket);
        assert_eq!(events.recv().await.unwrap()["method"], "browser.closed");
        task.abort();
    }
}
