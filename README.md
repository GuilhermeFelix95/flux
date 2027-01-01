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
- **Primeiro acesso guiado:** idioma e tema, agentes e pasta do projeto.
- **Plugins**, navegador embutido, memória, cofre de credenciais e ditado por voz.
- **Flux experimental:** agente próprio, também disponível como SDK
  ([documentação](docs/flux-agent.md)).

## Instalar

Baixe em [Releases](https://github.com/GuilhermeFelix95/flux/releases/latest) o instalador do
seu sistema e o `.sha256` dele.

| Sistema | Arquivo | Estado |
| --- | --- | --- |
| Linux amd64, glibc 2.43 ou mais nova | `.deb` | estável |
| macOS em Apple Silicon | `_arm64.dmg` | **beta**, ainda não testado em um Mac |
| Windows 10 e 11 x64 | `_x64-setup.exe` | **beta** |

### Linux

```bash
sha256sum -c flux-ade_*.deb.sha256
sudo apt install ./flux-ade_*.deb
```

Detalhes, requisitos e nomes dos executáveis: [docs/linux.md](docs/linux.md).

### macOS (beta)

Abra o `.dmg` e arraste o Flux para **Aplicativos**. O app não é assinado pela Apple: se o
macOS bloquear a abertura, libere em **Ajustes do Sistema → Privacidade e Segurança**.
Para conferir o download: `shasum -a 256 -c flux-ade_*.dmg.sha256`.

### Windows (beta)

Execute o instalador; ele instala só para o seu usuário, sem pedir administrador. Como não é
assinado, o SmartScreen avisa: **Mais informações → Executar assim mesmo**. É preciso ter o
[Git](https://git-scm.com/download/win) instalado. Para conferir o download, compare o
resultado de `Get-FileHash <arquivo>` com o conteúdo do `.sha256`.

### O que muda no macOS e no Windows

Só no Linux, por enquanto:

- instalar e atualizar agentes pelo próprio Flux;
- cofre de credenciais, navegador embutido e ditado por voz;
- atualização pelo app (nos outros sistemas, baixe a versão nova em Releases).

No Windows também não há notificações do sistema.

Instale os agentes por fora; o Flux os encontra. Claude Code e Codex precisam, além da CLI, do
adaptador ACP, instalado com o npm:

```bash
npm install -g @agentclientprotocol/claude-agent-acp
npm install -g @agentclientprotocol/codex-acp
```

### Estável ou beta (Linux)

Em **Configurações → Atualizações** você escolhe o canal. O **estável** recebe só versões sem
sufixo (`1.0.0`); o **beta** recebe também as experimentais (`1.1.0-beta.1`), mais cedo.

## Desenvolver

```bash
cargo build --workspace
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
```

Os comandos acima são para Linux. Empacotamento de cada sistema:
[docs/plataformas.md](docs/plataformas.md).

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
