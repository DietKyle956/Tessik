import { describe, expect, test } from "bun:test";
import vm from "node:vm";
import { buildBridgeText } from "../../scripts/build-bridge";
import {
  FakeChildWindow,
  FakeDocument,
  FakeElement,
  FakeParentTarget,
} from "./test-doubles";

function makeCardFrame() {
  const doc = new FakeDocument();
  const meta = new FakeElement("meta");
  meta.setAttribute("name", "tessik-document-id");
  meta.setAttribute("content", "doc-entry");
  doc.meta = meta;
  const win = new FakeChildWindow(new FakeParentTarget());
  const parent = win.parent as FakeParentTarget;
  return { doc, win, parent };
}

describe("bridge entry globals", () => {
  test("attaches the child bridge when window and document are accessor globals", async () => {
    const { doc, win, parent } = makeCardFrame();
    const scope: Record<string, unknown> = {};
    Object.defineProperty(scope, "window", {
      configurable: true,
      enumerable: true,
      get: () => win,
    });
    Object.defineProperty(scope, "document", {
      configurable: true,
      enumerable: true,
      get: () => doc,
    });
    const context = vm.createContext(scope);

    vm.runInContext(await buildBridgeText(), context);

    expect(win.tessikBridge).toBeDefined();
    expect(parent.messages.length).toBeGreaterThan(0);
    expect(JSON.parse(JSON.stringify(parent.messages[0].message))).toEqual({
      type: "ready",
      content: { documentId: "doc-entry", protocolVersion: "1.0.0" },
    });
    expect(
      Object.getOwnPropertyDescriptor(scope, "TessikBridge"),
    ).toBeUndefined();
  });

  test("reads accessor globals inherited from the global prototype", async () => {
    const { doc, win, parent } = makeCardFrame();
    const scope: Record<string, unknown> = {
      __tessikWindow: win,
      __tessikDocument: doc,
    };
    const context = vm.createContext(scope);
    vm.runInContext(
      `const prototype = {};
       Object.defineProperty(prototype, "window", {
         configurable: true,
         get() { return __tessikWindow; },
       });
       Object.defineProperty(prototype, "document", {
         configurable: true,
         get() { return __tessikDocument; },
       });
       Object.setPrototypeOf(globalThis, prototype);`,
      context,
    );

    vm.runInContext(await buildBridgeText(), context);

    expect(win.tessikBridge).toBeDefined();
    expect(parent.messages.length).toBeGreaterThan(0);
    expect(JSON.parse(JSON.stringify(parent.messages[0].message))).toEqual({
      type: "ready",
      content: { documentId: "doc-entry", protocolVersion: "1.0.0" },
    });
  });

  test("installs the host bridge on non-card documents with accessor globals", async () => {
    const doc = new FakeDocument();
    const win = new FakeChildWindow(new FakeParentTarget());
    const scope: Record<string, unknown> = {};
    Object.defineProperty(scope, "window", {
      configurable: true,
      enumerable: true,
      get: () => win,
    });
    Object.defineProperty(scope, "document", {
      configurable: true,
      enumerable: true,
      get: () => doc,
    });
    const context = vm.createContext(scope);

    vm.runInContext(await buildBridgeText(), context);

    expect(win.tessikBridge).toBeUndefined();
    const host = Object.getOwnPropertyDescriptor(scope, "TessikBridge");
    expect(host?.value).toBeDefined();
    const hostValue = host?.value;
    expect(typeof hostValue).toBe("object");
    const createBridgeHost =
      typeof hostValue === "object" &&
      hostValue !== null &&
      "createBridgeHost" in hostValue
        ? hostValue.createBridgeHost
        : undefined;
    expect(typeof createBridgeHost).toBe("function");
  });
});
