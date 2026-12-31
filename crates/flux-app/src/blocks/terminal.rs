//! Desenha as células de um terminal direto na GPU.

use std::sync::Arc;

use flux_protocol::screen::{self, Run};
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
            (screen, cell, cols, hitbox)
        },
        move |bounds, (screen, cell, cols, hitbox), window, cx| {
            paint(&screen, cell, bounds, theme, focused, window, cx);
            let link = links(&screen, cols, &hitbox, bounds, cell, theme, window);
            mouse(mouse_store, mouse_id, hitbox, bounds, cell, link, window);
        },
    )
    .size_full()
}

#[derive(Debug, PartialEq)]
struct Link {
    url: String,
    /// Linha, primeira coluna e a coluna depois da última.
    spans: Vec<(usize, u16, u16)>,
}

/// O que há em cada coluna da linha; espaço onde não há nada.
fn columns(runs: &[Run]) -> Vec<char> {
    let mut out = Vec::new();
    for run in runs {
        out.resize(out.len().max(run.col.into()), ' ');
        for c in run.text.chars() {
            out.push(c);
            if run.flags & screen::WIDE != 0 {
                out.push('\0');
            }
        }
    }
    out
}

fn url_char(c: char) -> bool {
    !c.is_whitespace() && !c.is_control() && !"\"'<>`{}|\\^│".contains(c)
}

/// O endereço que passa por esta célula. Uma linha cheia até a borda continua na seguinte.
fn link_at(lines: &[Arc<Vec<Run>>], cols: u16, col: u16, row: usize) -> Option<Link> {
    let rows: Vec<Vec<char>> = lines.iter().map(|runs| columns(runs)).collect();
    let full = |row: usize| {
        rows[row].len() >= usize::from(cols) && rows[row].last().is_some_and(|c| url_char(*c))
    };
    if row >= rows.len() {
        return None;
    }
    let mut first = row;
    while first > 0 && full(first - 1) {
        first -= 1;
    }
    let mut text = Vec::new();
    let mut at = Vec::new();
    for (line, chars) in rows.iter().enumerate().skip(first) {
        for (column, c) in chars.iter().enumerate() {
            text.push(*c);
            at.push((line, column as u16));
        }
        if !full(line) {
            break;
        }
    }
    let target = at.iter().position(|p| *p == (row, col))?;
    let mut start = target;
    while start > 0 && url_char(text[start - 1]) {
        start -= 1;
    }
    let mut end = target;
    while end < text.len() && url_char(text[end]) {
        end += 1;
    }
    let word: String = text[start..end].iter().collect();
    let begin = [
        "http://",
        "https://",
        "localhost:",
        "127.0.0.1:",
        "0.0.0.0:",
    ]
    .iter()
    .filter_map(|prefix| word.find(prefix))
    .min()?;
    let mut url = word[begin..].trim_end_matches(['.', ',', ';', ':', '!', '?']);
    // Parênteses e colchetes em volta não fazem parte; os que abrem dentro do endereço, sim.
    for (open, close) in [('(', ')'), ('[', ']')] {
        while url.ends_with(close) && url.matches(close).count() > url.matches(open).count() {
            url = &url[..url.len() - 1];
        }
    }
    let start = start + word[..begin].chars().count();
    let end = start + url.chars().count();
    if !(start..end).contains(&target) {
        return None;
    }
    let url = if url.starts_with("http") {
        url.to_owned()
    } else if url
        .split_once(':')
        .is_some_and(|(_, p)| p.starts_with(|c: char| c.is_ascii_digit()))
    {
        format!("http://{url}")
    } else {
        return None;
    };
    // O servidor escuta em todas as interfaces; o navegador precisa de um endereço.
    let url = url
        .replacen("//0.0.0.0", "//localhost", 1)
        .replace('\0', "");
    let mut spans: Vec<(usize, u16, u16)> = Vec::new();
    for &(line, column) in &at[start..end] {
        match spans.last_mut() {
            Some(span) if span.0 == line => span.2 = column + 1,
            _ => spans.push((line, column, column + 1)),
        }
    }
    Some(Link { url, spans })
}

fn cell_under(position: Point<Pixels>, bounds: Bounds<Pixels>, cell: Pixels) -> (u16, usize) {
    let col = ((position.x - bounds.origin.x) / cell)
        .floor()
        .clamp(0., 999.);
    let row = ((position.y - bounds.origin.y) / px(LINE_HEIGHT))
        .floor()
        .max(0.);
    (col as u16, row as usize)
}

/// Sublinha o endereço sob o ponteiro e mostra que ele é clicável.
fn links(
    screen: &Screen,
    cols: u16,
    hitbox: &Hitbox,
    bounds: Bounds<Pixels>,
    cell: Pixels,
    theme: Theme,
    window: &mut Window,
) -> Option<String> {
    let under = |window: &Window, lines: &[Arc<Vec<Run>>]| {
        hitbox.is_hovered(window).then(|| {
            let (col, row) = cell_under(window.mouse_position(), bounds, cell);
            link_at(lines, cols, col, row)
        })?
    };
    let link = under(window, &screen.lines);
    if let Some(link) = &link {
        window.set_cursor_style(CursorStyle::PointingHand, hitbox);
        for &(row, from, to) in &link.spans {
            let origin = bounds.origin
                + point(
                    cell * f32::from(from),
                    px(LINE_HEIGHT) * (row + 1) as f32 - px(2.),
                );
            let width = cell * f32::from(to - from);
            window.paint_quad(fill(
                Bounds::new(origin, size(width, px(1.))),
                rgb(theme.acc),
            ));
        }
    }
    // Redesenha só quando o endereço sob o ponteiro muda.
    let (lines, hitbox, painted) = (
        screen.lines.clone(),
        hitbox.clone(),
        link.as_ref().map(|l| l.url.clone()),
    );
    window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, _| {
        if phase == DispatchPhase::Bubble {
            let now = hitbox.is_hovered(window).then(|| {
                let (col, row) = cell_under(event.position, bounds, cell);
                link_at(&lines, cols, col, row)
            });
            if now.flatten().map(|l| l.url) != painted {
                window.refresh();
            }
        }
    });
    link.map(|l| l.url)
}

/// Arrastar seleciona e copia ao soltar; o botão do meio cola a seleção primária.
fn mouse(
    store: Entity<Store>,
    id: String,
    hitbox: Hitbox,
    bounds: Bounds<Pixels>,
    cell: Pixels,
    link: Option<String>,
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
            let link = link
                .clone()
                .filter(|_| event.click_count == 1 && !event.modifiers.shift);
            down_store.update(cx, |s, _| {
                s.start_selection(&down_id, at(event.position), clicks);
                s.press_link(&down_id, at(event.position), link);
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
            store.update(cx, |s, cx| {
                s.end_selection(&id);
                s.release_link(&id, at(event.position), cx);
            });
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

#[cfg(test)]
mod tests {
    // Sem o glob: o `gpui_kit::*` traz outro atributo `test`.
    use super::{Arc, Run, link_at};

    fn screen(lines: &[&str]) -> Vec<Arc<Vec<Run>>> {
        lines
            .iter()
            .map(|text| {
                Arc::new(vec![Run {
                    col: 0,
                    text: (*text).into(),
                    fg: None,
                    bg: None,
                    flags: 0,
                }])
            })
            .collect()
    }

    #[test]
    fn finds_the_address_under_the_pointer() {
        let lines = screen(&[
            "  ➜  Local:   http://localhost:5173/",
            "veja (https://a.dev/x_(y)).",
        ]);
        let link = link_at(&lines, 80, 20, 0).unwrap();
        assert_eq!(link.url, "http://localhost:5173/");
        assert_eq!(link.spans, [(0, 14, 36)]);
        assert_eq!(link_at(&lines, 80, 6, 0), None, "fora do endereço");
        assert_eq!(
            link_at(&lines, 80, 10, 1).unwrap().url,
            "https://a.dev/x_(y)"
        );
        assert_eq!(link_at(&lines, 80, 5, 1), None, "o parêntese de fora");
        assert_eq!(link_at(&lines, 80, 0, 9), None);
    }

    #[test]
    fn local_addresses_without_scheme_and_wrapped_ones_open_whole() {
        let lines = screen(&["em 0.0.0.0:3000 ou localhost: nada"]);
        assert_eq!(
            link_at(&lines, 80, 5, 0).unwrap().url,
            "http://localhost:3000"
        );
        assert_eq!(link_at(&lines, 80, 22, 0), None);
        let lines = screen(&["http://a.dev/par", "te-dois fim"]);
        let link = link_at(&lines, 16, 2, 1).unwrap();
        assert_eq!(link.url, "http://a.dev/parte-dois");
        assert_eq!(link.spans, [(0, 0, 16), (1, 0, 7)]);
    }
}
