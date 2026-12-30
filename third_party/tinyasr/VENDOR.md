# Cópia do TinyASR

Origem: <https://github.com/dkaraush/tinyasr>, revisão `c2e03f26442ab2e4b9e14c3919a85eede2f86d84`, Apache-2.0.

Só o código: o repositório original tem 3,3 GB de modelos e histórico, que iam para o
cache do CI e estouravam o limite. O app baixa o modelo em tempo de execução.
O código não foi alterado; do `Cargo.toml` saiu apenas o `[profile.release]`.

Para atualizar, copie `src/`, `include/`, `Cargo.toml`, `LICENSE` e `README.md` da nova
revisão e ajuste a revisão aqui e em `THIRD_PARTY_NOTICES.md`.
