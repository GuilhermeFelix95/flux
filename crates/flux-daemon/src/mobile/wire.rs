use std::{
    net::IpAddr,
    sync::{Arc, Weak},
};

use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use crypto_box::{Nonce, PublicKey, SalsaBox, aead::Aead};
use curve25519_dalek::MontgomeryPoint;
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::{Value, json};
use subtle::ConstantTimeEq;
use tokio::{
    net::{TcpListener, TcpStream},
    task::JoinSet,
    time::timeout,
};
use tokio_tungstenite::{
    accept_hdr_async_with_config,
    tungstenite::{
        Message,
        handshake::server::{ErrorResponse, Request as Upgrade, Response},
        protocol::WebSocketConfig,
    },
};

use super::{Daemon, MAX_DEVICES, Pairing, State, chat, is_lan, random};

const PATH: &str = "/flux-mobile/v1";
const MAX_CONNECTIONS: usize = 16;
const MAX_REQUEST: usize = 64 * 1024;
const MAX_RESPONSE: usize = 1024 * 1024;
const IO_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(8);

#[cfg(test)]
mod tests;

pub(super) fn encode(bytes: impl AsRef<[u8]>) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

pub(super) fn decode(value: &str) -> Result<Vec<u8>> {
    Ok(URL_SAFE_NO_PAD.decode(value)?)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
    client: String,
    sealed: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Payload {
    challenge: String,
    request: chat::Request,
}

pub(super) async fn listen(daemon: Weak<Daemon>, listener: TcpListener, generation: u64) {
    let mut connections = JoinSet::new();
    let mut maintenance = tokio::time::interval(std::time::Duration::from_secs(30));
    loop {
        tokio::select! {
            biased;
            _ = connections.join_next(), if !connections.is_empty() => {}
            _ = maintenance.tick() => {
                let Some(daemon) = daemon.upgrade() else { break };
                let mut state = daemon.mobile.0.lock().await;
                if state.generation == generation { state.uploads.expire(); state.media.expire(); }
            }
            result = listener.accept() => {
                let Ok((stream, peer)) = result else {
                    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
                    continue;
                };
                let permitted = |ip| matches!(ip, IpAddr::V4(ip) if is_lan(ip));
                if connections.len() < MAX_CONNECTIONS && permitted(peer.ip())
                    && stream.local_addr().is_ok_and(|local| permitted(local.ip()))
                {
                    let daemon = daemon.clone();
                    connections.spawn(async move { let _ = serve(daemon, stream, generation).await; });
                }
            }
        }
    }
}

async fn serve(daemon: Weak<Daemon>, stream: TcpStream, generation: u64) -> Result<()> {
    let config = WebSocketConfig::default()
        .max_frame_size(Some(MAX_REQUEST))
        .max_message_size(Some(MAX_REQUEST));
    let check_path = |request: &Upgrade, response: Response| {
        if request
            .uri()
            .path_and_query()
            .is_some_and(|path| path.as_str() == PATH)
        {
            Ok(response)
        } else {
            let mut error = ErrorResponse::new(None);
            *error.status_mut() = tokio_tungstenite::tungstenite::http::StatusCode::NOT_FOUND;
            Err(error)
        }
    };
    let (mut socket, challenge, envelope) = timeout(IO_TIMEOUT, async {
        let mut socket = accept_hdr_async_with_config(stream, check_path, Some(config)).await?;
        let challenge = encode(random::<32>());
        socket.send(Message::text(&challenge)).await?;
        let message = socket.next().await.context("Disconnected")??;
        let Message::Text(message) = message else {
            anyhow::bail!("Text frame required")
        };
        let envelope = serde_json::from_str(&message)?;
        Ok::<_, anyhow::Error>((socket, challenge, envelope))
    })
    .await??;

    let daemon = daemon.upgrade().context("Desktop closed")?;
    let response = tokio::task::spawn_blocking(move || {
        let mut state = daemon.mobile.0.blocking_lock();
        ensure!(state.generation == generation, "Listener restarted");
        state.exchange(&daemon, &challenge, envelope)
    })
    .await??;
    timeout(IO_TIMEOUT, socket.send(Message::text(response))).await??;
    Ok(())
}

impl State {
    fn exchange(
        &mut self,
        daemon: &Arc<Daemon>,
        challenge: &str,
        envelope: Envelope,
    ) -> Result<String> {
        let key = self.key.as_ref().context("Bridge disabled")?;
        let bytes: [u8; 32] = decode(&envelope.client)?
            .try_into()
            .map_err(|_| anyhow::anyhow!("Invalid public key"))?;
        // RFC 7748: reject low-order inputs before constructing a NaCl box.
        ensure!(
            MontgomeryPoint(bytes).mul_clamped([0; 32]) != MontgomeryPoint([0; 32]),
            "Invalid public key"
        );
        let cipher = SalsaBox::new(&PublicKey::from(bytes), key);
        let packet = decode(&envelope.sealed)?;
        ensure!(
            packet.len() >= 24 + 16 && packet[0] == 0,
            "Invalid request frame"
        );
        let plain = cipher
            .decrypt(Nonce::from_slice(&packet[..24]), &packet[24..])
            .map_err(|_| anyhow::anyhow!("Invalid authentication"))?;
        let payload: Payload = serde_json::from_slice(&plain)?;
        ensure!(payload.challenge == challenge, "Wrong challenge");

        self.expire_pairing();
        let result = self.dispatch(daemon, &envelope.client, payload.request);
        let response = match result {
            Ok(result) => json!({"challenge": challenge, "result": result}),
            Err(code) => json!({"challenge": challenge, "error": code}),
        };
        let mut nonce = random::<24>();
        nonce[0] = 1;
        let mut plain = serde_json::to_vec(&response)?;
        if plain.len() > MAX_RESPONSE {
            plain = serde_json::to_vec(
                &json!({"challenge": challenge, "error": "response_too_large"}),
            )?;
        }
        let sealed = cipher
            .encrypt(Nonce::from_slice(&nonce), plain.as_slice())
            .map_err(|_| anyhow::anyhow!("Could not encrypt response"))?;
        Ok(encode([nonce.as_slice(), &sealed].concat()))
    }

    fn dispatch(
        &mut self,
        daemon: &Arc<Daemon>,
        client: &str,
        request: chat::Request,
    ) -> Result<Value, &'static str> {
        use chat::Request;
        let authorized = daemon
            .db()
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM mobile_devices WHERE id = ?1)",
                [client],
                |row| row.get::<_, bool>(0),
            )
            .map_err(|_| "internal_error")?;

        match request {
            Request::Status => {
                let status = if authorized {
                    "authorized"
                } else if matches!(&self.pairing, Some(Pairing::Pending { device, .. }) if device == client)
                {
                    "pending"
                } else {
                    "unauthorized"
                };
                Ok(json!({"status": status}))
            }
            Request::Pair { ticket } => {
                let Some(Pairing::Invite {
                    ticket: expected,
                    deadline,
                    ..
                }) = &self.pairing
                else {
                    return Err("invite_unavailable");
                };
                if !bool::from(ticket.as_bytes().ct_eq(expected.as_bytes())) {
                    return Err("invite_unavailable");
                }
                if !authorized
                    && self.devices(daemon).map_err(|_| "internal_error")?.len() >= MAX_DEVICES
                {
                    return Err("device_limit");
                }
                let code = random::<3>()
                    .iter()
                    .map(|byte| format!("{byte:02X}"))
                    .collect::<String>();
                self.pairing = Some(Pairing::Pending {
                    id: encode(random::<16>()),
                    device: client.to_owned(),
                    code: code.clone(),
                    deadline: *deadline,
                });
                Ok(json!({"code": code}))
            }
            _ if !authorized => Err("unauthorized"),
            request => {
                self.uploads.expire();
                chat::call(daemon, &mut self.uploads, &mut self.media, client, request).map_err(
                    |error| match error.to_string().as_str() {
                        "create_failed" => "create_failed",
                        "invalid_prompt" => "invalid_prompt",
                        "prompt_failed" => "prompt_failed",
                        "inactive_chat" => "inactive_chat",
                        "turn_failed" => "turn_failed",
                        "permission_failed" => "permission_failed",
                        "mode_failed" => "mode_failed",
                        "config_failed" => "config_failed",
                        "chat_limit" => "chat_limit",
                        "invalid_cursor" => "invalid_cursor",
                        "history_changed" => "history_changed",
                        "invalid_attachment" => "invalid_attachment",
                        "invalid_image" => "invalid_image",
                        "attachment_limit" => "attachment_limit",
                        "question_failed" => "question_failed",
                        _ => "internal_error",
                    },
                )
            }
        }
    }
}
