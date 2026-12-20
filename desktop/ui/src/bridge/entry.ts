import { attachChildBridge, resolveBridgeDocumentId } from "./child";
import type { ChildDocument, ChildWindow } from "./child";
import { BRIDGE_PROTOCOL_VERSION } from "./constants";
import { createBridgeHost, createCoverBridgeHost } from "./parent";

function propertyDescriptor(
  target: object,
  name: string,
): PropertyDescriptor | undefined {
  let current: object | null = target;
  while (current !== null) {
    const descriptor = Object.getOwnPropertyDescriptor(current, name);
    if (descriptor !== undefined) return descriptor;
    current = Object.getPrototypeOf(current);
  }
  return undefined;
}

function globalProperty(name: string): unknown {
  const descriptor = propertyDescriptor(globalThis, name);
  if (descriptor === undefined) return undefined;
  if ("value" in descriptor) return descriptor.value;
  if (typeof descriptor.get === "function") {
    try {
      return descriptor.get.call(globalThis);
    } catch {
      return undefined;
    }
  }
  return undefined;
}

function hasPropertyKey(
  value: unknown,
  key: string,
): value is Record<string, unknown> {
  return (
    typeof value === "object" &&
    value !== null &&
    key in value
  );
}

const rawWindow = globalProperty("window");
const rawScopeDocument = globalProperty("document");
let win: Record<string, unknown> | null = null;
if (typeof rawWindow === "object" && rawWindow !== null) {
  win = rawWindow as Record<string, unknown>;
}
const documentCandidate =
  win !== null && hasPropertyKey(win, "document")
    ? win.document
    : rawScopeDocument;

let isCardDocument = false;
if (
  win !== null &&
  hasPropertyKey(win, "parent") &&
  win.parent !== null &&
  win.parent !== undefined &&
  win.parent !== win &&
  typeof documentCandidate === "object" &&
  documentCandidate !== null
) {
  // DOM document boundary: resolveBridgeDocumentId only reads DOM metadata.
  const childDocument = documentCandidate as ChildDocument;
  isCardDocument = resolveBridgeDocumentId(childDocument) !== null;
}

if (isCardDocument && win !== null) {
  if (!hasPropertyKey(win, "tessikBridge") || win.tessikBridge === undefined) {
    // DOM window boundary: the browser card frame supplies this surface.
    const childWindow = win as unknown as ChildWindow;
    const childDocument = documentCandidate as ChildDocument;
    attachChildBridge({ window: childWindow, document: childDocument });
  }
} else if (globalProperty("TessikBridge") === undefined) {
  const api = Object.freeze({
    createBridgeHost,
    createCoverBridgeHost,
    protocolVersion: BRIDGE_PROTOCOL_VERSION,
  });
  Object.defineProperty(globalThis, "TessikBridge", {
    value: api,
    configurable: true,
    writable: true,
    enumerable: true,
  });
}
