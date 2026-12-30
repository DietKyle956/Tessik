# Hub process

The Hub is one foreground `tessik-hub` process per home. It owns the
loopback API, the durable Record, artifact storage, the structured log, and
the startup runtime probe, and it fails closed on duplicate starts and unsafe
home paths. Process and storage ownership follow
[ADR 0001](../adr/0001-workspace-and-process-architecture.md) and
[ADR 0002](../adr/0002-state-model-and-persistence.md); workspace layout and
crate boundaries live in [Workspace architecture](workspace.md). The HTTP and
WebSocket surface is described in [Hub API](hub-api.md).

## Entrypoint and security primitives

`tessik-hub` runs as a single foreground process and returns a process exit
code: `2` only for `already_running`, and `1` for every other typed startup or
shutdown failure. Fatal errors print one sanitized line to stderr in
`code: message` form; operational lines go to the structured log. Failures
use the typed `HubError` codes `already_running`, `config_invalid`,
`unsafe_path`, `owner_only_unsupported`, `io_error`, `internal_error`,
`store_error`, `store_corrupt`, `schema_too_new`, `migration_failed`,
`artifact_invalid`, `artifact_not_found`, `artifact_conflict`,
`artifact_corrupt`, `artifact_unsafe_path`, and `artifact_io`. Error messages
never include tokens, secrets, paths for sanitized store failures, SQL, or
internal details.

Startup restricts the process umask to `0077` so newly created state is
owner-only from creation. Security primitives shared with other crates are
owned by `tessik-core` as fixed by
[ADR 0011](../adr/0011-security-secrets-and-local-only-posture.md): the
redacted, zeroizing `Secret` wrapper, the keychain seam, and the closed egress
allowlist. The Hub generates a fresh 256-bit bootstrap token on every start:
32 bytes from the OS random source encoded as unpadded base64url (43
characters). The token is registered with the logger for redaction, written
only to `hub.json`, and never appears in logs, URLs, `config.toml`, or
`/api/meta`. Startup performs no background egress.

## Home and lock

The Hub resolves its home from a non-empty `TESSIK_HOME`, otherwise:

- Linux: `$XDG_DATA_HOME/tessik` when `XDG_DATA_HOME` is non-empty, else
  `$HOME/.local/share/tessik`.
- macOS: `$HOME/Library/Application Support/tessik`.
- Windows: `%LOCALAPPDATA%\tessik`.

Startup resolves the home, ensures it exists, and then acquires the exclusive
lock. A missing home directory is created with mode `0700`; an existing home
must be a real directory, not a symlink, and on Unix must be owned by the
current effective uid. `<home>/hub.lock` is opened or created `0600` without
truncation and locked exclusively for the process lifetime. A held lock
returns `already_running` immediately without touching the database,
configuration, logs, subdirectories, or discovery file.

After the lock is acquired, startup recursively validates the Hub-owned tree
before mutating any mode:

- Owned directories are `sessions/`, `omp/`, `omp/sessions/`, `artifacts/`,
  `logs/`, `keys/`, `<home>/repos/`, and `<home>/workspaces/`, each `0700`.
- Managed files are `config.toml`, `hub.json`, `hub.lock`, `hub.db`, and
  present `hub.db-wal` and `hub.db-shm` sidecars, each `0600`.
- `<home>/repos/` and `<home>/workspaces/` are git-managed roots. Their root
  directories must be real directories owned by the current effective uid, are
  created `0700` when missing, and wrong root modes are repaired to `0700`.
  Their contents are exempt from recursive mode enforcement and symlink
  scanning so git worktrees, clones, and executable or world-accessible files
  inside them are never chmodded, removed, or rejected. A symlinked or
  non-directory `<home>/repos/` or `<home>/workspaces/` root still fails
  closed with `unsafe_path` before any mutation.
- Every other existing path in the tree must be a real directory or regular
  file owned by the current effective uid on Unix; symlinks, non-regular
  entries, and wrong owners everywhere else in the tree fail with
  `unsafe_path` before any mode changes, directory creation, or file move.
  Missing owned directories are prepared only after validation succeeds.
- Existing modes are repaired with chmod without changing contents and the
  resulting modes are verified. The git-managed root exemption limits
  recursion only; all other owned paths keep recursive enforcement. On
  non-Unix platforms owner-only ACL enforcement is unavailable, so startup
  fails closed with `owner_only_unsupported`.

Before SQLite opens the Record, `hub.db` is validated or created at `0600`
without truncation, and any existing `hub.db-wal` and `hub.db-shm` sidecars
are validated as regular owner-owned files and enforced to `0600` before
SQLite can open or follow them. The database modes are enforced again after
the store opens and on clean shutdown. `tessik-store` owns the single writer
thread, read-only pool, recovery preflight, and embedded forward-only
migrations ([ADR 0002](../adr/0002-state-model-and-persistence.md)); startup
maps its corrupt, newer-schema, and migration failures to `store_corrupt`,
`schema_too_new`, and `migration_failed` respectively.

## Configuration

`<home>/config.toml` is strict TOML parsed with unknown fields denied, so
secret fields are refused rather than stored. Defaults are written to a new
file at `0600`:

| Key | Type | Default | Validation |
| --- | --- | --- | --- |
| `hub_name` | string | `Tessik` | Must not be empty or whitespace-only. |
| `port` | `u16` | `0` | `0` binds an OS-assigned port. |
| `dev_origin` | optional string | none | Exact `http` or `https` origin with host and optional non-zero port; no path, query, fragment, userinfo, trailing slash, wildcard, or control characters. |

A missing `config.toml` is created with `hub_name = "Tessik"` and `port = 0`;
existing files have their content preserved and mode enforced to `0600`.
Environment overrides apply after the file: `TESSIK_HUB_NAME`, `TESSIK_PORT`,
and `TESSIK_DEV_ORIGIN` replace the file values. A non-UTF-8 override, an
invalid port, an empty name, or an invalid origin refuses startup with
`config_invalid`.

## Startup and shutdown

Startup order is:

1. Restrict the process umask and resolve, prepare, and lock the home.
2. Recursively validate the home tree, repair owner-only modes, and prepare
   missing owned directories.
3. Open the structured logger at `<home>/logs/hub.log`; logging is the first
   lock-protected subsystem and a logging initialization failure refuses
   startup.
4. Ensure `config.toml` exists and load the boot configuration.
5. Prepare `hub.db` and sidecars, open the Record through `tessik-store`, and
   enforce database file modes.
6. Clean up orphan artifact temp files and run one artifact garbage
   collection pass.
7. Resolve the OMP runtime state from one cached startup capability probe
   against the pinned manifest ([ADR 0004](../adr/0004-omp-runtime-adapter-contract.md)).
   The probe never fails startup: a manifest or probe failure becomes a typed
   `RuntimeState::Unavailable` with a sanitized reason for callers to refuse
   OMP-dependent work with `runtime_unavailable`.
8. Bind `127.0.0.1:<port>` on the configured port, generate the bootstrap
   token, and atomically write `<home>/hub.json` at `0600` with
   `{"baseUrl":"http://127.0.0.1:<port>","token":"<token>"}`. No TCP port is
   bound and no `hub.json` exists before Record open and migrations succeed.
9. Start the periodic artifact garbage-collection task and serve the loopback
   API until `SIGINT` (or `SIGTERM` on Unix) requests graceful shutdown.

`hub.json` is written through a same-directory temp file with `0600` mode,
fsync, and atomic rename; the temp file is removed on any failure. Graceful
shutdown stops accepting requests, drains in-flight work, aborts and awaits
the garbage-collection task, closes the Record cleanly (setting the clean
shutdown marker), enforces database modes, removes `hub.json`, and releases
the lock. The discovery file is also removed and the lock released on startup
or shutdown failure after lock acquisition; an `already_running` refusal
never removes an existing `hub.json`. Removing `hub.json` refuses symlinks and
non-regular paths and ignores an absent file.

The periodic artifact garbage-collection task repeats every
`ARTIFACT_GC_PERIOD_MS` (one hour) with missed ticks delayed, consumes its
immediate first tick so the first periodic pass runs after one full period,
and runs each pass on a blocking worker. A pass failure is reported to
stderr and does not stop the task.

## Logging

The Hub writes one JSON object per line to `<home>/logs/hub.log`, created
`0600` inside the `0700` `logs/` directory. Initialization validates every
existing log path as a regular owner-owned file, enforces `0600`, opens the
active file without following symlinks on Unix, and appends a `hub_started`
event. Every line carries a UTC `timestamp`, `level`, and `event`.

- HTTP requests log `http_request` with the request correlation id, method,
  path without any query string, and response status.
- WebSocket connections log `ws_connection`, `ws_rejected`, `ws_closed`, and
  `ws_error` with the connection correlation id, path `/ws`, and an outcome
  where applicable.
- The startup probe logs `omp_runtime_probe` with the typed outcome: manifest
  SHA-256, OMP version, and cache flag when available, or the sanitized
  unavailable reason at warning level.
- Each HTTP request and WebSocket connection gets a fresh `requestId`: 16 OS
  random bytes as 32 lowercase hex characters, with a process-id and
  time-based fallback if the OS random source fails. The same id appears in
  the request log line and any HTTP or WebSocket error envelope.

Logging rotates before a write that would reach or exceed 10 MiB
(`LOG_ROTATION_THRESHOLD_BYTES`). At most five files are kept: `hub.log` plus
`hub.log.1` through `hub.log.4`; the oldest is dropped and every rotated file
remains `0600`. Every candidate path is validated fail-closed before any file
is moved or removed. Every serialized line is redacted as defense in depth:
registered secret values (including the bootstrap token) and bearer,
API-key, token, and `sk-`-style patterns are replaced with `[redacted]`.
Call sites never pass headers, query strings, request bodies, raw frames,
prompts, tool arguments or results, transcripts, or secrets to the logger.
Session role-change notifications log only sanitized `session_role_change`
outcome facts (Session key, role, outcome variant, and provider when a key is
missing) and `session_role_notify_error` reasons; targets and provider key
values are never logged.

## Keychain seam

`tessik-hub::keychain::OsKeychain` implements the `tessik-core` `Keychain`
trait (`store`, `load`, `delete`) with service `dev.tessik.hub`, following
[ADR 0005](../adr/0005-model-roles-providers-and-failure-handling.md) and
[ADR 0011](../adr/0011-security-secrets-and-local-only-posture.md). It wraps
one platform credential store through `keyring-core`:

- macOS: `apple-native-keyring-store`.
- Windows: `windows-native-keyring-store`.
- Linux: `zbus-secret-service-keyring-store`.
- Other targets: no platform store.

The constructed store is registered once as the `keyring-core` default store.
When construction fails or the target is unsupported, the backend reports
`KeychainError::Unavailable`; there is no plaintext, file, or in-memory
fallback. Missing storage access, a missing default store, and unsupported
stores map to `KeychainError::Unavailable`; other errors map to the
operation's `Store`, `Load`, or `Delete` variant. Secret values pass straight
to the platform store and never appear in logs or error messages. Operations
are synchronous and may block on OS keychain or D-Bus I/O, so async callers
run them on a blocking worker. The seam has no plaintext fallback and the
in-memory backend exists only under test builds. Hub startup constructs no
`OsKeychain` and does not depend on a platform keychain, so an unavailable
platform store never blocks startup. Callers initialize the backend with
`OsKeychain::init` and run its synchronous operations on a blocking worker.

## Artifact storage and garbage collection

Artifacts are immutable content-addressed blobs under
`<TESSIK_HOME>/artifacts/<sha256[0..2]>/<sha256>`, with metadata in the
Record; bytes never enter SQLite ([ADR 0002](../adr/0002-state-model-and-persistence.md)).
The artifact store validates each new artifact through `tessik-core`, stores
its SHA-256, size, media type, filename, and creation time, and deduplicates
by digest. A new blob is written through a same-directory temp file with
`0600` mode, fsync, and atomic rename; a failure removes the temp file and,
when the metadata insert fails, the newly installed blob. An existing blob
must have identical bytes or the write fails with `artifact_conflict`. Reads
validate the blob path, recorded size, and SHA-256 digest before returning
bytes; a range read verifies the complete blob first and then returns only
the requested inclusive range.

All artifact tree scans fail closed on symlinks, non-regular paths, unexpected
top-level prefix directories, and invalid blob names. The store provides:

- `cleanup_orphan_temp_files`, called once at startup, removes every
  `.artifact.tmp-*` file in the artifact tree.
- `collect_garbage`, called at startup and periodically, deletes unreferenced
  artifact metadata created before `now - ARTIFACT_GC_GRACE_MS` (24 hours),
  removes a blob only when no artifact still references its digest, and also
  removes temp files and metadata-less content-addressed blobs whose
  modification time is older than the same cutoff. Artifacts with links or
  created at or after the cutoff are retained. Each pass scans the tree
  before mutating anything so an unsafe path fails closed without deleting
  metadata or touching symlink targets.

Garbage collection constants (`ARTIFACT_GC_GRACE_MS` and
`ARTIFACT_GC_PERIOD_MS`) live in `tessik-core`; their values are asserted by
tests.
