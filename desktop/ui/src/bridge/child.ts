import {
  BRIDGE_ACTION_ID_MAX_BYTES,
  BRIDGE_EXPAND_STATE_MAX_BYTES,
  BRIDGE_PENDING_READS_MAX,
  BRIDGE_PROTOCOL_VERSION,
  BRIDGE_RESIZE_HEIGHT_MAX,
  BRIDGE_VALUE_MAX_BYTES,
} from "./constants";
import {
  isHostToChild,
  parseBridgeEnvelope,
  type BridgeEnvelope,
  type BridgeFindMarks,
  type BridgeInit,
  type BridgeKeyOffer,
  type BridgeOpenerKind,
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
  onFindMarks(listener: (marks: BridgeFindMarks) => void): () => void;
  onKeyOffer(listener: (offer: BridgeKeyOffer) => void): () => void;
  requestResize(): void;
  reportFindPage(pageIndex: number, words: string[]): boolean;
  raiseAction(actionId: string, value: string): boolean;
  requestExpand(partId: string, state: string): boolean;
  requestReadText(targetId: string): Promise<string | null>;
  requestOpener(kind: BridgeOpenerKind, value: string): boolean;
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

function utf8ByteLength(value: string): number {
  let bytes = 0;
  for (let index = 0; index < value.length; index += 1) {
    const code = value.charCodeAt(index);
    if (code < 0x80) {
      bytes += 1;
    } else if (code < 0x800) {
      bytes += 2;
    } else if (code >= 0xd800 && code <= 0xdbff) {
      const next =
        index + 1 < value.length ? value.charCodeAt(index + 1) : 0;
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

function listFormControls(doc: ChildDocument): BridgeElement[] {
  const controls = doc.querySelectorAll("input,textarea,select");
  if (controls === null || controls === undefined) return [];
  const iterable = controls as Partial<Iterable<BridgeElement>>;
  return typeof iterable[Symbol.iterator] === "function"
    ? Array.from(iterable as Iterable<BridgeElement>)
    : Array.from(controls as ArrayLike<BridgeElement>);
}

function controlName(control: BridgeElement): string | null {
  const name = getAttribute(control, "name") ?? control.name;
  return typeof name === "string" ? name : null;
}

function inputType(control: BridgeElement): string {
  return (
    getAttribute(control, "type") ??
    control.type ??
    ""
  ).toLowerCase();
}

function controlStringValue(control: BridgeElement): string {
  if (typeof control.value === "string") return control.value;
  return getAttribute(control, "value") ?? "";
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
  const declared = new Set(init.surface.questions);
  for (const control of listFormControls(doc)) {
    const name = controlName(control);
    if (name === null || !declared.has(name) || !values.has(name)) continue;
    const value = values.get(name);
    if (value === undefined) continue;
    const tagName = elementTagName(control);
    if (tagName === "INPUT") {
      const type = inputType(control);
      if (type === "checkbox") {
        control.checked = value !== "" && value !== "false" && value !== "0";
      } else if (type === "radio") {
        const radioValue = controlStringValue(control);
        control.checked = radioValue === value;
      } else {
        control.value = value;
      }
    } else {
      control.value = value;
    }
  }
}

function readControlGroupValue(group: BridgeElement[]): string {
  const first = group[0];
  if (first === undefined) return "";
  if (elementTagName(first) === "INPUT") {
    const type = inputType(first);
    if (type === "checkbox") {
      const checked = group.some(
        (control) =>
          elementTagName(control) === "INPUT" &&
          inputType(control) === "checkbox" &&
          control.checked === true,
      );
      return checked ? "true" : "false";
    }
    if (type === "radio") {
      for (const control of group) {
        if (
          elementTagName(control) === "INPUT" &&
          inputType(control) === "radio" &&
          control.checked === true
        ) {
          return controlStringValue(control);
        }
      }
      return "";
    }
  }
  return controlStringValue(first);
}

function collectFormValues(
  doc: ChildDocument,
  init: BridgeInit,
): Array<{ name: string; value: string }> {
  const declared = init.surface.questions;
  if (declared.length === 0) return [];
  const declaredSet = new Set(declared);
  const groups = new Map<string, BridgeElement[]>();
  for (const control of listFormControls(doc)) {
    const name = controlName(control);
    if (name === null || !declaredSet.has(name)) continue;
    const group = groups.get(name);
    if (group === undefined) {
      groups.set(name, [control]);
    } else {
      group.push(control);
    }
  }
  const values: Array<{ name: string; value: string }> = [];
  for (const name of declared) {
    const group = groups.get(name);
    if (group === undefined || group.length === 0) continue;
    values.push({ name, value: readControlGroupValue(group) });
  }
  return values;
}

interface ChildGlobalDependencies {
  themeListeners: Set<(theme: string) => void>;
  activateListeners: Set<() => void>;
  findMarksListeners: Set<(marks: BridgeFindMarks) => void>;
  keyOfferListeners: Set<(offer: BridgeKeyOffer) => void>;
  requestResize: () => void;
  reportFindPage: (pageIndex: number, words: string[]) => boolean;
  raiseAction: (actionId: string, value: string) => boolean;
  requestExpand: (partId: string, state: string) => boolean;
  requestReadText: (targetId: string) => Promise<string | null>;
  requestOpener: (kind: BridgeOpenerKind, value: string) => boolean;
}

function composeGlobal(
  documentId: string,
  deps: ChildGlobalDependencies,
): TessikBridgeChildGlobal {
  return Object.freeze({
    documentId,
    protocolVersion: BRIDGE_PROTOCOL_VERSION,
    onTheme(listener: (theme: string) => void) {
      if (typeof listener !== "function") return () => {};
      deps.themeListeners.add(listener);
      return () => {
        deps.themeListeners.delete(listener);
      };
    },
    onActivate(listener: () => void) {
      if (typeof listener !== "function") return () => {};
      deps.activateListeners.add(listener);
      return () => {
        deps.activateListeners.delete(listener);
      };
    },
    onFindMarks(listener: (marks: BridgeFindMarks) => void) {
      if (typeof listener !== "function") return () => {};
      deps.findMarksListeners.add(listener);
      return () => {
        deps.findMarksListeners.delete(listener);
      };
    },
    onKeyOffer(listener: (offer: BridgeKeyOffer) => void) {
      if (typeof listener !== "function") return () => {};
      deps.keyOfferListeners.add(listener);
      return () => {
        deps.keyOfferListeners.delete(listener);
      };
    },
    requestResize() {
      deps.requestResize();
    },
    reportFindPage(pageIndex: number, words: string[]) {
      return deps.reportFindPage(pageIndex, words);
    },
    raiseAction(actionId: string, value: string) {
      return deps.raiseAction(actionId, value);
    },
    requestExpand(partId: string, state: string) {
      return deps.requestExpand(partId, state);
    },
    requestReadText(targetId: string) {
      return deps.requestReadText(targetId);
    },
    requestOpener(kind: BridgeOpenerKind, value: string) {
      return deps.requestOpener(kind, value);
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
  const findMarksListeners = new Set<(marks: BridgeFindMarks) => void>();
  const keyOfferListeners = new Set<(offer: BridgeKeyOffer) => void>();
  let state: BridgeInit | null = null;
  let lastHeight: number | null = null;
  let disposed = false;
  let resizeObserver: ChildResizeObserver | null = null;
  let resizeListenerAttached = false;
  let nextReadRequestId = 0;
  const pendingReads = new Map<
    string,
    { targetId: string; resolve: (value: string | null) => void }
  >();

  const parentTarget = (): ChildMessageTarget | null => {
    const parent = win.parent;
    if (!parent || typeof parent.postMessage !== "function") return null;
    return parent;
  };

  const postToParent = (envelope: BridgeEnvelope): boolean => {
    if (disposed) return false;
    const parent = parentTarget();
    if (parent === null) return false;
    const parsed = parseBridgeEnvelope(envelope);
    if (parsed === null) return false;
    try {
      parent.postMessage(parsed, "*");
      return true;
    } catch {
      return false;
    }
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

  const notifyFindMarks = (marks: BridgeFindMarks): void => {
    for (const listener of Array.from(findMarksListeners)) {
      try {
        listener(marks);
      } catch {
        // Listener failures must not break bridge message processing.
      }
    }
  };

  const notifyKeyOffer = (offer: BridgeKeyOffer): void => {
    for (const listener of Array.from(keyOfferListeners)) {
      try {
        listener(offer);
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
      case "collect": {
        const values = state === null ? [] : collectFormValues(doc, state);
        postToParent({
          type: "collected",
          content: {
            documentId,
            requestId: envelope.content.requestId,
            values,
          },
        });
        break;
      }
      case "read_text_result": {
        const pending = pendingReads.get(envelope.content.requestId);
        if (pending === undefined) break;
        if (pending.targetId !== envelope.content.targetId) break;
        pendingReads.delete(envelope.content.requestId);
        pending.resolve(envelope.content.text);
        break;
      }
      case "find_marks": {
        notifyFindMarks(envelope.content);
        break;
      }
      case "key_offer": {
        notifyKeyOffer(envelope.content);
        break;
      }
      default:
        break;
    }
  };

  const raiseAction = (actionId: string, value: string): boolean => {
    if (typeof actionId !== "string" || typeof value !== "string") return false;
    if (actionId.length === 0) return false;
    if (utf8ByteLength(actionId) > BRIDGE_ACTION_ID_MAX_BYTES) return false;
    if (utf8ByteLength(value) > BRIDGE_VALUE_MAX_BYTES) return false;
    if (state === null || !state.surface.actionIds.includes(actionId)) {
      return false;
    }
    return postToParent({
      type: "action",
      content: { documentId, actionId, value },
    });
  };

  const requestExpand = (partId: string, expandState: string): boolean => {
    if (typeof partId !== "string" || typeof expandState !== "string") {
      return false;
    }
    if (utf8ByteLength(expandState) > BRIDGE_EXPAND_STATE_MAX_BYTES) {
      return false;
    }
    if (state === null || !state.surface.expandParts.includes(partId)) {
      return false;
    }
    return postToParent({
      type: "expand_request",
      content: { documentId, partId, state: expandState },
    });
  };

  const requestReadText = (targetId: string): Promise<string | null> => {
    if (disposed || typeof targetId !== "string") {
      return Promise.resolve(null);
    }
    if (state === null || !state.surface.reads.includes(targetId)) {
      return Promise.resolve(null);
    }
    if (pendingReads.size >= BRIDGE_PENDING_READS_MAX) {
      return Promise.resolve(null);
    }
    nextReadRequestId += 1;
    const requestId = `read-${nextReadRequestId}`;
    const { promise, resolve } = Promise.withResolvers<string | null>();
    pendingReads.set(requestId, { targetId, resolve });
    const sent = postToParent({
      type: "read_text",
      content: { documentId, requestId, targetId },
    });
    if (!sent) {
      pendingReads.delete(requestId);
      resolve(null);
    }
    return promise;
  };

  const reportFindPage = (pageIndex: number, words: string[]): boolean => {
    if (typeof pageIndex !== "number" || !Array.isArray(words)) return false;
    if (!words.every((word) => typeof word === "string")) return false;
    return postToParent({
      type: "find_page",
      content: {
        documentId,
        pageIndex,
        words: Array.from(words),
      },
    });
  };

  const requestOpener = (
    kind: BridgeOpenerKind,
    value: string,
  ): boolean => {
    if (typeof kind !== "string" || typeof value !== "string") return false;
    return postToParent({
      type: "opener_request",
      content: { documentId, kind, value },
    });
  };

  const globalObject = composeGlobal(documentId, {
    themeListeners,
    activateListeners,
    findMarksListeners,
    keyOfferListeners,
    requestResize: reportResize,
    reportFindPage,
    raiseAction,
    requestExpand,
    requestReadText,
    requestOpener,
  });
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
      findMarksListeners.clear();
      keyOfferListeners.clear();
      for (const pending of pendingReads.values()) {
        pending.resolve(null);
      }
      pendingReads.clear();
      motion.dispose();
    },
    isHeld() {
      return motion.isHeld();
    },
  };
}
