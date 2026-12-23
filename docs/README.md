# Documentation

## Ownership index

Every living page under `docs/` (excluding decision records and research notes)
is listed below with its owner. A new subsystem with real behavior gets one
present-tense living page, updated in the same change and registered here.
`cargo xtask check-docs` verifies that this index and every relative link stay
intact.

- [architecture/workspace.md](architecture/workspace.md) - Owns repo layout, ownership boundaries, contract generation pipeline, and toolchains.
- [agents/issue-tracker.md](agents/issue-tracker.md) - Owns the deployed Curved tracker workflow and issue conventions.
- [agents/triage-labels.md](agents/triage-labels.md) - Owns canonical triage roles and their Curved label strings.
- [agents/domain.md](agents/domain.md) - Owns how engineering skills consume the repo's domain documentation.

## Decision records

Architectural decisions live under [docs/adr/](adr/) and each decision gets a
new numbered record.

## Research notes

Research notes live under [docs/research/](research/).

## Root documents

- [AGENTS.md](../AGENTS.md) - Agent operating instructions.
- [CODING_STANDARDS.md](../CODING_STANDARDS.md) - Code, testing, and documentation standards.
- [GLOSSARY.md](../GLOSSARY.md) - Canonical vocabulary.
- [PRODUCT.md](../PRODUCT.md) - Product background.
