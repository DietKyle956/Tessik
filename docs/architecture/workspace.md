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
- `scripts/`: baseline (`init.sh`), clean-state, and workflow helper scripts.

## Reserved seams

Crate boundaries exist now; their full implementations land through later
specs:

- `tessik-connect`: transport, paired TLS/pairing, and crypto primitives owned
  by the connectivity specs (TES-16/TES-19).
- `tessik-agent`: the OMP runtime adapter owned by TES-24.
- `tessik-relay` and `tessik-push`: relay and push connectivity specs
  (TES-16/TES-19).
- `tessik-hub` and `tessik-cli`: Hub process wiring and CLI scaffolding land
  in their later specs.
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

## Toolchains and startup

Toolchain versions are pinned in `.mise.toml`: Rust 1.100.1, Bun 1.3.14, and
Swift 6.4.3. Run `mise install` to install them, then `./scripts/init.sh` to
run the full baseline: install, formatting check, clippy, workspace tests,
`cargo xtask check-gen`, Bun tests in `desktop/ui`, Swift tests under `ios`,
and the workspace build.
