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
    use crate::{Desktop, Key, parse_chord, strokes};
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
            match action {
                Action::Screenshot => {
                    let view = View::new(self.screenshot().await?, &self.monitors())?;
                    self.view = Some(view.clone());
                    return Ok(Outcome::Seen(view));
                }
                Action::Open { app } => {
                    let before = self.front().await;
                    let title = crate::open_app(app)?;
                    let mut front = self.opened(&title, before.as_deref(), stop).await?;
                    // O GNOME não deixa um app em segundo plano passar à frente sozinho;
                    // pela busca das Atividades ele vem.
                    if front.is_none() && gnome() {
                        self.search_and_open(&title).await?;
                        front = self.opened(&title, before.as_deref(), stop).await?;
                        if front.is_none() {
                            self.tap(&parse_chord("esc")?).await?;
                        }
                    }
                    return Ok(Outcome::Listed(match front {
                        Some(list) => format!("{title} aberto.\n{list}"),
                        None => format!(
                            "{title} foi chamado, mas não veio para a frente. Confira com \
                             uma captura antes de digitar."
                        ),
                    }));
                }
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
                        pause(4).await;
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

        /// Primeira linha da lista de elementos: a janela em foco.
        async fn front(&mut self) -> Option<String> {
            let list = self.elements().await.ok()?;
            list.lines().next().map(str::to_owned)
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
            for key in strokes(c) {
                self.tap(&[key]).await?;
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
