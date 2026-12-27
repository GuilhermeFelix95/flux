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
