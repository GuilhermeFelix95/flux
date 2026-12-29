CREATE TABLE vault_entries (
    id                TEXT PRIMARY KEY,
    name              TEXT NOT NULL,
    scope             TEXT NOT NULL CHECK (scope IN ('global','project')),
    project_id        TEXT REFERENCES projects(id) ON DELETE CASCADE,
    allowed_providers TEXT NOT NULL,
    destination       TEXT NOT NULL,
    command_json      TEXT NOT NULL,
    fields_json       TEXT NOT NULL,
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
