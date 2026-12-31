//! Idioma dos textos que o usuário lê. Cada texto traz o par português/inglês no
//! próprio lugar: `tr!("Salvar", "Save")` e `trf!("{n} itens", "{n} items")`.

use std::sync::atomic::{AtomicBool, Ordering};

static ENGLISH: AtomicBool = AtomicBool::new(false);

pub fn is_english() -> bool {
    ENGLISH.load(Ordering::Relaxed)
}

/// Aplica a preferência: `"en"`, `"pt-BR"` ou, sem escolha, o idioma do sistema.
pub fn set_language(preference: Option<&str>) {
    let english = match preference {
        Some("en") => true,
        Some("pt-BR") => false,
        _ => {
            let locale = ["LC_ALL", "LC_MESSAGES", "LANG"]
                .into_iter()
                .find_map(|name| std::env::var(name).ok().filter(|v| !v.is_empty()));
            is_english_locale(locale.as_deref())
        }
    };
    ENGLISH.store(english, Ordering::Relaxed);
}

/// Sem idioma declarado (`C`, `POSIX`, vazio), o Flux continua em português.
fn is_english_locale(locale: Option<&str>) -> bool {
    locale.is_some_and(|l| {
        let l = l.to_ascii_lowercase();
        !(l.starts_with("pt") || l == "c" || l.starts_with("c.") || l == "posix")
    })
}

/// Texto fixo no idioma atual.
#[macro_export]
macro_rules! tr {
    ($pt:expr, $en:expr $(,)?) => {
        if $crate::i18n::is_english() { $en } else { $pt }
    };
}

/// Como `format!`, com um modelo para cada idioma e os mesmos argumentos.
#[macro_export]
macro_rules! trf {
    ($pt:literal, $en:literal $(, $($arg:tt)*)?) => {
        if $crate::i18n::is_english() {
            format!($en $(, $($arg)*)?)
        } else {
            format!($pt $(, $($arg)*)?)
        }
    };
}

#[cfg(test)]
mod tests {
    use super::is_english_locale;

    #[test]
    fn only_a_declared_foreign_locale_switches_to_english() {
        for pt in [
            None,
            Some("C"),
            Some("C.UTF-8"),
            Some("POSIX"),
            Some("pt_BR.UTF-8"),
        ] {
            assert!(!is_english_locale(pt), "{pt:?}");
        }
        assert!(is_english_locale(Some("en_US.UTF-8")));
        assert!(is_english_locale(Some("de_DE")));
    }
}
