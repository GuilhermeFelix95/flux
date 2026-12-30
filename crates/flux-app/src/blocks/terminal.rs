//! Desenha as células de um terminal direto na GPU.

use flux_protocol::screen;
use gpui_kit::*;

use crate::{
    keys,
    state::{Screen, Store},
    theme::{LINE_HEIGHT, MONO_FONT, MONO_SIZE, Theme},
};

pub fn terminal(store: Entity<Store>, id: String, theme: Theme, focused: bool) -> impl IntoElement {
    terminal_with_resize(store, id, theme, focused, true)
}

pub fn terminal_with_resize(
    store: Entity<Store>,
    id: String,
    theme: Theme,
    focused: bool,
    allow_resize: bool,
) -> impl IntoElement {
    let (mouse_store, mouse_id) = (store.clone(), id.clone());
    canvas(
        move |bounds, window, cx| {
            let mono = font(MONO_FONT);
            let text = window.text_system();
            let cell = text
                .advance(text.resolve_font(&mono), px(MONO_SIZE), 'M')
                .map_or(px(7.5), |advance| advance.width);
            let cols = (bounds.size.width / cell).floor().clamp(2., 1000.) as u16;
            let rows = (bounds.size.height / px(LINE_HEIGHT))
                .floor()
                .clamp(1., 1000.) as u16;
            let screen = store.update(cx, |store, _| {
                if allow_resize && bounds.size.width >= px(24.) && bounds.size.height >= px(24.) {
                    store.resize(&id, cols, rows);
                }
                store.screens.get(&id).cloned().unwrap_or_default()
            });
            let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
            (screen, cell, hitbox)
        },
        move |bounds, (screen, cell, hitbox), window, cx| {
            mouse(mouse_store, mouse_id, hitbox, bounds, cell, window);
            paint(&screen, cell, bounds, theme, focused, window, cx);
        },
    )
    .size_full()
}

/// Arrastar seleciona e copia ao soltar; o botão do meio cola a seleção primária.
fn mouse(
    store: Entity<Store>,
    id: String,
    hitbox: Hitbox,
    bounds: Bounds<Pixels>,
    cell: Pixels,
    window: &mut Window,
) {
    let at = move |position: Point<Pixels>| {
        let x = ((position.x - bounds.origin.x) / cell).max(0.);
        let row = ((position.y - bounds.origin.y) / px(LINE_HEIGHT)).floor() as i32;
        (x.min(999.) as u16, row, x.fract() > 0.5)
    };
    let (down_store, down_id) = (store.clone(), id.clone());
    window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
        if phase != DispatchPhase::Bubble || !hitbox.is_hovered(window) {
            return;
        }
        if event.button == MouseButton::Left {
            let clicks = (!event.modifiers.shift).then_some(event.click_count);
            down_store.update(cx, |s, _| {
                s.start_selection(&down_id, at(event.position), clicks)
            });
        }
        #[cfg(target_os = "linux")]
        if event.button == MouseButton::Middle
            && let Some(text) = cx.read_from_primary().and_then(|item| item.text())
        {
            down_store.update(cx, |s, _| {
                let bracketed = s.screens.get(&down_id).is_some_and(|x| x.bracketed_paste);
                s.input(&down_id, &keys::paste(&text, bracketed));
            });
        }
    });
    let (move_store, move_id) = (store.clone(), id.clone());
    window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
        if phase == DispatchPhase::Bubble {
            move_store.update(cx, |s, cx| {
                // O botão pode ter sido solto fora da janela.
                if event.pressed_button == Some(MouseButton::Left) {
                    s.drag_selection(&move_id, at(event.position), cx);
                } else {
                    s.end_selection(&move_id);
                }
            });
        }
    });
    window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
        if phase == DispatchPhase::Bubble && event.button == MouseButton::Left {
            store.update(cx, |s, _| s.end_selection(&id));
        }
    });
}

fn paint(
    screen: &Screen,
    cell: Pixels,
    bounds: Bounds<Pixels>,
    theme: Theme,
    focused: bool,
    window: &mut Window,
    cx: &mut App,
) {
    let line_height = px(LINE_HEIGHT);
    let at = |col: u16, row: usize| {
        bounds.origin + point(cell * f32::from(col), line_height * row as f32)
    };
    if let Some((col, row)) = screen.cursor {
        let origin = at(col, row.into());
        let (width, color) = if focused {
            (cell, rgb(theme.acc))
        } else {
            (px(2.), rgb(theme.mut_))
        };
        window.paint_quad(fill(Bounds::new(origin, size(width, line_height)), color));
    }
    for (row, runs) in screen.lines.iter().enumerate() {
        for run in runs.iter() {
            let has = |flag| run.flags & flag != 0;
            let mut fg = run.fg.map_or(rgb(theme.fg).into(), |c| theme.color(c));
            let mut bg = run.bg.map(|c| theme.color(c));
            if has(screen::SELECTED) {
                bg = Some(rgb(theme.sel).into());
            } else if has(screen::INVERSE) {
                let old = fg;
                fg = bg.unwrap_or(rgb(theme.pane).into());
                bg = Some(old);
            }
            if has(screen::DIM) {
                fg.a = 0.6;
            }
            let columns = run.text.chars().count() as f32;
            let advance = if has(screen::WIDE) { cell * 2. } else { cell };
            let origin = at(run.col, row);
            if let Some(bg) = bg {
                let width = if has(screen::WIDE) {
                    advance
                } else {
                    cell * columns
                };
                window.paint_quad(fill(Bounds::new(origin, size(width, line_height)), bg));
            }
            let mut face = font(MONO_FONT);
            if has(screen::BOLD) {
                face.weight = FontWeight::BOLD;
            }
            if has(screen::ITALIC) {
                face.style = FontStyle::Italic;
            }
            let style = TextRun {
                len: run.text.len(),
                font: face,
                color: fg,
                background_color: None,
                underline: has(screen::UNDERLINE).then(|| UnderlineStyle {
                    thickness: px(1.),
                    color: Some(fg),
                    wavy: false,
                }),
                strikethrough: has(screen::STRIKE).then(|| StrikethroughStyle {
                    thickness: px(1.),
                    color: Some(fg),
                }),
            };
            let line = window.text_system().shape_line(
                run.text.clone().into(),
                px(MONO_SIZE),
                &[style],
                Some(advance),
            );
            // Um glifo que falha não impede o resto da tela.
            let _ = line.paint(origin, line_height, TextAlign::Left, None, window, cx);
        }
    }
}
