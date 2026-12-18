CREATE TABLE meta (
    key TEXT PRIMARY KEY NOT NULL CHECK (length(key) > 0),
    value TEXT NOT NULL
);

CREATE TABLE events (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    type TEXT NOT NULL CHECK (length(type) > 0),
    actor TEXT NOT NULL CHECK (json_valid(actor)),
    project_id TEXT,
    task_id TEXT,
    drone_id TEXT,
    card_id TEXT,
    session_id TEXT,
    payload_json TEXT NOT NULL CHECK (json_valid(payload_json)),
    created_at INTEGER NOT NULL CHECK (created_at >= 0)
);

CREATE INDEX idx_events_project_seq ON events (project_id, seq);
CREATE INDEX idx_events_task_seq ON events (task_id, seq);
CREATE INDEX idx_events_drone_seq ON events (drone_id, seq);
CREATE INDEX idx_events_card_seq ON events (card_id, seq);
CREATE INDEX idx_events_session_seq ON events (session_id, seq);

CREATE TABLE command_receipts (
    command_id TEXT PRIMARY KEY NOT NULL CHECK (length(command_id) > 0),
    payload_hash TEXT NOT NULL CHECK (length(payload_hash) > 0),
    result_json TEXT NOT NULL CHECK (json_valid(result_json)),
    created_at INTEGER NOT NULL CHECK (created_at >= 0)
);

CREATE TABLE settings (
    key TEXT PRIMARY KEY NOT NULL CHECK (length(key) > 0),
    value_json TEXT NOT NULL CHECK (json_valid(value_json)),
    updated_at INTEGER NOT NULL CHECK (updated_at >= 0)
);

CREATE TABLE artifacts (
    id TEXT PRIMARY KEY NOT NULL CHECK (length(id) > 0),
    sha256 TEXT NOT NULL UNIQUE CHECK (length(sha256) = 64),
    byte_size INTEGER NOT NULL CHECK (byte_size >= 0),
    media_type TEXT NOT NULL CHECK (length(media_type) > 0),
    original_filename TEXT NOT NULL,
    created_at INTEGER NOT NULL CHECK (created_at >= 0)
);

CREATE TABLE artifact_links (
    artifact_id TEXT NOT NULL REFERENCES artifacts (id) ON DELETE RESTRICT ON UPDATE RESTRICT,
    owner_type TEXT NOT NULL CHECK (length(owner_type) > 0),
    owner_id TEXT NOT NULL CHECK (length(owner_id) > 0),
    role TEXT NOT NULL CHECK (length(role) > 0),
    PRIMARY KEY (artifact_id, owner_type, owner_id, role)
);

CREATE INDEX idx_artifact_links_owner ON artifact_links (owner_type, owner_id);
