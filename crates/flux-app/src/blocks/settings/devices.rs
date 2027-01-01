use flux_protocol::{tr, trf};
use gpui_kit::{prelude::*, *};
use serde_json::{Value, json};

use crate::{
    components::{ButtonKind, button},
    shell::Shell,
    state::{Store, devices::Pairing},
    theme::Theme,
};

pub(super) fn view(
    store: &Entity<Store>,
    theme: Theme,
    cx: &mut Context<Shell>,
) -> impl IntoElement {
    let state = store.read(cx);
    let devices = &state.devices;
    let action =
        |id: SharedString, label: SharedString, kind, method: &'static str, params: Value| {
            let store = store.clone();
            button(id, theme, kind, label)
                .when(devices.busy, |button| button.opacity(0.55))
                .on_click(move |_, _, cx| {
                    store.update(cx, |store, cx| {
                        store.device_call(method, params.clone());
                        cx.notify();
                    });
                })
        };
    let mut content = div()
        .flex()
        .flex_col()
        .gap_4()
        .child(div().text_size(px(20.)).font_weight(FontWeight::SEMIBOLD).child(tr!("Dispositivos", "Devices")))
        .child(div().text_color(rgb(theme.mut_)).child(tr!(
            "Use o Flux no iPhone pela mesma rede Wi-Fi. Pedidos de permissão do agente aparecem no desktop.",
            "Use Flux on iPhone over the same Wi-Fi network. Agent permission requests appear on the desktop."
        )));
    if !state.ui_privileged {
        return content.child(tr!(
            "Aguardando a conexão privada do desktop.",
            "Waiting for the private desktop connection."
        ));
    }
    if let Some(error) = &devices.error {
        content = content.child(div().text_color(rgb(theme.bad)).child(error.clone()));
    }
    let Some(status) = &devices.status else {
        return content.child(div().child(action(
            "mobile-refresh".into(),
            tr!("Atualizar", "Refresh").into(),
            ButtonKind::Secondary,
            "mobile.status",
            json!({}),
        )));
    };
    let mut controls = div().flex().items_center().gap_2();
    if status.enabled {
        controls = controls.child(action(
            "mobile-off".into(),
            tr!("Desativar Wi-Fi", "Turn off Wi-Fi").into(),
            ButtonKind::Secondary,
            "mobile.disable",
            json!({}),
        ));
    }
    if !status.listening {
        controls = controls.child(action(
            "mobile-on".into(),
            (if status.enabled {
                tr!("Tentar novamente", "Retry")
            } else {
                tr!("Ativar Wi-Fi", "Turn on Wi-Fi")
            })
            .into(),
            ButtonKind::Primary,
            "mobile.enable",
            json!({}),
        ));
    }
    content = content
        .child(
            div()
                .text_color(rgb(if status.listening {
                    theme.ok
                } else {
                    theme.mut_
                }))
                .child(if status.listening {
                    tr!("Ponte Wi-Fi ativa", "Wi-Fi bridge active")
                } else if status.enabled {
                    tr!("Porta Wi-Fi indisponível", "Wi-Fi port unavailable")
                } else {
                    tr!("Ponte Wi-Fi desativada", "Wi-Fi bridge off")
                }),
        )
        .child(controls);
    if status.listening {
        if let Some(port) = status.port {
            content = content.child(
                div()
                    .text_color(rgb(theme.mut_))
                    .child(trf!("Porta TCP {port}", "TCP port {port}")),
            );
        }
        match &status.pairing {
            Some(Pairing::Pending { id, code }) => {
                content = content.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(tr!(
                            "O código no iPhone deve ser igual a este.",
                            "The code on the iPhone must match this one."
                        ))
                        .child(
                            div()
                                .text_color(rgb(theme.warn))
                                .text_size(px(24.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(code.clone()),
                        )
                        .child(
                            div()
                                .flex()
                                .gap_2()
                                .child(action(
                                    "mobile-confirm".into(),
                                    tr!("Confirmar pareamento", "Confirm pairing").into(),
                                    ButtonKind::Primary,
                                    "mobile.confirm",
                                    json!({"id": id}),
                                ))
                                .child(action(
                                    "mobile-reject".into(),
                                    tr!("Recusar", "Reject").into(),
                                    ButtonKind::Secondary,
                                    "mobile.reject",
                                    json!({"id": id}),
                                )),
                        ),
                );
            }
            _ => {
                if let Some(qr) = &devices.qr {
                    content = content
                        .child(tr!("No Flux aberto pelo Expo Go, toque em Ler QR de pareamento. O QR dura até 2 minutos.", "In Flux on Expo Go, tap Scan pairing QR. This QR lasts up to 2 minutes."))
                        .child(img(ImageSource::Render(qr.clone())).size(px(265.)));
                }
                if status.addresses.is_empty() {
                    content = content.child(tr!(
                        "Conecte o PC à rede local para gerar o QR.",
                        "Connect the PC to the local network to generate a QR."
                    ));
                } else {
                    let multiple = status.addresses.len() > 1;
                    content = content.child(div().flex().flex_wrap().gap_2().children(
                        status.addresses.iter().map(|address| {
                            let label = match (&status.pairing, multiple) {
                                (Some(Pairing::Invite { .. }), _) => {
                                    tr!("Gerar novo QR", "Generate new QR")
                                }
                                _ => tr!("Gerar QR de pareamento", "Generate pairing QR"),
                            };
                            let label = if multiple {
                                format!("{label} · {address}")
                            } else {
                                label.to_owned()
                            };
                            action(
                                format!("mobile-invite-{address}").into(),
                                label.into(),
                                ButtonKind::Secondary,
                                "mobile.invite",
                                json!({"address": address}),
                            )
                        }),
                    ));
                }
                content = content.child(div().child(action(
                    "mobile-refresh".into(),
                    tr!("Atualizar", "Refresh").into(),
                    ButtonKind::Secondary,
                    "mobile.status",
                    json!({}),
                )));
            }
        }
    }
    content.child(
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(tr!("Dispositivos autorizados", "Authorized devices")),
            )
            .when(status.devices.is_empty(), |list| {
                list.child(
                    div()
                        .text_color(rgb(theme.mut_))
                        .child(tr!("Nenhum dispositivo pareado.", "No paired devices.")),
                )
            })
            .children(status.devices.iter().map(|device| {
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(device.label.clone())
                    .child(action(
                        format!("mobile-revoke-{}", device.id).into(),
                        tr!("Revogar", "Revoke").into(),
                        ButtonKind::Danger,
                        "mobile.revoke",
                        json!({"id": device.id}),
                    ))
            })),
    )
}
