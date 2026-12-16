# Research: OMP integration options for a Rust host

Resolved by a read-only research subagent on 2026-12-16. Environment: `omp` v18.12.6 (`@oh-my-pi/pi-coding-agent`, Bun ≥1.3.14), `/home/dietkyle/node_modules/@oh-my-pi/pi-coding-agent`; Infinitary checkout `~/projects/infinitary-apps` for comparison; tracker INF-10..21.

## 1. Programmatic interfaces and RPC protocol

- Modes: `text | json | rpc | rpc-ui | acp` (`src/cli/args.ts:24`); `omp acp` subcommand; in-process TS SDK (`src/sdk.ts`, Bun-only).
- RPC transport (`src/modes/rpc/rpc-mode.ts`, `dist/types/modes/rpc/rpc-types.d.ts`): JSONL commands on stdin, responses/events on stdout.
- Handshake: `{type:"ready", protocolVersion:1, supportedProtocolVersions:[1,2], maxFrameBytes:1048576, maxReassembledFrameBytes:67108864}`. `negotiate_protocol {protocolVersion:2}` enables 256 KiB chunked frames (`rpc_chunk`).
- Commands: `prompt {message, images?, streamingBehavior:"steer"|"followUp"}`, `steer`, `follow_up`, `abort`, `new_session`, `open_session`, `switch_session`, `set_model`, `set_thinking_level`, `get_state`, `get_session_stats`, `get_messages`, `compact`, `set_auto_compaction`, `set_auto_retry`, `set_steering_mode`, `set_host_tools`, `set_host_uri_schemes`, `set_event_filter`, `get_subagents`, `cancel_subagent`, etc.
- Events: `AgentSessionEvent` frames — `agent_start/end`, `turn_start/end`, `message_start/update/end`, `tool_execution_start/update/end`, `auto_compaction_*`, `auto_retry_*`, `model_changed`, queue events.
- Prompt completion: `prompt_result {id, agentInvoked, status:"completed"|"aborted"|"error", error?, sessionSettled}`; `session_settled` follows when `sessionSettled:false`.
- **Approval:** no RPC approval-request frame. Approval is resolved in-process from config `tools.approvalMode` (`always-ask|always-ask-cached|write|yolo`, CLI `--approval-mode`/`--auto-approve`) and per-tool config. Without an interactive UI an approval-required tool call errors (`extensibility/extensions/wrapper.ts:428-438`). A host must run with a permissive mode or host-owned tools only, and gate elsewhere.
- Cancellation (`abort`), compaction (`compact`, `set_auto_compaction`), usage (`get_session_stats` → tokens, cost, context usage; usage also on `message_end`), persistence (JSONL session files under the profile's `sessions/`; `open_session`/`--resume`/`--session-dir`/`--restore`).
- Typed TS client `RpcClient` exists but is TS/Bun-only; the `omp` bin is a Bun script, so a Rust host spawns `omp` directly with pipes.

## 2. Host-provided tools, MCP, disabling built-ins

- **Host tools over RPC:** `set_host_tools {tools: RpcHostToolDefinition[]}` (`{name, label?, description, parameters: JSON Schema, hidden?, loadMode?, readsSkillUris?}`); OMP emits `host_tool_call {id, toolCallId, toolName, arguments}` and the host replies `host_tool_result {id, result, isError?}` (or `host_tool_update`); `host_tool_cancel` on abort. Pending calls rejected on disconnect. Host tools are auto-activated independent of the built-in tool list.
- Other tool paths: TS extensions (`pi.registerTool`), TS/JS custom-tool files in `.omp/tools/`, and native **MCP** (`mcp.json` with `mcpServers`; tools surface as `mcp__<server>_<tool>`).
- `--no-tools` sets `toolNames = []`; `--tools=a,b` is an allowlist. MCP tools under explicit `toolNames:[]` are filtered out of the initial set but MCP refresh merges them back when discovery settles — verify on the pinned binary. Host tools should survive `--no-tools`; INF-14 requires an acknowledgement + probe.

## 3. What must be TS/JS vs Rust/JSON

- **Rust/JSON:** spawning OMP, JSONL framing, prompt/steer/abort/resume, event normalization, system prompt (`--system-prompt`), tool restriction, host tool definitions, approval config YAML, profiles/env/config, `models.yml`, `mcp.json`.
- **Must be TS/JS:** extensions and hooks, custom tools in `.omp/tools/`, system-prompt Handlebars templates, the SDK.
- Consequence: stock OMP + RPC + Rust host tools fully covers the orchestrator (no TS). It covers workers for tools/events/sessions/steering, but pre-execution blocking of built-in calls needs a TS hook/extension; otherwise use config allowlists/approval mode plus post-hoc auditing.

## 4. Providers, keys, models, isolation

- Built-in catalog includes **DeepSeek** (`DEEPSEEK_API_KEY`, `https://api.deepseek.com`; `deepseek-v4-pro`, `deepseek-v4-flash`, …) and **z.AI** (`ZAI_API_KEY`, `https://api.z.ai/api/anthropic`; `glm-*`).
- Per-process isolation: `--profile <name>` → `~/.omp/profiles/<name>/agent`; `PI_CONFIG_DIR` / `PI_CODING_AGENT_DIR` overrides; `models.yml` for custom providers; credentials in the profile's `auth.json`; `--config`/`PI_CONFIG_FILES` YAML overlays; `--api-key`, `--provider`, `--model`.
- Infinitary's shipped Pi backend is embedded in-process (not OMP). Its OMP sidecar exists only as tracker specs (INF-10..21), not code.
- INF-11/12 isolation approach: per-account `0700` state root; never read `~/.omp` or ambient omp home vars; pinned binary verified by SHA-256; cleared launch env; explicit `--session-dir`.

## 5. What the Rust host must replicate (INF-10..21 checklist)

- Transport/lifecycle: one `omp --mode rpc` child per session+account, piped stdio, no PTY/shell, bounded JSONL frames, correlation ids, bounded queues, stderr to log without secrets, bounded dispose + kill tree, crash → typed failure.
- Launch: system prompt, `--no-tools` + tool allowlist for Drones, isolated state root, `--session-dir`, cwd = worktree, `--profile`.
- Events/usage: normalize OMP events into an app event union; map usage into the ledger (absent cost stays absent).
- Tools: install app tools with `set_host_tools` after open and require acknowledgement; gate host tools before execution; audit built-in tool calls from events.
- Control: steering via `steer` with a capability probe; bounds; compaction knobs.
- Failures: classify `stopReason`, `errorStatus`, `errorId` (auth, usage limit, context overflow, transient).
- Resume/retention: resume from OMP session file plus an app-owned normalized record; prompt/tool-surface hash mismatch starts a new session.
- Routing/binary shipping: pinned binary release manifest + SHA per platform; opt-in live probe of host tools under restriction, steer, framing, resume; token measurement.

## 6. Options and recommendation

| Option | TS needed | Tool/event control | Effort | Risk / fit for Rust |
|---|---|---|---|---|
| **A. Stock OMP `--mode rpc` + Rust host tools** | None | Host tools fully Rust-gated; builtins restricted by config/allowlist and audited from events | Low–medium | Medium: protocol/version churn; host-tool-under-restriction probe required; excellent Rust fit |
| **B. A + thin TS hook/extension** | ~100–300 lines | Full pre-call blocking of builtins via `tool_call` hook | Medium | Extra moving part; isolates the only TS |
| **C. Stock OMP + Rust MCP server** | None | MCP tools only; no pre-call gate on builtins | Low–medium | More moving parts than A, no better control |
| **D. Fork/embed OMP or TS SDK** | All orchestration in TS | Maximum | High | Poor for Rust core |
| **E. `omp acp`** | None | ACP JSON-RPC; no host-owned tools except MCP | Low | Less expressive than RPC |

**Recommendation:** **Option A** — spawn the pinned `omp` binary in `--mode rpc` from Rust, host tools via `set_host_tools`, orchestrator with `--no-tools` + Rust host tools, workers with `--tools read,bash,edit,write`/allowlist, per-account profiles, explicit session dirs, capability probe at startup, pinned SHA per platform. Add a single reviewed TS hook later only if hard pre-call gating of built-ins becomes necessary.

**Decision (2026-12-16):** Option A accepted. Orchestrator = OMP session with `--no-tools` and app-owned tools via `set_host_tools`; Drones = OMP sessions with built-in coding tools; wire the seam so a thin TS hook can be added later without redesign.
