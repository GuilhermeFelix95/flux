use serde::{Deserialize, Serialize};

/// Plugin oficial opcional, baixado sob demanda.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OfficialPlugin {
    pub id: String,
    pub name: String,
    pub description: String,
    pub version: String,
    /// Falso quando não há pacote para este sistema.
    pub supported: bool,
    pub installed: bool,
    pub enabled: bool,
    #[serde(default)]
    pub enabled_engines: Vec<String>,
    /// Motor padrão: `chrome` ou `obscura`.
    pub engine: String,
    /// Motores já baixados.
    pub engines: Vec<String>,
    /// Etapa da instalação em andamento.
    pub stage: Option<String>,
    pub percent: Option<u8>,
    pub error: Option<String>,
}

impl OfficialPlugin {
    pub fn active(&self, engine: &str) -> bool {
        self.enabled
            && if self.enabled_engines.is_empty() {
                self.engine == engine
            } else {
                self.enabled_engines.iter().any(|id| id == engine)
            }
    }

    pub fn default_engine(&self) -> Option<&str> {
        if self.active(&self.engine) {
            Some(&self.engine)
        } else {
            self.enabled_engines.first().map(String::as_str)
        }
    }
}

/// Perfil de navegador instalado, de onde dá para importar.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowserSource {
    pub id: String,
    pub name: String,
    pub profile: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowserBookmark {
    pub title: String,
    pub url: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowserData {
    pub sources: Vec<BrowserSource>,
    pub bookmarks: Vec<BrowserBookmark>,
    /// Senhas guardadas no cofre do navegador, sem a senha.
    #[serde(default)]
    pub logins: Vec<SavedLogin>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedLogin {
    /// Nome no cofre do motor do navegador.
    pub name: String,
    pub url: String,
    pub username: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowserImport {
    pub cookies: usize,
    pub skipped: usize,
    pub bookmarks: usize,
    #[serde(default)]
    pub passwords: usize,
}

/// None sem menção, Some(None) quando o usuário pediu o padrão.
pub fn browser_mention(text: &str) -> Option<Option<&'static str>> {
    let lower = text.to_ascii_lowercase();
    for (index, token) in lower.match_indices("@flux-browser") {
        let tail = &lower[index + token.len()..];
        let word = |c: char| c.is_alphanumeric() || matches!(c, '_' | '-');
        if lower[..index].ends_with(word) || tail.starts_with(word) {
            continue;
        }
        return Some(
            match tail
                .split_whitespace()
                .next()
                .unwrap_or("")
                .trim_end_matches(['.', ',', ':', ';', '!', '?'])
            {
                "chromium" | "chrome" => Some("chrome"),
                "obscura" => Some("obscura"),
                _ => None,
            },
        );
    }
    None
}

/// `@browseros-neo`, ou o mesmo nome escolhido no menu de skills e plugins.
pub fn neo_mention(text: &str) -> bool {
    names(text, "browseros-neo")
}

/// `@computer`: libera o controle da tela nesta conversa.
pub fn computer_mention(text: &str) -> bool {
    names(text, "computer")
}

fn names(text: &str, command: &str) -> bool {
    crate::label_plugin_mentions(text)
        .split_whitespace()
        .any(|word| {
            let word = word
                .trim_start_matches(['(', '[', '"', '\''])
                .trim_end_matches(['.', ',', ':', ';', '!', '?', ')', ']', '"', '\'']);
            word.strip_prefix(['@', '$', '/'])
                .is_some_and(|name| name.eq_ignore_ascii_case(command))
        })
}

#[test]
fn computer_mention_matches_only_the_command() {
    assert!(computer_mention("abra o editor @computer"));
    assert!(computer_mention("@Computer, teste o app"));
    assert!(!computer_mention("o computer está lento"));
    assert!(!computer_mention("@computer-use"));
}

#[test]
fn neo_mention_matches_only_the_whole_name() {
    assert!(neo_mention("use o @browseros-neo"));
    assert!(neo_mention("/browseros-neo, publique"));
    assert!(neo_mention("($BrowserOS-Neo)"));
    assert!(!neo_mention("o browseros-neo está aberto?"));
    assert!(!neo_mention("@browseros-neo-antigo"));
    assert!(!neo_mention("~/skills/browseros-neo"));
}

#[test]
fn browser_mention_matches_only_whole_commands() {
    assert_eq!(browser_mention("foo@flux-browser"), None);
    assert_eq!(browser_mention("@flux-browser-x"), None);
    assert_eq!(browser_mention("@flux-browser abra"), Some(None));
    assert_eq!(
        browser_mention("use @flux-browser Chromium, agora"),
        Some(Some("chrome"))
    );
    assert_eq!(
        browser_mention("@flux-browser obscura"),
        Some(Some("obscura"))
    );
}
