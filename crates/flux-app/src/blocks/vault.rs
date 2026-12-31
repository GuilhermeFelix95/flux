//! Popover do cofre persistente de credenciais do Flux e card de aprovação (`policy = ask`).

use flux_protocol::{
    MemoryScope, Project, Provider, VaultApprovalRequest, VaultAuditEntry, VaultBackendState,
    VaultBackendStatus, VaultEntry, VaultPolicy, tr, trf,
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
    blocks::panel,
    components::{ButtonKind, button, icon},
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
    /// Credencial com detalhes e ações à vista.
    pub(crate) expanded: Option<String>,
    pub(crate) local_error: Option<String>,
}

impl VaultForm {
    pub(crate) fn new(window: &mut Window, cx: &mut Context<Shell>) -> Self {
        let name = cx.new(|cx| {
            InputState::new(window, cx).placeholder(tr!(
                "Ex.: GitHub API (metadados)",
                "E.g. GitHub API (metadata)"
            ))
        });
        let destination = cx.new(|cx| {
            InputState::new(window, cx).placeholder(tr!(
                "Ex.: https://api.github.com",
                "E.g. https://api.github.com"
            ))
        });
        let command = cx.new(|cx| {
            InputState::new(window, cx).placeholder(tr!(
                r#"Ex.: ["curl","-H","@{{token}}","https://api.github.com/user"]"#,
                r#"E.g. ["curl","-H","@{{token}}","https://api.github.com/user"]"#
            ))
        });
        let field_name = cx.new(|cx| {
            let mut st = InputState::new(window, cx).placeholder("token");
            st.set_value("token", window, cx);
            st
        });
        let field_value = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(tr!("Valor secreto", "Secret value"))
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
            expanded: None,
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
        return Err(tr!(
            "Informe o comando aprovado (argv).",
            "Enter the approved command (argv)."
        )
        .into());
    }
    if trimmed.starts_with('[') {
        let parsed: Vec<String> = serde_json::from_str(trimmed).map_err(|_| {
            tr!(
                "JSON inválido em comando (esperado array de strings).",
                "Invalid JSON in command (expected array of strings)."
            )
            .to_owned()
        })?;
        if parsed.is_empty() {
            return Err(tr!("O comando não pode ser vazio.", "Command cannot be empty.").into());
        }
        return Ok(parsed);
    }
    let parts: Vec<String> = trimmed
        .split_ascii_whitespace()
        .map(ToOwned::to_owned)
        .collect();
    if parts.is_empty() {
        return Err(tr!("O comando não pode ser vazio.", "Command cannot be empty.").into());
    }
    Ok(parts)
}

fn policy_label(policy: VaultPolicy) -> &'static str {
    match policy {
        VaultPolicy::Authorized => tr!("Autorizado", "Authorized"),
        VaultPolicy::Ask => tr!("Pede aprovação", "Asks approval"),
        VaultPolicy::Revoked => tr!("Revogado", "Revoked"),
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
        return (
            theme.warn,
            tr!("Sem conexão com o daemon.", "No connection to the daemon.").into(),
        );
    }
    if !ui_privileged {
        return (
            theme.warn,
            tr!(
                "Canal não autenticado — acesso ao cofre indisponível.",
                "Unauthenticated channel — vault access unavailable."
            )
            .into(),
        );
    }
    match status.state {
        VaultBackendState::Available => (theme.ok, trf!("{} ativo", "{} active", status.backend)),
        VaultBackendState::Locked => (
            theme.warn,
            status.reason.clone().unwrap_or_else(|| {
                tr!("Cofre do sistema bloqueado.", "System vault locked.").into()
            }),
        ),
        VaultBackendState::Unavailable => (
            theme.bad,
            status.reason.clone().unwrap_or_else(|| {
                tr!(
                    "Cofre do sistema indisponível.",
                    "System vault unavailable."
                )
                .into()
            }),
        ),
        VaultBackendState::Unsupported => (
            theme.bad,
            status.reason.clone().unwrap_or_else(|| {
                tr!(
                    "Não suportado nesta plataforma.",
                    "Not supported on this platform."
                )
                .into()
            }),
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

    let go = |id: &'static str, tab: VaultTab, label: &'static str| {
        panel::quiet(theme, id, label, theme.mut_).on_click(cx.listener(
            move |this, _, window, cx| {
                this.vault_form.tab = tab;
                this.vault_form.local_error = None;
                if tab == VaultTab::Audit {
                    this.store.update(cx, |s, _| s.refresh_vault_audit());
                }
                if tab != VaultTab::New {
                    this.vault_form.clear_secret(window, cx);
                }
                cx.notify();
            },
        ))
    };
    let nav = match form.tab {
        VaultTab::List => div()
            .flex()
            .justify_between()
            .child(go(
                "vault-tab-new",
                VaultTab::New,
                tr!("+ Nova credencial", "+ New credential"),
            ))
            .child(go(
                "vault-tab-audit",
                VaultTab::Audit,
                tr!("Histórico", "History"),
            )),
        _ => div().flex().child(go(
            "vault-tab-list",
            VaultTab::List,
            tr!("← Voltar", "← Back"),
        )),
    };

    let body: AnyElement = match form.tab {
        VaultTab::List => {
            if entries.is_empty() {
                div()
                    .py_3()
                    .text_center()
                    .text_size(px(12.))
                    .text_color(rgb(theme.mut_))
                    .child(tr!("Nenhuma credencial guardada.", "No saved credentials."))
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
                            (MemoryScope::Project, None) => tr!("Projeto", "Project").to_owned(),
                        };
                        let prov_lbl = if entry.allowed_providers.is_empty() {
                            tr!("nenhum provedor", "no providers").to_owned()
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

                        let open = form.expanded.as_deref() == Some(entry.id.as_str());
                        let toggle = entry.id.clone();
                        let head = div()
                            .id(SharedString::from(format!("vault-row-{}", entry.id)))
                            .flex()
                            .items_center()
                            .gap_2()
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let open = this.vault_form.expanded.as_ref() == Some(&toggle);
                                this.vault_form.expanded = (!open).then(|| toggle.clone());
                                this.vault_form.confirm_delete_id = None;
                                cx.notify();
                            }))
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .flex_1()
                                    .min_w_0()
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(px(12.5))
                                            .child(entry.name.clone()),
                                    )
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(px(11.))
                                            .text_color(rgb(theme.mut_))
                                            .child(format!("{scope_lbl} · {}", entry.destination)),
                                    ),
                            )
                            .child(div().flex_none().size(px(6.)).rounded_full().bg(rgb(color)))
                            .child(
                                div()
                                    .flex_none()
                                    .text_size(px(11.))
                                    .text_color(rgb(theme.mut_))
                                    .child(policy_label(entry.policy)),
                            );

                        div()
                            .flex()
                            .flex_col()
                            .gap(px(6.))
                            .p_2()
                            .rounded(px(crate::theme::radius::MD))
                            .when(open, |d| d.bg(rgb(theme.raise)))
                            .child(head)
                            .when(open, |d| {
                                d.child(
                                    div()
                                        .truncate()
                                        .font_family("Geist Mono")
                                        .text_size(px(10.5))
                                        .text_color(rgb(theme.mut_))
                                        .child(cmd_preview),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .gap_2()
                                        .text_size(px(11.))
                                        .text_color(rgb(theme.mut_))
                                        .child(div().min_w_0().truncate().child(prov_lbl))
                                        .child(
                                            panel::quiet(
                                                theme,
                                                SharedString::from(format!(
                                                    "vault-copy-{}",
                                                    entry.id
                                                )),
                                                tr!("Copiar id", "Copy id"),
                                                theme.mut_,
                                            )
                                            .on_click(
                                                cx.listener(move |_, _, _, cx| {
                                                    cx.write_to_clipboard(
                                                        ClipboardItem::new_string(id_copy.clone()),
                                                    );
                                                }),
                                            ),
                                        ),
                                )
                            })
                            .when(
                                entry.policy == VaultPolicy::Revoked && !entry.secret_deleted,
                                |el| {
                                    el.child(
                                        div()
                                            .text_size(px(10.5))
                                            .text_color(rgb(theme.warn))
                                            .child(tr!(
                                                "Segredo pendente de remoção no chaveiro",
                                                "Secret pending removal from keyring"
                                            )),
                                    )
                                },
                            )
                            .when(open && can_access, |el| {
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
                                                .rounded(px(crate::theme::radius::SM))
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
                                                .child(tr!("Confirmar", "Confirm")),
                                        )
                                        .child(
                                            div()
                                                .id(SharedString::from(format!(
                                                    "vault-del-no-{}",
                                                    entry.id
                                                )))
                                                .px(px(7.))
                                                .py(px(2.))
                                                .rounded(px(crate::theme::radius::SM))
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
                                                .child(tr!("Cancelar", "Cancel")),
                                        )
                                } else {
                                    div()
                                        .flex()
                                        .flex_wrap()
                                        .items_center()
                                        .gap(px(5.))
                                        .child(policy_btn(
                                            SharedString::from(format!("vault-auth-{}", entry.id)),
                                            tr!("Autorizar", "Authorize"),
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
                                            tr!("Pedir sempre", "Always ask"),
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
                                            tr!("Revogar", "Revoke"),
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
                                                .rounded(px(crate::theme::radius::SM))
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
                                                .child(tr!("Remover", "Remove"))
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
                    .max_h(px(280.))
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
                    .rounded(px(crate::theme::radius::SM))
                    .bg(rgb(if active { theme.raise } else { theme.pane }))
                    .text_size(px(11.))
                    .text_color(rgb(if active { theme.fg } else { theme.mut_ }))
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.vault_form.scope = scope;
                        cx.notify();
                    }))
                    .child(label)
            };
            let proj_lbl = active_project.map_or_else(
                || tr!("Projeto", "Project").to_owned(),
                |p| format!("{} (#{})", tr!("Projeto", "Project"), p.name),
            );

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
                        .bg(rgb(if selected { theme.raise } else { theme.pane }))
                        .text_size(px(11.))
                        .text_color(rgb(if selected { theme.fg } else { theme.mut_ }))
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
                    .rounded(px(crate::theme::radius::SM))
                    .bg(rgb(if active { theme.raise } else { theme.pane }))
                    .text_size(px(11.))
                    .text_color(rgb(if active { theme.fg } else { theme.mut_ }))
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
                .px_2()
                .max_h(px(460.))
                .overflow_y_scroll()
                .child(field_box(tr!("Nome", "Name"), &form.name, false, theme))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .child(
                            div()
                                .text_size(px(10.5))
                                .text_color(rgb(theme.mut_))
                                .child(tr!("Escopo:", "Scope:")),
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
                                .child(tr!("Provedores permitidos", "Allowed providers")),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_wrap()
                                .gap(px(4.))
                                .children(provider_chips),
                        ),
                )
                .child(field_box(
                    tr!("Destino", "Destination"),
                    &form.destination,
                    false,
                    theme,
                ))
                .child(field_box(
                    tr!(
                        "Comando aprovado (argv JSON ou espaços com {{campo}})",
                        "Approved command (JSON argv or space-separated with {{field}})"
                    ),
                    &form.command,
                    false,
                    theme,
                ))
                .child(field_box(
                    tr!("Nome do campo", "Field name"),
                    &form.field_name,
                    false,
                    theme,
                ))
                .child(field_box(
                    tr!("Valor secreto", "Secret value"),
                    &form.field_value,
                    true,
                    theme,
                ))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .child(
                            div()
                                .text_size(px(10.5))
                                .text_color(rgb(theme.mut_))
                                .child(tr!("Política:", "Policy:")),
                        )
                        .child(pol_btn(
                            "vault-pol-ask",
                            VaultPolicy::Ask,
                            tr!("Pede aprovação", "Asks approval"),
                        ))
                        .child(pol_btn(
                            "vault-pol-auth",
                            VaultPolicy::Authorized,
                            tr!("Autorizado", "Authorized"),
                        )),
                )
                .child(
                    button(
                        "vault-submit-new",
                        theme,
                        if can_create {
                            ButtonKind::Primary
                        } else {
                            ButtonKind::Secondary
                        },
                        tr!("Cadastrar no cofre", "Add to vault"),
                    )
                    .when(can_create, |b| {
                        b.on_click(cx.listener(|this, _, window, cx| {
                            this.submit_new_vault_entry(window, cx);
                        }))
                    }),
                )
                .into_any_element()
        }
        VaultTab::Audit => {
            if audit.is_empty() {
                div()
                    .py_3()
                    .text_size(px(12.))
                    .text_color(rgb(theme.mut_))
                    .child(tr!("Nenhum evento registrado.", "No events recorded."))
                    .into_any_element()
            } else {
                let rows: Vec<AnyElement> = audit
                    .iter()
                    .map(|row| {
                        let ts =
                            crate::clock::local(row.created_at, "%d/%m %H:%M").unwrap_or_default();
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

    // Aviso só quando o cofre não está utilizável.
    let ready = connected && ui_privileged && status.state == VaultBackendState::Available;

    div()
        .id("vault-popover")
        .flex()
        .flex_col()
        .min_h_0()
        .gap_2()
        .when(!ready, |el| {
            el.child(
                div()
                    .px_2()
                    .text_size(px(11.5))
                    .text_color(rgb(status_color))
                    .child(status_text),
            )
        })
        .when_some(shown_error, |el, err| {
            el.child(
                div()
                    .px_2()
                    .text_size(px(11.5))
                    .text_color(rgb(theme.bad))
                    .child(err.to_owned()),
            )
        })
        .child(body)
        .child(nav)
        .child(
            div()
                .id("vault-about")
                .px_2()
                .text_size(px(10.5))
                .text_color(rgb(theme.mut_))
                .child(tr!(
                    "Uso automático pelos agentes desligado por segurança.",
                    "Automatic use by agents disabled for security."
                ))
                .tooltip(|window, cx| {
                    Tooltip::new(tr!(
                        "A execução de credenciais do cofre fica desligada até o sistema impor isolamento. Os segredos ficam no Secret Service; remover um projeto apaga as credenciais dele.",
                        "Vault credential execution stays disabled until the system enforces isolation. Secrets are stored in Secret Service; removing a project deletes its credentials."
                    ))
                    .build(window, cx)
                }),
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
        .rounded(px(crate::theme::radius::SM))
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
        .rounded(px(crate::theme::radius::LG))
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
                                .child(format!("{} · {}", tr!("Cofre", "Vault"), req.entry_name)),
                        )
                        .child(
                            div()
                                .px(px(6.))
                                .py(px(1.))
                                .rounded(px(crate::theme::radius::SM))
                                .bg(rgb(theme.raise))
                                .text_size(px(10.5))
                                .text_color(rgb(theme.warn))
                                .child(tr!("Pede aprovação", "Asks approval")),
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
                .rounded(px(crate::theme::radius::MD))
                .bg(rgb(theme.raise))
                .border_1()
                .border_color(rgb(theme.line))
                .when(req.caller_unverified, |el| {
                    el.child(
                        div()
                            .px(px(6.))
                            .py(px(3.))
                            .rounded(px(crate::theme::radius::SM))
                            .bg(rgba((theme.warn << 8) | 0x1A))
                            .border_1()
                            .border_color(rgba((theme.warn << 8) | 0x55))
                            .text_size(px(10.5))
                            .text_color(rgb(theme.warn))
                            .child(tr!(
                                "Origem não verificada (socket local) — confira destino e comando antes de autorizar.",
                                "Unverified origin (local socket) — check destination and command before authorizing."
                            )),
                    )
                })
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(rgb(theme.fg))
                        .child(trf!("Finalidade: {}", "Purpose: {}", req.purpose)),
                )
                .child(
                    div()
                        .text_size(px(11.))
                        .text_color(rgb(theme.mut_))
                        .child(trf!(
                            "Provedor: {} · Destino: {}",
                            "Provider: {} · Destination: {}",
                            req.provider_id,
                            req.destination
                        )),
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
                        .rounded(px(crate::theme::radius::MD))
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
                        .child(tr!("Cancelar", "Cancel")),
                )
                .child(
                    div()
                        .id(SharedString::from(format!("vault-app-yes-{}", req.request_id)))
                        .px(px(12.))
                        .py(px(5.))
                        .rounded(px(crate::theme::radius::MD))
                        .bg(rgb(if authorized_ready {
                            theme.acc
                        } else {
                            theme.raise
                        }))
                        .text_size(px(11.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(if authorized_ready {
                            theme.pane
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
                        .child(tr!("Autorizar e executar", "Authorize and run")),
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
