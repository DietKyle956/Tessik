# Security, secrets, and local-only posture

Tessik V1 is local-first with a closed, enumerated egress list: the Hub, the Mind, Drones, card frames, and the phone contact only the destinations named here, with no Tessik telemetry or update checks. Secrets stay in the OS keychain or `0600` Hub-local key files, card bodies remain untrusted opaque-origin frames limited to raster inline images, and the Drone `bash` boundary is an explicit accepted residual: same-user unsandboxed execution with no SSH agent. The System One / local JEV model is deferred for V1 while its `sub_mind` role and contract seam remain reserved for later addition.

## Local-only egress

This is the complete list of network destinations Tessik processes contact. The only exception is a Drone's own `bash` process under the accepted residual in "Drone execution boundary":

- **DeepSeek:** model requests from OMP children and the Hub's minimal key-verification request, both to `https://api.deepseek.com`.
- **z.AI:** model requests from OMP children and the Hub's minimal key-verification request, both to `https://api.z.ai/api/anthropic`.
- **OMP model catalog refresh:** the pinned OMP binary's built-in background catalog fetch (`pi.dev`) is accepted as an unavoidable, enumerated egress path with no supported disable switch. No Hub behavior depends on it because every launch passes an explicit `--model provider/id`.
- **Self-hosted relay:** the Hub's outbound TLS tunnel, sealed mailbox traffic, and webhook delivery fetch to the user-configured relay origin; phone push/mailbox requests go from the phone to that same relay.
- **Push gateway:** the Hub's sealed push post to the project-operated `tessik-push` gateway `/v1/push`; the gateway's APNs call is its own enumerated path per ADR 0010.
- **GitHub and Curved:** V1 GitHub egress is fixed to `https://github.com` (git transport) and `https://api.github.com` (API and token verification), owned by TES-26/TES-30, plus Curved REST calls to the configured HTTPS origin bound to a standard Project (owned by TES-30), and the GitHub webhook ingress received through the relay or an optional direct Hub URL.
- **Paired local phone:** the inbound paired TLS 1.3 listener on loopback plus one chosen private address, and local mDNS/Bonjour announcements that carry no secret.
- **Local JEV / System One:** not present in V1 (see "System One deferral").

There are no update checks, hosted decision-model calls, web search, Tailscale, STUN/ICE, router port mapping, diagnostics upload, or analytics endpoints in V1. Adding any default destination requires a new ADR. DNS resolution through the OS resolver is not itself an enumerated destination, but the resolved destination must be one of the above.

The Mind has no network tool. Card frames have no network access by CSP (`default-src 'none'`). The relay and gateway boundaries are defined below.

## Drone execution boundary

V1 accepts that a Drone's built-in `bash` tool runs as the same OS user with no OS sandbox, no seccomp/Landlock, no network namespace, and no pre-call tool gate. Drones launch with `--approval-mode yolo` and the fixed built-in allowlist `read`, `bash`, `edit`, `write` plus Rust-gated host tools (ADR 0004). Worktree isolation is a cwd and branch convention, not an OS security boundary; a Drone can read user files and reach arbitrary network destinations through its own `bash`. This is a documented residual risk, not a guarantee.

The mitigations that do hold in V1:

- The child launches with a cleared environment, an isolated `0700` per-Session home, and only the active role provider's key (`DEEPSEEK_API_KEY` or `ZAI_API_KEY`) injected in the environment.
- `SSH_AUTH_SOCK` is removed from the preserved environment. The minimal environment is `PATH`, locale, `TMPDIR`, and host-supplied git author/committer identity and delivery environment. The host owns clone/fetch and forge delivery credentials, so Drones do not need the host SSH agent. This refines ADR 0004's preserved-environment list.
- Every OMP built-in tool call is audited from typed `tool_execution_*` events. Host tool calls always pass through the Rust `HostToolHandler` gate before any handler runs.
- The `ToolPolicy` seam and optional future extension hook stay in place but are unused in V1. Pre-call gating or OS confinement is a later decision, not a V1 promise.

## Provider credentials, secrets, and redaction

ADR 0005's key custody remains authoritative: one key per provider in the OS keychain under service `dev.tessik.hub` (`deepseek`, `zai`), no plaintext fallback, and only non-secret provider status `{provider, configured, verification}` exposed to Views and the Mind. The shared `CredentialVerification` values are `unverified | verified | rejected`; GitHub and Curved credentials expose only non-secret `CredentialStatus {kind, host, configured, verification}`. The Hub's key-verification request is a minimal direct HTTPS request to the provider with the key only in an auth header, no cross-host redirects, and no key in logs or error messages.

Additional rules:

- Secrets are wrapped in a value type with a redacted `Debug` implementation and zeroization on drop. Key values are never written to disk, argv, logs, session files, OMP `agent.db`, Card bodies, or HTTP responses.
- The Hub's static HPKE auth keypair is a `0600` file under `<TESSIK_HOME>/keys/` and is never given to the relay, push gateway, or phone.
- A Hub relay credential is a random 256-bit per-relay token stored in the OS keychain under service `dev.tessik.hub`, account `relay:<relay-origin>`. It is sent only over TLS as a bearer token. Only its hash is kept by the relay for constant-time verification. The token never appears in logs, URLs, or Views.
- GitHub, Curved, and provider credentials are stored only in the OS keychain under `dev.tessik.hub` using the account names owned by TES-26/TES-30/ADR 0005: `deepseek`, `zai`, `github:<host>` (`github.com` in V1), `curved:<origin>`, and later `github-webhook:<repoId>` and `relay:<relay-origin>`. A GitHub PAT is verified with a minimal authenticated GitHub API request before replacing the stored token; a rejected replacement preserves the stored token and its verification state. Curved credentials follow the same pattern under `curved:<origin>`.

## Local View, session, and loopback protections

ADR 0009's Desktop transport stands: the Hub is API-only (`/api`, `/ws`, and unauthenticated `/api/meta`) and serves no static UI. It has no browser session cookie, CSRF cookie path, or CORS layer in V1, and the browser View is deferred.

- The Hub writes `<TESSIK_HOME>/hub.json` (`0600`) with the loopback port and a 256-bit bootstrap token. The Desktop transport reads `{baseUrl, token}` only through its narrow Rust command and holds the token in webview memory, sending `Authorization: Bearer` on every HTTP request and WebSocket handshake; the token is never in localStorage, URLs, or logs.
- The Hub validates `Host: 127.0.0.1:<port>`, compares the bearer token in constant time, and accepts `Origin` only from the exact production Tauri origins (`tauri://localhost`, `http://tauri.localhost`) or the configured development origin. Requests with no `Origin`, such as CLI and Rust plugin traffic, still require the bearer token and loopback `Host`. Any other `Origin` is rejected.
- The CLI uses the same-user `hub.json` bearer token over loopback with the same `Host` check. There are no wildcard origins, no CORS headers, and no query-string tokens.
- Phone paired auth and the Neural Lace protocol stay unchanged from ADR 0003/0010.

The per-card loopback listener from ADR 0006/0009 is refined as follows:

- Bind `127.0.0.1` only on an ephemeral port; reject any request whose `Host` is not the exact `127.0.0.1:<port>` to block DNS rebinding.
- Send no CORS headers, set no cookies, require no View auth, allow `GET` only, send `nosniff`, `no-store`, and `no-referrer`, and serve only that Card's document.
- Use a random 256-bit path token; unknown paths and hosts return 404 without echoing the token.
- Tear the listener down on unmount, keep the max 8 mounted-frame cap, and never log the path token.
- Drop the "named scope assets" allowance from ADR 0009, matching the narrowed media boundary below.

This prevents other origins and DNS-rebinding pages from reading a card document. Same-user local processes are inside the trust boundary because they can already read the Hub's `0700`/`0600` state and access the keychain as that user.

## Card media and display

The ADR 0006 sandbox, CSP, bridge protocol, host chrome, and effect gate remain the boundary. TES-19 narrows the accepted media and display surface:

- Card body images are inline raster `data:` images only: `image/png`, `image/jpeg`, `image/gif`, and `image/webp`, within the existing 64 KiB body cap. Card validation rejects any other `data:` media type, including SVG, HTML, XML, PDF, audio, video, and fonts.
- No network image, audio, video, frame, worker, font, or fetch source is allowed in a card body. `img-src data:` stays the only image source; `font-src` names only the host runtime/font origin; `connect-src`, `media-src`, `frame-src`, `worker-src`, and `object-src` remain denied by `default-src 'none'`.
- Artifacts never enter a card body or frame storage; they open only in host chrome through ADR 0003's authenticated artifact endpoint with `nosniff`.
- On Neural Lace, `tessik-frame://` serves only bundled runtime and fonts with fixed paths and GET-only behavior. The ADR 0006/0009 "named card-scope assets" allowance is dropped on both platforms so Desktop and iOS share the same raster-only media boundary.
- Any future richer media, network read from a frame, or asset path is a new security decision, not an extension of this one. Residual browser/WebKit parser, font, focus, UI-redress, and resource-exhaustion risks are accepted for the narrowed V1 media set.

## Filesystem permissions, logs, and erase-all

- `<TESSIK_HOME>` is `0700` and owned by the current OS user. Every Hub-owned directory is `0700`, and every state, config, log, artifact, session, key, and lock file is `0600` (owner-only; the equivalent owner-only ACL on Windows). This includes `hub.db` and its `-wal`/`-shm` files, `config.toml`, `hub.json`, `hub.lock`, `sessions/`, `omp/`, `omp/sessions/`, `artifacts/`, `logs/`, and `keys/`.
- Git-managed trees under `<TESSIK_HOME>/repos/`, `<TESSIK_HOME>/workspaces/`, and later `<TESSIK_HOME>/worktrees/` are an explicit exception: those root directories are created `0700` and owned by the current OS user and symlink roots are refused, but their git-managed contents are never recursively chmodded or symlink-scanned because checkouts legitimately contain symlinks and executable bits. All other Hub-owned directories remain `0700` and Hub-owned files `0600`.
- Session homes under `omp/sessions/<sessionId>/home` are `0700`; native OMP JSONL, normalized transcripts, system prompts, and prompt files are `0600` (ADR 0004).
- Hub logs rotate at 10 MiB by 5 files and stay outside the database. Prompts, tool arguments, tool results, raw JSONL frames, transcripts, request headers, query strings, and secret values are never logged. Loaded provider key values are replaced with `[redacted]`, and bearer/API-key header patterns are filtered. OMP stderr is read in bounded 16 KiB lines and filtered the same way.
- Error envelopes never include internal paths, SQL, OMP stderr, prompts, tokens, or secrets (ADR 0003/0004).
- Erase-all wipes the Record and data directory contents (including `hub.db`/events, artifacts, sessions, and device pairings per ADR 0002), removes the Hub HPKE keypair under `keys/`, and deletes every keychain account under service `dev.tessik.hub` (provider keys, GitHub, Curved, and relay credentials). Keychain cleanup failure is reported as a typed error rather than silently leaving credentials behind.

## Relay and push gateway boundary

ADR 0010's relay and gateway design stands. TES-19 records what each may know:

- The relay sees hub id/SNI, device ids, push tokens and grants, sealed envelope metadata (sizes, timing, expiry), source IPs if configured to log them, and opaque inner-TLS bytes or sealed mailbox envelopes. It never terminates inner TLS, never holds Record data or card plaintext, and never receives provider, GitHub, Curved, or sealing keys or the Hub HPKE private key.
- Relay logs contain status and error kind only: no payloads, tokens, pairing codes, keys, or card data. Relay state is bounded SQLite (`0600`) with the mailbox caps owned by ADR 0010 and the webhook queue bounds owned by TES-29/TES-30.
- The push gateway stores no mailbox, no card plaintext, and no account. It sees only device tokens, grants, ciphertext, sizes, and timing, and holds the project APNs `.p8` key that never reaches the Hub or relay. The gateway URL comes from the app build/registration so forks can point at their own gateway.
- **Webhook ingress exception:** for GitHub webhooks, the relay queues raw delivery bytes (headers plus body) in its bounded, expiring queue without parsing, verifying, or logging the payload. The Hub fetches and acknowledges deliveries over its authenticated tunnel, verifies GitHub signatures with the webhook secret held only by the Hub, and the relay deletes each delivery on ack or expiry. This is the one deliberate exception to "the relay holds only sealed envelopes", because GitHub delivers plaintext to the relay endpoint. Exact route paths, signatures, and queue limits belong to TES-30.

## Telemetry and update posture

V1 has zero Tessik telemetry: no analytics, crash upload, diagnostics upload, or update check. OMP telemetry stays disabled by the ADR 0004 overlay and stripped environment. The only observability is local logs under `<TESSIK_HOME>/logs/`. There is no auto-update mechanism in V1; Hub and OMP versions advance only with a new release and pinned manifest.

## System One deferral

The System One / local JEV model is deferred for V1. The `sub_mind` model role, the Sub-Mind contract seam, and the reserved `local_jev` provider variant remain in the domain and contract structure so the model can be added later without reshaping roles or interfaces.

What does not ship in V1:

- No `[providers.local_jev]` `base_url` configuration, no `local_jev` keychain account use, no Sub-Mind model assignment, and no local JEV endpoint egress.
- Sub-Mind calls are unavailable and return the existing typed abstention (`no-model` or `provider_unavailable`); no hosted decision provider is added as a substitute.

When System One is added later, it must re-enter under this posture: a loopback-only endpoint (`http://127.0.0.1[:port]` or loopback `https://`) until a new decision widens it, `base_url` host-owned in `config.toml`, optional bearer token in the OS keychain, Mind and Views receiving only `{provider, configured, verification}` and never the endpoint URL or token, and bounded direct Rust HTTP calls per ADR 0005. This refines ADR 0005's Sub-Mind/local JEV section for V1.

## Threat model and trust boundaries

- **Trusted:** the Hub process (`tessik-hub`, `tessik-core`, `tessik-store`), the local Desktop/browser View chrome (host chrome), and the current OS user. The Hub owns the Record, keychain access, auth, host tool gate, and relay/gateway communication.
- **Untrusted or constrained:** Mind and Drone OMP child processes (prompt-injected by repos, web pages, emails, files, and Drone reports); card body HTML/CSS/JS (authored by the Mind or a Drone, potentially influenced by untrusted content); the phone as a View that keeps no authoritative record; the relay and push gateway for plaintext; and arbitrary network peers.
- **Card body threat model:** the opaque-origin sandbox, strict CSP with hash-pinned bridge, closed bounded bridge protocol, host-chrome-only effect actions, ingest validation, and raster-only media are the containment boundary. A frame cannot read Record data, files, secrets, other cards, network, storage, or host chrome authority, and cannot resolve a Card or trigger an effect.
- **Agent tool-call threat model:** the Mind has no built-in tools, no filesystem, no shell, no network, no extensions/skills/rules/MCP, and no access to keys, transcripts, or pairings; every capability is a typed Rust-gated host tool. Drones have fixed built-in tools with post-hoc audit and the accepted unsandboxed `bash` residual above; host tools remain gated by the Rust boundary. An injected instruction can make a Mind emit a Card or a Drone run a shell command, but neither can bypass host state transitions, consent gates, or key custody.
- **Phone threat model:** the phone holds only its identifier, Hub pin/id, and device keys. It validates the Hub pin before sending a pairing code or auth proof, uses TLS 1.3 with signed challenges, and treats its cached Snapshot as disposable. It carries no provider, GitHub, Curved, relay, or seal keys.
- **Relay/gateway threat model:** the relay is untrusted for plaintext and Record data; it sees only opaque traffic, sealed envelopes, metadata, and the bounded raw webhook queue exception. The push gateway sees only tokens, grants, ciphertext, sizes, and timing and never plaintext or the sealing key.

## Interfaces and consequences

- `tessik-contract` keeps the existing `sub_mind` role and reserved `local_jev` provider variant; no V1 settings, commands, or endpoints configure System One. Card validation adds the raster-only `data:` media-type allowlist and rejects other media inside Card body revisions.
- `tessik-core` owns the egress allowlist constants, secret wrapper with redacted `Debug`/zeroization, card body media validation, erase-all keychain cleanup, and provider verification request policy (HTTPS only, no cross-host redirects, no key logging).
- `tessik-agent` removes `SSH_AUTH_SOCK` from the preserved child environment, keeps the isolated home and single active provider key injection, and keeps `ToolPolicy` unused.
- `tessik-hub` enforces `0700`/`0600` modes at startup, exact loopback `Host` on the per-card listener with no CORS, log rotation/redaction, relay credential storage under `dev.tessik.hub` account `relay:<relay-origin>`, and the System One-unavailable abstention.
- `tessik-relay` treats webhook bodies as opaque bounded queue items, stores only the relay credential hash, verifies the Hub token in constant time, logs status/error kind only, and never terminates inner TLS.
- `tessik-push` keeps all APNs secrets in the gateway and receives only tokens, grants, ciphertext, sizes, and timing.
- Tests must cover: `SSH_AUTH_SOCK` absent and environment/key injection redaction; permission modes on every state file, with git-managed Repository/workspace/worktree trees checked only at their `0700` roots; erase-all removing keychain accounts and HPKE keys; loopback `Host`/`Origin`/no-CORS and DNS-rebinding rejection; per-card listener token/Host/404/teardown/max-8; raster media acceptance and SVG/PDF/HTML/font rejection; iOS scheme fixed-path refusal; relay credential storage/constant-time verification and webhook queue ack/expiry; log rotation/redaction; and Sub-Mind abstention while System One is deferred.

## Considered options

- OS-level sandboxing for Drone `bash` (Landlock/seccomp/network namespaces) or a pre-call tool gate: rejected for V1 because headless OMP has no interactive approval path and the added confinement machinery is not needed for the single-user core loop; documented residual, with the `ToolPolicy` seam preserved for later.
- Keeping `SSH_AUTH_SOCK` in the Drone environment: rejected; the host owns clone/fetch and forge delivery, so passing the SSH agent only widens credential reach.
- Proxying or patching OMP to suppress model catalog refresh: rejected; the pinned binary has no supported disable switch, so the path is accepted and enumerated instead of adding a network proxy.
- Tessik telemetry or opt-in diagnostics: rejected for V1; local-only with zero phone-home except the enumerated destinations.
- Relay terminating outer TLS or verifying GitHub webhooks itself: rejected; the relay stays opaque and the Hub holds the webhook secret, with only an opaque bounded raw queue at the relay.
- Authenticating the per-card loopback listener with the View session or a custom scheme only: rejected; stock browsers cannot register the custom scheme, and no-secret card documents need no session, so exact `Host`, no CORS, a 256-bit path token, and short lifetime suffice.
- Allowing SVG, fonts, audio/video, PDF, or card-scope asset paths in card bodies: rejected as parser/display surface without V1 need; raster inline images cover the card contract.
- Hosted System One/decision endpoints or shipping a local JEV client in V1: rejected; System One is deferred while the role and seam stay reserved.
- Plaintext key fallback or storing the relay credential in `config.toml`: rejected; keychain-only secrets with typed keychain errors.
