-- Turn cut-offs: one durable row per failed-turn cut-off (ADR 0005). Scope
-- references are plain ids, matching events and cards; failed_message_id
-- references the normalized transcript user message and never stores its body.
CREATE TABLE turn_cutoffs (
    id TEXT PRIMARY KEY NOT NULL CHECK (length(id) > 0),
    session_id TEXT NOT NULL CHECK (length(session_id) > 0),
    project_id TEXT NULL CHECK (project_id IS NULL OR length(project_id) > 0),
    task_id TEXT NULL CHECK (task_id IS NULL OR length(task_id) > 0),
    drone_id TEXT NULL CHECK (drone_id IS NULL OR length(drone_id) > 0),
    kind TEXT NOT NULL CHECK (
        kind IN (
            'auth_missing',
            'auth_rejected',
            'rate_limited',
            'context_overflow',
            'network_transient',
            'unknown'
        )
    ),
    stop_reason TEXT NOT NULL,
    error_status INTEGER NULL CHECK (
        error_status IS NULL OR (error_status >= 0 AND error_status <= 65535)
    ),
    error_id INTEGER NULL CHECK (
        error_id IS NULL OR (error_id >= 0 AND error_id <= 9007199254740991)
    ),
    retryable INTEGER NULL CHECK (retryable IS NULL OR retryable IN (0, 1)),
    failed_message_id TEXT NULL CHECK (
        failed_message_id IS NULL OR length(failed_message_id) > 0
    ),
    card_id TEXT NULL CHECK (card_id IS NULL OR length(card_id) > 0),
    status TEXT NOT NULL CHECK (status IN ('open', 'resolved', 'dismissed')),
    created_at INTEGER NOT NULL CHECK (created_at >= 0),
    resolved_at INTEGER NULL,
    CHECK (
        (status = 'open' AND resolved_at IS NULL)
        OR (
            status IN ('resolved', 'dismissed')
            AND resolved_at IS NOT NULL
            AND resolved_at >= created_at
        )
    )
);

CREATE INDEX idx_turn_cutoffs_session_created ON turn_cutoffs (session_id, created_at);
CREATE UNIQUE INDEX idx_turn_cutoffs_one_open_per_session ON turn_cutoffs (session_id)
    WHERE status = 'open';
