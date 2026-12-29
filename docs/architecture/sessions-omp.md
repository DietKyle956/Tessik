# Sessions and OMP runtime

`tessik-agent` owns every OMP child process, the pinned OMP binary lifecycle,
RPC framing, Session isolation, redaction, event normalization, and cleanup. A
Session is one agent's ongoing OMP conversation on the Hub, belonging to the
Mind or one Drone, and one OMP child serves one Session. Raw OMP frames never
leave `tessik-agent`; the crate
normalizes them into the single `tessik-contract` `SessionEvent` union used by
live streams and the app-owned transcript. The adapter boundary and its
decisions live in [ADR 0004](../adr/0004-omp-runtime-adapter-contract.md); the
Mind Session shape lives in
[ADR 0007](../adr/0007-orchestrator-mind-design.md), provider handling in
[ADR 0005](../adr/0005-model-roles-providers-and-failure-handling.md), and
isolation, redaction, and filesystem posture in
[ADR 0011](../adr/0011-security-secrets-and-local-only-posture.md).

## Pinned binary manifest and resolution

`resources/omp/manifest.json` is the single pin for the standalone OMP binary.
It records the OMP version, the RPC handshake protocol version, one download
URL and lowercase SHA-256 per supported target, and capability flags. The
supported target triples are Linux x64, Linux arm64, macOS arm64, macOS x64,
and Windows x64. The manifest parser in `tessik-agent` is a strict authoring
boundary: it rejects unknown fields, duplicate JSON object keys, missing or
unknown targets, malformed versions, malformed HTTP(S) URLs, malformed SHA-256
values, and malformed capability flags. The manifest bytes are embedded in the
crate at build time, and loading the pinned manifest also returns the SHA-256
of the exact raw manifest bytes for probe caching. The current pin is OMP
18.12.6, protocol `1`, with `native_mid_turn_steering` set to `true`.

Binary resolution is hermetic and fail-closed (ADR 0004, ADR 0011):

1. `TESSIK_OMP_BIN`, when set and non-empty, is the only candidate. It is still
   verified against the manifest hash and never falls back to another path.
2. Otherwise the managed copy at `<TESSIK_HOME>/omp/<version>/omp` (or
   `omp.exe` on Windows) is tried.
3. If the managed copy is missing, the bundled resource next to the Hub
   executable is tried: `<hub-dir>/omp/<target>/omp` on Unix and
   `<Contents>/Resources/omp/<target>/omp` in a macOS app bundle.

Resolution never consults `PATH`, ambient OMP installations, npm, or OMP's
self-update. Unsupported platforms and unsupported target triples return typed
errors before any spawn.

Before spawn, every candidate is verified as a regular non-symlink file owned
by the current user, not writable by group or others (Unix mode `0o022` bits
clear and owner execute bit set), and with a SHA-256 matching the manifest
entry. Windows verification also rejects reparse points, requires the `.exe`
extension, and inspects the ACL for untrusted non-owner write access. The
`--version` startup probe runs the binary with a cleared environment (only
`PATH` is preserved), drains stdout and stderr concurrently, times out after
five seconds, and requires exact stdout `omp/<pinned version>` after trimming
trailing newlines.

## Startup probe, runtime state, and capability probes

The Hub computes OMP runtime availability once at startup without failing Hub
startup. The startup path loads the embedded pinned manifest and calls the
cached startup probe. The probe is keyed by the raw manifest SHA-256 and
stored as an owner-only `0600` JSON entry at
`<TESSIK_HOME>/omp/probe-<sha256>.json` under `0700` directories. Cache reads
refuse symlinks, wrong owners, wrong modes, and wrong types with a typed error;
missing, corrupt, or manifest-mismatched entries are cache misses.

On a cache miss the probe resolves and verifies the pinned binary, runs the
version probe, and executes a credential-free scratch probe. The scratch probe
spawns OMP with the fixed launch arguments and Mind `--no-tools` profile in a
fresh unique `0700` temporary home under `<TESSIK_HOME>/omp`, with the
sanitized probe environment (the same ambient allowlist and launcher-owned
home/config variables, no host delivery variables, and no provider key). It
uses an explicit model selection, installs one probe host tool named
`tessik_probe`, runs the mandatory RPC v2 handshake, disposes the child, and
removes the temporary home on every path. A successful scratch probe writes the
cache entry; later startups with the same manifest SHA return the cached
report without resolving or spawning OMP.

Any startup-probe failure, invalid embedded manifest, or inability to resolve
the Hub executable maps to a typed `RuntimeState::Unavailable` with a sanitized
reason string. Probe failures map to stable categories such as
`binary_resolution`, `binary_version`, `launch`, `cache`, `temp_home`,
`handshake_ready`, `handshake_negotiate`, `handshake_get_state`,
`handshake_set_host_tools`, `tool_names`, `dump_tools`, `schema_hash`,
`timeout`, and `rpc`; manifest and executable failures use `manifest_invalid`
and `hub_executable_unavailable`. The Hub keeps serving; the runtime state
exposes the typed unavailable reason so OMP-dependent consumers can refuse with
the contract error code `runtime_unavailable` (mapped by the Hub to HTTP
`503`). The Hub logs a sanitized `omp_runtime_probe` event with outcome
`available` or `unavailable` and the reason, never a path or raw diagnostic.

The manifest capability flags are the runtime source for steering routing; the
startup probe verifies the binary and handshake but does not measure steering.
`cargo xtask omp-probe` is the opt-in real-binary contract probe. It verifies
the manifest and any staged target hashes, resolves the binary (explicit
`--binary`, then `TESSIK_OMP_BIN`, then a staged host-target binary), runs the
scratch probe, starts a loopback `auth: none` OpenAI-compatible stub provider,
and measures native mid-turn steering from normalized turn evidence rather than
from an idle command acknowledgement. It also verifies the built-in default
model IDs by switching models through the pinned binary, serializes a strict
report, and records the measured capability back into the manifest by default.
`--no-record` keeps the manifest unchanged, `--output` writes verified output
atomically, `--verify-output` validates an existing report, and
`--skip-if-unconfigured` skips cleanly when no binary is present. The default
test suite never spawns a real OMP binary; it uses the scripted RPC v2
stand-in binary, `tessik-omp-standin`, over real pipes. The stand-in reads a
scenario file, emits ready, responses, frames, chunks, stderr, and optional
descendant processes, and records observations for tests. `onCommand` replays
its steps on every matching command, while additive `onCommandSequence` scripts
one step batch per invocation and falls back to `onCommand` once exhausted.

`cargo xtask omp-manifest --check` verifies the pinned manifest and the SHA-256
of any staged target binaries under `resources/omp/<target>/` without network
access or writes. `cargo xtask omp-manifest --update --version <version>
--assets-dir <dir>` rewrites the manifest deterministically from local
standalone release assets.

## Session preparation and paths

A Session request carries an absolute `TESSIK_HOME`, a Session id that is a
single safe path component, a Mind or Drone profile, a validated model
selection, the static system prompt, and the Drone working directory. The id
rejects empty values, `.`, `..`, path separators, NUL, and control characters.
`SessionModel` accepts only the `deepseek` and `zai` providers, rejects
`local_jev` (and the reserved `sub_mind` role, which is not an OMP chat role),
and requires non-empty model ids without whitespace or control characters. Its
thinking level is the shared `tessik-contract` `ThinkingLevel` enum, a closed
set of `off`, `minimal`, `low`, `medium`, `high`, `xhigh`, `max`, and `auto`
pinned to OMP 18.12.6; unknown levels are refused. Both `tessik-core` model
role assignment validation and `tessik-agent` `SessionModel` validation use
this same shared enum. A Mind request rejects a Drone working
directory; a Drone request requires an absolute, existing, non-symlink
directory that is not a file.

All managed paths derive from the absolute home and the Session directory key:

- `<TESSIK_HOME>/sessions/<id>` is the Session root.
- `<TESSIK_HOME>/sessions/<id>/omp` is the native OMP session directory passed
  as `--session-dir`.
- `<TESSIK_HOME>/sessions/<id>/transcript.jsonl` is the append-only normalized
  transcript.
- `<TESSIK_HOME>/omp/sessions/<id>` is the isolated OMP session directory.
- `<TESSIK_HOME>/omp/sessions/<id>/home` is the isolated child `HOME`.
- `<home>/.omp/agent` is the OMP agent directory passed through
  `PI_CODING_AGENT_DIR`.
- `<home>/system-prompt.md` and `<home>/config-overlay.yaml` are the `0600`
  prompt and strict overlay files.
- `<home>/cwd` is the neutral scratch working directory for Mind Sessions.

The child working directory is that Mind scratch directory or the Drone
worktree directory. `prepare_session` validates inputs before writing anything,
preflights every existing managed path (refusing symlinks, wrong types, and
wrong owners before any mutation), enforces every managed directory to `0700`,
writes the system
prompt and rendered overlay as `0600`, and creates or opens the transcript
append-only without truncation. Non-Unix platforms have no owner-only mode
enforcement and fail closed with `OwnerOnlyUnsupported`.
`prepare_session_for_dir_key` applies the same rules under a stable Session
directory key so a renewed Session generation keeps its directory, transcript,
and OMP session home. A prepared Session holds the paths, working directory,
profile, model, typed overlay, and rendered overlay; it holds no provider key.

## Launch arguments, environment, and overlay

Every child launches with a fixed argument vector (ADR 0004):

```text
omp --mode rpc --no-ui --cwd <dir> --session-dir <dir> --system-prompt <file>
  --model <provider>/<model> --thinking <level> --approval-mode yolo
  --no-extensions --no-skills --no-rules --no-lsp --no-pty --config <overlay>
```

The profile appends `--no-tools` for the Mind or
`--tools read,bash,edit,write` for a Drone. A resume passes
`--resume <native file>` after the profile arguments. The unused
`ExtraExtensionHook` seam may append extra arguments after `--resume`; V1 uses
the no-op hook and always passes `--no-extensions`. Returned extra arguments
are rejected when they contain NUL, equal `--api-key`, or begin with
`--api-key=`, and hook error text is discarded.

`LaunchPlan` never stores a provider key. At spawn it loads only the selected
provider's key from the keychain account (`deepseek` or `zai`), registers the
secret with the redactor, builds the command, and drops the secret after
injecting it into the child environment. Missing keys, an unavailable
keychain, and other keychain failures map to typed errors with no provider
switch. The command uses no shell, sets the prepared working directory, clears
the parent environment, and installs only:

- The ambient allowlist: `PATH`, `LANG`, `LC_ALL`, `LC_CTYPE`, `LC_MESSAGES`,
  `LC_NUMERIC`, `LC_TIME`, `LC_COLLATE`, `LC_MONETARY`, and `TMPDIR`.
- Validated host delivery environment entries, host git author/committer
  identity variables, and launcher-owned `HOME`, `PI_CODING_AGENT_DIR`, and
  `PI_CONFIG_DIR` with value `.omp`.
- Exactly one provider key variable, `DEEPSEEK_API_KEY` or `ZAI_API_KEY`.

Delivery variable names and values are validated; reserved, launcher-owned,
credential-like, provider-key, telemetry, proxy, auth-broker, SSH, `OMP_*`,
`PI_*`, `XDG_*`, dynamic-loader, and ambient config-root variables are
rejected. `SSH_AUTH_SOCK`, ambient provider keys, and every unlisted variable
are dropped. The argument vector is also checked to ensure the loaded provider
key value does not appear in any argument; a match refuses launch.

The strict per-Session overlay is rendered as deterministic YAML for
`--config`. It disables marketplace auto-update, project MCP config, OTLP
telemetry export, skill discovery and commands, skill source toggles, custom
skill directories, extensions, and model fallback, and leaves an empty fallback
chain map. It keeps `deepseek` and `zai` enabled, disables the ambient
capability providers, pins every chat and helper model role to the Session
model selection, and sets auto-compaction enabled with `thresholdTokens`
250000 and `thresholdPercent` `-1` (ADR 0004, ADR 0007). Mind and Drone Sessions
share those compaction settings. Updating a prepared model rewrites the overlay
only after revalidation and through the same owner-only file boundary.

## RPC transport, framing, and limits

The RPC layer owns piped stdin/stdout/stderr, framing, bounded queues, pending
request correlation, process-tree teardown, and redacted stderr logging. Limits
are defined once in `tessik-agent` and injectable for tests:

- Individual inbound JSONL frame cap: 1 MiB. Reassembled `rpc_chunk` cap:
  64 MiB. Maximum chunk payload: 256 KiB, base64-encoded. Maximum concurrent
  reassembly sequences: 64.
- Host-to-OMP commands are single compact JSONL lines capped at 1 MiB. OMP
  does not reassemble inbound chunks, so large prompts and system prompts travel
  through files and launch arguments.
- Outbound command queue capacity: 64 entries; a full queue returns a typed
  overflow failure. Inbound queue high-water marks are 8 MiB or 1024 frames,
  low-water marks are 4 MiB or 512 frames, and hard caps are one frame above
  the high-water marks. At the high-water mark the reader stops reading child
  stdout until the queue drains below the low-water mark.
- Control command acknowledgement timeout: 10 seconds. Ready timeout: 10
  seconds. Abort acknowledgement timeout: 5 seconds. Graceful disposal waits 5
  seconds before killing the process tree and 2 seconds more for forced exit;
  the writer drain is bounded by 500 ms. Hub shutdown disposes live children
  concurrently within one derived bounded window.

Framing decodes newline-delimited JSON, rejects malformed JSON, malformed
frames, oversize frames, incompatible `rpc_chunk` fields, out-of-sequence or
nested chunks, and `rpc_frame_error` as typed framing failures. Control
responses correlate by monotonic numeric `id` (except host-tool result frames,
which preserve OMP's string call id). Unknown additive frame types are skipped
and logged without payloads. A framing failure, I/O failure while the child is
not exited, queue overflow, or child exit terminates the connection with a
typed failure and wakes waiters. The child runs in its own process tree: a
Unix process group or a Windows Job Object, so teardown kills descendants even
after the direct child exits.

## Open handshake and host tool surface

Opening a `Session` validates the complete core-supplied host tool definition
set, computes the resume stamp, resolves any persisted Session ledger row
without writing or spawning, prepares the Session files, and creates the host
tool bridge and normalizer. A child normally spawns lazily on the first prompt
or dispatch, except that `start_new_session` activation launches and
handshakes its fresh child post-commit. The lazy-spawn gate handles a missing
row by opening a fresh initial row, an open row by resuming or renewing, and a
closed row by following its stable Session directory to the current open row.

Every spawn runs the mandatory RPC v2 open handshake and disposes the child on
any failure before any prompt is sent:

1. Wait up to 10 seconds for `ready`; require `protocolVersion == 1` and
   `supportedProtocolVersions` to contain `2`.
2. Send `negotiate_protocol {protocolVersion: 2}` and require success.
3. Call `get_state`, require a non-empty `sessionFile`, and verify `dumpTools`
   matches the profile's expected built-in surface exactly: empty for the Mind,
   and `read`, `bash`, `edit`, and `write` for a Drone.
4. Call `set_host_tools` with the complete definition set and require the
   returned `toolNames` to equal the requested names exactly.
5. Call `get_state` again and require every requested host tool in `dumpTools`
   with a canonical schema hash matching the definition's canonical
   `parameters` JSON, plus the expected built-in surface.

Host tool definitions must be JSON objects with a non-empty unique string
`name`, a string `description`, and an object `parameters`. The adapter never
owns a Mind or Drone tool catalog; callers supply the full set, and
`set_host_tools` replaces the whole map. Before the child starts, a new set is
validated and stored without spawning. After start it sends the complete set,
re-verifies `toolNames` and schema hashes, and disposes the child on mismatch.
The startup and contract probes run the same handshake with one probe host tool
and accept a `get_state` response without `sessionFile`.

`Session` command behavior:

- `prompt` rejects empty or whitespace-only messages, starts the Session
  lazily if needed, and enqueues a fire-and-forget `prompt`; prompt completion
  and output arrive through the event stream.
- `retry_last_turn` requires a failed user turn retained from a prior
  `turn_failed`; otherwise it returns `NoFailedTurnToRetry` without spawning a
  child or sending wire traffic. On success it starts the Session lazily if
  needed and resends the exact retained user text through the normal `prompt`
  command, suppressing OMP's duplicate retry `user_message` one-shot so the
  append-only transcript keeps the original entry and failure attribution. A
  clean retry clears retention, a failed retry leaves it available for another
  explicit call, and child exit, disposal, or respawn clears it.
- `steer` rejects empty messages and requires a started Session. It sends
  `steer` only when the verified binary's `native_mid_turn_steering` capability
  is true; otherwise it sends `follow_up` and returns a queued follow-up outcome
  carrying the undelivered message text.
- `follow_up` requires a started Session, sends `follow_up`, checks the child
  acknowledgement, and emits a live steering snapshot immediately.
- `compact` requires a started Session and sends optional custom instructions
  through `compact`; compaction status and the normalized compacted event come
  from OMP events, never synthetic events.
- `set_model` and `set_thinking_level` require an idle Session with no prompt in
  flight. Changing provider through `set_model` returns
  `ProviderChangeRequiresRespawn`; before start a same-provider change updates
  the prepared model and overlay without spawning, and after start the Session
  sends the command, updates its model only on acknowledgement success, and
  appends then queues one persisted `model_changed` carrying the final
  `thinkingLevel`.
- `apply_role_target` applies a resolved `SessionTarget` and returns
  `Unchanged`, `Applied`, or `Respawned`. An identical target returns
  `Unchanged` without idle, spawn, wire, or event work. Before start a changed
  target updates the prepared model and overlay without spawning. A live
  same-provider target requires idle before any mutation: model and/or thinking
  changes use `set_model`/`set_thinking_level`, a later RPC failure performs a
  best-effort compensating RPC and emits no `model_changed`, and success
  appends the transcript event before queuing it once. A live provider target
  also requires idle, then preflights the new provider key before disposing
  anything; missing or unavailable keys return the typed authentication-missing
  error with no dispose, spawn, mutation, or event, while other keychain
  failures stay distinct. On success the old child is disposed without a
  user-visible exited/disposed event, the prepared model/overlay and stored
  model switch, and the child is eagerly started through the existing
  resume/renewal flow so the new key, `--model`, and `--thinking` are used and
  the native file resumes when stamp and cwd match (with ADR 0004 fresh renewal
  on mismatch or failed resume).
  Failure restores the previous prepared model and emits no `model_changed`;
  success appends and queues one `model_changed` for the new target.
- `abort` is a no-op before start; otherwise it cancels pending host tool calls
  with the turn-abort reason and sends `abort` with acknowledgement checking. It
  does not itself clear the in-flight prompt guard; drained lifecycle frames
  clear it.
- `dispose` immediately cancels pending host tools, kills the process tree, and
  queues exited status plus the terminal disposed failure. `dispose_gracefully`
  performs bounded abort/stdin-close/wait/kill teardown and queues the same
  terminal state.

## Lifecycle coordination

`LifecycleRegistry` owns prepared Sessions and applies caller-reported liveness
from the Mind and Drone lifecycle. Registration validates logical keys, Task
ids, and Mind/Drone profile matching. Status, interruption, and startup
transitions never spawn a child. Only a Mind `prompt` or Drone `dispatch` can
reach the lazy-spawn gate, and terminal Sessions refuse both.
`apply_role_target` forwards to the registered Session's role-target behavior
with the same unknown-key and terminal-session errors.

Mind children follow the Hub-lifetime liveness policy: they stay alive across
non-terminal states with no idle reaping and are disposed only on terminal
state, Hub shutdown, or replacement after a crash. Drone children follow the
Drone-active policy: they stay alive while the Drone is running or idle and are
disposed when it becomes interrupted or terminal, when its Task ends
(`end_task`), and on Hub shutdown. `startup_interrupt` disposes live Drone
children without spawning and leaves the Mind alive. `shutdown` marks every
Session terminal and disposes all live children concurrently in worker threads,
returning counts and payload-free leftover warnings keyed only by logical
Session key.

## Host tool bridge

Inbound `host_tool_call` frames are parsed strictly against the exact fields
`type`, `id`, optional `toolCallId`, `toolName`, and `arguments`. Unknown
fields, missing or non-string ids, missing tool names, and missing argument
objects are invalid calls. Correlation uses the string `id`, never
`toolCallId`.

The bridge requires the handler scope to match the Session kind, enforces at
most 32 pending calls and active workers per Session (the core limit) and
rejects duplicate pending correlation ids, and runs each call on a worker
thread through the core `HostToolHandler` gate before any handler side effect.
Each call has a 30-second deadline; an expired call is removed and sends a
timeout result failure, while calls cancelled by `host_tool_cancel`, turn
abort, Session dispose, or child exit are dropped without a result. Late
results for unknown or superseded ids are ignored. A panicking handler becomes
a typed handler-panicked failure. Arguments, results, and raw frames are never
logged.

Successful results send a `host_tool_result` whose single text content block is
the redacted serialized JSON result. Refusals and adapter failures send one
plain `<code>: <message>` text block with `isError: true`; result text is
redacted before leaving the adapter. Failures surface as typed, payload-free
catalog entries including duplicate pending call, handler scope mismatch,
invalid call, too many pending, host-tool timeout, cancelled, handler panicked,
worker spawn failure, and delivery failure.

## Normalization and Session event stream

`SessionNormalizer` is the only path from raw OMP frames to the contract. It is
stateful per Session, tracks status, active assistant message, pending tools,
compaction state, and tool audit entries, and returns an empty batch for
malformed or unknown frames. It handles `message_start`, `message_update`,
`message_end`, `tool_execution_start`, `tool_execution_update`,
`tool_execution_end`, `prompt_result`, `auto_compaction_start`,
`auto_compaction_end`, `model_changed`, `notice`, `queue_update`,
`agent_start`/`turn_start`, and `turn_end`/`agent_end`/`session_settled`.

The `SessionEvent` union in `tessik-contract` uses adjacent `{type, content}`
tagging. Persisted transcript variants are `user_message`, `assistant_message`,
`tool_call_started`, `tool_call_finished`, `turn_failed`,
`context_compacted`, `model_changed {provider, modelId, thinkingLevel?}`, and
`notice`. The normalizer parses OMP's optional raw `thinkingLevel` string
through the closed contract set, keeping the event with an absent thinking
level when the raw value is missing or invalid. A successful host-applied
switch records one suppression entry for its final target. The first inbound
`model_changed` frame matching that target's provider and model with absent or
equal thinking level is dropped and consumes the entry; any later matching
frame is treated as external and emitted and persisted. A non-matching inbound
`model_changed` frame clears stale suppression and is emitted and persisted.
A combined `set_model` plus `set_thinking_level` host switch still emits one
host `model_changed` and suppresses the first matching OMP echo; the scripted
stand-in emits `model_changed` only from scenario-scripted steps (for example
after `set_model`), not automatically from `set_thinking_level`. Live-only
variants are `assistant_delta`, `thinking_delta`, `steering_updated`,
`session_status` (`idle`, `busy`, `compacting`, `exited`), `process_exited`, and
`session_snapshot`. Assistant blocks are text and thinking blocks. Optional
fields are omitted when absent, including token counts, costs, exit codes, and
error fields; absent values never become zero.

Arguments and results are compact JSON strings capped at 256 KiB. Over-cap
arguments on `tool_call_started` are replaced with a typed truncation marker
JSON object; over-cap results on `tool_call_finished` are replaced with the
marker and set `truncated: true`. `turn_failed` carries the raw typed adapter
fields (`stopReason`, `errorStatus`, `errorId`, `retryable`) plus an optional
redacted `errorMessage` capped at 4 KiB; cut-off classification is not done
from prose inside the adapter. `notice` accepts only `info`, `warning`, and
`error` levels. `queue_update` maps queue lengths and `liveSteered` into the
live steering snapshot.

Built-in `tool_execution_start`, `tool_execution_update`, and
`tool_execution_end` frames produce typed tool audit entries. Start and end
also emit normalized tool call events with built-in origin; update records
only audit facts (arguments, result with `result` taking precedence over
`partialResult`, error flag, and truncation). The normalizer emits one usage
fact for every valid assistant `message_end` with usage, including duplicate
message ids; the Session deduplicates at the write boundary. Usage facts are
sent to the configured `UsageRecorder` at most once per Session and message
id, or buffered in pending usage when no recorder is configured; a failed
recorder call leaves the key unrecorded so a replay can retry.

The Hub's usage ingestion seam (`crates/tessik-hub/src/usage.rs`) provides
the `UsageRecorder` implementation for OMP Sessions: `HubUsageRecorder`
binds one resolved Session attribution and `set_attribution` replaces it,
and `UsageIngestionService` attributes every fact to the resolved Session
role and model; provider and model hints reported by the adapter never
override it. Because ADR 0005 applies a changed role assignment to a
running Session at the next idle boundary, Session wiring calls
`set_attribution` when the resolved Session model or role changes; later
facts attribute to the new assignment while rows committed earlier keep
their recorded attribution. Under its commit and
publish lock the service commits the idempotent `usage_events` row together
with its `usage_recorded` event through `Store::record_usage`, then
publishes only the events that call committed; a duplicate
`(session_id, message_id)` observation commits and publishes nothing, and
store errors propagate so a replay can retry. The commit/publish lock is per
`UsageIngestionService` instance, so it serializes only facts recorded through
the same service; a Hub that needs total ordering of usage events shares one
instance or preserves ordering externally. Project, Task, and Drone scope is
recorded when the caller has it; strict global ordering with command events is
deferred until a Session runtime shares the Hub command lock.

The Session event stream is consumed with `next_event` or `subscribe`.
`subscribe` always returns the current `session_snapshot` as its first payload
and then delegates to `next_event`. `next_event` never spawns; a Prepared
Session returns `NotStarted`. It skips raw frames that normalize to nothing
while honoring the overall timeout, expires due host tool calls, consumes
normalized frames, appends persisted events to the transcript in compact
single-line JSONL before queuing them, records usage, and returns queued events
or terminal failures in order. Identical consecutive steering snapshots are
suppressed while changed counts emit. A child exit queues exited status and
`process_exited` before the terminal error propagates. Undelivered events and a
superseded terminal failure remain queued ahead of a later respawned child's
stream. Transcript persistence accepts only persisted variants, serializes
everything before any filesystem mutation, and appends with `O_NOFOLLOW` after
ensuring the Session root is `0700` and the transcript is `0600`.

## Turn cut-offs and pause

`SessionEvent::TurnFailed` carries the raw typed adapter fields
(`stopReason`, `errorStatus`, `errorId`, `retryable`), the redacted optional
`errorMessage`, and the adapter-attributed `messageId` referencing the last
persisted `user_message` transcript entry. The failed message, its transcript,
and the normalized transcript entry stay retained; cut-off handling never
rewrites them. Explicit `Session::retry_last_turn` may resend the retained user
text through `prompt` without appending a duplicate `user_message` entry.

The Hub's public `TurnCutoffService` (`crates/tessik-hub/src/cutoffs.rs`)
classifies a failed turn only from the typed fields plus host provider key
state; `errorMessage` prose is not accepted in the service input and never
affects classification. `stopReason: aborted` and `stopReason: length` open no
cut-off and publish no event. Any classified cut-off commits one durable
`turn_cutoffs` row with `failedMessageId` set to the adapter-attributed
message id and one Activity-visible `turn_cutoff_opened` event atomically
through the store, then publishes the committed wire event after commit.
Duplicate opens for the same Session are refused without a second row, event,
or publish, except that a new failed turn while the open cut-off has an active
automatic retry or compact recovery is treated as the retry failing, leaving
the existing row open with no duplicate event. For each of the six cut-off
kinds the service emits one host-authored recovery Card through the Card
subsystem with the exact ADR 0005 wording, action labels, defaults, and typed
recovery effects, scoped to the Session plus available Project, Task, and
Drone references, and links its id in `turn_cutoffs.card_id`. Automatic retry
and compact+retry run without a Card; `network_transient` and
`context_overflow` Cards appear only after the residual failure. Answering a
recovery Card executes its typed effect through the atomic Card answer
transaction (see
[Store and events](store-events.md#transactions-and-command-receipts)); the
host dispatches on the typed `CardEffect` variant and payload, never on the
action id.

- `retry_turn` resolves the linked open cut-off with `turn_cutoff_resolved`
  and runs the retry prompt once after commit through the post-commit
  executor, resending the retained failed turn without appending a duplicate
  `user_message`.
- `use_other_provider` requires the other provider key to be configured,
  re-pins the target role to that provider's default model and thinking
  level, writes the sparse role override and `model_role_changed`, resolves
  the linked cut-off, and applies the role switch through the post-commit
  executor (dispose/respawn or live update) once. An effect with a null
  `cutoffId` resolves no cut-off and changes only the role override; the
  Special Circumstances provider-conflict recovery Card uses this form, and
  core accepts a null cutoff only for `special_circumstances`.
- `start_new_session` reserves a fresh Session generation before the ledger
  commit through `Session::prepare_new_session`. Preparation requires the
  current Session row open, reserves deterministic new Session and
  native-file facts under the same stable `session_dir` for a new Session id,
  and returns `PreparedNewSession` facts without mutating the ledger; it
  performs no OMP child spawn, RPC handshake, or launch.
  `PreparedNewSessionGeneration` exposes `facts()`, has `discard()`, and
  removes the uncommitted native file on `Drop`. The ledger transaction
  closes the old Session, opens the new generation with `session_renewed`
  reason `context_overflow`, and dismisses the linked cut-off. After commit
  the `HostEffectExecutor` calls `Session::activate_new_session`, which
  verifies the generation belongs to the previous Session (ids, session
  directory, kind, cwd, profile, model, and stamp/hashes), discards a
  mismatched generation and fails closed, launches and handshakes the fresh
  OMP child with no `--resume`, requires the newly materialized native session
  file to be distinct from the previous generation, disposes the old child,
  installs the fresh child, prepared files, new Session id, and open row, and
  retries the retained failed turn once through the existing
  duplicate-`user_message` suppression. Uncommitted prepared resources are
  discarded on conflict, failed commit, or rollback.
- `open_provider_settings` on success records `effect_succeeded` on the Card,
  leaves the linked cut-off open with no cut-off transition event, and
  performs no post-commit external work; the View or host chrome opens
  provider settings from the Card action.

Post-commit external work (retry prompt, role respawn/apply, and new-session
activation including OMP child launch/handshake and retained-turn retry)
executes its committed plan exactly once after commit; a publication failure
is still returned to the caller but does not suppress execution of the
committed plan. `open_provider_settings` performs no post-commit external work
and the View or host chrome opens provider settings from the Card action.
Receipt replay returns the stored result and never re-executes the plan,
including on conflict, reopen, or restart; an executor failure is logged
sanitized without altering the stored result. Card-driven
dismissal commits `turn_cutoff_dismissed` atomically when the linked Card is
withdrawn or superseded by a revision whose actions no longer reference the
cut-off, when the owning Session is renewed (closing the previous Session row
without retry), and as part of `start_new_session`. Provider key verification
drives auth cut-off recovery outside Card answers. `SaveProviderKey` and
`VerifyProviderKey` both commit sanitized provider status; for a fresh
`verified` or `rejected` result the same writer-thread transaction also
commits matching open `auth_missing` or `auth_rejected` cut-off recovery and
the command receipt, with `provider_status_changed` emitted first and
recovery events after it. Matching uses the cut-off's store-only role and
provider context, requiring the stored provider to equal the command's
provider and the stored role to resolve to that provider through current
`model_roles`. A fresh `verified` result resolves each matching cut-off with
`turn_cutoff_resolved` and then invokes
`TurnRetryControl::retry_last_turn(sessionId)` once per resolved Session as a
post-commit external effect, resending the retained failed turn without
appending a duplicate `user_message`. A fresh `rejected` result performs no
retry: it updates each matching cut-off to kind `auth_rejected` with the
matching Card wording, revising an open recovery Card with `card_revised` or
emitting a replacement host Card with `card_created` and relinking
`turn_cutoffs.card_id`. An invalid recovery rolls back the whole command with
no provider status, receipt, or events written, and post-commit retry errors
are logged sanitized without rolling back the committed provider status. An
`unverified` result records sanitized status only and never retries.
Verification and key removal never modify `model_roles` or switch provider.
A replayed save or verify command id returns its stored receipt without
reapplying recovery or retrying, even if a matching open cut-off exists later,
and a concurrent duplicate command loser does not recover. Key removal
performs no recovery and affects future spawns, respawns, and turns only: a
running OMP child keeps its injected provider key environment until disposal.
Verification itself performs no network call when the keychain has no stored
key; it commits only the receipt with no event or recovery and returns the
sanitized unconfigured status instead. Hub tests exercise the post-commit
retry seam with a scripted retry control and the scripted RPC stand-in, not a
production Session runtime.

Before a provider request, `check_pre_request` uses the injected
keychain presence and stored sanitized `provider_status` verification to open
an `auth_missing` cut-off when the key is missing or the keychain is
unavailable, an `auth_rejected` cut-off when stored verification is rejected,
and no cut-off for a usable key. A pre-request cut-off never reached a
provider adapter, so it stores the intentional empty-string sentinel
`PRE_REQUEST_STOP_REASON` in the non-null `stopReason` field. Key values never
enter cut-off rows, events, errors, or snapshots.

Pause is derived only from the open `turn_cutoffs` row; a Session's stored
status remains `open | closed`, other Sessions keep running, and the snapshot
projects `SessionSnapshot {id, kind, paused, openCutoff}` for Mind and Drone
consumers. `resolve_cutoff` and `dismiss_cutoff` atomically transition only an
open row and publish the matching `turn_cutoff_resolved` or
`turn_cutoff_dismissed` Activity-visible event after commit, clearing pause;
repeated transitions are refused without an event. No production Session
runtime calls the Hub cut-off service yet; it is the public seam for the
future Session runtime.

## Resume, stamp, and renewal

One Tessik Session row equals one OMP conversation. The resume stamp is SHA-256
over canonical compact JSON of the sorted built-in tool names, the sorted
normalized host tool definitions (`name`, `description`, `parameters`, with
parameter keys canonical-sorted), the Session kind, and the raw system prompt;
the prompt hash and tool hash are also stored separately. The working directory
is a separate resume precondition: a Drone resumes only into the same worktree
and the Mind into its neutral scratch cwd.

On startup of a persisted open row, renewal classification checks kind, prompt
hash, tool hash, cwd, the combined stamp, and the native file status in
deterministic order. Kind mismatch, tool hash or stamp mismatch report tools
changed; prompt mismatch reports prompt changed; cwd mismatch reports worktree
changed; a missing file reports file missing; a corrupt file reports file
corrupt. A native file is valid only when it is a regular readable non-symlink
file whose first line is at most 64 KiB and is a one-line JSON object with
`type == "session"` and a non-empty string `id`; later lines are not inspected
for validation.

The stored native file reference has the exact shape
`sessions/<session_dir>/omp/<filename>.jsonl` with single safe relative
components. OMP's reported `sessionFile` must be an absolute native path whose
parent is that Session's `omp` directory and whose final name is a safe direct
`.jsonl` child; an existing symlink at the reported path is rejected and a file
that does not exist yet is accepted. A resume passes the resolved path with
`--resume`, runs the full open handshake, and requires OMP's reported
`sessionFile` to normalize back to the stored reference.

Any resume failure retries once as a fresh Session. A fresh renewal opens a new
Session id in the same Session directory, requires a distinct native session
file, closes the old row, and records the durable `session_renewed` event with
the renewal reason and, for a failed resume, a closed sanitized resume-failure
cause. The Session keeps its directory key across renewals. The Session ledger
and its durable Session events follow
[ADR 0002](../adr/0002-state-model-and-persistence.md); old native files and
transcripts stay outside SQLite.

## Redaction, stderr safety, and logging

Provider key values never enter argv, files, Session records, or error text.
The loaded key is registered with the shared `Redactor`, which replaces each
registered value with `[redacted]` and filters bearer tokens, API-key headers
and key-value patterns (`x-api-key`, `api-key`, `api_key`, `apikey`, `key`,
`token`, `secret`), and `sk-*` tokens. Redaction runs on host tool results,
normalized error messages, and child stderr before anything is logged or
returned.

Child stderr is read in bounded 16 KiB lines, always drained to EOF, redacted,
and logged through `tracing`. A line that exceeds the bound is drained to its
newline and replaced with the fixed marker `[overlong stderr line dropped]`;
its partial content is never logged because a truncated prefix could expose a
secret straddling the cap. Prompts, tool arguments, tool results, and raw JSONL
frames are never logged. Adapter errors are typed and payload-free, and the
OMP child's own logs live only under its isolated per-Session home.
