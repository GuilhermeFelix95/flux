# Flux

Ambiente de desenvolvimento para rodar agentes de código, em um aplicativo nativo de desktop (Rust + GPUI, sem Electron).

- **Conversas com agentes** (ACP) e **terminal** lado a lado, com o provedor e o modelo à sua escolha.
- **Checkpoint por turno:** cada resposta do agente vira um ponto no Git que pode ser inspecionado e revertido.
- **Daemon persistente:** os agentes continuam trabalhando com a janela fechada.
- **Subagentes, branches e worktrees**, revisão de alterações, pull requests e CI.
- **Plugins**, navegador embutido, memória, cofre de credenciais e ditado por voz.

## Instalar (Linux)

O pacote `.deb` (amd64, glibc 2.43 ou mais nova) e o `.sha256` dele estão em [Releases](https://github.com/GuilhermeFelix95/flux/releases).

```bash
sha256sum -c flux-ade_*.deb.sha256
sudo apt install ./flux-ade_*.deb
```

Detalhes, requisitos e nomes dos executáveis: [docs/linux.md](docs/linux.md).

## Desenvolver

```bash
cargo build --workspace
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test -p flux-app -p flux-daemon -p flux-cli --locked
```

| Pasta | Conteúdo |
| --- | --- |
| `crates/flux-app` | interface desktop |
| `crates/flux-daemon` | serviço local: agentes, terminais, Git, plugins |
| `crates/flux-cli` | linha de comando e servidor MCP dos agentes |
| `crates/flux-protocol`, `crates/flux-client` | protocolo e cliente do daemon |
| `specs/` | arquitetura, regras e protocolo |

Mais em [docs/desenvolvimento.md](docs/desenvolvimento.md) e [docs/plugins.md](docs/plugins.md).

## Licença

[Apache 2.0](LICENSE). Dependências de terceiros em [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).
