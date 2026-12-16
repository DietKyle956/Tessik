# Triage Labels

The skills speak in terms of five canonical triage roles. This file maps those
roles to the label strings used in this repo's deployed Curved project (`TES`).

| Label in mattpocock/skills | Label in our tracker | Meaning                                  |
| -------------------------- | -------------------- | ---------------------------------------- |
| `needs-triage`             | `needs-triage`       | Maintainer needs to evaluate this issue  |
| `needs-info`               | `needs-info`         | Waiting on reporter for more information |
| `ready-for-agent`          | `ready-for-agent`    | Fully specified, ready for an AFK agent  |
| `ready-for-human`          | `ready-for-human`    | Requires human implementation            |
| `wontfix`                  | `wontfix`            | Will not be actioned                     |

When a skill mentions a role (e.g. "apply the AFK-ready triage label"), use the
corresponding label string from this table.

## Applying labels in Curved

Curved labels are free strings scoped to a project. There is no label registry,
so there is nothing to create before use.

`curved issue label <KEY> <label...>` **replaces** the issue's entire label set.
Before applying or removing a triage label, read the current set with
`curved issue show <KEY> --json` and pass the full union you want to keep —
including non-triage labels such as `wayfinder:research` and any feature or
component labels. Applying a triage label must not silently drop the others.

`curved issue label` is human-only. An agent that needs a label changed should
leave a comment saying which role applies.

Edit the "Label in our tracker" column to match whatever vocabulary you actually
use.
