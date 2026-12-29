//! Conexão com o daemon, iniciando-o quando ausente. Usada pela CLI e pelo app.

use std::{
    io,
    os::unix::{net::UnixStream, process::CommandExt},
    path::Path,
    process::{Child, Command, Stdio},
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

/// Colhe o processo filho em background para evitar zumbis sem bloquear o app ou daemon.
fn reap_in_background(mut child: Child) {
    let _ = thread::Builder::new()
        .name("flux-daemon-reaper".into())
        .spawn(move || {
            let _ = child.wait();
        });
}

fn is_transient_io(err: &io::Error) -> bool {
    matches!(
        err.kind(),
        io::ErrorKind::NotFound
            | io::ErrorKind::ConnectionRefused
            | io::ErrorKind::ConnectionReset
            | io::ErrorKind::ConnectionAborted
            | io::ErrorKind::BrokenPipe
            | io::ErrorKind::UnexpectedEof
            | io::ErrorKind::TimedOut
            | io::ErrorKind::WouldBlock
    )
}

fn is_incompatible_error(err: &anyhow::Error) -> bool {
    err.to_string().contains("incompatível")
}

enum RunningAttempt {
    Connected(Client),
    AbsentOrTransient(Option<anyhow::Error>),
    Fatal(anyhow::Error),
}

fn try_connect_running(sock: &Path, timeout: Duration) -> RunningAttempt {
    let stream = match UnixStream::connect(sock) {
        Ok(s) => s,
        Err(err) if is_transient_io(&err) => return RunningAttempt::AbsentOrTransient(None),
        Err(err) => return RunningAttempt::Fatal(err.into()),
    };
    let mut client = Client { stream, next_id: 0 };
    match client.hello(timeout) {
        Ok(()) => RunningAttempt::Connected(client),
        Err(err) if is_incompatible_error(&err) => RunningAttempt::Fatal(err),
        Err(err) => {
            let transient = err
                .downcast_ref::<io::Error>()
                .is_some_and(is_transient_io);
            if transient {
                RunningAttempt::AbsentOrTransient(Some(err))
            } else {
                // Erro ao ler/fechar handshake durante shutdown (EOF, frame truncado etc.)
                RunningAttempt::AbsentOrTransient(Some(err))
            }
        }
    }
}

enum UiHelloOutcome {
    Ready,
    /// O filho saiu antes de responder (já colhido por `try_wait` quando possível).
    ChildExited(Option<anyhow::Error>),
    /// Timeout global atingido com o filho ainda vivo (repassado ao reaper em background).
    TimedOut(anyhow::Error),
    Fatal(anyhow::Error),
}

fn wait_for_ui_hello(
    client: &mut Client,
    child: &mut Child,
    deadline: Instant,
) -> UiHelloOutcome {
    let id = match client.send("daemon.hello", json!({"protocol_version": PROTOCOL_VERSION})) {
        Ok(id) => id,
        Err(err) => {
            let _ = child.try_wait();
            return UiHelloOutcome::ChildExited(Some(err));
        }
    };

    loop {
        let now = Instant::now();
        if now >= deadline {
            let _ = client.stream.set_read_timeout(None);
            let _ = client.stream.set_write_timeout(None);
            return UiHelloOutcome::TimedOut(anyhow::anyhow!(
                "o daemon iniciado com --ui-fd não respondeu ao handshake dentro do prazo"
            ));
        }
        let slice = (deadline - now).min(Duration::from_millis(100));
        let _ = client.stream.set_read_timeout(Some(slice));
        match read_frame(&mut client.stream) {
            Ok(bytes) => {
                let message: Value = match serde_json::from_slice(&bytes) {
                    Ok(v) => v,
                    Err(err) => return UiHelloOutcome::Fatal(err.into()),
                };
                if message["id"] != id {
                    continue;
                }
                let _ = client.stream.set_read_timeout(None);
                let _ = client.stream.set_write_timeout(None);
                if let Some(error) = message.get("error") {
                    let msg = error["message"]
                        .as_str()
                        .unwrap_or("erro no daemon")
                        .to_owned();
                    let err = anyhow::anyhow!(msg);
                    if is_incompatible_error(&err) {
                        return UiHelloOutcome::Fatal(err);
                    }
                    return UiHelloOutcome::ChildExited(Some(err));
                }
                return UiHelloOutcome::Ready;
            }
            Err(err) if matches!(err.kind(), io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock) => {
                match child.try_wait() {
                    Ok(Some(_status)) => {
                        let _ = client.stream.set_read_timeout(None);
                        return UiHelloOutcome::ChildExited(None);
                    }
                    Ok(None) => continue,
                    Err(wait_err) => {
                        let _ = client.stream.set_read_timeout(None);
                        return UiHelloOutcome::Fatal(wait_err.into());
                    }
                }
            }
            Err(err) => {
                let _ = client.stream.set_read_timeout(None);
                // Garante coleta rápida caso o processo já tenha fechado o pipe ao sair.
                let _ = child.try_wait();
                return UiHelloOutcome::ChildExited(Some(err.into()));
            }
        }
    }
}

impl Client {
    /// Conecta apenas se o daemon já estiver rodando.
    pub fn running() -> Result<Option<Self>> {
        match try_connect_running(&socket()?, Duration::from_secs(5)) {
            RunningAttempt::Connected(client) => Ok(Some(client)),
            RunningAttempt::AbsentOrTransient(None) => Ok(None),
            RunningAttempt::AbsentOrTransient(Some(err)) | RunningAttempt::Fatal(err) => Err(err),
        }
    }

    pub fn connect() -> Result<Self> {
        let sock = socket()?;
        let binary = std::env::current_exe()?.with_file_name("flux-daemon");
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut child: Option<Child> = None;
        let mut last_err: Option<anyhow::Error> = None;

        while Instant::now() < deadline {
            match try_connect_running(&sock, Duration::from_millis(500)) {
                RunningAttempt::Connected(client) => {
                    if let Some(c) = child.take() {
                        reap_in_background(c);
                    }
                    return Ok(client);
                }
                RunningAttempt::Fatal(err) => {
                    if let Some(c) = child.take() {
                        reap_in_background(c);
                    }
                    return Err(err);
                }
                RunningAttempt::AbsentOrTransient(err) => {
                    if err.is_some() {
                        last_err = err;
                    }
                }
            }

            let still_alive = match child.as_mut() {
                Some(c) => matches!(c.try_wait(), Ok(None)),
                None => false,
            };
            if !still_alive {
                child = Some(start_daemon(&binary, None)?);
            }
            thread::sleep(Duration::from_millis(25));
        }

        if let Some(c) = child.take() {
            reap_in_background(c);
        }
        Err(last_err.unwrap_or_else(|| anyhow::anyhow!("o daemon não respondeu em 10 s")))
    }

    /// Conecta como UI (`flux-app`). Se o daemon ainda não estiver rodando, cria um
    /// `socketpair` anônimo herdado (`--ui-fd`) inacessível a outros processos.
    /// Aguarda o `hello` no próprio `--ui-fd` enquanto o processo filho estiver vivo
    /// (evitando duplicar daemons ou perder privilégio durante `plugins.discover`).
    /// Se o daemon já estiver ativo, reconecta pelo socket compartilhado sem privilégio de UI
    /// (retorna `privileged = false`).
    pub fn connect_as_ui() -> Result<(Self, bool)> {
        let binary = std::env::current_exe()?.with_file_name("flux-daemon");
        Self::connect_as_ui_with_binary(&binary, Duration::from_secs(10))
    }

    /// Variante parametrizada por binário e prazo (usada também em testes reais de IPC/retry).
    pub fn connect_as_ui_with_binary(binary: &Path, timeout: Duration) -> Result<(Self, bool)> {
        let sock = socket()?;
        let deadline = Instant::now() + timeout;
        let mut last_err: Option<anyhow::Error> = None;

        #[cfg(unix)]
        {
            use std::os::unix::io::AsRawFd;
            while Instant::now() < deadline {
                // Erros transitórios de shutdown (EOF/reset/refused) não abortam o retry.
                match try_connect_running(&sock, Duration::from_millis(400)) {
                    RunningAttempt::Connected(client) => return Ok((client, false)),
                    RunningAttempt::Fatal(err) => return Err(err),
                    RunningAttempt::AbsentOrTransient(err) => {
                        if err.is_some() {
                            last_err = err;
                        }
                    }
                }

                let (ui_end, daemon_end) = UnixStream::pair()?;
                let daemon_fd = daemon_end.as_raw_fd();
                // Mantém FD_CLOEXEC ativo no pai; a flag é limpa só no `pre_exec` do filho.
                let mut child = start_daemon(binary, Some(daemon_fd))?;
                drop(daemon_end);
                let mut client = Client {
                    stream: ui_end,
                    next_id: 0,
                };
                match wait_for_ui_hello(&mut client, &mut child, deadline) {
                    UiHelloOutcome::Ready => {
                        // Daemon sobrevive ao app; colher em thread dedicada evita zumbi sem bloquear.
                        reap_in_background(child);
                        return Ok((client, true));
                    }
                    UiHelloOutcome::ChildExited(err) => {
                        // Garante coleta mesmo se o pipe fechou milissegundos antes do exit final.
                        if matches!(child.try_wait(), Ok(None)) {
                            reap_in_background(child);
                        }
                        if err.is_some() {
                            last_err = err;
                        }
                        thread::sleep(Duration::from_millis(40));
                    }
                    UiHelloOutcome::TimedOut(err) => {
                        reap_in_background(child);
                        return Err(err);
                    }
                    UiHelloOutcome::Fatal(err) => {
                        reap_in_background(child);
                        return Err(err);
                    }
                }
            }
            Err(last_err.unwrap_or_else(|| {
                anyhow::anyhow!("o daemon não respondeu em {:.1} s", timeout.as_secs_f32())
            }))
        }
        #[cfg(not(unix))]
        {
            let _ = (binary, timeout, deadline, last_err);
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

/// Sobe o binário em outra sessão, devolvendo o `Child` para coleta/monitoramento.
fn start_daemon(binary: &Path, ui_fd: Option<i32>) -> Result<Child> {
    let mut command = Command::new(binary);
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
        .with_context(|| format!("iniciar {}", binary.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixListener;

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

    #[test]
    fn try_connect_running_treats_eof_and_reset_as_transient() {
        let dir = tempfile::tempdir().unwrap();
        let sock = dir.path().join("daemon.sock");
        let listener = UnixListener::bind(&sock).unwrap();
        let server = thread::spawn(move || {
            // Aceita conexão e fecha imediatamente (simula EOF durante shutdown).
            let (conn, _) = listener.accept().unwrap();
            drop(conn);
        });
        match try_connect_running(&sock, Duration::from_millis(200)) {
            RunningAttempt::AbsentOrTransient(_) => {}
            other => panic!(
                "esperava AbsentOrTransient em EOF durante shutdown, recebeu {}",
                match other {
                    RunningAttempt::Connected(_) => "Connected",
                    RunningAttempt::Fatal(_) => "Fatal",
                    RunningAttempt::AbsentOrTransient(_) => unreachable!(),
                }
            ),
        }
        server.join().unwrap();
    }

    #[test]
    fn wait_for_ui_hello_waits_for_slow_child_and_reaps_early_exit() {
        // 1) Processo lento (simula `plugins.discover`): espera no mesmo `--ui-fd` sem cair no socket público.
        let (ui_end, daemon_end) = UnixStream::pair().unwrap();
        let mut slow_child = Command::new("sleep").arg("2").spawn().unwrap();
        let mut peer = daemon_end;
        let responder = thread::spawn(move || {
            let req: Value = serde_json::from_slice(&read_frame(&mut peer).unwrap()).unwrap();
            thread::sleep(Duration::from_millis(350));
            let resp = json!({"jsonrpc": "2.0", "id": req["id"], "result": {"protocol_version": PROTOCOL_VERSION}});
            write_frame(&mut peer, resp.to_string().as_bytes()).unwrap();
        });
        let mut client = Client {
            stream: ui_end,
            next_id: 0,
        };
        let outcome = wait_for_ui_hello(
            &mut client,
            &mut slow_child,
            Instant::now() + Duration::from_secs(2),
        );
        assert!(matches!(outcome, UiHelloOutcome::Ready));
        let _ = slow_child.kill();
        let _ = slow_child.wait();
        responder.join().unwrap();

        // 2) Filho que sai imediatamente (simula contenção de lock) é colhido sem zumbi.
        let (ui_end2, daemon_end2) = UnixStream::pair().unwrap();
        let mut exiting_child = Command::new("true").spawn().unwrap();
        let mut client2 = Client {
            stream: ui_end2,
            next_id: 0,
        };
        drop(daemon_end2);
        let outcome2 = wait_for_ui_hello(
            &mut client2,
            &mut exiting_child,
            Instant::now() + Duration::from_secs(1),
        );
        assert!(matches!(outcome2, UiHelloOutcome::ChildExited(_)));
        // `try_wait` após `ChildExited` não deve deixar o processo zumbi.
        let deadline = Instant::now() + Duration::from_millis(500);
        while matches!(exiting_child.try_wait(), Ok(None)) && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
        assert!(
            matches!(exiting_child.try_wait(), Ok(Some(_)) | Err(_)),
            "filho saiu e não foi colhido"
        );
    }
}
