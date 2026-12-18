import { describe, expect, test } from "bun:test";
import {
  decodeCard,
  decodeCardAction,
  decodeCardCreatedEvent,
  decodeCardEffect,
  decodeCardRevision,
  decodeCardSnapshot,
  decodeCommandRequest,
  decodeCommandResponse,
  decodeErrorEnvelope,
  decodeErrorFrame,
  decodeEventFrame,
  decodeEventsResponse,
  decodeHelloFrame,
  decodeHubNameSetEvent,
  decodeMetaResponse,
  decodeResyncRequiredFrame,
  decodeSnapshot,
  decodeStreamFrame,
  decodeSubscribeStreamFrame,
  decodeUnsubscribeStreamFrame,
  decodeWelcomeFrame,
  encodeCard,
  encodeCardAction,
  encodeCardCreatedEvent,
  encodeCardEffect,
  encodeCardRevision,
  encodeCardSnapshot,
  encodeCommandRequest,
  encodeCommandResponse,
  encodeErrorEnvelope,
  encodeErrorFrame,
  encodeEventFrame,
  encodeEventsResponse,
  encodeHelloFrame,
  encodeHubNameSetEvent,
  encodeMetaResponse,
  encodeResyncRequiredFrame,
  encodeSnapshot,
  encodeStreamFrame,
  encodeSubscribeStreamFrame,
  encodeUnsubscribeStreamFrame,
  encodeWelcomeFrame,
} from "./generated";

type Mutator = (root: Record<string, unknown>) => void;

interface FixtureCase {
  name: string;
  category: string;
  decode: (input: unknown) => unknown;
  roundTrip: (input: unknown) => string;
  mutate: Mutator;
}

async function readFixture(name: string): Promise<string> {
  return Bun.file(
    new URL(`../../../../contract/fixtures/${name}`, import.meta.url),
  ).text();
}

function objectAt(
  record: Record<string, unknown>,
  key: string,
): Record<string, unknown> {
  const value = record[key];
  if (typeof value !== "object" || value === null || Array.isArray(value)) {
    throw new Error(`fixture field ${key} is not an object`);
  }
  return value as Record<string, unknown>;
}

function firstItemAt(
  record: Record<string, unknown>,
  key: string,
): Record<string, unknown> {
  const value = record[key];
  if (!Array.isArray(value) || value.length === 0) {
    throw new Error(`fixture field ${key} is not a non-empty array`);
  }
  const item = value[0];
  if (typeof item !== "object" || item === null || Array.isArray(item)) {
    throw new Error(`fixture field ${key}[0] is not an object`);
  }
  return item as Record<string, unknown>;
}

function addUnknownField(
  record: Record<string, unknown>,
  key = "unknownField",
): void {
  record[key] = { ignored: true };
}

function defineFixture<T>(
  name: string,
  category: string,
  decode: (input: unknown) => T,
  encode: (value: T) => string,
  mutate: Mutator,
): FixtureCase {
  return {
    name,
    category,
    decode: (input) => decode(input),
    roundTrip: (input) => encode(decode(input)),
    mutate,
  };
}

const FIXTURES: readonly FixtureCase[] = [
  defineFixture(
    "card.json",
    "card",
    decodeCard,
    encodeCard,
    (root) => {
      addUnknownField(root);
      addUnknownField(root, "kind");
      const action = firstItemAt(root, "actions");
      addUnknownField(action);
      addUnknownField(objectAt(action, "effect"));
    },
  ),
  defineFixture(
    "card_note.json",
    "card",
    decodeCard,
    encodeCard,
    (root) => {
      addUnknownField(root);
    },
  ),
  defineFixture(
    "card_revision.json",
    "card-revision",
    decodeCardRevision,
    encodeCardRevision,
    (root) => {
      addUnknownField(root);
    },
  ),
  defineFixture(
    "card_action.json",
    "card-action",
    decodeCardAction,
    encodeCardAction,
    (root) => {
      addUnknownField(root);
      addUnknownField(objectAt(root, "effect"));
    },
  ),
  defineFixture(
    "card_effect.json",
    "card-effect",
    decodeCardEffect,
    encodeCardEffect,
    (root) => {
      addUnknownField(root);
    },
  ),
  defineFixture(
    "card_snapshot.json",
    "card-snapshot",
    decodeCardSnapshot,
    encodeCardSnapshot,
    (root) => {
      addUnknownField(root);
      addUnknownField(firstItemAt(root, "actions"));
    },
  ),
  defineFixture(
    "card_created_event.json",
    "event",
    decodeCardCreatedEvent,
    encodeCardCreatedEvent,
    (root) => {
      addUnknownField(root);
      addUnknownField(objectAt(root, "actor"));
      addUnknownField(objectAt(root, "refs"));
      addUnknownField(objectAt(root, "payload"));
    },
  ),
  defineFixture(
    "meta.json",
    "meta",
    decodeMetaResponse,
    encodeMetaResponse,
    (root) => {
      addUnknownField(root);
    },
  ),
  defineFixture(
    "snapshot.json",
    "snapshot",
    decodeSnapshot,
    encodeSnapshot,
    (root) => {
      addUnknownField(root);
      addUnknownField(objectAt(root, "settings"), "unknownSetting");
    },
  ),
  defineFixture(
    "events.json",
    "events",
    decodeEventsResponse,
    encodeEventsResponse,
    (root) => {
      addUnknownField(root);
      const event = firstItemAt(root, "events");
      addUnknownField(event);
      addUnknownField(objectAt(event, "actor"));
      addUnknownField(objectAt(event, "refs"));
      addUnknownField(objectAt(event, "payload"));
    },
  ),
  defineFixture(
    "command.json",
    "command",
    decodeCommandRequest,
    encodeCommandRequest,
    (root) => {
      addUnknownField(root);
      const command = objectAt(root, "command");
      addUnknownField(command);
      addUnknownField(objectAt(command, "content"));
    },
  ),
  defineFixture(
    "command_response.json",
    "command-result",
    decodeCommandResponse,
    encodeCommandResponse,
    (root) => {
      addUnknownField(root);
      const result = objectAt(root, "result");
      addUnknownField(result);
      addUnknownField(objectAt(result, "content"));
    },
  ),
  defineFixture(
    "hub_name_set_event.json",
    "event",
    decodeHubNameSetEvent,
    encodeHubNameSetEvent,
    (root) => {
      addUnknownField(root);
      addUnknownField(objectAt(root, "actor"));
      addUnknownField(objectAt(root, "refs"));
      addUnknownField(objectAt(root, "payload"));
    },
  ),
  defineFixture(
    "error.json",
    "error",
    decodeErrorEnvelope,
    encodeErrorEnvelope,
    (root) => {
      addUnknownField(root);
      addUnknownField(objectAt(root, "error"), "unknownErrorField");
    },
  ),
  defineFixture(
    "error_without_request_id.json",
    "error",
    decodeErrorEnvelope,
    encodeErrorEnvelope,
    (root) => {
      addUnknownField(root);
      addUnknownField(objectAt(root, "error"), "unknownErrorField");
    },
  ),
  defineFixture(
    "ws_hello.json",
    "ws-hello",
    decodeHelloFrame,
    encodeHelloFrame,
    (root) => {
      addUnknownField(root);
    },
  ),
  defineFixture(
    "ws_welcome.json",
    "ws-welcome",
    decodeWelcomeFrame,
    encodeWelcomeFrame,
    (root) => {
      addUnknownField(root);
    },
  ),
  defineFixture(
    "ws_event.json",
    "ws-event",
    decodeEventFrame,
    encodeEventFrame,
    (root) => {
      addUnknownField(root);
      const event = objectAt(root, "event");
      addUnknownField(event);
      addUnknownField(objectAt(event, "actor"));
      addUnknownField(objectAt(event, "refs"));
      addUnknownField(objectAt(event, "payload"));
    },
  ),
  defineFixture(
    "ws_error.json",
    "ws-error",
    decodeErrorFrame,
    encodeErrorFrame,
    (root) => {
      addUnknownField(root);
      addUnknownField(objectAt(root, "error"));
    },
  ),
  defineFixture(
    "ws_resync_required.json",
    "ws-resync",
    decodeResyncRequiredFrame,
    encodeResyncRequiredFrame,
    (root) => {
      addUnknownField(root);
    },
  ),
  defineFixture(
    "ws_stream.json",
    "ws-stream",
    decodeStreamFrame,
    encodeStreamFrame,
    (root) => {
      addUnknownField(root);
      addUnknownField(objectAt(root, "payload"));
    },
  ),
  defineFixture(
    "ws_subscribe_stream.json",
    "ws-subscribe",
    decodeSubscribeStreamFrame,
    encodeSubscribeStreamFrame,
    (root) => {
      addUnknownField(root);
      addUnknownField(objectAt(root, "topic"));
    },
  ),
  defineFixture(
    "ws_unsubscribe_stream.json",
    "ws-unsubscribe",
    decodeUnsubscribeStreamFrame,
    encodeUnsubscribeStreamFrame,
    (root) => {
      addUnknownField(root);
    },
  ),
];

describe("canonical fixtures", () => {
  test("cover all 23 fixture files and every contract category", () => {
    const names = FIXTURES.map((fixture) => fixture.name).sort();
    expect(names).toEqual([
      "card.json",
      "card_action.json",
      "card_created_event.json",
      "card_effect.json",
      "card_note.json",
      "card_revision.json",
      "card_snapshot.json",
      "command.json",
      "command_response.json",
      "error.json",
      "error_without_request_id.json",
      "events.json",
      "hub_name_set_event.json",
      "meta.json",
      "snapshot.json",
      "ws_error.json",
      "ws_event.json",
      "ws_hello.json",
      "ws_resync_required.json",
      "ws_stream.json",
      "ws_subscribe_stream.json",
      "ws_unsubscribe_stream.json",
      "ws_welcome.json",
    ]);

    const categories = FIXTURES.map((fixture) => fixture.category).sort();
    expect(categories).toEqual([
      "card",
      "card",
      "card-action",
      "card-effect",
      "card-revision",
      "card-snapshot",
      "command",
      "command-result",
      "error",
      "error",
      "event",
      "event",
      "events",
      "meta",
      "snapshot",
      "ws-error",
      "ws-event",
      "ws-hello",
      "ws-resync",
      "ws-stream",
      "ws-subscribe",
      "ws-unsubscribe",
      "ws-welcome",
    ]);
  });

  for (const fixture of FIXTURES) {
    test(`${fixture.name} round-trips byte-identically through generated decoders/encoders`, async () => {
      const raw = await readFixture(fixture.name);
      expect(raw.endsWith("\n")).toBe(true);
      expect(raw.slice(0, -1).includes("\n")).toBe(false);
      expect(raw).toBe(`${JSON.stringify(JSON.parse(raw))}\n`);

      const parsed = JSON.parse(raw) as unknown;
      const decoded = fixture.decode(raw);
      expect(decoded).toEqual(parsed);
      expect(fixture.decode(parsed)).toEqual(decoded);

      expect(fixture.roundTrip(raw)).toBe(raw);
      expect(fixture.roundTrip(parsed)).toBe(raw);
      expect(fixture.decode(fixture.roundTrip(raw))).toEqual(decoded);
    });

    test(`${fixture.name} ignores unknown top-level and nested fields`, async () => {
      const raw = await readFixture(fixture.name);
      const mutated = JSON.parse(raw) as Record<string, unknown>;
      fixture.mutate(mutated);
      const mutatedJson = JSON.stringify(mutated);
      expect(mutatedJson).not.toBe(raw.trimEnd());

      const decoded = fixture.decode(mutated);
      expect(decoded).toEqual(JSON.parse(raw));

      expect(fixture.roundTrip(mutated)).toBe(raw);
      expect(fixture.roundTrip(mutatedJson)).toBe(raw);
    });
  }
});
