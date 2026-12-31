//! `flux agent …`: atender o Flux, entrar na conta e rodar o SDK pelo terminal.

use std::io::{BufRead, IsTerminal, Write};

use anyhow::{Context, Result, bail, ensure};
use flux_protocol::{tr, trf};

use crate::{Agent, Api, Approver, Auth, Event, Options, acp, auth, oauth};

const USAGE: &str = "flux agent <login [chatgpt|key] | logout | status | run <pedido> | acp>";

fn line() -> Result<String> {
    let mut line = String::new();
    std::io::stdin().lock().read_line(&mut line)?;
    Ok(line.trim().to_owned())
}

/// A chave não aparece na tela nem vai na linha de comando.
fn secret() -> Result<String> {
    let hide = std::io::stdin().is_terminal() && cfg!(unix);
    let echo = |on: &str| {
        let _ = std::process::Command::new("stty").arg(on).status();
    };
    if hide {
        echo("-echo");
    }
    let value = line();
    if hide {
        echo("echo");
        println!();
    }
    value
}

async fn login(method: Option<&str>) -> Result<()> {
    let method = match method {
        Some(method) => method.to_owned(),
        None => {
            println!(
                "{}",
                tr!(
                    "Como conectar o Flux experimental?\n  1) Assinatura do ChatGPT (abre o navegador)\n  2) Chave de API da OpenAI",
                    "How do you want to connect Flux experimental?\n  1) ChatGPT subscription (opens the browser)\n  2) OpenAI API key"
                )
            );
            line()?
        }
    };
    match method.as_str() {
        "1" | "chatgpt" => {
            oauth::login(&auth::home(), &mut |url| {
                println!(
                    "{}\n{url}",
                    tr!(
                        "Autorize no navegador. Se ele não abrir, use este endereço:",
                        "Authorize in the browser. If it does not open, use this address:"
                    )
                );
            })
            .await?;
        }
        "2" | "key" => {
            print!("{}", tr!("Chave de API: ", "API key: "));
            std::io::stdout().flush()?;
            let credential = Auth::api_key(secret()?);
            // Confere antes de gravar.
            Api::new(credential.clone())?.models().await?;
            credential.save(&auth::auth_file())?;
        }
        _ => bail!(USAGE),
    }
    println!("{}", tr!("Conectado.", "Connected."));
    Ok(())
}

struct Ask;

impl Approver for Ask {
    async fn approve(&self, _: &str, title: &str, _: &str) -> bool {
        eprint!("\n{} {title}? [y/N] ", tr!("Permitir", "Allow"));
        matches!(line().as_deref(), Ok("y" | "s"))
    }
}

async fn run(prompt: String) -> Result<()> {
    ensure!(!prompt.is_empty(), USAGE);
    let path = auth::auth_file();
    let credential = Auth::load(&path)?.context(tr!(
        "não conectado: rode `flux agent login`",
        "not connected: run `flux agent login`"
    ))?;
    let mut api = Api::new(credential)?.persist_to(path);
    let model = match std::env::var("FLUX_AGENT_MODEL") {
        Ok(model) => model,
        Err(_) => api
            .models()
            .await?
            .first()
            .context("nenhum modelo disponível")?
            .id
            .clone(),
    };
    let mut agent = Agent::with_api(api, Options::new(model, std::env::current_dir()?));
    agent
        .run(&prompt, &Ask, &mut |event| match event {
            Event::Text(text) => {
                print!("{text}");
                let _ = std::io::stdout().flush();
            }
            Event::ToolStarted { title, .. } => eprintln!("\n· {title}"),
            Event::Notice(text) => eprintln!("\n{text}"),
            _ => {}
        })
        .await?;
    let usage = agent.usage();
    let (input, cached, output) = (usage.input, usage.cached, usage.output);
    eprintln!(
        "\n{}",
        trf!(
            "tokens: {input} de entrada ({cached} do cache), {output} de saída",
            "tokens: {input} input ({cached} cached), {output} output"
        )
    );
    Ok(())
}

pub fn main(args: &[String]) -> Result<()> {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    runtime.block_on(async {
        match args.as_slice() {
            ["acp"] => acp::serve().await,
            ["login"] => login(None).await,
            ["login", method] => login(Some(method)).await,
            ["logout"] => match std::fs::remove_file(auth::auth_file()) {
                Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error.into()),
                _ => Ok(()),
            },
            ["status"] => {
                println!(
                    "{}",
                    match Auth::load(&auth::auth_file())? {
                        Some(Auth::ApiKey { .. }) => tr!("chave de API", "API key").to_owned(),
                        Some(Auth::Chatgpt { email, .. }) => format!("ChatGPT {email}"),
                        None => tr!("não conectado", "not connected").to_owned(),
                    }
                );
                Ok(())
            }
            ["run", rest @ ..] => run(rest.join(" ")).await,
            _ => bail!(USAGE),
        }
    })
}
