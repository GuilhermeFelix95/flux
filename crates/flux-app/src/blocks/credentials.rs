//! Card privado para pedidos de credenciais (`flux_request_credentials`).

use std::collections::HashMap;

use flux_protocol::{CredentialRequest, CredentialResponse, CredentialStatus, tr, trf};
use gpui_kit::component::{
    Sizable,
    input::{Input, InputState},
};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::{
    components::{ButtonKind, button, icon},
    motion,
    shell::Shell,
    theme::Theme,
};

/// Sobrescreve os bytes em memória com zeros antes de esvaziar a `String`.
pub fn zeroize_string(s: &mut String) {
    // SAFETY: escrever bytes 0x00 produz UTF-8 válido.
    let bytes = unsafe { s.as_bytes_mut() };
    for b in bytes {
        unsafe { std::ptr::write_volatile(b, 0) };
    }
    std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
    s.clear();
}

/// Sobrescreve e limpa todos os valores de um mapa de credenciais.
pub fn zeroize_map(map: &mut HashMap<String, String>) {
    for val in map.values_mut() {
        zeroize_string(val);
    }
    map.clear();
}

/// Formata `argv` de forma inequívoca (quoting/escaping de espaços, aspas e caracteres de controle)
/// para evitar spoofing visual do comando exibido ao usuário.
pub fn format_command_preview(argv: &[String]) -> String {
    argv.iter()
        .map(|arg| {
            let safe = !arg.is_empty()
                && arg.chars().all(|c| {
                    c.is_ascii_alphanumeric()
                        || matches!(c, '-' | '_' | '.' | '/' | ':' | '=' | '@' | '{' | '}' | '+')
                });
            if safe {
                return arg.clone();
            }
            let mut quoted = String::with_capacity(arg.len() + 2);
            quoted.push('\'');
            for c in arg.chars() {
                match c {
                    '\'' => quoted.push_str("'\\''"),
                    '\n' => quoted.push_str("\\n"),
                    '\r' => quoted.push_str("\\r"),
                    '\t' => quoted.push_str("\\t"),
                    c if c.is_control() => quoted.push_str(&format!("\\x{:02x}", c as u32)),
                    other => quoted.push(other),
                }
            }
            quoted.push('\'');
            quoted
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Rascunho efêmero do card de credenciais no `Shell`.
/// Os valores nunca são salvos em `ui.json`, histórico ou logs.
pub struct CredentialDraft {
    pub inputs: HashMap<String, Entity<InputState>>,
}

impl CredentialDraft {
    pub fn collect_values(&self, cx: &App) -> HashMap<String, String> {
        self.inputs
            .iter()
            .map(|(name, input)| (name.clone(), input.read(cx).value().to_string()))
            .collect()
    }

    pub fn clear_inputs(&self, window: &mut Window, cx: &mut App) {
        for input in self.inputs.values() {
            input.update(cx, |state, cx| {
                state.set_value("", window, cx);
            });
        }
    }

    pub fn can_submit(&self, req: &CredentialRequest, authorized_ready: bool, cx: &App) -> bool {
        if req.status != CredentialStatus::Pending || !authorized_ready {
            return false;
        }
        req.fields.iter().all(|field| {
            if !field.required {
                return true;
            }
            self.inputs
                .get(&field.name)
                .is_some_and(|input| !input.read(cx).value().is_empty())
        })
    }
}

/// Rótulo legível para o estado do pedido de credenciais.
pub fn status_label(status: CredentialStatus) -> &'static str {
    match status {
        CredentialStatus::Pending => tr!("Aguardando", "Waiting"),
        CredentialStatus::Running => tr!("Executando", "Running"),
        CredentialStatus::Completed => tr!("Concluído", "Completed"),
        CredentialStatus::Failed => tr!("Falha", "Failed"),
        CredentialStatus::Cancelled => tr!("Cancelado", "Cancelled"),
        CredentialStatus::Expired => tr!("Expirado", "Expired"),
    }
}

/// Formata o tempo restante até a expiração do pedido (10 minutos).
pub fn format_remaining(expires_at: i64, now_secs: i64) -> String {
    let left = (expires_at - now_secs).max(0);
    if left == 0 {
        return tr!("Expirado", "Expired").into();
    }
    let mins = left / 60;
    let secs = left % 60;
    if mins > 0 {
        trf!(
            "Expira em {mins}m {secs:02}s",
            "Expires in {mins}m {secs:02}s"
        )
    } else {
        trf!("Expira em {secs}s", "Expires in {secs}s")
    }
}

/// Card privado de credenciais ancorado acima do composer.
pub fn credential_card(
    req: &CredentialRequest,
    draft: &CredentialDraft,
    authorized_ready: bool,
    now_secs: i64,
    theme: Theme,
    cx: &mut Context<Shell>,
) -> AnimationElement<Stateful<Div>> {
    let running = req.status == CredentialStatus::Running;
    let can_submit = draft.can_submit(req, authorized_ready, cx);
    let badge_color = match req.status {
        CredentialStatus::Pending => theme.warn,
        CredentialStatus::Running => theme.acc,
        CredentialStatus::Completed => theme.ok,
        CredentialStatus::Failed | CredentialStatus::Expired => theme.bad,
        CredentialStatus::Cancelled => theme.mut_,
    };
    let cmd_preview = format_command_preview(&req.command);

    let header = div()
        .flex()
        .items_center()
        .justify_between()
        .gap_2()
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(7.))
                .child(icon("shield", 14., badge_color))
                .child(
                    div()
                        .text_size(px(12.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(theme.fg))
                        .child(tr!("Pedido de credenciais", "Credential request")),
                )
                .child(
                    div()
                        .px(px(6.))
                        .py(px(1.))
                        .rounded(px(crate::theme::radius::SM))
                        .bg(rgb(theme.raise))
                        .text_size(px(10.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(badge_color))
                        .child(status_label(req.status)),
                )
                .when(req.requested_by_task_id.is_some(), |row| {
                    row.child(
                        div()
                            .px(px(6.))
                            .py(px(1.))
                            .rounded(px(crate::theme::radius::SM))
                            .bg(rgb(theme.raise))
                            .text_size(px(10.))
                            .text_color(rgb(theme.mut_))
                            .child(tr!("Delegado", "Delegated")),
                    )
                }),
        )
        .when(req.status == CredentialStatus::Pending, |h| {
            h.child(
                div()
                    .text_size(px(11.))
                    .text_color(rgb(theme.mut_))
                    .child(format_remaining(req.expires_at, now_secs)),
            )
        });

    let details = div()
        .flex()
        .flex_col()
        .gap(px(6.))
        .p(px(10.))
        .rounded(px(crate::theme::radius::MD))
        .bg(rgb(theme.raise))
        .border_1()
        .border_color(rgb(theme.line))
        .child(detail_row(
            tr!("Finalidade", "Purpose"),
            &req.purpose,
            false,
            theme,
        ))
        .child(detail_row(
            tr!("Destino", "Destination"),
            &req.destination,
            true,
            theme,
        ))
        .child(detail_row(
            tr!("Comando", "Command"),
            &cmd_preview,
            true,
            theme,
        ));

    let field_rows = req.fields.iter().map(|field| {
        let display_label = if field.label.trim().is_empty() {
            field.name.clone()
        } else {
            field.label.clone()
        };
        let input_el = draft.inputs.get(&field.name).map(|input| {
            let widget = Input::new(input)
                .id(SharedString::from(format!(
                    "cred-input-{}-{}",
                    req.request_id, field.name
                )))
                .appearance(true)
                .small()
                .disabled(running);
            if field.secret {
                widget.mask_toggle()
            } else {
                widget
            }
        });
        div()
            .flex()
            .flex_col()
            .gap(px(4.))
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
                            .gap(px(4.))
                            .text_size(px(11.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(theme.fg))
                            .child(display_label)
                            .when(field.required, |d| {
                                d.child(div().text_color(rgb(theme.bad)).child("*"))
                            }),
                    )
                    .child(div().text_size(px(10.5)).text_color(rgb(theme.mut_)).child(
                        if field.secret {
                            trf!("{} · secreto", "{} · secret", field.name)
                        } else {
                            trf!("{} · visível", "{} · visible", field.name)
                        },
                    )),
            )
            .when_some(input_el, |d, el| {
                d.child(
                    div()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(el),
                )
            })
    });

    let tid_cancel = req.thread_id.clone();
    let rid_cancel = req.request_id.clone();
    let tid_submit = req.thread_id.clone();
    let rid_submit = req.request_id.clone();

    let footer = div()
        .flex()
        .items_center()
        .justify_between()
        .gap_2()
        .pt(px(4.))
        .border_t_1()
        .border_color(rgb(theme.line))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(
                    div()
                        .id(SharedString::from(format!(
                            "cred-cancel-{}",
                            req.request_id
                        )))
                        .px(px(10.))
                        .py(px(5.))
                        .rounded(px(crate::theme::radius::MD))
                        .border_1()
                        .border_color(rgb(theme.line))
                        .bg(rgb(theme.pane))
                        .text_size(px(11.5))
                        .text_color(rgb(theme.fg))
                        .cursor_pointer()
                        .hover(|d| d.bg(rgb(theme.hover)))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.cancel_credential(&tid_cancel, &rid_cancel, window, cx);
                        }))
                        .child(tr!("Cancelar", "Cancel")),
                )
                .child(
                    div()
                        .text_size(px(10.5))
                        .text_color(rgb(theme.mut_))
                        .child(tr!(
                            "Arquivos temporários apagados ao finalizar",
                            "Temporary files deleted on completion"
                        )),
                ),
        )
        .child(
            button(
                SharedString::from(format!("cred-submit-{}", req.request_id)),
                theme,
                if can_submit {
                    ButtonKind::Primary
                } else {
                    ButtonKind::Secondary
                },
                if running {
                    tr!("Executando…", "Running…")
                } else {
                    tr!("Autorizar e executar", "Authorize and run")
                },
            )
            .when(can_submit, |b| {
                b.on_click(cx.listener(move |this, _, window, cx| {
                    this.submit_credential(&tid_submit, &rid_submit, window, cx);
                }))
            }),
        );

    div()
        .id(SharedString::from(format!("cred-card-{}", req.request_id)))
        .flex()
        .flex_col()
        .gap(px(10.))
        .mb(px(8.))
        .p(px(12.))
        .rounded(px(crate::theme::radius::LG))
        .bg(rgb(theme.pane))
        .border_1()
        .border_color(rgb(badge_color))
        .shadow_md()
        .child(header)
        .child(details)
        .child(div().flex().flex_col().gap(px(8.)).children(field_rows))
        .child(footer)
        .with_animation(
            SharedString::from(format!("cred-card-anim-{}", req.request_id)),
            motion::anim(motion::OVERLAY_MS),
            |el, delta| el.mt(px(12.0 * (1.0 - delta))).opacity(delta),
        )
}

fn detail_row(label: &str, value: &str, mono: bool, theme: Theme) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(1.))
        .child(
            div()
                .text_size(px(10.5))
                .text_color(rgb(theme.mut_))
                .child(label.to_owned()),
        )
        .child(
            div()
                .text_size(px(if mono { 11.5 } else { 12. }))
                .when(mono, |d| d.font_family("Geist Mono"))
                .text_color(rgb(theme.fg))
                .child(value.to_owned()),
        )
}

/// Resumo compacto exibido após conclusão, falha, cancelamento ou expiração.
/// Mostra apenas o estado final — nunca valores nem saída do comando.
pub fn resolved_credentials_summary(
    records: &[(String, String, CredentialResponse)],
    theme: Theme,
) -> Option<Div> {
    if records.is_empty() {
        return None;
    }
    let cards = records.iter().map(|(purpose, destination, resp)| {
        let (icon_name, color, message) = match resp.status {
            CredentialStatus::Completed => (
                "check",
                theme.ok,
                tr!(
                    "Credenciais executadas com sucesso",
                    "Credentials executed successfully"
                ),
            ),
            CredentialStatus::Failed => (
                "x",
                theme.bad,
                tr!(
                    "Falha ao executar — solicite um novo pedido",
                    "Failed to run — request a new one"
                ),
            ),
            CredentialStatus::Cancelled => (
                "x",
                theme.mut_,
                tr!(
                    "Pedido de credenciais cancelado",
                    "Credential request cancelled"
                ),
            ),
            CredentialStatus::Expired => (
                "x",
                theme.bad,
                tr!(
                    "Pedido de credenciais expirado",
                    "Credential request expired"
                ),
            ),
            _ => ("shield", theme.warn, tr!("Aguardando", "Waiting")),
        };
        div()
            .flex()
            .flex_col()
            .gap(px(4.))
            .px(px(12.))
            .py(px(8.))
            .rounded(px(crate::theme::radius::MD))
            .bg(rgb(theme.pane))
            .border_1()
            .border_color(rgb(theme.line))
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
                            .gap(px(6.))
                            .text_size(px(12.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(color))
                            .child(icon(icon_name, 12., color))
                            .child(message),
                    )
                    .child(
                        div()
                            .text_size(px(10.5))
                            .text_color(rgb(theme.mut_))
                            .child(status_label(resp.status)),
                    ),
            )
            .child(
                div()
                    .text_size(px(11.5))
                    .text_color(rgb(theme.mut_))
                    .child(format!("{purpose} · {destination}")),
            )
    });
    Some(
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .mb(px(8.))
            .children(cards),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[core::prelude::v1::test]
    fn format_remaining_handles_minutes_seconds_and_expiry() {
        assert_eq!(format_remaining(700, 100), "Expira em 10m 00s");
        assert_eq!(format_remaining(145, 100), "Expira em 45s");
        assert_eq!(format_remaining(100, 100), "Expirado");
        assert_eq!(format_remaining(90, 100), "Expirado");
    }

    #[core::prelude::v1::test]
    fn status_labels_cover_all_states() {
        assert_eq!(status_label(CredentialStatus::Pending), "Aguardando");
        assert_eq!(status_label(CredentialStatus::Running), "Executando");
        assert_eq!(status_label(CredentialStatus::Completed), "Concluído");
        assert_eq!(status_label(CredentialStatus::Failed), "Falha");
        assert_eq!(status_label(CredentialStatus::Cancelled), "Cancelado");
        assert_eq!(status_label(CredentialStatus::Expired), "Expirado");
    }

    #[core::prelude::v1::test]
    fn format_command_preview_quotes_spoofing_args() {
        let argv = vec![
            "curl".into(),
            "-H".into(),
            "Authorization: Bearer {{token}}\nrm -rf /".into(),
            "https://api.example.com/v1".into(),
        ];
        let preview = format_command_preview(&argv);
        assert_eq!(
            preview,
            "curl -H 'Authorization: Bearer {{token}}\\nrm -rf /' https://api.example.com/v1"
        );
        assert!(!preview.contains('\n'));
    }
}
