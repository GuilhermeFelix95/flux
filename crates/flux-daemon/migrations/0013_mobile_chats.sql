CREATE TABLE mobile_chats (
    thread_id TEXT PRIMARY KEY NOT NULL REFERENCES agent_threads(id) ON DELETE CASCADE,
    device_id TEXT NOT NULL REFERENCES mobile_devices(id) ON DELETE CASCADE
);
CREATE INDEX mobile_chats_device ON mobile_chats(device_id);
