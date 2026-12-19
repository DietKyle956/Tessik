import { describe, expect, test } from "bun:test";
import { attachChildBridge } from "./child";
import {
  FakeAnimation,
  FakeChildWindow,
  FakeDocument,
  FakeElement,
  FakeParentTarget,
  FakeResizeObserver,
} from "./test-doubles";

function makeEnv(options: { documentId?: string | null; via?: "meta" | "dataset" | "attribute" } = {}) {
  const doc = new FakeDocument();
  const documentId =
    options.documentId === undefined ? "doc-1" : options.documentId;
  const via = options.via ?? "meta";
  if (documentId !== null && documentId.length > 0) {
    if (via === "meta") {
      const meta = new FakeElement("meta");
      meta.setAttribute("name", "tessik-document-id");
      meta.setAttribute("content", documentId);
      doc.meta = meta;
    } else if (via === "dataset") {
      doc.documentElement.dataset["tessikDocumentId"] = documentId;
    } else {
      doc.documentElement.setAttribute("data-tessik-document-id", documentId);
    }
  }
  doc.documentElement.scrollHeight = 300;
  const win = new FakeChildWindow(new FakeParentTarget());
  const parent = win.parent as FakeParentTarget;
  return { doc, win, parent };
}

function messages(parent: FakeParentTarget): unknown[] {
  return parent.messages.map((entry) => entry.message);
}

function lastMessage(parent: FakeParentTarget): unknown {
  const entries = parent.messages;
  return entries[entries.length - 1]?.message;
}

function hostMessage(win: FakeChildWindow, message: unknown, source?: unknown): void {
  win.dispatchMessage(message, source === undefined ? win.parent : source);
}

function initEnvelope(overrides: Record<string, unknown> = {}) {
  return {
    type: "init",
    content: {
      documentId: "doc-1",
      theme: "dark",
      answers: [],
      draft: [],
      actionIds: ["approve"],
      held: true,
      ...overrides,
    },
  };
}

describe("resolve document id and ready", () => {
  test("resolves id from meta, dataset, and data attribute", () => {
    for (const via of ["meta", "dataset", "attribute"] as const) {
      const { doc, win, parent } = makeEnv({ documentId: "doc-xyz", via });
      const handle = attachChildBridge({ window: win, document: doc });
      expect(messages(parent)[0]).toEqual({
        type: "ready",
        content: { documentId: "doc-xyz", protocolVersion: "1.0.0" },
      });
      expect(parent.messages[0].targetOrigin).toBe("*");
      handle.dispose();
    }
  });

  test("fails closed when document id is missing or empty", () => {
    for (const documentId of [null, ""]) {
      const { doc, win, parent } = makeEnv({ documentId });
      const handle = attachChildBridge({ window: win, document: doc });
      expect(parent.messages.length).toBe(0);
      expect(win.listenerCount("message")).toBe(0);
      expect(doc.head.children.length).toBe(0);
      expect(handle.isHeld()).toBe(false);
      handle.dispose();
      handle.dispose();
    }
  });

  test("meta empty falls back to documentElement id", () => {
    const { doc, win, parent } = makeEnv({ documentId: "doc-1" });
    const emptyMeta = new FakeElement("meta");
    emptyMeta.setAttribute("content", "");
    doc.meta = emptyMeta;
    doc.documentElement.setAttribute("data-tessik-document-id", "doc-fallback");
    const handle = attachChildBridge({ window: win, document: doc });
    expect(messages(parent)[0]).toEqual({
      type: "ready",
      content: { documentId: "doc-fallback", protocolVersion: "1.0.0" },
    });
    handle.dispose();
  });

  test("born held: pauses scripts, injects style, exposes frozen global", () => {
    const { doc, win, parent } = makeEnv();
    const script = new FakeElement("script");
    script.textContent = "window.ran = true";
    doc.body.appendChild(script);
    doc.scripts.push(script);
    const animation = new FakeAnimation();
    doc.animations = [animation];

    const handle = attachChildBridge({ window: win, document: doc });
    expect(handle.isHeld()).toBe(true);
    expect(script.getAttribute("type")).toBe("text/x-tessik-held");
    expect(doc.head.children.length).toBe(1);
    expect(animation.pauseCalls).toBe(1);
    expect(messages(parent).length).toBe(1);
    expect(parent.messages[0].targetOrigin).toBe("*");

    const globalObject = win.tessikBridge;
    expect(globalObject).toBeDefined();
    if (globalObject === undefined) throw new Error("missing global");
    expect(Object.isFrozen(globalObject)).toBe(true);
    expect(Object.keys(globalObject).sort()).toEqual(
      ["documentId", "onActivate", "onTheme", "protocolVersion", "requestResize"],
    );
    const record = globalObject as Record<string, unknown>;
    expect(record["documentId"]).toBe("doc-1");
    expect(record["protocolVersion"]).toBe("1.0.0");
    expect("postMessage" in record).toBe(false);
    expect("actionIds" in record).toBe(false);
    handle.dispose();
  });
});

describe("child message filtering", () => {
  test("ignores wrong source, wrong direction, wrong documentId, and malformed data", () => {
    const { doc, win, parent } = makeEnv();
    const handle = attachChildBridge({ window: win, document: doc });
    parent.clear();

    hostMessage(win, initEnvelope(), { other: true });
    hostMessage(win, { type: "ready", content: { documentId: "doc-1", protocolVersion: "1.0.0" } });
    hostMessage(win, { type: "resize", content: { documentId: "doc-1", height: 100 } });
    hostMessage(win, { type: "pong", content: { documentId: "doc-1" } });
    hostMessage(win, { type: "theme", content: { documentId: "other", theme: "light" } });
    hostMessage(win, { type: "theme", content: { documentId: "doc-1", theme: "sepia" } });
    hostMessage(win, { type: "theme", content: { documentId: "doc-1", theme: "light", extra: 1 } });
    hostMessage(win, "not json");
    hostMessage(win, null);
    hostMessage(win, initEnvelope({ extra: true }));

    expect(parent.messages.length).toBe(0);
    expect(handle.isHeld()).toBe(true);
    handle.dispose();
  });
});

describe("child init handling", () => {
  test("applies theme, textScale, form controls, held state, and resize", () => {
    const { doc, win, parent } = makeEnv();
    const text = new FakeElement("input");
    text.setAttribute("name", "q1");
    const checkboxOn = new FakeElement("input");
    checkboxOn.setAttribute("name", "c1");
    checkboxOn.setAttribute("type", "checkbox");
    const checkboxZero = new FakeElement("input");
    checkboxZero.setAttribute("name", "c2");
    checkboxZero.setAttribute("type", "checkbox");
    const checkboxFalse = new FakeElement("input");
    checkboxFalse.setAttribute("name", "c3");
    checkboxFalse.setAttribute("type", "checkbox");
    const checkboxEmpty = new FakeElement("input");
    checkboxEmpty.setAttribute("name", "c4");
    checkboxEmpty.setAttribute("type", "checkbox");
    const radioYes = new FakeElement("input");
    radioYes.setAttribute("name", "r1");
    radioYes.setAttribute("type", "radio");
    radioYes.setAttribute("value", "yes");
    radioYes.value = "yes";
    const radioNo = new FakeElement("input");
    radioNo.setAttribute("name", "r1");
    radioNo.setAttribute("type", "radio");
    radioNo.setAttribute("value", "no");
    radioNo.value = "no";
    const textarea = new FakeElement("textarea");
    textarea.setAttribute("name", "t1");
    const select = new FakeElement("select");
    select.setAttribute("name", "s1");
    const untouched = new FakeElement("input");
    untouched.setAttribute("name", "other");
    untouched.value = "stay";
    doc.controls.push(
      text,
      checkboxOn,
      checkboxZero,
      checkboxFalse,
      checkboxEmpty,
      radioYes,
      radioNo,
      textarea,
      select,
      untouched,
    );
    const script = new FakeElement("script");
    doc.body.appendChild(script);
    doc.scripts.push(script);
    doc.documentElement.scrollHeight = 480;

    const handle = attachChildBridge({ window: win, document: doc });
    parent.clear();

    hostMessage(
      win,
      initEnvelope({
        theme: "light",
        textScale: 125,
        held: true,
        answers: [
          { name: "q1", value: "answer" },
          { name: "c1", value: "true" },
          { name: "c2", value: "0" },
          { name: "c3", value: "false" },
          { name: "c4", value: "" },
          { name: "r1", value: "no" },
          { name: "t1", value: "from-answer" },
          { name: "undeclared", value: "x" },
        ],
        draft: [
          { name: "t1", value: "from-draft" },
          { name: "s1", value: "opt2" },
        ],
      }),
    );

    expect(doc.documentElement.getAttribute("data-theme")).toBe("light");
    expect(doc.documentElement.getAttribute("data-text-scale")).toBe("125");
    expect(text.value).toBe("answer");
    expect(checkboxOn.checked).toBe(true);
    expect(checkboxZero.checked).toBe(false);
    expect(checkboxFalse.checked).toBe(false);
    expect(checkboxEmpty.checked).toBe(false);
    expect(radioYes.checked).toBe(false);
    expect(radioNo.checked).toBe(true);
    expect(textarea.value).toBe("from-draft");
    expect(select.value).toBe("opt2");
    expect(untouched.value).toBe("stay");
    expect(handle.isHeld()).toBe(true);
    expect(script.getAttribute("type")).toBe("text/x-tessik-held");
    expect(parent.messages.length).toBe(1);
    expect(lastMessage(parent)).toEqual({
      type: "resize",
      content: { documentId: "doc-1", height: 480 },
    });
    expect(parent.messages[0].targetOrigin).toBe("*");

    hostMessage(win, initEnvelope({ theme: "dark" }));
    expect(doc.documentElement.getAttribute("data-theme")).toBe("dark");
    expect(doc.documentElement.hasAttribute("data-text-scale")).toBe(false);
    expect(lastMessage(parent)).toEqual({
      type: "resize",
      content: { documentId: "doc-1", height: 480 },
    });
    expect(parent.messages.length).toBe(1);
    handle.dispose();
  });

  test("held false activates motion and reports resize; resize clamps", () => {
    const { doc, win, parent } = makeEnv();
    const script = new FakeElement("script");
    doc.body.appendChild(script);
    doc.scripts.push(script);
    doc.documentElement.scrollHeight = 200000;
    const handle = attachChildBridge({ window: win, document: doc });
    parent.clear();

    hostMessage(win, initEnvelope({ held: false }));
    expect(handle.isHeld()).toBe(false);
    expect(doc.body.children[0]).not.toBe(script);
    expect(doc.head.children.length).toBe(0);
    expect(lastMessage(parent)).toEqual({
      type: "resize",
      content: { documentId: "doc-1", height: 100000 },
    });
    handle.dispose();
  });
});

describe("child theme, ping, activate", () => {
  test("theme updates attribute and notifies frozen global listeners", () => {
    const { doc, win, parent } = makeEnv();
    const handle = attachChildBridge({ window: win, document: doc });
    parent.clear();
    const globalRecord = win.tessikBridge as {
      onTheme(listener: (theme: string) => void): () => void;
    };
    const seen: string[] = [];
    const unsubscribe = globalRecord.onTheme((theme) => seen.push(theme));
    globalRecord.onTheme(() => {
      throw new Error("listener boom");
    });
    const second: string[] = [];
    globalRecord.onTheme((theme) => second.push(theme));

    hostMessage(win, {
      type: "theme",
      content: { documentId: "doc-1", theme: "light" },
    });
    expect(doc.documentElement.getAttribute("data-theme")).toBe("light");
    expect(seen).toEqual(["light"]);
    expect(second).toEqual(["light"]);

    unsubscribe();
    hostMessage(win, {
      type: "theme",
      content: { documentId: "doc-1", theme: "dark" },
    });
    expect(seen).toEqual(["light"]);
    expect(second).toEqual(["light", "dark"]);
    handle.dispose();
  });

  test("ping replies with pong and targetOrigin *", () => {
    const { doc, win, parent } = makeEnv();
    const handle = attachChildBridge({ window: win, document: doc });
    parent.clear();
    hostMessage(win, { type: "ping", content: { documentId: "doc-1" } });
    expect(parent.messages.length).toBe(1);
    expect(parent.messages[0].message).toEqual({
      type: "pong",
      content: { documentId: "doc-1" },
    });
    expect(parent.messages[0].targetOrigin).toBe("*");
    expect(handle.isHeld()).toBe(true);
    handle.dispose();
  });

  test("activate restores motion, notifies listeners, and reports resize", () => {
    const { doc, win, parent } = makeEnv();
    const script = new FakeElement("script");
    script.textContent = "activateMe()";
    doc.body.appendChild(script);
    doc.scripts.push(script);
    const svg = new FakeElement("svg");
    doc.svgs.push(svg);
    const animation = new FakeAnimation();
    doc.animations = [animation];
    const handle = attachChildBridge({ window: win, document: doc });
    parent.clear();
    let activated = 0;
    const globalRecord = win.tessikBridge as {
      onActivate(listener: () => void): () => void;
    };
    globalRecord.onActivate(() => {
      activated += 1;
    });
    globalRecord.onActivate(() => {
      throw new Error("ignored");
    });

    doc.documentElement.scrollHeight = 777;
    hostMessage(win, { type: "activate", content: { documentId: "doc-1" } });
    expect(handle.isHeld()).toBe(false);
    expect(doc.body.children[0]).not.toBe(script);
    expect(doc.body.children[0].textContent).toBe("activateMe()");
    expect(doc.head.children.length).toBe(0);
    expect(animation.playCalls).toBe(1);
    expect(svg.unpauseAnimationsCalls).toBe(1);
    expect(activated).toBe(1);
    expect(lastMessage(parent)).toEqual({
      type: "resize",
      content: { documentId: "doc-1", height: 777 },
    });
    handle.dispose();
  });
});

describe("child resize, requestResize, and dispose", () => {
  test("resize dedupes, clamps, and requestResize uses frozen global", () => {
    const { doc, win, parent } = makeEnv();
    doc.documentElement.scrollHeight = 300;
    const handle = attachChildBridge({ window: win, document: doc });
    parent.clear();
    const globalRecord = win.tessikBridge as { requestResize(): void };

    globalRecord.requestResize();
    expect(messages(parent)).toEqual([
      { type: "resize", content: { documentId: "doc-1", height: 300 } },
    ]);

    globalRecord.requestResize();
    expect(parent.messages.length).toBe(1);

    doc.documentElement.scrollHeight = -5;
    win.dispatch("resize", {});
    expect(lastMessage(parent)).toEqual({
      type: "resize",
      content: { documentId: "doc-1", height: 0 },
    });

    doc.documentElement.scrollHeight = 100001;
    win.dispatch("resize", {});
    expect(lastMessage(parent)).toEqual({
      type: "resize",
      content: { documentId: "doc-1", height: 100000 },
    });
    expect(parent.messages.length).toBe(3);

    handle.dispose();
    expect(win.listenerCount("resize")).toBe(0);
  });

  test("uses ResizeObserver when available and disconnects on dispose", () => {
    FakeResizeObserver.instances = [];
    const { doc, win, parent } = makeEnv();
    win.ResizeObserver = FakeResizeObserver;
    const handle = attachChildBridge({ window: win, document: doc });
    parent.clear();
    expect(FakeResizeObserver.instances.length).toBe(1);
    const observer = FakeResizeObserver.instances[0];
    expect(observer.observed).toEqual([doc.documentElement]);
    expect(win.listenerCount("resize")).toBe(0);

    doc.documentElement.scrollHeight = 512;
    observer.trigger();
    expect(lastMessage(parent)).toEqual({
      type: "resize",
      content: { documentId: "doc-1", height: 512 },
    });

    handle.dispose();
    expect(observer.disconnected).toBe(true);
    parent.clear();
    hostMessage(win, { type: "ping", content: { documentId: "doc-1" } });
    doc.documentElement.scrollHeight = 600;
    observer.trigger();
    expect(parent.messages.length).toBe(0);
    expect(win.listenerCount("message")).toBe(0);
  });

  test("dispose cleans up message listener and motion without activating", () => {
    const { doc, win, parent } = makeEnv();
    const script = new FakeElement("script");
    doc.body.appendChild(script);
    doc.scripts.push(script);
    const handle = attachChildBridge({ window: win, document: doc });
    parent.clear();
    handle.dispose();
    expect(win.listenerCount("message")).toBe(0);
    expect(doc.head.children.length).toBe(0);
    expect(doc.body.children[0]).toBe(script);
    expect(handle.isHeld()).toBe(false);
    hostMessage(win, initEnvelope({ held: false }));
    expect(parent.messages.length).toBe(0);
    expect(doc.body.children[0]).toBe(script);
    handle.dispose();
  });
});
