//! Prova no Windows, com o Bloco de Notas já aberto em primeiro plano: captura, clica,
//! digita, copia o texto e lê os elementos. Use só em máquina descartável.

#[cfg(windows)]
fn main() -> anyhow::Result<()> {
    use flux_computer::{Action, Desktop, Outcome};
    use std::sync::atomic::AtomicBool;

    async_io::block_on(async {
        let stop = AtomicBool::new(false);
        let (mut desktop, _) = Desktop::open(None).await?;
        let Outcome::Seen(view) = desktop.perform(&Action::Screenshot, &stop).await? else {
            anyhow::bail!("sem captura");
        };
        println!("captura: {}x{}", view.width, view.height);
        std::fs::create_dir_all("dist/computer")?;
        std::fs::write("dist/computer/antes.png", &view.png)?;
        let (x, y) = (f64::from(view.width) / 2.0, f64::from(view.height) / 2.0);
        for action in [
            Action::Click {
                x,
                y,
                button: Default::default(),
                count: 1,
            },
            Action::Type {
                text: "flux computer ção €".into(),
            },
            Action::Key {
                keys: "ctrl+a".into(),
            },
            Action::Key {
                keys: "ctrl+c".into(),
            },
            Action::Wait { ms: 1000 },
        ] {
            desktop.perform(&action, &stop).await?;
        }
        if let Outcome::Seen(view) = desktop.perform(&Action::Screenshot, &stop).await? {
            std::fs::write("dist/computer/depois.png", &view.png)?;
        }
        match desktop.perform(&Action::Elements, &stop).await? {
            Outcome::Listed(list) => println!("{list}"),
            _ => anyhow::bail!("sem elementos"),
        }
        Ok(())
    })
}

#[cfg(not(windows))]
fn main() {}
