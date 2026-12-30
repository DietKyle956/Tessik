# Workspace architecture

Tessik is a single monorepo: one Cargo workspace for the Rust crates and
tooling, plus the contract-generated TypeScript and Swift sources, shared
runtime resources, canonical contract fixtures, documentation, and scripts.
This page maps the repository layout, crate ownership boundaries, contract
generation pipeline, toolchains, and verification suites. Decisions live in
[`docs/adr/`](../adr/); vocabulary lives in
[`GLOSSARY.md`](../../GLOSSARY.md).

## Cargo workspace

The workspace root `Cargo.toml` lists `crates/*` and `xtask`. It uses edition
2024, resolver 3, `rust-version = "1.100"`, `publish = false`, and the
workspace lint `unsafe_code = "deny"`.

| Crate | Path | Ownership boundary | Workspace dependencies |
| --- | --- | --- | --- |
| `tessik-contract` | `crates/tessik-contract` | The single home of wire types, protocol version, error codes, event payloads, Card and frame types, Session event types, model role, thinking level, role assignment, provider status, Sub-Mind answer types, and usage record event types, shared numeric bounds, bridge envelope types, and canonical fixtures. Split into `lib.rs`, `bridge.rs`, `card.rs`, `cutoff.rs`, `frame.rs`, `roles.rs`, `session.rs`, `sub_mind.rs`, and `usage.rs`. | None |
| `tessik-core` | `crates/tessik-core` | Pure domain and security logic: domain types, validation, transition gates, derived-state queries, Card and frame assembly, Card effect gate and execution planning in the `card_effect.rs` module, host-tool authorization, Session ledger validation, prompt and tool policy, model role defaults, resolution, and validation in the `model_roles.rs` module, pure Session model-target resolution and change planning in the `session_roles.rs` module, the bounded one-shot Sub-Mind question seam and V1 abstention in the `sub_mind.rs` module, usage ledger identifiers and input validation in the `usage.rs` module, secret wrapper, keychain seam, egress allowlist, and redaction. Performs no filesystem, network, process, or keychain I/O. Identifier helpers in `card.rs`, `session.rs`, `artifact.rs`, and `usage.rs` call `Uuid::now_v7()`, which reads ambient time; this conflicts with [ADR 0001](../adr/0001-workspace-and-process-architecture.md)'s rule that `tessik-core` stays pure and clock-injected with no ambient time or ID I/O. These helpers do not comply with that rule. | `tessik-contract` |
| `tessik-store` | `crates/tessik-store` | Sole owner of SQLite and hand-written SQL: one writer thread, a read-only pool, commit-then-emit transactions, and embedded forward-only migrations under `<TESSIK_HOME>/hub.db`. | `tessik-core`, `tessik-contract` |
| `tessik-connect` | `crates/tessik-connect` | Doc-comment-only placeholder for shared connectivity primitives. | None |
| `tessik-agent` | `crates/tessik-agent` | The OMP runtime adapter: pinned OMP manifest parsing and binary verification, RPC v2 framing and codec, child-pipe connection and queues, Session lifecycle and live role-target switching, launch isolation, normalization, transcript handling, and the scripted stand-in binary used by tests. Raw OMP events are normalized into contract `SessionEvent` values. | `tessik-contract`, `tessik-core` |
| `tessik-hub` | `crates/tessik-hub` | The foreground Hub process: home and lock handling, configuration, bootstrap token, loopback HTTP and WebSocket server, the `CardFrameRegistry` per-Card frame listener seam, artifact handling, publisher, runtime lifecycle, keychain backend, provider key custody and recovery, turn cut-offs, usage ingestion, structured logging, and effect handling. Modules: `artifacts`, `card_frame`, `config`, `cutoffs`, `effects`, `error`, `home`, `keychain`, `logging`, `provider_keys`, `provider_status`, `publisher`, `runtime`, `server`, `session_roles`, `token`, `usage`, `ws`. | `tessik-agent`, `tessik-contract`, `tessik-core`, `tessik-store` |
| `tessik-relay` | `crates/tessik-relay` | Doc-comment-only placeholder for the minimal-dependency opaque relay tunnel. | None |
| `tessik-push` | `crates/tessik-push` | Doc-comment-only placeholder for the push gateway. | None |
| `tessik-cli` | `crates/tessik-cli` | Same-user non-browser CLI. Reads `hub.json`, authenticates with the bootstrap bearer token over loopback, and speaks only the contract protocol. Implements `status`, `settings roles get`, `set`, and `clear`, `provider status`, `provider key save`, `remove`, and `verify`, and `card answer <card_id> <action_id>`. Production dependency: `tessik-contract`. Dev-dependencies `tessik-core` and `tessik-store` support the real-Hub card answer smoke test in `crates/tessik-cli/tests/card_smoke.rs`. | `tessik-contract`; dev-dependencies `tessik-core`, `tessik-store` |
| `xtask` | `xtask` | Dev and CI tooling: `gen`, `check-gen`, `check-docs`, `card-harness --check`, `omp-manifest` check and update, and `omp-probe`. Invoked through the Cargo alias `cargo xtask` in `.cargo/config.toml`. Dev-only; no runtime crate depends on it. | `tessik-agent`, `tessik-contract`, `tessik-core`, `tessik-store`, `tessik-hub` |

Crate boundaries and process ownership follow
[ADR 0001](../adr/0001-workspace-and-process-architecture.md), with the
Desktop and shared design decisions in
[ADR 0009](../adr/0009-desktop-app-and-shared-design-system.md) and the
Neural Lace and connectivity decisions in
[ADR 0010](../adr/0010-neural-lace-iphone-app-and-connectivity.md).

### Placeholder areas

The following repository seams contain only a doc comment or `.gitkeep`:

- `tessik-connect`, `tessik-relay`, and `tessik-push` are doc-comment-only
  crate placeholders. Their intended boundaries are recorded in their crate
  docs and [ADR 0010](../adr/0010-neural-lace-iphone-app-and-connectivity.md).
- `desktop/src-tauri` contains only `.gitkeep`.
- `design` contains only `.gitkeep`.

See [Architecture overview](overview.md#implemented-and-reserved) for the
implemented-versus-reserved status summary.

## Repository layout

- `crates/` and `xtask/`: the Cargo workspace crates listed above.
- `desktop/ui`: Bun package holding the generated TypeScript contract and
  bridge files plus the TypeScript Card bridge runtime and tests. Its
  `desktop/ui/src/contract/` contains `generated.ts` with dispatch and fixture
  tests; `desktop/ui/src/generated/` contains `bridge.ts` and
  `bridgeConstants.ts` with tests; `desktop/ui/src/bridge/` contains the
  shared bridge runtime modules and tests;
  `desktop/ui/scripts/build-bridge.ts` builds the bridge bundle. It is not a
  React UI application.
- `desktop/src-tauri`: empty placeholder directory for the Tauri shell.
- `ios`: Swift 6 package with one library product, `TessikContract`, holding
  `Generated.swift` and `GeneratedBridge.swift` plus Swift contract and
  bridge tests. It contains no Neural Lace app or UI modules.
- `resources/bridge/bridge.js`: the canonical self-contained Card bridge
  bundle that xtask pins into generated files.
- `resources/omp/manifest.json`: the pinned standalone OMP manifest, with a
  top-level `version` and `protocol`, per-target `url` and `sha256` entries,
  and capability flags.
- `contract/fixtures/`: canonical compact single-line JSON fixtures with
  alphabetically sorted keys and a trailing newline, covering requests,
  responses, commands, events, errors, WebSocket frames, cards, sessions, and
  bridge messages. `contract/fixtures/invalid/` holds refused validation
  fixtures, and `contract/fixtures/containment/` holds the Card frame
  containment corpus. Rust tests in `tessik-contract` and `tessik-hub`,
  Bun tests under `desktop/ui`, and Swift tests under `ios` exercise them.
- `docs/`: architecture pages, ADRs under `docs/adr/`, research notes under
  `docs/research/`, and the living-page ownership index in
  [`docs/README.md`](../README.md).
- `scripts/`: `init.sh` (baseline runner and git hook setup), `hygiene.sh`
  (shared hygiene checks), `clean-state.sh` (end-of-session gate),
  `check-main-merge.sh`, and `open-promotion-pr.sh`.
- `.githooks/pre-push`: refuses direct pushes that update `main` or `master`;
  `scripts/init.sh` installs `core.hooksPath = .githooks`.
- `.github/workflows/`: `ci.yml`, `scheduled.yml`, `main-guard.yml`, and
  `promote.yml`.
- `.config/nextest.toml`: nextest profiles `default`, `container`, and
  `omp-contract`, all with retries set to 0.

## Contract generation pipeline

Wire types live only in `tessik-contract`, annotated with `#[typeshare]`. No
second hand-written wire schema exists in TypeScript, Swift, relay, CLI, or
fixtures ([ADR 0003](../adr/0003-hub-view-contract.md)).

`cargo xtask gen` runs `typeshare-core` 1.13.4 in process and writes:

- `desktop/ui/src/contract/generated.ts`
- `ios/Sources/TessikContract/Generated.swift`

The generator appends runtime decoders, canonical encoders, and tag-matching
dispatch code derived from the same parsed contract model, including field
names and types, serde tag and content keys, enum wire values, event payload
types, frame kinds, and null-encoding semantics. Both files start with a
deterministic generated header. Generated files are never hand-edited; change
the Rust contract source and regenerate.

`cargo xtask check-gen` regenerates every output in memory and compares it
with the committed tree. Missing or drifted files are printed to stderr and
the command exits nonzero without writing.

The bridge generator in the same registry reads
`resources/bridge/bridge.js` in process, hashes its exact UTF-8 bytes with
SHA-256, and emits:

- `crates/tessik-core/src/bridge_generated.rs`
- `desktop/ui/src/generated/bridge.ts`
- `ios/Sources/TessikContract/GeneratedBridge.swift`
- `desktop/ui/src/generated/bridgeConstants.ts`

The first three artifacts embed the bridge script and its lowercase hex
SHA-256 pin (`FRAME_BRIDGE_SHA256` / `frameBridgeSha256`). A missing or
non-UTF-8 bridge source is a hard error. `crates/tessik-core/build.rs`
recomputes the hash at build time and fails the build when the pinned constant
disagrees with the bridge bundle. The constants generator resolves the shared
protocol version and numeric bounds from `pub const` declarations in
`crates/tessik-contract/src/` and fails generation on a missing, malformed,
cyclic, or unresolvable constant; `desktop/ui/src/bridge/constants.ts`
re-exports those values.

The generator registry is the single extension point for generated artifacts.
A generator implements the `Generator` trait, reads from the repository root,
and returns `GeneratedFile` values with relative paths and exact bytes without
writing files itself. `GeneratorRegistry::baseline()` registers the contract
generator followed by the bridge generator, and both `gen` and `check-gen`
use the baseline registry, so new generators are picked up without CLI
changes.

## xtask commands

`cargo xtask` treats the current working directory as the repository root.
Unknown commands, missing flags, and extra arguments exit 2 with usage.

- `cargo xtask gen`: regenerate every committed generated file.
- `cargo xtask check-gen`: read-only drift check for every generated file.
- `cargo xtask check-docs`: read-only verification of living-documentation
  ownership in `docs/README.md`, relative Markdown link resolution under
  `docs/`, and repo-rooted backticked paths in living pages, `AGENTS.md`, and
  the root `README.md` when present.
- `cargo xtask card-harness --check`: boot an ephemeral real `tessik-hub`
  against a temporary home and Record, seed fixture Cards, evidence, and
  Artifacts, exercise the authenticated HTTP Card, thread, revision, event,
  Activity, and artifact surface, serve the reference host page, run the
  containment corpus and per-card loopback lifecycle checks, verify clean
  shutdown, and remove the temporary home. Each check prints
  `PASS <name>` or `FAIL <name>: <detail>`.
- `cargo xtask omp-manifest --check`: validate
  `resources/omp/manifest.json` through the shared parser in `tessik-agent`
  and verify any staged target binaries by SHA-256. Never performs network
  access or writes files.
- `cargo xtask omp-manifest --update --version <version> --assets-dir <dir>`:
  rewrite the manifest deterministically from local standalone release assets
  and compute hashes offline.
- `cargo xtask omp-probe`: run the opt-in pinned-binary contract probe in an
  isolated temporary home, verify its report, optionally write it atomically,
  and by default record the measured native mid-turn steering capability in
  the manifest after verifying output and pins. `--no-record` skips manifest
  mutation, `--skip-if-unconfigured` skips cleanly when no verified binary is
  configured, and `--verify-output <path>` validates an existing report
  without running a binary.

The default test suite and CI use the scripted OMP stand-in and do not spawn
a real OMP binary. The ignored real-binary smoke test is gated on
`TESSIK_OMP_CONTRACT=1`.

## Toolchains and baseline

Toolchains and tools are pinned in `.mise.toml`:

- Rust 1.100.1, Bun 1.3.14, Swift 6.4.3.
- `cargo-nextest` 0.9.154, `cargo-llvm-cov` 0.9.4, `cargo-deny` 0.22.3,
  `cargo-machete` 0.10.1.
- `actionlint` 1.7.12, `shellcheck` 0.10.0, `zizmor` 1.33.1, `gitleaks`
  8.24.3, `typos` 1.53.0, `markdownlint-cli2` 0.18.1, `lychee` 0.24.2.

Run `mise install` to install them. `./scripts/init.sh` runs the full local
baseline: `cargo fmt --all -- --check`, clippy with all targets, all features,
`--locked`, and `-D warnings`, nextest over the workspace with all targets and
`--locked`, doc tests, rustdoc with warnings denied, `cargo xtask check-gen`,
`cargo xtask check-docs`, frozen Bun install and Bun tests under
`desktop/ui`, Swift tests under `ios`, and a workspace build with warnings
denied. `--no-install` skips `mise install`; the script also sets
`core.hooksPath` to `.githooks` when no other path is configured.

`./scripts/clean-state.sh` runs a six-part end-of-session gate: the baseline
unless `--skip-baseline`, temporary-artifact detection, merge-conflict marker
scan, debug-leftover scan, optional codegraph freshness check, and an
advisory working-tree check. `./scripts/hygiene.sh` runs the shared hygiene
suite used by CI.

## Verification and security suites

### Test tiers

Unit tests live in crate `src` targets, integration tests are non-smoke
`tests/*.rs` targets, and smoke tests use the `_smoke.rs` suffix. CI selects
them with nextest expressions:

| CI job | Required scope |
| --- | --- |
| `rust-lint` | Formatting check, workspace clippy with warnings denied, warnings-denied workspace build, and rustdoc with warnings denied. |
| `rust-unit` | Nextest `kind(lib) + kind(bin)` plus workspace doc tests. |
| `rust-integration` | Nextest `kind(test) - binary(/.*_smoke/)`. |
| `rust-smoke` | Nextest `binary(/.*_smoke/)`. |
| `coverage` | `cargo llvm-cov nextest` over the workspace with `--fail-under-lines 80`. |
| `container` | Ignored tests matching `container_` under the `container` nextest profile. |
| `contract-ui` | `check-gen`, `check-docs`, frozen Bun install and tests under `desktop/ui`, and `swift test --package-path ios`. |
| `hygiene` | `./scripts/hygiene.sh` plus dependency review on pull requests. |
| `platform` | Clippy, unit tests, integration tests, and warnings-denied build on macOS and Windows. |
| `ci` | Required aggregator that fails unless every job above succeeds. |

CI runs on pull requests targeting `working` and on pushes to `working`, with
GitHub Actions pinned to full commit SHAs. A non-required `auto-merge` job
merges eligible pull requests through `working`. The weekly
`.github/workflows/scheduled.yml` runs `cargo deny --locked check advisories`
and `lychee --no-progress --accept 200,204,206,429 .`.

### Hygiene checks

`./scripts/hygiene.sh` runs:

- `markdownlint-cli2 "**/*.md" "#node_modules"` with configuration in
  `.markdownlint-cli2.jsonc`.
- `shellcheck` over `scripts/init.sh`, `scripts/clean-state.sh`,
  `scripts/check-main-merge.sh`, `scripts/open-promotion-pr.sh`,
  `scripts/hygiene.sh`, and the POSIX shell hook `.githooks/pre-push`.
- `actionlint` over workflows and `zizmor --offline .`.
- `gitleaks detect --source . --redact --exit-code 1`.
- `typos` with `_typos.toml`.
- `cargo deny --locked check bans licenses sources` with `deny.toml`.
- `cargo machete` for unused dependencies.
- `./scripts/clean-state.sh --skip-baseline`.

### External security smoke suites

Real-binary security smoke tests exercise the local-only, owner-only posture
from [ADR 0011](../adr/0011-security-secrets-and-local-only-posture.md) in
isolated temporary `TESSIK_HOME` directories:

- `crates/tessik-hub/tests/security_smoke.rs` spawns `tessik-hub` and
  verifies recursive owner-only mode enforcement on startup, refusal of
  symlink and non-regular paths without touching targets, HTTP posture (exact
  `Host`, `Origin` allowlist, bearer and query-token rejection, no static UI,
  CORS, cookies, or auth-session endpoint), bootstrap-token containment
  across files, responses, state, and logs, log rotation to five files at
  10 MiB, secret and key-pattern redaction, structured `requestId`
  correlation, and, on Linux, that the process has only a loopback listener
  and opens no non-loopback connections.
- `crates/tessik-cli/tests/security_smoke.rs` runs `tessik-cli status` against
  a real Hub and verifies `hub.json` mode and loopback `baseUrl`, expected
  home layout and modes, the bootstrap token appearing only in `hub.json` and
  never in CLI output or other files, absence of plaintext secret or session
  fallback files, and refusal of secret fields in `config.toml` without
  leaking markers or creating state files.
- `crates/tessik-cli/tests/status_smoke.rs` covers `status` discovery and
  authenticated snapshot reads against a real Hub.
- `crates/tessik-cli/tests/card_smoke.rs` covers `card answer` against fake and
  real Hubs: the exact `answer_card` request with omitted `answers`, fresh
  UUIDv7 command ids, protocol-gate and error-code mapping, command-id and
  result-variant correlation, exact stdout, and real-Hub resolution and
  repeat-answer conflict behavior.

Card frame and host containment, effect handling, artifact serving, and clean
shutdown are additionally exercised by `cargo xtask card-harness --check`,
while atomic Card answer/effect transactions, dismissal triggers, and Session
fresh-generation preparation are covered by `crates/tessik-store/tests/card_effects.rs`
and `crates/tessik-agent/tests/session_new_session.rs`, and OMP manifest,
launch, RPC, transcript, and teardown behavior is covered by the scripted
stand-in suites under `crates/tessik-agent/tests/` and `xtask/tests/`.
