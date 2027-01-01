//! Conexão com o daemon, iniciando-o quando ausente. Usada pela CLI e pelo app.

use flux_protocol::{ipc::Stream as UnixStream, tr, trf};
#[cfg(unix)]
use std::os::unix::process::CommandExt;
use std::{
    fs,
    io::{self, Read},
    path::{Path, PathBuf},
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

fn socket() -> Result<PathBuf> {
    flux_protocol::socket_path().context(tr!(
        "diretório de runtime não encontrado",
        "runtime directory not found"
    ))
}

fn lock_path_for(sock: &Path) -> PathBuf {
    sock.with_file_name("flux-daemon.lock")
}

/// Retorna `true` se outro processo detém `flux-daemon.lock` (inclusive durante shutdown).
fn daemon_lock_is_held(lock_path: &Path) -> bool {
    let file = match fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(lock_path)
    {
        Ok(f) => f,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return false,
        Err(_) => return true, // Conservador: não spawna duplicata em erro de permissão/I/O.
    };
    match file.try_lock() {
        Ok(()) => false, // Lock liberado automaticamente no drop.
        Err(_) => true,
    }
}

/// Leitor incremental de frames `u32 BE + payload UTF-8` com deadline total real.
/// Preserva bytes já lidos através de `TimedOut`, `WouldBlock` e `Interrupted`,
/// e nunca renova o timeout além de `deadline` (bloqueia trickle attacks).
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

    /// Avança a leitura de um frame completo respeitando estritamente `deadline`.
    /// Retorna `Ok(Some(payload))` ao completar, `Ok(None)` se o prazo parcial venceu,
    /// ou `Err` em EOF, erro real de I/O, `len > MAX_FRAME` ou timeout.
    fn poll_frame(
        &mut self,
        stream: &mut UnixStream,
        deadline: Instant,
    ) -> io::Result<Option<Vec<u8>>> {
        loop {
            let rem = deadline.saturating_duration_since(Instant::now());
            if rem.is_zero() {
                return Ok(None);
            }
            stream.set_read_timeout(Some(rem))?;

            if self.header_read < 4 {
                match stream.read(&mut self.header[self.header_read..]) {
                    Ok(0) => {
                        return Err(io::Error::new(
                            io::ErrorKind::UnexpectedEof,
                            tr!(
                                "conexão encerrada durante cabeçalho do frame",
                                "connection closed while reading the frame header"
                            ),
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
                                trf!(
                                    "frame maior que o limite ({len} > {MAX_FRAME})",
                                    "frame larger than the limit ({len} > {MAX_FRAME})"
                                ),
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
                let rem = deadline.saturating_duration_since(Instant::now());
                if rem.is_zero() {
                    return Ok(None);
                }
                stream.set_read_timeout(Some(rem))?;

                match stream.read(&mut buf[self.payload_read..]) {
                    Ok(0) => {
                        return Err(io::Error::new(
                            io::ErrorKind::UnexpectedEof,
                            tr!(
                                "conexão encerrada durante payload do frame",
                                "connection closed while reading the frame payload"
                            ),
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

/// Colhe `child` em uma thread bloqueante (`wait()` = 0% CPU, sem polling 20Hz).
/// Se `thread::spawn` falhar, mantém `child` em uma lista de fallback para tentar colher depois.
fn reap_child(mut child: Child) {
    static FALLBACK: OnceLock<Mutex<Vec<Child>>> = OnceLock::new();
    let fallback = FALLBACK.get_or_init(Mutex::default);
    if let Ok(mut list) = fallback.try_lock() {
        list.retain_mut(|c| matches!(c.try_wait(), Ok(None)));
    }
    if matches!(child.try_wait(), Ok(Some(_))) {
        return;
    }
    let (tx, rx) = mpsc::channel::<Child>();
    match thread::Builder::new()
        .name("flux-daemon-wait".into())
        .spawn(move || {
            if let Ok(mut c) = rx.recv() {
                let _ = c.wait();
            }
        }) {
        Ok(_) => {
            if let Err(send_err) = tx.send(child) {
                fallback
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .push(send_err.0);
            }
        }
        Err(err) => {
            eprintln!(
                "{}",
                trf!(
                    "flux-client: falha ao iniciar thread de coleta do daemon: {err}",
                    "flux-client: failed to start the daemon reaper thread: {err}"
                )
            );
            fallback
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(child);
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
    let text = err.to_string();
    // O daemon responde no idioma dele.
    text.contains("incompatível") || text.contains("incompatible")
}

fn is_shutting_down_error(err: &anyhow::Error) -> bool {
    let text = err.to_string();
    text.contains("daemon em encerramento") || text.contains("daemon is shutting down")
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
    let stream = match flux_protocol::ipc::connect(sock) {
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
        Err(err) if is_shutting_down_error(&err) => RunningAttempt::Transient(err),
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
    /// Confirmado via `try_wait()` que o filho saiu (já colhido).
    ChildExited(Option<anyhow::Error>),
    /// Timeout global atingido com o filho ainda vivo.
    TimedOut(anyhow::Error),
    /// Erro real de protocolo/JSON/frame ou fechamento de pipe com filho ainda vivo.
    Fatal(anyhow::Error),
}

fn confirm_child_exited(child: &mut Child, wait_limit: Duration) -> bool {
    let end = Instant::now() + wait_limit;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => return true,
            Ok(None) if Instant::now() < end => thread::sleep(Duration::from_millis(15)),
            _ => return false,
        }
    }
}

fn clear_timeouts(stream: &UnixStream) {
    let _ = stream.set_read_timeout(None);
    let _ = stream.set_write_timeout(None);
}

fn wait_for_ui_hello(client: &mut Client, child: &mut Child, deadline: Instant) -> UiHelloOutcome {
    let rem = deadline.saturating_duration_since(Instant::now());
    if rem.is_zero() {
        return UiHelloOutcome::TimedOut(anyhow::anyhow!(tr!(
            "prazo esgotado antes de enviar handshake --ui-fd",
            "timed out before sending the --ui-fd handshake"
        )));
    }
    let _ = client.stream.set_write_timeout(Some(rem));
    let id = match client.send(
        "daemon.hello",
        json!({"protocol_version": PROTOCOL_VERSION}),
    ) {
        Ok(id) => id,
        Err(err) => {
            clear_timeouts(&client.stream);
            let limit = deadline
                .saturating_duration_since(Instant::now())
                .min(Duration::from_millis(250));
            return if confirm_child_exited(child, limit) {
                UiHelloOutcome::ChildExited(Some(err))
            } else {
                UiHelloOutcome::Fatal(err)
            };
        }
    };
    let _ = client.stream.set_write_timeout(None);
    let mut reader = FrameReader::new();

    loop {
        let now = Instant::now();
        if now >= deadline {
            clear_timeouts(&client.stream);
            return UiHelloOutcome::TimedOut(anyhow::anyhow!(tr!(
                "o daemon iniciado com --ui-fd não respondeu ao handshake dentro do prazo",
                "the daemon started with --ui-fd did not answer the handshake in time"
            )));
        }
        let slice_deadline = (now + Duration::from_millis(100)).min(deadline);
        match reader.poll_frame(&mut client.stream, slice_deadline) {
            Ok(Some(bytes)) => {
                let message: Value = match serde_json::from_slice(&bytes) {
                    Ok(v) => v,
                    Err(err) => {
                        clear_timeouts(&client.stream);
                        return UiHelloOutcome::Fatal(err.into());
                    }
                };
                if message["id"] != id {
                    continue;
                }
                clear_timeouts(&client.stream);
                if let Some(error) = message.get("error") {
                    let msg = error["message"]
                        .as_str()
                        .unwrap_or(tr!("erro no daemon", "daemon error"))
                        .to_owned();
                    return UiHelloOutcome::Fatal(anyhow::anyhow!(msg));
                }
                return UiHelloOutcome::Ready;
            }
            Ok(None) => {
                if Instant::now() >= deadline {
                    clear_timeouts(&client.stream);
                    return UiHelloOutcome::TimedOut(anyhow::anyhow!(tr!(
                        "o daemon iniciado com --ui-fd não respondeu ao handshake dentro do prazo",
                        "the daemon started with --ui-fd did not answer the handshake in time"
                    )));
                }
                match child.try_wait() {
                    Ok(Some(_status)) => {
                        clear_timeouts(&client.stream);
                        return UiHelloOutcome::ChildExited(None);
                    }
                    Ok(None) => continue,
                    Err(wait_err) => {
                        clear_timeouts(&client.stream);
                        return UiHelloOutcome::Fatal(wait_err.into());
                    }
                }
            }
            Err(err) if is_shutdown_io(&err) || is_absent_io(&err) => {
                clear_timeouts(&client.stream);
                let limit = deadline
                    .saturating_duration_since(Instant::now())
                    .min(Duration::from_millis(250));
                return if confirm_child_exited(child, limit) {
                    UiHelloOutcome::ChildExited(Some(err.into()))
                } else {
                    UiHelloOutcome::Fatal(err.into())
                };
            }
            Err(err) => {
                clear_timeouts(&client.stream);
                return UiHelloOutcome::Fatal(err.into());
            }
        }
    }
}

/// Mais que o prazo do daemon para encerrar a conexão da janela anterior (2 s).
const UI_CLAIM_WAIT: Duration = Duration::from_secs(3);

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
        let lock_path = lock_path_for(&sock);
        let binary = std::env::current_exe()?.with_file_name(daemon_name());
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
                        reap_child(c);
                    }
                    return Ok(client);
                }
                RunningAttempt::Fatal(err) => {
                    if let Some(c) = child.take() {
                        reap_child(c);
                    }
                    return Err(err);
                }
                RunningAttempt::Busy(err) | RunningAttempt::Transient(err) => {
                    last_err = Some(err);
                    let rem = deadline.saturating_duration_since(Instant::now());
                    if !rem.is_zero() {
                        thread::sleep(rem.min(Duration::from_millis(35)));
                    }
                    continue;
                }
                RunningAttempt::Absent => {}
            }

            let still_alive = match child.as_mut() {
                Some(c) => matches!(c.try_wait(), Ok(None)),
                None => false,
            };
            if still_alive || daemon_lock_is_held(&lock_path) {
                let rem = deadline.saturating_duration_since(Instant::now());
                if !rem.is_zero() {
                    thread::sleep(rem.min(Duration::from_millis(35)));
                }
                continue;
            }
            if Instant::now() >= deadline {
                break;
            }
            child = Some(start_daemon(&binary, None)?);
            let rem = deadline.saturating_duration_since(Instant::now());
            if !rem.is_zero() {
                thread::sleep(rem.min(Duration::from_millis(25)));
            }
        }

        if let Some(c) = child.take() {
            reap_child(c);
        }
        Err(last_err.unwrap_or_else(|| {
            anyhow::anyhow!(tr!(
                "o daemon não respondeu em 10 s",
                "the daemon did not respond within 10 s"
            ))
        }))
    }

    /// Conecta como UI (`flux-app`), passando `--ui-fd` quando o daemon não está rodando.
    pub fn connect_as_ui() -> Result<(Self, bool)> {
        let binary = std::env::current_exe()?.with_file_name(daemon_name());
        Self::connect_as_ui_with_binary(&binary, Duration::from_secs(10))
    }

    /// Variante parametrizada por binário e prazo (usa o `socket_path()` padrão).
    pub fn connect_as_ui_with_binary(binary: &Path, timeout: Duration) -> Result<(Self, bool)> {
        Self::connect_as_ui_with_paths(binary, &socket()?, timeout)
    }

    /// Variante parametrizada por binário, socket e prazo (testável sem mutar `env`).
    pub fn connect_as_ui_with_paths(
        binary: &Path,
        sock: &Path,
        timeout: Duration,
    ) -> Result<(Self, bool)> {
        let lock_path = lock_path_for(sock);
        let deadline = Instant::now() + timeout;
        let mut last_err: Option<anyhow::Error> = None;

        #[cfg(unix)]
        {
            let mut replaced = false;
            use std::os::unix::io::AsRawFd;
            while Instant::now() < deadline {
                let rem = deadline.saturating_duration_since(Instant::now());
                if rem.is_zero() {
                    break;
                }
                match try_connect_running(sock, rem.min(Duration::from_millis(400))) {
                    RunningAttempt::Connected(mut client) => {
                        // Daemon que sobrou de uma janela fechada não tem canal privado:
                        // se estiver ocioso, troca por um novo, uma única vez.
                        if !replaced && client.shutdown_if_orphan() {
                            replaced = true;
                            continue;
                        }
                        // Ocupado: retoma o canal privado sem interromper os agentes.
                        match client.claim_ui(deadline.min(Instant::now() + UI_CLAIM_WAIT)) {
                            Ok(privileged) => return Ok((client, privileged)),
                            Err(err) => {
                                last_err = Some(err);
                                thread::sleep(Duration::from_millis(40));
                                continue;
                            }
                        }
                    }
                    RunningAttempt::Fatal(err) => return Err(err),
                    RunningAttempt::Busy(err) | RunningAttempt::Transient(err) => {
                        last_err = Some(err);
                        let rem = deadline.saturating_duration_since(Instant::now());
                        if !rem.is_zero() {
                            thread::sleep(rem.min(Duration::from_millis(40)));
                        }
                        continue;
                    }
                    RunningAttempt::Absent => {}
                }

                // Se outro daemon ainda detém o lock (ex.: ECONNREFUSED durante shutdown),
                // NÃO spawna filho duplicado (~25/s).
                if daemon_lock_is_held(&lock_path) {
                    let rem = deadline.saturating_duration_since(Instant::now());
                    if !rem.is_zero() {
                        thread::sleep(rem.min(Duration::from_millis(40)));
                    }
                    continue;
                }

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
                        reap_child(child);
                        return Ok((client, true));
                    }
                    UiHelloOutcome::ChildExited(err) => {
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
                        reap_child(child);
                        return Err(err);
                    }
                }
            }
            Err(last_err.unwrap_or_else(|| {
                anyhow::anyhow!(trf!(
                    "o daemon não respondeu em {:.1} s",
                    "the daemon did not respond within {:.1} s",
                    timeout.as_secs_f32()
                ))
            }))
        }
        // No Windows não há descritor herdado: o daemon reconhece o app pelo processo
        // dono da conexão, tanto na primeira vez quanto ao reabrir a janela.
        #[cfg(windows)]
        {
            let mut child: Option<Child> = None;
            while Instant::now() < deadline {
                let rem = deadline.saturating_duration_since(Instant::now());
                match try_connect_running(sock, rem.min(Duration::from_millis(400))) {
                    RunningAttempt::Connected(mut client) => {
                        match client.claim_ui(deadline.min(Instant::now() + UI_CLAIM_WAIT)) {
                            Ok(privileged) => {
                                if let Some(child) = child.take() {
                                    reap_child(child);
                                }
                                return Ok((client, privileged));
                            }
                            Err(err) => last_err = Some(err),
                        }
                    }
                    RunningAttempt::Fatal(err) => return Err(err),
                    RunningAttempt::Busy(err) | RunningAttempt::Transient(err) => {
                        last_err = Some(err);
                    }
                    RunningAttempt::Absent => {
                        let exited = child
                            .as_mut()
                            .is_none_or(|c| matches!(c.try_wait(), Ok(Some(_))));
                        if exited && !daemon_lock_is_held(&lock_path) {
                            child = Some(start_daemon(binary, None)?);
                        }
                    }
                }
                thread::sleep(Duration::from_millis(40));
            }
            if let Some(child) = child {
                reap_child(child);
            }
            Err(last_err.unwrap_or_else(|| {
                anyhow::anyhow!(tr!(
                    "o daemon não respondeu a tempo",
                    "the daemon did not respond in time"
                ))
            }))
        }
    }

    /// Pede o canal privado a um daemon em uso. A janela anterior pode levar um instante
    /// para soltá-lo. `Err` indica conexão perdida; daemon antigo ou recusa dá `false`.
    fn claim_ui(&mut self, deadline: Instant) -> Result<bool> {
        let _ = self.stream.set_read_timeout(Some(Duration::from_secs(2)));
        let claimed = loop {
            match self.call("daemon.claim_ui", json!({})) {
                Ok(reply) if reply["status"] == "granted" => break Ok(true),
                Ok(reply) if reply["status"] == "occupied" && Instant::now() < deadline => {
                    thread::sleep(Duration::from_millis(100));
                }
                Ok(_) => break Ok(false),
                Err(err) if err.downcast_ref::<io::Error>().is_some() => break Err(err),
                Err(_) => break Ok(false),
            }
        };
        clear_timeouts(&self.stream);
        claimed
    }

    fn shutdown_if_orphan(&mut self) -> bool {
        let _ = self.stream.set_read_timeout(Some(Duration::from_secs(2)));
        let orphan = self
            .call("daemon.status", json!({}))
            .is_ok_and(|s| s["ui_channel"] == false && s["busy"] == false);
        let stopped = orphan && self.call("daemon.shutdown", json!({})).is_ok();
        clear_timeouts(&self.stream);
        stopped
    }

    pub fn send(&mut self, method: &str, params: Value) -> Result<u64> {
        self.next_id += 1;
        let request =
            json!({"jsonrpc": "2.0", "id": self.next_id, "method": method, "params": params});
        write_frame(&mut self.stream, request.to_string().as_bytes())?;
        Ok(self.next_id)
    }

    /// Handshake com deadline real aplicado à escrita, notificações intermediárias e leitura.
    fn hello(&mut self, timeout: Duration) -> Result<()> {
        let deadline = Instant::now() + timeout;
        let rem = deadline.saturating_duration_since(Instant::now());
        if rem.is_zero() {
            return Err(io::Error::new(io::ErrorKind::TimedOut, "prazo esgotado").into());
        }
        self.stream.set_write_timeout(Some(rem))?;
        let id = match self.send(
            "daemon.hello",
            json!({"protocol_version": PROTOCOL_VERSION}),
        ) {
            Ok(id) => id,
            Err(err) => {
                clear_timeouts(&self.stream);
                return Err(err);
            }
        };
        let _ = self.stream.set_write_timeout(None);

        let mut reader = FrameReader::new();
        let outcome = loop {
            if Instant::now() >= deadline {
                break Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    tr!(
                        "timeout no handshake daemon.hello",
                        "daemon.hello handshake timed out"
                    ),
                )
                .into());
            }
            match reader.poll_frame(&mut self.stream, deadline) {
                Ok(Some(bytes)) => {
                    let message: Value = match serde_json::from_slice(&bytes) {
                        Ok(v) => v,
                        Err(err) => break Err(err.into()),
                    };
                    if message["id"] != id {
                        continue;
                    }
                    if let Some(error) = message.get("error") {
                        break Err(anyhow::anyhow!(
                            "{}",
                            error["message"]
                                .as_str()
                                .unwrap_or(tr!("erro no daemon", "daemon error"))
                        ));
                    }
                    break Ok(());
                }
                Ok(None) => {
                    break Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        tr!(
                            "timeout no handshake daemon.hello",
                            "daemon.hello handshake timed out"
                        ),
                    )
                    .into());
                }
                Err(err) => break Err(err.into()),
            }
        };
        clear_timeouts(&self.stream);
        outcome
    }

    pub fn call(&mut self, method: &str, params: Value) -> Result<Value> {
        let id = self.send(method, params)?;
        loop {
            let mut message: Value = serde_json::from_slice(&read_frame(&mut self.stream)?)?;
            if message["id"] != id {
                continue;
            }
            if let Some(error) = message.get("error") {
                bail!(
                    "{}",
                    error["message"]
                        .as_str()
                        .unwrap_or(tr!("erro no daemon", "daemon error"))
                );
            }
            return Ok(message["result"].take());
        }
    }
}

fn daemon_name() -> String {
    format!("flux-daemon{}", std::env::consts::EXE_SUFFIX)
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
    // Sem console visível; os processos do daemon herdam o mesmo console oculto.
    #[cfg(windows)]
    {
        let _ = ui_fd;
        flux_protocol::os::hide_console(&mut command);
    }
    // SAFETY: `setsid` e `fcntl(FD_CLOEXEC)` são async-signal-safe entre fork e exec.
    #[cfg(unix)]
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
    fn frame_reader_enforces_total_deadline_on_trickle_stream() {
        let (mut reader_end, mut writer_end) = UnixStream::pair().unwrap();
        let writer = thread::spawn(move || {
            let payload = b"{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{}}";
            let len = (payload.len() as u32).to_be_bytes();
            for &b in len.iter().chain(payload.iter()) {
                if writer_end.write_all(&[b]).is_err() {
                    break;
                }
                thread::sleep(Duration::from_millis(25));
            }
        });
        let mut reader = FrameReader::new();
        let start = Instant::now();
        let deadline = start + Duration::from_millis(120);
        let res = reader.poll_frame(&mut reader_end, deadline).unwrap();
        let elapsed = start.elapsed();
        assert!(
            res.is_none(),
            "trickle não deveria completar antes do deadline"
        );
        assert!(
            elapsed < Duration::from_millis(400),
            "trickle renovou o timeout indefinidamente: {elapsed:?}"
        );
        drop(reader_end);
        writer.join().unwrap();
    }

    #[test]
    fn try_connect_running_distinguishes_eof_busy_absent_and_protocol_error() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("missing.sock");
        assert!(matches!(
            try_connect_running(&missing, Duration::from_millis(100)),
            RunningAttempt::Absent
        ));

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
            for b in len_bytes {
                daemon_end.write_all(&[b]).unwrap();
                daemon_end.flush().unwrap();
                thread::sleep(Duration::from_millis(120));
            }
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
        assert!(matches!(outcome, UiHelloOutcome::Fatal(_)));
        let _ = live_child.kill();
        let _ = live_child.wait();
        responder.join().unwrap();
    }

    #[test]
    fn connect_as_ui_does_not_spawn_duplicate_when_socket_is_busy_or_locked() {
        let dir = tempfile::tempdir().unwrap();
        let sock = dir.path().join("daemon.sock");
        let lock_path = dir.path().join("flux-daemon.lock");
        let marker = dir.path().join("spawned");
        let fake_bin = dir.path().join("fake-daemon.sh");
        fs::write(
            &fake_bin,
            format!("#!/bin/sh\ntouch {}\nexit 0\n", marker.display()),
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&fake_bin, fs::Permissions::from_mode(0o755)).unwrap();
        }

        // 1) Socket ativo ocupado (Busy) -> NÃO spawna.
        let listener = UnixListener::bind(&sock).unwrap();
        let t = thread::spawn(move || {
            let mut clients = Vec::new();
            let end = Instant::now() + Duration::from_millis(320);
            let _ = listener.set_nonblocking(true);
            while Instant::now() < end {
                match listener.accept() {
                    Ok((c, _)) => clients.push(c),
                    Err(_) => thread::sleep(Duration::from_millis(10)),
                }
            }
        });
        let res = Client::connect_as_ui_with_paths(&fake_bin, &sock, Duration::from_millis(220));
        t.join().unwrap();
        assert!(res.is_err());
        assert!(!marker.exists(), "NÃO deve spawnar com socket Busy");

        // 2) Socket ausente mas `flux-daemon.lock` retido (shutdown em curso) -> NÃO spawna!
        let _ = fs::remove_file(&sock);
        let lock_file = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(&lock_path)
            .unwrap();
        lock_file.try_lock().unwrap();
        let res2 = Client::connect_as_ui_with_paths(&fake_bin, &sock, Duration::from_millis(200));
        drop(lock_file);
        assert!(res2.is_err());
        assert!(
            !marker.exists(),
            "NÃO deve spawnar com flux-daemon.lock ocupado"
        );
    }

    #[test]
    fn reaper_collects_two_live_children_without_caller_wait() {
        let c1 = Command::new("sh")
            .args(["-c", "sleep 0.1"])
            .spawn()
            .unwrap();
        let c2 = Command::new("sh")
            .args(["-c", "sleep 0.15"])
            .spawn()
            .unwrap();
        let pids = [c1.id(), c2.id()];
        reap_child(c1);
        reap_child(c2);

        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            let all_gone = pids
                .iter()
                .all(|pid| !Path::new(&format!("/proc/{pid}/stat")).exists());
            if all_gone {
                return;
            }
            thread::sleep(Duration::from_millis(15));
        }
        panic!("filhos não foram colhidos sem wait() do teste: {pids:?}");
    }

    #[test]
    fn only_an_idle_daemon_without_ui_channel_is_shut_down() {
        for (ui_channel, busy, expected) in [
            (false, false, true),
            (true, false, false),
            (false, true, false),
        ] {
            let (stream, mut peer) = UnixStream::pair().unwrap();
            let srv = thread::spawn(move || {
                let mut methods = Vec::new();
                while let Ok(bytes) = read_frame(&mut peer) {
                    let req: Value = serde_json::from_slice(&bytes).unwrap();
                    methods.push(req["method"].as_str().unwrap().to_owned());
                    let resp = json!({"jsonrpc": "2.0", "id": req["id"],
                        "result": {"ui_channel": ui_channel, "busy": busy}});
                    write_frame(&mut peer, resp.to_string().as_bytes()).unwrap();
                }
                methods
            });
            let mut client = Client { stream, next_id: 0 };
            assert_eq!(client.shutdown_if_orphan(), expected);
            drop(client);
            let methods = srv.join().unwrap();
            assert_eq!(methods.contains(&"daemon.shutdown".to_owned()), expected);
        }
    }

    #[test]
    fn try_connect_running_treats_shutting_down_as_transient() {
        let dir = tempfile::tempdir().unwrap();
        let sock = dir.path().join("sd.sock");
        let listener = UnixListener::bind(&sock).unwrap();
        let srv = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let req: Value = serde_json::from_slice(&read_frame(&mut stream).unwrap()).unwrap();
            let resp = json!({
                "jsonrpc": "2.0",
                "id": req["id"],
                "error": { "code": -32000, "message": "daemon em encerramento" }
            });
            write_frame(&mut stream, resp.to_string().as_bytes()).unwrap();
        });
        assert!(matches!(
            try_connect_running(&sock, Duration::from_secs(1)),
            RunningAttempt::Transient(_)
        ));
        srv.join().unwrap();
    }
}
