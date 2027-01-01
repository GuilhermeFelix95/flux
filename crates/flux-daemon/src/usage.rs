//! Leitura real de uso e quotas das CLIs BYOS (Claude Code, Codex, Antigravity).

use flux_protocol::{tr, trf};
use std::{
    collections::BTreeMap,
    fs,
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{SystemTime, UNIX_EPOCH},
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

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Converte timestamp ISO-8601 UTC (`YYYY-MM-DDTHH:MM:SS...`) em epoch seconds.
pub fn parse_iso_utc_epoch(s: &str) -> Option<u64> {
    let bytes = s.as_bytes();
    if bytes.len() < 19 || bytes[4] != b'-' || bytes[7] != b'-' || bytes[10] != b'T' {
        return None;
    }
    let year: i64 = s.get(0..4)?.parse().ok()?;
    let month: i64 = s.get(5..7)?.parse().ok()?;
    let day: i64 = s.get(8..10)?.parse().ok()?;
    let hour: i64 = s.get(11..13)?.parse().ok()?;
    let min: i64 = s.get(14..16)?.parse().ok()?;
    let sec: i64 = s.get(17..19)?.parse().ok()?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    // Algoritmo civil-from-days de Howard Hinnant.
    let y = year - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let m = month + if month > 2 { -3 } else { 9 };
    let doy = (153 * m + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    let total = days * 86_400 + hour * 3_600 + min * 60 + sec;
    u64::try_from(total).ok()
}

/// Formata duração restante até o reset (`em 2d 5h`, `em 3h 12m`, `em 14m`).
pub fn format_reset_in(secs: u64) -> String {
    if secs < 60 {
        return tr!("em <1m", "in <1m").into();
    }
    let mins = secs / 60;
    let hours = mins / 60;
    let days = hours / 24;
    if days > 0 {
        let rem_h = hours % 24;
        if rem_h > 0 {
            trf!("em {days}d {rem_h}h", "in {days}d {rem_h}h")
        } else {
            trf!("em {days}d", "in {days}d")
        }
    } else if hours > 0 {
        let rem_m = mins % 60;
        if rem_m > 0 {
            trf!("em {hours}h {rem_m}m", "in {hours}h {rem_m}m")
        } else {
            trf!("em {hours}h", "in {hours}h")
        }
    } else {
        trf!("em {mins}m", "in {mins}m")
    }
}

fn reset_suffix_from_iso(iso: Option<&str>, now: u64) -> String {
    let Some(s) = iso else {
        return String::new();
    };
    if let Some(epoch) = parse_iso_utc_epoch(s)
        && epoch > now
    {
        return format!(" · reset {}", format_reset_in(epoch - now));
    }
    String::new()
}

fn capitalize_plan(raw: &str) -> String {
    let mut chars = raw.chars();
    match chars.next() {
        Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
        None => String::new(),
    }
}

/// Executa GET HTTP via `curl` passando headers pelo stdin (`-K -`) para não expor tokens em `ps`.
fn curl_get_json(url: &str, headers: &[(&str, &str)]) -> Option<Value> {
    let mut config = format!("url = \"{url}\"\n");
    for (k, v) in headers {
        // Evita quebra de linha/aspas em valores de header.
        let clean = v.replace(['\r', '\n', '"'], "");
        config.push_str(&format!("header = \"{k}: {clean}\"\n"));
    }
    let mut child = Command::new("curl")
        .args(["-sS", "--fail", "--max-time", "6", "-K", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(config.as_bytes());
    }
    let out = child.wait_with_output().ok()?;
    if !out.status.success() {
        return None;
    }
    serde_json::from_slice(&out.stdout).ok()
}

// ---------- Claude Code ----------

pub fn parse_claude_oauth_usage(val: &Value, now: u64) -> Vec<UsageWindow> {
    let specs = [
        ("five_hour", "Janela 5h", true),
        ("seven_day", "Semanal (7d)", true),
        ("seven_day_sonnet", "Semanal Sonnet", false),
        ("seven_day_opus", "Semanal Opus", false),
    ];
    let mut out = Vec::new();
    for (key, label, always_show) in specs {
        let entry = &val[key];
        let Some(used) = entry["utilization"].as_f64() else {
            continue;
        };
        if !always_show && used <= 0.0 {
            continue;
        }
        let used_f = (used as f32).clamp(0.0, 100.0);
        let remaining = (100.0 - used_f).clamp(0.0, 100.0);
        let reset = reset_suffix_from_iso(entry["resets_at"].as_str(), now);
        out.push(UsageWindow {
            label: label.to_owned(),
            used_percent: Some(used_f),
            detail: format!("{remaining:.0}% restante{reset}"),
        });
    }
    out
}

/// Consulta a quota real (5h e semanal) do Claude Code via OAuth (`$CLAUDE_CONFIG_DIR/.credentials.json`).
pub fn read_claude_usage(claude_dir: &Path) -> (Option<String>, Vec<UsageWindow>) {
    let creds_path = claude_dir.join(".credentials.json");
    let Ok(raw) = fs::read_to_string(&creds_path) else {
        return (
            None,
            vec![UsageWindow {
                label: "Conta".into(),
                used_percent: None,
                detail: tr!("Não autenticado", "Not signed in").into(),
            }],
        );
    };
    let Ok(creds) = serde_json::from_str::<Value>(&raw) else {
        return (None, Vec::new());
    };
    let oauth = &creds["claudeAiOauth"];
    let plan = oauth["subscriptionType"].as_str().map(capitalize_plan);
    let Some(token) = oauth["accessToken"].as_str().filter(|s| !s.is_empty()) else {
        return (plan, Vec::new());
    };

    let auth = format!("Bearer {token}");
    let headers = [
        ("Authorization", auth.as_str()),
        ("anthropic-beta", "oauth-2025-04-20"),
        ("User-Agent", "claude-code/2.1.69"),
        ("Accept", "application/json"),
    ];
    if let Some(val) = curl_get_json("https://api.anthropic.com/api/oauth/usage", &headers) {
        let windows = parse_claude_oauth_usage(&val, now_secs());
        if !windows.is_empty() {
            return (plan, windows);
        }
    }
    (
        plan,
        vec![UsageWindow {
            label: "Quota".into(),
            used_percent: None,
            detail: tr!("Indisponível no momento", "Unavailable right now").into(),
        }],
    )
}

// ---------- Codex ----------

fn window_label_from_secs(secs: u64) -> String {
    match secs {
        0 => "Limite".into(),
        s if s <= 21_600 => format!("Janela {}h", (s / 3600).max(1)),
        604_800 => "Semanal (7d)".into(),
        2_592_000 => "Mensal (30d)".into(),
        s if s < 86_400 => format!("Janela {}h", s / 3600),
        s => format!("Janela {}d", s / 86_400),
    }
}

pub fn parse_codex_wham_usage(val: &Value) -> (Option<String>, Vec<UsageWindow>) {
    let plan = val["plan_type"].as_str().map(capitalize_plan);
    let mut windows = Vec::new();
    let rl = &val["rate_limit"];
    for key in ["primary_window", "secondary_window"] {
        let w = &rl[key];
        let Some(used) = w["used_percent"].as_f64() else {
            continue;
        };
        let used_f = (used as f32).clamp(0.0, 100.0);
        let remaining = (100.0 - used_f).clamp(0.0, 100.0);
        let secs = w["limit_window_seconds"].as_u64().unwrap_or(0);
        let reset = w["reset_after_seconds"]
            .as_u64()
            .filter(|s| *s > 0)
            .map(|s| format!(" · reset {}", format_reset_in(s)))
            .unwrap_or_default();
        windows.push(UsageWindow {
            label: window_label_from_secs(secs),
            used_percent: Some(used_f),
            detail: format!("{remaining:.0}% restante{reset}"),
        });
    }
    (plan, windows)
}

/// Consulta a quota real do Codex via `wham/usage`, com fallback para sessões locais se offline.
pub fn read_codex_usage(codex_home: &Path) -> (Option<String>, Vec<UsageWindow>) {
    let auth_path = codex_home.join("auth.json");
    if let Ok(raw) = fs::read_to_string(&auth_path)
        && let Ok(auth) = serde_json::from_str::<Value>(&raw)
        && let Some(token) = auth
            .pointer("/tokens/access_token")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
    {
        let bearer = format!("Bearer {token}");
        let mut headers = vec![
            ("Authorization", bearer.as_str()),
            ("User-Agent", "codex-cli/0.1"),
            ("Accept", "application/json"),
        ];
        let acc_id = auth
            .pointer("/tokens/account_id")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty());
        if let Some(acc) = acc_id {
            headers.push(("ChatGPT-Account-ID", acc));
        }
        if let Some(val) = curl_get_json("https://chatgpt.com/backend-api/wham/usage", &headers) {
            let (plan, windows) = parse_codex_wham_usage(&val);
            if !windows.is_empty() {
                return (plan, windows);
            }
        }
    }
    read_codex_local_fallback(codex_home)
}

fn read_codex_local_fallback(codex_home: &Path) -> (Option<String>, Vec<UsageWindow>) {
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
    let plan = rl["plan_type"].as_str().map(capitalize_plan);
    let mut windows = Vec::new();
    for key in ["primary", "secondary"] {
        let w = &rl[key];
        let Some(used) = w["used_percent"].as_f64() else {
            continue;
        };
        let used_f = (used as f32).clamp(0.0, 100.0);
        let remaining = (100.0 - used_f).clamp(0.0, 100.0);
        let mins = w["window_minutes"].as_u64().unwrap_or(0);
        let label = window_label_from_secs(mins * 60);
        windows.push(UsageWindow {
            label,
            used_percent: Some(used_f),
            detail: format!("{remaining:.0}% restante"),
        });
    }
    (plan, windows)
}

// ---------- Grok ----------

/// Faz parse de `grok usage`: plano, limite semanal usado e próxima renovação.
pub fn parse_grok_usage(stdout: &str) -> (Option<String>, Vec<UsageWindow>) {
    let field = |name: &str| {
        stdout
            .lines()
            .find_map(|line| line.trim().strip_prefix(name))
            .map(str::trim)
    };
    let used = field("Weekly limit:")
        .and_then(|v| v.strip_suffix('%'))
        .and_then(|v| v.parse::<f32>().ok())
        .map(|v| v.clamp(0.0, 100.0));
    let windows = used
        .map(|used| {
            let reset = field("Next reset:")
                .map(|at| format!(" · reset {at}"))
                .unwrap_or_default();
            UsageWindow {
                label: tr!("Semanal (7d)", "Weekly (7d)").into(),
                used_percent: Some(used),
                detail: format!("{:.0}% restante{reset}", 100.0 - used),
            }
        })
        .into_iter()
        .collect();
    (field("Plan:").map(str::to_owned), windows)
}

pub fn read_grok_usage(env: &BTreeMap<String, String>) -> (Option<String>, Vec<UsageWindow>) {
    match Command::new("grok").arg("usage").envs(env).output() {
        Ok(out) if out.status.success() => parse_grok_usage(&String::from_utf8_lossy(&out.stdout)),
        _ => (None, Vec::new()),
    }
}

// ---------- Antigravity ----------

/// Faz parse da saída JSON de `agy usage --json`.
pub fn parse_agy_usage(stdout: &str, now: u64) -> Vec<UsageWindow> {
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
        let reset = reset_suffix_from_iso(parts.get(3).copied(), now);
        out.push(UsageWindow {
            label: group.to_owned(),
            used_percent: Some(used),
            detail: format!("{remaining:.0}% restante{reset}"),
        });
    }
    out
}

pub fn read_agy_usage(env: &BTreeMap<String, String>) -> Vec<UsageWindow> {
    let mut cmd = Command::new("agy");
    cmd.args(["usage", "--json"]);
    for (k, v) in env {
        cmd.env(k, v);
    }
    let Ok(out) = cmd.output() else {
        return Vec::new();
    };
    if out.status.success() {
        parse_agy_usage(&String::from_utf8_lossy(&out.stdout), now_secs())
    } else {
        let err = String::from_utf8_lossy(&out.stderr);
        if err.contains("sign in") || err.contains("Authentication") {
            vec![UsageWindow {
                label: "Conta".into(),
                used_percent: None,
                detail: tr!(
                    "Não autenticado (faça login)",
                    "Not signed in (please log in)"
                )
                .into(),
            }]
        } else {
            Vec::new()
        }
    }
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
    fn parses_iso_and_reset_delta() {
        let t0 = parse_iso_utc_epoch("2026-12-27T14:00:00+00:00").unwrap();
        let t1 = parse_iso_utc_epoch("2026-12-27T15:40:00+00:00").unwrap();
        assert_eq!(t1 - t0, 6000);
        assert_eq!(format_reset_in(6000), "em 1h 40m");
        assert_eq!(format_reset_in(2 * 86_400 + 5 * 3600), "em 2d 5h");
    }

    #[test]
    fn parses_claude_oauth_usage() {
        let now = parse_iso_utc_epoch("2026-12-27T14:00:00Z").unwrap();
        let body = json!({
            "five_hour": {"utilization": 27.0, "resets_at": "2026-12-27T15:40:00+00:00"},
            "seven_day": {"utilization": 97.0, "resets_at": "2026-12-29T16:00:00+00:00"},
            "seven_day_opus": null
        });
        let wins = parse_claude_oauth_usage(&body, now);
        assert_eq!(wins.len(), 2);
        assert_eq!(wins[0].label, "Janela 5h");
        assert_eq!(wins[0].used_percent, Some(27.0));
        assert_eq!(wins[0].detail, "73% restante · reset em 1h 40m");
        assert_eq!(wins[1].label, "Semanal (7d)");
        assert_eq!(wins[1].used_percent, Some(97.0));
        assert_eq!(wins[1].detail, "3% restante · reset em 2d 2h");
    }

    #[test]
    fn parses_grok_usage() {
        let (plan, windows) =
            parse_grok_usage("Plan: Plus\nWeekly limit: 12%\nNext reset: January 8, 06:15\n");
        assert_eq!(plan.as_deref(), Some("Plus"));
        assert_eq!(windows[0].used_percent, Some(12.0));
        assert_eq!(windows[0].detail, "88% restante · reset January 8, 06:15");
        let (plan, windows) = parse_grok_usage("Usage limits are managed by your team.\n");
        assert!(plan.is_none() && windows.is_empty());
    }

    #[test]
    fn parses_codex_wham_and_agy_usage() {
        let wham = json!({
            "plan_type": "plus",
            "rate_limit": {
                "primary_window": {
                    "used_percent": 25.0,
                    "limit_window_seconds": 18000,
                    "reset_after_seconds": 7200
                },
                "secondary_window": {
                    "used_percent": 60.0,
                    "limit_window_seconds": 604800,
                    "reset_after_seconds": 172800
                }
            }
        });
        let (plan, wins) = parse_codex_wham_usage(&wham);
        assert_eq!(plan.as_deref(), Some("Plus"));
        assert_eq!(wins.len(), 2);
        assert_eq!(wins[0].label, "Janela 5h");
        assert_eq!(wins[0].detail, "75% restante · reset em 2h");
        assert_eq!(wins[1].label, "Semanal (7d)");
        assert_eq!(wins[1].detail, "40% restante · reset em 2d");

        let now = parse_iso_utc_epoch("2026-12-27T19:08:55Z").unwrap();
        let agy_raw = json!({
            "status": "SUCCESS",
            "response": "Gemini Models\tWeekly Limit Remaining\t10%\t2026-12-31T19:08:55Z\n"
        })
        .to_string();
        let agy = parse_agy_usage(&agy_raw, now);
        assert_eq!(agy.len(), 1);
        assert_eq!(agy[0].label, "Gemini Models");
        assert_eq!(agy[0].used_percent, Some(90.0));
        assert_eq!(agy[0].detail, "10% restante · reset em 4d");
    }
}
