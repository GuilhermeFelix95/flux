//! Card privado para pedidos de credenciais (`flux_request_credentials`).

use std::collections::HashMap;

use flux_protocol::{CredentialRequest, CredentialResponse, CredentialStatus};
use gpui_kit::component::{
    Sizable,
    input::{Input, InputState},
};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::{components::icon, motion, shell::Shell, theme::Theme};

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
    for (_, val) in map.iter_mut() {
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

/// Gate puro de disponibilidade do botão `Autorizar e executar`.
pub fn can_authorize_submission(
    status: CredentialStatus,
    ui_privileged: bool,
    has_auth_token: bool,
    required_filled: bool,
) -> bool {
    status == CredentialStatus::Pending && ui_privileged && has_auth_token && required_filled
}

/// Rótulo legível para o estado do pedido de credenciais.
pub fn status_label(status: CredentialStatus) -> &'static str {
    match status {
        CredentialStatus::Pending => "Aguardando",
        CredentialStatus::Running => "Executando",
        CredentialStatus::Completed => "Concluído",
        CredentialStatus::Failed => "Falha",
        CredentialStatus::Cancelled => "Cancelado",
        CredentialStatus::Expired => "Expirado",
    }
}

/// Formata o tempo restante até a expiração do pedido (10 minutos).
pub fn format_remaining(expires_at: i64, now_secs: i64) -> String {
    let left = (expires_at - now_secs).max(0);
    if left == 0 {
        return "Expirado".into();
    }
    let mins = left / 60;
    let secs = left % 60;
    if mins > 0 {
        format!("Expira em {mins}m {secs:02}s")
    } else {
        format!("Expira em {secs}s")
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
                        .child("Pedido de credenciais"),
                )
                .child(
                    div()
                        .px(px(6.))
                        .py(px(1.))
                        .rounded(px(5.))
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
                            .rounded(px(5.))
                            .bg(rgb(theme.raise))
                            .text_size(px(10.))
                            .text_color(rgb(theme.mut_))
                            .child("Delegado"),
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
        .rounded(px(8.))
        .bg(rgb(theme.raise))
        .border_1()
        .border_color(rgb(theme.line))
        .child(detail_row("Finalidade", &req.purpose, false, theme))
        .child(detail_row("Destino", &req.destination, true, theme))
        .child(detail_row("Comando", &cmd_preview, true, theme));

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
                    .child(
                        div()
                            .text_size(px(10.5))
                            .text_color(rgb(theme.mut_))
                            .child(if field.secret {
                                format!("{} · secreto", field.name)
                            } else {
                                format!("{} · visível", field.name)
                            }),
                    ),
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
                        .rounded(px(6.))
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
                        .child("Cancelar"),
                )
                .child(
                    div()
                        .text_size(px(10.5))
                        .text_color(rgb(theme.mut_))
                        .child("Arquivos temporários apagados ao finalizar"),
                ),
        )
        .child(
            div()
                .id(SharedString::from(format!(
                    "cred-submit-{}",
                    req.request_id
                )))
                .px(px(12.))
                .py(px(5.))
                .rounded(px(6.))
                .bg(rgb(if can_submit { theme.acc } else { theme.raise }))
                .text_size(px(11.5))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(if can_submit {
                    if theme.dark { 0x05070b } else { 0xffffff }
                } else {
                    theme.mut_
                }))
                .when(can_submit, |b| {
                    b.cursor_pointer()
                        .hover(|d| d.opacity(0.9))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.submit_credential(&tid_submit, &rid_submit, window, cx);
                        }))
                })
                .child(if running {
                    "Executando…"
                } else {
                    "Autorizar e executar"
                }),
        );

    div()
        .id(SharedString::from(format!("cred-card-{}", req.request_id)))
        .flex()
        .flex_col()
        .gap(px(10.))
        .mb(px(8.))
        .p(px(12.))
        .rounded(px(10.))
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
                "Credenciais executadas com sucesso",
            ),
            CredentialStatus::Failed => (
                "x",
                theme.bad,
                "Falha ao executar — solicite um novo pedido",
            ),
            CredentialStatus::Cancelled => ("x", theme.mut_, "Pedido de credenciais cancelado"),
            CredentialStatus::Expired => ("x", theme.bad, "Pedido de credenciais expirado"),
            _ => ("shield", theme.warn, "Aguardando"),
        };
        div()
            .flex()
            .flex_col()
            .gap(px(4.))
            .px(px(12.))
            .py(px(8.))
            .rounded(px(8.))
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
    Some(div().flex().flex_col().gap(px(6.)).mb(px(8.)).children(cards))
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

    #[core::prelude::v1::test]
    fn authorize_gate_requires_privilege_token_and_required_fields() {
        assert!(can_authorize_submission(
            CredentialStatus::Pending,
            true,
            true,
            true
        ));
        assert!(!can_authorize_submission(
            CredentialStatus::Pending,
            false,
            true,
            true
        ));
        assert!(!can_authorize_submission(
            CredentialStatus::Pending,
            true,
            false,
            true
        ));
        assert!(!can_authorize_submission(
            CredentialStatus::Pending,
            true,
            true,
            false
        ));
        assert!(!can_authorize_submission(
            CredentialStatus::Running,
            true,
            true,
            true
        ));
    }
}
