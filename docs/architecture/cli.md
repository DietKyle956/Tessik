# CLI

`tessik-cli` is the same-user command-line View and operator entry point
against the Hub. It reads `hub.json`, authenticates with the bootstrap bearer
token over loopback, and speaks only the `tessik-contract` wire protocol. It
keeps no Record and does not store Hub state itself; operator changes are
submitted as typed `CommandRequest` writes to the Hub. The View posture and
loopback authentication rules live in
[ADR 0003](../adr/0003-hub-view-contract.md),
[ADR 0009](../adr/0009-desktop-app-and-shared-design-system.md), and
[ADR 0011](../adr/0011-security-secrets-and-local-only-posture.md). The Hub
process itself is described in [Hub process](hub-process.md) and its routes in
[Hub API](hub-api.md).

## Command surface

The CLI implements these commands:

- `status` - one argument.
- `settings roles get` - three arguments.
- `settings roles set <role> <provider> [<model_id> [<thinking_level>]]` -
  five, six, or seven arguments. `model_id` is optional; `thinking_level` is
  accepted only when `model_id` is present.
- `settings roles clear <role>` - four arguments.
- `provider status` - two arguments.
- `provider key save <provider>` - four arguments. The key value is never an
  argument; `save` reads it from stdin.
- `provider key remove <provider>` - four arguments.
- `provider key verify <provider>` - four arguments.
- `card answer <card_id> <action_id>` - four arguments. Both ids are opaque
  positional values; answers are never accepted on argv.
- `project list` - two arguments.
- `project create <key> <name> [<autonomy>]` - three or four arguments. When
  `autonomy` is omitted the Hub applies its `open_pr` default.
- `project show <project_id>` - three arguments. `<project_id>` must be a
  UUID; a malformed id is rejected with `InvalidUsage` before any Hub request.
- `project update <project_id> <name> [<autonomy>]` - four or five arguments.
  Key and kind are immutable and are never sent.
- `project set-curved-binding <project_id> <curved_base_url>
  <curved_project_key>` - six arguments. The base URL is forwarded raw; the
  Hub normalizes it to an HTTPS origin.
- `project clear-curved-binding <project_id>` - three arguments. Clearing an
  unbound standard Project is an idempotent success owned by the Hub.
- `repo list` - two arguments.
- `repo add <project_id> <name> <local_path> [<options_json>]` - five or six
  arguments. Creates a local Repository for `<project_id>`; `<options_json>`
  is an optional strict JSON object.
- `repo show <repo_id>` - three arguments.
- `repo update <repo_id> <options_json>` - four arguments. Performs a full
  replacement of the Repository's mutable fields.
- `repo remove <repo_id>` - three arguments.
- `project set-default-repo <project_id> [<repo_id>]` - three or four
  arguments. Both ids must be UUIDs; an omitted `<repo_id>` clears the
  Project default.

For the provider key commands, `<provider>` must be exactly `deepseek` or
`zai`. `local_jev` has no provider key account or command in V1, so it and any
unknown provider label are rejected with `InvalidUsage` before stdin is read
or any Hub request is made.

Argument handling is strict: the argument list after the program name must
match one of those shapes exactly, and every argument must be valid UTF-8.
Missing arguments, extra arguments, an unknown command or subcommand, and
flag-style or flag-like invocations are all rejected with `InvalidUsage`
before any Hub request. There is no help command, version flag, general
command parser, or configuration file editing command.

Project commands that accept `<project_id>` and Repository commands that
accept `<repo_id>` (including `project set-default-repo` with its optional
`<repo_id>`) validate each identifier as a UUID before any Hub request and
use its canonical lowercase hyphenated form in request paths and payloads; a
malformed id is an `InvalidUsage` error. Repository commands use strict
positional arguments and accept no flags.

`options_json` for `repo add` and `repo update` is one strict JSON object
with camelCase option keys; a non-object, malformed JSON, unknown key, or
wrong-typed option is rejected with `InvalidUsage` before any Hub request.
For `repo add`, allowed optional keys are `integrationBranch`, `releaseBranch`,
`checks`, `githubRequiredChecks`, and `riskyPaths`; `projectId`, `name`,
`local_path`, and `kind: local` come from the positional arguments. For
`repo update`, the CLI's strict options object requires all six mutable keys:
`name`, `integrationBranch`, `releaseBranch` (string or explicit `null` to
clear), `checks`, `githubRequiredChecks`, and `riskyPaths`; the JSON is
forwarded as a full replacement. At the raw Hub command boundary the
non-Option fields are required and `releaseBranch` may be omitted or `null`,
both of which clear the release branch. Value validation remains Hub-owned
and surfaces as `invalid_command` with safe details.

On success, the CLI writes the command output to stdout and exits with code
`0`; stderr is empty. Writing stdout failure exits with code `1` without a
message. On any error, the CLI writes one line to stderr in the form
`<code>: <message>` and exits with code `1`; stdout stays empty. For a domain
refusal whose error envelope carries safe structured details, the CLI appends
a bracketed `[slot=value ...]` suffix in the fixed order `repoId`, `branch`,
`path`, `field`, printing only the slots present. Error messages are static
and never include tokens, request headers, request bodies, response bodies,
envelope messages, raw `hub.json` contents, or filesystem paths.

| Code | Message | Cause |
| --- | --- | --- |
| `hub_json_missing` | `hub.json was not found` | The home cannot be resolved, `hub.json` is absent, or an unsupported platform has no default home. |
| `hub_json_invalid` | `hub.json is invalid` | `hub.json` is a symlink, non-regular file, over 64 KiB, malformed JSON, has unknown or missing fields, has a malformed `baseUrl` or token, or cannot be read. |
| `hub_unreachable` | `hub could not be reached` | The loopback connection, write, or read fails at the transport level. |
| `auth_failed` | `authentication failed` | The Hub answers `401` or an `unauthorized` error envelope. |
| `hub_forbidden` | `hub forbade the request` | The Hub answers `403` or a `forbidden` error envelope. |
| `protocol_incompatible` | `hub protocol is incompatible` | The Hub answers `426`, returns `protocol_incompatible`, or reports a protocol major version the CLI does not match. |
| `invalid_command` | `command was refused` | The Hub answers `400` with the `invalid_command` error envelope code. Safe structured details on the envelope render as a bracketed suffix (for example `[field=key]`). |
| `conflict` | `command conflicted` | The Hub answers `409` with the `conflict` error envelope code. Safe structured details on the envelope render as a bracketed suffix. |
| `not_found` | `resource was not found` | The Hub answers `404`, with or without a `not_found` error envelope, for example an unknown Project id. |
| `personal_project_locked` | `personal project settings are locked` | The Hub returns the `personal_project_locked` error envelope code for an enumerated mutation of the locked personal Project. The refused setting renders as `[field=<setting>]`. |
| `missing_branch` | `repository branch does not exist` | The Hub returns the `missing_branch` error envelope code for a missing integration or release branch. Safe details render as `[repoId=<id> branch=<branch>]`. |
| `keychain_unavailable` | `OS keychain is unavailable` | The Hub returns the `keychain_unavailable` error envelope code. |
| `keychain_failure` | `OS keychain operation failed` | The Hub returns the `keychain_failure` error envelope code. |
| `hub_error` | `hub returned an error` | The Hub returns any other non-2xx status. |
| `invalid_response` | `hub returned an invalid response` | The HTTP status line, headers, body framing, size bounds, or JSON payload is invalid, or a command response does not correlate with the request. |
| `invalid_provider_key` | `provider key must be a non-empty single line` | A `provider key save` key read from stdin is empty or whitespace-only, or stdin could not be read as one UTF-8 line. |
| `invalid_usage` | `usage: tessik-cli status \| settings roles get \| settings roles set <role> <provider> [<model_id> [<thinking_level>]] \| settings roles clear <role> \| provider status \| provider key save <provider> \| provider key remove <provider> \| provider key verify <provider> \| card answer <card_id> <action_id> \| project list \| project create <key> <name> [<autonomy>] \| project show <project_id> \| project update <project_id> <name> [<autonomy>] \| project set-curved-binding <project_id> <curved_base_url> <curved_project_key> \| project clear-curved-binding <project_id> \| repo list \| repo add <project_id> <name> <local_path> [<options_json>] \| repo show <repo_id> \| repo update <repo_id> <options_json> \| repo remove <repo_id> \| project set-default-repo <project_id> [<repo_id>]` | The argument list does not match one of the supported command shapes, a provider label is not `deepseek` or `zai`, a Project or Repository command carries a malformed UUID, or `options_json` is not a strict JSON object with the allowed keys. |

## Home discovery and `hub.json`

The CLI resolves the Tessik home with the same `TESSIK_HOME`, `XDG_DATA_HOME`,
macOS, and Windows rules as the Hub, which owns home resolution (see
[Home and lock](hub-process.md#home-and-lock)); `tessik-cli` mirrors those
rules because it does not depend on `tessik-hub` (see
[Workspace architecture](workspace.md)). A missing or empty environment value
required for the default yields `hub_json_missing`.

The CLI reads `<home>/hub.json` and requires a regular file (a symlink is
rejected) no larger than 64 KiB. The JSON is strict with exactly two
camelCase fields and no unknown fields:

- `baseUrl` must be exactly `http://127.0.0.1:<port>` with a canonical nonzero
  port (digits only, no leading zero, no extra path, query, or fragment).
- `token` must be non-empty, at most 256 characters, and contain only ASCII
  alphanumerics, `-`, and `_`.

The parsed token is held in a configuration value whose `Debug` renders it as
`[redacted]`; it is sent only in the authenticated request header and never
written to stdout, stderr, or error text.

## HTTP client

The CLI uses a minimal HTTP/1.1 client over `std::net::TcpStream` to
`127.0.0.1:<port>`, with a five-second connect timeout and five-second read
and write timeouts. It sends `GET` for reads and `POST` with a JSON body for
commands. Every request carries the exact `Host: 127.0.0.1:<port>` header,
`Accept: application/json`, and `Connection: close`, and sends no `Origin`
header. Every `POST` also sends `Content-Type: application/json` and an exact
`Content-Length` for the serialized command body. Only authenticated routes
(`/api/snapshot`, `/api/projects`, `/api/projects/<projectId>`,
`/api/repositories`, `/api/repositories/<repoId>`, and `/api/commands`) carry
`Authorization: Bearer <token>`; `/api/meta` is unauthenticated.

Response parsing enforces a 64 KiB header cap and a 16 MiB body cap, validates
an HTTP/1.x status line and three-digit status, rejects duplicate
`Content-Length` headers, and supports `Content-Length`, chunked transfer
encoding, and close-delimited bodies. Malformed status lines, headers, chunk
framing, oversized values, and truncated bodies map to `invalid_response`;
transport read and write failures map to `hub_unreachable`. Request bodies and
headers are never included in error messages.

A non-2xx response is classified from the status and, when present, the typed
contract error code: `401` or `unauthorized` is `auth_failed`, `403` or
`forbidden` is `hub_forbidden`, `426` or `protocol_incompatible` is
`protocol_incompatible`, `400` with `invalid_command` is `invalid_command`,
an envelope carrying `personal_project_locked` maps to the same-named CLI
code at any HTTP status, `409` with `conflict` is `conflict`, an envelope
carrying `missing_branch` maps to the same-named CLI code at any HTTP status,
an error envelope carrying `keychain_unavailable` or `keychain_failure` maps
to the same-named CLI code at any HTTP status, a `404` response or a
`not_found` envelope is `not_found`, and every other non-2xx response is
`hub_error`. For
the payload codes the optional safe `details` slot travels beside the code and
renders as the bracketed suffix described above. The response body and
envelope message are never echoed.

## `status` flow

`status` performs this sequence:

1. Resolve the home, read and validate `hub.json`, and hold the port and token.
2. Send an unauthenticated `GET /api/meta`, require a 2xx response, and decode
   the contract `MetaResponse`.
3. Check that the Hub protocol major version matches the CLI protocol major
   version. A mismatch returns `protocol_incompatible` before the bearer token
   is ever sent.
4. Send `GET /api/snapshot` with the bearer token, require a 2xx response, and
   decode the contract `Snapshot`.
5. Check the snapshot protocol major version again.
6. Print status using the snapshot's authoritative values. The unauthenticated
   meta response is used only for the pre-auth compatibility check, so a Hub
   name change between the two requests does not fail the status read.

The output is:

```text
reachable: true
hubName: <snapshot hubName>
protocolVersion: <snapshot protocolVersion>
recordId: <snapshot recordId>
cursor: <snapshot seq>
```

## `settings roles get` flow

`settings roles get` follows the same read path as `status`:

1. Resolve the home, read and validate `hub.json`.
2. Send an unauthenticated `GET /api/meta`, require a 2xx response, decode the
   contract `MetaResponse`, and enforce the protocol major version check
   before the bearer token is sent.
3. Send authenticated `GET /api/snapshot`, decode the contract `Snapshot`, and
   check the snapshot protocol major version again.
4. Read the Hub-projected resolved assignments from `settings.modelRoles` and
   the sparse overrides from `settings.modelRoleOverrides`. A snapshot with no
   resolved `modelRoles` fails with `invalid_response`.
5. Print the three chat roles in fixed order, one line per role:

```text
mind: <provider>/<model_id>/<thinking_level> <override|default>
drone: <provider>/<model_id>/<thinking_level> <override|default>
special_circumstances: <provider>/<model_id>/<thinking_level> <override|default>
```

The assignment printed for each role is the resolved active assignment
(override when present, otherwise the built-in default). The trailing marker
is `override` when `settings.modelRoleOverrides` contains that role and
`default` otherwise. Each line ends with a newline, including the last. If an
assignment has no thinking level, the trailing `/` and level are omitted.
Output contains only contract role, provider, model, thinking-level, and
marker values; it never contains tokens, keychain values, provider keys, or
envelope messages.

## `settings roles set` and `settings roles clear` flows

`settings roles set` and `settings roles clear` are the CLI's write commands.
Both perform a pre-auth protocol gate before sending any authenticated request:

1. Resolve the home and read and validate `hub.json`.
2. Send an unauthenticated `GET /api/meta`, require a 2xx response, decode the
   contract `MetaResponse`, and enforce the protocol major version check. A
   mismatch returns `protocol_incompatible` before the bearer token is sent.
3. Generate a fresh command id for this invocation as a client-generated
   UUIDv7 string (lowercase hyphenated form, 36 characters). Each invocation
   uses a new command id, so the CLI performs no automatic retry replay.
4. Serialize a contract `CommandRequest` with `commandId` and the appropriate
   command union member:
   - `set`: `{"type":"set_role_override","content":{"role":...,"provider":...}}`
     plus `modelId` and/or `thinkingLevel` only when those optional arguments
     were supplied.
   - `clear`: `{"type":"clear_role_override","content":{"role":...}}`.
5. Send authenticated `POST /api/commands` with the JSON body and bearer
   token, require a 2xx response, and decode the contract `CommandResponse`.
6. Verify `commandId` in the response equals the generated command id and that
   `result` is the matching result variant (`role_override_set` for set,
   `role_override_cleared` for clear). Any mismatch, other result variant, or
   malformed payload returns `invalid_response`.

The Hub validates the role, provider, model id, and thinking level before
storing anything. Refusals arrive as HTTP `400` with the `invalid_command`
code and surface as `invalid_command: command was refused`; a reused command
id with a different payload arrives as HTTP `409` with the `conflict` code and
surfaces as `conflict: command conflicted`. No validation failure changes
settings, events, or command receipts.

On success, output is derived only from the typed command result:

```text
<role>: <provider>/<model_id>/<thinking_level>
```

for `set` (omitting a trailing `/` and level when the assignment has no
thinking level), and:

```text
<role>: cleared
```

for `clear`. Clearing a role that has no override succeeds and returns the
cleared result. Each output ends with a newline. The Hub owns default
resolution for omitted optional arguments (provider default model and `high`
thinking level) and returns the resolved assignment in the result, which is
what the CLI prints.

## `provider status` flow

`provider status` follows the `settings roles get` read path:

1. Resolve the home, read and validate `hub.json`.
2. Send an unauthenticated `GET /api/meta`, require a 2xx response, decode the
   contract `MetaResponse`, and enforce the protocol major version check
   before the bearer token is sent.
3. Send authenticated `GET /api/snapshot`, decode the contract `Snapshot`, and
   check the snapshot protocol major version again.
4. Print one line per `settings.providerStatus` entry, in snapshot order:

```text
deepseek: configured=yes verification=verified
zai: configured=no verification=unverified
```

`configured` is `yes` when a key is present in the OS keychain and `no`
otherwise; `verification` is `verified`, `rejected`, or `unverified`. Output
contains only the provider label, `configured`, and `verification`; it never
contains key values, `checkedAt`, tokens, or envelope messages. Each line ends
with a newline, including the last.

## `provider key save` and `provider key remove|verify` flows

All three provider key commands are write commands that use the same pre-auth
protocol gate and authenticated `POST /api/commands` sequence as
`settings roles set`:

1. Validate that `<provider>` is exactly `deepseek` or `zai`; `local_jev` and
   unknown labels are rejected with `invalid_usage` before stdin is read.
2. For `save`, read one line from stdin, strip trailing CR and LF characters
   only (spaces are preserved), and reject an empty or whitespace-only key
   with `invalid_provider_key` before any Hub request. The key is never
   accepted on argv. `remove` and `verify` do not read stdin.
3. Resolve the home and read and validate `hub.json`.
4. Send an unauthenticated `GET /api/meta`, require a 2xx response, decode the
   contract `MetaResponse`, and enforce the protocol major version check
   before the bearer token is sent.
5. Generate a fresh UUIDv7 command id for this invocation and serialize a
   contract `CommandRequest` with the appropriate command union member:
   - `save`: `{"type":"save_provider_key","content":{"provider":...,"key":...}}`.
   - `remove`: `{"type":"remove_provider_key","content":{"provider":...}}`.
   - `verify`: `{"type":"verify_provider_key","content":{"provider":...}}`.
6. Send authenticated `POST /api/commands` with the JSON body and bearer token,
   require a 2xx response, and decode the contract `CommandResponse`.
7. Verify `commandId` equals the generated command id and that `result` is the
   matching variant (`provider_key_saved` for save, `provider_key_removed` for
   remove, `provider_key_verified` for verify). Any mismatch, other result
   variant, or malformed payload returns `invalid_response`.

The Hub writes the key only to the OS keychain and verifies it from the Hub
process. Keychain failures arrive as error envelopes carrying
`keychain_unavailable` or `keychain_failure` and surface with the same static
codes; validation refusals arrive as HTTP `400` with `invalid_command`.

On success the CLI prints the sanitized `ProviderStatus` returned in the
result using the same formatter as `provider status`:

```text
<provider>: configured=<yes|no> verification=<verified|rejected|unverified>
```

The key appears only in the `save_provider_key` request body; it is never
printed to stdout or stderr or included in an error message.

## `card answer` flow

`card answer` is a write command that uses the same pre-auth protocol gate and
authenticated `POST /api/commands` sequence:

1. Resolve the home, read and validate `hub.json`, and hold the port and
   token.
2. Send an unauthenticated `GET /api/meta`, require a 2xx response, decode the
   contract `MetaResponse`, and enforce the protocol major version check. A
   mismatch returns `protocol_incompatible` before the bearer token is sent.
3. Generate a fresh command id for this invocation as a client-generated
   UUIDv7 string. Each invocation uses a new command id, so the CLI performs no
   automatic retry replay.
4. Serialize a contract `CommandRequest` whose command is
   `{"type":"answer_card","content":{"cardId":...,"actionId":...}}`; the
   optional `answers` field is omitted.
5. Send authenticated `POST /api/commands` with the JSON body and bearer
   token, require a 2xx response, and decode the contract `CommandResponse`.
6. Verify `commandId` equals the generated command id and that `result` is the
   `card_answered` variant carrying `{cardId, resolutionId}`. Any mismatch,
   other result variant, or malformed payload returns `invalid_response`.
7. Print the exact typed result on stdout:

```text
<card_id>: answered <resolution_id>
```

The output ends with a newline and contains only the Card id and resolution id
from the typed `card_answered` result.

The Hub validates the Card, action, current revision, author scope, and any
effect precondition before committing. Refusals arrive as HTTP `400` with the
`invalid_command` code and surface as `invalid_command: command was refused`;
a reused command id with a different payload or a different answer against an
already answered or withdrawn Card arrives as HTTP `409` with the `conflict`
code and surfaces as `conflict: command conflicted`. Repeating the same command
id replays the stored result; the CLI itself generates a fresh id per
invocation. The Hub's error body and envelope message are never echoed.

## `project list` and `project show` flows

Both Project reads follow the same pre-auth protocol gate as `status`:

1. Resolve the home and read and validate `hub.json`.
2. Send an unauthenticated `GET /api/meta`, require a 2xx response, decode the
   contract `MetaResponse`, and enforce the protocol major version check
   before the bearer token is sent.
3. Send the authenticated Project read with the bearer token, require a 2xx
   response, and decode the contract payload: `project list` decodes
   `ProjectsResponse` from `GET /api/projects`; `project show <project_id>`
   validates the identifier as a UUID first and decodes a bare `Project` from
   `GET /api/projects/<projectId>`. An unknown identifier arrives as HTTP
   `404` and surfaces as `not_found: resource was not found`.
4. Print each Project as its fact block in Hub order, one blank line between
   blocks and none within:

```text
key: <PROJECT key>
name: <display name>
kind: <personal|standard>
autonomy: <ask|local_merge|open_pr>
id: <Project UUIDv7>
defaultRepoId: <repository UUID|null>
curvedBaseUrl: <HTTPS origin|null>
curvedProjectKey: <Curved project key|null>
```

Every line ends with a newline, including the last. An empty list prints
nothing and still exits `0`. Output contains only these non-secret Project
facts; timestamps stay on the wire row and error envelopes never reach
stdout.

## `project create|update|set-curved-binding|clear-curved-binding|set-default-repo` flows

All Project writes use the same pre-auth protocol gate and authenticated
`POST /api/commands` sequence as `settings roles set`:

1. Validate argument shapes. `<project_id>` and any optional `<repo_id>`
   arguments must parse as UUIDs; malformed ids are rejected with
   `invalid_usage` before any Hub request. Key, name, autonomy, and Curved
   values are forwarded raw so one validator (`tessik-core`, run by the Hub)
   owns the rules. An `<autonomy>` argument therefore only passes when it is
   one of the canonical wire values `ask`, `local_merge`, or `open_pr`; prose
   spellings such as `local-merge` fail closed as `invalid_command` at the
   Hub.
2. Resolve the home and read and validate `hub.json`.
3. Send an unauthenticated `GET /api/meta`, require a 2xx response, decode the
   contract `MetaResponse`, and enforce the protocol major version check. A
   mismatch returns `protocol_incompatible` before the bearer token is sent.
4. Generate a fresh command id for this invocation as a client-generated
   UUIDv7 string and serialize the matching command union member:
   - `create`: `{"type":"create_project","content":{"key":...,"name":...}}`
     plus `autonomy` only when supplied.
   - `update`: `{"type":"update_project","content":{"projectId":...,
     "name":...}}` plus `autonomy` only when supplied.
   - `set-curved-binding`:
     `{"type":"set_project_curved_binding","content":{"projectId":...,
     "curvedBaseUrl":...,"curvedProjectKey":...}}`.
   - `clear-curved-binding`:
     `{"type":"clear_project_curved_binding","content":{"projectId":...}}`.
   - `set-default-repo`:
     `{"type":"set_project_default_repo","content":{"projectId":...}}`
     plus `repoId` only when supplied; an omitted `<repo_id>` clears the
     default.
5. Send authenticated `POST /api/commands` with the JSON body and bearer
   token, require a 2xx response, and decode the contract `CommandResponse`.
6. Verify `commandId` equals the generated command id and that `result` is the
   matching variant (`project_created`, `project_updated`,
   `project_curved_binding_changed`, or `project_default_repo_changed`). Any
   mismatch, other result variant, or malformed payload returns
   `invalid_response`.

On success every write prints the returned `Project` row with the same fact
block as the reads. The Hub seeds the locked Personal Project once at startup;
the CLI never creates it, and the `PERSONAL` key through `create` is refused.
Domain refusals arrive with stable typed codes and safe structured details:
key grammar and reservation, name non-emptiness, autonomy spelling, Curved
URL/key validation, and default-repository validation refusals surface as
`invalid_command` with `[field=<setting>]`; enumerated mutations of the
personal Project surface as `personal_project_locked` with
`[field=autonomy]`, `[field=curvedBinding]`, or
`[field=defaultRepoId]`. Every refusal exits `1` with empty stdout. Clearing
an unbound standard Project is an idempotent success owned by the Hub.

## `repo list|show|add|update|remove` flows

Repository reads follow the same pre-auth protocol gate as `status`:
`repo list` decodes `RepositoriesResponse` from `GET /api/repositories`, and
`repo show <repo_id>` validates the id as a UUID first and decodes a bare
`RepositoryDetail` from `GET /api/repositories/<repoId>`. An unknown
identifier arrives as HTTP `404` and surfaces as
`not_found: resource was not found`.

Repository writes use the same pre-auth protocol gate and authenticated
`POST /api/commands` sequence as the Project writes:

1. Parse strict positional arguments and validate every `<repo_id>` (and
   `<project_id>`) as a UUID before any Hub request. Parse `options_json`
   strictly as a JSON object with only the allowed camelCase keys; malformed
   JSON, non-object values, unknown keys, and wrong-typed options are
   `invalid_usage`.
2. Serialize the matching command union member with a fresh UUIDv7 command
   id:
   - `repo add`: `create_repository` with `projectId`, `name`, `kind:
     "local"`, `localPath` from `<local_path>`, plus any optional
     `integrationBranch`, `releaseBranch`, `checks`, `githubRequiredChecks`,
     and `riskyPaths` from `options_json`.
   - `repo update`: `update_repository` with `repoId` and the full
     replacement `name`, `integrationBranch`, `releaseBranch`,
     `checks`, `githubRequiredChecks`, and `riskyPaths` from
     `options_json`; because the CLI options parser requires all six keys,
     `releaseBranch` is always sent as a string or explicit `null` (omitting
     it would also clear the release branch at the raw Hub boundary).
   - `repo remove`: `remove_repository` with `{repoId}`.
3. Send authenticated `POST /api/commands`, require a 2xx response, and
   decode the contract `CommandResponse`.
4. Verify `commandId` equals the generated command id and that `result` is
   the matching variant (`repository_created`, `repository_updated`, or
   `repository_removed`). Any mismatch, other result variant, or malformed
   payload returns `invalid_response`.

Every Repository read and write renders each Repository as a deterministic
`key: value` block in the fixed field order:

```text
id: <repository UUIDv7>
projectId: <Project UUIDv7>
name: <repository name>
kind: <local|github>
githubSlug: <owner/repo|null>
githubRemoteUrl: <canonical HTTPS remote URL|null>
localPath: <absolute local path>
integrationBranch: <branch>
releaseBranch: <branch|null>
checks: <compact canonical JSON array>
githubRequiredChecks: <compact canonical JSON array>
riskyPaths: <compact canonical JSON array>
```

The `localPath` line is printed only when present (`local` kind); every other
absent optional renders the literal `null`. Arrays (`checks`,
`githubRequiredChecks`, `riskyPaths`) render as compact canonical JSON on one
line, and timestamps are omitted. `repo list` prints blocks in Hub order with
one blank line between blocks and none within; an empty list prints nothing
and exits `0`. `repo show`, `repo add`, `repo update`, and `repo remove` print
one block; `project set-default-repo` prints the returned `Project` fact
block. Every line ends with a newline.

Refusals exit `1` with empty stdout and one `<code>: <message>` stderr line,
optionally followed by safe details in the fixed order `repoId`, `branch`,
`path`, `field`. Repository validation refusals surface as `invalid_command`
with `[field=<setting>]`; duplicate names and default-repository conflicts
surface as `conflict` (the latter with
`[repoId=<id> field=defaultRepoId]`); a missing branch surfaces as
`missing_branch: repository branch does not exist` with
`[repoId=<id> branch=<branch>]`; Personal Project repository mutations
surface as `personal_project_locked` with `[field=repository]` or
`[field=defaultRepoId]`.

## Sanitization guarantees

The CLI never writes the bootstrap token, request headers, request bodies,
response bodies, envelope messages, or raw `hub.json` bytes to stdout or
stderr, and error text never includes filesystem paths. The token appears
only in the `Authorization: Bearer` header of authenticated `/api/snapshot`,
`/api/projects`, `/api/projects/<projectId>`, `/api/repositories`,
`/api/repositories/<repoId>`, and `/api/commands` requests,
and its `Debug` rendering is `[redacted]`. Error output is always one static
`<code>: <message>` line, optionally followed by the bracketed safe-details
suffix. Role command output
contains only the fixed labels and typed contract values described above;
provider status output contains only the provider label, `configured`, and
`verification`. `card answer` output contains only the Card id and resolution
id from the typed `card_answered` result; it never prints the action id,
answers, Card body, or envelope messages. A provider key read for
`provider key save` appears only in the `save_provider_key` request body; it
is never taken from argv and never written to stdout, stderr, or error text.

Project setup output contains only the fact-block fields above; the Curved
base URL is a non-secret normalized HTTPS origin, and tokens never live on a
Project row, so they can never be printed. Repository output contains only
the fact-block fields above; the `localPath` line appears only for `local`
kind Repositories as contract setup data, and no internal Hub paths, tokens,
or credentials are ever printed.

The CLI has no WebSocket client, token refresh, interactive output, or
alternate transport. Its behavior is limited to the `status` read flow, the
`settings roles get|set|clear` flows, the `provider status` and
`provider key save|remove|verify` flows, the `card answer` flow, the Project
`list`, `create`, `show`, `update`, `set-curved-binding`,
`clear-curved-binding`, and `set-default-repo` flows, and the `repo` `list`,
`add`, `show`, `update`, and `remove` flows described above.
