import {
  BRIDGE_PING_INTERVAL_MS,
  BRIDGE_WATCHDOG_MAX_MISSES,
} from "./constants";
import {
  isChildToHost,
  isProtocolCompatible,
  parseBridgeEnvelope,
  type BridgeEnvelope,
  type BridgeInit,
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
}

export interface BridgeHostFrame {
  contentWindow: {
    postMessage(message: unknown, targetOrigin: string): void;
  } | null;
}

export interface BridgeHostResizeInfo {
  height: number;
}

export interface BridgeHostOptions {
  iframe: BridgeHostFrame;
  documentId: string;
  theme: BridgeThemeValue;
  textScale?: number;
  answers?: Record<string, string>;
  draft?: Record<string, string>;
  actionIds: readonly string[];
  held?: boolean;
  visible?: boolean;
  pingIntervalMs?: number;
  maxMissedPings?: number;
  timers?: BridgeHostTimers;
  messageTarget?: BridgeHostMessageTarget;
  visibilityDocument?: BridgeHostVisibilityDocument;
  onReady?: () => void;
  onResize?: (info: BridgeHostResizeInfo) => void;
  onStoppedResponding?: () => void;
}

export interface BridgeHostHandle {
  start(): void;
  activate(): void;
  setTheme(theme: BridgeThemeValue): void;
  setVisible(visible: boolean): void;
  getState(): BridgeHostState;
  dispose(): void;
}

interface ControlEntry {
  name: string;
  value: string;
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
  if (!Array.isArray(options.actionIds)) {
    throw new Error("bridge host actionIds must be an array");
  }
  const actionIds = Array.from(options.actionIds);
  const answers = recordEntries(options.answers, "answers");
  const draft = recordEntries(options.draft, "draft");
  const textScale = options.textScale;

  const initialThemeEnvelope = parseEnvelopeOrThrow({
    type: "theme",
    content: { documentId, theme: options.theme },
  });
  if (initialThemeEnvelope.type !== "theme") {
    throw new Error("invalid bridge theme envelope");
  }
  let currentTheme: BridgeTheme = initialThemeEnvelope.content.theme;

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
    const content: Record<string, unknown> = {
      documentId,
      theme,
      answers,
      draft,
      actionIds,
      held: initialHeld,
    };
    if (textScale !== undefined) {
      content["textScale"] = textScale;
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

  const isVisible = (): boolean => {
    if (!visible) return false;
    if (!visibilityDocument) return true;
    if (visibilityDocument.hidden === true) return false;
    if (visibilityDocument.visibilityState === "hidden") return false;
    return true;
  };

  const send = (envelope: BridgeEnvelope): void => {
    const parsed = parseBridgeEnvelope(envelope);
    if (parsed === null) {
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
    getState() {
      return state;
    },
    dispose() {
      if (disposed) return;
      disposed = true;
      state = "disposed";
      stopWatchdog(true);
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
