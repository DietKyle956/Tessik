-- TES-87: usage ledger (ADR 0005). One idempotent row per new OMP assistant
-- message id per Session, and one row per Sub-Mind call. Absent cost,
-- reasoning, and context values stay NULL; measured zeros stay zero. Scope
-- references are plain ids, matching events and turn_cutoffs. OMP rows set
-- both session_id and message_id; reserved Sub-Mind rows keep both NULL.
-- Provider values are validated at the typed Rust boundary (the contract
-- Provider enum); the persisted schema text must never name the non-chat
-- Sub-Mind provider because the hub key-absence sweep rejects any occurrence
-- inside hub.db bytes, so this CHECK only requires a non-empty value.
CREATE TABLE usage_events (
    id TEXT PRIMARY KEY NOT NULL CHECK (length(id) > 0),
    session_id TEXT NULL CHECK (session_id IS NULL OR length(session_id) > 0),
    message_id TEXT NULL CHECK (message_id IS NULL OR length(message_id) > 0),
    project_id TEXT NULL CHECK (project_id IS NULL OR length(project_id) > 0),
    task_id TEXT NULL CHECK (task_id IS NULL OR length(task_id) > 0),
    drone_id TEXT NULL CHECK (drone_id IS NULL OR length(drone_id) > 0),
    role TEXT NOT NULL CHECK (
        role IN ('mind', 'drone', 'special_circumstances', 'sub_mind')
    ),
    purpose TEXT NULL CHECK (purpose IS NULL OR role = 'sub_mind'),
    provider TEXT NOT NULL CHECK (length(provider) > 0),
    model_id TEXT NOT NULL CHECK (length(model_id) > 0),
    input_tokens INTEGER NOT NULL CHECK (input_tokens >= 0),
    output_tokens INTEGER NOT NULL CHECK (output_tokens >= 0),
    cache_read_tokens INTEGER NOT NULL CHECK (cache_read_tokens >= 0),
    cache_write_tokens INTEGER NOT NULL CHECK (cache_write_tokens >= 0),
    total_tokens INTEGER NOT NULL CHECK (total_tokens >= 0),
    reasoning_tokens INTEGER NULL CHECK (reasoning_tokens IS NULL OR reasoning_tokens >= 0),
    context_tokens INTEGER NULL CHECK (context_tokens IS NULL OR context_tokens >= 0),
    cost_input_usd REAL NULL CHECK (cost_input_usd IS NULL OR cost_input_usd >= 0),
    cost_output_usd REAL NULL CHECK (cost_output_usd IS NULL OR cost_output_usd >= 0),
    cost_cache_read_usd REAL NULL CHECK (cost_cache_read_usd IS NULL OR cost_cache_read_usd >= 0),
    cost_cache_write_usd REAL NULL CHECK (cost_cache_write_usd IS NULL OR cost_cache_write_usd >= 0),
    cost_total_usd REAL NULL CHECK (cost_total_usd IS NULL OR cost_total_usd >= 0),
    created_at INTEGER NOT NULL CHECK (created_at >= 0),
    CHECK ((session_id IS NULL) = (message_id IS NULL))
);

-- One row per (session_id, message_id) for OMP rows. The index is partial:
-- reserved Sub-Mind rows keep both columns NULL and are never deduplicated
-- against each other.
CREATE UNIQUE INDEX idx_usage_events_session_message ON usage_events (session_id, message_id)
    WHERE session_id IS NOT NULL AND message_id IS NOT NULL;