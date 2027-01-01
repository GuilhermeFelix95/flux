//! Prova da acessibilidade: lê a janela ativa e mostra só a contagem por tipo.

#[cfg(target_os = "linux")]
fn main() -> anyhow::Result<()> {
    async_io::block_on(async {
        let started = std::time::Instant::now();
        let list = flux_computer::active_window_elements().await?;
        let mut roles = std::collections::BTreeMap::new();
        for line in list.lines().filter(|line| line.starts_with('[')) {
            let role = line.split_once("] ").map_or("", |(_, rest)| rest);
            let role = role.split(" \"").next().unwrap_or("");
            *roles.entry(role.to_owned()).or_insert(0) += 1;
        }
        println!("{}", list.lines().next().unwrap_or_default());
        println!("{roles:?} em {:?}", started.elapsed());
        Ok(())
    })
}

#[cfg(not(target_os = "linux"))]
fn main() {}
