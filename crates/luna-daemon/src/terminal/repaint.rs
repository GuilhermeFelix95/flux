//! Converte o grid visível em texto puro e em ANSI para redesenhar um cliente.

use std::fmt::Write;

use alacritty_terminal::{
    event::EventListener,
    grid::Dimensions,
    index::{Column, Line},
    term::{Term, TermMode, cell::Cell, cell::Flags},
    vte::ansi::{Color, NamedColor},
};

pub fn render<T: EventListener>(term: &Term<T>) -> (Vec<String>, String) {
    let grid = term.grid();
    let mut ansi = String::new();
    if term.mode().contains(TermMode::ALT_SCREEN) {
        ansi.push_str("\x1b[?1049h");
    }
    ansi.push_str("\x1b[0m\x1b[H\x1b[2J");
    let mut lines = Vec::with_capacity(grid.screen_lines());

    for row in 0..grid.screen_lines() {
        let line = &grid[Line(row as i32)];
        let mut text = String::new();
        let mut style = String::new();
        let _ = write!(ansi, "\x1b[{};1H", row + 1);
        // Células vazias no fim da linha não são redesenhadas.
        let end = (0..grid.columns())
            .rev()
            .find(|&col| !blank(&line[Column(col)]))
            .map_or(0, |col| col + 1);
        for col in 0..end {
            let cell = &line[Column(col)];
            if cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
                continue;
            }
            let next = sgr(cell);
            if next != style {
                ansi.push_str(&next);
                style = next;
            }
            for c in std::iter::once(&cell.c).chain(cell.zerowidth().unwrap_or_default()) {
                let c = if c.is_control() { ' ' } else { *c };
                text.push(c);
                ansi.push(c);
            }
        }
        ansi.push_str("\x1b[0m");
        lines.push(text.trim_end().to_owned());
    }

    let cursor = grid.cursor.point;
    let _ = write!(ansi, "\x1b[{};{}H", cursor.line.0 + 1, cursor.column.0 + 1);
    let mode = term.mode();
    for (flag, on) in [
        (TermMode::APP_CURSOR, "\x1b[?1h"),
        (TermMode::BRACKETED_PASTE, "\x1b[?2004h"),
    ] {
        if mode.contains(flag) {
            ansi.push_str(on);
        }
    }
    if !mode.contains(TermMode::SHOW_CURSOR) {
        ansi.push_str("\x1b[?25l");
    }
    (lines, ansi)
}

fn blank(cell: &Cell) -> bool {
    cell.c == ' '
        && cell.bg == Color::Named(NamedColor::Background)
        && !cell.flags.intersects(Flags::INVERSE | Flags::UNDERLINE)
}

fn sgr(cell: &Cell) -> String {
    let mut out = String::from("\x1b[0");
    for (flag, code) in [
        (Flags::BOLD, 1),
        (Flags::DIM, 2),
        (Flags::ITALIC, 3),
        (Flags::UNDERLINE, 4),
        (Flags::INVERSE, 7),
        (Flags::HIDDEN, 8),
        (Flags::STRIKEOUT, 9),
    ] {
        if cell.flags.contains(flag) {
            let _ = write!(out, ";{code}");
        }
    }
    color(&mut out, cell.fg, 38);
    color(&mut out, cell.bg, 48);
    out.push('m');
    out
}

fn color(out: &mut String, color: Color, base: u8) {
    let _ = match color {
        Color::Spec(rgb) => write!(out, ";{base};2;{};{};{}", rgb.r, rgb.g, rgb.b),
        Color::Indexed(index) => write!(out, ";{base};5;{index}"),
        Color::Named(name) if (name as usize) < 16 => {
            write!(out, ";{base};5;{}", name as usize)
        }
        // Frente e fundo padrão já vêm do reset.
        Color::Named(_) => Ok(()),
    };
}
