//! Prova do atalho global: registra e avisa quando for apertado.

fn main() -> anyhow::Result<()> {
    async_io::block_on(flux_computer::on_stop_shortcut(|| {
        println!("atalho {} recebido", flux_computer::STOP_SHORTCUT);
        std::process::exit(0);
    }))
}
