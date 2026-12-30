# Architecture overview

Tessik is the execution and verification infrastructure for autonomous software
development. The Citizen works through one persistent Mind backed by a
local-first Hub that holds the Record. Views read and control the Hub without
keeping a record of their own, the Mind dispatches Drones to carry out Tasks,
and the OMP agent runtime executes one Session per agent. This page describes
Tessik as implemented in this repository and owns the implemented-versus-reserved
summary; decisions live in [docs/adr/](../adr/) and vocabulary lives in
[the glossary](../../GLOSSARY.md).

## System shape

- **Hub** - one foreground `tessik-hub` process per home owns the SQLite Record
  under `<TESSIK_HOME>/hub.db`, the loopback HTTP and WebSocket API, the
  `CardFrameRegistry` per-Card frame listener seam, Artifact storage,
  owner-only `<TESSIK_HOME>/repos/` and `<TESSIK_HOME>/workspaces/` repository
  roots, structured logging, and OMP runtime availability (ADR 0001, 0009,
  0012).
- **Projects and repositories** - Projects are the policy and Repository scope
  for future Tasks; each Repository belongs to one Project and carries a local
  source path plus branch, local check, required-check, and risky-path policy
  in the Record. Repository lifecycle reads and commands are implemented for
  local Repositories; GitHub sources, git/worktree operations, check
  execution, and delivery remain reserved (ADR 0012).
- **Record and Events** - every mutation is one writer-thread transaction that
  covers state, durable Events, and a command receipt, with events published
  only after commit (ADR 0002, 0003).
- **Cards and frames** - a Card is a durable decision or note addressed to the
  Citizen; `tessik-hub` provides `CardFrameRegistry`, the mounted-frame seam
  that serves a scripted Card body from an opaque per-Card ephemeral loopback
  listener with a CSP, while host chrome holds effect-bearing actions. The
  loopback API exposes no frame-mount route, and the card harness and tests use
  the seam (ADR 0006, 0009, 0011).
- **OMP runtime** - `tessik-agent` owns every OMP child process, the pinned
  binary manifest, the mandatory RPC v2 handshake, per-Session isolation, and
  raw-frame normalization into the contract `SessionEvent` union (ADR 0004,
  0005, 0007, 0008).

## Component map

| Subsystem | Page | Scope |
| --- | --- | --- |
| Repository layout | [workspace.md](workspace.md) | Cargo workspace, ownership boundaries, repository areas, contract generation, toolchains. |
| Hub process | [hub-process.md](hub-process.md) | Home resolution, locking, configuration, bootstrap token, logging, startup and shutdown. |
| Hub API | [hub-api.md](hub-api.md) | Loopback HTTP routes, authentication and host checks, WebSocket streams, commands, Repository routes, and error envelopes. |
| Cards and frames | [cards-frames.md](cards-frames.md) | Card model, revisions, threads, read state, evidence, frame policy, and host effect dispatch. |
| Store and events | [store-events.md](store-events.md) | SQLite schema, migrations, writer and read pool, commit-then-emit events, Projects and Repositories, artifacts, and wakes. |
| Sessions and OMP | [sessions-omp.md](sessions-omp.md) | Pinned OMP binary, launch and isolation, RPC v2 transport, host tools, normalization, and Session lifecycle. |
| CLI | [cli.md](cli.md) | `tessik-cli` discovery, authenticated reads, and the `status`, settings role, provider, `card answer`, Project, and Repository commands. |

## Implemented and reserved

Implemented behavior, scoped by component:

- **Contract** - `tessik-contract` defines protocol version `1.0.0`, wire
  types, error codes (including `missing_branch` and optional safe
  `ErrorBody.details`), card, Project, and Repository command/result/event
  payloads, the bounded Sub-Mind `SubMindAnswer` type, the `usage_recorded`
  event and payload types, frame constants, and canonical fixtures under
  `contract/fixtures/`; `cargo xtask gen` generates TypeScript and Swift
  contract and bridge outputs (ADR 0003, 0004, 0005, 0012).
- **Core** - `tessik-core` implements pure domain logic for Cards, Artifacts,
  Sessions, Project validation, Repository lifecycle validation in the
  `repository.rs` module (branch/glob/check policy and safe structured
  details), the Card typed effect gate and execution planning, the Special
  Circumstances provider-conflict decision, the host-tool gate, Card body and
  frame policy, the secret wrapper, keychain seam, redaction, the egress
  allowlist, the usage ledger identifier and validation seam in the `usage.rs`
  module, and the bounded one-shot Sub-Mind seam (`answer_sub_mind`) that
  abstains with the typed `provider_unavailable` reason in V1 without creating
  a Session, tool, network, or usage record until a future loopback-only local
  JEV endpoint lands (ADR 0001, 0005, 0006, 0011, 0012).
- **Store** - `tessik-store` implements the SQLite Record, single writer thread
  with read-only pool, embedded forward-only migrations (schema version 12),
  commit-then-emit transactions, command receipts, settings, Events, Cards,
  wakes, Sessions, Projects, Repositories with normalized policy child tables,
  Artifact metadata, and the idempotent `usage_events` ledger with
  `record_usage` writes and `usage_record_by_message` reads, including atomic
  Card answer/effect transactions and Card-driven and Session-driven cut-off
  dismissal (ADR 0002, 0003, 0012).
- **Hub** - `tessik-hub` implements the foreground lifecycle, home and lock
  handling, strict configuration, bootstrap token and `hub.json` discovery,
  structured redacted logging, the loopback HTTP and WebSocket server, Card,
  Project, Repository, and Artifact reads, repository lifecycle command
  validation (including local git branch checks and error details), the
  `CardFrameRegistry` per-Card frame listener seam, Artifact
  storage and garbage collection, the keychain backend, the pre-commit
  `HostEffectHandler` gate and post-commit `HostEffectExecutor` seam wired
  fail-closed to `UnavailableHostEffectHandler` and
  `UnavailableHostEffectExecutor`, cut-off recovery Card emission, usage
  ingestion through `HubUsageRecorder` and `UsageIngestionService`, and the
  cached OMP startup capability probe (ADR 0001, 0004, 0005, 0006, 0009,
  0011, 0012).
- **Agent runtime** - `tessik-agent` implements pinned OMP binary resolution
  and verification, launch preparation and environment sanitization, strict
  Session overlays, RPC v2 framing and connection transport, the host-tool
  adapter, Session normalization, and the Session lifecycle coordinator
  (ADR 0004, 0005, 0007, 0011).
- **CLI** - `tessik-cli` implements home discovery, loopback authentication,
  protocol-major checks, `status`, `settings roles get|set|clear`,
  `provider status`, `provider key save|remove|verify`,
  `card answer <card_id> <action_id>`, Project `list`, `create`, `show`,
  `update`, `set-curved-binding`, `clear-curved-binding`, `set-default-repo`,
  and Repository `list`, `add`, `show`, `update`, and `remove` commands
  (ADR 0001, 0003, 0009, 0012).
- **Dev tooling** - `xtask` implements `gen`, `check-gen`, `check-docs`,
  `card-harness`, `omp-manifest`, and `omp-probe`.

Reserved areas, with no implemented behavior:

- `tessik-connect`, `tessik-relay`, and `tessik-push` are placeholder crates
  reserved for paired TLS, relay, and push connectivity (ADR 0010, 0011).
- Domain and persistence models for Tasks, Drones, readiness, delivery, and
  guidance are reserved (ADR 0007, 0008, 0012, 0013).
- Hub-side Mind and Drone orchestration, paired TLS listeners, relay tunnels,
  GitHub Repository cloning/sync, git and worktree operations, forge sync,
  local check execution, and delivery flows are reserved (ADR 0001, 0008,
  0012).
- The Desktop Tauri shell in `desktop/src-tauri` and the React UI application
  in `desktop/ui` are reserved; `desktop/ui` holds generated contract types,
  the generated bridge runtime, and bridge tests (ADR 0009).
- The Neural Lace iOS application is reserved; `ios/` holds the generated
  `TessikContract` Swift module and its tests (ADR 0010).
- CLI WebSocket streaming, token refresh, and interactive output are reserved
  (ADR 0009).

## Decisions and vocabulary

Architectural decisions live in [docs/adr/](../adr/) as numbered records; the
list covers workspace and process architecture, state and persistence, the Hub
View contract, the OMP adapter contract, model roles, Cards and frames, the
Mind, Drones, the Desktop design system, Neural Lace connectivity, security,
projects and delivery, and guidance. Forward-looking desktop and design
generator details remain in [ADR 0009](../adr/0009-desktop-app-and-shared-design-system.md).
Canonical product and engineering terms are defined once in
[GLOSSARY.md](../../GLOSSARY.md).
