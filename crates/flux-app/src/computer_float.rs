//! Botão flutuante de parar. É um processo à parte porque, no Wayland, uma janela comum não
//! fica por cima das outras; forçado no XWayland, o botão fica.

use std::{
    io::{BufRead, BufReader, Read},
    process::{Child, Command, Stdio},
};

use flux_protocol::tr;
use futures::channel::oneshot;
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::{
    components::{self, ButtonKind},
    theme::Theme,
};

pub(crate) const FLAG: &str = "--computer-stop";
const SIZE: (f32, f32) = (300., 48.);

/// O botão aberto. Ao ser descartado, o processo morre junto.
pub(crate) struct Float(Child);

impl Float {
    /// O receptor resolve quando o usuário clica em Parar.
    pub(crate) fn open() -> std::io::Result<(Self, oneshot::Receiver<()>)> {
        let mut command = Command::new(std::env::current_exe()?);
        command
            .arg(FLAG)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped());
        if cfg!(target_os = "linux") && std::env::var_os("DISPLAY").is_some() {
            command.env_remove("WAYLAND_DISPLAY");
        }
        let mut child = command.spawn()?;
        let output = child.stdout.take();
        let (clicked, receiver) = oneshot::channel();
        std::thread::spawn(move || {
            let Some(output) = output else { return };
            if BufReader::new(output)
                .lines()
                .map_while(Result::ok)
                .any(|line| line == "stop")
            {
                let _ = clicked.send(());
            }
        });
        Ok((Self(child), receiver))
    }
}

impl Drop for Float {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

struct Button {
    theme: Theme,
}

impl Render for Button {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        div()
            .size_full()
            .flex()
            .items_center()
            .justify_between()
            .px(px(12.))
            .bg(rgb(theme.pane))
            .border_1()
            .border_color(rgb(theme.warn))
            .text_color(rgb(theme.fg))
            .text_size(px(12.5))
            .child(tr!(
                "O agente está usando a tela",
                "The agent is using the screen"
            ))
            .child(
                components::button(
                    "computer-stop",
                    theme,
                    ButtonKind::Secondary,
                    tr!("Parar", "Stop"),
                )
                .on_click(cx.listener(|_, _, _, cx| {
                    println!("stop");
                    cx.quit();
                })),
            )
    }
}

/// O processo do botão.
pub(crate) fn run() {
    // Se o Flux morrer, o stdin fecha e o botão some.
    std::thread::spawn(|| {
        let mut sink = [0u8; 64];
        while std::io::stdin().read(&mut sink).is_ok_and(|read| read > 0) {}
        std::process::exit(0);
    });
    gpui_kit::application()
        .with_assets(crate::icons::Icons)
        .run(|cx| {
            gpui_kit::init(cx);
            let size = size(px(SIZE.0), px(SIZE.1));
            let screen = cx.primary_display().map(|d| d.bounds()).unwrap_or_default();
            let origin = point(
                screen.origin.x + (screen.size.width - size.width) / 2.,
                screen.origin.y + px(40.),
            );
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(origin, size))),
                titlebar: None,
                kind: WindowKind::PopUp,
                focus: false,
                is_movable: false,
                app_id: Some(crate::app_id()),
                ..Default::default()
            };
            let open = cx.open_window(options, |window, cx| {
                let theme = crate::shell::saved_theme(window);
                cx.new(|_| Button { theme })
            });
            open.detach_and_log_err(cx);
        });
}
