# Flux

[![CI](https://github.com/GuilhermeFelix95/flux/actions/workflows/ci.yml/badge.svg)](https://github.com/GuilhermeFelix95/flux/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/GuilhermeFelix95/flux)](https://github.com/GuilhermeFelix95/flux/releases/latest)
[![Licença](https://img.shields.io/badge/licen%C3%A7a-Apache--2.0-blue)](LICENSE)

Ambiente de desenvolvimento para rodar agentes de código, em um aplicativo nativo de desktop
(Rust + GPUI, sem Electron).

## O que faz

- **Conversas com agentes** (ACP) e **terminal** lado a lado, em até quatro painéis.
- **Checkpoint por turno:** cada resposta do agente vira um ponto no Git que pode ser inspecionado e revertido.
- **Daemon persistente:** os agentes continuam trabalhando com a janela fechada.
- **Subagentes, branches e worktrees**, revisão de alterações, pull requests e CI.
- **Atalhos na mensagem:** `!` chama um modelo, `@` comandos e skills, `$` plugins, `#` projetos.
- **Plugins**, navegador embutido, memória, cofre de credenciais e ditado por voz.
- **Flux experimental:** agente próprio, também disponível como SDK
  ([documentação](docs/flux-agent.md)).

## Instalar (Linux)

O pacote `.deb` (amd64, glibc 2.43 ou mais nova) e o `.sha256` dele estão em
[Releases](https://github.com/GuilhermeFelix95/flux/releases/latest).

```bash
sha256sum -c flux-ade_*.deb.sha256
sudo apt install ./flux-ade_*.deb
```

Detalhes, requisitos e nomes dos executáveis: [docs/linux.md](docs/linux.md).

### Estável ou beta

Em **Configurações → Atualizações** você escolhe o canal. O **estável** recebe só versões sem
sufixo (`1.0.0`); o **beta** recebe também as experimentais (`1.1.0-beta.1`), mais cedo.

## Desenvolver

```bash
cargo build --workspace
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
```

| Pasta | Conteúdo |
| --- | --- |
| `crates/flux-app` | interface desktop |
| `crates/flux-daemon` | serviço local: agentes, terminais, Git, plugins |
| `crates/flux-cli` | linha de comando e servidor MCP dos agentes |
| `crates/flux-agent` | SDK do agente próprio |
| `crates/flux-protocol`, `crates/flux-client` | protocolo e cliente do daemon |
| `specs/` | arquitetura, regras e protocolo |

Mais em [docs/desenvolvimento.md](docs/desenvolvimento.md) e [docs/plugins.md](docs/plugins.md).

## Contribuir

Pull requests são bem-vindos: leia [CONTRIBUTING.md](CONTRIBUTING.md) e o
[código de conduta](CODE_OF_CONDUCT.md). Falhas de segurança vão em privado, como explica
[SECURITY.md](SECURITY.md).

## Licença

[Apache 2.0](LICENSE). Dependências de terceiros em [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).
