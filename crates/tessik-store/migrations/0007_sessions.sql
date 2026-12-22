-- Session ledger rows: one row per Session generation. Renewal closes the
-- previous open row and inserts a new open row under the same session_dir;
-- ADR 0004. Hints are compact digests only; prompts and transcripts never
-- live in this table.
CREATE TABLE sessions (
    id TEXT PRIMARY KEY NOT NULL CHECK (length(id) > 0),
    kind TEXT NOT NULL CHECK (kind IN ('mind', 'drone')),
    drone_id TEXT NULL CHECK (drone_id IS NULL OR length(drone_id) > 0),
    session_dir TEXT NOT NULL CHECK (
        length(session_dir) > 0
        AND session_dir NOT IN ('.', '..')
        AND instr(session_dir, '/') = 0
        AND instr(session_dir, '\') = 0
    ),
    native_session_file TEXT NOT NULL CHECK (length(native_session_file) > 0),
    stamp TEXT NOT NULL CHECK (
        length(stamp) = 64 AND stamp NOT GLOB '*[^0-9a-f]*'
    ),
    prompt_hash TEXT NOT NULL CHECK (
        length(prompt_hash) = 64 AND prompt_hash NOT GLOB '*[^0-9a-f]*'
    ),
    tools_hash TEXT NOT NULL CHECK (
        length(tools_hash) = 64 AND tools_hash NOT GLOB '*[^0-9a-f]*'
    ),
    cwd TEXT NOT NULL CHECK (length(cwd) > 0),
    status TEXT NOT NULL CHECK (status IN ('open', 'closed')),
    created_at INTEGER NOT NULL CHECK (created_at >= 0),
    updated_at INTEGER NOT NULL CHECK (updated_at >= created_at),
    closed_at INTEGER NULL,
    CHECK (
        (status = 'open' AND closed_at IS NULL)
        OR (
            status = 'closed'
            AND closed_at IS NOT NULL
            AND closed_at >= created_at
        )
    )
);

CREATE INDEX idx_sessions_status ON sessions (status);
CREATE INDEX idx_sessions_drone ON sessions (drone_id);
CREATE UNIQUE INDEX idx_sessions_one_open_per_dir ON sessions (session_dir)
    WHERE status = 'open';
