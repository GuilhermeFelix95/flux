//! Pendências do usuário: publica a lista, envia a notificação nativa e toca o som.

use flux_protocol::tr;
use std::{
    collections::HashSet,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

use flux_protocol::{AttentionItem, AttentionKind, attention_message};
use serde_json::{Value, json};
use tokio::sync::mpsc;

use crate::server::Daemon;

const MIN_GAP: Duration = Duration::from_secs(5);
fn done_message() -> &'static str {
    tr!(
        "Um agente terminou a tarefa.",
        "An agent finished its task."
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Sound {
    /// Algo espera o usuário.
    Waiting,
    /// Uma tarefa terminou.
    Done,
}

struct Subscriber {
    out: mpsc::Sender<Value>,
    focused: bool,
    floating: bool,
    focused_terminal: Option<String>,
}

impl Subscriber {
    fn covers(&self) -> bool {
        self.focused || self.floating
    }
}

#[derive(Default)]
pub(crate) struct Attention {
    subscribers: Vec<Subscriber>,
    items: Vec<AttentionItem>,
    /// Pendências que o usuário já viu ou já foi avisado.
    told: HashSet<String>,
    /// Alguém deixou de cobrir o usuário; avisar de novo o que continua aberto.
    lost_cover: bool,
    started: bool,
    last_sent: Option<Instant>,
    /// Preferências da interface; ligadas até ela dizer o contrário.
    hide: bool,
    mute: bool,
    /// Tarefas que terminaram desde o último passo.
    finished: bool,
    ring: Option<Sound>,
}

impl Attention {
    fn subscriber(&mut self, out: &mpsc::Sender<Value>) -> &mut Subscriber {
        let index = self
            .subscribers
            .iter()
            .position(|s| s.out.same_channel(out))
            .unwrap_or_else(|| {
                self.subscribers.push(Subscriber {
                    out: out.clone(),
                    focused: false,
                    floating: false,
                    focused_terminal: None,
                });
                self.subscribers.len() - 1
            });
        &mut self.subscribers[index]
    }

    pub(crate) fn items(&self) -> &[AttentionItem] {
        &self.items
    }

    pub(crate) fn subscribe(&mut self, out: &mpsc::Sender<Value>) {
        self.subscriber(out);
    }

    /// Terminais em foco em alguma janela ativa do Flux.
    pub(crate) fn focused_terminals(&self) -> Vec<String> {
        self.subscribers
            .iter()
            .filter(|subscriber| subscriber.focused && !subscriber.out.is_closed())
            .filter_map(|subscriber| subscriber.focused_terminal.clone())
            .collect()
    }

    pub(crate) fn presence(
        &mut self,
        out: &mpsc::Sender<Value>,
        focused: bool,
        floating: bool,
        focused_terminal: Option<String>,
    ) {
        let subscriber = self.subscriber(out);
        // Perder o foco é normal; perder o flutuante sem ganhar foco é falha do aviso.
        let lost = subscriber.floating && !floating && !focused;
        subscriber.focused = focused;
        subscriber.floating = floating;
        subscriber.focused_terminal = focused_terminal;
        self.lost_cover |= lost;
    }

    pub(crate) fn preferences(&mut self, show: bool, sound: bool) {
        self.hide = !show;
        self.mute = !sound;
    }

    /// Uma conversa do usuário terminou a tarefa.
    pub(crate) fn finished(&mut self) {
        self.finished = true;
    }

    /// Novidade no GitHub: só vai ao sistema se ninguém está olhando o Flux.
    pub(crate) fn github_alert(&mut self) {
        if !self.subscribers.iter().any(Subscriber::covers) {
            if !self.hide {
                send_native(tr!(
                    "Há novidade num pull request seu.",
                    "There is news on one of your pull requests."
                ));
            }
            if !self.mute {
                self.ring = Some(Sound::Waiting);
            }
        }
    }

    /// Aviso de tarefa concluída e som a tocar neste passo. A conclusão não é
    /// pendência: só interessa a quem não está olhando o Flux.
    fn extras(&mut self) -> (Option<&'static str>, Option<Sound>) {
        let watching = self.subscribers.iter().any(|s| s.focused);
        let done = std::mem::take(&mut self.finished) && !watching;
        let ring = self.ring.take().or(done.then_some(Sound::Done));
        (
            (done && !self.hide).then_some(done_message()),
            ring.filter(|_| !self.mute),
        )
    }

    /// Aplica a lista atual e devolve a mensagem nativa a enviar, se houver.
    fn step(&mut self, items: Vec<AttentionItem>, now: Instant) -> Option<String> {
        let mut lost = std::mem::take(&mut self.lost_cover);
        self.subscribers.retain(|s| {
            let open = !s.out.is_closed();
            lost |= !open && s.covers();
            open
        });
        if items != self.items {
            let message = json!({
                "jsonrpc": "2.0",
                "method": "attention.changed",
                "params": {"items": &items},
            });
            // Cliente com a fila cheia recebe a lista completa na próxima mudança.
            for subscriber in &self.subscribers {
                let _ = subscriber.out.try_send(message.clone());
            }
            self.items = items;
        }
        let open: HashSet<&str> = self.items.iter().map(|i| i.key.as_str()).collect();
        self.told.retain(|key| open.contains(key.as_str()));
        if lost {
            for item in &self.items {
                if item.kind != AttentionKind::Failure {
                    self.told.remove(&item.key);
                }
            }
        }
        if !std::mem::replace(&mut self.started, true) {
            self.told.extend(
                self.items
                    .iter()
                    .filter(|i| i.kind == AttentionKind::Failure)
                    .map(|i| i.key.clone()),
            );
        }
        let fresh: Vec<&AttentionItem> = self
            .items
            .iter()
            .filter(|i| !self.told.contains(&i.key))
            .collect();
        let covered = self.subscribers.iter().any(Subscriber::covers);
        if !covered && self.last_sent.is_some_and(|at| now - at < MIN_GAP) {
            return None;
        }
        // O som vale também para a janela flutuante, que é muda.
        if !fresh.is_empty() && !self.subscribers.iter().any(|s| s.focused) {
            self.ring = Some(Sound::Waiting);
        }
        let message = (!covered && !self.hide)
            .then(|| attention_message(&fresh.iter().map(|i| i.kind).collect::<Vec<_>>()))
            .flatten();
        let keys: Vec<String> = fresh.iter().map(|i| i.key.clone()).collect();
        self.told.extend(keys);
        if message.is_some() {
            self.last_sent = Some(now);
        }
        message
    }
}

pub(crate) fn tick(daemon: &Daemon) {
    let focused = daemon.attention().focused_terminals();
    let mut items = daemon.agents.attention(daemon);
    items.extend(daemon.vault.attention());
    items.extend(daemon.terminal_attention(&focused));
    items.sort_by(|a, b| a.key.cmp(&b.key));
    let (message, (done, ring)) = {
        let mut attention = daemon.attention();
        let message = attention.step(items, Instant::now());
        (message, attention.extras())
    };
    for body in message.as_deref().into_iter().chain(done) {
        send_native(body);
    }
    if let Some(sound) = ring {
        play(sound);
    }
}

/// `FLUX_NOTIFY=off` silencia tudo, para testes e ambientes sem tela.
fn disabled() -> bool {
    std::env::var_os("FLUX_NOTIFY").is_some_and(|v| v == "off")
}

/// `body` é sempre um texto fixo do Flux: nada do agente chega ao sistema.
fn send_native(body: &str) {
    if disabled() {
        return;
    }
    let command = if cfg!(target_os = "macos") {
        let mut command = Command::new("osascript");
        command.args([
            "-e",
            &format!("display notification \"{body}\" with title \"Flux\""),
        ]);
        command
    } else {
        let mut command = Command::new("notify-send");
        // O som é do Flux; evita que o sistema toque um segundo.
        command.args([
            "--app-name=Flux",
            "--hint=boolean:suppress-sound:true",
            "Flux",
            body,
        ]);
        command
    };
    if let Err(error) = run(command) {
        eprintln!("notificação nativa indisponível: {error}");
    }
}

fn run(mut command: Command) -> std::io::Result<()> {
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

/// Sons do tema do sistema; o primeiro tocador instalado serve.
fn play(sound: Sound) {
    if disabled() {
        return;
    }
    let (players, file): (&[&str], _) = if cfg!(target_os = "macos") {
        let file = match sound {
            Sound::Waiting => "/System/Library/Sounds/Ping.aiff",
            Sound::Done => "/System/Library/Sounds/Glass.aiff",
        };
        (&["afplay"], file)
    } else {
        let file = match sound {
            Sound::Waiting => "/usr/share/sounds/freedesktop/stereo/message-new-instant.oga",
            Sound::Done => "/usr/share/sounds/freedesktop/stereo/complete.oga",
        };
        (&["pw-play", "paplay"], file)
    };
    let played = players.iter().any(|player| {
        let mut command = Command::new(player);
        command.arg(file);
        run(command).is_ok()
    });
    if !played {
        eprintln!("som de aviso indisponível");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(kind: AttentionKind, id: &str) -> AttentionItem {
        AttentionItem::new(kind, id, "thr")
    }

    #[test]
    fn notifies_once_respects_cover_and_repeats_after_the_app_closes() {
        let mut attention = Attention::default();
        let start = Instant::now();
        let at = |seconds| start + Duration::from_secs(seconds);
        let old = item(AttentionKind::Failure, "antiga");
        assert_eq!(
            attention.step(vec![old.clone()], at(0)),
            None,
            "falha anterior"
        );

        let approval = item(AttentionKind::Approval, "1");
        let items = vec![old.clone(), approval.clone()];
        let sent = attention.step(items.clone(), at(1));
        eprintln!("sem app: {sent:?}");
        assert_eq!(sent.as_deref(), Some("Uma aprovação está aguardando você."));
        assert_eq!(attention.step(items.clone(), at(10)), None);

        let (out, inbox) = mpsc::channel(8);
        attention.presence(&out, true, false, None);
        let question = item(AttentionKind::Question, "2");
        let items = vec![old, approval, question];
        assert_eq!(attention.step(items.clone(), at(20)), None, "Flux em foco");
        drop(inbox);
        assert_eq!(
            attention.step(items, at(30)).as_deref(),
            Some("2 itens precisam da sua atenção."),
            "app fechado: repete o que continua aberto, sem a falha antiga"
        );
    }

    #[test]
    fn sound_and_finished_tasks_follow_focus_and_preferences() {
        let mut attention = Attention::default();
        let start = Instant::now();
        let at = |seconds| start + Duration::from_secs(seconds);
        attention.step(Vec::new(), at(0));
        let (out, _inbox) = mpsc::channel(8);

        // Janela flutuante cobre o visual, mas o som toca.
        attention.presence(&out, false, true, None);
        let first = vec![item(AttentionKind::Approval, "1")];
        assert_eq!(attention.step(first.clone(), at(10)), None);
        assert_eq!(attention.extras(), (None, Some(Sound::Waiting)));
        attention.step(first, at(11));
        assert_eq!(attention.extras(), (None, None), "uma vez só");

        attention.finished();
        assert_eq!(
            attention.extras(),
            (Some(done_message()), Some(Sound::Done))
        );
        attention.presence(&out, true, true, None);
        attention.finished();
        assert_eq!(attention.extras(), (None, None), "Flux em foco");

        attention.presence(&out, false, false, None);
        attention.preferences(false, true);
        attention.finished();
        let second = vec![item(AttentionKind::Question, "2")];
        assert_eq!(attention.step(second, at(20)), None, "sem notificação");
        assert_eq!(attention.extras(), (None, Some(Sound::Waiting)));
        attention.preferences(true, false);
        attention.finished();
        assert_eq!(attention.extras(), (Some(done_message()), None), "sem som");
    }

    #[test]
    fn terminal_items_are_private_and_focus_only_suppresses_native_alert() {
        let mut attention = Attention::default();
        let start = Instant::now();
        let at = |seconds| start + Duration::from_secs(seconds);
        let (out, mut inbox) = mpsc::channel(8);
        attention.subscribe(&out);
        attention.presence(&out, true, false, Some("term_1".into()));
        assert_eq!(attention.focused_terminals(), ["term_1"]);
        let item = AttentionItem::new(AttentionKind::Question, "", "term_1");
        assert_eq!(attention.step(vec![item.clone()], at(0)), None);
        let changed = inbox.try_recv().unwrap();
        assert_eq!(changed["params"]["items"], json!([item]));
        assert_eq!(
            changed["params"]["items"][0].as_object().unwrap().len(),
            3,
            "sem texto da notificação"
        );
        attention.presence(&out, false, false, Some("term_1".into()));
        assert!(attention.focused_terminals().is_empty());
        assert_eq!(
            attention.step(vec![item.clone()], at(1)),
            None,
            "item já visto com a janela focada"
        );
        attention.presence(&out, false, false, None);
        assert_eq!(
            attention.step(vec![item], at(2)),
            None,
            "item já contabilizado"
        );
    }

    #[test]
    fn rate_limit_holds_and_failed_popup_falls_back_to_native() {
        let mut attention = Attention::default();
        let start = Instant::now();
        let at = |seconds| start + Duration::from_secs(seconds);
        attention.step(Vec::new(), at(0));
        let first = item(AttentionKind::Vault, "1");
        assert!(attention.step(vec![first.clone()], at(1)).is_some());
        let second = item(AttentionKind::Credential, "2");
        let items = vec![first, second];
        assert_eq!(attention.step(items.clone(), at(2)), None);
        assert!(
            attention.step(items.clone(), at(7)).is_some(),
            "adiada, não perdida"
        );

        let (out, _inbox) = mpsc::channel(8);
        attention.presence(&out, false, true, None);
        assert_eq!(attention.step(items.clone(), at(20)), None);
        attention.presence(&out, false, false, None);
        assert!(attention.step(items, at(30)).is_some());
    }
}
