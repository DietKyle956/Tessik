# AGENTS.md

This repository is designed for long-running coding-agent work. The goal is not
to maximize raw code output. The goal is to leave the repo in a state where the
next session can continue without guessing.

## Startup Workflow

Before writing code:

1. Confirm the working directory with `pwd`.
2. Read `claude-progress.md` for the latest verified state and next step.
3. Read `feature_list.json` and choose the highest-priority unfinished feature.
4. Review recent commits with `git log --oneline -5`.
5. Run `./init.sh`.
6. Run the required smoke or end-to-end verification before starting new work.

If baseline verification is already failing, fix that first. Do not stack new
feature work on top of a broken starting state.

## Working Rules

- Work on one feature at a time.
- Do not mark a feature complete just because code was added.
- Change feature status only through `transition.sh`. Never hand-edit the
  `status` field in `feature_list.json`.
- Commit `feature-events.jsonl` alongside every state change; it is the audit
  log that `verify-state.py` replays.
- Keep changes within the selected feature scope unless a blocker forces a
  narrow supporting fix.
- Do not silently change verification rules during implementation.
- Prefer durable repo artifacts over chat summaries.

## Branch and merge

- Work on an issue branch, never on `main` or `master`. Push the branch and open
  a pull request.
- `.githooks/pre-push` refuses a push that updates `main` or `master`;
  `scripts/init.sh` points `core.hooksPath` at it. A deliberate administrative
  push may use `git push --no-verify`; CI still checks the result.
- `scripts/check-main-merge.sh` runs on a push to the default branch and fails
  unless the pushed HEAD is a merge commit, so a direct commit cannot reach a
  deploy path.
- End-of-session notes are committed on the issue branch before
  the pull request merges. If a note is missed, open a follow-up pull request;
  never push it to the default branch.

## Required Artifacts

- `feature_list.json`: source of truth for feature state
- `feature-events.jsonl`: committed audit log of every state transition
- `transition.sh`: the only supported way to change feature status
- `verify-state.py`: read-only consistency check (run by `init.sh`)
- `claude-progress.md`: session log and current verified status
- `init.sh`: standard startup and verification path
- `session-handoff.md`: optional compact handoff for larger sessions

## Definition Of Done

A feature is done only when all of the following are true:

- the target behavior is implemented
- the required verification actually ran
- evidence is recorded in `feature_list.json` or `claude-progress.md`
- the repository remains restartable from the standard startup path

## End Of Session

Before ending a session:

1. Update `claude-progress.md`.
2. Update `feature_list.json`.
3. Record any unresolved risk or blocker.
4. Commit with a descriptive message once the work is in a safe state.
5. Leave the repo clean enough for the next session to run `./init.sh`
   immediately.

## Agent skills

### Issue tracker

Issues and specs live in the deployed Curved instance (`https://curv3d.duckdns.org`, project `TES`), driven by the `curved` CLI against the deployed database. See `docs/agents/issue-tracker.md`.

### Triage labels

Default triage role labels (`needs-triage`, `needs-info`, `ready-for-agent`, `ready-for-human`, `wontfix`), applied with `curved issue label`, which replaces the whole set. See `docs/agents/triage-labels.md`.

### Domain docs

Single-context: one `GLOSSARY.md` and `docs/adr/` at the repo root. See `docs/agents/domain.md`.
