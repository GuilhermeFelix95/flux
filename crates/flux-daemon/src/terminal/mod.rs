//! Um PTY com seu emulador `alacritty_terminal`, vivo independentemente dos clientes.

use flux_protocol::{tr, trf};
mod osc;
mod repaint;
mod scrollback;

use std::{
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard, mpsc},
    thread,
    time::{Duration, Instant},
};

use alacritty_terminal::{
    event::{Event, EventListener, WindowSize},
    grid::{Dimensions, Scroll},
    index::{Column, Line, Point, Side},
    selection::{Selection, SelectionType},
    term::{Config as TermConfig, Term, TermMode},
    vte::ansi::{NamedColor, Processor, Rgb},
};
use anyhow::{Context, Result, ensure};
use flux_protocol::{
    AgentState, AttentionItem, AttentionKind, CreateTerminal, Frame, Run, Snapshot, TerminalInfo,
};
use portable_pty::{CommandBuilder, MasterPty, PtySize, native_pty_system};
use tokio::sync::broadcast;

use self::{osc::Signal, scrollback::Scrollback};

const SUPPORTED: &[u8] =
    b"\x1b]7501;?:states=idle,working,done,blocked,error:kinds=permission,question,auth\x1b\\";

#[derive(Clone)]
pub enum Update {
    Output(Arc<[u8]>),
    State(TerminalInfo),
}

pub struct Settings {
    pub scrollback_lines: usize,
    pub max_scrollback_bytes: u64,
    pub idle_threshold: Duration,
    pub osc_7501: bool,
}

#[derive(Clone, Default)]
struct Events(Arc<Mutex<Vec<Event>>>);

impl EventListener for Events {
    fn send_event(&self, event: Event) {
        lock(&self.0).push(event);
    }
}

struct Size {
    cols: u16,
    rows: u16,
}

impl Dimensions for Size {
    fn total_lines(&self) -> usize {
        self.rows.into()
    }
    fn screen_lines(&self) -> usize {
        self.rows.into()
    }
    fn columns(&self) -> usize {
        self.cols.into()
    }
}

struct Inner {
    term: Term<Events>,
    parser: Processor,
    status: osc::Status,
    notification: Option<String>,
    /// Item derivado de OSC 9/777 ainda não lido; vale enquanto o bloco não é focado.
    pending_attention: Option<AttentionKind>,
    title: String,
    last_output: Option<Instant>,
    exit_code: Option<u32>,
    published: (AgentState, String, Option<String>, Option<u32>),
}

pub struct Terminal {
    pub id: String,
    pub workspace_id: Option<String>,
    cwd: String,
    command_title: String,
    log: PathBuf,
    pid: u32,
    settings: Settings,
    events: Events,
    inner: Mutex<Inner>,
    master: Mutex<Box<dyn MasterPty + Send>>,
    input: mpsc::SyncSender<Vec<u8>>,
    updates: broadcast::Sender<Update>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn check_size(cols: u16, rows: u16) -> Result<PtySize> {
    ensure!(
        (2..=1000).contains(&cols) && (1..=1000).contains(&rows),
        trf!(
            "tamanho inválido: {cols}x{rows}",
            "invalid size: {cols}x{rows}"
        )
    );
    Ok(PtySize {
        cols,
        rows,
        pixel_width: 0,
        pixel_height: 0,
    })
}

impl Terminal {
    pub fn spawn(
        id: String,
        request: CreateTerminal,
        shell: &str,
        env: &[(&str, &Path)],
        scrollback_dir: &Path,
        settings: Settings,
    ) -> Result<Arc<Self>> {
        let size = check_size(request.cols, request.rows)?;
        let shell = if shell.is_empty() {
            std::env::var("SHELL").unwrap_or_else(|_| {
                if cfg!(windows) {
                    std::env::var("COMSPEC").unwrap_or_else(|_| "powershell.exe".into())
                } else {
                    "/bin/sh".into()
                }
            })
        } else {
            shell.to_owned()
        };
        let argv = if request.command.is_empty() {
            vec![shell]
        } else {
            request.command
        };
        let cwd = request
            .cwd
            .or_else(|| std::env::var("HOME").ok())
            .unwrap_or_else(|| "/".into());
        ensure!(
            Path::new(&cwd).is_dir(),
            trf!(
                "diretório não existe: {cwd}",
                "directory does not exist: {cwd}"
            )
        );

        let pty = native_pty_system().openpty(size)?;
        let mut command = CommandBuilder::new(flux_protocol::os::program(&argv[0]));
        command.args(&argv[1..]);
        command.cwd(&cwd);
        command.env("TERM", "xterm-256color");
        command.env("COLORTERM", "truecolor");
        command.env("FLUX_BLOCK_ID", &id);
        for (name, value) in env {
            command.env(name, value);
        }
        let mut reader = pty.master.try_clone_reader()?;
        let mut writer = pty.master.take_writer()?;
        let scrollback = Scrollback::create(scrollback_dir, &id, settings.max_scrollback_bytes)?;
        let mut child = pty
            .slave
            .spawn_command(command)
            .with_context(|| format!("executar {}", argv[0]))?;
        drop(pty.slave);
        let pid = child
            .process_id()
            .context(tr!("processo sem pid", "process without a pid"))?;

        let events = Events::default();
        let term = Term::new(
            TermConfig {
                scrolling_history: settings.scrollback_lines,
                // Sem `:`, o duplo clique leva `arquivo.rs:42:9` inteiro.
                semantic_escape_chars: ",│`|\"' ()[]{}<>\t".into(),
                ..TermConfig::default()
            },
            &Size {
                cols: request.cols,
                rows: request.rows,
            },
            events.clone(),
        );
        // Escrita em thread própria: um filho que não lê não trava o daemon.
        let (input, pending) = mpsc::sync_channel::<Vec<u8>>(256);
        thread::spawn(move || {
            for bytes in pending {
                if writer
                    .write_all(&bytes)
                    .and_then(|()| writer.flush())
                    .is_err()
                {
                    break;
                }
            }
        });

        let terminal = Arc::new(Self {
            id,
            workspace_id: request.workspace_id,
            cwd,
            command_title: argv.join(" "),
            log: scrollback.path().to_owned(),
            pid,
            settings,
            events,
            inner: Mutex::new(Inner {
                term,
                parser: Processor::new(),
                status: osc::Status::default(),
                notification: None,
                pending_attention: None,
                title: String::new(),
                last_output: None,
                exit_code: None,
                published: Default::default(),
            }),
            master: Mutex::new(pty.master),
            input,
            updates: broadcast::channel(512).0,
        });

        let output = Arc::clone(&terminal);
        thread::spawn(move || {
            let mut scrollback = scrollback;
            let mut buffer = vec![0; 64 * 1024];
            // Ao sair o filho, o Linux devolve EIO; qualquer erro encerra a leitura.
            while let Ok(read @ 1..) = reader.read(&mut buffer) {
                if let Err(error) = scrollback.append(&buffer[..read]) {
                    eprintln!("scrollback {}: {error}", output.id);
                }
                output.process(&buffer[..read]);
            }
        });

        let exit = Arc::clone(&terminal);
        thread::spawn(move || {
            let code = child.wait().map_or(1, |status| status.exit_code());
            let mut inner = lock(&exit.inner);
            inner.exit_code = Some(code);
            inner.status.end_program();
            exit.publish(&mut inner);
        });

        Ok(terminal)
    }

    fn process(&self, bytes: &[u8]) {
        let mut inner = lock(&self.inner);
        let inner = &mut *inner;
        inner.parser.advance(&mut inner.term, bytes);
        inner.last_output = Some(Instant::now());
        for signal in inner.status.feed(bytes) {
            match signal {
                Signal::Query if self.settings.osc_7501 => self.send(SUPPORTED.to_vec()),
                Signal::Notification(text) => {
                    inner.pending_attention = Some(match inner.status.summary() {
                        Some((AgentState::WaitingApproval, _)) => AttentionKind::Approval,
                        Some((AgentState::Error, _)) => AttentionKind::Failure,
                        _ => AttentionKind::Question,
                    });
                    inner.notification = Some(text);
                }
                Signal::Query | Signal::Changed => {}
            }
        }
        for event in std::mem::take(&mut *lock(&self.events.0)) {
            self.answer(inner, event);
        }
        // Dentro do lock: um novo assinante não perde nem repete bytes.
        let _ = self.updates.send(Update::Output(bytes.into()));
        self.publish(inner);
    }

    /// Respostas que programas em tela cheia esperam do terminal.
    fn answer(&self, inner: &mut Inner, event: Event) {
        match event {
            Event::PtyWrite(text) => self.send(text.into_bytes()),
            Event::Title(title) => inner.title = title.chars().take(200).collect(),
            Event::ResetTitle => inner.title.clear(),
            Event::ColorRequest(index, format) => {
                let background = index == NamedColor::Background as usize;
                let (r, g, b) = if background {
                    (0x0e, 0x0f, 0x11)
                } else {
                    (0xd9, 0xda, 0xde)
                };
                self.send(format(Rgb { r, g, b }).into_bytes());
            }
            Event::TextAreaSizeRequest(format) => {
                let size = WindowSize {
                    num_lines: inner.term.screen_lines() as u16,
                    num_cols: inner.term.columns() as u16,
                    cell_width: 8,
                    cell_height: 16,
                };
                self.send(format(size).into_bytes());
            }
            _ => {}
        }
    }

    fn send(&self, bytes: Vec<u8>) {
        let _ = self.input.try_send(bytes);
    }

    fn info_locked(&self, inner: &Inner) -> TerminalInfo {
        let (state, message) = if self.settings.osc_7501 && inner.status.reported {
            inner.status.summary().unwrap_or_default()
        } else {
            (self.activity(inner), None)
        };
        TerminalInfo {
            id: self.id.clone(),
            workspace_id: self.workspace_id.clone(),
            title: if inner.title.is_empty() {
                self.command_title.clone()
            } else {
                inner.title.clone()
            },
            cwd: self.cwd.clone(),
            state,
            message: message.or_else(|| inner.notification.clone()),
            exit_code: inner.exit_code,
        }
    }

    /// Heurística sem OSC 7501: saída recente com um comando em primeiro plano.
    fn activity(&self, inner: &Inner) -> AgentState {
        let recent = inner
            .last_output
            .is_some_and(|at| at.elapsed() < self.settings.idle_threshold);
        if inner.exit_code.is_some() || !recent {
            return AgentState::Idle;
        }
        // Se o próprio processo do PTY é o primeiro plano, só um comando
        // direto (não um shell no prompt) conta como trabalho.
        // O ConPTY não informa o processo em primeiro plano.
        #[cfg(unix)]
        let foreground = lock(&self.master).process_group_leader();
        #[cfg(windows)]
        let foreground = i32::try_from(self.pid).ok();
        let is_shell = self.command_title.ends_with("sh") && !self.command_title.contains(' ');
        if is_shell && foreground == i32::try_from(self.pid).ok() {
            AgentState::Idle
        } else {
            AgentState::Working
        }
    }

    /// Item derivado do terminal, ou `None` quando já lido/focado.
    pub(crate) fn attention_item(&self, focused: bool) -> Option<AttentionItem> {
        let mut inner = lock(&self.inner);
        let kind = inner.pending_attention?;
        if focused {
            inner.pending_attention = None;
            return None;
        }
        Some(AttentionItem::new(kind, "", &self.id))
    }

    /// Emite `terminal.state_changed` apenas quando algo muda.
    fn publish(&self, inner: &mut Inner) {
        let info = self.info_locked(inner);
        let current = (
            info.state,
            info.title.clone(),
            info.message.clone(),
            info.exit_code,
        );
        if current != inner.published {
            inner.published = current;
            let _ = self.updates.send(Update::State(info));
        }
    }

    /// Chamado periodicamente para detectar a passagem para ocioso.
    pub fn tick(&self) {
        self.publish(&mut lock(&self.inner));
    }

    pub fn info(&self) -> TerminalInfo {
        self.info_locked(&lock(&self.inner))
    }

    fn snapshot_locked(&self, inner: &mut Inner) -> Snapshot {
        // Sincronização de quadro (DEC 2026) que o programa nunca encerrou.
        let expired = inner
            .parser
            .sync_timeout()
            .sync_timeout()
            .is_some_and(|deadline| deadline <= Instant::now());
        if expired {
            inner.parser.stop_sync(&mut inner.term);
        }
        let (lines, ansi) = repaint::render(&inner.term);
        Snapshot {
            info: self.info_locked(inner),
            cols: inner.term.columns() as u16,
            rows: inner.term.screen_lines() as u16,
            lines,
            ansi,
        }
    }

    pub fn snapshot(&self) -> Snapshot {
        self.snapshot_locked(&mut lock(&self.inner))
    }

    pub fn attach(&self) -> (Snapshot, broadcast::Receiver<Update>) {
        let mut inner = lock(&self.inner);
        let receiver = self.updates.subscribe();
        (self.snapshot_locked(&mut inner), receiver)
    }

    /// Quadro para a interface: só as linhas diferentes de `sent`.
    pub fn frame(&self, sent: &mut Vec<Vec<Run>>) -> Frame {
        let inner = lock(&self.inner);
        let term = &inner.term;
        let grid = repaint::grid(term);
        let cols = term.columns() as u16;
        let full = sent.len() != grid.len();
        let lines = grid
            .iter()
            .enumerate()
            .filter(|(row, runs)| full || sent[*row] != **runs)
            .map(|(row, runs)| (row as u16, runs.clone()))
            .collect();
        *sent = grid;
        let cursor = term.grid().cursor.point;
        let row = cursor.line.0 + term.grid().display_offset() as i32;
        let mode = term.mode();
        Frame {
            id: self.id.clone(),
            cols,
            rows: term.screen_lines() as u16,
            full,
            lines,
            cursor: (mode.contains(TermMode::SHOW_CURSOR)
                && (0..term.screen_lines() as i32).contains(&row))
            .then_some((cursor.column.0 as u16, row as u16)),
            alt_screen: mode.contains(TermMode::ALT_SCREEN),
            bracketed_paste: mode.contains(TermMode::BRACKETED_PASTE),
            app_cursor: mode.contains(TermMode::APP_CURSOR),
        }
    }

    fn redraw(&self) {
        let _ = self.updates.send(Update::Output(Arc::from([])));
    }

    /// Positivo sobe no histórico.
    pub fn scroll(&self, lines: i32) {
        let mut inner = lock(&self.inner);
        inner.pending_attention = None;
        inner.term.scroll_display(Scroll::Delta(lines));
        drop(inner);
        self.redraw();
    }

    /// `clicks` inicia uma seleção (célula, palavra ou linha); ausente, estende a atual.
    /// Uma linha fora da tela rola o histórico.
    pub fn select(&self, col: u16, row: i32, right: bool, clicks: Option<u8>) {
        let mut inner = lock(&self.inner);
        inner.pending_attention = None;
        let term = &mut inner.term;
        let rows = term.screen_lines() as i32;
        let scroll = if row < 0 {
            row.saturating_neg().min(3)
        } else {
            -(row - rows + 1).clamp(0, 3)
        };
        term.scroll_display(Scroll::Delta(scroll));
        let line = row.clamp(0, rows - 1) - term.grid().display_offset() as i32;
        let column = usize::from(col).min(term.columns() - 1);
        let point = Point::new(Line(line), Column(column));
        let side = if right { Side::Right } else { Side::Left };
        match clicks {
            Some(clicks) => {
                let kind = match clicks {
                    0 | 1 => SelectionType::Simple,
                    2 => SelectionType::Semantic,
                    _ => SelectionType::Lines,
                };
                term.selection = Some(Selection::new(kind, point, side));
            }
            None => {
                if let Some(selection) = &mut term.selection {
                    selection.update(point, side);
                }
            }
        }
        self.redraw();
    }

    pub fn selection(&self) -> Option<String> {
        lock(&self.inner)
            .term
            .selection_to_string()
            .filter(|text| !text.is_empty())
    }

    pub fn input(&self, bytes: Vec<u8>) -> Result<()> {
        {
            let mut inner = lock(&self.inner);
            ensure!(inner.exit_code.is_none(), "processo encerrado");
            inner.pending_attention = None;
            if inner.term.selection.take().is_some() {
                self.redraw();
            }
            // Digitar volta para o fim do histórico.
            if inner.term.grid().display_offset() != 0 {
                inner.term.scroll_display(Scroll::Bottom);
                self.redraw();
            }
        }
        self.input.try_send(bytes).context(tr!(
            "o programa não está lendo a entrada",
            "the program is not reading input"
        ))
    }

    pub fn resize(&self, cols: u16, rows: u16) -> Result<()> {
        let size = check_size(cols, rows)?;
        let mut inner = lock(&self.inner);
        inner.term.resize(Size { cols, rows });
        self.redraw();
        lock(&self.master).resize(size)
    }

    /// Encerra e apaga o log; usado quando o usuário remove o terminal.
    pub fn discard(&self) {
        self.terminate();
        let _ = std::fs::remove_file(&self.log);
    }

    /// SIGTERM no grupo, até 3 s de espera e então SIGKILL. Bloqueia a thread.
    pub fn terminate(&self) {
        let Ok(group) = i32::try_from(self.pid) else {
            return;
        };
        let exited = || lock(&self.inner).exit_code.is_some();
        if exited() {
            return;
        }
        #[cfg(windows)]
        flux_protocol::os::kill_tree(group as u32);
        #[cfg(unix)]
        {
            // SAFETY: `killpg` não acessa memória; o pid é o líder do grupo criado no PTY.
            unsafe { libc::killpg(group, libc::SIGHUP) };
            unsafe { libc::killpg(group, libc::SIGTERM) };
            for _ in 0..60 {
                if exited() {
                    return;
                }
                thread::sleep(Duration::from_millis(50));
            }
            unsafe { libc::killpg(group, libc::SIGKILL) };
        }
    }
}
