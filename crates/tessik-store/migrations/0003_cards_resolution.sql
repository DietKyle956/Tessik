CREATE TABLE card_resolutions (
    resolution_id TEXT PRIMARY KEY NOT NULL CHECK (length(resolution_id) > 0),
    card_id TEXT NOT NULL UNIQUE REFERENCES cards (id) ON DELETE RESTRICT ON UPDATE RESTRICT,
    revision_id TEXT NOT NULL REFERENCES card_revisions (revision_id)
        ON DELETE RESTRICT ON UPDATE RESTRICT,
    action_id TEXT NOT NULL CHECK (length(action_id) > 0),
    answers_json TEXT NOT NULL CHECK (
        json_valid(answers_json) AND json_type(answers_json) = 'array'
    ),
    result_json TEXT NOT NULL CHECK (
        json_valid(result_json) AND json_type(result_json) = 'object'
    ),
    created_at INTEGER NOT NULL CHECK (created_at >= 0)
);

CREATE INDEX idx_card_resolutions_revision ON card_resolutions (revision_id);

CREATE TRIGGER card_resolutions_no_update
BEFORE UPDATE ON card_resolutions
BEGIN
    SELECT RAISE(ABORT, 'card resolutions are immutable');
END;

CREATE TRIGGER card_resolutions_no_delete
BEFORE DELETE ON card_resolutions
BEGIN
    SELECT RAISE(ABORT, 'card resolutions are immutable');
END;

CREATE TABLE wakes (
    id TEXT PRIMARY KEY NOT NULL CHECK (length(id) > 0),
    recipient TEXT NOT NULL CHECK (recipient IN ('mind', 'drone')),
    kind TEXT NOT NULL CHECK (length(kind) > 0),
    payload_json TEXT NOT NULL CHECK (
        json_valid(payload_json) AND json_type(payload_json) = 'object'
    ),
    project_id TEXT,
    task_id TEXT,
    drone_id TEXT,
    card_id TEXT,
    session_id TEXT,
    status TEXT NOT NULL CHECK (status IN ('pending', 'delivered', 'acknowledged')),
    batch_id TEXT,
    created_at INTEGER NOT NULL CHECK (created_at >= 0),
    delivered_at INTEGER CHECK (delivered_at IS NULL OR delivered_at >= 0),
    acknowledged_at INTEGER CHECK (acknowledged_at IS NULL OR acknowledged_at >= 0),
    -- Drone recipients must be addressable by their Drone id.
    CHECK (recipient <> 'drone' OR (drone_id IS NOT NULL AND length(drone_id) > 0))
);

CREATE INDEX idx_wakes_pending ON wakes (status, created_at, id);
CREATE INDEX idx_wakes_card ON wakes (card_id);

-- Answered and withdrawn cards freeze; only read state stays mutable.
CREATE TRIGGER cards_terminal_freeze
BEFORE UPDATE ON cards
WHEN OLD.status IN ('answered', 'withdrawn')
    AND (
        NEW.id IS NOT OLD.id
        OR NEW.project_id IS NOT OLD.project_id
        OR NEW.task_id IS NOT OLD.task_id
        OR NEW.drone_id IS NOT OLD.drone_id
        OR NEW.session_id IS NOT OLD.session_id
        OR NEW.author IS NOT OLD.author
        OR NEW.title IS NOT OLD.title
        OR NEW.status IS NOT OLD.status
        OR NEW.current_revision_id IS NOT OLD.current_revision_id
        OR NEW.actions_json IS NOT OLD.actions_json
        OR NEW.answered_at IS NOT OLD.answered_at
        OR NEW.withdrawn_at IS NOT OLD.withdrawn_at
        OR NEW.created_at IS NOT OLD.created_at
        OR NEW.updated_at IS NOT OLD.updated_at
    )
BEGIN
    SELECT RAISE(ABORT, 'answered or withdrawn cards are immutable');
END;
