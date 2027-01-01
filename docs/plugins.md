# Guia Oficial de Criação de Plugins — Flux (LPP v1)

Este documento é a fonte de verdade para criar, testar e manter plugins no **Flux**. Siga **todas** as regras abaixo sem improvisar campos ou métodos.

---

## 0. Protocolo obrigatório antes de criar um plugin

Quando o usuário pedir um plugin via **`@plugin-flux`**, **NÃO crie arquivos imediatamente** se faltar contexto. Primeiro faça **1 rodada curta de perguntas objetivas** (2 a 4 perguntas diretas, com opção recomendada em cada uma) usando a ferramenta MCP **`flux_ask_question`** (se disponível; caso contrário, faça fallback para perguntas numeradas em texto comum no chat), cobrindo apenas o que não foi especificado no pedido:

1. **Comportamento e dados:** quais dados o plugin vai mostrar/manipular (ex.: Git local, API externa, arquivos do workspace, estado salvo em `kv`) e quais ações os botões/controles devem disparar?
2. **Posição na tela:** confirmar se fica no padrão (**sidebar direita**) ou se o usuário quer explicitamente outra posição (ex.: card flutuante `float`, painel inferior `bottom`, aba `tab`, esquerda `left`).
3. **Interações/UI:** precisa de entrada de texto (`input`), seleção (`select`), caixas de marcação (`checkbox`), lista clicável (`list`), tabela (`table`) ou só leitura?
4. **Linguagem/runtime (se relevante):** Python (`python3`) ou Node (`node`) — ou plugin só de tema (sem processo).

Se o usuário já especificou todos esses pontos no prompt, confirme o resumo em 2 linhas e implemente direto.

---

## 1. Princípios e Arquitetura

- **Qualquer linguagem:** o plugin roda como subprocesso separado falando **JSON-RPC 2.0 em NDJSON** (1 JSON por linha terminado em `\n`) via `stdin`/`stdout`. Funciona em Python, Node/TypeScript, Bun, Go, Rust, Bash, C#, etc. Plugins só de tema não precisam de `command`.
- **Stdout sagrado:** **nunca** imprima logs, banners ou warnings em `stdout` (isso corrompe o JSON-RPC). Toda saída de debug vai para `stderr`, que o daemon grava em `state/logs/plugin-<id>.log`.
- **Sem build obrigatório:** prefira scripts diretos (`python3 main.py`, `node index.mjs`, `bash main.sh`) ou binário já compilado.
- **Segurança (opt-in):** todo plugin novo entra **desativado por padrão**. Após criar e recarregar, o usuário ativa o interruptor em **Configurações → Plugins** (hot-reload imediato, sem reiniciar o Flux).
- **Resiliência:** se o processo cair inesperadamente, o daemon tenta reiniciá-lo automaticamente até 3 vezes (backoff) e reenvia `block/open` para os blocos abertos.

---

## 2. Onde instalar e validar

```text
~/.config/flux/plugins/<plugin-id>/
  plugin.toml
  <script ou binário>
  themes/<nome>.json    # opcional
```

Regras para `<plugin-id>`:
- Apenas `[a-zA-Z0-9_-]`, máximo 64 caracteres.
- `flux` é reservado.

**Agentes:** não gravem nesse diretório (o sandbox costuma deixá-lo só de leitura) nem no projeto do usuário. Criem a pasta `flux-plugin-<id>` no diretório temporário do sistema (`/tmp` no Linux e macOS, `%TEMP%` no Windows), rodem `flux plugin test <pasta>` e chamem a ferramenta MCP **`flux_install_plugin`** com o caminho absoluto. O Flux valida, copia, recarrega e mostra o plugin em **Configurações → Plugins**. Para editar, copie a pasta instalada para `/tmp`, altere e instale de novo. Sem a ferramenta, copie a pasta para o diretório acima e valide com os comandos abaixo.

### Teste antes de instalar

```bash
flux plugin test <pasta>
```

Confere o manifesto e os temas e, quando há `command`, executa o plugin (`lpp/initialize`, `block/open`, `slot/render`) e valida cada árvore de interface. Sai com código 1 se houver erro. Não instala nada; comandos e ações de botão não são executados.

A instalação também recusa `kind`, `place`, `open` e `anchor` inválidos e identificadores repetidos, e devolve em `warnings` o que foi ignorado, conflitos de atalho e contraste baixo. Corrija os avisos antes de entregar.

No Windows, `command = ["python3", …]` usa `python` quando não há `python3` instalado.

### Atualizar um plugin

Edite uma cópia, aumente `version` e instale de novo.

- **Só temas:** aplica na hora.
- **Com código ou instruções, e ligado:** `flux_install_plugin` devolve `pending: true`. A versão atual segue rodando até o usuário clicar em **Atualizar** em Configurações → Plugins (há um ponto no botão de configurações). Avise o usuário.
- **Desligado:** troca os arquivos e continua desligado.

A versão substituída fica guardada e pode ser recuperada em **Restaurar**. Plugins do GitHub são verificados ao abrir o Flux e a cada 6 horas.

Comandos de validação após criar/editar à mão:

```bash
flux plugin reload
flux plugin list --json
```

Verifique no JSON retornado que o seu `<plugin-id>` aparece listado e com `"error": null`.

---

## 3. Regra de posicionamento (`place`)

- **Padrão obrigatório:** blocos `kind = "ui"` abrem na **sidebar direita (`place = "right"`)**. **Omita `place`** por padrão.
- **Outras posições:** só defina `place` diferente quando o usuário pedir explicitamente:
  - `place = "float"` — card flutuante (fecha com `Esc`)
  - `place = "bottom"` — painel inferior
  - `place = "left"` — painel esquerdo (ao lado da sidebar de projetos)
  - `place = "tab"` — aba no palco principal
- **Blocos `kind = "tui"`:** abrem sempre em aba (`tab`).
- **Layout e cabeçalho:** `hstack` e `box` com `direction: "row"` fazem quebra de linha (`wrap`) automaticamente em painéis estreitos (use `"wrap": false` apenas quando precisar de corte com `overflow: hidden`). Plugins padrão na direita (`place = "right"`) exibem apenas título e botão fechar (`×`) no cabeçalho, sem o botão de mover painel.

---

## 4. Manifesto `plugin.toml`

```toml
id = "meu-plugin"
name = "Meu Plugin"
version = "0.1.0"
description = "Resumo curto em 1 frase."

# Executado com cwd = pasta do plugin. Omita em plugins só de tema.
command = ["python3", "main.py"]

# Comandos opcionais (Ctrl+K)
[[contributes.commands]]
id = "meu-plugin.atualizar"
title = "Meu Plugin: Atualizar"

# Blocos visuais ou TUI (Ctrl+K e menu +)
[[contributes.blocks]]
id = "painel"
title = "Meu Painel"
kind = "ui"            # "ui" (padrão) | "tui"
# place = "right"      # padrão: "right". Só altere se o usuário pedir: "float" | "bottom" | "left" | "tab"
# size = 340           # largura ou altura inicial em px (opcional)
# anchor = "top-right" # só para place = "float": "top-right" | "top-left" | "bottom-right" | "bottom-left" | "center"
# width = 340          # largura inicial para place = "float" (opcional)
# height = 320         # altura inicial para place = "float" (opcional)
# open = "manual"      # "manual" (padrão) | "startup"

# Temas opcionais (Configurações → Aparência)
[[contributes.themes]]
id = "meu-tema"
name = "Meu Tema"
path = "themes/meu-tema.json"
```

---

### Instruções para os agentes (`[[contributes.instructions]]`)

```toml
[[contributes.instructions]]
path = "instructions.md"
```

- Enquanto o plugin estiver ligado, o texto vai junto de cada mensagem enviada aos agentes, em todos os projetos.
- Arquivo dentro da pasta do plugin; o total por plugin é de até 16 KiB. Cada byte consome contexto, então seja curto.
- Não exige `command`. A tela de Plugins avisa que o plugin envia instruções.
- Depois de editar o arquivo, rode `flux plugin reload`.
- Versões do Flux anteriores a este recurso ignoram a seção sem avisar.

---

## 5. Protocolo LPP v1 (JSON-RPC 2.0 sobre NDJSON)

### Mensagens `daemon -> plugin`

Sempre responda qualquer mensagem que tenha `"id"` com:
`{"jsonrpc":"2.0","id":<id>,"result":{"ok":true}}`

| Método | `params` | Ação esperada do plugin |
| --- | --- | --- |
| `lpp/initialize` | `{ flux_version, lpp_version, plugin_dir, data_dir }` | Responder `{ ok: true }` |
| `block/open` | `{ block_instance_id, block_id, workspace }` | Responder `{ ok: true }` e enviar `ui/update` |
| `block/action` | `{ block_instance_id, action_id, payload }` | Responder `{ ok: true }`, atualizar estado e enviar novo `ui/update` |
| `block/close` | `{ block_instance_id }` | Limpar estado da instância (notificação, sem `id`) |
| `command/execute` | `{ command_id, workspace, args }` | Responder `{ ok: true }` e executar a ação |
| `lpp/shutdown` | `{}` | Responder `{ ok: true }` e encerrar o processo |

`workspace` (quando presente): `{ id, project_id, name, path, branch }`.

---

## Atalhos, Eventos, Itens de Status e Notificações (Entrega 3)

### Atalhos (`[[contributes.keybindings]]`)

```toml
[[contributes.keybindings]]
keys = "ctrl+alt+p"
command = "meu-plugin.atualizar" # ou `block = "painel"` para abrir/alternar um bloco
```

- Atalhos reservados do núcleo sempre têm prioridade (`ctrl+k`, `ctrl+b`, `ctrl+,`, `ctrl+u`, `ctrl+\`, `ctrl+shift+t`, `ctrl+shift+d`, `ctrl+shift+w`, `ctrl+alt+shift+r`).
- Conflitos aparecem em `keybinding_conflicts` (`flux plugin list --json`) e como aviso amarelo em **Configurações → Plugins**.

### Eventos assinados (`contributes.events`)

```toml
[contributes]
events = ["workspace.updated", "acp.turn_completed", "terminal.state_changed", "focus.changed"]
```

O daemon envia notificação JSON-RPC `event/dispatch`:

```json
{"jsonrpc":"2.0","method":"event/dispatch","params":{"event":"acp.turn_completed","payload":{"workspace_id":"ws_1","thread_id":"thr_1","status":"completed"}}}
```

### Pílulas de status (`[[contributes.status_items]]` + `status/set`)

```toml
[[contributes.status_items]]
id = "meu-status"
```

```json
{"jsonrpc":"2.0","method":"status/set","params":{"item_id":"meu-status","text":"PR #42 · ok","tone":"success","tooltip":"Checks aprovados","command_id":"meu-plugin.atualizar","visible":true}}
```

- `tone`: `"neutral" | "info" | "success" | "warn" | "error"` (padrão `"neutral"`).
- Texto truncado em `64` caracteres; `text` vazio ou `visible: false` remove a pílula. Até `6` pílulas visíveis na barra de abas.

### Notificações (`notify/push`)

```json
{"jsonrpc":"2.0","method":"notify/push","params":{"title":"PR #42","body":"Merge aprovado.","level":"success"}}
```

- `level`: `"info" | "success" | "warn" | "error"` (padrão `"info"`).
- Rate-limit defensivo: máximo `5` notificações por `10s` por plugin.
- `warn` e `error` também aparecem no **Inbox** (sininho da sidebar).

### Mensagens `plugin -> daemon`

| Método | `params` | Retorno |
| --- | --- | --- |
| `ui/update` | `{ block_instance_id, root: <UiNode> }` | `{ ok: true }` |
| `kv/get` | `{ key: string }` | `{ value: any \| null }` (SQLite isolado do plugin) |
| `kv/set` | `{ key: string, value: any }` | `{ ok: true }` |
| `workspace/list` | `{}` | Array de workspaces cadastrados |

---

## 6. Block SDK — Nós `UiNode` suportados

Use **exclusivamente** os nós abaixo (o renderizador nativo GPUI ignora tipos fora desta tabela):

| `type` | Propriedades | `block/action` emitido |
| --- | --- | --- |
| `box` | `direction?` (`"column"` \| `"row"`), `gap?`, `padding?`, `px?`, `py?`, `align?`, `justify?`, `width?`, `height?`, `min_width?`, `max_width?`, `flex?`, `wrap?`, `bg?`, `hover_bg?`, `border_color?`, `border_width?`, `radius?`, `color?`, `opacity?`, `action_id?`, `payload?`, `children` (cores aceitam tokens `"bg"`/`"pane"`/`"raise"`/`"hover"`/`"line"`/`"focus"`/`"fg"`/`"mut"`/`"acc"`/`"warn"`/`"ok"`/`"bad"` ou `#RRGGBB`/`#RRGGBBAA`) | `action_id` (quando definido), `payload` |
| `vstack` | `gap?`, `padding?`, `justify?` (`"between"` \| `"center"` \| `"end"`), `children: UiNode[]` | — |
| `hstack` | `gap?`, `padding?`, `justify?` (`"between"` \| `"center"` \| `"end"`), `children: UiNode[]` | — |
| `scroll` | `child: UiNode` | — |
| `text` | `value: string`, `variant?` (`"title"` \| `"body"` \| `"muted"` \| `"mono"`), `tone?` | — |
| `markdown` | `content: string` | — |
| `code` | `content: string` | — |
| `diff` | `unified: string` | — |
| `badge` | `label: string`, `tone?` (`"neutral"` \| `"accent"` \| `"success"` \| `"warning"` \| `"danger"`) | — |
| `button` | `id`, `label`, `variant?` (`"primary"` \| `"secondary"` \| `"ghost"` \| `"danger"`), `disabled?` | `action_id = id`, `payload = null` |
| `input` | `id`, `value?`, `placeholder?`, `submit_label?` | `action_id = id`, `payload = { "value": "<texto>", "submit": true }` |
| `checkbox` | `id`, `label`, `checked: bool` | `action_id = id`, `payload = { "checked": <bool> }` |
| `select` | `id`, `value`, `options: [{ label, value }]` | `action_id = id`, `payload = { "value": "<valor>" }` |
| `list` | `id`, `items: [{ id, title, subtitle?, badge? }]` | `action_id = id`, `payload = { "item_id": "<id>" }` |
| `table` | `columns: [{ key, label }]`, `rows: [{ cells: { "<key>": "<string>" } }]` | — |
| `progress` | `label`, `value: number`, `max: number`, `tone?` | — |
| `chart` | `kind` (`"bar"` \| `"line"`), `series` (números, ou até 8 séries `{ name?, color?, values }`, 64 pontos cada), `labels?`, `height?` | — |
| `split` | `direction?` (`"horizontal"` \| `"vertical"`), `ratio?` (0 a 1), `first: UiNode`, `second: UiNode` | — |
| `divider` | — | — |
| `empty_state` | `title`, `description`, `action_id?`, `action_label?` | `action_id`, `payload = null` |

---

## Temas

Cores (todas opcionais, `#RRGGBB`; o que faltar vem do tema base): `bg`, `pane`, `raise`, `hover`, `line`, `focus`, `fg`, `mut`, `acc`, `warn`, `ok`, `bad`.

- `dark`: `true` (padrão) ou `false`, define o tema base.
- `ansi`: as 16 cores do terminal, na ordem padrão (8 normais e 8 claras). Omita para herdar.
- `background_image` e `background_opacity`: imagem desenhada **atrás** dos painéis.

**Limites:** os painéis são opacos. O tema **não** faz transparência, desfoque, vidro fosco, sombras, fontes, cantos ou espaçamento. A imagem de fundo só aparece onde não há painel. Se o pedido depender disso, diga antes de criar e proponha a aproximação possível.

Contraste mínimo: `fg` sobre `bg` e `pane` 4,5:1; `mut` sobre `pane` 3:1.

## 7. Armadilhas comuns (NÃO FAÇA ISSO)

- **Não use `print()` solto em Python ou `console.log()` em Node:** sempre use `sys.stderr.write(...)` / `console.error(...)`.
- **Não esqueça `flush()` em `stdout`:** sem flush a UI fica travada em `"Carregando bloco do plugin…"`.
- Num `split` vertical, defina a altura do painel para controlar a proporção.
- **Não invente nós `UiNode`:** `card`, `grid`, `tabs`, `icon` não existem — monte qualquer card, grade ou widget livre com o nó **`box`** (tokens do tema ou `#RRGGBB`/`#RRGGBBAA`) combinado com `text`, `badge`, `button`, `input`, `checkbox` e `select`.
- **Não trave o loop principal:** se executar comandos externos (`git`, `curl`, `gh`), use timeout curto (ex.: `timeout=5`) para o plugin não congelar.
- **Não envie `ui/update` em loops rápidos:** só emita `ui/update` quando o estado mudar; o host limita árvores a 600 nós / 200 itens por lista ou tabela / 512 KiB por payload para manter 120 FPS constantes.
- **Não assuma `workspace` sempre preenchido:** trate `params.get("workspace") or {}` com segurança e exiba `empty_state` quando não houver workspace.
- **Não escape da pasta do plugin em temas:** `path` de tema deve ficar dentro da pasta do plugin e ter no máximo 64 KiB com cores `#RRGGBB`.

---

## 8. Exemplos prontos

### Exemplo A — Python (Lista de tarefas com `input`, `checkbox` e `select`)

`plugin.toml`:
```toml
id = "tarefas"
name = "Tarefas do Workspace"
version = "0.1.0"
description = "Checklist rápido por workspace com filtro e criação inline."
command = ["python3", "main.py"]

[[contributes.blocks]]
id = "lista"
title = "Tarefas"
kind = "ui"
```

`main.py`:
```python
import json
import sys

blocks = {}  # block_id -> {"filter": "all", "items": [{"id": "1", "title": "...", "done": False}]}

def send(msg):
    sys.stdout.write(json.dumps(msg) + "\n")
    sys.stdout.flush()

def render(bid):
    st = blocks[bid]
    filt = st["filter"]
    visible = [
        it for it in st["items"]
        if filt == "all" or (filt == "open" and not it["done"]) or (filt == "done" and it["done"])
    ]
    children = [
        {"type": "hstack", "justify": "between", "children": [
            {"type": "text", "value": "Tarefas", "variant": "title"},
            {"type": "badge", "label": f"{len(st['items'])} itens", "tone": "accent"},
        ]},
        {"type": "input", "id": "add", "placeholder": "Nova tarefa e Enter…", "submit_label": "Adicionar"},
        {"type": "select", "id": "filter", "value": filt, "options": [
            {"label": "Todas", "value": "all"},
            {"label": "Abertas", "value": "open"},
            {"label": "Concluídas", "value": "done"},
        ]},
        {"type": "divider"},
    ]
    if not visible:
        children.append({"type": "empty_state", "title": "Nada por aqui", "description": "Adicione uma tarefa acima."})
    else:
        for it in visible:
            children.append({
                "type": "checkbox",
                "id": f"toggle:{it['id']}",
                "label": it["title"],
                "checked": it["done"],
            })
    send({"jsonrpc": "2.0", "method": "ui/update", "params": {
        "block_instance_id": bid,
        "root": {"type": "vstack", "gap": 10, "padding": 14, "children": children},
    }})

for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    req = json.loads(line)
    m, req_id, p = req.get("method"), req.get("id"), req.get("params") or {}
    if req_id is not None and m in ("lpp/initialize", "block/open", "block/action", "command/execute", "lpp/shutdown"):
        send({"jsonrpc": "2.0", "id": req_id, "result": {"ok": True}})
    if m == "block/open":
        bid = p["block_instance_id"]
        blocks.setdefault(bid, {"filter": "all", "items": []})
        render(bid)
    elif m == "block/action":
        bid = p["block_instance_id"]
        st = blocks.setdefault(bid, {"filter": "all", "items": []})
        act, payload = p.get("action_id", ""), p.get("payload") or {}
        if act == "add" and (payload.get("value") or "").strip():
            st["items"].append({"id": str(len(st["items"]) + 1), "title": payload["value"].strip(), "done": False})
        elif act == "filter" and payload.get("value"):
            st["filter"] = payload["value"]
        elif act.startswith("toggle:"):
            tid = act.split(":", 1)[1]
            for it in st["items"]:
                if it["id"] == tid:
                    it["done"] = bool(payload.get("checked"))
        render(bid)
    elif m == "block/close":
        blocks.pop(p.get("block_instance_id"), None)
    elif m == "lpp/shutdown":
        break
```

### Exemplo B — Node / TypeScript (`index.mjs`, zero build)

```js
import readline from "node:readline";

const send = (m) => process.stdout.write(JSON.stringify(m) + "\n");
const rl = readline.createInterface({ input: process.stdin });

rl.on("line", (line) => {
  if (!line.trim()) return;
  const req = JSON.parse(line);
  if (req.id !== undefined) send({ jsonrpc: "2.0", id: req.id, result: { ok: true } });
  if (req.method === "block/open") {
    const ws = req.params?.workspace?.name || "Sem workspace";
    send({
      jsonrpc: "2.0",
      method: "ui/update",
      params: {
        block_instance_id: req.params.block_instance_id,
        root: {
          type: "vstack",
          gap: 10,
          padding: 16,
          children: [
            { type: "text", value: `Workspace: ${ws}`, variant: "title" },
            { type: "badge", label: "Node LPP v1", tone: "success" },
          ],
        },
      },
    });
  }
});
```

### Exemplo C — Bash (`main.sh` com `jq`)

```bash
#!/usr/bin/env bash
set -euo pipefail
while IFS= read -r line; do
  [ -z "$line" ] && continue
  method=$(jq -r '.method // empty' <<<"$line")
  id=$(jq -r '.id // empty' <<<"$line")
  [ -n "$id" ] && printf '{"jsonrpc":"2.0","id":%s,"result":{"ok":true}}\n' "$id"
  if [ "$method" = "block/open" ]; then
    bid=$(jq -r '.params.block_instance_id' <<<"$line")
    now=$(date +"%H:%M:%S")
    jq -cn --arg bid "$bid" --arg now "$now" '{
      jsonrpc:"2.0", method:"ui/update",
      params:{ block_instance_id:$bid, root:{
        type:"vstack", gap:8, padding:14, children:[
          {type:"text", value:"Relógio Bash", variant:"title"},
          {type:"text", value:$now, variant:"mono"}
        ]
      }}
    }'
  fi
done
```

### Exemplo D — Plugin só de Tema (sem `command`)

`plugin.toml`:
```toml
id = "meu-tema"
name = "Meu Tema"
version = "0.1.0"
description = "Tema escuro personalizado."

[[contributes.themes]]
id = "meia-noite"
name = "Meia-noite"
path = "themes/meia-noite.json"
```

`themes/meia-noite.json`:
```json
{
  "dark": true,
  "bg": "#0b0e14",
  "pane": "#111622",
  "raise": "#182032",
  "hover": "#1f2940",
  "line": "#25314d",
  "focus": "#7dd3fc",
  "fg": "#e6edf7",
  "mut": "#8c9ab8",
  "acc": "#7dd3fc",
  "warn": "#fbbf24",
  "ok": "#4ade80",
  "bad": "#f87171",
  "background_image": "assets/fundo.png",
  "background_opacity": 0.22
}
```
(`background_image` é opcional: caminho relativo dentro da pasta do plugin, `png`/`jpg`/`jpeg`/`webp` até 8 MiB; `background_opacity` entre `0.0` e `1.0`, padrão `0.22`.)

### Exemplo E — Plugin de Slot substituível (`sidebar`, `tabbar` ou `header`)

Plugins podem substituir a **barra lateral** (`sidebar`), a **barra de abas** (`tabbar`, incluindo botões da janela) ou o **cabeçalho do painel** (`header`). A marca/nome **Flux** e o mascote permanecem sempre protegidos pelo núcleo.

`plugin.toml`:
```toml
id = "minha-tabbar"
name = "Minha Tabbar"
version = "0.1.0"
command = ["python3", "-u", "main.py"]

[[contributes.slots]]
id = "pills"
slot = "tabbar"             # "sidebar" | "tabbar" | "header"
title = "Abas em Pills"
```

Fluxo LPP v1 para slots:
- O daemon envia `slot/render` com `{ "slot": "tabbar", "slot_id": "pills", "state": { "workspaces": [...], "tabs": [...], "focused_tab": "...", "pane_count": 1, "review_open": false, "sidebar_collapsed": false, "sidebar_side": "left", "tabbar_edge": "top", "daemon_connected": true } }`.
- O plugin responde enviando `slot/update` com `{ "slot": "tabbar", "root": <UiNode> }`.
- Cliques em `box`/`button` do slot chegam em `slot/action` (`{ "slot", "action_id", "payload" }`).
- Para acionar comandos nativos do Flux, o plugin envia `app/action` com `action` entre:
  `workspace.select`, `workspace.new`, `tab.select`, `tab.close`, `tab.new`, `pane.split`, `review.toggle`, `sidebar.toggle`, `settings.open`, `palette.open`, `window.minimize`, `window.maximize`, `window.close`.
- O usuário seleciona o slot em **Configurações → Aparência → Slots substituíveis** (e pode restaurar tudo na hora com **`Ctrl+Alt+Shift+R`**).

---

## 9. Checklist final ao entregar um plugin

1. Fez a rodada curta de perguntas antes de codar (quando faltava contexto)?
2. Instalou com `flux_install_plugin` (ou, sem a ferramenta, salvou em `~/.config/flux/plugins/<id>/`)?
3. Deixou `place` omitido (`right`) por padrão, só mudando se o usuário pediu explicitamente?
4. Usou apenas os nós `UiNode` da seção 6 e nunca escreveu logs em `stdout`?
5. A instalação respondeu sem erro (ou `flux plugin list --json` mostra `"error": null`)?
6. Avisou o usuário para ativar o interruptor em **Configurações → Plugins** (opt-in por segurança; hot-reload sem reiniciar) e como abrir pelo `+`, `Ctrl+K` ou **Configurações → Aparência**?
