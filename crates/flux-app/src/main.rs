// Sem janela de console atrás do app no Windows.
#![cfg_attr(windows, windows_subsystem = "windows")]

mod blocks;
mod chat_links;
mod clock;
mod components;
mod computer_float;
mod icons;
mod keys;
mod motion;
mod prefs;
mod shell;
mod speech;
mod state;
mod theme;
mod update;
mod visual;

use std::borrow::Cow;

use gpui_kit::*;

/// Identidade da janela na dock; o build de desenvolvimento usa outra.
pub(crate) fn app_id() -> String {
    std::env::var("FLUX_APP_ID").unwrap_or_else(|_| "flux".into())
}

fn main() {
    flux_protocol::os::init_env();
    flux_protocol::i18n::set_language(prefs::UiPrefs::load().language.as_deref());
    if std::env::args().any(|arg| arg == computer_float::FLAG) {
        return computer_float::run();
    }
    gpui_kit::application().with_assets(icons::Icons).run(|cx| {
        gpui_kit::init(cx);
        let fonts: [&[u8]; 4] = [
            include_bytes!("../assets/fonts/Geist-Regular.ttf"),
            include_bytes!("../assets/fonts/Geist-SemiBold.ttf"),
            include_bytes!("../assets/fonts/GeistMono-Regular.ttf"),
            include_bytes!("../assets/fonts/GeistMono-Bold.ttf"),
        ];
        if let Err(error) = cx
            .text_system()
            .add_fonts(fonts.into_iter().map(Cow::Borrowed).collect())
        {
            eprintln!("fontes: {error:#}");
        }
        // Teclas que o terminal precisa receber em vez da navegação de foco.
        cx.bind_keys(
            ["tab", "shift-tab", "escape"]
                .map(|key| KeyBinding::new(key, NoAction {}, Some(shell::TERMINAL_CONTEXT))),
        );
        cx.on_window_closed(|cx, _| {
            eprintln!("Flux: janela fechada, {} restantes", cx.windows().len());
            // O aviso flutuante sozinho não mantém o app vivo.
            if cx.windows().iter().all(|w| shell::is_attention_alert(*w)) {
                cx.quit();
            }
        })
        .detach();

        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                None,
                size(px(1280.), px(820.)),
                cx,
            ))),
            titlebar: Some(TitlebarOptions {
                title: Some("Flux".into()),
                ..Default::default()
            }),
            app_id: Some(app_id()),
            window_decorations: Some(WindowDecorations::Server),
            ..Default::default()
        };
        gpui_kit::open_window(options, cx, |window, cx| {
            let view = cx.new(|cx| shell::Shell::new(window, cx));
            let weak = view.downgrade();
            window.on_window_should_close(cx, move |window, cx| {
                weak.update(cx, |shell, cx| shell.on_window_should_close(window, cx))
                    .unwrap_or_else(|_| {
                        eprintln!("Flux: pedido de fechamento da janela pelo sistema");
                        true
                    })
            });
            view
        })
        .detach_and_log_err(cx);
        cx.activate(true);
    });
}
