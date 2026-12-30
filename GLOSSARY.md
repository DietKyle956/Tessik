# Tessik

Tessik is a local-first personal AI studio: one persistent orchestrator intelligence dispatches autonomous agents to do work on the Citizen's own computer and model accounts. Its vocabulary draws lightly on Iain M. Banks' Culture novels for the agent hierarchy, while the everyday work surface stays plain.

## Language

### Agents and people

**Citizen**:
The one person Tessik serves, who makes decisions, gives consent, and owns the work.
_Avoid_: Captain, user, owner

**Mind**:
The single persistent orchestrator intelligence the Citizen talks to; it plans, dispatches Drones, and is the only agent that speaks directly with the Citizen.
_Avoid_: First mate, orchestrator agent, assistant

**Drone**:
An autonomous agent dispatched by the Mind to carry out one Task in its own working copy.
_Avoid_: Crewmate, worker agent, subagent

### Model roles

**Model role**:
A named slot that resolves to one provider, model, and thinking level for the Mind, Drones, Special Circumstances, or Sub-Mind.
_Avoid_: Tier, routing policy

**Special Circumstances**:
The role of a Drone explicitly dispatched to review another Drone's work; it runs on a model from a provider different from the reviewed work.
_Avoid_: Reviewer, auditor, reviewer model

**Sub-Mind**:
A bounded one-shot model role that answers one closed-set typed question for the Hub without holding a Session or tools.
_Avoid_: Decision model, classifier, judge

**Thinking level**:
The reasoning-effort setting a chat model role assigns to its provider; the Sub-Mind has none.
_Avoid_: Reasoning effort, thinking budget

**Cut-off**:
A typed provider failure that pauses the affected Session until it is retried, switched, or resolved by the Citizen's action.
_Avoid_: Error, crash, quota limit

**Usage record**:
One idempotent ledger row in the Hub record for an OMP assistant message or a Sub-Mind call, carrying role attribution, model, token counts, and nullable cost.
_Avoid_: Telemetry, billing row, usage log

### Places and surfaces

**Hub**:
The computer that holds the one record, the Mind, and every decision; with nothing added it works alone.
_Avoid_: Server, backend, host

**Desktop**:
The primary View: the Tauri application on macOS, Linux, and Windows that shows the Hub's Cards, Tasks, Activity, Conversation, and Settings, and supervises a local Hub when one is not already running.
_Avoid_: Web UI, browser, desktop client

**Neural Lace**:
The Citizen's companion iPhone app; a view of the Hub that carries cards, activity, and decisions.
_Avoid_: Phone app, mobile client, companion app

**Relay**:
A self-hosted service that splices sealed connections, holds only sealed envelopes between a Neural Lace and a Hub, and queues authenticated webhook deliveries.
_Avoid_: Proxy, push server

**Push gateway**:
The project-operated APNs sender that delivers sealed notification envelopes to Neural Lace and sees only device tokens, grants, ciphertext, sizes, and timing.
_Avoid_: Push relay, push server

**View**:
Any other surface that reads and controls the Hub without keeping a record of its own.
_Avoid_: Client, mirror, replica

**Conversation**:
The secondary Desktop View showing the Mind's message history and quiet status markers without tool calls or raw machinery.
_Avoid_: Chat, transcript, log

### Work and record

**Record**:
The Hub's authoritative durable state of Projects, Tasks, Drones, Cards, Sessions, Events, Artifacts, Settings, and Devices.
_Avoid_: Database, store

**Project**:
A named scope holding zero or more repositories, delivery settings, and Tasks; a Project with no Repository gets one lazy default local Repository, and the personal workspace is the locked `personal` Project kind.
_Avoid_: Workspace, folder

**Project key**:
The immutable uppercase identifier, two to ten characters starting with a letter, that a Project uses as the prefix for standalone Task keys.
_Avoid_: Short code, slug

**Repository**:
A git repository belonging to one Project, either local-only or backed by a GitHub remote.
_Avoid_: Repo, checkout

**Task**:
A durable record of one piece of work in a Project, carrying a key, status, links, and timeline; when linked to Curved it mirrors one Curved issue's identity.
_Avoid_: Job, ticket, issue

**Task link**:
A typed relation between two Tasks; only a `blocks` link gates readiness, while the others record context and replacement.
_Avoid_: Dependency, edge, relation

**Ready**:
The derived condition that a Task can be dispatched: open, unblocked, unheld, without an active Drone, and with no refusing Curved link.
_Avoid_: Available, queued

**Blocked**:
An open Task that is not Ready, carrying typed reasons for what stops it.
_Avoid_: Stuck, waiting

**Worktree**:
The isolated git working copy where one Drone attempts one Task for one Project repository.
_Avoid_: Workspace, checkout, clone

**Card**:
A durable item addressed to the Citizen: a decision when it carries actions, or a note when it does not; threads, revisions, and read or answered state attach to it.
_Avoid_: Message, notification, prompt

**Card effect**:
A typed host operation attached to a host-authored Card action and run when the Citizen resolves that action.
_Avoid_: Action handler, side effect

**Card revision**:
One immutable version of a Card's content; updating an open Card creates a new revision, and an answered or withdrawn Card keeps the revision it closed with.
_Avoid_: Card edit, version

**Card thread**:
The ordered replies attached to a Card; a reply carries words between the Citizen and the Card's author and never decides the Card.
_Avoid_: Card chat, comments

**Evidence**:
The account a result Card carries of what changed, what was verified, the risk, what was not done, before and after pictures, and checks.
_Avoid_: Report, summary

**Activity**:
The plain-language view over Events showing what happened in the Record, separate from a Card's own thread.
_Avoid_: Feed, log

**Session**:
One agent's ongoing OMP conversation on the Hub, belonging to the Mind or one Drone; its raw transcript lives outside the Record.
_Avoid_: Chat, thread, conversation

**Wake**:
A durable typed message queued in the Hub's inbox for the Mind or a Drone, such as a Drone result or a Card answer, delivered when the recipient is idle and acknowledged only on a clean turn end.
_Avoid_: Notification, trigger, inbox item

**Event**:
An immutable typed fact recording something that happened in the Record; Task timelines and Activity are views over Events.
_Avoid_: Log line, message, activity item

**Timeline**:
The ordered history of Events for one Task or other entity.
_Avoid_: History, log, feed

**Artifact**:
A durable file produced or attached as evidence, such as an image, report, or check log.
_Avoid_: Attachment, blob, file

**Device**:
A paired Neural Lace phone trusted by the Hub to act as a View; browser Views are not Devices.
_Avoid_: Client, phone, paired client

### Guidance and delivery

**Standing direction**:
A rule the Citizen states explicitly to guide future work; recorded with its source, scoped to every Task or one Project, and revocable.
_Avoid_: Standing instruction, policy

**Contingency**:
A bundled or citizen-provided folder of standing guidance that the Mind reads on demand and Drones draw selected sections from.
_Avoid_: Runbook, playbook

**Contingency section**:
A named piece of a Contingency selected into a Drone's prompt by closed typed work facts.
_Avoid_: Runbook section, prompt fragment

**Skill**:
A named read-only prose guidance document a Contingency or the Citizen supplies, read on demand and never executable.
_Avoid_: Plugin, extension

**Personal instructions**:
The Citizen's own home instruction file and personal Skills, read as guidance below Project and Contingency guidance.
_Avoid_: User instructions, global config

**Integration branch**:
The Project repository branch, default `working`, from which a Drone's branch is cut and into which work integrates.
_Avoid_: Target branch, base branch

**Release branch**:
The branch, default `main`, that receives promotion merges and triggers deployment; a local-only Repository has no release branch by default, and a standard local Repository may name one only as its Project-file snapshot source.
_Avoid_: Production branch, target branch

**Autonomy level**:
A Project-scoped delivery grant - `ask`, `local-merge`, or `open-pr` - that decides which merges and promotions wait for a Citizen Card.
_Avoid_: Trust level, auto mode

**Delivery**:
The post-settlement flow that integrates an accepted Drone branch into its integration branch and, when enabled, promotes it to the release branch.
_Avoid_: Ship, rollout, deploy

**Promotion**:
The integration of a repository's integration branch into its release branch.
_Avoid_: Release, deploy

**Check fact**:
A typed, host-recorded result of one local command or forge check at one commit.
_Avoid_: Test result, check status

**Risky change**:
A change touching configured sensitive paths or the host baseline that requires explicit Citizen consent before every merge.
_Avoid_: Dangerous diff, high-risk change

**Project file**:
A repository file read from the release branch's git objects that may narrow Project policy or supply guidance, never grant authority.
_Avoid_: Config override, policy grant

**Project kind**:
Whether a Project is the single locked `personal` Project or a `standard` Project that owns repositories, delivery settings, and bindings.
_Avoid_: Project type, workspace kind

**Repository kind**:
Whether a Repository is `local` or `github`.
_Avoid_: Repo type, forge type, provider

**Default repository**:
The single Repository a Project names as the dispatch fallback when a Task names none; at most one per Project.
_Avoid_: Primary repository, main repository

**Project-file snapshot**:
The Repository's current validated set of Project policy and instruction content from the release branch; a valid snapshot replaces the previous snapshot atomically and an invalid snapshot blocks dispatch and delivery.
_Avoid_: Config cache, policy copy

**Credential verification**:
The non-secret status - `unverified`, `verified`, or `rejected` - of a stored provider, GitHub, or Curved credential.
_Avoid_: Key check, auth status

**Curved binding**:
The optional Hub-owned link from a standard Project to one Curved project by origin and project key; the credential stays in the OS keychain and synchronization belongs to delivery.
_Avoid_: Curved integration, tracker link

**Local source**:
The local git directory a local-only Repository is bound to, used directly for its worktrees and Project-file snapshots; removal never deletes a user-supplied source directory.
_Avoid_: Checkout, clone copy
