# Model roles, providers, and failure handling

Tessik V1 uses four fixed model role slots with explicit default assignments: `mind`, `drone`, `special_circumstances` (the independent reviewer role), and `sub_mind` (the bounded decision role). DeepSeek and z.AI API keys live only in the OS keychain and reach OMP children only as the active provider's environment variable; Sub-Mind uses an optional local System One/JEV endpoint. There is no dynamic routing, quota sensing, subscriptions, or premium escalation. Provider failures are classified only from typed adapter fields into cut-off kinds that pause the affected Session and recover through one-step Card actions. Every assistant message and every Sub-Mind call writes one usage row.

## Role slots and defaults

- The four role slots are:
  - `mind`: the Mind's persistent OMP Session.
  - `drone`: Drone OMP Sessions carrying out build/do work.
  - `special_circumstances`: Drones explicitly dispatched to review another Drone's work (the Culture-themed reviewer role).
  - `sub_mind`: the Culture-themed decision role, a bounded one-shot typed-question caller owned by `tessik-core`, not an OMP Session.
- A role assignment is `{provider, modelId, thinkingLevel?}`. `mind`, `drone`, and `special_circumstances` are OMP chat roles with providers `deepseek | zai` and a `thinkingLevel`; `sub_mind` accepts only provider `local_jev` and has no `thinkingLevel`. Unknown providers, invalid thinking levels, and cross-kind assignments fail validation.
- Defaults live in `tessik-core`; user overrides live in the Record `Settings` table under the typed key `model_roles` as sparse per-role assignments. Unset roles resolve to the built-in defaults. Overrides are global across Projects and Tasks; there are no per-Project or per-Task overrides in V1.
- Default assignments:

| Role | Provider | Model ID | Thinking level |
|---|---|---|---|
| `mind` | `deepseek` | `deepseek-v4-flash` | `high` |
| `drone` | `deepseek` | `deepseek-v4-flash` | `high` |
| `special_circumstances` | `zai` | `glm-5.3-flashx` | `high` |
| `sub_mind` | `local_jev` | `jev-1.14` | none |

- Provider defaults used when a chat role is re-pinned to the other provider are `deepseek/deepseek-v4-flash` at `high` and `zai/glm-5.3-flashx` at `high`. The Sub-Mind default model ID is `jev-1.14`; the role assignment remains editable in Settings.
- DeepSeek is the default provider for `mind` and `drone`; z.AI is the default provider for `special_circumstances`; `local_jev` is the default and only V1 provider for `sub_mind`.
- Missing or rejected keys never cause an automatic provider switch. A one-step Card action may re-pin the role explicitly.
- Changing a role assignment writes `Settings` and a compact durable event together. New Sessions use the new assignment at spawn. Running Session(s) of that role switch at the next idle boundary without interrupting an active turn: same-provider changes use RPC `set_model`/`set_thinking_level`; provider changes dispose and respawn the child with the new provider key and `--model`, resuming the native session file when stamp and cwd match, with ADR 0004's fresh-session fallback if resume fails. A switch records the persisted `model_changed` transcript event. Sub-Mind has no running Session; the next call uses the new assignment.
- Built-in default model IDs are verified by the pinned-binary contract probe in `xtask`; runtime does not query provider catalogs. A user-pinned model the pinned OMP binary rejects fails the turn as an `unknown` cut-off.

## Independent reviewer role

- A Drone dispatched with role `special_circumstances` reviews another Drone's work and must resolve to a provider different from the reviewed Drone's provider. The Drone record carries its `model_role` (`drone | special_circumstances`), and a review dispatch references the reviewed Drone (TES-14 owns the Task/Drone fields and relationship).
- If the reviewer assignment uses the same provider as the reviewed work, the Hub refuses the dispatch with typed `reviewer_provider_conflict` and no Drone starts. The recovery Card offers a one-step change to the reviewer role's provider/model; the Hub never silently switches models.
- A reviewer Drone is a first-class Drone: its own Session, isolated OMP home, provider key injection, worktree, transcript, and usage rows attributed under the reviewed Task.
- OMP subagents are not used for review. ADR 0004 fixes Drone built-in tools to `read,bash,edit,write` and injects only one provider key per child; OMP subagents would bypass those boundaries and hide usage/audit from Tessik.

## Provider credentials and key handoff

- V1 keeps one key per provider in the OS keychain under service `dev.tessik.hub`:
  - account `deepseek` for DeepSeek;
  - account `zai` for z.AI;
  - optional account `local_jev` for a bearer token required by the local JEV endpoint.
- There are no multiple accounts per provider and no secrets vault. `local_jev` is not an OMP provider and its optional bearer token is used only by the Rust Sub-Mind HTTP client.
- Non-secret status is stored in `Settings` under the typed key `provider_status` as per-provider `{verification: verified | rejected | unverified, checkedAt}`; `configured` is derived from keychain presence. Views receive only `{provider, configured, verification}` and never a key value.
- Saving a key writes it to the keychain, then the Hub verifies it with a minimal direct authenticated request to that provider from the Hub process, never through OMP. A verified response records `verified`; an authentication rejection records `rejected` without deleting the key; network or keychain-unavailable failure records `unverified` or returns a typed keychain error. A keychain-unavailable host keeps serving with that provider marked unavailable and no plaintext fallback.
- Provider keys never enter the Record, `config.toml`, argv, logs, session files, OMP `agent.db`, Card bodies, or HTTP responses. ADR 0004's per-Session key injection remains authoritative: an OMP child receives only `DEEPSEEK_API_KEY` or `ZAI_API_KEY` for the active role provider.
- A missing key for the role's selected provider produces a typed `auth_missing` cut-off before any provider request; no automatic provider switch occurs.

## Retry policy and OMP configuration

- In addition to ADR 0004's strict per-Session overlay, Tessik disables OMP's own retry and model-fallback paths (`retry.enabled: false` and model fallback disabled), and pins OMP's internal helper roles to the Session's explicit `--model` so no second model or provider is selected. OMP auto-compaction stays enabled.
- The Hub performs at most one automatic retry, only for `network_transient`, after a 2 s delay. Auth failures, rate limits, context overflow, and unknown failures get zero automatic retries and become typed cut-offs. Nothing retries into a wall.
- Sub-Mind requests have no automatic retry and never stall a caller.

## Cut-off classification, pause, and recovery

- The adapter passes raw typed fields (`stopReason`, `errorStatus`, `errorId`, `retryable`). TES-11 classifies only from those fields plus missing-key state; it never parses `errorMessage` prose.
- `errorId` is OMP's pinned bitmask; classification uses the semantic flags (`AuthFailed`/`OAuthExpiry`, `UsageLimit`, `ContextOverflow`, `Transient`/`Timeout`) and `errorStatus` (`401`/`403`, `429`). `stopReason: aborted` is a user/host abort, not a cut-off; `stopReason: length` is OMP context management, not a provider cut-off.
- Cut-off kinds and precedence:
  - `auth_missing`: selected provider key absent or keychain unavailable.
  - `auth_rejected`: `errorStatus` 401/403 or `AuthFailed`/`OAuthExpiry` flag, or a Hub key verification rejection.
  - `rate_limited`: `errorStatus` 429 or `UsageLimit` flag.
  - `context_overflow`: `ContextOverflow` flag on a failed turn.
  - `network_transient`: `Transient` or `Timeout` flag, or `retryable: true` with no more specific kind.
  - `unknown`: any other failed turn.
- A cut-off pauses only the affected Session against further turns; other Sessions keep running. The failed turn is retained, never silently resent, and a durable `turn_cutoffs` row records status `open` until resolved or dismissed. Pause is derived from an open `turn_cutoffs` row, not a new Session status.
- `turn_cutoffs` shape: `id` UUIDv7 PK, `session_id`, nullable `project_id`/`task_id`/`drone_id`, `kind`, raw typed fields (`stop_reason`, `error_status`, `error_id`, `retryable`), nullable `failed_message_id` (the user message in the normalized transcript, never duplicated into SQLite), nullable `card_id`, `status = open | resolved | dismissed`, `created_at`, nullable `resolved_at`. A partial unique index allows at most one `open` cut-off per Session. Amendment: migration `0009_turn_cutoff_context.sql` adds nullable store-only `role` and `provider` context columns (the provider CHECK admits only the chat providers `deepseek` and `zai`; rows opened before the migration keep NULL). They are not part of the wire `TurnCutoff` contract and never appear in events; key-verification recovery uses them to match an open `auth_missing` or `auth_rejected` cut-off to a verified or rejected provider by resolving the stored `role` through the current `model_roles` assignments.
- Activity records every cut-off as a durable typed event. A Card appears only when the Citizen must act. Required Card actions and plain-language wording:
  - `auth_missing`: title "Add your {provider} key"; body "Tessik can't use {provider} because no API key is saved. Add one in Settings; the unfinished turn will run again once the key is verified."; action "Open Settings" opens provider settings. Saving and verifying the key retries the paused turn once.
  - `auth_rejected`: title "Your {provider} key was rejected"; body "{provider} did not accept the saved API key. Replace it in Settings; the unfinished turn will run again once the key is verified."; action "Replace key" opens provider settings. Saving and verifying the key retries the paused turn once.
  - `rate_limited`: title "{provider} is limiting requests"; body "The provider paused new work for now. You can try the turn again, or use {otherProvider} for this role."; primary action "Try again" retries the paused turn once; secondary action "Use {otherProvider}" is offered only when the other chat provider's key is configured, re-pins the role to that provider's default model and thinking level, and retries the paused turn once.
  - `context_overflow`: OMP auto-compaction stays enabled. On a residual overflow the Hub runs one OMP `compact` then retries the failed turn once with no Card; if it still overflows, the Card title is "This conversation is too long to continue", body "Tessik could not fit the conversation into the model's context even after compacting it. Start a new conversation for this Task; the Task and its records stay.", action "Start new conversation" closes the old Session row, opens a new Session row and native file for the same Task, and retries the turn once.
  - `network_transient`: after the single automatic retry, title "Could not reach {provider}"; body "The connection to {provider} failed twice. Try the turn again when you're ready."; action "Try again".
  - `unknown`: title "{provider} could not finish this turn"; body "The provider returned an error Tessik does not recognize. Try the turn again, or check Activity for details."; action "Try again".
- Card schema and rendering belong to TES-13; TES-11 fixes the action effects (`open_provider_settings`, `retry_turn`, `use_other_provider`, `start_new_session`) and the wording above. Retrying re-submits the retained turn once without duplicating its user message in the transcript.
- Card answer resolves the `turn_cutoffs` row and emits a compact durable event in the same transaction.

## Sub-Mind contract and local JEV provider

- Sub-Mind is a bounded one-shot typed-question caller in `tessik-core`, not an OMP Session. It takes named facts and questions whose answers are closed option sets, and returns `{value, outcome: answered | abstained | failed, reason?}`. It has no tools, transcript, or Session, never throws to callers, never raises a Card, never pauses a seat, and is not part of routing.
- On any failure it returns the question's declared abstention with a typed machine reason (`no-model`, `provider_unavailable`, `timeout`, `rate_limited`, `key-rejected`, `schema`, `aborted`). A model that answers without certainty uses the question's abstention option; there is no confidence field on the interface.
- V1 supports only a local System One/JEV-compatible HTTP endpoint (OpenJEV, Kev, or self-hosted Clef); hosted TypeSafe and Gemini decision providers are not supported in V1. The Rust core calls `POST {base_url}/v1/systemone` directly, not through OMP.
- `base_url` lives in `config.toml` under `[providers.local_jev]`; the optional bearer token lives in the OS keychain under account `local_jev`; the model assignment lives in `Settings` as `{provider: local_jev, modelId: jev-1.14}`. If `base_url` is unset, Sub-Mind is unavailable and calls abstain with `no-model` or `provider_unavailable`.
- Requests are bounded to 15 seconds and a 64 KiB body cap checked before parsing, with no automatic retries. Unreachable, timeout, rate-limited, bad-schema, and oversized responses all return typed abstentions. Cancellation records `aborted`.

## Usage ledger

- `usage_events` stores one idempotent row per new OMP assistant message id per Session, and one row per Sub-Mind call. Shape:
  - `id` TEXT UUIDv7 primary key;
  - nullable `session_id` and nullable `message_id` (both set for OMP rows; both NULL for Sub-Mind rows; OMP rows unique on `(session_id, message_id)` through a partial unique index);
  - nullable `project_id`, `task_id`, `drone_id`, recorded when the caller has them;
  - `role` constrained to `mind | drone | special_circumstances | sub_mind`;
  - nullable `purpose` (Sub-Mind typed-question purpose; NULL for OMP messages);
  - `provider` (`deepseek | zai | local_jev`) and `model_id`;
  - integer `input_tokens`, `output_tokens`, `cache_read_tokens`, `cache_write_tokens`, `total_tokens`;
  - nullable integer `reasoning_tokens`, `context_tokens`;
  - nullable `cost_input_usd`, `cost_output_usd`, `cost_cache_read_usd`, `cost_cache_write_usd`, `cost_total_usd`;
  - `created_at` UTC epoch milliseconds.
- Absent cost leaves every cost column NULL, never zero. Absent reasoning/context counts stay NULL, never zero. Rows are written in the same command transaction as their compact event; no pruning exists in V1.
- The ledger is local usage record only; V1 does not poll provider quota endpoints or display quota/burn bands.

## Interfaces and events

- `tessik-contract` adds `ModelRole` (`mind | drone | special_circumstances | sub_mind`), `Provider` (`deepseek | zai | local_jev`), `RoleAssignment`, `ProviderStatus`, `CutoffKind`, `SubMindAnswer`, and Card action payloads for the four recovery effects, with fixtures.
- Required commands: set/clear a role override, save/remove/verify a provider key, save/verify/remove the local JEV endpoint key, and answer a cut-off Card action. Provider key values are write-only and never returned by a read or snapshot.
- Required durable events: model role changed, provider status changed, turn cut-off opened/resolved/dismissed, and usage recorded where compact event projection is needed. Exact naming and wire fixtures follow ADR 0002/0003 and the spec set in TES-20.
- `tessik-store` migrations add `turn_cutoffs` (with the amendment's nullable store-only `role` and `provider` context columns in `0009_turn_cutoff_context.sql`), the extended `usage_events` shape and indexes, and Settings keys `model_roles` and `provider_status`.

## Considered options

- Adding a fourth reviewer role instead of OMP subagents: accepted; OMP subagents conflict with ADR 0004's fixed Drone tool allowlist, single-provider key injection, and audited Session boundary.
- Automatic cross-provider selection or fallback when a key is missing, a reviewer has a provider conflict, or a rate limit hits: rejected; silent model or spend changes violate explicit role pins and Citizen consent, so each becomes a one-step Card action.
- Storing role assignments in `config.toml`: rejected; role overrides are editable Record settings and shared with Views, while only host-local endpoint configuration stays in `config.toml`.
- Keeping OMP's default retry and model-fallback paths: rejected; OMP defaults to up to 10 retries including usage limits and can fall back to other models, contrary to no retries into a wall and approved-model-only behavior.
- Parsing provider error prose in the adapter or Hub: rejected per ADR 0004; classification uses typed `errorId` flags, status, stop reason, and `retryable`.
- Adding a paused Session status: rejected; ADR 0002 fixes Session status to `open | closed`, so pause derives from an open `turn_cutoffs` row.
- Storing failed prompt bodies in `turn_cutoffs`: rejected; the normalized transcript already holds the user message, so SQLite keeps only its id and typed failure facts.
- A fifth hosted decision provider (TypeSafe direct or Gemini): rejected for V1; the local System One/JEV endpoint satisfies the decision role without another account/key provider or hosted egress.
- Running Sub-Mind through an OMP Session: rejected; a judgment call is one bounded typed question with no tools, transcript, or Session.
- Duplicate account slots per provider: rejected; one keychain entry per provider keeps custody, redaction, and recovery simple.
- Retrying Sub-Mind calls automatically: rejected; a decision call is fail-soft and bounded, so failures return an abstention instead of stalling.
- Treating absent usage cost or reasoning tokens as zero: rejected; `0` is a measured value, so missing values stay NULL.

## Consequences

- `tessik-core` adds role resolution/validation, the typed cut-off classifier, the retry coordinator, provider verification, Sub-Mind System One client, Card action effects, and review dispatch provider-conflict checks.
- `tessik-agent` overlay disables OMP retries/model fallback and applies live model/thinking changes; provider switches respawn and resume per ADR 0004.
- `tessik-store` adds `turn_cutoffs`, extended `usage_events`, and the two Settings keys; migrations are forward-only.
- `tessik-contract` adds the role/provider/cutoff/Sub-Mind types and Card action payloads; TS/Swift generated types and fixtures must cover every variant.
- Tests must cover: default and override resolution; every cut-off flag/status mapping and precedence; no prose parsing; OMP retry/fallback disabled in overlay; one-transient-retry-only; pause per Session via open cutoff; each Card action and wording contract; key verification states and redaction across logs/files/argv/sessions; keychain-unavailable behavior; reviewer same-provider conflict; Sub-Mind bounds/failure abstention/unconfigured endpoint; usage idempotency, nullable session/message/purpose, and NULL cost preservation; live same-provider switch versus provider-change respawn/resume.
- TES-19 must account for local JEV endpoint egress and the provider verification call in its network posture; TES-12/TES-14 must expose Drone `model_role` and review target reference; TES-13 shapes the Card bodies using the required action effects and wording.
