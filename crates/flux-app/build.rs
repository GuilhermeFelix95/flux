//! Separa do CHANGELOG só a seção da versão compilada: é o que o app mostra em Atualizações.

use std::{env, fs, path::Path};

fn main() {
    let changelog = "../../CHANGELOG.md";
    println!("cargo::rerun-if-changed={changelog}");
    let title = format!("## {}", env::var("CARGO_PKG_VERSION").unwrap_or_default());
    let text = fs::read_to_string(changelog).unwrap_or_default();
    let mut lines = text.lines();
    let section: Vec<&str> = match lines.find(|line| line.trim_end() == title) {
        Some(_) => lines.take_while(|line| !line.starts_with("## ")).collect(),
        None => Vec::new(),
    };
    let out = env::var_os("OUT_DIR").expect("cargo define OUT_DIR");
    fs::write(Path::new(&out).join("notas.md"), section.join("\n")).expect("gravar as notas");
}
