//! Popover do cofre persistente de credenciais do Flux e card de aprovação (`policy = ask`).

use flux_protocol::{
    MemoryScope, Project, Provider, VaultApprovalRequest, VaultAuditEntry, VaultBackendState,
    VaultBackendStatus, VaultEntry, VaultPolicy,
};
use gpui_kit::component::{
    Sizable,
    input::{Input, InputState},
    tooltip::Tooltip,
};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::{
    blocks::credentials::{format_command_preview, format_remaining},
    components::icon,
    motion,
    shell::Shell,
    theme::Theme,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum VaultTab {
    #[default]
    List,
    New,
    Audit,
}

/// Estado do formulário de cadastro no cofre. Valores secretos são limpos imediatamente após envio/fechamento.
pub(crate) struct VaultForm {
    pub(crate) tab: VaultTab,
    pub(crate) name: Entity<InputState>,
    pub(crate) destination: Entity<InputState>,
    pub(crate) command: Entity<InputState>,
    pub(crate) field_name: Entity<InputState>,
    pub(crate) field_value: Entity<InputState>,
    pub(crate) scope: MemoryScope,
    pub(crate) providers: Vec<String>,
    pub(crate) policy: VaultPolicy,
    pub(crate) confirm_delete_id: Option<String>,
    pub(crate) local_error: Option<String>,
}

impl VaultForm {
    pub(crate) fn new(window: &mut Window, cx: &mut Context<Shell>) -> Self {
        let name =
            cx.new(|cx| InputState::new(window, cx).placeholder("Ex.: GitHub API (metadados)"));
        let destination =
            cx.new(|cx| InputState::new(window, cx).placeholder("Ex.: https://api.github.com"));
        let command = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(r#"Ex.: ["curl","-H","@{{token}}","https://api.github.com/user"]"#)
        });
        let field_name = cx.new(|cx| {
            let mut st = InputState::new(window, cx).placeholder("token");
            st.set_value("token", window, cx);
            st
        });
        let field_value = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Valor secreto")
                .masked(true)
        });
        Self {
            tab: VaultTab::List,
            name,
            destination,
            command,
            field_name,
            field_value,
            scope: MemoryScope::Project,
            providers: Vec::new(),
            policy: VaultPolicy::Ask,
            confirm_delete_id: None,
            local_error: None,
        }
    }

    pub(crate) fn is_any_focused(&self, window: &Window, cx: &App) -> bool {
        self.name.read(cx).focus_handle(cx).is_focused(window)
            || self
                .destination
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
            || self.command.read(cx).focus_handle(cx).is_focused(window)
            || self.field_name.read(cx).focus_handle(cx).is_focused(window)
            || self
                .field_value
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
    }

    pub(crate) fn clear_secret(&self, window: &mut Window, cx: &mut App) {
        self.field_value.update(cx, |st, cx| {
            st.set_value("", window, cx);
        });
    }

    pub(crate) fn reset_after_submit(&mut self, window: &mut Window, cx: &mut App) {
        self.name.update(cx, |st, cx| st.set_value("", window, cx));
        self.destination
            .update(cx, |st, cx| st.set_value("", window, cx));
        self.command
            .update(cx, |st, cx| st.set_value("", window, cx));
        self.field_name
            .update(cx, |st, cx| st.set_value("token", window, cx));
        self.clear_secret(window, cx);
        self.providers.clear();
        self.policy = VaultPolicy::Ask;
        self.local_error = None;
        self.tab = VaultTab::List;
    }
}

/// Faz parse do comando em `argv`: aceita array JSON (`["curl", ...]`) ou texto separado por espaços (sem shell).
pub(crate) fn parse_command_argv(raw: &str) -> Result<Vec<String>, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Informe o comando aprovado (argv).".into());
    }
    if trimmed.starts_with('[') {
        let parsed: Vec<String> = serde_json::from_str(trimmed)
            .map_err(|_| "JSON inválido em comando (esperado array de strings).".to_owned())?;
        if parsed.is_empty() {
            return Err("O comando não pode ser vazio.".into());
        }
        return Ok(parsed);
    }
    let parts: Vec<String> = trimmed
        .split_ascii_whitespace()
        .map(ToOwned::to_owned)
        .collect();
    if parts.is_empty() {
        return Err("O comando não pode ser vazio.".into());
    }
    Ok(parts)
}

fn policy_label(policy: VaultPolicy) -> &'static str {
    match policy {
        VaultPolicy::Authorized => "Autorizado",
        VaultPolicy::Ask => "Pede aprovação",
        VaultPolicy::Revoked => "Revogado",
    }
}

fn policy_color(policy: VaultPolicy, theme: Theme) -> u32 {
    match policy {
        VaultPolicy::Authorized => theme.ok,
        VaultPolicy::Ask => theme.warn,
        VaultPolicy::Revoked => theme.bad,
    }
}

fn backend_banner(
    status: &VaultBackendStatus,
    connected: bool,
    ui_privileged: bool,
    theme: Theme,
) -> (u32, String) {
    if !connected {
        return (theme.warn, "Sem conexão com o daemon.".into());
    }
    if !ui_privileged {
        return (
            theme.warn,
            "Canal não autenticado — acesso ao cofre indisponível.".into(),
        );
    }
    match status.state {
        VaultBackendState::Available => (theme.ok, format!("{} ativo", status.backend)),
        VaultBackendState::Locked => (
            theme.warn,
            status
                .reason
                .clone()
                .unwrap_or_else(|| "Cofre do sistema bloqueado.".into()),
        ),
        VaultBackendState::Unavailable => (
            theme.bad,
            status
                .reason
                .clone()
                .unwrap_or_else(|| "Cofre do sistema indisponível.".into()),
        ),
        VaultBackendState::Unsupported => (
            theme.bad,
            status
                .reason
                .clone()
                .unwrap_or_else(|| "Não suportado nesta plataforma.".into()),
        ),
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn vault_popover(
    form: &VaultForm,
    entries: &[VaultEntry],
    audit: &[VaultAuditEntry],
    status: &VaultBackendStatus,
    vault_error: Option<&str>,
    connected: bool,
    ui_privileged: bool,
    active_project: Option<&Project>,
    projects: &[Project],
    providers: &[Provider],
    theme: Theme,
    cx: &mut Context<Shell>,
) -> AnyElement {
    let can_access = connected && ui_privileged;
    let can_create = can_access && status.state == VaultBackendState::Available;
    let (status_color, status_text) = backend_banner(status, connected, ui_privileged, theme);
    let shown_error = form.local_error.as_deref().or(vault_error);

    let tab_btn = |id: &'static str, tab: VaultTab, label: &'static str| {
        let active = form.tab == tab;
        div()
            .id(id)
            .px(px(9.))
            .py(px(3.))
            .rounded(px(5.))
            .bg(rgb(if active { theme.raise } else { theme.pane }))
            .text_size(px(11.5))
            .font_weight(if active {
                FontWeight::MEDIUM
            } else {
                FontWeight::NORMAL
            })
            .text_color(rgb(if active { theme.fg } else { theme.mut_ }))
            .cursor_pointer()
            .hover(|h| h.text_color(rgb(theme.fg)))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.vault_form.tab = tab;
                this.vault_form.local_error = None;
                if tab == VaultTab::Audit {
                    this.store.update(cx, |s, _| s.refresh_vault_audit());
                }
                if tab != VaultTab::New {
                    this.vault_form.clear_secret(window, cx);
                }
                cx.notify();
            }))
            .child(label)
    };

    let body: AnyElement = match form.tab {
        VaultTab::List => {
            if entries.is_empty() {
                div()
                    .py_3()
                    .text_size(px(12.))
                    .text_color(rgb(theme.mut_))
                    .child("Nenhuma credencial cadastrada.")
                    .into_any_element()
            } else {
                let rows: Vec<AnyElement> = entries
                    .iter()
                    .map(|entry| {
                        let color = policy_color(entry.policy, theme);
                        let scope_lbl = match (&entry.scope, &entry.project_id) {
                            (MemoryScope::Global, _) => "Global".to_owned(),
                            (MemoryScope::Project, Some(pid)) => projects
                                .iter()
                                .find(|p| &p.id == pid)
                                .map_or_else(|| format!("#{pid}"), |p| format!("#{}", p.name)),
                            (MemoryScope::Project, None) => "Projeto".to_owned(),
                        };
                        let prov_lbl = if entry.allowed_providers.is_empty() {
                            "nenhum provedor".to_owned()
                        } else {
                            entry.allowed_providers.join(", ")
                        };
                        let cmd_preview = format_command_preview(&entry.command);
                        let id_copy = entry.id.clone();
                        let id_auth = entry.id.clone();
                        let id_ask = entry.id.clone();
                        let id_rev = entry.id.clone();
                        let id_del = entry.id.clone();
                        let confirming_del =
                            form.confirm_delete_id.as_deref() == Some(entry.id.as_str());
                        let can_restore = !entry.secret_deleted;

                        div()
                            .flex()
                            .flex_col()
                            .gap(px(5.))
                            .py_2()
                            .border_b_1()
                            .border_color(rgb(theme.line))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap_2()
                                    .child(
                                        div()
                                            .min_w_0()
                                            .truncate()
                                            .text_size(px(12.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(rgb(theme.fg))
                                            .child(entry.name.clone()),
                                    )
                                    .child(
                                        div()
                                            .flex_none()
                                            .px(px(6.))
                                            .py(px(1.))
                                            .rounded_full()
                                            .bg(rgb(theme.raise))
                                            .border_1()
                                            .border_color(rgb(theme.line))
                                            .text_size(px(10.5))
                                            .text_color(rgb(color))
                                            .child(policy_label(entry.policy)),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap_2()
                                    .child(
                                        div()
                                            .min_w_0()
                                            .truncate()
                                            .text_size(px(11.))
                                            .text_color(rgb(theme.mut_))
                                            .child(format!(
                                                "Escopo: {scope_lbl} · {prov_lbl} · {}",
                                                entry.destination
                                            )),
                                    )
                                    .child(
                                        div()
                                            .id(SharedString::from(format!(
                                                "vault-copy-{}",
                                                entry.id
                                            )))
                                            .flex_none()
                                            .flex()
                                            .items_center()
                                            .gap(px(3.))
                                            .px(px(5.))
                                            .py(px(1.))
                                            .rounded(px(4.))
                                            .cursor_pointer()
                                            .hover(|h| h.bg(rgb(theme.hover)))
                                            .tooltip(|w, cx| {
                                                Tooltip::new("Copiar entry_id").build(w, cx)
                                            })
                                            .on_click(cx.listener(move |_, _, _, cx| {
                                                cx.write_to_clipboard(ClipboardItem::new_string(
                                                    id_copy.clone(),
                                                ));
                                            }))
                                            .child(icon("copy", 10., theme.mut_))
                                            .child(
                                                div()
                                                    .font_family("Geist Mono")
                                                    .text_size(px(10.))
                                                    .text_color(rgb(theme.mut_))
                                                    .child(entry.id.clone()),
                                            ),
                                    ),
                            )
                            .child(
                                div()
                                    .px(px(6.))
                                    .py(px(2.))
                                    .rounded(px(5.))
                                    .bg(rgb(theme.raise))
                                    .font_family("Geist Mono")
                                    .text_size(px(10.5))
                                    .text_color(rgb(theme.mut_))
                                    .truncate()
                                    .child(cmd_preview),
                            )
                            .when(
                                entry.policy == VaultPolicy::Revoked && !entry.secret_deleted,
                                |el| {
                                    el.child(
                                        div()
                                            .text_size(px(10.5))
                                            .text_color(rgb(theme.warn))
                                            .child("Segredo pendente de remoção no chaveiro"),
                                    )
                                },
                            )
                            .when(can_access, |el| {
                                el.child(if confirming_del {
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(5.))
                                        .child(
                                            div()
                                                .id(SharedString::from(format!(
                                                    "vault-del-yes-{}",
                                                    entry.id
                                                )))
                                                .px(px(7.))
                                                .py(px(2.))
                                                .rounded(px(5.))
                                                .border_1()
                                                .border_color(rgb(theme.bad))
                                                .text_size(px(11.))
                                                .text_color(rgb(theme.bad))
                                                .cursor_pointer()
                                                .hover(|h| h.bg(rgb(theme.hover)))
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.vault_form.confirm_delete_id = None;
                                                    this.store.update(cx, |s, _| {
                                                        s.delete_vault_entry(id_del.clone());
                                                    });
                                                    cx.notify();
                                                }))
                                                .child("Confirmar"),
                                        )
                                        .child(
                                            div()
                                                .id(SharedString::from(format!(
                                                    "vault-del-no-{}",
                                                    entry.id
                                                )))
                                                .px(px(7.))
                                                .py(px(2.))
                                                .rounded(px(5.))
                                                .border_1()
                                                .border_color(rgb(theme.line))
                                                .text_size(px(11.))
                                                .text_color(rgb(theme.mut_))
                                                .cursor_pointer()
                                                .hover(|h| h.bg(rgb(theme.hover)))
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.vault_form.confirm_delete_id = None;
                                                    cx.notify();
                                                }))
                                                .child("Cancelar"),
                                        )
                                } else {
                                    div()
                                        .flex()
                                        .flex_wrap()
                                        .items_center()
                                        .gap(px(5.))
                                        .child(policy_btn(
                                            SharedString::from(format!("vault-auth-{}", entry.id)),
                                            "Autorizar",
                                            theme.ok,
                                            entry.policy != VaultPolicy::Authorized
                                                && can_restore
                                                && !entry.allowed_providers.is_empty(),
                                            theme,
                                            cx.listener(move |this, _, _, cx| {
                                                this.store.update(cx, |s, _| {
                                                    s.set_vault_policy(
                                                        id_auth.clone(),
                                                        VaultPolicy::Authorized,
                                                    );
                                                });
                                                cx.notify();
                                            }),
                                        ))
                                        .child(policy_btn(
                                            SharedString::from(format!("vault-ask-{}", entry.id)),
                                            "Pedir sempre",
                                            theme.warn,
                                            entry.policy != VaultPolicy::Ask && can_restore,
                                            theme,
                                            cx.listener(move |this, _, _, cx| {
                                                this.store.update(cx, |s, _| {
                                                    s.set_vault_policy(
                                                        id_ask.clone(),
                                                        VaultPolicy::Ask,
                                                    );
                                                });
                                                cx.notify();
                                            }),
                                        ))
                                        .child(policy_btn(
                                            SharedString::from(format!("vault-rev-{}", entry.id)),
                                            "Revogar",
                                            theme.bad,
                                            entry.policy != VaultPolicy::Revoked
                                                || !entry.secret_deleted,
                                            theme,
                                            cx.listener(move |this, _, _, cx| {
                                                this.store.update(cx, |s, _| {
                                                    s.revoke_vault_entry(id_rev.clone());
                                                });
                                                cx.notify();
                                            }),
                                        ))
                                        .child({
                                            let eid = entry.id.clone();
                                            div()
                                                .id(SharedString::from(format!(
                                                    "vault-rm-{}",
                                                    entry.id
                                                )))
                                                .px(px(7.))
                                                .py(px(2.))
                                                .rounded(px(5.))
                                                .border_1()
                                                .border_color(rgb(theme.line))
                                                .text_size(px(11.))
                                                .text_color(rgb(theme.mut_))
                                                .cursor_pointer()
                                                .hover(|h| {
                                                    h.bg(rgb(theme.hover))
                                                        .text_color(rgb(theme.bad))
                                                })
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.vault_form.confirm_delete_id =
                                                        Some(eid.clone());
                                                    cx.notify();
                                                }))
                                                .child("Remover")
                                        })
                                })
                            })
                            .into_any_element()
                    })
                    .collect();

                div()
                    .id("vault-list-scroll")
                    .flex()
                    .flex_col()
                    .max_h(px(250.))
                    .overflow_y_scroll()
                    .children(rows)
                    .into_any_element()
            }
        }
        VaultTab::New => {
            let scope_btn = |id: &'static str, scope: MemoryScope, label: String| {
                let active = form.scope == scope;
                div()
                    .id(id)
                    .px(px(8.))
                    .py(px(3.))
                    .rounded(px(5.))
                    .bg(rgb(if active { theme.raise } else { theme.pane }))
                    .border_1()
                    .border_color(rgb(if active { theme.acc } else { theme.line }))
                    .text_size(px(11.))
                    .text_color(rgb(if active { theme.acc } else { theme.mut_ }))
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.vault_form.scope = scope;
                        cx.notify();
                    }))
                    .child(label)
            };
            let proj_lbl = active_project
                .map_or_else(|| "Projeto".into(), |p| format!("Projeto (#{})", p.name));

            let provider_chips: Vec<AnyElement> = providers
                .iter()
                .map(|p| {
                    let pid = p.id.clone();
                    let selected = form.providers.iter().any(|x| x == &p.id);
                    div()
                        .id(SharedString::from(format!("vault-prov-{}", p.id)))
                        .px(px(7.))
                        .py(px(2.))
                        .rounded_full()
                        .border_1()
                        .border_color(rgb(if selected { theme.acc } else { theme.line }))
                        .bg(rgb(if selected { theme.raise } else { theme.pane }))
                        .text_size(px(11.))
                        .text_color(rgb(if selected { theme.acc } else { theme.mut_ }))
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(pos) =
                                this.vault_form.providers.iter().position(|x| x == &pid)
                            {
                                this.vault_form.providers.remove(pos);
                            } else {
                                this.vault_form.providers.push(pid.clone());
                            }
                            cx.notify();
                        }))
                        .child(p.id.clone())
                        .into_any_element()
                })
                .collect();

            let pol_btn = |id: &'static str, pol: VaultPolicy, label: &'static str| {
                let active = form.policy == pol;
                div()
                    .id(id)
                    .px(px(8.))
                    .py(px(3.))
                    .rounded(px(5.))
                    .border_1()
                    .border_color(rgb(if active { theme.acc } else { theme.line }))
                    .bg(rgb(if active { theme.raise } else { theme.pane }))
                    .text_size(px(11.))
                    .text_color(rgb(if active { theme.acc } else { theme.mut_ }))
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.vault_form.policy = pol;
                        cx.notify();
                    }))
                    .child(label)
            };

            div()
                .id("vault-new-scroll")
                .flex()
                .flex_col()
                .gap(px(6.))
                .max_h(px(300.))
                .overflow_y_scroll()
                .child(field_box("Nome", &form.name, false, theme))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .child(
                            div()
                                .text_size(px(10.5))
                                .text_color(rgb(theme.mut_))
                                .child("Escopo:"),
                        )
                        .child(scope_btn(
                            "vault-new-global",
                            MemoryScope::Global,
                            "Global".into(),
                        ))
                        .child(scope_btn(
                            "vault-new-project",
                            MemoryScope::Project,
                            proj_lbl,
                        )),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(3.))
                        .child(
                            div()
                                .text_size(px(10.5))
                                .text_color(rgb(theme.mut_))
                                .child("Provedores permitidos"),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_wrap()
                                .gap(px(4.))
                                .children(provider_chips),
                        ),
                )
                .child(field_box("Destino", &form.destination, false, theme))
                .child(field_box(
                    "Comando aprovado (argv JSON ou espaços com {{campo}})",
                    &form.command,
                    false,
                    theme,
                ))
                .child(field_box("Nome do campo", &form.field_name, false, theme))
                .child(field_box("Valor secreto", &form.field_value, true, theme))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .child(
                            div()
                                .text_size(px(10.5))
                                .text_color(rgb(theme.mut_))
                                .child("Política:"),
                        )
                        .child(pol_btn("vault-pol-ask", VaultPolicy::Ask, "Pede aprovação"))
                        .child(pol_btn(
                            "vault-pol-auth",
                            VaultPolicy::Authorized,
                            "Autorizado",
                        )),
                )
                .child(
                    div()
                        .id("vault-submit-new")
                        .mt(px(4.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .py(px(6.))
                        .rounded(px(7.))
                        .bg(rgb(if can_create { theme.acc } else { theme.raise }))
                        .text_size(px(12.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(if can_create {
                            if theme.dark { 0x05070c } else { 0xffffff }
                        } else {
                            theme.mut_
                        }))
                        .when(can_create, |b| {
                            b.cursor_pointer()
                                .hover(|h| h.opacity(0.9))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.submit_new_vault_entry(window, cx);
                                }))
                        })
                        .child("Cadastrar no cofre"),
                )
                .into_any_element()
        }
        VaultTab::Audit => {
            if audit.is_empty() {
                div()
                    .py_3()
                    .text_size(px(12.))
                    .text_color(rgb(theme.mut_))
                    .child("Nenhum evento registrado.")
                    .into_any_element()
            } else {
                let rows: Vec<AnyElement> = audit
                    .iter()
                    .map(|row| {
                        let ts = chrono::DateTime::from_timestamp(row.created_at, 0)
                            .map(|dt| {
                                dt.with_timezone(&chrono::Local)
                                    .format("%d/%m %H:%M")
                                    .to_string()
                            })
                            .unwrap_or_default();
                        let actor = match &row.provider_id {
                            Some(p) => format!("{} · {p}", row.actor),
                            None => row.actor.clone(),
                        };
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .py(px(5.))
                            .border_b_1()
                            .border_color(rgb(theme.line))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap_2()
                                    .child(
                                        div()
                                            .text_size(px(11.5))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(rgb(theme.fg))
                                            .child(format!("{} · {}", row.action, row.entry_name)),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(10.))
                                            .text_color(rgb(theme.mut_))
                                            .child(ts),
                                    ),
                            )
                            .child(div().text_size(px(10.5)).text_color(rgb(theme.mut_)).child(
                                if row.detail.is_empty() {
                                    actor
                                } else {
                                    format!("{actor} · {}", row.detail)
                                },
                            ))
                            .into_any_element()
                    })
                    .collect();
                div()
                    .id("vault-audit-scroll")
                    .flex()
                    .flex_col()
                    .max_h(px(260.))
                    .overflow_y_scroll()
                    .children(rows)
                    .into_any_element()
            }
        }
    };

    div()
        .id("vault-popover")
        .absolute()
        .top(px(50.))
        .right(px(12.))
        .w(px(410.))
        .max_w(relative(0.94))
        .max_h(px(500.))
        .flex()
        .flex_col()
        .gap_2()
        .p_3()
        .rounded(px(10.))
        .bg(rgb(theme.pane))
        .border_1()
        .border_color(rgb(theme.line))
        .shadow_lg()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_size(px(12.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(theme.fg))
                        .child("Cofre · escopos e permissões"),
                )
                .child(
                    div()
                        .id("vault-close")
                        .size(px(22.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(5.))
                        .cursor_pointer()
                        .hover(|h| h.bg(rgb(theme.hover)))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.vault_open = false;
                            this.vault_form.clear_secret(window, cx);
                            cx.notify();
                        }))
                        .child(icon("x", 13., theme.mut_)),
                ),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .px_2()
                .py(px(4.))
                .rounded(px(6.))
                .bg(rgb(theme.raise))
                .border_1()
                .border_color(rgb(theme.line))
                .child(div().flex_none().size(px(6.)).rounded_full().bg(rgb(status_color)))
                .child(
                    div()
                        .text_size(px(11.))
                        .text_color(rgb(status_color))
                        .child(status_text),
                ),
        )
        .child(
            div()
                .flex()
                .flex_none()
                .gap(px(2.))
                .p(px(2.))
                .rounded(px(7.))
                .border_1()
                .border_color(rgb(theme.line))
                .bg(rgb(theme.pane))
                .child(tab_btn("vault-tab-list", VaultTab::List, "Credenciais"))
                .child(tab_btn("vault-tab-new", VaultTab::New, "Nova"))
                .child(tab_btn("vault-tab-audit", VaultTab::Audit, "Auditoria")),
        )
        .when_some(shown_error, |el, err| {
            el.child(
                div()
                    .px_2()
                    .py_1()
                    .rounded(px(6.))
                    .bg(rgba((theme.bad << 8) | 0x1A))
                    .border_1()
                    .border_color(rgba((theme.bad << 8) | 0x55))
                    .text_size(px(11.5))
                    .text_color(rgb(theme.bad))
                    .child(err.to_owned()),
            )
        })
        .child(body)
        .child(
            div()
                .px_2()
                .py(px(4.))
                .rounded(px(6.))
                .bg(rgb(theme.raise))
                .border_1()
                .border_color(rgb(theme.line))
                .text_size(px(10.5))
                .text_color(rgb(theme.warn))
                .child("Execução de credenciais do cofre e uso automático via daemon.sock estão desabilitados (fail-closed) até haver isolamento/sandbox imposto pelo SO."),
        )
        .child(
            div()
                .text_size(px(10.5))
                .text_color(rgb(theme.mut_))
                .child("Habilitado: armazenamento nativo seguro (Linux Secret Service), metadados por escopo, revogação e auditoria sem valores. Remover um projeto também apaga as credenciais dele, após confirmação."),
        )
        .into_any_element()
}

fn field_box(label: &str, input: &Entity<InputState>, masked: bool, theme: Theme) -> Div {
    let widget = Input::new(input).appearance(true).small();
    let widget = if masked { widget.mask_toggle() } else { widget };
    div()
        .flex()
        .flex_col()
        .gap(px(2.))
        .child(
            div()
                .text_size(px(10.5))
                .text_color(rgb(theme.mut_))
                .child(label.to_owned()),
        )
        .child(widget)
}

fn policy_btn(
    id: SharedString,
    label: &'static str,
    color: u32,
    enabled: bool,
    theme: Theme,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    div()
        .id(id)
        .px(px(7.))
        .py(px(2.))
        .rounded(px(5.))
        .border_1()
        .border_color(rgb(if enabled { color } else { theme.line }))
        .text_size(px(11.))
        .text_color(rgb(if enabled { color } else { theme.mut_ }))
        .when(enabled, |b| {
            b.cursor_pointer()
                .hover(|h| h.bg(rgb(theme.hover)))
                .on_click(on_click)
        })
        .when(!enabled, |b| b.opacity(0.45))
        .child(label)
}

/// Card privado para aprovar uso de uma credencial persistente do cofre (`policy = ask`).
pub(crate) fn vault_approval_card(
    req: &VaultApprovalRequest,
    authorized_ready: bool,
    now_secs: i64,
    theme: Theme,
    cx: &mut Context<Shell>,
) -> AnimationElement<Stateful<Div>> {
    let cmd_preview = format_command_preview(&req.command);
    let rid_cancel = req.request_id.clone();
    let rid_approve = req.request_id.clone();
    div()
        .id(SharedString::from(format!("vault-app-{}", req.request_id)))
        .flex()
        .flex_col()
        .gap(px(8.))
        .mb(px(8.))
        .p(px(12.))
        .rounded(px(10.))
        .bg(rgb(theme.pane))
        .border_1()
        .border_color(rgb(theme.warn))
        .shadow_md()
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(7.))
                        .child(icon("shield", 14., theme.warn))
                        .child(
                            div()
                                .text_size(px(12.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(theme.fg))
                                .child(format!("Cofre · {}", req.entry_name)),
                        )
                        .child(
                            div()
                                .px(px(6.))
                                .py(px(1.))
                                .rounded(px(5.))
                                .bg(rgb(theme.raise))
                                .text_size(px(10.5))
                                .text_color(rgb(theme.warn))
                                .child("Pede aprovação"),
                        ),
                )
                .child(
                    div()
                        .text_size(px(11.))
                        .text_color(rgb(theme.mut_))
                        .child(format_remaining(req.expires_at, now_secs)),
                ),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .p(px(8.))
                .rounded(px(8.))
                .bg(rgb(theme.raise))
                .border_1()
                .border_color(rgb(theme.line))
                .when(req.caller_unverified, |el| {
                    el.child(
                        div()
                            .px(px(6.))
                            .py(px(3.))
                            .rounded(px(5.))
                            .bg(rgba((theme.warn << 8) | 0x1A))
                            .border_1()
                            .border_color(rgba((theme.warn << 8) | 0x55))
                            .text_size(px(10.5))
                            .text_color(rgb(theme.warn))
                            .child("Origem não verificada (socket local) — confira destino e comando antes de autorizar."),
                    )
                })
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(rgb(theme.fg))
                        .child(format!("Finalidade: {}", req.purpose)),
                )
                .child(
                    div()
                        .text_size(px(11.))
                        .text_color(rgb(theme.mut_))
                        .child(format!("Provedor: {} · Destino: {}", req.provider_id, req.destination)),
                )
                .child(
                    div()
                        .font_family("Geist Mono")
                        .text_size(px(11.))
                        .text_color(rgb(theme.fg))
                        .child(cmd_preview),
                ),
        )
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    div()
                        .id(SharedString::from(format!("vault-app-no-{}", req.request_id)))
                        .px(px(10.))
                        .py(px(5.))
                        .rounded(px(6.))
                        .border_1()
                        .border_color(rgb(theme.line))
                        .text_size(px(11.5))
                        .text_color(rgb(theme.fg))
                        .cursor_pointer()
                        .hover(|h| h.bg(rgb(theme.hover)))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.store.update(cx, |s, _| {
                                s.resolve_vault_approval(&rid_cancel, false);
                            });
                            cx.notify();
                        }))
                        .child("Cancelar"),
                )
                .child(
                    div()
                        .id(SharedString::from(format!("vault-app-yes-{}", req.request_id)))
                        .px(px(12.))
                        .py(px(5.))
                        .rounded(px(6.))
                        .bg(rgb(if authorized_ready {
                            theme.acc
                        } else {
                            theme.raise
                        }))
                        .text_size(px(11.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(if authorized_ready {
                            if theme.dark { 0x05070b } else { 0xffffff }
                        } else {
                            theme.mut_
                        }))
                        .when(authorized_ready, |b| {
                            b.cursor_pointer()
                                .hover(|h| h.opacity(0.9))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.store.update(cx, |s, _| {
                                        s.resolve_vault_approval(&rid_approve, true);
                                    });
                                    cx.notify();
                                }))
                        })
                        .child("Autorizar e executar"),
                ),
        )
        .with_animation(
            SharedString::from(format!("vault-app-anim-{}", req.request_id)),
            motion::anim(motion::OVERLAY_MS),
            |el, delta| el.mt(px(12.0 * (1.0 - delta))).opacity(delta),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[core::prelude::v1::test]
    fn parse_command_argv_supports_json_and_whitespace_and_rejects_invalid() {
        assert_eq!(
            parse_command_argv(r#"["curl","-H","@{{token}}","https://api.example.com"]"#).unwrap(),
            vec!["curl", "-H", "@{{token}}", "https://api.example.com"]
        );
        assert_eq!(
            parse_command_argv("curl -H @{{token}} https://api.example.com").unwrap(),
            vec!["curl", "-H", "@{{token}}", "https://api.example.com"]
        );
        assert!(parse_command_argv("   ").is_err());
        assert!(parse_command_argv("[]").is_err());
        assert!(parse_command_argv("[invalid").is_err());
    }
}
