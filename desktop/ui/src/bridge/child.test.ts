import { describe, expect, test } from "bun:test";
import { attachChildBridge } from "./child";
import { BridgeOpenerKind } from "./envelope";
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

function surface(overrides: Record<string, unknown> = {}) {
  return {
    actionIds: ["approve"],
    questions: [],
    reads: [],
    expandParts: [],
    openerArtifacts: [],
    openerExternalLinks: [],
    openerDraftInsertion: false,
    ...overrides,
  };
}

function initEnvelope(overrides: Record<string, unknown> = {}) {
  return {
    type: "init",
    content: {
      documentId: "doc-1",
      theme: "dark",
      answers: [],
      draft: [],
      surface: surface(),
      held: true,
      ...overrides,
    },
  };
}

function makeControl(
  tagName: string,
  name?: string,
  type?: string,
): FakeElement {
  const control = new FakeElement(tagName);
  if (name !== undefined) control.setAttribute("name", name);
  if (type !== undefined) control.setAttribute("type", type);
  return control;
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
      [
        "documentId",
        "onActivate",
        "onFindMarks",
        "onKeyOffer",
        "onTheme",
        "protocolVersion",
        "raiseAction",
        "reportFindPage",
        "requestExpand",
        "requestOpener",
        "requestReadText",
        "requestResize",
      ],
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
        surface: surface({
          questions: ["q1", "c1", "c2", "c3", "c4", "r1", "t1", "s1"],
        }),
        answers: [
          { name: "q1", value: "answer" },
          { name: "c1", value: "true" },
          { name: "c2", value: "0" },
          { name: "c3", value: "false" },
          { name: "c4", value: "" },
          { name: "r1", value: "no" },
          { name: "t1", value: "from-answer" },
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

describe("child declared surface and collect", () => {
  test("reapplies answers and draft by name across revisions and drops absent names", () => {
    const { doc, win, parent } = makeEnv();
    const q1 = makeControl("input", "q1");
    const q2 = makeControl("input", "q2");
    doc.controls.push(q1, q2);
    const handle = attachChildBridge({ window: win, document: doc });
    parent.clear();

    hostMessage(
      win,
      initEnvelope({
        surface: surface({ questions: ["q1", "q2"] }),
        answers: [{ name: "q1", value: "first-answer" }],
        draft: [{ name: "q2", value: "first-draft" }],
        expandState: "part-1",
      }),
    );
    expect(q1.value).toBe("first-answer");
    expect(q2.value).toBe("first-draft");

    const nextQ1 = makeControl("input", "q1");
    const nextQ3 = makeControl("input", "q3");
    doc.controls = [nextQ1, nextQ3];
    hostMessage(
      win,
      initEnvelope({
        surface: surface({ questions: ["q1", "q3"] }),
        answers: [{ name: "q1", value: "second-answer" }],
        draft: [{ name: "q3", value: "second-draft" }],
      }),
    );
    expect(nextQ1.value).toBe("second-answer");
    expect(nextQ3.value).toBe("second-draft");
    expect(q2.value).toBe("first-draft");

    parent.clear();
    hostMessage(win, {
      type: "collect",
      content: { documentId: "doc-1", requestId: "req-revision" },
    });
    expect(lastMessage(parent)).toEqual({
      type: "collected",
      content: {
        documentId: "doc-1",
        requestId: "req-revision",
        values: [
          { name: "q1", value: "second-answer" },
          { name: "q3", value: "second-draft" },
        ],
      },
    });
    handle.dispose();
  });

  test("collect reads fresh declared control values and excludes unnamed or undeclared controls", () => {
    const { doc, win, parent } = makeEnv();
    const q1 = makeControl("input", "q1");
    const checkbox = makeControl("input", "c1", "checkbox");
    checkbox.checked = false;
    const radioYes = makeControl("input", "r1", "radio");
    radioYes.setAttribute("value", "yes");
    radioYes.value = "yes";
    const radioNo = makeControl("input", "r1", "radio");
    radioNo.setAttribute("value", "no");
    radioNo.value = "no";
    radioNo.checked = true;
    const textarea = makeControl("textarea", "t1");
    textarea.value = "old-body";
    const select = makeControl("select", "s1");
    select.value = "opt1";
    const unnamed = makeControl("input");
    unnamed.value = "stage-only-unnamed";
    const undeclared = makeControl("input", "other");
    undeclared.value = "stage-only-undeclared";
    doc.controls.push(
      q1,
      checkbox,
      radioYes,
      radioNo,
      textarea,
      select,
      unnamed,
      undeclared,
    );
    const handle = attachChildBridge({ window: win, document: doc });
    parent.clear();
    hostMessage(
      win,
      initEnvelope({
        surface: surface({
          questions: ["q1", "c1", "r1", "t1", "s1", "missing"],
        }),
      }),
    );
    parent.clear();

    q1.value = "fresh";
    checkbox.checked = false;
    radioNo.checked = false;
    radioYes.checked = true;
    textarea.value = "new-body";
    select.value = "opt2";
    unnamed.value = "changed-stage-unnamed";
    undeclared.value = "changed-stage-undeclared";
    hostMessage(win, {
      type: "collect",
      content: { documentId: "doc-1", requestId: "req-1" },
    });

    expect(parent.messages.length).toBe(1);
    expect(parent.messages[0].message).toEqual({
      type: "collected",
      content: {
        documentId: "doc-1",
        requestId: "req-1",
        values: [
          { name: "q1", value: "fresh" },
          { name: "c1", value: "false" },
          { name: "r1", value: "yes" },
          { name: "t1", value: "new-body" },
          { name: "s1", value: "opt2" },
        ],
      },
    });

    q1.value = "second";
    checkbox.checked = true;
    radioYes.checked = false;
    radioNo.checked = true;
    textarea.value = "second-body";
    select.value = "opt3";
    hostMessage(win, {
      type: "collect",
      content: { documentId: "doc-1", requestId: "req-2" },
    });
    expect(parent.messages.length).toBe(2);
    expect(lastMessage(parent)).toEqual({
      type: "collected",
      content: {
        documentId: "doc-1",
        requestId: "req-2",
        values: [
          { name: "q1", value: "second" },
          { name: "c1", value: "true" },
          { name: "r1", value: "no" },
          { name: "t1", value: "second-body" },
          { name: "s1", value: "opt3" },
        ],
      },
    });
    handle.dispose();
  });

  test("init and collect never read frame storage", () => {
    const { doc, win, parent } = makeEnv();
    const touched: number[] = [];
    const trap = (target: object, property: string): void => {
      Object.defineProperty(target, property, {
        configurable: true,
        get() {
          touched.push(1);
          throw new Error(`frame storage ${property} accessed`);
        },
      });
    };
    trap(win, "localStorage");
    trap(win, "sessionStorage");
    trap(doc, "localStorage");
    trap(doc, "sessionStorage");
    const control = makeControl("input", "q1");
    control.value = "typed";
    doc.controls.push(control);
    const handle = attachChildBridge({ window: win, document: doc });
    parent.clear();
    hostMessage(
      win,
      initEnvelope({
        surface: surface({ questions: ["q1"] }),
        answers: [{ name: "q1", value: "initial" }],
      }),
    );
    expect(control.value).toBe("initial");
    control.value = "updated";
    hostMessage(win, {
      type: "collect",
      content: { documentId: "doc-1", requestId: "req-storage" },
    });
    expect(lastMessage(parent)).toEqual({
      type: "collected",
      content: {
        documentId: "doc-1",
        requestId: "req-storage",
        values: [{ name: "q1", value: "updated" }],
      },
    });
    expect(touched).toEqual([]);
    handle.dispose();
  });
});

describe("child declared actions and expand requests", () => {
  test("raiseAction requires a declared action and bounded value", () => {
    const { doc, win, parent } = makeEnv();
    const handle = attachChildBridge({ window: win, document: doc });
    parent.clear();
    const globalRecord = win.tessikBridge as {
      raiseAction(actionId: string, value: string): boolean;
    };

    expect(globalRecord.raiseAction("approve", "confirm")).toBe(false);
    expect(parent.messages.length).toBe(0);

    hostMessage(
      win,
      initEnvelope({
        surface: surface({ actionIds: ["approve", "decline"] }),
      }),
    );
    parent.clear();

    expect(globalRecord.raiseAction("approve", "confirm")).toBe(true);
    expect(parent.messages.length).toBe(1);
    expect(parent.messages[0].message).toEqual({
      type: "action",
      content: {
        documentId: "doc-1",
        actionId: "approve",
        value: "confirm",
      },
    });
    expect(parent.messages[0].targetOrigin).toBe("*");

    expect(globalRecord.raiseAction("effectful", "confirm")).toBe(false);
    expect(
      globalRecord.raiseAction("approve", "x".repeat(4097)),
    ).toBe(false);
    expect(
      globalRecord.raiseAction("approve", "é".repeat(2049)),
    ).toBe(false);
    expect(
      globalRecord.raiseAction(123 as unknown as string, "confirm"),
    ).toBe(false);
    expect(globalRecord.raiseAction("", "confirm")).toBe(false);
    expect(parent.messages.length).toBe(1);

    expect(globalRecord.raiseAction("decline", "")).toBe(true);
    expect(
      globalRecord.raiseAction("approve", "x".repeat(4096)),
    ).toBe(true);
    expect(
      globalRecord.raiseAction("approve", "é".repeat(2048)),
    ).toBe(true);
    expect(parent.messages.length).toBe(4);

    handle.dispose();
    expect(globalRecord.raiseAction("approve", "after-dispose")).toBe(false);
    expect(parent.messages.length).toBe(4);
  });

  test("requestExpand requires a declared part and bounded state", () => {
    const { doc, win, parent } = makeEnv();
    const handle = attachChildBridge({ window: win, document: doc });
    parent.clear();
    const globalRecord = win.tessikBridge as {
      requestExpand(partId: string, state: string): boolean;
    };

    expect(globalRecord.requestExpand("part-1", "expanded")).toBe(false);
    expect(parent.messages.length).toBe(0);

    hostMessage(
      win,
      initEnvelope({
        surface: surface({ expandParts: ["part-1"] }),
      }),
    );
    parent.clear();

    expect(globalRecord.requestExpand("part-1", "expanded")).toBe(true);
    expect(parent.messages.length).toBe(1);
    expect(parent.messages[0].message).toEqual({
      type: "expand_request",
      content: {
        documentId: "doc-1",
        partId: "part-1",
        state: "expanded",
      },
    });
    expect(parent.messages[0].targetOrigin).toBe("*");

    expect(globalRecord.requestExpand("part-2", "expanded")).toBe(false);
    expect(globalRecord.requestExpand("part-1", "s".repeat(4097))).toBe(false);
    expect(globalRecord.requestExpand("part-1", "é".repeat(2049))).toBe(false);
    expect(
      globalRecord.requestExpand(
        123 as unknown as string,
        "expanded",
      ),
    ).toBe(false);
    expect(globalRecord.requestExpand("part-1", 1 as unknown as string)).toBe(
      false,
    );
    expect(parent.messages.length).toBe(1);

    expect(globalRecord.requestExpand("part-1", "")).toBe(true);
    expect(globalRecord.requestExpand("part-1", "s".repeat(4096))).toBe(true);
    expect(globalRecord.requestExpand("part-1", "é".repeat(2048))).toBe(true);
    expect(parent.messages.length).toBe(4);

    handle.dispose();
    expect(globalRecord.requestExpand("part-1", "expanded")).toBe(false);
    expect(parent.messages.length).toBe(4);
  });
});

describe("child one-shot read requests", () => {
  test("requestReadText requires a declared target and resolves only the matching valid result", async () => {
    const { doc, win, parent } = makeEnv();
    const handle = attachChildBridge({ window: win, document: doc });
    parent.clear();
    const globalRecord = win.tessikBridge as {
      requestReadText(targetId: string): Promise<string | null>;
    };

    await expect(globalRecord.requestReadText("read-1")).resolves.toBeNull();
    expect(parent.messages.length).toBe(0);

    hostMessage(
      win,
      initEnvelope({
        surface: surface({ reads: ["read-1", "read-2"] }),
      }),
    );
    parent.clear();

    await expect(globalRecord.requestReadText("other")).resolves.toBeNull();
    await expect(
      globalRecord.requestReadText(123 as unknown as string),
    ).resolves.toBeNull();
    expect(parent.messages.length).toBe(0);

    let settled = false;
    const pending = globalRecord.requestReadText("read-1").then((value) => {
      settled = true;
      return value;
    });
    expect(parent.messages.length).toBe(1);
    const sent = parent.messages[0].message as {
      type: string;
      content: {
        documentId: string;
        requestId: string;
        targetId: string;
      };
    };
    expect(sent.type).toBe("read_text");
    expect(sent.content.documentId).toBe("doc-1");
    expect(sent.content.targetId).toBe("read-1");
    expect(sent.content.requestId.length).toBeGreaterThan(0);
    const requestId = sent.content.requestId;

    hostMessage(win, {
      type: "read_text_result",
      content: {
        documentId: "doc-1",
        requestId: "stale-request",
        targetId: "read-1",
        text: "stale",
      },
    });
    hostMessage(win, {
      type: "read_text_result",
      content: {
        documentId: "doc-1",
        requestId,
        targetId: "read-2",
        text: "wrong-target",
      },
    });
    hostMessage(win, {
      type: "read_text_result",
      content: {
        documentId: "doc-1",
        requestId,
        targetId: "read-1",
        text: "x".repeat(4097),
      },
    });
    hostMessage(win, {
      type: "read_text_result",
      content: {
        documentId: "other",
        requestId,
        targetId: "read-1",
        text: "wrong-doc",
      },
    });
    await Promise.resolve();
    expect(settled).toBe(false);

    hostMessage(win, {
      type: "read_text_result",
      content: {
        documentId: "doc-1",
        requestId,
        targetId: "read-1",
        text: "Read text",
      },
    });
    await expect(pending).resolves.toBe("Read text");

    hostMessage(win, {
      type: "read_text_result",
      content: {
        documentId: "doc-1",
        requestId,
        targetId: "read-1",
        text: "duplicate",
      },
    });
    expect(parent.messages.length).toBe(1);
    handle.dispose();
  });

  test("concurrent reads match by requestId and dispose resolves pending reads null", async () => {
    const { doc, win, parent } = makeEnv();
    const handle = attachChildBridge({ window: win, document: doc });
    const globalRecord = win.tessikBridge as {
      requestReadText(targetId: string): Promise<string | null>;
    };
    hostMessage(
      win,
      initEnvelope({
        surface: surface({ reads: ["read-1", "read-2"] }),
      }),
    );
    parent.clear();

    const first = globalRecord.requestReadText("read-1");
    const second = globalRecord.requestReadText("read-2");
    expect(parent.messages.length).toBe(2);
    const firstSent = parent.messages[0].message as {
      content: { requestId: string };
    };
    const secondSent = parent.messages[1].message as {
      content: { requestId: string };
    };
    expect(firstSent.content.requestId).not.toBe(
      secondSent.content.requestId,
    );

    hostMessage(win, {
      type: "read_text_result",
      content: {
        documentId: "doc-1",
        requestId: secondSent.content.requestId,
        targetId: "read-2",
        text: "second",
      },
    });
    await expect(second).resolves.toBe("second");
    hostMessage(win, {
      type: "read_text_result",
      content: {
        documentId: "doc-1",
        requestId: firstSent.content.requestId,
        targetId: "read-1",
        text: "first",
      },
    });
    await expect(first).resolves.toBe("first");

    const third = globalRecord.requestReadText("read-1");
    expect(parent.messages.length).toBe(3);
    const thirdSent = parent.messages[2].message as {
      content: { requestId: string };
    };
    expect(thirdSent.content.requestId).not.toBe(
      firstSent.content.requestId,
    );

    handle.dispose();
    await expect(third).resolves.toBeNull();
    await expect(globalRecord.requestReadText("read-1")).resolves.toBeNull();
    expect(parent.messages.length).toBe(3);
  });
});

describe("child find, key offer, and opener", () => {
  test("reportFindPage sends bounded page words and never carries a query", () => {
    const { doc, win, parent } = makeEnv();
    const handle = attachChildBridge({ window: win, document: doc });
    parent.clear();
    const globalRecord = win.tessikBridge as {
      reportFindPage(pageIndex: number, words: string[]): boolean;
    };

    expect(globalRecord.reportFindPage(1, ["alpha", "beta"])).toBe(true);
    expect(parent.messages.length).toBe(1);
    expect(parent.messages[0].message).toEqual({
      type: "find_page",
      content: {
        documentId: "doc-1",
        pageIndex: 1,
        words: ["alpha", "beta"],
      },
    });
    expect(parent.messages[0].targetOrigin).toBe("*");

    const reportWithExtra = globalRecord.reportFindPage as (
      ...args: unknown[]
    ) => boolean;
    expect(reportWithExtra(2, ["gamma"], "typed-query-secret")).toBe(true);
    expect(parent.messages.length).toBe(2);
    expect(parent.messages[1].message).toEqual({
      type: "find_page",
      content: {
        documentId: "doc-1",
        pageIndex: 2,
        words: ["gamma"],
      },
    });
    expect(
      JSON.stringify(parent.messages[1].message).includes(
        "typed-query-secret",
      ),
    ).toBe(false);

    for (const pageIndex of [-1, 10001, 1.5, Number.NaN]) {
      expect(globalRecord.reportFindPage(pageIndex, ["alpha"])).toBe(false);
    }
    expect(globalRecord.reportFindPage(0, ["a".repeat(129)])).toBe(false);
    expect(globalRecord.reportFindPage(0, ["é".repeat(65)])).toBe(false);
    expect(
      globalRecord.reportFindPage(0, Array.from({ length: 257 }, () => "a")),
    ).toBe(false);
    expect(
      globalRecord.reportFindPage(0, [123 as unknown as string]),
    ).toBe(false);
    expect(
      globalRecord.reportFindPage(0, "words" as unknown as string[]),
    ).toBe(false);
    expect(parent.messages.length).toBe(2);

    const boundaryWords = Array.from({ length: 256 }, (_, index) =>
      index === 0 ? "a".repeat(128) : "b",
    );
    expect(globalRecord.reportFindPage(10000, boundaryWords)).toBe(true);
    expect(parent.messages.length).toBe(3);

    handle.dispose();
    expect(globalRecord.reportFindPage(0, ["after-dispose"])).toBe(false);
    expect(parent.messages.length).toBe(3);
  });

  test("onFindMarks delivers host marks, isolates listener errors, and unsubscribes", () => {
    const { doc, win, parent } = makeEnv();
    const handle = attachChildBridge({ window: win, document: doc });
    parent.clear();
    const globalRecord = win.tessikBridge as {
      onFindMarks(
        listener: (marks: {
          documentId: string;
          pageIndex: number;
          marks: number[];
          count: number;
        }) => void,
      ): () => void;
    };
    const first: unknown[] = [];
    const second: unknown[] = [];
    const unsubscribe = globalRecord.onFindMarks((marks) => {
      first.push(marks);
    });
    globalRecord.onFindMarks(() => {
      throw new Error("find listener boom");
    });
    globalRecord.onFindMarks((marks) => {
      second.push(marks);
    });

    hostMessage(win, {
      type: "find_marks",
      content: {
        documentId: "doc-1",
        pageIndex: 1,
        marks: [10, 240],
        count: 2,
      },
    });
    const expected = {
      documentId: "doc-1",
      pageIndex: 1,
      marks: [10, 240],
      count: 2,
    };
    expect(first).toEqual([expected]);
    expect(second).toEqual([expected]);

    unsubscribe();
    hostMessage(win, {
      type: "find_marks",
      content: {
        documentId: "doc-1",
        pageIndex: 2,
        marks: [],
        count: 0,
      },
    });
    expect(first).toEqual([expected]);
    expect(second.length).toBe(2);

    hostMessage(win, {
      type: "find_marks",
      content: {
        documentId: "other",
        pageIndex: 3,
        marks: [],
        count: 0,
      },
    });
    hostMessage(win, {
      type: "find_marks",
      content: {
        documentId: "doc-1",
        pageIndex: 3,
        marks: [1000001],
        count: 1,
      },
    });
    hostMessage(win, {
      type: "find_marks",
      content: {
        documentId: "doc-1",
        pageIndex: 3,
        marks: [1],
        count: 1,
      },
    }, { other: true });
    hostMessage(win, {
      type: "collected",
      content: {
        documentId: "doc-1",
        requestId: "req-1",
        values: [],
      },
    });
    expect(second.length).toBe(2);
    expect(parent.messages.length).toBe(0);
    handle.dispose();
  });

  test("onKeyOffer delivers host key offers and child exposes no key synthesis API", () => {
    const { doc, win, parent } = makeEnv();
    const handle = attachChildBridge({ window: win, document: doc });
    parent.clear();
    const globalRecord = win.tessikBridge as {
      onKeyOffer(
        listener: (offer: {
          documentId: string;
          key: string;
          code: string;
          ctrlKey: boolean;
          altKey: boolean;
          shiftKey: boolean;
          metaKey: boolean;
        }) => void,
      ): () => void;
    };
    const first: unknown[] = [];
    const second: unknown[] = [];
    const unsubscribe = globalRecord.onKeyOffer((offer) => {
      first.push(offer);
    });
    globalRecord.onKeyOffer(() => {
      throw new Error("key listener boom");
    });
    globalRecord.onKeyOffer((offer) => {
      second.push(offer);
    });

    hostMessage(win, {
      type: "key_offer",
      content: {
        documentId: "doc-1",
        key: "k",
        code: "KeyK",
        ctrlKey: true,
        altKey: false,
        shiftKey: true,
        metaKey: false,
      },
    });
    const expected = {
      documentId: "doc-1",
      key: "k",
      code: "KeyK",
      ctrlKey: true,
      altKey: false,
      shiftKey: true,
      metaKey: false,
    };
    expect(first).toEqual([expected]);
    expect(second).toEqual([expected]);

    hostMessage(win, {
      type: "key_offer",
      content: {
        documentId: "doc-1",
        key: "",
        code: "KeyK",
        ctrlKey: false,
        altKey: false,
        shiftKey: false,
        metaKey: false,
      },
    });
    hostMessage(win, {
      type: "key_offer",
      content: {
        documentId: "other",
        key: "k",
        code: "KeyK",
        ctrlKey: false,
        altKey: false,
        shiftKey: false,
        metaKey: false,
      },
    });
    hostMessage(win, {
      type: "key_offer",
      content: {
        documentId: "doc-1",
        key: "k",
        code: "KeyK",
        ctrlKey: false,
        altKey: false,
        shiftKey: false,
        metaKey: false,
      },
    }, { other: true });
    expect(second.length).toBe(1);

    unsubscribe();
    hostMessage(win, {
      type: "key_offer",
      content: {
        documentId: "doc-1",
        key: "Enter",
        code: "Enter",
        ctrlKey: false,
        altKey: false,
        shiftKey: false,
        metaKey: false,
      },
    });
    expect(first).toEqual([expected]);
    expect(second.length).toBe(2);

    const keys = Object.keys(globalRecord as Record<string, unknown>);
    for (const forbidden of [
      "keyOffer",
      "sendKeyOffer",
      "offerKey",
      "requestFocus",
      "focus",
    ]) {
      expect(keys).not.toContain(forbidden);
    }
    expect(parent.messages.length).toBe(0);
    handle.dispose();
  });

  test("requestOpener sends valid openers and refuses unsafe or invalid values", () => {
    const { doc, win, parent } = makeEnv();
    const handle = attachChildBridge({ window: win, document: doc });
    const globalRecord = win.tessikBridge as {
      requestOpener(kind: BridgeOpenerKind, value: string): boolean;
    };
    hostMessage(
      win,
      initEnvelope({
        surface: surface({
          openerArtifacts: ["artifact-1"],
          openerExternalLinks: ["https://example.com/docs"],
          openerDraftInsertion: true,
        }),
      }),
    );
    parent.clear();

    expect(
      globalRecord.requestOpener(
        BridgeOpenerKind.ExternalLink,
        "https://example.com/docs",
      ),
    ).toBe(true);
    expect(parent.messages[0].message).toEqual({
      type: "opener_request",
      content: {
        documentId: "doc-1",
        kind: "external_link",
        value: "https://example.com/docs",
      },
    });
    expect(parent.messages[0].targetOrigin).toBe("*");
    expect(
      globalRecord.requestOpener(
        BridgeOpenerKind.ArtifactViewer,
        "artifact-1",
      ),
    ).toBe(true);
    expect(parent.messages[1].message).toEqual({
      type: "opener_request",
      content: {
        documentId: "doc-1",
        kind: "artifact_viewer",
        value: "artifact-1",
      },
    });
    expect(
      globalRecord.requestOpener(
        BridgeOpenerKind.DraftInsertion,
        "unsent words",
      ),
    ).toBe(true);
    expect(parent.messages[2].message).toEqual({
      type: "opener_request",
      content: {
        documentId: "doc-1",
        kind: "draft_insertion",
        value: "unsent words",
      },
    });

    for (const unsafe of [
      "",
      "javascript:alert(1)",
      "http://",
      "https://user@example.com",
      "ftp://example.com",
      "https://example.com/\n",
      "https://example.com/" + "a".repeat(4096),
    ]) {
      expect(
        globalRecord.requestOpener(BridgeOpenerKind.ExternalLink, unsafe),
      ).toBe(false);
    }
    expect(
      globalRecord.requestOpener(BridgeOpenerKind.ArtifactViewer, ""),
    ).toBe(false);
    expect(
      globalRecord.requestOpener(
        BridgeOpenerKind.ArtifactViewer,
        "x".repeat(4097),
      ),
    ).toBe(false);
    expect(
      globalRecord.requestOpener(
        "unknown" as BridgeOpenerKind,
        "artifact-1",
      ),
    ).toBe(false);
    expect(
      globalRecord.requestOpener(
        BridgeOpenerKind.ArtifactViewer,
        123 as unknown as string,
      ),
    ).toBe(false);
    expect(parent.messages.length).toBe(3);

    handle.dispose();
    expect(
      globalRecord.requestOpener(
        BridgeOpenerKind.ExternalLink,
        "https://example.com/docs",
      ),
    ).toBe(false);
    expect(parent.messages.length).toBe(3);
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

  test("activate restores pre-marked body scripts parsed after attach once", () => {
    const { doc, win } = makeEnv();
    const headScript = new FakeElement("script");
    headScript.setAttribute("type", "text/x-tessik-held");
    headScript.setAttribute("data-tessik-held", "true");
    headScript.setAttribute("data-tessik-original-type", "");
    headScript.setAttribute("id", "head-held");
    headScript.textContent = "headRan = 1";
    headScript.text = "headRan = 1";
    doc.body.appendChild(headScript);
    doc.scripts.push(headScript);

    const handle = attachChildBridge({ window: win, document: doc });
    expect(handle.isHeld()).toBe(true);

    const bodyScript = new FakeElement("script");
    bodyScript.setAttribute("type", "text/x-tessik-held");
    bodyScript.setAttribute("data-tessik-held", "true");
    bodyScript.setAttribute("data-tessik-original-type", "module");
    bodyScript.setAttribute("id", "body-held");
    bodyScript.textContent = "bodyRan = 1";
    bodyScript.text = "bodyRan = 1";
    doc.body.appendChild(bodyScript);
    doc.scripts.push(bodyScript);

    const dataBlock = new FakeElement("script");
    dataBlock.setAttribute("type", "application/json");
    dataBlock.textContent = '{"held":true}';
    doc.body.appendChild(dataBlock);
    doc.scripts.push(dataBlock);

    hostMessage(win, { type: "activate", content: { documentId: "doc-1" } });
    expect(handle.isHeld()).toBe(false);
    expect(doc.body.children.length).toBe(3);

    const restoredHead = doc.body.children[0];
    expect(restoredHead).not.toBe(headScript);
    expect(restoredHead.getAttribute("id")).toBe("head-held");
    expect(restoredHead.hasAttribute("type")).toBe(false);
    expect(restoredHead.textContent).toBe("headRan = 1");

    const restoredBody = doc.body.children[1];
    expect(restoredBody).not.toBe(bodyScript);
    expect(restoredBody.getAttribute("id")).toBe("body-held");
    expect(restoredBody.getAttribute("type")).toBe("module");
    expect(restoredBody.hasAttribute("data-tessik-held")).toBe(false);
    expect(restoredBody.textContent).toBe("bodyRan = 1");

    expect(doc.body.children[2]).toBe(dataBlock);
    expect(dataBlock.getAttribute("type")).toBe("application/json");

    const afterFirstActivate = [...doc.body.children];
    hostMessage(win, { type: "activate", content: { documentId: "doc-1" } });
    expect(doc.body.children).toEqual(afterFirstActivate);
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
