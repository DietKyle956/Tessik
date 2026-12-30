-- TES-91: Projects (ADR 0012, ADR 0002). One row per Project: immutable
-- uppercase key (never reused), display name, locked-or-standard kind,
-- Project-scoped autonomy, nullable default-repository reference,
-- timestamps, and the optional Curved binding. default_repo_id is a plain
-- id reference until the repositories table lands with TES-92, matching
-- how events and cards carry scope references. Tokens never live on this
-- row (ADR 0011); the Curved credential stays in the OS keychain.
CREATE TABLE projects (
    id TEXT PRIMARY KEY NOT NULL CHECK (length(id) > 0),
    key TEXT NOT NULL UNIQUE CHECK (
        length(key) BETWEEN 2 AND 10
        AND key GLOB '[A-Z]*'
        AND key NOT GLOB '*[^A-Z0-9]*'
    ),
    name TEXT NOT NULL CHECK (length(name) > 0),
    kind TEXT NOT NULL CHECK (kind IN ('personal', 'standard')),
    autonomy TEXT NOT NULL CHECK (autonomy IN ('ask', 'local_merge', 'open_pr')),
    default_repo_id TEXT NULL CHECK (
        default_repo_id IS NULL OR length(default_repo_id) > 0
    ),
    created_at INTEGER NOT NULL CHECK (created_at >= 0),
    updated_at INTEGER NOT NULL CHECK (updated_at >= created_at),
    curved_base_url TEXT NULL CHECK (
        curved_base_url IS NULL OR curved_base_url GLOB 'https://*'
    ),
    curved_project_key TEXT NULL CHECK (
        curved_project_key IS NULL
        OR (
            length(curved_project_key) BETWEEN 2 AND 10
            AND curved_project_key GLOB '[A-Z]*'
            AND curved_project_key NOT GLOB '*[^A-Z0-9]*'
        )
    ),
    -- The Curved binding is atomic: the normalized origin and the Curved
    -- project key are set together or cleared together.
    CHECK ((curved_base_url IS NULL) = (curved_project_key IS NULL)),
    -- The personal Project is locked (ADR 0012): reserved PERSONAL key,
    -- local_merge autonomy, and no Curved binding. Commands refuse changes
    -- with typed personal_project_locked refusals; these CHECKs keep
    -- drifted rows impossible. Its default repository is assigned lazily
    -- by TES-28, so default_repo_id is deliberately not constrained here.
    CHECK (
        kind <> 'personal'
        OR (
            key = 'PERSONAL'
            AND autonomy = 'local_merge'
            AND curved_base_url IS NULL
            AND curved_project_key IS NULL
        )
    ),
    -- The reserved PERSONAL key belongs to the personal kind alone; no
    -- standard Project may ever claim it.
    CHECK (key <> 'PERSONAL' OR kind = 'personal')
);

-- Exactly one personal Project may exist; the ensure-at-startup seed is
-- idempotent against this index.
CREATE UNIQUE INDEX idx_projects_one_personal ON projects (kind)
    WHERE kind = 'personal';
