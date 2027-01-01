//! Threads que falam com o daemon; a interface nunca bloqueia no socket.

use std::{
    io,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::Duration,
};

use flux_client::Client;
use flux_protocol::ipc::Stream as UnixStream;
use flux_protocol::{read_frame, write_frame};
use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use serde_json::Value;

use super::browser::Shot;

pub(super) fn zeroize_json(val: &mut Value) {
    match val {
        Value::String(s) => crate::blocks::credentials::zeroize_string(s),
        Value::Array(arr) => arr.iter_mut().for_each(zeroize_json),
        Value::Object(map) => map.values_mut().for_each(zeroize_json),
        _ => {}
    }
}

pub enum Event {
    Connected { privileged: bool },
    Disconnected(Option<String>),
    Message(Value),
    Frame(Arc<Mutex<Option<Shot>>>),
}

pub struct Link {
    outgoing: mpsc::Sender<Value>,
    browser_watching: Arc<AtomicBool>,
    #[cfg(test)]
    captured: Arc<Mutex<Vec<Value>>>,
}

impl Link {
    pub fn start() -> (Self, UnboundedReceiver<Event>) {
        let (events, receiver) = unbounded();
        let (outgoing, pending) = mpsc::channel::<Value>();
        let writer: Arc<Mutex<Option<UnixStream>>> = Arc::default();
        let browser_watching = Arc::new(AtomicBool::new(false));

        let shared = Arc::clone(&writer);
        thread::spawn(move || {
            for mut message in pending {
                let sensitive = matches!(
                    message["method"].as_str(),
                    Some("vault.create" | "vault.resolve_approval" | "acp.submit_credentials")
                );
                let mut stream = shared.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(stream) = stream.as_mut() {
                    let mut encoded = message.to_string();
                    // Falha de escrita aparece como desconexão na leitura.
                    let _ = write_frame(stream, encoded.as_bytes());
                    if sensitive {
                        crate::blocks::credentials::zeroize_string(&mut encoded);
                    }
                }
                if sensitive {
                    zeroize_json(&mut message);
                }
            }
        });
        // Testes de layout criam um `Store` sem tocar no daemon do usuário.
        if !cfg!(test) {
            let watching = Arc::clone(&browser_watching);
            thread::spawn(move || run(&events, &writer, &watching));
        }
        (
            Self {
                outgoing,
                browser_watching,
                #[cfg(test)]
                captured: Arc::default(),
            },
            receiver,
        )
    }

    pub fn set_browser_watching(&self, watching: bool) {
        self.browser_watching.store(watching, Ordering::Relaxed);
    }

    #[cfg(test)]
    pub fn is_browser_watching(&self) -> bool {
        self.browser_watching.load(Ordering::Relaxed)
    }

    pub fn send(&self, message: Value) {
        #[cfg(test)]
        {
            self.captured
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(message.clone());
        }
        let _ = self.outgoing.send(message);
    }

    #[cfg(test)]
    pub fn take_captured(&self) -> Vec<Value> {
        std::mem::take(&mut *self.captured.lock().unwrap_or_else(|e| e.into_inner()))
    }
}

fn run(
    events: &UnboundedSender<Event>,
    writer: &Mutex<Option<UnixStream>>,
    browser_watching: &AtomicBool,
) {
    let mut wait = Duration::from_millis(250);
    while !events.is_closed() {
        let error = match Client::connect_as_ui() {
            Ok((mut client, privileged)) => {
                wait = Duration::from_millis(250);
                match session(&mut client, privileged, events, writer, browser_watching) {
                    Ok(()) => return,
                    Err(_) => None,
                }
            }
            Err(error) => Some(format!("{error:#}")),
        };
        *writer.lock().unwrap_or_else(|e| e.into_inner()) = None;
        let _ = events.unbounded_send(Event::Disconnected(error));
        thread::sleep(wait);
        wait = (wait * 2).min(Duration::from_secs(5));
    }
}

fn session(
    client: &mut Client,
    privileged: bool,
    events: &UnboundedSender<Event>,
    writer: &Mutex<Option<UnixStream>>,
    browser_watching: &AtomicBool,
) -> io::Result<()> {
    *writer.lock().unwrap_or_else(|e| e.into_inner()) = Some(client.stream.try_clone()?);
    let _ = events.unbounded_send(Event::Connected { privileged });
    // Um único quadro pendente mesmo se a janela parar de redesenhar.
    let latest = Arc::new(Mutex::new(None));
    loop {
        let mut raw = read_frame(&mut client.stream)?;
        let parsed = serde_json::from_slice::<Value>(&raw);
        for b in &mut raw {
            unsafe { std::ptr::write_volatile(b, 0) };
        }
        std::sync::atomic::compiler_fence(Ordering::SeqCst);
        let message: Value = parsed?;
        let event = if message["method"] == "browser.frame" {
            // Não decodifica JPEG quando o painel do navegador está oculto/desativado.
            if !browser_watching.load(Ordering::Relaxed) {
                continue;
            }
            let Some(shot) = Shot::decode(&message["params"]) else {
                continue;
            };
            let previous = latest
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .replace(shot);
            if previous.is_some() {
                continue;
            }
            Event::Frame(latest.clone())
        } else {
            Event::Message(message)
        };
        if events.unbounded_send(event).is_err() {
            return Ok(());
        }
    }
}
