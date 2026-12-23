# CLI

`tessik-cli` is the same-user command-line View and operator entry point
against the Hub. It reads `hub.json`, authenticates with the bootstrap bearer
token over loopback, and speaks only the `tessik-contract` wire protocol. It
keeps no Record and performs no writes. The View posture and loopback
authentication rules live in
[ADR 0003](../adr/0003-hub-view-contract.md),
[ADR 0009](../adr/0009-desktop-app-and-shared-design-system.md), and
[ADR 0011](../adr/0011-security-secrets-and-local-only-posture.md). The Hub
process itself is described in [Hub process](hub-process.md) and its routes in
[Hub API](hub-api.md).

## Implemented command surface

The CLI implements one command: `status`. Argument handling is strict: the
argument list after the program name must contain exactly one entry equal to
`status`. No arguments, an unknown command, extra arguments, and flag-style
invocations are all rejected with `InvalidUsage`. There is no help command,
version flag, command parser, configuration command, or other command.

On success, the CLI writes the status text to stdout and exits with code `0`;
stderr is empty. Writing stdout failure exits with code `1` without a message.
On any error, the CLI writes one line to stderr in the form
`<code>: <message>` and exits with code `1`; stdout stays empty. Error messages
are static and never include tokens, request headers, response bodies, envelope
messages, raw `hub.json` contents, or filesystem paths.

| Code | Message | Cause |
| --- | --- | --- |
| `hub_json_missing` | `hub.json was not found` | The home cannot be resolved, `hub.json` is absent, or an unsupported platform has no default home. |
| `hub_json_invalid` | `hub.json is invalid` | `hub.json` is a symlink, non-regular file, over 64 KiB, malformed JSON, has unknown or missing fields, has a malformed `baseUrl` or token, or cannot be read. |
| `hub_unreachable` | `hub could not be reached` | The loopback connection, write, or read fails at the transport level. |
| `auth_failed` | `authentication failed` | The Hub answers `401` or an `unauthorized` error envelope. |
| `hub_forbidden` | `hub forbade the request` | The Hub answers `403` or a `forbidden` error envelope. |
| `protocol_incompatible` | `hub protocol is incompatible` | The Hub answers `426`, returns `protocol_incompatible`, or reports a protocol major version the CLI does not match. |
| `hub_error` | `hub returned an error` | The Hub returns another non-2xx status. |
| `invalid_response` | `hub returned an invalid response` | The HTTP status line, headers, body framing, size bounds, or JSON payload is invalid. |
| `invalid_usage` | `usage: tessik-cli status` | The argument list is not exactly `status`. |

## Home discovery and `hub.json`

The CLI resolves the Tessik home with the same rules as the Hub, mirrored
because `tessik-cli` does not depend on `tessik-hub` (see
[Workspace architecture](workspace.md)):

- A non-empty `TESSIK_HOME` overrides the default.
- On Unix other than macOS, a non-empty `XDG_DATA_HOME` yields
  `<XDG_DATA_HOME>/tessik`; otherwise `<HOME>/.local/share/tessik`.
- On macOS the default is `<HOME>/Library/Application Support/tessik`.
- On Windows the default is `<LOCALAPPDATA>/tessik`.

A missing or empty environment value that is required for the default yields
`hub_json_missing`.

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

## HTTP client and `status` flow

The CLI uses a minimal HTTP/1.1 client over `std::net::TcpStream` to
`127.0.0.1:<port>`. It sends `GET` only, with a five-second connect timeout and
five-second read and write timeouts. Every request carries the exact
`Host: 127.0.0.1:<port>` header, `Accept: application/json`, and
`Connection: close`, and sends no `Origin` header. Only `/api/snapshot` carries
`Authorization: Bearer <token>`; `/api/meta` is unauthenticated.

Response parsing enforces a 64 KiB header cap and a 16 MiB body cap, validates
an HTTP/1.x status line and three-digit status, rejects duplicate
`Content-Length` headers, and supports `Content-Length`, chunked transfer
encoding, and close-delimited bodies. Malformed status lines, headers, chunk
framing, oversized values, and truncated bodies map to `invalid_response`;
transport read and write failures map to `hub_unreachable`.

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

Every line ends with a newline. Unknown JSON fields in the decoded contract
types are ignored, as required by the additive wire contract (ADR 0003). A
non-2xx response is classified from the status and, when present, the typed
contract error code: `401` or `unauthorized` is `auth_failed`, `403` or
`forbidden` is `hub_forbidden`, `426` or `protocol_incompatible` is
`protocol_incompatible`, and every other non-2xx response is `hub_error`. The
response body and envelope message are never echoed.

The CLI has no write commands, WebSocket client, token refresh, interactive
output, or alternate transport. Its only behavior is the `status` read flow
described above.
