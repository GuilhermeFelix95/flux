//! Preferências de interface em `<config>/flux/ui.json`.

use std::{collections::BTreeMap, path::PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct UiPrefs {
    /// Comando de preparação de cada projeto, rodado em toda worktree nova.
    pub worktree_setup: std::collections::BTreeMap<String, String>,
    /// `"system"`, `"dark"` ou `"light"`.
    pub theme: Option<String>,
    /// `"<plugin>/<tema>"`, quando um tema de plugin está escolhido.
    pub plugin_theme: Option<String>,
    /// Posição escolhida para um bloco, por `"<plugin>/<bloco>"`.
    pub places: BTreeMap<String, String>,
    /// Tamanho das áreas de painel, por posição.
    pub sizes: BTreeMap<String, f32>,
    /// Bicho escolhido para cada bot, pelo id da conversa.
    pub bot_pets: BTreeMap<String, String>,
    /// `"pt-BR"`, `"en"` ou, sem valor, o idioma do sistema.
    pub language: Option<String>,
    /// Canal de atualização escolhido: `true` recebe as versões beta.
    pub beta_updates: Option<bool>,
    /// Projetos fixados no topo da barra lateral.
    pub pinned_projects: Vec<String>,
    /// Ordem dos projetos arrastados na barra lateral; os demais vêm depois.
    pub project_order: Vec<String>,
    /// Projetos com as conversas recolhidas na barra lateral.
    pub closed_projects: Vec<String>,
    /// Seção "Projetos" recolhida: a barra lateral fica só com os bots.
    pub projects_section_closed: bool,
    /// Barra lateral esquerda recolhida.
    pub collapsed: bool,
    /// Largura da barra lateral expandida em px.
    pub sidebar_width: Option<f32>,
    /// Card de alterações expandido; o padrão é a pílula.
    pub diff_card_open: bool,
    /// Painel de Review aberto.
    pub review_open: bool,
    /// Painel direito aberto em cada projeto; um não abre o do outro.
    pub panel_open: BTreeMap<String, bool>,
    /// Largura do painel de Review em px.
    pub review_width: Option<f32>,
    /// Posição do painel de Review: `"right"` (padrão), `"left"` ou `"bottom"`.
    pub review_place: Option<String>,
    /// Altura do painel de Review em px quando em `"bottom"`.
    pub review_height: Option<f32>,
    /// Modo dividido legado (migrado para `pane_count`).
    pub split: bool,
    /// Quantidade de painéis visíveis no palco (`1..=4`).
    pub pane_count: u8,
    /// IDs das abas atribuídas a cada painel visível.
    pub pane_slots: Vec<String>,
    /// Último workspace selecionado.
    pub workspace: Option<String>,
    /// Última aba/conversa/terminal ativo.
    pub active: Option<String>,
    /// Blocos de plugin abertos (`"<plugin>/<bloco>"`).
    pub open_blocks: Vec<String>,
    /// Posição arrastada de painéis flutuantes (`"<plugin>/<bloco>"` -> `(x, y)` em px).
    pub float_pos: BTreeMap<String, (f32, f32)>,
    /// Lado da barra lateral: `"left"` (padrão) ou `"right"`.
    pub sidebar_side: Option<String>,
    /// Borda da barra de abas: `"top"` (padrão) ou `"bottom"`.
    pub tabbar_edge: Option<String>,
    /// Plugin ativo por slot (`"sidebar" | "tabbar" | "header"` -> `"<plugin_id>/<slot_id>"`).
    pub slots: BTreeMap<String, String>,
    /// Família da fonte da interface (`"system"` ou nome da fonte em `FONT_OPTIONS`).
    pub font_family: Option<String>,
    /// Tamanho da fonte da interface em px (`12.0..=18.0`, padrão `13.5`).
    pub font_size: Option<f32>,
    pub voice_model: crate::speech::VoiceModel,
    /// Orquestrador customizado ativo por padrão para novas conversas.
    pub active_orchestrator: Option<String>,
    /// Orquestrador escolhido em cada conversa (`thread_id -> orchestrator_id`).
    pub thread_orchestrators: BTreeMap<String, String>,
    /// Último modo do painel direito por projeto (`project_id -> "files" | "browser" | "terminal"`).
    pub right_panel_modes: BTreeMap<String, String>,
    /// Sessão PTY da sidebar direita por workspace (`workspace_id -> terminal_id`).
    pub sidebar_terminals: BTreeMap<String, String>,
    /// Thread ACP reutilizada pelo assistente global Flux (opcional).
    pub assistant_thread_id: Option<String>,
    /// Ativação explícita do contexto de memória do assistente (padrão `false`).
    /// O antigo `memory_enabled` podia ser gravado como `true` por padrão.
    pub memory_context_opt_in: bool,
    /// Reduz animações contínuas (personagem Flux e indicadores de atividade).
    pub reduced_motion: Option<bool>,
    /// Mostra notificações; ligado quando ausente.
    pub notifications: Option<bool>,
    /// Toca o som dos avisos; ligado quando ausente.
    pub notification_sound: Option<bool>,
    /// Primeiro acesso concluído ou dispensado.
    pub onboarded: bool,
}

fn path() -> Option<PathBuf> {
    #[cfg(test)]
    {
        TEST_PREFS_PATH.with(|slot| slot.borrow().clone())
    }
    #[cfg(not(test))]
    {
        let config = std::env::var_os("XDG_CONFIG_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
        Some(config.join("flux").join("ui.json"))
    }
}

#[cfg(test)]
thread_local! {
    static TEST_PREFS_PATH: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
}

/// Redireciona `UiPrefs::load`/`save` apenas na thread atual durante um teste,
/// sem alterar variáveis de ambiente nem tocar `~/.config/flux/ui.json`.
#[cfg(test)]
pub(crate) fn with_test_path<R>(path: PathBuf, f: impl FnOnce() -> R) -> R {
    let prev = TEST_PREFS_PATH.with(|slot| slot.borrow_mut().replace(path));
    struct Restore(Option<PathBuf>);
    impl Drop for Restore {
        fn drop(&mut self) {
            TEST_PREFS_PATH.with(|slot| {
                *slot.borrow_mut() = self.0.take();
            });
        }
    }
    let _restore = Restore(prev);
    f()
}

impl UiPrefs {
    /// Arquivo ausente ou inválido vale como padrão.
    pub fn load() -> Self {
        path()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) {
        let Some(path) = path() else {
            return;
        };
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let Ok(body) = serde_json::to_string(self) else {
            return;
        };
        let _ = std::fs::write(&path, body);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ui_prefs_roundtrip_typography_and_default_missing_fields() {
        let legacy: UiPrefs = serde_json::from_str(r#"{"theme":"dark"}"#).unwrap();
        assert_eq!(legacy.font_family, None);
        assert_eq!(legacy.font_size, None);
        assert_eq!(legacy.sidebar_width, None);

        let prefs = UiPrefs {
            font_family: Some("Inter".into()),
            font_size: Some(15.0),
            sidebar_width: Some(280.0),
            ..Default::default()
        };
        let json = serde_json::to_string(&prefs).unwrap();
        let decoded: UiPrefs = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded.font_family.as_deref(), Some("Inter"));
        assert_eq!(decoded.font_size, Some(15.0));
        assert_eq!(decoded.sidebar_width, Some(280.0));
    }

    #[test]
    fn orchestrator_chosen_per_conversation_survives_a_restart() {
        let saved = r#"{"thread_orchestrators":{"thr_1":"guilherme"}}"#;
        let prefs: UiPrefs = serde_json::from_str(saved).unwrap();
        let rewritten = serde_json::to_string(&prefs).unwrap();
        eprintln!("ui.json regravado: {rewritten}");
        assert!(rewritten.contains(r#""thread_orchestrators":{"thr_1":"guilherme"}"#));
    }

    #[test]
    fn right_panel_modes_and_sidebar_terminals_roundtrip_and_default_safely() {
        let legacy: UiPrefs = serde_json::from_str(r#"{"review_open":true}"#).unwrap();
        assert!(legacy.right_panel_modes.is_empty());
        assert!(legacy.sidebar_terminals.is_empty());

        let mut prefs = UiPrefs::default();
        prefs
            .right_panel_modes
            .insert("proj-a".into(), "terminal".into());
        prefs
            .right_panel_modes
            .insert("proj-b".into(), "browser".into());
        prefs
            .sidebar_terminals
            .insert("ws-a".into(), "term-uuid-1".into());
        let json = serde_json::to_string(&prefs).unwrap();
        let decoded: UiPrefs = serde_json::from_str(&json).unwrap();
        assert_eq!(
            decoded.right_panel_modes.get("proj-a").map(String::as_str),
            Some("terminal")
        );
        assert_eq!(
            decoded.right_panel_modes.get("proj-b").map(String::as_str),
            Some("browser")
        );
        assert_eq!(
            decoded.sidebar_terminals.get("ws-a").map(String::as_str),
            Some("term-uuid-1")
        );
    }

    #[test]
    fn tests_are_hermetic_and_save_uses_thread_local_temp_path() {
        assert!(
            path().is_none(),
            "testes não devem apontar para ui.json real"
        );
        let tmp = std::env::temp_dir().join(format!(
            "flux-prefs-hermetic-{}-{}.json",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        with_test_path(tmp.clone(), || {
            let mut prefs = UiPrefs::default();
            prefs
                .right_panel_modes
                .insert("proj-tmp".into(), "files".into());
            prefs.save();
            let loaded = UiPrefs::load();
            assert_eq!(
                loaded.right_panel_modes.get("proj-tmp").map(String::as_str),
                Some("files")
            );
        });
        assert!(path().is_none());
        let _ = std::fs::remove_file(&tmp);
    }

    #[test]
    fn assistant_and_memory_prefs_roundtrip_with_safe_defaults() {
        let fresh: UiPrefs = serde_json::from_str("{}").unwrap();
        assert!(!fresh.memory_context_opt_in);

        let mut legacy: UiPrefs = serde_json::from_str(
            r#"{"assistant_thread_id":"thr_flux_1","memory_enabled":true,"theme":"dark"}"#,
        )
        .unwrap();
        assert!(!legacy.memory_context_opt_in);

        for enabled in [true, false] {
            legacy.memory_context_opt_in = enabled;
            let encoded = serde_json::to_string(&legacy).unwrap();
            let decoded: UiPrefs = serde_json::from_str(&encoded).unwrap();
            assert_eq!(decoded.assistant_thread_id.as_deref(), Some("thr_flux_1"));
            assert_eq!(decoded.theme.as_deref(), Some("dark"));
            assert_eq!(decoded.memory_context_opt_in, enabled);
        }
    }
}
