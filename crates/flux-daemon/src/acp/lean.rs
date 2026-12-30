//! Menos token sem tirar nada do agente: blocos fixos do Flux vão uma vez por
//! sessão ACP, e o subagente compacta sozinho antes do teto que cancelaria o turno.

use super::*;

/// Folga sobre o teto de 400 mil dos subagentes: o agente compacta no meio do turno em vez de ser cancelado.
const CLAUDE_WINDOW: &str = "400000";
const OMP_THRESHOLD: u64 = 370_000;

/// Blocos que o Flux repete em toda mensagem, com o aviso curto que os substitui.
const BLOCKS: [(&str, &str, &str); 2] = [
    (
        "<flux_orchestrator_profile",
        "</flux_orchestrator_profile>",
        "O perfil enviado antes nesta conversa continua valendo, com as mesmas regras.",
    ),
    (
        "<flux_memory",
        "</flux_memory>",
        "A memória enviada antes nesta conversa não mudou.",
    ),
];

/// Último bloco de cada tipo já entregue: `marca -> (sessão ACP, conteúdo)`.
pub(super) type Delivered = HashMap<&'static str, (String, String)>;

pub(super) fn slim(mut text: String, session: &str, delivered: &mut Delivered) -> String {
    for (open, close, reminder) in BLOCKS {
        // O Flux acrescenta os blocos depois do texto do usuário: vale o último.
        let Some(start) = text.rfind(open) else {
            continue;
        };
        let Some(end) = text[start..].find(close).map(|at| start + at + close.len()) else {
            continue;
        };
        let block = text[start..end].to_owned();
        let sent = (session.to_owned(), block);
        if delivered.get(open) != Some(&sent) {
            delivered.insert(open, sent);
            continue;
        }
        // Mantém a linha de abertura, que identifica o perfil.
        let head = sent.1.split('\n').next().unwrap_or(open);
        let short = format!("{head}\n{reminder}\n{close}");
        text.replace_range(start..end, &short);
    }
    text
}

/// O usuário já escolheu quando compactar? Então o Flux não mexe.
fn mentions(file: &Path, keys: &[&str]) -> bool {
    std::fs::read_to_string(file).is_ok_and(|text| keys.iter().any(|key| text.contains(key)))
}

const CLAUDE_ENV: &str = "CLAUDE_CODE_AUTO_COMPACT_WINDOW";

/// Pasta de configuração do agente, respeitando contas adicionais.
fn dir(provider: &Provider, name: &str, default: &str) -> PathBuf {
    provider
        .env
        .get(name)
        .map(PathBuf::from)
        .or_else(|| env::var_os(name).map(PathBuf::from))
        .unwrap_or_else(|| {
            env::var_os("HOME")
                .map(PathBuf::from)
                .unwrap_or_default()
                .join(default)
        })
}

fn is_claude(provider: &Provider) -> bool {
    provider
        .command
        .iter()
        .any(|part| part.contains("claude-agent-acp"))
}

fn is_omp(provider: &Provider) -> bool {
    provider
        .command
        .first()
        .and_then(|program| Path::new(program).file_name())
        .is_some_and(|name| name == "omp")
        && provider.command.iter().any(|part| part == "acp")
}

/// Número que segue `key` numa linha de JSON, YAML ou TOML que não seja comentário.
fn number_in(file: &Path, key: &str) -> Option<u64> {
    let text = std::fs::read_to_string(file).ok()?;
    text.lines()
        .filter(|line| !line.trim_start().starts_with('#'))
        .find_map(|line| {
            let rest = &line[line.find(key)? + key.len()..];
            let digits: String = rest
                .trim_start_matches(['"', '\'', ':', '=', ' '])
                .chars()
                .take_while(|c| c.is_ascii_digit() || *c == '_')
                .filter(char::is_ascii_digit)
                .collect();
            digits.parse().ok().filter(|n| *n > 0)
        })
}

/// Ponto de auto compact que o usuário configurou no próprio agente, se houver.
pub(super) fn user_window(provider: &Provider) -> Option<u64> {
    if is_claude(provider) {
        let settings = dir(provider, "CLAUDE_CONFIG_DIR", ".claude").join("settings.json");
        return provider
            .env
            .get(CLAUDE_ENV)
            .cloned()
            .or_else(|| env::var(CLAUDE_ENV).ok())
            .and_then(|value| value.parse().ok())
            .or_else(|| number_in(&settings, CLAUDE_ENV))
            .or_else(|| number_in(&settings, "autoCompactWindow"));
    }
    if is_omp(provider) {
        let config = dir(provider, "PI_CODING_AGENT_DIR", ".omp/agent").join("config.yml");
        return number_in(&config, "thresholdTokens");
    }
    if provider.command.iter().any(|part| part.contains("codex")) {
        let config = dir(provider, "CODEX_HOME", ".codex").join("config.toml");
        return number_in(&config, "model_auto_compact_token_limit");
    }
    None
}

/// Liga a compactação do próprio agente, que resume sem perder o turno em andamento.
pub(super) fn native_compaction(provider: &mut Provider, runtime: &Path) {
    if is_claude(provider) {
        const NAME: &str = CLAUDE_ENV;
        let settings = dir(provider, "CLAUDE_CONFIG_DIR", ".claude").join("settings.json");
        if env::var_os(NAME).is_none() && !mentions(&settings, &[NAME, "autoCompactWindow"]) {
            provider
                .env
                .entry(NAME.to_owned())
                .or_insert_with(|| CLAUDE_WINDOW.to_owned());
        }
        return;
    }
    if !is_omp(provider) {
        return;
    }
    let config = dir(provider, "PI_CODING_AGENT_DIR", ".omp/agent").join("config.yml");
    if mentions(
        &config,
        &["thresholdTokens", "thresholdPercent", "modelThresholds"],
    ) {
        return;
    }
    // Em janelas menores que o limite, o omp volta ao cálculo padrão dele.
    let overlay = runtime.join("omp-compaction.yml");
    let body = format!("compaction:\n  thresholdTokens: {OMP_THRESHOLD}\n");
    if std::fs::write(&overlay, body).is_ok() {
        provider
            .command
            .extend(["--config".to_owned(), overlay.display().to_string()]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_blocks_are_sent_once_per_session() {
        let profile =
            "<flux_orchestrator_profile name=\"a\">\nregras longas\n</flux_orchestrator_profile>";
        let message = format!("faça\n\n{profile}");
        let mut delivered = Delivered::new();
        assert_eq!(slim(message.clone(), "s1", &mut delivered), message);
        let second = slim(message.clone(), "s1", &mut delivered);
        assert!(second.starts_with("faça\n\n<flux_orchestrator_profile name=\"a\">"));
        assert!(!second.contains("regras longas"), "{second}");
        // Sessão nova não tem o bloco: vai inteiro.
        assert_eq!(slim(message.clone(), "s2", &mut delivered), message);
        let changed = message.replace("longas", "novas");
        assert_eq!(slim(changed.clone(), "s2", &mut delivered), changed);
        // Voltar ao anterior reenvia: o aviso curto apontaria para o outro.
        assert_eq!(slim(message.clone(), "s2", &mut delivered), message);
    }

    #[test]
    fn native_compaction_touches_only_known_agents() {
        let tmp = tempfile::tempdir().unwrap();
        let provider = |command: &[&str], env: &[(&str, &str)]| Provider {
            id: "x".into(),
            command: command.iter().map(|p| p.to_string()).collect(),
            available: true,
            config_options: Vec::new(),
            label: None,
            base: None,
            env: env
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
            custom_account: false,
        };
        let empty = tmp.path().to_str().unwrap();
        let mut omp = provider(&["omp", "acp"], &[("PI_CODING_AGENT_DIR", empty)]);
        native_compaction(&mut omp, tmp.path());
        assert_eq!(omp.command[2], "--config");
        assert!(mentions(Path::new(&omp.command[3]), &["370000"]));
        // Limite escolhido pelo usuário prevalece.
        std::fs::write(tmp.path().join("config.yml"), "thresholdTokens: 1000\n").unwrap();
        let mut chosen = provider(&["omp", "acp"], &[("PI_CODING_AGENT_DIR", empty)]);
        native_compaction(&mut chosen, tmp.path());
        assert_eq!(chosen.command.len(), 2);
        let mut other = provider(&["codex-acp"], &[]);
        native_compaction(&mut other, tmp.path());
        assert!(other.env.is_empty() && other.command.len() == 1);
    }

    #[test]
    fn user_window_comes_from_the_agent_configuration() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().to_str().unwrap().to_owned();
        let mut omp = Provider {
            id: "x".into(),
            command: vec!["omp".into(), "acp".into()],
            available: true,
            config_options: Vec::new(),
            label: None,
            base: None,
            env: [("PI_CODING_AGENT_DIR".to_owned(), home)].into(),
            custom_account: false,
        };
        assert_eq!(user_window(&omp), None);
        std::fs::write(
            tmp.path().join("config.yml"),
            "compaction:\n  # thresholdTokens: 1\n  thresholdTokens: 250_000\n",
        )
        .unwrap();
        assert_eq!(user_window(&omp), Some(250_000));
        omp.command = vec!["outro".into()];
        assert_eq!(user_window(&omp), None);
    }
}
