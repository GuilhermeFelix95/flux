#![cfg(unix)]
//! Atualização de um plugin ligado: espera o usuário, aplica e permite voltar.
use flux_client::Client;
use serde_json::json;
use std::{fs, path::Path, time::Duration};

fn write(dir: &Path, version: &str) {
    fs::create_dir_all(dir).unwrap();
    fs::write(
        dir.join("plugin.toml"),
        format!(
            "id = \"p\"\nname = \"P\"\nversion = \"{version}\"\ncommand = [\"cat\"]\n\
             [[contributes.commands]]\nid = \"p.x\"\ntitle = \"X\"\n"
        ),
    )
    .unwrap();
}

#[test]
fn update_of_enabled_plugin_waits_then_applies_and_rolls_back() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    // Um teste neste binário: o ambiente isolado vale para o processo inteiro.
    unsafe {
        std::env::set_var("HOME", root);
        std::env::set_var("XDG_CONFIG_HOME", root.join("config"));
        std::env::set_var("XDG_DATA_HOME", root.join("data"));
        std::env::set_var("XDG_STATE_HOME", root.join("state"));
        std::env::set_var("XDG_RUNTIME_DIR", root.join("runtime"));
    }
    // Aplicar e restaurar são só da interface.
    let (mut ui, privileged) = Client::connect_as_ui_with_binary(
        Path::new(env!("CARGO_BIN_EXE_flux-daemon")),
        Duration::from_secs(5),
    )
    .unwrap();
    assert!(privileged);
    let source = root.join("work/p");
    let install = |ui: &mut Client| {
        ui.call("plugin.install_local", json!({"path": source}))
            .unwrap()
    };
    let plugin = |ui: &mut Client| ui.call("plugin.list", json!({})).unwrap()[0].clone();
    let id = json!({"plugin_id": "p"});

    write(&source, "1.0.0");
    install(&mut ui);
    ui.call("plugin.enable", id.clone()).unwrap();

    write(&source, "2.0.0");
    let update = install(&mut ui);
    assert_eq!(update["pending"], true, "{update}");
    let waiting = plugin(&mut ui);
    assert_eq!(waiting["version"], "1.0.0");
    assert_eq!(waiting["pending_version"], "2.0.0");
    assert_ne!(waiting["state"], "disabled");

    ui.call("plugin.apply_update", id.clone()).unwrap();
    let current = plugin(&mut ui);
    assert_eq!(current["version"], "2.0.0");
    assert_eq!(current["previous_version"], "1.0.0");
    assert!(current["pending_version"].is_null());
    assert_ne!(current["state"], "disabled");

    ui.call("plugin.rollback", id.clone()).unwrap();
    let restored = plugin(&mut ui);
    assert_eq!(restored["version"], "1.0.0");
    assert_eq!(restored["previous_version"], "2.0.0");
    let _ = ui.call("daemon.shutdown", json!({}));
}
