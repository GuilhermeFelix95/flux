ALTER TABLE agent_threads ADD COLUMN mobile_created INTEGER NOT NULL DEFAULT 0;
UPDATE agent_threads SET mobile_created = 1 WHERE id IN (SELECT thread_id FROM mobile_chats);

CREATE TABLE agent_thread_config (
    thread_id TEXT NOT NULL REFERENCES agent_threads(id) ON DELETE CASCADE,
    provider_id TEXT NOT NULL,
    config_id TEXT NOT NULL,
    value TEXT NOT NULL,
    PRIMARY KEY (thread_id, provider_id, config_id)
);
