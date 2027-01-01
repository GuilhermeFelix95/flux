//! Prova do controle real: abre o portal, captura a tela e move o mouse, sem clicar.

#[cfg(target_os = "linux")]
fn main() -> anyhow::Result<()> {
    use flux_computer::Desktop;
    use std::time::Duration;

    async_io::block_on(async {
        let (desktop, token) = Desktop::open(None).await?;
        println!("monitores: {:?}", desktop.monitors());
        println!("token para não perguntar de novo: {}", token.is_some());
        let png = desktop.screenshot().await?;
        let side = |at: usize| u32::from_be_bytes([png[at], png[at + 1], png[at + 2], png[at + 3]]);
        println!("captura: {}x{}, {} bytes", side(16), side(20), png.len());
        let monitor = desktop.monitors()[0].clone();
        for (fx, fy) in [(0.25, 0.25), (0.75, 0.75), (0.5, 0.5)] {
            let x = f64::from(monitor.x) + f64::from(monitor.width) * fx;
            let y = f64::from(monitor.y) + f64::from(monitor.height) * fy;
            desktop.move_to(x, y).await?;
            async_io::Timer::after(Duration::from_millis(600)).await;
        }
        desktop.close().await
    })
}

#[cfg(not(target_os = "linux"))]
fn main() {}
