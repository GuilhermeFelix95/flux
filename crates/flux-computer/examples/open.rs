//! Prova do "abrir app": abre cada nome dado e mostra a janela que ficou em foco.

#[cfg(target_os = "linux")]
fn main() -> anyhow::Result<()> {
    async_io::block_on(async {
        let mut elements = flux_computer::Elements::open().await?;
        for name in std::env::args().skip(1) {
            let opened = flux_computer::open_app(&name);
            async_io::Timer::after(std::time::Duration::from_secs(3)).await;
            let front = elements.list().await.unwrap_or_else(|e| e.to_string());
            let front = front.lines().next().unwrap_or_default().to_owned();
            match opened {
                Ok(title) => println!("{name} -> {title} | {front}"),
                Err(error) => println!("{name} -> erro: {error}"),
            }
        }
        Ok(())
    })
}

#[cfg(not(target_os = "linux"))]
fn main() {}
