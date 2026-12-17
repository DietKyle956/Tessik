# AGENTS.md

Tessik is the execution and verification infrastructure for autonomous software
development. Read `PRODUCT.md` for product context and `GLOSSARY.md` for
canonical vocabulary. Decision records live in `docs/adr/`; research notes live
in `docs/research/`. Implementation lands through the specs in the deployed
Curved project `TES` (see `docs/agents/issue-tracker.md`).

This file is the startup path and the hard constraints. It is a directory page,
not a manual. Keep it accurate; do not let it drift from the automation in
`.github/workflows/` and `scripts/`.

## Startup Workflow

Before writing code:

1. Confirm the working directory with `pwd` and the branch with
   `git branch --show-current`.
2. Read this file, `GLOSSARY.md`, and the ADRs relevant to the area you are
   touching.
3. Pull the next task from Curved: `curved ready TES`, then
   `curved claim TES`. The claim is exclusive; do not work an unclaimed issue.
4. Review recent commits with `git log --oneline -5`.
5. Run `./scripts/init.sh` and confirm the baseline is green.
6. Read the claimed issue with `curved issue show TES-<n>`.

If the baseline is already failing, fix that first. Do not stack feature work on
a broken starting state. Never claim a second issue while one is active.

## Branch And Merge Workflow

`main` is the released history. All work lands through pull requests.

The required loop for every task:

1. Branch from up-to-date `main`, never commit directly to `main`:
   `git switch main && git pull --ff-only && git switch -c TES-<n>-<slug>`.
   `curved git-branch TES-<n>` uses the same `<KEY>-<slug>` shape.
2. Do the work, committing in focused steps. Keep `./scripts/init.sh` green.
3. Push the feature branch: `git push -u origin TES-<n>-<slug>`.
4. Open the pull request against `main`:
   `gh pr create --base main --head TES-<n>-<slug>`.
   The PR body MUST be generated with `/skill:pr`. This is not optional.
5. CI runs on every PR targeting `main` and every push to `main`. Wait for it
   to be green before merging. Merge with a merge commit:
   `gh pr merge --merge`.
6. After the work is complete and CI and the pull request are green, always
   switch back to `main` and pull the latest:
   `git switch main && git pull --ff-only`.
7. Submit the Curved issue for review with evidence:
   `curved review TES-<n> "<summary>"`.

Hard rules:

- Work on an issue branch, never on `main` or `master`.
- NEVER push to `main`. `.githooks/pre-push` refuses it, and the `Main guard`
  workflow still checks the result.
- `main` accepts merge commits only. `scripts/check-main-merge.sh` runs on
  every push to `main` and fails on a direct or squashed commit. Never squash
  or rebase a PR into `main`.
- Feature branches are deleted after merge. Do not reuse a merged branch name.
- After work is complete and CI and the PR are green, always switch back to
  `main`. Never leave the repo on a merged or stale feature branch.

## Working Rules

- Work on exactly one Curved issue at a time. Never create local TODO, backlog,
  or story files; Curved is the issue tracker.
- Keep changes inside the claimed issue scope unless a blocker forces a narrow
  supporting fix. Record scope changes on the issue.
- Do not silently change verification rules or CI checks while implementing a
  feature; CI changes are their own reviewed change.
- Every behavior change needs evidence: the test, command, or scenario that ran
  and what it printed. Record it on the issue, not only in chat.
- Prefer durable repo artifacts over chat summaries.

## Conventions

- Decisions live in `docs/adr/`; use the vocabulary in `GLOSSARY.md`. Surface
  contradictions with an existing ADR instead of silently overriding it.
- The current repository is documentation and specs. `./scripts/init.sh` is the
  baseline entry point; its Rust workspace commands activate when the workspace
  lands through TES-22 (`docs/adr/0001-workspace-and-process-architecture.md`).
- When the Rust workspace exists: format with `cargo fmt --all`; lint with
  `cargo clippy --workspace --all-targets -- -D warnings`; test with
  `cargo test --workspace --all-targets`; toolchains are pinned with mise and
  TypeScript tooling uses Bun only.
- Wire types live only in `tessik-contract` and are generated into
  `desktop/ui/src/contract/generated.ts` and
  `ios/Sources/TessikContract/Generated.swift` by `xtask gen`. Never
  hand-edit generated files; `xtask check-gen` fails on drift.
- Container tests carry `#[ignore = "requires container runtime"]` and the
  `container_` name prefix; the ordinary test run skips them and CI runs them
  explicitly.

## Verification

`./scripts/init.sh` is the full baseline; `./scripts/init.sh --no-install`
re-runs checks and build offline. `.github/workflows/ci.yml` runs the baseline,
the clean-state gate, markdown lint, shell lint, workflow lint, and secret
scanning on every pull request and push to `main`; the required check is `CI`.
The `Main guard` workflow verifies every push to `main` is a merge commit.

Before reporting done, run `./scripts/clean-state.sh`. It re-runs the baseline
and scans for conflict markers, debug leftovers, skipped tests, temporary
artifacts, and a dirty tree; it is safe to run repeatedly.

## Definition Of Done

A task is done only when all of the following are true:

- the target behavior is implemented and the claimed issue is the only one in
  flight
- `./scripts/init.sh` and `./scripts/clean-state.sh` pass
- CI is green and the pull request is merged into `main` with a merge commit
- the working tree is back on up-to-date `main`
- evidence is recorded on the Curved issue and the issue is submitted for
  review

## End Of Session

1. Record the verified state, open risks, and next step on the Curved issue.
2. Commit and push any remaining work on the feature branch.
3. Ensure the pull request is green and merged when the work is complete, then
   switch back to `main` and pull.
4. Run `./scripts/clean-state.sh`.
5. Leave the repo in a state where the next session can run
   `./scripts/init.sh` immediately.

## Agent skills

### Issue tracker

Issues and specs live in the deployed Curved instance (`https://curv3d.duckdns.org`, project `TES`), driven by the `curved` CLI against the deployed database. See `docs/agents/issue-tracker.md`.

### Triage labels

Default triage role labels (`needs-triage`, `needs-info`, `ready-for-agent`, `ready-for-human`, `wontfix`), applied with `curved issue label`, which replaces the whole set. See `docs/agents/triage-labels.md`.

### Domain docs

Single-context: one `GLOSSARY.md` and `docs/adr/` at the repo root. See `docs/agents/domain.md`.
