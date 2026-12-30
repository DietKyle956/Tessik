# Hub API

The Hub exposes one loopback HTTP and WebSocket API bound to
`127.0.0.1:<port>`. Wire types, error codes, frame envelopes, and numeric
limits come from the single `tessik-contract` schema source; no second wire
schema exists in the Desktop UI, Neural Lace, CLI, or relay. The transport
model and compatibility rules are fixed by
[ADR 0003](../adr/0003-hub-view-contract.md), refined for the Desktop-first V1
surface by
[ADR 0009](../adr/0009-desktop-app-and-shared-design-system.md). Process
startup and home handling live in [Hub process](hub-process.md).

## API-only surface

The Hub is API-only. It serves `/api` routes and `/ws`, plus the
unauthenticated `/api/meta` probe. It serves no static UI assets, mounts no
web asset directory, sets no browser cookies, has no browser session or CSRF
endpoint, sends no CORS headers, and exposes no phone pairing, TLS listener,
challenge, or phone session route. Authentication is the single bootstrap
bearer token read from `hub.json`. Any unknown path, including browser auth
paths, returns the uniform `not_found` error after authentication.

## Listener and request pipeline

The server binds `127.0.0.1:<port>` only. The actual bound port is used to
validate every HTTP request and WebSocket upgrade against the exact
`Host: 127.0.0.1:<port>` value. Middleware checks run in this order on HTTP
requests: request correlation, exact `Host`, exact `Origin` allowlist,
protocol version header, bearer authentication, request body cap, and JSON
content type. The `/ws` upgrade path skips the HTTP guard middleware and
performs the host, origin, and bearer checks inside the upgraded connection.

- **Host:** exactly one `Host` header equal to `127.0.0.1:<actual_port>` is
  required. A missing, wrong, or duplicate value returns `403` with code
  `forbidden` and message `invalid host`, including on unknown paths and
  methods.
- **Origin:** no `Origin` header is accepted, or exactly one `Origin` matching
  the exact allowlist fixed by
  [ADR 0009](../adr/0009-desktop-app-and-shared-design-system.md) and
  [ADR 0011](../adr/0011-security-secrets-and-local-only-posture.md). Any
  other origin or multiple headers return `403` with code `forbidden` and
  message `invalid origin`. There is no CORS layer or wildcard origin.
- **Protocol version:** an absent `X-Tessik-Protocol-Version` header is
  accepted. A present header must be a single strict `major.minor.patch`
  string with the same major as `PROTOCOL_VERSION`; additive same-major values
  such as `1.9.9` are accepted alongside `1.0.0`. A differing major,
  malformed value, or duplicate header returns `426` with code
  `protocol_incompatible` and the message `protocol version incompatible;
  Hub protocol version is <PROTOCOL_VERSION>`. The check runs after `Host`
  and `Origin` and before authentication.
- **Authentication:** `GET /api/meta` is unauthenticated. Every other HTTP
  route requires exactly one `Authorization: Bearer <token>` header compared
  in constant time against the Hub bootstrap token. Missing, malformed,
  wrong, or duplicate bearer headers return `401` with code `unauthorized` and
  message `unauthorized`. Query-string tokens are never accepted. The token
  rotates on every Hub start.
- **Body cap:** HTTP request bodies are capped at 1 MiB
  (`MAX_HTTP_BODY_BYTES`, `1_048_576` bytes). Larger bodies return `400` with
  code `invalid_command` and message `request body too large`.
- **Mutation content type:** `POST`, `PUT`, `PATCH`, and `DELETE` require
  exactly one `Content-Type` whose media type is `application/json`
  (case-insensitive, optional parameters) on every path except `/api/meta`.
  Missing, multiple, or other media types return `400` with code
  `invalid_command` and message `content-type must be application/json`.

Unknown paths return `404` with code `not_found` and message `not found`
after authentication. Known paths with the wrong method return `400` with
code `invalid_command` and message `method not allowed`. Every HTTP request
gets a request correlation id that appears in the error envelope and the
`http_request` log line.

## Routes

The implemented routes are:

| Method | Path | Authentication | Behavior |
| --- | --- | --- | --- |
| `GET` | `/api/meta` | None | Returns `MetaResponse {protocolVersion, hubName}`. `hubName` is the stored `hub_name` setting when present, otherwise the configured boot name. Carries no Record data or secrets. |
| `GET` | `/api/snapshot` | Bearer | Returns one contract `Snapshot` from a single consistent read transaction. |
| `GET` | `/api/events` | Bearer | Returns durable Events filtered and paged by query parameters. |
| `GET` | `/api/projects` | Bearer | Returns every visible Project as `ProjectsResponse`, ordered by the store. |
| `GET` | `/api/projects/{projectId}` | Bearer | Returns one `Project`; unknown ids are `not_found`. |
| `GET` | `/api/repositories` | Bearer | Returns every visible Repository as `RepositoriesResponse {repositories}`, ordered by the store. |
| `GET` | `/api/repositories/{repoId}` | Bearer | Returns one flat `RepositoryDetail` (including `localPath` only for local-kind Repositories); unknown ids are `not_found`. |
| `GET` | `/api/cards/{cardId}` | Bearer | Returns the Card detail with current state, actions, evidence, and revision reference; unknown ids are `not_found`. |
| `GET` | `/api/cards/{cardId}/revisions/{revisionId}` | Bearer | Returns one immutable Card revision body; unknown pairs are `not_found`. |
| `GET` | `/api/cards/{cardId}/messages` | Bearer | Returns one ordered page of immutable Card thread messages. |
| `GET` | `/api/artifacts/{artifactId}` | Bearer | Returns artifact bytes with optional single byte-range support. |
| `POST` | `/api/commands` | Bearer | Executes one typed command and returns its receipt-backed result. |
| `GET` | `/ws` | Bearer on upgrade | Upgrades to the authenticated event WebSocket. |

There are no other routes. In particular, there is no static file route, no
`/api/auth/*` route, no session transcript route, and no artifact upload
route.

### Snapshot

`GET /api/snapshot` returns `Snapshot`: `protocolVersion`, the stable random
`recordId` of the Record, the current `seq` at the read point, the effective
`hubName`, the stored `settings`, the current Cards as `CardSnapshot` values
with their revision references and evidence snapshots, the current Sessions as
`SessionSnapshot` values, and the current Projects as `ProjectSnapshot` values
carrying only non-secret facts, each including its `repositories` as
`RepositorySummary` values (filesystem `localPath` omitted; absent GitHub
source fields omitted). Tasks, Drones, Devices, and Standing Directions
remain empty collections in the current snapshot shape. Every fresh or
restarted Hub seeds exactly one locked Personal Project before serving, so a
boot snapshot already carries that single Project entry alongside its
`project_created` seed Event at `seq` 1; restarts neither duplicate the row
nor re-emit the event.
Each `SessionSnapshot` is `{id, kind, paused, openCutoff}` projected from the
store's Session rows left-joined with each Session's open `turn_cutoffs` row:
`paused` is true exactly when `openCutoff` is non-null, and `openCutoff` is
the typed `TurnCutoff` row or `null`. Pause is derived state and never changes
a Session's stored `open | closed` status; one paused Session does not affect
other Sessions. No Session rows yields an empty `sessions` list. The snapshot
excludes Card bodies, Card threads, Event history, Artifacts, and session
transcripts, which are separate resources. Store failures and malformed stored
settings return `500` with code `internal` and message `internal error`.

The contract `Settings` shape is `{hubName?, modelRoles, modelRoleOverrides,
providerStatus}`:

- `hubName`: the stored Hub name when present, omitted when unset.
- `modelRoles`: the resolved active chat role assignments for `mind`, `drone`,
  and `specialCircumstances` (the `special_circumstances` role). Each is
  `{provider, modelId, thinkingLevel?}`.
- `modelRoleOverrides`: sparse global overrides for the same three chat roles;
  unset roles are omitted. Overrides are global across Projects and Tasks, with
  no per-Project or per-Task overrides in V1.
- `providerStatus`: sanitized entries for `deepseek` then `zai` only, each
  `{provider, configured, verification}`. `configured` is derived from keychain
  presence; `verification` is `verified`, `rejected`, or `unverified` (the
  last stored verification result, `unverified` when none exists). When the
  keychain seam is unavailable the Hub keeps serving and projects both entries
  as `configured: false` and `verification: unverified`. The snapshot carries
  no `checkedAt` (it is internal host state), no `local_jev`, and no `sub_mind`
  entry.

`tessik-core` owns the pure default, resolution, and validation logic. The store
keeps only sparse `model_roles` overrides; the snapshot projection resolves
unset roles to the core defaults, so a fresh snapshot carries the default
assignments and empty overrides even before any setting is written.
Role validation refuses unknown providers, unknown thinking levels, empty or
invalid model ids, and cross-kind assignments: `mind`, `drone`, and
`specialCircumstances` require `deepseek` or `zai`, while `sub_mind` accepts
only the reserved `local_jev` provider and has no `thinkingLevel`.

### Events

`GET /api/events` accepts only these camelCase query parameters:

- `afterSeq` and `beforeSeq`: optional sequence bounds that must fit the
  contract `Sequence` (`U53`); at most one of each.
- `limit`: optional page size from `1` to `500`; default `100`.
- `projectId`, `taskId`, `droneId`, `cardId`, `sessionId`, `repoId`: optional
  entity filters, at most one of each.

Unknown, duplicate, or malformed parameters return `400` with code
`invalid_command` and message `invalid query`, except an invalid limit which
returns the message `invalid limit`. Events are returned ascending by `seq`
in `EventsResponse {events}`. Each Event carries its `seq`, snake_case `type`,
`actor`, RFC3339 UTC `createdAt` with millisecond precision, entity `refs`,
and compact typed `payload`. `refs.repoId` is emitted when set and omitted on
legacy events that carry no Repository reference. Store failures return the
uniform `500` `internal` error.

### Turn cut-offs

The Hub library module `crates/tessik-hub/src/cutoffs.rs` exposes
`TurnCutoffService`, the public seam the future Session runtime uses to record
durable turn cut-offs. `TurnCutoffService::new(store, publisher, keychain)`
takes a real `Store`, the Hub `EventPublisher`, and an optional injected
keychain seam used only for pre-request key checks. The
`with_command_lock(Arc<tokio::sync::Mutex<()>>)` builder shares the Hub command
commit and publish lock so cut-off events remain gap-free and ordered with
other committed command events. The loopback API adds no command routes for
cut-offs in this spec.

- `record_failed_turn(FailedTurnCutoffInput)` classifies one failed turn with
  the pure `tessik-core` classifier using only the raw typed fields
  (`stopReason`, `errorStatus`, `errorId`, `retryable`), the typed `role`
  (`ModelRole`), host `ProviderKeyState`, and the adapter-attributed
  `failedMessageId` (the last persisted user message id). Provider
  `errorMessage` prose is not accepted by this type and never participates in
  classification. `aborted` and `length` stop reasons return `Ok(None)` and
  write or publish nothing. A failed `sub_mind` call (`role:
  ModelRole::SubMind`) likewise returns `Ok(None)` with no cut-off, event,
  Session pause, retry schedule, or control call. For a chat role, a classified
  cut-off commits the durable `turn_cutoffs` row and its Activity-visible
  `turn_cutoff_opened` event atomically through the store, then publishes the
  committed wire event only after commit. A duplicate open on the same Session
  returns `TurnCutoffError::Conflict` and publishes nothing, except when the
  open cut-off has an active automatic retry or compact recovery: a new failed
  turn for that Session is then treated as the retry failing. The existing
  cut-off row stays open with no duplicate event, typed classification selects
  the final kind and recovery path, any pending scheduled task is cancelled,
  and no further retry or compact is scheduled; the call returns the existing
  open cut-off.
  For each of the six cut-off kinds the service emits one host-authored
  recovery Card through the Card subsystem with the exact
  [ADR 0005](../adr/0005-model-roles-providers-and-failure-handling.md) title,
  body, action labels, and defaults. The Card is stamped author `host`, is
  scoped to the cut-off's Session plus any available Project, Task, and Drone
  references, and its id is recorded in `turn_cutoffs.card_id`. Recovery prose
  uses the display names `DeepSeek` and `z.AI`, while effect payloads carry
  contract wire values (`deepseek`, `zai`; `mind`, `drone`,
  `special_circumstances`). `rate_limited` offers the secondary
  `Use {otherProvider}` action only when the other chat provider's key is
  configured; the primary `Try again` action remains. `network_transient` and
  `context_overflow` Cards appear only after the single automatic retry or
  compact+retry residual failure stops the cut-off; no Card is emitted while
  automatic recovery is in progress or when it succeeds.
- `record_retry_succeeded(sessionId)` is called by the Session runtime when a
  retrying or healing turn completes cleanly. When the Session has an open
  cut-off in scheduled automatic retry, overflow recovery, or retry-command-
  in-flight state, it resolves that cut-off using the injected clock's current
  `nowMs`, commits and publishes the `turn_cutoff_resolved` event, and clears
  the in-memory retry state. When the Session has no such retrying cut-off it
  is a no-op returning `Ok(None)` with no write or publish.
- `check_pre_request(PreRequestCutoffInput)` probes the selected chat
  provider's keychain presence and stored sanitized `provider_status`
  verification through the shared provider status projection before any
  provider request. A missing key or unavailable keychain opens an
  `auth_missing` cut-off; a stored verification rejection opens an
  `auth_rejected` cut-off; a usable key returns `Ok(None)` with no write. The
  pre-request cut-off never reached a provider adapter, so it carries no
  adapter failure fields; because the contract and schema require a non-null
  `stopReason`, it records the intentional empty-string sentinel
  `PRE_REQUEST_STOP_REASON`. `provider_key_state(provider)` exposes the same
  sanitized key state for callers that need it, and `local_jev` is refused as
  `TurnCutoffError::UnsupportedProvider`.
- `resolve_cutoff(cutoffId, resolvedAtMs)` and
  `dismiss_cutoff(cutoffId, resolvedAtMs)` atomically transition only an open
  cut-off through the store, publish the committed `turn_cutoff_resolved` or
  `turn_cutoff_dismissed` Activity-visible event after commit, and clear the
  Session pause. Repeated transitions return `TurnCutoffError::Conflict` with
  no write or publish.

`with_retry_clock(Arc<dyn TurnRetryClock>)` and
`with_retry_control(Arc<dyn TurnRetryControl>)` inject the automatic retry
time and post-commit RPC command seams; the defaults use the system clock and
an unavailable control, and Hub tests use a scripted retry control and the
scripted RPC stand-in seam. No retry schedule is persisted. `TurnRetryControl`
methods are command-triggering operations: `retry_last_turn(sessionId)` and
`compact(sessionId)` return only a typed command acknowledgment or
`TurnRetryControlError` (`Unavailable` or `CommandFailed`), never a turn
outcome. Turn outcomes arrive later through `record_retry_succeeded` or a
subsequent `record_failed_turn`. After a classified failure, `tessik-core`'s
`plan_retry` runs with the typed `role` and the injected clock's `now_ms`; a
`SubMindNoRetry` plan returns without any write, while chat roles commit and
publish `turn_cutoff_opened` and then execute the planned action:

- The first `network_transient` failure for a Session opens the cut-off,
  schedules one in-memory retry at `now_ms + 2000`, and calls
  `retry_last_turn(sessionId)` only after the delay, marking the retry command
  in flight once acknowledged. The acknowledgment does not resolve the
  cut-off. A clean retry outcome arrives via `record_retry_succeeded`,
  resolving with the injected clock time and publishing
  `turn_cutoff_resolved`; a failed retry arrives as a subsequent
  `record_failed_turn`, which keeps the cut-off open, records the final kind's
  recovery path, cancels any pending scheduled task, and stops without a
  second retry. A control command error stops gracefully with the cut-off open
  and the recovery path from the initial kind. Dropping the service aborts
  scheduled retry tasks, and a fresh service does not auto-retry an
  already-open cut-off.
- Residual `context_overflow` runs one post-commit `compact(sessionId)` then
  one `retry_last_turn(sessionId)` with no Card while recovery is in progress.
  The command acknowledgments do not resolve the cut-off. Success arrives via
  `record_retry_succeeded`; failure arrives via a subsequent
  `record_failed_turn` (or a compact/retry command error), which stops with the
  cut-off open, no further compact or retry, and the recovery path from the
  final kind (`context_overflow` yields `StartNewSession`); a residual
  `context_overflow` failure emits the `context_overflow` recovery Card.
- `auth_missing`, `auth_rejected`, `rate_limited`, and `unknown` failures
  perform zero automatic retries and emit their recovery Card when the cut-off
  opens.
- Answering a recovery action executes its typed effect through the atomic
  Card answer transaction (see [Commands and receipts](#commands-and-receipts)).
  `retry_turn` and `use_other_provider` resolve the linked open cut-off with
  `turn_cutoff_resolved`; a null-cutoff `use_other_provider` links no
  cut-off and resolves none. `use_other_provider` also requires the other
  provider key to be configured, re-pins the target role to that provider's
  default model and thinking level, and emits `model_role_changed`.
  `start_new_session` closes the old Session, opens the reserved generation
  with `session_renewed` reason `context_overflow`, and dismisses the linked
  cut-off. `open_provider_settings` leaves the cut-off open. Card withdrawal
  or superseding revision whose actions no longer reference the cut-off,
  Session renewal (`renew_session`) closing the previous Session row without
  retry, and `start_new_session` commit `turn_cutoff_dismissed` atomically.
- Provider key verification drives auth cut-off recovery. Both
  `SaveProviderKey` and `VerifyProviderKey` write sanitized provider status;
  for a fresh `verified` or `rejected` result the same writer-thread
  transaction also commits matching open `auth_missing` or `auth_rejected`
  cut-off recovery and the command receipt (see
  [Commands and receipts](#commands-and-receipts)). Matching uses the
  cut-off's store-only role/provider context and resolves the stored role
  through current `model_roles`: a `verified` result resolves each matching
  cut-off with `turn_cutoff_resolved`, and a `rejected` result performs no
  retry and updates each matching cut-off to kind `auth_rejected` with the
  matching Card wording, revising an open Card with `card_revised` or
  emitting a replacement host Card with `card_created` and relinking
  `turn_cutoffs.card_id`. Event order is `provider_status_changed` first,
  then recovery events; an invalid recovery rolls back the whole command with
  no provider status, receipt, or events written. A fresh `verified` commit
  invokes `TurnRetryControl::retry_last_turn(sessionId)` once per resolved
  Session after commit. Receipt replay returns the stored result without
  reapplying recovery or retrying even if a matching open cut-off exists
  later, and a concurrent duplicate command loser does not recover. An
  `unverified` result records the sanitized status only and never recovers.
  Verification and key removal never modify `model_roles` or switch
  provider.
- `recovery_for(cutoffId)` exposes the in-memory final typed kind and selected
  `tessik-core` recovery path for a cut-off that stopped after automatic
  recovery work; it is ephemeral, lost on restart, and not persisted.

The failed turn, its transcript, and any stored key value are untouched by
cut-off handling. Snapshots expose the derived pause and open cut-off details
per Session as described in the Snapshot section so Mind and Drone consumers
can observe pause state without adding a Session status or Drone/Task schema.

### Cards

`GET /api/cards/{cardId}` returns the full contract `Card` with metadata,
current status, read, answered, and withdrawn timestamps, actions, and
evidence. `GET /api/cards/{cardId}/revisions/{revisionId}` returns the
immutable `CardRevision` body and digest. `GET /api/cards/{cardId}/messages`
accepts only `after`, `before`, and `limit`; `after` and `before` are non-empty
message-id cursors and `limit` ranges from `1` to `200` with default `50`.
It returns `CardMessagesResponse {messages, hasMore}` ordered by creation time
and id; an unknown Card returns `not_found`. Malformed queries return `400`
`invalid_command`. Card bodies and thread messages are served only from these
immutable resources and never embedded in Events or WebSocket frames.

### Commands and receipts

`POST /api/commands` accepts `CommandRequest {commandId, command}` and returns
`CommandResponse {commandId, result}` with status `200`. Malformed JSON or an
unknown command fails with `400`, code `invalid_command`, and message
`invalid command request`. `commandId` is validated by `tessik-core`, and the
action against the current Card revision is validated before any write.

The implemented commands are:

- `set_hub_name` with `{hubName}` updates the stored Hub name.
- `set_role_override` with `{role, provider, modelId?, thinkingLevel?}` sets
  one sparse chat-role override and returns `role_override_set {role,
  assignment}`.
- `clear_role_override` with `{role}` clears one sparse chat-role override
  (clearing an unset role succeeds as a no-op) and returns
  `role_override_cleared {role}`.
- `save_provider_key` with `{provider, key}` stores a chat provider key in the
  OS keychain, verifies it directly from the Hub, and returns
  `provider_key_saved {provider, configured, verification}`.
- `remove_provider_key` with `{provider}` deletes a stored chat provider key
  and returns `provider_key_removed {provider, configured: false,
  verification: "unverified"}`.
- `verify_provider_key` with `{provider}` re-verifies the stored chat provider
  key and returns `provider_key_verified {provider, configured, verification}`.
- `answer_card` with `{cardId, actionId, answers?}` resolves a decision Card
  and atomically commits any typed host effect, its state transition, events,
  Wake, and receipt; `answers` is optional and omitted when the action carries
  no named replies.
- `withdraw_card` with `{cardId}` withdraws a Card.
- `reply_to_card` with `{cardId, body}` appends an immutable reply.
- `mark_card_read` with `{cardId}` sets read state once.
- `create_project` with `{key, name, autonomy?}` creates one standard Project
  and returns `project_created {project}`; see [Projects](#projects) for the
  validation, refusal, and Personal-seed semantics.
- `update_project` with `{projectId, name?, autonomy?}` mutates the display
  name and autonomy and returns `project_updated {project}`.
- `set_project_curved_binding` with `{projectId, curvedBaseUrl,
  curvedProjectKey}` binds the Curved instance, normalizing the base URL to
  its HTTPS origin, and returns
  `project_curved_binding_changed {project}`.
- `clear_project_curved_binding` with `{projectId}` clears the binding;
  clearing an unbound Project is an idempotent success without an event.
- `create_repository` with `{projectId, name, kind, localPath?, githubSlug?,
  githubRemoteUrl?, integrationBranch?, releaseBranch?, checks?,
  githubRequiredChecks?, riskyPaths?}` creates one Repository and returns
  `repository_created {repository}`. Only `local` kind is enabled; an absent
  `integrationBranch` selects `working` and absent policy lists default
  empty. `githubSlug`, `githubRemoteUrl`, and absent `localPath` optionals
  follow the Repository field rules in [Repositories](#repositories).
- `update_repository` with `{repoId, name, integrationBranch, releaseBranch?,
  checks, githubRequiredChecks, riskyPaths}` fully replaces all mutable
  fields and returns `repository_updated {repository}`. `name`,
  `integrationBranch`, `checks`, `githubRequiredChecks`, and `riskyPaths` are
  required; `releaseBranch` is optional, and omitting it or sending explicit
  `null` both clear the release branch. Kind, Project ownership, and source
  fields are immutable and never accepted.
- `remove_repository` with `{repoId}` removes the Repository and returns
  `repository_removed {repository}`; removing the Project's default
  Repository returns `409` `conflict` with details `{repoId,
  field: defaultRepoId}`. After commit the Hub deletes the Hub-managed
  `<TESSIK_HOME>/repos/<repoId>` directory if present without following
  symlinks and never touches the stored local source path.
- `set_project_default_repo` with `{projectId, repoId?}` sets the Project's
  default Repository, or clears it when `repoId` is absent, and returns
  `project_default_repo_changed {project}`; clearing an already-unset default
  is an idempotent success with no event.

Role override commands validate before acquiring the command lock or writing
anything. Validation failures return `400` `invalid_command` with the
payload-free `tessik-core` message and leave settings, events, and receipts
unchanged:

- `role` must be `mind`, `drone`, or `special_circumstances`; unknown roles
  return `unknown model role` and `sub_mind` returns `sub_mind overrides are
  not supported in V1` for both set and clear.
- `provider` must be `deepseek` or `zai`; unknown providers return
  `unknown model provider`, and `local_jev` (or another non-chat provider)
  returns `chat model roles require provider deepseek or zai`.
- `modelId` is optional: omitting it re-pins the role to the provider's
  default chat model. A supplied id must be non-empty, at most 128 bytes, and
  contain no whitespace or control characters (`modelId must not be empty`,
  `modelId must be at most 128 bytes`, `modelId must be a string without
  whitespace or control characters`).
- `thinkingLevel` is optional: omitting it uses `high`; any value outside the
  closed `ThinkingLevel` set returns `invalid thinking level`.

A successful `set_role_override` stores the sparse `model_roles` setting
(`{roleAssignment}` keyed by snake_case role name, with camelCase
`{provider, modelId, thinkingLevel?}` assignment), the durable
`model_role_changed` event, and the command receipt in one writer
transaction. `clear_role_override` removes only that role key (storing `{}`
when no overrides remain) and emits the clear `model_role_changed` event in
the same atomic transaction when the role was set. Clearing an unset role is
a successful no-op: it stores the command receipt and returns
`role_override_cleared {role}`, but writes neither settings nor an event
(replays return the stored result). Set event payloads carry `role`,
`provider`, `modelId`, and `thinkingLevel`; clear event payloads carry only
`role`. Overrides succeed without a configured provider key and never alter
`providerStatus` or key verification state. The snapshot projection resolves
the sparse overrides over core defaults, so clearing a role restores that
role's default assignment.

After a role override or clear command commits new state (writes and publishes
its durable event), the Hub notifies the in-process `SessionRoleRegistry`
(`crates/tessik-hub/src/session_roles.rs`). Replayed command receipts and no-op
clears that neither store settings nor emit an event are effect-free and do
not notify Sessions. The registry is the required Hub seam for future
TES-28/TES-31 Session lifecycle registration; no production Session runtime
registers yet. `snapshot.sessions` is independent of this runtime registry and
is projected from durable Session rows and their open turn cut-offs. Each
registered chat Session is notified only for its own role. Idle Sessions apply
the resolved target immediately through `SessionRoleControl`, while non-idle
Sessions defer until the next idle boundary. Provider changes are planned as a
dispose/respawn, same-provider changes use the Session's live model/thinking
update path, and concurrent role changes - including a change back to the old
current target or one arriving while an idle check or in-flight apply is
racing - are preserved as the latest pending target rather than lost or
clearing newer pending state. A missing provider key returns
`AuthMissing { provider }` without changing the current target and retains the
pending target so a later idle boundary can retry after the key is added. The
command still succeeds and persists the override on `AuthMissing`, `Deferred`,
and `Failed`. Per-Session outcomes are surfaced as sanitized Hub log facts
(session key, role, outcome variant, and provider for a missing key); role
override commands emit no extra durable event. The Hub cut-off service above
owns durable failed-turn and pre-request cut-off classification.

Provider key commands validate before any keychain or network work and never
echo key material. `provider` must be `deepseek` or `zai`; `local_jev` or any
other provider returns `400` `invalid_command` with the static message
`provider key commands require provider deepseek or zai`. Saving validates the
key through `tessik-core` (non-empty, no control characters, at most 4,096
bytes), refusing invalid values with `400` `invalid_command` and a
payload-free static message. Before any keychain or network side effect the
Hub looks up the stored command receipt: a replay returns the stored result
without repeating side effects or emitting events, and a reused command id
with a different payload returns `409` `conflict`; the global command lock is
not held across keychain or network I/O, and the commit transaction rechecks
the receipt for race safety under the lock before publishing only the commit
winner's events.

Saving wraps the key in a secret and registers it with the Hub logger for
redaction, stores it in the keychain under the provider account, builds the
exact `tessik-core` verification request, and runs the injected verification
transport off the async workers. The real transport performs one HTTPS `GET`
with certificate validation on, redirects refused, no ambient proxy override, a
10-second request timeout, and response-body discard bounded to 16 KiB; the key
appears only in the provider auth header (`authorization: Bearer <key>` for
DeepSeek, `x-api-key: <key>` plus `anthropic-version: 2023-06-01` for z.AI).
Oversized bodies are truncated at the discard cap and body read or size issues
never change the observed status. Status mapping is 2xx `verified`, 401/403
`rejected` (the key is retained), and any other status or transport failure
`unverified`. Saving captures the completion timestamp after keychain and
verification work. Its single writer-thread command transaction commits the
sanitized `provider_status` setting (`{verification, checkedAt}`), matching
open auth cut-off recovery when the result is `verified` or `rejected`, the
durable `provider_status_changed` event (`{provider, configured,
verification}`), any recovery events, and the command receipt;
`checkedAt`, the event `createdAt`, and the receipt share that timestamp, and
`model_roles` is never modified.

`verify_provider_key` pre-checks the receipt, loads the key in the keychain,
and when it is missing (`NotFound`) makes no network call and commits only the
receipt, returning the same sanitized unconfigured status the snapshot
projection shows (a fresh provider projects `configured: false, verification:
"unverified"`, while a previously recorded verification result is retained)
without writing settings, events, or recovery. When present, the loaded key is
registered with the logger, verified through the same request and transport,
and its command transaction commits the sanitized `provider_status` setting,
matching open auth cut-off recovery for `verified` or `rejected`, the
`provider_status_changed` event, any recovery events, and the receipt with the
completion timestamp, exactly as saving does.

The verification result drives auth cut-off recovery atomically. Matching
requires an open `auth_missing` or `auth_rejected` cut-off whose store-only
role and provider context are present, whose stored provider equals the
command's provider, and whose stored role resolves to that provider through
the current `model_roles` assignments and defaults; cut-offs without context,
for another provider, or for a role now assigned to another provider are left
untouched. On a fresh `rejected` result the same transaction updates each
matching cut-off to kind `auth_rejected` with the matching Card wording,
revising the open recovery Card with `card_revised` or emitting a replacement
host Card with `card_created` and relinking `turn_cutoffs.card_id`, and writes
no retry. On a fresh `verified` result the same transaction resolves each
matching cut-off with `turn_cutoff_resolved`. Event order is
`provider_status_changed` first, then the recovery events. A planned recovery
item whose cut-off or linked Card changed after planning returns `409`
`conflict` with the static message `provider key recovery conflicts with
current cutoff or card state`; a reused command id carrying a different
payload instead returns `409` `conflict` with `commandId already used with a
different payload`. Both refusals roll back the whole command, writing no
provider status, receipt, or events. The recovery envelope is computed by the
Hub itself and never arrives from a client; an internally invalid envelope
instead surfaces as `500` `internal` with the static message `internal
error`, also writing nothing. An `unverified` result records the sanitized
status only and never recovers.

After a fresh `verified` commit has committed and published, the Hub invokes
`TurnRetryControl::retry_last_turn(sessionId)` once per Session whose matching
cut-off was resolved as a post-commit external effect; a retry command error
is logged sanitized and does not roll back the committed provider status. A
replayed save or verify command id returns its stored receipt without
reapplying recovery or retrying, even if a matching open cut-off exists later;
a concurrent duplicate command loser likewise commits nothing and does not
recover. Verification and key removal never modify `model_roles` or switch
provider. Key removal performs no recovery and affects future spawns,
respawns, and turns only: a running OMP child keeps its injected provider key
environment until disposal.
`remove_provider_key` pre-checks the receipt and deletes the keychain entry
before committing `{verification: "unverified"}` with no `checkedAt`, the
`provider_status_changed` event, and the receipt; a missing key (`NotFound`) is
an idempotent success, while delete failures leave the store unchanged.
Keychain unavailability returns `503` `keychain_unavailable` with static
message `keychain unavailable`; other keychain failures return `500`
`keychain_failure` with a static, payload-free message. Key values never
appear in results, events, settings, logs, or error messages.

The loopback API exposes no emit or revise commands; Card authoring is the
host-tool and store seam. `withdraw_card` from a View acts as the Host author
scope, so it withdraws only Host-authored Cards.

Command semantics follow
[ADR 0003](../adr/0003-hub-view-contract.md) and
[ADR 0006](../adr/0006-cards-evidence-and-rendering-contract.md):

- The command payload hash is the lowercase hex SHA-256 of the canonical JSON
  serialization of `command`.
- One writer transaction covers the state change, durable Event inserts, and
  the `command_receipts` row storing the command id, payload hash, and
  serialized result. Committed Events publish to in-process subscribers only
  after the transaction commits.
- Retrying a committed `commandId` with the same command returns the stored
  result without re-applying state or emitting events. Reusing a `commandId`
  with a different payload returns `409` `conflict`. Failed validation leaves
  no receipt and no state change.
- Conflicting Card state such as answering a closed Card, or a different
  command id against an already answered or withdrawn Card, returns
  `conflict`; answering a note Card, an unknown or stale action, a frame
  effect-bearing action, an empty or oversized reply, or an invalid name
  returns `invalid_command`; missing Card ids return `not_found`. A failed
  effect precondition does not refuse the answer: it commits the resolution
  with a stored `effect_failed` result atomically.
- A replayed `answer_card` command id returns its stored result with no
  events, writes, effect plan, or external host work; a reused command id
  with a different payload returns `409` `conflict`.
- Commands serialize commit and event publication through one process lock so
  concurrent commands broadcast in ascending sequence order for gap-free
  WebSocket handoff.

For an effect-bearing `answer_card`, the Hub dispatches on the typed
`CardEffect` kind and payload: `open_provider_settings` with `{provider}`,
`retry_turn` with `{cutoffId}`, `use_other_provider` with `{targetRole,
provider, cutoffId}` (nullable `cutoffId`, encoded as explicit `null`), or
`start_new_session` with `{cutoffId}`, never on the
action id. Effect-bearing actions are allowed only on host-authored Cards;
agent-authored Cards declaring an effect and unknown effect kinds are refused.
`Store::prepare_answer_card` checks receipt idempotency and validates the
current Card answer against the read pool outside the command lock. The Hub
then runs the `HostEffectHandler` pre-commit gate and preparation seam outside
the command lock; the handler performs no external side effects and supplies
`CardEffectHostFacts`: whether the other provider key is configured and its
typed default assignment for `use_other_provider`, deterministic reserved
fresh Session and new native-file facts for `start_new_session` (reserved
without spawning, launching, or handshaking an OMP child), or a sanitized host
failure. A handler failure becomes `host_failure` and is stored as
`effect_failed` atomically with the Card answer. `Store::answer_card` runs one
writer transaction under the command lock that re-validates Card open status,
current revision, host author scope, and the typed effect precondition against
current Record facts and the supplied host facts, and commits the resolution
result (`effect_succeeded` or `effect_failed`), the effect's state transition,
events, Wake, and receipt together. A failed precondition stores `effect_failed`
atomically and leaves the cut-off, role override, and Session rows unchanged.
The transaction's effect state changes are:

- `retry_turn`: resolves the linked open cut-off with `turn_cutoff_resolved`
  and returns a post-commit retry plan.
- `use_other_provider`: only valid when the other provider key is configured;
  re-pins the target role to that provider's default model and thinking
  level, writes the sparse role override and quiet `model_role_changed` event,
  resolves the linked cut-off, and returns a post-commit role-apply plan. A
  null `cutoffId` resolves no cut-off, emits no cut-off event, and changes
  the role override only; the Special Circumstances provider-conflict
  recovery Card uses this form and never starts a Drone. Core accepts a null
  cutoff only for `special_circumstances` and refuses it for other target
  roles at answer/plan time.
- `start_new_session`: consumes the reserved fresh Session and new native-file
  facts, closes the old Session and opens the new generation with
  `session_renewed` reason `context_overflow`, dismisses the linked cut-off,
  and returns a post-commit activation plan. Pre-commit reservation allocates
  only those deterministic facts with no child spawn, RPC, or launch; the
  post-commit activation launches and handshakes the fresh OMP child and
  retries the retained failed turn. Uncommitted reserved resources are cleaned
  up when the command conflicts, fails, or rolls back.
- `open_provider_settings`: on success, records `effect_succeeded` on the Card
  and leaves the linked cut-off open with no cut-off transition event; it
  returns no post-commit external work for `HostEffectExecutor`. The View or
  host chrome opens provider settings from the Card action.

A failure message is normalized through `normalize_effect_error_message`: it
is trimmed, falls back to `effect failed` when empty, and is bounded to
`CARD_EFFECT_ERROR_MAX_BYTES` (1024 bytes) at a character boundary. Event
publication runs under the command lock, but after the transaction commits the
Hub runs the `HostEffectExecutor` post-commit external work for a live first
commit whose effect succeeded (retry prompt, role respawn/apply, or
new-session activation including OMP child launch/handshake and retained-turn
retry) exactly once. A publication failure is still returned to the caller
but does not suppress execution of that committed plan. `open_provider_settings`
performs no `HostEffectExecutor` work and the View or host chrome opens
provider settings from the Card action. Receipt replay returns the stored
result and never re-executes the plan; conflict, reopen, and restart likewise
never replay that external work. An executor failure is logged sanitized
without altering the stored result. The process wires
`UnavailableHostEffectHandler` and `UnavailableHostEffectExecutor`, so every
effect currently fails closed and stores `effect_failed` atomically with
message `host effect handler unavailable`; in particular answering an
`open_provider_settings` recovery action leaves the cut-off open. Production
host effect handler and executor wiring remains unavailable until Session
runtime wiring. Verification-triggered auth cut-off recovery runs through the
provider key command path described under [Turn cut-offs](#turn-cut-offs),
not through Card effect execution.

### Projects

Every Hub startup seeds exactly one Personal Project before serving
([ADR 0012](../adr/0012-projects-delivery-and-github-forge.md)): key
`PERSONAL`, name `Personal`, kind `personal`, autonomy `local_merge`, no Curved
binding, and a null default repository. The row and its host `project_created`
event share one writer transaction, and the seed is idempotent: a restart
finds the existing row and writes nothing. Tokens never live on a Project
row, and no Project response, snapshot entry, event payload, or error message
carries secrets.

Authenticated reads serve the same facts: `GET /api/projects` returns every
visible Project as `ProjectsResponse {projects}`, ordered by creation time
then id, and `GET /api/projects/{projectId}` returns one `Project`; an
unknown id returns the uniform `not_found` envelope. Each Project is
`{id, key, name, kind, autonomy, defaultRepoId, createdAt, updatedAt,
curvedBaseUrl, curvedProjectKey}` with nullable entity fields encoded as
explicit `null`.

The Project setup commands validate through `tessik-core` before the command
lock and revalidate inside their atomic writer transaction, so a refusal
never depends on which layer observes it first:

- `create_project` with `{key, name, autonomy?}` creates one standard
  Project (`kind: standard`) and commits the row, its durable
  `project_created` event, and the receipt together. An absent `autonomy`
  selects the `open_pr` default; the key grammar `^[A-Z][A-Z0-9]{1,9}$`
  applies and the reserved `PERSONAL` key is refused because commands only
  create standard Projects. A key that already exists returns `409`
  `conflict` with the static message `project command conflicts with current
  state`.
- `update_project` with `{projectId, name?, autonomy?}` mutates the display
  name and autonomy and emits `project_updated`. An update carrying no
  mutable field is refused with `invalid_command`; key and kind are immutable
  and never appear in the payload.
- `set_project_curved_binding` with `{projectId, curvedBaseUrl,
  curvedProjectKey}` normalizes the raw base URL to its HTTPS origin form
  (lowercased host, default port dropped; userinfo, deeper paths, queries,
  and fragments are refused) and emits
  `project_curved_binding_changed`; rebinding replaces an existing binding.
- `clear_project_curved_binding` with `{projectId}` clears the binding and
  emits the cleared event omitting both binding fields. Clearing an unbound
  Project is an idempotent success: it stores the receipt and returns the
  current row without writing an event.

`autonomy` on both write commands accepts only the canonical wire values
`ask`, `local_merge`, and `open_pr`; any other spelling - including prose
aliases such as `local-merge` - is refused as `400` `invalid_command` with
the message `autonomy must be one of ask, local_merge, open_pr` and
`details.field` `autonomy`.

Refusals are typed and atomic. Validation failures return `400`
`invalid_command` with a payload-free `tessik-core` message and safe
structured `details.field` tokens (`key`, `name`, `autonomy`, `curvedBaseUrl`,
`curvedProjectKey`, `defaultRepoId`); an unknown Project id returns `404`
`not_found`. The locked Personal Project refuses enumerated mutations -
autonomy changes, Curved binding set/clear, and default-repository changes -
with `409` `personal_project_locked`, the static message `personal project is
locked`, and `details.field` naming the refused setting (`autonomy`,
`curvedBinding`, or `defaultRepoId`); its display name stays editable within
the same non-empty rule. Refusals write no receipt, row change, or event, so
a refused command id remains usable with a valid payload. Committed Project
commands publish their durable events under the command lock like every other
command; the timeline event types are `project_created`, `project_updated`,
`project_curved_binding_changed`, and `project_default_repo_changed`, each
referencing the Project in its entity refs.

### Repositories

A Repository belongs to exactly one Project (ADR 0012). Its wire shape is
`{id, projectId, name, kind, githubSlug?, githubRemoteUrl?, localPath?,
integrationBranch, releaseBranch, checks, githubRequiredChecks,
riskyPaths}` where `kind` is `local` or `github` (GitHub kind is not enabled
yet), `githubSlug` and `githubRemoteUrl` are omitted when absent, `localPath`
appears only for `local` kind, `integrationBranch` defaults to `working`,
`releaseBranch` is explicit `null` when unset, `checks` is an array of
`{name, command}` entries, `githubRequiredChecks` is an array of strings, and
`riskyPaths` is an array of repository-relative POSIX globs. `projectId`,
`kind`, GitHub source identity, and `localPath` are immutable in V1; changing
a source means remove and re-add.

Authenticated reads serve the same facts: `GET /api/repositories` returns
`RepositoriesResponse {repositories}` ordered by creation time then id, and
`GET /api/repositories/{repoId}` returns one flat `RepositoryDetail` with the
same fields, including `localPath` only for `local` kind. An unknown id
returns the uniform `404` `not_found` envelope.

The four repository lifecycle commands validate through `tessik-core` before
the command lock, revalidate inside their atomic writer transaction, and
commit state plus durable event plus receipt together:

- `create_repository` requires `projectId`, `name`, and `kind`; `kind` other
  than `local` is refused with `invalid_command` and `details.field` `kind`
  until GitHub support lands. A `local` Repository requires an absolute
  existing local git repository path (`localPath`) and refuses GitHub source
  fields. An absent `integrationBranch` selects `working`, branch names must
  satisfy the branch grammar and differ, and policy lists default empty.
- `update_repository` performs a full replacement of mutable fields: `name`,
  `integrationBranch`, `checks`, `githubRequiredChecks`, and `riskyPaths` are
  required, and an update omitting any of them is refused (the TypeScript and
  Swift decoders likewise require those keys). `releaseBranch` is optional;
  omitting it or sending explicit `null` clears the release branch (the
  TypeScript and Swift decoders treat an absent key as `null`).
- `remove_repository` removes the Repository and its normalized policy rows;
  removing the Project's default Repository is refused as `409` `conflict`
  carrying `details.repoId` and `details.field` `defaultRepoId`. After commit
  the Hub deletes the Hub-managed `<TESSIK_HOME>/repos/<repoId>` directory if
  present without following symlinks and never touches the stored local
  source path.
- `set_project_default_repo` sets the Project default to a Repository that
  belongs to that Project, or clears it when `repoId` is absent; a
  `defaultRepoId` naming a Repository owned by another Project or an unknown
  Repository is refused as `invalid_command` with `details.field`
  `defaultRepoId`. Clearing an already-unset default is an idempotent success
  that stores only the receipt.

Refusals are typed and atomic, writing no receipt, row change, or event:

- Validation failures return `400` `invalid_command` with a payload-free
  static message and safe `details.field` tokens (`name`, `kind`, `localPath`,
  `integrationBranch`, `releaseBranch`, `checks`, `githubRequiredChecks`,
  `riskyPaths`, `githubSlug`, `githubRemoteUrl`, `defaultRepoId`). Check
  names and required-check names must be unique and bounded, and branch names
  must not name the same ref.
- Mutations targeting the locked Personal Project return `409`
  `personal_project_locked` with static message `personal project is locked`
  and `details.field` `repository` (add, update, or remove) or `defaultRepoId`
  (setting or clearing the default).
- A duplicate Repository name within the same Project returns `409`
  `conflict`. Removing the Project default Repository returns `409`
  `conflict` with `details {repoId, field: defaultRepoId}`.
- A required integration or release branch that does not exist in the local
  git repository returns `409` `missing_branch` with static message `branch
  does not exist` and `details {repoId, branch}`.
- Unknown Project ids and unknown Repository ids on reads, update, or remove
  return `404` `not_found`; `set_project_default_repo` refuses an unknown
  `repoId` as `invalid_command` with `details.field` `defaultRepoId`.

Committed commands emit quiet timeline-only setup events under the command
lock: `repository_created`, `repository_updated`, and `repository_removed`
use the Host actor with both `projectId` and `repoId` in entity refs and
carry compact facts only (name, kind, integration branch, and optional
release branch for creation; post-change name, integration branch, and
optional release branch for updates; removed name for removal).
`project_default_repo_changed` carries `projectId` in entity refs and the
Project key plus the new `defaultRepoId` when set, omitting `defaultRepoId`
when cleared. None of these events are Activity-visible; legacy events omit
`repoId` from refs.

### Artifacts over HTTP

`GET /api/artifacts/{artifactId}` validates the id as non-empty, at most 128
bytes of ASCII alphanumerics, `-`, and `_`; any other value returns
`not_found`. Artifact HTTP is read-only: artifacts are created internally by
the Hub artifact store, and no upload route exists.

The response includes:

- `ETag: "<sha256>"`, `Content-Type` from the validated recorded media type,
  `Content-Disposition: attachment; filename="<sanitized>"`,
  `Accept-Ranges: bytes`, `X-Content-Type-Options: nosniff`,
  `Cache-Control: no-store`, and `Content-Length`.
- Support for one `Range: bytes=<start>-<end>` value, including suffix ranges
  (`bytes=-<n>`) and open-ended ranges (`bytes=<start>-`). Multiple ranges,
  other units, reversed bounds, or out-of-range bounds return `416` with code
  `range_not_satisfiable`, message `range not satisfiable`, and
  `Content-Range: bytes */<total>`.
- A full read returns `200`; a satisfiable range returns `206` with
  `Content-Range: bytes <start>-<end>/<total>`. The complete blob is verified
  against its recorded size and SHA-256 digest before either response is
  built.

### Per-Card frame listener

Card scripted bodies use separate per-Card ephemeral loopback listeners, not
Hub API routes ([ADR 0006](../adr/0006-cards-evidence-and-rendering-contract.md),
[ADR 0009](../adr/0009-desktop-app-and-shared-design-system.md),
[ADR 0011](../adr/0011-security-secrets-and-local-only-posture.md)). The Hub
library module `crates/tessik-hub/src/card_frame.rs` provides
`CardFrameRegistry`, the mounted-frame seam for scripted Card bodies. A mount
assembles a scripted document, acquires one of `CARD_MOUNTED_FRAMES_MAX` (8)
mount permits, generates a 256-bit random path token encoded as unpadded
base64url, and binds an ephemeral listener on `127.0.0.1:0` inside loopback.

The listener serves only `GET`, requires the exact `Host: 127.0.0.1:<port>`
header, compares the exact path token in constant time, rejects query strings
and absolute-form targets, and serves only that Card's assembled document.
The response returns the assembled HTML with its CSP header,
`Content-Type: text/html; charset=utf-8`, `nosniff`, `no-store`, and
`no-referrer`. Disallowed requests receive a minimal `404` with body
`not found`, `Content-Type: text/plain; charset=utf-8`, `nosniff`,
`no-store`, and `no-referrer`.

A mount above the 8-frame limit fails without binding. The handle exposes its
port and URL, redacts the URL from `Debug` output, and aborts the listener
task and releases the mount permit on shutdown or drop. The path token is
never logged. The registry is a library seam used by the card containment
harness and tests; the loopback API exposes no frame-mount route.

## WebSocket

`GET /ws` upgrades first, then validates the exact loopback `Host`, the same
`Origin` allowlist, and the single bearer token inside the connection. A
missing or wrong host or origin closes the socket with code `4403` and reason
`forbidden`; a missing or wrong bearer token closes with code `4401` and
reason `unauthorized`. The frame and message cap is 1 MiB
(`MAX_WS_FRAME_BYTES`); an oversized inbound message closes with code `1009`
and reason `frame too large`.

### Handshake and replay

After connection authentication, the first valid client frame must be a JSON
object `hello`:

```json
{
  "kind": "hello",
  "protocolVersion": "1.0.0",
  "recordId": "<recordId>",
  "afterSeq": 4
}
```

Non-JSON input, non-object input, or a frame with another or missing `kind`
returns an `error` frame with `invalid_command` and does not close the
socket. Field validation order is protocol major, record id, then cursor:

- A missing or unparseable `protocolVersion` or a differing major returns an
  `error` frame with `protocol_incompatible` carrying the Hub version, then
  closes with code `4400` and reason `protocol incompatible`.
- A missing or mismatched `recordId` sends `resync_required` with reason
  `record_mismatch` and closes with code `1000` and reason `resync required`.
- A missing, non-unsigned-integer, or out-of-`Sequence` `afterSeq` sends
  `resync_required` with reason `invalid_cursor`; an `afterSeq` above the
  current snapshot `seq` sends reason `cursor_out_of_range`; both then close
  with `1000`.
- A valid `hello` replies with `welcome {protocolVersion, recordId, seq}`.

The Hub subscribes to the post-commit publisher before reading the snapshot
used for the current `seq`, so Events committed during replay are queued for
live delivery and deduplicated by cursor. It replays every committed Event
with `afterSeq < seq <= currentSeq` in ascending order, reading at most one
batch of 256 Events (`MAX_REPLAY_BATCH_EVENTS`) per store query and splitting
outbound replay into batches of at most 256 Events or 1 MiB serialized bytes
(`MAX_REPLAY_BATCH_BYTES`). Every individual frame must fit the 1 MiB frame
cap. Replayed and live durable Events use `{kind: "event", event}`.

### Live delivery and stream subscriptions

Live delivery uses the same sequence cursor. An event at or below the cursor
is ignored; the next expected sequence is delivered and advances the cursor;
any higher sequence or a lagged broadcast receiver sends `resync_required`
with reason `gap_detected` and closes with `1000`. A replay read failure sends
an `internal` error frame and closes with `1000`. Gap-free handoff relies on
the Hub publishing only committed Events in ascending sequence order under
the command lock.

After the handshake, the client may send:

- `subscribe_stream {streamId, topic}`: `streamId` must be a non-empty string
  and unique on the connection, the connection may hold at most 16 concurrent
  subscriptions (`MAX_STREAM_SUBSCRIPTIONS`), and the only accepted topic is
  `{kind: "session", sessionId: "<non-empty>"}`. A duplicate id returns
  `conflict`, the subscription cap returns `subscription_limit`, and any
  other topic returns `unsupported_topic`.
- `unsubscribe_stream {streamId}`: removes an existing subscription or
  returns `not_found`.

A second `hello` returns `invalid_command` with message `unexpected hello
frame`; an unknown kind returns `invalid_command` with message `unknown
client frame kind`; binary frames return `invalid_command`. The server
validates and tracks stream subscriptions but emits no ephemeral `stream`
frames because no live Session stream source is wired into the Hub.

The Hub pings each connection every 20 seconds
(`WS_PING_INTERVAL_SECONDS`); a connection that misses two consecutive pongs
(`MAX_MISSED_PONGS`) closes with code `1000` and reason `keepalive timeout`.
Any pong resets the missed count.

## Limits and errors

Numeric limits are `tessik-core` or `tessik-contract` constants shared by
tests:

| Limit | Value |
| --- | --- |
| HTTP request body | 1 MiB (`MAX_HTTP_BODY_BYTES`) |
| WebSocket frame and message | 1 MiB (`MAX_WS_FRAME_BYTES`) |
| Replay batch | 256 Events or 1 MiB serialized bytes |
| Events page | default 100, max 500 |
| Card message page | default 50, max 200 |
| Ephemeral stream subscriptions per connection | 16 |
| WebSocket keepalive | ping every 20 seconds, close after 2 missed pongs |
| Concurrent per-Card frame listeners | 8 |

HTTP errors and non-fatal WebSocket error frames use the single contract
`ErrorEnvelope` with `retryable: false` and a populated `requestId`; a
WebSocket error frame is `{kind: "error", error: {...}}`. The optional
`ErrorBody.details` object is additive and omitted entirely when unused so
legacy error payloads stay byte-identical; when present it carries only safe
structured identifiers (`repoId`, `branch`, `path`, and `field` slots, plus
verification context where applicable) and never internal paths, bodies,
prompts, tokens, or secrets. Error code, envelope, HTTP status mapping,
version, and client compatibility rules are owned by
[ADR 0003](../adr/0003-hub-view-contract.md); implementation-specific surfaces
add `400` for `unsupported_topic` and `subscription_limit`, `416`
`range_not_satisfiable` for artifact range failures, `503`
`runtime_unavailable` when the OMP runtime is unavailable, `503`
`keychain_unavailable` when the OS keychain seam is unavailable, `500`
`keychain_failure` for other keychain failures (static messages, never key
values), `409` `personal_project_locked` for locked personal Project
mutations (a static message plus a safe `details.field` token naming the
refused setting), and `409` `missing_branch` for a missing integration or
release branch (`details {repoId, branch}`). `details.path` carries a safe
repository-relative path only, never an absolute filesystem path. Error
messages never include internal paths, SQL, tokens, query strings, or
secrets. Generated TypeScript and Swift contract types come from `xtask gen`
as described in [Workspace architecture](workspace.md).
