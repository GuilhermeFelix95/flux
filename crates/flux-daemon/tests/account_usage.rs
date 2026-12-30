use std::{
    fs,
    os::unix::{fs::PermissionsExt, net::UnixStream},
    path::{Path, PathBuf},
    process::{Child, Command},
    thread,
    time::Duration,
};

use flux_protocol::{read_frame, write_frame};
use serde_json::{Value, json};

struct Daemon(Child);

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

struct Client {
    stream: UnixStream,
    id: u64,
}

impl Client {
    fn call_raw(&mut self, method: &str, params: Value) -> Value {
        self.id += 1;
        let request = json!({"jsonrpc": "2.0", "id": self.id, "method": method, "params": params});
        write_frame(&mut self.stream, request.to_string().as_bytes()).unwrap();
        loop {
            let message: Value =
                serde_json::from_slice(&read_frame(&mut self.stream).unwrap()).unwrap();
            if message["id"] == self.id {
                return message;
            }
        }
    }

    fn call(&mut self, method: &str, params: Value) -> Value {
        let message = self.call_raw(method, params);
        assert!(message.get("error").is_none(), "{method}: {message}");
        message["result"].clone()
    }
}

fn spawn_daemon(
    base: &Path,
    bin_dir: &Path,
    extra_env: &[(&str, &Path)],
) -> (Daemon, Client, PathBuf) {
    let home = base.join("home");
    let config = base.join("config");
    let data = base.join("data");
    let state = base.join("state");
    let runtime = base.join("run");
    for d in [&home, &config, &data, &state, &runtime] {
        fs::create_dir_all(d).unwrap();
    }
    let path_env = format!(
        "{}:{}",
        bin_dir.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let bin = env!("CARGO_BIN_EXE_flux-daemon");
    let mut cmd = Command::new(bin);
    cmd.env("HOME", &home)
        .env("XDG_CONFIG_HOME", &config)
        .env("XDG_DATA_HOME", &data)
        .env("XDG_STATE_HOME", &state)
        .env("XDG_RUNTIME_DIR", &runtime)
        .env("PATH", path_env)
        .env_remove("CODEX_HOME")
        .env_remove("CLAUDE_CONFIG_DIR");
    for (k, v) in extra_env {
        cmd.env(k, v);
    }
    let child = cmd.spawn().unwrap();
    let sock = runtime.join("flux/daemon.sock");
    let mut stream = None;
    for _ in 0..80 {
        if let Ok(s) = UnixStream::connect(&sock) {
            stream = Some(s);
            break;
        }
        thread::sleep(Duration::from_millis(50));
    }
    let mut client = Client {
        stream: stream.expect("daemon socket did not come up"),
        id: 0,
    };
    client.call("daemon.hello", json!({"protocol_version": "1.0"}));
    (Daemon(child), client, state.join("flux"))
}

fn write_exec(path: &Path, script: &str) {
    fs::write(path, script).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn antigravity_legacy_account_isolates_home_and_regenerates_shim() {
    let dir = tempfile::tempdir().unwrap();
    let bin_dir = dir.path().join("bin");
    fs::create_dir_all(&bin_dir).unwrap();
    let default_home = dir.path().join("home");
    let acc_dir = dir.path().join("state/flux/accounts/antigravity-extra");
    let legacy_bin = acc_dir.join(".flux-bin");
    fs::create_dir_all(&legacy_bin).unwrap();
    // Seed outdated legacy shim without FLUX_REAL_HOME handling.
    let shim_path = legacy_bin.join("xdg-open");
    write_exec(&shim_path, "#!/bin/sh\nexec /usr/bin/xdg-open \"$@\"\n");
    let log_file = dir.path().join("agy-calls.log");

    let agy_script = format!(
        r#"#!/bin/sh
echo "args=$* HOME=$HOME FLUX_REAL_HOME=$FLUX_REAL_HOME XDG_CONFIG_HOME=$XDG_CONFIG_HOME" >> "{log}"
if [ "$1" = "usage" ] && [ "$2" = "--json" ]; then
  if [ "$HOME" = "{default_home}" ]; then
    printf '{{"status":"SUCCESS","response":"Gemini Models\\tWeekly Limit Remaining\\t90%%\\t2099-01-01T00:00:00Z\\n"}}\n'
    exit 0
  elif [ "$HOME" = "{acc_dir}" ]; then
    printf '{{"status":"SUCCESS","response":"Gemini Models\\tWeekly Limit Remaining\\t35%%\\t2099-01-01T00:00:00Z\\n"}}\n'
    exit 0
  else
    echo "Error: Please sign in to view account usage." >&2
    exit 1
  fi
fi
exit 0
"#,
        log = log_file.display(),
        default_home = default_home.display(),
        acc_dir = acc_dir.display(),
    );
    write_exec(&bin_dir.join("agy"), &agy_script);

    // Pre-seed legacy accounts.json without HOME or FLUX_REAL_HOME.
    let state_dir = dir.path().join("state/flux");
    fs::create_dir_all(&state_dir).unwrap();
    let accounts = json!([{
        "id": "antigravity-extra",
        "base": "antigravity",
        "label": "Antigravity (Extra)",
        "command": ["agy", "acp"],
        "env": {
            "XDG_CONFIG_HOME": acc_dir.to_string_lossy(),
            "XDG_DATA_HOME": acc_dir.to_string_lossy()
        }
    }]);
    fs::write(
        state_dir.join("accounts.json"),
        serde_json::to_string_pretty(&accounts).unwrap(),
    )
    .unwrap();

    let (_daemon, mut client, _) = spawn_daemon(dir.path(), &bin_dir, &[]);
    let providers = client.call("acp.providers", json!({}));
    let extra_provider = providers
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == "antigravity-extra")
        .expect("antigravity-extra should be listed");

    // Security: Provider.env must never be serialized over RPC.
    assert!(
        extra_provider.get("env").is_none(),
        "acp.providers must NOT expose env map over RPC: {extra_provider}"
    );

    // Legacy shim must have been regenerated with FLUX_REAL_HOME handling.
    let updated_shim = fs::read_to_string(&shim_path).unwrap();
    assert!(
        updated_shim.contains("FLUX_REAL_HOME"),
        "legacy xdg-open shim must be migrated to restore FLUX_REAL_HOME: {updated_shim}"
    );

    let usage = client.call("acp.usage", json!({"force": true}));
    let agy_log = fs::read_to_string(&log_file).unwrap_or_default();
    eprintln!("agy calls:\n{agy_log}");

    assert!(
        agy_log.contains(&format!(
            "args=usage --json HOME={} FLUX_REAL_HOME={}",
            acc_dir.display(),
            default_home.display()
        )),
        "agy usage for extra account must run with isolated HOME and FLUX_REAL_HOME:\n{agy_log}"
    );

    let default_u = usage
        .as_array()
        .unwrap()
        .iter()
        .find(|u| u["provider_id"] == "antigravity")
        .expect("default antigravity usage");
    let extra_u = usage
        .as_array()
        .unwrap()
        .iter()
        .find(|u| u["provider_id"] == "antigravity-extra")
        .expect("extra antigravity usage");
    assert!(
        default_u["windows"][0]["detail"]
            .as_str()
            .unwrap_or("")
            .starts_with("90% restante")
    );
    assert!(
        extra_u["windows"][0]["detail"]
            .as_str()
            .unwrap_or("")
            .starts_with("35% restante")
    );
}

#[test]
fn antigravity_account_add_login_command_isolates_home_and_sets_real_home() {
    let dir = tempfile::tempdir().unwrap();
    let bin_dir = dir.path().join("bin");
    fs::create_dir_all(&bin_dir).unwrap();
    write_exec(&bin_dir.join("agy"), "#!/bin/sh\nexit 0\n");

    let (_daemon, mut client, state_dir) = spawn_daemon(dir.path(), &bin_dir, &[]);
    let added = client.call(
        "acp.account_add",
        json!({"base": "antigravity", "name": "Trabalho"}),
    );
    let expected_dir = state_dir.join("accounts/antigravity-trabalho");
    let default_home = dir.path().join("home");
    let login_cmd: Vec<String> = added["login_command"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_owned())
        .collect();
    assert!(login_cmd.contains(&format!("HOME={}", expected_dir.display())));
    assert!(login_cmd.contains(&format!("XDG_CONFIG_HOME={}", expected_dir.display())));
    assert!(login_cmd.contains(&format!("XDG_DATA_HOME={}", expected_dir.display())));
    assert!(login_cmd.contains(&format!("FLUX_REAL_HOME={}", default_home.display())));
}

#[test]
fn codex_additional_account_without_codex_home_does_not_fallback_to_default() {
    let dir = tempfile::tempdir().unwrap();
    let bin_dir = dir.path().join("bin");
    fs::create_dir_all(&bin_dir).unwrap();
    write_exec(&bin_dir.join("codex-acp"), "#!/bin/sh\nexit 0\n");

    let default_sessions = dir.path().join("home/.codex/sessions/2026/12/27");
    fs::create_dir_all(&default_sessions).unwrap();
    let line = json!({
        "payload": {
            "rate_limits": {
                "plan_type": "plus",
                "primary": {"used_percent": 42.0, "window_minutes": 300}
            }
        }
    });
    fs::write(default_sessions.join("rollout.jsonl"), format!("{line}\n")).unwrap();

    let state_dir = dir.path().join("state/flux");
    fs::create_dir_all(&state_dir).unwrap();
    let accounts = json!([{
        "id": "codex-extra",
        "base": "codex",
        "label": "Codex (Extra)",
        "command": ["codex-acp"],
        "env": {}
    }]);
    fs::write(
        state_dir.join("accounts.json"),
        serde_json::to_string_pretty(&accounts).unwrap(),
    )
    .unwrap();

    let (_daemon, mut client, _) = spawn_daemon(dir.path(), &bin_dir, &[]);
    let usage = client.call("acp.usage", json!({"force": true}));
    let default_u = usage
        .as_array()
        .unwrap()
        .iter()
        .find(|u| u["provider_id"] == "codex")
        .expect("default codex usage");
    let extra_u = usage
        .as_array()
        .unwrap()
        .iter()
        .find(|u| u["provider_id"] == "codex-extra")
        .expect("extra codex usage");
    assert!(
        default_u["windows"][0]["detail"]
            .as_str()
            .unwrap_or("")
            .starts_with("58% restante")
    );
    assert!(extra_u["windows"].as_array().unwrap().is_empty());
}

#[test]
fn codex_custom_account_pointing_to_daemon_default_dir_is_blocked() {
    let dir = tempfile::tempdir().unwrap();
    let bin_dir = dir.path().join("bin");
    fs::create_dir_all(&bin_dir).unwrap();
    write_exec(&bin_dir.join("codex-acp"), "#!/bin/sh\nexit 0\n");

    let custom_default = dir.path().join("custom-codex-default");
    let sessions = custom_default.join("sessions/2026/12/27");
    fs::create_dir_all(&sessions).unwrap();
    let line = json!({
        "payload": {
            "rate_limits": {
                "plan_type": "plus",
                "primary": {"used_percent": 30.0, "window_minutes": 300}
            }
        }
    });
    fs::write(sessions.join("rollout.jsonl"), format!("{line}\n")).unwrap();

    // Point extra account at the daemon's CODEX_HOME via non-canonical path.
    let non_canon = custom_default.join("../custom-codex-default");
    let state_dir = dir.path().join("state/flux");
    fs::create_dir_all(&state_dir).unwrap();
    let accounts = json!([{
        "id": "codex-leak",
        "base": "codex",
        "label": "Codex (Leak)",
        "command": ["codex-acp"],
        "env": {
            "CODEX_HOME": non_canon.to_string_lossy()
        }
    }]);
    fs::write(
        state_dir.join("accounts.json"),
        serde_json::to_string_pretty(&accounts).unwrap(),
    )
    .unwrap();

    let (_daemon, mut client, _) =
        spawn_daemon(dir.path(), &bin_dir, &[("CODEX_HOME", &custom_default)]);
    let usage = client.call("acp.usage", json!({"force": true}));
    let default_u = usage
        .as_array()
        .unwrap()
        .iter()
        .find(|u| u["provider_id"] == "codex")
        .expect("default codex usage");
    let leak_u = usage
        .as_array()
        .unwrap()
        .iter()
        .find(|u| u["provider_id"] == "codex-leak")
        .expect("leak codex usage");

    assert!(
        default_u["windows"][0]["detail"]
            .as_str()
            .unwrap_or("")
            .starts_with("70% restante"),
        "default codex should respect daemon CODEX_HOME: {default_u}"
    );
    assert!(
        leak_u["windows"].as_array().unwrap().is_empty(),
        "extra codex pointing to daemon default CODEX_HOME must be blocked: {leak_u}"
    );

    let term_err = client.call_raw(
        "terminal.create",
        json!({"command": ["echo", "hi"], "provider_id": "codex-leak"}),
    );
    assert!(
        term_err.get("error").is_some(),
        "terminal.create must reject unisolated provider_id: {term_err}"
    );
}

#[test]
fn codex_two_profiles_with_equal_quotas_are_both_preserved() {
    let dir = tempfile::tempdir().unwrap();
    let bin_dir = dir.path().join("bin");
    fs::create_dir_all(&bin_dir).unwrap();
    write_exec(&bin_dir.join("codex-acp"), "#!/bin/sh\nexit 0\n");

    let line = json!({
        "payload": {
            "rate_limits": {
                "plan_type": "plus",
                "primary": {"used_percent": 25.0, "window_minutes": 300}
            }
        }
    });
    let default_sessions = dir.path().join("home/.codex/sessions/2026/12/27");
    let work_dir = dir.path().join("state/flux/accounts/codex-work");
    let work_sessions = work_dir.join("sessions/2026/12/27");
    fs::create_dir_all(&default_sessions).unwrap();
    fs::create_dir_all(&work_sessions).unwrap();
    fs::write(default_sessions.join("rollout.jsonl"), format!("{line}\n")).unwrap();
    fs::write(work_sessions.join("rollout.jsonl"), format!("{line}\n")).unwrap();

    let state_dir = dir.path().join("state/flux");
    let accounts = json!([{
        "id": "codex-work",
        "base": "codex",
        "label": "Codex (Work)",
        "command": ["codex-acp"],
        "env": {
            "CODEX_HOME": work_dir.to_string_lossy()
        }
    }]);
    fs::write(
        state_dir.join("accounts.json"),
        serde_json::to_string_pretty(&accounts).unwrap(),
    )
    .unwrap();

    let (_daemon, mut client, _) = spawn_daemon(dir.path(), &bin_dir, &[]);
    let usage = client.call("acp.usage", json!({"force": true}));
    let default_u = usage
        .as_array()
        .unwrap()
        .iter()
        .find(|u| u["provider_id"] == "codex")
        .expect("default codex usage");
    let work_u = usage
        .as_array()
        .unwrap()
        .iter()
        .find(|u| u["provider_id"] == "codex-work")
        .expect("work codex usage");
    assert!(
        default_u["windows"][0]["detail"]
            .as_str()
            .unwrap_or("")
            .starts_with("75% restante")
    );
    assert!(
        work_u["windows"][0]["detail"]
            .as_str()
            .unwrap_or("")
            .starts_with("75% restante")
    );
}

#[test]
fn usage_cache_invalidates_on_credential_change_without_force() {
    let dir = tempfile::tempdir().unwrap();
    let bin_dir = dir.path().join("bin");
    fs::create_dir_all(&bin_dir).unwrap();
    write_exec(&bin_dir.join("codex-acp"), "#!/bin/sh\nexit 0\n");

    let sessions = dir.path().join("home/.codex/sessions/2026/12/27");
    fs::create_dir_all(&sessions).unwrap();
    let rollout = sessions.join("rollout.jsonl");
    let line1 = json!({
        "payload": {
            "rate_limits": {
                "plan_type": "plus",
                "primary": {"used_percent": 10.0, "window_minutes": 300}
            }
        }
    });
    fs::write(&rollout, format!("{line1}\n")).unwrap();

    let (_daemon, mut client, _) = spawn_daemon(dir.path(), &bin_dir, &[]);
    let u1 = client.call("acp.usage", json!({"force": false}));
    let codex1 = u1
        .as_array()
        .unwrap()
        .iter()
        .find(|u| u["provider_id"] == "codex")
        .unwrap();
    assert!(
        codex1["windows"][0]["detail"]
            .as_str()
            .unwrap_or("")
            .starts_with("90% restante")
    );

    // Simulate login / credential update by creating auth.json (metadata changes).
    let line2 = json!({
        "payload": {
            "rate_limits": {
                "plan_type": "plus",
                "primary": {"used_percent": 60.0, "window_minutes": 300}
            }
        }
    });
    fs::write(&rollout, format!("{line2}\n")).unwrap();
    fs::write(dir.path().join("home/.codex/auth.json"), "{}").unwrap();

    let u2 = client.call("acp.usage", json!({"force": false}));
    let codex2 = u2
        .as_array()
        .unwrap()
        .iter()
        .find(|u| u["provider_id"] == "codex")
        .unwrap();
    assert!(
        codex2["windows"][0]["detail"]
            .as_str()
            .unwrap_or("")
            .starts_with("40% restante"),
        "cache with force=false must invalidate when credential metadata changes: {codex2}"
    );
}

#[test]
fn account_remove_rejects_path_traversal() {
    let dir = tempfile::tempdir().unwrap();
    let bin_dir = dir.path().join("bin");
    fs::create_dir_all(&bin_dir).unwrap();
    let (_daemon, mut client, _) = spawn_daemon(dir.path(), &bin_dir, &[]);

    for bad_id in ["../escape", "a/b", "..", ".", ""] {
        let resp = client.call_raw("acp.account_remove", json!({"id": bad_id}));
        assert!(
            resp.get("error").is_some(),
            "account_remove must reject invalid id '{bad_id}': {resp}"
        );
    }
}

#[test]
fn slow_usage_does_not_hold_the_next_requests() {
    let dir = tempfile::tempdir().unwrap();
    let bin_dir = dir.path().join("bin");
    fs::create_dir_all(&bin_dir).unwrap();
    write_exec(&bin_dir.join("agy"), "#!/bin/sh\nsleep 2\n");
    let (_daemon, mut client, _) = spawn_daemon(dir.path(), &bin_dir, &[]);

    // Pedidos enfileirados de uma vez, como o app faz ao conectar.
    for (id, method) in [(100, "acp.usage"), (101, "project.list")] {
        let request = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": {}});
        write_frame(&mut client.stream, request.to_string().as_bytes()).unwrap();
    }
    let mut next = || -> Value {
        loop {
            let message: Value =
                serde_json::from_slice(&read_frame(&mut client.stream).unwrap()).unwrap();
            if message["id"].is_number() {
                return message;
            }
        }
    };
    assert_eq!(next()["id"], 101, "a lista de projetos esperou o consumo");
    let usage = next();
    assert_eq!(usage["id"], 100);
    assert!(usage["result"].is_array(), "{usage}");
}
