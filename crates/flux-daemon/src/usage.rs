//! Leitura local de uso e limites das CLIs BYOS (Claude Code, Codex, Antigravity, OpenCode, Pi).

use std::{
    fs,
    io::{BufRead, BufReader},
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, SystemTime},
};

use flux_protocol::UsageWindow;
use serde_json::Value;

/// Formata contagens de tokens de forma legível (`12.4k`, `1.2M`).
pub fn format_tokens(n: u64) -> String {
    if n >= 1_000_000 {
        format!("{:.1}M", n as f64 / 1_000_000.0)
    } else if n >= 1_000 {
        format!("{:.1}k", n as f64 / 1_000.0)
    } else {
        n.to_string()
    }
}

/// Faz parse da saída JSON de `agy usage --json`.
pub fn parse_agy_usage(stdout: &str) -> Vec<UsageWindow> {
    let Ok(val) = serde_json::from_str::<Value>(stdout) else {
        return Vec::new();
    };
    let Some(resp) = val["response"].as_str() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for line in resp.lines() {
        let parts: Vec<&str> = line.split('\t').map(str::trim).collect();
        if parts.len() < 3 {
            continue;
        }
        let group = parts[0];
        let pct_str = parts[2].trim_end_matches('%');
        let Ok(remaining) = pct_str.parse::<f32>() else {
            continue;
        };
        let used = (100.0 - remaining).clamp(0.0, 100.0);
        let reset = parts
            .get(3)
            .and_then(|s| s.get(5..10))
            .map(|mmdd| format!(" · reset {mmdd}"))
            .unwrap_or_default();
        out.push(UsageWindow {
            label: group.to_owned(),
            used_percent: Some(used),
            detail: format!("{remaining:.0}% restante{reset}"),
        });
    }
    out
}

pub fn read_agy_usage() -> Vec<UsageWindow> {
    let Ok(out) = Command::new("agy").args(["usage", "--json"]).output() else {
        return Vec::new();
    };
    if out.status.success() {
        parse_agy_usage(&String::from_utf8_lossy(&out.stdout))
    } else {
        let err = String::from_utf8_lossy(&out.stderr);
        if err.contains("sign in") || err.contains("Authentication") {
            vec![UsageWindow {
                label: "Conta".into(),
                used_percent: None,
                detail: "Faça `agy login` para ver quota".into(),
            }]
        } else {
            Vec::new()
        }
    }
}

/// Lê o último snapshot de `rate_limits` nas sessões locais do Codex (`$CODEX_HOME/sessions/...`).
pub fn read_codex_usage(codex_home: &Path) -> (Option<String>, Vec<UsageWindow>) {
    let sessions = codex_home.join("sessions");
    let mut files: Vec<(SystemTime, PathBuf)> = Vec::new();
    collect_jsonl(&sessions, 4, &mut files);
    files.sort_by_key(|a| std::cmp::Reverse(a.0));

    for (_, path) in files.into_iter().take(6) {
        let Ok(file) = fs::File::open(&path) else {
            continue;
        };
        let mut latest: Option<Value> = None;
        for line in BufReader::new(file).lines().map_while(Result::ok) {
            if !line.contains("rate_limits") {
                continue;
            }
            if let Ok(v) = serde_json::from_str::<Value>(&line)
                && let Some(rl) = v.pointer("/payload/rate_limits")
                && !rl.is_null()
            {
                latest = Some(rl.clone());
            }
        }
        if let Some(rl) = latest {
            return parse_codex_rate_limits(&rl);
        }
    }
    (None, Vec::new())
}

pub fn parse_codex_rate_limits(rl: &Value) -> (Option<String>, Vec<UsageWindow>) {
    let plan = rl["plan_type"].as_str().map(str::to_owned);
    let mut windows = Vec::new();
    for key in ["primary", "secondary"] {
        let w = &rl[key];
        let Some(used) = w["used_percent"].as_f64() else {
            continue;
        };
        let mins = w["window_minutes"].as_u64().unwrap_or(0);
        let label = match mins {
            0 => key.to_owned(),
            m if m < 1440 => format!("Janela {}h", m / 60),
            m => format!("Janela {}d", m / 1440),
        };
        windows.push(UsageWindow {
            label,
            used_percent: Some((used as f32).clamp(0.0, 100.0)),
            detail: format!("{used:.0}% usado"),
        });
    }
    (plan, windows)
}

/// Soma tokens reais dos arquivos `.jsonl` recentes do Claude Code (`$CLAUDE_CONFIG_DIR/projects/`).
pub fn read_claude_usage(claude_dir: &Path) -> Vec<UsageWindow> {
    let projects = claude_dir.join("projects");
    let now = SystemTime::now();
    let cutoff_7d = now
        .checked_sub(Duration::from_secs(7 * 24 * 3600))
        .unwrap_or(SystemTime::UNIX_EPOCH);
    let cutoff_5h = now
        .checked_sub(Duration::from_secs(5 * 3600))
        .unwrap_or(SystemTime::UNIX_EPOCH);

    let mut files: Vec<(SystemTime, PathBuf)> = Vec::new();
    collect_jsonl(&projects, 2, &mut files);
    files.retain(|(mtime, _)| *mtime >= cutoff_7d);
    files.sort_by_key(|a| std::cmp::Reverse(a.0));

    let mut tokens_5h: u64 = 0;
    let mut tokens_7d: u64 = 0;

    for (mtime, path) in files.into_iter().take(40) {
        let Ok(file) = fs::File::open(&path) else {
            continue;
        };
        let in_5h = mtime >= cutoff_5h;
        for line in BufReader::new(file).lines().map_while(Result::ok) {
            if !line.contains("\"usage\"") || !line.contains("\"input_tokens\"") {
                continue;
            }
            let Ok(v) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            let Some(u) = v.pointer("/message/usage") else {
                continue;
            };
            let sum = u["input_tokens"].as_u64().unwrap_or(0)
                + u["output_tokens"].as_u64().unwrap_or(0)
                + u["cache_read_input_tokens"].as_u64().unwrap_or(0)
                + u["cache_creation_input_tokens"].as_u64().unwrap_or(0);
            tokens_7d += sum;
            if in_5h {
                tokens_5h += sum;
            }
        }
    }

    if tokens_7d == 0 {
        return Vec::new();
    }
    vec![
        UsageWindow {
            label: "Últimas 5h".into(),
            used_percent: None,
            detail: format!("{} tokens", format_tokens(tokens_5h)),
        },
        UsageWindow {
            label: "Últimos 7d".into(),
            used_percent: None,
            detail: format!("{} tokens", format_tokens(tokens_7d)),
        },
    ]
}

fn collect_jsonl(dir: &Path, depth: u8, out: &mut Vec<(SystemTime, PathBuf)>) {
    if depth == 0 {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if meta.is_dir() {
            collect_jsonl(&path, depth - 1, out);
        } else if path.extension().is_some_and(|e| e == "jsonl")
            && let Ok(mtime) = meta.modified()
        {
            out.push((mtime, path));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_agy_and_codex_usage() {
        let agy_raw = json!({
            "status": "SUCCESS",
            "response": "Gemini Models\tWeekly Limit Remaining\t10%\t2026-12-31T19:08:55Z\nClaude Models\tWeekly Limit Remaining\t80%\t2026-12-31T19:08:55Z\n"
        })
        .to_string();
        let agy = parse_agy_usage(&agy_raw);
        assert_eq!(agy.len(), 2);
        assert_eq!(agy[0].label, "Gemini Models");
        assert_eq!(agy[0].used_percent, Some(90.0));
        assert!(agy[0].detail.contains("10% restante"));

        let codex_rl = json!({
            "plan_type": "plus",
            "primary": {"used_percent": 25.0, "window_minutes": 300},
            "secondary": {"used_percent": 60.0, "window_minutes": 10080}
        });
        let (plan, wins) = parse_codex_rate_limits(&codex_rl);
        assert_eq!(plan.as_deref(), Some("plus"));
        assert_eq!(wins.len(), 2);
        assert_eq!(wins[0].label, "Janela 5h");
        assert_eq!(wins[0].used_percent, Some(25.0));
        assert_eq!(wins[1].label, "Janela 7d");
    }
}
