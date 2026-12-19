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

function surface(overrides: Record<string, unknown> = {}) {
  return {
    actionIds: ["approve"],
    questions: ["q1", "q2"],
    reads: ["read-1"],
    expandParts: ["part-1"],
    openerArtifacts: ["artifact-1"],
    openerExternalLinks: ["https://example.com/docs"],
    openerDraftInsertion: true,
    ...overrides,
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
      surface: surface(),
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

function collect(overrides: Record<string, unknown> = {}) {
  return {
    type: "collect",
    content: { documentId: "doc-1", requestId: "req-1", ...overrides },
  };
}

function collected(overrides: Record<string, unknown> = {}) {
  return {
    type: "collected",
    content: {
      documentId: "doc-1",
      requestId: "req-1",
      values: [{ name: "q1", value: "v" }],
      ...overrides,
    },
  };
}

function action(overrides: Record<string, unknown> = {}) {
  return {
    type: "action",
    content: {
      documentId: "doc-1",
      actionId: "approve",
      value: "confirm",
      ...overrides,
    },
  };
}

function readText(overrides: Record<string, unknown> = {}) {
  return {
    type: "read_text",
    content: {
      documentId: "doc-1",
      requestId: "req-2",
      targetId: "read-1",
      ...overrides,
    },
  };
}

function readTextResult(overrides: Record<string, unknown> = {}) {
  return {
    type: "read_text_result",
    content: {
      documentId: "doc-1",
      requestId: "req-2",
      targetId: "read-1",
      text: "Read text",
      ...overrides,
    },
  };
}

function expandRequest(overrides: Record<string, unknown> = {}) {
  return {
    type: "expand_request",
    content: {
      documentId: "doc-1",
      partId: "part-1",
      state: "expanded",
      ...overrides,
    },
  };
}

function findPage(overrides: Record<string, unknown> = {}) {
  return {
    type: "find_page",
    content: {
      documentId: "doc-1",
      pageIndex: 1,
      words: ["alpha", "beta"],
      ...overrides,
    },
  };
}

function findMarks(overrides: Record<string, unknown> = {}) {
  return {
    type: "find_marks",
    content: {
      documentId: "doc-1",
      pageIndex: 1,
      marks: [10, 240],
      count: 2,
      ...overrides,
    },
  };
}

function keyOffer(overrides: Record<string, unknown> = {}) {
  return {
    type: "key_offer",
    content: {
      documentId: "doc-1",
      key: "k",
      code: "KeyK",
      ctrlKey: true,
      altKey: false,
      shiftKey: true,
      metaKey: false,
      ...overrides,
    },
  };
}

function openerRequest(overrides: Record<string, unknown> = {}) {
  return {
    type: "opener_request",
    content: {
      documentId: "doc-1",
      kind: "artifact_viewer",
      value: "artifact-1",
      ...overrides,
    },
  };
}

function omit(record: Record<string, unknown>, key: string): Record<string, unknown> {
  const copy = { ...record };
  delete copy[key];
  return copy;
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
    expect(constants.BRIDGE_REQUEST_ID_MAX_BYTES).toBe(128);
    expect(constants.BRIDGE_COLLECT_TIMEOUT_MS).toBe(2000);
    expect(constants.BRIDGE_QUESTIONS_MAX).toBe(64);
    expect(constants.BRIDGE_PENDING_READS_MAX).toBe(16);
    expect(constants.BRIDGE_EXPAND_STATE_MAX_BYTES).toBe(4096);
    expect(constants.BRIDGE_MAX_DECLARED_READS).toBe(64);
    expect(constants.BRIDGE_MAX_EXPAND_PARTS).toBe(64);
    expect(constants.BRIDGE_MAX_OPENER_ARTIFACTS).toBe(64);
    expect(constants.BRIDGE_MAX_OPENER_LINKS).toBe(64);
    expect(constants.BRIDGE_FIND_WORDS_MAX).toBe(256);
    expect(constants.BRIDGE_FIND_WORD_MAX_BYTES).toBe(128);
    expect(constants.BRIDGE_FIND_MARKS_MAX).toBe(256);
    expect(constants.BRIDGE_FIND_PAGE_INDEX_MAX).toBe(10000);
    expect(constants.BRIDGE_FIND_OFFSET_MAX).toBe(1000000);
    expect(constants.BRIDGE_FIND_COUNT_MAX).toBe(10000);
    expect(constants.BRIDGE_KEY_MAX_BYTES).toBe(64);
  });
});

describe("parseBridgeEnvelope fixtures", () => {
  const fixtureNames = [
    "bridge_action.json",
    "bridge_activate.json",
    "bridge_collect.json",
    "bridge_collected.json",
    "bridge_expand_request.json",
    "bridge_find_marks.json",
    "bridge_find_page.json",
    "bridge_init.json",
    "bridge_key_offer.json",
    "bridge_opener_request.json",
    "bridge_ping.json",
    "bridge_pong.json",
    "bridge_read_text.json",
    "bridge_read_text_result.json",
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

  test("bridge_init with explicit null optional fields decodes without them", async () => {
    const fixture = JSON.parse(await readFixture("bridge_init.json"));
    const expectedContent = { ...fixture.content };
    delete expectedContent.textScale;
    delete expectedContent.expandState;
    fixture.content.textScale = null;
    fixture.content.expandState = null;

    const fromObject = parseBridgeEnvelope(fixture);
    const fromText = parseBridgeEnvelope(JSON.stringify(fixture));
    expect(fromObject).toEqual({ type: "init", content: expectedContent });
    expect(fromText).toEqual(fromObject);
    expect(fromObject).not.toBeNull();
    if (fromObject !== null) {
      expect("textScale" in fromObject.content).toBe(false);
      expect("expandState" in fromObject.content).toBe(false);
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
    const initContent = init().content as Record<string, unknown>;
    expect(
      parseBridgeEnvelope({
        type: "init",
        content: omit(initContent, "held"),
      }),
    ).toBeNull();
    expect(
      parseBridgeEnvelope({
        type: "init",
        content: omit(initContent, "surface"),
      }),
    ).toBeNull();
    expect(parseBridgeEnvelope(docEnvelope("ping", { height: 1 }))).toBeNull();
  });

  test("rejects unknown and missing nested fields in init answers, draft, and surface", () => {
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
    expect(
      parseBridgeEnvelope(init({ surface: surface({ extra: true }) })),
    ).toBeNull();
    for (const key of Object.keys(surface())) {
      expect(
        parseBridgeEnvelope(init({ surface: omit(surface(), key) })),
      ).toBeNull();
    }
    expect(parseBridgeEnvelope(init({ surface: "nope" }))).toBeNull();
  });

  test("rejects unknown and missing nested fields in collected values", () => {
    expect(
      parseBridgeEnvelope(
        collected({
          values: [{ name: "q1", value: "v", extra: true }],
        }),
      ),
    ).toBeNull();
    expect(
      parseBridgeEnvelope(collected({ values: [{ name: "q1" }] })),
    ).toBeNull();
    expect(
      parseBridgeEnvelope(collected({ values: [{ value: "v" }] })),
    ).toBeNull();
    expect(parseBridgeEnvelope(collected({ values: [null] }))).toBeNull();
    expect(parseBridgeEnvelope(collected({ values: "nope" }))).toBeNull();
  });

  test("rejects undeclared answer and draft names", () => {
    expect(
      parseBridgeEnvelope(
        init({ answers: [{ name: "q1", value: "Yes" }] }),
      ),
    ).not.toBeNull();
    expect(
      parseBridgeEnvelope(
        init({ draft: [{ name: "q2", value: "text" }] }),
      ),
    ).not.toBeNull();
    expect(
      parseBridgeEnvelope(
        init({ answers: [{ name: "undeclared", value: "Yes" }] }),
      ),
    ).toBeNull();
    expect(
      parseBridgeEnvelope(
        init({ draft: [{ name: "undeclared", value: "text" }] }),
      ),
    ).toBeNull();
  });

  test("new variants reject unknown content fields and missing required fields", () => {
    const samples: readonly (readonly [string, Record<string, unknown>])[] = [
      ["collect", collect().content],
      ["collected", collected().content],
      ["action", action().content],
      ["read_text", readText().content],
      ["read_text_result", readTextResult().content],
      ["expand_request", expandRequest().content],
      ["find_page", findPage().content],
      ["find_marks", findMarks().content],
      ["key_offer", keyOffer().content],
      ["opener_request", openerRequest().content],
    ];
    for (const [type, content] of samples) {
      expect(parseBridgeEnvelope({ type, content })).not.toBeNull();
      expect(
        parseBridgeEnvelope({ type, content: { ...content, extra: true } }),
      ).toBeNull();
      for (const key of Object.keys(content)) {
        expect(
          parseBridgeEnvelope({ type, content: omit(content, key) }),
        ).toBeNull();
      }
    }
  });

  test("rejects wrong field types", () => {
    expect(parseBridgeEnvelope(ready({ documentId: 1 }))).toBeNull();
    expect(parseBridgeEnvelope(ready({ protocolVersion: 1 }))).toBeNull();
    expect(parseBridgeEnvelope(theme({ theme: "sepia" }))).toBeNull();
    expect(parseBridgeEnvelope(theme({ documentId: null }))).toBeNull();
    expect(parseBridgeEnvelope(init({ answers: "nope" }))).toBeNull();
    expect(parseBridgeEnvelope(init({ draft: {} }))).toBeNull();
    expect(
      parseBridgeEnvelope(init({ surface: surface({ actionIds: "approve" }) })),
    ).toBeNull();
    expect(
      parseBridgeEnvelope(init({ surface: surface({ openerDraftInsertion: "yes" }) })),
    ).toBeNull();
    expect(parseBridgeEnvelope(init({ held: "true" }))).toBeNull();
    expect(parseBridgeEnvelope(init({ textScale: "100" }))).toBeNull();
    expect(parseBridgeEnvelope(init({ textScale: true }))).toBeNull();
    expect(parseBridgeEnvelope(init({ textScale: 100.5 }))).toBeNull();
    expect(parseBridgeEnvelope(init({ expandState: 1 }))).toBeNull();
    expect(parseBridgeEnvelope(resize({ height: "640" }))).toBeNull();
    expect(parseBridgeEnvelope(resize({ height: 1.5 }))).toBeNull();
    expect(parseBridgeEnvelope(keyOffer({ ctrlKey: "yes" }))).toBeNull();
    expect(
      parseBridgeEnvelope(openerRequest({ kind: "future_kind" })),
    ).toBeNull();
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

  test("new variants enforce documentId bounds", () => {
    const samples: readonly (readonly [string, Record<string, unknown>])[] = [
      ["collect", collect().content],
      ["collected", collected().content],
      ["action", action().content],
      ["read_text", readText().content],
      ["read_text_result", readTextResult().content],
      ["expand_request", expandRequest().content],
      ["find_page", findPage().content],
      ["find_marks", findMarks().content],
      ["key_offer", keyOffer().content],
      ["opener_request", openerRequest().content],
    ];
    for (const [type, content] of samples) {
      expect(
        parseBridgeEnvelope({ type, content: { ...content, documentId: "" } }),
      ).toBeNull();
      expect(
        parseBridgeEnvelope({
          type,
          content: { ...content, documentId: "d".repeat(129) },
        }),
      ).toBeNull();
      expect(
        parseBridgeEnvelope({
          type,
          content: { ...content, documentId: "é".repeat(64) },
        }),
      ).not.toBeNull();
      expect(
        parseBridgeEnvelope({
          type,
          content: { ...content, documentId: "é".repeat(65) },
        }),
      ).toBeNull();
    }
  });

  test("answers max 64, name bounds, uniqueness, value byte bound", () => {
    const makeAnswers = (count: number) =>
      Array.from({ length: count }, (_, index) => ({
        name: `q${index}`,
        value: "v",
      }));
    const answers64 = makeAnswers(64);
    const questions = answers64.map((entry) => entry.name);
    expect(
      parseBridgeEnvelope(
        init({ answers: answers64, surface: surface({ questions }) }),
      ),
    ).not.toBeNull();
    expect(parseBridgeEnvelope(init({ answers: makeAnswers(65) }))).toBeNull();
    expect(
      parseBridgeEnvelope(init({ answers: [{ name: "", value: "v" }] })),
    ).toBeNull();
    expect(
      parseBridgeEnvelope(
        init({ answers: [{ name: "a".repeat(129), value: "v" }] }),
      ),
    ).toBeNull();
    const unicodeName = "é".repeat(64);
    expect(
      parseBridgeEnvelope(
        init({
          answers: [{ name: unicodeName, value: "v" }],
          surface: surface({ questions: [unicodeName] }),
        }),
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
        name: `d${index}`,
        value: "v",
      }));
    const draft64 = makeDraft(64);
    const questions = draft64.map((entry) => entry.name);
    expect(
      parseBridgeEnvelope(
        init({ draft: draft64, surface: surface({ questions }) }),
      ),
    ).not.toBeNull();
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
      parseBridgeEnvelope(
        init({ surface: surface({ actionIds: ["a", "b", "c", "d"] }) }),
      ),
    ).not.toBeNull();
    expect(
      parseBridgeEnvelope(
        init({ surface: surface({ actionIds: ["a", "b", "c", "d", "e"] }) }),
      ),
    ).toBeNull();
    expect(
      parseBridgeEnvelope(init({ surface: surface({ actionIds: [""] }) })),
    ).toBeNull();
    expect(
      parseBridgeEnvelope(
        init({ surface: surface({ actionIds: ["a".repeat(128)] }) }),
      ),
    ).not.toBeNull();
    expect(
      parseBridgeEnvelope(
        init({ surface: surface({ actionIds: ["a".repeat(129)] }) }),
      ),
    ).toBeNull();
    expect(
      parseBridgeEnvelope(
        init({ surface: surface({ actionIds: ["a", "a"] }) }),
      ),
    ).toBeNull();
  });

  test("declared surface bounds and uniqueness", () => {
    const names = (prefix: string, count: number) =>
      Array.from({ length: count }, (_, index) => `${prefix}${index}`);

    expect(
      parseBridgeEnvelope(
        init({ surface: surface({ questions: names("q", 64) }) }),
      ),
    ).not.toBeNull();
    expect(
      parseBridgeEnvelope(
        init({ surface: surface({ questions: names("q", 65) }) }),
      ),
    ).toBeNull();
    expect(
      parseBridgeEnvelope(init({ surface: surface({ questions: [""] }) })),
    ).toBeNull();
    expect(
      parseBridgeEnvelope(
        init({ surface: surface({ questions: ["a".repeat(129)] }) }),
      ),
    ).toBeNull();
    expect(
      parseBridgeEnvelope(
        init({ surface: surface({ questions: ["q1", "q1"] }) }),
      ),
    ).toBeNull();

    expect(
      parseBridgeEnvelope(
        init({ surface: surface({ reads: names("read", 64) }) }),
      ),
    ).not.toBeNull();
    expect(
      parseBridgeEnvelope(
        init({ surface: surface({ reads: names("read", 65) }) }),
      ),
    ).toBeNull();
    expect(
      parseBridgeEnvelope(init({ surface: surface({ reads: [""] }) })),
    ).toBeNull();
    expect(
      parseBridgeEnvelope(
        init({ surface: surface({ reads: ["a".repeat(129)] }) }),
      ),
    ).toBeNull();
    expect(
      parseBridgeEnvelope(
        init({ surface: surface({ reads: ["read-1", "read-1"] }) }),
      ),
    ).toBeNull();

    expect(
      parseBridgeEnvelope(
        init({ surface: surface({ expandParts: names("part", 64) }) }),
      ),
    ).not.toBeNull();
    expect(
      parseBridgeEnvelope(
        init({ surface: surface({ expandParts: names("part", 65) }) }),
      ),
    ).toBeNull();
    expect(
      parseBridgeEnvelope(init({ surface: surface({ expandParts: [""] }) })),
    ).toBeNull();
    expect(
      parseBridgeEnvelope(
        init({ surface: surface({ expandParts: ["a".repeat(129)] }) }),
      ),
    ).toBeNull();
    expect(
      parseBridgeEnvelope(
        init({ surface: surface({ expandParts: ["part-1", "part-1"] }) }),
      ),
    ).toBeNull();

    expect(
      parseBridgeEnvelope(
        init({ surface: surface({ openerArtifacts: names("artifact", 64) }) }),
      ),
    ).not.toBeNull();
    expect(
      parseBridgeEnvelope(
        init({ surface: surface({ openerArtifacts: names("artifact", 65) }) }),
      ),
    ).toBeNull();
    expect(
      parseBridgeEnvelope(
        init({ surface: surface({ openerArtifacts: [""] }) }),
      ),
    ).toBeNull();
    expect(
      parseBridgeEnvelope(
        init({ surface: surface({ openerArtifacts: ["a".repeat(129)] }) }),
      ),
    ).toBeNull();
    expect(
      parseBridgeEnvelope(
        init({
          surface: surface({
            openerArtifacts: ["artifact-1", "artifact-1"],
          }),
        }),
      ),
    ).toBeNull();

    const links64 = names("https://example.com/", 64);
    expect(
      parseBridgeEnvelope(
        init({ surface: surface({ openerExternalLinks: links64 }) }),
      ),
    ).not.toBeNull();
    expect(
      parseBridgeEnvelope(
        init({
          surface: surface({
            openerExternalLinks: names("https://example.com/", 65),
          }),
        }),
      ),
    ).toBeNull();
    const link4096 = `https://${"a".repeat(4096 - 8)}`;
    expect(
      parseBridgeEnvelope(
        init({ surface: surface({ openerExternalLinks: [link4096] }) }),
      ),
    ).not.toBeNull();
    expect(
      parseBridgeEnvelope(
        init({
          surface: surface({
            openerExternalLinks: [`${link4096}a`],
          }),
        }),
      ),
    ).toBeNull();
    for (const invalidLink of [
      "ftp://example.com",
      "javascript:alert(1)",
      "https://",
      "https:///path",
      "https://user@example.com",
      "https://example.com/a b",
      "https://example.com/\u0007",
    ]) {
      expect(
        parseBridgeEnvelope(
          init({ surface: surface({ openerExternalLinks: [invalidLink] }) }),
        ),
      ).toBeNull();
    }
    for (const validLink of [
      "http://example.com",
      "HTTP://EXAMPLE.COM",
      "https://[::1]:8080/path?x=1#y",
      "https://example.com:443/",
    ]) {
      expect(
        parseBridgeEnvelope(
          init({ surface: surface({ openerExternalLinks: [validLink] }) }),
        ),
      ).not.toBeNull();
    }
    expect(
      parseBridgeEnvelope(
        init({
          surface: surface({
            openerExternalLinks: [
              "https://example.com/docs",
              "https://example.com/docs",
            ],
          }),
        }),
      ),
    ).toBeNull();
  });

  test("expandState max 4096 UTF-8 bytes", () => {
    expect(
      parseBridgeEnvelope(init({ expandState: "s".repeat(4096) })),
    ).not.toBeNull();
    expect(
      parseBridgeEnvelope(init({ expandState: "s".repeat(4097) })),
    ).toBeNull();
    expect(
      parseBridgeEnvelope(init({ expandState: "é".repeat(2048) })),
    ).not.toBeNull();
    expect(
      parseBridgeEnvelope(init({ expandState: "é".repeat(2049) })),
    ).toBeNull();
    expect(parseBridgeEnvelope(init({ expandState: "" }))).not.toBeNull();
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

  test("collect, collected, and read requestId bounds", () => {
    for (const envelope of [
      collect({ requestId: "" }),
      collect({ requestId: "r".repeat(129) }),
      collected({ requestId: "" }),
      collected({ requestId: "r".repeat(129) }),
      readText({ requestId: "" }),
      readText({ requestId: "r".repeat(129) }),
      readTextResult({ requestId: "" }),
      readTextResult({ requestId: "r".repeat(129) }),
    ]) {
      expect(parseBridgeEnvelope(envelope)).toBeNull();
    }
    for (const envelope of [
      collect({ requestId: "r".repeat(128) }),
      collected({ requestId: "r".repeat(128) }),
      readText({ requestId: "r".repeat(128) }),
      readTextResult({ requestId: "r".repeat(128) }),
      collect({ requestId: "é".repeat(64) }),
      collected({ requestId: "é".repeat(64) }),
      readText({ requestId: "é".repeat(64) }),
      readTextResult({ requestId: "é".repeat(64) }),
    ]) {
      expect(parseBridgeEnvelope(envelope)).not.toBeNull();
    }
  });

  test("collected values max 64, name bounds, uniqueness, value byte bound", () => {
    const makeValues = (count: number) =>
      Array.from({ length: count }, (_, index) => ({
        name: `q${index}`,
        value: "v",
      }));
    expect(
      parseBridgeEnvelope(collected({ values: makeValues(64) })),
    ).not.toBeNull();
    expect(
      parseBridgeEnvelope(collected({ values: makeValues(65) })),
    ).toBeNull();
    expect(
      parseBridgeEnvelope(collected({ values: [{ name: "", value: "v" }] })),
    ).toBeNull();
    expect(
      parseBridgeEnvelope(
        collected({ values: [{ name: "a".repeat(129), value: "v" }] }),
      ),
    ).toBeNull();
    expect(
      parseBridgeEnvelope(collected({ values: [{ name: "é".repeat(64), value: "v" }] })),
    ).not.toBeNull();
    expect(
      parseBridgeEnvelope(
        collected({
          values: [
            { name: "q1", value: "a" },
            { name: "q1", value: "b" },
          ],
        }),
      ),
    ).toBeNull();
    expect(
      parseBridgeEnvelope(
        collected({ values: [{ name: "q1", value: "a".repeat(4096) }] }),
      ),
    ).not.toBeNull();
    expect(
      parseBridgeEnvelope(
        collected({ values: [{ name: "q1", value: "a".repeat(4097) }] }),
      ),
    ).toBeNull();
  });

  test("action actionId and value bounds", () => {
    expect(parseBridgeEnvelope(action())).not.toBeNull();
    expect(parseBridgeEnvelope(action({ actionId: "" }))).toBeNull();
    expect(parseBridgeEnvelope(action({ actionId: "a".repeat(128) }))).not.toBeNull();
    expect(parseBridgeEnvelope(action({ actionId: "a".repeat(129) }))).toBeNull();
    expect(parseBridgeEnvelope(action({ actionId: "é".repeat(64) }))).not.toBeNull();
    expect(parseBridgeEnvelope(action({ actionId: "é".repeat(65) }))).toBeNull();
    expect(parseBridgeEnvelope(action({ value: "" }))).not.toBeNull();
    expect(
      parseBridgeEnvelope(action({ value: "v".repeat(4096) })),
    ).not.toBeNull();
    expect(
      parseBridgeEnvelope(action({ value: "v".repeat(4097) })),
    ).toBeNull();
  });

  test("read_text and read_text_result targetId and text bounds", () => {
    expect(parseBridgeEnvelope(readText())).not.toBeNull();
    expect(parseBridgeEnvelope(readText({ targetId: "" }))).toBeNull();
    expect(parseBridgeEnvelope(readText({ targetId: "t".repeat(128) }))).not.toBeNull();
    expect(parseBridgeEnvelope(readText({ targetId: "t".repeat(129) }))).toBeNull();
    expect(parseBridgeEnvelope(readText({ targetId: "é".repeat(64) }))).not.toBeNull();
    expect(parseBridgeEnvelope(readText({ targetId: "é".repeat(65) }))).toBeNull();

    expect(parseBridgeEnvelope(readTextResult())).not.toBeNull();
    expect(parseBridgeEnvelope(readTextResult({ targetId: "" }))).toBeNull();
    expect(parseBridgeEnvelope(readTextResult({ targetId: "t".repeat(129) }))).toBeNull();
    expect(parseBridgeEnvelope(readTextResult({ text: "" }))).not.toBeNull();
    expect(
      parseBridgeEnvelope(readTextResult({ text: "x".repeat(4096) })),
    ).not.toBeNull();
    expect(
      parseBridgeEnvelope(readTextResult({ text: "x".repeat(4097) })),
    ).toBeNull();
  });

  test("expand_request partId and state bounds", () => {
    expect(parseBridgeEnvelope(expandRequest())).not.toBeNull();
    expect(parseBridgeEnvelope(expandRequest({ partId: "" }))).toBeNull();
    expect(parseBridgeEnvelope(expandRequest({ partId: "p".repeat(128) }))).not.toBeNull();
    expect(parseBridgeEnvelope(expandRequest({ partId: "p".repeat(129) }))).toBeNull();
    expect(parseBridgeEnvelope(expandRequest({ partId: "é".repeat(64) }))).not.toBeNull();
    expect(parseBridgeEnvelope(expandRequest({ partId: "é".repeat(65) }))).toBeNull();
    expect(parseBridgeEnvelope(expandRequest({ state: "" }))).not.toBeNull();
    expect(
      parseBridgeEnvelope(expandRequest({ state: "s".repeat(4096) })),
    ).not.toBeNull();
    expect(
      parseBridgeEnvelope(expandRequest({ state: "s".repeat(4097) })),
    ).toBeNull();
  });

  test("find_page pageIndex, words count, and word byte bounds", () => {
    expect(parseBridgeEnvelope(findPage({ pageIndex: 0 }))).not.toBeNull();
    expect(parseBridgeEnvelope(findPage({ pageIndex: 10000 }))).not.toBeNull();
    expect(parseBridgeEnvelope(findPage({ pageIndex: 10001 }))).toBeNull();
    expect(parseBridgeEnvelope(findPage({ pageIndex: -1 }))).toBeNull();
    expect(parseBridgeEnvelope(findPage({ pageIndex: 1.5 }))).toBeNull();
    expect(
      parseBridgeEnvelope(
        findPage({ words: Array.from({ length: 256 }, () => "w") }),
      ),
    ).not.toBeNull();
    expect(
      parseBridgeEnvelope(
        findPage({ words: Array.from({ length: 257 }, () => "w") }),
      ),
    ).toBeNull();
    expect(
      parseBridgeEnvelope(findPage({ words: ["", "w".repeat(128)] })),
    ).not.toBeNull();
    expect(
      parseBridgeEnvelope(findPage({ words: ["alpha", "w".repeat(129)] })),
    ).toBeNull();
    expect(
      parseBridgeEnvelope(findPage({ words: ["é".repeat(64)] })),
    ).not.toBeNull();
    expect(
      parseBridgeEnvelope(findPage({ words: ["é".repeat(65)] })),
    ).toBeNull();
  });

  test("find_marks pageIndex, marks, offset, and count bounds", () => {
    expect(parseBridgeEnvelope(findMarks({ pageIndex: 10000 }))).not.toBeNull();
    expect(parseBridgeEnvelope(findMarks({ pageIndex: 10001 }))).toBeNull();
    expect(
      parseBridgeEnvelope(
        findMarks({ marks: Array.from({ length: 256 }, () => 0) }),
      ),
    ).not.toBeNull();
    expect(
      parseBridgeEnvelope(
        findMarks({ marks: Array.from({ length: 257 }, () => 0) }),
      ),
    ).toBeNull();
    expect(
      parseBridgeEnvelope(findMarks({ marks: [0, 1000000] })),
    ).not.toBeNull();
    expect(
      parseBridgeEnvelope(findMarks({ marks: [0, 1000001] })),
    ).toBeNull();
    expect(parseBridgeEnvelope(findMarks({ marks: [-1] }))).toBeNull();
    expect(parseBridgeEnvelope(findMarks({ marks: [1.5] }))).toBeNull();
    expect(parseBridgeEnvelope(findMarks({ count: 0 }))).not.toBeNull();
    expect(parseBridgeEnvelope(findMarks({ count: 10000 }))).not.toBeNull();
    expect(parseBridgeEnvelope(findMarks({ count: 10001 }))).toBeNull();
    expect(parseBridgeEnvelope(findMarks({ count: -1 }))).toBeNull();
    expect(parseBridgeEnvelope(findMarks({ count: 1.5 }))).toBeNull();
  });

  test("key_offer key and code bounds", () => {
    expect(parseBridgeEnvelope(keyOffer())).not.toBeNull();
    expect(parseBridgeEnvelope(keyOffer({ key: "" }))).toBeNull();
    expect(parseBridgeEnvelope(keyOffer({ key: "k".repeat(64) }))).not.toBeNull();
    expect(parseBridgeEnvelope(keyOffer({ key: "k".repeat(65) }))).toBeNull();
    expect(parseBridgeEnvelope(keyOffer({ key: "é".repeat(32) }))).not.toBeNull();
    expect(parseBridgeEnvelope(keyOffer({ key: "é".repeat(33) }))).toBeNull();
    expect(parseBridgeEnvelope(keyOffer({ code: "" }))).toBeNull();
    expect(parseBridgeEnvelope(keyOffer({ code: "c".repeat(64) }))).not.toBeNull();
    expect(parseBridgeEnvelope(keyOffer({ code: "c".repeat(65) }))).toBeNull();
    expect(parseBridgeEnvelope(keyOffer({ code: "é".repeat(32) }))).not.toBeNull();
    expect(parseBridgeEnvelope(keyOffer({ code: "é".repeat(33) }))).toBeNull();
  });

  test("opener_request value bounds, safe URLs, and kinds", () => {
    expect(parseBridgeEnvelope(openerRequest())).not.toBeNull();
    expect(parseBridgeEnvelope(openerRequest({ value: "" }))).toBeNull();
    expect(
      parseBridgeEnvelope(openerRequest({ value: "v".repeat(4096) })),
    ).not.toBeNull();
    expect(
      parseBridgeEnvelope(openerRequest({ value: "v".repeat(4097) })),
    ).toBeNull();
    expect(
      parseBridgeEnvelope(
        openerRequest({ kind: "draft_insertion", value: "unsent words" }),
      ),
    ).not.toBeNull();
    expect(
      parseBridgeEnvelope(
        openerRequest({ kind: "external_link", value: "https://example.com/docs" }),
      ),
    ).not.toBeNull();
    for (const invalidLink of [
      "ftp://example.com",
      "javascript:alert(1)",
      "https://",
      "https://user@example.com",
      "https://example.com/a b",
    ]) {
      expect(
        parseBridgeEnvelope(
          openerRequest({ kind: "external_link", value: invalidLink }),
        ),
      ).toBeNull();
    }
  });
});

describe("bridge direction helpers", () => {
  test("child-to-host and host-to-child tags cover all variants", () => {
    const childToHost = [
      parseBridgeEnvelope(ready()),
      parseBridgeEnvelope(resize()),
      parseBridgeEnvelope(docEnvelope("pong")),
      parseBridgeEnvelope(collected()),
      parseBridgeEnvelope(action()),
      parseBridgeEnvelope(readText()),
      parseBridgeEnvelope(expandRequest()),
      parseBridgeEnvelope(findPage()),
      parseBridgeEnvelope(openerRequest()),
    ];
    const hostToChild = [
      parseBridgeEnvelope(init()),
      parseBridgeEnvelope(theme()),
      parseBridgeEnvelope(docEnvelope("activate")),
      parseBridgeEnvelope(docEnvelope("ping")),
      parseBridgeEnvelope(collect()),
      parseBridgeEnvelope(readTextResult()),
      parseBridgeEnvelope(findMarks()),
      parseBridgeEnvelope(keyOffer()),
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
