CREATE TABLE agent_bots (
    thread_id TEXT PRIMARY KEY REFERENCES agent_threads(id) ON DELETE CASCADE,
    instructions TEXT NOT NULL
);
