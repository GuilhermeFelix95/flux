# 03 — Banco de Dados, Storage e Configuração

## 1. Layout de diretórios por sistema operacional

Resolvido pela crate `directories` (padrão XDG no Linux e equivalentes nativos no macOS/Windows).

| Tipo | Linux (XDG) | macOS | Windows |
| --- | --- | --- | --- |
| **Config** | `~/.config/flux/` | `~/Library/Application Support/flux/` | `%APPDATA%\flux\config\` |
| **Data** | `~/.local/share/flux/` | `~/Library/Application Support/flux/` | `%APPDATA%\flux\data\` |
| **State / Logs** | `~/.local/state/flux/` | `~/Library/Logs/flux/` | `%LOCALAPPDATA%\flux\state\` |
| **Runtime (IPC)** | `$XDG_RUNTIME_DIR/flux/` | `~/Library/Application Support/flux/run/` | `\\.\pipe\flux-daemon-<user>` |

### Estrutura interna

```text
<config_dir>/
├── config.toml                       # Configuração base declarativa (hot-reload)
├── themes/                           # Temas customizados (opcional)
└── plugins/<plugin-id>/plugin.toml   # Plugins instalados pelo usuário

<data_dir>/
├── flux.db                           # SQLite (WAL)
├── worktrees/<project_id>/<slug>/    # Git worktrees gerenciadas
└── plugins-data/<plugin-id>/         # Dados arbitrários de cada plugin

<state_dir>/
├── scrollback/<block_id>.log         # Log append-only rotacionado do terminal
└── logs/
    ├── daemon.log
    └── plugin-<plugin-id>.log        # stderr capturado de cada plugin LPP
```

---

## 2. Schema SQLite (`flux.db`)

Engine: `rusqlite` com feature `bundled` (sem exigir `libsqlite3` do sistema). Pragmas obrigatórios em toda conexão:

```sql
PRAGMA journal_mode = WAL;
PRAGMA synchronous = NORMAL;
PRAGMA foreign_keys = ON;
PRAGMA busy_timeout = 5000;
```

Migrations versionadas sequencialmente em `crates/flux-daemon/migrations/` usando `PRAGMA user_version`.

**Backup antes de migrar:** banco existente (`user_version > 0`) com migration pendente é copiado com `VACUUM INTO` (inclui o WAL) para `flux.db.v<versão>.bak` (`0600`), verificado com `PRAGMA quick_check`, antes de qualquer alteração. Se a cópia falhar, o daemon não abre o banco nem migra. Backups não são sobrescritos nem apagados automaticamente. Para voltar: parar o daemon, remover `flux.db-wal`/`flux.db-shm` e copiar o backup sobre `flux.db`.

```sql
CREATE TABLE projects (
    id          TEXT PRIMARY KEY,
    name        TEXT NOT NULL,
    root_path   TEXT NOT NULL UNIQUE,
    created_at  INTEGER NOT NULL,
    updated_at  INTEGER NOT NULL
);

CREATE TABLE workspaces (
    id           TEXT PRIMARY KEY,
    project_id   TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    name         TEXT NOT NULL,
    branch       TEXT,
    path         TEXT NOT NULL UNIQUE,
    is_worktree  INTEGER NOT NULL DEFAULT 0,
    is_archived  INTEGER NOT NULL DEFAULT 0,
    created_at   INTEGER NOT NULL,
    updated_at   INTEGER NOT NULL
);

CREATE INDEX idx_workspaces_project ON workspaces(project_id, is_archived);

CREATE TABLE blocks (
    id               TEXT PRIMARY KEY,
    workspace_id     TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    kind             TEXT NOT NULL CHECK (kind IN ('chat_acp','terminal','diff','editor','plugin_ui','plugin_tui')),
    title            TEXT NOT NULL,
    plugin_id        TEXT,
    plugin_block_id  TEXT,
    agent_state      TEXT NOT NULL DEFAULT 'idle'
                     CHECK (agent_state IN ('idle','working','waiting_approval','waiting_input','done','error')),
    layout_json      TEXT NOT NULL DEFAULT '{}',
    created_at       INTEGER NOT NULL,
    updated_at       INTEGER NOT NULL
);

CREATE INDEX idx_blocks_workspace ON blocks(workspace_id);

CREATE TABLE agent_threads (
    id               TEXT PRIMARY KEY,
    workspace_id     TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    block_id         TEXT NOT NULL UNIQUE REFERENCES blocks(id) ON DELETE CASCADE,
    provider_id      TEXT NOT NULL,
    model            TEXT,
    acp_session_id   TEXT,
    permission_mode  TEXT NOT NULL DEFAULT 'ask'
                     CHECK (permission_mode IN ('ask','auto_edit','autonomous')),
    state            TEXT NOT NULL DEFAULT 'idle'
                     CHECK (state IN ('idle','working','waiting_approval','waiting_input','done','error')),
    created_at       INTEGER NOT NULL,
    updated_at       INTEGER NOT NULL
);

CREATE TABLE agent_turns (
    id              TEXT PRIMARY KEY,
    thread_id       TEXT NOT NULL REFERENCES agent_threads(id) ON DELETE CASCADE,
    turn_number     INTEGER NOT NULL,
    user_prompt     TEXT NOT NULL,
    assistant_text  TEXT NOT NULL DEFAULT '',
    status          TEXT NOT NULL CHECK (status IN ('running','waiting_approval','completed','cancelled','error')),
    checkpoint_ref  TEXT,
    started_at      INTEGER NOT NULL,
    finished_at     INTEGER,
    UNIQUE(thread_id, turn_number)
);

CREATE INDEX idx_agent_turns_thread ON agent_turns(thread_id, turn_number);

CREATE TABLE agent_events (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    thread_id   TEXT NOT NULL REFERENCES agent_threads(id) ON DELETE CASCADE,
    turn_id     TEXT REFERENCES agent_turns(id) ON DELETE CASCADE,
    kind        TEXT NOT NULL,
    payload     TEXT NOT NULL,
    created_at  INTEGER NOT NULL
);

CREATE INDEX idx_agent_events_thread ON agent_events(thread_id, id);

CREATE TABLE inbox_items (
    id            TEXT PRIMARY KEY,
    workspace_id  TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    block_id      TEXT NOT NULL REFERENCES blocks(id) ON DELETE CASCADE,
    thread_id     TEXT REFERENCES agent_threads(id) ON DELETE SET NULL,
    kind          TEXT NOT NULL CHECK (kind IN ('waiting_approval','waiting_input','done','error')),
    priority      INTEGER NOT NULL DEFAULT 1,
    title         TEXT NOT NULL,
    summary       TEXT NOT NULL DEFAULT '',
    is_read       INTEGER NOT NULL DEFAULT 0,
    is_resolved   INTEGER NOT NULL DEFAULT 0,
    created_at    INTEGER NOT NULL,
    updated_at    INTEGER NOT NULL
);

CREATE INDEX idx_inbox_open ON inbox_items(is_resolved, is_read, priority DESC, created_at DESC);

CREATE TABLE plugin_kv (
    plugin_id   TEXT NOT NULL,
    key         TEXT NOT NULL,
    value_json  TEXT NOT NULL,
    updated_at  INTEGER NOT NULL,
    PRIMARY KEY (plugin_id, key)
);
```

---

## 3. Scrollback de terminal (fora do SQLite)

Gravar bytes de terminal no SQLite causa contenção de escrita e infla o banco rapidamente. Por isso:

- Cada bloco `terminal` mantém um **ring-buffer em memória** dentro do `alacritty_terminal` (padrão: `10_000` linhas).
- Saída histórica é gravada em `<state_dir>/scrollback/<block_id>.log` (append-only, bufferizado em lotes de 16ms ou 64 KiB).
- Rotação automática: quando o arquivo excede `max_scrollback_mb` (padrão: `16 MB` por bloco), trunca mantendo a metade mais recente alinhada em quebra de linha.
- Ao excluir um bloco ou `Workspace`, o arquivo `.log` correspondente é removido.

---

## 4. Referência de `~/.config/flux/config.toml`

Arquivo lido no startup do `flux-daemon` e recarregado via `flux config reload`, botão/comando da paleta ou file watcher com debounce (`300ms`). Erros de sintaxe mantêm a última configuração válida ativa e emitem notificação no app.

```toml
[general]
theme = "dark"                     # "dark" | "light" | nome de tema em themes/
font_ui = "Geist"
font_mono = "Geist Mono"
font_mono_size = 12.5
default_shell = ""                 # vazio = $SHELL (Linux/macOS) ou PowerShell/cmd (Windows)

[workspaces]
default_use_worktree = true
worktrees_dir = ""                 # vazio = <data_dir>/worktrees
checkpoint_max_per_thread = 50
checkpoint_retention_days = 30

[terminal]
scrollback_lines = 10000
max_scrollback_mb = 16
idle_threshold_ms = 2500
osc_7501_enabled = true

[acp]
default_permission_mode = "ask"    # "ask" | "auto_edit" | "autonomous"
default_provider = "claude"

[acp.providers.opencode]
command = ["opencode", "acp"]

[acp.providers.claude]
command = ["claude-agent-acp"]

[acp.providers.codex]
command = ["codex-acp"]

[acp.providers.gemini]
command = ["gemini", "--experimental-acp"]

[plugins]
enabled = true
extra_paths = []
rpc_timeout_ms = 5000
# Exemplo para desabilitar um plugin específico:
disabled = []

[keybindings]
command_palette = "ctrl-k"
toggle_right_panel = "ctrl-b"
new_terminal = "ctrl-shift-t"
split_vertical = "ctrl-d"
focus_inbox_next = "ctrl-i"
```

### Plugins instalados pelo GitHub e referências no chat

A origem HTTPS normalizada é armazenada em `plugin_kv` sob o plugin `flux` e a chave `github:<id>`; o estado de ativação usa a chave existente `disabled:<id>`. A pasta do plugin contém o checkout Git para permitir verificar a versão da branch padrão e alterações locais. A remoção do plugin apaga a origem registrada.

Referências de plugins ficam serializadas no texto original de `agent_turns.user_prompt`, incluindo nome, id e caminho, para que o histórico continue legível como chip depois da remoção do plugin. Antes do envio ao agente, o daemon expande a referência para texto legível; não altera a mensagem persistida.

### Estado local do painel direito multifunção (`ui.json`)

Armazenado no arquivo de preferências da interface (`<config_dir>/flux/ui.json`, permissão `0600` no Unix), sem alterar o schema SQLite (`flux.db`):

- `right_panel_modes`: mapa `project_id -> "files" | "browser" | "terminal"`.
  - Projetos sem entrada (ou com valor desconhecido) abrem na tela de escolha inicial (`picker`).
  - Somente valores válidos (`"files"`, `"browser"`, `"terminal"`) são aceitos na leitura; chaves vazias não são gravadas.
- `sidebar_terminals`: mapa `workspace_id -> terminal_id` (apenas UUID do PTY criado no daemon, sem segredos).
  - Permite reconectar ao mesmo PTY em execução enquanto o `flux-daemon` permanecer ativo, mantendo-o fora da barra principal de abas.
  - Entradas cujos IDs não existam em `terminal.list` ou não pertençam ao `workspace_id` correspondente são podadas somente após resposta válida do daemon (nunca durante desconexão).
- `assistant_thread_id`: identificador opcional (`thread_id`) da conversa ACP reutilizada pelo assistente global **Flux** (sem alterar o schema de threads nem criar motor paralelo).
- `memory_context_opt_in`: booleano (padrão `false`) que registra a ativação explícita do contexto de memória nos prompts do assistente global. A preferência legada `memory_enabled` é ignorada porque podia ser gravada automaticamente como `true`. A atualização requer nova ativação e preserva as memórias cadastradas.

### Tabela `memories` (migration `0002_memory.sql`)

```sql
CREATE TABLE memories (
    id          TEXT PRIMARY KEY,
    scope       TEXT NOT NULL CHECK (scope IN ('global','project')),
    project_id  TEXT REFERENCES projects(id) ON DELETE CASCADE,
    content     TEXT NOT NULL,
    confirmed   INTEGER NOT NULL CHECK (confirmed = 1),
    created_at  INTEGER NOT NULL,
    updated_at  INTEGER NOT NULL,
    CHECK (
        (scope = 'global' AND project_id IS NULL) OR
        (scope = 'project' AND project_id IS NOT NULL)
    )
);

CREATE INDEX idx_memories_scope ON memories(scope, project_id, updated_at DESC);
```

- Independente de `agent_threads`: apagar ou trocar conversas preserva todas as memórias.
- Excluir um `project` remove apenas as memórias de escopo `project` vinculadas a ele (`ON DELETE CASCADE`).
- Nenhum segredo deve ser gravado em `memories` (rejeição prévia no daemon + aviso explícito na UI).

### Tabelas do cofre persistente (migration `0003_vault.sql`)

```sql
CREATE TABLE vault_entries (
    id                TEXT PRIMARY KEY,
    name              TEXT NOT NULL,
    scope             TEXT NOT NULL CHECK (scope IN ('global','project')),
    project_id        TEXT REFERENCES projects(id) ON DELETE CASCADE,
    allowed_providers TEXT NOT NULL, -- JSON array de provider_id exatos
    destination       TEXT NOT NULL,
    command_json      TEXT NOT NULL, -- JSON array (argv template com marcadores {{nome}})
    fields_json       TEXT NOT NULL, -- JSON array de CredentialFieldSpec (sem valores)
    policy            TEXT NOT NULL DEFAULT 'ask'
                      CHECK (policy IN ('ask','authorized','revoked')),
    secret_deleted    INTEGER NOT NULL DEFAULT 0 CHECK (secret_deleted IN (0,1)),
    created_at        INTEGER NOT NULL,
    updated_at        INTEGER NOT NULL,
    CHECK (
        (scope = 'global' AND project_id IS NULL) OR
        (scope = 'project' AND project_id IS NOT NULL)
    )
);

CREATE INDEX idx_vault_entries_scope ON vault_entries(scope, project_id, updated_at DESC);

CREATE TABLE vault_audit (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    entry_id    TEXT REFERENCES vault_entries(id) ON DELETE SET NULL,
    entry_name  TEXT NOT NULL,
    action      TEXT NOT NULL,
    actor       TEXT NOT NULL CHECK (actor IN ('ui','agent','daemon')),
    thread_id   TEXT,
    project_id  TEXT,
    provider_id TEXT,
    detail      TEXT NOT NULL DEFAULT '',
    created_at  INTEGER NOT NULL
);

CREATE INDEX idx_vault_audit_created ON vault_audit(created_at DESC, id DESC);
CREATE INDEX idx_vault_audit_entry ON vault_audit(entry_id, id DESC);
```

- **Zero segredos no SQLite**: os valores ficam exclusivamente no armazenamento seguro nativo do SO (atributos de busca: `application = "flux-ade"`, `kind = "vault-field"`, `entry_id`, `field`).
- Excluir um `project` dispara limpeza prévia dos segredos nativos no daemon antes do `ON DELETE CASCADE` em `vault_entries`, mantendo histórico sanitizado em `vault_audit` (`entry_id = NULL`).
- Nada do cofre é gravado em `ui.json`.

## Subagentes (`0004_subagents.sql`)

Tabela `subagents`: `task_id` (PK), `child_thread_id` (único, FK `agent_threads` com `ON DELETE CASCADE`), `parent_thread_id` (sem FK: a conversa aberta sobrevive à origem), `info` (JSON de `SubagentInfo`), `cwd` e `opened` (`0`/`1`). A sessão ACP fica em `agent_threads.acp_session_id`.


## Bots persistentes (`0005_bots.sql`)

`agent_bots` associa instruções persistentes a uma conversa ACP própria. A conversa determina o nome, o workspace e o histórico do bot. Apagar a conversa remove suas instruções pela chave estrangeira. O ID de um projeto fornecido ao Flux Bot é resolvido pelo daemon para o workspace principal cadastrado.
