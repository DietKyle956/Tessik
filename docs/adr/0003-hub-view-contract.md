# Hub-view contract

> **Superseded in part by [ADR 0009](0009-desktop-app-and-shared-design-system.md):** ADR 0009 drops the browser View for V1, serves the Hub as an API-only loopback service authenticated with the bootstrap bearer token, and removes browser session cookies, CSRF paths, CORS, and static UI serving from the V1 surface. The remaining contract, snapshot, event, resync, phone paired auth, and `/api/meta` behavior stays in force. Original decision text follows unchanged.

The Hub and its Views share one typed HTTP + WebSocket contract generated from `tessik-contract`: HTTP JSON carries commands, snapshots, reads, card revisions, and artifact bytes; one authenticated WebSocket per View carries durable ordered events, catch-up, and ephemeral session streams. Views keep no authoritative record, so every command is idempotent and every reconnection converges from a snapshot plus an event cursor.

## Transport and traffic split

- Browser and Neural Lace use HTTP JSON for commands, snapshots, reads, card revision bodies, and artifact downloads.
- One authenticated WebSocket per View carries durable event catch-up and push, plus multiplexed ephemeral live streams. There is no SSE.
- Neural Lace uses the same HTTP routes and WebSocket protocol over the paired TLS 1.3 listener (pinned Hub key), both directly on the private network and through the relay's opaque byte tunnel. The relay never terminates the inner TLS and never sees request or frame plaintext.
- The Hub serves built `web/dist` static assets from the same loopback origin; static assets are public, while `/api` (except auth/meta routes) and `/ws` require auth.

## Command model

- Every mutation is a typed domain command submitted to `POST /api/commands`:

```json
{
  "commandId": "0190d8f0-0000-7000-8000-000000000000",
  "command": {"type": "answer_card", "content": {"cardId": "...", "actionId": "..."}}
}
```

```json
{
  "commandId": "0190d8f0-0000-7000-8000-000000000000",
  "result": {"type": "card_answered", "content": {"cardId": "...", "resolutionId": "..."}}
}
```

- `commandId` is a client-generated UUIDv7. The Hub persists a receipt in the same writer-thread transaction as the state mutation and event inserts, storing the command ID, a hash of the command payload, and the result.
- Retrying a committed `commandId` with the same command returns the stored result and does not re-apply. Reusing a `commandId` with a different command payload returns `conflict`. Failed validation leaves no receipt and no state change.
- Command and result payloads are discriminated unions generated from `tessik-contract`. The command vocabulary and its core validation are owned by `tessik-core`; subsystem specs may add commands only with corresponding contract fixtures and versioning rules.
- Reads use focused `GET` resources rather than a query RPC.

## Snapshot and reads

- `GET /api/snapshot` returns one canonical `Snapshot` from a single consistent read transaction:

```json
{
  "protocolVersion": "1.0.0",
  "recordId": "0190d8f0-...",
  "seq": 1234,
  "hubName": "...",
  "projects": [],
  "tasks": [],
  "drones": [],
  "sessions": [],
  "cards": [],
  "settings": {},
  "devices": [],
  "standingDirections": []
}
```

- The snapshot includes current-state metadata needed by a View to render boards, cards, activity context, and settings: Projects with their Repository summaries, Tasks, Drones, Session metadata, Cards with read/answered state, Settings, Device summaries (no secrets), and Standing Directions. It includes card revision references but not card bodies, card threads, event history, artifacts, or session transcripts.
- `recordId` is a random UUID generated when `hub.db` is created and regenerated on erase/restore; it is stored in the store `meta` table. `seq` is the durable `events.seq` cursor at the snapshot's read point. Any `recordId` change invalidates every cached snapshot and cursor.
- History and heavy data are separate authenticated `GET` resources:
  - `GET /api/events`: durable event history filtered by entity (`projectId`, `repoId`, `taskId`, `droneId`, `cardId`, `sessionId`) and paged by `afterSeq`/`beforeSeq` plus `limit`, ascending by `seq`.
  - `GET /api/cards/:cardId`: card detail with revision references and current state; `GET /api/cards/:cardId/revisions/:revisionId`: immutable revision body; `GET /api/cards/:cardId/messages`: paged thread messages.
  - `GET /api/sessions/:sessionId/transcript`: paged normalized transcript snapshot for reconnect/stream resync; raw OMP JSONL is never served verbatim.
  - `GET /api/artifacts/:artifactId`: raw artifact bytes with Range support.
- `GET /api/meta` is unauthenticated on both listeners and returns `{protocolVersion, hubName}` for pre-auth version checks. It carries no record data or secrets.

## WebSocket handshake, catch-up, and resync

- A View reads a snapshot first, then opens `/ws` authenticated like HTTP (browser session cookie plus exact `Origin`, or phone bearer token plus `Origin` if present) and sends one `hello` frame:

```json
{
  "kind": "hello",
  "protocolVersion": "1.0.0",
  "recordId": "0190d8f0-...",
  "afterSeq": 1234
}
```

- If `recordId` matches and `0 <= afterSeq <= currentSeq`, the Hub replies `welcome {recordId, seq, protocolVersion}` and replays every committed event with `seq > afterSeq` in ascending order in bounded batches, then continues with live events from the fan-out with a gap-free, duplicate-free handoff. Events are idempotent by `seq`; the View ignores any event at or below its last applied sequence.
- If `recordId` mismatches, `afterSeq` is invalid or ahead of the Hub, or the View detects a gap, the Hub sends `resync_required {reason}` and closes the socket with normal closure; the View refetches the snapshot and reconnects with the new cursor. If the protocol major differs, the Hub sends an `error` frame with `protocol_incompatible` and closes with code 4400.
- V1 events are never pruned (ADR 0002), so any valid cursor replays from `events`; there is no per-run epoch, capped journal, or per-event acknowledgement. The client's cursor is its last applied `seq`, resent in `hello` on reconnect. The Hub inserts no event between reading the replayed range and entering live fan-out because the handoff is serialized through the connection queue and de-duplicated by `seq`.
- The Hub pings each WebSocket; a View that misses two consecutive pongs is closed and the View reconnects with its cursor. Client-side frames are only `hello`, `subscribe_stream`, and `unsubscribe_stream`.

## Durable event frames

- Durable event frames are:

```json
{
  "kind": "event",
  "event": {
    "seq": 1235,
    "type": "card_created",
    "actor": {"kind": "mind"},
    "createdAt": "2026-12-16T16:50:20.617Z",
    "refs": {"projectId": null, "taskId": "...", "droneId": null, "cardId": "...", "sessionId": null},
    "payload": {"cardId": "...", "title": "..."}
  }
}
```

- Events carry compact typed facts and entity ids from ADR 0002; optional `repoId` refs are additive and omitted when absent so existing event frames stay compatible. Events never carry card bodies, artifact bytes, raw OMP transcripts, or token streams. Event type strings are snake_case, and each payload schema lives in `tessik-contract`.
- A View applies known events to its cached snapshot. An unknown event type, decode failure, or semantic mismatch triggers a snapshot resync rather than a crash. Generated TS/Swift dispatch code matches the string tag before decoding a generated payload type, so additive event types stay forward-compatible within a major version.

## Ephemeral live streams

- The same WebSocket multiplexes non-durable streams such as a running Session's normalized transcript and tool activity:

```json
{"kind": "subscribe_stream", "streamId": "...", "topic": {"kind": "session", "sessionId": "..."}}
{"kind": "stream", "streamId": "...", "streamSeq": 1, "payload": {}}
{"kind": "unsubscribe_stream", "streamId": "..."}
```

- Streams are never persisted, replayed, or authoritative. `streamSeq` starts at 1 per subscription and increases monotonically; a missed or duplicate `streamSeq` means the View refetches `GET /api/sessions/:sessionId/transcript` and resubscribes.
- Exact normalized OMP stream payload shapes belong to TES-10; TES-9 fixes only the stream envelope and subscription semantics. Card revision bodies and artifacts are immutable HTTP objects, never streams.

## Browser auth, CSRF, and origin protection

- At startup the Hub writes `<TESSIK_HOME>/hub.json` (0600) with the loopback port and a random 256-bit bootstrap token. The launch URL is `http://127.0.0.1:<port>/#token=<bootstrap>`; the token is in the fragment, so it is never sent in an HTTP request, Referer, or log.
- The page exchanges the fragment token with same-origin JSON `POST /api/auth/session` (`{"token":"..."}`), requires an exact `Origin` header, and clears the fragment. On success the Hub sets a host-only `HttpOnly; SameSite=Strict; Path=/` session cookie named `tessik_session` with no `Max-Age`; it dies with the browser session or Hub process. No `Secure` attribute is required because loopback is plain HTTP.
- All `/api` routes except `/api/meta`, `/api/auth/session`, and phone-only TLS auth/pair endpoints require the cookie (or the CLI bearer described below). `/ws` requires the same auth.
- Mutating requests and WebSocket upgrades with cookie auth require exact `Origin` `http://127.0.0.1:<port>` and a `Host` restricted to `127.0.0.1:<port>`. There are no CORS headers or wildcard origins, no tokens in query strings, and mutations require `Content-Type: application/json`. Combined with `SameSite=Strict`, this blocks cross-site request forgery without a separate CSRF token.
- Same-user non-browser clients (`tessik-cli`) read `hub.json` and may authenticate with `Authorization: Bearer <bootstrap token>` on HTTP and WebSocket upgrade; bearer auth does not require `Origin`, but still requires the loopback `Host`. The bootstrap token rotates every Hub start.

## Phone paired auth

- Pairing uses the TES-5 one-use QR link and a one-time 10-minute code sent in the URL fragment. The phone verifies the pinned Hub key on the TLS 1.3 connection before sending anything, then calls `POST /pair` on the paired TLS listener with the code, device identity key, and sealing key. The Hub checks the code hash in constant time, spends it before replying, and returns `{deviceId, hubId, hubName}`. Detailed QR/link formatting, APNs, and relay endpoints belong to TES-16/TES-19.
- Each phone connection authenticates with a signed challenge, not a long-lived static token:
  1. Over the pinned TLS listener, the phone calls `POST /api/auth/challenge` and receives `{challenge, expiresAt}`. The challenge is a 128-bit random value, single-use, 60-second TTL.
  2. The phone signs the canonical UTF-8 string `tessik-phone-auth-v1\n<protocolVersion>\n<hubId>\n<deviceId>\n<challenge>` with its pinned device identity key and sends `POST /api/auth/phone` with `{"protocolVersion","deviceId","challenge","signature","alg"}`.
  3. The Hub verifies the Device row is present and not revoked, the challenge is unspent and unexpired, the protocol major matches, and the signature verifies against the pinned device key. It returns `{"sessionToken","expiresAt"}`. Session tokens are random bearer tokens, valid for 12 hours, kept only in memory on the phone, and sent as `Authorization: Bearer` on HTTP and WebSocket upgrade.
- The phone repeats the signed challenge on expiry, reconnect, or any `401`. Revoking a Device deletes/revokes its row, closes its active WebSockets, and immediately rejects new challenges and commands. The TLS listener binds only the one chosen private address on the configured port and never a wildcard address.

## Card bodies and artifacts

- Card bodies are immutable revisions. Events reference `cardId` and `revisionId` only; a View fetches `GET /api/cards/:cardId/revisions/:revisionId` when it renders that revision. No incremental HTML or token deltas travel over the WebSocket or event stream, so reconnects and re-renders are deterministic. Body size caps are owned by TES-13/TES-4.
- Artifacts are immutable bytes referenced by metadata in the snapshot/details. `GET /api/artifacts/:artifactId` streams raw bytes with:
  - `ETag: "<sha256>"`, `Content-Length`, verified `Content-Type`, `Content-Disposition`, `X-Content-Type-Options: nosniff`, `Cache-Control: no-store` (TES-57 supersedes earlier immutable caching for artifact responses);
  - `Accept-Ranges: bytes` and `Range` support for media and large files;
  - the same View auth as the rest of the API (browser cookie or phone bearer).
- Artifacts are never inlined in events or card JSON, and card frames never fetch them directly. The host chrome fetches bytes and supplies them to the sandboxed card document through the TES-4 bridge or minted scheme.

## Errors and close codes

- HTTP errors and non-fatal WebSocket errors use one envelope:

```json
{"error": {"code": "invalid_command", "message": "human readable", "requestId": "optional", "retryable": false}}
```

- Domain refusals may add an optional typed `details` object beside `code` and `message`; its fields carry only safe structured identifiers such as `repoId`, a branch name, a repo-relative project-file `path`, or a `field`, never internal paths, bodies, or secrets. Error messages still never include internal paths, SQL, OMP stderr, prompts, tokens, or secrets.
- WebSocket errors are `{kind: "error", error: {...}}`. Fatal WebSocket errors close with an application close code and reason: `4400` protocol incompatible, `4401` unauthorized, `4403` forbidden.
- Initial `ErrorCode` values and HTTP status mapping: `invalid_command` 400, `unauthorized` 401, `forbidden` 403, `not_found` 404, `conflict` 409, `protocol_incompatible` 426, `rate_limited` 429, `internal` 500. New codes are additive within a major version; clients treat an unknown code as a generic error.
- `requestId` correlates a client error with Hub logs. A duplicate `commandId` with the same command returns the stored success response, not an error.

## Versioning and compatibility

- `PROTOCOL_VERSION` lives in `tessik-contract` as `major.minor.patch`. The browser bundle ships with the Hub and is always lockstep; Neural Lace and `tessik-cli` update separately and must negotiate against `/api/meta` or the WS handshake.
- Same major is required. HTTP clients may send one `X-Tessik-Protocol-Version` header (`PROTOCOL_VERSION_HEADER` in `tessik-contract`) with a strict `major.minor.patch` value. When present, the Hub accepts any same-major value including additive minor and patch versions (for example `1.9.9` alongside `1.0.0`) and rejects a differing major, malformed value, or duplicate header with HTTP 426 `protocol_incompatible` whose message carries the Hub's `PROTOCOL_VERSION` (for example `"protocol version incompatible; Hub protocol version is 1.0.0"`). The header is checked after the loopback `Host` and `Origin` guards and before authentication so refusal is consistent across HTTP API routes; the `/ws` upgrade is skipped because the WebSocket `hello` handshake negotiates the version. An absent header is accepted for backward compatibility with existing clients and tests. Different major versions return `protocol_incompatible` (HTTP 426 or WebSocket close 4400) carrying the Hub version; the client shows an upgrade message instead of decoding unsupported payloads.
- Minor changes are additive only: optional fields, new commands/events/error codes that older clients ignore or resync on. Patch changes are editorial. The Hub accepts any same-major client and does not gate behavior per client minor; a client checks the Hub's advertised version and does not send features newer than the Hub supports, degrades, or asks the Citizen to update the Hub.
- Clients ignore unknown JSON fields. Unknown event types or payload decode failures trigger snapshot resync; unknown error codes fall back to a generic error. There is no OpenAPI or capability-negotiation matrix in V1.

## Disposable View cache

- "Views keep no record" means no authoritative state of their own. A View may persist a disposable cache of its last `Snapshot` plus `{recordId, seq}` for startup speed and offline last-known display.
- The cache is cleared or replaced on `recordId` mismatch, protocol/schema mismatch, or resync. It is never used to answer a command, resolve a card, or report a decision without Hub confirmation; writes and decisions always go through the Hub.

## Contract types and codegen

- `tessik-contract` is the single schema source for HTTP bodies, WebSocket frames, commands, results, events, errors, auth payloads, and shared sealed-envelope primitives. No second hand-written wire schema exists in `web/` or `ios/`.
- Pinned `typeshare` generates committed `web/src/contract/generated.ts` and `ios/Sources/TessikContract/Generated.swift` from the annotated Rust types. Generated files are never hand-edited; `xtask gen` regenerates and `xtask check-gen` fails CI on drift.
- Wire conventions: camelCase JSON field names, adjacent `type`/`content` tagging for discriminated unions, RFC3339 UTC timestamp strings, UUID/ID strings, base64url keys/signatures, and no untagged enums or non-string map keys. Event envelopes use the flat `{seq, type, actor, createdAt, refs, payload}` shape above; each event payload is a generated type keyed by its type string.
- Canonical JSON fixtures for every request, response, command, event, error, auth exchange, and frame live under `contract/fixtures/` and are round-tripped by Rust, Bun, and Swift tests. Route paths are fixed contract strings documented here and asserted by integration tests; generated code covers types, not path constants.
- Thin committed dispatchers in TS and Swift map string tags to generated payload decoders and convert unknown or failing tags into resync/generic-error outcomes. They contain no independent schema definitions.

## Server limits

Numeric limits are server constants documented in specs and tests; changing them does not change the wire version:

- HTTP JSON request body cap: 1 MiB (artifact uploads are not a View HTTP operation in V1).
- WebSocket inbound/outbound frame cap: 1 MiB; replay is written in batches of at most 256 events or 1 MiB.
- Ephemeral stream subscriptions: at most 16 concurrent per connection.
- WebSocket keepalive: server ping every 20 s; close after two missed pongs.
- Browser session cookie: browser-session lifetime, invalidated on Hub restart.
- Phone challenge: 128-bit random, single-use, 60 s TTL; phone session token: 12 h TTL, in-memory only.
- Command receipts: retained until the record is erased, matching ADR 0002 retention.

## Scope boundary

- TES-9 owns the Hub-to-View contract: transport split, HTTP routes, command/read model, WebSocket handshake/frames, error envelope, versioning, browser auth/origin protection, phone paired auth, card/artifact delivery, and codegen conventions.
- TES-16/TES-19 own sealed push envelope fields, APNs payloads, relay mailbox/register/push endpoints, relay key custody, and detailed QR link format. Shared wire primitives that both Hub and relay parse still live in `tessik-contract` under the same version rules.
- TES-10 owns normalized OMP session/stream payload schemas; TES-13/TES-4 own card body schema, sandboxing, and bridge policy; TES-14 owns Task/Drone command semantics.

## Considered options

- SSE for event push: rejected; one-way only, separate auth/connection handling from commands, and no multiplexing of client subscriptions or live streams.
- Single WebSocket carrying all commands and queries: rejected; duplicates HTTP error, retry, range-download, and caching semantics and couples commands to socket liveness.
- REST-style mutation endpoints: rejected; domain actions are non-CRUD commands, and one typed command union centralizes validation, idempotency, audit, and codegen.
- Per-run epoch plus capped replay journal: rejected for V1; the durable never-pruned event log plus `recordId` already gives exact catch-up and erase/restore detection.
- Invalidation-only events or full-entity snapshots per change: rejected; hints force extra round trips, and full snapshots duplicate state and bloat phone/relay traffic.
- Per-event acknowledgement: rejected; the client cursor is enough because events are idempotent by `seq` and snapshot resync is the fallback.
- Streaming card body deltas or inlining attachments in events/card JSON: rejected; immutable revisions and separate range-capable artifact GETs keep rendering deterministic and avoid moving blobs through SQLite or WebSocket frames.
- Short-lived signed artifact URLs: rejected; card frames have no network path, and authenticated direct GETs are simpler for host chrome on both platforms.
- Static phone bearer token or mTLS client certificates: rejected; signed challenge proves possession of the already-pinned device key, works with iOS storage constraints, and supports immediate revocation.
- CSRF double-submit token: rejected; `SameSite=Strict` plus exact loopback `Origin` plus JSON-only/no-CORS already blocks cross-site mutations.
- No runtime version check or capability negotiation: rejected; Neural Lace and CLI update independently of the Hub, and a typed major mismatch is clearer than decode failures. Capability negotiation is unnecessary for one Hub/one Citizen in V1.
- Forbidding persistent View caches: rejected; Neural Lace needs last-known state while offline, and a cache tagged by `recordId`/`seq` is non-authoritative.

## Consequences

- Every mutating command and every state-changing subsystem must follow the idempotent `commandId` receipt path and write durable events in the same transaction (ADR 0002).
- The store needs a `meta` record identity, `command_receipts` storage, and snapshot/read queries for the canonical current-state collections; subsystem specs add tables/commands without inventing alternate transports.
- The Hub exposes loopback HTTP/WS and paired TLS listener routes backed by the same handlers and contract types; relay stays outside all record and domain logic.
- Web and iOS clients share generated wire types and fixtures; their custom code is limited to thin envelope dispatch, auth/session storage, cache, and rendering.
- View implementations must tolerate unknown fields, unknown event/error tags via resync/generic handling, and reconnect from a snapshot plus cursor after any gap or `recordId` change.
