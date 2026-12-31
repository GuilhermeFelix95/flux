//! Painel Navegador: a tela ao vivo à direita da conversa.

use flux_protocol::{tr, trf};
use gpui_kit::component::input::Input;
use gpui_kit::prelude::*;
use gpui_kit::*;
use serde_json::{Value, json};

use crate::{components::icon_button, shell::Shell, theme::Theme};

/// Altura de uma "linha" de rolagem, em pixels.
const LINE: f32 = 20.;

/// Converte um ponto da janela em coordenada da página, desenhada com `Contain`.
fn page_point(
    area: (f32, f32, f32, f32),
    page: (f32, f32),
    at: (f32, f32),
) -> Option<(f32, f32, f32)> {
    let (left, top, width, height) = area;
    let scale = (width / page.0).min(height / page.1);
    if !(scale.is_finite() && scale > 0.) {
        return None;
    }
    let x = (at.0 - left - (width - page.0 * scale) / 2.) / scale;
    let y = (at.1 - top - (height - page.1 * scale) / 2.) / scale;
    ((0. ..=page.0).contains(&x) && (0. ..=page.1).contains(&y)).then_some((x, y, scale))
}

/// Pressionar e soltar no formato do transmissor; `None` se a tecla não é da página.
fn key_messages(key: &str, typed: Option<&str>, modifiers: u8) -> Option<[Value; 2]> {
    let (name, text) = match key {
        "enter" => ("Enter", Some("\r")),
        "backspace" => ("Backspace", None),
        "tab" => ("Tab", None),
        "escape" => ("Escape", None),
        "delete" => ("Delete", None),
        "left" => ("ArrowLeft", None),
        "right" => ("ArrowRight", None),
        "up" => ("ArrowUp", None),
        "down" => ("ArrowDown", None),
        "home" => ("Home", None),
        "end" => ("End", None),
        "pageup" => ("PageUp", None),
        "pagedown" => ("PageDown", None),
        "space" => (" ", Some(" ")),
        _ => {
            let typed = typed.filter(|t| !t.is_empty())?;
            (typed, Some(typed))
        }
    };
    let message = |event: &str| {
        let mut message = json!({"type": "input_keyboard", "eventType": event, "key": name, "modifiers": modifiers});
        if let Some(text) = text.filter(|_| event == "keyDown") {
            message["text"] = text.into();
        }
        message
    };
    Some([message("keyDown"), message("keyUp")])
}

impl Shell {
    fn browser_mouse(
        &mut self,
        event: &str,
        at: Point<Pixels>,
        button: &str,
        extra: Value,
        cx: &mut Context<Self>,
    ) {
        let bounds = self.browser_area.get();
        let area = (
            bounds.origin.x.into(),
            bounds.origin.y.into(),
            bounds.size.width.into(),
            bounds.size.height.into(),
        );
        self.store.update(cx, |store, _| {
            let Some(shot) = &store.browser.shot else {
                return;
            };
            let at = (at.x.into(), at.y.into());
            let Some((x, y, scale)) = page_point(area, (shot.width, shot.height), at) else {
                return;
            };
            let mut message = json!({"type": "input_mouse", "eventType": event, "x": x, "y": y,
                "button": button, "clickCount": 1});
            if event == "mouseWheel" {
                // Na página, positivo rola para baixo.
                let delta =
                    |key: &str| -f64::from(scale).recip() * extra[key].as_f64().unwrap_or(0.);
                message["deltaX"] = delta("x").into();
                message["deltaY"] = delta("y").into();
            }
            store.browser_input(message);
        });
    }

    fn browser_key(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.has_modal_overlay() {
            return;
        }
        let keystroke = &event.keystroke;
        let held = keystroke.modifiers;
        if held.control || held.platform {
            // Atalhos continuam do Flux; só colar vai para a página.
            if keystroke.key == "v"
                && let Some(text) = cx.read_from_clipboard().and_then(|c| c.text())
            {
                self.store.update(cx, |s, _| {
                    s.browser_input(json!({"type": "input_insert_text", "text": text}))
                });
                cx.stop_propagation();
            }
            return;
        }
        let modifiers = u8::from(held.alt) | (u8::from(held.shift) << 3);
        let typed = keystroke.key_char.as_deref();
        if let Some(messages) = key_messages(&keystroke.key, typed, modifiers) {
            self.store.update(cx, |s, _| {
                messages.into_iter().for_each(|m| s.browser_input(m))
            });
            cx.stop_propagation();
        }
    }

    pub(crate) fn browser_panel(&self, theme: Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let view = &self.store.read(cx).browser;
        let image = view.shot.as_ref().map(|s| s.image.clone());
        // ponytail: lista simples, limitada; busca quando houver muitos favoritos.
        let bookmarks: Vec<_> = self
            .store
            .read(cx)
            .browser_import
            .data
            .bookmarks
            .iter()
            .take(200)
            .cloned()
            .collect();
        let logins = self.store.read(cx).logins_here();
        let login_error = view.login_error.clone();
        let (loading, failed, action, url) =
            (view.loading, view.failed, view.action, view.url.clone());
        let nav =
            |id: &'static str, icon: &'static str, tip: &'static str, action: &'static str| {
                icon_button(id, theme, icon, tip)
                    .flex_none()
                    .debug_selector(|| id.to_owned())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.store.update(cx, |s, _| s.browser_navigate(action, ""));
                    }))
            };
        let back = nav(
            "browser-back",
            "chevron-left",
            tr!("Voltar", "Back"),
            "back",
        );
        let forward = nav(
            "browser-forward",
            "chevron-right",
            tr!("Avançar", "Forward"),
            "forward",
        );
        let reload = nav(
            "browser-reload",
            "refresh",
            tr!("Recarregar", "Reload"),
            "reload",
        );
        let notice = |text: &'static str| div().text_color(rgb(theme.mut_)).child(text);
        let area = self.browser_area.clone();
        let (store, settled) = (self.store.clone(), !self.resizing());
        let focus = self.browser_focus.clone();

        let page = div()
            .id("browser-page")
            .relative()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .items_center()
            .justify_center()
            .gap_2()
            .overflow_hidden()
            .when(!self.has_modal_overlay(), |page| {
                page.key_context(crate::shell::TERMINAL_CONTEXT)
            })
            .track_focus(&self.browser_focus)
            .on_key_down(cx.listener(Self::browser_key))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    window.focus(&focus, cx);
                    this.browser_mouse("mousePressed", event.position, "left", Value::Null, cx);
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, event: &MouseUpEvent, _, cx| {
                    this.browser_mouse("mouseReleased", event.position, "left", Value::Null, cx);
                }),
            )
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                // Só ao arrastar, para não inundar o navegador.
                if event.pressed_button == Some(MouseButton::Left) {
                    this.browser_mouse("mouseMoved", event.position, "left", Value::Null, cx);
                }
            }))
            .on_scroll(cx.listener(|this, event: &ScrollEvent, _, cx| {
                let delta = event.delta.pixel_delta(px(LINE));
                let delta = json!({"x": f32::from(delta.x), "y": f32::from(delta.y)});
                this.browser_mouse("mouseWheel", event.position, "none", delta, cx);
                cx.stop_propagation();
            }))
            .child(
                canvas(
                    move |bounds, _, cx| {
                        area.set(bounds);
                        // Durante o arraste o tamanho muda a cada quadro: espera soltar.
                        if settled {
                            let (w, h) = (bounds.size.width.into(), bounds.size.height.into());
                            let store = store.clone();
                            cx.defer(move |cx| store.update(cx, |s, _| s.fit_browser(w, h)));
                        }
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            );
        let page = if failed {
            page.child(div().child(tr!(
                "Não foi possível abrir a página",
                "Could not open the page"
            )))
            .child(
                div()
                    .id("browser-retry")
                    .px(px(10.))
                    .py(px(4.))
                    .rounded(px(crate::theme::radius::MD))
                    .border_1()
                    .border_color(rgb(theme.line))
                    .cursor_pointer()
                    .child(tr!("Tentar de novo", "Try again"))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.store
                            .update(cx, |s, _| s.browser_navigate("open", &url));
                    })),
            )
        } else if let Some(image) = image {
            page.child(
                img(ImageSource::Render(image))
                    .size_full()
                    .object_fit(ObjectFit::Contain),
            )
        } else if loading {
            page.child(notice(tr!("Abrindo…", "Opening…")))
        } else {
            page.child(notice(tr!(
                "Digite um endereço para começar",
                "Enter an address to start"
            )))
        };

        div()
            .debug_selector(|| "browser-panel".to_owned())
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .overflow_hidden()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .px_2()
                    .py_1()
                    .border_b_1()
                    .border_color(rgb(theme.line))
                    .child(back)
                    .child(forward)
                    .child(reload)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(Input::new(&self.browser_url)),
                    )
                    .when(!bookmarks.is_empty(), |bar| {
                        bar.child(
                            div()
                                .id("browser-bookmarks")
                                .flex_none()
                                .px_2()
                                .py(px(3.))
                                .rounded(px(crate::theme::radius::MD))
                                .text_size(px(11.))
                                .cursor_pointer()
                                .hover(|b| b.bg(rgb(theme.hover)))
                                .child(tr!("Favoritos", "Bookmarks"))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.bookmarks_open = !this.bookmarks_open;
                                    cx.notify();
                                })),
                        )
                    }),
            )
            .when(self.bookmarks_open && !bookmarks.is_empty(), |panel| {
                let rows = bookmarks.iter().enumerate().map(|(index, mark)| {
                    let url = mark.url.clone();
                    div()
                        .id(("browser-bookmark", index))
                        .flex_none()
                        .px_2()
                        .py(px(3.))
                        .truncate()
                        .text_size(px(11.5))
                        .cursor_pointer()
                        .hover(|row| row.bg(rgb(theme.hover)))
                        .child(mark.title.clone())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.bookmarks_open = false;
                            this.store
                                .update(cx, |s, _| s.browser_navigate("open", &url));
                            cx.notify();
                        }))
                });
                panel.child(
                    div()
                        .id("browser-bookmark-list")
                        .flex()
                        .flex_col()
                        .flex_none()
                        .max_h(px(220.))
                        .overflow_y_scroll()
                        .border_b_1()
                        .border_color(rgb(theme.line))
                        .children(rows),
                )
            })
            .child(
                div()
                    .debug_selector(|| "browser-shared-note".to_owned())
                    .flex()
                    .flex_none()
                    .items_center()
                    .px_2()
                    .py(px(3.))
                    .border_b_1()
                    .border_color(rgb(theme.line))
                    .bg(rgb(theme.hover))
                    .text_size(px(10.5))
                    .text_color(rgb(theme.mut_))
                    .child(tr!(
                        "Sessão compartilhada entre projetos",
                        "Session shared across projects"
                    )),
            )
            .children((!logins.is_empty()).then(|| {
                div()
                    .debug_selector(|| "browser-logins".to_owned())
                    .flex()
                    .flex_none()
                    .flex_wrap()
                    .gap_1()
                    .px_2()
                    .py(px(3.))
                    .border_b_1()
                    .border_color(rgb(theme.line))
                    .children(logins.into_iter().enumerate().map(|(index, login)| {
                        let name = login.name;
                        div()
                            .id(("browser-login", index))
                            .px_2()
                            .py(px(3.))
                            .rounded(px(crate::theme::radius::MD))
                            .border_1()
                            .border_color(rgb(theme.line))
                            .text_size(px(11.))
                            .cursor_pointer()
                            .hover(|b| b.bg(rgb(theme.hover)))
                            .child(trf!("Entrar como {}", "Sign in as {}", login.username))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.store.update(cx, |s, _| s.fill_login(&name));
                            }))
                    }))
                    .children(login_error.map(|error| {
                        div()
                            .w_full()
                            .text_size(px(10.5))
                            .text_color(rgb(theme.bad))
                            .child(error)
                    }))
            }))
            .child(page.children(action.map(|action| {
                div()
                    .absolute()
                    .bottom(px(10.))
                    .px_3()
                    .py_1()
                    .rounded_full()
                    .border_1()
                    .border_color(rgb(theme.acc))
                    .bg(rgb(theme.hover))
                    .child(action)
            })))
    }
}

#[cfg(test)]
mod tests {
    use super::{key_messages, page_point};

    #[test]
    fn window_point_maps_into_the_letterboxed_page() {
        // Página 800×600 em área de 400×400 na posição (10, 20): escala 0,5 e faixas de 50.
        let area = (10., 20., 400., 400.);
        assert_eq!(
            page_point(area, (800., 600.), (210., 220.)),
            Some((400., 300., 0.5))
        );
        assert_eq!(page_point(area, (800., 600.), (210., 40.)), None);
        assert_eq!(page_point((0., 0., 0., 0.), (800., 600.), (0., 0.)), None);
    }

    #[test]
    fn keys_become_press_and_release() {
        let [down, up] = key_messages("enter", None, 0).unwrap();
        assert_eq!(
            (down["key"].as_str(), down["text"].as_str()),
            (Some("Enter"), Some("\r"))
        );
        assert!(up.get("text").is_none());
        let [down, _] = key_messages("a", Some("A"), 8).unwrap();
        assert_eq!(down["text"], "A");
        assert!(key_messages("f5", None, 0).is_none());
    }
}
