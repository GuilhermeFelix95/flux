//! `flux plugin test`: executa o plugin como o Flux faria, sem instalar.
//!
//! Roda no processo de quem chamou (o sandbox do agente), nunca no daemon.

use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use flux_protocol::{PluginReport, check_manifest, check_theme_contrast, check_ui_tree, tr, trf};
use serde_json::{Value, json};

const TIMEOUT: Duration = Duration::from_secs(5);
const THEME_COLORS: [&str; 12] = [
    "bg", "pane", "raise", "hover", "line", "focus", "fg", "mut", "acc", "warn", "ok", "bad",
];

pub fn format(report: &PluginReport) -> String {
    let mut lines: Vec<String> = report
        .errors
        .iter()
        .map(|e| trf!("erro: {e}", "error: {e}"))
        .chain(
            report
                .warnings
                .iter()
                .map(|w| trf!("aviso: {w}", "warning: {w}")),
        )
        .collect();
    if report.errors.is_empty() {
        lines.push(tr!("plugin aprovado", "plugin passed").into());
    }
    lines.join("\n")
}

pub fn run(dir: &Path) -> Result<PluginReport> {
    let raw = std::fs::read_to_string(dir.join("plugin.toml"))
        .with_context(|| format!("{}", dir.join("plugin.toml").display()))?;
    let manifest: Value = toml::from_str(&raw)?;
    let mut report = check_manifest(&manifest);
    for key in ["id", "name"] {
        if manifest[key].as_str().is_none_or(str::is_empty) {
            report
                .errors
                .push(trf!("falta `{key}`", "`{key}` is missing"));
        }
    }
    check_files(dir, &manifest["contributes"], &mut report);
    check_process(dir, &manifest, &mut report);
    Ok(report)
}

fn check_files(dir: &Path, contributes: &Value, report: &mut PluginReport) {
    let list = |name: &str| contributes[name].as_array().into_iter().flatten();
    for spec in list("themes") {
        let path = spec["path"].as_str().unwrap_or_default();
        let theme = std::fs::read_to_string(dir.join(path))
            .map_err(anyhow::Error::from)
            .and_then(|text| Ok(serde_json::from_str::<Value>(&text)?));
        let theme = match theme {
            Ok(theme) => theme,
            Err(error) => {
                report
                    .errors
                    .push(trf!("tema {path}: {error}", "theme {path}: {error}"));
                continue;
            }
        };
        for (key, value) in theme.as_object().into_iter().flatten() {
            if matches!(
                key.as_str(),
                "dark" | "ansi" | "background_image" | "background_opacity"
            ) {
                continue;
            }
            let valid_color = value.as_str().is_some_and(|c| {
                c.len() == 7 && c.starts_with('#') && c[1..].bytes().all(|b| b.is_ascii_hexdigit())
            });
            if !THEME_COLORS.contains(&key.as_str()) || !valid_color {
                report.errors.push(trf!(
                    "tema {path}: cor `{key}` desconhecida ou fora de #RRGGBB",
                    "theme {path}: color `{key}` is unknown or not #RRGGBB"
                ));
            }
        }
        if theme["ansi"].as_array().is_some_and(|a| a.len() != 16) {
            report.errors.push(trf!(
                "tema {path}: `ansi` precisa ter 16 cores",
                "theme {path}: `ansi` needs 16 colors"
            ));
        }
        if let Some(image) = theme["background_image"].as_str()
            && !dir.join(image).is_file()
        {
            report.errors.push(trf!(
                "tema {path}: imagem {image} não encontrada",
                "theme {path}: image {image} not found"
            ));
        }
        let name = spec["name"].as_str().unwrap_or(path);
        report.warnings.extend(check_theme_contrast(name, &theme));
    }
    for spec in list("instructions") {
        let path = spec["path"].as_str().unwrap_or_default();
        if !dir.join(path).is_file() {
            report.errors.push(trf!(
                "instruções: {path} não encontrado",
                "instructions: {path} not found"
            ));
        }
    }
}

struct Killed(Child);
impl Drop for Killed {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

struct Session {
    stdin: ChildStdin,
    lines: Receiver<String>,
    /// Última árvore recebida, por instância de bloco ou por slot.
    trees: HashMap<String, Value>,
    replies: HashSet<u64>,
}

impl Session {
    fn send(&mut self, message: &Value) {
        // Plugin que já saiu aparece como falta de resposta.
        let _ = writeln!(self.stdin, "{message}").and_then(|()| self.stdin.flush());
    }

    /// Envia um pedido e lê até ter a resposta e, se houver, a árvore esperada.
    fn request(
        &mut self,
        id: u64,
        method: &str,
        params: Value,
        tree: Option<&str>,
        report: &mut PluginReport,
    ) -> bool {
        self.send(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        let deadline = Instant::now() + TIMEOUT;
        loop {
            if self.replies.contains(&id) && tree.is_none_or(|k| self.trees.contains_key(k)) {
                return true;
            }
            let left = deadline.saturating_duration_since(Instant::now());
            let Ok(line) = self.lines.recv_timeout(left) else {
                break;
            };
            self.handle(&line, report);
        }
        if !self.replies.contains(&id) {
            report.errors.push(trf!(
                "sem resposta a `{method}`",
                "no response to `{method}`"
            ));
        } else {
            report.errors.push(trf!(
                "`{method}` respondido, mas a interface não foi enviada",
                "`{method}` answered, but no interface was sent"
            ));
        }
        false
    }

    fn handle(&mut self, line: &str, report: &mut PluginReport) {
        if line.trim().is_empty() {
            return;
        }
        let Ok(message) = serde_json::from_str::<Value>(line) else {
            report.errors.push(trf!(
                "stdout tem texto fora do protocolo (use stderr para log): {line}",
                "stdout has text outside the protocol (log to stderr): {line}"
            ));
            return;
        };
        let Some(method) = message["method"].as_str() else {
            if let Some(id) = message["id"].as_u64() {
                self.replies.insert(id);
            }
            return;
        };
        let params = &message["params"];
        let target = match method {
            "ui/update" => params["block_instance_id"].as_str(),
            "slot/update" => params["slot"].as_str(),
            _ => None,
        };
        if let Some(target) = target {
            report.errors.extend(check_ui_tree(&params["root"]));
            self.trees.insert(target.to_owned(), params["root"].clone());
        }
        if !message["id"].is_null() {
            let result = match method {
                "kv/get" => json!({"value": null}),
                "workspace/list" => json!([]),
                _ => json!({"ok": true}),
            };
            self.send(&json!({"jsonrpc": "2.0", "id": message["id"], "result": result}));
        }
    }
}

fn check_process(dir: &Path, manifest: &Value, report: &mut PluginReport) {
    let command: Vec<&str> = manifest["command"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let contributes = &manifest["contributes"];
    let list = |name: &str| contributes[name].as_array().into_iter().flatten();
    let runs = ["commands", "blocks", "slots"]
        .iter()
        .any(|s| list(s).next().is_some());
    let Some((program, args)) = command.split_first() else {
        if runs {
            report.errors.push(
                tr!(
                    "manifesto não declara `command`",
                    "the manifest does not declare `command`"
                )
                .into(),
            );
        }
        return;
    };
    let spawned = Command::new(flux_protocol::os::plugin_program(program))
        .args(args)
        .current_dir(dir)
        .env_remove("FLUX_SOCKET")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn();
    let mut child = match spawned {
        Ok(child) => Killed(child),
        Err(error) => {
            report.errors.push(trf!(
                "não foi possível iniciar {program}: {error}",
                "could not start {program}: {error}"
            ));
            return;
        }
    };
    let (Some(stdin), Some(stdout), Some(stderr)) = (
        child.0.stdin.take(),
        child.0.stdout.take(),
        child.0.stderr.take(),
    ) else {
        return;
    };
    let (tx, lines) = channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    let (err_tx, err_lines) = channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stderr).lines().map_while(Result::ok) {
            if err_tx.send(line).is_err() {
                break;
            }
        }
    });
    let mut session = Session {
        stdin,
        lines,
        trees: HashMap::new(),
        replies: HashSet::new(),
    };
    let data_dir = std::env::temp_dir().join("flux-plugin-test-data");
    let _ = std::fs::create_dir_all(&data_dir);
    let init = json!({
        "flux_version": env!("CARGO_PKG_VERSION"),
        "lpp_version": "1.0",
        "plugin_dir": dir,
        "data_dir": data_dir,
    });
    let mut id = 1;
    let mut alive = session.request(id, "lpp/initialize", init, None, report);
    let workspace = json!({
        "id": "test", "project_id": "test", "name": "test",
        "path": std::env::current_dir().unwrap_or_default(), "branch": "main",
    });
    for block in list("blocks").filter(|b| b["kind"] != "tui") {
        if !alive {
            break;
        }
        id += 1;
        let instance = format!("test-{id}");
        let params = json!({
            "block_instance_id": instance, "block_id": block["id"], "workspace": workspace,
        });
        alive = session.request(id, "block/open", params, Some(&instance), report);
    }
    for slot in list("slots") {
        if !alive {
            break;
        }
        id += 1;
        let name = slot["slot"].as_str().unwrap_or_default();
        let params = json!({"slot": name, "slot_id": slot["id"], "state": {
            "workspaces": [], "tabs": [], "pane_count": 1,
        }});
        // `slot/render` é notificação em alguns plugins: vale a árvore, não a resposta.
        session.replies.insert(id);
        alive = session.request(id, "slot/render", params, Some(name), report);
    }
    if !report.errors.is_empty() {
        // Dá tempo de o rastro do erro chegar ao stderr.
        std::thread::sleep(Duration::from_millis(200));
        let log: Vec<String> = err_lines.try_iter().collect();
        if !log.is_empty() {
            let tail = log[log.len().saturating_sub(8)..].join("\n");
            report
                .errors
                .push(trf!("stderr do plugin:\n{tail}", "plugin stderr:\n{tail}"));
        }
    }
    session.send(&json!({"jsonrpc": "2.0", "method": "lpp/shutdown", "params": {}}));
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn plugin(script: &str) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("plugin.toml"),
            "id = \"t\"\nname = \"T\"\ncommand = [\"sh\", \"main.sh\"]\n\
             [[contributes.blocks]]\nid = \"p\"\ntitle = \"P\"\n",
        )
        .unwrap();
        std::fs::write(dir.path().join("main.sh"), script).unwrap();
        dir
    }

    /// Responde `lpp/initialize` (id 1) e `block/open` (id 2) com a árvore pedida.
    fn script(root: &str) -> String {
        format!(
            r#"read l; echo '{{"jsonrpc":"2.0","id":1,"result":{{}}}}'
read l; echo '{{"jsonrpc":"2.0","id":2,"result":{{}}}}'
echo '{{"jsonrpc":"2.0","method":"ui/update","params":{{"block_instance_id":"test-2","root":{root}}}}}'
read l
"#
        )
    }

    #[test]
    fn working_plugin_passes() {
        let dir = plugin(&script(r#"{"type":"text","value":"oi"}"#));
        let report = run(dir.path()).unwrap();
        assert!(report.errors.is_empty(), "{report:?}");
    }

    #[test]
    fn unknown_node_and_crash_are_errors() {
        let dir = plugin(&script(r#"{"type":"card"}"#));
        assert!(run(dir.path()).unwrap().errors[0].contains("card"));
        let dir = plugin("echo quebrou >&2; exit 1");
        let errors = run(dir.path()).unwrap().errors.join("\n");
        assert!(errors.contains("lpp/initialize") && errors.contains("quebrou"));
    }
}
