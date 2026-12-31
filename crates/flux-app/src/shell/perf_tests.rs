//! Medição do custo de redesenho. Não valida comportamento, só imprime tempos:
//! `cargo test -p flux-app perf_ -- --ignored --nocapture`

use std::sync::Arc;
use std::time::{Duration, Instant};

use flux_protocol::{AgentState, FileContent, Project, Thread, Workspace};
use gpui::TestAppContext;
use serde_json::json;

use super::{Shell, right_panel::RightPanelMode};
use crate::prefs::with_test_path;
use crate::state::Chat;

/// Conversa com `turns` turnos: ações e uma resposta em Markdown em cada um.
fn chat(turns: u32) -> Chat {
    let mut chat = Chat::default();
    let answer = "## Resultado\n\nAjustei o arquivo e rodei os testes.\n\n\
        - primeiro item com `código`\n- segundo item com **ênfase**\n\n\
        ```rust\nfn main() {\n    println!(\"oi\");\n}\n```\n\n"
        .repeat(2);
    for n in 1..=turns {
        chat.apply("turn_started", n, &json!({"prompt": "ajuste o projeto"}));
        for tool in 0..4 {
            let data = json!({"toolCallId": format!("{n}-{tool}"), "title": "Read file"});
            chat.apply("tool_call", n, &data);
        }
        chat.apply("message", n, &json!({"text": answer}));
        chat.apply("turn_finished", n, &json!({}));
    }
    chat
}

fn measure(cx: &mut TestAppContext, turns: u32, files: bool) {
    let file = std::env::temp_dir().join(format!("flux-perf-{}.json", std::process::id()));
    let _ = std::fs::remove_file(&file);
    with_test_path(file.clone(), || {
        cx.update(gpui_kit::init);
        let (shell, cx) = cx.add_window_view(Shell::new);
        let store = shell.update(cx, |shell, _| shell.store.clone());
        store.update(cx, |s, cx| {
            s.connected = true;
            s.projects = vec![Project {
                id: "p".into(),
                name: "Projeto".into(),
                root_path: "/tmp/p".into(),
            }];
            s.workspaces = vec![Workspace {
                id: "ws".into(),
                project_id: "p".into(),
                name: "main".into(),
                path: "/tmp/p".into(),
                branch: None,
                is_worktree: false,
            }];
            s.threads = vec![Thread {
                id: "t".into(),
                workspace_id: "ws".into(),
                provider_id: "mock".into(),
                title: "Conversa".into(),
                state: AgentState::Idle,
                mode: "ask".into(),
            }];
            // Volume de quem usa o app há um tempo: a barra lateral também custa.
            for n in 0..40 {
                let mut thread = s.threads[0].clone();
                thread.id = format!("t{n}");
                thread.title = format!("Conversa antiga {n}");
                s.threads.push(thread);
            }
            s.chats.insert("t".into(), chat(turns));
            s.workspace = Some("ws".into());
            s.select_tab("t", cx);
        });
        cx.run_until_parked();
        if files {
            shell.update_in(cx, |shell, window, cx| {
                shell.set_right_panel_mode(RightPanelMode::Files, window, cx);
                shell.open_review(cx);
            });
            cx.run_until_parked();
            store.update(cx, |s, cx| {
                s.ws_files = Arc::new(
                    (0..5000)
                        .map(|n| {
                            format!("crates/modulo{}/src/pasta{}/arquivo{n}.rs", n % 20, n % 50)
                        })
                        .collect(),
                );
                s.ws_file_ws = Some("ws".into());
                s.ws_file = Some(Arc::new(FileContent {
                    path: "crates/modulo0/src/pasta0/arquivo0.rs".into(),
                    content: "    let valor = calcular(entrada, opcoes);\n".repeat(10_000),
                    truncated: false,
                    binary: false,
                    utf8_valid: true,
                    version: Some("v".into()),
                    readonly_reason: None,
                }));
                cx.notify();
            });
            cx.run_until_parked();
        }

        if files {
            // Fecha e reabre o painel, quadro a quadro, como na animação real.
            for (name, open) in [("fechando", false), ("abrindo", true)] {
                shell.update(cx, |shell, cx| {
                    if open {
                        shell.open_review(cx);
                    } else {
                        shell.close_review(cx);
                    }
                });
                let worst = (0..20)
                    .map(|_| {
                        let start = Instant::now();
                        cx.executor().advance_clock(Duration::from_micros(16_667));
                        cx.update(|window, _| window.refresh());
                        cx.run_until_parked();
                        start.elapsed().as_secs_f64() * 1000.
                    })
                    .fold(0., f64::max);
                println!("painel {name}: pior quadro={worst:.1} ms");
            }
        }

        let mut frames: Vec<f64> = (0..30)
            .map(|_| {
                let start = Instant::now();
                store.update(cx, |_, cx| cx.notify());
                cx.run_until_parked();
                start.elapsed().as_secs_f64() * 1000.
            })
            .collect();
        frames.sort_by(f64::total_cmp);
        println!(
            "turnos={turns:>4} arquivos={files}  quadro mediano={:.1} ms  pior={:.1} ms",
            frames[frames.len() / 2],
            frames[frames.len() - 1]
        );

        // Um segundo simulado, em quadros de 60 Hz, com um agente respondendo.
        store.update(cx, |s, cx| {
            s.threads[0].state = AgentState::Working;
            let chat = s.chats.get_mut("t").expect("conversa");
            chat.apply("turn_started", turns + 1, &json!({"prompt": "continue"}));
            cx.notify();
        });
        cx.run_until_parked();
        let before = shell.read_with(cx, |s, _| s.shell_render_count);
        for _ in 0..60 {
            cx.executor().advance_clock(Duration::from_micros(16_667));
            cx.run_until_parked();
        }
        let after = shell.read_with(cx, |s, _| s.shell_render_count);
        println!(
            "turnos={turns:>4}  redesenhos em 1 s trabalhando={}",
            after - before
        );
    });
    let _ = std::fs::remove_file(file);
}

#[gpui::test]
#[ignore = "medição"]
fn perf_short_chat(cx: &mut TestAppContext) {
    measure(cx, 5, false);
}

#[gpui::test]
#[ignore = "medição"]
fn perf_long_chat(cx: &mut TestAppContext) {
    measure(cx, 200, false);
}

#[gpui::test]
#[ignore = "medição"]
fn perf_files_panel(cx: &mut TestAppContext) {
    measure(cx, 5, true);
}
