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

### Places and surfaces

**Hub**:
The computer that holds the one record, the Mind, and every decision; with nothing added it works alone.
_Avoid_: Server, backend, host

**Neural Lace**:
The Citizen's companion iPhone app; a view of the Hub that carries cards, activity, and decisions.
_Avoid_: Phone app, mobile client, companion app

**Relay**:
A self-hosted service that splices sealed connections and holds only sealed envelopes between a Neural Lace and a Hub.
_Avoid_: Proxy, push server

**View**:
Any other surface that reads and controls the Hub without keeping a record of its own.
_Avoid_: Client, mirror, replica

### Guidance and delivery

**Standing direction**:
A rule the Citizen states explicitly to guide future work; recorded with its source, scoped to every Task or one Project, and revocable.
_Avoid_: Standing instruction, policy

**Autonomy level**:
A Project- or Task-scoped delivery grant — `ask`, `local-merge`, or `open-pr` — that decides which merges and promotions wait for a Citizen Card.
_Avoid_: Trust level, auto mode
