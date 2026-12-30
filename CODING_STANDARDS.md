# Coding Standards

This file records how Tessik code is written and reviewed. It is the repository
coding-standards source for the `/skill:code-review` Standards axis as well as
for human and agent contributors.

The authoritative decisions are `docs/adr/`; canonical vocabulary is
`GLOSSARY.md`; `docs/research/infinitary-product-brief.md` is background on
Infinitary, not a decision record for Tessik. When this file and an ADR disagree, the ADR wins and the file or
code is corrected in a reviewed change. Do not silently contradict an ADR or
introduce a second vocabulary.

## General principles

- Prefer correctness, simplicity, and boring explicit code over abstraction.
  Delete dead code and speculative seams; keep abstractions only where a real
  boundary or spec requires them.
- Hosts own typed facts, validation, state transitions, consent gates, and
  physical limits. Ambiguous judgments live in agent prompts or instructions.
  Never parse natural-language prose (model, Drone, Citizen, provider, report)
  to derive state, readiness, routing, consent, Activity visibility, error
  classification, or completion (ADR 0002, 0005, 0007, 0008, 0012).
- Derived state is computed at query time: Task readiness and blocked reasons,
  Activity, unread counts, process liveness, and cut-off pause are never stored
  as authoritative columns or inferred from prose (ADR 0002, 0005, 0007).
- Keep changes inside the claimed issue. Do not silently change verification
  rules or CI checks; those land as their own reviewed change. Eliminate
  obsolete code, aliases, and compatibility shims when migrating callers.
- Every boundary is fail-closed: malformed input, unknown fields at strict
  authoring or command boundaries, missing capability, invalid signature, or
  conflicting state returns a typed refusal and performs no partial write.
- Local-first and least privilege are defaults. No undisclosed network egress,
  telemetry, update checks, ambient credentials, or hidden authority (ADR 0011).
- Use canonical `GLOSSARY.md` terms and the plain-language rules in ADR 0009:
  never call the machinery "harness" on user-visible surfaces; hide
  implementation nouns (`Record`, `Event`, `Wake`, `Session`, `Artifact`,
  `Worktree`, `Integration branch`, `Card revision`, `Card resolution`) from
  Citizen-visible copy. Use `Repository` in prose and type names; `repoId`
  wire/database fields and the `tessik repo` CLI group are the documented
  code and CLI shorthands.

## Rust workspace and crate boundaries

- Cargo workspace layout: `tessik-contract`, `tessik-core`, `tessik-store`,
  `tessik-connect`, `tessik-agent`, `tessik-hub`, `tessik-relay`,
  `tessik-cli`, and `xtask`, beside `desktop/src-tauri` (`tessik-desktop`),
  `desktop/ui`, `ios/`, `resources/`, and `contract/fixtures/` (ADR 0001,
  0009, 0010).
- `tessik-core` stays pure and clock-injected: domain types, validation,
  transition gates, derived-state queries, classification, prompt/tool
  catalogs, and policy. It performs no filesystem, network, process, keychain,
  or ambient time/ID I/O (ADR 0001, 0005, 0007, 0008, 0012).
- `tessik-store` exclusively owns SQLite and hand-written SQL. No ORM. Domain
  validation stays in `tessik-core`; store methods execute validated commands
  and queries (ADR 0001, 0002).
- `tessik-hub` owns the loopback HTTP/WS server, paired TLS listener, git and
  worktree operations behind seams, keychain access, credential verification,
  sync workers, local check execution, and sidecar supervision (ADR 0008,
  0009, 0011, 0012).
- `tessik-agent` owns every OMP child process, verification, RPC framing,
  isolation, redaction, normalization, and lifecycle. `tessik-relay` depends
  only on contract/connect primitives and never imports domain or record logic
  (ADR 0001, 0004, 0011).
- `tessik-desktop` owns only the Tauri shell, sidecar supervision,
  single-instance behavior, native menus, window state, OS notifications,
  `hub.json` token read, and narrow main-window capabilities (ADR 0009).
- Fallible production paths return typed errors instead of panicking on
  untrusted input. Panics, `unwrap`, and `expect` are acceptable only for
  proven internal invariants that cannot be triggered by input or state.
- Format with `cargo fmt --all`; lint with
  `cargo clippy --workspace --all-targets --all-features --locked -- -D warnings`;
  test with `cargo nextest run --workspace --all-targets --locked` plus
  `cargo test --workspace --doc --locked`; build and document with warnings
  denied. Toolchains and tools are pinned with mise (`.mise.toml`, `AGENTS.md`).
- Comments explain invariants, security boundaries, and non-obvious decisions;
  they do not restate code. Do not leave commented-out code or debug prints.

## Contracts and generated artifacts

- Wire types, schemas, numeric limits, protocol version (`PROTOCOL_VERSION`),
  error codes, event payloads, and host-tool schemas live only in
  `tessik-contract`; no second hand-written wire schema exists in TypeScript,
  Swift, relay, CLI, or fixtures (ADR 0003, 0004, 0006, 0007).
- Wire conventions: camelCase JSON fields, adjacent `{type, content}` tagging
  for discriminated unions, RFC3339 UTC timestamp strings, UUID/ID strings,
  base64url keys and signatures, snake_case event type strings, and no
  untagged enums or non-string map keys (ADR 0003). Credential verification
  uses one shared `CredentialVerification` enum (`unverified | verified |
  rejected`) across provider, GitHub, and Curved credential statuses.
- Client decoding ignores unknown JSON fields. Unknown event types or payload
  decode failures trigger snapshot resync; unknown error codes fall back to a
  generic error; minor versions are additive only (ADR 0003).
- Generated files are never hand-edited: contract types
  (`desktop/ui/src/contract/generated.ts` and
  `ios/Sources/TessikContract/Generated.swift`), design tokens
  (`design/tokens.json` to generated CSS and Swift), and messages
  (`design/messages/en.json` to generated TypeScript and Swift accessors) come
  from `xtask gen`; `xtask check-gen` fails on drift (ADR 0009).
- Canonical fixtures for every request, response, command, event, error, auth
  exchange, frame, and accepted or refused transition live under
  `contract/fixtures/` and round-trip in Rust, Bun, and Swift tests (ADR 0003).
- TypeScript and Swift contract dispatchers are thin tag-matching layers over
  generated decoders. They contain no independent schema definitions
  (ADR 0003).
- A new command, event, effect, error code, role, status, link kind, or field
  updates the contract type, canonical fixtures, generated artifacts, and
  tests in the same change. Numeric limits and timeouts live once as contract
  or core constants asserted by tests (ADR 0003, 0006).

## Persistence and state

- One foreground `tessik-hub` process owns one authoritative SQLite Record at
  `<TESSIK_HOME>/hub.db`. All writes go through one `tessik-store` writer
  thread with a read-only pool (ADR 0001, 0002).
- Every command is one writer-thread transaction covering all state changes,
  durable event inserts, and command receipt. Events are emitted or fanned out
  only after commit (commit-then-emit) (ADR 0002, 0003).
- SQLite opens with WAL, `synchronous=NORMAL`, `foreign_keys=ON`, and
  `busy_timeout=5000`. Do not change durability pragmas without a new decision
  (ADR 0002).
- Schema conventions: TEXT UUIDv7 entity ids generated in the domain layer;
  `events.seq` is the only integer key (`INTEGER PRIMARY KEY AUTOINCREMENT`,
  monotonic, never reused); timestamps are UTC epoch milliseconds in SQLite
  and RFC3339 at the contract boundary; queryable fields and relations are
  normalized columns or tables; JSON TEXT is only for opaque contract
  payloads; status columns are TEXT with `CHECK` constraints; foreign keys use
  explicit `RESTRICT` or `CASCADE` (ADR 0002).
- Migrations are embedded forward-only SQL files named `NNNN_slug.sql`, one
  transaction per migration, run before the writer accepts commands. Refuse a
  database whose `user_version` is newer than the binary supports; never
  mutate before refusing (ADR 0002, 0012).
- Immutable records stay immutable: card revisions and replies are never
  edited or deleted; answered or withdrawn Cards freeze; terminal Tasks and
  Drones are immutable; events are append-only. Recovery creates new records
  (a new Task with `replaced_by`, a new Card revision, a new Drone attempt)
  rather than mutating history (ADR 0002, 0006, 0008).
- Raw OMP JSONL transcripts, token deltas, prompts, and session files never
  enter SQLite; large blobs and transcripts live under `<TESSIK_HOME>` with
  metadata in SQLite (ADR 0002, 0004).
- Artifacts are immutable content-addressed blobs under
  `<TESSIK_HOME>/artifacts/<sha256[0..2]>/<sha256>`, written through a
  same-filesystem temp file, fsync, atomic rename, then metadata insertion in
  the next transaction. Never inline artifact bytes in `hub.db`, events, or
  Card JSON (ADR 0002, 0003).
- Durable events carry compact typed facts and entity references only; never
  Card bodies, artifact bytes, report or evidence bodies, prompts, transcripts,
  token deltas, or secrets. Event schemas live in `tessik-contract`; the
  Activity-visible subset is declared once in the contract (ADR 0002, 0003,
  0006).
- Absent numeric facts stay `NULL` or absent, never `0`. Do not guess missing
  fields from adapter or provider output (ADR 0004, 0005).

## Errors and refusals

- Domain and protocol failures are typed errors with stable contract codes and
  human-readable messages. Refusals write nothing and return the type the
  caller can act on; a refusal carries what passes (ADR 0003, 0007). Domain
  refusals may add an optional typed `details` object carrying only safe
  structured fields such as `repoId`, branch name, repo-relative project-file
  `path`, or `field`; CLI output prints the typed code and safe details.
- Error envelopes never include internal paths, SQL, OMP stderr, prompts,
  tokens, secrets, or raw provider text. `requestId` correlates a client error
  with Hub logs (ADR 0003, 0011).
- Provider cut-offs are classified only from typed adapter fields
  (`stopReason`, `errorStatus`, `errorId`, `retryable`) plus host state such as
  missing keys; never parse `errorMessage` prose (ADR 0004, 0005).
- Retry only as specified: at most one automatic retry for `network_transient`
  after the ADR 0005 delay; no automatic retries for auth, rate limit, context
  overflow, or unknown failures; Sub-Mind never retries. Never retry into a
  wall or silently switch models or providers (ADR 0005).
- Curved-owned fields on linked Tasks are read-only locally. Sync write-back
  is idempotent, uses a durable operation log and exact-body or current-status
  checks, and never blocks or rolls back local transitions (ADR 0008, 0012).

## Security, secrets, and filesystem boundaries

- Egress is a closed allowlist owned by `tessik-core`: DeepSeek, z.AI, pinned
  OMP catalog refresh, configured self-hosted relay, project push gateway,
  GitHub and Curved, paired local phone and Bonjour, and the configured local
  JEV endpoint when added later. No telemetry, analytics, diagnostics upload,
  update checks, or unspecified destinations. Adding any default destination
  requires an ADR. The Mind gets no network tool; Card frames have no network
  access (ADR 0011).
- Secrets use a core wrapper with redacted `Debug`, no serialization into
  contract state, and zeroization on drop, plus a keychain seam with service
  `dev.tessik.hub`, typed store/load/delete errors, no plaintext fallback, and
  an in-memory test backend for tests only (ADR 0005, 0011).
- Secret values never appear on disk, in argv, logs, session files, OMP
  `agent.db`, Card bodies, error messages, URLs, query strings, or HTTP
  responses. Loaded provider key values are replaced with `[redacted]` and
  bearer or API-key header patterns are filtered. Views receive only
  non-secret `{provider, configured, verification}` state (ADR 0005, 0011,
  0012).
- OMP children launch with a cleared minimal environment, an isolated `0700`
  per-Session home, only the active role provider's key injected in the
  environment, and `SSH_AUTH_SOCK` removed. Never pass secrets with
  `--api-key` or store them in OMP's own auth state (ADR 0004, 0011).
- `<TESSIK_HOME>` and every Hub-owned directory are `0700`; every state,
  config, log, artifact, session, key, and lock file is `0600` (owner-only ACL
  on Windows). Session homes are `0700`; native JSONL, transcripts, system
  prompts, and prompt files are `0600` (ADR 0004, 0011). Git-managed trees
  under `<TESSIK_HOME>/repos/`, `workspaces/`, and `worktrees/` are an
  explicit exception: their root directories are owner-only `0700` and symlink
  roots are refused, but checked-out contents are never recursively chmodded
  or symlink-scanned because git trees legitimately contain symlinks and
  executable bits.
- Hub logs rotate at 10 MiB by 5 files outside the database. Never log
  prompts, tool arguments or results, raw JSONL frames, transcripts, request
  headers, query strings, payload bodies, or secrets; OMP stderr is read in
  bounded 16 KiB lines and filtered (ADR 0004, 0011).
- Loopback HTTP and WebSocket validates the exact `Host: 127.0.0.1:<port>`,
  compares bearer tokens in constant time, accepts only the exact configured
  `Origin` allowlist (no `Origin` requirement for CLI or plugin traffic that
  presents a bearer token, still requiring loopback `Host`), and sets no CORS
  headers, wildcard origins, browser cookies in V1, or query-string tokens
  (ADR 0009, 0011).
- Per-card loopback listeners bind `127.0.0.1:0` only, serve `GET` only,
  require exact `Host`, set no cookies or CORS, use a random 256-bit path
  token, serve only that Card's document, send `nosniff`, `no-store`, and
  `no-referrer`, tear down on unmount, respect the 8-frame cap, and never log
  the token (ADR 0006, 0011).
- Keychain custody is spec-defined: provider keys `deepseek`, `zai`, optional
  `local_jev`, GitHub `github:<host>`, Curved `curved:<origin>`, relay
  `relay:<relay-origin>`, and webhook `github-webhook:<repoId>`, all under
  `dev.tessik.hub`. Erase-all removes `keys/` and every keychain account under
  that service, reporting typed cleanup failures (ADR 0005, 0011, 0012).
- Cards: host chrome is trusted and holds every effect-bearing action; the
  freeform body renders verbatim only in an opaque sandbox
  (`<iframe sandbox="allow-scripts">`, never `allow-same-origin`) with strict
  CSP (`default-src 'none'`, hash-pinned bridge, body script hashes, raster
  `data:` images only, no network, storage, or eval). There is no HTML
  sanitizer boundary. Card frame requests are bounded and validated;
  effect-bearing action ids are never declared to frames; the host dispatches
  on typed `effect`, never on action id (ADR 0006, 0009, 0011).

## OMP runtime and agent authority

- `resources/omp/manifest.json` pins one standalone OMP version per supported
  target with SHA-256 hashes and capability flags. Resolve only
  `TESSIK_OMP_BIN` (hash-verified), `<TESSIK_HOME>/omp/<version>/omp`, or the
  bundled resource; never fall back to `PATH`, ambient installs, or npm at
  runtime. Verify owner, mode, and hash before spawn (ADR 0004).
- One OMP child serves one Session in an isolated per-Session home with fixed
  launch arguments, `--no-extensions --no-skills --no-rules --no-lsp --no-pty`,
  the strict config overlay, and a `0600` system-prompt file (ADR 0004, 0007,
  0013). Mind uses `--no-tools`; Drones use exactly
  `--tools read,bash,edit,write`.
- Mandatory RPC v2 handshake; enforce frame and reassembly caps, bounded queues
  with backpressure, command timeouts, process-tree teardown, and fail-closed
  capability, tool-surface, and schema-hash checks before any prompt
  (ADR 0004).
- Every host tool call runs the Rust `HostToolHandler` gate in `tessik-core`
  before any handler side effect, inside the same writer transaction as the
  state change and events. Validate schema, bounds, author, effect, scope,
  derived state, and sensitivity; refuse unknown fields, ids, and effects
  (ADR 0004, 0006, 0007, 0008).
- The Mind has no built-in tools, shell, filesystem, network, MCP, extensions,
  skills, rules, raw transcripts, secrets, or host authority. Its capabilities
  are only the closed typed host-tool catalog; authoring is host-stamped;
  agent-authored Cards carry only effect-free actions; it never answers Cards,
  dispatches host-only effects, or changes settings, keys, roles, directions,
  or pairings (ADR 0007).
- Drones get only the closed host-tool set (`read_guidance`, card tools,
  `submit_report`) plus the built-in allowlist. Drone report and evidence prose
  is content and never parsed for state. The unsandboxed same-user `bash`
  residual is accepted and documented; do not present worktree isolation as an
  OS security boundary (ADR 0008, 0011).
- Special Circumstances reviewers are first-class Drones on the same Task,
  require a `done` reviewed Drone on a different provider, use a detached
  worktree at the reviewed head with no branch and no push, and discard edits
  when pooled (ADR 0005, 0008).
- Raw OMP events never leave `tessik-agent`; normalize them into the single
  `tessik-contract` `SessionEvent` union for live streams and the app-owned
  transcript. Raw transcripts are never served verbatim (ADR 0003, 0004).
- Guidance (Contingencies, Project instructions, personal instruction file,
  personal Skills) is advisory prose only: never executable, never discovered
  by OMP, never auto-selected, never granting tools, hooks, MCP, or authority.
  Project files are read as git objects from the release branch, never a
  worktree; validation is atomic and fail-closed; caps are typed refusals
  (`guidance_too_large`, `project_file_invalid`), never silent truncation
  (ADR 0012, 0013).

## Task, Card, and delivery behavior

- Lifecycle states and legal transitions are contract-defined and enforced in
  `tessik-core`; never invent surface-only mutations. Task readiness and
  blocked reasons, settlement gates (open status, no active Drone, no open
  children), one active Drone per Task, immutable terminal Tasks, and explicit
  `settle_task(done|dropped)` follow ADR 0007 and ADR 0008.
- Cards have one strict shape with no `kind`: non-empty actions make a
  decision (1 to 4 actions, exactly one `default: true`), no actions make a
  note that cannot be answered. Validation is strict at every authoring and
  command boundary; action ids are opaque; first resolution wins; duplicate
  `commandId` returns the stored result, conflicting payload returns
  `conflict` (ADR 0003, 0006).
- Card threads are immutable replies and never resolve a Card; read state is
  global, quiet, and monotonically set once; revisions are immutable; answered
  or withdrawn Cards freeze (ADR 0006).
- Drones never push or talk to the forge. Delivery starts once on settling
  `done`, is independent of Task outcome, uses Hub-managed clones and the
  normalized Forge seam, squash-merges feature PRs into integration, and keeps
  one promotion PR per Repository. Risky changes always require a single-use
  consent Card pinned to `{repo, target branch, head SHA, operation}` and
  invalidated by head change, withdrawal, or completion; evidence is never
  consent (ADR 0012).
- Check facts are typed, keyed to one commit SHA, and only the latest result
  per required check name on the exact current head SHA gates. Stale, running,
  or missing required checks block; no timeout guesses; Drones cannot declare
  check facts (ADR 0012).
- Blocked delivery stays blocked with PR and branch intact and never reopens a
  terminal Task; recovery uses a Card or a new standalone Task or Curved issue
  (ADR 0012).
- Curved sync mirrors only non-spec `todo` and `in_progress` issues, keeps
  Curved-owned fields read-only locally, and writes back exact legal
  transitions idempotently; never create Curved issues from Tessik in V1
  (ADR 0008, 0012).

## Desktop, design system, and surfaces

- Desktop is Tauri 2 (`desktop/src-tauri`) hosting shared React and
  TypeScript `desktop/ui`; Bun is the only JavaScript toolchain (no Node,
  pnpm, or Electron). The Hub is API-only in V1 with no static UI serving,
  browser cookie or CSRF, or CORS path; the Tauri transport adapter uses
  `hub.json` `{baseUrl, token}` read via a narrow Rust command, holds the token
  only in webview memory (never localStorage, URLs, or logs), and never proxies
  domain commands over Tauri IPC. `withGlobalTauri` stays false and
  `assetProtocol` stays disabled (ADR 0009, 0011).
- Views keep no authoritative Record. Desktop stores only disposable UI
  preferences and window geometry; Neural Lace may keep a disposable cache
  tagged `{recordId, seq}` cleared on mismatch or resync and never uses it to
  answer a command or resolve a Card (ADR 0003, 0009, 0010).
- All visual values come from generated design tokens (`design/tokens.json`);
  never hand-copy colors, spacing, radii, borders, elevation, focus, state, or
  motion values. V1 is locked dark using the Curved palette and semantic roles;
  no gradients or glass; motion respects reduced motion (ADR 0009).
- All user-visible strings come from the shared message catalog
  (`design/messages/en.json` generated accessors); no hard-coded UI copy in
  desktop or iOS. Copy follows plain-language rules, canonical nouns, hidden
  implementation nouns, and never says "harness" (ADR 0009).
- V1 targets WCAG 2.2 AA: contrast floors, visible focus, full keyboard
  operability (`Mod` means Cmd on macOS and Ctrl elsewhere), screen-reader
  labels and announcements, reduced motion, focus restoration, and destructive
  confirmation dialogs (ADR 0009).
- Desktop Card host chrome is trusted React outside the body frame; the shared
  TypeScript bridge is bundled unchanged (no Swift reimplementation); artifacts
  open only in host-owned viewers fetched by host chrome with View auth
  (ADR 0006, 0009).
- iOS: iOS 17+, Swift 6, SwiftUI with Observation, no third-party
  dependencies; targets `NeuralLace`, `NeuralLaceKit`, the notification
  extension, plus generated `TessikContract` and `TessikDesign`. The phone is
  View-only, stores only Hub pin and id, device id, and device keys (no
  provider, GitHub, Curved, or relay secrets), keeps session tokens in memory
  only, and creates one non-persistent `WKWebView` per shown Card with
  fixed-path scheme handler, navigation refusal, native hashing, watchdog, and
  held-until-shown activation (ADR 0006, 0010, 0011).
- Pairing and auth details: TLS 1.3 pinned Hub key checked before sending a
  pairing code or challenge; single-use hashed pairing code with constant-time
  comparison; signed challenge auth; immediate revocation closes sockets,
  rejects new challenges and commands, clears push registration, and stops
  sends; phone never binds wildcard addresses (ADR 0003, 0010, 0011).
- Push and relay boundaries: the relay sees only opaque envelopes, metadata,
  and the bounded raw GitHub webhook queue; the gateway sees only tokens,
  grants, ciphertext, sizes, and timing; HPKE Auth mode
  `P256_SHA256_AES_GCM_256` envelopes use fresh ephemeral keys, bounded AAD,
  replay and expiry rejection, and the 4 KiB APNs budget (ADR 0010, 0011).

## Testing and verification

- Tests are classified by boundary: **unit test** (one crate's pure or
  isolated logic in `src`, no child process or network), **integration test**
  (public crate seams and multiple units in-process under non-smoke
  `tests/*.rs`), and **smoke test** (real binaries or end-to-end surfaces in
  `*_smoke.rs` targets, such as the Hub binary over HTTP/WS). Preserve
  highest-seam testing: add unit tests for pure logic, integration tests for
  cross-unit public seams, and smoke tests for real-process guarantees rather
  than duplicating behavior across tiers.
- `./scripts/init.sh` is the baseline; `./scripts/init.sh --no-install` reruns
  checks and build offline. Before reporting done, `./scripts/clean-state.sh`
  must pass (baseline, no conflict markers, debug leftovers, temporary
  artifacts, or skipped tests, codegraph fresh, clean tree).
  `./scripts/hygiene.sh` runs the CI hygiene set locally: markdown lint,
  shellcheck, actionlint, zizmor, gitleaks, typos, `cargo deny` bans/licenses/
  sources, cargo-machete, and the clean-state scans. CI splits the baseline
  into parallel lint/unit/integration/smoke/coverage/container/contract-ui/
  hygiene/platform jobs behind one required `CI` aggregator check, enforces
  80% workspace line coverage with `cargo llvm-cov`, runs macOS/Windows unit
  and integration tests, and runs weekly scheduled advisory and link checks
  (`AGENTS.md`).
- Tests must prove observable behavior, boundaries, refusals, transitions, and
  security invariants required by the relevant ADR or spec. Prefer
  deterministic, isolated tests with injected clocks and IDs and temporary Hub
  homes; no network, real keychain, real OMP binary, sleeps, or time-dependent
  assumptions in the default suite. OMP tests use a scripted RPC stand-in; the
  keychain tests use the in-memory backend (ADR 0004, 0005, 0011).
- Contract fixtures round-trip in Rust, Bun, and Swift; generated artifact
  drift is checked by `xtask check-gen`; permission, redaction, containment,
  and loopback tests assert the real boundary (ADR 0003, 0004, 0006, 0009,
  0010, 0011).
- Container tests are marked `#[ignore = "requires container runtime"]` with
  the `container_` name prefix; ordinary test runs skip them and CI runs them
  explicitly in the Linux container job. nextest runs with retries disabled
  and per-test slow timeouts (`AGENTS.md`).
- Do not write tautological tests that merely echo wiring, source text,
  defaults, or mock implementations. Assert behavior and observable outcomes.
  Every behavior change records the exercised evidence (command or scenario and
  output) on its Curved issue (`AGENTS.md`).
- Bug fixes reproduce the failure first and keep a regression test for a
  plausible consumer-visible bug; leave no skipped or focused test markers or
  temporary scaffolding behind.

## Documentation and repository hygiene

- `docs/adr/` holds decision records; new architectural decisions get a new
  ADR. Do not silently override an existing ADR; surface conflicts in the
  issue or review. `GLOSSARY.md` is canonical vocabulary;
  `docs/research/infinitary-product-brief.md` is background only. Never edit auto-generated files or `CHANGELOG.md` manually.
- Markdown must pass
  `npx --yes markdownlint-cli2@0.18.1 "**/*.md" "#node_modules"`; use fenced
  code blocks with a language, one top-level heading, blank lines where
  required, and no bare URLs or trailing whitespace.
- Curved is the only issue tracker. Never create local TODO, backlog, or story
  files. Keep docs accurate and present-tense; link to canonical files instead
  of duplicating them.
- Living documentation under `docs/` is indexed in `docs/README.md`. A new
  subsystem with real behavior gets one present-tense living page, updated in
  the same change and registered in the index. Living docs contain no history,
  evidence, or status records; those stay in git and Curved.
  `cargo xtask check-docs` verifies the index plus relative link and
  repo-rooted path integrity.
- Scripts are shellcheck-clean, use `set -euo pipefail` (or a documented
  equivalent), quote expansions, and avoid destructive operations without
  explicit intent.

## Git and review workflow

- One claimed Curved issue at a time. Work on a feature branch cut from
  `working` named `<KEY>-<slug>`; never commit or push directly to `working` or
  `main`. Feature PRs target `working`, use a PR body generated with
  `/skill:pr`, and land via the auto-merge job in CI as merge commits. The
  `working` to `main` promotion PR is human-only: never merge, approve, or
  auto-merge it. Return the working tree to up-to-date `main` after the work is
  complete and green (`AGENTS.md`).
- Keep commits focused and reference the Curved issue key. Do not include
  unrelated refactors or formatting churn in a feature diff; record scope
  changes on the issue.
- Every change keeps `./scripts/init.sh` and `./scripts/clean-state.sh` green
  and records verification evidence on the issue (`AGENTS.md`).
