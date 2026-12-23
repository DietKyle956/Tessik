# Research: Rust stack and workspace layout options

Resolved by a read-only research subagent on 2026-12-16 for TES-3, feeding TES-7 ("Decide: Repo, Rust workspace, and process architecture").
Environment: Rust stable 1.100.1 (2026-11-27), edition 2024; version numbers below were read from crates.io / npm / GitHub releases on 2026-12-16 and will drift.
Repository: `/home/dietkyle/projects/tessik` (not a git repo). Product context: `docs/research/infinitary-product-brief.md`, `GLOSSARY.md`, and the OMP research in `docs/research/2026-12-16-omp-integration.md`.

Scope reminders from TES-1 / GLOSSARY: Tessik core is Rust; browser UI is React + TypeScript; Neural Lace is a Swift iPhone app; the Hub is the single record-holder; V1 has a small self-hosted sealed relay, direct paired TLS on the home network, DeepSeek and z.AI providers with API keys in the OS keychain, SQLite storage, TLS 1.3 via rustls, local HTTP/WS, and contract types generated for TS and Swift.

## 0. Recommendation at a glance

| Area | Recommendation | Version (2026-12-16) |
|---|---|---|
| Async runtime + server | `tokio` + `axum` (HTTP/WS) + `tower-http`; loopback plain HTTP/WS for browser, `axum-server` (rustls) for paired TLS listener | tokio 1.54.2, axum 0.8.9, tower-http 0.7.1, axum-server 0.9.2 |
| Database | `rusqlite` (bundled) with one dedicated writer thread and a small read pool; `rusqlite_migration` embedded migrations | rusqlite 0.43.0, rusqlite_migration 2.9.0 (sqlx 0.9.1 as fallback choice) |
| Keychain | `keyring-core` + per-OS store crates (not the all-in-one `keyring` `cli` feature) | keyring-core 1.1.0, apple-native 1.0.3, windows-native 1.1.0, zbus-secret-service 1.0.1 |
| Config / errors / logs | serde + toml layered loader, `thiserror` domain enums, `tracing` + `tracing-subscriber` JSON file + stderr | toml 1.2.3, thiserror 2.0.21, tracing 0.1.45 |
| Crypto | rustls 0.23 (explicit `CryptoProvider`), rcgen 0.14, dalek 3.0 keys, AES-256-GCM 0.11, HKDF-SHA256, rand 0.10 | see §5 |
| APNs | Do not use `a2`; implement token-based APNs HTTP/2 with `reqwest` + `jsonwebtoken` (ES256) + `p256` | reqwest 0.13.5, jsonwebtoken 12.0.0, p256 0.14.0 |
| TS + Swift contract | `typeshare` from Rust wire types in `tessik-contract`, plus JSON fixtures for round-trip tests in TS and Swift; `--check` in CI | typeshare 1.0.5 annotations, typeshare-cli 1.13.4 |
| Workspace | One Cargo workspace: `crates/{contract,core,store,hub,agent,connect,relay,xtask}` alongside `/web` (pnpm) and `/ios` (SwiftPM) | — |
| Testing | `cargo nextest` + `insta` + `proptest` + `rstest` + `wiremock` + `assert_cmd`/`insta-cmd`; test groups for OMP contract tests | nextest 0.9.154, insta 1.49.0, proptest 1.12.0 |
| Pinned OMP | Manifest (version + per-platform SHA-256) verified before spawn with `sha2`, `tokio::process` with cleared env, `process-wrap` for tree kill | process-wrap 11.1.0, sha2 0.11.3 |

## 1. Async runtime and HTTP/WebSocket server

**Recommendation: `tokio` 1.54 + `axum` 0.8.9 + `tower-http` 0.7.1, with HTTP/1.1 and HTTP/2 via `hyper` 1.13 (pulled by axum).**

- `axum` 0.8.9 is built on `hyper` 1.x and `tower` 0.5.x; its `ws` feature uses `tokio-tungstenite` 0.29 internally (crates.io dependency listing for `axum@0.8.9`). The standalone client crate is `tokio-tungstenite` 0.30.0; the minor mismatch does not affect wire compatibility, only build duplication.
- Use `tower-http` for `TraceLayer`, request body limits, timeouts, and `ServeDir` (serving the built `web/dist` in production).
- Use `axum-server` 0.9.2 for TLS termination because it natively supports `rustls` 0.23 + `tokio-rustls` 0.26 (verified in its crates.io dependencies). Alternatives are a hand-written `tokio-rustls` accept loop feeding `hyper-util::server::conn::auto::Builder`; `axum-server` is less code for the same result.
- Do not choose `actix-web` or `poem` here: axum is the mainstream hyper/tower stack, shares `http`/`hyper`/tower types with `reqwest` and the test ecosystem (`axum-test`, `tower::ServiceExt::oneshot`), and has first-party WS.

**Localhost HTTP vs local socket.** Use loopback TCP, not a Unix domain socket, for the browser surface:

- Browsers cannot open Unix domain sockets, and `URLSession`/`URLSessionWebSocketTask` on iOS cannot either. The browser UI and the iPhone are the two Views, so both need TCP.
- Bind `127.0.0.1:0` (OS-assigned ephemeral port), write a discovery file (`hub.json` containing port + a random bootstrap token) into the per-user app data directory with directory mode `0700` and file mode `0600`, and print nothing secret to stdout/logs.
- Serve the built browser bundle from the same loopback origin so the browser uses same-origin fetch/WebSocket. Validate `Host` and `Origin` headers and reject anything not loopback to block DNS rebinding; require the bootstrap token (exchanged for an `HttpOnly`, `SameSite=Strict` session cookie or sent as a bearer header) for all non-static routes. No wildcard CORS.
- In `vite` dev mode, run the Hub on loopback and proxy `/api` and `/ws` from Vite to the Hub port; keep production served by the Hub.
- A Unix socket (or named pipe) is only useful for a local CLI/helper that we do not have in V1. Skip it; it adds per-OS code paths for no V1 gain.

**Two listeners plus one outbound client** (process shape, for TES-7):

1. Loopback HTTP/WS router (`127.0.0.1`, plain HTTP is acceptable on loopback; browser cannot practically pin a loopback cert).
2. Paired TLS 1.3 listener bound to one chosen private address (never `0.0.0.0`/`::`), used by Neural Lace on the home network. Configure `ServerConfig` for TLS 1.3 only (`builder_with_protocol_versions(&[&rustls::version::TLS13])`) and client-certificate or app-level key proof. The direct-paired connection can reuse the same `axum::Router` and WS handler as the loopback listener with a different auth layer, or a separate router.
3. Outbound WebSocket client to the relay (for remote Neural Lace) using `tokio-tungstenite` 0.30.

## 2. Embedded database: SQLite, WAL, migrations, single writer

**Recommendation: `rusqlite` 0.43 with `bundled`, `rusqlite_migration` 2.9, one dedicated writer thread owning the write connection, and a small read pool of separate connections.**

Why rusqlite over sqlx:

- The product invariant is **single-writer ownership** (`docs/research/infinitary-product-brief.md` describes SQLite with a single writer for the task record). A dedicated writer thread that owns one `rusqlite::Connection` and accepts commands over a `tokio::sync::mpsc` channel (replying via `oneshot`) makes that invariant structural: no pool with multiple writers, no accidental concurrent transactions. Reads use a handful of separate connections opened with `SQLITE_OPEN_READ_ONLY` / `PRAGMA query_only=ON`, executed inside `tokio::task::spawn_blocking` with a semaphore bounding concurrency.
- `rusqlite` 0.43 is sync, simple, and has the most direct SQLite API; `bundled` compiles a pinned SQLite amalgamation for consistent behavior on macOS, Linux, and Windows.
- `sqlx` 0.9.1 is viable but adds friction for this workload: compile-time `query!` macros need a live database or a checked-in `.sqlx` offline cache; `sqlx` 0.9.0 moved the repo to `transact-rs`, raised MSRV to Rust 1.94, and made breaking `Migrate` trait changes (CHANGELOG 0.9.0). SQLite in sqlx still runs on blocking worker threads internally, so it does not make SQLite truly async. Pick sqlx only if compile-time-checked SQL is valued more than the single-writer thread and minimal dependency surface.

**Version trap found:** `rusqlite` latest is 0.44.0 (published 2026-12-10), but `rusqlite_migration` 2.9.0 and `tokio-rusqlite` 0.10.0 both depend on `rusqlite ^0.43.0` (crates.io dependency listings). `rusqlite` 0.x minors are semver-incompatible, so using 0.44 with those helpers would compile two `rusqlite` versions and produce mismatched types. Pin `rusqlite = "0.43"` until the helpers update, or skip helper crates and write a ~50-line `PRAGMA user_version` migration runner on 0.44. We do not need `tokio-rusqlite`: the writer thread plus `spawn_blocking` read pool above is enough and keeps the dependency list short.

**Connection settings** (apply on every connection; write them once in `tessik-store`):

- Open with `PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL; PRAGMA foreign_keys=ON; PRAGMA busy_timeout=5000;` (WAL is persistent in the database file; the others are per-connection).
- `PRAGMA wal_autocheckpoint=1000` default is fine; run `PRAGMA optimize` on a timer or shutdown; `PRAGMA integrity_check` on startup only for suspicious shutdowns.
- Migrations: `rusqlite_migration` with SQL files embedded via `include_dir` 0.7.4, forward-only, one transaction per migration, numbered prefix filenames. The migration runner runs once at startup before the writer thread accepts commands; refuse to open a database whose `user_version` is newer than the binary supports (mirrors the compatibility check described in `docs/research/infinitary-product-brief.md` §10).
- Commit-then-emit: the writer thread performs the transaction and, on commit success, returns the committed events to the caller (or sends them on a broadcast channel) so no event is emitted before it is durable. Keep this ordering inside `tessik-store`/`tessik-core`, not in handlers.
- Backups: SQLite online backup API (`rusqlite` `backup` feature) or `VACUUM INTO` for a consistent snapshot; useful for tests and any future export. No WAL file copying.

**Data layout:** one database file per Hub data directory (e.g. `<appdata>/tessik/hub.db`, override via `TESSIK_HOME` env var). Store schema version in `PRAGMA user_version` AND a `schema_meta` table only if we need metadata; `user_version` alone is enough for forward-only migrations.

## 3. OS keychain, config, structured logging, error taxonomy

**Keychain — `keyring-core` 1.1.0 plus explicit store crates.** `keyring` 4.2.0 changed architecture: the `v1` default feature is now a compatibility wrapper that links Apple, Windows, and Linux Secret Service stores together (`keyring@4.2.0` features: `v1 = [apple-native-keyring-store/keychain, windows-native-keyring-store, zbus-secret-service-keyring-store]`). Its README explicitly recommends that applications depend on `keyring-core` and only the credential-store crates they need, so the Hub does not pull headless-server/Linux keyutils/DBus stacks it does not use on macOS.

- macOS: `apple-native-keyring-store` 1.0.3 (`keychain` feature).
- Windows: `windows-native-keyring-store` 1.1.0.
- Linux: `zbus-secret-service-keyring-store` 1.0.1 (Secret Service via zbus) as the default desktop path; `linux-keyutils-keyring-store` 1.0.0 only if we decide to support kernel keyrings, which do not survive reboot — not suitable for API keys.
- Register the chosen store at startup (`keyring_core::set_default_store(...)`), then read/write entries as service `"dev.tessik.hub"` (or similar), account = provider (`deepseek`, `zai`) or device id. Check `keyring-core` 1.1.0 API at implementation time.
- Headless Linux fallback: if no Secret Service is available, return a typed `KeychainUnavailable` error and keep the Hub working without that provider; do not silently fall back to plaintext files. Optionally support a user-chosen encrypted file store later (out of V1 scope).
- Never log key values; wrap secrets in a type whose `Debug` prints `"[redacted]"` (or use `secrecy` 0.10.3 + `zeroize` 1.9.2). API keys are sent only to DeepSeek/z.AI and to OMP via its isolated profile file or launch env, per the OMP research.

**Config.** Use `serde` 1.0.230 + `toml` 1.2.3 with a small explicit layered loader: built-in defaults < `<appdata>/tessik/config.toml` < environment variables (`TESSIK_HOME`, `TESSIK_PORT`, …) < CLI flags. Paths via `directories` 6.0.0 (`ProjectDirs`) or our own minimal resolver honoring `TESSIK_HOME`. Avoid `figment` (last release 2024-05, stale). CLI via `clap` 4.6.10 (derive). Write config atomically (temp file + rename) and keep secrets out of `config.toml` (keychain only). Settings that the UI can change can live in SQLite (`settings` table) instead of the file; pick one owner per setting and document it.

**Logging/tracing.** `tracing` 0.1.45 + `tracing-subscriber` 0.3.24 with `EnvFilter`, `fmt` JSON layer writing to a rolling file (`tracing-appender` 0.2.6) under `<appdata>/tessik/logs/` and a compact human layer to stderr. Use spans per connection/session/task (`hub.conn`, `omp.session`, `task.id`). Never log secrets, full prompt bodies by default, or tokens; redact headers and `Authorization`. Keep OMP child stderr on a bounded reader task that logs lines through tracing, not inherited stdio.

**Error taxonomy.**

- Libraries (`tessik-core`, `tessik-store`, `tessik-agent`, `tessik-connect`): `thiserror` 2.0.21 enums per module, each variant carrying only typed context; no `anyhow` in library APIs.
- Binary boundary (`tessik-hub`, `tessik-relay`): `anyhow` 1.0.105 allowed for startup/teardown only. `miette` 7.6 optional for the dev CLI, not needed for Hub.
- Wire errors: a serializable `ErrorCode` enum in `tessik-contract` (camelCase strings) separate from internal error text; `ErrorCode` variants are part of the versioned contract and generated for TS/Swift. Internal `source` chains stay in logs.

## 4. TLS 1.3, pairing, crypto primitives, APNs

**TLS via rustls 0.23.49.** Both server (`axum-server` with rustls feature, or `tokio-rustls` 0.26.6) and client (`reqwest` rustls, `tokio-tungstenite` with rustls) should use rustls 0.23 and one explicit `CryptoProvider`.

- Choose `aws-lc-rs` (rustls default ecosystem provider, also what `reqwest` 0.13's `rustls` feature pulls: `reqwest` features list `__rustls-aws-lc-rs` under `rustls`) or `ring` if avoiding the AWS-LC C/CMake build burden on all targets matters. Recommendation: `aws-lc-rs` because reqwest 0.13's `rustls` feature and `rcgen` 0.14 both support it; pass the provider explicitly to rustls builders so no ambiguity exists if features unify.
- Server config: TLS 1.3 only (`&[&rustls::version::TLS13]`), ALPN `h2`/`http/1.1` as needed, no TLS 1.2. Same for pinned client config where we control it.
- Pairing cert: self-signed certificate generated at pairing time with `rcgen` 0.14.12 (keys and cert in memory; persist SPKI or cert DER), not a public CA. The pairing link carries the Hub's pinned public key; Neural Lace pins the Hub certificate/SPKI in its `URLSessionDelegate` trust evaluation (or via rustls custom verifier if a Rust client is used). Rely on device identity keys (below) for mutual proof rather than client certificates in V1 if that is simpler on iOS; TLS protects the transport, the identity handshake proves each side.
- Outbound HTTPS (DeepSeek, z.AI, APNs, relay): `reqwest` 0.13.5 with `default-features=false, features=["rustls","json","http2"]` (and `hickory-dns` optional) using platform roots (`rustls-platform-verifier` 0.7.1 is pulled by that feature) — never disable verification for provider calls.

**Crypto primitives (aligned family):**

| Purpose | Crate | Version | Notes |
|---|---|---|---|
| Device identity signatures | `ed25519-dalek` | 3.0.0 | raw 32-byte keys, `rand_core 0.10` |
| Pairing key agreement | `x25519-dalek` | 3.0.0 | `rand_core 0.10`, `getrandom 0.4` |
| KDF | `hkdf` + `sha2` | 0.13.0 / 0.11.3 | HKDF-SHA256 from shared secret + context |
| Sealed payloads | `aes-gcm` | 0.11.1 | AES-256-GCM, random 96-bit nonce, AAD = version/type/ids; iOS CryptoKit `AES.GCM` interop |
| RNG | `rand` | 0.10.5 | OS RNG via `getrandom 0.4.4` |
| Constant-time compare / wipe | `subtle` / `zeroize` | 2.6.1 / 1.9.2 | pairing token compare, key buffers |
| Pairing token / short code (if any) | `argon2` | 0.6.0 | only if a human-typed code is ever used; prefer 256-bit random token |

Notes:
- The RustCrypto 0.11-generation crates (`aes-gcm` 0.11, `sha2` 0.11, `hkdf` 0.13) and dalek 3.0 all sit on `rand_core` 0.10 / `getrandom` 0.4 (verified in crates.io dependency listings for `ed25519-dalek@3.0.0`, `x25519-dalek@3.0.0`, `aes-gcm@0.11.1`), so keep `rand 0.10` and do not mix `aes-gcm 0.10`/`rand 0.8` code examples from older docs. Verify the lockfile during the first compile.
- Prefer AES-256-GCM over XChaCha20-Poly1305 for sealed payloads because CryptoKit on iOS has native AES-GCM and no XChaCha20; nonces must be 96-bit random per key (rotate keys with HKDF context or rekey before 2^32 messages, far beyond V1 volume).
- The sealed envelope format (relay-visible metadata only: version, recipient device id, opaque ciphertext, nonce) belongs in `tessik-contract` or `tessik-connect`; relay crate must only parse envelopes, never hold keys. Pairing is a one-use, short-lived random token in the URL plus a pinned Hub public key, compared in constant time and burned on first use, stored hashed if persisted.
- Keep `ed25519-dalek`/`x25519-dalek` key encoding explicit (base64url of raw bytes in the contract) so Swift `CryptoKit` `Curve25519` keys interoperate.

**APNs.** `a2` 0.10.0 is the only established Rust APNs crate, but it was last released 2024-05-05 (`1Password`-unrelated, originally `walletconnect/a2`) and depends on `rustls ^0.22.4` and `hyper ^1.0` (crates.io dependency listing for `a2@0.10.0`). That pulls a second rustls major and an older TLS provider alongside our rustls 0.23 stack. **Recommendation: implement APNs token-based authentication (provider token JWT, ES256, HTTP/2 to `api.push.apple.com`/`api.sandbox.push.apple.com`) in `tessik-connect` using `reqwest` 0.13.5 with `http2` + `rustls` and `jsonwebtoken` 12.0.0 (`features = ["rust_crypto"]` enables `p256`/`p384`/`ed25519` signers; `use_pem` for reading the `.p8` key) plus `p256` 0.14.0 / `pkcs8` 0.11.0 if key parsing is needed.** Refresh the provider JWT every ~40–50 minutes; send `apns-topic`, `apns-push-type`, `apns-id`, and use HTTP/2 response status + JSON `reason` for typed failures. This is ~150–250 lines and avoids a stale dependency. Re-evaluate `a2` only if it ships a rustls 0.23/hyper 1 compatible release; the wire protocol is unchanged.

## 5. One schema source for TypeScript and Swift

Options considered:

| Option | Rust side | TS side | Swift side | Fit / risks |
|---|---|---|---|---|
| **A. typeshare** | `#[typeshare]` annotations on plain `serde` types in `tessik-contract` | `typeshare --lang=typescript` emits interfaces + tagged unions | `typeshare --lang=swift` emits `Codable` structs/enums with explicit tagged-enum coders (verified in repo fixtures: `#[serde(tag="type", content="content")]` produces custom `init(from:)`/`encode(to:)`) | One tool for both targets; works for HTTP bodies and WS frames; plain value types. Risks: Swift edge cases (timestamps/UUIDs need `#[typeshare(serialized_as = "String")]`, untagged enums unsupported, field names emitted as Rust names), smaller maintainer team (1Password; CLI 1.13.4 published 2025-12-11, annotations crate 1.0.5 published 2026-01-02) |
| B. OpenAPI | `utoipa` 6.0.0 derives `ToSchema`/`OpenApi` | `openapi-typescript` 7.13.0 | `swift-openapi-generator` 1.14.4 (Apple, SwiftPM plugin, supports OpenAPI 3.0/3.1, last release 2026-11-05) | Standard schema + Apple-official Swift client generation; but WebSocket frames are outside OpenAPI, generated Swift client is URLSession/plugin-based and heavier, and two generators/versions must stay pinned |
| C. JSON Schema | `schemars` 1.2.3 derives `JsonSchema` | `json-schema-to-typescript` / quicktype | quicktype / manual | Schema is a good validation artifact, but Swift codegen for tagged serde enums is inconsistent; not primary |
| D. ts-rs / specta | typed TS only | `ts-rs` 12.0.1 or `specta` 1.0.5 | none | No Swift, so fails the one-source requirement; useful only if Swift was hand-written |

**Recommendation: Option A (typeshare) as the single source, with JSON fixtures as the cross-language safety net.**

- Put all wire types (HTTP request/response, WebSocket frames, relay envelopes, error codes, push payloads) in `crates/tessik-contract`, with `serde` and `typeshare` annotations; no I/O and no runtime logic there besides validation helpers.
- Conventions to keep generated Swift clean and decodable:
  - Structs: `#[serde(rename_all = "camelCase")]` on structs so JSON is camelCase for TS and Swift naming is unaffected; annotate enums with `#[serde(tag = "type", content = "content", rename_all = "snake_case")]` (adjacently tagged, verified typeshare pattern).
  - Timestamps as RFC 3339 strings (`String` or a `Timestamp` newtype with `#[typeshare(serialized_as = "String")]`), UUIDs/IDs as strings; avoid `chrono`/`time`/`uuid` direct fields in contract types.
  - No untagged enums, no `HashMap` with non-string keys, no floats where integers suffice; keep `Option<T>` for nullable fields.
- Codegen: `xtask gen` runs `typeshare` (pinned CLI version 1.13.4) against `crates/tessik-contract` to write `web/src/contract/generated.ts` and `ios/Sources/TessikContract/Generated.swift`; `xtask check-gen` re-runs and fails on diff (same pattern as Infinitary's `--check`ed generators in `docs/research/infinitary-product-brief.md` §10).
- **Fixtures:** Rust tests serialize canonical examples of every request/response/event and write `contract/fixtures/*.json` (or check them in snapshot-tested via `insta`); Vitest in `web` and Swift Testing in `ios` decode/encode each fixture against generated types. This catches Swift `Codable`/enum and optional-field drift that typeshare alone can miss.
- Add `schemars` derive on the same types only if a JSON Schema artifact is needed for validation or docs; do not drive codegen from it.
- Reconsider Option B if Tessik ever exposes a public/stable HTTP API or wants Apple's generated URLSession client for Neural Lace; the switch is mostly mechanical because wire types are already isolated in `tessik-contract`.

## 6. Cargo workspace and repository layout

**Recommendation: one Cargo workspace at the repo root, with `web/` and `ios/` as non-Cargo members beside it, and `tessik-relay` as a workspace crate producing its own small binary.**

```
/Cargo.toml                 # [workspace] members = ["crates/*", "xtask"]; resolver = "3"; workspace.package, workspace.lints
/Cargo.lock                 # committed (binary workspace)
/rust-toolchain.toml        # channel = "1.100.1", components = ["rustfmt", "clippy"]
/deny.toml                  # cargo-deny: licenses, advisories, bans, sources
/rustfmt.toml
/crates/
  tessik-contract/          # wire types, PROTOCOL_VERSION, serde + typeshare (+ schemars opt), JSON fixtures
  tessik-core/              # domain model/state machine: tasks, cards, mind, pure logic, Clock trait, no I/O
  tessik-store/             # SQLite schema, migrations/*.sql, writer thread, read pool, repositories
  tessik-connect/           # pairing, rustls configs/certs, sealed envelopes, relay client, APNs client
  tessik-agent/             # OMP supervisor: manifest verify, spawn, JSONL RPC, host tools, lifecycle
  tessik-hub/               # Hub binary: axum routers (loopback + paired TLS), auth, WS hub, composition root
  tessik-relay/             # relay binary: standalone, stateless/minimal deps, no store/keychain
  tessik-cli/               # optional dev/admin CLI (pair, doctor, probe OMP)
  xtask/                    # gen, check-gen, check, test wrappers, OMP manifest update
/web/                       # pnpm, Vite 8, React 19.3, TypeScript 7.0, Vitest 5.1, Biome 2.6
/ios/                       # SwiftPM package + Xcode app target; Sources/TessikContract/Generated.swift
/contract/fixtures/         # canonical JSON fixtures shared by Rust, TS, Swift tests (optional location; or crates/tessik-contract/fixtures)
/resources/                 # omp/ manifest + pinned binaries staging, default runbooks, icons
/docs/                      # research/, adr/, agents/
/scripts/                   # init.sh, clean-state.sh, check-main-merge.sh, helper scripts
```

Dependency direction (enforce with `cargo deny` bans or review):

`contract` ← `core` ← `store` / `agent` / `connect` ← `hub` ← binary. `relay` depends only on `contract`/`connect` primitives (and the minimal subset needed for envelope parse/forward), not on `store`, `agent`, or `hub`. `core` has no tokio/axum/rusqlite dependency if possible (or only tokio's sync/time primitives), so domain tests stay fast and deterministic.

Notes:
- Keep crate count modest at V1; split further only if compile times or boundary discipline demand it. `tessik-contract` is separate so codegen and TS/Swift fixtures do not pull runtime dependencies; `tessik-connect` is separate so the relay can share the sealed-envelope code without bringing in the Hub or keychain.
- Relay: same repo and workspace, its own `[[bin]]`, minimal feature set (no keyring, no SQLite, no OMP). It can be built/deployed independently (`cargo build -p tessik-relay --release`) and containerized/static-linked as a one-binary self-hosted service. If its dependency graph later conflicts with the Hub's release cadence, promote it to a second workspace under `relay/` without changing the repo layout.
- Workspace settings: edition 2024, `resolver = "3"`, `rust-version = "1.100"`, shared `[workspace.lints.rust]`/`[workspace.lints.clippy]` (`unsafe_code = "deny"` for app crates, `clippy::pedantic` selectively off), `[profile.release]` with `lto = "thin"`, `codegen-units = 1`, `strip = "debuginfo"` (keep symbols for crash reporting if needed).
- `web/` is a standalone pnpm project; Vite config proxies `/api` and `/ws` to the Hub in dev. `ios/` is a SwiftPM package plus an Xcode app; it consumes `Sources/TessikContract/Generated.swift` and a committed copy or build-time generated file. Do not nest `package.json` or `Package.swift` inside Cargo crates.

**Build, lint, test commands** (wrap in root scripts / `xtask`, all runnable by `./init.sh` or CI):

```
cargo xtask gen                       # typeshare -> TS + Swift; OMP fixture/manifest checks if needed
cargo xtask check-gen                 # re-run gen and fail on diff
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo deny check
cargo nextest run --workspace         # default profile excludes omp-contract test group
cargo nextest run -P omp-contract     # opt-in: real pinned OMP process tests
cargo test --doc --workspace          # nextest does not run doctests
pnpm -C web lint && pnpm -C web typecheck && pnpm -C web test && pnpm -C web build
swift test --package-path ios
./init.sh                             # runs the fast baseline above
```

`cargo xtask check` can bundle gen-check + fmt + clippy + deny; keep `check:changed`-style fast path for local pre-push if desired (Tessik `AGENTS.md` requires init.sh baseline and feature-list discipline; do not overbuild tooling in V1).

## 7. Testing stack

| Layer | Tools | Purpose / notes |
|---|---|---|
| Runner | `cargo nextest` 0.9.154 (`nextest.toml`), `cargo test --doc` | Per-test process isolation, retries off, slow-timeout; profiles `default` and `omp-contract` with test groups by package/name |
| Unit / table tests | built-in `#[test]`, `rstest` 0.29.1 | Pure domain and codec tests in `tessik-core`/`tessik-contract` |
| Snapshots | `insta` 1.49.0 (+ `insta-cmd` 0.7.0 for CLI output) | Wire JSON serialization, normalized OMP event projections, error codes, TS/Swift-adjacent fixture stability; `INSTA_UPDATE=no` in CI |
| Property tests | `proptest` 1.12.0 | JSONL frame encode/decode round-trip, sealed envelope tamper detection, bounded-queue/length limits, pairing token parsing |
| HTTP/integration | `axum-test` 21.1.0 or `tower::ServiceExt::oneshot`; `tokio::net::TcpListener` on port 0 | Drive real routers with in-memory state; integration tests start Hub with a `tempfile` 3.27.0 `TESSIK_HOME` and ephemeral port, exercise loopback auth + WS handshake + snapshot replay |
| Provider/APNs HTTP stubs | `wiremock` 0.6.5 (HTTP/1; for HTTP/2 APNs use a local `hyper` stub or test seam trait) | DeepSeek/z.AI chat/usage calls, APNs response-code mapping; keep a trait seam around reqwest so failure mapping is unit-testable |
| Fake clock | inject a `Clock` trait in `tessik-core` (`now() -> time::OffsetDateTime`) with real and test implementations; `#[tokio::test(start_paused = true)]` + `tokio::time::advance` for timers | Pairing link expiry (10 min), session timeouts, reaper/backoff timing; avoid `std::thread::sleep` in tests |
| Process-spawning contract tests | `assert_cmd` 2.2.2 + `predicates` 3.1.4 + `escargot` 1.0.1, `tempfile` 3.27.0; `nextest` test group `omp-contract` | Spawn pinned `omp --mode rpc` (real binary) to verify handshake, host-tool round-trip, steer, abort, framing limits, crash classification; opt-in locally/CI job, gated by env (`TESSIK_OMP_CONTRACT=1`) so fast tests never spawn processes |
| OMP RPC unit tests | in-process fake child over pipes or a `ChildTransport` trait | Deterministic event-stream tests without Bun runtime |
| Mutation (optional) | `cargo-mutants` 27.1.0 on `tessik-core`/`tessik-store` | Later quality gate, not V1 blocking |
| Security/lint | `cargo-deny` 0.22.3, `cargo-audit` 0.23.0, `clippy` | Licenses, advisories, duplicate/banned crates (e.g. block a second rustls major), dependency sources |
| Frontend | Vitest 5.1.2, Playwright 1.66.0 (if browser e2e added), Biome 2.6.11 | Generated-type fixture round-trips; contract typecheck in `tsc --noEmit` (TypeScript 7.0.2) |
| iOS | Swift Testing / `swift test` | Generated Codable fixture round-trips; crypto interop vectors (AES-GCM, Ed25519, X25519) shared with Rust fixtures |

Keep hermetic tests independent of the developer's real data directory and keychain: always pass an explicit `TESSIK_HOME` temp dir and inject a keychain trait/store fake for tests.

## 8. Pinned OMP binary packaging and SHA-256 verification

Following the OMP research (`docs/research/2026-12-16-omp-integration.md`), the Hub spawns the pinned `omp` binary directly (`--mode rpc`), one child per session/account, pipes only, no PTY/shell.

- **Layout:** `resources/omp/manifest.json` plus `resources/omp/<target-triple>/omp` (or downloaded at package time) in the repo/release bundle. The manifest records `{ "version": "...", "protocol": 1, "targets": { "aarch64-apple-darwin": { "sha256": "...", "url": "..." }, "x86_64-apple-darwin": ..., "x86_64-unknown-linux-gnu": ..., "aarch64-unknown-linux-gnu": ..., "x86_64-pc-windows-msvc": ... } }`. The version matches the OMP release that was probed (`omp` v18.12.6 per the OMP research).
- **Resolution order at startup:** explicit `TESSIK_OMP_BIN` override (dev only, still verifies hash if manifest entry exists) → `<TESSIK_HOME>/omp/<version>/omp` → bundled resource path relative to the Hub executable (`../Resources/omp/...` on macOS, sibling `omp/` on Linux/Windows). Never fall back to `omp` on `PATH`, never read `~/.omp` or ambient OMP env vars.
- **Verification:** stream the file through `sha2` 0.11.3 `Sha256` and compare lowercase hex to the manifest entry; verify before first spawn and cache result keyed by (path, size, mtime) only within the process, re-verify after any update/install. On mismatch refuse to spawn and return a typed `OmpBinaryMismatch` error (with expected/actual hash, no auto-replace). Only execute files owned by the current user with mode not group/world-writable (on Unix).
- **Spawn hygiene:** `tokio::process::Command` with `.env_clear()` then an explicit minimal env (`HOME`/`TESSIK` profile dirs, `TMPDIR`, locale as needed), explicit `--profile`, `--session-dir`, `--config`, cwd = task worktree, stdin/stdout piped, stderr piped to a bounded logging task. Use `process-wrap` 11.1.0 (`ProcessGroup` on Unix, `JobObject` on Windows) so timeout/dispose kills the entire child tree (Bun child processes included); also set `kill_on_drop(true)` as a belt-and-braces guard. On Linux use `nix`/prctl `PDEATHSIG` only if `process-wrap` does not cover parent-death; avoid `unsafe` in app crates where possible.
- **Update/packaging:** pin the OMP version in the manifest and in `xtask`; a `xtask omp-manifest` helper (network-fetching, not run in CI tests) downloads release assets for each target and rewrites hashes; verify in CI that committed binaries/assets match the manifest hash. If binaries are not committed to git, fetch them in `init.sh`/release packaging with hash verification and cache under `TESSIK_HOME/omp/<version>/`. State which model we choose in TES-7 (recommend: do not commit large binaries if repo size matters; pin hashes in manifest and verify downloads).
- The same verification pattern applies to any future helper binary; relay is built from source in this workspace, not a downloaded binary.

## 9. Alternatives considered (quick tradeoffs)

- **actix-web / poem / hyper directly:** mature, but axum's tower middleware, shared `http` types with reqwest, built-in WS, and test ergonomics fit better; direct hyper is too low-level.
- **sqlx 0.9 instead of rusqlite:** async-first and compile-time checked SQL, but heavier, needs offline query cache, and its async SQLite is still blocking work behind a thread pool; rusqlite + writer thread matches single-writer ownership more directly.
- **Unix domain socket instead of loopback TCP:** unusable from browsers and iOS; only worth revisiting for a local CLI if one appears.
- **OpenAPI (utoipa + swift-openapi-generator + openapi-typescript):** strongest if an HTTP API is the primary contract and Apple-official Swift client generation is required; weaker for WebSocket frames and adds two codegen toolchains. Keep as a documented fallback.
- **keyring 4.2 default `v1`:** works out of the box but links all platform stores; modular `keyring-core` + store crates keeps the dependency and failure surface explicit.
- **`a2` 0.10 for APNs:** stale (2024) and pinned to rustls 0.22; implementing APNs HTTP/2 on reqwest 0.13 + jsonwebtoken 12 avoids a duplicate TLS stack.
- **`figment` for config:** stale; serde + toml layered loader is smaller and explicit.

## 10. Decisions this feeds (for TES-7)

1. One Cargo workspace at repo root with `crates/{contract,core,store,connect,agent,hub,relay,xtask}`, plus `web/` (pnpm) and `ios/` (SwiftPM); relay is a workspace crate with its own minimal-deps binary.
2. Hub process = tokio runtime running loopback axum HTTP/WS for the browser, a TLS 1.3 rustls listener for paired Neural Lace on the home network, and an outbound WS client to the relay; OMP children are spawned per session via the verified binary.
3. Persistence = rusqlite 0.43 single-writer thread + read pool + embedded forward-only migrations, WAL; commit-then-emit in the store boundary.
4. Contract = `typeshare`-generated TS and Swift types from `tessik-contract` with JSON fixtures round-tripped in both, checked in CI; OpenAPI is the fallback if HTTP API becomes public.
5. Crypto/connectivity = rustls 0.23 TLS 1.3 only, rcgen self-signed pairing certs pinned by the iPhone, Ed25519 identity + X25519/HKDF pairing keys, AES-256-GCM sealed envelopes, APNs via reqwest + jsonwebtoken ES256.
6. Keychain = `keyring-core` + per-OS store crates, no plaintext fallback; settings/config via toml + keychain for secrets; logs via tracing to redacting JSON file.
7. Tooling = `xtask` for codegen/checks, nextest with OMP contract tests in a opt-in profile, cargo-deny/clippy/fmt gates, Vitest/Biome/tsc for web, Swift Testing for iOS.

## 11. Sources (verified 2026-12-16)

- crates.io API metadata and dependency/feature listings: `tokio` 1.54.2, `axum` 0.8.9, `axum-server` 0.9.2, `tower` 0.5.3, `tower-http` 0.7.1, `hyper` 1.13.1, `tokio-tungstenite` 0.30.0, `sqlx` 0.9.1, `rusqlite` 0.44.0/0.43.0, `rusqlite_migration` 2.9.0, `tokio-rusqlite` 0.10.0, `keyring` 4.2.0, `keyring-core` 1.1.0, `apple-native-keyring-store` 1.0.3, `windows-native-keyring-store` 1.1.0, `zbus-secret-service-keyring-store` 1.0.1, `linux-keyutils-keyring-store` 1.0.0, `rustls` 0.23.49, `tokio-rustls` 0.26.6, `rcgen` 0.14.12, `reqwest` 0.13.5, `jsonwebtoken` 12.0.0, `a2` 0.10.0, `p256` 0.14.0, `ed25519-dalek` 3.0.0, `x25519-dalek` 3.0.0, `aes-gcm` 0.11.1, `chacha20poly1305` 0.11.0, `hkdf` 0.13.0, `sha2` 0.11.3, `rand` 0.10.5, `getrandom` 0.4.4, `zeroize` 1.9.2, `subtle` 2.6.1, `argon2` 0.6.0, `typeshare` 1.0.5, `typeshare-cli` 1.13.4, `utoipa` 6.0.0, `schemars` 1.2.3, `ts-rs` 12.0.1, `specta` 1.0.5, `tracing` 0.1.45, `tracing-subscriber` 0.3.24, `tracing-appender` 0.2.6, `thiserror` 2.0.21, `anyhow` 1.0.105, `serde` 1.0.230, `serde_json` 1.0.157, `toml` 1.2.3, `directories` 6.0.0, `clap` 4.6.10, `process-wrap` 11.1.0, `tokio-util` 0.7.20, `cargo-nextest` 0.9.154, `insta` 1.49.0, `insta-cmd` 0.7.0, `proptest` 1.12.0, `rstest` 0.29.1, `wiremock` 0.6.5, `axum-test` 21.1.0, `assert_cmd` 2.2.2, `predicates` 3.1.4, `escargot` 1.0.1, `tempfile` 3.27.0, `cargo-deny` 0.22.3, `cargo-audit` 0.23.0, `cargo-mutants` 27.1.0.
- GitHub sources: `1Password/typeshare` README, `docs/src/overview.md`, Swift generator test fixtures (`core/data/tests/can_generate_algebraic_enum/{input.rs,output.swift}`, `can_generate_generic_enum/output.swift`), last commit 2026-01-02; `launchbadge/sqlx` `CHANGELOG.md` 0.9.0/0.9.1; `open-source-cooperative/keyring-rs` README; `apple/swift-openapi-generator` README (OpenAPI 3.0/3.1 support, release 1.14.4 on 2026-11-05); `rust-lang/rust` releases page (1.100.1, 2026-11-27).
- npm registry latest: `openapi-typescript` 7.13.0, `react` 19.3.1, `typescript` 7.0.2, `vite` 8.4.4, `vitest` 5.1.2, `@biomejs/biome` 2.6.11, `playwright` 1.66.0, `zod` 4.6.7.
- Internal: `docs/research/infinitary-product-brief.md` (§10 tooling/codegen/testing), `GLOSSARY.md`, `docs/research/2026-12-16-omp-integration.md`, TES-1 and TES-3 descriptions.
