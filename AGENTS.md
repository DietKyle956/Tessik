# AGENTS.md

Tessik is the execution and verification infrastructure for autonomous software
development. Read `docs/architecture/overview.md` for Tessik product context
and `GLOSSARY.md` for canonical vocabulary. `docs/research/infinitary-product-brief.md`
is background on Infinitary only, not a decision record for Tessik. Decision
records live in `docs/adr/`; research notes live in `docs/research/`.
Implementation lands through the specs in the deployed Curved project `TES`
(see `docs/agents/issue-tracker.md`).

This file is the startup path and the hard constraints. It is a directory page,
not a manual. Keep it accurate; do not let it drift from the automation in
`.github/workflows/` and `scripts/`.

## Startup Workflow

Before writing code:

1. Confirm the working directory with `pwd` and the branch with
   `git branch --show-current`. Between tasks the repo stays on `working`;
   fast-forward it with `git switch working && git pull --ff-only` before
   branching a feature.
2. Read this file, `CODING_STANDARDS.md`, `GLOSSARY.md`, and the ADRs relevant
   to the area you are touching.
3. Pull the next task from Curved: `curved ready TES`, then
   `curved claim TES`. The claim is exclusive; do not work an unclaimed issue.
4. Review recent commits with `git log --oneline -5`.
5. Run `./scripts/init.sh` and confirm the baseline is green.
6. Read the claimed issue with `curved issue show TES-<n>`.

If the baseline is already failing, fix that first. Do not stack feature work on
a broken starting state. Never claim a second issue while one is active.

## Branch And Merge Workflow

`main` is the released history. `working` is the integration branch. All work
lands through pull requests.

The required loop for every task:

1. Branch from `working`, never from `main` and never commit directly to
   `working`: `git switch working && git pull --ff-only && git switch -c TES-<n>-<slug>`.
   `curved git-branch TES-<n>` uses the same `<KEY>-<slug>` shape.
2. Do the work, committing in focused steps. Keep `./scripts/init.sh` green.
3. Push the feature branch: `git push -u origin TES-<n>-<slug>`.
4. Open the pull request against `working`:
   `gh pr create --base working --head TES-<n>-<slug>`.
   The PR body MUST be generated with `/skill:pr`. This is not optional.
5. CI runs on every PR targeting `working`. The `Auto-merge` job in the `CI`
   workflow runs only after the required `CI` aggregator passes, merges the
   PR with a merge commit, and opens the promotion PR in the same run. Do not
   merge the feature PR by hand and do not enable auto-merge manually; a new
   push cancels the in-flight CI and auto-merge run.
6. The promotion PR (`working` -> `main`) is the human gate: never merge it,
   never approve it, never enable auto-merge on it. A human merges it. If the
   promotion PR is missing after a merge, run
   `gh workflow run promote.yml --ref working`.
7. Submit the Curved issue for review with evidence after the promotion PR
   exists: `curved review TES-<n> "<summary>"`.
8. After the feature PR auto-merges into `working` and CI is green, switch
   back to `working` and fast-forward it so the local integration branch
   includes the merge: `git switch working && git pull --ff-only`. Stay on
   `working`; do not switch back to `main`.

Hard rules:

- Repository-level GitHub auto-merge is disabled. The `Auto-merge` job in the
  `CI` workflow owns the merge; `gh pr merge --auto` is not the path and will
  fail.
- NEVER push to `main`. `.githooks/pre-push` refuses it, and `CI` still checks
  the result. Only a human merges `working` into `main`.
- `main` accepts merge commits only. `scripts/check-main-merge.sh` runs on every
  push to `main` and fails on a direct or squashed commit. Merge the promotion
  PR with a merge commit.
- Never squash or rebase the `working` -> `main` PR. Repository settings allow
  merge commits only, but a `--no-verify` or API push can still break this.
- Feature branches are deleted after merge. Do not reuse a merged branch name.
- Work on an issue branch, never on `main`, `master`, or `working`.
- After work is complete and the feature PR auto-merges into `working`, switch
  back to `working` and fast-forward it (`git switch working && git pull --ff-only`).
  Never leave the repo on a merged or stale feature branch or on `main`.

```text
main                  released history, human-approved merges only
  ^
  |  promotion PR (human merges)
working               integration branch, CI-gated
  ^
  |  feature PR (auto-merged when CI is green)
TES-<n>-<slug>        one branch per Curved issue
```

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
- Coding standards live in `CODING_STANDARDS.md`; it distills the ADRs into
  reviewable rules for contributors and the code-review Standards axis, and the
  ADRs remain authoritative.
- The Rust workspace exists in `crates/` and `xtask/` (see
  `docs/architecture/workspace.md` and
  `docs/adr/0001-workspace-and-process-architecture.md`). Format with
  `cargo fmt --all`; lint with
  `cargo clippy --workspace --all-targets --all-features --locked -- -D warnings`;
  test with `cargo nextest run --workspace --all-targets --locked` plus
  `cargo test --workspace --doc --locked`; check generated artifacts with
  `cargo xtask check-gen` and regenerate them with `cargo xtask gen`; check
  living docs with `cargo xtask check-docs`.
- Tests are classified by boundary: unit tests live in `src`, integration
  tests are non-smoke `tests/*.rs` targets, and smoke tests end in `_smoke.rs`.
  `./scripts/init.sh` is the baseline entry point and runs dependency install
  (`mise install`), formatting, clippy, nextest, doc tests, rustdoc, `cargo
  xtask check-gen`, `cargo xtask check-docs`, frozen Bun install and tests for
  `desktop/ui`, Swift
  package tests under `ios`, and a warnings-denied workspace build. Toolchains
  and tools are pinned in `.mise.toml`; TypeScript tooling uses Bun only;
  Swift tests run with `swift test --package-path ios`. Run
  `./scripts/hygiene.sh` for the markdown, shell, workflow, secret, spelling,
  dependency, and clean-state hygiene checks used by CI.
- Wire types live only in `tessik-contract` and are generated into
  `desktop/ui/src/contract/generated.ts` and
  `ios/Sources/TessikContract/Generated.swift` by `cargo xtask gen`. Never
  hand-edit generated files; `cargo xtask check-gen` fails on drift.
- Container tests carry `#[ignore = "requires container runtime"]` and the
  `container_` name prefix; the ordinary test run skips them and CI runs them
  explicitly.

## Verification

`./scripts/init.sh` is the full baseline; `./scripts/init.sh --no-install`
re-runs checks and build offline. `.github/workflows/ci.yml` runs on pull
requests targeting `working`, pushes to `working`, and dispatch, with parallel
required jobs feeding one `CI` aggregator context: Rust lint/docs, unit tests,
integration tests, smoke tests, coverage (`cargo llvm-cov`, 80% workspace line
floor), container tests, contract/UI/Swift checks, hygiene/dependency review,
and a macOS/Windows platform matrix. Hygiene covers markdown lint, shellcheck,
actionlint, zizmor, gitleaks, typos, `cargo deny` bans/licenses/sources,
cargo-machete, dependency review, and the clean-state scans. Toolchains and
tools are pinned in `.mise.toml`; GitHub Actions are pinned to full commit
SHAs and updated by grouped Dependabot PRs. `.github/workflows/scheduled.yml`
runs weekly Cargo advisory and external documentation link checks. `main` does
not run `CI`; release and deployment actions for the `working` -> `main` merge
will live separately. The `Auto-merge` job in `CI` merges green feature PRs
into `working` and opens the promotion PR; `Promote working to main` refreshes
the promotion PR on pushes to `working`; the `Main guard` workflow verifies
every push to `main` is a merge commit.

Before reporting done, run `./scripts/clean-state.sh`. It re-runs the baseline
and scans for conflict markers, debug leftovers, skipped tests, temporary
artifacts, and a dirty tree; it is safe to run repeatedly. CI hygiene runs the
same scans with `--skip-baseline`.

## Definition Of Done

A task is done only when all of the following are true:

- the target behavior is implemented and the claimed issue is the only one in
  flight
- `./scripts/init.sh` and `./scripts/clean-state.sh` pass
- the feature PR is merged into `working` through CI and auto-merge
- the `working` -> `main` promotion PR is open for human review
- the working tree is back on up-to-date `working`
- evidence is recorded on the Curved issue and the issue is submitted for
  review

## End Of Session

1. Record the verified state, open risks, and next step on the Curved issue.
2. Commit and push any remaining work on the feature branch.
3. Ensure the feature PR is open with green required checks; do not merge it by
   hand and do not enable auto-merge manually, and confirm the promotion PR
   exists once `working` has moved.
4. Switch back to `working` and fast-forward it:
   `git switch working && git pull --ff-only`.
5. Run `./scripts/clean-state.sh`.
6. Leave the repo in a state where the next session can run
   `./scripts/init.sh` immediately.

## Agent skills

### Issue tracker

Issues and specs live in the deployed Curved instance (`https://curv3d.duckdns.org`, project `TES`), driven by the `curved` CLI against the deployed database. See `docs/agents/issue-tracker.md`.

### Triage labels

Default triage role labels (`needs-triage`, `needs-info`, `ready-for-agent`, `ready-for-human`, `wontfix`), applied with `curved issue label`, which replaces the whole set. See `docs/agents/triage-labels.md`.

### Domain docs

Single-context: one `GLOSSARY.md` and `docs/adr/` at the repo root. See `docs/agents/domain.md`.
