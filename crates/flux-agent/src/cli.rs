//! `flux agent …`: atender o Flux, entrar na conta e rodar o SDK pelo terminal.

use std::io::{BufRead, IsTerminal, Write};

use anyhow::{Context, Result, bail, ensure};
use flux_protocol::{tr, trf};

use crate::{Agent, AllowAll, Api, Approver, Auth, Event, McpServer, Options, acp, auth, oauth};

const USAGE: &str = "flux agent <login [chatgpt | key [openai|opencode|opencode-go|openkodo|openrouter|custom URL]] | logout | status | run [--yes] [--flux-tools] <pedido> | acp>";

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

/// O modelo escolhido é de um provedor: trocar de provedor limpa a escolha.
fn forget_model(provider: &str) {
    let same = Auth::load(&auth::auth_file())
        .ok()
        .flatten()
        .is_some_and(|old| old.provider() == provider);
    if !same {
        let _ = std::fs::remove_file(auth::home().join("model"));
    }
}

async fn login(method: Option<&str>, provider: &str, base_url: &str) -> Result<()> {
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
            forget_model("openai");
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
            print!(
                "{}",
                tr!(
                    "Cole a chave de API e aperte Enter (ela não aparece na tela): ",
                    "Paste the API key and press Enter (it is not shown): "
                )
            );
            std::io::stdout().flush()?;
            let key = secret()?;
            ensure!(
                !key.is_empty(),
                tr!("nenhuma chave recebida", "no key received")
            );
            println!(
                "{} {} {}",
                tr!("Recebida:", "Received:"),
                key.chars().count(),
                tr!("caracteres. Conferindo…", "characters. Checking…")
            );
            let credential = Auth::provider_key(key, provider, base_url)?;
            // Confere antes de gravar.
            Api::new(credential.clone())?.check_key().await?;
            forget_model(provider);
            credential.save(&auth::auth_file())?;
        }
        _ => bail!(USAGE),
    }
    println!("{}", tr!("Conectado.", "Connected."));
    Ok(())
}

struct Ask;

/// `FLUX_AGENT_MODEL` e `FLUX_AGENT_EFFORT` escolhem o modelo do `run`.
fn setting(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.is_empty())
}

impl Approver for Ask {
    async fn approve(&self, _: &str, title: &str, _: &str) -> bool {
        eprint!("\n{} {title}? [y/N] ", tr!("Permitir", "Allow"));
        matches!(line().as_deref(), Ok("y" | "s"))
    }
}

async fn run(args: &[&str]) -> Result<()> {
    // `--yes` aprova tudo: só para pastas descartáveis.
    let (yes, args) = match args {
        ["--yes", rest @ ..] => (true, rest),
        _ => (false, args),
    };
    let (flux_tools, words) = match args {
        ["--flux-tools", rest @ ..] => (true, rest),
        _ => (false, args),
    };
    let prompt = words.join(" ");
    ensure!(!prompt.is_empty(), USAGE);
    let path = auth::auth_file();
    let credential = Auth::load(&path)?.context(tr!(
        "não conectado: rode `flux agent login`",
        "not connected: run `flux agent login`"
    ))?;
    let mut api = Api::new(credential)?.persist_to(path);
    let model = match auth::chosen_model() {
        Some(model) => model,
        None => {
            let ids: Vec<String> = api.models().await?.into_iter().map(|m| m.id).collect();
            bail!(
                "{} FLUX_AGENT_MODEL: {}",
                tr!("escolha o modelo em", "pick the model in"),
                ids.join(", ")
            );
        }
    };
    let mut options = Options::new(model, std::env::current_dir()?);
    options.effort = setting("FLUX_AGENT_EFFORT");
    let mut agent = Agent::with_api(api, options);
    if flux_tools {
        agent
            .connect(&McpServer {
                name: "flux".into(),
                command: std::env::current_exe()?,
                args: ["mcp", "--thread", "cli"].map(String::from).to_vec(),
                env: Default::default(),
            })
            .await?;
    }
    // `FLUX_AGENT_TRACE=1` mostra o cache pedido a pedido.
    let trace = setting("FLUX_AGENT_TRACE").is_some();
    let mut before = (0, 0);
    let mut show = |event: Event| match event {
        Event::Context { total, .. } if trace => {
            let input = total.input - before.0;
            let cached = total.cached - before.1;
            eprintln!("request: input={input} cached={cached}");
            before = (total.input, total.cached);
        }
        Event::Text(text) => {
            print!("{text}");
            let _ = std::io::stdout().flush();
        }
        Event::ToolStarted { title, .. } => eprintln!("\n· {title}"),
        Event::Notice(text) => eprintln!("\n{text}"),
        _ => {}
    };
    if yes {
        agent.run(&prompt, &AllowAll, &mut show).await?;
    } else {
        agent.run(&prompt, &Ask, &mut show).await?;
    }
    let usage = agent.usage();
    let (input, cached, output) = (usage.input, usage.cached, usage.output);
    let requests = usage.requests;
    eprintln!("\nusage: input={input} cached={cached} output={output} requests={requests}");
    eprintln!(
        "{}",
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
            ["login"] => login(None, "openai", "").await,
            ["login", method] => login(Some(method), "openai", "").await,
            ["login", method, provider] => login(Some(method), provider, "").await,
            ["login", method, provider, url] => login(Some(method), provider, url).await,
            ["logout"] => match std::fs::remove_file(auth::auth_file()) {
                Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error.into()),
                _ => Ok(()),
            },
            ["status"] => {
                println!(
                    "{}",
                    match Auth::load(&auth::auth_file())? {
                        Some(Auth::ApiKey { provider, .. }) => {
                            format!("{} ({provider})", tr!("chave de API", "API key"))
                        }
                        Some(Auth::Chatgpt { email, .. }) => format!("ChatGPT {email}"),
                        None => tr!("não conectado", "not connected").to_owned(),
                    }
                );
                Ok(())
            }
            ["run", rest @ ..] => run(rest).await,
            _ => bail!(USAGE),
        }
    })
}
