import { describe, expect, test } from "bun:test";
import * as constants from "./constants";
import {
  isChildToHost,
  isHostToChild,
  isProtocolCompatible,
  parseBridgeEnvelope,
} from "./envelope";

function ready(overrides: Record<string, unknown> = {}) {
  return {
    type: "ready",
    content: {
      documentId: "doc-1",
      protocolVersion: "1.0.0",
      ...overrides,
    },
  };
}

function init(overrides: Record<string, unknown> = {}) {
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

function theme(overrides: Record<string, unknown> = {}) {
  return {
    type: "theme",
    content: { documentId: "doc-1", theme: "light", ...overrides },
  };
}

function resize(overrides: Record<string, unknown> = {}) {
  return {
    type: "resize",
    content: { documentId: "doc-1", height: 640, ...overrides },
  };
}

function docEnvelope(
  type: "activate" | "ping" | "pong",
  overrides: Record<string, unknown> = {},
) {
  return { type, content: { documentId: "doc-1", ...overrides } };
}

async function readFixture(name: string): Promise<string> {
  return Bun.file(
    new URL(`../../../../contract/fixtures/${name}`, import.meta.url),
  ).text();
}

describe("bridge constants", () => {
  test("match the frozen contract values", () => {
    expect(constants.BRIDGE_PROTOCOL_VERSION).toBe("1.0.0");
    expect(constants.BRIDGE_VALUE_MAX_BYTES).toBe(4096);
    expect(constants.BRIDGE_DOCUMENT_ID_MAX_BYTES).toBe(128);
    expect(constants.BRIDGE_CONTROL_NAME_MAX_BYTES).toBe(128);
    expect(constants.BRIDGE_ACTION_ID_MAX_BYTES).toBe(128);
    expect(constants.BRIDGE_DRAFT_MAX_CHARS).toBe(500);
    expect(constants.BRIDGE_MAX_ANSWERS).toBe(64);
    expect(constants.BRIDGE_MAX_DRAFT_ENTRIES).toBe(64);
    expect(constants.BRIDGE_MAX_ACTION_IDS).toBe(4);
    expect(constants.BRIDGE_TEXT_SCALE_MIN).toBe(50);
    expect(constants.BRIDGE_TEXT_SCALE_MAX).toBe(300);
    expect(constants.BRIDGE_RESIZE_HEIGHT_MAX).toBe(100000);
    expect(constants.BRIDGE_PING_INTERVAL_MS).toBe(2000);
    expect(constants.BRIDGE_WATCHDOG_MAX_MISSES).toBe(3);
  });
});

describe("parseBridgeEnvelope fixtures", () => {
  const fixtureNames = [
    "bridge_activate.json",
    "bridge_init.json",
    "bridge_ping.json",
    "bridge_pong.json",
    "bridge_ready.json",
    "bridge_resize.json",
    "bridge_theme.json",
  ];

  for (const name of fixtureNames) {
    test(`accepts ${name} as text and object`, async () => {
      const text = await readFixture(name);
      const fromText = parseBridgeEnvelope(text);
      const fromObject = parseBridgeEnvelope(JSON.parse(text));
      expect(fromText).not.toBeNull();
      expect(fromObject).toEqual(fromText);
    });
  }

  test("bridge_init with explicit null textScale decodes without textScale", async () => {
    const fixture = JSON.parse(await readFixture("bridge_init.json"));
    const expectedContent = { ...fixture.content };
    delete expectedContent.textScale;
    fixture.content.textScale = null;

    const fromObject = parseBridgeEnvelope(fixture);
    const fromText = parseBridgeEnvelope(JSON.stringify(fixture));
    expect(fromObject).toEqual({ type: "init", content: expectedContent });
    expect(fromText).toEqual(fromObject);
    expect(fromObject).not.toBeNull();
    if (fromObject !== null) {
      expect("textScale" in fromObject.content).toBe(false);
    }
  });
});

describe("parseBridgeEnvelope strict structure", () => {
  test("rejects non-objects and malformed JSON", () => {
    expect(parseBridgeEnvelope(null)).toBeNull();
    expect(parseBridgeEnvelope(undefined)).toBeNull();
    expect(parseBridgeEnvelope(123)).toBeNull();
    expect(parseBridgeEnvelope("not-json")).toBeNull();
    expect(parseBridgeEnvelope(["ready"])).toBeNull();
    expect(parseBridgeEnvelope('"string"')).toBeNull();
    expect(parseBridgeEnvelope("[]")).toBeNull();
  });

  test("rejects extra or missing top-level keys", () => {
    expect(parseBridgeEnvelope({ ...ready(), extra: true })).toBeNull();
    expect(parseBridgeEnvelope({ type: "ready" })).toBeNull();
    expect(parseBridgeEnvelope({ content: {} })).toBeNull();
    expect(parseBridgeEnvelope({ type: "ready", content: null })).toBeNull();
    expect(parseBridgeEnvelope({ type: "ready", content: [] })).toBeNull();
    expect(parseBridgeEnvelope({ type: "unknown", content: {} })).toBeNull();
    expect(parseBridgeEnvelope({ type: 1, content: {} })).toBeNull();
  });

  test("rejects unknown content fields and missing required fields", () => {
    expect(parseBridgeEnvelope(ready({ extra: true }))).toBeNull();
    expect(parseBridgeEnvelope(theme({ extra: true }))).toBeNull();
    expect(parseBridgeEnvelope(resize({ extra: true }))).toBeNull();
    expect(parseBridgeEnvelope(docEnvelope("activate", { extra: true }))).toBeNull();
    expect(parseBridgeEnvelope(init({ extra: true }))).toBeNull();
    expect(parseBridgeEnvelope({ type: "ready", content: { documentId: "doc-1" } })).toBeNull();
    expect(
      parseBridgeEnvelope({
        type: "init",
        content: {
          documentId: "doc-1",
          theme: "dark",
          answers: [],
          draft: [],
          actionIds: [],
        },
      }),
    ).toBeNull();
    expect(parseBridgeEnvelope(docEnvelope("ping", { height: 1 }))).toBeNull();
  });

  test("rejects unknown nested fields in answers and draft", () => {
    expect(
      parseBridgeEnvelope(
        init({ answers: [{ name: "q1", value: "Yes", extra: 1 }] }),
      ),
    ).toBeNull();
    expect(
      parseBridgeEnvelope(
        init({ draft: [{ name: "q2", value: "text", extra: 1 }] }),
      ),
    ).toBeNull();
    expect(
      parseBridgeEnvelope(init({ answers: [{ name: "q1" }] })),
    ).toBeNull();
    expect(
      parseBridgeEnvelope(init({ answers: [null] })),
    ).toBeNull();
  });

  test("rejects wrong field types", () => {
    expect(parseBridgeEnvelope(ready({ documentId: 1 }))).toBeNull();
    expect(parseBridgeEnvelope(ready({ protocolVersion: 1 }))).toBeNull();
    expect(parseBridgeEnvelope(theme({ theme: "sepia" }))).toBeNull();
    expect(parseBridgeEnvelope(theme({ documentId: null }))).toBeNull();
    expect(parseBridgeEnvelope(init({ answers: "nope" }))).toBeNull();
    expect(parseBridgeEnvelope(init({ draft: {} }))).toBeNull();
    expect(parseBridgeEnvelope(init({ actionIds: "approve" }))).toBeNull();
    expect(parseBridgeEnvelope(init({ held: "true" }))).toBeNull();
    expect(parseBridgeEnvelope(init({ textScale: "100" }))).toBeNull();
    expect(parseBridgeEnvelope(init({ textScale: true }))).toBeNull();
    expect(parseBridgeEnvelope(init({ textScale: 100.5 }))).toBeNull();
    expect(parseBridgeEnvelope(resize({ height: "640" }))).toBeNull();
    expect(parseBridgeEnvelope(resize({ height: 1.5 }))).toBeNull();
  });
});

describe("parseBridgeEnvelope bounds", () => {
  test("documentId non-empty and max 128 UTF-8 bytes", () => {
    expect(parseBridgeEnvelope(ready({ documentId: "" }))).toBeNull();
    expect(parseBridgeEnvelope(ready({ documentId: "a".repeat(128) }))).not.toBeNull();
    expect(parseBridgeEnvelope(ready({ documentId: "a".repeat(129) }))).toBeNull();
    expect(parseBridgeEnvelope(ready({ documentId: "é".repeat(64) }))).not.toBeNull();
    expect(parseBridgeEnvelope(ready({ documentId: "é".repeat(65) }))).toBeNull();
    expect(parseBridgeEnvelope(theme({ documentId: "" }))).toBeNull();
    expect(parseBridgeEnvelope(resize({ documentId: "a".repeat(129) }))).toBeNull();
    expect(parseBridgeEnvelope(docEnvelope("activate", { documentId: "" }))).toBeNull();
    expect(parseBridgeEnvelope(docEnvelope("ping", { documentId: "" }))).toBeNull();
    expect(parseBridgeEnvelope(docEnvelope("pong", { documentId: "" }))).toBeNull();
    expect(parseBridgeEnvelope(init({ documentId: "" }))).toBeNull();
  });

  test("answers max 64, name bounds, uniqueness, value byte bound", () => {
    const makeAnswers = (count: number) =>
      Array.from({ length: count }, (_, index) => ({
        name: `q${index}`,
        value: "v",
      }));
    expect(parseBridgeEnvelope(init({ answers: makeAnswers(64) }))).not.toBeNull();
    expect(parseBridgeEnvelope(init({ answers: makeAnswers(65) }))).toBeNull();
    expect(
      parseBridgeEnvelope(init({ answers: [{ name: "", value: "v" }] })),
    ).toBeNull();
    expect(
      parseBridgeEnvelope(
        init({ answers: [{ name: "a".repeat(129), value: "v" }] }),
      ),
    ).toBeNull();
    expect(
      parseBridgeEnvelope(
        init({ answers: [{ name: "é".repeat(64), value: "v" }] }),
      ),
    ).not.toBeNull();
    expect(
      parseBridgeEnvelope(
        init({
          answers: [
            { name: "q1", value: "a" },
            { name: "q1", value: "b" },
          ],
        }),
      ),
    ).toBeNull();
    expect(
      parseBridgeEnvelope(
        init({ answers: [{ name: "q1", value: "a".repeat(4096) }] }),
      ),
    ).not.toBeNull();
    expect(
      parseBridgeEnvelope(
        init({ answers: [{ name: "q1", value: "a".repeat(4097) }] }),
      ),
    ).toBeNull();
    expect(
      parseBridgeEnvelope(
        init({ answers: [{ name: "q1", value: "é".repeat(2048) }] }),
      ),
    ).not.toBeNull();
    expect(
      parseBridgeEnvelope(
        init({ answers: [{ name: "q1", value: "é".repeat(2049) }] }),
      ),
    ).toBeNull();
  });

  test("draft max 64 entries, name bounds, uniqueness, code-point bound", () => {
    const makeDraft = (count: number) =>
      Array.from({ length: count }, (_, index) => ({
        name: `q${index}`,
        value: "v",
      }));
    expect(parseBridgeEnvelope(init({ draft: makeDraft(64) }))).not.toBeNull();
    expect(parseBridgeEnvelope(init({ draft: makeDraft(65) }))).toBeNull();
    expect(
      parseBridgeEnvelope(init({ draft: [{ name: "", value: "v" }] })),
    ).toBeNull();
    expect(
      parseBridgeEnvelope(
        init({ draft: [{ name: "a".repeat(129), value: "v" }] }),
      ),
    ).toBeNull();
    expect(
      parseBridgeEnvelope(
        init({
          draft: [
            { name: "q1", value: "a" },
            { name: "q1", value: "b" },
          ],
        }),
      ),
    ).toBeNull();
    expect(
      parseBridgeEnvelope(
        init({ draft: [{ name: "q1", value: "a".repeat(500) }] }),
      ),
    ).not.toBeNull();
    expect(
      parseBridgeEnvelope(
        init({ draft: [{ name: "q1", value: "a".repeat(501) }] }),
      ),
    ).toBeNull();
    expect(
      parseBridgeEnvelope(
        init({ draft: [{ name: "q1", value: "😀".repeat(500) }] }),
      ),
    ).not.toBeNull();
    expect(
      parseBridgeEnvelope(
        init({ draft: [{ name: "q1", value: "😀".repeat(501) }] }),
      ),
    ).toBeNull();
  });

  test("actionIds max 4, non-empty, byte bound, uniqueness", () => {
    expect(
      parseBridgeEnvelope(init({ actionIds: ["a", "b", "c", "d"] })),
    ).not.toBeNull();
    expect(
      parseBridgeEnvelope(init({ actionIds: ["a", "b", "c", "d", "e"] })),
    ).toBeNull();
    expect(parseBridgeEnvelope(init({ actionIds: [""] }))).toBeNull();
    expect(
      parseBridgeEnvelope(init({ actionIds: ["a".repeat(128)] })),
    ).not.toBeNull();
    expect(
      parseBridgeEnvelope(init({ actionIds: ["a".repeat(129)] })),
    ).toBeNull();
    expect(
      parseBridgeEnvelope(init({ actionIds: ["a", "a"] })),
    ).toBeNull();
  });

  test("textScale integer 50..=300 when present", () => {
    expect(parseBridgeEnvelope(init({ textScale: 50 }))).not.toBeNull();
    expect(parseBridgeEnvelope(init({ textScale: 300 }))).not.toBeNull();
    expect(parseBridgeEnvelope(init({ textScale: 49 }))).toBeNull();
    expect(parseBridgeEnvelope(init({ textScale: 301 }))).toBeNull();
    expect(parseBridgeEnvelope(init({ textScale: 100 }))).not.toBeNull();
    const withoutScale = init();
    expect(parseBridgeEnvelope(withoutScale)).not.toBeNull();
  });

  test("resize height integer 0..=100000", () => {
    expect(parseBridgeEnvelope(resize({ height: 0 }))).not.toBeNull();
    expect(parseBridgeEnvelope(resize({ height: 100000 }))).not.toBeNull();
    expect(parseBridgeEnvelope(resize({ height: -1 }))).toBeNull();
    expect(parseBridgeEnvelope(resize({ height: 100001 }))).toBeNull();
  });

  test("ready protocolVersion format and compatibility", () => {
    expect(parseBridgeEnvelope(ready({ protocolVersion: "1.0.0" }))).not.toBeNull();
    expect(parseBridgeEnvelope(ready({ protocolVersion: "1.2.3" }))).not.toBeNull();
    expect(parseBridgeEnvelope(ready({ protocolVersion: "1.9.9" }))).not.toBeNull();
    expect(parseBridgeEnvelope(ready({ protocolVersion: "01.0.0" }))).not.toBeNull();
    expect(parseBridgeEnvelope(ready({ protocolVersion: "2.0.0" }))).toBeNull();
    expect(parseBridgeEnvelope(ready({ protocolVersion: "0.9.9" }))).toBeNull();
    expect(parseBridgeEnvelope(ready({ protocolVersion: "" }))).toBeNull();
    expect(parseBridgeEnvelope(ready({ protocolVersion: "1.0" }))).toBeNull();
    expect(parseBridgeEnvelope(ready({ protocolVersion: "1.0.0.0" }))).toBeNull();
    expect(parseBridgeEnvelope(ready({ protocolVersion: "1.0.x" }))).toBeNull();
    expect(parseBridgeEnvelope(ready({ protocolVersion: "-1.0.0" }))).toBeNull();
    expect(parseBridgeEnvelope(ready({ protocolVersion: "1. 0.0" }))).toBeNull();

    expect(isProtocolCompatible("1.0.0")).toBe(true);
    expect(isProtocolCompatible("1.9.9")).toBe(true);
    expect(isProtocolCompatible("2.0.0")).toBe(false);
    expect(isProtocolCompatible("0.9.9")).toBe(false);
    expect(isProtocolCompatible("invalid")).toBe(false);
  });
});

describe("bridge direction helpers", () => {
  test("child-to-host and host-to-child tags", () => {
    const childToHost = [
      parseBridgeEnvelope(ready()),
      parseBridgeEnvelope(resize()),
      parseBridgeEnvelope(docEnvelope("pong")),
    ];
    const hostToChild = [
      parseBridgeEnvelope(init()),
      parseBridgeEnvelope(theme()),
      parseBridgeEnvelope(docEnvelope("activate")),
      parseBridgeEnvelope(docEnvelope("ping")),
    ];
    for (const envelope of childToHost) {
      expect(envelope).not.toBeNull();
      if (envelope === null) throw new Error("expected envelope");
      expect(isChildToHost(envelope)).toBe(true);
      expect(isHostToChild(envelope)).toBe(false);
    }
    for (const envelope of hostToChild) {
      expect(envelope).not.toBeNull();
      if (envelope === null) throw new Error("expected envelope");
      expect(isHostToChild(envelope)).toBe(true);
      expect(isChildToHost(envelope)).toBe(false);
    }
  });
});
