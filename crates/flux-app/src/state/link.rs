//! Threads que falam com o daemon; a interface nunca bloqueia no socket.

use std::{
    io,
    os::unix::net::UnixStream,
    sync::{Arc, Mutex, mpsc},
    thread,
    time::Duration,
};

use flux_client::Client;
use flux_protocol::{read_frame, write_frame};
use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use serde_json::Value;

pub enum Event {
    Connected,
    Disconnected(Option<String>),
    Message(Value),
}

pub struct Link {
    outgoing: mpsc::Sender<Value>,
}

impl Link {
    pub fn start() -> (Self, UnboundedReceiver<Event>) {
        let (events, receiver) = unbounded();
        let (outgoing, pending) = mpsc::channel::<Value>();
        let writer: Arc<Mutex<Option<UnixStream>>> = Arc::default();

        let shared = Arc::clone(&writer);
        thread::spawn(move || {
            for message in pending {
                let mut stream = shared.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(stream) = stream.as_mut() {
                    // Falha de escrita aparece como desconexão na leitura.
                    let _ = write_frame(stream, message.to_string().as_bytes());
                }
            }
        });
        // Testes de layout criam um `Store` sem tocar no daemon do usuário.
        if !cfg!(test) {
            thread::spawn(move || run(&events, &writer));
        }
        (Self { outgoing }, receiver)
    }

    pub fn send(&self, message: Value) {
        let _ = self.outgoing.send(message);
    }
}

fn run(events: &UnboundedSender<Event>, writer: &Mutex<Option<UnixStream>>) {
    let mut wait = Duration::from_millis(250);
    while !events.is_closed() {
        let error = match Client::connect() {
            Ok(mut client) => {
                wait = Duration::from_millis(250);
                match session(&mut client, events, writer) {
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
    events: &UnboundedSender<Event>,
    writer: &Mutex<Option<UnixStream>>,
) -> io::Result<()> {
    *writer.lock().unwrap_or_else(|e| e.into_inner()) = Some(client.stream.try_clone()?);
    let _ = events.unbounded_send(Event::Connected);
    loop {
        let message = serde_json::from_slice(&read_frame(&mut client.stream)?)?;
        if events.unbounded_send(Event::Message(message)).is_err() {
            return Ok(());
        }
    }
}
