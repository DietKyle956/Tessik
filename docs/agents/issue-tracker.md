# Issue tracker: Curved (deployed)

Issues and specs for this repo live in the **deployed Curved** instance at
`https://curv3d.duckdns.org`, under project key **`TES`** (name "Tessik"). Never use the
local Docker stack or a local Curved database for tracker work — the deployed
host is the source of truth. The scrapped `ADE` project is not this repo's
tracker.

## Connecting

### CLI (primary — full human and agent commands)

The `curved` CLI talks to Postgres directly, so point it at the deployed
database through the SSH tunnel:

1. Load the connection environment: `set -a; . ~/.config/curved/env; set +a`.
   It exports `DATABASE_URL` (already aimed at the tunnel on
   `127.0.0.1:55433`), `CURVED_AGENT_TOKEN`, `CURVED_DEPLOY_HOST`, and
   `CURVED_TUNNEL_LOCAL_PORT`.
2. The SSH forward is `deploy/agent-tunnel.sh --host 129.213.209.162` (run from
   `~/projects/curved`; a persistent forward on `127.0.0.1:55433` is normally
   already running — check before starting another).
3. Use a `curved` binary built from the **deployed release commit**, which is
   `origin/main` (at the time of writing `curved:8bd8324`). A verified build of
   that commit is at `~/.cache/curved-deployed-target/release/curved`
   (`curved version` must print the deployed sha; re-check with
   `deploy/agent-preflight.sh --host 129.213.209.162`). The `~/projects/curved`
   checkout may be on `working` at a different commit; if the cached binary is
   missing, create a worktree at the deployed sha, copy `web/dist` into it, and
   run `CARGO_TARGET_DIR=~/.cache/curved-deployed-target cargo build --release --locked -p curved`.
   Do not run a binary from another commit against the deployed database.

CLI commands run as the human actor unless noted. Agent-only commands and
`--as-agent` read `CURVED_AGENT_TOKEN`. `--json` is accepted everywhere and is
the right form to parse.

### HTTP API (alternative, agent token only unless noted)

Base URL `https://curv3d.duckdns.org/api`, header
`Authorization: Bearer $CURVED_AGENT_TOKEN`. Mutating requests with a body need
`Content-Type: application/json`. `~/.config/curved/env` holds an agent token
only, so **human-only** routes (`PATCH /api/issues/:key`, `POST
/api/issues/:key/labels`, `unblock`, spec marking, project edits, feature
moves, and transitions an agent could not take) must go through the CLI.
`POST /api/issues/:key/transition` for an agent's own claimed issue works with
the agent token.

Useful routes: `GET /api/projects`, `GET /api/issues?project=TES[&status=…]`,
`GET /api/issues/:key` (`{ issue, events, children }`), `POST /api/issues`,
`POST /api/issues/:key/comments` (`{ body }`), `POST /api/issues/:key/relations`
(`{ blocking }`), `DELETE /api/issues/:key/relations/:blocking`,
`GET /api/ready?project=TES`, `POST /api/claims/next` (agent only; `{ project }`).

## Conventions

- **Create an issue**: `curved issue add TES "<title>" --description "<body>"`.
  Add `--parent <KEY>` for a sub-issue, `--spec` for a human-owned spec,
  `--feature F<n>` to relate it to a project feature, and `--priority 1-4`.
  API: `POST /api/issues` with `{ project: "TES", title, description?, … }`.
- **Read an issue**: `curved issue show <KEY> --json` — timeline, `labels`,
  `blocks`, `blocked_by`, `children`, `allowedTransitions`.
- **List issues**: `curved issue list TES [--status <status>] [--json]`.
  Statuses are `backlog`, `todo`, `in_progress`, `in_review`, `done`.
- **Comment**: `curved issue comment <KEY> --body-file <path>` (multi-line
  bodies; the body is trimmed and must not be empty). Triage comments must
  start with the triage skill's AI disclaimer.
- **Apply labels**: `curved issue label <KEY> <label...>`. This **replaces the
  whole label set**, so read `issue show <KEY> --json` first and pass the full
  union of existing labels plus the new ones. With no labels the set is
  cleared. Labels are free strings scoped to the project; there is no label
  registry to create. `issue label` is human-only.
- **Move status**: `curved issue move <KEY> <status>`. Only legal edges are
  allowed: `backlog -> todo`; `todo <-> backlog`; `todo <-> in_progress`;
  `in_progress <-> todo`; `in_progress <-> in_review`; `in_review <-> in_progress`;
  `in_review -> done`; `done -> todo`. Humans may take any legal edge. There is
  no direct `todo -> done`, so closing an issue walks
  `todo -> in_progress -> in_review -> done`.
- **Blocking**: `curved issue relate <BLOCKED> <BLOCKING>` /
  `unrelate <BLOCKED> <BLOCKING>`. Either key may be in any project; a blocker
  must be `done` before the blocked issue is ready.
- **Close**: move to `done`. `wontfix` is a label plus a move to `done`;
  Curved has no separate closed state.
- **Specs**: human-owned planning issues (`--spec`, `curved issue spec <KEY>` /
  `unspec`). A spec starts in `todo`, follows only
  `todo -> in_progress -> todo | done` and `done -> todo`, and cannot enter
  `done` while a direct child is open. Agents cannot move or claim a spec.
- **Features**: the project's numbered plan (`F1`, `F2`, …). Use
  `curved feature add TES "<title>"`, `curved feature list TES`, and
  `curved feature move TES <n> <status>`. Relate issues with `--feature` on
  `issue add` / `issue edit`; only a human may change the link later.
- **Agents and claims**: `curved ready TES`, `curved claim TES`,
  `curved review <KEY> <summary>`, `curved release <KEY>`, and
  `curved issue block <KEY> <reason>` are agent commands behind
  `CURVED_AGENT_TOKEN`. `claim` moves an unclaimed `todo` issue to
  `in_progress`; an agent may hold only one active issue per project.
  `curved ready TES --human` lists the queue without a token.

## Pull requests as a triage surface

**PRs as a request surface: no.** _(Set to `yes` if this repo treats external
PRs as feature requests; `/triage` reads this flag.)_

This repo has no git remote yet. Curved's deployed host already has the GitHub
webhook (PR open/reopen/ready → `in_review`, merge → `done`), so the flag can be
flipped without changing the tracker setup if a remote is added.

## When a skill says "publish to the issue tracker"

`curved issue add TES "<title>" --description "<body>"`, then label it
`needs-triage` (remembering that `issue label` replaces the set). If the work
is a planning container for several tickets, create it with `--spec` and attach
tickets with `--parent`.

## When a skill needs the originating spec (code review)

Work issues are children of their spec issue in Curved. For example, `TES-35`
has parent `TES-22` (a spec, `isSpec: true`), which has parent `TES-21`.

When `/skill:code-review` or another skill needs the spec behind a diff:

1. Find the Curved issue key in commit messages, branch names, or PR text (for
   example `(TES-35)`).
2. Run `curved issue show <KEY> --json` and follow `parentKey` upward
   (fetching each ancestor with `curved issue show`) until reaching an issue
   where `isSpec` is `true`. The nearest spec ancestor is the originating spec;
   use its full `description` as the spec to review against.
3. If there is no spec ancestor (for example standalone housekeeping), report
   "no spec available" instead of reviewing against an unrelated roadmap
   issue. If commits reference multiple issues, use their nearest common spec
   ancestor when one exists.
4. Spec issues are human-owned; agents only read them (`curved issue show`).

## When a skill says "fetch the relevant ticket"

`curved issue show <KEY> --json` and work from the issue, timeline, labels,
relations, and children.

## Wayfinding operations

Used by `/wayfinder`.

- **Map**: one spec issue in `TES` holding the Notes / Decisions-so-far / Fog
  body (`curved issue add TES "<title>" --spec`, then keep the body current with
  `curved issue edit <KEY> --description ...`). Read the body first —
  `--description` replaces it.
- **Child ticket**: a child issue created with `--parent <map KEY>`, labelled
  `wayfinder:<type>` (`research` / `prototype` / `grilling` / `task`).
- **Blocking**: `curved issue relate <child> <blocker>`. A ticket is unblocked
  when every blocker is `done`; `issue show --json` reports `blocked_by`.
- **Frontier**: `curved ready TES --human` lists unblocked `todo` issues by
  priority then number. Drop any already claimed (`in_progress`) and take the
  first in map order.
- **Claim**: `curved claim TES` as an agent with `CURVED_AGENT_TOKEN`, or
  `curved issue move <KEY> in_progress` as the human. This is the session's
  first write.
- **Resolve**: `curved issue comment <KEY> --body-file <answer>`, then
  `curved issue move <KEY> done`, then append a context pointer (gist + key) to
  the map's Decisions-so-far: read the map description first, then write it back
  with `curved issue edit`.
