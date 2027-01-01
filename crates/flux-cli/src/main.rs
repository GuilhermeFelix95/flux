use flux_protocol::{tr, trf};
mod attach;
mod chat;
mod computer;
mod mcp;
mod plugin_test;

use std::io::IsTerminal;

use anyhow::{Result, ensure};
use clap::{Parser, Subcommand};
use serde_json::{Value, json};

use flux_client::Client;

#[derive(Parser)]
#[command(name = "flux", version, about = tr!("Controle do daemon da Flux", "Flux daemon control"))]
struct Cli {
    /// Saída em JSON.
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Agente próprio do Flux, experimental (login, run, status)
    Agent {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },
    /// Ponte de MCP entre um agente e um servidor HTTP local (uso interno)
    #[command(hide = true)]
    McpBridge { url: String },
    /// Servidor MCP do controle da tela (uso interno)
    #[command(hide = true)]
    Computer {
        #[arg(long)]
        thread: String,
    },
    /// Inicia, para ou consulta o daemon.
    #[command(subcommand)]
    Daemon(DaemonCommand),
    /// Lista projetos, workspaces e terminais.
    Ls,
    /// Conversas com agentes: listar e enviar mensagem (um agente falando com outro).
    #[command(subcommand)]
    Chat(ChatCommand),
    /// Registra ou remove projetos.
    #[command(subcommand)]
    Project(ProjectCommand),
    /// Cria um workspace em uma worktree nova.
    New {
        project: String,
        name: String,
        /// Branch ou commit de partida (padrão: HEAD).
        #[arg(long)]
        base: Option<String>,
        /// Nome da branch (padrão: flux/<nome>).
        #[arg(long)]
        branch: Option<String>,
    },
    /// Remove a worktree de um workspace; a branch fica.
    Remove {
        workspace: String,
        /// Descarta alterações e encerra terminais.
        #[arg(long)]
        force: bool,
    },
    /// Alterações atuais ou de um checkpoint.
    Diff {
        workspace: String,
        #[arg(long)]
        turn: Option<u32>,
    },
    /// Salva um checkpoint.
    Checkpoint { workspace: String },
    /// Lista os checkpoints.
    Checkpoints { workspace: String },
    /// Devolve os arquivos a um checkpoint.
    Rollback {
        workspace: String,
        turn: u32,
        /// Confirma a alteração dos arquivos.
        #[arg(long)]
        yes: bool,
    },
    /// Conecta este terminal a um bloco (Ctrl+] sai).
    Attach { id: String },
    /// Abre um bloco de terminal; sem comando, abre o shell.
    Run {
        workspace: Option<String>,
        #[arg(long)]
        cwd: Option<std::path::PathBuf>,
        #[arg(last = true)]
        command: Vec<String>,
    },
    /// Encerra um bloco de terminal.
    Kill { id: String },
    /// Configuração.
    #[command(subcommand)]
    Config(ConfigCommand),
    /// Lista ou recarrega plugins.
    #[command(subcommand)]
    Plugin(PluginCommand),
    /// Lista ou recarrega orquestradores customizados.
    #[command(subcommand)]
    Orchestrator(OrchestratorCommand),
    /// Navegador do plugin oficial (argumentos do agent-browser).
    Browser {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },
    /// Servidor MCP nativo via stdio para perguntas interativas e orquestração.
    Mcp {
        #[arg(long)]
        thread: String,
        #[arg(long)]
        no_delegate: bool,
    },
}

#[derive(Subcommand)]
enum ChatCommand {
    /// Lista as conversas; `*` marca a atual.
    Ls,
    /// Envia uma mensagem a outra conversa; ocupada, entra na fila.
    Send {
        /// Id da conversa, ou o começo dele.
        id: String,
        #[arg(required = true)]
        message: Vec<String>,
    },
}

#[derive(Subcommand)]
enum ProjectCommand {
    Add { path: Option<std::path::PathBuf> },
    Remove { id: String },
}

#[derive(Subcommand)]
enum DaemonCommand {
    Status,
    Start,
    Stop,
}

#[derive(Subcommand)]
enum ConfigCommand {
    Reload,
}

#[derive(Subcommand)]
enum PluginCommand {
    List,
    Reload,
    /// Confere e executa um plugin a partir da pasta, sem instalar.
    Test {
        path: std::path::PathBuf,
    },
}

#[derive(Subcommand)]
enum OrchestratorCommand {
    List,
    Reload,
}

fn main() -> Result<()> {
    flux_protocol::os::init_env();
    flux_protocol::i18n::set_language(None);
    let cli = Cli::parse();
    let print = |value: &Value, text: String| {
        if cli.json {
            println!("{value}");
        } else {
            println!("{text}");
        }
    };
    match cli.command {
        Command::Daemon(DaemonCommand::Start) => {
            let status = Client::connect()?.call("daemon.status", json!({}))?;
            print(&status, format!("daemon ativo, pid {}", status["pid"]));
        }
        Command::Daemon(DaemonCommand::Status) => match Client::running()? {
            Some(mut client) => {
                let status = client.call("daemon.status", json!({}))?;
                print(
                    &status,
                    format!(
                        "daemon ativo, pid {}, {} terminais",
                        status["pid"], status["terminals"]
                    ),
                );
            }
            None => print(&Value::Null, "daemon parado".into()),
        },
        Command::Daemon(DaemonCommand::Stop) => {
            if let Some(mut client) = Client::running()? {
                client.call("daemon.shutdown", json!({}))?;
            }
            print(&json!({}), "daemon parado".into());
        }
        Command::Ls => {
            let mut client = Client::connect()?;
            let all = json!({
                "projects": client.call("project.list", json!({}))?,
                "workspaces": client.call("workspace.list", json!({}))?,
                "terminals": client.call("terminal.list", json!({}))?,
            });
            if cli.json {
                println!("{all}");
            } else {
                for line in tree(&all) {
                    println!("{line}");
                }
            }
        }
        Command::Chat(command) => {
            let mut client = Client::connect()?;
            let mut call = |method: &str, params: Value| client.call(method, params);
            let own = std::env::var(chat::THREAD_ENV).ok();
            let (value, text) = match command {
                ChatCommand::Ls => chat::list(&mut call, own.as_deref())?,
                ChatCommand::Send { id, message } => {
                    chat::send(&mut call, own.as_deref(), &id, &message.join(" "))?
                }
            };
            print(&value, text);
        }
        Command::Project(ProjectCommand::Add { path }) => {
            let path = std::path::absolute(path.unwrap_or(std::env::current_dir()?))?;
            let project = Client::connect()?.call("project.add", json!({"path": path}))?;
            print(&project, field(&project, "id"));
        }
        Command::Project(ProjectCommand::Remove { id }) => {
            Client::connect()?.call("project.remove", json!({"project_id": id}))?;
            print(&json!({}), format!("{id} removido"));
        }
        Command::New {
            project,
            name,
            base,
            branch,
        } => {
            let params = json!({
                "project_id": project, "name": name, "base_branch": base,
                "branch": branch, "use_worktree": true,
            });
            let created = Client::connect()?.call("workspace.create", params)?;
            print(
                &created,
                format!("{}\t{}", field(&created, "id"), field(&created, "path")),
            );
        }
        Command::Remove { workspace, force } => {
            let params = json!({"workspace_id": workspace, "force": force});
            Client::connect()?.call("workspace.remove", params)?;
            print(&json!({}), format!("{workspace} removido"));
        }
        Command::Diff { workspace, turn } => {
            let params = json!({"workspace_id": workspace, "turn": turn});
            let diff = Client::connect()?.call("workspace.diff", params)?;
            // Conteúdo de arquivo não pode controlar o terminal do usuário.
            let patch: String = diff["patch"]
                .as_str()
                .unwrap_or_default()
                .chars()
                .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
                .collect();
            print(&diff, patch.trim_end().to_owned());
            if diff["truncated"] == true {
                eprintln!("diff cortado: grande demais");
            }
        }
        Command::Checkpoint { workspace } => {
            let params = json!({"workspace_id": workspace});
            let checkpoint = Client::connect()?.call("workspace.checkpoint", params)?;
            print(&checkpoint, format!("checkpoint {}", checkpoint["turn"]));
        }
        Command::Checkpoints { workspace } => {
            let params = json!({"workspace_id": workspace});
            let list = Client::connect()?.call("workspace.checkpoints", params)?;
            if cli.json {
                println!("{list}");
            } else {
                for item in list.as_array().into_iter().flatten() {
                    println!("{}\t{}", item["turn"], field(item, "commit"));
                }
            }
        }
        Command::Rollback {
            workspace,
            turn,
            yes,
        } => {
            ensure!(
                yes,
                tr!(
                    "a reversão altera os arquivos; confirme com --yes",
                    "reverting changes the files; confirm with --yes"
                )
            );
            let params = json!({"workspace_id": workspace, "turn": turn});
            let safety = Client::connect()?.call("workspace.rollback", params)?;
            print(
                &safety,
                trf!(
                    "revertido; para desfazer: checkpoint {}",
                    "reverted; to undo: checkpoint {}",
                    safety["turn"]
                ),
            );
        }
        Command::Attach { id } => {
            ensure!(
                !cli.json,
                tr!(
                    "attach é interativo e não aceita --json",
                    "attach is interactive and does not accept --json"
                )
            );
            ensure!(
                std::io::stdin().is_terminal() && std::io::stdout().is_terminal(),
                tr!(
                    "attach precisa de um terminal",
                    "attach requires a terminal"
                )
            );
            attach::attach(Client::connect()?, &id)?;
        }
        Command::Run {
            workspace,
            cwd,
            command,
        } => {
            let cwd = match (cwd, &workspace) {
                (None, Some(_)) => None,
                (cwd, _) => Some(std::path::absolute(
                    cwd.unwrap_or(std::env::current_dir()?),
                )?),
            };
            let (cols, rows) = crossterm::terminal::size().unwrap_or((80, 24));
            let params = json!({
                "command": command, "workspace_id": workspace, "cwd": cwd,
                "cols": cols, "rows": rows,
            });
            let created = Client::connect()?.call("terminal.create", params)?;
            print(
                &created,
                created["id"].as_str().unwrap_or_default().to_owned(),
            );
        }
        Command::Kill { id } => {
            Client::connect()?.call("terminal.kill", json!({"id": id}))?;
            print(&json!({}), format!("{id} encerrado"));
        }
        Command::Config(ConfigCommand::Reload) => {
            Client::connect()?.call("daemon.reload_config", json!({}))?;
            print(
                &json!({}),
                tr!("configuração recarregada", "configuration reloaded").into(),
            );
        }
        Command::Plugin(PluginCommand::List) => {
            let list = Client::connect()?.call("plugin.list", json!({}))?;
            if cli.json {
                println!("{list}");
            } else {
                let lines = format_plugin_list(&list);
                if lines.is_empty() {
                    println!("{}", tr!("nenhum plugin encontrado", "no plugins found"));
                } else {
                    for line in lines {
                        println!("{line}");
                    }
                }
            }
        }
        Command::Plugin(PluginCommand::Reload) => {
            let list = Client::connect()?.call("plugin.reload", json!({}))?;
            if cli.json {
                println!("{list}");
            } else {
                let lines = format_plugin_list(&list);
                println!("{} plugin(s) carregado(s)", lines.len());
                for line in lines {
                    println!("{line}");
                }
            }
        }
        Command::Plugin(PluginCommand::Test { path }) => {
            let report = plugin_test::run(&path)?;
            print(
                &json!({"errors": report.errors, "warnings": report.warnings}),
                plugin_test::format(&report),
            );
            if !report.errors.is_empty() {
                std::process::exit(1);
            }
        }
        Command::Orchestrator(OrchestratorCommand::List) => {
            let list = Client::connect()?.call("orchestrator.list", json!({}))?;
            if cli.json {
                println!("{list}");
            } else {
                let arr = list.as_array().map(Vec::as_slice).unwrap_or(&[]);
                if arr.is_empty() {
                    println!(
                        "{}",
                        tr!("nenhum orquestrador encontrado", "no orchestrators found")
                    );
                } else {
                    for o in arr {
                        if let Some(err) = o["error"].as_str() {
                            println!("{}\terro: {}", field(o, "id"), clean(err));
                        } else {
                            let planner = o["planner"]["provider"].as_str().unwrap_or_default();
                            let roles = o["roles"].as_array().map_or(0, Vec::len);
                            println!(
                                "{}\t{}\t{}\t{} papel(is)",
                                field(o, "id"),
                                field(o, "name"),
                                clean(planner),
                                roles
                            );
                        }
                    }
                }
            }
        }
        Command::Orchestrator(OrchestratorCommand::Reload) => {
            let list = Client::connect()?.call("orchestrator.reload", json!({}))?;
            if cli.json {
                println!("{list}");
            } else {
                let count = list.as_array().map_or(0, Vec::len);
                println!("{count} orquestrador(es) carregado(s)");
            }
        }
        Command::Browser { args } => browser(args)?,
        Command::Agent { args } => flux_agent::cli::main(&args)?,
        Command::McpBridge { url } => flux_agent::bridge::run(&url)?,
        Command::Computer { thread } => computer::serve(&thread)?,
        Command::Mcp {
            thread,
            no_delegate,
        } => {
            mcp::serve(&thread, no_delegate)?;
        }
    }
    Ok(())
}

/// Substitui este processo pelo agent-browser, com o ambiente isolado do plugin.
fn browser(args: Vec<String>) -> Result<()> {
    let (engine, args) = match args.first().map(String::as_str) {
        Some("chromium" | "chrome") => (Some("chrome"), &args[1..]),
        Some("obscura") => (Some("obscura"), &args[1..]),
        _ => (None, &args[..]),
    };
    // Sessão de visitante: sem os logins salvos.
    let (guest, args) = match args.first().map(String::as_str) {
        Some("--guest") => (true, &args[1..]),
        _ => (false, args),
    };
    let run = Client::connect()?.call(
        "official.env",
        json!({"action": args.first(), "engine": engine, "guest": guest}),
    )?;
    let mut command = std::process::Command::new(run["binary"].as_str().unwrap_or_default());
    for (key, value) in run["env"].as_object().into_iter().flatten() {
        command.env(key, value.as_str().unwrap_or_default());
    }
    // O Obscura bloqueia endereços locais; libera só quando o pedido é um deles.
    if allows_local_navigation(args) {
        command.env("OBSCURA_ALLOW_PRIVATE_NETWORK", "1");
    }
    command.args(args);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        Err(command.exec().into())
    }
    // Sem `exec` no Windows: espera o navegador e repassa o código de saída.
    #[cfg(windows)]
    {
        let status = command.status()?;
        std::process::exit(status.code().unwrap_or(1));
    }
}

fn allows_local_navigation(args: &[String]) -> bool {
    args.first().is_some_and(|arg| arg == "open")
        && args.get(1).is_some_and(|url| is_loopback(url))
        && args.len() == 2
}

fn is_loopback(url: &str) -> bool {
    url::Url::parse(url).ok().is_some_and(|url| {
        matches!(url.scheme(), "http" | "https")
            && matches!(url.host_str(), Some("127.0.0.1" | "localhost"))
    })
}

fn field(value: &Value, key: &str) -> String {
    clean(value[key].as_str().unwrap_or_default())
}

fn items<'a>(value: &'a Value, key: &str) -> impl Iterator<Item = &'a Value> {
    value[key].as_array().into_iter().flatten()
}

fn terminal_line(terminal: &Value) -> String {
    let exit = terminal["exit_code"]
        .as_u64()
        .map(|code| trf!(" (saiu com {code})", " (exited with {code})"))
        .unwrap_or_default();
    format!(
        "{}\t{}\t{}{exit}\t{}",
        field(terminal, "id"),
        field(terminal, "state"),
        field(terminal, "title"),
        field(terminal, "cwd")
    )
}

fn tree(all: &Value) -> Vec<String> {
    let mut lines = Vec::new();
    for project in items(all, "projects") {
        lines.push(format!(
            "{}\t{}\t{}",
            field(project, "id"),
            field(project, "name"),
            field(project, "root_path")
        ));
        for workspace in items(all, "workspaces").filter(|w| w["project_id"] == project["id"]) {
            lines.push(format!(
                "  {}\t{}\t{}",
                field(workspace, "id"),
                field(workspace, "name"),
                field(workspace, "branch")
            ));
            for terminal in items(all, "terminals").filter(|t| t["workspace_id"] == workspace["id"])
            {
                lines.push(format!("    {}", terminal_line(terminal)));
            }
        }
    }
    lines.extend(
        items(all, "terminals")
            .filter(|t| t["workspace_id"].is_null())
            .map(terminal_line),
    );
    lines
}

fn format_plugin_list(list: &Value) -> Vec<String> {
    list.as_array()
        .into_iter()
        .flatten()
        .map(|p| {
            let base = format!(
                "{} ({}) — {}",
                field(p, "id"),
                field(p, "state"),
                field(p, "name")
            );
            match p["error"].as_str().filter(|s| !s.is_empty()) {
                Some(err) => format!("{base} — erro: {}", clean(err)),
                None => base,
            }
        })
        .collect()
}

/// Títulos vêm de programas: caracteres de controle não chegam ao terminal.
fn clean(text: &str) -> String {
    text.chars().filter(|c| !c.is_control()).collect()
}

#[cfg(test)]
mod browser_tests {
    use super::{allows_local_navigation, is_loopback};

    #[test]
    fn only_local_addresses_unlock_the_private_network() {
        assert!(is_loopback("http://127.0.0.1:8000/a.html"));
        assert!(is_loopback("http://localhost/x"));
        assert!(!is_loopback("http://localhost.evil.com/"));
        assert!(!is_loopback("http://127.0.0.1@evil.com/"));
        assert!(!is_loopback("http://localhost:80@192.168.1.1/"));
        assert!(!is_loopback("https://example.com/?u=http://localhost"));
        assert!(!allows_local_navigation(&[
            "open".into(),
            "https://example.com".into(),
            "http://localhost".into()
        ]));
        assert!(allows_local_navigation(&[
            "open".into(),
            "http://localhost".into()
        ]));
    }
}
