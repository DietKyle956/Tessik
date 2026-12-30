# State model and persistence

Tessik's Hub keeps one authoritative SQLite record at `<TESSIK_HOME>/hub.db` under a single `tessik-store` writer thread. Current-state tables are the source of truth; each command mutates rows and appends typed domain events in the same transaction. Raw OMP transcripts stay in OMP session directories and large blobs live in a content-addressed artifact store on disk, with metadata in SQLite. The record is kept until an explicit purge; derived views are computed at query time.

## Architecture

- Authoritative state is the normalized current-state tables in `hub.db`. The append-only `events` table is written atomically with every state mutation and is the single ordered Timeline/Activity source and View catch-up stream; it is never replayed to rebuild state, and there are no persisted projections or upcasters.
- One command runs as one writer-thread transaction covering all state changes and its event inserts. Events are returned/fanned out only after commit (commit-then-emit, inherited from ADR 0001).
- Domain events are compact typed facts. Raw OMP event streams, token deltas, and message bodies are not written to `events`.
- `events` shape: `seq INTEGER PRIMARY KEY AUTOINCREMENT` (monotonic, never reused), `type TEXT`, `actor`, nullable `project_id`/`repo_id`/`task_id`/`drone_id`/`card_id`/`session_id`, `payload_json TEXT`, `created_at INTEGER` (UTC epoch ms). Views catch up from `after_seq`; TES-9 defines the wire replay/snapshot contract.
- Derived, never stored as authoritative: Task ready/blocked (status + links + holds), board lanes and counts, Activity feed (query over `events`), unread badges (from `read_at` and View cursors), whose-turn/wake eligibility, process liveness and capability probe results, and any judgment parsed from model prose.

## Entities and statuses

- **Project**: `id`, unique `key`, `name`, `kind = personal | standard`, timestamps; `repos` is a child table. Project delivery, autonomy, default-repository, and Curved-binding columns are owned by TES-26; the personal workspace is the locked `personal` kind and is seeded at startup without a Repository, with its managed Repository created lazily by TES-28.
- **Task**: internal `id` (UUIDv7) plus human `key`. For a Curved-linked Project, `key` is the Curved issue key and Curved-owned fields (title, body, priority, labels, relations, status) are a synced local cache with sync metadata, never edited as source of truth; Tessik owns execution state and writes transitions/comments back. Standalone Tasks allocate `<PROJECTKEY>-<n>` per Project and own all fields. Stored status: `open | active | done | dropped`; Curved-linked rows also keep mirrored `curved_status`. Lifecycle rules belong to TES-14.
- **Task links**: `task_links` with kind `blocks | related | discovered_from | replaced_by`; parent is `tasks.parent_id`.
- **Drone**: first-class row tied to one Task, because a Task may be attempted more than once with its own worktree, OMP session, steering history, and report. Fields include `id`, `task_id`, status, worktree/branch references, timestamps. Status: `pending | running | idle | interrupted | done | failed | cancelled` (`idle` means session alive/resumable between turns; transitions owned by TES-14). Runtime liveness is not stored.
- **Session**: first-class row for Mind and Drone sessions: `id`, `kind = mind | drone`, nullable `drone_id`, OMP session file reference, prompt/tool-surface hash for resume, status `open | closed`, timestamps. Process liveness is derived. Raw OMP JSONL transcripts, token deltas, and OMP state stay in OMP session directories under `TESSIK_HOME`; SQLite keeps normalized session metadata, domain events, and usage facts only (normalized record shape refined by TES-10).
- **Card**: `cards` holds identity, nullable scope references (Project/Task/Drone/Session), author, title, current revision reference, typed actions JSON, `read_at`, `answered_at`, `withdrawn_at`, timestamps. Status: `open | answered | withdrawn`; notes carry no actions and are never answered. `card_revisions` stores immutable body revisions (new row per stream/edit revision). `card_messages` stores threaded replies. `card_resolutions` has at most one row per card (unique `card_id`) holding chosen action and typed effect result, so duplicate action submission returns the existing resolution. Read and answered state are global to the Hub, not per-device; unread is derived from `read_at`.
- **Settings**: `settings(key PRIMARY KEY, value_json TEXT, updated_at)` with typed keys and validation owned by `tessik-core`. Boot/host settings remain in `config.toml`; secrets remain only in the OS keychain.
- **Device**: one row per paired phone: `id`, `name`, `kind = phone`, pinned transport public key, sealing public key, APNs token/environment/grant refs, `paired_at`, `last_seen_at`, `revoked_at`. Browser Views are not device rows (loopback bootstrap token is ephemeral). `pairing_codes` stores SHA-256 code hash, expiry, `spent_at`, single-use. Relay mailbox state never lives in `hub.db`.
- **Artifact**: immutable blob on disk plus `artifacts` metadata (`sha256`, byte size, media type, original filename, `created_at`) and `artifact_links(artifact_id, owner_type, owner_id, role)`.
- **Supporting durable tables**: `standing_directions`, `wakes` (durable inbox), `usage_events`; later subsystem specs add their own forward-only migrations using these conventions. Deferred TES-6 areas (knowledge DB, sequences, programs) do not get tables in V1.

## Schema conventions

- Entity ids are TEXT UUIDv7 generated in the domain layer; only `events.seq` is an integer key.
- Timestamps are INTEGER UTC epoch milliseconds, converted to RFC3339 strings at the contract boundary.
- Queryable fields and relations are normalized columns/tables. JSON TEXT is only for opaque contract payloads (event payloads, card actions, settings values, evidence specs), never for query-critical state.
- Status columns are TEXT with `CHECK` constraints. Foreign keys are enforced with explicit RESTRICT/CASCADE.
- No ORM: hand-written SQL lives in `tessik-store`; domain types and validation live in `tessik-core`.
- Migrations are embedded forward-only SQL (`NNNN_slug.sql`), one transaction per migration, run before the writer accepts commands; refuse a database whose `user_version` is newer than the binary supports.

## Artifact storage and GC

Blobs live under `<TESSIK_HOME>/artifacts/<sha256[0..2]>/<sha256>`, content-addressed and immutable. Write path: temp file on the same filesystem, fsync, atomic rename to the CAS path, then insert metadata in the next transaction. Startup and periodic GC delete unreferenced blobs past a grace period and orphan temp files. Blobs are never inlined in SQLite or card JSON.

## Durability, crash consistency, recovery

- Every command is one SQLite transaction covering state changes and event inserts; commit-then-emit.
- SQLite opens with WAL, `synchronous=NORMAL`, `foreign_keys=ON`, `busy_timeout=5000` (inherited from TES-7/TES-3). NORMAL keeps process crashes safe but can lose the last committed transactions on OS/power loss; this accepted V1 tradeoff is recorded here rather than upgrading to FULL.
- `meta` holds a clean-shutdown marker: cleared when the database is opened and set on clean SIGINT/SIGTERM close.
- Startup order: acquire `hub.lock`, run migrations, ensure the single `PERSONAL` Project exists in one writer transaction with its host `project_created` event, if the prior shutdown was unclean run `PRAGMA integrity_check` before serving, cancel any in-flight work by marking `running` Drones/Sessions as `interrupted` with typed events, delete orphan temp files, and GC unreferenced artifacts past grace.
- No automatic pruning in V1. done/dropped Tasks, Cards with revisions/messages, Events, Drone/Session metadata, usage facts, and OMP transcripts for existing Tasks stay until explicit purge. Logs rotate by size/count outside the DB. One explicit "erase all data" operation in Settings wipes `hub.db` (including events), artifacts, session directories/profiles, and device pairings; keychain cleanup rules belong to TES-34.

## Consequences

- Subsystem specs own detailed columns for their tables but must follow these conventions, write their event(s) in the same transaction as the mutation, keep derived state out of tables, and keep blobs/transcripts out of `hub.db`.
- Views read a snapshot plus events after a cursor; global read/answered state means all surfaces agree.
- Curved sync treats Curved-owned fields as a cache and must reconcile without overwriting Curved.

## Considered options

- Full event sourcing with replay projections: rejected; adds replay/upcasting/projection machinery SQLite current tables do not need, while the event log still covers timeline, audit, and streaming.
- Keeping raw OMP token streams in SQLite: rejected; they belong in OMP JSONL session files, and SQLite keeps normalized metadata and compact domain events.
- Per-entity timeline tables instead of one global `events` table: rejected; one ordered `seq` gives a single View catch-up cursor and simple filtered timelines.
- Blobs in SQLite or overwriting card bodies in place: rejected; CAS disk storage avoids DB/WAL bloat, and immutable card revisions support streaming and audit.
- Drone as a handle field on Task: rejected; multiple attempts need separate worktrees, sessions, history, and reports.
- Per-device card read state: rejected; one Citizen and one record, so read and answered state are global.
- Time/size retention pruning of events or transcripts: rejected for V1; durable record until explicit purge.
- `synchronous=FULL`: deferred; TES-7 chose NORMAL, which is process-crash safe with an accepted power-loss caveat.
