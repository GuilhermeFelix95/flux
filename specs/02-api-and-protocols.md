# 02 — API, Protocolos e Extensibilidade

**Navegador (só interface):** `official.browser_data` (perfis detectados e favoritos), `official.browser_import {source}` (cookies e favoritos; senhas não), `official.browser_clear` e `bot.browser_access {thread_id, allow?}`. Bots sem autorização recebem o comando com `--guest`, sem os logins salvos. É uma orientação ao agente, não um isolamento: quem tem acesso ao terminal lê os arquivos da sessão.

## 1. IPC Local (`flux-app` / `flux-cli` ↔ `flux-daemon`)

- **Transporte**: Unix Domain Socket (`$XDG_RUNTIME_DIR/flux/daemon.sock` no Linux; equivalente em `~/Library/Application Support/flux/` no macOS) ou Named Pipe (`\\.\pipe\flux-daemon-<user>`) no Windows.
- **Framing**: `u32` big-endian (tamanho em bytes do payload) + payload UTF-8 **JSON-RPC 2.0**. Limite máximo por frame: **16 MiB**.
- **Versionamento**: `protocol_version: "1.0"` validado em `daemon.hello`.

### Namespaces RPC

| Namespace | Métodos principais | Descrição |
| --- | --- | --- |
| **`daemon.*`** | `daemon.hello`, `daemon.status`, `daemon.claim_ui`, `daemon.shutdown`, `daemon.reload_config` | Handshake, métricas do daemon, desligamento e hot-reload do `config.toml` |
| **`project.*`** | `project.list`, `project.add`, `project.remove` | Registro de repositórios/pastas raiz |
| **`workspace.*`** | `workspace.list`, `workspace.create` (`existing: true` faz checkout de uma branch local já existente), `workspace.branches` (branches locais sem checkout), `workspace.remove`, `workspace.diff`, `workspace.file_read`, `workspace.file_write`, `workspace.checkpoint`, `workspace.checkpoints`, `workspace.rollback` | Worktrees opcionais, árvore/leitura/escrita segura de arquivos, diffs e checkpoints |
| **`terminal.*`** | `terminal.create`, `terminal.list`, `terminal.attach`, `terminal.detach`, `terminal.snapshot`, `terminal.input`, `terminal.resize`, `terminal.scroll`, `terminal.select`, `terminal.selection`, `terminal.kill` | Gerenciamento de PTYs + grid `alacritty_terminal` dentro do daemon |
| **`acp.*`** | `acp.providers`, `acp.thread_create`, `acp.thread_list`, `acp.thread_history`, `acp.thread_delete`, `acp.prompt`, `acp.cancel`, `acp.set_mode`, `acp.resolve_permission` | Sessões ACP, envio de prompts, streaming e decisões de permissão |
| **`inbox.*`** | `inbox.list`, `inbox.mark_read`, `inbox.dismiss`, `inbox.focus` | Consulta e resolução de notificações de agentes |
| **`plugin.*`** | `plugin.list`, `plugin.enable`, `plugin.disable`, `plugin.restart`, `plugin.reload`, `plugin.delete`, `plugin.command_exec`, `plugin.block_action` | Ciclo de vida, remoção, comandos e interação com blocos `ui`/`tui` |

### Exemplos de Request / Response / Event

```json
// Request: criar workspace com worktree opcional
{
  "jsonrpc": "2.0",
  "id": 12,
  "method": "workspace.create",
  "params": {
    "project_id": "proj_flux",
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
    "path": "/home/user/.local/share/flux/worktrees/proj_flux/feat-acp-permissions",
    "branch": "flux/feat-acp-permissions",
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
    "command": "cargo test -p flux-daemon permissions",
    "diff_preview": null
  }
}
```

Seleção no terminal (vive no emulador do daemon; as células selecionadas chegam no `terminal.grid` com o bit `128` de `flags`):

- `terminal.select { id, col, row, right?, clicks? }` → `{}`. Com `clicks` inicia (1 célula, 2 palavra, 3 linha); sem, estende a atual. `row` fora da tela rola o histórico.
- `terminal.selection { id }` → `{ text | null }`.

Eventos de assinatura (`daemon -> client`): `workspace.updated`, `terminal.output` (bytes em base64, após `terminal.attach`), `terminal.grid` (linhas alteradas, após `terminal.attach` com `grid: true`), `terminal.state_changed`, `acp.event`, `inbox.updated`, `plugin.state_changed`, `plugin.block_updated`, `plugin.status_updated`.

---

### Ponte Wi-Fi para Expo Go (Linux)

Em **Configurações → Dispositivos**, a interface privada do desktop controla
`mobile.status`, `mobile.enable`, `mobile.disable`, `mobile.invite`,
`mobile.confirm`, `mobile.reject` e `mobile.revoke`. A ponte começa desativada.
Ao ativar, o daemon reserva uma porta TCP e grava a preferência, a porta e sua
chave NaCl no SQLite privado do Flux. O próximo daemon tenta abrir a mesma porta.
Desativar fecha a escuta e cancela os convites. A autorização de cada aparelho
permanece até revogação. Turnos já iniciados continuam no desktop.

O desktop sugere o IPv4 de uma interface física ativa, priorizando interfaces
com rota padrão de menor métrica. Bridges Docker e outras interfaces virtuais
ficam na seleção **Avançado**. Em VPNs, redes com várias interfaces ou quando
não houver sugestão, escolha o endereço que o celular alcança.

O QR de pareamento contém a versão, o IPv4 local, a porta, a chave **pública**
do desktop e um convite aleatório de 32 bytes. O primeiro pedido autenticado com
o convite válido o consome e mostra o mesmo código de seis caracteres nos dois
aparelhos. O convite e a confirmação têm, juntos, até dois minutos. A chave
pública do aparelho só entra na lista de autorização após confirmação explícita
no PC. A chave privada do aparelho fica no SecureStore.

O WebSocket `/flux-mobile/v1` recebe conexões por IPv4 privado ou link-local.
Cada conexão recebe um desafio aleatório de 32 bytes e pode enviar uma única
requisição. O envelope inclui a chave pública do aparelho e uma caixa NaCl
(X25519/XSalsa20-Poly1305, RustCrypto no desktop e TweetNaCl no Expo Go).
O servidor valida o desafio dentro do texto autenticado. A resposta também
inclui o desafio dentro da caixa e é autenticada com a chave do desktop
obtida no QR. Os nonces aleatórios de 24 bytes têm primeiro byte distinto
para cada direção. O servidor rejeita caixas adulteradas, chaves de baixa
ordem e mensagens de outras conexões. Os limites são 64 KiB por quadro de
entrada, 1 MiB de resposta antes da codificação e 16 conexões concorrentes.
O transporte usa chaves estáticas e não oferece sigilo retroativo se uma chave
privada for comprometida. Endereços, tamanhos dos quadros e a chave pública do
aparelho ficam visíveis na rede.

- `pair` recebe o convite. `device.status` informa o estado daquele aparelho.
- `project.list` retorna apenas `id` e `name` dos projetos locais.
- `chat.list {project_id, offset?}` retorna até 40 conversas por página, da mais
  nova à mais antiga, com ID, título, estado e nome da worktree quando aplicável.
  Aparelhos pareados podem abrir conversas comuns de projetos, inclusive as
  iniciadas no desktop. Flux Bot, bots, subagentes, acompanhamentos e workspaces
  arquivados ficam fora do recorte. `chat.create {project_id}` cria no workspace
  principal com o provedor padrão e o modo Perguntar. Conversas criadas pela
  ponte com vínculo ficam acessíveis ao aparelho de origem enquanto autorizado.
  Revogar o aparelho encerra esse acesso e preserva a conversa no desktop.
- `chat.prompt {thread_id, text, attachment_ids?}` aceita até 8 KiB de texto
  e até dez anexos. Uma mensagem pode conter só anexos. O envio usa o mesmo
  encaminhamento e a mesma fila ACP do desktop. `turn_id` é nulo na fila.
  `chat.turn {thread_id, turn_id}` continua disponível para consultar um turno.
- `chat.attachment.begin {thread_id, name, size_bytes}` devolve um ID opaco
  vinculado ao aparelho e à conversa. `chat.attachment.append {thread_id,
  upload_id, offset, data}` recebe até 32 KiB de dados em base64url sem padding
  e devolve o próximo offset em bytes. `chat.attachment.discard {thread_id,
  upload_id}` libera um envio pendente. O limite é de 20 MiB por anexo e dez
  envios pendentes por aparelho. O daemon verifica tamanho, sequência e tipo
  de conteúdo antes de admitir a mensagem. São aceitos PNG, JPEG, WebP, GIF,
  PDF, TXT, Markdown, CSV e JSON. Os arquivos aceitos têm nomes gerados pelo
  daemon e ficam em `mobile-attachments/<thread_id>` no diretório de estado do Flux.
  Envios pendentes expiram após cinco minutos de inatividade e são descartados
  ao revogar o aparelho ou desativar a ponte.
- `chat.state {thread_id}` retorna título, agente, modo, opções da sessão,
  os oito turnos mais recentes, um resumo dos encaminhamentos, até doze itens da
  fila e até doze permissões pendentes. O app consulta snapshots enquanto está em
  primeiro plano. A resposta de cada turno é limitada a 12.288 caracteres. O
  resumo inclui até doze ferramentas por turno a partir dos 128 eventos mais
  recentes do turno, com categoria e estado de vocabulário fechado. Pedidos de
  aprovação incluem um ID opaco e a categoria. `history_head` indica o último
  turno salvo e `history_revision` identifica sua versão. `question_id`
  identifica uma pergunta estruturada pendente.
  `waiting_desktop` sinaliza pedidos de credenciais ou aprovação de worktree.
- `chat.history {thread_id, revision, cursor?, after?}` lista turnos salvos em ordem
  decrescente, com até oito turnos e 192 KiB de dados por página antes da
  codificação. Cada item em `parts` tem `turn`, `data` em base64 padrão e
  `done`. Concatene os bytes do mesmo turno até `done` antes de ler seu JSON.
  Use `next` como cursor da página seguinte. `after` limita a leitura aos
  turnos mais novos que um número já sincronizado. O cursor mantém a posição
  quando chegam mensagens novas. Se o desktop voltar a um turno anterior ou
  reabrir a sessão, a nova revisão invalida as páginas anteriores.
  O histórico inclui o texto salvo das mensagens,
  das respostas e dos encaminhamentos, metadados de anexos e os resumos de
  categoria e estado das ferramentas. Comandos, caminhos de anexos, entradas,
  saídas e diffs estruturados ficam no desktop.
- Turnos de `chat.state` e `chat.history` incluem `images`, até dez descritores
  `{id, label, source}` por turno (`attachment`, `visual`, `agent` ou `tool`). O snapshot
  não contém caminhos ou bytes das imagens. `chat.image {thread_id, turn_id,
  image_id, offset}` só resolve IDs emitidos para aquele turno e revalida a
  autorização do aparelho à conversa em cada chamada. Devolve `{data, mime_type,
  offset, total, done}`: base64 padrão de até 32 KiB, MIME `image/png` e o próximo
  offset. O cliente deve solicitar a imagem por ação do usuário.
  Anexos de imagem registrados, blocos ACP `Image` do agente e imagens inline
  em `ToolCall/ToolCallUpdate.content` padrão ACP (primeiros 1.024 itens) são
  decodificados com limite de 20 MiB de entrada, 8.192 pixels por lado e 64 MiB
  de alocação. PNG/JPEG/WebP/GIF viram PNG estático, até 2.048 pixels por lado e
  4 MiB de saída; dados inválidos ou fora dos limites retornam `invalid_image`.
  Arquivos anexados precisam ser regulares; a abertura usa `openat2` sem seguir
  links em nenhum componente, exigindo Linux 5.6 ou superior e falhando fechado.
  Desenhos do `flux_show_visual` usam o mesmo renderizador resvg do desktop,
  com resolvers de arquivos, URLs e dados embutidos desativados. O subconjunto
  móvel aceita formas, texto, gradientes e clipping; rejeita scripts, eventos,
  foreignObject, filtros, padrões e referências `use`, com até 200 KiB, 4.000
  nós e 32 níveis de elementos. O SVG original nunca é enviado ao celular.
  Até dez blocos `Image` do agente são persistidos por turno; o desktop ainda
  não desenha esse tipo de bloco inline, enquanto visuais SVG continuam no
  caminho existente. Os descritores móveis são cacheados em até 64 turnos,
  invalidados na próxima inserção/remoção de evento, sem copiar blobs de tools
  para o polling. O cache da ponte guarda até oito PNGs e 8 MiB no total por cinco minutos, e
  é limpo ao revogar aparelhos ou desativar a ponte. Links e caminhos mencionados
  em Markdown, SVG externo, URIs ACP (`resource_link`), resources embutidos e
  imagens dentro de `rawOutput` genérico de ferramentas não são transformados
  em acesso a arquivos ou fetch.
- `chat.question {thread_id, question_id, offset?}` devolve a pergunta ACP em
  fragmentos de até 192 KiB, com `data` em base64 padrão e `next` em bytes.
  `chat.question.answer {thread_id, question_id, cancelled, answers}` recebe
  as respostas em ordem. Cada resposta tem os índices das opções em `selected`
  e um `custom` opcional de até 1.024 bytes. O cancelamento leva uma lista vazia.
  A primeira resposta aceita no desktop ou no celular consome o mesmo pedido.
- `chat.providers {thread_id}` retorna ID e rótulo dos agentes instalados.
  `chat.options.load {thread_id}` inicia ou retoma a sessão ACP de uma conversa
  ociosa para consultar as opções reais de modelo e esforço. `chat.provider.set
  {thread_id, provider_id}` usa a troca de agente com contexto do desktop.
  `chat.config.set {thread_id, provider_id, config_id, value}` valida a escolha
  contra as opções anunciadas pela sessão e a aplica no ACP. `chat.state`
  informa se a escolha está sendo aplicada, se falhou e qual valor o agente
  anunciou. O snapshot mostra até quatro opções de configuração e até cem
  escolhas por opção. As escolhas confirmadas são persistidas por conversa e provedor.
  As alterações móveis preservam as preferências globais do desktop.
- `chat.permission.decide {thread_id, permission_id, decision}` aceita
  `approve_once`, `deny` e `allow_all`. A primeira decisão no desktop ou no
  telefone consome o pedido no ACP. `allow_all` também grava o modo autônomo
  naquela conversa para pedidos futuros. Pedidos já pendentes são decididos
  individualmente. `chat.permission.mode.set {thread_id, mode}` aceita
  `ask`, `auto_edit` ou `autonomous` e retorna `{mode}`. O modo é persistido
  na conversa e aparece em `chat.state`. Os pedidos
  pendentes continuam aguardando decisão individual. O modo padrão do
  desktop fica como estava. `chat.permission.ask {thread_id}` continua
  disponível para voltar ao modo Perguntar.
  As ações móveis não mudam o modo padrão nem exigem biometria.
- Cada operação exige autorização ativa do aparelho. O daemon também checa o
  recorte da conversa em cada consulta ou alteração. A fila e os pedidos
  pendentes seguem o ciclo do ACP em memória. Após reinício, permanecem os
  vínculos, o modo, as escolhas confirmadas e o histórico gravado.

A rede móvel só despacha essas operações tipadas. O canal do daemon não fica
exposto pela porta Wi-Fi. O roteiro para aparelhos físicos está no
[README do app móvel](../../flux-web/mobile/README.md).

### Protótipo remoto iroh (Linux, separado do IPC)

O endpoint é exclusivo da build experimental e fica desligado sem um ID de cliente explícito. Para ativá-lo, pare a instância atual do daemon e execute:

```sh
FLUX_EXPERIMENTAL_REMOTE_CLIENT_ID=<id-publico-iroh-do-cliente> \
  cargo run -p flux-daemon --features remote-experimental
```

- O daemon imprime o próprio ID iroh no stderr. Esse ID muda a cada reinício. O transporte usa a descoberta e o relay padrão da iroh (`presets::N0`). A autorização é feita manualmente no computador. O pareamento por QR depende de confirmação no desktop e fica pendente.
- Conecte ao ID impresso com ALPN `flux-remote/0`. O daemon verifica o ID autenticado pelo iroh antes de ler RPCs; somente o ID configurado é aceito. Não forneça a chave privada do cliente ao daemon.
- Abra um único stream bidirecional por conexão e envie requisições JSON-RPC 2.0 com ID numérico ou string, usando o framing do IPC. Limites: **64 KiB por requisição**, **16 MiB por resposta**, **15 s** para abrir o stream ou ler o próximo frame. Há uma sessão ativa por vez.
- Envie `daemon.hello` com `{"protocol_version":"1.0"}` no início de cada conexão. Os outros métodos aceitos são:

  | Método | Parâmetros | Resultado |
  | --- | --- | --- |
  | `project.list` | `{}` | Lista de `id`, `name` e `root_path` dos projetos locais |
  | `chat.create` | `{project_id}` | `{thread_id}` da nova conversa no workspace principal, com o provedor padrão e modo `ask` |
  | `chat.prompt` | `{thread_id, text}` | `{turn_id}` do turno iniciado. Aceita até 8 KiB de texto e exige conversa ociosa em modo `ask` |
  | `chat.turn` | `{thread_id, turn_id}` | `{status, text, truncated}` do turno. O texto acumulado é limitado a 32.768 caracteres Unicode |

- `chat.turn` pode ser consultado até o estado terminal `completed`, `error` ou `cancelled`. Os estados intermediários são `running` e `waiting_desktop`. Aprovações e outras respostas do usuário seguem pelo fluxo existente do desktop.
- O endpoint acompanha somente a conversa móvel mais recente e o último turno iniciado pelo celular nela, mesmo que o cliente use uma conexão nova para consultar o turno. Conversas anteriores continuam no desktop. A interface remota não expõe histórico, payloads de ferramentas, cofre ou métodos genéricos do IPC.

## 2. Integração ACP (Chat + BYOS)

O `flux-daemon` usa o SDK oficial em Rust **`agent-client-protocol`** 5.x (feature `process`), com ACP v1.

### Descoberta e configuração de provedores BYOS

Na inicialização (e ao recarregar config), o daemon verifica binários no `PATH` e adaptadores configurados em `config.toml`:

| Provedor | ID | Comando padrão / adaptador | Observação |
| --- | --- | --- | --- |
| **OpenCode** | `opencode` | `opencode acp` | ACP nativo |
| **Claude Code** | `claude` | `claude-agent-acp` (ou adaptador configurado) | BYOS sobre assinatura local do `claude` |
| **Codex** | `codex` | `codex-acp` (ou adaptador configurado) | BYOS sobre login local do `codex` |
| **Gemini CLI** | `gemini` | `gemini --experimental-acp` (ou config) | ACP nativo/flag |
| **Custom** | `<slug>` | Qualquer comando ACP definido em `config.toml` | Ex.: agentes internos ou comunitários |

> O Flux ADE não revende tokens nem solicita chaves se a CLI já estiver autenticada localmente.

### Mapeamento de operações ACP no daemon

Métodos do cliente:

| Método | Parâmetros | Resposta |
| --- | --- | --- |
| `acp.providers` | — | `[{id, command, available}]` |
| `acp.thread_create` | `workspace_id`, `provider_id?`, `mode?` | `{id, workspace_id, provider_id, title, mode, state}` |
| `acp.thread_list` | — | lista de threads |
| `acp.thread_history` | `thread_id` | `{thread, turns, events, pending, config_options, subagents}` inclui as delegações diretas da conversa. A conexão passa a receber os `acp.event` da thread e aquece a sessão ACP |
| `acp.thread_delete` | `thread_id` | `{}`; encerra o agente e apaga histórico e checkpoints |
| `acp.thread_rename` | `thread_id`, `title` | `{id, title}`; atualiza `agent_threads.title` no SQLite (validado: trim, `1..=80` chars) e emite evento para atualizar a barra de abas imediatamente (persistente entre reinícios) |
| `acp.prompt` | `thread_id`, `text` | `{}`; um turno por vez |
| `acp.cancel` | `thread_id` | `{}`; pedidos pendentes são respondidos como cancelados |
| `acp.set_mode` | `thread_id`, `mode` | `{}`; limpa as aprovações de sessão |
| `acp.set_provider` | `thread_id`, `provider_id` | `{}`; troca o provedor na mesma thread e prepara *context handoff* portátil (~48k chars) para o próximo prompt |
| `acp.set_config` | `thread_id`, `config_id`, `value` | `{}`; envia `session/set_config_option` ao agente (modelo e effort) |
| `acp.resolve_permission` | `thread_id`, `request_id`, `decision` | `{}` |

`acp.event` traz `{thread_id, workspace_id, turn, kind, data}`, com `kind` em: `turn_started`, `message`, `thought`, `tool_call`, `tool_call_update`, `plan`, `permission_requested`, `permission_resolved`, `mode`, `provider`, `config_options`, `state`, `error`, `turn_finished` e `resync` (recarregar o histórico).

Comportamento:

- O processo do agente sobe no primeiro prompt e vive enquanto o daemon viver. Depois de reiniciar, o daemon usa `session/load` quando o agente suporta; senão a conversa do agente recomeça (o histórico do Flux continua visível).
- Cada turno ganha um checkpoint antes e outro depois; `turns[].checkpoint` é `"antes..depois"`. Fora de um repositório Git não há checkpoint.
- Permissões: leitura e busca dentro do workspace passam sozinhas; `auto_edit` libera edições dentro dele; `autonomous` libera tudo. A resposta ao agente é sempre `allow_once` ou `reject`, nunca `allow_always`. "Aprovar na sessão" vale para a mesma ferramenta com o mesmo título.
- O cliente não anuncia `fs/*` nem `terminal/*`: os agentes usam as próprias ferramentas. A validação de caminho se baseia nas `locations` informadas pelo agente.
- `InboxItem` persistido (`inbox.*`) ainda não existe; o `Inbox` é derivado do estado das threads e terminais.

---

## 3. Flux Plugin Protocol (LPP v1)

O **LPP** permite escrever plugins em **qualquer linguagem** (TypeScript/Node/Bun, Python, Go, Rust, C#, Bash, etc.) sem embutir VMs no binário da Flux.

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
- **Handshake (`daemon -> plugin`)**: `lpp/initialize` informa `flux_version`, `lpp_version: "1.0"`, `plugin_dir`, `data_dir` e `config`.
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

### Estado da Fatia 1

- **RPC do app para o daemon**: `plugin.list`, `plugin.blocks`, `plugin.reload`, `plugin.enable`, `plugin.disable`, `plugin.restart`, `plugin.delete`, `plugin.command_exec`, `plugin.block_open`, `plugin.block_action`, `plugin.block_close`. Eventos saem em `plugin.event` (`state`, `block_updated`, `reloaded`).
- **Remoção de plugins do usuário**:
  - `PluginInfo.removable: bool` — `true` apenas para plugins instalados em `<config_dir>/plugins/<id>`; `false` para plugins oficiais embutidos do repositório em dev (ou caminhos externos).
  - RPC `plugin.delete({ plugin_id })` — valida que o diretório canonicalizado do plugin fica estritamente dentro de `<config_dir>/plugins/` (bloqueando *path traversal*), encerra/desativa o subprocesso e blocos abertos, remove a pasta do plugin e suas chaves em `plugin_kv`, e emite `plugin.event` (`reloaded`).
- **Plugin para daemon**: `ui/update`, `kv/get`, `kv/set`, `workspace/list`.
- **Descoberta**: `<config_dir>/plugins`, `plugins.extra_paths` e, só em build de desenvolvimento, `plugins/` do repositório. O diretório atual nunca é varrido. `id` aceita letras, números, `-` e `_`; `flux` é reservado.
- **Ciclo de vida**: por segurança, todo plugin recém-descoberto começa **`disabled`** (opt-in) até o usuário ativar o interruptor em **Configurações → Plugins** (persistido em `plugin_kv`). Ao ativar ou executar `plugin.reload`, o daemon recarrega os arquivos e emite evento `plugin.event` (`reloaded`/`state`) para atualizar a interface em tempo real sem reiniciar o app. O processo sobe na primeira ação; plugin ativo com `status_items` sobe junto com o daemon e ao ser ativado, para o item voltar à barra. Desativar fecha os blocos. `stderr` vai para o log, reescrito a cada início; a última linha aparece como erro em caso de crash.
- **Timeout e reinício**: requisições RPC do daemon ao plugin usam `plugins.rpc_timeout_ms` (padrão `5000` ms; zero é rejeitado); se o plugin não responder, é marcado `crashed` com método e prazo no erro. Em crash, até 3 reinícios automáticos com backoff exponencial (`1s`, `3s`, `10s`), inclusive quando `ensure_running` é acionado por mudança de slot; durante o backoff ou após o limite, o processo não sobe até uma ação explícita (`plugin.restart`/reativação), e o contador não é zerado por tempo de uptime.
- **Nós de interface** — `chart` renderiza barras e linhas com até 8 séries de 64 pontos. `split` distribui dois filhos por eixo e proporção. `input` aceita uma linha. O suporte a `multiline` continua pendente.

---

### Temas e posições de painel (entrega 1)

```toml
# Plugin só de tema não precisa de `command`.
[[contributes.themes]]
id = "nord"
name = "Nord"
path = "themes/nord.json"   # relativo à pasta do plugin, sem sair dela

[[contributes.blocks]]
id = "notas"
title = "Notas"
kind = "ui"
place = "right"             # "right" (padrão) | "left" | "bottom" | "tab" | "float"
size = 320                  # largura ou altura inicial em px
open = "manual"             # "manual" (padrão) | "startup"
```

Arquivo de tema: `dark` (bool), cores `#RRGGBB` em `bg`, `pane`, `raise`, `hover`, `line`, `focus`, `fg`, `mut`, `acc`, `warn`, `ok`, `bad` e `ansi` (16). Cor ausente herda o tema base (escuro ou claro, conforme `dark`). Arquivo inválido ou maior que 64 KiB é ignorado e o motivo aparece em Configurações → Plugins.

### Comandos `@` nativos do Flux no chat

Comandos e skills do Flux no chat usam sempre o prefixo **`@`** (nunca `/`):

- **Autocomplete `@`**: ao digitar `@` no composer do chat, abre um popover filtrável em tempo real reunindo comandos nativos do Flux (`@plugin-flux`), comandos anunciados pelo agente ACP (`AvailableCommandsUpdate`) e skills instaladas (`~/.agents/skills`, `~/.claude/skills`, `~/.codex/skills`, `~/.gemini/config/skills` e skills do workspace, via RPC `acp.skills`). Navegação com `↑`/`↓`, seleção com `Enter`/`Tab`/clique e fechamento com `Esc`.
- **`@plugin-flux`**: injeta automaticamente no contexto enviado ao agente ACP a documentação oficial de plugins ([docs/plugins.md](../docs/plugins.md)) com exemplos (Python, Node/TS, Bash, tema), guia de erros comuns, protocolo de rodada curta de perguntas antes de criar o plugin e o diretório real de plugins do usuário (`<config_dir>/plugins/`), mantendo a mensagem original limpa no histórico. Blocos `ui` ficam na sidebar direita (`place = "right"`) por padrão e só desenham em outra região (`float`, `bottom`, `left`, `tab`) quando descrito explicitamente no prompt.
- **Tradução transparente**: ao enviar `@<comando>` de um comando ACP ou skill instalada no início do prompt, o daemon traduz para `/<comando>` no `wire_prompt` enviado ao agente, mantendo `@<comando>` na UI e no histórico.

### Persistência de estado

- **Daemon (SQLite `plugin_kv` em `flux:prefs`)**: último modo de permissão (`ask` / `auto_edit` / `autonomous`) e último provedor escolhidos passam a valer para novas conversas e após reiniciar.
- **App (`~/.config/flux/ui.json`)**: persiste tema, tema de plugin, workspace ativo, aba ativa, modo dividido (`split`), sidebar recolhida, painel de Review aberto e sua largura, posições/tamanhos dos painéis de plugin e lista de blocos de plugin abertos (`open_blocks`).

### Entrega 2 — Fatia A: nó livre `box` e `float` configurável (aprovado)

- **Nó `box` no `UiNode` v1** (100% GPUI nativo, sem WebView):
  - Layout: `direction` (`"column"` | `"row"`), `gap`, `padding`, `px`, `py`, `align` (`"start"` | `"center"` | `"end"` | `"stretch"`), `justify` (`"start"` | `"center"` | `"end"` | `"between"`), `width`, `height`, `min_width`, `max_width`, `flex` (bool/f32), `wrap` (bool).
  - Visual: `bg`, `hover_bg`, `border_color`, `border_width`, `radius`, `opacity`, `color` (aceita tokens do tema `"bg"`, `"pane"`, `"raise"`, `"hover"`, `"line"`, `"focus"`, `"fg"`, `"mut"`, `"acc"`, `"warn"`, `"ok"`, `"bad"` OU hex `#RRGGBB` / `#RRGGBBAA`).
  - Interação: `action_id?` (torna o `box` clicável emitindo `block/action` com `payload`), `payload?`, `children: UiNode[]`.
- **`float` configurável no `plugin.toml`** (`[[contributes.blocks]]`):
  - `anchor`: `"top-right"` (padrão) | `"top-left"` | `"bottom-right"` | `"bottom-left"` | `"center"`
  - `width` / `height` (px, opcionais, clampados ao viewport)
  - O usuário pode arrastar o card flutuante pelo cabeçalho para qualquer posição da janela; a posição persiste em `ui.json` (`float_pos`).
- **Imagem de fundo em plugins de tema** (`themes/*.json`):
  - `background_image?: string` — caminho relativo dentro da pasta do plugin (`png`, `jpg`, `jpeg`, `webp`, máximo 8 MiB, validado contra path traversal pelo daemon).
  - `background_opacity?: number` — opacidade da imagem sobre `bg` (`0.0..=1.0`, padrão `0.22` para preservar legibilidade).

**Entregas seguintes**: (3) atalhos, eventos e itens de status. Qualquer linguagem em todas: o protocolo continua por processo separado, sem VM embutida.

### Entrega 2 — Fatia B: Slots substituíveis, ações nativas e reposicionamento (aprovado)

Plugins em qualquer linguagem podem substituir as regiões `sidebar`, `tabbar` e `header` usando a mesma árvore `UiNode` (100% GPUI nativo).

#### Manifesto (`plugin.toml`)

```toml
[[contributes.slots]]
id = "compact-sidebar"
slot = "sidebar"            # "sidebar" | "tabbar" | "header"
title = "Sidebar Compacta"
width = 220                 # opcional (px), só para sidebar
height = 40                 # opcional (px), só para tabbar/header
```

#### Protocolo LPP v1 para slots

- **Daemon → Plugin (`slot/render`)**: enviado ao ativar o slot e sempre que o estado relevante do app muda (com dedup no daemon).
  ```json
  {
    "slot": "sidebar",
    "slot_id": "compact-sidebar",
    "state": {
      "workspaces": [{ "id": "...", "name": "projeto teste", "branch": "main", "active": true, "is_worktree": false }],
      "tabs": [{ "id": "...", "title": "Conversa", "kind": "chat", "workspace_id": "...", "active": true, "busy": false }],
      "focused_pane": 0,
      "pane_count": 1,
      "review_open": false,
      "sidebar_collapsed": false,
      "sidebar_side": "left",
      "tabbar_edge": "top",
      "daemon_connected": true
    }
  }
  ```
- **Plugin → Daemon (`slot/update`)**: envia `{ "slot": "sidebar", "root": <UiNode> }` (sujeito aos mesmos guardrails de 512 KiB, 600 nós e dedup de `ui/update`).
- **Plugin → Daemon → App (`app/action`)**: permite ao plugin de slot disparar ações nativas do Flux sem acesso direto à memória do app:
  - `workspace.select` (`{ workspace_id }`), `workspace.new` (`{ project_id }`)
  - `tab.select` (`{ tab_id }`), `tab.close` (`{ tab_id }`), `tab.new` (`{ kind?: "chat" | "terminal" }`)
  - `pane.split`, `review.toggle`, `sidebar.toggle`, `settings.open`, `palette.open`
  - `window.minimize`, `window.maximize`, `window.close`
- **RPC App → Daemon**:
  - `plugin.slots` — lista contribuições de slot disponíveis (somente de plugins habilitados).
  - `plugin.slot_state` — envia snapshot ao vivo do app para o daemon redistribuir aos plugins de slot ativos.
  - `plugin.disable_slots` — acionado pelo kill-switch `Ctrl+Alt+Shift+R`; desativa apenas os plugins que ocupam slots ativos e emite evento de atualização.

#### Regras de proteção e recuperação

1. **Marca imutável**: o bloco **Flux** (nome + mascote `brand/flux-icon.png`) é renderizado exclusivamente pelo núcleo. Plugins podem substituir todo o restante da `sidebar`, `tabbar` (incluindo controles de janela) e `header`, mas nunca ocultar, renomear ou substituir a marca/mascote.
2. **Fallback automático**: se um plugin de slot é desativado ou falha/crasha, o slot volta imediatamente para `Padrão (Flux)`.
3. **Kill-switch hardcoded (`Ctrl+Alt+Shift+R`)**: interceptado antes de qualquer plugin; desativa apenas plugins de slot, restaura a UI nativa na hora e exibe toast discreto com botão **Abrir Configurações → Plugins**.

---

## 4. Block SDK — Schema `UiNode` v1

O `flux-app` renderiza cada `UiNode` diretamente com componentes nativos do `gpui-component` (120 FPS, mesmo tema/tokens do núcleo, zero WebView).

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

Quando um plugin declara `kind = "tui"`, o daemon reserva um PTY gerenciado pelo `alacritty_terminal`, injeta as variáveis de ambiente `FLUX_SOCKET`, `FLUX_WORKSPACE_ID` e `FLUX_BLOCK_ID` e executa o `command` do plugin dentro do Dock nativo.

---

## 5. CLI `flux`

Todos os comandos aceitam **`--json`** para uso em scripts e plugins.

```text
flux daemon status|start|stop
flux ls [--json]                         # Lista projetos, workspaces e blocos ativos
flux project add [<dir>] | remove <id>   # Registra projetos
flux new <project> <name> [--base <ref>] [--branch <b>]  # Cria workspace em worktree
flux remove <workspace> [--force]        # Remove a worktree (a branch fica)
flux diff <workspace> [--turn <n>]       # Alterações atuais ou de um checkpoint
flux checkpoint|checkpoints <workspace>  # Salva ou lista checkpoints
flux rollback <workspace> <n> --yes      # Devolve os arquivos a um checkpoint
flux attach <block_id>                   # Conecta o terminal atual a um PTY do daemon (Ctrl+] sai)
flux kill <block_id>                     # Encerra o bloco e apaga o scrollback
flux run [<workspace>] [--cwd <dir>] [-- <cmd...>]  # Abre shell ou comando em bloco terminal
flux plugin list|reload|restart <id>     # Gerencia plugins LPP
flux config reload                       # Recarrega ~/.config/flux/config.toml
```

---

### Entrega 3: Atalhos de plugins, eventos assinados, itens de status e notificações (aprovado)

Plugins LPP podem registrar atalhos de teclado, assinar eventos do daemon, exibir pílulas de status na barra de abas e disparar notificações discretas.

#### Manifesto `[[contributes.keybindings]]`

```toml
[[contributes.keybindings]]
keys = "ctrl+alt+p"
command = "github-pr.create" # ou `block = "pr-panel"` para abrir/alternar um bloco diretamente
```

- `keys`: combinação normalizada em minúsculas separada por `+` (ex.: `"ctrl+alt+p"`, `"ctrl+shift+g"`, `"alt+1"`).
- `command`: `command_id` declarado pelo próprio plugin em `[[contributes.commands]]` (ou `block`: `block_id` declarado em `[[contributes.blocks]]` para abrir/alternar o bloco diretamente).
- **Prioridade e conflitos**:
  - Atalhos reservados do núcleo sempre vencem: `ctrl+k`, `ctrl+b`, `ctrl+,`, `ctrl+u`, `ctrl+\`, `ctrl+shift+t`, `ctrl+shift+d`, `ctrl+shift+w`, `ctrl+alt+shift+r`.
  - Se outro plugin habilitado já registrou a mesma combinação, o primeiro vence.
  - Conflitos são reportados no campo `keybinding_conflicts` do `PluginInfo` (retornado por `plugin.list`) e exibidos como aviso em **Configurações → Plugins**.
  - Atalhos ativos aparecem à direita do comando na Command Palette (`Ctrl+K`).

#### Eventos assinados (`event/dispatch`)

```toml
[contributes]
events = ["workspace.updated", "acp.turn_completed", "terminal.state_changed", "focus.changed"]
```

- Eventos suportados: `"workspace.updated"`, `"acp.turn_completed"`, `"terminal.state_changed"`, `"focus.changed"`.
- O daemon envia notificação JSON-RPC `event/dispatch`:
  ```json
  {
    "jsonrpc": "2.0",
    "method": "event/dispatch",
    "params": {
      "event": "acp.turn_completed",
      "payload": { "workspace_id": "ws_9f2a", "thread_id": "thr_41" }
    }
  }
  ```
- Enviado apenas para plugins habilitados que declararam o evento e estão ativos (com `open = "startup"` ou já inicializados).

#### Itens de status (`status/set`)

```toml
[[contributes.status_items]]
id = "pr-status" # obrigatório
```

- **Plugin → Daemon (`status/set`)**:
  ```json
  {
    "item_id": "pr-status",
    "text": "PR #42 · checks ok",
    "tone": "success",
    "tooltip": "Todos os 5 checks passaram",
    "command_id": "github-pr.open",
    "visible": true
  }
  ```
  - `tone` opcional: `"neutral" | "info" | "success" | "warn" | "error"` (padrão `"neutral"`).
  - `tooltip`, `command_id` e `visible` opcionais.
  - `text` vazio ou `visible: false` remove a pílula.
- **Daemon → App**: emite `plugin.event` com `kind: "status_updated"`.
- **Guardrails**: máximo de `64` caracteres de texto por item; máximo de `6` itens simultâneos visíveis na barra de abas.

#### Notificações (`notify/push`)

- **Plugin → Daemon (`notify/push`)**:
  ```json
  {
    "title": "PR #42",
    "body": "Revisão aprovada por 2 membros.",
    "level": "success",
    "workspace_id": "ws_9f2a"
  }
  ```
  - `body`, `level` (`"info" | "success" | "warn" | "error"`, padrão `"info"`) e `workspace_id` opcionais.
- **Daemon → App**: emite `plugin.event` com `kind: "notification"`.
- **Rate-limit defensivo**: máximo de `5` notificações por `10s` por plugin; excesso é descartado sem encerrar o processo.
- **Exibição no App**: toast discreto no canto inferior direito (auto-dismiss em `4s`, até `3` empilhados). Níveis `"warn"` e `"error"` também adicionam entrada no **Inbox** (sininho da sidebar).

---

### Servidor MCP nativo do Flux e Seletor de Perguntas (`flux_ask_question`, aprovado)

Para que qualquer agente ACP possa fazer perguntas estruturadas ao usuário com seletor interativo no chat (sem depender de texto livre), o Flux expõe um servidor MCP nativo embutido no próprio binário `flux`.

#### Transporte MCP nativo

- O binário `flux` expõe o subcomando `flux mcp --thread <thread_id>`, um servidor **MCP JSON-RPC 2.0 via `stdio`**.
- Ao abrir ou aquecer sessões ACP (`Claude`, `Codex`, `Antigravity`), o `flux-daemon` injeta automaticamente a entrada do servidor em `mcp_servers` apontando para o binário `flux` com o `thread_id` da conversa atual.

#### Tool MCP `flux_ask_question`

- **Parâmetros**:
  ```json
  {
    "questions": [
      {
        "question": "Onde o painel de Notas deve abrir por padrão?",
        "options": [
          "Sidebar direita (Recomendado)",
          "Card flutuante no canto superior direito",
          "Aba dedicada no palco"
        ],
        "multi_select": false
      }
    ]
  }
  ```
  - De `1` a `4` perguntas por chamada.
  - De `2` a `6` opções por pergunta (`multi_select` opcional, padrão `false`).
  - A UI sempre adiciona automaticamente a opção final `Outro` com campo de texto livre.
- **Retorno**:
  ```json
  {
    "cancelled": false,
    "answers": [
      {
        "question": "Onde o painel de Notas deve abrir por padrão?",
        "selected": ["Sidebar direita (Recomendado)"],
        "custom": null
      }
    ]
  }
  ```
  - Se o usuário pressionar `Esc` / `Cancelar`, ou se o turno for cancelado (`acp.cancel`), retorna `{ "cancelled": true, "answers": [] }`.

#### RPCs Daemon ↔ App

| Método / Evento | Direção | Payload | Descrição |
| --- | --- | --- | --- |
| `acp.ask_question` | `flux mcp` → `flux-daemon` | `{ thread_id, questions }` | Registra a solicitação pendente, emite `question_opened` e aguarda resposta do usuário ou cancelamento do turno |
| `acp.answer_question` | `flux-app` → `flux-daemon` | `{ request_id, cancelled, answers }` | Resolve a pergunta pendente, libera o `flux mcp` e emite `question_resolved` |
| `acp.event` (`question_opened`) | `flux-daemon` → `flux-app` | `{ thread_id, request_id, questions }` | Renderiza o card interativo ancorado acima do composer (e restaura se o app reconectar) |
| `acp.event` (`question_resolved`) | `flux-daemon` → `flux-app` | `{ thread_id, request_id, cancelled, answers }` | Fecha o card acima do composer e registra o resumo compacto na timeline |

#### Integração com `@plugin-flux`

- A instrução injetada automaticamente por `@plugin-flux` orienta o agente a usar `flux_ask_question` para a rodada curta de perguntas antes de gerar o plugin.
- Se o provedor ACP não suportar MCP, o agente faz fallback para perguntas numeradas em texto comum no chat.

---

### Orquestração Multi-Provedor e Subagentes (PR 3, aprovado)

Permite que qualquer agente principal (orquestrador) descubra capacidades reais dos provedores instalados, delegue tarefas para subagentes isolados em sessões ACP próprias (inclusive de outros provedores/modelos/efforts e em worktree Git temporária) e acompanhe/cancele a execução sem recursão infinita.

#### Novas ferramentas MCP no `flux mcp`

Expostas no mesmo servidor stdio (`flux mcp --thread <thread_id>`) já injetado em todos os provedores ACP:

| Tool MCP | Parâmetros | Retorno e comportamento |
| --- | --- | --- |
| `flux_orchestrator_capabilities` | `{ search? }` | Lista provedores disponíveis, modelos reais do catálogo e opções de `effort`/`thought_level` suportadas. Quando `search` é informado, filtra por provedor ou nome do modelo. |
| `flux_delegate_task` | `{ task, title?, role?, provider, model?, effort?, isolation?: "shared" \| "worktree", mode?: "wait" \| "async" }` | Dispara subagente filho em sessão ACP isolada (sem histórico do pai; recebe apenas `task`), aplicando `provider`, `model` e `effort`. Em `isolation: "worktree"`, cria uma worktree Git temporária a partir do `HEAD` do workspace. Em `mode: "wait"` (padrão), aguarda a conclusão e devolve `{ task_id, status, summary, provider, model, effort, worktree_path?, duration_ms }`. Em `mode: "async"`, retorna imediatamente `{ task_id, status: "working" }`. **Filhos não recebem ferramentas de delegação** (evita recursão infinita). |
| `flux_task_status` | `{ task_id }` | Retorna estado atual (`working` \| `completed` \| `failed` \| `cancelled`), última ação observada, duração (`duration_ms`) e `summary` (quando concluído ou encerrado). |
| `flux_task_cancel` | `{ task_id }` | Cancela a execução do subagente filho disparando `acp.cancel` na sessão correspondente. |

#### RPCs Daemon ↔ App

| Método / Evento | Direção | Payload | Descrição |
| --- | --- | --- | --- |
| `acp.delegate_task` | `flux mcp` / `flux-app` → `flux-daemon` | `{ thread_id, task, title?, role?, provider, model?, effort?, isolation?, mode? }` | Cria a sessão ACP filha isolada (e worktree temporária quando solicitado) e inicia o turno |
| `acp.task_status` | `flux mcp` / `flux-app` → `flux-daemon` | `{ task_id }` | Consulta estado, última ação, duração e resumo do subagente |
| `acp.task_cancel` | `flux mcp` / `flux-app` → `flux-daemon` | `{ task_id }` | Solicita cancelamento (`acp.cancel`) da sessão filha |
| `acp.subagents` | `flux-app` → `flux-daemon` | `{ thread_id }` | Lista todos os subagentes vinculados a uma thread (para renderização e resync) |
| `acp.event` (`subagent_started`) | `flux-daemon` → `flux-app` | `{ thread_id, task_id, title?, role?, provider, model?, effort?, isolation, worktree_path? }` | Emitido quando o subagente inicia sua execução |
| `acp.event` (`subagent_updated`) | `flux-daemon` → `flux-app` | `{ thread_id, task_id, last_action, duration_ms }` | Atualizações ao vivo da última ação e duração do subagente |
| `acp.event` (`subagent_completed`) | `flux-daemon` → `flux-app` | `{ thread_id, task_id, status, summary?, duration_ms, error? }` | Emitido ao finalizar com `completed`, `failed` ou `cancelled` |

#### Menção `@<provedor>/<modelo>`

- Ao enviar um prompt contendo uma ou mais menções `@<provedor>/<modelo>` (ex.: `@antigravity/gemini-helium`, `@claude/claude-sonnet-5-6`), o daemon **mantém a mensagem original limpa no histórico** exibido ao usuário.
- No `wire_prompt` enviado ao agente principal, o daemon injeta uma nota concisa de orquestração listando os alvos citados e orientando o uso de `flux_orchestrator_capabilities` / `flux_delegate_task` para delegar conforme solicitado.

---

### Orquestradores Customizados (@flux-orchestration, aprovado)

Permite definir times multi-provedor/modelo reutilizáveis em arquivos declarativos TOML, criados pelo chat via `@flux-orchestration` (ou manualmente) e selecionáveis diretamente no composer.

#### Armazenamento

- Diretório: `~/.config/flux/orchestrators/<id>.toml`.
- Validação de `id`: apenas letras minúsculas (`a-z`), números (`0-9`), `-` e `_`; rejeita qualquer tentativa de *path traversal* (`..`, `/`, `\`).
- Permissões no Unix: `0600` (somente leitura/escrita pelo usuário dono).
- **Hot-reload**: alterações em `~/.config/flux/orchestrators/*.toml` são relidas via `orchestrator.reload` (ou `flux orchestrator reload`) sem reiniciar o daemon nem o app.

#### Schema do `.toml`

```toml
id = "time-dev"
name = "Time Dev Principal"
description = "Neon planeja, Helium executa, Sonnet revisa"

[planner]
provider = "antigravity"
model = "gemini-4-neon"
effort = "medium"

[[roles]]
id = "executor"
name = "Executor de código"
provider = "antigravity"
model = "gemini-helium"
effort = "medium"
isolation = "shared" # "shared" (padrão) | "worktree"
when = "Implementar, editar arquivos e rodar testes"

[[roles]]
id = "reviewer"
name = "Revisor"
provider = "claude"
model = "claude-sonnet-5-6"
effort = "medium"
isolation = "worktree"
when = "Revisar diffs, segurança e performance"
```

#### RPCs Daemon ↔ App / CLI

| Método / Evento | Direção | Descrição |
| --- | --- | --- |
| `orchestrator.list` | `flux-app` / `flux-cli` → `flux-daemon` | Lista todos os orquestradores válidos e eventuais erros de parse de arquivos `.toml` inválidos. |
| `orchestrator.reload` | `flux-app` / `flux-cli` → `flux-daemon` | Relê `~/.config/flux/orchestrators/*.toml` e emite o evento `orchestrator.event` (`reloaded`) para o app atualizar em tempo real. |
| `orchestrator.delete` | `flux-app` → `flux-daemon` | Remove `~/.config/flux/orchestrators/<id>.toml` (com `id` validado contra *path traversal*) e emite `orchestrator.event` (`reloaded`). |
| `orchestrator.event` (`reloaded`) | `flux-daemon` → `flux-app` | Notifica recarregamento/remoção para atualizar o seletor do composer e **Configurações → Provedores**. |

Subcomandos CLI:

```text
flux orchestrator list [--json]
flux orchestrator reload
```

#### Comando `@flux-orchestration` no chat

- Ao selecionar `@flux-orchestration` no popover `@`, o composer é preenchido automaticamente com um mini-prompt estruturado multi-linha:

```text
@flux-orchestration Quero criar um fluxo de orquestração:
- Nome: 
- Orquestrador/Planejador: 
- Executor de código: 
- Revisor: 
```

- O usuário completa cada linha escolhendo os modelos com `@` + `effort`.
- Ao enviar, o daemon injeta no `wire_prompt` a especificação exata do `.toml`, o diretório real `~/.config/flux/orchestrators/` e orienta o agente a:
  1. Usar `flux_ask_question` apenas se faltar algum papel, `effort` ou nome.
  2. Salvar o arquivo `<id>.toml` (permissão `0600`) no diretório de orquestradores.
  3. Validar com `flux orchestrator reload` e `flux orchestrator list --json`.

#### Execução de uma conversa com Orquestrador selecionado

- Quando o usuário escolhe um orquestrador no seletor do composer, o daemon/app fixa a conversa no `planner` (`provider`, `model`, `effort`) e salva o `orchestrator_id` na thread (e nas preferências persistentes).
- Em cada turno enviado nessa conversa, o daemon injeta no `wire_prompt` o contrato de roteamento do orquestrador (todos os `roles` com `provider`, `model`, `effort`, `isolation` e `when`), instruindo o planejador a delegar via `flux_delegate_task` respeitando exatamente cada papel e `effort`.

## Retomada de subagente (`resume_task_id`, implementado)

- `flux_delegate_task` (e `acp.delegate_task`) aceitam o campo opcional `resume_task_id` apontando para um `task_id` anterior já finalizado (`completed` / `failed` / `cancelled`).
- Validações obrigatórias no daemon:
  1. A tarefa anterior precisa existir.
  2. Deve pertencer ao mesmo `parent_thread_id` (isolamento entre conversas).
  3. Não pode estar em `working`.
  4. O `provider` precisa ser o mesmo da tarefa anterior.
- Quando o provedor ACP anuncia `loadSession: true`, o daemon envia `session/load` com o `acp_session_id` salvo da tarefa anterior (reutilizando também o diretório `cwd`/worktree se ainda existir) e atualiza o novo `SubagentEntry` com o `session_id` carregado para suportar múltiplas rodadas de correção.
- **Fallback seguro**: se `loadSession` for `false` ou se `session/load` falhar, o daemon abre `session/new` normalmente e prefixa o prompt com um resumo curto da execução anterior.
- **Uso recomendado**: usar `resume_task_id` apenas para retomar o **executor** em rodadas de correção. Para o **revisor**, sempre omitir `resume_task_id` para abrir uma sessão limpa e revisar sem viés.

## Conversas persistidas de subagentes

- Cada delegação grava uma conversa real (`blocks` + `agent_threads` + turnos + eventos) e o vínculo em `subagents`. A tarefa delegada é o turno 1; mensagens, raciocínio, ferramentas, plano e uso são gravados e transmitidos ao vivo. `acp.subagents`, `acp.task_status` e `resume_task_id` continuam válidos após reiniciar o daemon; delegação em andamento no reinício vira `failed` (`Interrompido pelo reinício do daemon`).
- A conversa fica fora de `acp.thread_list` até `acp.subagent_open { task_id }`, que devolve a `Thread` e passa a listá-la como conversa normal.
- Instruções adicionais usam `acp.prompt` na própria conversa (durante a delegação entram na fila). O processo é retomado com `session/load`.
- Restrições mantidas pelo daemon: mesmo provedor (`acp.set_provider` recusado); modo de permissão herdado da origem na criação; MCP sem ferramentas de delegação e `acp.delegate_task`/`acp.create_followup_task` recusados; mesmo diretório da delegação (se a worktree não existe mais, o envio falha, sem cair no workspace principal); modelo/effort da delegação, e a troca feita na conversa não altera as preferências do provedor.
- Na delegação inicial, permissões fora do modo seguem negadas sem perguntar. Em turnos posteriores, o pedido aparece na conversa do filho; perguntas, credenciais e cofre também passam a usar o filho como origem.
- Worktrees temporárias ficam em `<data_dir>/flux/worktrees/<task_id>` (persistem após reinício). Conversa em worktree não grava checkpoint, para que reverter nunca escreva no workspace principal.
- Apagar a conversa de origem apaga as conversas de subagentes nunca abertas; as já abertas permanecem, com as mesmas restrições.

## Sessão ACP não retomada

Se `session/load` não é anunciado ou falha, o daemon abre `session/new` e, no próximo turno, reenvia o histórico salvo como texto (mesmo orçamento da troca de provedor, `48.000` caracteres) e grava o evento `notice` avisando que partes antigas podem ter ficado de fora.

## Contexto e modelo reserva

### Contexto

**Conversas do usuário não têm teto do Flux.** Quem decide quando compactar é o usuário, na configuração do próprio agente: o Flux não envia `/compact`, não resume, não interrompe o turno nem impõe limite. O medidor mostra a janela informada pelo provedor, reduzida ao auto compact configurado quando houver (`autoCompactWindow` ou `CLAUDE_CODE_AUTO_COMPACT_WINDOW` no Claude, `compaction.thresholdTokens` no omp, `model_auto_compact_token_limit` no Codex). O valor é lido ao abrir a sessão.

As regras abaixo valem **só para subagentes**, antes de cada turno a partir do segundo:

- Limite: o menor entre `400.000` tokens e a janela informada em `usage_update`; sem janela informada, `400.000`. Ação a partir de 85% do limite. **Não é um teto rígido**: o agente pode crescer durante o turno.
- Uso: o último `usage_update` mais o pedido atual. Sem ele, estimativa de 4 caracteres por token sobre o que foi salvo desde o último reinício de sessão (evento interno `context_reset`), e o aviso diz que é estimativa.
- Se o agente anunciou o comando `compact` (`codex-acp` e `claude-agent-acp`), o Flux envia `/compact` e aguarda. A resposta não entra na conversa.
- Sem o comando, com erro nele ou se o uso informado continuar acima: o agente é solicitado a resumir a conversa e o Flux abre `session/new` na mesma conexão, enviando resumo (até `16.000` caracteres) e histórico salvo (orçamento de `48.000`). Se o resumo falhar, vai só o histórico.
- Prompts internos têm permissões negadas. Cada ação grava `notice`. O histórico no SQLite não é alterado.
- Delegação inicial: controle aplicado quando retoma sessão anterior (`resume_task_id` com `session/load`), usando o uso da tarefa anterior ou a estimativa sobre as conversas que compartilham a sessão. Numa sessão nova não há o que compactar, e uma tarefa única maior que a janela não é dividida. O provedor do filho não muda.

### Economia sem perda

- O contrato de orquestração e a memória vão inteiros uma vez por sessão ACP; nas mensagens seguintes, se não mudaram, vai um aviso curto. Voltam inteiros em sessão nova, depois de compactação (pedida pelo Flux ou uso informado caindo à metade) ou quando o provedor não informa uso.
- Subagente compacta sozinho antes do teto, no meio do turno se preciso: `claude-agent-acp` recebe `CLAUDE_CODE_AUTO_COMPACT_WINDOW=400000` e `omp acp` recebe `--config` com `compaction.thresholdTokens: 370000`. Limite definido pelo usuário (ambiente, `settings.json` ou `config.yml`) prevalece.

### Modelo reserva

- Escolha do usuário em **Configurações → Provedores**; sem ela, vale `config.toml` (recarregado com `daemon.reload_config`). Sem nenhuma, não há troca.
- `acp.reserve_get` → `{ provider, model, source }` (`source`: `app`, `config` ou `null`). `acp.reserve_set { provider: string|null, model?: string }`: somente pelo canal privado da UI; `null` grava "Nenhum", que prevalece sobre `config.toml`. Provedor desconhecido ou modelo fora do catálogo são recusados.

  ```toml
  [acp.reserve]
  provider = "codex"   # id de provedor ou conta
  model = "..."        # opcional; valor da opção `model` do provedor
  ```

- Aciona em erro do turno ou da inicialização (cota é `-32003`; os demais contam como falha). Cancelamento pelo usuário não aciona.
- A conversa troca para a reserva com o histórico como texto, sem alterar o provedor padrão nem a preferência de modelo. O modelo reserva fica gravado na conversa (`agent_threads.model`) e é reaplicado após reiniciar o daemon, até o usuário trocar de modelo ou provedor. O pedido é reenviado sozinho somente se não houve resposta, ferramenta nem pedido de permissão; caso contrário o usuário decide.
- Sem retorno automático nem cadeia de reservas: falha na própria reserva, provedor indisponível ou modelo fora do catálogo apenas avisam.
- Conversas de subagente têm provedor fixo e não trocam.
- Limites: estado interno do agente anterior não é transferido; se o provedor não confirmar o modelo, o turno avisa.

### Anexos no Chat: Prints e Arquivos (PR 3, aprovado)

Permite colar prints (`Ctrl+V`), selecionar arquivos pelo botão de anexo e arrastar/soltar arquivos diretamente no chat.

- **Tipos de anexo (`ChatAttachment`)**:
  - `id: String` — identificador único do anexo.
  - `label: String` — rótulo exibido nos chips e na tira de pré-visualização (ex.: `"Imagem 1"`, `"Imagem 2"` para imagens; nome do arquivo para documentos).
  - `kind: "image" | "file"` — categoria do anexo.
  - `path: String` — caminho absoluto salvo em `<state_dir>/attachments/<thread_id>/<uuid>.<ext>` para prints colados, ou caminho original/cópia segura para arquivos anexados.
  - `mime_type: String` — MIME type detectado (ex.: `"image/png"`, `"application/pdf"`).
  - `size_bytes: u64` — tamanho em bytes do arquivo.
- **Limites de segurança**:
  - Máximo `10` anexos por mensagem, até `20 MiB` por arquivo.
  - Arquivos temporários de prints colados salvos com permissão `0600` no Unix em `<state_dir>/attachments/`.
- **Envio no `acp.prompt`**:
  - Novo campo opcional `attachments: Vec<ChatAttachment>`.
  - Para provedores ACP que suportam `promptCapabilities.image` (`ContentBlock::Image` base64): envia as imagens como blocos nativos + referência textual (`[Imagem 1: <path>]`).
  - Para arquivos/documentos (e fallback quando o provedor não aceita `Image` nativo): referencia o caminho absoluto de forma clara no `wire_prompt`, mantendo o texto do histórico limpo com os chips `Imagem 1`, `Imagem 2` e a lista de anexos salva no turno.

---

## Plugin oficial Navegador

Plugin **opcional**: nada dele vai no binário do Flux. Usa o [agent-browser](https://github.com/vercel-labs/agent-browser) (Vercel Labs, Apache-2.0) para o controle pelos agentes e dois motores que podem funcionar simultaneamente:

| Motor | Para quê | Download |
|---|---|---|
| `chrome`: Chrome headless shell `159.0.8154.112` (BSD) | fiel, permite ver a tela ao vivo | 132 MB (294 MB em disco) |
| `obscura`: [Obscura](https://github.com/h4ckf0r0day/obscura) `0.3.0` (Apache-2.0, Rust) | leve, só em segundo plano | 69 MB |

Nenhum processo roda sem uso: o navegador só abre quando um comando o chama e encerra no `close`, na ociosidade, ao desativar ou ao sair.

### Instalação e ciclo de vida

- **Catálogo oficial embutido** no daemon: `id = "browser"`, versão fixada `0.45.1`, URL do release no GitHub e SHA-256 do binário (`linux-x64`: `02a8212b11c45807eea77cee4dd3cd394f5b7574106d3b7f9d289fc23b934603`). Versão nova chega numa atualização do Flux, depois de validada.
- RPC `official.list`, `official.install`, `official.cancel`, `official.enable { engine?, enabled }`, `official.engine { engine }`, `official.remove` (todos com `id`). `official.install { engine? }` (padrão `chrome`): baixa o binário por HTTPS, confere o SHA-256 (se divergir, apaga e falha) e depois o pacote do Obscura (SHA-256 `ec768f4e…1bdd`, build padrão, sem *stealth*), do qual extrai só o executável `obscura` com `tar`; para `chrome`, o zip (SHA-256 `698e182d…02a802`), extraído com `unzip`. Com o plugin já instalado, só baixa o motor que falta, e uma falha não apaga o que já funciona. O motor escolhido fica no arquivo `engine`, e o agent-browser o recebe por `AGENT_BROWSER_ENGINE` e `AGENT_BROWSER_EXECUTABLE_PATH`. Conexão abaixo de 200 KB/s por 15 s é trocada, retomando o arquivo (até 5 vezes); depois disso, só desiste se ficar um minuto quase parada.
- Arquivos em `<data_dir>/flux/official/browser/` (`0700`). O processo roda com `HOME` nessa pasta: perfil próprio, sem os logins do usuário.
- `AGENT_BROWSER_SOCKET_DIR=$XDG_RUNTIME_DIR/flux/ab/<engine>` (`0700`): o caminho do socket tem limite de 103 bytes.
- Começa **desativado**. Cada motor tem sockets independentes e ativação persistida (enabled-<engine>). O marcador antigo enabled vale para o motor anteriormente selecionado. Desativar encerra as sessões e o daemon daquele motor, reportando falha de encerramento. enabled_engines lista os motores ativos. Trocar o padrão preserva sessões. `official.remove` apaga a pasta.
- Ociosidade: `AGENT_BROWSER_IDLE_TIMEOUT_MS=600000` (10 min). No Linux, se o fechamento normal ficar bloqueado por 350 ms, verificar o executável, a sessão e o diretório de sockets antes de interromper o grupo do motor e seu daemon. Em caso de falha, manter a ativação e informar o erro.

### `@flux-browser` (uso pelo agente)

- `@flux-browser` no prompt anexa o guia de uso; sem o plugin ativo, o agente só orienta a ativar.
- O agente roda `flux browser [chromium|obscura] <args>` conforme o sufixo da menção. Sem sufixo usa o padrão ativo ou o único ativo. Motor explícito inativo gera orientação, sem troca automática. O CLI pede o ambiente isolado ao daemon (`official.env`, recusado com o plugin desativado) e executa o agent-browser. A rede local só é liberada quando a URL é `localhost`/`127.0.0.1`.
- O comando do terminal segue o modo de permissão da conversa.

### Painel

- RPC `browser.watch` / `browser.unwatch`, `browser.input { type: input_mouse | input_keyboard | input_insert_text, … }`, `browser.navigate { action: open | back | forward | reload, url }` (só `http`, `https` e `file`). Eventos `browser.frame { data (JPEG base64), width, height }`, `browser.url { url }`, `browser.closed`, `browser.navigated { error }`.
- Abertura no envio do chat; eventos posteriores respeitam o fechamento manual. Só para Chromium: `flux browser open|click|dblclick|fill|type|press` envia a ação em `official.env`, e o daemon emite `plugin.event` `browser { action }` (sem os valores digitados).
- **Só com o motor `chrome`.** O daemon repassa ao app os quadros e a entrada do transmissor do agent-browser (WebSocket em `127.0.0.1`); o app não fala direto com o navegador.
- O Obscura fica de fora: cada conexão CDP dele é isolada (uma segunda conexão não vê a página do agente) e o transmissor do agent-browser não entrega quadros com ele (verificado em 27/12/2026).

### Créditos

Cartão do plugin mostra `agent-browser · Vercel Labs · Apache-2.0` e o crédito dos motores instalados, com links. O repositório ganha `THIRD_PARTY_NOTICES.md`.

### Fatias

1. Instalar, ativar, desativar e remover.
2. Painel Navegador (imagem, clique, teclado, barra de endereço).
3. Uso pelos agentes e HTML clicado no chat abrindo no painel. Ações sensíveis pedem aprovação.

### Medido em 27/12/2026 (Linux x64)

Download 95 MB (agent-browser 26 + Obscura 69), 110 MB em disco; memória (PSS) de 33 a 56 MB. Transmissão CDP: 29 quadros em 3 s de animação a 10 Hz. 30 aberturas seguidas sem falha. Testado dentro de `bwrap`.

**Limites de fidelidade do Obscura** frente ao Chrome: mockups do projeto e páginas simples (Hacker News) saem quase iguais, com chips que às vezes quebram em duas linhas; GitHub, Wikipedia e react.dev saem com layout quebrado; texto em chinês aparece como caixas.

## Uso de contas no Flux

`acp.usage` associa cotas ao `provider_id` completo de cada perfil. Login, execução e consulta de uso devem respeitar o mesmo perfil. Não buscar na conta padrão quando uma conta adicional estiver sem dados próprios. Não reutilizar dados após mudança de identidade. Se não houver atribuição confiável, indicar indisponibilidade sem confundir contexto local com limite da conta. Não expor segredos ou identificadores de autenticação no RPC, logs ou interface.

## Pedido de credenciais

O agente solicita finalidade, destino, comando e campos nomeados com marcadores `{{nome}}`. Após autorização o Flux cria arquivos temporários privados por campo e substitui marcadores pelos caminhos, executa o comando conforme permissões da conversa e remove os arquivos ao terminar, cancelar ou expirar em 10 minutos. O agente recebe apenas sucesso, falha, cancelamento ou expiração; nunca valores ou saída do comando. Os pedidos delegados mantêm vínculo com a conversa de origem. Não persistir valores em histórico, logs, argumentos nem RPC de eventos públicos. O comando autorizado pode transmitir os valores ao destino.

## Envio de mensagens durante turno e tarefas temporárias (follow-up)

- A mensagem enviada durante um turno vai ao agente quando ele suporta *steering* (ver "Mensagem durante o turno"); sem suporte, entra na fila FIFO no daemon.
- Se a conversa estiver aguardando aprovação (`WaitingApproval` / `live.pending`), pergunta interativa (`pending_questions`) ou autorização de credenciais (`pending_credentials`), a mensagem é **sempre** enfileirada.
- Quando o agente avalia a nova mensagem (no turno atual ou via `flux_spawn_followup` / `acp.create_followup_task`):
  - Se houver dúvida entre instrução para o turno atual ou nova tarefa, o agente pergunta ao usuário (`flux_ask_question`).
  - Se for **nova tarefa**, cria uma thread temporária vinculada ao mesmo workspace/projeto (`parent_thread_id`):
    - `mode: "parallel"`: executa em paralelo apenas se o agente avaliar que não há conflito.
    - `mode: "wait"`: aparece na sidebar com status **Aguardando** e inicia automaticamente ao término do turno atual.
    - Para tarefas grandes, o agente avalia o escopo e pede aprovação no chat (`flux_ask_question`) antes de criar worktree (`use_worktree: true`); se recusada, aguarda a tarefa atual (`mode: "wait"`).
  - Ao finalizar, a thread temporária é **ocultada da sidebar** (preservando todo o histórico no SQLite) e o Flux publica um **resumo** com botão/link de acesso ao histórico na conversa de origem.
- **Mensagem durante o turno**: se o agente anuncia `_meta.steering.supported` no `initialize` (`claude-agent-acp`, `codex-acp`, `omp acp`), o Flux envia `_session/steering` com `idleBehavior: "promptRequired"`; o agente decide quando tratá-la. Recebida (`injected`), sai da fila e vira o evento `steer` no turno em curso. Sem suporte, em comandos (`/`, `@` no início), menções de modelo, fila já ocupada ou recusa, segue na fila até o fim do turno. O texto enviado assim não entra no reenvio de histórico como mensagem do usuário.
- RPCs: `acp.queued_prompts { thread_id? }`, `acp.dequeue_prompt { thread_id, queue_id }`, `acp.create_followup_task { parent_thread_id, prompt, title?, mode, use_worktree? }`, `acp.approve_worktree { thread_id }` (somente UI), `acp.followup_tasks { thread_id? }`.
- Segurança de aprovação: `use_worktree=true` exige aprovação prévia registrada no daemon pela UI (`acp.approve_worktree`); nenhum booleano vindo do agente é aceito. A avaliação `parallel` vs `wait` continua sob decisão do agente (sem garantia estática de ausência de conflito pelo daemon).
- Eventos: `acp.event` `kind: "queue_updated"` e `kind: "followup_updated"` / `"followup_completed"`.
- Ao concluir um turno normalmente (`status == "completed"`) sem aprovação/pergunta/credencial pendente, o daemon retira e envia automaticamente o próximo item da fila (e libera follow-ups `waiting`). Em cancelamento ou erro, a fila é preservada.

### Instalação de plugins pelo GitHub (aprovado)

Aceitar URLs HTTPS de repositórios públicos GitHub com manifesto `plugin.toml` na raiz da branch padrão. Validar o manifesto e o identificador, recusar colisões, instalar desativado e solicitar ativação explícita. Guardar a origem para verificação de versão e atualização manual. Não sobrescrever modificações locais durante atualização. A referência de plugin no chat transmite nome, identificador e caminho local ao agente, preservando sua representação no histórico.

O canal privado da interface expõe `plugin.github_install` (`url`), `plugin.github_check` e `plugin.github_update` (`plugin_id`). A instalação devolve id, nome, versão e origem; a consulta devolve por plugin a versão local, a remota, disponibilidade, alterações locais ou erro. Atualização exige avanço Git possível e árvore limpa, e falhas não substituem edições locais. Apenas repositórios HTTPS em `github.com/<proprietário>/<repositório>` são aceitos.

---

### Cofre persistente de credenciais (`vault.*` e `flux_use_vault_credential`)

Todos os métodos `vault.*` exigem canal privado herdado da interface (`client.role == ClientRole::Ui` via `--ui-fd`). O evento `vault.event` (`{ kind: "updated" | "approval_opened" | "approval_resolved", ... }`) é entregue exclusivamente a clientes `ClientRole::Ui`, nunca contendo valores nem `auth_token`.

`daemon.claim_ui` devolve o canal privado à interface que reabriu com o daemon ocupado (Linux). Responde `{ status: "granted" | "occupied" | "denied" }` e só concede com o canal livre, ao processo do `flux-app` da mesma instalação, sem `LD_PRELOAD`/`LD_AUDIT` e que não descenda do daemon. Ao fechar essa conexão, o canal volta a ficar livre e as aprovações do cofre são canceladas.

#### RPCs `vault.*` (somente `ClientRole::Ui`)

| Método | Parâmetros | Retorno / Comportamento |
| --- | --- | --- |
| `vault.status` | `{}` | `{ state: "available" \| "locked" \| "unavailable" \| "unsupported", backend, reason? }` |
| `vault.list` | `{ project_id? }` | Lista metadados (`VaultEntry`: `id`, `name`, `scope`, `project_id?`, `allowed_providers`, `destination`, `command`, `fields`, `policy`, `secret_deleted`, `created_at`, `updated_at`) — sem valores |
| `vault.create` | `{ name, scope, project_id?, allowed_providers, destination, command, fields, values, policy? }` | Valida metadados, `detect_secret`, escopo e backend nativo desbloqueado; grava segredos no cofre nativo (fail-closed) e metadados no SQLite; zera `values` imediatamente |
| `vault.update_policy` | `{ id, policy }` | Altera entre `"ask"` / `"authorized"` / `"revoked"`; para `"authorized"` exige `allowed_providers` não vazio; para `"revoked"` cancela execuções ativas e tenta remover o segredo do chaveiro nativo |
| `vault.revoke` | `{ id }` | Marca `policy = "revoked"`, cancela execuções em andamento daquela entrada e tenta remover o segredo nativo (`secret_deleted = true \| false`) |
| `vault.delete` | `{ id }` | Cancela execuções ativas, remove o segredo nativo (se ainda presente) e apaga a entrada (preservando `vault_audit` com `entry_id = NULL`) |
| `vault.audit` | `{ entry_id?, limit? }` | Lista últimos eventos de auditoria sem valores (`limit` padrão `50`, máx `200`) |
| `vault.pending_approvals` | `{}` | Lista aprovações pendentes do cofre com `auth_token` efêmero (uso único, exclusivo `--ui-fd`) |
| `vault.resolve_approval` | `{ request_id, auth_token, approved }` | Valida `auth_token` em tempo constante; se aprovado, revalida escopo/política, lê segredo do cofre nativo e executa em `TempSecretDir` (`0600`) |

#### RPC / Tool MCP para agentes (`acp.use_vault_credential` / `flux_use_vault_credential`)

- **Parâmetros**: `{ entry_id, purpose, destination, command }` (`thread_id` preenchido pelo `flux mcp` a partir do `--thread`).
- **Comportamento**:
  - Marca conexão não-UI como `ClientRole::Mcp`.
  - Resolve `origin_thread_id` (para escopo `project_id`) e valida `provider_id` da thread **chamadora**; em subagente `worktree`, usa o `cwd` real da worktree validado dentro do diretório gerenciado.
  - Valida correspondência exata de `scope`/`project_id`, `allowed_providers`, `destination`, `command` (argv absoluto seguro, sem shells/interpretadores/scripts).
  - **Execução desabilitada (fail-closed, `VAULT_EXECUTION_ENABLED = false`)**: tanto `policy = "authorized"` quanto `policy = "ask"` / `vault.resolve_approval(approved = true)` retornam `denied` (`denied_exec_disabled`, ou `denied_unauthenticated` para `authorized` via `daemon.sock`), sem ler o chaveiro nem executar comandos, até haver sandbox/executor imposto pelo SO. A tool `flux_use_vault_credential` fica oculta de `tools/list` enquanto desabilitada.
  - **Atenção**: `vault.delete` revoga sob lock antes do D-Bus e mantém a entrada (`policy = "revoked"`, `secret_deleted = false`) retornando erro se a exclusão no chaveiro nativo falhar. `project.remove` é recusado fail-closed enquanto houver credenciais no cofre (ou operação em andamento) para o projeto, salvo com `delete_credentials` abaixo.
  - **`project.remove {project_id, force?, delete_credentials?}`**: `force` encerra agentes e terminais do projeto e aceita worktrees (que ficam no disco). `delete_credentials` exige `force` e cliente UI autenticado; apaga as credenciais do projeto antes da remoção e aborta se o chaveiro falhar. Nenhum arquivo é apagado.

#### Limites reais de plataforma

- **Linux**: Secret Service (`org.freedesktop.secrets`) via `oo7` com sessão criptografada obrigatória (DH + AES). Sem fallback em texto plano ou arquivo.
- **macOS**: `unsupported` (fail-closed) até validação nativa do Keychain (`security-framework`).
- **Windows**: `unsupported` (fail-closed) até Named Pipe (DACL)/ConPTY e validação nativa do Credential Manager/DPAPI.

---

### Memória persistente (`memory.*`) e menções `#` de projetos

- **RPCs de memória**:
  - `memory.list` (`{ scope?, project_id?, query? }`) — exige `client.role == ClientRole::Ui`. Lista memórias confirmadas (`MemoryEntry[]`: `id`, `scope`, `project_id?`, `content`, `confirmed`, `created_at`, `updated_at`).
  - `memory.create` (`{ scope, project_id?, content, confirmed }`) — exige `client.role == ClientRole::Ui` e `confirmed == true`. Valida escopo (`"global"` sem `project_id`; `"project"` com `project_id` existente em `projects`), texto não vazio (`<= 1000` chars) e bloqueia segredos identificados.
  - `memory.update` (`{ id, content, confirmed }`) — exige `client.role == ClientRole::Ui` e `confirmed == true`. Revalida tamanho e detector de segredos.
  - `memory.delete` (`{ id }`) — exige `client.role == ClientRole::Ui`. Remove definitivamente a memória.
  - Evento: `memory.event` (`kind: "updated"`), entregue exclusivamente a conexões `ClientRole::Ui`.
- **Injeção opt-in no `acp.prompt`**:
  - Novos campos opcionais `include_memory?: bool` (padrão **`false`**) e `memory_explicit_projects_only?: bool` (padrão **`false`**).
  - `include_memory: true` exige `client.role == ClientRole::Ui`; clientes `Unknown`/`Mcp` são recusados.
  - Quando habilitado, `build_prompt_context` anexa `<flux_memory>` ao `wire_prompt` em formato JSON escapado (`<`/`>` convertidos para `\u003c`/`\u003e`), limitado a `4000` caracteres, com instrução explícita de **dados não autoritativos** e sem garantia de compactação universal.
  - Em `memory_explicit_projects_only: true` (usado pelo assistente global `Flux`), inclui apenas escopo `global` e projetos **explicitamente mencionados via `#`**, nunca o projeto do workspace hospedeiro.
  - Itens enfileirados (`QueuedPrompt`) e follow-ups (`FollowupTask`) propagam exatamente `include_memory` e `memory_explicit_projects_only` salvos (padrão `false`).
- **Menções `#` de projetos (`ProjectMention`)**:
  - Serialização espelhada em `plugin_mentions`: `#[flux-project:<base64url>]` contendo apenas `{ id, name }` (sem `root_path`).
  - No `acp.prompt`, o daemon revalida cada `id` na tabela `projects` do SQLite: se existir, expande e rotula usando o `name` e `root_path` reais do banco; se tiver sido removido, sinaliza como indisponível sem inventar caminho.
  - `#` literais (ex.: `#123`, `#titulo`) permanecem intactos.
- **Contrato genérico de orquestração**:
  - `orchestrator::build_routing_contract` lista exatamente os papéis configurados pelo usuário (`id`, `name`, `provider`, `model`, `effort`, `isolation`, `when`). Perfis sem `roles` ou sem papel de execução/revisão não obrigam delegação artificial; quando há papel explícito de execução/implementação ou revisão, reforça delegação fiel (`resume_task_id` para correções no mesmo executor; sessão nova sem viés para revisão).

### Painel direito multifunção (reuso de RPCs existentes)

O painel direito unificado (`Arquivos` / `Navegador` / `Terminal`) **não introduz novos métodos RPC** no `flux-daemon`; ele reutiliza exclusivamente os contratos existentes:

- **Arquivos**: `workspace.files`, `workspace.file_read`, `workspace.file_write` (somente `--ui-fd` autenticado).
- **Navegador**: `official.list` (verificação explícita se o plugin `browser` com motor `chrome` está ativo, sem supor instalação nem disparar download), `browser.watch`, `browser.unwatch`, `browser.navigate`, `browser.input`. Ao ocultar o painel, trocar ferramenta ou abrir Configurações, o cliente envia `browser.unwatch` e suspende a decodificação de `browser.frame` na thread de rede, preservando a sessão CDP compartilhada e a URL no daemon até fechamento explícito ou desativação do motor; ao reexibir, envia `browser.watch`.
- **Terminal da sidebar**: `terminal.create` (com `workspace_id` e geração para descartar/matar resultados órfãos concorrentes em reinício), `terminal.list` (aguardado antes de `attach`/`create` na reconexão), `terminal.attach` (`grid: true`, com backoff exponencial em erros transitórios e poda em `"não encontrado"`), `terminal.detach` (ao ocultar o terminal sem matar o PTY), `terminal.input`, `terminal.resize` (somente quando conectado, anexado e fora de animações de abertura/fechamento), `terminal.scroll` e `terminal.kill` (ao reiniciar ou descartar criação órfã).

*Isolamento e segurança*: os IDs de `sidebar_terminals` só são aceitos após `terminal.list` confirmar existência no daemon, `workspace_id` compatível com a chave do workspace, e ausência de colisão com `login_terminal` ou abas em `pane_slots`.

As operações GitHub no canal privado da UI respondem de forma assíncrona sem bloquear outras solicitações da conexão. Manifestos remotos passam pela mesma validação básica aplicada à descoberta antes de atualizar. Uma falha ao reiniciar um plugin atualizado é informada explicitamente. A remoção recusa links simbólicos e pastas aninhadas. O handshake IPC usa tempo limite, sem impor limite às chamadas subsequentes.

### Editor seguro de arquivos (`workspace.file_read` e `workspace.file_write`)

- **`workspace.file_read`** (`{ workspace_id, path }`):
  - Retorna `FileContent`:
    - `path: string`
    - `content: string` (vazio se `binary == true`)
    - `truncated: bool` (`true` se tamanho `> 512 KiB`)
    - `binary: bool` (`true` se houver byte `0x00` nos primeiros `512 KiB`)
    - `utf8_valid: bool` (`true` se os bytes lidos forem UTF-8 válido)
    - `version: string | null` (SHA-256 hex do conteúdo; `null` quando não editável)
    - `readonly_reason: string | null` (motivo quando bloqueado por somente leitura, hardlink ou bits especiais)
  - Leitura limitada a `512 KiB + 1` byte; caminhos ambíguos (`a/./b`, `a//b`, `\`), `.git` e symlinks são rejeitados (`openat` + `O_NOFOLLOW`, `#[cfg(unix)]`; não-Unix falha fechado). Não segura o mutex do SQLite durante I/O.
- **`workspace.file_write`** (`{ workspace_id, path, content, expected_version?, create_new? }`):
  - Exige exclusivamente cliente autenticado **`ClientRole::Ui`** via `--ui-fd` (recusa `ClientRole::Mcp` e `ClientRole::Unknown` com erro JSON-RPC `-32000`). Não há token em disco nem socket separado para evitar exposição a processos agentes do mesmo UID.
  - Valida tamanho UTF-8 `<= 512 KiB`, ausência de bytes NUL (`0x00`), caminho relativo estrito (sem `..`, `.`, `//`, `\`, raiz, `\0` ou segmento `.git`) e ausência de symlinks (`O_NOFOLLOW`). Serializado por `Daemon::file_write_lock` na ordem global `file_write_lock -> db` (sem segurar `db` durante `fsync`; coordenado com `workspace.rollback` e `workspace.remove`).
  - `create_new: false` (padrão): exige `expected_version`. Recusa arquivos de outro usuário (`st_uid != euid`), grupo não preservável (`fchown`), somente leitura para o proprietário (`(mode & 0o200) == 0`), com múltiplos hardlinks (`st_nlink > 1`), bits especiais (`setuid`/`setgid`/`sticky`) ou xattrs/ACLs não-SELinux no Linux (fora do Linux falha fechado). Compara SHA-256 do disco com `expected_version`, grava em temporário (`0o600`, `O_CREAT | O_EXCL | O_NOFOLLOW` + `fchown` preservando `gid` + `fchmod` preservando bits `0o777` contra `umask` + `fsync`), reconfere hash/metadados imediatamente antes de `renameat` e executa `fsync` best-effort do diretório pai.
  - `create_new: true` (**Salvar como novo arquivo**): cria exclusivamente com `O_WRONLY | O_CREAT | O_EXCL | O_NOFOLLOW | O_CLOEXEC` (falha se já existir ou se for symlink; remove arquivo parcial em erro de escrita).
  - Retorno estruturado `FileWriteResult`:
    - `{ "status": "saved", "path": "...", "version": "<sha256>" }`
    - `{ "status": "conflict", "path": "...", "reason": "...", "actual_version": "<sha256>|null", "disk_content": "...|null", "disk_truncated": bool, "disk_binary": bool, "disk_utf8_valid": bool }`
  - *Nota de atomicidade*: `renameat` garante substituição atômica dos bytes, mas não existe syscall POSIX `rename_if_target_hash_equals`; há janela residual mínima entre a reconferência de hash e o `renameat` para processos externos fora do `flux-daemon`, e xattrs/ACLs/dono especial podem não ser preservados.

---

## Atenção do assistente (`attention.*`, `ui.presence`)

| Método | Parâmetros | Resposta |
|---|---|---|
| `attention.list` | `{}` | `{"items":[{"key","kind","thread_id"}]}`; inscreve a conexão em `attention.changed` |
| `ui.presence` | `{"focused":bool,"floating":bool}` | `{}` |

- Notificação daemon → cliente: `attention.changed` `{"items":[...]}` (lista completa).
- `kind`: `approval`, `question`, `credential`, `worktree`, `vault`, `failure`. Nenhum conteúdo da pendência (comando, pergunta, token) trafega aqui.
- Disponível a qualquer conexão local (o socket já é `0600`): expõe só identificadores. Um processo do mesmo usuário pode declarar presença e silenciar a notificação nativa; aceito, pois esse mesmo processo já pode encerrar o daemon.

## Alterações pendentes (`workspace.status` / `workspace.diff`)

`workspace.status` → `{ branch, changes: [{ path, status, unpushed }], unpushed_commits }`. Sem `turn`, `workspace.diff` compara o working tree com o último commit já enviado na linha da branch, restrito aos arquivos pendentes; sem commit local ou sem remoto, compara com o `HEAD`. Para a interface, os dois rodam em paralelo às demais requisições da conexão, sem tomar o `index.lock`.

## Ações de Git (`workspace.git_flow` / `workspace.git_action` / `workspace.git_ci_prompt`)

Somente pela interface autenticada; rodam fora da fila da conexão e sem segurar o banco, com prazo (20 s nas consultas, 300 s em commit, push, PR e merge) e sem prompt de terminal.

- `workspace.git_flow` `{workspace_id}` → `{ branch, default_branch, head, has_remote, github, published, staged, unpushed, ahead, pr, pr_error, gh, missing_identity }`. `gh` = `missing` ou `logged_out` quando o repositório é do GitHub e a CLI ainda não serve. `missing_identity` = `{ name, email }` sugeridos pela conta do `gh` (e-mail privado do GitHub), presente só quando o Git não tem autor. `pr` = `{ number, url, state, head, base, checks_failed, checks_pending, checks }`, lido por `gh pr view` só em branch publicada no GitHub.
- `pr.checks` contém `{ name, workflow?, state, url? }` por check. `state` pode ser `queued`, `running`, `passed`, `skipped` ou `failed`.
- `workspace.git_ci_prompt` `{workspace_id, number, branch, head}` → `{prompt}`. Confere o checkout local, consulta novamente os checks do PR e verifica que ele segue aberto no mesmo commit. A interface envia a mensagem à conversa que acionou a correção, com os nomes e links dos checks com falha. O agente pode consultar os logs durante o diagnóstico.
- `workspace.git_action` `{workspace_id, action}` → `{}`. `action.kind`: `set_identity` (`name`, `email`; grava na configuração global do Git), `commit` (`message`, `new_branch?`), `push`, `create_pr`, `merge_pr` (`number`, `head`).
- `acp.commit_message` `{thread_id}` → `{message}` (interface autenticada). Sessão ACP descartável, em pasta vazia, sem MCP e negando permissões, com o modelo da conversa no menor raciocínio; o daemon envia commits recentes, arquivos novos (nomes e início dos textos, sem os de nome sensível) e o diff (até 24 mil caracteres). Prazo de 90 s; nada é gravado na conversa.
- `commit` usa apenas o que já está no índice; sem nada preparado, inclui tudo e restaura o índice se o commit for recusado. Hooks são respeitados.
- `push` nunca força. `create_pr` usa `gh pr create --fill` contra a branch principal. `merge_pr` usa o primeiro método permitido (merge, squash, rebase) com `--match-head-commit`, não apaga branches e faz `fetch` em seguida.
