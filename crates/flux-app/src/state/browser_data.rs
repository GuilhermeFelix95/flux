//! Importação para o navegador do Flux e quem pode usar os logins salvos.

use flux_protocol::{BrowserData, BrowserImport, SavedLogin, tr, trf};
use serde_json::{Value, json};

use super::{Request, Store};

#[derive(Debug, Default)]
pub struct BrowserImportState {
    pub data: BrowserData,
    pub busy: bool,
    /// Resultado ou erro da última ação, para o cartão mostrar.
    pub status: Option<String>,
    pub confirm_clear: bool,
}

impl Store {
    pub fn refresh_browser_data(&mut self) {
        if self.ui_privileged {
            self.call(Request::BrowserData, "official.browser_data", json!({}));
        }
    }

    pub fn import_browser(&mut self, source: &str) {
        if self.browser_import.busy {
            return;
        }
        self.browser_import.busy = true;
        self.browser_import.status = Some(tr!("Importando…", "Importing…").into());
        self.call(
            Request::BrowserImport,
            "official.browser_import",
            json!({"source": source}),
        );
    }

    /// Logins guardados do site aberto; visitante não usa nenhum.
    pub fn logins_here(&self) -> Vec<SavedLogin> {
        let here = origin(&self.browser.url);
        if self.browser.guest || here.is_none() {
            return Vec::new();
        }
        self.browser_import
            .data
            .logins
            .iter()
            .filter(|login| origin(&login.url) == here)
            .cloned()
            .collect()
    }

    pub fn fill_login(&mut self, name: &str) {
        self.browser_navigate("login", name);
    }

    /// Pede confirmação no primeiro clique.
    pub fn clear_browser_logins(&mut self) {
        if !std::mem::replace(&mut self.browser_import.confirm_clear, true) {
            return;
        }
        self.browser_import.confirm_clear = false;
        self.browser_import.busy = true;
        self.call(Request::BrowserClear, "official.browser_clear", json!({}));
    }

    pub(super) fn apply_browser_data(&mut self, result: Value) {
        if let Ok(data) = serde_json::from_value(result) {
            self.browser_import.data = data;
        }
    }

    pub(super) fn finish_browser_import(&mut self, result: Result<Value, &str>) {
        self.browser_import.busy = false;
        self.browser_import.status = Some(match result {
            Ok(value) => {
                let done: BrowserImport = serde_json::from_value(value).unwrap_or_default();
                let skipped = match done.skipped {
                    0 => String::new(),
                    n => trf!(
                        " {n} itens não puderam ser importados.",
                        " {n} items could not be imported."
                    ),
                };
                trf!(
                    "Importados {} cookies, {} favoritos e {} senhas.{skipped}",
                    "Imported {} cookies, {} bookmarks and {} passwords.{skipped}",
                    done.cookies,
                    done.bookmarks,
                    done.passwords
                )
            }
            Err(error) => error.to_owned(),
        });
        self.refresh_browser_data();
    }

    pub(super) fn finish_browser_clear(&mut self, error: Option<&str>) {
        self.browser_import.busy = false;
        self.browser_import.status = Some(error.map_or_else(
            || {
                tr!(
                    "Logins e favoritos apagados.",
                    "Logins and bookmarks deleted."
                )
                .to_owned()
            },
            str::to_owned,
        ));
        self.refresh_browser_data();
    }

    /// Consulta uma vez por conversa; até responder, o botão não aparece.
    pub fn ensure_bot_access(&mut self, thread: &str) {
        if !self.ui_privileged || self.bot_access.contains_key(thread) {
            return;
        }
        self.bot_access.insert(thread.to_owned(), None);
        self.call(
            Request::BotAccess,
            "bot.browser_access",
            json!({"thread_id": thread}),
        );
    }

    pub fn set_bot_access(&mut self, thread: &str, allow: bool) {
        self.call(
            Request::BotAccess,
            "bot.browser_access",
            json!({"thread_id": thread, "allow": allow}),
        );
    }

    pub fn set_bot_neo(&mut self, thread: &str, neo: bool) {
        self.call(
            Request::BotAccess,
            "bot.browser_access",
            json!({"thread_id": thread, "neo": neo}),
        );
    }

    pub(super) fn apply_bot_access(&mut self, result: Value) {
        if let (Some(thread), Some(neo)) = (result["thread_id"].as_str(), result["neo"].as_bool()) {
            self.bot_neo.insert(thread.to_owned(), neo);
        }
        if let (Some(thread), Some(allow)) =
            (result["thread_id"].as_str(), result["allow"].as_bool())
        {
            self.bot_access.insert(thread.to_owned(), Some(allow));
        }
    }
}

/// `esquema://host:porta`, para comparar o site aberto com o do login.
fn origin(url: &str) -> Option<&str> {
    let start = url.find("://")? + 3;
    let end = url[start..]
        .find(['/', '?', '#'])
        .map_or(url.len(), |i| start + i);
    Some(&url[..end])
}

#[cfg(test)]
mod tests {
    use super::origin;

    #[test]
    fn origin_ignores_path_and_keeps_scheme_and_host() {
        assert_eq!(origin("https://a.com/login?x#y"), Some("https://a.com"));
        assert_ne!(origin("http://a.com/"), origin("https://a.com/"));
        assert_ne!(origin("https://a.com.evil.net/"), origin("https://a.com/"));
        assert_eq!(origin("about:blank"), None);
    }
}
