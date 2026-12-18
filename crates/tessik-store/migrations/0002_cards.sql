CREATE TABLE cards (
    id TEXT PRIMARY KEY NOT NULL CHECK (length(id) > 0),
    project_id TEXT,
    task_id TEXT,
    drone_id TEXT,
    session_id TEXT,
    author TEXT NOT NULL CHECK (author IN ('mind', 'drone', 'host')),
    title TEXT NOT NULL CHECK (length(title) > 0),
    status TEXT NOT NULL CHECK (status IN ('open', 'answered', 'withdrawn')),
    current_revision_id TEXT NOT NULL CHECK (length(current_revision_id) > 0),
    actions_json TEXT NOT NULL CHECK (
        json_valid(actions_json) AND json_type(actions_json) = 'array'
    ),
    read_at INTEGER CHECK (read_at IS NULL OR read_at >= 0),
    answered_at INTEGER CHECK (answered_at IS NULL OR answered_at >= 0),
    withdrawn_at INTEGER CHECK (withdrawn_at IS NULL OR withdrawn_at >= 0),
    created_at INTEGER NOT NULL CHECK (created_at >= 0),
    updated_at INTEGER NOT NULL CHECK (updated_at >= created_at),
    -- Cards with an empty action list are notes and are never answerable.
    CHECK (json_array_length(actions_json) > 0 OR status <> 'answered'),
    CHECK (json_array_length(actions_json) > 0 OR answered_at IS NULL)
);

CREATE TABLE card_revisions (
    revision_id TEXT PRIMARY KEY NOT NULL CHECK (length(revision_id) > 0),
    card_id TEXT NOT NULL REFERENCES cards (id) ON DELETE RESTRICT ON UPDATE RESTRICT,
    body TEXT NOT NULL,
    sha256 TEXT NOT NULL CHECK (length(sha256) = 64),
    revision_number INTEGER NOT NULL CHECK (revision_number >= 1),
    created_at INTEGER NOT NULL CHECK (created_at >= 0),
    UNIQUE (card_id, revision_number)
);

CREATE INDEX idx_card_revisions_card ON card_revisions (card_id);

CREATE TRIGGER card_revisions_no_update
BEFORE UPDATE ON card_revisions
BEGIN
    SELECT RAISE(ABORT, 'card revisions are immutable');
END;

CREATE TRIGGER card_revisions_no_delete
BEFORE DELETE ON card_revisions
BEGIN
    SELECT RAISE(ABORT, 'card revisions are immutable');
END;
