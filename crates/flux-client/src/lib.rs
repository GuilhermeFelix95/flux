//! Conexão com o daemon, iniciando-o quando ausente. Usada pela CLI e pelo app.

use std::{
    io::{self, Read},
    os::unix::{net::UnixStream, process::CommandExt},
    path::Path,
    process::{Child, Command, Stdio},
    sync::{Mutex, OnceLock, mpsc},
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};
use flux_protocol::{MAX_FRAME, PROTOCOL_VERSION, read_frame, write_frame};
use serde_json::{Value, json};

pub struct Client {
    pub stream: UnixStream,
    next_id: u64,
}

fn socket() -> Result<std::path::PathBuf> {
    flux_protocol::socket_path().context("diretório de runtime não encontrado")
}

/// Leitor incremental de frames `u32 BE + payload UTF-8`.
/// Preserva bytes já lidos através de `TimedOut`, `WouldBlock` e `Interrupted`,
/// evitando dessincronização de framing em polling com timeouts curtos.
struct FrameReader {
    header: [u8; 4],
    header_read: usize,
    payload: Option<Vec<u8>>,
    payload_read: usize,
}

impl FrameReader {
    fn new() -> Self {
        Self {
            header: [0; 4],
            header_read: 0,
            payload: None,
            payload_read: 0,
        }
    }

    fn reset(&mut self) {
        self.header_read = 0;
        self.payload = None;
        self.payload_read = 0;
    }

    /// Tenta avançar a leitura de um frame completo.
    /// Retorna `Ok(Some(payload))` ao completar, `Ok(None)` em timeout/would-block,
    /// e `Err` em EOF, erro real de I/O ou frame maior que `MAX_FRAME`.
    fn poll_frame(&mut self, stream: &mut UnixStream) -> io::Result<Option<Vec<u8>>> {
        loop {
            if self.header_read < 4 {
                match stream.read(&mut self.header[self.header_read..]) {
                    Ok(0) => {
                        return Err(io::Error::new(
                            io::ErrorKind::UnexpectedEof,
                            "conexão encerrada durante cabeçalho do frame",
                        ));
                    }
                    Ok(n) => {
                        self.header_read += n;
                        if self.header_read < 4 {
                            continue;
                        }
                        let len = u32::from_be_bytes(self.header) as usize;
                        if len > MAX_FRAME {
                            self.reset();
                            return Err(io::Error::new(
                                io::ErrorKind::InvalidData,
                                format!("frame maior que o limite ({len} > {MAX_FRAME})"),
                            ));
                        }
                        self.payload = Some(vec![0; len]);
                        self.payload_read = 0;
                    }
                    Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                    Err(err)
                        if matches!(
                            err.kind(),
                            io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
                        ) =>
                    {
                        return Ok(None);
                    }
                    Err(err) => return Err(err),
                }
            }

            let Some(buf) = self.payload.as_mut() else {
                self.reset();
                continue;
            };
            if self.payload_read < buf.len() {
                match stream.read(&mut buf[self.payload_read..]) {
                    Ok(0) => {
                        return Err(io::Error::new(
                            io::ErrorKind::UnexpectedEof,
                            "conexão encerrada durante payload do frame",
                        ));
                    }
                    Ok(n) => {
                        self.payload_read += n;
                        if self.payload_read < buf.len() {
                            continue;
                        }
                    }
                    Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                    Err(err)
                        if matches!(
                            err.kind(),
                            io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
                        ) =>
                    {
                        return Ok(None);
                    }
                    Err(err) => return Err(err),
                }
            }

            let completed = self.payload.take().unwrap_or_default();
            self.reset();
            return Ok(Some(completed));
        }
    }
}

/// Único thread reaper compartilhado para evitar tempestade de threads em reconexões.
fn reap_child_with_fallback(mut child: Child) {
    if matches!(child.try_wait(), Ok(Some(_))) {
        return;
    }
    static REAPER: OnceLock<Mutex<Option<mpsc::Sender<Child>>>> = OnceLock::new();
    let slot = REAPER.get_or_init(|| Mutex::new(None));
    let mut guard = slot.lock().unwrap_or_else(|e| e.into_inner());
    let mut child_opt = Some(child);
    if let Some(tx) = guard.as_ref()
        && let Some(c) = child_opt.take()
    {
        match tx.send(c) {
            Ok(()) => return,
            Err(send_err) => child_opt = Some(send_err.0),
        }
    }
    let Some(c) = child_opt else {
        return;
    };
    let (tx, rx) = mpsc::channel::<Child>();
    if tx.send(c).is_ok() {
        let spawn_res = thread::Builder::new()
            .name("flux-daemon-reaper".into())
            .spawn(move || {
                let mut pending: Vec<Child> = Vec::new();
                loop {
                    let wait = if pending.is_empty() {
                        Duration::from_secs(60)
                    } else {
                        Duration::from_millis(50)
                    };
                    match rx.recv_timeout(wait) {
                        Ok(ch) => pending.push(ch),
                        Err(mpsc::RecvTimeoutError::Timeout) => {}
                        Err(mpsc::RecvTimeoutError::Disconnected) if pending.is_empty() => break,
                        Err(mpsc::RecvTimeoutError::Disconnected) => {}
                    }
                    pending.retain_mut(|ch| matches!(ch.try_wait(), Ok(None)));
                }
            });
        match spawn_res {
            Ok(_) => *guard = Some(tx),
            Err(err) => {
                // Não cria zumbi em tempestade: tenta coleta curta limitada e avisa.
                eprintln!("flux-client: falha ao iniciar thread reaper: {err}");
            }
        }
    }
}

fn is_absent_io(err: &io::Error) -> bool {
    matches!(
        err.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
    )
}

fn is_shutdown_io(err: &io::Error) -> bool {
    matches!(
        err.kind(),
        io::ErrorKind::ConnectionReset
            | io::ErrorKind::ConnectionAborted
            | io::ErrorKind::BrokenPipe
            | io::ErrorKind::UnexpectedEof
            | io::ErrorKind::Interrupted
    )
}

fn is_busy_io(err: &io::Error) -> bool {
    matches!(
        err.kind(),
        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
    )
}

fn is_incompatible_error(err: &anyhow::Error) -> bool {
    err.to_string().contains("incompatível")
}

enum RunningAttempt {
    Connected(Client),
    /// Daemon ausente (`NotFound` / `ConnectionRefused`).
    Absent,
    /// Daemon estava encerrando (EOF/reset/broken-pipe/EINTR).
    Transient(anyhow::Error),
    /// Socket existe e aceitou conexão, mas não concluiu `hello` no prazo (daemon ativo/ocupado).
    Busy(anyhow::Error),
    /// Erro real de protocolo, permissão ou JSON inválido.
    Fatal(anyhow::Error),
}

fn try_connect_running(sock: &Path, timeout: Duration) -> RunningAttempt {
    let stream = match UnixStream::connect(sock) {
        Ok(s) => s,
        Err(err) if is_absent_io(&err) => return RunningAttempt::Absent,
        Err(err) if is_shutdown_io(&err) => return RunningAttempt::Transient(err.into()),
        Err(err) if is_busy_io(&err) => return RunningAttempt::Busy(err.into()),
        Err(err) => return RunningAttempt::Fatal(err.into()),
    };
    let mut client = Client { stream, next_id: 0 };
    match client.hello(timeout) {
        Ok(()) => RunningAttempt::Connected(client),
        Err(err) if is_incompatible_error(&err) => RunningAttempt::Fatal(err),
        Err(err) => {
            if let Some(io_err) = err.downcast_ref::<io::Error>() {
                if is_busy_io(io_err) {
                    return RunningAttempt::Busy(err);
                }
                if is_shutdown_io(io_err) || is_absent_io(io_err) {
                    return RunningAttempt::Transient(err);
                }
                return RunningAttempt::Fatal(err);
            }
            RunningAttempt::Fatal(err)
        }
    }
}

enum UiHelloOutcome {
    Ready,
    /// O filho efetivamente saiu antes de responder (já colhido por `try_wait` quando possível).
    ChildExited(Option<anyhow::Error>),
    /// Timeout global atingido com o filho ainda vivo.
    TimedOut(anyhow::Error),
    /// Erro real de protocolo/JSON/frame (não retorna `ChildExited`, evitando fallback silencioso).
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
    let mut reader = FrameReader::new();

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
        match reader.poll_frame(&mut client.stream) {
            Ok(Some(bytes)) => {
                let message: Value = match serde_json::from_slice(&bytes) {
                    Ok(v) => v,
                    Err(err) => {
                        let _ = client.stream.set_read_timeout(None);
                        let _ = client.stream.set_write_timeout(None);
                        return UiHelloOutcome::Fatal(err.into());
                    }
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
                    return UiHelloOutcome::Fatal(anyhow::anyhow!(msg));
                }
                return UiHelloOutcome::Ready;
            }
            Ok(None) => match child.try_wait() {
                Ok(Some(_status)) => {
                    let _ = client.stream.set_read_timeout(None);
                    let _ = client.stream.set_write_timeout(None);
                    return UiHelloOutcome::ChildExited(None);
                }
                Ok(None) => continue,
                Err(wait_err) => {
                    let _ = client.stream.set_read_timeout(None);
                    let _ = client.stream.set_write_timeout(None);
                    return UiHelloOutcome::Fatal(wait_err.into());
                }
            },
            Err(err) if is_shutdown_io(&err) || is_absent_io(&err) => {
                let _ = client.stream.set_read_timeout(None);
                let _ = client.stream.set_write_timeout(None);
                let _ = child.try_wait();
                return UiHelloOutcome::ChildExited(Some(err.into()));
            }
            Err(err) => {
                let _ = client.stream.set_read_timeout(None);
                let _ = client.stream.set_write_timeout(None);
                return UiHelloOutcome::Fatal(err.into());
            }
        }
    }
}

impl Client {
    /// Conecta apenas se o daemon já estiver rodando.
    /// Não mascara socket ativo/ocupado (`Busy`) nem erro real como daemon ausente.
    pub fn running() -> Result<Option<Self>> {
        match try_connect_running(&socket()?, Duration::from_secs(5)) {
            RunningAttempt::Connected(client) => Ok(Some(client)),
            RunningAttempt::Absent => Ok(None),
            RunningAttempt::Transient(err)
            | RunningAttempt::Busy(err)
            | RunningAttempt::Fatal(err) => Err(err),
        }
    }

    pub fn connect() -> Result<Self> {
        let sock = socket()?;
        let binary = std::env::current_exe()?.with_file_name("flux-daemon");
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut child: Option<Child> = None;
        let mut last_err: Option<anyhow::Error> = None;

        while Instant::now() < deadline {
            let rem = deadline.saturating_duration_since(Instant::now());
            if rem.is_zero() {
                break;
            }
            match try_connect_running(&sock, rem.min(Duration::from_millis(500))) {
                RunningAttempt::Connected(client) => {
                    if let Some(c) = child.take() {
                        reap_child_with_fallback(c);
                    }
                    return Ok(client);
                }
                RunningAttempt::Fatal(err) => {
                    if let Some(c) = child.take() {
                        reap_child_with_fallback(c);
                    }
                    return Err(err);
                }
                RunningAttempt::Busy(err) => {
                    last_err = Some(err);
                    thread::sleep(Duration::from_millis(30));
                    continue;
                }
                RunningAttempt::Transient(err) => {
                    last_err = Some(err);
                }
                RunningAttempt::Absent => {}
            }

            if Instant::now() >= deadline {
                break;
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
            reap_child_with_fallback(c);
        }
        Err(last_err.unwrap_or_else(|| anyhow::anyhow!("o daemon não respondeu em 10 s")))
    }

    /// Conecta como UI (`flux-app`). Se o daemon ainda não estiver rodando, cria um
    /// `socketpair` anônimo herdado (`--ui-fd`) inacessível a outros processos.
    /// Aguarda o `hello` no próprio `--ui-fd` com leitor incremental de frames enquanto
    /// o filho estiver vivo, evitando duplicar daemons ou perder privilégio em startup lento.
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
                let rem = deadline.saturating_duration_since(Instant::now());
                if rem.is_zero() {
                    break;
                }
                match try_connect_running(&sock, rem.min(Duration::from_millis(400))) {
                    RunningAttempt::Connected(client) => return Ok((client, false)),
                    RunningAttempt::Fatal(err) => return Err(err),
                    RunningAttempt::Busy(err) => {
                        // Daemon existente está ativo/ocupado: NÃO cria daemon duplicado.
                        last_err = Some(err);
                        thread::sleep(rem.min(Duration::from_millis(40)));
                        continue;
                    }
                    RunningAttempt::Transient(err) => {
                        last_err = Some(err);
                        thread::sleep(rem.min(Duration::from_millis(30)));
                        continue;
                    }
                    RunningAttempt::Absent => {}
                }

                // Recheca o deadline antes de spawn para não criar daemon órfão após expirar.
                if Instant::now() >= deadline {
                    break;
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
                        reap_child_with_fallback(child);
                        return Ok((client, true));
                    }
                    UiHelloOutcome::ChildExited(err) => {
                        if matches!(child.try_wait(), Ok(None)) {
                            reap_child_with_fallback(child);
                        }
                        if err.is_some() {
                            last_err = err;
                        }
                        let rem = deadline.saturating_duration_since(Instant::now());
                        if rem.is_zero() {
                            break;
                        }
                        thread::sleep(rem.min(Duration::from_millis(40)));
                    }
                    UiHelloOutcome::TimedOut(err) | UiHelloOutcome::Fatal(err) => {
                        reap_child_with_fallback(child);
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
    use std::io::Write;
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
    fn try_connect_running_distinguishes_eof_busy_absent_and_protocol_error() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("missing.sock");
        assert!(matches!(
            try_connect_running(&missing, Duration::from_millis(100)),
            RunningAttempt::Absent
        ));

        // EOF durante shutdown -> Transient.
        let eof_sock = dir.path().join("eof.sock");
        let eof_listener = UnixListener::bind(&eof_sock).unwrap();
        let t_eof = thread::spawn(move || {
            let (conn, _) = eof_listener.accept().unwrap();
            drop(conn);
        });
        assert!(matches!(
            try_connect_running(&eof_sock, Duration::from_millis(200)),
            RunningAttempt::Transient(_)
        ));
        t_eof.join().unwrap();

        // Socket ativo sem responder dentro do timeout -> Busy (NÃO Absent!).
        let busy_sock = dir.path().join("busy.sock");
        let busy_listener = UnixListener::bind(&busy_sock).unwrap();
        let t_busy = thread::spawn(move || {
            let (_conn, _) = busy_listener.accept().unwrap();
            thread::sleep(Duration::from_millis(300));
        });
        assert!(matches!(
            try_connect_running(&busy_sock, Duration::from_millis(80)),
            RunningAttempt::Busy(_)
        ));
        t_busy.join().unwrap();

        // Erro explícito de protocolo -> Fatal.
        let err_sock = dir.path().join("proto.sock");
        let err_listener = UnixListener::bind(&err_sock).unwrap();
        let t_err = thread::spawn(move || {
            let (mut conn, _) = err_listener.accept().unwrap();
            let req: Value = serde_json::from_slice(&read_frame(&mut conn).unwrap()).unwrap();
            let resp = json!({
                "jsonrpc": "2.0",
                "id": req["id"],
                "error": {"code": -32000, "message": "protocolo 9.9 incompatível"}
            });
            write_frame(&mut conn, resp.to_string().as_bytes()).unwrap();
        });
        assert!(matches!(
            try_connect_running(&err_sock, Duration::from_millis(200)),
            RunningAttempt::Fatal(_)
        ));
        t_err.join().unwrap();
    }

    #[test]
    fn wait_for_ui_hello_handles_split_frame_across_poll_timeouts() {
        let (ui_end, mut daemon_end) = UnixStream::pair().unwrap();
        let mut slow_child = Command::new("sleep").arg("2").spawn().unwrap();
        let responder = thread::spawn(move || {
            let req: Value = serde_json::from_slice(&read_frame(&mut daemon_end).unwrap()).unwrap();
            let payload = json!({
                "jsonrpc": "2.0",
                "id": req["id"],
                "result": {"protocol_version": PROTOCOL_VERSION}
            })
            .to_string();
            let len_bytes = (payload.len() as u32).to_be_bytes();
            // Divide o cabeçalho de 4 bytes com pausas > 100ms (acima da fatia de poll).
            for b in len_bytes {
                daemon_end.write_all(&[b]).unwrap();
                daemon_end.flush().unwrap();
                thread::sleep(Duration::from_millis(120));
            }
            // Divide o payload em dois pedaços com pausa > 100ms.
            let mid = payload.len() / 2;
            daemon_end.write_all(&payload.as_bytes()[..mid]).unwrap();
            daemon_end.flush().unwrap();
            thread::sleep(Duration::from_millis(130));
            daemon_end.write_all(&payload.as_bytes()[mid..]).unwrap();
            daemon_end.flush().unwrap();
        });
        let mut client = Client {
            stream: ui_end,
            next_id: 0,
        };
        let outcome = wait_for_ui_hello(
            &mut client,
            &mut slow_child,
            Instant::now() + Duration::from_secs(3),
        );
        assert!(matches!(outcome, UiHelloOutcome::Ready));
        let _ = slow_child.kill();
        let _ = slow_child.wait();
        responder.join().unwrap();
    }

    #[test]
    fn wait_for_ui_hello_returns_fatal_for_protocol_error_with_live_child() {
        let (ui_end, mut daemon_end) = UnixStream::pair().unwrap();
        let mut live_child = Command::new("sleep").arg("2").spawn().unwrap();
        let responder = thread::spawn(move || {
            let req: Value = serde_json::from_slice(&read_frame(&mut daemon_end).unwrap()).unwrap();
            let resp = json!({
                "jsonrpc": "2.0",
                "id": req["id"],
                "error": {"code": -32000, "message": "erro de handshake"}
            });
            write_frame(&mut daemon_end, resp.to_string().as_bytes()).unwrap();
        });
        let mut client = Client {
            stream: ui_end,
            next_id: 0,
        };
        let outcome = wait_for_ui_hello(
            &mut client,
            &mut live_child,
            Instant::now() + Duration::from_secs(1),
        );
        // Jamais deve devolver `ChildExited` para erro de protocolo com filho vivo.
        assert!(matches!(outcome, UiHelloOutcome::Fatal(_)));
        let _ = live_child.kill();
        let _ = live_child.wait();
        responder.join().unwrap();
    }

    #[test]
    fn connect_as_ui_does_not_spawn_duplicate_when_socket_is_busy() {
        let dir = tempfile::tempdir().unwrap();
        let runtime = dir.path().join("runtime");
        let sock_dir = runtime.join("flux");
        std::fs::create_dir_all(&sock_dir).unwrap();
        let sock = sock_dir.join("daemon.sock");
        let listener = UnixListener::bind(&sock).unwrap();
        let marker = dir.path().join("spawned");
        let fake_bin = dir.path().join("fake-daemon.sh");
        std::fs::write(
            &fake_bin,
            format!("#!/bin/sh\ntouch {}\nexit 0\n", marker.display()),
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&fake_bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let prev = std::env::var_os("XDG_RUNTIME_DIR");
        unsafe {
            std::env::set_var("XDG_RUNTIME_DIR", &runtime);
        }
        let t = thread::spawn(move || {
            let mut clients = Vec::new();
            let end = Instant::now() + Duration::from_millis(350);
            while Instant::now() < end {
                let _ = listener.set_nonblocking(true);
                match listener.accept() {
                    Ok((c, _)) => clients.push(c),
                    Err(_) => thread::sleep(Duration::from_millis(10)),
                }
            }
        });
        let res = Client::connect_as_ui_with_binary(&fake_bin, Duration::from_millis(250));
        t.join().unwrap();
        match prev {
            Some(v) => unsafe { std::env::set_var("XDG_RUNTIME_DIR", v) },
            None => unsafe { std::env::remove_var("XDG_RUNTIME_DIR") },
        }
        assert!(res.is_err());
        assert!(
            !marker.exists(),
            "NÃO deve spawnar daemon duplicado quando socket ativo está ocupado (Busy)"
        );
    }

    #[test]
    fn wait_for_ui_hello_reaps_early_exit_and_shared_reaper_prevents_zombies() {
        let (ui_end, daemon_end) = UnixStream::pair().unwrap();
        let mut exiting_child = Command::new("true").spawn().unwrap();
        let pid = exiting_child.id();
        drop(daemon_end);
        let mut client = Client {
            stream: ui_end,
            next_id: 0,
        };
        let outcome = wait_for_ui_hello(
            &mut client,
            &mut exiting_child,
            Instant::now() + Duration::from_secs(1),
        );
        assert!(matches!(outcome, UiHelloOutcome::ChildExited(_)));
        // Entrega ao reaper compartilhado caso `EOF` tenha corrido antes do exit final,
        // sem que o teste chame `wait()` diretamente.
        reap_child_with_fallback(exiting_child);
        let deadline = Instant::now() + Duration::from_secs(1);
        while Instant::now() < deadline {
            let stat_path = format!("/proc/{pid}/stat");
            if !Path::new(&stat_path).exists() {
                return;
            }
            if let Ok(stat) = std::fs::read_to_string(&stat_path)
                && !stat.contains(") Z ")
            {
                thread::sleep(Duration::from_millis(15));
                continue;
            }
            thread::sleep(Duration::from_millis(15));
        }
        assert!(
            !Path::new(&format!("/proc/{pid}/stat")).exists(),
            "processo {pid} ainda presente como zumbi ou não colhido"
        );
    }
}
