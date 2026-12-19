import {
  BRIDGE_PROTOCOL_VERSION,
  BRIDGE_RESIZE_HEIGHT_MAX,
} from "./constants";
import {
  isHostToChild,
  parseBridgeEnvelope,
  type BridgeEnvelope,
  type BridgeInit,
} from "./envelope";
import { holdMotion, type BridgeElement } from "./motion";

export interface ChildMessageTarget {
  postMessage(message: unknown, targetOrigin: string): void;
}

export interface ChildResizeObserver {
  observe(target: unknown): void;
  disconnect(): void;
}

export interface ChildWindow {
  parent: ChildMessageTarget | null;
  addEventListener(type: string, listener: (event: unknown) => void): void;
  removeEventListener(type: string, listener: (event: unknown) => void): void;
  ResizeObserver?: new (callback: () => void) => ChildResizeObserver;
  tessikBridge?: unknown;
}

export interface ChildDocument {
  querySelector(selector: string): unknown;
  querySelectorAll(selector: string): unknown;
  documentElement: BridgeElement | null;
  body?: BridgeElement | null;
  head?: BridgeElement | null;
  createElement?(tagName: string): BridgeElement;
  currentScript?: BridgeElement | null;
  getAnimations?(): unknown;
}

export interface ChildBridgeEnv {
  window: ChildWindow;
  document: ChildDocument;
}

export interface ChildBridgeHandle {
  dispose(): void;
  isHeld(): boolean;
}

export interface TessikBridgeChildGlobal {
  readonly documentId: string;
  readonly protocolVersion: string;
  onTheme(listener: (theme: string) => void): () => void;
  onActivate(listener: () => void): () => void;
  requestResize(): void;
}

function getAttribute(element: BridgeElement, name: string): string | null {
  if (typeof element.getAttribute === "function") {
    const value = element.getAttribute(name);
    return value === undefined ? null : value;
  }
  return null;
}

function setAttribute(
  element: BridgeElement,
  name: string,
  value: string,
): void {
  element.setAttribute?.(name, value);
}

function removeAttribute(element: BridgeElement, name: string): void {
  if (typeof element.removeAttribute === "function") {
    element.removeAttribute(name);
  } else {
    element.setAttribute?.(name, "");
  }
}

function hasPropertyKey(
  value: unknown,
  key: string,
): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && key in value;
}

function readPropertyString(
  value: unknown,
  key: string,
): string | null {
  if (!hasPropertyKey(value, key)) return null;
  const property = value[key];
  return typeof property === "string" ? property : null;
}

export function resolveBridgeDocumentId(doc: ChildDocument): string | null {
  const meta =
    typeof doc.querySelector === "function"
      ? doc.querySelector('meta[name="tessik-document-id"]')
      : null;
  if (meta && typeof meta === "object") {
    const fromAttribute = readPropertyString(meta, "content");
    const metaElement = meta as BridgeElement;
    const attributeValue =
      typeof metaElement.getAttribute === "function"
        ? metaElement.getAttribute("content")
        : null;
    const content = attributeValue ?? fromAttribute;
    if (typeof content === "string" && content.length > 0) return content;
  }
  const root = doc.documentElement;
  if (root) {
    const datasetId = root.dataset?.["tessikDocumentId"];
    if (typeof datasetId === "string" && datasetId.length > 0) {
      return datasetId;
    }
    const attributeId = getAttribute(root, "data-tessik-document-id");
    if (typeof attributeId === "string" && attributeId.length > 0) {
      return attributeId;
    }
  }
  return null;
}

interface MessageEventLike {
  source?: unknown;
  data?: unknown;
}

function isMessageEvent(value: unknown): value is MessageEventLike {
  return typeof value === "object" && value !== null;
}

function elementTagName(element: BridgeElement): string {
  return typeof element.tagName === "string"
    ? element.tagName.toUpperCase()
    : "";
}

function fillFormControls(
  doc: ChildDocument,
  init: BridgeInit,
): void {
  const values = new Map<string, string>();
  for (const entry of init.answers) {
    values.set(entry.name, entry.value);
  }
  for (const entry of init.draft) {
    values.set(entry.name, entry.value);
  }
  const controls = doc.querySelectorAll("input,textarea,select");
  if (controls === null || controls === undefined) return;
  const iterable = controls as Partial<Iterable<BridgeElement>>;
  const list =
    typeof iterable[Symbol.iterator] === "function"
      ? Array.from(iterable as Iterable<BridgeElement>)
      : Array.from(controls as ArrayLike<BridgeElement>);
  for (const control of list) {
    const name = getAttribute(control, "name") ?? control.name;
    if (typeof name !== "string" || !values.has(name)) continue;
    const value = values.get(name);
    if (value === undefined) continue;
    const tagName = elementTagName(control);
    if (tagName === "INPUT") {
      const type = (
        getAttribute(control, "type") ??
        control.type ??
        ""
      ).toLowerCase();
      if (type === "checkbox") {
        control.checked = value !== "" && value !== "false" && value !== "0";
      } else if (type === "radio") {
        const radioValue =
          typeof control.value === "string"
            ? control.value
            : (getAttribute(control, "value") ?? "");
        control.checked = radioValue === value;
      } else {
        control.value = value;
      }
    } else {
      control.value = value;
    }
  }
}

function composeGlobal(
  documentId: string,
  themeListeners: Set<(theme: string) => void>,
  activateListeners: Set<() => void>,
  requestResize: () => void,
): TessikBridgeChildGlobal {
  return Object.freeze({
    documentId,
    protocolVersion: BRIDGE_PROTOCOL_VERSION,
    onTheme(listener: (theme: string) => void) {
      if (typeof listener !== "function") return () => {};
      themeListeners.add(listener);
      return () => {
        themeListeners.delete(listener);
      };
    },
    onActivate(listener: () => void) {
      if (typeof listener !== "function") return () => {};
      activateListeners.add(listener);
      return () => {
        activateListeners.delete(listener);
      };
    },
    requestResize() {
      requestResize();
    },
  });
}

export function attachChildBridge(env: ChildBridgeEnv): ChildBridgeHandle {
  const { window: win, document: doc } = env;
  const documentId = resolveBridgeDocumentId(doc);
  if (documentId === null) {
    return {
      dispose() {},
      isHeld() {
        return false;
      },
    };
  }

  const motion = holdMotion(doc);
  const themeListeners = new Set<(theme: string) => void>();
  const activateListeners = new Set<() => void>();
  let state: BridgeInit | null = null;
  let lastHeight: number | null = null;
  let disposed = false;
  let resizeObserver: ChildResizeObserver | null = null;
  let resizeListenerAttached = false;

  const parentTarget = (): ChildMessageTarget | null => {
    const parent = win.parent;
    if (!parent || typeof parent.postMessage !== "function") return null;
    return parent;
  };

  const postToParent = (envelope: BridgeEnvelope): void => {
    if (disposed) return;
    const parent = parentTarget();
    if (parent === null) return;
    const parsed = parseBridgeEnvelope(envelope);
    if (parsed === null) return;
    parent.postMessage(parsed, "*");
  };

  const measureHeight = (): number => {
    const raw =
      doc.documentElement?.scrollHeight ??
      doc.body?.scrollHeight ??
      0;
    if (typeof raw !== "number" || !Number.isFinite(raw)) return 0;
    const clamped = Math.max(
      0,
      Math.min(BRIDGE_RESIZE_HEIGHT_MAX, Math.round(raw)),
    );
    return clamped;
  };

  const reportResize = (): void => {
    if (disposed) return;
    const height = measureHeight();
    if (lastHeight === height) return;
    lastHeight = height;
    postToParent({
      type: "resize",
      content: { documentId, height },
    });
  };

  const notifyTheme = (theme: string): void => {
    for (const listener of Array.from(themeListeners)) {
      try {
        listener(theme);
      } catch {
        // Listener failures must not break bridge message processing.
      }
    }
  };

  const notifyActivate = (): void => {
    for (const listener of Array.from(activateListeners)) {
      try {
        listener();
      } catch {
        // Listener failures must not break bridge message processing.
      }
    }
  };

  const messageHandler = (event: unknown): void => {
    if (disposed || !isMessageEvent(event)) return;
    const parent = win.parent;
    if (parent === null || parent === undefined) return;
    if (event.source !== parent) return;
    const envelope = parseBridgeEnvelope(event.data);
    if (envelope === null) return;
    if (!isHostToChild(envelope)) return;
    if (envelope.content.documentId !== documentId) return;

    switch (envelope.type) {
      case "init": {
        const init = envelope.content;
        state = init;
        doc.documentElement?.setAttribute?.("data-theme", init.theme);
        if (doc.documentElement) {
          if (init.textScale !== undefined) {
            setAttribute(
              doc.documentElement,
              "data-text-scale",
              String(init.textScale),
            );
          } else {
            removeAttribute(doc.documentElement, "data-text-scale");
          }
        }
        fillFormControls(doc, init);
        if (init.held === false) {
          motion.activate();
        }
        reportResize();
        break;
      }
      case "theme": {
        if (state !== null) {
          state = { ...state, theme: envelope.content.theme };
        }
        doc.documentElement?.setAttribute?.(
          "data-theme",
          envelope.content.theme,
        );
        notifyTheme(envelope.content.theme);
        break;
      }
      case "ping": {
        postToParent({
          type: "pong",
          content: { documentId },
        });
        break;
      }
      case "activate": {
        motion.activate();
        notifyActivate();
        reportResize();
        break;
      }
      default:
        break;
    }
  };

  const globalObject = composeGlobal(
    documentId,
    themeListeners,
    activateListeners,
    reportResize,
  );
  win.tessikBridge = globalObject;

  win.addEventListener("message", messageHandler);

  const resizeCallback = (): void => {
    reportResize();
  };
  const resizeTarget = doc.documentElement ?? doc.body ?? null;
  let resizeHooked = false;
  if (
    typeof win.ResizeObserver === "function" &&
    resizeTarget !== null
  ) {
    try {
      const observer = new win.ResizeObserver(resizeCallback);
      observer.observe(resizeTarget);
      resizeObserver = observer;
      resizeHooked = true;
    } catch {
      resizeHooked = false;
    }
  }
  if (!resizeHooked) {
    win.addEventListener("resize", resizeCallback);
    resizeListenerAttached = true;
  }

  postToParent({
    type: "ready",
    content: {
      documentId,
      protocolVersion: BRIDGE_PROTOCOL_VERSION,
    },
  });

  return {
    dispose() {
      if (disposed) return;
      disposed = true;
      win.removeEventListener("message", messageHandler);
      if (resizeObserver !== null) {
        resizeObserver.disconnect();
        resizeObserver = null;
      }
      if (resizeListenerAttached) {
        win.removeEventListener("resize", resizeCallback);
        resizeListenerAttached = false;
      }
      themeListeners.clear();
      activateListeners.clear();
      motion.dispose();
    },
    isHeld() {
      return motion.isHeld();
    },
  };
}
