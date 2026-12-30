-- Vínculo entre a conversa de um subagente e a conversa que o delegou.
-- `parent_thread_id` não tem FK: a conversa aberta pelo usuário sobrevive à origem
-- e precisa manter as restrições de filho.
CREATE TABLE subagents (
    task_id          TEXT PRIMARY KEY,
    child_thread_id  TEXT NOT NULL UNIQUE REFERENCES agent_threads(id) ON DELETE CASCADE,
    parent_thread_id TEXT NOT NULL,
    info             TEXT NOT NULL,
    cwd              TEXT NOT NULL,
    opened           INTEGER NOT NULL DEFAULT 0
);

CREATE INDEX idx_subagents_parent ON subagents(parent_thread_id);
