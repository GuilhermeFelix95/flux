//! Conexão com o daemon, iniciando-o quando ausente. Usada pela CLI e pelo app.

use std::{
    os::unix::{net::UnixStream, process::CommandExt},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};
use luna_protocol::{PROTOCOL_VERSION, read_frame, write_frame};
use serde_json::{Value, json};

pub struct Client {
    pub stream: UnixStream,
    next_id: u64,
}

fn socket() -> Result<std::path::PathBuf> {
    luna_protocol::socket_path().context("diretório de runtime não encontrado")
}

impl Client {
    /// Conecta apenas se o daemon já estiver rodando.
    pub fn running() -> Result<Option<Self>> {
        let Ok(stream) = UnixStream::connect(socket()?) else {
            return Ok(None);
        };
        let mut client = Self { stream, next_id: 0 };
        client.call(
            "daemon.hello",
            json!({"protocol_version": PROTOCOL_VERSION}),
        )?;
        Ok(Some(client))
    }

    pub fn connect() -> Result<Self> {
        if let Some(client) = Self::running()? {
            return Ok(client);
        }
        start_daemon()?;
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if let Some(client) = Self::running()? {
                return Ok(client);
            }
            thread::sleep(Duration::from_millis(25));
        }
        bail!("o daemon não respondeu em 5 s")
    }

    pub fn send(&mut self, method: &str, params: Value) -> Result<u64> {
        self.next_id += 1;
        let request =
            json!({"jsonrpc": "2.0", "id": self.next_id, "method": method, "params": params});
        write_frame(&mut self.stream, request.to_string().as_bytes())?;
        Ok(self.next_id)
    }

    pub fn call(&mut self, method: &str, params: Value) -> Result<Value> {
        let id = self.send(method, params)?;
        loop {
            let mut message: Value = serde_json::from_slice(&read_frame(&mut self.stream)?)?;
            if message["id"] != id {
                continue;
            }
            if let Some(error) = message.get("error") {
                bail!("{}", error["message"].as_str().unwrap_or("erro no daemon"));
            }
            return Ok(message["result"].take());
        }
    }
}

/// Sobe o binário vizinho em outra sessão, para sobreviver ao fim do terminal.
fn start_daemon() -> Result<()> {
    let binary = std::env::current_exe()?.with_file_name("luna-daemon");
    let mut command = Command::new(&binary);
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // SAFETY: `setsid` é seguro entre fork e exec.
    unsafe {
        command.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    command
        .spawn()
        .with_context(|| format!("iniciar {}", binary.display()))?;
    Ok(())
}
