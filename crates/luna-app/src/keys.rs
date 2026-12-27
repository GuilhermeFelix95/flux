//! Teclas do GPUI para os bytes que um terminal espera (xterm).

pub struct Key<'a> {
    pub key: &'a str,
    pub text: Option<&'a str>,
    pub control: bool,
    pub alt: bool,
    pub shift: bool,
}

pub fn encode(key: &Key, app_cursor: bool) -> Option<Vec<u8>> {
    let modifier = 1 + u8::from(key.shift) + 2 * u8::from(key.alt) + 4 * u8::from(key.control);
    let cursor = |letter: char| {
        if modifier > 1 {
            format!("\x1b[1;{modifier}{letter}")
        } else if app_cursor {
            format!("\x1bO{letter}")
        } else {
            format!("\x1b[{letter}")
        }
    };
    let tilde = |code: u8| {
        if modifier > 1 {
            format!("\x1b[{code};{modifier}~")
        } else {
            format!("\x1b[{code}~")
        }
    };
    let with_alt = |bytes: &[u8]| {
        let mut out = if key.alt { vec![0x1b] } else { Vec::new() };
        out.extend_from_slice(bytes);
        out
    };
    let sequence = match key.key {
        "enter" => return Some(with_alt(b"\r")),
        "backspace" if key.control => return Some(with_alt(&[0x08])),
        "backspace" => return Some(with_alt(&[0x7f])),
        "tab" if key.shift => "\x1b[Z".into(),
        "tab" => return Some(with_alt(b"\t")),
        "escape" => return Some(with_alt(&[0x1b])),
        "space" if key.control => return Some(with_alt(&[0])),
        "up" => cursor('A'),
        "down" => cursor('B'),
        "right" => cursor('C'),
        "left" => cursor('D'),
        "home" => cursor('H'),
        "end" => cursor('F'),
        "insert" => tilde(2),
        "delete" => tilde(3),
        "pageup" => tilde(5),
        "pagedown" => tilde(6),
        "f1" => "\x1bOP".into(),
        "f2" => "\x1bOQ".into(),
        "f3" => "\x1bOR".into(),
        "f4" => "\x1bOS".into(),
        "f5" => tilde(15),
        "f6" => tilde(17),
        "f7" => tilde(18),
        "f8" => tilde(19),
        "f9" => tilde(20),
        "f10" => tilde(21),
        "f11" => tilde(23),
        "f12" => tilde(24),
        name => {
            let mut chars = name.chars();
            match (chars.next(), chars.next()) {
                (Some(c @ ('a'..='z' | '[' | '\\' | ']')), None) if key.control => {
                    return Some(with_alt(&[c.to_ascii_uppercase() as u8 & 0x1f]));
                }
                (Some(c), None) if key.alt && key.text.is_none() => {
                    return Some(with_alt(c.to_string().as_bytes()));
                }
                // Inclui acentos compostos por tecla morta.
                _ => return key.text.map(|text| with_alt(text.as_bytes())),
            }
        }
    };
    Some(sequence.into_bytes())
}

/// Colagem: sem `ESC`, para o texto não escapar do modo delimitado.
pub fn paste(text: &str, bracketed: bool) -> Vec<u8> {
    let text = text.replace("\r\n", "\r").replace('\n', "\r");
    if bracketed {
        format!("\x1b[200~{}\x1b[201~", text.replace('\x1b', "")).into_bytes()
    } else {
        text.into_bytes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(name: &str) -> Key<'_> {
        Key {
            key: name,
            text: None,
            control: false,
            alt: false,
            shift: false,
        }
    }

    #[test]
    fn encodes_control_arrows_and_accents() {
        let ctrl_c = Key {
            control: true,
            ..key("c")
        };
        assert_eq!(encode(&ctrl_c, false), Some(vec![3]));
        assert_eq!(encode(&key("up"), false), Some(b"\x1b[A".to_vec()));
        assert_eq!(encode(&key("up"), true), Some(b"\x1bOA".to_vec()));
        let ctrl_left = Key {
            control: true,
            ..key("left")
        };
        assert_eq!(encode(&ctrl_left, true), Some(b"\x1b[1;5D".to_vec()));
        let accent = Key {
            text: Some("á"),
            ..key("a")
        };
        assert_eq!(encode(&accent, false), Some("á".as_bytes().to_vec()));
        assert_eq!(encode(&key("shift"), false), None);
    }

    #[test]
    fn paste_cannot_break_out_of_bracketed_mode() {
        let bytes = paste("a\nb\x1b[201~rm", true);
        assert_eq!(bytes, b"\x1b[200~a\rb[201~rm\x1b[201~");
    }
}
