# 05 — Roadmap MVP e Plano de Validação

Cada fase corresponde a uma **branch dedicada** e um **PR enxuto**, com verificação direcionada apenas ao que foi entregue.

Ordem de execução: 0 → 1 → 2 → **4 (fatia 1: janela, sidebar e terminais)** → 3 → restante da 4 → 5 → 6.

---

## Fase 0 — Fundação do workspace e guardrails de build

- **Branch**: `feat/workspace-bootstrap`
- **Entregáveis**:
  - `git init`, `LICENSE` (Apache-2.0), `.gitignore`, `Cargo.toml` com profiles de SSD/RAM (`00-architecture.md`) e `.cargo/config.toml` (`mold` no Linux).
  - Crates esqueleto: `flux-protocol`, `flux-daemon`, `flux-app`, `flux-cli`.
  - Migração inicial do SQLite (`flux.db` WAL) e leitura/validação de `config.toml`.
- **Verificação**: `cargo check --workspace`, tamanho inicial de `target/` registrado (meta ≤ 5 GB).

## Fase 1 — Daemon persistente, IPC local e Terminal em camada única

- **Branch**: `feat/daemon-terminal-core`
- **Entregáveis**:
  - Servidor JSON-RPC 2.0 length-prefixed sobre UDS (`0600`) / Named Pipe (DACL).
  - `TerminalManager` com `alacritty_terminal` + PTY nativo (incl. ConPTY no Windows), scrollback em log append-only rotacionado e parsing `OSC 7501` / `OSC 9` / `OSC 777` / `OSC 0`/`2` + heurística de ociosidade.
  - Subcomandos base da CLI `flux` (`daemon`, `ls`, `attach`, `run`, `config reload` com `--json`).
- **Teste focado**: teste de integração subindo `flux-daemon`, criando PTY, escrevendo `OSC 7501`, desconectando cliente e verificando `terminal.snapshot` intacto no re-attach.

- **Adiado**: Named Pipe (DACL) e ConPTY no Windows, até haver CI/máquina Windows para testar.

## Fase 2 — Workspaces, Git Worktrees opcionais e Checkpoints ocultos

- **Branch**: `feat/git-worktrees-checkpoints`
- **Entregáveis**:
  - CRUD de `projects` e `workspaces` (worktree opcional via `git` CLI sem shell).
  - Checkpoints via `GIT_INDEX_FILE` temporário em `refs/flux/checkpoints/<thread_id>/<turn_n>`, diff por turno e reversão com checkpoint de segurança.
- **Teste focado**: teste criando repositório Git temporário com alterações staged do usuário, gerando checkpoint e provando que o staging e o `HEAD` permanecem intactos e o diff/rollback funcionam.

## Fase 3 — Host ACP + BYOS + Permissões e Inbox

- **Branch**: `feat/acp-host-inbox`
- **Entregáveis**:
  - Integração com `agent-client-protocol` (`initialize`, `session/new`, `session/prompt`, `session/cancel`, `session/update`, `request_permission`, `fs/*`).
  - Detecção de provedores BYOS (`opencode`, `claude`, `codex`, `gemini`, custom).
  - Modos `ask` / `auto_edit` / `autonomous` e geração/resolução automática de `InboxItem`.
- **Fatia 1 (feita)**: host ACP no daemon, permissões, histórico e checkpoints por turno. 
- **Fatia 2 (feita)**: chat na interface. Pendente: `inbox.*`, `fs/*`.
- **Teste focado**: agente ACP mock falando JSON-RPC sobre `stdio` validando streaming, `request_permission`, transição de `InboxItem` e persistência em `agent_turns`/`agent_events`.

## Fase 4 — Shell desktop GPUI (3 zonas + Dock + Review)

- **Branch**: `feat/gpui-desktop-shell`
- **Entregáveis**:
  - `flux-app` em GPUI + `gpui-component` (`default-features = false`) implementando os tokens de `04-ui-design-system.md` (Dark + Light).
  - Sidebar (`Inbox`, `Workspaces`, `Agentes`), Dock livre (abas/splits de `ChatAcpBlock` e `TerminalBlock` nativo), Painel direito (`Alterações`, `Checkpoints`, `Arquivos` com editor leve Tree-sitter) e Command Palette (`Ctrl+K`).
- **Fatia 1 (feita)**: janela, sidebar (`Inbox`, `Workspaces`, `Agentes`), abas, divisão em dois painéis, terminais e tema Claro/Escuro. Atalhos: `Ctrl+Shift+T` novo terminal, `Ctrl+Shift+D` dividir, `Ctrl+Shift+W` fechar, `Ctrl+Shift+V` colar, `Shift+PageUp/PageDown` histórico. Seleção/cópia no terminal feitas depois (spec 04). Pendente: mouse reporting, paleta, drawer, chat ACP, tema persistido.
- **Verificação**: execução real no Linux (X11/Wayland) validando re-attach ao fechar/reabrir a janela, aprovação inline ACP e troca Dark/Light sem stutter.

## Fase 5 — Plugin Host (LPP v1 + Block SDK) e Plugins Oficiais

- **Branch**: `feat/lpp-plugin-system`
- **Entregáveis**:
  - Descoberta via `plugin.toml`, processo out-of-process NDJSON sobre `stdio`, restart/backoff em crash e timeouts.
  - Renderizador recursivo de `UiNode` v1 no `flux-app` + suporte a blocos `kind = "tui"` + slots no rodapé da sidebar e na Command Palette.
  - Plugins oficiais usando 100% LPP público:
    - `plugins/github-pr` (PRs GitHub/GitLab via `gh`/`glab`).
    - `plugins/agent-cli-hooks` (hooks específicos de Claude Code/Codex/OpenCode).
    - `plugins/usage-metrics` (painel declarativo de uso e recursos).
- **Fatia 1 (feita)**: host no daemon, seção **Plugins** em Configurações, blocos e comandos na paleta e no menu `+`, abas `ui` e `tui`, plugins `github-pr` (só `gh`) e `hello-ts`. Pendências em `02-api-and-protocols.md`.
- **Teste focado**: plugin mock em Python e em TypeScript abrindo bloco `ui`, disparando `block/action`, atualizando o slot do plugin e simulando crash (`SIGKILL`) com recuperação via `Reiniciar plugin` sem afetar o daemon.

## Fase 6 — CI Cross-Platform e Release v0.1

- **Branch**: `feat/ci-packaging`
- **Entregáveis**:
  - GitHub Actions gerando artefatos `--release` para Linux (`.AppImage`, `.deb`), macOS (`.dmg`) e Windows (`.msi`).
  - Verificação do tamanho final dos binários (meta 20–45 MB).
