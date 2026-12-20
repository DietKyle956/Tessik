-- Card threads are immutable replies never edited or deleted; Card read state
-- is global and monotonic, set once and never reverting to unread (ADR 0002,
-- ADR 0006).
CREATE TABLE card_messages (
    id TEXT PRIMARY KEY NOT NULL CHECK (length(id) > 0),
    card_id TEXT NOT NULL REFERENCES cards (id) ON DELETE RESTRICT ON UPDATE RESTRICT,
    author TEXT NOT NULL CHECK (author IN ('mind', 'drone', 'host')),
    body TEXT NOT NULL CHECK (
        length(trim(body, char(9, 10, 11, 12, 13, 32))) > 0
        AND length(CAST(body AS BLOB)) <= 8192
    ),
    created_at INTEGER NOT NULL CHECK (created_at >= 0)
);

CREATE INDEX idx_card_messages_thread ON card_messages (card_id, created_at, id);

CREATE TRIGGER card_messages_no_update
BEFORE UPDATE ON card_messages
BEGIN
    SELECT RAISE(ABORT, 'card messages are immutable');
END;

CREATE TRIGGER card_messages_no_delete
BEFORE DELETE ON card_messages
BEGIN
    SELECT RAISE(ABORT, 'card messages are immutable');
END;

-- Read state is forward-only: absent (NULL) may be set once, and a set
-- read_at may never revert to NULL or change value.
CREATE TRIGGER cards_read_at_monotonic
BEFORE UPDATE ON cards
WHEN OLD.read_at IS NOT NULL
    AND (NEW.read_at IS NULL OR NEW.read_at IS NOT OLD.read_at)
BEGIN
    SELECT RAISE(ABORT, 'card read_at is monotonic');
END;
