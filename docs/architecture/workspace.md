# Workspace architecture

Tessik is a single monorepo: one Cargo workspace, the Desktop app, the
Neural Lace iOS package, shared design sources, canonical contract fixtures,
docs, and scripts. This page maps the repository layout, ownership boundaries,
reserved seams, and the contract generation pipeline. Decisions live in
`docs/adr/`; vocabulary lives in `GLOSSARY.md`.

## Cargo workspace

The workspace root `Cargo.toml` lists `crates/*` and `xtask`. It uses edition
2024, resolver 3, `rust-version = "1.100"`, and workspace lint
`unsafe_code = "deny"`.

| Crate | Path | Ownership boundary | Dependency direction |
| --- | --- | --- | --- |
| `tessik-contract` | `crates/tessik-contract` | Wire types, schemas, protocol version, error codes, event payloads, host-tool schemas. No second wire schema exists anywhere else. | Depends on no workspace crate. |
| `tessik-core` | `crates/tessik-core` | Pure domain logic: types, validation, transitions, derived-state queries, classification, prompt/tool catalogs, and policy. No filesystem, network, process, keychain, or ambient time/ID I/O. | May depend on `tessik-contract`. |
| `tessik-store` | `crates/tessik-store` | Sole owner of SQLite and hand-written SQL, including the single writer thread, read-only pool, and embedded migrations. No ORM. | Depends on `tessik-core` and `tessik-contract`. |
| `tessik-connect` | `crates/tessik-connect` | Shared connectivity primitives: transport, TLS/pairing, auth, and sealing helpers used by Hub, relay, and push. No domain or Record logic. | Depends on `tessik-contract`. |
| `tessik-agent` | `crates/tessik-agent` | Every OMP child process: launch, RPC framing, isolation, redaction, normalization, and lifecycle. Raw OMP events never leave this crate. | Depends on `tessik-contract`, `tessik-core`, and `tessik-connect` as needed. |
| `tessik-hub` | `crates/tessik-hub` | The one foreground Hub process: loopback HTTP/WS, paired TLS listener, git/worktree seams, keychain, credential verification, sync workers, checks, and sidecar supervision. | Depends on the domain, store, agent, and connectivity crates. |
| `tessik-relay` | `crates/tessik-relay` | Minimal-dependency relay binary: TLS pass-through tunnel, sealed-push mailbox, and webhook ingress queue; no Record data or card plaintext. | Depends only on `tessik-contract` and `tessik-connect`. |
| `tessik-push` | `crates/tessik-push` | Project-operated APNs push gateway: grants, rate limits, payload budget, and APNs calls; no account or mailbox. | Depends only on `tessik-contract` and `tessik-connect`. |
| `tessik-cli` | `crates/tessik-cli` | Command-line View and operator entry point against the Hub contract. | Depends on `tessik-contract`. |
| `xtask` | `xtask` | Dev and CI tasks: `xtask gen` and `xtask check-gen` for generated contract, token, and message artifacts. | Dev-only; not a runtime dependency of any crate. |

`desktop/src-tauri` is reserved for the Tauri 2 shell Cargo package
(`tessik-desktop`) when it lands, outside the workspace members, consistent
with ADR 0009. Only a placeholder exists today.

## Repository areas

- `crates/` and `xtask/`: the Cargo workspace crates listed above.
- `desktop/ui`: shared React and TypeScript Desktop UI, Bun-only toolchain
  (`desktop/ui/node_modules/` is ignored), generated contract types, tokens
  CSS, and message accessors under `desktop/ui/src/`.
- `desktop/src-tauri`: placeholder for the Tauri 2 shell (`tessik-desktop`)
  once it lands: sidecar supervision, single-instance behavior, native menus,
  window state, OS notifications, `hub.json` token read, and narrow window
  capabilities.
- `ios/`: Swift 6 Swift package for Neural Lace, with `NeuralLace`,
  `NeuralLaceKit`, `NeuralLaceNotificationService`, and the generated
  `TessikContract` and `TessikDesign` modules (`ios/.build/` is ignored).
- `resources/`: runtime resources pinned into the build, such as the OMP
  manifest and bundled binaries.
- `design/`: committed design sources (`design/tokens.json` and
  `design/messages/en.json`) that feed generated tokens and message accessors.
- `contract/fixtures/`: canonical compact JSON fixtures for every request,
  response, command, event, error, auth exchange, frame, and accepted or
  refused transition, round-tripped in Rust, Bun, and Swift tests.
- `docs/`: architecture pages, ADRs, research notes, and agent guidance.
- `scripts/`: baseline (`init.sh`), clean-state, hygiene, and workflow helper scripts.

## Reserved seams

Crate boundaries exist now; their full implementations land through later
specs:

- `tessik-connect`: transport, paired TLS/pairing, and crypto primitives owned
  by the connectivity specs (TES-16/TES-19).
- `tessik-agent`: the OMP runtime adapter owned by TES-24.
- `tessik-relay` and `tessik-push`: relay and push connectivity specs
  (TES-16/TES-19).
- `tessik-hub`: Hub process wiring lands in its later spec.
- `tessik-cli`: `tessik-cli status` implements Desktop discovery and auth
  against `hub.json`, `/api/meta`, and authenticated `/api/snapshot`, using the
  loopback `Host` header and bearer token; remaining CLI commands land in
  their later specs.
- `tessik-core` and `tessik-store`: domain and persistence implementations
  land in their later specs.

Do not move responsibilities across these seams without an ADR.

## Contract generation pipeline

Wire types live only in `tessik-contract`, annotated with `#[typeshare]`.
`cargo xtask gen` runs typeshare-core 1.13.4 in process and writes:

- `desktop/ui/src/contract/generated.ts`
- `ios/Sources/TessikContract/Generated.swift`

Generated files are NEVER hand-edited. `cargo xtask check-gen` fails when the
committed outputs drift from the Rust sources; the baseline and CI run it.

Canonical fixtures under `contract/fixtures/` are compact single-line JSON with
alphabetically sorted keys and a trailing newline. They round-trip in Rust
tests, Bun tests under `desktop/ui`, and Swift tests under `ios`.

The xtask generator registry is the single extension point for new generated
artifacts:

- Design tokens (TES-32): `design/tokens.json` generates
  `desktop/ui/src/generated/tokens.css` and
  `ios/Sources/TessikDesign/GeneratedTokens.swift`.
- Message catalogs (TES-33): `design/messages/en.json` generates typed
  TypeScript and Swift accessors under `desktop/ui/src/generated/` and
  `ios/Sources/TessikDesign/`.

Neither is implemented yet. When TES-32 and TES-33 land, both will register
through the `Generator`/`GeneratorRegistry` extension point, and
`cargo xtask gen` and `cargo xtask check-gen` will pick them up without CLI
changes.

## Hub lifecycle

The Hub is one foreground `tessik-hub` process per home. It fails closed on
duplicate starts and on unsafe home paths; the Desktop shell and the CLI attach
to it through `hub.json` and the loopback API fixed by ADR 0003.

### Home directory and lock

- When `TESSIK_HOME` is unset or empty, the default home is
  `$XDG_DATA_HOME/tessik` on Linux when `XDG_DATA_HOME` is non-empty, otherwise
  `$HOME/.local/share/tessik`; `$HOME/Library/Application Support/tessik` on
  macOS; and `%LOCALAPPDATA%\tessik` on Windows. A non-empty `TESSIK_HOME`
  overrides this.
- Home and owned directories `sessions/`, `omp/`, `omp/sessions/`,
  `artifacts/`, `logs/`, and `keys/` are `0700`. Files `config.toml`,
  `hub.json`, `hub.lock`, and `hub.db` (with any present `hub.db-wal` and
  `hub.db-shm` sidecars) are `0600`. Existing modes are enforced;
  non-directory and symlink paths are refused fail-closed.
- Artifact garbage collection deletes unreferenced blobs after a 24-hour grace
  period (`ARTIFACT_GC_GRACE_MS`, `86_400_000` ms) and runs on startup and
  periodically every hour (`ARTIFACT_GC_PERIOD_MS`, `3_600_000` ms), both
  defined in `tessik-core`.
- `<home>/hub.lock` is opened or created `0600` without truncation and locked
  exclusively for the process lifetime. A held lock returns the typed
  `already_running` error (exit code 2). Before the lock, only creation of a
  missing home directory happens. Mode enforcement and preparation of owned
  directories, config, logs, and discovery files happen after the lock; an
  `already_running` refusal touches no database, config, log, subdirectory, or
  discovery file.

### Configuration

`<home>/config.toml` is strict TOML with these top-level keys only:

| Key | Type | Default | Validation |
| --- | --- | --- | --- |
| `hub_name` | string | `Tessik` | Non-empty. |
| `port` | `u16` | `0` | `0` binds an OS-assigned ephemeral port. |
| `dev_origin` | optional string | none | Exact `http` or `https` origin: host plus optional port, with no path, query, fragment, userinfo, trailing slash, or wildcard. |

Unknown fields are refused, so secrets cannot be stored in `config.toml`.
If absent, the file is created with defaults at `0600`. `TESSIK_HOME`,
`TESSIK_HUB_NAME`, `TESSIK_PORT`, and `TESSIK_DEV_ORIGIN` override the
resolved defaults and file values.

### Startup and shutdown

Startup order is:

1. Resolve home and create a missing home directory.
2. Acquire `<home>/hub.lock`; a held lock refuses immediately with
   `already_running` (exit code 2) before any other home path is touched.
3. Enforce modes and prepare owned directories, ensure `config.toml` at
   `0600`, and validate the layered config.
4. Validate or create `<home>/hub.db` at `0600` without altering an existing
   database's content bytes (mode enforcement only), then open the store
   through `tessik-store`. The store completes read-only preflight before any
   mutation: it refuses a database whose `user_version` is newer than this
   binary supports with `schema_too_new`, inspects the `meta.clean_shutdown`
   marker, and for an existing established database with the marker absent
   (prior unclean shutdown) runs `PRAGMA integrity_check` read-only before
   any pragma, migration, meta write, or marker clear, refusing a corrupt or
   unopenable database with `store_corrupt` and zero mutation. A fresh or
   absent database is not an unclean shutdown; a clean prior shutdown (marker
   present) clears the marker without an integrity check. A healthy database
   then runs embedded migrations in ascending order, one transaction per
   migration, before the writer accepts commands; a failing migration rolls
   back fully, leaving no partial schema and no misleading version advance,
   and returns `migration_failed`. The marker is cleared on open only after
   recovery checks succeed.
5. Clean up orphan artifact temp files and run startup artifact garbage
   collection.
6. Bind `127.0.0.1:<port>`, generate the bootstrap token, write `hub.json`
   atomically, and serve. No TCP port is bound and no `hub.json` is written
   until store open, recovery, and migrations have succeeded.

- The 256-bit bootstrap token is 32 random bytes from the OS RNG encoded as
  unpadded base64url (43 characters). It rotates on every start and is never
  logged, written to URLs or `config.toml`, or exposed by `/api/meta`.
- `<home>/hub.json` is written `0600` atomically in the same directory (temp
  file, write, fsync, rename) with `{"baseUrl":"http://127.0.0.1:<port>","token":"<token>"}`
  using the bound port.
- Any request must carry the exact `Host: 127.0.0.1:<actual_port>` header.
  A missing or wrong Host returns a uniform `403` JSON error envelope
  `{error:{code:"forbidden",message:"invalid host",retryable:false}}` with no
  `requestId`. Unknown paths return `404` with code `not_found`; wrong methods
  return a uniform `400` with code `invalid_command` and message
  `"method not allowed"`. There are no CORS headers.
- `GET /api/meta` is unauthenticated and returns the contract's
  `MetaResponse` (`protocolVersion` set to `PROTOCOL_VERSION`, plus `hubName`
  set to the effective Hub name: the stored `hub_name` setting when present,
  otherwise the configured boot name; a malformed stored setting returns the
  uniform `500` `internal` envelope).
- `SIGINT` and `SIGTERM` request graceful shutdown: stop accepting new
  requests, drain in-flight work, and return. Clean shutdown closes the store
  with the clean-shutdown marker set in `meta`, removes `hub.json` atomically,
  releases the lock, and stops the listener. A crash or unclean termination
  leaves the marker clear, so the next start performs the integrity check
  before serving. Shutdown and startup errors after lock acquisition both
  remove `hub.json` atomically (ignoring `NotFound`) and release the lock; an
  `already_running` refusal never removes it, and a startup refusal writes no
  `hub.json`.

Failures use a typed `HubError` with a stable code, exit code 2 only for
`already_running`, and exit code 1 otherwise. Store startup refusals map
`StoreError::Corrupt` to `store_corrupt`, `StoreError::NewerSchema` to
`schema_too_new`, and `StoreError::MigrationFailed` to `migration_failed`;
other store failures use `store_error`. Refusal messages are sanitized and
never include paths, SQL, SQLite internals, tokens, or secrets. `HubError`
implements `Display` as `"{code}: {message}"`. Errors print to stderr; there
is no logging framework or log files.

### Authenticated reads

The baseline loopback API serves `GET /api/meta`, `GET /api/snapshot`,
`GET /api/events`, and `POST /api/commands`. Every request passes these checks
in order:

- Exact `Host: 127.0.0.1:<actual_port>`; anything else returns `403` with
  code `forbidden` and message `"invalid host"`, including unknown paths and
  methods.
- Exact `Origin` allowlist: no `Origin` is accepted, or exactly one `Origin`
  equal to `tauri://localhost`, `http://tauri.localhost`, or the configured
  `dev_origin`. Any other or multiple `Origin` headers return `403` with code
  `forbidden` and message `"invalid origin"`.
- Protocol version: HTTP requests may carry at most one
  `X-Tessik-Protocol-Version` header (`PROTOCOL_VERSION_HEADER` in
  `tessik-contract`). An absent header is accepted for backward compatibility;
  a present header must be strict `major.minor.patch` with the same major as
  the Hub's `PROTOCOL_VERSION`, so additive same-major values such as `1.9.9`
  are accepted alongside `1.0.0`. A differing major, malformed value, or
  duplicate header returns `426` with code `protocol_incompatible` and message
  `"protocol version incompatible; Hub protocol version is <PROTOCOL_VERSION>"`
  (for example
  `"protocol version incompatible; Hub protocol version is 1.0.0"`). The check
  runs after `Host` and `Origin` and before authentication, and is skipped for
  the `/ws` upgrade, whose `hello` frame negotiates the version.
- Authentication: `GET /api/meta` is unauthenticated; every other path
  requires exactly one `Authorization: Bearer <token>` header compared in
  constant time. Missing, malformed, wrong, or duplicate bearer headers return
  `401` with code `unauthorized` and message `"unauthorized"`. Query-string
  tokens are never accepted.
- Body cap: request bodies are limited to 1 MiB (`1_048_576` bytes); larger
  bodies return `400` with code `invalid_command` and message
  `"request body too large"`.
- Mutation content type: `POST`, `PUT`, `PATCH`, and `DELETE` require a single
  `Content-Type` whose media type is `application/json` (case-insensitive,
  optional parameters) on every path except `/api/meta`. Missing, multiple, or
  other media types return `400` with code `invalid_command` and message
  `"content-type must be application/json"`.

Unknown paths, including `/api/auth/session`, return `404` with code
`not_found` and message `"not found"` after auth. Wrong methods on known
paths return `400` with code `invalid_command` and message `"method not
allowed"`. There are no CORS headers, cookies, static UI, CSRF path, or
session endpoints.

- `GET /api/snapshot` reads the store's single consistent snapshot transaction
  and returns the contract `Snapshot`: `protocolVersion`, stable `recordId`,
  `seq` at the read point, effective Hub name (stored `hub_name` setting when
  present, otherwise configured boot name), empty domain collections, and
  `settings` built from stored settings (`hub_name` maps to `settings.hubName`
  when it is a JSON string; unknown keys are ignored). Store or conversion
  failures, including a non-string `hub_name` setting, return `500` with code
  `internal` and message `"internal error"` with no internal detail.
- `GET /api/events` accepts only the camelCase query parameters `afterSeq`,
  `beforeSeq`, `limit`, `projectId`, `taskId`, `droneId`, `cardId`, and
  `sessionId`. `limit` defaults to `100` and ranges from `1` to `500`;
  sequences must fit the contract `Sequence` (`U53`). Unknown, duplicate, or
  malformed parameters return `400` with `invalid_command` (`"invalid
  query"` or `"invalid limit"`). Events are returned ascending by `seq` with
  `createdAt` formatted as RFC3339 UTC with millisecond precision; filters
  combine with AND, and an explicitly empty filter matches nothing. Store
  failures return the uniform `500` `internal` envelope.

### Baseline commands

`POST /api/commands` accepts a contract `CommandRequest {commandId, command}`
and returns `CommandResponse {commandId, result}` with status `200`. Malformed
JSON or a body that does not decode to a known command returns the uniform
`400` `invalid_command` envelope with message `"invalid command request"`.

The baseline command is `set_hub_name`:
`{"type":"set_hub_name","content":{"hubName":"..."}}`. Validation is owned by
`tessik-core` (`commandId` and non-empty hub name); a validation failure
returns `400` with code `invalid_command` and the validation message, and
writes no receipt, state, or event. The command payload hash is the lowercase
hex SHA-256 of the canonical JSON serialization of `command`.

One writer transaction covers the `settings.hub_name` upsert, the durable
`hub_name_set` event insert (actor `host`, all `refs` null, compact payload
`{"hubName":"..."}`, monotonic never-reused `seq`), and the `command_receipts`
row storing the command id, payload hash, and serialized result. Retrying a
committed `commandId` with the same payload hash returns the stored result
without re-applying state or appending an event; reusing it with a different
payload returns `409` `conflict` without mutating state or appending an event.
Committed events are published to the in-process publisher only after the
writer transaction commits, so snapshots and event history immediately reflect
the commit and failed or replayed commands publish nothing.

All errors use the single `ErrorEnvelope` with `requestId` omitted and
`retryable: false`; messages never include paths, SQL, tokens, query strings,
or secrets. Status mapping is `invalid_command` 400, `unauthorized` 401,
`forbidden` 403, `not_found` 404, `conflict` 409, `protocol_incompatible` 426,
`rate_limited` 429, and `internal` 500.

## Toolchains and startup

Toolchain and tool versions are pinned in `.mise.toml`: Rust 1.100.1, Bun
1.3.14, Swift 6.4.3, and the Rust, hygiene, and link-check tools used by local
and CI checks. Run `mise install` to install them, then `./scripts/init.sh` to
run the full baseline: formatting check, clippy, nextest, doc tests, rustdoc,
`cargo xtask check-gen`, frozen Bun install and tests in `desktop/ui`, Swift
tests under `ios`, and the warnings-denied workspace build. nextest profiles
and timeouts live in `.config/nextest.toml` with retries disabled.

The test suite is classified by boundary: unit tests live in `src`, integration
tests are non-smoke `tests/*.rs` targets, and smoke tests end in `_smoke.rs`.
CI runs those tiers as parallel jobs behind one required `CI` aggregator,
alongside coverage (`cargo llvm-cov`, 80% workspace line floor), container
tests, contract/UI/Swift checks, hygiene checks from `./scripts/hygiene.sh`,
and macOS/Windows unit and integration tests. GitHub Actions are pinned to full
commit SHAs and updated by grouped Dependabot PRs; a weekly scheduled workflow
runs Cargo advisory and external documentation link checks.
