# Research: Phone pairing, remote connectivity, relay, and push

Resolved by a read-only research subagent on 2026-12-16 for ticket **TES-5** (feeds *Decide: Neural Lace iPhone app and connectivity*, TES-1). No application code was written.

Context sources: `/home/dietkyle/projects/tessik/docs/research/infinitary-product-brief.md` §4.5 (Phones), §7 (Multi-machine), §8 (Security, privacy, egress); prior art in `/home/dietkyle/projects/infinitary-apps/docs/phone-push.md`, `docs/devices.md`, `docs/connection.md`, `docs/ios.md`; primary Apple developer documentation and RFCs cited inline; crate versions from crates.io on 2026-12-16.

---

## 0. Recommendation (decision-ready)

1. **Two paths, one protocol.** The phone and the Hub speak exactly one protocol: **WebSocket over TLS 1.3 with a pinned Hub key** (phone pins the Hub's static key; Hub pins the device's static key). It runs
   - **direct** on the same LAN / private network (Bonjour discovery + saved addresses, loopback + one chosen private address, never wildcard), and
   - **through the relay** when away, as an **end-to-end TLS tunnel the relay cannot read** (the relay splices bytes; it never terminates the inner TLS). The phone reuses the same connection code; only the dial target changes.
   - `docs/research/infinitary-product-brief.md` §4.5, §7 already specifies the pinned TLS 1.3 WebSocket and numbered pushes as the contract; this research keeps that and adds the relay transport detail.
2. **Relay does three small jobs, self-hosted, single static Rust binary:** (a) an opaque byte tunnel from the phone to the Hub's outbound connection (routed by hub id/SNI), (b) a bounded **sealed-push mailbox** (ciphertext, seq, TTL only), (c) an **APNs sender** that validates a short-lived device grant and posts sealed payloads to Apple. The relay sees tokens, grants, ciphertext, sizes and timing — never card text, never sealing keys, never TLS plaintext. This matches `docs/research/infinitary-product-brief.md` §4.5/§8 and Infinitary's proven shape (`infinitary-apps/docs/phone-push.md`).
3. **NAT traversal:** do **not** build ICE/STUN/hole-punching in v1. Direct attempts are LAN/Bonjour, saved addresses, IPv6, optional hub-side UPnP/NAT-PMP/PCP port mapping (RFC 6886, RFC 6970), and the already-planned optional Tailscale fallback (`docs/research/infinitary-product-brief.md` §7). The user's own relay covers CGNAT and symmetric NAT universally. Reject third-party STUN/TURN/relay accounts.
4. **Sealing:** **HPKE (RFC 9180) in Auth mode** — sender-authenticated so the phone can prove a sealed envelope came from its Hub, and the phone's private key never leaves the phone. Cipher suite **X25519 / HKDF-SHA256 / ChaCha20Poly1305** (`Curve25519_SHA256_ChachaPoly` in CryptoKit; `hpke` crate `OpModeS::Auth`), or **P-256 / HKDF-SHA256 / AES-256-GCM** if the device key should live in the Secure Enclave. Fresh ephemeral sender key per envelope (forward secrecy across envelopes). Do **not** hand the Hub a symmetric sealing key as the primary design (PRODUCT's AES-256-GCM line can be the fallback interop shape); the Hub only needs the phone's *public* key. Defer post-quantum X-Wing to v2 behind an envelope version/suite byte.
5. **Pairing:** one-use, 10-minute QR/link carrying the pinned Hub public key, the Hub id/relay endpoint, optional direct addresses, and a 128-bit one-time `code` in the URL **fragment** (never sent to servers/logs). Phone connects (direct or through relay tunnel), verifies the pinned Hub key, sends `code` + device identity key; Hub checks `SHA-256(code)` constant-time, spends the code before replying, pins the device key, returns `{deviceId, hubName}`. Hub shows a confirmation row; revocation = Hub deletes the record + closes sockets + stops pushes, relay grants revoked; phone "Forget" drops pin/key.
6. **APNs from Rust:** `a2` 0.10 (token auth with `.p8`, HTTP/2, `NotificationOptions` with `apns_push_type`, `apns_expiration`, `apns_priority`, `apns_topic`, `apns_collapse_id`) or a ~300-line `h2` + `p256`/`jsonwebtoken` ES256 client. Payload limit **4096 bytes**; background push (`content-available: 1`, `apns-push-type: background`, `apns-priority: 5`) is best-effort, coalesced (newest only), throttled (~2–3/hour), discarded on force-quit, and gives **30 s** of execution. Never treat push as a data transport: push is a hint or a sealed notification envelope; catch-up is numbered or mailbox-based.
7. **Reconnection / catch-up:** per-listening-run random `epoch` + monotonically increasing `seq`; `hello`/`welcome` carries `{epoch, seq, oldest kept}`; cursor in journal range → replay, else reload snapshot; any gap → reload. The existing Infinitary journal shape (`docs/connection.md`: 4,096 pushes or 16 MiB cap, replaced pushes sent as empty numbered pushes, cursor = epoch+seq) is a good template.

---

## 1. Transport: direct vs relay

### 1.1 Direct path (LAN and private network)

- **TLS 1.3 only** (RFC 8446; TLS 1.3 removed static RSA and CBC; iOS/Network.framework and rustls both support TLS 1.3). WebSocket framing per RFC 6455.
- **Pinned Hub key, not a CA.** Hub generates a self-signed certificate/key pair (e.g., `rcgen` 0.14 on Rust) and the phone pins the **SPKI/raw public key hash**, not the certificate bytes, so a certificate renewal does not break pairing.
  - iOS: `URLSessionWebSocketTask` supports authentication via `URLSessionTaskDelegate`/`URLSessionDelegate` challenge handling ([Apple: URLSessionWebSocketTask](https://developer.apple.com/documentation/foundation/urlsessionwebsockettask)); or use `Network.framework` `NWConnection` + `NWProtocolTLS.Options`, whose `securityProtocolOptions` exposes the `sec_protocol_options_t` verify block ([Apple: NWProtocolTLS.Options](https://developer.apple.com/documentation/network/nwprotocoltls/options)).
  - Rust: `rustls` 0.23.49 with a custom `ServerCertVerifier` / SPKI pin (client side) and `tokio-tungstenite` 0.30 or `axum` 0.8 server side. `rustls` features include `aws-lc-rs`, `ring`, and `prefer-post-quantum` (hybrid X25519MLKEM768 handshake where both sides support it; same as Infinitary `docs/devices.md` line 120: X25519MLKEM768 with X25519 fallback).
- **Listen address discipline:** listen on loopback + one chosen private address, never `0.0.0.0`/`::` (`docs/research/infinitary-product-brief.md` §7; Infinitary `docs/connection.md`). One port on each address; `/connection` for the WebSocket and `/pair` for pairing (Infinitary uses port 47623, `CONNECTION_PORT`).
- **LAN discovery:** Bonjour/mDNS service (e.g., `_tessik._tcp`). On iOS this requires:
  - `NSLocalNetworkUsageDescription` and `NSBonjourServices` in `Info.plist`; first local-network access shows the user prompt (iOS 14+); a denied prompt can fail the first connection immediately, so use APIs that wait/retry (`NWBrowser`/`NWConnection` or `waitsForConnectivity`) ([Apple TN3179: Understanding local network privacy](https://developer.apple.com/documentation/technotes/tn3179-understanding-local-network-privacy)).
  - Custom multicast discovery (not Bonjour) needs the `com.apple.developer.networking.multicast` entitlement (TN3179). Prefer Bonjour.
  - The phone should try all saved addresses and candidate addresses in parallel, keeping only addresses that answer with the paired Hub key (same pattern as Infinitary `docs/ios.md` line 91 and `docs/devices.md` "Finding the home again": announcements carry no key and no secret; the pinned check authenticates).
- **iOS ATS:** `URLSession`/ATS applies to `URLSessionWebSocketTask`; a pinned self-signed certificate must be handled in the session delegate's authentication challenge (returning a credential after verifying the pin), or use `Network.framework` (not subject to ATS). Raw `Sockets`/Network.framework is the cleaner path if ATS fights the pin.

### 1.2 NAT traversal without third-party accounts

| Option | Needs third party? | Works through CGNAT/symmetric NAT? | Verdict for Tessik |
|---|---|---|---|
| LAN + Bonjour | No | n/a (same network) | Yes — primary when home |
| Saved addresses: LAN IP, `.local`, IPv6, user's own DDNS name | No (user's own DNS if DDNS) | Sometimes (IPv6 usually; IPv4 needs port forward) | Yes — opportunistic, always tried |
| Hub-side UPnP IGD / NAT-PMP / PCP port mapping (RFC 6886, RFC 6970) | No (router) | No (fails on CGNAT RFC 6598) | Optional nicety; never required |
| Tailscale `tsnet` helper | Yes, but the user's own tailnet (already in `docs/research/infinitary-product-brief.md` §7, off by default) | Yes | Optional transport fallback; forwards into same pinned TLS/admission path |
| User's own relay tunnel (this recommendation) | The user's own relay only | Yes (both sides dial out) | **Default away path** |
| ICE/STUN + hole punching (RFC 8445, RFC 5389) | Needs a STUN server (could be the relay); UDP/TCP punch | No on symmetric NAT/CGNAT; TCP punching unreliable | **Not v1.** High complexity; best-effort only; iOS suspension closes sockets anyway |
| Publisher-hosted push courier | Publisher holds APNs key | Yes | Conditional — only for signed-app distribution where the user cannot hold an APNs key (see §6.3) |

Deployment reality: the Hub is a home computer behind a NAT and the iPhone is on cellular CGNAT; only the relay (or Tailscale) makes "from anywhere" deterministic. Trying a direct dial first (with a short timeout, e.g. 2–4 s per candidate) then falling back to the relay is the right UX.

### 1.3 Relay tunnel (end-to-end, unreadable)

Two viable shapes:

- **A. SNI-routed opaque byte splice (recommended).** Hub keeps an outbound TLS connection to the relay (`hub.<relay-domain>` or `relay:443` with an auth frame naming `<hubId>`); phone dials `<hubId>.<relay-domain>:443` (wildcard DNS `*.<relay-domain>` → relay). Relay reads the TLS ClientHello SNI, looks up the waiting Hub tunnel, and splices TCP bytes. TLS 1.3 is **end-to-end phone↔Hub**; the relay can never decrypt. The phone and Hub reuse the exact same pinned TLS WebSocket code for direct and relayed connections. Certificate on the wire is the Hub's self-signed cert (phone pins key, so name mismatch is overridden in the trust callback; SNI is only routing metadata). Relay sees: hub id, SNI, timing, byte counts.
  - Simpler variant if per-hub DNS names are awkward: a fixed relay hostname plus one fixed route selected by an HTTP `CONNECT`-style or WebSocket preamble **inside** the outer TLS the relay terminates — but then the relay sees outer plaintext; to stay unreadable you would need an inner TLS/Noise/HPKE session between phone and Hub. More crypto code and more risk. Prefer SNI splice.
- **B. Relay-terminated outer TLS + WebSocket frame splice with an inner end-to-end layer.** Works if the relay must be a normal HTTPS service (e.g., shared hosting), but requires a custom inner session protocol (Noise `snow` 0.10 or HPKE-framed session), extra Swift implementation, and careful nonce/order handling. Not recommended when the relay is already user-hosted.

**Relay tunnel behavior:** bounded frame/buffer sizes, idle timeouts, one device per tunnel, no queuing of tunnel bytes when either side is offline (phone shows last cached state; mailbox handles pushes). The Hub's tunnel reconnect uses exponential backoff + jitter.

### 1.4 Sealed push mailbox (when the app is closed)

The relay stores only sealed envelopes for a device: `{seq?, sealed: base64url(nonce||ct||tag), created_at, expires_at}`; capped count/bytes (e.g., 64 envelopes / 256 KB per device, TTL 7 days) and deleted on phone ack or expiry. The phone authenticates with a per-device mailbox token issued at `/v1/register`. The Hub authenticates with a per-hub token registered at pairing. The mailbox is **not** a second record: it is a bounded, expiring, opaque delivery queue; the Hub remains the only record-holder.

---

## 2. Pairing flow

### 2.1 Link/QR contents

Example: `tessik://pair?v=1&hub=<base64url(32-byte Ed25519 or X25519/P-256 pubkey)>&name=<hub name>&relay=<https://relay.example>&hid=<hubId>#c=<base64url(16–32 random bytes)>`

- `hub` = pinned Hub identity public key (the trust anchor; everything else is a hint).
- `relay`/`hid` = relay endpoint + routing id (optional; absent = LAN only).
- Optional direct candidate hints (`addrs`), never required; only the pin authenticates.
- `#c=` = one-time pairing secret in the **fragment** so it is not sent to a relay/web server, not logged, not in Referer. Custom scheme opening requires the app installed; also show a copyable link (Infinitary offers Scan code / Paste link / Join by address, `docs/ios.md`).
- Hub stores `sha256(code)`, expiry (10 min), single-use flag, and allowed kind (`view`/phone only, never a work computer). Infinitary: link code works once for ten minutes; `/pair` spends the link before writing the answer (`infinitary-apps/docs/devices.md` lines 165–201).

### 2.2 Exchange

1. Phone generates a **device identity key** (recommended: `SecureEnclave.P256.Signing.PrivateKey` for proof-of-possession; or a software X25519/Ed25519 key stored in Keychain with `kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly`; note Secure Enclave only supports P-256, so a Secure-Enclave key changes the HPKE suite to `P256_SHA256_AES_GCM_256`). It also generates (or derives) its **sealing keypair** for HPKE.
2. Phone dials Hub: parallel direct candidates (LAN/saved) with short timeouts, else relay tunnel; completes pinned TLS 1.3; verifies the Hub key equals the QR's `hub` pin; aborts on mismatch without sending the code (Infinitary: "A wrong pin ends the attempt without sending the invitation").
3. `POST /pair` with `{code, kind:"phone", name:"<device name>", system:"ios", deviceKey, sealPublicKey}`. Hub refuses unknown origin/method/oversize body; checks code hash constant-time, unexpired, unused and kind-allowed; **spends the code before replying**; records device id, device key pin, sealing public key, ability (phone = view only: read cards/board/activity, answer cards, never run work — `docs/research/infinitary-product-brief.md` §4.5, §7).
4. Hub answers `{deviceId, hubName}`; optional human confirmation on Hub (name/model + "Allow") when someone is present. Auto-approve within TTL is acceptable for the one-use QR model; confirmation is a low-cost safeguard against a photographed QR.
5. Phone stores: hub pin, hub id, relay endpoint, device id + device key, Hub sealing public key. Hub stores: device id, device keys, name, paired-at. A build without Secure Enclave-exclusive keys should handle restore/reinstall as "unknown device → pair again".
6. Notifications are asked **once** after the first welcome (`UNUserNotificationCenter.requestAuthorization` → `registerForRemoteNotifications()`); the phone gets an APNs device token in `application(_:didRegisterForRemoteNotificationsWithDeviceToken:)` — never cache APNs tokens permanently; they change on restore/reinstall/new device ([Apple: Registering your app with APNs](https://developer.apple.com/documentation/usernotifications/registering-your-app-with-apns)).

### 2.3 Pairing over relay when away

The Hub normally keeps its outbound tunnel to the relay open, so a phone scanning the QR can reach the Hub through the tunnel even off-LAN. If the Hub is offline, pairing fails cleanly (link stays valid until TTL) — no hosted fallback.

### 2.4 Revocation and rotation

- **Remove device on Hub:** delete its record, close its socket in the same call (Infinitary `docs/connection.md` line 63), delete its push registration, tell the relay to revoke its grants/mailbox token, stop sending. Subsequent connections are 401.
- **Phone "Forget":** delete pin/key/device id, unregister token/relay mailbox, ask Hub (if reachable, else sealed "forget" letter via relay mailbox) to drop the device.
- **Hub key rotation:** new pairing (or a pin-rollover list signed by the old key); rotation is rare.
- **Device key rotation / loss:** new pairing; old device record removed.
- **Relay grants:** short-lived signed grant (e.g., 30 days: token + environment + expiry, relay signature), refreshed by phone re-registering; Infinitary uses exactly this and sends the grant to the phone as a background push so only the token owner can hand it to the Hub (`docs/phone-push.md` "What the phone hands its computer"). Grant refusal (403/410) → Hub forgets registration; phone re-registers on next welcome/foreground.

---

## 3. Sealing crypto

### 3.1 Recommended: HPKE Auth mode (RFC 9180)

- **Scheme:** HPKE sender-authenticated mode (Auth), `SetupAuth` / `Seal` / `Export` per RFC 9180. Hub has a static HPKE identity keypair (its auth key); phone has a static recipient keypair. Every sealed envelope is `enc || ciphertext`, with `info` binding the phone's device id/version and AAD binding `{version, deviceId, seq, kind, created_at, expires_at}` so the relay cannot replay/reorder/swap envelopes across devices.
- **Cipher suite:** **DHKEM(X25519, HKDF-SHA256) / HKDF-SHA256 / ChaCha20Poly1305** — CryptoKit name `HPKE.Ciphersuite.Curve25519_SHA256_ChachaPoly` ([Apple: HPKE.Ciphersuite](https://developer.apple.com/documentation/cryptokit/hpke/ciphersuite)), Rust `hpke` 0.15.3 `kem::X25519HkdfSha256`, `kdf::HkdfSha256`, `aead::ChaCha20Poly1305`, `OpModeS::Auth`.
  - Or **P-256 / HKDF-SHA256 / AES-256-GCM** (`P256_SHA256_AES_GCM_256`) if the phone device key lives in the Secure Enclave (Secure Enclave supports P-256 only).
  - CryptoKit HPKE is available iOS 17 / iPadOS 17 / macOS 14 and supports authenticated sender (`HPKE.Sender(recipientKey:ciphersuite:info:authenticatedBy:)`) and authenticated recipient (`HPKE.Recipient(privateKey:ciphersuite:info:encapsulatedKey:authenticatedBy:)`) ([Apple: HPKE.Sender](https://developer.apple.com/documentation/cryptokit/hpke/sender), [HPKE.Recipient](https://developer.apple.com/documentation/cryptokit/hpke/recipient)).
  - Why Auth mode: the relay (or anyone who learns the phone's public key) cannot forge a "card ready" notification that decrypts on the phone; only the Hub's static auth key can produce a valid envelope. Base mode only authenticates the recipient; the phone could not tell a Hub envelope from a relay-injected one.
  - Why fresh `enc` per envelope: each seal uses an ephemeral sender key, giving forward secrecy across envelopes; no nonce-reuse management on the hub beyond per-envelope randomness. (With a single static-static DH and AES-GCM you would need a strict nonce counter per key; avoid that failure mode.)
- **Key custody:** phone private key in Keychain (`kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly`) or Secure Enclave, shared with the Notification Service Extension through a keychain access group (Infinitary `docs/ios.md` lines 1006–1008); Hub's auth private key in the Hub's OS keystore/0600 file. Relay gets neither key, only `enc||ct`; the Hub stores the phone's public key only.
- **Version byte/suite id** in the envelope header (`v`, `suite`) so the scheme can rotate and later add X-Wing.
- **Interop test:** commit RFC 9180 test vectors and a Rust↔Swift round-trip fixture (a Swift-sealed and Rust-opened envelope and vice versa). Both implement RFC 9180, but interop must be proven in CI, not assumed.

### 3.2 Simpler fallback (Infinitary-proven shape)

docs/research/infinitary-product-brief.md §4.5 says "the home seals a card under the phone's key (AES-256-GCM)". Infinitary's implementation: phone generates 32 random bytes per computer and hands them to the Hub over the paired connection (`key` in the push registration); Hub seals JSON `{v,kind,cardId,title,body,push,glance}` with AES-256-GCM, random 12-byte nonce, base64url(`nonce||ct||tag`); phone decrypts in the notification service extension; fallback text "A card is ready" if it cannot open (`infinitary-apps/docs/phone-push.md` "What is sealed", "What the relay receives"). This works and is simple. Tradeoffs vs HPKE Auth: the Hub holds the decryption key (fine for the Hub, which has the records, but worse if a Hub backup or push record leaks), no sender authentication, and nonce uniqueness must be guaranteed. Use it only if HPKE interoperability is deferred; keep the same envelope/mailbox/relay contract so the switch is a header+suite change.

### 3.3 Post-quantum (later)

- CryptoKit now exposes `XWingMLKEM768X25519_SHA256_AES_GCM_256` and ML-KEM/ML-DSA (`Enhancing your app's privacy and security with quantum-secure workflows`); Rust `hpke` 0.15 has `kem::XWing` and ML-KEM hybrids.
- Do not ship PQ sealing in v1: CryptoKit HPKE has no predefined X-Wing **Auth** suite (the listed PQ suite is base mode), and interop between draft-era X-Wing implementations must be validated with test vectors. TLS 1.3 with `rustls` `prefer-post-quantum` (X25519MLKEM768) already gives hybrid PQ on the transport where both ends support it (see Infinitary `docs/devices.md` line 120). Leave the envelope `suite` field for X-Wing later.

### 3.4 Other crypto notes

- Pairing code: 128–256 bits random, stored as SHA-256 on the Hub, compared constant-time, single-use, 10 min TTL. A QR with a 128-bit secret does not need PAKE (SPAKE2 RFC 9382 / OPAQUE RFC 9807); PAKE is only needed if you replace the QR secret with a short human-typed code. Do not use a short code (Infinitary pairs by QR/link/address, not typed codes).
- Authenticate the Hub's pairing response under the pinned TLS channel; the pin is the trust anchor.
- Use `zeroize`/`secrecy` in Rust for keys; never log sealed/plain payloads, tokens, codes, or keys. Relay logs: status + error kind only (Infinitary: "never a card's words").

---

## 4. iOS background constraints (what Apple actually allows)

Primary sources: [Pushing background updates to your app](https://developer.apple.com/documentation/usernotifications/pushing-background-updates-to-your-app), [Generating a remote notification](https://developer.apple.com/documentation/usernotifications/generating-a-remote-notification), [Modifying content in newly delivered notifications](https://developer.apple.com/documentation/usernotifications/modifying-content-in-newly-delivered-notifications), [About the background execution sequence](https://developer.apple.com/documentation/uikit/about-the-background-execution-sequence), [Extending your app's background execution time](https://developer.apple.com/documentation/uikit/extending-your-app-s-background-execution-time), [Background Tasks](https://developer.apple.com/documentation/backgroundtasks).

- **Suspension kills the WebSocket.** Moving to background: the system calls `applicationDidEnterBackground`, snapshots, and "may be suspended again" within about five seconds; `beginBackgroundTask` extends execution only briefly (system-determined, historically ~30 s, and the system terminates the app if it overruns). There is no supported API to keep a TCP/TLS WebSocket open while suspended for a normal app. Keep the connection during the background window and reconnect on foreground/push wake (Infinitary `docs/ios.md` line 182). `URLSessionWebSocketTask` is a foreground-lifetime task; background `URLSession` exists for upload/download tasks, not a persistent socket.
- **PushKit VoIP is not usable** for data sync: since iOS 13 SDK, PushKit requires CallKit and a real call UI; otherwise the app is terminated and you "cannot use PushKit" ([Apple: Responding to VoIP Notifications from PushKit](https://developer.apple.com/documentation/pushkit/responding-to-voip-notifications-from-pushkit)). Do not use `voip` push type or silent audio to stay alive.
- **Background push (`content-available: 1`)** wakes the app in the background for **30 seconds**; system treats it as **low priority**, **does not guarantee delivery**, **throttles** if excessive ("don't try to send more than two or three per hour"); if a new background push arrives the system **discards the older one and holds only the newest**; force-quit discards held notifications; launching the app delivers the held one. Payload `aps` must contain only `content-available` (plus custom keys outside `aps`), headers `apns-push-type: background`, `apns-priority: 5` (10 is an error). Requires Background Modes → Remote notifications (`UIBackgroundModes` includes `remote-notification`).
- **Alert push with `mutable-content: 1` + Notification Service Extension** is the way to show decrypted card text while the app is closed: the extension receives the payload, has ~30 s (`serviceExtensionTimeWillExpire`) to decrypt and rewrite title/body, and the system shows the original content if the handler is not called ([Modifying content...](https://developer.apple.com/documentation/usernotifications/modifying-content-in-newly-delivered-notifications)). The extension only runs for alert pushes (not silent, not badge/sound-only). Keep the extension tiny and link only the sealing library (Infinitary `docs/ios.md` lines 1018–1019) to stay inside the extension's memory/time budget.
- **Widgets/Live Activity** have their own push types (`widgets` with topic suffix `.push-type.widgets`, `liveactivity` with `push-type.liveactivity`) ([Sending notification requests to APNs](https://developer.apple.com/documentation/usernotifications/sending-notification-requests-to-apns)); optional later for the home-screen widget exception.
- **BGTaskScheduler / BGAppRefreshTask** is discretionary and not a push wake-up substitute; it can do periodic catch-up but not low-latency delivery.
- **Notification permission** must be requested; without it alerts show nothing and the extension is not invoked. Respect the user turning notifications off: phone hands a null push registration to the Hub so it stops sending (Infinitary `docs/phone-push.md`).
- **App force-quit** disables background/silent pushes (and held ones are dropped); alert pushes still display via the extension. Design for "phone opens → full numbered catch-up" as the ground truth.

---

## 5. Push protocol: numbered pushes, catch-up, notifications

- **Journal and numbering** (from Infinitary `docs/connection.md` lines 133–155, a proven shape):
  - One journal per listening run: random `epoch`, `seq` from 1, keep newest 4,096 pushes or 16 MiB frames, whichever is smaller; keep newest push even if over.
  - `welcome`: `{epoch, seq (newest), oldestKept, ...}`.
  - Device `hello` carries its cursor `{epoch, seq}`; if cursor is this epoch and within `[oldest-1, newest]` → replay missed pushes in order then live; anything else → `reload` (re-read snapshots).
  - A skipped `seq` detected by the phone → reconnect and reload (Infinitary `docs/connection.md` line 149; `ReadOnlySession.swift`).
  - A whole-list push supersedes older pushes; replaced pushes go as empty numbered pushes (`inf:replaced`) so numbering stays dense. Or design snapshots as idempotent per-channel state plus a durable cursor.
  - `catchUpLog` on the Hub: log whether phone replayed/reloaded, duration, route class (same network / private network / relay / other), never the address — makes slow catch-up debuggable.
- **Push notification content:** keep card text out of APNs in cleartext. Two payload shapes:
  1. **Sealed alert:** `{"aps":{"alert":{"title":"A card is ready"},"mutable-content":1,"sound":"default"},"v":1,"sealed":"<base64url>"}` — extension opens with HPKE Auth, replaces title/body; if open fails, shows fallback "A card is ready". Size budget: Apple's limit is **4096 bytes total** for non-VoIP (5120 VoIP); Infinitary budgets title ≤200 chars, body ≤600 chars cut at a word so a 3-byte-character title plus card id fits under 4096 bytes (`docs/phone-push.md` "What is sealed"). Trim/field-limit at the seal site.
  2. **Silent wake/withdraw:** `{"aps":{"content-available":1},"sealed":"..."}` with `apns-push-type: background`, `apns-priority: 5`, `apns-expiration: 0` (never stored in place of an alert push). Used to remove notifications after a card was seen/closed ("withdrawals"), or to hint a new seq. Infinitary spaces withdrawals ≥20 min per phone (max 3/hour), first at once.
- **APNs headers:** `apns-topic` = app bundle id (required with token auth); `apns-push-type` accurately reflects payload (mismatch can delay/drop); `apns-priority` (`10` immediate alert, `5` power-aware / required for background, `1` avoid waking device); `apns-expiration` (0 = deliver once, no storage; nonzero = APNs may store up to 30 days; background pushes should be short-lived); `apns-collapse-id` ≤64 bytes (merges multiple notifications; optional); `apns-id` UUID for correlation (generate one per push; log it).
- **APNs semantics to design around:** APNs is best-effort and may reorder; APNs stores only **one** notification per bundle ID per device (usually the latest; bursts may group `priority 5`/`1`); throttling/delays possible; `BadDeviceToken`, `DeviceTokenNotForTopic`, `Forbidden`, `ExpiredToken`, `Unregistered`, `PayloadTooLarge` must not be retried; `TooManyRequests` retry with delay; 5XX retry after ≥15 min; 410 is "not an error condition" but means the token is dead ([Handling notification responses from APNs](https://developer.apple.com/documentation/usernotifications/handling-notification-responses-from-apns)). Do not retry a skipped card — it stays on stage / in the mailbox.
- **Hub-side coalescing:** don't send a push per event while the phone is offline; one pending push per device with a dirty flag; mark notifications read/withdrawn on return. Keep the relay mailbox as the bounded fallback for what push couldn't carry.
- **Relay mailbox sync:** on push wake/foreground, phone authenticates to relay mailbox, fetches pending sealed envelopes since its cursor, acks them; if direct/relayed Hub session is reachable, the phone instead catches up via the numbered session and tells the relay to drop stale mailbox entries. Two independent catch-up sources converge because both are keyed by the same seq/epoch and sealed envelopes carry seq in AAD.

---

## 6. APNs integration from Rust

### 6.1 Provider token (JWT)

- Token-based auth with an APNs `.p8` signing key: header `{alg:"ES256", kid:"<10-char Key ID>"}`, claims `{iss:"<Team ID>", iat:<epoch seconds>}`; sent as `authorization: bearer <JWT>` ([Apple: Establishing a token-based connection to APNs](https://developer.apple.com/documentation/usernotifications/establishing-a-token-based-connection-to-apns)).
- APNs rejects tokens whose `iat` is more than **1 hour** old (`ExpiredProviderToken`, 403); refresh **no more than once per 20 minutes and no less than once per 60 minutes**; reusing the same new token more than once per 20 minutes on one connection is an error. Cache the JWT and refresh on a timer.
- Team-scoped vs topic-scoped keys: keys are environment-restricted (Sandbox/Production) now; keep separate keys per environment in config.
- Transport: **HTTP/2 over TLS 1.2+** to `api.push.apple.com:443` (production) or `api.sandbox.push.apple.com:443` (development); `POST /3/device/<hex token>`; `apns-topic` required; reuse connections; handle `GOAWAY` JSON `reason`; if key revoked, close and reopen connections; HPACK encoding recommendations are in the sending doc (literal-without-index for `:path`/`authorization`) ([Apple: Sending notification requests to APNs](https://developer.apple.com/documentation/usernotifications/sending-notification-requests-to-apns)).
- Device token: forwarded by the app as lowercase hex; don't assume a size; production vs development token environments differ.

### 6.2 Rust crates

| Crate | Version (2026-12-16) | Use |
|---|---|---|
| `a2` | 0.10.0 | Async APNs client: certificate or token auth (`.p8` + key id + team id), HTTP/2, `DefaultNotificationBuilder` with custom Serde data, `set_content_available()`, `NotificationOptions { apns_id, apns_push_type, apns_expiration, apns_priority, apns_topic, apns_collapse_id }`, `PushType` (`Alert`, `Background`, …), `Priority` (`High`/`Low`), `CollapseId` (≤64 bytes), verified in `a2-0.10.0/src/request/notification/options.rs`; `Client::token(...)`, `ClientConfig`, `Endpoint`. Small ecosystem (340k downloads) — wrap it behind our own `ApnsSender` trait. |
| `h2` 0.4.21 + `tokio-rustls` 0.26.6 + `rustls` 0.23.49 + `webpki-roots` 1.0.12 | current | Alternative if `a2` lacks a needed header or we want one TLS stack: build the HTTP/2 POST ourselves (~300 lines), reuse the Hub's rustls config. |
| `p256` 0.14.0 (+ `jsonwebtoken` 12.0.0 or hand-rolled ES256 via `p256::ecdsa`) | current | ES256 JWT signing from the `.p8` PKCS#8 key; or `ring` 0.17 ECDSA. |
| `base64` 0.23.1, `serde_json` 1.0.157, `time`/`std::time` | current | Encodings, JSON, `iat`/`expiration`. |

Recommendation: abstract `ApnsSender { async fn send(&self, ...) -> ApnsOutcome }`; implement with `a2` first, keep the `h2` fallback in mind. Write a mock APNs server in tests (status codes 200/400/410/429/503) and verify JWT `iat`/`kid`/`iss` without network.

### 6.3 The APNs key ownership problem (important)

Push to a given iPhone app works only with an APNs provider key belonging to the Apple Developer team that signed that app. A self-hosted relay can send pushes only if it is configured with that team's `.p8` key. Consequences:

- **True self-hosted (recommended for Tessik):** the iPhone app is built/signed with the user's own Apple Developer team (local-first, self-built orientation), the user generates their own APNs key, and their relay binary (on their VPS/home box) holds it. The Hub never needs the APNs key: the phone asks the relay `/v1/register` and gets a relay-signed **grant** (token+environment+expiry) via a background push; the phone hands `{token, environment, grant, sealingPublicKey}` to the Hub at welcome; the Hub posts `{token, environment, grant, sealed}` to relay `/v1/push`; the relay checks the grant and calls APNs. This is exactly Infinitary's contract (`infinitary-apps/docs/phone-push.md` "What the phone hands its computer", "What the relay receives"), including response mapping 204/410/403/429/503/502.
- **If a publisher-signed App Store build is distributed** with the publisher's team key, a user cannot self-host the APNs sender unless the publisher shares its `.p8` key (don't). Then either the publisher runs a thin push courier (holding the key; sees only token/grant/ciphertext/timing, matching `docs/research/infinitary-product-brief.md` §8's outbound list) while the user's own relay/mailbox handles tunnel+queue, or the app is self-signed by the user. Decide at the "iPhone app distribution" decision; note it in the relay spec now so the relay splits cleanly into `mailbox+tunnel` (user-hosted) and `apns-sender` (key holder) if needed.
- Never embed the `.p8` key in the desktop app or the iPhone app; relay holds it `0600`/secret store; rotation requires a new key from the Apple developer account and restarting the relay's APNs connections.

---

## 7. Self-hosted relay shape

A single Rust binary (or two subcommands) with no hosted dependency:

- **Stack:** `tokio` 1.54, `axum` 0.8 (or `hyper`), `tokio-tungstenite` 0.30 for the tunnel if WS-framed, `rustls` 0.23 + `tokio-rustls` 0.26 (or terminate outer TLS at Caddy/nginx via ACME on the user's own domain), `rusqlite` 0.44 or `sqlx` 0.9 for mailbox/tokens (SQLite file, 0600), `a2`/`h2` for APNs, `serde_json`, `tower-http` 0.7 for rate limiting/body caps, `zeroize`/`secrecy`.
- **Config:** `relay.domain` (for wildcard `<hubId>.<domain>` DNS), listen ports, hub public keys/tokens (registered from pairing link or a one-time relay enrollment token), APNs `.p8` path + key id + team id + bundle id, environment (production/sandbox), mailbox caps/TTL, rate limits.
- **Endpoints:**
  - Tunnel: SNI-routed TLS pass-through on `:443` (or `:8443`); Hub outbound tunnel authenticated at TLS/HTTP level (`/v1/hub`, bearer hub token; or SNI/mTLS); phone `/<connection>` dials `<hubId>.<domain>` and is spliced to the Hub; idle timeout; max concurrent tunnels; no payload inspection.
  - `POST /v1/register` — phone sends `{token, environment}`; relay validates token shape, records registration, issues a grant (signed, expiring, bound to token+environment) and sends it to the phone **as a background push** (202, grant never in the HTTP answer — Infinitary's rule so only the token owner can hand it to a Hub); if no APNs key configured, 503.
  - `POST /v1/push` — Hub sends `{token, environment, grant, sealed}`; relay validates grant, size-caps (ensure payload fits 4096 bytes after APNs wrapper), rate-limits per device/hub, calls APNs with alert (`mutable-content:1`) or background (`content-available:1`, `priority 5`, `expiration 0` for withdrawals); maps responses: 204 ok, 410 dead token / 403 bad grant (Hub forgets registration), 429 hold that phone 1 min, 503 no Apple key, 502 Apple refused/unreachable, 413/other = log only, no retry.
  - Mailbox: `PUT /v1/mailbox/<device>` (Hub bearer token, sealed envelope + seq + TTL, capped), `GET /v1/mailbox?since=...` and `POST /v1/ack` (phone mailbox token). Bounded, expiring, opaque.
  - No request/body logging; log status and error kind only; no plaintext exists at the relay by construction.
- **Deployment:** one binary + config file + systemd unit or distroless container; SQLite volume; TLS via ACME DNS-01/HTTP-01 on the user's domain; firewall only 443 + SSH; health endpoint; upgrade is just replacing the binary (relay version in health JSON).
- **Trust summary (matches PRODUCT):** relay sees hub id, device id/token, grants, ciphertext, sizes, timing, IPs (its own logs can be off); it cannot read card text, cannot read the tunnel, cannot forge an Auth-mode envelope, and has no record of the graph beyond a bounded expiring queue.

---

## 8. Crypto and networking libraries by side

### Rust (Hub and relay)

- HPKE: `hpke` 0.15.3 (RFC 9180 + PQ extensions; supports `OpModeS::Auth`, `OpModeR::Auth`, `X25519HkdfSha256`, `DhP256HkdfSha256`, `AesGcm256`, `ChaCha20Poly1305`, `HkdfSha256`, `XWing`/ML-KEM). Pin the exact version; RustCrypto 0.11/0.10 pre-1.0 APIs churn.
- Primitives if not using `hpke` directly: `x25519-dalek` 3.0.0, `p256` 0.14.0, `ed25519-dalek` 3.0.0, `aes-gcm` 0.11.1, `chacha20poly1305` 0.11.0, `hkdf` 0.13.0, `sha2` 0.11.3, `rand_core` 0.10.1, `zeroize` 1.9.2, `secrecy` 0.10.3.
- TLS/WebSocket: `rustls` 0.23.49 (features `aws-lc-rs` or `ring`, optional `prefer-post-quantum` for X25519MLKEM768 hybrid), `tokio-rustls` 0.26.6, `tokio-tungstenite` 0.30.0, `rcgen` 0.14.12 for the Hub's self-signed cert, `rustls-pemfile` 2.2.0, `webpki-roots` 1.0.12 (for APNs/relay HTTPS if using rustls client), `axum` 0.8.9 / `tower-http` 0.7.1, `tokio` 1.54.2.
- APNs: `a2` 0.10.0 or `h2` 0.4.21 + `p256` 0.14.0 / `jsonwebtoken` 12.0.0 (ES256), `base64` 0.23.1.
- Optional: `quinn` 0.11.12 (QUIC, only if UDP hole-punching is ever added), `snow` 0.10.3 (Noise, if avoiding end-to-end TLS through the relay), `spake2` 0.4 / `opaque-ke` 4.0.1 (only if a typed short code replaces QR), `argon2` 0.6.0 (not needed if codes are 128-bit random and hashed with SHA-256), `rusqlite` 0.44 or `sqlx` 0.9.

### Swift (iPhone app, extensions)

- **CryptoKit** (system, no dependency): `HPKE` (iOS 17+/macOS 14+) with `HPKE.Sender`/`HPKE.Recipient`, Auth-mode initializers, `Curve25519_SHA256_ChachaPoly` / `P256_SHA256_AES_GCM_256`; `Curve25519`, `P256`, `AES.GCM`, `ChaChaPoly`, `HKDF`, `SHA256`, `SecureEnclave.P256.Signing` for device identity; Keychain for `ThisDeviceOnly` keys and shared access groups ([Apple: HPKE](https://developer.apple.com/documentation/cryptokit/hpke), [CryptoKit](https://developer.apple.com/documentation/cryptokit)).
- **Networking:**
  - `URLSessionWebSocketTask` (foreground WebSocket, delegate-based pin check on the server trust challenge, `sendPing` keepalive) — simplest for the pinned WebSocket.
  - `Network.framework` (`NWBrowser`/`NWListener`/`NWConnection` + `NWProtocolTLS.Options.securityProtocolOptions` verify block) for Bonjour discovery and custom pin verification without ATS.
  - `SwiftNIO` + `swift-nio-ssl` + `swift-nio-transport-services` only if you need full control (custom certificate verification, server-style framing, or sharing a codebase with Linux tooling); adds binary size and complexity — not required for v1.
  - `CryptoKit` HPKE handles the sealing; no libsodium needed.
- **Platform:** iOS 17+ floor is required for CryptoKit HPKE (Infinitary already needs iOS 18+, `infinitary-apps/docs-site/src/content/docs/iphone-and-ipad.md`), so HPKE fits the likely floor.
- **Export compliance:** CryptoKit uses standard algorithms (AES-GCM, ChaChaPoly, X25519, P-256, HPKE); Apple's export-compliance guidance (`Complying with Encryption Export Regulations`) still requires the App Store compliance answer; standard/protocol encryption typically qualifies for the exemption — declare accurately.
- **Keychain:** notification extension, widget extension, and app share a keychain access group; store push records with `kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly`, read-only after first unlock, never synced (`infinitary-apps/docs/ios.md` lines 1006–1010).

---

## 9. Pitfalls checklist

- **Do not rely on a persistent background socket, silent push, or BGTaskScheduler for delivery.** All are best-effort; catch-up on foreground + numbered journal/mailbox is the guarantee. iOS coalesces background pushes to the newest one and force-quit drops them.
- **APNs 4096-byte limit** (non-VoIP) includes the `aps` wrapper and enclosing JSON; budget title/body lengths at seal time, keep sealed bytes base64url, cap field sizes (Infinitary chose 200/600 chars to guarantee fit even with 3-byte characters).
- **`apns-push-type` must match payload**; background pushes must be `priority 5` (10 is an error); alert pushes with `mutable-content:1` need the Notification Service Extension target and `aps-environment` entitlement; extension has ~30 s and a tight memory budget — link only the sealing lib.
- **APNs token lifecycle:** never cache tokens permanently; re-register at each launch; 410 `Unregistered` / 400 `BadDeviceToken` → drop registration and ask phone to re-register; token differs between sandbox and production environments.
- **JWT lifecycle:** refresh 20–60 min; `iat` > 1h → 403 `ExpiredProviderToken`; don't reuse a fresh token more than once per 20 min on a connection; close/reopen APNs connections after key rotation/revocation.
- **APNs response handling:** never retry `BadDeviceToken`, `DeviceTokenNotForTopic`, `Forbidden`, `ExpiredToken`, `Unregistered`, `PayloadTooLarge`; retry 5XX after 15 min; 429 backoff; 410 is not a connection error (don't tear down the HTTP/2 connection).
- **Relay is not a record:** bound mailbox size/TTL, delete on ack, no logs of payloads/tokens, no plaintext by construction. If a phone is away for a long time, the Hub's journal is the catch-up source; the mailbox only carries recent pushes.
- **Don't let the relay terminate the phone↔Hub TLS**, or you must build and audit an inner end-to-end crypto layer (Noise/HPKE session). SNI-routed byte splice keeps the shared pinned TLS WebSocket code and the trust model simple.
- **Pinning:** pin the Hub SPKI/raw public key, not certificate bytes; validate the pin before sending the pairing code; wrong pin ends the attempt with no retry to another address carrying the code (Infinitary `docs/ios.md` line 49). Reject address candidates that present another key.
- **Local network privacy:** `NSLocalNetworkUsageDescription` + `NSBonjourServices`; the prompt can deny the first attempt before the user answers — use waiting/retry APIs; user can revoke in Settings later. Multicast discovery needs a separate entitlement.
- **Binding:** Hub listens on loopback + one chosen private address only, never wildcard; relay config validates hub ids; phone-issued tokens/grants are capability-scoped (one device, one environment, expiry).
- **Pairing leaks:** code in URL fragment, 10 min TTL, single-use, constant-time hash compare, spend before reply, never echo code; hub record writes before listing the device; one entry per device key (prevents duplicate pins); hub-side confirmation prompt optional.
- **Sealing AAD/replay:** bind envelope `{v, suite, deviceId, seq, kind, createdAt, expiresAt}` in AAD; reject expired/future-skewed envelopes and duplicate `(deviceId, seq)`; never reuse nonces; fresh `enc` per envelope with HPKE.
- **Multi-hub phone:** each Hub gets its own pin, device id, and sealing key so one Hub cannot open another's pushes (Infinitary "a key for each kept computer", `docs/ios.md` lines 1006–1010). Phone "forget" must clean only that Hub's keys/notifications.
- **Notifications off / withdrawn:** phone sends `null` registration when notifications are disabled in Settings so the Hub stops sending; withdrawals (silent push) are best-effort and spaced (≤3/hour) since iOS coalesces silent pushes to the newest and drops on force-quit.
- **Clock skew / expiry:** allow small leeway on grant and envelope expiry; never trust phone clock for TTL enforcement on the Hub side; relay enforces grant expiry server-side.
- **Key storage:** phone keys in Keychain (`AfterFirstUnlockThisDeviceOnly`, access group) or Secure Enclave P-256; Hub key 0600/keystore; relay APNs `.p8` 0600/secret store; never log keys/codes/cards; use `zeroize`/`secrecy`.
- **Hot paths / rate limits:** hub coalesces pushes; relay rate-limits per device+hub; APNs errors throttle; phone retries with jittered backoff; direct candidates raced in parallel with short timeouts (Infinitary tests slow/stalled/dropped relay paths: `docs/ios.md` line 178).
- **Distribution/APNs key:** a self-hosted relay needs the `.p8` key for the team that signed the app; settle whether the iPhone app is self-signed by the user (true self-host) or publisher-signed (publisher push courier or key-sharing prohibited). Record this decision alongside the iPhone app distribution decision.

---

## 10. Tradeoffs at a glance

| Approach | Local-first / account-free | Works from anywhere | Relay sees | Complexity | Fit |
|---|---|---|---|---|---|
| Direct LAN/private only (Infinitary current) | Yes | No (needs same Wi‑Fi or private network like Tailscale) | n/a | Low | Required base, not enough |
| Tailscale-only for away | Needs user's tailnet (optional third party) | Yes | Tailscale sees metadata | Low (existing `tsnet` plan) | Optional fallback, not default for everyone |
| Port forward + user DDNS + own cert | Yes | Sometimes (no CGNAT, router config) | n/a | Medium | Opportunistic direct candidate |
| ICE/STUN hole punching no accounts | Yes (own STUN) | Unreliable (symmetric NAT/CGNAT) | n/a | High | Defer / reject v1 |
| **Self-hosted relay: SNI-spliced pinned TLS tunnel + sealed mailbox + APNs sender** | **Yes (user's own small relay)** | **Yes** | **hub id, token, ciphertext, timing** | **Medium** | **Recommended** |
| Publisher-hosted relay | Violates "no SaaS of ours" unless the one sealed exception | Yes | same | Low for user | Only if publisher-signed distribution forces key custody; split mailbox/tunnel from sender |
| HPKE Auth sealing (X25519/ChaChaPoly or P-256/AES-GCM) | Yes | n/a | ciphertext only | Medium (interop test) | **Recommended** |
| Symmetric AES-256-GCM with per-device key on Hub (PRODUCT literal) | Yes | n/a | ciphertext only | Low | Acceptable fallback (Infinitary-proven) |

**Open items to settle in the decision ticket:** iOS minimum version (CryptoKit HPKE needs iOS 17+; likely iOS 18+ already), iPhone app signing/distribution owner (APNs key custody), whether the relay is one binary with both tunnel+mailbox+sender or split modules for key custody, and whether the Home screen widget / Live Activity push is in v1 or later.
