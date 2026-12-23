# Desktop app and shared design system

Tessik V1 is desktop-first. The primary surface is a Tauri 2 desktop app on macOS, Linux, and Windows, built from one React/TypeScript UI and bundled with a Rust-supervised `tessik-hub` sidecar over loopback HTTP/WS. The browser View is dropped for V1. TES-15 owns the shared design system and the desktop surface; TES-16 owns iOS-specific surface and connectivity and consumes the shared design tokens and message catalog. The app uses the exact Curved dark palette, a calm card-first workspace, and webview-safe Card frames, and this ADR refines the browser-specific clauses of ADR 0001, ADR 0003, and ADR 0006.

## Platform, shell, and process model

- The desktop app is a Tauri 2 shell in `desktop/src-tauri` (Rust crate `tessik-desktop`) hosting the shared React UI in `desktop/ui`. The ADR 0001 workspace layout replaces `web/` with `desktop/ui`; a future browser View adds its own package under a new decision rather than pre-creating it.
- V1 ships on macOS (WKWebView), Linux (WebKitGTK), and Windows (WebView2) at parity. Each platform gets a release-build webview smoke test; no Node runtime or Electron process ships.
- `tessik-hub` remains a workspace crate binary and is bundled as the Tauri sidecar (`bundle.externalBin`). The Rust shell spawns and supervises it; no sidecar capability is exposed to page JavaScript.
- The app is single-instance (`tauri-plugin-single-instance` registered first); a second launch focuses the existing window. On launch it checks `<TESSIK_HOME>/hub.json` and confirms a live Hub via `/api/meta`; if one already owns the home, the app attaches as a View, otherwise it spawns the bundled Hub and waits for `hub.json` readiness. On quit the app stops only a Hub it spawned and tears down the child process group or Windows Job Object.
- Closing the last window quits the app on all three platforms, stopping an app-owned Hub. V1 has no tray or background-resident mode. The always-on-top Card overlay window is deferred as a post-V1 follow-up.
- The window uses the native title bar and standard OS menus (File, Edit, View, Window, Help). The View menu carries the destination accelerators and Zoom In, Zoom Out, and Actual Size. Window geometry is restored through `tauri-plugin-window-state`.
- macOS `Info.plist` sets `NSAppTransportSecurity.NSAllowsLocalNetworking` so loopback Card frames work from the Tauri origin. Tauri `assetProtocol` stays disabled and `withGlobalTauri` stays false.

## Hub API and desktop transport

- The Hub is API-only in V1: it serves `/api` and `/ws`, plus the unauthenticated `/api/meta` version probe. It does not serve static UI assets and has no browser session cookie, CSRF cookie path, or CORS layer.
- The shared React UI talks to the Hub through a thin transport adapter backed by the Tauri HTTP and WebSocket plugins. Requests and frames keep the ADR 0003 HTTP/WS shapes; only the adapter changes.
- The adapter reads `{baseUrl, token}` from `<TESSIK_HOME>/hub.json` (0600) through a narrow Rust command available only to the main window. The token is sent as `Authorization: Bearer` on HTTP requests and the WebSocket handshake and is held only in webview memory, never in localStorage or logs.
- The Hub validates `Host: 127.0.0.1:<port>`, compares the bootstrap token in constant time, and accepts an `Origin` header only from the exact production Tauri origins (`tauri://localhost`, `http://tauri.localhost`) or the configured development origin. Requests with no Origin, such as CLI and Rust plugin traffic, still require the bearer token and loopback Host.
- Phone paired auth and the Neural Lace protocol are unchanged from ADR 0003. If a browser View returns later, it adds its own web auth path and static serving through a new decision; V1 does not pre-build them.
- Snapshot, event cursor, read endpoints, and resync behavior stay as fixed by ADR 0003. The Desktop starts from a live snapshot and keeps no persistent Record cache; only window geometry and disposable UI preferences (last destination, project focus) are stored locally.
- `tessik-contract` codegen writes TypeScript to `desktop/ui/src/contract/generated.ts` and Swift to `ios/Sources/TessikContract/Generated.swift`; there is no second wire schema.

## Product surface

### Shell layout

- The main window is a calm, card-first workspace with a left rail containing exactly four destinations: Cards, Tasks, Activity, and Settings. The window header holds the Project focus control and a Conversation control; a command palette covers keyboard navigation.
- Project focus filters Tasks, Activity, and the Mind composer scope. Cards remain global across Projects so no Project selection can hide a pending decision; each Card shows its Project chip when scoped.
- The global composer is anchored below the main stage on Cards, Tasks, Activity, and Conversation, and is hidden in Settings. The default empty state is quiet and mostly empty when nothing needs the Citizen.
- A secondary Conversation view is reachable from the header control and the command palette, never from the four primary rail destinations. The command palette replaces ad-hoc navigation menus.

### Cards stage

- The Cards destination shows one current open Card at a time in a centered stage with host chrome, freeform body, Replies, evidence, and pager. Open decision Cards come first ordered oldest first; notes follow.
- Pager controls and `[`/`]` move between open Cards. Answering or withdrawing the current Card automatically advances to the next open Card. Answered and withdrawn Cards remain reachable through a quiet History toggle.
- A Card is marked read only when it is the displayed Card while the window is focused; read state stays global and quiet per ADR 0006.
- Host Chrome renders every effect-bearing action. Card effects from ADR 0005 and ADR 0006 dispatch through the same core commands, including opening Settings on the matching section for `open_provider_settings`. Frames never receive effect-bearing action ids.

### Tasks, Activity, and Conversation

- Tasks is a calm list filtered by Ready, Active, Blocked, and Closed, ordered within the active Project focus. Selecting a Task opens a master-detail view with tabs `Overview`, `Timeline`, `Cards`, and `Drones`.
- Overview shows key, title, status, outcome, description, readiness or blocked reasons, parent and children, links, and repo. Timeline shows that Task's events. Cards shows Task-scoped Cards with open first and History. Drones shows each attempt's status, role, report, and evidence, with the transcript opened read-only on demand. There is no Files tab in V1; artifacts open from evidence and check rows through host-owned viewers.
- Task detail exposes only contract-backed Citizen actions: Settle Task (`done` or `dropped`, with optional summary or reason), Steer Drone, and Cancel Drone when a Drone is active. Dispatch stays a Mind tool. There is no drag-to-change-status and no arbitrary field edit on Curved-owned fields.
- Activity is one chronological, day-grouped, plain-language feed over the ADR-defined Activity-visible events, filtered by Project focus. Every line opens its Task or Card. Activity has no inline editing and no composer.
- Conversation is a read-only view of the Mind's normalized history plus live stream, showing Citizen and Mind message text and quiet turn or status markers only. Raw tool calls, tool results, event envelopes, and token machinery stay hidden. The global composer remains the only input.

### Settings, composer, and notifications

- Settings is one keyboard-navigable page with sub-navigation for General (Hub name), Model roles, Providers (status and sign-in), Projects, Devices (Neural Lace pairing and revocation), and Data (confirmed erase all data). There is no Appearance section in V1. Secret handling and provider details stay owned by TES-19, Device details by TES-16, and Project details by TES-17.
- The global composer is multiline text only in V1, with no voice capture and no attachments. Enter sends, Shift+Enter inserts a newline, and Mod+Enter also sends. The composer is scoped to the active Project when one is focused and shows the Mind's live steered or queued state while a turn is busy. Card Replies use their own inline reply field.
- The desktop requests notification permission lazily and shows a native OS notification only when a new decision Card arrives while the app is unfocused. Notes, Activity, and routine progress never notify. Clicking the notification focuses the window and opens that Card.

### Vocabulary, plain language, and i18n

- Citizen-visible surfaces use the canonical nouns `Mind`, `Drone`, `Task`, `Card`, `Project`, `Activity`, `Conversation`, `Neural Lace`, and `Hub`. Implementation nouns (`Record`, `Event`, `Wake`, `Session`, `Artifact`, `Worktree`, `Integration branch`, `Card revision`, `Card resolution`) stay hidden; technical identifiers appear only in Settings or one click deeper where they are the thing itself.
- A Card's thread UI is labeled `Replies`. All UI copy follows the plain-language rules and never says "harness".
- V1 ships English only. Every user-visible string comes from one shared message catalog (`design/messages/en.json` with message IDs, text, and named placeholders) generated by `xtask gen` into typed TypeScript and Swift accessors under `desktop/ui/src/generated/` and `ios/Sources/TessikDesign/`. Dates, numbers, and times format through platform locale APIs. Adding a locale is data-only.

## Card rendering and containment

- Desktop host chrome is trusted React rendered outside the Card body frame, following ADR 0006: chip, title, pager, author and scope, footer actions, Replies, evidence rows, check rows, artifact viewers, expand, and find.
- Freeform Card bodies render verbatim in an opaque-origin `<iframe sandbox="allow-scripts">`, never `allow-same-origin`. Data-only bodies assemble into a full document set as `srcdoc` with a narrowing meta CSP.
- Scripted bodies are served from a per-card ephemeral loopback listener bound to `127.0.0.1:0` with a random path token and a response-header CSP naming the pinned bridge hash and the body's inline script hashes. The listener serves GET only, requires exact `Host`, sets no cookies, sends `nosniff`, `no-store`, and `no-referrer`, serves only that Card's document and named scope assets, and tears down on unmount. The parent app CSP includes `frame-src http://127.0.0.1:*`.
- `tessik-frame://` and other custom schemes are not used for per-card origins in V1: Windows maps Tauri custom schemes to one shared `http://<scheme>.localhost` host, and WebKitGTK 2.46+ breaks custom schemes in iframes. `asset:`, `blob:`, and `data:` remain rejected as Card body vehicles.
- Card frames cannot reach Tauri IPC: Tauri injects the invoke key and IPC bootstrap only into the main frame, and the Card CSP `default-src 'none'` blocks IPC endpoints. Containment tests must assert zero network access, no Tauri IPC, no script execution without a hash, per-card listener isolation and teardown, the 8-frame mount cap, held-until-shown activation, and watchdog Retry.
- The shared TypeScript bridge from ADR 0006 is bundled into the Desktop host unchanged and remains shared with Neural Lace. Host-owned artifact and external-link openers stay in host chrome.

## Visual direction and design tokens

- The visual direction is calm native minimal: warm neutral surfaces, high-contrast ink typography, one restrained primary accent, platform system font stacks, subtle 1px borders, minimal elevation, no gradients or glass effects, and motion reserved for state and focus transitions with reduced-motion support.
- V1 is dark-only and uses the exact Curved palette: canvas `#151313`, panel `#1c1b1a`, elevated `#282726`, line `#343331`, line-strong `#575653`, fg `#e6dcc6`, fg-secondary `#b7b5ac`, fg-muted `#878580`, spice `#e8b04b`, ember `#cc6b49`, teal `#5ac8d8`, fremen `#5a96bc`, oasis `#7fb069`, storm `#e8806e`, rose `#c17b8d`.
- The accents keep Curved's semantic roles: spice is the single primary accent plus active and focus state; storm is error, danger, urgent, and blocked; ember is warning, high priority, and held or paused; oasis is done, success, and verified; fremen is ready, open, planned, and informational; rose is review or secondary active state; teal is reserved for live connection and stream state. Selection uses spice background with canvas text; focus is a 2px spice outline with 2px offset.
- One committed JSON token source (`design/tokens.json`) is generated by `xtask gen` into CSS custom properties (`desktop/ui/src/generated/tokens.css`) and Swift constants (`ios/Sources/TessikDesign/GeneratedTokens.swift`). No color, type, spacing, radius, border, elevation, focus, state, or motion value is hand-copied on either surface.
- The token baseline uses a 4px spacing grid (4, 8, 12, 16, 24, 32), 5px radius for controls, panels, and chips, 12px/16px metadata text, 13px/20px body text, 16px/24px titles, 20px/28px section headings, 24px/32px display headings, 1px borders, and elevation only for floating menus, dialogs, and popovers. Motion uses 120ms and 180ms ease-out durations. Font stacks are platform system sans and system monospace for keys and code. Icons come from one monochrome line-icon set at 16px and 20px with 1.5px stroke.
- Because the theme is locked dark in V1, Settings has no Appearance section. Text scaling uses the native View menu Zoom In, Zoom Out, and Actual Size controls; reduced motion follows the OS setting. A light theme is deferred and requires a new decision.

## Interaction, accessibility, and keyboard

- V1 targets WCAG 2.2 AA: contrast floors for all text and state accents, visible focus rings, full keyboard operability, screen-reader labels and live announcements for Card arrivals and state changes, reduced-motion handling, and focus restoration after overlays and view changes.
- `Mod` means Cmd on macOS and Ctrl elsewhere. Baseline shortcuts: `Mod+K` command palette, `Mod+1..4` Cards/Tasks/Activity/Settings, `Mod+,` Settings, `Mod+Shift+M` Conversation, `Mod+Enter` send (with Enter also sending and Shift+Enter newline), `[/]` previous and next Card on the Cards stage, `Mod+F` find within the Card stage, `Esc` closes an overlay or returns from Conversation or Task detail, and `Mod++`/`Mod+-`/`Mod+0` drive Zoom In, Zoom Out, and Actual Size.
- Lists and Card actions use standard focused Tab, Enter, and Space activation. There are no numeric Card answer shortcuts, so typing focus cannot answer a Card accidentally.
- The command palette and native menus display shortcut hints; destructive actions such as `Settle Task` as dropped and erase all data require an explicit confirmation dialog with plain-language consequences.

## Interfaces and consequences

- `tessik-contract` adds or reuses Citizen commands for Settle Task, Steer Drone, and Cancel Drone through the same core gate as the Mind tools, so the Desktop never mutates state through a surface-only path. Dispatch stays Mind-only. Exact command payloads are owned by TES-14/TES-17 specs and covered by contract fixtures.
- `desktop/src-tauri` owns the Tauri shell, sidecar supervision, single-instance behavior, `hub.json` token read, native menus, window state, OS notifications, and the narrow main-window capability surface. `desktop/ui` owns the React UI, transport adapter, Zustand View state, Card host chrome, card frame vehicles, tokens CSS consumption, generated contract dispatch, and message accessors.
- `xtask gen` and `xtask check-gen` cover contract types, design tokens, and message catalogs; CI fails on drift. Tests cover single-instance attach-or-spawn and quit cleanup, token redaction and loopback Host auth, absence of browser cookie/CORS paths, Card containment and Tauri IPC denial, per-card listener lifecycle, keyboard traversal and screen-reader announcements, WCAG contrast and focus checks, notification decision-only behavior, and generated-artifact drift.
- When the token and message catalogs land, their generators will register through the existing `Generator`/`GeneratorRegistry` extension point, so `cargo xtask gen` and `cargo xtask check-gen` pick them up without CLI changes: `design/tokens.json` will generate `desktop/ui/src/generated/tokens.css` and `ios/Sources/TessikDesign/GeneratedTokens.swift`, and `design/messages/en.json` will generate typed TypeScript and Swift accessors under `desktop/ui/src/generated/` and `ios/Sources/TessikDesign/`.
- ADR 0001 is refined: the workspace replaces `web/` with `desktop/ui` and `desktop/src-tauri`, and `tessik-hub` is bundled as the Tauri sidecar.
- ADR 0003 is refined: the desktop loopback API is bearer-only with no static UI serving, browser cookie, CSRF, or CORS path in V1; the Contract, snapshot/event/resync, phone paired auth, and `/api/meta` behavior stay unchanged.
- ADR 0006 is refined: the stock-browser Card vehicle and React host chrome become the Tauri Desktop host chrome and webview Card vehicle described above; containment, bridge, action effects, evidence, threads, and read-state rules stay unchanged. TES-16 builds the iOS host and consumes the same bridge, tokens, and messages.
- ADR 0005 host cut-off Card effects render in Desktop host chrome and route to the matching Settings or command target; ADR 0008 Task lifecycle and actions appear in Task detail without new surface-only transitions.
- Explicit post-V1 follow-ups: browser View and its web auth path, always-on-top Card overlay window, light theme, and additional locales.

## Considered options

- Browser View as a primary or parallel surface: rejected for V1 because the Citizen direction makes Desktop and Neural Lace the primary focus; keeping two View auth and static-serving paths now adds cost without V1 value.
- Electron instead of Tauri: rejected because of binary size, bundled Node surface, and no alignment win with the Rust workspace.
- Native Rust GUI instead of a webview UI: rejected because host chrome would diverge from the shared React/TypeScript and iOS design system, and freeform Card bodies still require an embedded webview.
- Hub-served UI in a Tauri window with browser cookie auth: rejected because it keeps static serving and browser auth only for the desktop app.
- Standard webview fetch and WebSocket with CORS: rejected because WebSocket cannot set `Authorization` from page JavaScript and would need a ticket or query-token workaround.
- Tauri IPC or a Rust proxy for every domain command: rejected because it replaces the shared HTTP/WS contract with a second transport; the thin plugin adapter keeps one contract.
- Embedding the Hub in-process or requiring an externally started Hub: rejected because in-process violates ADR 0001 process ownership and crash isolation, while external-only worsens first-run UX.
- Per-card custom scheme or a fixed scheme pool: rejected because Windows collapses Tauri custom schemes onto one `http://<scheme>.localhost` origin and WebKitGTK 2.46+ breaks custom schemes in iframes; `asset:`, `blob:`, and `data:` remain rejected vehicles.
- Kanban Tasks board or dense table: rejected because drag status moves conflict with host-gated transitions and the dense table is less calm.
- Conversation as default or as full transcript: rejected because Cards are the default decision surface and raw tool machinery violates the calm and plain-language rules.
- Card list inbox as the Cards default: rejected because a single Card stage with a pager is calmer; History keeps past Cards reachable.
- Numeric Card answer shortcuts: rejected because focused typing could answer a Card accidentally.
- Derived light theme or Curved fonts: rejected in V1 because the Citizen chose the exact Curved palette, and system fonts keep platform parity across three webviews; light theme is deferred.
- Appearance settings section: rejected while the theme is locked dark; View menu zoom covers text scaling.
- Notifying on every Card or Activity line: rejected because notes and progress are not decisions and notifications should stay quiet.
- Tray-resident app or closing to background: rejected for V1 because a hidden Hub lifecycle complicates quit, sidecar, and test behavior.
- Per-surface message catalogs and hand-authored tokens: rejected because they drift wording and visual values between Desktop and Neural Lace.
