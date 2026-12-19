import { describe, expect, test } from "bun:test";
import { createBridgeHost, type BridgeHostOptions } from "./parent";
import {
  FakeFrame,
  FakeFrameWindow,
  FakeMessageTarget,
  FakeTimers,
  FakeVisibilityDocument,
} from "./test-doubles";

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
    actionIds: ["approve"],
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

describe("createBridgeHost validation", () => {
  test("throws on invalid host options instead of posting malformed data", () => {
    const base = {
      iframe: new FakeFrame(),
      documentId: "doc-1",
      theme: "dark" as const,
      actionIds: ["approve"],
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
      { ...base, actionIds: ["a", "a"] },
      { ...base, actionIds: ["a", "b", "c", "d", "e"] },
      { ...base, actionIds: [""] },
      { ...base, actionIds: ["a".repeat(129)] },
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
        actionIds: [],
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

  test("posts exact init fields, sorted answers/draft, omitted textScale, targetOrigin *", () => {
    const { host, frameWindow, messageTarget } = setup({
      answers: { zeta: "last", alpha: "first" },
      draft: { beta: "draft-b", alpha: "draft-a" },
      actionIds: ["approve", "retry"],
    });
    sendChild(messageTarget, frameWindow, readyEnvelope());
    expect(frameWindow.messages[0].targetOrigin).toBe("*");
    const init = frameWindow.messages[0].message as {
      type: string;
      content: Record<string, unknown>;
    };
    expect(init.type).toBe("init");
    expect(Object.keys(init.content).sort()).toEqual(
      ["actionIds", "answers", "documentId", "draft", "held", "theme"],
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
      actionIds: ["approve", "retry"],
      held: true,
    });
    expect("textScale" in init.content).toBe(false);
    host.dispose();
  });

  test("includes textScale and held false and sets active state", () => {
    const { host, frameWindow, messageTarget } = setup({
      held: false,
      textScale: 120,
      theme: "light",
      answers: {},
      draft: {},
      actionIds: [],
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
        actionIds: [],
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
