//! Conexão com o daemon, iniciando-o quando ausente. Usada pela CLI e pelo app.

use std::{
    os::unix::{net::UnixStream, process::CommandExt},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};
use flux_protocol::{PROTOCOL_VERSION, read_frame, write_frame};
use serde_json::{Value, json};

pub struct Client {
    pub stream: UnixStream,
    next_id: u64,
}

fn socket() -> Result<std::path::PathBuf> {
    flux_protocol::socket_path().context("diretório de runtime não encontrado")
}

impl Client {
    /// Conecta apenas se o daemon já estiver rodando.
    pub fn running() -> Result<Option<Self>> {
        let Ok(stream) = UnixStream::connect(socket()?) else {
            return Ok(None);
        };
        let mut client = Self { stream, next_id: 0 };
        client.hello(Duration::from_secs(5))?;
        Ok(Some(client))
    }

    pub fn connect() -> Result<Self> {
        if let Some(client) = Self::running()? {
            return Ok(client);
        }
        start_daemon(None)?;
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if let Some(client) = Self::running()? {
                return Ok(client);
            }
            thread::sleep(Duration::from_millis(25));
        }
        bail!("o daemon não respondeu em 5 s")
    }

    /// Conecta como UI (`flux-app`). Se o daemon ainda não estiver rodando, cria um
    /// `socketpair` anônimo herdado (`--ui-fd`) inacessível a outros processos.
    /// Se o daemon já estiver ativo, reconecta pelo socket compartilhado sem privilégio de UI
    /// (retorna `privileged = false`).
    pub fn connect_as_ui() -> Result<(Self, bool)> {
        if let Some(client) = Self::running()? {
            return Ok((client, false));
        }
        #[cfg(unix)]
        {
            use std::os::unix::io::AsRawFd;
            // Se um daemon anterior estiver encerrando e ainda segurar o lock por alguns ms,
            // tenta novamente até o prazo em vez de falhar na primeira corrida.
            let deadline = Instant::now() + Duration::from_secs(5);
            let mut last_err: Option<anyhow::Error> = None;
            while Instant::now() < deadline {
                if let Some(client) = Self::running()? {
                    return Ok((client, false));
                }
                let (ui_end, daemon_end) = UnixStream::pair()?;
                let daemon_fd = daemon_end.as_raw_fd();
                // Mantém FD_CLOEXEC ativo no pai para impedir herança por fork/exec concorrentes.
                // A flag é limpa somente dentro do `pre_exec` do filho `flux-daemon`.
                start_daemon(Some(daemon_fd))?;
                drop(daemon_end);
                let mut client = Self {
                    stream: ui_end,
                    next_id: 0,
                };
                match client.hello(Duration::from_secs(2)) {
                    Ok(()) => return Ok((client, true)),
                    Err(err) => {
                        last_err = Some(err);
                        thread::sleep(Duration::from_millis(50));
                    }
                }
            }
            return Err(last_err.unwrap_or_else(|| anyhow::anyhow!("o daemon não respondeu em 5 s")));
        }
        #[cfg(not(unix))]
        {
            Ok((Self::connect()?, false))
        }
    }

    pub fn send(&mut self, method: &str, params: Value) -> Result<u64> {
        self.next_id += 1;
        let request =
            json!({"jsonrpc": "2.0", "id": self.next_id, "method": method, "params": params});
        write_frame(&mut self.stream, request.to_string().as_bytes())?;
        Ok(self.next_id)
    }

    fn hello(&mut self, timeout: Duration) -> Result<()> {
        self.stream.set_read_timeout(Some(timeout))?;
        self.stream.set_write_timeout(Some(timeout))?;
        let result = self.call("daemon.hello", json!({"protocol_version": PROTOCOL_VERSION}));
        self.stream.set_read_timeout(None)?;
        self.stream.set_write_timeout(None)?;
        result.map(|_| ())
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stalled_handshake_times_out_without_persisting_timeout() {
        let (stream, peer) = UnixStream::pair().unwrap();
        let mut client = Client { stream, next_id: 0 };
        let start = Instant::now();
        let error = client.hello(Duration::from_millis(50)).unwrap_err();
        eprintln!("handshake sem resposta: {error:#}");
        assert!(start.elapsed() < Duration::from_secs(1));
        assert_eq!(client.stream.read_timeout().unwrap(), None);
        assert_eq!(client.stream.write_timeout().unwrap(), None);
        drop(peer);
    }
}

/// Sobe o binário vizinho em outra sessão, para sobreviver ao fim do terminal.
fn start_daemon(ui_fd: Option<i32>) -> Result<()> {
    let binary = std::env::current_exe()?.with_file_name("flux-daemon");
    let mut command = Command::new(&binary);
    if let Some(fd) = ui_fd {
        command.args(["--ui-fd", &fd.to_string()]);
    }
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // SAFETY: `setsid` e `fcntl(FD_CLOEXEC)` são async-signal-safe entre fork e exec.
    unsafe {
        command.pre_exec(move || {
            libc::setsid();
            if let Some(fd) = ui_fd {
                let flags = libc::fcntl(fd, libc::F_GETFD);
                if flags < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                if libc::fcntl(fd, libc::F_SETFD, flags & !libc::FD_CLOEXEC) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
            }
            Ok(())
        });
    }
    command
        .spawn()
        .with_context(|| format!("iniciar {}", binary.display()))?;
    Ok(())
}
