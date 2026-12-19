import { describe, expect, test } from "bun:test";
import {
  createBridgeHost,
  createCoverBridgeHost,
  type BridgeHostCoverOptions,
  type BridgeHostOptions,
} from "./parent";
import type { BridgeDeclaredSurface } from "./envelope";
import {
  FakeFrame,
  FakeFrameWindow,
  FakeMessageTarget,
  FakeTimers,
  FakeVisibilityDocument,
} from "./test-doubles";

function surface(
  overrides: Partial<BridgeDeclaredSurface> = {},
): BridgeDeclaredSurface {
  return {
    actionIds: [],
    questions: [],
    reads: [],
    expandParts: [],
    openerArtifacts: [],
    openerExternalLinks: [],
    openerDraftInsertion: false,
    ...overrides,
  };
}

interface SetupOptions extends Partial<BridgeHostOptions> {
  frameWindow?: FakeFrameWindow | null;
  skipStart?: boolean;
}

function setup(overrides: SetupOptions = {}) {
  const { frameWindow = new FakeFrameWindow(), skipStart, ...hostOverrides } =
    overrides;
  const iframe = new FakeFrame(frameWindow);
  const messageTarget = new FakeMessageTarget();
  const timers = new FakeTimers();
  const visibilityDocument = new FakeVisibilityDocument();
  let readyCount = 0;
  let stoppedCount = 0;
  const resizes: number[] = [];

  const host = createBridgeHost({
    iframe,
    documentId: "doc-1",
    theme: "dark",
    surface: surface({ actionIds: ["approve"], questions: ["q1", "q2"] }),
    timers,
    messageTarget,
    visibilityDocument,
    ...hostOverrides,
    onReady: () => {
      readyCount += 1;
      hostOverrides.onReady?.();
    },
    onResize: (info) => {
      resizes.push(info.height);
      hostOverrides.onResize?.(info);
    },
    onStoppedResponding: () => {
      stoppedCount += 1;
      hostOverrides.onStoppedResponding?.();
    },
  });
  if (!skipStart) host.start();
  return {
    host,
    iframe,
    frameWindow,
    messageTarget,
    timers,
    visibilityDocument,
    getReadyCount: () => readyCount,
    getStoppedCount: () => stoppedCount,
    resizes,
  };
}

function readyEnvelope(overrides: Record<string, unknown> = {}) {
  return {
    type: "ready",
    content: {
      documentId: "doc-1",
      protocolVersion: "1.0.0",
      ...overrides,
    },
  };
}

function sendChild(
  messageTarget: FakeMessageTarget,
  source: unknown,
  data: unknown,
): void {
  messageTarget.dispatch("message", { source, data });
}

function outbound(frameWindow: FakeFrameWindow): unknown[] {
  return frameWindow.messages.map((entry) => entry.message);
}

function lastOutbound(frameWindow: FakeFrameWindow): unknown {
  const messages = frameWindow.messages;
  return messages[messages.length - 1]?.message;
}

async function flushMicrotasks(): Promise<void> {
  await Promise.resolve();
  await Promise.resolve();
}

function setupCover(overrides: Partial<BridgeHostCoverOptions> = {}) {
  const frameWindow = new FakeFrameWindow();
  const iframe = new FakeFrame(frameWindow);
  const messageTarget = new FakeMessageTarget();
  const timers = new FakeTimers();
  const visibilityDocument = new FakeVisibilityDocument();
  const host = createCoverBridgeHost({
    iframe,
    documentId: "doc-1",
    theme: "dark",
    surface: surface({
      actionIds: ["approve"],
      questions: ["q1"],
      reads: ["read-1"],
      expandParts: ["part-1"],
      openerArtifacts: ["artifact-1"],
      openerExternalLinks: ["https://example.com/docs"],
      openerDraftInsertion: true,
    }),
    expandState: "part-1:state",
    timers,
    messageTarget,
    visibilityDocument,
    ...overrides,
  });
  host.start();
  return { host, iframe, frameWindow, messageTarget, timers, visibilityDocument };
}

describe("createBridgeHost validation", () => {
  test("throws on invalid host options instead of posting malformed data", () => {
    const base = {
      iframe: new FakeFrame(),
      documentId: "doc-1",
      theme: "dark" as const,
      surface: surface({ actionIds: ["approve"], questions: ["q1"] }),
      timers: new FakeTimers(),
      messageTarget: new FakeMessageTarget(),
    };
    const invalid = [
      { ...base, documentId: "" },
      { ...base, documentId: "a".repeat(129) },
      { ...base, theme: "sepia" },
      { ...base, textScale: 49 },
      { ...base, textScale: 301 },
      { ...base, textScale: 100.5 },
      { ...base, answers: { q1: "a".repeat(4097) } },
      { ...base, answers: { ["a".repeat(129)]: "v" } },
      { ...base, draft: { q1: "a".repeat(501) } },
      { ...base, surface: undefined },
      { ...base, surface: surface({ actionIds: ["a", "a"] }) },
      { ...base, surface: surface({ actionIds: ["a", "b", "c", "d", "e"] }) },
      { ...base, surface: surface({ actionIds: [""] }) },
      { ...base, surface: surface({ actionIds: ["a".repeat(129)] }) },
      { ...base, surface: surface({ questions: ["q1", "q1"] }) },
      { ...base, surface: surface({ reads: ["r", "r"] }) },
      { ...base, surface: surface({ expandParts: ["p", "p"] }) },
      { ...base, surface: surface({ openerArtifacts: ["a", "a"] }) },
      { ...base, surface: surface({ openerExternalLinks: ["javascript:alert(1)"] }) },
      {
        ...base,
        surface: { ...surface(), openerDraftInsertion: "yes" },
      },
      { ...base, surface: { ...surface(), extra: true } },
      { ...base, expandState: "s".repeat(4097) },
      { ...base, collectTimeoutMs: -1 },
      { ...base, collectTimeoutMs: Number.NaN },
      { ...base, pingIntervalMs: 0 },
      { ...base, pingIntervalMs: -5 },
      { ...base, pingIntervalMs: Number.NaN },
      { ...base, maxMissedPings: 0 },
      { ...base, maxMissedPings: 1.5 },
    ];
    for (const options of invalid) {
      expect(() => createBridgeHost(options as BridgeHostOptions)).toThrow();
    }
  });
});

describe("parent ready and init", () => {
  test("start attaches listeners; filters wrong source, documentId, direction, and malformed input", () => {
    const { host, frameWindow, messageTarget, visibilityDocument, getReadyCount } =
      setup();
    expect(host.getState()).toBe("connecting");
    expect(messageTarget.listenerCount("message")).toBe(1);
    expect(visibilityDocument.listenerCount()).toBe(1);

    const otherSource = {};
    sendChild(messageTarget, otherSource, readyEnvelope());
    sendChild(messageTarget, frameWindow, readyEnvelope({ documentId: "other" }));
    sendChild(messageTarget, frameWindow, {
      type: "init",
      content: {
        documentId: "doc-1",
        theme: "dark",
        answers: [],
        draft: [],
        surface: surface(),
        held: true,
      },
    });
    sendChild(messageTarget, frameWindow, "not json");
    sendChild(messageTarget, frameWindow, null);
    sendChild(messageTarget, frameWindow, readyEnvelope({ extra: true }));
    sendChild(messageTarget, frameWindow, readyEnvelope({ protocolVersion: "2.0.0" }));
    expect(frameWindow.messages.length).toBe(0);
    expect(getReadyCount()).toBe(0);
    expect(host.getState()).toBe("connecting");

    sendChild(messageTarget, frameWindow, readyEnvelope());
    expect(frameWindow.messages.length).toBe(2);
    expect(frameWindow.messages[0].message).toEqual(
      expect.objectContaining({ type: "init" }),
    );
    expect(frameWindow.messages[1].message).toEqual({
      type: "ping",
      content: { documentId: "doc-1" },
    });
    expect(getReadyCount()).toBe(1);
    expect(host.getState()).toBe("held");
    host.dispose();
  });

  test("ignores duplicates after first ready and ignores events with null contentWindow", () => {
    const { host, iframe, frameWindow, messageTarget, timers, getReadyCount } =
      setup();
    sendChild(messageTarget, frameWindow, readyEnvelope());
    sendChild(messageTarget, frameWindow, readyEnvelope());
    expect(frameWindow.messages.length).toBe(2);
    expect(getReadyCount()).toBe(1);

    iframe.contentWindow = null;
    sendChild(messageTarget, frameWindow, {
      type: "resize",
      content: { documentId: "doc-1", height: 100 },
    });
    expect(frameWindow.messages.length).toBe(2);
    expect(timers.activeCount()).toBe(1);
    host.dispose();
  });

  test("posts exact init fields, sorted filtered answers/draft, omitted textScale, targetOrigin *", () => {
    const declared = surface({
      actionIds: ["approve", "retry"],
      questions: ["alpha", "beta", "zeta"],
    });
    const { host, frameWindow, messageTarget } = setup({
      answers: { zeta: "last", alpha: "first", hidden: "drop" },
      draft: { beta: "draft-b", alpha: "draft-a", hidden: "drop" },
      surface: declared,
    });
    sendChild(messageTarget, frameWindow, readyEnvelope());
    expect(frameWindow.messages[0].targetOrigin).toBe("*");
    const init = frameWindow.messages[0].message as {
      type: string;
      content: Record<string, unknown>;
    };
    expect(init.type).toBe("init");
    expect(Object.keys(init.content).sort()).toEqual(
      ["answers", "documentId", "draft", "held", "surface", "theme"],
    );
    expect(init.content).toEqual({
      documentId: "doc-1",
      theme: "dark",
      answers: [
        { name: "alpha", value: "first" },
        { name: "zeta", value: "last" },
      ],
      draft: [
        { name: "alpha", value: "draft-a" },
        { name: "beta", value: "draft-b" },
      ],
      surface: declared,
      held: true,
    });
    expect("textScale" in init.content).toBe(false);
    expect(host.getStoredAnswers()).toEqual([
      { name: "alpha", value: "first" },
      { name: "zeta", value: "last" },
    ]);
    host.dispose();
  });

  test("includes textScale, expandState, and held false and sets active state", () => {
    const { host, frameWindow, messageTarget } = setup({
      held: false,
      textScale: 120,
      theme: "light",
      expandState: "part-1:s1",
      answers: {},
      draft: {},
      surface: surface(),
    });
    sendChild(messageTarget, frameWindow, readyEnvelope());
    expect(frameWindow.messages[0].message).toEqual({
      type: "init",
      content: {
        documentId: "doc-1",
        theme: "light",
        textScale: 120,
        answers: [],
        draft: [],
        surface: surface(),
        expandState: "part-1:s1",
        held: false,
      },
    });
    expect(host.getState()).toBe("active");
    host.dispose();
  });

  test("queued activate flushes after ready and init", () => {
    const { host, frameWindow, messageTarget } = setup({
      visible: false,
      held: true,
    });
    host.activate();
    expect(host.getState()).toBe("connecting");
    expect(frameWindow.messages.length).toBe(0);

    sendChild(messageTarget, frameWindow, readyEnvelope());
    expect(outbound(frameWindow)).toEqual([
      expect.objectContaining({ type: "init" }),
      { type: "activate", content: { documentId: "doc-1" } },
    ]);
    expect(host.getState()).toBe("active");
    expect(frameWindow.messages[1].targetOrigin).toBe("*");
    host.dispose();
  });

  test("activate after ready posts activate and sets active", () => {
    const { host, frameWindow, messageTarget } = setup();
    sendChild(messageTarget, frameWindow, readyEnvelope());
    frameWindow.clear();
    host.activate();
    expect(frameWindow.messages).toEqual([
      {
        message: { type: "activate", content: { documentId: "doc-1" } },
        targetOrigin: "*",
      },
    ]);
    expect(host.getState()).toBe("active");
    host.dispose();
  });

  test("setTheme before ready updates init and does not post theme", () => {
    const { host, frameWindow, messageTarget } = setup();
    host.setTheme("light");
    expect(frameWindow.messages.length).toBe(0);
    sendChild(messageTarget, frameWindow, readyEnvelope());
    const init = frameWindow.messages[0].message as {
      type: string;
      content: { theme: string };
    };
    expect(init.type).toBe("init");
    expect(init.content.theme).toBe("light");
    expect(
      outbound(frameWindow).some(
        (message) => (message as { type?: string }).type === "theme",
      ),
    ).toBe(false);
    host.dispose();
  });

  test("setTheme after ready posts theme and throws on invalid theme", () => {
    const { host, frameWindow, messageTarget } = setup();
    sendChild(messageTarget, frameWindow, readyEnvelope());
    frameWindow.clear();
    host.setTheme("light");
    expect(frameWindow.messages).toEqual([
      {
        message: {
          type: "theme",
          content: { documentId: "doc-1", theme: "light" },
        },
        targetOrigin: "*",
      },
    ]);
    expect(() => host.setTheme("sepia" as "dark")).toThrow();
    expect(frameWindow.messages.length).toBe(1);
    host.dispose();
  });
});

describe("parent questions collection", () => {
  test("collect sends fresh requestIds, validates and stores collected values", async () => {
    const { host, frameWindow, messageTarget, timers } = setup({
      answers: { q1: "initial" },
      surface: surface({ questions: ["q1", "q2"] }),
    });
    sendChild(messageTarget, frameWindow, readyEnvelope());
    frameWindow.clear();

    const pending = host.collect();
    const first = lastOutbound(frameWindow) as {
      type: string;
      content: { documentId: string; requestId: string };
    };
    expect(first.type).toBe("collect");
    expect(first.content.documentId).toBe("doc-1");
    expect(first.content.requestId.length).toBeGreaterThan(0);
    expect(timers.timeoutMsList()).toEqual([2000]);

    sendChild(messageTarget, frameWindow, {
      type: "collected",
      content: {
        documentId: "doc-1",
        requestId: first.content.requestId,
        values: [
          { name: "q2", value: "second" },
          { name: "q1", value: "first" },
        ],
      },
    });
    await expect(pending).resolves.toEqual([
      { name: "q1", value: "first" },
      { name: "q2", value: "second" },
    ]);
    expect(host.getStoredAnswers()).toEqual([
      { name: "q1", value: "first" },
      { name: "q2", value: "second" },
    ]);
    expect(timers.timeoutActiveCount()).toBe(0);

    const second = host.collect();
    const secondMessage = lastOutbound(frameWindow) as {
      type: string;
      content: { requestId: string };
    };
    expect(secondMessage.type).toBe("collect");
    expect(secondMessage.content.requestId).not.toBe(first.content.requestId);
    timers.tick();
    await expect(second).resolves.toEqual([
      { name: "q1", value: "first" },
      { name: "q2", value: "second" },
    ]);
    host.dispose();
  });

  test("collect ignores invalid responses until timeout and resolves stored answers", async () => {
    const { host, frameWindow, messageTarget, timers } = setup({
      answers: { q1: "saved" },
      surface: surface({ questions: ["q1", "q2"] }),
      collectTimeoutMs: 25,
    });
    sendChild(messageTarget, frameWindow, readyEnvelope());
    frameWindow.clear();

    let settled = false;
    const pending = host.collect().then((values) => {
      settled = true;
      return values;
    });
    const collect = lastOutbound(frameWindow) as {
      type: string;
      content: { requestId: string };
    };
    expect(timers.timeoutMsList()).toEqual([25]);

    sendChild(messageTarget, frameWindow, {
      type: "collected",
      content: {
        documentId: "doc-1",
        requestId: collect.content.requestId,
        values: [{ name: "undeclared", value: "nope" }],
      },
    });
    await Promise.resolve();
    await Promise.resolve();
    expect(settled).toBe(false);
    expect(timers.timeoutActiveCount()).toBe(1);

    timers.tick();
    await expect(pending).resolves.toEqual([{ name: "q1", value: "saved" }]);
    expect(host.getStoredAnswers()).toEqual([{ name: "q1", value: "saved" }]);

    const overridden = host.collect(75);
    expect(timers.timeoutMsList()).toEqual([75]);
    timers.tick();
    await expect(overridden).resolves.toEqual([{ name: "q1", value: "saved" }]);
    host.dispose();
  });

  test("setDeclaredSurface validates, filters stored answers, and reapplies via init", () => {
    const { host, frameWindow, messageTarget } = setup({
      skipStart: true,
      answers: { q1: "a", q2: "b" },
      surface: surface({ questions: ["q1", "q2"] }),
    });
    expect(() =>
      host.setDeclaredSurface(surface({ questions: ["q1", "q1"] })),
    ).toThrow();
    expect(host.getStoredAnswers()).toEqual([
      { name: "q1", value: "a" },
      { name: "q2", value: "b" },
    ]);

    host.setDeclaredSurface(surface({ questions: ["q1"] }));
    expect(host.getStoredAnswers()).toEqual([{ name: "q1", value: "a" }]);

    host.setDeclaredSurface(surface({ questions: ["q1", "q2"] }));
    expect(host.getStoredAnswers()).toEqual([{ name: "q1", value: "a" }]);

    host.start();
    sendChild(messageTarget, frameWindow, readyEnvelope());
    const init = frameWindow.messages[0].message as {
      type: string;
      content: {
        surface: BridgeDeclaredSurface;
        answers: { name: string; value: string }[];
      };
    };
    expect(init.content.surface.questions).toEqual(["q1", "q2"]);
    expect(init.content.answers).toEqual([{ name: "q1", value: "a" }]);
    host.dispose();
  });
});

describe("parent actions", () => {
  test("accepts declared actions and stamps source frame", () => {
    const actions: unknown[] = [];
    const { host, messageTarget, frameWindow } = setup({
      surface: surface({ actionIds: ["approve", "retry"] }),
      onAction: (event) => actions.push(event),
    });
    sendChild(messageTarget, frameWindow, readyEnvelope());

    sendChild(messageTarget, frameWindow, {
      type: "action",
      content: { documentId: "doc-1", actionId: "approve", value: "confirm" },
    });
    sendChild(messageTarget, frameWindow, {
      type: "action",
      content: {
        documentId: "doc-1",
        actionId: "retry",
        value: "a".repeat(4096),
      },
    });
    expect(actions).toEqual([
      {
        documentId: "doc-1",
        actionId: "approve",
        value: "confirm",
        source: "frame",
      },
      {
        documentId: "doc-1",
        actionId: "retry",
        value: "a".repeat(4096),
        source: "frame",
      },
    ]);
    host.dispose();
  });

  test("refuses undeclared, effect-bearing, stale, and oversize actions", () => {
    const actions: unknown[] = [];
    const { host, messageTarget, frameWindow } = setup({
      surface: surface({ actionIds: ["approve"] }),
      onAction: (event) => actions.push(event),
    });
    sendChild(messageTarget, frameWindow, readyEnvelope());

    sendChild(messageTarget, frameWindow, {
      type: "action",
      content: { documentId: "doc-1", actionId: "delete", value: "x" },
    });
    sendChild(messageTarget, frameWindow, {
      type: "action",
      content: { documentId: "doc-1", actionId: "retry_turn", value: "x" },
    });
    sendChild(messageTarget, frameWindow, {
      type: "action",
      content: {
        documentId: "doc-1",
        actionId: "approve",
        value: "a".repeat(4097),
      },
    });
    sendChild(messageTarget, {}, {
      type: "action",
      content: { documentId: "doc-1", actionId: "approve", value: "source" },
    });
    sendChild(messageTarget, frameWindow, {
      type: "action",
      content: { documentId: "other", actionId: "approve", value: "doc" },
    });
    expect(actions).toEqual([]);

    sendChild(messageTarget, frameWindow, {
      type: "action",
      content: { documentId: "doc-1", actionId: "approve", value: "ok" },
    });
    host.setDeclaredSurface(surface({ actionIds: ["retry"] }));
    sendChild(messageTarget, frameWindow, {
      type: "action",
      content: { documentId: "doc-1", actionId: "approve", value: "stale" },
    });
    sendChild(messageTarget, frameWindow, {
      type: "action",
      content: { documentId: "doc-1", actionId: "retry", value: "fresh" },
    });
    host.setDeclaredSurface(surface());
    sendChild(messageTarget, frameWindow, {
      type: "action",
      content: { documentId: "doc-1", actionId: "retry", value: "stale-2" },
    });
    expect(actions).toEqual([
      {
        documentId: "doc-1",
        actionId: "approve",
        value: "ok",
        source: "frame",
      },
      {
        documentId: "doc-1",
        actionId: "retry",
        value: "fresh",
        source: "frame",
      },
    ]);
    host.dispose();
  });
});

describe("parent reads", () => {
  test("serves a declared read once and tracks pending async work", async () => {
    const deferred = Promise.withResolvers<string | null | undefined>();
    const calls: string[] = [];
    const { host, frameWindow, messageTarget } = setup({
      surface: surface({ reads: ["read-1"] }),
      readBodyText: (targetId) => {
        calls.push(targetId);
        return deferred.promise;
      },
    });
    sendChild(messageTarget, frameWindow, readyEnvelope());
    frameWindow.clear();

    sendChild(messageTarget, frameWindow, {
      type: "read_text",
      content: {
        documentId: "doc-1",
        requestId: "req-1",
        targetId: "read-1",
      },
    });
    expect(calls).toEqual(["read-1"]);
    expect(host.pendingReadCount()).toBe(1);
    expect(frameWindow.messages).toEqual([]);

    deferred.resolve("hello");
    await flushMicrotasks();
    await flushMicrotasks();
    expect(host.pendingReadCount()).toBe(0);
    expect(frameWindow.messages).toEqual([
      {
        message: {
          type: "read_text_result",
          content: {
            documentId: "doc-1",
            requestId: "req-1",
            targetId: "read-1",
            text: "hello",
          },
        },
        targetOrigin: "*",
      },
    ]);
    host.dispose();
  });

  test("serves sync read results and clears pending before returning", () => {
    const calls: string[] = [];
    const { host, frameWindow, messageTarget } = setup({
      surface: surface({ reads: ["read-1"] }),
      readBodyText: (targetId) => {
        calls.push(targetId);
        return "sync text";
      },
    });
    sendChild(messageTarget, frameWindow, readyEnvelope());
    frameWindow.clear();

    sendChild(messageTarget, frameWindow, {
      type: "read_text",
      content: {
        documentId: "doc-1",
        requestId: "req-sync",
        targetId: "read-1",
      },
    });
    expect(host.pendingReadCount()).toBe(0);
    expect(calls).toEqual(["read-1"]);
    expect(frameWindow.messages).toEqual([
      {
        message: {
          type: "read_text_result",
          content: {
            documentId: "doc-1",
            requestId: "req-sync",
            targetId: "read-1",
            text: "sync text",
          },
        },
        targetOrigin: "*",
      },
    ]);
    host.dispose();
  });

  test("refuses undeclared and artifact targets and missing callback", () => {
    const calls: string[] = [];
    const first = setup({
      surface: surface({
        reads: ["read-1"],
        openerArtifacts: ["artifact-1"],
      }),
      readBodyText: (targetId) => {
        calls.push(targetId);
        return "text";
      },
    });
    sendChild(first.messageTarget, first.frameWindow, readyEnvelope());
    first.frameWindow.clear();
    for (const targetId of ["undeclared", "artifact-1"]) {
      sendChild(first.messageTarget, first.frameWindow, {
        type: "read_text",
        content: {
          documentId: "doc-1",
          requestId: "req-x",
          targetId,
        },
      });
    }
    expect(calls).toEqual([]);
    expect(first.host.pendingReadCount()).toBe(0);
    expect(first.frameWindow.messages).toEqual([]);
    first.host.dispose();

    const second = setup({
      surface: surface({ reads: ["read-1"] }),
    });
    sendChild(second.messageTarget, second.frameWindow, readyEnvelope());
    second.frameWindow.clear();
    sendChild(second.messageTarget, second.frameWindow, {
      type: "read_text",
      content: {
        documentId: "doc-1",
        requestId: "req-no-callback",
        targetId: "read-1",
      },
    });
    expect(second.host.pendingReadCount()).toBe(0);
    expect(second.frameWindow.messages).toEqual([]);
    second.host.dispose();
  });

  test("caps pending reads at 16 and refuses the 17th", async () => {
    const resolvers: Array<(value: string) => void> = [];
    let calls = 0;
    const { host, frameWindow, messageTarget } = setup({
      surface: surface({ reads: ["read-1"] }),
      readBodyText: () => {
        calls += 1;
        const deferred = Promise.withResolvers<string>();
        resolvers.push(deferred.resolve);
        return deferred.promise;
      },
    });
    sendChild(messageTarget, frameWindow, readyEnvelope());
    frameWindow.clear();

    for (let index = 0; index < 16; index += 1) {
      sendChild(messageTarget, frameWindow, {
        type: "read_text",
        content: {
          documentId: "doc-1",
          requestId: `req-${index}`,
          targetId: "read-1",
        },
      });
    }
    expect(host.pendingReadCount()).toBe(16);
    expect(calls).toBe(16);
    expect(frameWindow.messages).toEqual([]);

    sendChild(messageTarget, frameWindow, {
      type: "read_text",
      content: {
        documentId: "doc-1",
        requestId: "req-16",
        targetId: "read-1",
      },
    });
    expect(host.pendingReadCount()).toBe(16);
    expect(calls).toBe(16);
    expect(frameWindow.messages).toEqual([]);

    resolvers[0]("done");
    await flushMicrotasks();
    await flushMicrotasks();
    expect(host.pendingReadCount()).toBe(15);
    expect(frameWindow.messages.length).toBe(1);

    sendChild(messageTarget, frameWindow, {
      type: "read_text",
      content: {
        documentId: "doc-1",
        requestId: "req-16",
        targetId: "read-1",
      },
    });
    expect(host.pendingReadCount()).toBe(16);
    expect(calls).toBe(17);
    host.dispose();
  });

  test("drops oversize, non-string, throwing, and rejected read results", async () => {
    const results: Array<string | null | undefined> = [
      "a".repeat(4097),
      "é".repeat(2049),
      null,
      undefined,
      "ok",
    ];
    let throwing = false;
    const { host, frameWindow, messageTarget } = setup({
      surface: surface({ reads: ["read-1"] }),
      readBodyText: () => {
        if (throwing) {
          throwing = false;
          throw new Error("boom");
        }
        return results.shift();
      },
    });
    sendChild(messageTarget, frameWindow, readyEnvelope());
    frameWindow.clear();

    for (let index = 0; index < 4; index += 1) {
      sendChild(messageTarget, frameWindow, {
        type: "read_text",
        content: {
          documentId: "doc-1",
          requestId: `bad-${index}`,
          targetId: "read-1",
        },
      });
    }
    throwing = true;
    sendChild(messageTarget, frameWindow, {
      type: "read_text",
      content: {
        documentId: "doc-1",
        requestId: "throw",
        targetId: "read-1",
      },
    });
    expect(host.pendingReadCount()).toBe(0);
    expect(frameWindow.messages).toEqual([]);

    sendChild(messageTarget, frameWindow, {
      type: "read_text",
      content: {
        documentId: "doc-1",
        requestId: "good",
        targetId: "read-1",
      },
    });
    expect(frameWindow.messages).toEqual([
      {
        message: {
          type: "read_text_result",
          content: {
            documentId: "doc-1",
            requestId: "good",
            targetId: "read-1",
            text: "ok",
          },
        },
        targetOrigin: "*",
      },
    ]);
    host.dispose();

    const rejecting = setup({
      surface: surface({ reads: ["read-1"] }),
      readBodyText: () => Promise.reject(new Error("async boom")),
    });
    sendChild(rejecting.messageTarget, rejecting.frameWindow, readyEnvelope());
    rejecting.frameWindow.clear();
    sendChild(rejecting.messageTarget, rejecting.frameWindow, {
      type: "read_text",
      content: {
        documentId: "doc-1",
        requestId: "reject",
        targetId: "read-1",
      },
    });
    expect(rejecting.host.pendingReadCount()).toBe(1);
    await flushMicrotasks();
    await flushMicrotasks();
    expect(rejecting.host.pendingReadCount()).toBe(0);
    expect(rejecting.frameWindow.messages).toEqual([]);
    rejecting.host.dispose();
  });
});

describe("parent expand", () => {
  test("forwards declared expand requests with source frame and enforces state bound", () => {
    const events: unknown[] = [];
    const { host, messageTarget, frameWindow } = setup({
      surface: surface({ expandParts: ["part-1"] }),
      onExpand: (event) => events.push(event),
    });
    sendChild(messageTarget, frameWindow, readyEnvelope());

    sendChild(messageTarget, frameWindow, {
      type: "expand_request",
      content: { documentId: "doc-1", partId: "part-1", state: "expanded" },
    });
    sendChild(messageTarget, frameWindow, {
      type: "expand_request",
      content: { documentId: "doc-1", partId: "part-2", state: "expanded" },
    });
    sendChild(messageTarget, frameWindow, {
      type: "expand_request",
      content: {
        documentId: "doc-1",
        partId: "part-1",
        state: "s".repeat(4097),
      },
    });
    sendChild(messageTarget, frameWindow, {
      type: "expand_request",
      content: {
        documentId: "doc-1",
        partId: "part-1",
        state: "s".repeat(4096),
      },
    });
    expect(events).toEqual([
      {
        documentId: "doc-1",
        partId: "part-1",
        state: "expanded",
        source: "frame",
      },
      {
        documentId: "doc-1",
        partId: "part-1",
        state: "s".repeat(4096),
        source: "frame",
      },
    ]);
    host.dispose();
  });
});

describe("parent cover host", () => {
  test("sanitizes cover surface, carries expandState, refuses actions, and enforces expand bound", () => {
    const actions: unknown[] = [];
    const expands: unknown[] = [];
    const cover = setupCover({
      onAction: (event) => actions.push(event),
      onExpand: (event) => expands.push(event),
    });
    sendChild(cover.messageTarget, cover.frameWindow, readyEnvelope());

    const init = cover.frameWindow.messages[0].message as {
      type: string;
      content: {
        surface: BridgeDeclaredSurface;
        expandState?: string;
      };
    };
    expect(init.type).toBe("init");
    expect(init.content.surface).toEqual(
      surface({
        actionIds: [],
        questions: ["q1"],
        reads: ["read-1"],
        expandParts: ["part-1"],
        openerArtifacts: [],
        openerExternalLinks: [],
        openerDraftInsertion: false,
      }),
    );
    expect(init.content.expandState).toBe("part-1:state");

    sendChild(cover.messageTarget, cover.frameWindow, {
      type: "action",
      content: { documentId: "doc-1", actionId: "approve", value: "confirm" },
    });
    cover.host.setDeclaredSurface(
      surface({
        actionIds: ["approve"],
        expandParts: ["part-1"],
        openerArtifacts: ["artifact-1"],
        openerExternalLinks: ["https://example.com/docs"],
        openerDraftInsertion: true,
      }),
    );
    sendChild(cover.messageTarget, cover.frameWindow, {
      type: "action",
      content: { documentId: "doc-1", actionId: "approve", value: "again" },
    });
    expect(actions).toEqual([]);

    sendChild(cover.messageTarget, cover.frameWindow, {
      type: "expand_request",
      content: {
        documentId: "doc-1",
        partId: "part-1",
        state: "s".repeat(4097),
      },
    });
    expect(expands).toEqual([]);
    sendChild(cover.messageTarget, cover.frameWindow, {
      type: "expand_request",
      content: {
        documentId: "doc-1",
        partId: "part-1",
        state: "s".repeat(4096),
      },
    });
    expect(expands).toEqual([
      {
        documentId: "doc-1",
        partId: "part-1",
        state: "s".repeat(4096),
        source: "frame",
      },
    ]);
    cover.host.dispose();
  });

  test("rejects missing or oversized cover expandState", () => {
    const base = {
      iframe: new FakeFrame(),
      documentId: "doc-1",
      theme: "dark" as const,
      surface: surface(),
      timers: new FakeTimers(),
      messageTarget: new FakeMessageTarget(),
    };
    expect(() =>
      createCoverBridgeHost({ ...base, expandState: "s".repeat(4097) }),
    ).toThrow();
    expect(() =>
      createCoverBridgeHost({
        ...base,
        expandState: undefined as unknown as string,
      }),
    ).toThrow();
  });
});

describe("parent find", () => {
  test("find_page computes case-insensitive offsets and never sends query text", () => {
    const { host, frameWindow, messageTarget } = setup({
      surface: surface(),
      findQuery: "Needle",
    });
    sendChild(messageTarget, frameWindow, readyEnvelope());
    frameWindow.clear();

    sendChild(messageTarget, frameWindow, {
      type: "find_page",
      content: {
        documentId: "doc-1",
        pageIndex: 2,
        words: ["xxneedle", "NEEDLE", "z"],
      },
    });
    expect(frameWindow.messages).toEqual([
      {
        message: {
          type: "find_marks",
          content: {
            documentId: "doc-1",
            pageIndex: 2,
            marks: [2, 9],
            count: 2,
          },
        },
        targetOrigin: "*",
      },
    ]);
    const serialized = JSON.stringify(
      frameWindow.messages.map((entry) => entry.message),
    );
    expect(serialized.includes("Needle")).toBe(false);
    expect(serialized.toLowerCase().includes("needle")).toBe(false);
    host.dispose();
  });

  test("setFindQuery updates and clears local matching", () => {
    const { host, frameWindow, messageTarget } = setup({
      surface: surface(),
      findQuery: "foo",
    });
    sendChild(messageTarget, frameWindow, readyEnvelope());
    frameWindow.clear();

    const sendPage = (words: string[]) => {
      sendChild(messageTarget, frameWindow, {
        type: "find_page",
        content: { documentId: "doc-1", pageIndex: 0, words },
      });
    };
    const lastMarks = () => {
      const message = lastOutbound(frameWindow) as {
        type: string;
        content: { marks: number[]; count: number };
      };
      expect(message.type).toBe("find_marks");
      return message.content;
    };

    sendPage(["foo"]);
    expect(lastMarks()).toEqual({
      documentId: "doc-1",
      pageIndex: 0,
      marks: [0],
      count: 1,
    });

    host.setFindQuery("bar");
    sendPage(["foo"]);
    expect(lastMarks()).toEqual({
      documentId: "doc-1",
      pageIndex: 0,
      marks: [],
      count: 0,
    });

    host.setFindQuery("foo");
    sendPage(["a", "foo"]);
    expect(lastMarks()).toEqual({
      documentId: "doc-1",
      pageIndex: 0,
      marks: [2],
      count: 1,
    });

    host.setFindQuery(null);
    sendPage(["foo"]);
    expect(lastMarks()).toEqual({
      documentId: "doc-1",
      pageIndex: 0,
      marks: [],
      count: 0,
    });
    host.dispose();
  });

  test("caps marks at 256 and count at 10000", () => {
    const { host, frameWindow, messageTarget } = setup({
      surface: surface(),
      findQuery: "a",
    });
    sendChild(messageTarget, frameWindow, readyEnvelope());
    frameWindow.clear();

    const words = Array.from({ length: 256 }, () => "a".repeat(128));
    sendChild(messageTarget, frameWindow, {
      type: "find_page",
      content: { documentId: "doc-1", pageIndex: 0, words },
    });
    const result = lastOutbound(frameWindow) as {
      type: string;
      content: { marks: number[]; count: number };
    };
    expect(result.type).toBe("find_marks");
    expect(result.content.marks.length).toBe(256);
    expect(result.content.count).toBe(10000);
    expect(result.content.marks[0]).toBe(0);
    expect(result.content.marks[127]).toBe(127);
    expect(result.content.marks[128]).toBe(129);
    expect(result.content.marks[255]).toBe(256);
    host.dispose();
  });
});

describe("parent keyboard", () => {
  test("offerKeyPress accepts only trusted unused same-focus press and sends key_offer", () => {
    const { host, frameWindow, messageTarget } = setup({ surface: surface() });
    sendChild(messageTarget, frameWindow, readyEnvelope());
    frameWindow.clear();

    expect(host.isDefaultHostBindingAvailable()).toBe(true);
    const press = {
      pressId: "p1",
      trusted: true,
      focusedFrame: "current" as const,
      key: "k",
      code: "KeyK",
    };
    expect(host.offerKeyPress(press)).toBe(false);
    host.setFrameFocused(true);
    expect(host.isDefaultHostBindingAvailable()).toBe(false);
    expect(
      host.offerKeyPress({ ...press, pressId: "untrusted", trusted: false }),
    ).toBe(false);
    expect(
      host.offerKeyPress({ ...press, pressId: "other", focusedFrame: "other" }),
    ).toBe(false);
    expect(
      host.offerKeyPress({ ...press, pressId: "none", focusedFrame: "none" }),
    ).toBe(false);
    expect(host.offerKeyPress({ ...press, pressId: "empty-key", key: "" })).toBe(
      false,
    );
    expect(
      host.offerKeyPress({ ...press, pressId: "long-key", key: "k".repeat(65) }),
    ).toBe(false);
    expect(
      host.offerKeyPress({ ...press, pressId: "empty-code", code: "" }),
    ).toBe(false);
    expect(
      host.offerKeyPress({
        ...press,
        pressId: "long-code",
        code: "c".repeat(65),
      }),
    ).toBe(false);
    expect(frameWindow.messages).toEqual([]);

    expect(
      host.offerKeyPress({ ...press, ctrlKey: true, shiftKey: false }),
    ).toBe(true);
    expect(frameWindow.messages).toEqual([
      {
        message: {
          type: "key_offer",
          content: {
            documentId: "doc-1",
            key: "k",
            code: "KeyK",
            ctrlKey: true,
            altKey: false,
            shiftKey: false,
            metaKey: false,
          },
        },
        targetOrigin: "*",
      },
    ]);
    expect(host.offerKeyPress({ ...press, key: "x", code: "KeyX" })).toBe(
      false,
    );
    expect(frameWindow.messages.length).toBe(1);

    expect(
      host.offerKeyPress({
        pressId: "p2",
        trusted: true,
        focusedFrame: "current",
        key: "k".repeat(64),
        code: "c".repeat(64),
      }),
    ).toBe(true);
    expect(frameWindow.messages.length).toBe(2);

    host.setFrameFocused(false);
    expect(host.isDefaultHostBindingAvailable()).toBe(true);
    expect(host.offerKeyPress({ ...press, pressId: "p3" })).toBe(false);
    expect(frameWindow.messages.length).toBe(2);

    host.setFrameFocused(true);
    host.dispose();
    expect(host.offerKeyPress({ ...press, pressId: "p4" })).toBe(false);
  });

  test("child-originated key_offer is ignored because direction is host-to-child", () => {
    const { host, frameWindow, messageTarget } = setup({ surface: surface() });
    host.setFrameFocused(true);
    sendChild(messageTarget, frameWindow, readyEnvelope());
    frameWindow.clear();

    sendChild(messageTarget, frameWindow, {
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
    });
    expect(frameWindow.messages).toEqual([]);
    host.dispose();
  });
});

describe("parent openers", () => {
  test("openers require a single-use Citizen press and declared targets", () => {
    const openers: unknown[] = [];
    const { host, frameWindow, messageTarget } = setup({
      surface: surface({
        openerArtifacts: ["artifact-1"],
        openerExternalLinks: ["https://example.com/docs"],
        openerDraftInsertion: true,
      }),
      onOpener: (event) => openers.push(event),
    });
    sendChild(messageTarget, frameWindow, readyEnvelope());
    frameWindow.clear();
    const sendOpener = (kind: string, value: string) => {
      sendChild(messageTarget, frameWindow, {
        type: "opener_request",
        content: { documentId: "doc-1", kind, value },
      });
    };

    sendOpener("artifact_viewer", "artifact-1");
    expect(openers).toEqual([]);

    host.noteCitizenPress();
    sendOpener("artifact_viewer", "artifact-1");
    expect(openers).toEqual([
      {
        documentId: "doc-1",
        kind: "artifact_viewer",
        value: "artifact-1",
        source: "frame",
      },
    ]);

    sendOpener("artifact_viewer", "artifact-1");
    expect(openers.length).toBe(1);

    host.noteCitizenPress();
    sendOpener("artifact_viewer", "artifact-2");
    expect(openers.length).toBe(1);
    sendOpener("draft_insertion", "words");
    expect(openers).toEqual([
      {
        documentId: "doc-1",
        kind: "artifact_viewer",
        value: "artifact-1",
        source: "frame",
      },
      {
        documentId: "doc-1",
        kind: "draft_insertion",
        value: "words",
        source: "frame",
      },
    ]);
    sendOpener("draft_insertion", "words-2");
    expect(openers.length).toBe(2);

    host.noteCitizenPress();
    sendOpener("external_link", "https://example.com/docs");
    expect(openers.length).toBe(3);
    expect(openers[2]).toEqual({
      documentId: "doc-1",
      kind: "external_link",
      value: "https://example.com/docs",
      source: "frame",
    });

    host.noteCitizenPress();
    for (const unsafe of [
      "javascript:alert(1)",
      "data:text/html,hi",
      "file:///etc/passwd",
      "ftp://example.com/docs",
    ]) {
      sendOpener("external_link", unsafe);
    }
    sendOpener("external_link", "https://evil.example/docs");
    expect(openers.length).toBe(3);
    sendOpener("external_link", "https://example.com/docs");
    expect(openers.length).toBe(4);
    expect(frameWindow.messages).toEqual([]);
    host.dispose();
  });

  test("draft insertion requires declared openerDraftInsertion", () => {
    const openers: unknown[] = [];
    const { host, frameWindow, messageTarget } = setup({
      surface: surface({
        openerArtifacts: ["artifact-1"],
        openerDraftInsertion: false,
      }),
      onOpener: (event) => openers.push(event),
    });
    sendChild(messageTarget, frameWindow, readyEnvelope());
    frameWindow.clear();

    host.noteCitizenPress();
    sendChild(messageTarget, frameWindow, {
      type: "opener_request",
      content: {
        documentId: "doc-1",
        kind: "draft_insertion",
        value: "words",
      },
    });
    expect(openers).toEqual([]);
    sendChild(messageTarget, frameWindow, {
      type: "opener_request",
      content: {
        documentId: "doc-1",
        kind: "artifact_viewer",
        value: "artifact-1",
      },
    });
    expect(openers).toEqual([
      {
        documentId: "doc-1",
        kind: "artifact_viewer",
        value: "artifact-1",
        source: "frame",
      },
    ]);
    host.dispose();
  });

  test("cover host refuses openers even with a Citizen press", () => {
    const openers: unknown[] = [];
    const cover = setupCover({
      onOpener: (event) => openers.push(event),
    });
    sendChild(cover.messageTarget, cover.frameWindow, readyEnvelope());
    cover.frameWindow.clear();

    cover.host.noteCitizenPress();
    sendChild(cover.messageTarget, cover.frameWindow, {
      type: "opener_request",
      content: {
        documentId: "doc-1",
        kind: "artifact_viewer",
        value: "artifact-1",
      },
    });
    cover.host.noteCitizenPress();
    sendChild(cover.messageTarget, cover.frameWindow, {
      type: "opener_request",
      content: {
        documentId: "doc-1",
        kind: "draft_insertion",
        value: "words",
      },
    });
    cover.host.noteCitizenPress();
    sendChild(cover.messageTarget, cover.frameWindow, {
      type: "opener_request",
      content: {
        documentId: "doc-1",
        kind: "external_link",
        value: "https://example.com/docs",
      },
    });
    expect(openers).toEqual([]);
    expect(cover.frameWindow.messages).toEqual([]);
    cover.host.dispose();
  });

  test("external_link callbacks do not open windows or trigger collect/resolution", () => {
    let opened = 0;
    const openSpy = () => {
      opened += 1;
    };
    const hadOpen = Object.prototype.hasOwnProperty.call(globalThis, "open");
    const previousOpen = Reflect.get(globalThis, "open");
    const windowValue = Reflect.get(globalThis, "window");
    let windowSpyTarget: object | null = null;
    let hadWindowOpen = false;
    let previousWindowOpen: unknown;
    if (
      windowValue !== globalThis &&
      typeof windowValue === "object" &&
      windowValue !== null
    ) {
      windowSpyTarget = windowValue;
      hadWindowOpen = Object.prototype.hasOwnProperty.call(
        windowSpyTarget,
        "open",
      );
      previousWindowOpen = Reflect.get(windowSpyTarget, "open");
      Reflect.set(windowSpyTarget, "open", openSpy);
    }
    Reflect.set(globalThis, "open", openSpy);
    try {
      const openers: unknown[] = [];
      const { host, frameWindow, messageTarget } = setup({
        surface: surface({
          questions: ["q1"],
          openerExternalLinks: ["https://example.com/docs"],
        }),
        answers: { q1: "kept" },
        onOpener: (event) => openers.push(event),
      });
      sendChild(messageTarget, frameWindow, readyEnvelope());
      frameWindow.clear();

      host.noteCitizenPress();
      sendChild(messageTarget, frameWindow, {
        type: "opener_request",
        content: {
          documentId: "doc-1",
          kind: "external_link",
          value: "https://example.com/docs",
        },
      });
      expect(openers).toEqual([
        {
          documentId: "doc-1",
          kind: "external_link",
          value: "https://example.com/docs",
          source: "frame",
        },
      ]);
      expect(opened).toBe(0);
      expect(frameWindow.messages).toEqual([]);
      expect(host.getStoredAnswers()).toEqual([{ name: "q1", value: "kept" }]);
      host.dispose();
    } finally {
      if (hadOpen) {
        Reflect.set(globalThis, "open", previousOpen);
      } else {
        Reflect.deleteProperty(globalThis, "open");
      }
      if (windowSpyTarget !== null) {
        if (hadWindowOpen) {
          Reflect.set(windowSpyTarget, "open", previousWindowOpen);
        } else {
          Reflect.deleteProperty(windowSpyTarget, "open");
        }
      }
    }
  });
});

describe("parent resize and pong handling", () => {
  test("forwards valid resize and ignores invalid ones", () => {
    const { host, frameWindow, messageTarget, resizes } = setup();
    sendChild(messageTarget, frameWindow, readyEnvelope());
    sendChild(messageTarget, frameWindow, {
      type: "resize",
      content: { documentId: "doc-1", height: 640 },
    });
    sendChild(messageTarget, frameWindow, {
      type: "resize",
      content: { documentId: "other", height: 641 },
    });
    sendChild(messageTarget, frameWindow, {
      type: "resize",
      content: { documentId: "doc-1", height: 100001 },
    });
    sendChild(messageTarget, frameWindow, {
      type: "resize",
      content: { documentId: "doc-1", height: 640, extra: true },
    });
    expect(resizes).toEqual([640]);
    host.dispose();
  });
});

describe("parent watchdog", () => {
  test("sends immediate ping, pings every 2000ms, and pong resets misses", () => {
    const { host, frameWindow, messageTarget, timers } = setup();
    sendChild(messageTarget, frameWindow, readyEnvelope());
    expect(frameWindow.messages.map((entry) => entry.message)).toEqual([
      expect.objectContaining({ type: "init" }),
      { type: "ping", content: { documentId: "doc-1" } },
    ]);
    expect(frameWindow.messages[1].targetOrigin).toBe("*");
    expect(timers.intervalMsList()).toEqual([2000]);
    expect(timers.activeCount()).toBe(1);

    timers.tick();
    expect(lastOutbound(frameWindow)).toEqual({
      type: "ping",
      content: { documentId: "doc-1" },
    });
    expect(host.getState()).toBe("held");

    sendChild(messageTarget, frameWindow, {
      type: "pong",
      content: { documentId: "doc-1" },
    });
    frameWindow.clear();

    timers.tick();
    expect(frameWindow.messages.map((entry) => entry.message)).toEqual([
      { type: "ping", content: { documentId: "doc-1" } },
    ]);
    expect(host.getState()).toBe("held");
    host.dispose();
  });

  test("three consecutive missed pongs stop the frame and callback once", () => {
    const { host, frameWindow, messageTarget, timers, getStoppedCount } =
      setup();
    sendChild(messageTarget, frameWindow, readyEnvelope());
    frameWindow.clear();

    timers.tick();
    expect(frameWindow.messages.length).toBe(1);
    timers.tick();
    expect(frameWindow.messages.length).toBe(2);
    expect(host.getState()).toBe("held");
    timers.tick();
    expect(frameWindow.messages.length).toBe(2);
    expect(host.getState()).toBe("stopped_responding");
    expect(getStoppedCount()).toBe(1);
    expect(timers.activeCount()).toBe(0);

    timers.tick();
    expect(frameWindow.messages.length).toBe(2);
    expect(getStoppedCount()).toBe(1);

    host.setVisible(false);
    host.setVisible(true);
    expect(host.getState()).toBe("stopped_responding");
    expect(frameWindow.messages.length).toBe(2);
    expect(getStoppedCount()).toBe(1);
    host.dispose();
  });

  test("activate is ignored once stopped_responding is terminal", () => {
    const { host, frameWindow, messageTarget, timers } = setup();
    sendChild(messageTarget, frameWindow, readyEnvelope());
    frameWindow.clear();

    timers.tick();
    timers.tick();
    timers.tick();
    expect(host.getState()).toBe("stopped_responding");

    frameWindow.clear();
    host.activate();
    expect(host.getState()).toBe("stopped_responding");
    expect(frameWindow.messages).toEqual([]);
    host.dispose();
  });

  test("respects maxMissedPings override", () => {
    const { host, frameWindow, messageTarget, timers, getStoppedCount } =
      setup({ maxMissedPings: 2 });
    sendChild(messageTarget, frameWindow, readyEnvelope());
    frameWindow.clear();
    timers.tick();
    expect(host.getState()).toBe("held");
    timers.tick();
    expect(host.getState()).toBe("stopped_responding");
    expect(getStoppedCount()).toBe(1);
    host.dispose();
  });

  test("pong resets missed count between ticks", () => {
    const { host, frameWindow, messageTarget, timers, getStoppedCount } =
      setup();
    sendChild(messageTarget, frameWindow, readyEnvelope());
    frameWindow.clear();
    timers.tick();
    timers.tick();
    sendChild(messageTarget, frameWindow, {
      type: "pong",
      content: { documentId: "doc-1" },
    });
    timers.tick();
    timers.tick();
    timers.tick();
    expect(host.getState()).toBe("held");
    expect(getStoppedCount()).toBe(0);
    timers.tick();
    expect(host.getState()).toBe("stopped_responding");
    expect(getStoppedCount()).toBe(1);
    host.dispose();
  });
});

describe("parent visibility and watchdog exclusion", () => {
  test("visible false suppresses watchdog until setVisible(true)", () => {
    const { host, frameWindow, messageTarget, timers } = setup({
      visible: false,
    });
    sendChild(messageTarget, frameWindow, readyEnvelope());
    expect(frameWindow.messages.map((entry) => entry.message)).toEqual([
      expect.objectContaining({ type: "init" }),
    ]);
    expect(timers.activeCount()).toBe(0);

    host.setVisible(true);
    expect(lastOutbound(frameWindow)).toEqual({
      type: "ping",
      content: { documentId: "doc-1" },
    });
    expect(timers.activeCount()).toBe(1);

    timers.tick();
    const countBeforeHide = frameWindow.messages.length;
    host.setVisible(false);
    expect(timers.activeCount()).toBe(0);
    timers.tick();
    expect(frameWindow.messages.length).toBe(countBeforeHide);

    host.setVisible(true);
    expect(frameWindow.messages.length).toBe(countBeforeHide + 1);
    expect(lastOutbound(frameWindow)).toEqual({
      type: "ping",
      content: { documentId: "doc-1" },
    });
    expect(timers.activeCount()).toBe(1);
    host.dispose();
  });

  test("visibilityDocument hidden excludes watchdog and visible restarts fresh", () => {
    const { host, frameWindow, messageTarget, timers, visibilityDocument } =
      setup();
    sendChild(messageTarget, frameWindow, readyEnvelope());
    frameWindow.clear();
    visibilityDocument.dispatchVisibilityChange(true);
    expect(timers.activeCount()).toBe(0);
    timers.tick();
    expect(frameWindow.messages.length).toBe(0);

    visibilityDocument.dispatchVisibilityChange(false);
    expect(frameWindow.messages.length).toBe(1);
    expect(lastOutbound(frameWindow)).toEqual({
      type: "ping",
      content: { documentId: "doc-1" },
    });
    expect(timers.activeCount()).toBe(1);
    host.dispose();
  });

  test("starts hidden when visibilityDocument is initially hidden", () => {
    const { host, frameWindow, messageTarget, timers, visibilityDocument } =
      setup();
    visibilityDocument.hidden = true;
    visibilityDocument.visibilityState = "hidden";
    sendChild(messageTarget, frameWindow, readyEnvelope());
    expect(frameWindow.messages.map((entry) => entry.message)).toEqual([
      expect.objectContaining({ type: "init" }),
    ]);
    expect(timers.activeCount()).toBe(0);
    frameWindow.clear();
    visibilityDocument.dispatchVisibilityChange(false);
    expect(frameWindow.messages.length).toBe(1);
    expect(host.getState()).toBe("held");
    host.dispose();
  });

  test("dispose clears timer and listeners, ignores later events", () => {
    const { host, frameWindow, messageTarget, timers, visibilityDocument } =
      setup();
    sendChild(messageTarget, frameWindow, readyEnvelope());
    expect(timers.activeCount()).toBe(1);
    frameWindow.clear();

    host.dispose();
    expect(host.getState()).toBe("disposed");
    expect(timers.activeCount()).toBe(0);
    expect(timers.cleared.length).toBe(1);
    expect(messageTarget.listenerCount("message")).toBe(0);
    expect(visibilityDocument.listenerCount()).toBe(0);

    timers.tick();
    sendChild(messageTarget, frameWindow, {
      type: "resize",
      content: { documentId: "doc-1", height: 500 },
    });
    host.activate();
    host.setTheme("light");
    host.setVisible(true);
    sendChild(messageTarget, frameWindow, readyEnvelope());
    expect(frameWindow.messages.length).toBe(0);
    host.dispose();
    host.start();
    expect(messageTarget.listenerCount("message")).toBe(0);
  });
});
