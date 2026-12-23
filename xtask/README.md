# xtask

Development and CI tasks for the Tessik workspace. Invoke it through the Cargo
alias `cargo xtask <command>`. Every command treats the process current working
directory as the repository root, so run it from the repository root.

## Commands

- `cargo xtask gen`: regenerate every committed generated file, creating parent
  directories as needed.
- `cargo xtask check-gen`: regenerate every output in memory and compare it with
  the committed files. Missing or drifted paths are printed to stderr and the
  command exits nonzero without writing. A matching tree exits zero.
- `cargo xtask check-docs`: verify living-documentation ownership and link
  integrity read-only. Violations are printed to stderr as deterministic lines
  and the command exits nonzero without writing; a clean tree exits zero.
  Extra positional arguments exit 2 with usage.
- `cargo xtask card-harness --check`: boot an ephemeral real `tessik-hub`
  against a temporary home and Record, seed fixture Cards/evidence/Artifacts,
  exercise the authenticated HTTP Card, thread, revision, event, Activity, and
  artifact surface, serve the minimal reference host page, and verify clean
  shutdown and temp-home removal. Every check prints one structured
  `PASS <name>` or `FAIL <name>: <detail>` line; the command exits zero only
  when every check passes.
- `cargo xtask omp-manifest --check`: verify `resources/omp/manifest.json`
  through the shared strict parser in `tessik-agent` and verify staged target
  binaries. Never performs network access and never writes files.
- `cargo xtask omp-manifest --update --version <version> --assets-dir <dir>`:
  rewrite `resources/omp/manifest.json` deterministically from local standalone
  release assets in `<dir>`, computing each target SHA-256 offline.
- `cargo xtask omp-probe [--binary <path>] [--record|--no-record] [--output <path>] [--skip-if-unconfigured]`:
  load the strict pinned manifest, always enforce manifest integrity and staged
  target hash coverage with `verify_manifest`, verify and run the opt-in
  pinned-binary contract probe in an isolated temporary `TESSIK_HOME`, enforce
  strict output verification, print the verified compact JSON report
  (normalized `SessionEvent` output) to stdout, and optionally write it
  atomically with `--output`. `--binary` wins over `TESSIK_OMP_BIN`, then a
  staged host-target binary under `resources/omp/<target>/`; otherwise
  resolution uses the temporary home and bundled path. Recording is the default:
  the measured `capabilities.native_mid_turn_steering` is written through
  `omp_manifest::record_probed_capability` only after the verified output has
  been written, and the manifest is re-verified; `--record` is accepted as an
  explicit default and `--no-record` runs without mutating the manifest. All
  validation (output verification, manifest parsing, and staged target hash
  coverage) happens before any output write or manifest mutation.
  `--skip-if-unconfigured` skips cleanly with
  `omp-probe: skipped (binary_missing)` and exit 0 without mutating the manifest
  or output file, while still enforcing manifest and staged target integrity.
- `cargo xtask omp-probe --verify-output <path>`: read an existing probe output
  file through the strict verifier, reject malformed, unknown, missing, or
  inconsistent reports with a typed error, and print canonical compact JSON.

Unknown commands, missing flags, and extra arguments exit nonzero and print
usage to stderr with exit code 2.

## Documentation integrity

`cargo xtask check-docs` never writes files. It runs from the repository root
and reports every violation on stderr in deterministic order, exiting nonzero
when any is found. Coverage:

- Living pages are every `*.md` recursively under `docs/` except
  `docs/adr/**`, `docs/research/**`, and `docs/README.md` itself.
- `docs/README.md` is the ownership index. Each living page must be linked from
  it, and every index entry pointing at a living page must exist.
- Every relative Markdown link in every `docs/**/*.md` file (including README,
  ADRs, and research notes) must resolve to an existing file or directory
  relative to the containing file. External schemes, anchor-only links, and
  absolute paths are ignored, and fragments and optional link titles are
  stripped before resolution.
- Repo-rooted backticked paths in living pages, `AGENTS.md`, and root
  `README.md` (when present) must exist relative to the repository root;
  `CODING_STANDARDS.md` is excluded. A candidate is any backticked inline-code
  token containing `/` with no whitespace, unless it is in an ignored class:
  URLs and media types, absolute paths and API routes starting with `/`,
  environment or template paths (`~`, `$`, `%`), wildcards and placeholders
  (`*`, `?`, `<`, `>`, `{`, `}`, `...`), runtime/build paths (`node_modules`,
  `dist`, and dot-directories), runtime data directories (`artifacts/`,
  `keys/`, `logs/`, `omp/`, `sessions/`), or remote git refs (`origin/...`,
  `upstream/...`). Tokens without `/` are ignored as runtime filenames. The
  first segment need not name an existing top-level entry; an unknown
  top-level path is reported as missing.

## Pinned OMP manifest

`resources/omp/manifest.json` pins one standalone OMP version, the RPC
protocol version, per-target download URLs, lowercase hex SHA-256 hashes for
five supported targets (`aarch64-apple-darwin`, `x86_64-apple-darwin`,
`x86_64-unknown-linux-gnu`, `aarch64-unknown-linux-gnu`, and
`x86_64-pc-windows-msvc`), and capability flags including
`native_mid_turn_steering`.

`omp-manifest --check` delegates parsing and schema validation to
`tessik_agent::omp::OmpManifest` (strict JSON, duplicate keys, unknown fields,
required target coverage, URLs, hashes, capabilities), prints a per-target
report, and fails closed on any manifest defect. If a target binary is staged
at `resources/omp/<target>/omp` (or `omp.exe` for `x86_64-pc-windows-msvc`),
the command computes its SHA-256 and fails on mismatch; absent staged binaries
are reported as absent.

`omp-manifest --update` is an explicit offline maintenance path. xtask has no
HTTP client dependency, so the command accepts local release assets rather
than performing network downloads. The `<dir>` argument must contain the five
release assets named `omp-darwin-arm64`, `omp-linux-arm64`, `omp-darwin-x64`,
`omp-windows-x64.exe`, and `omp-linux-x64`; hashes are computed from those
files and URLs are derived from the pinned release download template
`https://github.com/can1357/oh-my-pi/releases/download/v<version>/<asset>`.
Existing protocol and capability flags are preserved, targets are written in
sorted order, the output is validated through the shared parser before writing,
and a missing asset or malformed existing manifest leaves the file untouched.
The pure transformation is exposed as `omp_manifest::build_manifest_from_release`
with the `ReleaseAssetSource` seam for offline tests.

## Opt-in pinned-binary contract probe

`cargo xtask omp-probe` drives the shared contract probe in
`tessik_agent::omp::contract`: it loads `resources/omp/manifest.json` through
the strict parser, resolves and verifies the pinned binary (`--binary`, then
`TESSIK_OMP_BIN`, then `resources/omp/<target>/omp`, then the temporary home
and bundled resource paths), runs `--version` and the credential-free scratch
probe, measures native mid-turn steering against a local loopback `auth: none`
OpenAI-compatible stub provider with no real sign-in or provider keys, verifies
the built-in default model IDs, and normalizes the turn into `SessionEvent`s.
Bad binary overrides (checksum mismatch, wrong owner, group/world writable,
non-executable, or version mismatch) fail closed with typed variants from
`ContractProbeError` wrapped by `OmpProbeError::Probe`, print sanitized errors
that do not leak binary paths, prompts, or keys, and refuse before spawning the
RPC child.

Every completed `omp-probe` run first serializes and verifies the report with
`verify_contract_probe_output`, verifies manifest integrity and staged target
hash coverage, writes `--output` atomically when requested, then records only
the measured capability in the manifest and re-verifies all target pins and
staged binary hashes. Recording is the default; `--no-record` performs the same
validation and optional output write without mutating the manifest, and
`--record` remains accepted as an explicit spelling of the default. Any output
or manifest verification failure leaves the manifest byte-for-byte unchanged.
`--verify-output` runs only the strict output verifier on an existing report
file and never records or requires the manifest.

The default test suite and CI stay stand-in-only and never spawn a real OMP
binary. The real pinned binary smoke test is ignored by default and gated on
`TESSIK_OMP_CONTRACT=1`:

```sh
TESSIK_OMP_CONTRACT=1 cargo nextest run -P omp-contract --run-ignored only -E 'test(/^omp_contract_probe_end_to_end/)' --no-tests=pass
```

The ignored test lives in `tests/omp_probe_smoke.rs`. It copies the pinned
manifest into a temporary repository, resolves the binary from `TESSIK_OMP_BIN`,
a staged host target binary, or `<TESSIK_HOME>/omp/<version>/omp`, skips
cleanly when no verified binary is configured, records the measured capability
in the temporary manifest, and never touches the repository manifest.
`--skip-if-unconfigured` provides the same clean skip path for local
`cargo xtask omp-probe` invocations.

## Generated contract files

The contract generator parses every `.rs` file recursively under
`crates/tessik-contract/src` in process with pinned `typeshare-core` 1.13.4 and
writes:

- `desktop/ui/src/contract/generated.ts`
- `ios/Sources/TessikContract/Generated.swift`

In addition to the typeshare type declarations, the generator appends runtime
decoders, canonical encoders, and tag-matching dispatch code derived from the
same parsed contract model: field names and types, serde `tag`/`content`
keys and enum wire values, event payload types, frame kinds, and
`skip_serializing_if` null-encoding semantics. Generated dispatch matches
string tags before decoding payloads, tolerates unknown JSON fields, maps
unknown event types and payload decode failures to snapshot resync, and maps
unknown error codes to a generic error body. Swift types with nullable fields
that do not skip serialization receive generated `encode(to:)` methods so
canonical fixtures with explicit `null` round-trip byte-identically.

Both files start with the deterministic header below followed by a blank line:

```text
// @generated by cargo xtask gen from crates/tessik-contract/src. DO NOT EDIT BY HAND.
```

Never hand-edit generated files; change the Rust contract source and
regenerate.

## Generated bridge pins

The bridge generator reads `resources/bridge/bridge.js` in process (no Bun or
external process is required), hashes its exact UTF-8 bytes with SHA-256, and
writes one pin file per language:

- `crates/tessik-core/src/bridge_generated.rs`
- `desktop/ui/src/generated/bridge.ts`
- `ios/Sources/TessikContract/GeneratedBridge.swift`

All three files embed the bridge script and the lowercase hex
`FRAME_BRIDGE_SHA256` pin (`frameBridgeSha256` in Swift, with the script
base64-encoded). A missing or non-UTF-8 bridge source is a hard error. All
three files start with:

```text
// @generated by cargo xtask gen from resources/bridge/bridge.js. DO NOT EDIT BY HAND.
```

`crates/tessik-core/build.rs` recomputes the hash at build time and fails the
build with a hash-mismatch error unless the pinned constant agrees with
`resources/bridge/bridge.js`.

The same generator also resolves the bridge bounds and protocol version used by
`desktop/ui/src/bridge/constants.ts` from the `pub const` declarations in
`crates/tessik-contract/src/{lib,card,bridge}.rs` and writes:

- `desktop/ui/src/generated/bridgeConstants.ts`

The constant parser is strict and fail-closed: it accepts decimal integer
literals with underscores, string literals, and unqualified or
`crate::`/`self::`-qualified aliases across those three files, and a missing,
malformed, cyclic, or unresolvable constant fails generation. The generated
constants file is separate from the bundle-script pin above and starts with the
contract header:

```text
// @generated by cargo xtask gen from crates/tessik-contract/src. DO NOT EDIT BY HAND.
```

## Generator registry extension points

`src/lib.rs` defines the `Generator` trait and the `GeneratorRegistry`.
A generator reads from the repository root and returns `GeneratedFile` values
(relative path plus exact bytes) without writing files itself.
`GeneratorRegistry::baseline()` is the single list used by both `gen` and
`check-gen`; output paths must be unique.

The baseline registry contains the contract generator followed by the bridge
generator. Later generators register in the same list without changing the CLI
implementation:

- TES-32 design tokens: `design/tokens.json` to CSS and Swift outputs.
- TES-33 message catalogs: `design/messages/en.json` to TypeScript and Swift
  accessors.

To add one, implement `Generator`, return its outputs from `generate`, and
register it in `GeneratorRegistry::baseline()` (or through `register`). `gen`
writes the new outputs and `check-gen` checks them automatically.

## Card harness

`src/card_harness/` implements `cargo xtask card-harness --check`. The command:

- discovers the compiled `tessik-hub` binary next to the current executable or
  under the workspace `target/` directory, building it with
  `cargo build -p tessik-hub --locked` when absent;
- creates a temporary `TESSIK_HOME` with isolated Hub environment variables,
  opens the real durable Record before Hub startup, and seeds Artifacts,
  artifact-linked evidence, a revised Mind decision Card with a stale old
  action, a Host effect Card (`retry_turn`), a Host withdrawable Card, and a
  Mind note Card for thread replies/read state;
- spawns the real Hub on `port = 0`, parses `hub.json`, waits for its listener,
  and drives authenticated HTTP commands and reads with a raw synchronous
  loopback client that asserts Host, bearer, content-type, and response hygiene;
- checks Card detail (no body), immutable revisions, revision mismatch 404s,
  Card/thread commands with replay/conflict/refusal semantics, message
  pagination and `hasMore`, full and Range artifact delivery (`200`, `206`,
  `416`) with required headers, compact event payload key sets and values,
  event filters (`afterSeq`, `beforeSeq`, `limit`, `cardId`), and the exact
  Activity-visible event set;
- starts the minimal reference host page from `reference_host.rs`, verifying
  the exact parent app CSP with the loopback `frame-src` and pinned shared
  bridge hash, the shared bridge runtime, `sandbox="allow-scripts"` without
  `allow-same-origin`, absence of Desktop/Neural Lace/Tauri shell markers, and
  listener shutdown;
- runs the shared Card frame containment corpus under
  `contract/fixtures/containment/` (manifest, bodies, 14 scenarios, 28
  fixtures) through the modular `containment.rs` runner: scripted fixtures
  mount on real per-card loopback listeners, data-only fixtures assemble with
  a bridge-only meta CSP, mount-reject fixtures are independently refused by
  the real assembly/mount path without consuming registry slots, and the
  headless browser reports every scenario through the shared bridge runtime;
- checks the containment corpus reference page policy and request log,
  including `frame-src` narrowed to the exact origins of the scripted mounts
  (`'none'` when only data-only mounts exist) while data-only `srcdoc` frames
  still load, verifies a loopback canary listener receives zero HTTP requests
  from contained frames (bare preconnect sockets are counted for diagnostics), and
  runs the per-card loopback lifecycle checks (exact GET, GET-only, uniform
  404, token redaction, no token logging, teardown, 8-frame cap, isolation,
  raster policy, and bridge hash/CRLF normalization);
- discovers the headless Chromium/Chrome browser used for the containment
  report from `TESSIK_CARD_BROWSER` (authoritative override), `PATH`, or
  platform defaults, and disables the browser sandbox when
  `TESSIK_CARD_BROWSER_NO_SANDBOX=1` is set (or automatically when running as
  root);
- stops the Hub with SIGTERM on Unix, verifies exit 0 and `hub.json` removal,
  reopens the Record to verify the stored typed effect failure and frozen-card
  revision refusal, and removes and verifies removal of the temporary home.

Checks are registered as `HarnessCheck` values in `baseline_checks()` with a
`Live`, `Shutdown`, `PostShutdown`, or `Cleanup` phase. `run_in_repo_root`
runs the registered checks at an explicit repository path, and `Harness` exposes the ephemeral sandbox,
fixtures, authenticated request helpers, and `start_reference_host`; the
`reference_host` module exposes `ReferenceHost::start_with_mounts` and
`HostMount` for TES-60 sandboxed frame containment checks. The containment
checks are reported as `containment.mount-rejections`,
`containment.data-only-csp`, `containment.reference-host-static`,
`containment.canary-zero-requests`, `containment.browser-corpus`, and the ten
`containment.loopback.*` checks (exact-get, get-only, uniform-404,
token-shape-redaction, no-token-logging, teardown, frame-cap, isolation,
raster-policy, bridge-hash-crlf). Failures are
recorded as structured `FAIL <name>: <detail>` lines instead of panicking so
teardown still runs and the command exits nonzero.

## Tests

`tests/check_gen.rs` spawns the real `xtask` binary in a temporary repository
to verify generation of the contract outputs, bridge pins, and generated bridge
constants; drift detection without rewriting; fail-closed handling of missing
or unresolvable bridge constants; missing-file detection; and recovery after
regeneration.

`tests/card_harness.rs` spawns the real `xtask` binary to verify that
missing, unknown, or extra arguments exit 2 with usage on stderr.
`tests/card_harness_smoke.rs` spawns the real `xtask` binary to verify that
`card-harness --check` boots the Hub, exits zero, and prints structured `PASS`
lines. Module unit tests cover structured report/failure formatting, `hub.json`
parsing, HTTP response parsing, fixture shape, and reference host page policy.

`tests/omp_manifest.rs` spawns the real `xtask` binary in temporary repositories
to verify valid manifest checks without mutation, missing manifests, missing,
unknown, and duplicate targets, malformed JSON/version/protocol/URL/hash/
capability entries, staged binary checksum verification for Linux and Windows
naming, deterministic offline manifest updates from local assets, fail-closed
missing assets and malformed existing manifests, usage errors exiting 2, and
the in-memory `ReleaseAssetSource` maintenance seam.

`tests/omp_probe_smoke.rs` spawns the real `xtask` binary to verify
`omp-probe` usage errors, strict `--verify-output` acceptance and rejection,
typed bad-override and wrong-owner refusal without spawning, clean skip
behavior with no output or manifest mutation for default, `--record`, and
`--no-record` runs, and the ignored opt-in end-to-end test against a verified
pinned binary.

`tests/omp_contract_probe.rs` exercises the pure and library API: default
recording options, `complete_probe` and `complete_probe_with_output` manifest
verification and capability preservation with no mutation on any pre-record
failure, staged target hash coverage for recording and dry runs, validating
manifest and output before writing, atomic output writing, bad-override and
wrong-owner refusal without spawning, clean skip behavior, and the opt-in gate
helper.
