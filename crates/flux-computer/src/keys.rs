//! Teclas como keysyms do X11, a linguagem que o portal de controle remoto entende.

use anyhow::{Result, bail};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Key(pub i32);

/// O keysym que produz este caractere, independente do layout do teclado.
pub fn keysym(c: char) -> Key {
    Key(match c {
        '\n' | '\r' => 0xff0d,
        '\t' => 0xff09,
        ' '..='~' | '\u{a0}'..='\u{ff}' => c as i32,
        _ => 0x0100_0000 | c as i32,
    })
}

fn named(name: &str) -> Option<i32> {
    Some(match name {
        "ctrl" | "control" => 0xffe3,
        "shift" => 0xffe1,
        "alt" => 0xffe9,
        "super" | "meta" | "win" | "cmd" => 0xffeb,
        "enter" | "return" => 0xff0d,
        "tab" => 0xff09,
        "esc" | "escape" => 0xff1b,
        "backspace" => 0xff08,
        "delete" | "del" => 0xffff,
        "space" => 0x20,
        "up" => 0xff52,
        "down" => 0xff54,
        "left" => 0xff51,
        "right" => 0xff53,
        "home" => 0xff50,
        "end" => 0xff57,
        "pageup" => 0xff55,
        "pagedown" => 0xff56,
        _ => {
            let n: i32 = name.strip_prefix('f')?.parse().ok()?;
            return (1..=12).contains(&n).then_some(0xffbd + n);
        }
    })
}

/// `"ctrl+shift+t"` vira as teclas na ordem em que devem ser apertadas.
pub fn parse_chord(chord: &str) -> Result<Vec<Key>> {
    let mut keys = Vec::new();
    for part in chord.split('+') {
        let lower = part.trim().to_lowercase();
        let mut chars = lower.chars();
        match (named(&lower), chars.next(), chars.next()) {
            (Some(code), _, _) => keys.push(Key(code)),
            (None, Some(c), None) => keys.push(keysym(c)),
            _ => bail!("tecla desconhecida: {part:?}"),
        }
    }
    Ok(keys)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chords_follow_the_written_order() {
        let keys = parse_chord("Ctrl+Shift+T").unwrap();
        assert_eq!(keys, [Key(0xffe3), Key(0xffe1), Key(0x74)]);
        assert_eq!(parse_chord("f5").unwrap(), [Key(0xffc2)]);
        assert!(parse_chord("ctrl+banana").is_err());
    }

    #[test]
    fn typing_covers_accents_and_other_scripts() {
        assert_eq!(keysym('ç'), Key(0xe7));
        assert_eq!(keysym('€'), Key(0x0100_20ac));
        assert_eq!(keysym('\n'), Key(0xff0d));
    }
}
