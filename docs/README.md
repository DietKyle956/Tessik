# Documentation

## Ownership index

Every living page under `docs/` (excluding decision records and research notes)
is listed below with its owner. A new subsystem with real behavior gets one
present-tense living page, updated in the same change and registered here.
`cargo xtask check-docs` verifies that this index and every relative link stay
intact.

- [architecture/overview.md](architecture/overview.md) - Owns the Tessik overview and the implemented-vs-reserved summary.
- [architecture/workspace.md](architecture/workspace.md) - Owns repo layout, crate ownership, contract generation, toolchains, and security suites.
- [architecture/hub-process.md](architecture/hub-process.md) - Owns Hub process security, home and lock, configuration, startup and shutdown, logging, the keychain seam, and artifact garbage collection.
- [architecture/hub-api.md](architecture/hub-api.md) - Owns HTTP routes, card routes, artifact HTTP, commands, receipts, and the WebSocket.
- [architecture/cards-frames.md](architecture/cards-frames.md) - Owns cards and frames.
- [architecture/store-events.md](architecture/store-events.md) - Owns the store and events.
- [architecture/sessions-omp.md](architecture/sessions-omp.md) - Owns sessions and the OMP agent runtime.
- [architecture/cli.md](architecture/cli.md) - Owns the CLI.
- [agents/issue-tracker.md](agents/issue-tracker.md) - Owns the deployed Curved tracker workflow and issue conventions.
- [agents/triage-labels.md](agents/triage-labels.md) - Owns canonical triage roles and their Curved label strings.
- [agents/domain.md](agents/domain.md) - Owns how engineering skills consume the repo's domain documentation.

## Decision records

Architectural decisions live under [docs/adr/](adr/) and each decision gets a
new numbered record.

## Research notes

Research notes live under [docs/research/](research/).

## Root documents

- [README.md](../README.md) - High-level Tessik summary.
- [AGENTS.md](../AGENTS.md) - Agent operating instructions.
- [CODING_STANDARDS.md](../CODING_STANDARDS.md) - Code, testing, and documentation standards.
- [GLOSSARY.md](../GLOSSARY.md) - Canonical vocabulary.
- [research/infinitary-product-brief.md](research/infinitary-product-brief.md) - Infinitary product background, a research brief rather than a Tessik decision record.

Research notes, including the Infinitary product brief, are exempt from the
living-page rule and the ownership index; the living-page rule for every
`docs/` page outside decision records and research notes stays intact.
