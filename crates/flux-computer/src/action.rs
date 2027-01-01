//! O que o agente pode pedir, em coordenadas da última captura.

use serde::Deserialize;

use crate::{Button, View};

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum Action {
    Screenshot,
    /// Abre um app instalado pelo nome.
    Open {
        app: String,
    },
    /// Fecha a janela em foco, só se foi aberta por um `Open`.
    Close,
    /// Lista o que dá para acionar na janela ativa, sem usar a imagem.
    Elements,
    Press {
        element: usize,
    },
    SetText {
        element: usize,
        text: String,
    },
    Move {
        x: f64,
        y: f64,
    },
    Click {
        x: f64,
        y: f64,
        #[serde(default)]
        button: Button,
        /// 2 é clique duplo.
        #[serde(default = "once")]
        count: u8,
    },
    Drag {
        x: f64,
        y: f64,
        to_x: f64,
        to_y: f64,
    },
    /// Positivo desce e vai para a direita, em "cliques" da roda.
    Scroll {
        x: f64,
        y: f64,
        #[serde(default)]
        dx: f64,
        #[serde(default)]
        dy: f64,
    },
    Type {
        text: String,
    },
    Key {
        keys: String,
    },
    Wait {
        ms: u64,
    },
}

fn once() -> u8 {
    1
}

impl Action {
    /// Frase curta para o histórico que o usuário vê. O texto digitado não entra.
    pub fn summary(&self) -> String {
        match self {
            Action::Screenshot => "viu a tela".into(),
            Action::Open { app } => format!("abriu {app}"),
            Action::Close => "fechou uma janela que abriu".into(),
            Action::Elements => "leu os elementos da janela".into(),
            Action::Press { .. } => "acionou um elemento".into(),
            Action::SetText { text, .. } => {
                format!("preencheu {} caracteres", text.chars().count())
            }
            Action::Move { .. } => "moveu o mouse".into(),
            Action::Click { count: 2, .. } => "clicou duas vezes".into(),
            Action::Click {
                button: Button::Right,
                ..
            } => "clicou com o botão direito".into(),
            Action::Click { .. } => "clicou".into(),
            Action::Drag { .. } => "arrastou".into(),
            Action::Scroll { .. } => "rolou a tela".into(),
            Action::Type { text } => format!("digitou {} caracteres", text.chars().count()),
            Action::Key { keys } => format!("apertou {keys}"),
            Action::Wait { .. } => "esperou".into(),
        }
    }
}

pub enum Outcome {
    Done,
    Seen(View),
    Listed(String),
}

mod perform {
    use super::*;
    use crate::{App, Desktop, Key, parse_chord, strokes};
    use anyhow::{Context, Result, ensure};
    use std::{
        sync::atomic::{AtomicBool, Ordering},
        time::Duration,
    };

    /// Passo de rolagem de um "clique" da roda, em pixels lógicos.
    const NOTCH: f64 = 40.0;
    const MAX_TEXT: usize = 5000;

    async fn pause(ms: u64) {
        async_io::Timer::after(Duration::from_millis(ms)).await;
    }

    fn check(stop: &AtomicBool) -> Result<()> {
        ensure!(
            !stop.load(Ordering::SeqCst),
            "o usuário parou o controle do computador"
        );
        Ok(())
    }

    impl Desktop {
        /// Executa uma ação. `stop` interrompe no meio de textos e esperas longos.
        pub async fn perform(&mut self, action: &Action, stop: &AtomicBool) -> Result<Outcome> {
            check(stop)?;
            #[cfg(target_os = "macos")]
            let before = matches!(
                action,
                Action::Press { .. } | Action::Click { .. } | Action::Key { .. }
            )
            .then(|| self.existing());
            match action {
                Action::Screenshot => {
                    let view = View::new(self.screenshot().await?, &self.monitors())?;
                    self.view = Some(view.clone());
                    return Ok(Outcome::Seen(view));
                }
                Action::Open { app } => {
                    let app = crate::find_app(app)?;
                    return Ok(Outcome::Listed(self.open_app(&app, stop).await?));
                }
                Action::Close => return Ok(Outcome::Listed(self.close_own().await?)),
                Action::Elements => return Ok(Outcome::Listed(self.elements().await?)),
                Action::Press { element } => {
                    self.press(*element).await?;
                    // Toques em sequência rápida se perdem em alguns apps.
                    pause(80).await;
                }
                Action::SetText { element, text } => {
                    ensure!(text.chars().count() <= MAX_TEXT, "texto grande demais");
                    self.set_text(*element, text).await?;
                }
                Action::Move { x, y } => self.point(*x, *y).await?,
                Action::Click {
                    x,
                    y,
                    button,
                    count,
                } => {
                    self.point(*x, *y).await?;
                    for _ in 0..(*count).clamp(1, 3) {
                        self.button(*button, true).await?;
                        pause(30).await;
                        self.button(*button, false).await?;
                        pause(60).await;
                    }
                }
                Action::Drag { x, y, to_x, to_y } => {
                    let from = self.desktop_point(*x, *y)?;
                    let to = self.desktop_point(*to_x, *to_y)?;
                    self.move_to(from.0, from.1).await?;
                    self.button(Button::Left, true).await?;
                    // Em passos: muitos apps só reconhecem o arrasto se virem o caminho.
                    let mut moved = Ok(());
                    for step in 1..=10 {
                        pause(20).await;
                        let t = f64::from(step) / 10.0;
                        moved = self
                            .move_to(from.0 + (to.0 - from.0) * t, from.1 + (to.1 - from.1) * t)
                            .await;
                        if moved.is_err() {
                            break;
                        }
                    }
                    self.button(Button::Left, false).await?;
                    moved?;
                }
                Action::Scroll { x, y, dx, dy } => {
                    self.point(*x, *y).await?;
                    self.scroll(dx.clamp(-50.0, 50.0) * NOTCH, dy.clamp(-50.0, 50.0) * NOTCH)
                        .await?;
                }
                Action::Type { text } => {
                    ensure!(text.chars().count() <= MAX_TEXT, "texto grande demais");
                    for c in text.chars().filter(|c| *c != '\r') {
                        check(stop)?;
                        self.write(c).await?;
                        pause(6).await;
                    }
                }
                Action::Key { keys } => self.tap(&parse_chord(keys)?).await?,
                Action::Wait { ms } => {
                    for _ in 0..(*ms).min(10_000).div_ceil(100) {
                        check(stop)?;
                        pause(100).await;
                    }
                }
            }
            #[cfg(target_os = "macos")]
            if let Some(before) = before {
                self.adopt(&before).await;
            }
            // Quem digita ou clica precisa saber onde foi parar.
            if matches!(
                action,
                Action::Type { .. } | Action::Key { .. } | Action::Click { .. }
            ) {
                pause(150).await;
                if let Some(front) = self.front().await {
                    return Ok(Outcome::Listed(format!("feito. Em foco agora: {front}")));
                }
            }
            Ok(Outcome::Done)
        }

        /// Fecha a janela em foco, desde que tenha sido aberta por um `Open`.
        async fn close_own(&mut self) -> Result<String> {
            self.front().await;
            let front = self.front_window().filter(|id| self.opened.contains(id));
            let id = front.context(
                "a janela em foco não foi aberta por você nesta tarefa; não a feche. Traga a sua \
                 com computer_open antes",
            )?;
            if !self.close_window(&id).await? {
                return Ok(
                    "a janela continua aberta: o app deve ter pedido confirmação. Não \
                           descarte o que não foi criado por você; se for só o seu teste, confira \
                           o diálogo"
                        .into(),
                );
            }
            self.opened.remove(&id);
            Ok("janela fechada".into())
        }

        /// Pede para a janela em foco fechar e diz se ela sumiu. No Mac há um botão para isso.
        #[cfg(not(target_os = "macos"))]
        async fn close_window(&mut self, id: &str) -> Result<bool> {
            self.tap(&parse_chord("alt+f4")?).await?;
            pause(700).await;
            Ok(!self.windows().await.iter().any(|(_, open)| open == id))
        }

        /// Primeira linha da lista de elementos: a janela em foco.
        async fn front(&mut self) -> Option<String> {
            let list = self.elements().await.ok()?;
            list.lines().next().map(str::to_owned)
        }

        /// Abre o app, ou traz a janela que ele já tem, e conta qual dos dois aconteceu.
        async fn open_app(&mut self, app: &App, stop: &AtomicBool) -> Result<String> {
            let before = self.front().await;
            let open = self.windows().await;
            let running = open.iter().any(|(name, _)| app.is(name));
            // Pedir de novo a um app aberto cria outra janela; a busca traz a que existe.
            let mut front = None;
            #[cfg(target_os = "macos")]
            let was_running = app.running();
            if !(running && gnome()) {
                app.launch()?;
                front = self.opened(&app.title, before.as_deref(), stop).await?;
            }
            if front.is_none() && gnome() {
                self.search_and_open(&app.title).await?;
                front = self.opened(&app.title, before.as_deref(), stop).await?;
                if front.is_none() {
                    self.tap(&parse_chord("esc")?).await?;
                }
            }
            let title = &app.title;
            let Some(list) = front else {
                return Ok(format!(
                    "{title} foi chamado, mas não veio para a frente. Confira com uma captura \
                     antes de digitar."
                ));
            };
            let note = match self.front_window() {
                Some(id) if open.iter().any(|(_, known)| *known == id) => {
                    "já estava aberto antes: não feche a janela, só o que você criar nela"
                }
                Some(id) => {
                    #[cfg(target_os = "macos")]
                    if !was_running {
                        self.launched.insert(id.clone());
                    }
                    self.opened.insert(id);
                    "janela aberta por você agora: feche-a com computer_close quando terminar"
                }
                None => "feche ao terminar apenas o que você abriu",
            };
            Ok(format!("{title} na frente ({note}).\n{list}"))
        }

        /// Espera o app aparecer na frente e devolve o que há nele.
        async fn opened(
            &mut self,
            title: &str,
            before: Option<&str>,
            stop: &AtomicBool,
        ) -> Result<Option<String>> {
            for _ in 0..10 {
                pause(300).await;
                check(stop)?;
                let Ok(list) = self.elements().await else {
                    continue;
                };
                if came_forward(list.lines().next().unwrap_or_default(), before, title) {
                    return Ok(Some(list));
                }
            }
            Ok(None)
        }

        /// Um caractere; pode levar mais de um toque.
        async fn write(&self, c: char) -> Result<()> {
            let strokes = strokes(c);
            let composed = strokes.len() > 1;
            for key in strokes {
                self.tap(&[key]).await?;
            }
            // O acento é composto pelo app; sem respiro, as letras seguintes passam na frente.
            if composed {
                pause(25).await;
            }
            Ok(())
        }

        async fn search_and_open(&self, title: &str) -> Result<()> {
            self.tap(&parse_chord("super")?).await?;
            pause(800).await;
            for c in title.chars() {
                self.write(c).await?;
                pause(10).await;
            }
            pause(900).await;
            self.tap(&parse_chord("enter")?).await
        }

        fn desktop_point(&self, x: f64, y: f64) -> Result<(f64, f64)> {
            self.view
                .as_ref()
                .context("tire uma captura antes de usar coordenadas")?
                .to_desktop(x, y)
        }

        async fn point(&self, x: f64, y: f64) -> Result<()> {
            let (x, y) = self.desktop_point(x, y)?;
            self.move_to(x, y).await?;
            pause(30).await;
            Ok(())
        }

        /// Aperta na ordem e solta na inversa; solta mesmo se algo falhar no meio.
        async fn tap(&self, keys: &[Key]) -> Result<()> {
            let mut pressed = 0;
            let mut result = Ok(());
            for key in keys {
                result = self.key(*key, true).await;
                if result.is_err() {
                    break;
                }
                pressed += 1;
            }
            for key in keys[..pressed].iter().rev() {
                let released = self.key(*key, false).await;
                result = result.and(released);
            }
            result
        }
    }
}

fn gnome() -> bool {
    std::env::var("XDG_CURRENT_DESKTOP").is_ok_and(|desktop| desktop.contains("GNOME"))
}

/// A janela em foco é outra, ou já era a do app pedido.
fn came_forward(front: &str, before: Option<&str>, title: &str) -> bool {
    !front.is_empty()
        && (before != Some(front) || front.to_lowercase().contains(&title.to_lowercase()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_app_counts_as_open_only_when_it_is_in_front() {
        let chat = "Janela: flux-app — Flux";
        assert!(!came_forward(chat, Some(chat), "Configurações"));
        assert!(came_forward(
            "Janela: gnome-control-center — Configurações",
            Some(chat),
            "Configurações"
        ));
        assert!(came_forward(chat, Some(chat), "Flux"));
        assert!(!came_forward("", Some(chat), "Flux"));
    }

    #[test]
    fn actions_come_from_json_and_typed_text_stays_out_of_the_history() {
        let click: Action = serde_json::from_str(r#"{"action":"click","x":10,"y":20}"#).unwrap();
        assert_eq!(
            click,
            Action::Click {
                x: 10.0,
                y: 20.0,
                button: Button::Left,
                count: 1
            }
        );
        let typed: Action = serde_json::from_str(r#"{"action":"type","text":"senha123"}"#).unwrap();
        assert_eq!(typed.summary(), "digitou 8 caracteres");
        assert!(serde_json::from_str::<Action>(r#"{"action":"format_disk"}"#).is_err());
    }
}
