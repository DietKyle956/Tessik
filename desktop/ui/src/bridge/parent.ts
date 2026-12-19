import {
  BRIDGE_COLLECT_TIMEOUT_MS,
  BRIDGE_CONTROL_NAME_MAX_BYTES,
  BRIDGE_DRAFT_MAX_CHARS,
  BRIDGE_EXPAND_STATE_MAX_BYTES,
  BRIDGE_FIND_COUNT_MAX,
  BRIDGE_FIND_MARKS_MAX,
  BRIDGE_KEY_MAX_BYTES,
  BRIDGE_MAX_ANSWERS,
  BRIDGE_MAX_DRAFT_ENTRIES,
  BRIDGE_PENDING_READS_MAX,
  BRIDGE_PING_INTERVAL_MS,
  BRIDGE_QUESTIONS_MAX,
  BRIDGE_REQUEST_ID_MAX_BYTES,
  BRIDGE_VALUE_MAX_BYTES,
  BRIDGE_WATCHDOG_MAX_MISSES,
} from "./constants";
import {
  BridgeOpenerKind,
  isChildToHost,
  isHostToChild,
  isProtocolCompatible,
  parseBridgeEnvelope,
  type BridgeActionRaise,
  type BridgeCollected,
  type BridgeControlValue,
  type BridgeDeclaredSurface,
  type BridgeEnvelope,
  type BridgeExpandRequest,
  type BridgeFindPage,
  type BridgeInit,
  type BridgeOpenerRequest,
  type BridgeReadText,
  type BridgeReady,
  type BridgeTheme,
  type BridgeThemeChange,
} from "./envelope";

export type BridgeHostState =
  | "connecting"
  | "held"
  | "active"
  | "stopped_responding"
  | "disposed";

export type BridgeThemeValue = BridgeTheme | "dark" | "light";

export interface BridgeHostMessageTarget {
  addEventListener(type: string, listener: (event: unknown) => void): void;
  removeEventListener(type: string, listener: (event: unknown) => void): void;
}

export interface BridgeHostVisibilityDocument {
  hidden?: boolean;
  visibilityState?: string;
  addEventListener(type: string, listener: () => void): void;
  removeEventListener(type: string, listener: () => void): void;
}

export interface BridgeHostTimers {
  setInterval(callback: () => void, intervalMs: number): unknown;
  clearInterval(handle: unknown): void;
  setTimeout(callback: () => void, timeoutMs: number): unknown;
  clearTimeout(handle: unknown): void;
}

export interface BridgeHostFrame {
  contentWindow: {
    postMessage(message: unknown, targetOrigin: string): void;
  } | null;
}

export interface BridgeHostResizeInfo {
  height: number;
}

export interface BridgeHostActionEvent {
  documentId: string;
  actionId: string;
  value: string;
  source: "frame";
}

export interface BridgeHostExpandEvent {
  documentId: string;
  partId: string;
  state: string;
  source: "frame";
}

export interface BridgeHostOpenerEvent {
  documentId: string;
  kind: BridgeOpenerKind;
  value: string;
  source: "frame";
}

export type BridgeHostReadBodyText = (
  targetId: string,
) => string | null | undefined | Promise<string | null | undefined>;

export type BridgeHostFocusedFrame = "current" | "other" | "none";

export interface BridgeHostKeyPress {
  pressId: string;
  trusted: boolean;
  focusedFrame: BridgeHostFocusedFrame;
  key: string;
  code: string;
  ctrlKey?: boolean;
  altKey?: boolean;
  shiftKey?: boolean;
  metaKey?: boolean;
}

export interface BridgeHostOptions {
  iframe: BridgeHostFrame;
  documentId: string;
  theme: BridgeThemeValue;
  textScale?: number;
  answers?: Record<string, string>;
  draft?: Record<string, string>;
  surface: BridgeDeclaredSurface;
  held?: boolean;
  visible?: boolean;
  cover?: boolean;
  pingIntervalMs?: number;
  maxMissedPings?: number;
  timers?: BridgeHostTimers;
  messageTarget?: BridgeHostMessageTarget;
  visibilityDocument?: BridgeHostVisibilityDocument;
  collectTimeoutMs?: number;
  expandState?: string;
  findQuery?: string;
  readBodyText?: BridgeHostReadBodyText;
  onAction?: (event: BridgeHostActionEvent) => void;
  onExpand?: (event: BridgeHostExpandEvent) => void;
  onOpener?: (event: BridgeHostOpenerEvent) => void;
  onReady?: () => void;
  onResize?: (info: BridgeHostResizeInfo) => void;
  onStoppedResponding?: () => void;
}

export type BridgeHostCoverOptions = BridgeHostOptions & {
  expandState: string;
};

export interface BridgeHostHandle {
  start(): void;
  activate(): void;
  setTheme(theme: BridgeThemeValue): void;
  setVisible(visible: boolean): void;
  collect(timeoutMs?: number): Promise<BridgeControlValue[]>;
  getStoredAnswers(): BridgeControlValue[];
  setDeclaredSurface(surface: BridgeDeclaredSurface): void;
  setFindQuery(query: string | null): void;
  setFrameFocused(focused: boolean): void;
  isDefaultHostBindingAvailable(): boolean;
  offerKeyPress(press: BridgeHostKeyPress): boolean;
  noteCitizenPress(): void;
  pendingReadCount(): number;
  getState(): BridgeHostState;
  dispose(): void;
}

interface ControlEntry {
  name: string;
  value: string;
}

interface PendingCollect {
  requestId: string;
  timer: unknown;
  resolve: (values: BridgeControlValue[]) => void;
}

const defaultTimers: BridgeHostTimers = {
  setInterval(callback, intervalMs) {
    return globalThis.setInterval(callback, intervalMs);
  },
  clearInterval(handle) {
    const scope: unknown = globalThis;
    if (
      typeof scope === "object" &&
      scope !== null &&
      "clearInterval" in scope
    ) {
      const clear = scope.clearInterval;
      if (typeof clear === "function") {
        const clearFn = clear as (id: unknown) => void;
        clearFn.call(scope, handle);
      }
    }
  },
  setTimeout(callback, timeoutMs) {
    return globalThis.setTimeout(callback, timeoutMs);
  },
  clearTimeout(handle) {
    const scope: unknown = globalThis;
    if (
      typeof scope === "object" &&
      scope !== null &&
      "clearTimeout" in scope
    ) {
      const clear = scope.clearTimeout;
      if (typeof clear === "function") {
        const clearFn = clear as (id: unknown) => void;
        clearFn.call(scope, handle);
      }
    }
  },
};

function defaultMessageTarget(): BridgeHostMessageTarget {
  // Browser and Bun expose the global event target directly.
  return globalThis as unknown as BridgeHostMessageTarget;
}

function recordEntries(
  record: Record<string, string> | undefined,
  fieldName: string,
): ControlEntry[] {
  if (record === undefined) return [];
  if (typeof record !== "object" || record === null || Array.isArray(record)) {
    throw new Error(`bridge host ${fieldName} must be an object`);
  }
  return Object.keys(record)
    .sort()
    .map((name) => ({
      name,
      value: record[name],
    }));
}

function utf8ByteLength(value: string): number {
  let bytes = 0;
  for (let index = 0; index < value.length; index += 1) {
    const code = value.charCodeAt(index);
    if (code < 0x80) {
      bytes += 1;
    } else if (code < 0x800) {
      bytes += 2;
    } else if (code >= 0xd800 && code <= 0xdbff) {
      const next = index + 1 < value.length ? value.charCodeAt(index + 1) : 0;
      if (next >= 0xdc00 && next <= 0xdfff) {
        bytes += 4;
        index += 1;
      } else {
        bytes += 3;
      }
    } else {
      bytes += 3;
    }
  }
  return bytes;
}

function validateControlEntries(
  entries: readonly ControlEntry[],
  fieldName: string,
  maxEntries: number,
  valueValid: (value: string) => boolean,
): ControlEntry[] {
  if (entries.length > maxEntries) {
    throw new Error(`bridge host ${fieldName} has too many entries`);
  }
  const seen = new Set<string>();
  return entries.map((entry) => {
    if (
      typeof entry.name !== "string" ||
      entry.name.length === 0 ||
      utf8ByteLength(entry.name) > BRIDGE_CONTROL_NAME_MAX_BYTES
    ) {
      throw new Error(`bridge host ${fieldName} has an invalid control name`);
    }
    if (seen.has(entry.name)) {
      throw new Error(`bridge host ${fieldName} has a duplicate control name`);
    }
    seen.add(entry.name);
    if (typeof entry.value !== "string" || !valueValid(entry.value)) {
      throw new Error(`bridge host ${fieldName} has an invalid value`);
    }
    return { name: entry.name, value: entry.value };
  });
}

function validateSurface(
  surface: BridgeDeclaredSurface,
  documentId: string,
  theme: BridgeTheme,
  held: boolean,
): void {
  const parsed = parseBridgeEnvelope({
    type: "init",
    content: {
      documentId,
      theme,
      answers: [],
      draft: [],
      surface,
      held,
    },
  });
  if (parsed === null || parsed.type !== "init") {
    throw new Error("bridge host surface is invalid");
  }
}

function cloneSurface(surface: BridgeDeclaredSurface): BridgeDeclaredSurface {
  return {
    actionIds: [...surface.actionIds],
    questions: [...surface.questions],
    reads: [...surface.reads],
    expandParts: [...surface.expandParts],
    openerArtifacts: [...surface.openerArtifacts],
    openerExternalLinks: [...surface.openerExternalLinks],
    openerDraftInsertion: surface.openerDraftInsertion,
  };
}

const SURFACE_KEYS = [
  "actionIds",
  "questions",
  "reads",
  "expandParts",
  "openerArtifacts",
  "openerExternalLinks",
  "openerDraftInsertion",
] as const;

function sanitizeCoverSurface(
  surface: BridgeDeclaredSurface,
): BridgeDeclaredSurface {
  if (
    typeof surface !== "object" ||
    surface === null ||
    Array.isArray(surface)
  ) {
    throw new Error("bridge host surface must be an object");
  }
  const keys = Object.keys(surface);
  if (
    keys.length !== SURFACE_KEYS.length ||
    !SURFACE_KEYS.every((key) => keys.includes(key))
  ) {
    throw new Error("bridge host surface is invalid");
  }
  if (
    !Array.isArray(surface.questions) ||
    !Array.isArray(surface.reads) ||
    !Array.isArray(surface.expandParts)
  ) {
    throw new Error("bridge host surface is invalid");
  }
  return {
    actionIds: [],
    questions: [...surface.questions],
    reads: [...surface.reads],
    expandParts: [...surface.expandParts],
    openerArtifacts: [],
    openerExternalLinks: [],
    openerDraftInsertion: false,
  };
}

function isPromiseLike(value: unknown): value is PromiseLike<unknown> {
  if (
    (typeof value !== "object" && typeof value !== "function") ||
    value === null ||
    !("then" in value)
  ) {
    return false;
  }
  return typeof value.then === "function";
}

function parseEnvelopeOrThrow(value: unknown): BridgeEnvelope {
  const parsed = parseBridgeEnvelope(value);
  if (parsed === null) {
    throw new Error("invalid bridge envelope");
  }
  return parsed;
}

export function createBridgeHost(
  options: BridgeHostOptions,
): BridgeHostHandle {
  if (!options || typeof options !== "object") {
    throw new Error("bridge host options are required");
  }
  const iframe = options.iframe;
  if (!iframe || typeof iframe !== "object") {
    throw new Error("bridge host iframe is required");
  }
  const documentId = options.documentId;
  const messageTarget: BridgeHostMessageTarget =
    options.messageTarget ?? defaultMessageTarget();
  const visibilityDocument = options.visibilityDocument;
  const timers = options.timers ?? defaultTimers;
  const pingIntervalMs = options.pingIntervalMs ?? BRIDGE_PING_INTERVAL_MS;
  const maxMissedPings =
    options.maxMissedPings ?? BRIDGE_WATCHDOG_MAX_MISSES;
  if (
    typeof pingIntervalMs !== "number" ||
    !Number.isFinite(pingIntervalMs) ||
    pingIntervalMs <= 0
  ) {
    throw new Error("bridge host pingIntervalMs must be a positive number");
  }
  if (!Number.isInteger(maxMissedPings) || maxMissedPings < 1) {
    throw new Error("bridge host maxMissedPings must be a positive integer");
  }
  const initialHeld = options.held ?? true;
  if (typeof initialHeld !== "boolean") {
    throw new Error("bridge host held option must be a boolean");
  }
  let visible = options.visible ?? true;
  if (typeof visible !== "boolean") {
    throw new Error("bridge host visible option must be a boolean");
  }
  const cover = options.cover ?? false;
  if (typeof cover !== "boolean") {
    throw new Error("bridge host cover option must be a boolean");
  }
  if (
    typeof options.collectTimeoutMs !== "undefined" &&
    (typeof options.collectTimeoutMs !== "number" ||
      !Number.isFinite(options.collectTimeoutMs) ||
      options.collectTimeoutMs < 0)
  ) {
    throw new Error(
      "bridge host collectTimeoutMs must be a non-negative number",
    );
  }
  const defaultCollectTimeoutMs =
    options.collectTimeoutMs ?? BRIDGE_COLLECT_TIMEOUT_MS;
  if (
    options.readBodyText !== undefined &&
    typeof options.readBodyText !== "function"
  ) {
    throw new Error("bridge host readBodyText must be a function");
  }
  if (options.findQuery !== undefined && typeof options.findQuery !== "string") {
    throw new Error("bridge host findQuery must be a string");
  }
  const expandState = options.expandState;
  if (expandState !== undefined) {
    if (typeof expandState !== "string") {
      throw new Error("bridge host expandState must be a string");
    }
    if (utf8ByteLength(expandState) > BRIDGE_EXPAND_STATE_MAX_BYTES) {
      throw new Error("bridge host expandState is too large");
    }
  }
  if (
    typeof options.surface !== "object" ||
    options.surface === null ||
    Array.isArray(options.surface)
  ) {
    throw new Error("bridge host surface must be an object");
  }
  const surfaceInput = cover
    ? sanitizeCoverSurface(options.surface)
    : options.surface;
  const validatedAnswers = validateControlEntries(
    recordEntries(options.answers, "answers"),
    "answers",
    BRIDGE_MAX_ANSWERS,
    (value) => utf8ByteLength(value) <= BRIDGE_VALUE_MAX_BYTES,
  );
  const draftEntries = validateControlEntries(
    recordEntries(options.draft, "draft"),
    "draft",
    BRIDGE_MAX_DRAFT_ENTRIES,
    (value) => Array.from(value).length <= BRIDGE_DRAFT_MAX_CHARS,
  );
  const textScale = options.textScale;

  const initialThemeEnvelope = parseEnvelopeOrThrow({
    type: "theme",
    content: { documentId, theme: options.theme },
  });
  if (initialThemeEnvelope.type !== "theme") {
    throw new Error("invalid bridge theme envelope");
  }
  let currentTheme: BridgeTheme = initialThemeEnvelope.content.theme;

  validateSurface(surfaceInput, documentId, currentTheme, initialHeld);
  let currentSurface: BridgeDeclaredSurface = cloneSurface(surfaceInput);

  const declaredQuestions = new Set(currentSurface.questions);
  const storedAnswers = new Map<string, string>();
  for (const entry of validatedAnswers) {
    if (declaredQuestions.has(entry.name)) {
      storedAnswers.set(entry.name, entry.value);
    }
  }

  const snapshotStoredAnswers = (): BridgeControlValue[] =>
    Array.from(storedAnswers.entries())
      .sort(([left], [right]) => (left < right ? -1 : left > right ? 1 : 0))
      .map(([name, value]) => ({ name, value }));

  const buildThemeEnvelope = (
    theme: BridgeThemeValue,
  ): Extract<BridgeEnvelope, { type: "theme" }> => {
    const parsed = parseEnvelopeOrThrow({
      type: "theme",
      content: { documentId, theme },
    });
    if (parsed.type !== "theme") {
      throw new Error("invalid bridge theme envelope");
    }
    return parsed;
  };

  const buildInitEnvelope = (
    theme: BridgeTheme,
  ): Extract<BridgeEnvelope, { type: "init" }> => {
    const questions = new Set(currentSurface.questions);
    const answers = snapshotStoredAnswers().filter((entry) =>
      questions.has(entry.name),
    );
    const draft = draftEntries
      .filter((entry) => questions.has(entry.name))
      .map((entry) => ({ name: entry.name, value: entry.value }));
    const content: Record<string, unknown> = {
      documentId,
      theme,
      answers,
      draft,
      surface: cloneSurface(currentSurface),
      held: initialHeld,
    };
    if (textScale !== undefined) {
      content["textScale"] = textScale;
    }
    if (expandState !== undefined) {
      content["expandState"] = expandState;
    }
    const parsed = parseEnvelopeOrThrow({ type: "init", content });
    if (parsed.type !== "init") {
      throw new Error("invalid bridge init envelope");
    }
    return parsed;
  };

  const activateEnvelope = parseEnvelopeOrThrow({
    type: "activate",
    content: { documentId },
  });
  if (activateEnvelope.type !== "activate") {
    throw new Error("invalid bridge activate envelope");
  }
  const pingEnvelope = parseEnvelopeOrThrow({
    type: "ping",
    content: { documentId },
  });
  if (pingEnvelope.type !== "ping") {
    throw new Error("invalid bridge ping envelope");
  }
  // Validate host-provided init options up front instead of at ready time.
  buildInitEnvelope(currentTheme);

  let state: BridgeHostState = "connecting";
  let started = false;
  let disposed = false;
  let readyReceived = false;
  let queuedActivate = false;
  let running = false;
  let awaitingPong = false;
  let missed = 0;
  let stoppedCallbackFired = false;
  let watchdogHandle: unknown = null;
  let nextCollectSequence = 1;
  let pendingReads = 0;
  let findQuery: string | null = options.findQuery ?? null;
  let frameFocused = false;
  let citizenPresses = 0;
  const consumedPressIds = new Set<string>();
  const pendingCollects = new Map<string, PendingCollect>();

  const collectedValuesValid = (
    values: readonly BridgeControlValue[],
  ): boolean => {
    if (values.length > BRIDGE_QUESTIONS_MAX) return false;
    const questions = new Set(currentSurface.questions);
    const seen = new Set<string>();
    for (const value of values) {
      if (
        typeof value.name !== "string" ||
        value.name.length === 0 ||
        utf8ByteLength(value.name) > BRIDGE_CONTROL_NAME_MAX_BYTES ||
        !questions.has(value.name) ||
        seen.has(value.name) ||
        typeof value.value !== "string" ||
        utf8ByteLength(value.value) > BRIDGE_VALUE_MAX_BYTES
      ) {
        return false;
      }
      seen.add(value.name);
    }
    return true;
  };

  const handleCollected = (content: BridgeCollected): void => {
    const pending = pendingCollects.get(content.requestId);
    if (!pending) return;
    if (!collectedValuesValid(content.values)) return;
    for (const value of content.values) {
      storedAnswers.set(value.name, value.value);
    }
    pendingCollects.delete(content.requestId);
    if (pending.timer !== null && pending.timer !== undefined) {
      timers.clearTimeout(pending.timer);
    }
    pending.resolve(snapshotStoredAnswers());
  };

  const isVisible = (): boolean => {
    if (!visible) return false;
    if (!visibilityDocument) return true;
    if (visibilityDocument.hidden === true) return false;
    if (visibilityDocument.visibilityState === "hidden") return false;
    return true;
  };

  const send = (envelope: BridgeEnvelope): void => {
    const parsed = parseBridgeEnvelope(envelope);
    if (parsed === null || !isHostToChild(parsed)) {
      throw new Error("invalid outbound bridge envelope");
    }
    const target = iframe.contentWindow;
    if (!target || typeof target.postMessage !== "function") return;
    target.postMessage(parsed, "*");
  };

  const sendPing = (): void => {
    send(pingEnvelope);
    awaitingPong = true;
  };

  const stopWatchdog = (resetCounters: boolean): void => {
    if (watchdogHandle !== null && watchdogHandle !== undefined) {
      timers.clearInterval(watchdogHandle);
    }
    watchdogHandle = null;
    running = false;
    if (resetCounters) {
      awaitingPong = false;
      missed = 0;
    }
  };

  const watchdogTick = (): void => {
    if (disposed || !running) return;
    if (!isVisible()) {
      stopWatchdog(true);
      return;
    }
    if (awaitingPong) {
      missed += 1;
      if (missed >= maxMissedPings) {
        stopWatchdog(false);
        state = "stopped_responding";
        if (!stoppedCallbackFired) {
          stoppedCallbackFired = true;
          options.onStoppedResponding?.();
        }
        return;
      }
    }
    sendPing();
  };

  const startWatchdog = (): void => {
    if (
      disposed ||
      !readyReceived ||
      state === "stopped_responding" ||
      !isVisible() ||
      running
    ) {
      return;
    }
    running = true;
    awaitingPong = false;
    missed = 0;
    try {
      sendPing();
      watchdogHandle = timers.setInterval(
        watchdogTick,
        pingIntervalMs,
      );
    } catch (error) {
      running = false;
      awaitingPong = false;
      watchdogHandle = null;
      throw error;
    }
  };

  const handleReady = (content: BridgeReady): void => {
    if (readyReceived || disposed) return;
    if (!isProtocolCompatible(content.protocolVersion)) return;
    readyReceived = true;
    state = initialHeld ? "held" : "active";
    send(buildInitEnvelope(currentTheme));
    options.onReady?.();
    if (disposed) return;
    if (isVisible()) {
      startWatchdog();
    }
    if (disposed) return;
    if (queuedActivate) {
      queuedActivate = false;
      send(activateEnvelope);
      state = "active";
    }
  };

  const handleAction = (content: BridgeActionRaise): void => {
    if (cover) return;
    if (utf8ByteLength(content.value) > BRIDGE_VALUE_MAX_BYTES) return;
    if (!currentSurface.actionIds.includes(content.actionId)) return;
    options.onAction?.({
      documentId,
      actionId: content.actionId,
      value: content.value,
      source: "frame",
    });
  };

  const handleExpand = (content: BridgeExpandRequest): void => {
    if (utf8ByteLength(content.state) > BRIDGE_EXPAND_STATE_MAX_BYTES) return;
    if (!currentSurface.expandParts.includes(content.partId)) return;
    options.onExpand?.({
      documentId,
      partId: content.partId,
      state: content.state,
      source: "frame",
    });
  };

  const handleReadText = (content: BridgeReadText): void => {
    if (!currentSurface.reads.includes(content.targetId)) return;
    if (pendingReads >= BRIDGE_PENDING_READS_MAX) return;
    const readBodyText = options.readBodyText;
    if (typeof readBodyText !== "function") return;
    pendingReads += 1;
    let settled = false;
    const finish = (result: unknown): void => {
      if (settled) return;
      settled = true;
      pendingReads -= 1;
      if (disposed) return;
      if (typeof result !== "string") return;
      if (utf8ByteLength(result) > BRIDGE_VALUE_MAX_BYTES) return;
      const envelope = parseBridgeEnvelope({
        type: "read_text_result",
        content: {
          documentId,
          requestId: content.requestId,
          targetId: content.targetId,
          text: result,
        },
      });
      if (envelope === null) return;
      send(envelope);
    };
    try {
      const result = readBodyText(content.targetId);
      if (isPromiseLike(result)) {
        Promise.resolve(result).then(
          (value) => finish(value),
          () => finish(undefined),
        );
      } else {
        finish(result);
      }
    } catch {
      finish(undefined);
    }
  };

  const handleOpener = (content: BridgeOpenerRequest): void => {
    if (cover) return;
    switch (content.kind) {
      case BridgeOpenerKind.ArtifactViewer:
        if (!currentSurface.openerArtifacts.includes(content.value)) return;
        break;
      case BridgeOpenerKind.DraftInsertion:
        if (!currentSurface.openerDraftInsertion) return;
        break;
      case BridgeOpenerKind.ExternalLink:
        // parseBridgeEnvelope already enforced a safe http(s) URL.
        if (!currentSurface.openerExternalLinks.includes(content.value)) {
          return;
        }
        break;
      default:
        return;
    }
    if (citizenPresses <= 0) return;
    citizenPresses -= 1;
    options.onOpener?.({
      documentId,
      kind: content.kind,
      value: content.value,
      source: "frame",
    });
  };

  const handleFindPage = (content: BridgeFindPage): void => {
    const haystack = content.words.join(" ");
    const needle = findQuery === null ? "" : findQuery.toLowerCase();
    const marks: number[] = [];
    let count = 0;
    if (needle.length > 0) {
      const lower = haystack.toLowerCase();
      let from = 0;
      while (count < BRIDGE_FIND_COUNT_MAX) {
        const index = lower.indexOf(needle, from);
        if (index < 0) break;
        count += 1;
        if (marks.length < BRIDGE_FIND_MARKS_MAX) marks.push(index);
        from = index + needle.length;
      }
    }
    const envelope = parseBridgeEnvelope({
      type: "find_marks",
      content: {
        documentId,
        pageIndex: content.pageIndex,
        marks,
        count,
      },
    });
    if (envelope === null) return;
    send(envelope);
  };

  const handleMessage = (event: unknown): void => {
    if (disposed) return;
    if (typeof event !== "object" || event === null) return;
    const source = "source" in event ? event.source : undefined;
    const contentWindow = iframe.contentWindow;
    if (!contentWindow || source !== contentWindow) return;
    const data = "data" in event ? event.data : undefined;
    const envelope = parseBridgeEnvelope(data);
    if (envelope === null) return;
    if (!isChildToHost(envelope)) return;
    if (envelope.content.documentId !== documentId) return;
    switch (envelope.type) {
      case "ready":
        handleReady(envelope.content);
        break;
      case "resize":
        options.onResize?.({ height: envelope.content.height });
        break;
      case "pong":
        awaitingPong = false;
        missed = 0;
        break;
      case "collected":
        handleCollected(envelope.content);
        break;
      case "action":
        handleAction(envelope.content);
        break;
      case "read_text":
        handleReadText(envelope.content);
        break;
      case "expand_request":
        handleExpand(envelope.content);
        break;
      case "find_page":
        handleFindPage(envelope.content);
        break;
      case "opener_request":
        handleOpener(envelope.content);
        break;
    }
  };

  const handleVisibilityChange = (): void => {
    if (disposed) return;
    if (!isVisible()) {
      stopWatchdog(true);
      return;
    }
    if (readyReceived && state !== "stopped_responding") {
      startWatchdog();
    }
  };

  return {
    start() {
      if (disposed || started) return;
      started = true;
      messageTarget.addEventListener("message", handleMessage);
      visibilityDocument?.addEventListener(
        "visibilitychange",
        handleVisibilityChange,
      );
    },
    activate() {
      if (disposed || state === "stopped_responding") return;
      if (!readyReceived) {
        queuedActivate = true;
        return;
      }
      send(activateEnvelope);
      state = "active";
    },
    setTheme(theme) {
      if (disposed) return;
      const envelope: BridgeThemeChange =
        buildThemeEnvelope(theme).content;
      currentTheme = envelope.theme;
      if (readyReceived) {
        send({ type: "theme", content: envelope });
      }
    },
    setVisible(nextVisible) {
      if (disposed) return;
      visible = nextVisible === true;
      if (!visible) {
        stopWatchdog(true);
        return;
      }
      if (readyReceived && state !== "stopped_responding") {
        startWatchdog();
      }
    },
    collect(timeoutMs) {
      if (disposed) return Promise.resolve(snapshotStoredAnswers());
      const effectiveTimeout =
        timeoutMs === undefined ? defaultCollectTimeoutMs : timeoutMs;
      if (
        typeof effectiveTimeout !== "number" ||
        !Number.isFinite(effectiveTimeout) ||
        effectiveTimeout < 0
      ) {
        throw new Error(
          "bridge host collect timeout must be a non-negative number",
        );
      }
      const requestId = `collect-${nextCollectSequence}`;
      nextCollectSequence += 1;
      const envelope = parseEnvelopeOrThrow({
        type: "collect",
        content: { documentId, requestId },
      });
      if (envelope.type !== "collect") {
        throw new Error("invalid bridge collect envelope");
      }
      const { promise, resolve } =
        Promise.withResolvers<BridgeControlValue[]>();
      const pending: PendingCollect = { requestId, timer: null, resolve };
      pendingCollects.set(requestId, pending);
      try {
        pending.timer = timers.setTimeout(() => {
          const current = pendingCollects.get(requestId);
          if (!current) return;
          pendingCollects.delete(requestId);
          current.resolve(snapshotStoredAnswers());
        }, effectiveTimeout);
      } catch (error) {
        pendingCollects.delete(requestId);
        throw error;
      }
      try {
        send(envelope);
      } catch (error) {
        pendingCollects.delete(requestId);
        if (pending.timer !== null && pending.timer !== undefined) {
          timers.clearTimeout(pending.timer);
        }
        throw error;
      }
      return promise;
    },
    getStoredAnswers() {
      return snapshotStoredAnswers();
    },
    setDeclaredSurface(nextSurface) {
      if (disposed) return;
      const candidate = cover
        ? sanitizeCoverSurface(nextSurface)
        : nextSurface;
      validateSurface(candidate, documentId, currentTheme, initialHeld);
      const declared = new Set(candidate.questions);
      for (const name of Array.from(storedAnswers.keys())) {
        if (!declared.has(name)) storedAnswers.delete(name);
      }
      currentSurface = cloneSurface(candidate);
    },
    setFindQuery(query) {
      if (disposed) return;
      if (query !== null && typeof query !== "string") {
        throw new Error("bridge host find query must be a string or null");
      }
      findQuery = query;
    },
    setFrameFocused(focused) {
      if (disposed) return;
      frameFocused = focused === true;
    },
    isDefaultHostBindingAvailable() {
      return !frameFocused;
    },
    offerKeyPress(press) {
      if (disposed || !frameFocused) return false;
      if (!press || typeof press !== "object") return false;
      if (press.trusted !== true || press.focusedFrame !== "current") {
        return false;
      }
      if (
        typeof press.pressId !== "string" ||
        press.pressId.length === 0 ||
        utf8ByteLength(press.pressId) > BRIDGE_REQUEST_ID_MAX_BYTES ||
        consumedPressIds.has(press.pressId)
      ) {
        return false;
      }
      if (
        typeof press.key !== "string" ||
        press.key.length === 0 ||
        utf8ByteLength(press.key) > BRIDGE_KEY_MAX_BYTES
      ) {
        return false;
      }
      if (
        typeof press.code !== "string" ||
        press.code.length === 0 ||
        utf8ByteLength(press.code) > BRIDGE_KEY_MAX_BYTES
      ) {
        return false;
      }
      const {
        ctrlKey = false,
        altKey = false,
        shiftKey = false,
        metaKey = false,
      } = press;
      if (
        typeof ctrlKey !== "boolean" ||
        typeof altKey !== "boolean" ||
        typeof shiftKey !== "boolean" ||
        typeof metaKey !== "boolean"
      ) {
        return false;
      }
      const envelope = parseBridgeEnvelope({
        type: "key_offer",
        content: {
          documentId,
          key: press.key,
          code: press.code,
          ctrlKey,
          altKey,
          shiftKey,
          metaKey,
        },
      });
      if (envelope === null || envelope.type !== "key_offer") return false;
      consumedPressIds.add(press.pressId);
      send(envelope);
      return true;
    },
    noteCitizenPress() {
      if (disposed) return;
      citizenPresses += 1;
    },
    pendingReadCount() {
      return pendingReads;
    },
    getState() {
      return state;
    },
    dispose() {
      if (disposed) return;
      disposed = true;
      state = "disposed";
      stopWatchdog(true);
      for (const pending of pendingCollects.values()) {
        if (pending.timer !== null && pending.timer !== undefined) {
          timers.clearTimeout(pending.timer);
        }
        pending.resolve(snapshotStoredAnswers());
      }
      pendingCollects.clear();
      queuedActivate = false;
      if (started) {
        messageTarget.removeEventListener("message", handleMessage);
        visibilityDocument?.removeEventListener(
          "visibilitychange",
          handleVisibilityChange,
        );
        started = false;
      }
    },
  };
}

export function createCoverBridgeHost(
  options: BridgeHostCoverOptions,
): BridgeHostHandle {
  if (!options || typeof options !== "object") {
    throw new Error("bridge host options are required");
  }
  if (typeof options.expandState !== "string") {
    throw new Error("bridge host expandState must be a string");
  }
  if (utf8ByteLength(options.expandState) > BRIDGE_EXPAND_STATE_MAX_BYTES) {
    throw new Error("bridge host expandState is too large");
  }
  if (
    typeof options.surface !== "object" ||
    options.surface === null ||
    Array.isArray(options.surface)
  ) {
    throw new Error("bridge host surface must be an object");
  }
  return createBridgeHost({
    ...options,
    surface: sanitizeCoverSurface(options.surface),
    cover: true,
  });
}
