# Neural Lace iPhone app and connectivity

Tessik V1 ships a public App Store Neural Lace iPhone app as a read-and-decide View of one paired Hub. The phone speaks the ADR 0003 HTTP/WebSocket contract over pinned TLS 1.3 either directly on the private network or through the user's self-hosted relay, receives sealed HPKE push notifications through a project-operated APNs gateway, and is built and released by GitHub Actions rather than by users. This ADR refines ADR 0003's phone pairing and push details and consumes the Desktop and shared design decisions in ADR 0009.

## Scope and exclusions

- Neural Lace has three destinations: Cards, Activity, and Tasks.
- Cards shows one current open Card at a time with host chrome, sandboxed body, pager, Replies, evidence, and History; the Citizen can mark read, answer any Card action, reply, and keep draft and collected answers in memory/View cache. Effect-bearing actions execute through the same `answer_card` command on the Hub; a navigation-only effect such as `open_provider_settings` renders a plain "Finish on Desktop" result instead of navigating the phone.
- Activity is a read-only chronological, day-grouped plain-language feed over ADR 0006's visible event subset; every entry opens its Task or Card.
- Tasks is a read-only list filtered by Ready, Active, Blocked, and Closed plus a Task detail view with Overview, Timeline, and Cards. Task actions, Drone steering, and raw Drone transcripts are not exposed.
- Notifications fire only when a new open decision Card arrives. Notes, Activity lines, and routine progress never notify.
- Explicit V1 exclusions: Conversation view, raw Drone transcripts, Drone dispatch/steer/cancel, Task create/edit/settle/cancel, Project/provider/GitHub/relay management, webhook configuration, widgets and Live Activities, App Intents and shortcuts, voice input, multi-Hub pairing, browser View, and swipe/quick-decide gestures.
- The phone manages only its own notification permission, pairing (Forget), and pairing through Desktop. One Hub is paired per phone in V1; multi-Hub pin management is a later decision.
- Swipe/quick-decide and Android are deferred. Contract, tokens, messages, push envelope, and gateway API stay platform-neutral so a later Android app can add a platform token type and FCM at the gateway without changing the Hub protocol.

## Distribution, iOS floor, and architecture

- The official Neural Lace app is published on the public App Store under the project's paid Apple Developer team; users never build or sign it themselves. V1 is iOS only; Android has its own future ADR for Play Store signing, CI, and UI.
- Minimum OS is iOS 17 (CryptoKit HPKE floor), Swift 6, SwiftUI with Observation, and no third-party dependencies.
- Targets are `NeuralLace` app, `NeuralLaceKit` module/package (HTTP/WS client, auth and session, pairing, HPKE sealing, disposable cache, card bridge host), and `NeuralLaceNotificationService` extension, alongside generated `TessikContract` and `TessikDesign` modules emitted by `xtask gen` from the shared contract, design tokens, and message catalog.
- Networking is URLSession for HTTP and `URLSessionWebSocketTask` for the authenticated WebSocket with a pinned-trust delegate that accepts only the paired Hub key; `NWBrowser` discovers the `_tessik._tcp` Bonjour service. The transport is shared by direct and relayed connections, and only the dial target changes.
- Card rendering uses the ADR 0006 iOS host unchanged: one non-persistent `WKWebView` per shown Card, `WKURLSchemeHandler`, native script hashing, strict CSP, the shared bridge runtime, 8-frame cap, held-until-shown activation, and watchdog Retry.
- GitHub Actions macOS runners build and test every PR, including generated contract/token/message drift checks. A tagged or manually dispatched release workflow archives and signs the app with App Store distribution credentials stored in a protected GitHub Environment and uploads to App Store Connect/TestFlight with an App Store Connect API key.
- TestFlight upload is automatic; App Store submission and rollout remain a manual gated step in App Store Connect. Version comes from the release tag and build number from the workflow run.

## Direct connection, relay, and push gateway

- One protocol has two dial targets: direct on the same private network, then the self-hosted relay when direct fails. No ICE/STUN hole-punching, router port mapping, or Tailscale in V1.
- The paired TLS 1.3 listener binds loopback plus one chosen private address on the configured port and never a wildcard address. Bonjour announcements carry no key or secret; the phone races saved and discovered candidates with short timeouts and keeps only addresses that answer with the paired Hub key.
- The direct path uses TLS 1.3 with the Hub's SPKI/raw key pinned, not a CA or certificate bytes; the phone validates the pin before sending a pairing code or auth challenge. `Info.plist` declares local-network usage and `_tessik._tcp`; a denied or delayed local-network prompt retries instead of failing the pairing.
- The user self-hosted `tessik-relay` binary owns three jobs: SNI-routed TLS pass-through tunnel from `<hubId>.<relay-domain>` to the Hub's outbound connection, a bounded sealed-push mailbox, and the authenticated GitHub webhook ingress queue. Relay state is bounded SQLite (0600); the relay never terminates inner TLS, never holds Record data, and never sees card plaintext.
- Because the public App Store app is signed by the project's Apple Developer team, a user relay cannot hold the APNs provider key. The project operates a small `tessik-push` gateway that holds the project's APNs `.p8`, validates grants, rate-limits, enforces the APNs 4 KiB payload budget, and calls APNs.
- The phone registers its APNs token and environment with the push gateway and receives a short-lived signed grant delivered only to the token owner (background push); the grant is bound to token and environment. The phone sends `{gatewayUrl, token, environment, grant, expiresAt}` to the Hub in a typed device-push registration command, and the Hub stores it on the Device row.
- The Hub posts `{token, environment, grant, sealed}` to the gateway's `/v1/push`. The gateway stores no mailbox, no card plaintext, and no account; it sees only device tokens, grants, ciphertext, sizes, and timing. The gateway URL comes from the app build and registration, so forks can point at their own gateway.
- When notifications are disabled or the phone Forgets its pairing, the phone clears its registration with the Hub so the Hub stops sending. A permanent APNs rejection (for example unregistered token or refused grant) drops the token/grant and asks the phone to re-register; no blind retry loop. Temporary APNs errors back off.
- Webhook ingress route paths and signatures belong to TES-17; the relay provides the authenticated queue and delivery to the Hub.

## Pairing, approval, and revocation

- Pairing starts in Desktop Settings > Devices, never a browser UI. Desktop shows a QR code and a copyable `tessik://pair?v=1&hub=<pin>&name=<hub>&relay=<url>&hid=<id>#c=<code>` link, with optional direct address hints; the one-time code lives in the URL fragment.
- The pairing code is 128-bit random, expires in 10 minutes, is single-use, stored as SHA-256, compared in constant time, and spent before a pending pairing exists. The phone verifies the Hub pin before sending anything and aborts on mismatch without sending the code.
- `POST /pair` verifies and spends the code, creates a pending pairing, and returns `{pairingId, pairingToken, expiresAt}`. Desktop Settings > Devices receives a `device_pairing_requested` event with the device name/model and must Allow or Deny; the phone polls the pair-status endpoint with its one-time pairing token until it receives `{deviceId, hubId, hubName}`, a denial, or expiry. No device row is usable before Allow.
- After approval, the phone uses ADR 0003's signed challenge flow; session tokens stay in memory for 12 hours and are never persisted.
- Revoking a Device in Desktop Settings > Devices is immediate and authoritative: mark it revoked, close active WebSockets, reject new challenges and commands, clear push registration, revoke relay mailbox grants/tokens, and stop sends. Relay mailbox state is cleaned by the relay; the Hub retains the revoked Device row for audit.
- Phone Forget clears its local Hub pin, device keys, cache, and mailbox token and asks the Hub to revoke if reachable; Desktop revocation remains the fallback when the Hub is unreachable. No sealed forget message is added in V1.
- Desktop Settings > Devices is also the entry point for relay connection status/configuration, alongside the paired device list and revocation controls. Exact secret storage for the Hub relay credential is owned by TES-19.

## Sealing, keys, and push flow

- Notification envelopes use HPKE Auth mode (RFC 9180), not the symmetric AES-GCM fallback, with cipher suite `P256_SHA256_AES_GCM_256`.
- The phone has a P-256 device identity signing key and a separate P-256 HPKE sealing recipient key, both in the Secure Enclave where available and otherwise in Keychain with `kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly`, shared with the notification extension through a Keychain access group. The Hub's static HPKE auth keypair stays in Hub-local keystore/0600 storage and is never given to the relay or gateway.
- The phone stores only the Hub pin/id, its device id, and its device keys; it carries no provider, GitHub, Curved, or relay secrets.
- Each envelope carries a version/suite header and uses a fresh ephemeral sender key, with AAD binding `{version, suite, deviceId, seq, kind, createdAt, expiresAt}`. The recipient rejects expired, future-skewed, replayed, or duplicate `(deviceId, seq)` envelopes. The version/suite byte allows rotation and later post-quantum suites.
- An alert push carries a generic `aps.alert` with `mutable-content: 1` plus a `sealed` HPKE envelope with bounded title/body/cardId/seq sized to stay under 4096 bytes total. The Notification Service Extension decrypts and rewrites title/body; on failure the notification shows the fallback "A card is ready". Tapping opens that Card and triggers full Hub catch-up.
- Background pushes are limited to withdrawal/read/catch-up hints with `content-available: 1`, `apns-push-type: background`, `apns-priority: 5`, and `apns-expiration: 0`; they are coalesced and best-effort and are never a data transport. Notes and progress never send alerts.
- The relay mailbox holds bounded, expiring, opaque sealed envelopes (64 envelopes / 256 KiB per device / 7-day TTL), keyed by device and seq/card id, and deletes them on phone ack or expiry. The mailbox is a hint/notification queue, not a second record.
- APNs uses token-based ES256 JWTs with the `.p8` key, refreshed every 20 to 60 minutes; push types and priorities match payloads, dead tokens/grants are dropped, and 429/5xx responses back off without retrying permanent refusals.

## Offline, catch-up, and cache

- Catch-up follows ADR 0003's durable event model, not TES-5's per-run epoch journal: the phone fetches a snapshot, opens `/ws`, sends `hello` with `{recordId, afterSeq}`, and replays events or resyncs on a missing `recordId`, invalid cursor, gap, or unknown schema.
- The phone may persist a disposable cache of its last `Snapshot` plus `{recordId, seq}` for startup speed and offline last-known display. It never answers a command or resolves a Card from cache; the cache clears on `recordId`/schema mismatch or resync, and every write is an idempotent UUIDv7 `commandId` command sent to the Hub.
- Incoming push and mailbox envelopes are hints and notifications only; opening or foregrounding always catches up from the Hub, and duplicate envelopes are ignored by device/seq/card id.
- A Card becomes read only when displayed while the app is active; read state remains global and quiet per ADR 0006.

## Interfaces and consequences

- `tessik-contract` adds the pairing pending/approval exchange and Pairing types, device push registration/clear commands and Device push fields, the HPKE envelope header and AAD primitives, the push/gateway request shapes, and fixtures for approval, denial, expiry, registration, clear, envelope variants, and validation failures.
- ADR 0003 is refined: pairing requires Desktop approval before returning device credentials, the paired TLS listener may bind loopback plus one private address, and phone push registration is a typed device command; existing auth, snapshot, event, resync, and error rules stay unchanged.
- ADR 0002's Device row stores the push gateway URL and push token/environment/grant/expiry refs; clearing a registration or revoking a Device clears them, and relay mailbox state stays outside `hub.db`.
- ADR 0001's workspace adds the `tessik-push` binary/crate for the project-operated APNs gateway alongside `tessik-relay`; the relay crate drops APNs dependencies.
- ADR 0009's generated `TessikContract`/`TessikDesign` and the ADR 0006 shared bridge runtime are consumed by the iOS targets; no Swift-side second wire schema or bridge implementation is created.
- The project push gateway is an enumerated outbound destination for TES-19's security posture. It preserves the no-account, local-first model because it holds no Record, mailbox, or plaintext, but it is a project-operated service that receives device tokens, grants, ciphertext, sizes, and timing.
- Tests cover: pairing code spend/constant-time/approval/denial/expiry, pin mismatch aborting before code send, immediate revocation, pinned TLS and relay/direct fallback, Bonjour candidate racing, HPKE RFC 9180 Rust/Swift round trips and replay/expiry rejection, notification extension decrypt/fallback, 4 KiB payload budget, mailbox caps/TTL/ack, gateway grant/rate-limit/APNs response handling with a mock APNs server, disposable cache resync and idempotent commands, iOS WKWebView containment/navigation refusal/watchdog, effect-bearing action dispatch and "Finish on Desktop", and CI signing/upload dry runs plus generated drift.

## Considered options

- User-built and user-signed iPhone app with the user's own APNs key: rejected because public App Store distribution should require no build or deployment by users.
- Publisher code signing with the user relay holding the APNs key: impossible; APNs keys belong to the team that signed the app.
- Publisher-hosted full relay or mailbox: rejected; it would centralize Record-adjacent infrastructure and violate the self-hosted relay boundary.
- A user-hosted relay that proxies APNs through a hidden shared key: rejected; it exposes the provider key outside the project's gateway and couples user infrastructure to APNs signing.
- Symmetric AES-256-GCM sealing or base-mode HPKE: rejected for the Auth-mode HPKE suite because the phone must authenticate envelopes as coming from its Hub.
- X25519/ChaCha20Poly software keys: rejected as the primary choice in favor of Secure Enclave P-256/AES-256-GCM, with the suite byte preserving future rotation.
- Per-run epoch journal and capped replay: rejected in favor of ADR 0003's never-pruned durable events and `recordId`/`seq` resync.
- Drag/swipe quick decide: rejected for V1 because 1 to 4 actions with danger/declines flags do not map cleanly to a swipe and decisions are consequential.
- Android, multi-Hub, widgets, shortcuts, and App Intents in V1: rejected to keep the first public release focused on one iOS View of one Hub.
- Automatic App Store submission after TestFlight upload: rejected; human approval gates public release while CI handles builds and TestFlight uploads.
