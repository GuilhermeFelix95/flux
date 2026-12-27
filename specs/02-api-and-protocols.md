# 02 — API, Protocolos e Extensibilidade

## 1. IPC Local (`luna-app` / `luna-cli` ↔ `luna-daemon`)

- **Transporte**: Unix Domain Socket (`$XDG_RUNTIME_DIR/luna/daemon.sock` no Linux; equivalente em `~/Library/Application Support/luna/` no macOS) ou Named Pipe (`\\.\pipe\luna-daemon-<user>`) no Windows.
- **Framing**: `u32` big-endian (tamanho em bytes do payload) + payload UTF-8 **JSON-RPC 2.0**. Limite máximo por frame: **16 MiB**.
- **Versionamento**: `protocol_version: "1.0"` validado em `daemon.hello`.

### Namespaces RPC

| Namespace | Métodos principais | Descrição |
| --- | --- | --- |
| **`daemon.*`** | `daemon.hello`, `daemon.status`, `daemon.shutdown`, `daemon.reload_config` | Handshake, métricas do daemon, desligamento e hot-reload do `config.toml` |
| **`project.*`** | `project.list`, `project.add`, `project.remove` | Registro de repositórios/pastas raiz |
| **`workspace.*`** | `workspace.list`, `workspace.create`, `workspace.remove`, `workspace.diff`, `workspace.file_read`, `workspace.file_write`, `workspace.checkpoint`, `workspace.checkpoints`, `workspace.rollback` | Worktrees opcionais, árvore/leitura de arquivos, diffs e checkpoints |
| **`terminal.*`** | `terminal.create`, `terminal.list`, `terminal.attach`, `terminal.detach`, `terminal.snapshot`, `terminal.input`, `terminal.resize`, `terminal.scroll`, `terminal.kill` | Gerenciamento de PTYs + grid `alacritty_terminal` dentro do daemon |
| **`acp.*`** | `acp.providers`, `acp.thread_create`, `acp.thread_list`, `acp.thread_history`, `acp.prompt`, `acp.cancel`, `acp.set_mode`, `acp.resolve_permission` | Sessões ACP, envio de prompts, streaming e decisões de permissão |
| **`inbox.*`** | `inbox.list`, `inbox.mark_read`, `inbox.dismiss`, `inbox.focus` | Consulta e resolução de notificações de agentes |
| **`plugin.*`** | `plugin.list`, `plugin.enable`, `plugin.disable`, `plugin.restart`, `plugin.reload`, `plugin.command_exec`, `plugin.block_action` | Ciclo de vida, comandos e interação com blocos `ui`/`tui` |

### Exemplos de Request / Response / Event

```json
// Request: criar workspace com worktree opcional
{
  "jsonrpc": "2.0",
  "id": 12,
  "method": "workspace.create",
  "params": {
    "project_id": "proj_luna",
    "name": "feat/acp-permissions",
    "use_worktree": true,
    "base_branch": "main"
  }
}

// Response
{
  "jsonrpc": "2.0",
  "id": 12,
  "result": {
    "workspace_id": "ws_9f2a",
    "path": "/home/user/.local/share/luna/worktrees/proj_luna/feat-acp-permissions",
    "branch": "luna/feat-acp-permissions",
    "is_worktree": true
  }
}
```

```json
// Notification (daemon -> client): atualização unificada de estado/Inbox
{
  "jsonrpc": "2.0",
  "method": "acp.event",
  "params": {
    "thread_id": "thr_41",
    "workspace_id": "ws_9f2a",
    "kind": "permission_requested",
    "request_id": "perm_7",
    "tool": "shell",
    "title": "Executar testes de permissões",
    "command": "cargo test -p luna-daemon permissions",
    "diff_preview": null
  }
}
```

Eventos de assinatura (`daemon -> client`): `workspace.updated`, `terminal.output` (bytes em base64, após `terminal.attach`), `terminal.grid` (linhas alteradas, após `terminal.attach` com `grid: true`), `terminal.state_changed`, `acp.event`, `inbox.updated`, `plugin.state_changed`, `plugin.block_updated`, `plugin.status_updated`.

---

## 2. Integração ACP (Chat + BYOS)

O `luna-daemon` usa o SDK oficial em Rust: **`agent-client-protocol`**, **`agent-client-protocol-schema`** e **`agent-client-protocol-tokio`**.

### Descoberta e configuração de provedores BYOS

Na inicialização (e ao recarregar config), o daemon verifica binários no `PATH` e adaptadores configurados em `config.toml`:

| Provedor | ID | Comando padrão / adaptador | Observação |
| --- | --- | --- | --- |
| **OpenCode** | `opencode` | `opencode acp` | ACP nativo |
| **Claude Code** | `claude` | `claude-agent-acp` (ou adaptador configurado) | BYOS sobre assinatura local do `claude` |
| **Codex** | `codex` | `codex-acp` (ou adaptador configurado) | BYOS sobre login local do `codex` |
| **Gemini CLI** | `gemini` | `gemini --experimental-acp` (ou config) | ACP nativo/flag |
| **Custom** | `<slug>` | Qualquer comando ACP definido em `config.toml` | Ex.: agentes internos ou comunitários |

> O Luna ADE não revende tokens nem solicita chaves se a CLI já estiver autenticada localmente.

### Mapeamento de operações ACP no daemon

- **`initialize`**: negocia `ProtocolVersion::V1` (com fallback/negociação para draft `v2` quando suportado pelo agente).
- **`session/new` / `session/prompt` / `session/cancel`**: persiste turnos em `agent_turns` e eventos em `agent_events`.
- **`session/update`**: encaminha streaming de texto, pensamentos, planos e tool calls em tempo real para o cliente via `acp.event`.
- **`request_permission`**: aplica o modo da thread (`ask` | `auto_edit` | `autonomous`). Quando exigir usuário, gera `InboxItem` e aguarda `acp.resolve_permission` (`approve_once` | `approve_session` | `deny`).
- **`fs/read_text_file` / `fs/write_text_file`**: resolve caminho relativo ao `Workspace`, valida limite de workspace no modo `auto_edit` e dispara invalidação de diff no painel direito.
- **`terminal/*`**: delega execução opcional ao `TerminalManager` ou subprocesso monitorado vinculado ao bloco.

---

## 3. Luna Plugin Protocol (LPP v1)

O **LPP** permite escrever plugins em **qualquer linguagem** (TypeScript/Node/Bun, Python, Go, Rust, C#, Bash, etc.) sem embutir VMs no binário da Luna.

### Descoberta e `plugin.toml`

O daemon varre `<config_dir>/plugins/<plugin-id>/plugin.toml` (e caminhos extras listados em `config.toml`). Não existe gate de permissões (confiança total estilo Neovim).

```toml
id = "github-pr"
name = "GitHub Pull Requests"
version = "0.1.0"
description = "Cria e revisa Pull Requests diretamente do workspace"

# Qualquer runtime/binário executável instalado no sistema
command = ["bun", "run", "src/index.ts"]
# Exemplos equivalentes:
# command = ["python3", "main.py"]
# command = ["./bin/plugin-go"]
# command = ["dotnet", "run", "--project", "Plugin.csproj"]

[contributes]
events = ["workspace.updated", "acp.turn_completed", "terminal.state_changed"]

[[contributes.commands]]
id = "github-pr.create"
title = "PR: Criar pull request"

[[contributes.blocks]]
id = "pr-panel"
title = "Pull Request"
kind = "ui" # "ui" (árvore UiNode) ou "tui" (processo em bloco terminal)

[[contributes.status_items]]
id = "pr-status"
align = "right" # "left" | "right"
```

### Transporte e ciclo de vida LPP

- **Transporte**: **JSON-RPC 2.0 em NDJSON** (uma mensagem JSON por linha) sobre `stdin` / `stdout` do subprocesso do plugin. Logs de debug do plugin vão para `stderr` e são capturados pelo daemon em `state/logs/plugin-<id>.log`.
- **Handshake (`daemon -> plugin`)**: `lpp/initialize` informa `luna_version`, `lpp_version: "1.0"`, `plugin_dir`, `data_dir` e `config`.
- **Métodos `daemon -> plugin`**:
  - `lpp/initialize`
  - `lpp/shutdown`
  - `event/dispatch` (entrega eventos assinados)
  - `command/execute` (`command_id`, `workspace`, `args`)
  - `block/open` (`block_instance_id`, `block_id`, `workspace`)
  - `block/action` (`block_instance_id`, `action_id`, `payload`)
  - `block/close` (`block_instance_id`)
- **Métodos `plugin -> daemon`**:
  - `ui/update` (empurra nova árvore `UiNode` para um `block_instance_id`)
  - `status/set` (`item_id`, `text`, `tone`, `tooltip`, `command_id`)
  - `notify/push` (`title`, `body`, `level`, `workspace_id`)
  - `workspace/list`, `workspace/diff`, `workspace/create`
  - `dock/open_block`, `terminal/create`, `terminal/input`, `acp/prompt`
  - `kv/get`, `kv/set` (persistência isolada na tabela `plugin_kv`)
  - `daemon/exec` (opcional: dispara comando registrado por outro plugin ou núcleo)

### Exemplo mínimo em TypeScript (Bun / Node)

```ts
import readline from "node:readline";

const rl = readline.createInterface({ input: process.stdin });
const send = (msg: unknown) => process.stdout.write(JSON.stringify(msg) + "\n");

rl.on("line", (line) => {
  const req = JSON.parse(line);
  if (req.method === "lpp/initialize") {
    send({ jsonrpc: "2.0", id: req.id, result: { ok: true } });
    send({
      jsonrpc: "2.0",
      method: "status/set",
      params: { item_id: "pr-status", text: "PR #42 · checks ok", tone: "success" },
    });
  } else if (req.method === "block/open") {
    send({ jsonrpc: "2.0", id: req.id, result: { ok: true } });
    send({
      jsonrpc: "2.0",
      method: "ui/update",
      params: {
        block_instance_id: req.params.block_instance_id,
        root: {
          type: "vstack",
          gap: 12,
          padding: 16,
          children: [
            { type: "text", value: "Pull Request #42", variant: "title" },
            { type: "badge", label: "Checks aprovados", tone: "success" },
            { type: "button", id: "open-review", label: "Aprovar e fazer merge", variant: "primary" },
          ],
        },
      },
    });
  } else if (req.method === "block/action" && req.params.action_id === "open-review") {
    send({ jsonrpc: "2.0", id: req.id, result: { ok: true } });
    send({ jsonrpc: "2.0", method: "notify/push", params: { title: "PR #42", body: "Merge solicitado.", level: "info" } });
  }
});
```

### Exemplo mínimo em Python

```python
import json, sys

def send(msg):
    sys.stdout.write(json.dumps(msg) + "\n")
    sys.stdout.flush()

for line in sys.stdin:
    req = json.loads(line)
    method = req.get("method")
    if method == "lpp/initialize":
        send({"jsonrpc": "2.0", "id": req["id"], "result": {"ok": True}})
    elif method == "block/open":
        send({"jsonrpc": "2.0", "id": req["id"], "result": {"ok": True}})
        send({
            "jsonrpc": "2.0",
            "method": "ui/update",
            "params": {
                "block_instance_id": req["params"]["block_instance_id"],
                "root": {
                    "type": "vstack",
                    "gap": 8,
                    "padding": 16,
                    "children": [
                        {"type": "text", "value": "Métricas da sessão", "variant": "title"},
                        {"type": "progress", "label": "Orçamento SSD dev", "value": 4.2, "max": 20.0},
                    ],
                },
            },
        })
```

---

## 4. Block SDK — Schema `UiNode` v1

O `luna-app` renderiza cada `UiNode` diretamente com componentes nativos do `gpui-component` (120 FPS, mesmo tema/tokens do núcleo, zero WebView).

### Primitivas suportadas

| `type` | Propriedades principais | Ação emitida (`block/action`) |
| --- | --- | --- |
| `vstack` / `hstack` | `gap`, `padding`, `align`, `justify`, `children: UiNode[]` | — |
| `scroll` | `axis` (`y` \| `x`), `child: UiNode` | — |
| `split` | `direction` (`horizontal` \| `vertical`), `ratio`, `first`, `second` | — |
| `text` | `value`, `variant` (`title` \| `body` \| `muted` \| `mono`), `tone` | — |
| `markdown` | `content` | `link_clicked` (`{ url }`) |
| `code` | `language`, `content`, `line_numbers` | — |
| `diff` | `unified`, `old_label`, `new_label` | — |
| `badge` | `label`, `tone` (`neutral` \| `accent` \| `warning` \| `success` \| `danger`) | — |
| `button` | `id`, `label`, `variant` (`primary` \| `secondary` \| `ghost` \| `danger`), `disabled` | `<id>` |
| `input` | `id`, `value`, `placeholder`, `multiline` | `<id>` (`{ value, submit }`) |
| `select` | `id`, `value`, `options: [{ label, value }]` | `<id>` (`{ value }`) |
| `checkbox` | `id`, `label`, `checked` | `<id>` (`{ checked }`) |
| `table` | `id`, `columns: [{ key, label, width? }]`, `rows: [{ id, cells }]` | `<id>` (`{ row_id }`) |
| `list` | `id`, `items: [{ id, title, subtitle?, badge? }]` | `<id>` (`{ item_id }`) |
| `progress` | `label`, `value`, `max`, `tone` | — |
| `chart` | `kind` (`bar` \| `line`), `series`, `height` | — |
| `empty_state` | `title`, `description`, `action_id?`, `action_label?` | `<action_id>` |
| `divider` | `orientation` (`horizontal` \| `vertical`) | — |

### Blocos `kind = "tui"`

Quando um plugin declara `kind = "tui"`, o daemon reserva um PTY gerenciado pelo `alacritty_terminal`, injeta as variáveis de ambiente `LUNA_SOCKET`, `LUNA_WORKSPACE_ID` e `LUNA_BLOCK_ID` e executa o `command` do plugin dentro do Dock nativo.

---

## 5. CLI `luna`

Todos os comandos aceitam **`--json`** para uso em scripts e plugins.

```text
luna daemon status|start|stop
luna ls [--json]                         # Lista projetos, workspaces e blocos ativos
luna project add [<dir>] | remove <id>   # Registra projetos
luna new <project> <name> [--base <ref>] [--branch <b>]  # Cria workspace em worktree
luna remove <workspace> [--force]        # Remove a worktree (a branch fica)
luna diff <workspace> [--turn <n>]       # Alterações atuais ou de um checkpoint
luna checkpoint|checkpoints <workspace>  # Salva ou lista checkpoints
luna rollback <workspace> <n> --yes      # Devolve os arquivos a um checkpoint
luna attach <block_id>                   # Conecta o terminal atual a um PTY do daemon (Ctrl+] sai)
luna kill <block_id>                     # Encerra o bloco e apaga o scrollback
luna run [<workspace>] [--cwd <dir>] [-- <cmd...>]  # Abre shell ou comando em bloco terminal
luna plugin list|reload|restart <id>     # Gerencia plugins LPP
luna config reload                       # Recarrega ~/.config/luna/config.toml
```
