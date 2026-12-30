# Store and events

The Hub keeps one authoritative SQLite Record at `<TESSIK_HOME>/hub.db`.
`tessik-store` owns all SQLite access: one writer thread, a pool of read-only
connections, embedded forward-only migrations, and the transaction that
combines each command's state changes, durable events, Wakes, and command
receipt. This page describes the implemented persistence, event, artifact, and
Session ledger behavior. Decisions live in
[ADR 0002](../adr/0002-state-model-and-persistence.md),
[ADR 0001](../adr/0001-workspace-and-process-architecture.md),
[ADR 0003](../adr/0003-hub-view-contract.md),
[ADR 0012](../adr/0012-projects-delivery-and-github-forge.md), and
[ADR 0004](../adr/0004-omp-runtime-adapter-contract.md); vocabulary lives in
the [Glossary](../../GLOSSARY.md). Card semantics are described in
[Cards and frames](cards-frames.md).

## Single-writer SQLite model

`crates/tessik-store/src/lib.rs` exposes a cloneable `Store` handle around two
access paths:

- One dedicated writer thread named `tessik-store-writer` owns the single
  read-write `rusqlite` connection. Callers send typed `WriterCommand`
  messages over an `mpsc` channel and wait on a per-command reply channel.
- A read pool holds 4 read-only connections. Readers check out a connection,
  run their query or read transaction, and return it to the pool; pool close
  wakes and refuses waiting readers with `StoreError::Closed`.

The writer connection opens with:

```sql
PRAGMA journal_mode = WAL;
PRAGMA synchronous = NORMAL;
PRAGMA foreign_keys = ON;
PRAGMA busy_timeout = 5000;
```

Each reader opens in read-only mode with `query_only = ON`, `foreign_keys =
ON`, and `busy_timeout = 5000`. Durability pragmas follow ADR 0002 and are not
changed at runtime.

### Open, preflight, and schema version

`Store::open` runs in a fixed order:

1. If the database file exists and is non-empty, a read-only preflight
   connection reads `PRAGMA user_version`. A version newer than the binary's
   supported version is refused with `NewerSchema`. If the `meta` table is
   absent or its `clean_shutdown` marker is absent, the connection runs
   `PRAGMA integrity_check` read-only and refuses a failed or unopenable
   database with `Corrupt`. Preflight performs no mutation.
2. The writer connection opens read-write with create, reads `user_version`
   again, refuses a newer schema, and configures the writer pragmas.
3. Embedded migrations run in ascending order, one transaction per migration,
   with `PRAGMA user_version = <version>` set in the same transaction. Any
   failure rolls back that migration and returns `MigrationFailed { version }`.
4. `initialize_meta` inserts a UUIDv4 `record_id` when absent and clears the
   `clean_shutdown` marker, reporting whether the marker was present.
5. The read pool and writer thread start.

`SUPPORTED_SCHEMA_VERSION` is 12. A clean shutdown is recorded by
`close_clean`, which marks `clean_shutdown` in `meta`, stops the writer thread,
and closes the read pool; repeated calls succeed. Dropping the last store
handle sends a shutdown command to the writer.

### Migrations

Migrations are embedded SQL files under `crates/tessik-store/migrations/` and
registered by version:

| Version | File | Schema |
| --- | --- | --- |
| 1 | `0001_baseline.sql` | `meta`, `events`, `command_receipts`, `settings`, `artifacts`, `artifact_links` |
| 2 | `0002_cards.sql` | `cards`, `card_revisions`, revision immutability triggers |
| 3 | `0003_cards_resolution.sql` | `card_resolutions`, `wakes`, terminal Card freeze |
| 4 | `0004_card_freeze.sql` | terminal Card insert freezes for revisions and resolutions |
| 5 | `0005_card_evidence.sql` | `cards.evidence_json` and updated terminal freeze |
| 6 | `0006_card_threads_read_state.sql` | `card_messages`, message immutability, monotonic `read_at` |
| 7 | `0007_sessions.sql` | `sessions` ledger and one-open-per-directory index |
| 8 | `0008_turn_cutoffs.sql` | `turn_cutoffs` ledger and one-open-per-Session index |
| 9 | `0009_turn_cutoff_context.sql` | nullable `turn_cutoffs.role`/`provider` context columns |
| 10 | `0010_usage_events.sql` | `usage_events` ledger, role/shape/provider checks, and one-row-per-message partial index |
| 11 | `0011_projects.sql` | `projects` ledger, key grammar/uniqueness checks, personal-lock and Curved-binding checks, one-personal partial unique index |
| 12 | `0012_repositories.sql` | `repositories` ledger, normalized `repository_checks`, `repository_required_checks`, and `repository_risky_paths` child tables, nullable indexed `events.repo_id` without foreign key |

Schema conventions are implemented in SQL: TEXT ids and statuses with `CHECK`
constraints, UTC epoch millisecond timestamps, JSON TEXT validated with
`json_valid`, explicit `RESTRICT` foreign keys, `events.seq` as the only
integer key, and trigger-enforced immutability for revisions, resolutions,
Card messages, and answered or withdrawn Cards.

## Transactions and command receipts

Every state-changing command runs through the writer thread. Command
transactions cover all state changes, durable event inserts, Wakes, and the
command receipt together. The Hub publishes committed events
only after the store returns; WebSocket command execution also holds a
Hub-level command lock across commit and publication so live delivery stays in
ascending sequence order. The transaction boundary is the consistency point:
a refusal performs no partial write.

Command receipts live in `command_receipts(command_id PRIMARY KEY,
payload_hash, result_json, created_at)`. Before executing a command, the store
looks up the `command_id`:

- Same `command_id` and same payload hash returns the stored result and emits
  no events.
- Same `command_id` with a different payload hash returns `Conflict`.
- A new `command_id` executes and inserts its receipt in the same transaction.

Receipts are written for the Hub commands `set_hub_name`, `set_role_override`,
`clear_role_override`, `save_provider_key`, `remove_provider_key`,
`verify_provider_key`, `answer_card`, `withdraw_card`, `reply_to_card`,
`mark_card_read`, `create_project`, `update_project`,
`set_project_curved_binding`, `clear_project_curved_binding`,
`create_repository`, `update_repository`, `remove_repository`, and
`set_project_default_repo`. Shared
authoring methods (`emit_card`, `revise_card`,
authoring `withdraw_card`, and `author_reply_card`) do not record command
receipts.

`Store::answer_card` runs one writer transaction that covers the wider atomic
answer: it rechecks the receipt, re-validates that the Card is open and the
action belongs to the current revision with the expected author scope,
re-evaluates the typed effect gate against current Record facts and supplied
host facts, inserts the immutable resolution result (`reply_choice`,
`effect_succeeded`, or `effect_failed`), marks the Card answered, appends the
compact `card_answered` event plus any effect state events, inserts a pending
Wake for an agent author, and stores the receipt. Effect state events and
transitions are `turn_cutoff_resolved` for `retry_turn`; the sparse
`model_roles` setting and `model_role_changed` for `use_other_provider`, plus
`turn_cutoff_resolved` only when the effect carries a cutoff id; and the
closed old Session row, new open Session row,
`session_renewed` with reason `context_overflow`, and `turn_cutoff_dismissed`
for `start_new_session`. On success, `open_provider_settings` records
`effect_succeeded`, leaves the linked cut-off open and adds no cut-off event,
and performs no post-commit external host work. A failed precondition or host
failure commits the Card answer with a stored `effect_failed` result and
leaves cut-off, role, and Session rows unchanged. Receipt replay returns the
stored result with no events, writes, or post-commit effect plan; a different
payload conflicts.
Post-commit external effect work is not stored in the Record and is never
replayed on receipt replay, conflict, reopen, or restart.

`set_role_override` and `clear_role_override` run one writer transaction that
writes the sparse `model_roles` setting row (for a clear, removing only the
target role key), inserts the durable `model_role_changed` event for a state
change, and inserts the command receipt together. The stored setting is a
JSON object keyed by snake_case role names (`mind`, `drone`,
`special_circumstances`) with camelCase
`{provider, modelId, thinkingLevel?}` assignment values, matching
`tessik-core::parse_model_role_overrides`. A set inserts or replaces only the
target role key; a clear removes only that key and stores `{}` when the map
becomes empty. Clearing an unset role succeeds as a no-op: the command
receipt is still stored so replays return the stored `role_override_cleared`
result, but settings are not written and no event is inserted. If existing
persisted `model_roles` JSON is malformed (invalid shape, unknown role,
invalid assignment, or a `sub_mind` override), the store refuses the command
with `InvalidInput` and writes nothing. Empty command ids, empty payload
hashes, and negative timestamps are refused before reaching the writer thread.

Provider key status commands use one writer transaction to commit the
sanitized `provider_status` setting, an optional durable
`provider_status_changed` event, and the command receipt together. When a
fresh save or verify result is `verified` or `rejected`, that same transaction
also commits matching open `auth_missing`/`auth_rejected` cut-off recovery:
`verified` resolves each matching cut-off with `turn_cutoff_resolved`;
`rejected` flips each matching cut-off to `auth_rejected` and revises its open
Card (`card_revised`) or emits a replacement host Card (`card_created`) and
relinks `turn_cutoffs.card_id`. `provider_status_changed` is committed first,
then any recovery events. An invalid recovery envelope, or a planned recovery
item whose cut-off or linked Card changed after planning (reported as
`RecoveryConflict`), fails and rolls back the whole command, leaving no
provider status, receipt, or events; only a reused command id with a different
payload hash reports the receipt `Conflict`. The stored
setting is a JSON object keyed only by the known chat provider accounts
(`deepseek`, `zai`) with entries `{verification, checkedAt?}`; `checkedAt` is a
non-negative epoch-millisecond integer. Writing sanitizes existing stored JSON
by preserving only those accounts and fields (dropping key material, unknown
keys, unknown accounts, and lists) while validating the entry shape the same
way snapshot projection does, refusing malformed known-account entries with
`InvalidInput`. Saving or verifying records `{verification, checkedAt}` with
the timestamp captured when keychain/verification work completed; that same
timestamp is the durable event `created_at` and the command receipt
`created_at` committed in the same transaction. Removing resets that account
to `{verification: "unverified"}` with no `checkedAt` and performs no
recovery. A verify that finds no stored key commits only the command receipt —
no setting write, event, or recovery — and returns the sanitized unconfigured
status the snapshot projection shows. The durable
`provider_status_changed` event is written for Host with empty entity refs and
carries only `{provider, configured, verification}`, never a key or
`checkedAt`. The store also exposes a receipt lookup method so the Hub can
return a stored result before keychain or network side effects; the command
transaction rechecks the receipt for race safety, so replays return the stored
result with no events, writes, or recovery even if a matching open cut-off
exists later, and a concurrent duplicate command loser commits nothing and
does not recover. `model_roles` is never modified by provider key commands.

`Store::snapshot` performs one read transaction and returns the `record_id`,
the current maximum event `seq` (zero when no events exist), all `settings`
as parsed JSON keyed by key, all current Cards without bodies, the Session
projection, and the Projects projection. Each Session projection entry
carries the Session `id`, `kind`, derived `paused`, and `openCutoff` from the
left join of `sessions` with its open `turn_cutoffs` row (`paused` is true
exactly when an open row exists, and `openCutoff` is that typed row). Session
rows are ordered by creation time and id; no Session rows yields an empty
list. Each Projects projection entry mirrors the contract `ProjectSnapshot`
shape (non-secret facts only), ordered by creation time and id; no Project
rows yields an empty list. Each `ProjectSnapshot` carries its `repositories` as
`RepositorySummary` values ordered by creation time then id, with filesystem
paths (`localPath`) and absent optional GitHub source fields omitted. The Hub
serializes this snapshot as the protocol snapshot; it never rebuilds state
from events.

## Durable events

The `events` table is append-only and has this shape:

- `seq INTEGER PRIMARY KEY AUTOINCREMENT` (monotonic, never reused)
- `type TEXT` with a non-empty check
- `actor TEXT` JSON validated, carrying the actor kind (`host`, `mind`,
  `drone`)
- nullable `project_id`, `task_id`, `drone_id`, `card_id`, `session_id`, and
  `repo_id` references, each indexed with `seq`; `repo_id` is a plain indexed
  reference with no foreign key, and legacy events omit it
- `payload_json TEXT` JSON validated
- `created_at INTEGER` UTC epoch milliseconds

Events carry compact typed facts and entity references only. Card events carry
ids, title, and status; bodies, actions, evidence narrative, thread text,
prompts, transcripts, artifact bytes, and secrets never enter the events
table. The wire `Event` envelope in `tessik-contract` carries `seq`, `type`,
`actor`, `createdAt`, `refs`, and a flat payload object. The contract
declares the Activity-visible subset once; it contains `card_created`,
`card_answered`, `card_withdrawn`, `turn_cutoff_opened`,
`turn_cutoff_resolved`, and `turn_cutoff_dismissed`. The durable
`turn_cutoff_opened` event carries compact typed fields only: `cutoffId`,
`sessionId`, `kind`, `status`, `stopReason`, and optional `errorStatus`,
`errorId`, `retryable`, `failedMessageId`, and `cardId`. The resolved and
dismissed events carry `cutoffId`, `sessionId`, `kind`, and `status`. Provider
error prose, prompts, and transcript bodies never enter cutoff events, and
the events reuse the cutoff's nullable scope references. The durable
`model_role_changed` event is quiet: it is written to `events` but is not
Activity-visible. Its flat payload carries `role`, plus `provider`, `modelId`,
and `thinkingLevel` for a set override; a clear override carries only `role`.
The durable `provider_status_changed` event is also quiet and carries only
`provider`, `configured`, and `verification`. Both events use the Host actor
with empty entity refs. The durable `usage_recorded` event is also quiet and
carries the row's attribution and measured facts (`usageId`, role, provider,
model, token counts, optional message id, purpose, reasoning and context
counts, and nullable costs); Session, Project, Task, and Drone scope travel in
the event's entity refs.
The durable `project_created`, `project_updated`,
`project_curved_binding_changed`, and `project_default_repo_changed` events
are also quiet timeline-only setup events: they use the Host actor with
`projectId` in the entity refs and carry compact facts only (the key, name,
kind, and autonomy for creation; the post-change name and autonomy for
updates; the normalized origin and Curved key when binding, or neither field
when clearing; the Project key plus the new `defaultRepoId`, or neither
`defaultRepoId` field when clearing, for default-repository changes). They
never appear in Activity.
The durable `repository_created`, `repository_updated`, and
`repository_removed` events are quiet timeline-only setup events: they use
the Host actor with both `projectId` and `repoId` in the entity refs and
carry compact facts only (name, kind, and integration branch plus an optional
release branch for creation; the post-change name, integration branch, and
optional release branch for updates; the removed name for removal). Legacy
events omit `repoId` from the wire refs.

`Store::events` reads events in ascending `seq` order with optional
`after_seq`, `before_seq`, and reference filters (including `repo_id`) and a
limit. The Hub's `GET /api/events` accepts `afterSeq`, `beforeSeq`, `limit`
(default 100, maximum 500), and `projectId`, `taskId`, `droneId`, `cardId`,
`sessionId`, and `repoId` filters, rejecting unknown or duplicate query keys.

Events are emitted only after commit. The Hub publishes committed events from
a bounded broadcast publisher after the store transaction commits. WebSocket
`hello` handshake, replay, and live delivery rules are owned by
[Hub API](hub-api.md#handshake-and-replay).

## Card persistence

Card current state lives in `cards`: identity, nullable scope references,
author, title, status, `current_revision_id`, `actions_json`, nullable
`evidence_json`, `read_at`, `answered_at`, `withdrawn_at`, and timestamps.
Checks enforce author and status values, valid JSON arrays/objects, and that a
note has no answered state. Body text lives in `card_revisions`, keyed by
`revision_id`, scoped to the Card, with SHA-256, monotonic `revision_number`
per Card, and triggers that reject updates and deletes.

A Card has at most one `card_resolutions` row (`card_id` is unique). The row
stores the resolution id, revision id, action id, `answers_json`,
`result_json`, and creation timestamp; update and delete triggers keep it
immutable. `card_messages` stores immutable thread replies with author, body
(checked non-empty and at most 8,192 bytes), and timestamp. `read_at` is
monotonic through a trigger: once set it never reverts to null or changes.
Answered and withdrawn Cards freeze all fields except read state, and triggers
reject new revisions or resolutions on terminal Cards.

Card commands, wakes, and events commit atomically. Answering inserts the
immutable resolution result, transitions the Card, inserts the compact
`card_answered` event, inserts a pending Wake for a Mind or Drone author, and
records the receipt in one transaction together with any typed effect state
changes (see [Transactions and command receipts](#transactions-and-command-receipts)).
Withdrawing a Card through either the shared authoring path or the Host View
command dismisses any open cut-off linked to that Card by `card_id` and
appends `turn_cutoff_dismissed` in the same transaction. Revising an open Card
dismisses a linked open cut-off when the new actions no longer carry a typed
effect payload referencing its id (`card_actions_reference_cutoff`); a
revision that still references the cut-off keeps it open.
A thread reply inserts the message, `card_replied` event, pending Wake for an
agent author, and receipt. Wakes are stored in `wakes` with recipient
(`mind` or `drone`), kind, JSON payload, entity references, status (`pending`,
`delivered`, or `acknowledged`), optional `batch_id`, and timestamps; Card
Wakes are inserted as `pending`, and `wakes_for_card` reads them in
deterministic creation and id order. The store provides no Wake delivery or
acknowledgement mutation.

## Artifacts

Artifact metadata lives in `artifacts`: `id`, unique 64-character lowercase
hex `sha256`, `byte_size`, `media_type`, `original_filename`, and `created_at`.
`artifact_links(artifact_id, owner_type, owner_id, role)` links metadata to its
owner with a composite primary key and `RESTRICT` foreign key to `artifacts`.
Core validation in `crates/tessik-core/src/artifact.rs` checks non-empty ids,
owner fields, and role, a 64-character lowercase hex digest, non-negative byte
size and timestamp, and non-empty media type and filename. The store exposes
metadata insert, read by id or digest, link insert, ordered link reads,
unlinked-artifact queries, and link-checked metadata deletion.

Blobs live outside SQLite in `crates/tessik-hub/src/artifacts.rs` under
`<TESSIK_HOME>/artifacts/<sha256[0..2]>/<sha256>`, content-addressed and
immutable. `ArtifactStore::put` computes the digest, validates metadata, reuses
existing metadata when the digest already exists, installs the blob through a
same-directory temporary file with fsync and atomic rename, and then inserts
metadata through the writer thread; it cleans up a newly installed blob if
metadata insertion fails. Reads verify the blob size and digest against
metadata before returning bytes. Range reads verify the whole blob before
returning the requested inclusive byte range. Bytes never enter SQLite, event
payloads, or Card JSON. The Hub serves artifacts through the authenticated
`GET /api/artifacts/{artifactId}` route with content type, sanitized
attachment filename, ETag set to the SHA-256, `Accept-Ranges: bytes`, `nosniff`,
`no-store`, and single-range `206` or `416` handling.

The store provides unlinked-artifact queries and link-checked metadata
deletion for artifact garbage collection; the grace period, startup and
periodic passes, and tree cleanup rules are owned by
[Hub process](hub-process.md#artifact-storage-and-garbage-collection).

## Session ledger

The `sessions` table stores one row per Session generation: `id`, `kind`
(`mind` or `drone`), nullable `drone_id`, `session_dir`, `native_session_file`,
`stamp`, `prompt_hash`, `tools_hash`, `cwd`, `status` (`open` or `closed`),
`created_at`, `updated_at`, and `closed_at`. SQL checks require single-path-
component session directories, 64-character lowercase hex stamps and hashes,
non-empty references, and consistent closed timestamps. A partial unique index
allows one open Session per `session_dir`.

Core types and validation live in `crates/tessik-core/src/session.rs` behind
the `SessionLedger` trait, which `Store` implements. Validated records include
kind/id consistency, Drone id rules, safe session directory names, bounded
hashes, timestamps, and status consistency. `Store::get_session` reads any
generation; `get_open_session_by_dir` returns only the open generation for a
directory; `open_session` validates and inserts a new open row through the
writer thread.

`renew_session` executes one writer transaction that loads the previous row,
requires it to be open, requires the same session directory, checks timestamp
order and id novelty, closes the previous row with `closed_at`, inserts the
new open row, and appends a durable `session_renewed` event carrying the
previous and new session ids, the renewal reason, and an optional typed resume
failure. The renewal reason set includes `context_overflow` for a Citizen
`start_new_session` Card effect. Renewing a Session also dismisses any open
turn cut-off for the previous Session with `turn_cutoff_dismissed` in the
same transaction, after the `session_renewed` event.
Session rows close only through renewal (`renew_session`, including the
`start_new_session` Card effect); no standalone Session close API exists.
Session rows store compact metadata and hashes only; system prompts,
transcripts, token deltas, and native OMP files stay outside `hub.db`.

## Turn cut-offs

The `turn_cutoffs` table stores one durable row per provider cut-off: `id`
(UUIDv7), `session_id`, nullable `project_id`/`task_id`/`drone_id`, nullable
store-only `role` and `provider` context columns added by migration
`0009_turn_cutoff_context.sql` (CHECK-constrained: `role` spans the model-role
labels and `provider` admits only the chat providers `deepseek` and `zai`;
rows opened before that migration keep NULL), `kind`
(`auth_missing`, `auth_rejected`, `rate_limited`, `context_overflow`,
`network_transient`, or `unknown`), raw `stop_reason`, nullable
`error_status` (u16 range), nullable `error_id` (U53 range), nullable
`retryable` (stored as 0/1), nullable `failed_message_id`, nullable `card_id`,
`status` (`open`, `resolved`, or `dismissed`), `created_at`, and nullable
`resolved_at`. The id columns are plain text references matching `events` and
`cards`, not foreign keys. `role` and `provider` record which model role and
provider the cut-off was opened for; key-verification recovery matches an open
`auth_missing` or `auth_rejected` cut-off to the verified or rejected provider
by requiring the stored `provider` to equal it and resolving the stored
`role` through the current `model_roles` settings, so cut-offs without context
or whose role now resolves to another provider are skipped. They never change
the wire `TurnCutoff` contract and never appear in events.
`failed_message_id` points at the user message in the normalized transcript
and never duplicates its body; the store has no transcript table or
transcript mutation path.

A partial unique index allows at most one `open` row per Session. `status`
and `resolved_at` are consistent by SQL check: open rows have no
`resolved_at`; resolved and dismissed rows have `resolved_at >= created_at`.
Pause is derived from the presence of an open row, never from a Session status
change: every Session continues to store only `open` or `closed`, and other
Sessions are unaffected by one Session's cut-off. `Store::open_turn_cutoff`
generates the UUIDv7 id and atomically inserts the row plus the
Activity-visible `turn_cutoff_opened` event; a duplicate open attempt for the
same Session returns `Conflict` and writes or emits nothing. Its
`OpenTurnCutoffInput` carries nullable store-only `role`/`provider` values
recorded on the row; they never appear on the wire or in events.
`Store::list_open_turn_cutoffs` reads every open row through the pool for
key-verification matching.

`Store::resolve_turn_cutoff` and `Store::dismiss_turn_cutoff` atomically
transition only an open row, set `resolved_at`, and append the matching
Activity-visible event; repeated or invalid transitions are refused without
an event. `Store::get_turn_cutoff`, `get_open_turn_cutoff`, and
`session_is_paused` read through the pool, and malformed stored values map to
`Corrupt`. The failed turn and its transcript remain untouched for a later
single retry or dismissal.

Open cut-offs are transitioned atomically with every owning command or
lifecycle write. `retry_turn` and `use_other_provider` Card answers resolve
the linked cut-off with `turn_cutoff_resolved`; a null-cutoff
`use_other_provider` links no cut-off and transitions none;
`open_provider_settings` leaves it open. Dismissal with
`turn_cutoff_dismissed` commits in the same transaction
when the linked Card is withdrawn, when a revision supersedes the Card so no
action still references the cut-off, when the owning Session is renewed
(closing the previous Session row without retry), and as part of a
`start_new_session` Card answer.

A rejected provider key verification updates each matching open auth cut-off
inside the provider key command's writer transaction, applying each planned
rejection inside that one commit; there is no standalone store entry point for
a rejection: it flips `kind` to `auth_rejected`, revises
the linked Card with the ADR 0005 `auth_rejected` wording and appends the
durable `card_revised` event when the Card is still open, or emits a new host
Card and appends `card_created` when the prior Card was answered, relinking
`turn_cutoffs.card_id`. Only `card_revised` and `card_created` recovery events
are emitted for a rejection, after `provider_status_changed`. A `verified`
result instead resolves each matching open `auth_missing` or `auth_rejected`
cut-off with `turn_cutoff_resolved` in the same command transaction so the
paused turn retries once; the post-commit `retry_last_turn` call is an
external effect invoked once per resolved Session after a fresh verified
commit, and its error is logged sanitized without rolling back the committed
provider status. `unverified` writes nothing beyond the sanitized status
setting and event committed by the provider key command itself. Receipt
replay of a save or verify command returns the stored result and never repeats
the recovery, retry, or rejection update.

## Usage ledger

The `usage_events` table stores one idempotent row per new OMP assistant
message id per Session and one row per Sub-Mind call (ADR 0005): UUIDv7 `id`,
nullable `session_id`/`message_id` (both set for OMP rows and unique on
`(session_id, message_id)` through a partial unique index; both NULL for
reserved Sub-Mind rows), nullable `project_id`/`task_id`/`drone_id`, `role`
(`mind`, `drone`, `special_circumstances`, or `sub_mind`), nullable `purpose`
(Sub-Mind only, enforced together with `role` by a SQL check), `provider`,
`model_id`, integer token counts (`input_tokens`, `output_tokens`,
`cache_read_tokens`, `cache_write_tokens`, `total_tokens`), nullable integer
`reasoning_tokens`/`context_tokens`, nullable cost columns, and `created_at`
in UTC epoch milliseconds. A row-level check couples `role` to the reference
shape: chat roles (`mind`, `drone`, `special_circumstances`) require both
`session_id` and `message_id`, and reserved `sub_mind` rows require both
NULL. A provider check closes chat roles to the chat providers `deepseek`
and `zai` and accepts the reserved `sub_mind` shape with any non-empty
provider. The persisted schema text never names the non-chat Sub-Mind
provider: provider values are validated at the typed Rust boundary through
the contract `Provider` enum, so the hub key-absence sweep stays clean.

`Store::record_usage` validates the input through `tessik-core`, generates the
UUIDv7 row id, and commits the row plus its compact quiet `usage_recorded`
event in one writer transaction. The event projects the row's attribution and
measured facts, including `purpose` when the row carries one. A duplicate
message-end observation for an
existing `(session_id, message_id)` returns the stored row and commits no new
event; repeated Sub-Mind calls each record one row because the partial index
never covers NULL pairs. Absent cost, reasoning, and context stay NULL and
measured zeros stay zero. `Store::usage_record_by_message` reads one row by its
`(session_id, message_id)` key through the read-only pool without writing or
emitting events; an unknown pair returns `None`, and malformed references are
refused with `InvalidInput` through the core domain rule before the read runs.
There is no pruning or quota polling, and V1 emits no Sub-Mind usage rows from
the runtime.

## Projects

The `projects` table stores one row per Project (ADR 0012): UUIDv7 `id`, an
immutable uppercase `key` (2-10 characters, first character a letter, unique
per store), display `name`, locked-or-`standard` `kind`, Project-scoped
`autonomy` (`ask`, `local_merge`, or `open_pr`), nullable `default_repo_id`
referencing a Repository owned by the same Project, timestamps, and the
optional Curved binding (`curved_base_url`, `curved_project_key`). SQL checks
close the key and Curved-project-key grammars, the non-empty name, the `kind`
and `autonomy` vocabularies, timestamp sanity, and the atomic binding pair
(normalized HTTPS origin form plus a valid Curved key, set together or
cleared together). The personal lock is enforced in schema: the `personal`
kind admits only the fixed PERSONAL key with `local_merge` autonomy and no
binding, and no standard Project may ever claim the reserved PERSONAL key. A
partial unique index on `kind` where `kind = 'personal'` allows exactly one
personal row; `default_repo_id` stays nullable for lazy assignment and is
cleared through `set_project_default_repo`. Tokens never live on this row
(ADR 0011); the Curved credential stays in the OS keychain. Event scope
references stay plain ids matching `events` and `cards`, and `events.repo_id`
has no foreign key.

`Store::ensure_personal_project` seeds that single personal Project exactly
once (ADR 0002 startup order): the first call commits the locked PERSONAL
row with `name: Personal`, `kind: personal`, `local_merge` autonomy, no
default repository, no binding, and its host `project_created` event in one
writer transaction; repeated calls and restarts return the stored row with no
duplicate row, receipt, or event. The seed records no command receipt; it is
not a View command.

The Project setup commands validate through `tessik-core` (Project and
Repository validators) and commit state, durable event, and receipt in one
writer transaction:

- `create_project` validates key grammar and the PERSONAL reservation, name
  non-emptiness, and the canonical autonomy wire vocabulary; an absent
  autonomy selects the `open_pr` default. A key that already exists in
  another row is a `Conflict` that
  writes nothing, and every refusal leaves no row, receipt, or event behind.
  The result carries the full created Project and commits the quiet
  `project_created` event.
- `update_project` mutates only `name` and `autonomy`; key and kind are
  immutable through the payload shape, and default-repository changes are
  owned by `set_project_default_repo`. An update carrying neither mutable
  field is refused with `InvalidInput`, an unknown id with `NotFound`. The
  event carries the post-change values.
- `set_project_curved_binding` normalizes the raw base URL to its HTTPS
  origin form (lowercased host, default port dropped) before storage and
  replaces any existing binding. Invalid URLs or keys refuse atomically with
  nothing written.
- `clear_project_curved_binding` nulls both binding columns. Clearing an
  unbound Project stays an idempotent success: the receipt is stored and the
  current row returned, but no event or row change occurs (matching the
  cleared-role-override convention).
- `set_project_default_repo` sets or clears the Project's default Repository
  reference. A supplied Repository must belong to the target Project;
  otherwise the store refuses with typed
  `StoreError::RepositoryValidation(RepositoryValidationError::DefaultRepoNotInProject)`
  (the Hub exposes `invalid_command` with field `defaultRepoId`), including an
  unknown Repository id. An absent `repo_id` clears the default; clearing an
  already-unset default is an idempotent success that stores the receipt with
  no row change or event. Otherwise the command commits the row update, the
  quiet `project_default_repo_changed` event (Project key plus the new
  `defaultRepoId`, omitted when cleared), and the receipt together.

The update, both binding mutations, and default-repository changes refuse a
command timestamp older than the row's creation or current `updated_at` with
`InvalidInput`: `updated_at` never moves backwards.

Mutations targeting the locked personal Project refuse with the typed
`StoreError::PersonalProjectLocked` carrying the refused-setting token
(`autonomy`, `curvedBinding`, `repository`, or `defaultRepoId`) and write no
receipt, state, or event; the display name remains editable under the same
non-empty rule. Reads: `list_projects` returns every Project ordered by
creation time then id; `project_by_id` resolves one row through the read-only
pool (`None` when absent, `InvalidInput` for an empty id). Malformed stored
rows map to `Corrupt`.

## Repositories

The `repositories` table stores one row per Repository (ADR 0012): UUIDv7
`id`, immutable `project_id` (a Repository belongs to exactly one Project and
never moves), `name` unique per Project, `kind` (`local` or `github`; GitHub
kind is not enabled yet), nullable `github_slug` and `github_remote_url`
omitted on the wire when absent, nullable `local_path` set only for `local`
kind repositories, `integration_branch` (default `working`), nullable
`release_branch` (serialized as explicit `null` when unset; an update clears
it by omitting `releaseBranch` or sending explicit `null`), and timestamps.
Policy lists are normalized into child tables keyed to their Repository:
`repository_checks` (`name`, `command`
pairs, unique check names),
`repository_required_checks` (unique names), and `repository_risky_paths`
(repository-relative posix globs). `kind`, Project ownership, GitHub source
identity, and `local_path` are immutable after creation; changing a source
means remove and re-add.

Validation is split between `crates/tessik-core/src/repository.rs` and the
store/Hub boundaries:

- Pure core validation enforces a non-empty name; supported kind; absolute
  local path syntax for `local` kind and refusal of GitHub source fields on
  `local` kind; branch-name grammar, differing integration and release
  branches, and a default `working` integration branch; non-empty unique local
  check names and commands (at most 32); unique `githubRequiredChecks` names
  (at most 32); valid relative `riskyPaths` globs (at most 64); and the
  personal-Project lock. Hub filesystem checks verify that the local path is
  an existing git worktree root, and the Hub verifies branch existence against
  the local git repository, returning the typed missing-branch refusal
  `{repoId, branch}` when a required branch is absent. Validation refusals
  carry safe structured details (`field` tokens, or `repoId` plus `branch` for
  a missing branch) and never echo input values or filesystem paths.
- The store checks name uniqueness per Project, refuses a default Repository
  outside the target Project (including an unknown Repository id) with
  `RepositoryValidationError::DefaultRepoNotInProject` and details
  `{field: defaultRepoId}`, and refuses removing a Repository that is its
  Project's default with `RepositoryValidationError::RepositoryIsDefault` and
  details `{repoId, field: defaultRepoId}`.
- Mutations on the locked personal Project are refused with
  `PersonalProjectLocked` carrying the `repository` token for explicit
  repository add/update/remove and `defaultRepoId` for default-repository
  selection. Every refusal writes no row, receipt, or event.

The repository lifecycle commands commit state, durable event, and receipt in
one writer transaction:

- `create_repository` validates and inserts the row plus its normalized
  policy child rows, and commits the quiet `repository_created` event
  (`projectId` and `repoId` refs; payload name, kind, integration branch, and
  optional release branch).
- `update_repository` performs a full replacement of the mutable fields:
  `name`, `integrationBranch`, `checks`, `githubRequiredChecks`, and
  `riskyPaths` are required, while `releaseBranch` is optional and either an
  omitted key or explicit `null` clears it; it commits the quiet
  `repository_updated` event with the post-change facts.
- `remove_repository` deletes the row and policy children and commits the
  quiet `repository_removed` event carrying only the removed name; removing
  the Project default Repository is refused as a conflict. After commit the
  Hub deletes the Hub-managed `<TESSIK_HOME>/repos/<repoId>` directory if
  present without following symlinks and never touches the stored
  `local_path` or any other user directory.
- `set_project_default_repo` links or clears the Project's default pointer
  and commits `project_default_repo_changed` as described under
  [Projects](#projects).

Reads: `list_repositories` returns every Repository ordered by creation time
then id; `repository_by_id` resolves one row through the read-only pool,
returning `StoreError::NotFound` when absent (the Hub maps this to `404`
`not_found`) and `InvalidInput` for an empty id. Malformed stored rows map to
`Corrupt`. The Hub prepares `<TESSIK_HOME>/repos/` and
`<TESSIK_HOME>/workspaces/` as owner-owned `0700` roots at startup; a symlink
or non-directory at either root is refused before any mode change. Contents
under those roots are git-managed and are never recursively chmodded or
symlink-scanned.

## Retention and cleanup

The store has no automatic pruning of `events`, Cards, revisions, messages,
resolutions, Sessions, Projects, Repositories, or linked artifacts; these
remain until an explicit purge or Repository removal command. Repository
removal deletes only the Hub-managed `<TESSIK_HOME>/repos/<repoId>` directory
and never the stored local source path. The only automatic cleanup is the
artifact garbage collection and orphan temp-file removal described in
[Hub process](hub-process.md#artifact-storage-and-garbage-collection), plus
the clean-shutdown marker lifecycle. Hub logs rotate outside the database. No
erase-all operation is implemented in the store or Hub API.
Egress policy is closed and owned by `tessik-core` per ADR 0011; the store
performs local SQLite and filesystem work only.
