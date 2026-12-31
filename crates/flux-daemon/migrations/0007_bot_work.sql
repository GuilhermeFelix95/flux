CREATE TABLE bot_skills (
 id TEXT PRIMARY KEY,
 thread_id TEXT NOT NULL REFERENCES agent_bots(thread_id) ON DELETE CASCADE,
 name TEXT NOT NULL,
 instructions TEXT NOT NULL,
 enabled INTEGER NOT NULL DEFAULT 1,
 UNIQUE(thread_id, name)
);
CREATE TABLE bot_routines (
 id TEXT PRIMARY KEY,
 thread_id TEXT NOT NULL REFERENCES agent_bots(thread_id) ON DELETE CASCADE,
 name TEXT NOT NULL,
 prompt TEXT NOT NULL,
 minute_of_day INTEGER NOT NULL CHECK(minute_of_day BETWEEN 0 AND 1439),
 enabled INTEGER NOT NULL DEFAULT 1,
 next_at INTEGER NOT NULL
);
CREATE TABLE bot_runs (
 id TEXT PRIMARY KEY,
 routine_id TEXT REFERENCES bot_routines(id) ON DELETE SET NULL,
 thread_id TEXT NOT NULL REFERENCES agent_bots(thread_id) ON DELETE CASCADE,
 name TEXT NOT NULL,
 scheduled_at INTEGER NOT NULL,
 started_at INTEGER,
 turn_id TEXT REFERENCES agent_turns(id) ON DELETE SET NULL,
 status TEXT NOT NULL,
 error TEXT
);
CREATE UNIQUE INDEX bot_runs_slot ON bot_runs(routine_id, scheduled_at);
CREATE UNIQUE INDEX bot_runs_active ON bot_runs(thread_id) WHERE status = 'running';
CREATE INDEX bot_runs_history ON bot_runs(thread_id, scheduled_at DESC);
