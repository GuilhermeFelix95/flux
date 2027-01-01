//! Prova de ponta a ponta no desktop real: digita no editor, abre apps e lê o resultado.
//! Só digita se o Editor estiver mesmo na frente. Guarda o token para não repetir o diálogo.

#[cfg(target_os = "linux")]
fn main() -> anyhow::Result<()> {
    use flux_computer::{Action, Desktop, Outcome};
    use std::sync::atomic::AtomicBool;

    async fn run(desktop: &mut Desktop, action: Action) -> anyhow::Result<String> {
        let stop = AtomicBool::new(false);
        Ok(match desktop.perform(&action, &stop).await? {
            Outcome::Listed(text) => text,
            _ => "feito".into(),
        })
    }
    let first = |text: &str| text.lines().take(2).collect::<Vec<_>>().join(" | ");

    async_io::block_on(async {
        let saved = std::env::temp_dir().join("flux-computer-probe-token");
        let token = std::fs::read_to_string(&saved).ok();
        let (mut desktop, token) = Desktop::open(token.as_deref()).await?;
        if let Some(token) = token {
            std::fs::write(&saved, token)?;
        }
        let opened = run(
            &mut desktop,
            Action::Open {
                app: "Editor de Texto".into(),
            },
        )
        .await?;
        println!("abrir editor: {}", first(&opened));
        anyhow::ensure!(
            opened.contains("gnome-text-editor"),
            "o editor não veio para a frente"
        );
        run(
            &mut desktop,
            Action::Key {
                keys: "ctrl+n".into(),
            },
        )
        .await?;
        run(&mut desktop, Action::Wait { ms: 1000 }).await?;
        let text = "ç ã é € @ # & \"aspas\" áàâãéêíóôõúÁÉÕ\nsegunda linha".to_owned();
        println!(
            "digitar: {}",
            run(&mut desktop, Action::Type { text }).await?
        );
        run(&mut desktop, Action::Wait { ms: 800 }).await?;
        let list = run(&mut desktop, Action::Elements).await?;
        for line in list.lines().filter(|line| line.contains("segunda linha")) {
            println!("editor: {line}");
        }

        let opened = run(
            &mut desktop,
            Action::Open {
                app: "Configurações".into(),
            },
        )
        .await?;
        println!("abrir configurações: {}", first(&opened));
        if let Some(id) = opened
            .lines()
            .find(|line| line.contains("\"Sistema\""))
            .and_then(|line| line.strip_prefix('[')?.split_once(']')?.0.parse().ok())
        {
            println!(
                "acionar Sistema: {:?}",
                run(&mut desktop, Action::Press { element: id }).await
            );
            run(&mut desktop, Action::Wait { ms: 1000 }).await?;
            let list = run(&mut desktop, Action::Elements).await?;
            println!(
                "depois: {}",
                list.lines().filter(|l| l.contains("Sobre")).count()
            );
        } else {
            println!("sem item Sistema na lista");
        }

        for app in ["Navegador", "Editor de Texto"] {
            let opened = run(&mut desktop, Action::Open { app: app.into() }).await?;
            println!("abrir {app}: {}", first(&opened));
        }
        desktop.close().await
    })
}

#[cfg(not(target_os = "linux"))]
fn main() {}
