# OMP runtime adapter contract

Tessik's `tessik-agent` seam owns every OMP child process. One pinned standalone `omp` binary per supported target is verified before spawn; one `omp --mode rpc` child serves one Session in an isolated per-Session home; host tools execute in Rust through the core gate; OMP raw events never leave the adapter and are normalized into one contract event union for live streams and the app-owned transcript.

## Binary ownership and verification

- `resources/omp/manifest.json` pins one OMP version, per-target URLs and SHA-256 hashes, and the probed capability flags. Supported targets are Linux x64 and arm64, macOS arm64 and x64, and Windows x64. Unsupported platforms and architectures refuse the OMP runtime with a typed error.
- Tessik ships one compiled standalone `omp` binary per supported target. No Bun runtime is shipped and `omp` is never installed from npm at runtime.
- Resolution follows TES-7: `TESSIK_OMP_BIN` (still hash-verified when the manifest has an entry) then `<TESSIK_HOME>/omp/<version>/omp` then the bundled resource path next to the Hub binary. There is no `PATH` or ambient installation fallback.
- Before first spawn the resolver verifies a regular executable file owned by the current user, not group- or world-writable, whose SHA-256 matches the manifest entry. Missing, unreadable, non-executable, wrong-owner, writable-by-others, checksum-mismatched, or unsupported targets return named typed errors and refuse spawn.
- Updates arrive only with a Hub release. OMP's self-update is never invoked and the binary version follows the pinned manifest. The startup probe verifies `omp --version` prints `omp/<pinned version>`.

## Launch, isolation, and key handoff

- One child process serves one Session. Spawn uses piped stdin/stdout/stderr, no PTY, and no shell. Shutdown and teardown kill the entire process tree (Unix process group, Windows Job Object).
- Each Session gets its own OMP home at `<TESSIK_HOME>/omp/sessions/<sessionId>/home` with `0700` permissions. The child launches with a cleared environment, `HOME` set to that directory, `PI_CODING_AGENT_DIR` under it, `PI_CONFIG_DIR=.omp`, and no inherited `OMP_*`, `PI_*`, XDG, proxy, telemetry, auth-broker, or provider key variables.
- Provider keys stay in the OS keychain. For each Session the Hub reads only the key for the selected role provider and injects it as `DEEPSEEK_API_KEY` or `ZAI_API_KEY` into the child environment. Keys are never written to disk, passed in argv, logged, or stored in OMP's `agent.db`.
- The minimal preserved environment is `PATH`, locale, `TMPDIR`, and `SSH_AUTH_SOCK`, plus host-supplied git author/committer identity and delivery environment. Drones do not inherit user dotfiles; the host supplies git identity and owns forge credentials.
- Native OMP session files live under `<TESSIK_HOME>/sessions/<sessionId>/omp` via an explicit `--session-dir`. Mind uses a neutral scratch cwd inside its isolated home; a Drone uses its worktree cwd.
- The system prompt is written per Session to a `0600` file under the isolated home and passed by path with `--system-prompt`, replacing OMP's default prompt. No Handlebars templates or app-authored TypeScript prompts exist in V1.
- Launch arguments are fixed: `omp --mode rpc --no-ui --cwd <dir> --session-dir <dir> --system-prompt <file> --model <provider/model> --thinking <level> --approval-mode yolo --no-extensions --no-skills --no-rules --no-lsp --no-pty --config <overlay>`, plus `--resume <native file>` when resuming. Mind uses `--no-tools`; Drone uses `--tools read,bash,edit,write`.
- The strict per-Session config overlay sets `marketplace.autoUpdate: off`, `mcp.enableProjectConfig: false`, `telemetry.otlpExportEnabled: false`, disables skill/extension discovery and ambient capability providers (`native`, `claude`, `codex`, `agents`, `agents-md`, `claude-md`, `mcp-json`, plugins, and foreign provider roots), and leaves model providers enabled.
- Open risk for TES-19: non-interactive OMP unconditionally calls `modelRegistry.refreshInBackground()` with no supported disable switch. The adapter always passes an explicit `--model provider/id` and never depends on catalog refresh; TES-19 owns the egress posture for this network path.

## RPC handshake, framing, and lifecycle

- A child must emit `ready` within 10 s with `protocolVersion == 1` and `supportedProtocolVersions` containing 2. The host sends `negotiate_protocol {protocolVersion: 2}` and requires the success response; otherwise the Session fails with a typed protocol error and the child is disposed.
- Protocol v2 is mandatory. The adapter enforces a 1 MiB individual frame cap and a 64 MiB reassembled cap via `rpc_chunk` reassembly on stdout. Host-to-OMP commands are single JSONL lines capped at 1 MiB because OMP does not reassemble inbound chunks; large prompts or system prompts travel via files and launch arguments, never stdin.
- Every host command carries a monotonic correlation id. Control command acknowledgements (`negotiate_protocol`, `get_state`, `set_host_tools`) time out after 10 s; `abort` acknowledgement times out after 5 s.
- Outbound commands use a bounded queue of 64 entries. Inbound events use a bounded queue with an 8 MiB or 1024-frame high-water mark; the adapter pauses child stdout for backpressure and resumes it below the low-water mark.
- Malformed JSON, invalid chunk reassembly, or an `rpc_frame_error` is a typed framing failure that fails the active turn or open handshake and restarts or disposes that child. Unknown additive frame types are logged without payloads and skipped.
- One child is spawned lazily on the first prompt or dispatch of an open Session. Mind's child stays alive for the Hub lifetime with no idle reaping and is disposed only on Hub shutdown or replacement after a crash. A Drone's child stays alive while the Drone is `running` or `idle` and is disposed when the Drone leaves those states, when its Task ends, and on Hub shutdown.
- A child crash fails only the active turn and Session with a typed `process_exited` event, never the Hub or another Session. The next prompt spawns a fresh process and resumes the same native file when the stamp and cwd match. Hub startup marks stale running Sessions and Drones interrupted per ADR 0002 and starts no children until needed.
- Graceful dispose optionally sends `abort`, closes stdin, waits 5 s, then kills the process tree and waits 2 s more before reporting a leftover-process warning. Hub shutdown disposes all children in parallel within one bounded window.

## Open handshake, host tools, and capability probe

- Every Session open runs: `ready` and v2 negotiation, then `get_state` and verifies `dumpTools` matches the expected built-in surface (empty for Mind, exactly `read`, `bash`, `edit`, `write` for Drone), then `set_host_tools` with the complete core-supplied definitions for both Mind and Drones, then requires the returned `toolNames` to equal the requested names exactly, then re-runs `get_state` and requires every requested active host tool in `dumpTools` with a matching canonical schema hash.
- Any missing tool, unexpected built-in, timeout, or schema mismatch fails closed with a typed `CapabilityMismatch` error and disposes the child before any prompt is sent.
- `set_host_tools` replaces the whole host tool map, so every call sends the complete current definition set.
- Host tool calls are correlated by OMP's `host_tool_call.id`, not `toolCallId`. Calls dispatch to a Rust `HostToolHandler` seam that always runs the core gate before the handler executes. Each Session allows at most 32 pending calls and 30 s per call.
- Host results send `host_tool_result` with a single text content block containing the serialized result, or plain refusal/error text with `isError: true`. Secrets never enter results or logs.
- OMP `host_tool_cancel`, turn abort, Session dispose, or child exit cancels or drops pending calls; late results for unknown ids are ignored.
- At Hub startup one cached scratch probe per manifest SHA spawns OMP with explicit `--model` and no credentials in a temporary isolated home. It verifies `ready`, v2 negotiation, `get_state`, `set_host_tools` under `--no-tools`, exact `toolNames` acknowledgement, and `dumpTools` visibility. Failure marks the OMP runtime unavailable with a typed error while the Hub keeps serving.
- Steering capability is not probed per spawn because OMP acknowledges idle `steer` without proving mid-turn steering. The opt-in pinned-binary contract probe uses a local `auth: none` OpenAI-compatible stub provider to measure native mid-turn steer support with no real sign-in, and records the capability in the manifest's probed flags. At runtime the adapter sends `steer` only when that flag is true; otherwise it queues `follow_up` honestly, and an undelivered steer is returned to its owner.

## Session directories, transcript, and normalized wire events

- Native OMP JSONL lives under `<TESSIK_HOME>/sessions/<sessionId>/omp`. The app-owned normalized transcript is an append-only JSONL file at `<TESSIK_HOME>/sessions/<sessionId>/transcript.jsonl`. Directories are `0700` and files are `0600`.
- SQLite stores Session metadata, compact domain events, and `usage_events` only. Raw token deltas and transcript entries never enter `hub.db`.
- One `SessionEvent` payload union in `tessik-contract` serves both ephemeral WS `stream` payloads and persisted transcript entries, using adjacent `{type, content}` tagging and camelCase fields.
- Persisted transcript variants: `user_message {messageId, text, steering}`, `assistant_message {messageId, blocks, stopReason, usage?}`, `tool_call_started {toolCallId, toolName, argumentsJson, origin}`, `tool_call_finished {toolCallId, toolName, isError, resultJson, truncated}`, `turn_failed {messageId?, stopReason, errorStatus?, errorId?, retryable?, errorMessage?}`, `context_compacted {reason?, action?, tokensBefore?, tokensAfter?}`, `model_changed {provider, modelId, thinkingLevel?}`, and `notice {level, message}`. `thinkingLevel` is omitted when absent; OMP's optional raw `thinkingLevel` string is parsed through the closed contract set (invalid values become absent), and host-applied model or thinking switches record the final thinking level. Assistant blocks are text or thinking blocks.
- Live-only stream variants: `assistant_delta {messageId, delta}`, `thinking_delta {messageId, delta}`, `steering_updated {queuedSteering, queuedFollowUp, liveSteered}`, `session_status {state}` with states `idle`, `busy`, `compacting`, `exited`, and `process_exited {exitCode?}` where `exitCode` is omitted when the child terminated without an exit code. The first payload after `subscribe_stream` is `session_snapshot {state, activeMessage?, pendingTools}` so a mid-turn subscriber starts from current state.
- `argumentsJson` and `resultJson` are JSON strings capped at 256 KiB each; over-cap content is replaced with a typed truncated marker and `truncated: true`. `errorMessage` is capped at 4 KiB and redacted.
- Usage arrives on assistant `message_end` events. The adapter writes one `usage_event` per new OMP message id per Session with token fields and cost only when OMP reports it; absent cost stays absent, never zero.
- Failure events carry raw typed fields (`stopReason`, `errorStatus`, `errorId`, `retryable`). TES-11 owns cut-off classification, retry policy, and card wording; the adapter never classifies from prose.

## Resume, stamp, and renewal

- One Tessik Session row equals one OMP conversation. The contract stamp is SHA-256 over the canonical system prompt content, the sorted active tool surface (built-in allowlist plus host tool names, descriptions, and parameter schemas), and the Session kind.
- cwd is a separate resume precondition: a Drone resumes only into the same worktree; a Mind resumes into its neutral scratch cwd.
- On open or resume, if the stored native file exists and stamp and cwd match, the child starts with `--resume <path>`. Otherwise a new native session file starts in the same session directory, the old Session row closes, a new Session row is created with the new stamp, and a typed `session_renewed` domain event records the reason (`prompt_changed`, `tools_changed`, `worktree_changed`, `file_missing`, `file_corrupt`, or `context_overflow` for the ADR 0005 "Start new conversation" reset).
- A failed resume retries once as a fresh session and records the reason. Old native files and transcripts stay under ADR 0002 retention until explicit purge.

## Approval, built-in tools, audit, and hook seam

- Mind launches with `--no-tools` plus host tools only. Drone launches with the exact built-in allowlist `read`, `bash`, `edit`, `write` plus host tools.
- Children launch with `--approval-mode yolo` because headless RPC has no interactive approval path and stricter modes error or deny rather than ask. Safety relies on the fixed allowlist, the Rust gate for host tools, worktree isolation, and event audit.
- Every built-in `tool_execution_start`, `tool_execution_update`, and `tool_execution_end` event is normalized and audited. Bash command and result and edit change facts are recorded when OMP reports them; absent fields are omitted rather than guessed.
- V1 has no pre-call blocking of OMP built-in tool calls. `tessik-agent` exposes a `ToolPolicy` seam and an unused optional extra-extension launch hook so one reviewed TypeScript hook can add pre-call gating later without changing the contract or core design.

## Logging, redaction, and failure boundary

- OMP stderr is read in bounded 16 KiB lines and logged through `tracing`. Loaded provider key values are replaced with `[redacted]`, and bearer or API-key header patterns are filtered.
- Prompts, tool arguments, tool results, and raw JSONL frames are never logged. OMP's own logs live only under the isolated per-Session home. Hub logs rotate by size and count outside the database.
- Adapter-level failures are typed: binary resolution failure, handshake timeout, protocol unsupported, framing failure, capability mismatch, process exited, command timeout, and host tool timeout or cancellation. Provider failures expose only the typed message fields owned by TES-11.
- TES-10 owns the Rust runtime seam and normalized session event schema. TES-11 owns model roles, provider keys, failure handling, and cut-off behavior; TES-12 owns the Mind tool catalog; TES-13 owns card/evidence schema; TES-14 owns Task, Drone, and worktree lifecycle; TES-19 owns overall egress and security posture.

## Considered options

- Shipping Bun plus the npm `omp` script: rejected; adds a second runtime to package, sign, and update, and compiled standalone binaries already exist per target.
- `PATH` or ambient `~/.omp` fallback: rejected; breaks pinning, reproducibility, and isolation.
- Keeping the real user `HOME` with only `PI_CODING_AGENT_DIR` overridden: rejected; OMP still reads `$HOME/.env`, `~/.agent`/`~/.agents`, and `~/.omp` config-root state such as auth-broker tokens and plugins.
- Per-Hub shared OMP home: rejected; concurrent children would share SQLite/config state and cross-Session bleed risk outweighs duplicate cache cost.
- Passing keys with `--api-key` or OMP's `agent.db`/login flow: rejected; argv leaks keys to process listings, and storing keys in OMP would duplicate the OS keychain outside its custody.
- Accepting RPC v1 with graceful fallback: rejected; v1 compacts or rejects oversized frames, while the pinned binary supports mandatory v2 and a failed negotiation is clearer than silent truncation.
- Probing steer by sending an idle `steer`: rejected; OMP always acknowledges it and it starts a turn, so idle acknowledgement proves nothing about mid-turn steering.
- Stricter OMP approval modes: rejected; headless RPC has no interactive approval UI, so `always-ask`/`write` would fail or deny tool calls rather than ask the host.
- Persisting token deltas or transcripts in SQLite: rejected; bloats WAL/hub.db and duplicates raw OMP JSONL, while message-level JSONL transcripts serve paging and reconnect resync.
- Keeping one Session row across prompt/tool changes: rejected; a stale prompt or missing tool must never be resumed silently, and closing/opening rows keeps one Session equal to one OMP conversation.
- One shared state root per provider instead of per Session: rejected; OMP state is process-global and concurrent processes would contend on shared agent SQLite/config state.

## Consequences

- `xtask` helpers must maintain the manifest, verify target hashes, and run the opt-in pinned-binary contract probe; the default test suite uses a scripted RPC stand-in and never spawns OMP.
- `tessik-contract` gains the normalized `SessionEvent` union and fixtures; `web` and `ios` generated types and round-trip tests must cover every variant and truncation/usage case.
- The Hub must expose a `HostToolHandler`/`ToolPolicy` seam, a bounded per-Session stdout reader with backpressure, and a process-tree wrapper for dispose.
- Isolated per-Session homes duplicate OMP caches and model catalog state; the cost is accepted for isolation and SQLite safety and can be reduced with a shared read-only cache later if needed.
- Drones lose user dotfiles and credential helpers; the host supplies git author/committer identity and owns forge delivery credentials, so Drone bash remains worktree-local.
- TES-19 must account for OMP's unconditional background model-catalog refresh in its egress posture; TES-10 does not rely on it.
- Implementers must test permissions (`0700`/`0600`), env sanitization, redaction, host-tool install/verification, framing limits, dispose/kill-tree behavior, resume stamp mismatch renewal, and wire fixtures before relying on a pinned binary.
