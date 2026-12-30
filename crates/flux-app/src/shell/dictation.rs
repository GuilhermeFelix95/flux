//! Ditado no composer: gravar, transcrever no computador e pôr o texto no campo para revisar.

use super::*;
use crate::speech;

/// Dono de um ditado do painel compacto: `bot:` + conversa (vazio é o Flux Bot).
pub(crate) const BOT_OWNER: &str = "bot:";

fn bot_owner(owner: &str) -> Option<Option<String>> {
    owner
        .strip_prefix(BOT_OWNER)
        .map(|id| (!id.is_empty()).then(|| id.to_owned()))
}

/// Segurar o atalho além disso encerra ao soltar; um toque alterna.
const HOLD: Duration = Duration::from_millis(400);
/// Relógio e progresso; a onda tem ritmo próprio.
const STATUS_TICK: Duration = Duration::from_millis(250);
const WAVE_FRAME: Duration = Duration::from_millis(33);

/// Onda do microfone em entidade própria: redesenha só ela, não a janela inteira.
pub(crate) struct Wave {
    meter: speech::Meter,
    theme: Theme,
}

impl Wave {
    fn new(meter: speech::Meter, theme: Theme, cx: &mut Context<Self>) -> Self {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(WAVE_FRAME).await;
                // A entidade some junto com a gravação.
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    break;
                }
            }
        })
        .detach();
        Self { meter, theme }
    }
}

impl Render for Wave {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let levels = self.meter.levels();
        let color = self.theme.fg;
        // Largura fixa: o som novo entra pela direita sem empurrar o resto.
        let silence = speech::LEVELS.saturating_sub(levels.len());
        div()
            .flex()
            .items_center()
            .gap(px(2.))
            .size_full()
            .children(
                std::iter::repeat_n(0., silence)
                    .chain(levels)
                    .map(move |level| {
                        div()
                            .w(px(2.))
                            .h(px(2. + level * 18.))
                            .rounded_full()
                            .bg(rgb(color))
                    }),
            )
    }
}

enum Phase {
    Downloading,
    Recording(speech::Recording, Instant, Entity<Wave>),
    Transcribing,
}

pub(crate) struct Dictation {
    thread: String,
    model: speech::VoiceModel,
    phase: Phase,
    /// Enviar assim que o texto chegar.
    send_after: bool,
    /// Momento em que o atalho foi apertado, enquanto segue apertado.
    pressed: Option<Instant>,
    id: u64,
}

/// O que o composer desenha.
#[derive(Clone)]
pub(crate) enum DictationView {
    Downloading(speech::VoiceModel, u64),
    Recording { wave: Entity<Wave>, seconds: u64 },
    Transcribing,
    Message(SharedString),
}

impl Shell {
    pub(crate) fn toggle_dictation(
        &mut self,
        thread: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match self.dictation.as_ref() {
            None => self.start_dictation(thread, window, cx),
            Some(d) if matches!(d.phase, Phase::Recording(..)) => {
                self.finish_dictation(false, window, cx);
            }
            // Baixando ou transcrevendo: não há o que alternar.
            Some(_) => {}
        }
    }

    fn start_dictation(&mut self, thread: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.dictation_id += 1;
        let id = self.dictation_id;
        let model = self.prefs.voice_model;
        let phase = if model.ready() {
            match speech::Recording::start() {
                Ok(recording) => {
                    speech::warm_up(model);
                    let theme = self.theme;
                    let meter = recording.meter();
                    let wave = cx.new(|cx| Wave::new(meter, theme, cx));
                    Phase::Recording(recording, Instant::now(), wave)
                }
                Err(error) => return self.dictation_message(thread, error, cx),
            }
        } else {
            if !self.start_voice_download(model, window, cx) {
                return self.dictation_message(
                    thread,
                    "Outro modelo de voz está sendo baixado.".into(),
                    cx,
                );
            }
            Phase::Downloading
        };
        self.dictation = Some(Dictation {
            thread: thread.to_owned(),
            model,
            phase,
            send_after: false,
            pressed: None,
            id,
        });
        cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(STATUS_TICK).await;
                let alive =
                    this.update_in(cx, |this, window, cx| this.dictation_tick(id, window, cx));
                if !alive.unwrap_or(false) {
                    break;
                }
            }
        })
        .detach();
        self.sync_dictation(cx);
    }

    pub(crate) fn voice_model(&self) -> speech::VoiceModel {
        self.prefs.voice_model
    }

    pub(crate) fn set_voice_model(&mut self, model: speech::VoiceModel, cx: &mut Context<Self>) {
        self.prefs.voice_model = model;
        self.persist_prefs(cx);
        cx.notify();
    }

    pub(crate) fn voice_download_status(
        &self,
        model: speech::VoiceModel,
    ) -> Option<Result<u64, &str>> {
        if self.voice_download == Some(model) {
            return Some(Ok(model.download_percent()));
        }
        self.voice_download_error
            .as_ref()
            .filter(|(failed, _)| *failed == model)
            .map(|(_, error)| Err(error.as_str()))
    }

    pub(crate) fn voice_download_busy(&self) -> bool {
        self.voice_download.is_some()
    }

    pub(crate) fn start_voice_download(
        &mut self,
        model: speech::VoiceModel,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if let Some(active) = self.voice_download {
            return active == model;
        }
        self.voice_download = Some(model);
        self.voice_download_error = None;
        let download = cx
            .background_executor()
            .spawn(async move { speech::download(model) });
        cx.spawn_in(window, async move |this, cx| {
            let result = download.await;
            let _ = this.update(cx, |this, cx| {
                this.voice_download = None;
                if let Err(error) = &result {
                    this.voice_download_error = Some((model, error.clone()));
                }
                if let Some(dictation) = this
                    .dictation
                    .take_if(|d| d.model == model && matches!(d.phase, Phase::Downloading))
                {
                    let message = match result {
                        Ok(()) => "Modelo de voz pronto. Clique no microfone e fale.".to_owned(),
                        Err(error) => error,
                    };
                    this.dictation_message(&dictation.thread, message, cx);
                }
                cx.notify();
            });
        })
        .detach();
        cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(STATUS_TICK).await;
                if !this
                    .update(cx, |this, cx| {
                        let downloading = this.voice_download == Some(model);
                        if downloading {
                            cx.notify();
                        }
                        downloading
                    })
                    .unwrap_or(false)
                {
                    break;
                }
            }
        })
        .detach();
        cx.notify();
        true
    }

    /// Atualiza o tempo e o progresso. `false` encerra o relógio.
    fn dictation_tick(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(dictation) = self.dictation.as_mut().filter(|d| d.id == id) else {
            return false;
        };
        let hidden = bot_owner(&dictation.thread).is_some_and(|key| {
            !self.bot_panel_open
                || self.assistant_open
                || self.settings_open
                || self.bot_thread != key
        });
        if let Phase::Recording(recording, started, _) = &mut dictation.phase {
            if hidden {
                // O que foi dito fica no rascunho daquele bot.
                self.finish_dictation(false, window, cx);
                return false;
            }
            if recording.failed() {
                let thread = dictation.thread.clone();
                self.dictation = None;
                self.dictation_message(&thread, "Nenhum microfone disponível.".into(), cx);
                return false;
            }
            if started.elapsed().as_secs() >= speech::MAX_SECONDS {
                self.finish_dictation(false, window, cx);
                return false;
            }
        }
        self.sync_dictation(cx);
        true
    }

    /// Para de gravar e transcreve.
    pub(crate) fn finish_dictation(
        &mut self,
        send: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(dictation) = self.dictation.as_mut() else {
            return;
        };
        dictation.send_after |= send;
        let Phase::Recording(..) = dictation.phase else {
            return;
        };
        let Phase::Recording(recording, ..) =
            std::mem::replace(&mut dictation.phase, Phase::Transcribing)
        else {
            return;
        };
        let id = dictation.id;
        let model = dictation.model;
        let work = cx
            .background_executor()
            .spawn(async move { speech::transcribe(model, recording.finish()) });
        cx.spawn_in(window, async move |this, cx| {
            let text = work.await;
            let _ = this.update_in(cx, |this, window, cx| {
                // Cancelado no meio: o texto é descartado.
                let Some(dictation) = this.dictation.take_if(|d| d.id == id) else {
                    return;
                };
                let thread = dictation.thread;
                match text {
                    Ok(text) if text.is_empty() => {
                        this.dictation_message(&thread, "Nenhuma fala detectada.".into(), cx);
                    }
                    Ok(text) if bot_owner(&thread).is_some() => {
                        let key = bot_owner(&thread).flatten();
                        this.sync_dictation(cx);
                        if let Some(panel) = this.bot_panel.clone() {
                            panel.update(cx, |panel, cx| {
                                panel.insert_spoken(key, &text, dictation.send_after, window, cx);
                            });
                        }
                    }
                    Ok(text) => {
                        this.insert_in_composer(&thread, &format!("{text} "), window, cx);
                        this.sync_dictation(cx);
                        if dictation.send_after {
                            this.send(&thread, window, cx);
                        }
                    }
                    Err(error) => this.dictation_message(&thread, error, cx),
                }
            });
        })
        .detach();
        self.sync_dictation(cx);
    }

    /// Descarta o áudio. `false`: não havia ditado a cancelar.
    pub(crate) fn cancel_dictation(&mut self, cx: &mut Context<Self>) -> bool {
        // O download continua: só gravação e transcrição são descartáveis.
        if self
            .dictation
            .take_if(|d| !matches!(d.phase, Phase::Downloading))
            .is_none()
        {
            return false;
        }
        self.sync_dictation(cx);
        true
    }

    /// Enviar durante o ditado: termina a transcrição e envia junto.
    pub(crate) fn send_after_dictation(
        &mut self,
        thread: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let busy = self
            .dictation
            .as_ref()
            .is_some_and(|d| d.thread == thread && !matches!(d.phase, Phase::Downloading));
        if busy {
            self.finish_dictation(true, window, cx);
        }
        busy
    }

    /// `Ctrl+Shift+M`: toque alterna; segurar grava até soltar.
    pub(crate) fn dictation_key_down(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let panel_focused = self.bot_panel_open
            && self
                .bot_panel
                .as_ref()
                .is_some_and(|panel| panel.read(cx).input_focused(window, cx));
        let target = if panel_focused {
            Some(format!(
                "{BOT_OWNER}{}",
                self.bot_thread.as_deref().unwrap_or_default()
            ))
        } else {
            self.store.read(cx).focused.clone()
        };
        let Some(thread) = target else {
            return;
        };
        let starting = self.dictation.is_none();
        self.toggle_dictation(&thread, window, cx);
        if starting && let Some(dictation) = self.dictation.as_mut() {
            dictation.pressed = Some(Instant::now());
        }
    }

    pub(crate) fn dictation_key_up(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let held = self
            .dictation
            .as_mut()
            .and_then(|d| d.pressed.take())
            .is_some_and(|at| at.elapsed() >= HOLD);
        if held {
            self.finish_dictation(false, window, cx);
        }
    }

    fn dictation_message(&mut self, thread: &str, message: String, cx: &mut Context<Self>) {
        let view = DictationView::Message(message.into());
        if let Some(key) = bot_owner(thread) {
            self.set_panel_dictation(Some((key, view)), cx);
        } else if let Some(composer) = self.composers.get_mut(thread) {
            composer.dictation = Some(view);
        }
        cx.notify();
    }

    /// Leva o estado atual ao composer da conversa que está ditando.
    fn sync_dictation(&mut self, cx: &mut Context<Self>) {
        let current = self.dictation.as_ref().map(|d| {
            let view = match &d.phase {
                Phase::Downloading => {
                    DictationView::Downloading(d.model, d.model.download_percent())
                }
                Phase::Recording(_, started, wave) => DictationView::Recording {
                    wave: wave.clone(),
                    seconds: started.elapsed().as_secs(),
                },
                Phase::Transcribing => DictationView::Transcribing,
            };
            (d.thread.clone(), view)
        });
        for (thread, composer) in &mut self.composers {
            composer.dictation = current
                .as_ref()
                .filter(|(owner, _)| owner == thread)
                .map(|(_, view)| view.clone());
        }
        let panel = current
            .as_ref()
            .and_then(|(owner, view)| Some((bot_owner(owner)?, view.clone())));
        self.set_panel_dictation(panel, cx);
        cx.notify();
    }

    fn set_panel_dictation(
        &mut self,
        current: Option<(Option<String>, DictationView)>,
        cx: &mut Context<Self>,
    ) {
        if let Some(panel) = &self.bot_panel {
            panel.update(cx, |panel, cx| {
                panel.dictation = current;
                cx.notify();
            });
        }
    }
}
