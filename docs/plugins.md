# Guia de Criação de Plugins — Flux (LPP v1)

Este documento descreve exatamente como criar, instalar e testar plugins no **Flux**. Ele serve como referência para agentes e desenvolvedores.

## 1. Princípios

- **Qualquer linguagem:** um plugin é um processo separado que conversa com o daemon por **JSON-RPC 2.0 em NDJSON** (uma linha JSON por mensagem) via `stdin`/`stdout`. Pode ser escrito em Python, Node/TypeScript, Bun, Go, Rust, Bash, C#, etc. Plugins só de tema não precisam de processo (`command` é opcional).
- **Sem build obrigatório:** prefira runtimes já presentes na máquina (`python3`, `node`, `bun`, binário compilado) para o plugin funcionar imediatamente.
- **Logs:** escreva logs de debug sempre em `stderr` (nunca em `stdout`, que é exclusivo do JSON-RPC). O daemon grava o `stderr` em `state/logs/plugin-<id>.log`.

## 2. Onde instalar

Crie uma pasta dentro do diretório de plugins do usuário:

```text
~/.config/flux/plugins/<plugin-id>/
  plugin.toml
  <script ou binário>
  themes/<nome>.json   # opcional, se contribuir temas
```

Regras para `<plugin-id>`:
- Apenas letras, números, `-` e `_`.
- `flux` é reservado e não pode ser usado.

Após criar ou alterar arquivos do plugin, recarregue no daemon:

```bash
flux plugin reload
flux plugin list --json
```

## 3. Regra de posicionamento de painéis (IMPORTANTE)

- **Padrão obrigatório:** todo bloco visual (`kind = "ui"`) abre na **sidebar direita** (`place = "right"`). **Omita o campo `place`** (ou use `"right"`) por padrão.
- **Desenhar em outro lugar da tela:** só defina outro valor de `place` quando o usuário **pedir explicitamente no prompt** onde o plugin deve aparecer:
  - Card/modal flutuante → `place = "float"` (640×440 centralizado, fecha com `Esc`)
  - Painel inferior → `place = "bottom"`
  - Painel esquerdo (ao lado da sidebar de projetos) → `place = "left"`
  - Aba no palco principal → `place = "tab"`
- **Blocos de terminal (`kind = "tui"`):** abrem sempre em aba (`tab`), independente de `place`.
- O usuário pode mover qualquer painel manualmente depois pelo botão de mover no cabeçalho; a escolha do usuário sempre prevalece sobre `plugin.toml`.

## 4. Manifesto `plugin.toml`

```toml
id = "meu-plugin"
name = "Meu Plugin"
version = "0.1.0"
description = "Descrição curta do que o plugin faz."

# Comando executado com cwd = pasta do plugin. Omita em plugins só de tema.
command = ["python3", "main.py"]

# Comandos opcionais (aparecem em Ctrl+K)
[[contributes.commands]]
id = "meu-plugin.acao"
title = "Meu Plugin: Executar ação"

# Blocos visuais ou TUI (aparecem em Ctrl+K e no menu +)
[[contributes.blocks]]
id = "painel"
title = "Meu Painel"
kind = "ui"            # "ui" (padrão) | "tui"
# place = "right"      # padrão: "right". Só mude se o usuário pedir: "float" | "bottom" | "left" | "tab"
# size = 340           # largura ou altura inicial em px (opcional)
# open = "manual"      # "manual" (padrão) | "startup" (abre sozinho ao iniciar o Flux)

# Temas opcionais (aparecem em Configurações → Aparência)
[[contributes.themes]]
id = "meu-tema"
name = "Meu Tema"
path = "themes/meu-tema.json"  # caminho relativo dentro da pasta do plugin
```

## 5. Protocolo LPP v1 (JSON-RPC 2.0 sobre NDJSON)

Cada mensagem é um objeto JSON em **uma única linha** terminado por `\n`. Sempre dê `flush` em `stdout`.

### Mensagens `daemon -> plugin`

Sempre responda requisições que contenham `"id"` com `{"jsonrpc":"2.0","id":<id>,"result":{"ok":true}}`.

| Método | `params` | Quando chega |
| --- | --- | --- |
| `lpp/initialize` | `{ flux_version, lpp_version, plugin_dir, data_dir }` | Ao iniciar o subprocesso do plugin |
| `block/open` | `{ block_instance_id, block_id, workspace }` | Quando o usuário abre um bloco `ui` (responda e envie `ui/update`) |
| `block/action` | `{ block_instance_id, action_id, payload }` | Quando o usuário clica em um botão, item de lista ou ação do `empty_state` |
| `block/close` | `{ block_instance_id }` | Quando o bloco é fechado (notificação, sem `id`) |
| `command/execute` | `{ command_id, workspace, args }` | Quando o usuário executa um comando via `Ctrl+K` |
| `lpp/shutdown` | `{}` | Antes de encerrar o processo |

O campo `workspace` em `block/open` e `command/execute` é opcional e, quando presente, traz `{ id, project_id, name, path, branch }`.

### Mensagens `plugin -> daemon`

| Método | `params` | Retorno |
| --- | --- | --- |
| `ui/update` | `{ block_instance_id, root: <UiNode> }` | `{ ok: true }` — renderiza/atualiza a interface do bloco |
| `kv/get` | `{ key: string }` | `{ value: any \| null }` — lê estado persistente isolado do plugin (SQLite) |
| `kv/set` | `{ key: string, value: any }` | `{ ok: true }` — salva estado persistente isolado do plugin |
| `workspace/list` | `{}` | Lista de workspaces cadastrados no Flux |

## 6. Block SDK — Nós `UiNode` suportados hoje

Use **apenas** os nós abaixo (o renderizador GPUI ignora tipos desconhecidos):

| `type` | Propriedades | Ação emitida (`block/action`) |
| --- | --- | --- |
| `vstack` | `gap?` (px), `padding?` (px), `justify?` (`"between"` \| `"center"` \| `"end"`), `children: UiNode[]` | — |
| `hstack` | `gap?` (px), `padding?` (px), `justify?` (`"between"` \| `"center"` \| `"end"`), `children: UiNode[]` | — |
| `scroll` | `child: UiNode` | — |
| `text` | `value: string`, `variant?` (`"title"` \| `"body"` \| `"muted"` \| `"mono"`), `tone?` | — |
| `markdown` | `content: string` | — |
| `code` | `content: string` | — |
| `diff` | `unified: string` | — |
| `badge` | `label: string`, `tone?` (`"neutral"` \| `"accent"` \| `"success"` \| `"warning"` \| `"danger"`) | — |
| `button` | `id: string`, `label: string`, `variant?` (`"primary"` \| `"secondary"` \| `"ghost"` \| `"danger"`), `disabled?: bool` | `action_id = id`, `payload = null` |
| `list` | `id: string`, `items: [{ id, title, subtitle?, badge? }]` | `action_id = id`, `payload = { "item_id": "<id>" }` |
| `table` | `columns: [{ key, label }]`, `rows: [{ cells: { "<key>": "<string>" } }]` | — |
| `progress` | `label: string`, `value: number`, `max: number`, `tone?` | — |
| `divider` | — | — |
| `empty_state` | `title: string`, `description: string`, `action_id?`, `action_label?` | `action_id`, `payload = null` |

Valores válidos para `tone`: `"neutral"`, `"accent"`, `"success"`, `"warning"`, `"danger"`.

## 7. Plugins de Tema

Um tema é um JSON (máximo 64 KiB) dentro da pasta do plugin:

```json
{
  "dark": true,
  "bg": "#2e3440",
  "pane": "#3b4252",
  "raise": "#434c5e",
  "hover": "#4c566a",
  "line": "#434c5e",
  "focus": "#88c0d0",
  "fg": "#eceff4",
  "mut": "#d8dee9",
  "acc": "#88c0d0",
  "warn": "#ebcb8b",
  "ok": "#a3be8c",
  "bad": "#bf616a",
  "ansi": [
    "#3b4252", "#bf616a", "#a3be8c", "#ebcb8b",
    "#81a1c1", "#b48ead", "#88c0d0", "#e5e9f0",
    "#4c566a", "#bf616a", "#a3be8c", "#ebcb8b",
    "#81a1c1", "#b48ead", "#8fbcbb", "#eceff4"
  ]
}
```

- Todas as cores devem estar no formato `#RRGGBB`.
- Campos omitidos herdam do tema base (`dark: true` escuro, `dark: false` claro).
- `ansi` é opcional; quando informado, deve conter exatamente 16 cores `#RRGGBB`.

## 8. Exemplo mínimo completo (Python)

`~/.config/flux/plugins/contador/plugin.toml`:

```toml
id = "contador"
name = "Contador"
version = "0.1.0"
description = "Exemplo mínimo de painel na sidebar direita."
command = ["python3", "main.py"]

[[contributes.blocks]]
id = "painel"
title = "Contador"
kind = "ui"
```

`~/.config/flux/plugins/contador/main.py`:

```python
import json
import sys

counts = {}

def send(msg):
    sys.stdout.write(json.dumps(msg) + "\n")
    sys.stdout.flush()

def render(block_id):
    n = counts.get(block_id, 0)
    send({
        "jsonrpc": "2.0",
        "method": "ui/update",
        "params": {
            "block_instance_id": block_id,
            "root": {
                "type": "vstack",
                "gap": 12,
                "padding": 16,
                "children": [
                    {"type": "text", "value": f"Contagem: {n}", "variant": "title"},
                    {
                        "type": "hstack",
                        "gap": 8,
                        "children": [
                            {"type": "button", "id": "inc", "label": "+1", "variant": "primary"},
                            {"type": "button", "id": "reset", "label": "Zerar", "variant": "secondary"},
                        ],
                    },
                ],
            },
        },
    })

for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    req = json.loads(line)
    method = req.get("method")
    req_id = req.get("id")
    params = req.get("params") or {}

    if method == "lpp/initialize":
        if req_id is not None:
            send({"jsonrpc": "2.0", "id": req_id, "result": {"ok": True}})
    elif method == "block/open":
        if req_id is not None:
            send({"jsonrpc": "2.0", "id": req_id, "result": {"ok": True}})
        bid = params["block_instance_id"]
        counts.setdefault(bid, 0)
        render(bid)
    elif method == "block/action":
        if req_id is not None:
            send({"jsonrpc": "2.0", "id": req_id, "result": {"ok": True}})
        bid = params["block_instance_id"]
        action = params.get("action_id")
        if action == "inc":
            counts[bid] = counts.get(bid, 0) + 1
        elif action == "reset":
            counts[bid] = 0
        render(bid)
    elif method == "block/close":
        counts.pop(params.get("block_instance_id"), None)
    elif method == "lpp/shutdown":
        if req_id is not None:
            send({"jsonrpc": "2.0", "id": req_id, "result": {"ok": True}})
        break
```

## 9. Checklist ao criar um plugin

1. Criar os arquivos em `~/.config/flux/plugins/<id>/`.
2. Respeitar `place = "right"` (padrão, omitido) para blocos `ui`, salvo instrução explícita do usuário no prompt.
3. Usar apenas os nós `UiNode` da seção 6 e métodos LPP da seção 5.
4. Executar `flux plugin reload` e conferir com `flux plugin list --json` que o plugin aparece sem `error`.
5. **Segurança (opt-in):** todo plugin novo entra **desativado por padrão**. Informe ao usuário para abrir **Configurações → Plugins** e ligar o interruptor do plugin (o hot-reload aplica na hora, sem precisar reiniciar o Flux), e depois abrir pelo `+` ou `Ctrl+K` (ou **Configurações → Aparência** se for tema).
