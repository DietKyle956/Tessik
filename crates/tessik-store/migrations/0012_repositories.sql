-- TES-92: Repositories (ADR 0012, ADR 0002). One row per Repository owned by
-- exactly one Project, carrying immutable kind/source identity plus mutable
-- branch and check/risky-path policy. Policy lists are normalized child
-- tables ordered by position; events carry a plain repo_id reference with an
-- ordered lookup index and no foreign key, matching every other event scope
-- (ADR 0012). Tokens and credentials never live here (ADR 0011).
ALTER TABLE events ADD COLUMN repo_id TEXT;
CREATE INDEX idx_events_repo_seq ON events (repo_id, seq);

CREATE TABLE repositories (
    id TEXT PRIMARY KEY NOT NULL CHECK (length(id) > 0),
    project_id TEXT NOT NULL
        REFERENCES projects (id) ON DELETE RESTRICT ON UPDATE RESTRICT,
    name TEXT NOT NULL CHECK (length(trim(name)) > 0),
    kind TEXT NOT NULL CHECK (kind IN ('local', 'github')),
    github_slug TEXT NULL CHECK (
        github_slug IS NULL OR length(trim(github_slug)) > 0
    ),
    github_remote_url TEXT NULL CHECK (
        github_remote_url IS NULL OR length(trim(github_remote_url)) > 0
    ),
    local_path TEXT NULL CHECK (
        local_path IS NULL OR length(trim(local_path)) > 0
    ),
    integration_branch TEXT NOT NULL CHECK (length(integration_branch) > 0),
    release_branch TEXT NULL CHECK (
        release_branch IS NULL OR length(release_branch) > 0
    ),
    created_at INTEGER NOT NULL CHECK (created_at >= 0),
    updated_at INTEGER NOT NULL CHECK (updated_at >= created_at),
    -- Source identity is atomic per kind: local rows carry only a local
    -- path; GitHub rows carry both GitHub source fields and no local path.
    CHECK (
        (
            kind = 'local'
            AND local_path IS NOT NULL
            AND github_slug IS NULL
            AND github_remote_url IS NULL
        )
        OR (
            kind = 'github'
            AND local_path IS NULL
            AND github_slug IS NOT NULL
            AND github_remote_url IS NOT NULL
        )
    ),
    UNIQUE (project_id, name)
);

CREATE INDEX idx_repositories_project_created
    ON repositories (project_id, created_at, id);

CREATE TABLE repository_checks (
    repo_id TEXT NOT NULL
        REFERENCES repositories (id) ON DELETE CASCADE ON UPDATE RESTRICT,
    position INTEGER NOT NULL CHECK (position >= 0),
    name TEXT NOT NULL CHECK (length(trim(name)) > 0),
    command TEXT NOT NULL CHECK (length(trim(command)) > 0),
    PRIMARY KEY (repo_id, position),
    UNIQUE (repo_id, name)
);

CREATE TABLE repository_required_checks (
    repo_id TEXT NOT NULL
        REFERENCES repositories (id) ON DELETE CASCADE ON UPDATE RESTRICT,
    position INTEGER NOT NULL CHECK (position >= 0),
    name TEXT NOT NULL CHECK (length(trim(name)) > 0),
    PRIMARY KEY (repo_id, position),
    UNIQUE (repo_id, name)
);

CREATE TABLE repository_risky_paths (
    repo_id TEXT NOT NULL
        REFERENCES repositories (id) ON DELETE CASCADE ON UPDATE RESTRICT,
    position INTEGER NOT NULL CHECK (position >= 0),
    glob TEXT NOT NULL CHECK (length(trim(glob)) > 0),
    PRIMARY KEY (repo_id, position)
);
