//! Prova da acessibilidade na Calculadora em primeiro plano: aciona 7 + 5 = sem mouse.

#[cfg(target_os = "linux")]
fn main() -> anyhow::Result<()> {
    async_io::block_on(async {
        let mut elements = flux_computer::Elements::open().await?;
        flux_computer::open_app("calculadora")?;
        async_io::Timer::after(std::time::Duration::from_secs(3)).await;
        let list = elements.list().await?;
        anyhow::ensure!(
            list.contains("Calculadora"),
            "a Calculadora não está na frente: {list}"
        );
        println!("{} linhas", list.lines().count());
        for key in ["C", "7", "+", "5", "="] {
            let wanted = format!("\"{key}\"");
            let id = list
                .lines()
                .find(|line| line.contains("button") && line.contains(&wanted))
                .and_then(|line| line.strip_prefix('[')?.split_once(']')?.0.parse().ok());
            elements
                .press(id.ok_or_else(|| anyhow::anyhow!("sem botão {key}"))?)
                .await?;
        }
        async_io::Timer::after(std::time::Duration::from_secs(1)).await;
        for line in elements
            .list()
            .await?
            .lines()
            .filter(|l| l.contains(" = \"") || l.starts_with("texto"))
        {
            println!("{line}");
        }
        Ok(())
    })
}

#[cfg(not(target_os = "linux"))]
fn main() {}
