CREATE TABLE mobile_bridge (
    singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
    enabled INTEGER NOT NULL CHECK (enabled IN (0,1)),
    port INTEGER NOT NULL CHECK (port BETWEEN 1 AND 65535),
    secret BLOB NOT NULL CHECK (length(secret) = 32)
);

CREATE TABLE mobile_devices (
    id TEXT PRIMARY KEY NOT NULL,
    label TEXT NOT NULL
);
