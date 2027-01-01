//! Prova no desktop real: reabrir um app traz a mesma janela e diz que ela já existia.
//! Fecha no fim só a Calculadora que ela mesma abriu.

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
    fn calculators(windows: &[(String, String)]) -> usize {
        windows
            .iter()
            .filter(|(app, _)| app == "gnome-calculator")
            .count()
    }

    async_io::block_on(async {
        let saved = std::env::temp_dir().join("flux-computer-probe-token");
        let token = std::fs::read_to_string(&saved).ok();
        let (mut desktop, token) = Desktop::open(token.as_deref()).await?;
        if let Some(token) = token {
            std::fs::write(&saved, token)?;
        }
        let before = calculators(&desktop.windows().await);
        for app in ["Calculadora", "Editor de Texto", "Calculadora"] {
            let opened = run(&mut desktop, Action::Open { app: app.into() }).await?;
            let first = opened.lines().next().unwrap_or_default();
            let now = calculators(&desktop.windows().await);
            println!("{first} | calculadoras: {before} -> {now}");
        }
        if before == 0 {
            run(
                &mut desktop,
                Action::Key {
                    keys: "alt+f4".into(),
                },
            )
            .await?;
            println!("fechada a que a prova abriu");
        }
        desktop.close().await
    })
}

#[cfg(not(target_os = "linux"))]
fn main() {}
