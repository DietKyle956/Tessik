# Infinitary Product Brief: How Infinitary Works

A descriptive brief on the product and architecture of `~/projects/infinitary-apps` (Infinitary, v0.1.30 at HEAD `5f548903`).
Sources: `README.md`, `STRATEGY.md`, `.architecture.json`, `docs/` (122 pages), `docs/architecture.md`, and the CodeGraph index.

This document describes what Infinitary is and how it is put together. It records no decisions for our own version.

---

## 1. What Infinitary is

Infinitary is a free, open-source desktop app for macOS, Linux, and Windows (plus native iPhone/iPad and Android readers). It describes itself as **"your own AI studio"**: a *first mate* agent and a *crew* of AI agents that work on the person's own computer, using their own AI subscriptions.

The person it serves is **the captain**: one person with more to do than attention to give, who may or may not be technical. The feeling it aims for is **calm** — confidence the work is in hand while the captain stays in control of their vision and important decisions.

The product's shape:

- **One first mate, one captain.** The captain talks to a single persistent agent, by typing or by holding a key and speaking. Crewmates are never a focal point and can reach the captain only through a card.
- **Cards, not chat.** Work comes back as cards: a decision to make, or a result to see. A card exists only when work cannot move without the captain's decision, or the captain cannot move without a fact. Progress, retries, and waits belong in Activity, never in a card. There is no conversation-as-default; a conversation view exists for looking back.
- **The captain decides, the fleet does the work.** Whatever reaches the captain leaves them only what the fleet cannot do: choose what they want, give a consent, sign in, or reach a device. Every option offered is one they would seriously consider; a choice arrives unpicked (the app may recommend, never pick, unless the captain turned that on).
- **Made with care, shown and recorded.** Each task belongs to one crewmate in its own working copy. A result arrives with its evidence (what changed, before/after pictures, checks that ran). Every task keeps a durable record the captain can read.
- **Yours.** The first mate lives on a computer the captain chooses. There is no account of ours. Model use runs on the captain's own subscription and goes straight to the provider; the app never sits between, meters, or resells it.
- **One first mate's computer; every other surface is a view of it.** Other computers and phones join the home directly; none becomes a second first mate for the same work.
- **Scope exclusions.** Infinitary is explicitly *not* a chat app, code editor, terminal/session manager, dashboard for watching agents, or model provider.

The captain's own words in `STRATEGY.md` govern alignment: a change aligns when it gives more finished, proven work for the same attention, removes a concept/click/word the captain must handle, makes a decision clearer, keeps their words and work theirs, or reaches every surface at once. It is resisted when it adds a concept the captain must learn, makes a stream the default, reports progress as news, decides or spends without a grant, shows a result without evidence, or builds a second way to do what a primitive already does.

---

## 2. The core loop

```
Captain types or speaks
        │
        ▼
  inf:converse  ──►  First mate (one persistent model session)
                        │  decides per turn: answer / ask / steer / spawn
                        │  via typed tools only (no bash, no file reads)
                        ├── emit_card        (the only card channel)
                        ├── create_task / spawn_crewmate / settle_task / …
                        └── crew_status / tasks / open_work / app_change / …
                        ▼
                    Task record  (SQLite, single writer)
                        │
                        ▼
                 Crew supervisor / crew turns
                        │  spawns one crewmate per task, in its own git worktree
                        │  runs an AI session with full coding tools
                        ▼
                   Crewmate session (Pi / Claude / Antigravity)
                        │  reports, cards, check facts
                        ▼
             Durable inbox wakes + cards + feed
                        │
                        ▼
                  Captain sees a card or result
```

**First mate.** One persistent, compacted model session (`userData/firstmate/`). Its built-in tools are off (`builtins: "none"`); every capability is an app-owned typed tool from one spec (`FIRSTMATE_TOOLS`, `src/core/session/tools.ts`). It has **no bash, no file reads** — reading is a crewmate's job. Its model is one fixed, user-visible setting with a subscription-derived default, never dynamic routing. Turns are **steer-only**: a message while it is busy redirects the turn, never aborts it.

**Tasks.** Every captain ask lands in a task. A task is a *record*, not a handle: a key (`PROJ-12`), project, parent, kind, and a status (`open | active | done | dropped`), with typed sub-records for execution, sessions, policies, change evidence, and specifications. Settling closes a task; success never deletes it. Only the Settings purge deletes the record.

**Crewmates.** A crewmate is a task row plus a runtime handle (there is no `crewmates` table). Each one is a multi-turn model session in its own git worktree (`userData/worktrees/<task-id>`) with the backend's full coding toolset including bash. Isolation is deliberately **social** — the prompt says "nothing outside the worktree is your concern" — plus the worktree; it is not a filesystem jail. A completed turn leaves the task idle and steerable.

**Wakes and the inbox.** Results arrive only as typed wakes through a durable inbox (SQLite): a wake is delivered when the first mate is idle, survives app quits, and is acknowledged only on a clean turn end. The host is the authoritative registry (`crew supervisor` + SQLite), so the agent's transcript stays lossy and compactable without losing the fleet.

**Derived state, not prose.** Whether a report is the captain's turn or an internal step, whether a task is blocked/ready/held, whose turn it is — all are computed from typed state, never by parsing natural language. Ambiguous judgments are taught in agent instructions and declared by the agent as typed facts.

---

## 3. Core concepts and vocabulary

| Concept | What it is |
|---|---|
| **Captain** | The one person. Decides, consents, signs in, reaches devices. |
| **First mate** | The single orchestrator agent. One persistent session; plans, files tasks, spawns crewmates, emits cards. |
| **Crewmate** | An AI agent doing one task in its own worktree; full coding tools; can ask only via a card. |
| **Card** | A captain-action-only surface: header + freeform body + actions. Threaded with its author; carries evidence. |
| **Task** | A durable record with key, project, parent, kind, status, typed sub-records, timeline, links. |
| **Task graph** | Parent/child containment plus typed links (`blocks`, `related`, `discovered-from`, `replaced-by`); a ready query drives dispatch. |
| **Wake / inbox** | Durable typed messages and results queued for the first mate or a crewmate; survives restarts. |
| **Project / repository** | A registry row holding one or more repos, with delivery, autonomy, rigor, scope, tags, `Runs on`. Personal workspace is a locked project kind. |
| **Runbook** | Data folder of guidance (Markdown/JSON, sections, skills, card sections) the agents read; bundled, installed, or personal. |
| **Sequence** | Guidance for multi-step asks (plan → build), expressed as a parent task with child tasks — no workflow engine. |
| **Program** | A task whose steps a crewmate-written JavaScript script decides; the only scripted runner; parts become child tasks. |
| **Knowledge** | Captain-kept context and saved references; standing directions are consent only when "heard" from the captain. |
| **Integration** | One service through which every surface reaches outside services (Gmail, Calendar, GitHub events…), with per-action rules and approval cards. |
| **Secret** | Custodied value an agent can use but never see, under exact-operation authority. |
| **Panel** | A UI plugin (manifest + web content in a sandboxed frame on a rail); the app's own Tasks/Activity are ordinary panels. |
| **Home / view / work computer** | The single record-holder; other windows/apps that read and control it; headless machines that run placed tasks. |

**Card taxonomy.** There is no `kind` on the wire: `cardSchema` is one strict shape; a card with actions reads as a decision, one without as a note, one the app authored as attention. What an action does is its typed `effect` (`merge`, `settle discard`, `request_write`, `open settings`, host ops); the host dispatches on the effect, never on an action id.

**Plain language.** Every string the app shows is written for someone who has never opened a terminal ("your project", "a pull request", "the checks passed", "your plan's allowance", "your sign-in", "a stronger model"); technical names appear only where the person chose them, where it is the thing itself, or one click deeper. There is a vocabulary table (`src/shared/vocabulary.ts`), and the word "harness" is e2e-forbidden from the surface.

---

## 4. The surfaces

### 4.1 Desktop window
Electron 43, React 19, zustand, plain CSS from design tokens.

- **Layout:** top bar (project-focus pill, ambient button, Settings), then `[left rail] [stage] [right rail]`; the stage carries the first-mate character and the crew's orbital formation around it, drawn as figures whose light and motion report real state; the composer sits centred under the stage.
- **Main window is mostly empty** when nothing needs the captain: no cheering, no token counts, no cost figures, no finish estimates.
- **Rails** hold panels (Tasks board, Activity, Knowledge, Automation, and any personal panels); rails fold into edge tabs when the card or composer needs room. **Project focus** is one shared axis filtering stack, panels, activity, crew light, and the first mate's prompt filter.
- **Keyboard:** every feature works from the keyboard; `KEYBOARD_COMMANDS` is the catalog behind command search, with main-process interception before the page.
- **Voice:** local Whisper (`whisper-large-v3-turbo`) on WebGPU; hold-to-talk / tap-to-toggle on right ⌥ by default; audio never persisted; no input-monitoring permission. A separate live "call" mode uses a hosted live voice model on the user's own Grok/Gemini account, off until picked and approved.
- **Card overlay:** a frameless always-on-top panel window on a system-wide shortcut (Mac/Windows) showing the card stack over full-screen apps.
- **Themes:** six colors expanded to all tokens in OKLab/OKLCH with readability floors; dark + light at parity; frames receive the theme at birth and via message.
- **First launch:** derived, never flagged — a gate closes the moment an account that can answer the first mate signs in. Before anything opens, the app asks *where the first mate should live*: this computer, another computer (set up from here over SSH), or one already running (join by link/address).

### 4.2 Cards and the frame realm
- **Card** = app-owned React chrome (chip, title, close, pager, footer actions) + a **freeform body** rendered **verbatim** in `<iframe sandbox="allow-scripts">` (never `allow-same-origin`), no network beyond `data:` images.
- **No sanitizer.** Containment is the sandbox, a strict CSP, a hash-pinned bridge script, and a separate `app-frame://` scheme served in-process by the main process. An effect-bearing action is never declared to a body's frame, so a card script cannot settle a task.
- **Bridge v2** (`postMessage`): ready, theme, questions, actions, reads, expand/find/keyboard. A card body can be stateful/interactive; a playable preview is how prototypes and design decisions are shown.
- **Cards are threads** with their author; the captain can reply in place (a reply decides nothing by itself); card answers and evidence are recorded.
- **Streaming:** immutable `srcdoc` per revision; file bytes stream separately, never inside the card.

### 4.3 Task card, board, activity
- **Task board** is the Tasks panel's own card (lanes, tiles, keys), written to via `inf:task:run` and board moves.
- **Task card tabs:** Info, Timeline, Cards, Files, Activity, Crewmate (transcript + prompt), Browser.
- **Activity feed:** FYI lines (spawns, reports, close-outs, host notes) — the feed is a view over `task_events`.

### 4.4 Panels and the UI plugin system
- A panel is a folder with a strict data `manifest.json` and web content; built with a design library (`@infinitary/ui`), lint, and a build loop; compiled as content-addressed ES modules served from `app-frame://`.
- Contributions: `card-kind`, `settings-section`, `side-panel`, `agent-pack`.
- The app's own panels (`src/panels/now`, `activity`, `knowledge`, `automation`) are built the same way.
- A person can ask the first mate to make a personal panel; panels can be switched on/off.

### 4.5 Phones
- **iOS/iPadOS** (SwiftUI + `InfinitaryKit`, generated JS runtimes that reuse the desktop's card/settings rendering in sandboxed WebViews) and **Android** (Kotlin/Compose, Gradle modules, a Kotlin-ported kit, FCM).
- Both are **views only** of a paired home computer: they read cards, Activity, the task board, and apply numbered pushes.
- Phones add no feature the desktop lacks; a small set of captain-approved exceptions exist (home-screen widget, shortcuts, a sample browsing mode, swipe-to-decide).
- Card push: the home seals a card under the phone's key (AES-256-GCM) and posts it to a relay; the relay and APNs/FCM see tokens, grants, ciphertext, and timing — never card text or sealing keys.

---

## 5. Models, accounts, quota, routing

- **Agent runtime = Pi** (`@earendil-works/pi-coding-agent` / `pi-ai`), in-process in the main process. One backend-neutral `ModelSession` contract (`SessionFactory`, `SessionSpec`) with implementations for **Pi**, **Claude** (the person's installed Claude Code client), and **Antigravity** (the person's installed `agy`, crewmates only). Roles are presets, not modes: first mate seat, crewmate, one-shot question.
- **Supported providers:** Codex, xAI/Grok, Kimi Code, GitHub Copilot, OpenCode Go, OpenRouter (browser sign-in or API key), Amazon Bedrock (all via Pi); Claude via Claude Code; Google Antigravity via `agy`. Cursor is retired. The standing rule: supported subscriptions are only those that run through Pi, with Claude and Antigravity as the two exceptions.
- **No ambient credentials:** environment variables like `XAI_API_KEY` never sign in or lend models; keys must be in the account's own store.
- **Accounts:** `AccountVault` owns a matrix `userData/accounts/<provider>/<accountId>/` (0700 per account, credentials 0600 inside; Pi's own auth stores per account). Infinitary never reads, parses, copies, or proxies tokens; credential health is a provider-agnostic service with five rules (sign in once; self-heal invisibly; unknown is never absent; `needs_reauth` only from proof; terminal state is first-class and one-step recoverable).
- **Quota:** usage is sensed per account from vendor usage endpoints (5-min, focus, demand), overlaid by session-pushed readings, plus local burn/usage ledger (`usage_events`). Bands/pace/reserve math lives in one place (`src/shared/quotaSignals.ts`). Unknown is never zero; stale derives nothing. **No proxy anywhere** — direct injection only.
- **Routing:** a pure function (`route()`) over computed tier, catalog, available accounts, slots, pins, and quota. The tier is **computed from the work's shape**, not judged: `spawn_crewmate` carries typed facts (`basis`, `premium_ask`, `override_model_id`); a bounded, tool-less **kind classifier** call (fail-soft to `unclear` → routes high) fills the kind; a captain-owned table maps shape to a slot. Every decision is recorded in one ledger with reasons.
- **Premium** is reachable only by an explicit premium ask, an escalation rung the captain starts, or a pin. Escalation is the one automatic path up, and only opens from the captain's own rejected words.
- **Cut-offs are typed facts:** a spent allowance, refusal, lost sign-in, or missing client pauses the seat; cards offer ways back (sibling rebind → cross-provider move card → wait card); nothing retries into a wall; the captain is asked once and the yes is kept.
- **Decision models** (native Jev/System One, Gemini, or a provider model) answer one bounded typed question from a closed set, are switched per use, fail soft to an abstention, and are **not** in the routing pool. **Sequences** are runbook guidance, not a runner; **programs** are the only scripted loops.
- **Provider-backed capabilities:** web search (Exa Free, or the person's Brave/Exa key, or a Codex crewmate's own search) and image generation (OpenAI via Codex plan, xAI via Grok) are switchable sources with enumerated egress.
- **Capability realisations:** Claude runs through each account's own Claude Code config folder (`~/.claude-infinitary-<account>`), spawned via the SDK; Codex CLI is used only for saved resets; Antigravity over ACP.

---

## 6. Projects, delivery, automation, integrations, guidance, secrets

### Projects and the work substrate
- **Work substrate is git, worktree per task** (decision D-8): user-registered repos plus an app-managed default local-only repo for repo-less tasks. A task's worktree lives at `userData/worktrees/<task-id>` on its own branch, cut from the branch work goes into (fetched at dispatch). Closed trees are reset and **pooled** for the next task on the same repo.
- **Projects** hold one or more repositories (multi-repo since rev-11; repositories can move between projects). Settings: delivery, autonomy, standing rigor, scope, tags, `Runs on`. Setup/change/remove happen conversationally or through Settings, shared with the first mate's `app_change`.
- **Personal workspace** is a locked project kind that builds in place, takes no policy, and has no project files.
- **Project files:** a repo may declare `.infinitary/settings.json` and `.infinitary/rules/` on its default branch (read from git objects, never the working tree). They can set scope, rigor, checks, branch, commands, and draft rules; they can never grant authority.

### Delivery and rigor
- **Forge seam** abstracts where a project lives: GitHub, GitLab, Bitbucket, plain git, local. Normalized operations: open change, checks, holds, put-in (merge), close, etc.
- A crewmate's report ends with five headings: **Intent, What changed, Verified, Risk, Not done**. A result arrives with its evidence (story revisions: why, what changed, before/after pictures, checked rows, squash text).
- **Delivery postures:** local merge, direct pull request, or queued/batched pull requests (one batch PR per project with a synthetic queue check).
- **Checks are typed facts** (PR-scoped runs only, supersession, flakes/repairs); the host records declarations and never caps repair rounds itself.
- **Holds:** a single registry of soft holds (consent/record/made-up number — passable by a recorded captain override or a heard standing direction) and fixed holds (host rules, sign-in, sent-once, physical limits — never passable). **Evidence is not consent.**
- **Rigor levels** `quick | standard | reviewed` derive live from ask → project file → repo setting, default `standard`; "what each asks" lives in runbook text, not code.
- **Standing yes:** autonomy (merge without asking), choosing for a project, an action always allowed — always a named, kept grant, never a default, never "trust in general". "Decide automatically" only answers cards with no effects/consent/care and records the actor as host.

### Automation
- A single `Scheduler` over project-scoped rules: schedules (every N min ≥15, daily/weekly, once), events (integration events, task-closed), prompts, draft/enabled/paused/completed states, rule notes. One writer; the home builds it once.
- Project-file rules arrive as drafts; new text applies only after every intervening commit landed through a captain merge (or explicit Apply). Rules never enable themselves.

### Integrations
- `IntegrationsService` is the **one door** for the first mate, crewmates, Automation, and panels: same connections, actions, rules, and approval cards for every surface. A new kind is a binding the service serves; no surface brings its own sign-in, key, or approval.
- Every action starts **Asks you** (except Google's own self-ask); lasting yeses are scoped (Always allowed per exact digest, allow for place/task, one-time). One card per task/connection joins asks.
- Google (Gmail, Calendar) is the first connected-service binding; MCP servers can be added; forge writes go through a gateway.

### Guidance (runbooks, knowledge, personal resources)
- **Runbooks** are data folders (`resources/runbooks/<id>/runbook.json` plus Markdown/JSON sections, skills, card sections). Bundled + installed + personal copies merge; a personal copy overrides the built-in when on; `replaces` disables a built-in. The first mate sees a guide index and reads whole guides on demand; crew sections are selected by typed facts (`care`, `delivery`, `kind`, `sideEffect`, `reader`). This is why "the app has no modes": different kinds of work start with different built-in runbooks switched on.
- **Personal resources:** the home's first `~/AGENTS.md` / `CLAUDE.md` / `AGENTS.md` and skills travel as a read-only set per computer, ranked below project instructions and crew rules.
- **Knowledge** keeps its own DB: concepts, findings, sources, and **standing directions** (scope `everywhere | captain | project`; consent only when heard from the captain, citation checked; may expire at a task's close/merge).
- **Lessons** are a runbook skill over a subject folder in the personal workspace.

### Secrets
- Custodied natively (vault + protected rules + journal); app-owned sign-ins are hidden entries usable through declared brokers without a card. An agent lists metadata only, never reads a value; every use is an exact-operation rule (program, args, cwd, env bound by real path/digest), with `Only this time`, `Always allowed`, `Allow for this task`, receipts, and pre-checks. No plaintext/env fallback.

---

## 7. Multi-machine: home, views, work computers

- **One home** holds the only record, the first mate, every decision and merge, and its own sign-ins. With nothing added it works alone.
- **A view** is the app on another Mac showing the home: same cards, feed, conversation; keeps no record; asks the home and only what a view may ask.
- **A work computer** (another Mac/Linux/Windows PC, or another macOS user on this Mac) has no app window; it has its own sign-ins and working copies and runs projects/tasks assigned to it, opening sessions through the session factory; the home keeps records, cards, reports, and merges.
- **The connection** is one paired private connection over WebSocket on TLS 1.3, loopback + one chosen private address, never a wildcard; each side proves itself with its own key. Pairing is a one-use, ten-minute link carrying a pinned home key. No relay or hosted service sits between them (card push to a closed phone is the one exception). Pushes are numbered, so a dropped device catches up or reloads.
- **Placed sessions:** a task names a computer that runs work; the crewmate opens through that computer's factories, in that computer's worktree, on its own sign-in; usage is booked there; routing still chooses among that computer's own subscriptions and takes no machine. A task's `Runs on` derives from task → parent → project.
- **Seven allowed reasons** for any difference between the home and another computer (and for any setup a feature omits): **Owns, One record, Link, Older, Nobody there, Platform, Captain**. A rule is written once for every computer; the home reads typed shapes per area and sends orders through one computer port where `null` means the home.
- **Standby copies** (opt-in): the home streams numbered snapshots to named computers; a copy is never opened as a first mate; takeover is captain-initiated and devices follow the higher authenticated home number.
- **Tailscale** is optional transport fallback (small Go `tsnet` helper, off by default); it forwards into the same pinned TLS/admission path.
- **The published contract** (`docs/contract.json`, generated from `src/shared/publishedContract.ts`) is the versioned wire schema (currently `PROTOCOL_VERSION 16.0.0`), with a major/minor change rule and a views floor.

---

## 8. Security, privacy, and egress

- **Local-only.** No SaaS, no hosted backend, no account of ours. Every outbound address is enumerated in `docs/architecture.md §1`: provider APIs, the pi.dev model catalog, forge hosts, web search sources, decision model endpoints, live voice, Tailscale (only while on), the sealed push relay, optional diagnostics, an administrator's policy address, usage-report destinations, and Update feeds. Nothing reaches the network on a default install beyond the provider chosen.
- **Window lockdown:** `contextIsolation`, `no nodeIntegration`, `sandbox`, strict CSP, navigation denied, permissions denied except microphone and sanitized clipboard write; Electron fuses hardened (`runAsNode` off, asar integrity on, cookie encryption on).
- **Core/host split:** `src/core/**` is plain Node and mechanically fenced from `electron` and from escaping into `src/main/` (Biome rule); `src/main` is the shell. Seams: `core.dispatch(channel, rawArgs)` (zod-validated in the core, not the transport), `core.events` sink registry, and `HostCapabilities` (effects only: browser, notifications, login item, voice status, keychain read).
- **Task browser:** each task may have one browser of its own on the computer it runs, driven by the crewmate, watched/controlled by the captain; hidden window, in-memory site data, own connection guard that resolves names and refuses private addresses at the connection unless listed; a crewmate never runs script of its own in it; the captain makes every final submission.
- **Secrets** never cross the preload boundary, never land in logs or session JSONL.
- **Telemetry:** allow-listed anonymous events only (launch, first-mate turn end/failure, first-run funnel) with an anonymous install ID, disclosed at first launch, opt-out; a source/dev build sends nothing.
- **Administrator policy:** read from the computer's own managed sources (Mac profile, Windows policy keys, system app-data file), strictest-wins, never from the person's home; a signed remote policy address is one more source.
- **Updates:** the home computer updates first on a click; then the home makes every other computer and app catch up. No machine decides its own update.

---

## 9. Standing product principles (the "laws")

From `docs/principles.md`, the durable rules that shape every feature:

1. **Hide the machinery.** The person touches the first mate and a few settings. Providers, accounts, quota, and "harness" are machinery; the surfaces stay calm and never say "harness".
2. **Reuse the primitives you already have.** A feature is arranged from existing primitives (tasks, cards, record, runbooks, panels, schedules, integrations), not a new runner, stamp, or special case. The host never learns the feature's name.
3. **Put ambiguous judgments in agent instructions.** Deterministic logic only for closed typed facts; never a parser that guesses what a person meant.
4. **Build the agent's reach, never its verdicts.** The host hard-codes only typed facts, consent, and physical limits. Judgments, stop rules, and compensation for model gaps go to the agent (and a refusal carries what passes).
5. **The captain decides and the fleet does the work.**
6. **Every feature works from the keyboard** (catalog + command search + key hints + e2e by keys).
7. **A test runs on the Mac only when it needs a Mac.**
8. **Integrations reach every surface the same way** (one service, no per-surface sign-in/key/approval).
9. **A rule about what every computer keeps is written once, for every computer** (the seven reasons).
10. **A new feature works in every setup** (home location, work location, answer surface, each computer's capabilities) or names the setup and one of the seven reasons.
11. **A refusal carries what passes.**
12. **The phone apps add no feature the desktop app lacks** without a deliberate captain-approved exception.
13. **The two phone apps stay equal** (from the Phase-3 gate).
14. **The home computer updates first.**

---

## 10. How the repo is engineered

### Scale and shape
- `src/core` ≈ 520k LOC (1,740 prod files) — the application, plain Node, no Electron. `src/renderer` ≈ 155k LOC (638 files). `src/shared` ≈ 103k LOC (440 files) — wire shapes, channels, contracts. `src/main` ≈ 40k LOC (197 files) — the shell/host. `src/panels` ≈ 11k, `src/preload` ≈ 1.6k. `tests/` ≈ 2,430 files; ~3,500 test files repo-wide (~24k cases), 548 e2e specs, 278 browser tests, plus `ios/`, `android/`, `tailscale-helper/` (Go), `resources/` (runbooks, personal workspace, task commands), `scripts/` (315 files), `docs/` (122 pages).
- **One file-size ceiling:** no tracked code file over 2,000 lines without a grandfathered, shrinking entry in a ledger.

### Toolchain
Electron 43, Vite (`electron-vite` 5), TypeScript strict (project references: node/web/frames), pnpm, better-sqlite3 (WAL), React 19, zustand; Biome + an ESLint adherence config from the design skill; Vitest 4 (cohorts by dependency: pure, unit, unit-isolated, integration, browser, probe) and Playwright 1.62 (journey + board/installed/windows/wsl configs); Gradle for Android, Xcode/SwiftPM for iOS; electron-builder for packaging.

### Guard scripts (selection)
- `file-sizes` — the 2,000-line ceiling.
- `second-copies` — blocks new platform-branching duplicates; existing copies may only shrink.
- `holds` / `limits` — every hold and every numeric verdict limit is registered once and classified; made-up limits sit on a shrinking baseline.
- `agent-memory` — enforces the `AGENTS.md` word ceiling, validates every path/heading pointer, and checks `docs/README.md` lists every page.
- `old-names` — forbids unclassified post-rename residue.
- `raw-words` / `phone-raw-words` — no new hardcoded user-visible strings.
- `logical-css` / `locale-formats` — RTL-safe CSS and locale-aware formatting.
- `main-thread-waits` — bans synchronous exec/spawn in main/core/shared except listed reasons.
- `reflow-docs` — one sentence per line in docs.
- `e2e-frames` / Grit plugins — e2e fixture ownership, typed scripted tool calls, no structural selectors, unit-cohort fences.
- `check:changed` — the fast local pre-push gate (changed-file lint, all `--check` generators, typecheck, in parallel).

### Code generation (all `--check`ed in CI)
Contract JSON (`generate-contract`), phone wire types/themes/fixtures/card runtimes/settings/conversations (`generate-phone-*`), i18n message functions (`generate-messages`), card sections, runbook parts, validation shapes, project-file schemas, docs-site keyboard/languages, and the packaged self-source archive. Generated files are never hand-edited.

### Testing and proof
- Tests are classified by dependency, not directory: fast tests may not spawn processes or drive git; integration tests carry real git/pnpm/stubs and time budgets; probes map to runner state.
- E2E journeys drive the real app hermetically; a real-Session contract suite runs against real Pi, a scripted Claude client, and a real Claude client boxed against a stub.
- A **replay harness** and offline evals score prompt/orchestrator changes and model behavior; a baseline gate grades recorded journey sessions (prompt quality, copy clarity, routing distribution).
- A single fast PR job runs typecheck, lint, the build, and one critical-path journey; heavier sweeps run on request or on main.
- **Docs as agent memory:** `docs/` holds present-tense decisions and sharp edges, indexed by `docs/README.md`; `docs-site/` is the public help.

### Release and state
- Conventional commits, bare `v<version>` tags, alpha → stable promotion from one signed, notarized pipeline; macOS universal, Linux deb/rpm/AppImage, Windows installer; Homebrew casks; download origin + feeds; update ordering rule (home first).
- **Saved state** lives under `<appData>/infinitary` (`userdata`): `firstmate.db` (forward-only migrations, ~100+), `settings.json`, `auth/`, `accounts/`, `models/`, `web-sign-ins/`, `devices/`, `forges/`, `fleet/`, `worktrees/`, `crewmates/<taskId>/`, `firstmate/{sessions,claude}/`, `knowledge/knowledge.db`. An unpackaged run opens the person's real saved data; `INFINITARY_USER_DATA_DIR` isolates it. Compatibility is inspected before startup writes; unsupported newer data is refused without modifying it.

---

## 11. Load-bearing vs. polish

**Essential to how the product works (a reimplementation would have to keep these):**
- One persistent orchestrator agent with a small typed tool set (no shell, no reads) + cards as the only captain channel.
- Durable task record with a single writer, commit-then-emit, derived state, parent/child + `blocks` graph, and typed wake inbox.
- Crewmates as separate sessions in git worktrees, with a real coding toolset and social isolation.
- The card contract: strict wire shape, host chrome + sandboxed freeform body, threads, evidence, action effects dispatched by type.
- BYO subscriptions, per-account credential stores the app never reads or proxies, vendor usage sensing + local burn, pure shape-based routing, premium by consent only, typed cut-offs with cards.
- Projects holding repos, live-derived autonomy/rigor/delivery, the forge seam, typed check facts, soft/fixed holds, kept captain approvals, five-heading reports.
- Runbooks/guidance as editable data with precedence; standing directions heard from the captain; knowledge as evidence.
- One `IntegrationsService` for every surface; secrets custodied with exact-operation authority; automation as one project-scoped scheduler with approval-of-text.
- One home owning the record; pinned TLS connection; view and headless-work roles; numbered pushes; the published contract; the seven reasons.
- Local-only egress discipline; core/host mechanical fence; the anchor principles of §9.

**Infinitary-specific depth (valuable but separable):**
- Bitbucket/GitLab minutiae, batched queue semantics and check supersession, release-note ledger, lessons/heartbeat/computer-cleanup runbooks, weekly audit.
- The 315-script engineering apparatus, 48 workflows, custom test-runner internals, phone parity engine.
- Bespoke visual/animation layer: crew orbit canvas, ambient music synthesizer, card-overlay window, per-OS shortcuts and window materials.
- Optional multi-machine extras: standby copies/takeover, built-in Tailscale, SSH/address joining, phone widgets/shortcuts, the push relay.

---

## 12. Where it lives (map)

| Area | Path |
|---|---|
| Core (app, plain Node) | `src/core/` — orchestrator, tasks, session, pi, claude, antigravity, routing, quota, decisions, workspace, forge, runbooks, knowledge, integrations, secrets, devices, connection, helper, placed, browser, standby, tailscale, storage |
| Electron host | `src/main/` — window, security, frames, voice, keyboard, keyboard overlay, IPC adapter, host capabilities |
| Bridge | `src/preload/` — one frozen `window.infinitary` API |
| Window | `src/renderer/` — app shell, cards, character/crew, rails, panels, overlay, design system |
| Shared | `src/shared/` — IPC channels/contract, cards, plugins, design tokens, i18n, keyboard catalog, vocabulary, routing policy |
| App panels | `src/panels/` — now (tasks), activity, knowledge, automation |
| Phone apps | `ios/`, `android/` |
| Bundled files | `resources/runbooks/`, `resources/personal-workspace/`, `resources/axi-bin/` |
| Tailscale helper | `tailscale-helper/` (Go, `tsnet`) |
| Docs | `docs/` (internal ground truth), `docs-site/` (public help), `STRATEGY.md`, `.architecture.json` |
| Tests | `tests/` (e2e, browser, lint), colocated `*.test.ts` |
| Tooling | `scripts/` (checks, generators, release), `.github/workflows/` |
