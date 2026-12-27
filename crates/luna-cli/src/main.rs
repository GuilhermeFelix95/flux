mod attach;
mod client;

use std::io::IsTerminal;

use anyhow::{Result, ensure};
use clap::{Parser, Subcommand};
use serde_json::{Value, json};

use client::Client;

#[derive(Parser)]
#[command(name = "luna", version, about = "Controle do daemon da Luna")]
struct Cli {
    /// Saída em JSON.
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Inicia, para ou consulta o daemon.
    #[command(subcommand)]
    Daemon(DaemonCommand),
    /// Lista os terminais.
    Ls,
    /// Conecta este terminal a um bloco (Ctrl+] sai).
    Attach { id: String },
    /// Abre um bloco de terminal; sem comando, abre o shell.
    Run {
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

fn main() -> Result<()> {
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
            let list = Client::connect()?.call("terminal.list", json!({}))?;
            let lines: Vec<String> = list
                .as_array()
                .into_iter()
                .flatten()
                .map(|t| {
                    let text = |key: &str| clean(t[key].as_str().unwrap_or_default());
                    let exit = t["exit_code"]
                        .as_u64()
                        .map(|code| format!(" (saiu com {code})"))
                        .unwrap_or_default();
                    format!(
                        "{}\t{}\t{}{exit}\t{}",
                        text("id"),
                        text("state"),
                        text("title"),
                        text("cwd")
                    )
                })
                .collect();
            if cli.json {
                println!("{list}");
            } else if !lines.is_empty() {
                println!("{}", lines.join("\n"));
            }
        }
        Command::Attach { id } => {
            ensure!(!cli.json, "attach é interativo e não aceita --json");
            ensure!(
                std::io::stdin().is_terminal() && std::io::stdout().is_terminal(),
                "attach precisa de um terminal"
            );
            attach::attach(Client::connect()?, &id)?;
        }
        Command::Run { cwd, command } => {
            let cwd = std::path::absolute(cwd.unwrap_or(std::env::current_dir()?))?;
            let (cols, rows) = crossterm::terminal::size().unwrap_or((80, 24));
            let params = json!({"command": command, "cwd": cwd, "cols": cols, "rows": rows});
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
            print(&json!({}), "configuração recarregada".into());
        }
    }
    Ok(())
}

/// Títulos vêm de programas: caracteres de controle não chegam ao terminal.
fn clean(text: &str) -> String {
    text.chars().filter(|c| !c.is_control()).collect()
}
