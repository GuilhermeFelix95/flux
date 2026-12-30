# 00 — Arquitetura do Flux ADE

## 1. Visão geral

O **Flux ADE** é um Agentic Development Environment (ADE) desktop nativo para **Linux (X11 e Wayland como plataforma de primeira classe), macOS e Windows**, focado em velocidade real, baixo consumo de memória e extensibilidade total agnóstica de linguagem.

Licença alvo: **Apache-2.0** (alinhada ao ecossistema GPUI e ACP; arquivo `LICENSE` a ser confirmado no bootstrap do repositório).

### Referências de design e engenharia

| Referência | O que o Flux ADE adota | O que evita |
| --- | --- | --- |
| **Rexa ADE** (`rexa.sh`) | Orquestração paralela de agentes CLI, Git worktrees por tarefa, review unificado de diffs e PRs | Exclusividade macOS |
| **Rex** (Superlogical) | Daemon local desacoplado, emulação de terminal em camada única, re-attach instantâneo, modelo de **Blocks** e sinais `OSC 7501` | Core fechado |
| **T3 Code** (`pingdotgg/t3code`) | Chat estruturado via **ACP** (Agent Client Protocol) + provedores BYOS locais e checkpoints ocultos por turno | Runtime **Electron** / Node pesado |
| **Neovim + LSP/MCP** | Núcleo enxuto, extensibilidade total via plugins de confiança do usuário e protocolo JSON-RPC padronizado | VM de script única acoplada ao core |

### Metas técnicas

- **Zero Electron e zero WebView no núcleo**: sem Chromium, sem `gpui-wry`, sem WebKitGTK no Linux.
- **Renderização a 120 FPS**: GPU nativa via GPUI (Vulkan no Linux, Metal no macOS, DirectX 11 no Windows).
- **Sessões resilientes**: fechar a janela desktop não encerra PTYs, servidores de dev nem agentes em execução.
- **Extensibilidade irrestrita**: qualquer linguagem (TypeScript, Python, Go, Rust, C#, Bash) pode estender o app via **Flux Plugin Protocol (LPP)** e criar painéis nativos via **Block SDK**.
- **Orçamento de disco controlado**: `target/` de desenvolvimento ≤ **30 GB**; binário release final alvo de **20–45 MB**.

---

## 2. Diagrama de arquitetura

```mermaid
flowchart TB
  subgraph Clients["Clientes Locais"]
    App["flux-app (GPUI + gpui-component)"]
    Cli["flux-cli (binário flux)"]
  end

  subgraph Daemon["flux-daemon (Rust + Tokio)"]
    Rpc["RPC Server (JSON-RPC 2.0 length-prefixed)"]
    WsMgr["Workspace & Git Worktree Manager"]
    TermMgr["Terminal Engine (alacritty_terminal + PTY/ConPTY)"]
    AcpMgr["ACP Host (agent-client-protocol SDK)"]
    InboxMgr["Inbox & State Machine"]
    PluginHost["Plugin Host (LPP + Block SDK)"]
    Db["SQLite WAL (rusqlite bundled)"]
    ScrollLog["Scrollback Logs (append-only)"]
  end

  subgraph External["Processos Externos Isolados"]
    Agents["Agentes ACP / BYOS (Claude Code, Codex, OpenCode, Gemini CLI)"]
    Git["git CLI (sem shell)"]
    Plugins["Plugins LPP (TS, Python, Go, Rust, C#, Bash)"]
  end

  App <-->|"UDS 0600 / Named Pipe"| Rpc
  Cli <-->|"UDS 0600 / Named Pipe"| Rpc

  Rpc --> WsMgr
  Rpc --> TermMgr
  Rpc --> AcpMgr
  Rpc --> InboxMgr
  Rpc --> PluginHost

  WsMgr --> Git
  WsMgr --> Db
  TermMgr --> ScrollLog
  TermMgr --> InboxMgr
  AcpMgr <-->|"JSON-RPC stdio"| Agents
  AcpMgr --> InboxMgr
  AcpMgr --> Db
  PluginHost <-->|"NDJSON stdio"| Plugins
```

---

## 3. Estrutura do workspace Cargo

```text
flux-ade/
├── Cargo.toml                    # Workspace root + profiles otimizados para SSD/RAM
├── .cargo/
│   └── config.toml               # Linker mold via gcc (Linux; mold precisa estar no PATH)
├── specs/                        # Especificações e mockups visuais
│   ├── 00-architecture.md
│   ├── 01-domain-rules.md
│   ├── 02-api-and-protocols.md
│   ├── 03-database-and-storage.md
│   ├── 04-ui-design-system.md
│   ├── 05-roadmap-mvp.md
│   └── mockups/
│       └── flux.html
├── crates/
│   ├── flux-protocol/            # Tipos compartilhados: RPC, LPP, Block SDK (UiNode), estados e erros
│   ├── flux-client/              # Conexão IPC e auto-start do daemon (usada por app e CLI)
│   ├── flux-daemon/              # Daemon persistente, SQLite, alacritty_terminal, ACP, Git, Plugin Host
│   ├── flux-app/                 # UI desktop GPUI + gpui-component (altamente componentizada)
│   │   └── src/
│   │       ├── theme/            # Tokens de cor, tipografia, espaçamento (Dark/Light/temas)
│   │       ├── primitives/       # Átomos reutilizáveis (Dot, Button, Tab, Divider, Kbd, Scroll)
│   │       ├── components/       # Componentes de domínio (ApprovalBar, ToolRow, Composer, DiffLine)
│   │       ├── blocks/           # Blocos independentes (ChatBlock, TerminalBlock, PluginUiBlock)
│   │       ├── shell/            # Arranjos substituíveis (Navigation, Dock, Drawer, CommandPalette)
│   │       └── state/            # View-models imutáveis e ponte única de RPC com flux-daemon
│   └── flux-cli/                 # Binário `flux`: controle do daemon e automação (--json)
└── plugins/                      # Plugins oficiais (dogfooding 100% via LPP público)
    ├── github-pr/                # Criação e revisão de PRs (GitHub/GitLab via gh/glab ou API)
    ├── agent-cli-hooks/          # Hooks nativos para Claude Code, Codex e OpenCode
    └── usage-metrics/            # Painel de métricas de sessão, quotas e recursos do sistema
```

### Separação de responsabilidades entre crates

- **`flux-protocol`**: zero I/O, zero dependências pesadas (`serde`, `serde_json`, `uuid` apenas). Fonte única de verdade para contratos IPC, eventos e árvore `UiNode`.
- **`flux-daemon`**: não depende de GPUI. Pode compilar, testar e rodar headless em servidores ou CI sem bibliotecas gráficas.
- **`flux-app`**: cliente fino altamente componentizado (`theme/` → `primitives/` → `components/` → `blocks/` → `shell/`). Componentes visuais recebem snapshots/props imutáveis e emitem eventos tipados; apenas `state/` fala com `flux-daemon` via RPC local. Não acessa PTY, SQLite, `git` nem subprocessos de plugins diretamente.
- **`flux-cli`**: cliente fino síncrono/assíncrono para o mesmo socket IPC usado pelo `flux-app`.

---

## 4. Núcleo mínimo vs. plugins oficiais

A fronteira é estrita: tudo que não é fundação de execução, segurança, persistência ou UI estrutural nasce como plugin usando exatamente a mesma API pública (`LPP` + `Block SDK`) exposta ao usuário.

| Capacidade | Camada | Justificativa |
| --- | --- | --- |
| Daemon persistente, IPC local, auto-start | Núcleo (`flux-daemon`) | Ciclo de vida base e segurança do socket |
| Workspaces, Git worktrees opcionais e checkpoints | Núcleo (`flux-daemon`) | Isolamento paralelo de tarefas e reversão segura |
| Chat estruturado ACP + detecção BYOS | Núcleo (`flux-daemon` + `flux-app`) | Fluxo de primeira classe e cards de aprovação unificados |
| Terminal em camada única (`alacritty_terminal`) | Núcleo (`flux-daemon` + `flux-app`) | Baixa latência, re-attach instantâneo e parsing OSC |
| Diff viewer lado a lado e editor leve (Tree-sitter) | Núcleo (`flux-app`) | Review integrado sem depender de editor externo |
| Inbox / Notificações e máquina de estados | Núcleo (`flux-daemon` + `flux-app`) | Supervisão centralizada de múltiplos agentes |
| Dock livre, splits, Command Palette, temas base | Núcleo (`flux-app`) | Casca visual que hospeda blocos nativos e de plugins |
| Plugin Host (`LPP` + renderizador `UiNode` + blocos `tui`) | Núcleo (`flux-daemon` + `flux-app`) | Contrato para extensibilidade em qualquer linguagem |
| CLI `flux` (`ls`, `new`, `attach`, `run`, `plugin`, `config`) | Núcleo (`flux-cli`) | Controle scriptável e automação |
| Criação/revisão de Pull Requests (GitHub/GitLab) | Plugin oficial (`plugins/github-pr`) | Integração específica de plataforma |
| Hooks profundos de CLIs (Claude/Codex/OpenCode) | Plugin oficial (`plugins/agent-cli-hooks`) | Complemento opcional aos sinais OSC do núcleo |
| Painel de métricas de uso, quotas e recursos | Plugin oficial (`plugins/usage-metrics`) | Bloco visual declarativo substituível |
| Temas extras e keymaps personalizados | Plugins / `config.toml` | Customização total pelo usuário |

---

## 5. Estratégia de SSD (≤ 30 GB) e RAM (14 GiB)

Ambiente de desenvolvimento de referência: **123 GB livres no SSD** e **14 GiB RAM**. O usuário autorizou até **30 GB** controlados para build; a partir de **25 GB**, recomenda-se simular a poda com `scripts/target-prune.sh` antes de aplicar. Os guardrails abaixo evitam picos de memória no link.

### `Cargo.toml` (workspace root)

```toml
[profile.dev]
debug = "line-tables-only"
incremental = true

# Corta 40–60% do tamanho de target/ sem perder linhas em backtraces do nosso código
[profile.dev.package."*"]
debug = 0

[profile.release]
strip = true
lto = "thin"
codegen-units = 1
panic = "abort"
```

### `.cargo/config.toml`

```toml
[target.x86_64-unknown-linux-gnu]
rustflags = ["-C", "link-arg=-fuse-ld=mold"]
```

### Política de build e manutenção

1. **Dependências enxutas**: usar `default-features = false` em `gpui-component` (sem `webview`/`gpui-wry`) e habilitar apenas gramáticas Tree-sitter essenciais (ex.: Rust, TypeScript, JavaScript, Python, Go, JSON, TOML, Markdown, Bash).
2. **`CARGO_TARGET_DIR` único**: definir em variável de ambiente do usuário (ex.: `~/.cache/flux-cargo-target`) para que múltiplas Git worktrees compartilhem o mesmo cache de compilação em vez de duplicar `target/`.
3. **Limpeza incremental periódica**: a partir de 25 GB, simular com `scripts/target-prune.sh` (dry-run por padrão) e só aplicar com `--apply` depois de conferir a simulação, antes de atingir o teto de 30 GB.
4. **Builds `--release` no CI**: não manter `target/debug` e `target/release` simultâneos localmente; artefatos release saem do GitHub Actions.
5. **Reprodutibilidade de `gpui` / `gpui-component`**: fixar versões/revisões compatíveis no workspace (`Cargo.lock` versionado) e acompanhar Rust stable atualizado.

---

## 6. Empacotamento e distribuição cross-platform

| Plataforma | Backend GPU GPUI | IPC Daemon | Formatos de distribuição (CI) |
| --- | --- | --- | --- |
| **Linux** (first-class) | Vulkan (X11 e Wayland) | Unix Domain Socket (`0600`) | `.AppImage`, `.deb` (empacotar `flux-app`, `flux-daemon`, `flux`) |
| **macOS** | Metal | Unix Domain Socket (`0600`) | `.dmg` (universal ou arm64/x86_64) |
| **Windows** | DirectX 11 (+ ConPTY) | Named Pipe (DACL do usuário) | `.msi` |

- Os binários `flux-app`, `flux-daemon` e `flux` são distribuídos juntos no mesmo pacote.
- `.deb` local: `packaging/linux/build-deb.sh` gera `dist/flux-ade_<versão>_<arch>.deb`; `packaging/linux/test-deb.sh <deb>` valida em container limpo (Docker). Pré-release usa `~` na versão Debian (`0.0.1~beta`). `.AppImage` ainda não é gerado.
- Ao iniciar, `flux-app` e `flux` verificam o socket/pipe do daemon; se estiver ausente ou desatualizado (versão de protocolo incompatível), iniciam/avisam conforme descrito em `01-domain-rules.md`.
