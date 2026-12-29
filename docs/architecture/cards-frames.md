# Cards and frames

A Card is the durable item addressed to the Citizen: a decision when it
carries actions, or a note when it does not. Cards are stored in the Hub's
Record, rendered by trusted host chrome, and carry an immutable freeform body
that renders only inside an opaque sandboxed frame. This page describes the
implemented Card model, frame containment, bridge protocol, and authoring
gates. Decisions live in [ADR 0006](../adr/0006-cards-evidence-and-rendering-contract.md),
[ADR 0009](../adr/0009-desktop-app-and-shared-design-system.md), and
[ADR 0011](../adr/0011-security-secrets-and-local-only-posture.md); persistence
details live in [Store and events](store-events.md) and the
[Glossary](../../GLOSSARY.md) defines the vocabulary.

## Card model

The contract defines one Card shape in
`crates/tessik-contract/src/card.rs`. A Card has no `kind` field: non-empty
`actions` make a decision and an empty action list makes a note. The host
derives the presentation from `actions` and `author`.

- Identity and scope: `id`, nullable `projectId`, `taskId`, `droneId`, and
  `sessionId` references, plus `author` (`mind`, `drone`, or `host`), `title`,
  `status` (`open`, `answered`, or `withdrawn`), and `currentRevisionId`.
- Content: `actions`, optional typed `evidence`, and the current revision
  reference. The freeform body lives only in the immutable Card revision and
  is fetched through the revision endpoint; it never rides on the Card,
  snapshot, or event wire frames.
- Lifecycle: `readAt`, `answeredAt`, `withdrawnAt`, `createdAt`, and
  `updatedAt`. Unread is derived from an absent `readAt`.

Card snapshots omit the body and the narrative evidence text; they carry only
structured evidence picture references and check rows.

### Bounds

Numeric bounds live once as `tessik-contract` constants and are covered by
shared fixtures;
[ADR 0006](../adr/0006-cards-evidence-and-rendering-contract.md) owns the Card
and frame limits. The implemented constants cover body size
(`CARD_BODY_MAX_BYTES`, 65,536 bytes), title length (200 characters), action
label length (120 characters), actions per decision (4), evidence pictures
(12), evidence check rows (32), evidence text fields (4,096 bytes), thread
message body (`CARD_MESSAGE_BODY_MAX_BYTES`, 8,192 bytes), hashed inline body
scripts (32), named body questions (64), bridge value size (4,096 bytes),
expand state size (4,096 bytes), mounted Card frames
(`CARD_MOUNTED_FRAMES_MAX`, 8), and effect failure message size
(`CARD_EFFECT_ERROR_MAX_BYTES`, 1,024 bytes).

### Actions and effects

An action is `{id, label, default?, danger?, declines?, effect?}`. Action ids
are opaque labels with no host semantics; labels are bounded plain text that
refuse control characters. A decision carries 1 to 4 actions with exactly one
`default: true`; `danger` styles a destructive choice, `declines` marks the
author's own decline option, and notes are never answerable
([ADR 0006](../adr/0006-cards-evidence-and-rendering-contract.md)).

`CardEffect` is the closed, payload-carrying typed union in
`crates/tessik-contract/src/card.rs` (it is not `Copy`);
[ADR 0005](../adr/0005-model-roles-providers-and-failure-handling.md) owns the
four cut-off recovery effects and their typed payload structs:
`open_provider_settings` (`CardEffectOpenProviderSettings { provider }`),
`retry_turn` (`CardEffectRetryTurn { cutoffId }`), `use_other_provider`
(`CardEffectUseOtherProvider { targetRole, provider, cutoffId }`, with
nullable `cutoffId`), and `start_new_session`
(`CardEffectStartNewSession { cutoffId }`). A null `cutoffId` encodes as
explicit JSON `null` and means role-override-only re-pinning with no
paused-turn retry, linking no cut-off. The wire layer decodes a null cutoff
for any `targetRole`, but the core effect gate accepts a null cutoff only
for `special_circumstances` and refuses it for other target roles. The wire
shape
is `{type, content}` with a snake_case effect `type` and camelCase payload
fields; `provider` and `targetRole` use the contract wire values (`deepseek`,
`zai`; `mind`, `drone`, `special_circumstances`), while Citizen-visible Card
prose uses the display names `DeepSeek` and `z.AI`. Unknown effect kinds are
refused on decode and at authoring. Effect-bearing actions are allowed only on
host-authored Cards, including the Hub's cut-off recovery Cards; Mind- and
Drone-authored Cards declare only effect-free replies and are refused when
they attempt an effect. The host dispatches on the typed effect kind and its
payload, never on the action id.

The Hub cut-off service emits host-authored recovery Cards carrying these
effects for all six cut-off kinds with the exact ADR 0005 titles, bodies,
action labels, and defaults; see
[Hub API](hub-api.md#turn-cut-offs). The pure typed effect gate in
`crates/tessik-core/src/card_effect.rs` (`plan_card_effect` with
`CardEffectHostFacts` and `CardEffectExecutionPlan`) re-validates every
precondition against current Record facts before any mutation, and the host
dispatches on the typed effect variant and payload, never on the action id.

Effect execution is atomic with the Card answer. `retry_turn` requires the
linked open cut-off and resolves it with `turn_cutoff_resolved`;
`use_other_provider` requires the other provider key to be configured and the
typed assignment to match that provider's default, re-pins the target role to
the other provider's default model and thinking level, writes the sparse role
override and `model_role_changed`, and resolves the linked cut-off; an effect
with a null `cutoffId` resolves no cut-off and emits no cut-off event;
`start_new_session` requires fresh Session and native-file facts reserved
without spawning an OMP child, closes the previous Session and opens the new
one with `session_renewed` reason `context_overflow`, and dismisses the linked
cut-off; on success, `open_provider_settings` records `effect_succeeded` on the
Card, leaves the cut-off open with no cut-off transition event, and performs no
post-commit external host work; the View or host chrome opens provider
settings from the Card action. A failed effect precondition
or host failure still commits the Card answer and stores `effect_failed`
atomically while leaving current cut-offs, role overrides, and Sessions
unchanged. External post-commit host work executes its committed plan once
after commit; a publication failure still returns to the caller but does not
suppress execution of the committed plan. Receipt replay returns the stored
result and never re-executes the plan, including on conflict, reopen, or
restart. Dismissals (`turn_cutoff_dismissed`) commit atomically when a Card
linked to an open cut-off is withdrawn, when a revision supersedes a Card so
no action still references the cut-off (`card_actions_reference_cutoff`),
when the owning Session is renewed (closing the previous Session row without
retry), and as part of `start_new_session`. Provider key verification
recovers auth cut-offs outside Card answers: saving or verifying a key that
completes `verified` retries the paused turn behind one open `auth_missing`
or `auth_rejected` cut-off for that provider once and resolves it with
`turn_cutoff_resolved`; a `rejected` result does not retry and instead
updates the matching open auth cut-off to kind `auth_rejected`, revising the
open Card with the matching wording (`card_revised`) or emitting a new host
Card (`card_created`) when the prior Card was answered. An `unverified`
result does not retry.

The null-cutoff form serves the Special Circumstances provider-conflict
recovery path defined in
[ADR 0005](../adr/0005-model-roles-providers-and-failure-handling.md): when a
`special_circumstances` review would resolve to the same provider as the
reviewed Drone's recorded active provider, the pure `tessik-core` decision
refuses with typed code `reviewer_provider_conflict`, mutates no Drone,
worktree, Task, or Session row, and the Hub never switches providers
silently. Its recovery Card offers a one-step change of the reviewer role's
provider/model through `use_other_provider` with `targetRole:
special_circumstances` and a null `cutoffId`; answering changes the role
override only, transitions no cut-off, and never starts a Drone. The
other-provider action is offered only when the other chat provider's key is
configured; otherwise the Card opens provider settings for that other chat
provider so the Citizen can add the missing key. A Special Circumstances
provider with no other chat provider (local JEV) has no answerable
recovery: authoring fails closed with the typed code
`provider_conflict_non_chat_provider`, the Hub maps the error to
`TurnCutoffError::ProviderConflictCard`, and no Card is emitted; the Card
never opens provider settings for the conflicting provider. The seam is
explicit: `tessik-core` owns the pure `reviewer_provider_conflict` decision
and this fail-closed refusal; the Hub's `emit_provider_conflict_card`
consumes the decision, emitting nothing when the providers differ and
committing the recovery Card on conflict. The role override itself commits
through the ordinary Card-answer transaction when the Citizen answers. This
path neither starts nor gates a Drone.

### Evidence

A Card may carry one typed `evidence` object with the required bounded
narrative fields `whatChanged`, `verified`, `risk`, and `notDone`, ordered
`before` and `after` picture references, and bounded check rows. Pictures
reference artifacts by id only; `isNew` is allowed only on an after picture
and `alt` is required. Check status is one of `passed`, `failed`, `skipped`,
`running`, or `unknown`; evidence check rows are allowed only on host-authored
Cards. Check facts are keyed to one commit SHA and carry a closed source
(`local` or `github`). Recorded check facts project into Card check rows in
deterministic order.

### Authoring and revisions

Authoring input uses strict schemas in `tessik-contract` with
`deny_unknown_fields`; `parse_card_authoring_json` in
`crates/tessik-core/src/card.rs` rejects unknown top-level, action, effect,
evidence, picture, and check fields, missing required fields, and unknown
effect kinds before semantic validation. The host stamps the author from
`CardAuthorScope` (`Host`, `Mind`, or `Drone { task_id, drone_id }`), never
from caller input. A Drone-authored Card must match its stamped Task and
Drone scope. Entity ids are UUIDv7 generated by the host; every Card begins at
revision number 1 with the body SHA-256 recorded.

Card body validation lives in `crates/tessik-core/src/card_body.rs`. It
enforces the body size cap, normalizes CRLF and lone CR to LF for HTML
preprocessing while the authored body is stored verbatim, records SHA-256
hashes of static inline JavaScript scripts in document order, refuses more
than 32 inline scripts, permits only inline raster `data:` images (PNG, JPEG,
GIF, WebP), and refuses external media or resource references.

Updating an open Card creates a new immutable revision through `revise_card`:
the Card must be open and the actor must match the Card's stamped author and
Drone scope. Omitted fields retain current title, actions, body, and evidence;
body changes apply the same media and script policy; a revision never edits a
prior revision row. The store assigns the monotonic revision number. Answered
and withdrawn Cards freeze completely and accept no revisions, resolutions,
or other mutations except read state.

### Resolution, threads, and read state

`plan_card_answer` validates that the Card is open, is not a note, carries the
requested action on its current revision, and that any effect-bearing action
comes from host chrome on a host-authored Card. Collected answers are bounded
by count, unique names, 128-byte names, and 4,096-byte values. A resolution
result must match the planned effect and its full payload: `reply_choice` for
effect-free actions, or `effect_succeeded` / `effect_failed` carrying the same
effect. A failed effect message must be non-empty and at most 1,024 bytes.

`Store::answer_card` is one writer transaction that re-validates the Card is
open, the action belongs to the current revision, its source is host chrome
for a host-authored effect-bearing action, and the typed effect gate holds
against current Record facts and supplied host facts. The same transaction
records the immutable `card_resolutions` row with its `reply_choice`,
`effect_succeeded`, or `effect_failed` result, sets `answeredAt`, emits
`card_answered` plus the effect's state events, applies the cut-off
transition or dismissal, role override and `model_role_changed`, or Session
close/open with `session_renewed` and `turn_cutoff_dismissed`, inserts a Wake
for an agent author, and stores the command receipt. A failed effect
precondition or host failure stores `effect_failed` atomically with no
cut-off, role, or Session mutation. The first resolution wins: repeating the
same command id returns the stored result with no events, effect
re-execution, or external work, and a different later answer against an
answered or withdrawn Card is refused as a conflict. Pre-commit host
effect handling, post-commit external execution, and the fail-closed
`UnavailableHostEffectHandler` / `UnavailableHostEffectExecutor` wiring are
owned by [Hub API](hub-api.md#commands-and-receipts).

A Card thread holds immutable messages (`card_messages`). Replies never
resolve or answer a Card, may be appended to open, answered, or withdrawn
Cards, and are bounded to a non-empty body of at most 8,192 bytes. A View
reply is authored as host; an agent reply requires a Mind or Drone author
matching the Card's author identity and Drone scope. Thread pages are ordered
by creation and message id.

`mark_card_read` sets `readAt` once; read state is global to the Hub,
monotonic, and quiet in Activity. Unread is derived from an absent `readAt`.

### Wakes and events

When a Card authored by the Mind or a Drone is answered or receives a thread
reply, the store inserts a durable pending Wake in the same transaction. An
answered Wake is addressed to `mind` or `drone` and carries the Card,
revision, action, resolution, answers, and effect result. A replied Wake
carries the Card, message id, and reply author. Host-authored Cards create no
Card Wake. `wakes_for_card` reads Wakes in deterministic creation and id
order.

Each Card mutation writes a compact durable Event with entity references and
no body, actions, evidence narrative, or message text:

- `card_created` and `card_revised`: `cardId`, `revisionId`, `title`,
  `status`.
- `card_answered`: `cardId`, `revisionId`, `actionId`, `resolutionId`,
  `status`.
- `card_withdrawn`: `cardId`, `revisionId`, `title`, `status`.
- `card_replied`: `cardId`, `messageId`, `status`.
- `card_read`: `cardId`, `status`.

The contract declares the Activity-visible subset once; it is owned by
[Store and events](store-events.md#durable-events). Reads, revisions, and
replies remain durable for sync and timelines but stay out of Activity.

### Card loopback API

Card read routes, Card commands, and their receipt and effect-failure behavior
are owned by [Hub API](hub-api.md#routes) and
[Hub API](hub-api.md#commands-and-receipts).

## Host tool gates and authoring authority

The pure host-tool gate in `crates/tessik-core/src/host_tool.rs` runs before
any handler side effect. `authorize_host_tool_call` requires a non-empty call
id and tool name. For a Drone scope it requires non-empty stamped Task and
Drone ids, restricts the tool to the closed
`DRONE_HOST_TOOL_NAMES` set (`read_guidance`, `emit_card`, `revise_card`,
`withdraw_card`, `reply_to_card`, `submit_report`), and recursively validates
any scope arguments: `taskId` and `droneId` must equal the stamped scope, and
snake_case aliases are refused. Mind calls receive structural validation at
this gate; the Mind catalog lives in its handlers. `dispatch_host_tool` always
runs the gate, then the optional `ToolPolicy` seam (unused in the V1
configuration), then the handler; the handler trait has no overridable
dispatch path.

Card authoring through the host tools uses the same strict `CardAuthoring`
schema and core validation as `emit_card`, `revise_card`, `withdraw_card`,
and `reply_to_card`. The gate establishes the Session's stamped scope, and the
Card validator enforces author identity, Drone scope, the host-only effect
gate, and the host-only evidence-check gate. ADR 0007 and ADR 0008 define the
Mind and Drone authority boundaries.

## Frame containment

Host chrome is trusted and owns every effect-bearing action, evidence view,
artifact viewer, and lifecycle control. The freeform Card body renders
verbatim only in an opaque sandbox: `<iframe sandbox="allow-scripts">`, never
`allow-same-origin` and no other sandbox token. There is no HTML sanitizer
boundary. Shared containment constants live in
`crates/tessik-contract/src/frame.rs`.

The frame CSP is built once in `crates/tessik-core/src/frame.rs`:

- `default-src 'none'`
- `script-src` containing only SHA-256 sources for the pinned bridge and the
  body's own inline scripts, in order with exact duplicates removed
- `style-src 'unsafe-inline'`
- `img-src data:`
- `font-src tessik-frame://fonts`
- `base-uri 'none'` and `form-action 'none'`

No `'unsafe-inline'` script source, `'unsafe-eval'`, `'strict-dynamic'`,
`'self'`, `http:`, `https:`, `ws:`, or `wss:` source is emitted. The parent
app CSP restricts `frame-src` to `http://127.0.0.1:*` so only per-card
loopback listeners can be embedded. Body scripts are hashed after HTML input
normalization (CRLF and lone CR to LF); external script references, event
handler attributes, and dynamically injected scripts do not run under the CSP.
The frame has no network, storage, parent DOM, filesystem, or Tauri IPC
access.

Document assembly is pure and fail-closed:

- `assemble_data_document` accepts a body with no inline scripts, pins only
  the bridge hash, and renders the full HTML document with a narrowing meta
  CSP and the `tessik-document-id` meta tag.
- `assemble_scripted_document` hashes every body inline script, pre-marks
  executable inline scripts as held (type="text/x-tessik-held" plus original
  type attributes) so the host can release them on activation, and pins the
  bridge hash followed by the body script hashes. The document embeds the
  static host stylesheet, the inline bridge script, and the body.

The host-owned `tessik-frame://` scheme resolver in core allows `GET` only.
`tessik-frame://runtime/bridge.js` serves the bundled bridge with a JavaScript
content type and `nosniff`. `tessik-frame://fonts/<name>.woff2` serves only
bundled font names in the caller-supplied allowlist, matching lowercase
`[a-z0-9-]`, with `nosniff` and `Access-Control-Allow-Origin: *`. Hosts,
paths, queries, fragments, userinfo, ports, traversal segments, and other
methods are refused.

## Bridge protocol and hash pinning

The bridge channel is one closed typed `postMessage` protocol defined in
`crates/tessik-contract/src/bridge.rs`. Every envelope is
`{type, content}` with a snake_case lifecycle tag and variant payload. The
contract defines 17 envelopes across lifecycle (`ready`, `init`, `theme`,
`resize`, `activate`, `ping`, `pong`), a host-requested `collect` and child
response, effect-free action raising, one-shot text reads, expand requests,
host-performed find page and marks, trusted native key offers, and host
opener requests. `BridgeDirection` declares which side may send each
envelope.

`validate_bridge_envelope` and `parse_bridge_envelope_strict` enforce shared
bounds and strict schemas: non-empty bounded document ids, control names,
request ids, action ids, and target ids; protocol major compatibility on
`ready`; a bounded declared surface (action ids, questions, reads, expand
parts, opener artifacts, opener links, draft insertion); answers and drafts
keyed by declared question names with unique names and value caps; bounded
find pages, marks, key offers, expansion state, and opener requests; and safe
HTTP(S) URLs for external-link openers. Wire decoding remains
forward-compatible and ignores unknown fields, while the strict parser refuses
unknown fields anywhere. The parent accepts child messages only from its own
frame and the current document id; frames never receive effect-bearing action
ids, secrets, or another Card's data, and host openers run only on a Citizen
press.

The bridge runtime source is the inline bundle
`resources/bridge/bridge.js`. It is not hand-edited in generated outputs:
`cargo xtask gen` emits the pinned artifacts listed in
[Workspace architecture](workspace.md), including
`crates/tessik-core/src/bridge_generated.rs` with `FRAME_BRIDGE_SCRIPT` and
`FRAME_BRIDGE_SHA256`, the TypeScript bridge module and constants, and the
Swift bridge bundle. `cargo xtask check-gen` fails on drift, and
`crates/tessik-core/build.rs` recomputes the bundle SHA-256 at build time and
fails the build when it disagrees with the pinned constant. The core CSP
builder derives the bridge script source from that pinned hash.

Generated bridge artifacts exist for the TypeScript and Swift contract
surfaces: `desktop/ui/src/generated/bridge.ts` and
`desktop/ui/src/generated/bridgeConstants.ts` carry the bridge script, shared
protocol constants, and `frameBridgeSha256`, and
`ios/Sources/TessikContract/GeneratedBridge.swift` carries the Swift
`frameBridgeSha256` and base64-encoded bridge bundle. The shared TypeScript
bridge runtime modules live in `desktop/ui/src/bridge/`. The repository
carries no Desktop host or Neural Lace app implementation: `desktop/src-tauri`
holds no host code, `desktop/ui` holds the generated contract and bridge files,
the shared TypeScript bridge runtime, and tests, and `ios` holds the Swift
contract and bridge package with tests. There is no second hand-written bridge
implementation. Platform-specific host chrome, `srcdoc` versus per-card origin
behavior, and native webview containment rules are fixed by ADR 0006 and
ADR 0009.

### Per-card loopback listener

Scripted Card bodies mount through the Hub's per-Card frame loopback listener
described in [Hub API](hub-api.md#per-card-frame-listener).
