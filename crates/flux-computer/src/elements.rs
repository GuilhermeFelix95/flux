//! Linux: elementos da janela ativa pela acessibilidade (AT-SPI). No Wayland ela não sabe a
//! posição deles na tela, então são acionados direto, sem mouse.

use std::collections::VecDeque;

use anyhow::{Context, Result, bail, ensure};
use atspi::{
    Interface, ObjectRefOwned, Role, State,
    proxy::{
        accessible::AccessibleProxy, action::ActionProxy, component::ComponentProxy,
        editable_text::EditableTextProxy, text::TextProxy,
    },
};
use zbus::{Connection, connection::Builder, proxy::CacheProperties};

/// Limite do que se percorre numa janela: árvores de navegador têm milhares de nós.
const MAX_NODES: usize = 1500;
const MAX_ELEMENTS: usize = 200;
/// Caracteres de um campo mostrados por inteiro.
const MAX_VALUE: i32 = 600;
/// Textos soltos (rótulos, mensagens) que ajudam a ler o estado sem captura.
const MAX_TEXTS: usize = 60;

const REGISTRY: &str = "org.a11y.atspi.Registry";
const ROOT: &str = "/org/a11y/atspi/accessible/root";

/// A árvore de acessibilidade da janela ativa.
pub struct Elements {
    bus: Connection,
    /// O que a última leitura listou; o índice é o número que o agente usa.
    found: Vec<ObjectRefOwned>,
    /// A janela em foco na última leitura.
    front: Option<String>,
}

macro_rules! proxy {
    ($kind:ident, $bus:expr, $object:expr) => {
        $kind::builder($bus)
            .destination(
                $object
                    .name_as_str()
                    .context("elemento sem dono")?
                    .to_owned(),
            )?
            .path($object.path_as_str().to_owned())?
            .cache_properties(CacheProperties::No)
            .build()
            .await?
    };
}

impl Elements {
    pub async fn open() -> Result<Self> {
        let session = Connection::session().await?;
        let reply = session
            .call_method(
                Some("org.a11y.Bus"),
                "/org/a11y/bus",
                Some("org.a11y.Bus"),
                "GetAddress",
                &(),
            )
            .await
            .context("acessibilidade desligada neste sistema")?;
        let address: String = reply.body().deserialize()?;
        let bus = Builder::address(address.as_str())?.build().await?;
        Ok(Self {
            bus,
            found: Vec::new(),
            front: None,
        })
    }

    pub fn front_window(&self) -> Option<String> {
        self.front.clone()
    }

    /// Todas as janelas abertas: nome do app e identificação da janela.
    pub async fn windows(&self) -> Result<Vec<(String, String)>> {
        let root = AccessibleProxy::builder(&self.bus)
            .destination(REGISTRY)?
            .path(ROOT)?
            .cache_properties(CacheProperties::No)
            .build()
            .await?;
        let mut found = Vec::new();
        for app in root.get_children().await? {
            // Um app que saiu no meio não impede ver os outros.
            let _ = self.app_windows(&app, &mut found).await;
        }
        Ok(found)
    }

    async fn app_windows(
        &self,
        app: &ObjectRefOwned,
        found: &mut Vec<(String, String)>,
    ) -> Result<()> {
        let proxy = proxy!(AccessibleProxy, &self.bus, app);
        let name = proxy.name().await?;
        for window in proxy.get_children().await? {
            found.push((name.clone(), key(&window)));
        }
        Ok(())
    }

    async fn active_window(&self) -> Result<(String, ObjectRefOwned)> {
        let root = AccessibleProxy::builder(&self.bus)
            .destination(REGISTRY)?
            .path(ROOT)?
            .cache_properties(CacheProperties::No)
            .build()
            .await?;
        for app in root.get_children().await? {
            // Um app travado ou que saiu não impede achar os outros.
            if let Ok(Some(window)) = self.active_child(&app).await {
                return Ok(window);
            }
        }
        bail!("nenhuma janela ativa expõe acessibilidade; use a captura de tela e o mouse")
    }

    async fn active_child(&self, app: &ObjectRefOwned) -> Result<Option<(String, ObjectRefOwned)>> {
        let proxy = proxy!(AccessibleProxy, &self.bus, app);
        for window in proxy.get_children().await? {
            let child = proxy!(AccessibleProxy, &self.bus, window);
            if child.get_state().await?.contains(State::Active) {
                let title = format!("{} — {}", proxy.name().await?, child.name().await?);
                return Ok(Some((title, window)));
            }
        }
        Ok(None)
    }

    /// Lista o que dá para acionar ou preencher na janela ativa.
    pub async fn list(&mut self) -> Result<String> {
        let (title, window) = self.active_window().await?;
        self.front = Some(key(&window));
        let mut queue = VecDeque::from([window]);
        let mut lines = vec![format!("Janela: {title}")];
        self.found.clear();
        let mut seen = 0;
        let mut texts = 0;
        while let Some(object) = queue.pop_front() {
            seen += 1;
            if seen > MAX_NODES || self.found.len() >= MAX_ELEMENTS {
                lines.push("(lista cortada)".into());
                break;
            }
            // Elementos somem enquanto a tela muda; os que sobram ainda servem.
            let _ = self
                .visit(&object, &mut queue, &mut lines, &mut texts)
                .await;
        }
        if self.found.is_empty() {
            lines.push("nada acionável; use a captura de tela e o mouse".into());
        }
        Ok(lines.join("\n"))
    }

    async fn visit(
        &mut self,
        object: &ObjectRefOwned,
        queue: &mut VecDeque<ObjectRefOwned>,
        lines: &mut Vec<String>,
        texts: &mut usize,
    ) -> Result<()> {
        let proxy = proxy!(AccessibleProxy, &self.bus, object);
        let state = proxy.get_state().await?;
        if !state.contains(State::Showing) {
            return Ok(());
        }
        let role = proxy.get_role().await?;
        let interfaces = proxy.get_interfaces().await?;
        let editable = interfaces.contains(Interface::EditableText);
        let acts = interfaces.contains(Interface::Action) && !is_container(role);
        let mut name = proxy.name().await?;
        // O rótulo dentro de um botão repete o nome dele.
        if !(editable || acts) {
            queue.extend(proxy.get_children().await?);
            let shown = format!("\"{}\"", tidy(&name));
            if matches!(role, Role::Label | Role::Static | Role::Heading)
                && *texts < MAX_TEXTS
                && !tidy(&name).is_empty()
                && !lines.iter().any(|line| line.contains(&shown))
            {
                *texts += 1;
                lines.push(format!("texto {shown}"));
            }
            return Ok(());
        }
        queue.extend(proxy.get_children().await?);
        if name.is_empty() {
            name = proxy.description().await?;
        }
        let mut line = describe(self.found.len(), role, &name, editable);
        if !state.contains(State::Sensitive) {
            line.push_str(" (desativado)");
        }
        // O conteúdo do campo; senhas nunca são lidas.
        if editable && role != Role::PasswordText {
            let field = proxy!(TextProxy, &self.bus, object);
            let total = field.character_count().await?;
            let value = if total <= MAX_VALUE {
                field_value(&field.get_text(0, total).await?)
            } else {
                // O começo e o fim, sempre dizendo que há mais no meio.
                let head = field_value(&field.get_text(0, MAX_VALUE * 2 / 3).await?);
                let tail = field_value(&field.get_text(total - MAX_VALUE / 3, total).await?);
                format!("{head} […campo cortado: {total} caracteres no total…] {tail}")
            };
            line.push_str(&format!(" = \"{value}\""));
        }
        lines.push(line);
        self.found.push(object.clone());
        Ok(())
    }

    fn element(&self, id: usize) -> Result<&ObjectRefOwned> {
        self.found
            .get(id)
            .context("elemento desconhecido; liste os elementos de novo")
    }

    /// `Ok(false)` quando o elemento não tem ação própria; ele então só recebe o foco.
    pub async fn press(&self, id: usize) -> Result<bool> {
        let element = self.element(id)?;
        let action = proxy!(ActionProxy, &self.bus, element);
        if action.do_action(0).await.unwrap_or(false) {
            return Ok(true);
        }
        let component = proxy!(ComponentProxy, &self.bus, element);
        ensure!(
            component.grab_focus().await.unwrap_or(false),
            "o elemento não aceita ser acionado (desativado?); clique pela captura de tela"
        );
        Ok(false)
    }

    pub async fn set_text(&self, id: usize, text: &str) -> Result<()> {
        let field = proxy!(EditableTextProxy, &self.bus, self.element(id)?);
        ensure!(
            field.set_text_contents(text).await?,
            "o app recusou; clique no campo e digite"
        );
        Ok(())
    }
}

fn key(window: &ObjectRefOwned) -> String {
    format!(
        "{}{}",
        window.name_as_str().unwrap_or_default(),
        window.path_as_str()
    )
}

/// Caixas de layout anunciam ações que não servem para nada (no GTK4, todas).
fn is_container(role: Role) -> bool {
    matches!(
        role,
        Role::Application
            | Role::Frame
            | Role::Window
            | Role::Panel
            | Role::Grouping
            | Role::Filler
            | Role::Section
            | Role::ScrollPane
            | Role::Viewport
            | Role::List
            | Role::Label
            | Role::Static
            | Role::Heading
    )
}

fn tidy(text: &str) -> String {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    text.chars().take(80).collect()
}

/// Conteúdo de um campo com as quebras de linha visíveis.
fn field_value(text: &str) -> String {
    text.replace('\r', "").replace('\n', "⏎")
}

fn describe(id: usize, role: Role, name: &str, editable: bool) -> String {
    let name = tidy(name);
    let field = if editable { " (campo de texto)" } else { "" };
    format!("[{id}] {} \"{name}\"{field}", role.name())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_stays_short_and_on_one_line() {
        let line = describe(3, Role::Entry, "Buscar\n   arquivos", true);
        assert!(line.starts_with("[3] "));
        assert!(
            line.ends_with("\"Buscar arquivos\" (campo de texto)"),
            "{line}"
        );
        assert!(describe(0, Role::Button, &"x".repeat(500), false).len() < 120);
        assert_eq!(field_value("um\r\ndois"), "um⏎dois");
        assert!(is_container(Role::Panel) && !is_container(Role::Button));
    }
}
