CREATE TABLE bot_delegations (
 id TEXT PRIMARY KEY,
 source_thread_id TEXT NOT NULL REFERENCES agent_bots(thread_id) ON DELETE CASCADE,
 target_thread_id TEXT NOT NULL REFERENCES agent_bots(thread_id) ON DELETE CASCADE,
 source_name TEXT NOT NULL,
 target_name TEXT NOT NULL,
 task TEXT NOT NULL,
 turn_id TEXT REFERENCES agent_turns(id) ON DELETE SET NULL,
 status TEXT NOT NULL,
 error TEXT,
 created_at INTEGER NOT NULL,
 CHECK(source_thread_id <> target_thread_id)
);
CREATE INDEX bot_delegations_source ON bot_delegations(source_thread_id, created_at DESC);
CREATE INDEX bot_delegations_target ON bot_delegations(target_thread_id, created_at DESC);

-- As remoções de projeto/workspace apagam threads por cascata. A proteção no
-- banco cobre também o intervalo entre fechar sessões e remover o proprietário.
CREATE TRIGGER bot_handoff_keep_thread BEFORE DELETE ON agent_threads
WHEN EXISTS(SELECT 1 FROM bot_delegations WHERE status = 'running'
            AND (source_thread_id = OLD.id OR target_thread_id = OLD.id))
BEGIN
 SELECT RAISE(ABORT, 'Bot has an active handoff');
END;
CREATE TRIGGER bot_handoff_keep_bot BEFORE DELETE ON agent_bots
WHEN EXISTS(SELECT 1 FROM bot_delegations WHERE status = 'running'
            AND (source_thread_id = OLD.thread_id OR target_thread_id = OLD.thread_id))
BEGIN
 SELECT RAISE(ABORT, 'Bot has an active handoff');
END;
