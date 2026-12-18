import { describe, expect, test } from "bun:test";
import { ActorKind, ErrorCode } from "./generated";
import type {
  ErrorEnvelope,
  EventsResponse,
  MetaResponse,
  Snapshot,
} from "./generated";

describe("contract fixtures", () => {
  test("meta.json round-trips as MetaResponse", async () => {
    const raw = await Bun.file(
      new URL("../../../../contract/fixtures/meta.json", import.meta.url),
    ).text();
    const parsed = JSON.parse(raw) as MetaResponse;
    const expected: MetaResponse = {
      hubName: "Tessik",
      protocolVersion: "1.0.0",
    };

    expect(raw.endsWith("\n")).toBe(true);
    expect(parsed).toEqual(expected);
    expect(parsed.protocolVersion).toBe("1.0.0");
    expect(JSON.stringify(parsed)).toBe(raw.trimEnd());
    expect(JSON.stringify(expected)).toBe(raw.trimEnd());
  });

  test("error.json round-trips as ErrorEnvelope with requestId", async () => {
    const raw = await Bun.file(
      new URL("../../../../contract/fixtures/error.json", import.meta.url),
    ).text();
    const parsed = JSON.parse(raw) as ErrorEnvelope;
    const expected: ErrorEnvelope = {
      error: {
        code: ErrorCode.InvalidCommand,
        message: "command is invalid",
        requestId: "0190d8f0-0000-7000-8000-000000000000",
        retryable: false,
      },
    };

    expect(raw.endsWith("\n")).toBe(true);
    expect(parsed).toEqual(expected);
    expect("requestId" in parsed.error).toBe(true);
    expect(parsed.error.requestId).toBe(
      "0190d8f0-0000-7000-8000-000000000000",
    );
    expect(JSON.stringify(parsed)).toBe(raw.trimEnd());
    expect(JSON.stringify(expected)).toBe(raw.trimEnd());
  });

  test("error_without_request_id.json round-trips as ErrorEnvelope without requestId", async () => {
    const raw = await Bun.file(
      new URL(
        "../../../../contract/fixtures/error_without_request_id.json",
        import.meta.url,
      ),
    ).text();
    const parsed = JSON.parse(raw) as ErrorEnvelope;
    const expected: ErrorEnvelope = {
      error: {
        code: ErrorCode.RateLimited,
        message: "too many requests",
        retryable: true,
      },
    };

    expect(raw.endsWith("\n")).toBe(true);
    expect(parsed).toEqual(expected);
    expect("requestId" in parsed.error).toBe(false);
    expect(JSON.stringify(parsed)).toBe(raw.trimEnd());
    expect(JSON.stringify(parsed)).not.toContain("requestId");
    expect(JSON.stringify(expected)).toBe(raw.trimEnd());
  });

  test("ErrorCode wire values match the contract", () => {
    const wireValues: ReadonlyArray<readonly [ErrorCode, string]> = [
      [ErrorCode.InvalidCommand, "invalid_command"],
      [ErrorCode.Unauthorized, "unauthorized"],
      [ErrorCode.Forbidden, "forbidden"],
      [ErrorCode.NotFound, "not_found"],
      [ErrorCode.Conflict, "conflict"],
      [ErrorCode.ProtocolIncompatible, "protocol_incompatible"],
      [ErrorCode.RateLimited, "rate_limited"],
      [ErrorCode.Internal, "internal"],
    ];

    for (const [code, wire] of wireValues) {
      expect(code).toBe(wire);
    }
  });

  test("snapshot.json round-trips as Snapshot", async () => {
    const raw = await Bun.file(
      new URL("../../../../contract/fixtures/snapshot.json", import.meta.url),
    ).text();
    const parsed = JSON.parse(raw) as Snapshot;
    const expected: Snapshot = {
      cards: [],
      devices: [],
      drones: [],
      hubName: "Tessik",
      projects: [],
      protocolVersion: "1.0.0",
      recordId: "0190d8f0-0000-7000-8000-000000000000",
      seq: 0,
      sessions: [],
      settings: {},
      standingDirections: [],
      tasks: [],
    };

    expect(raw.endsWith("\n")).toBe(true);
    expect(parsed).toEqual(expected);
    expect(parsed.protocolVersion).toBe("1.0.0");
    expect(parsed.recordId).toBe("0190d8f0-0000-7000-8000-000000000000");
    expect(parsed.seq).toBe(0);
    expect(parsed.hubName).toBe("Tessik");
    expect(parsed.projects).toEqual([]);
    expect(parsed.tasks).toEqual([]);
    expect(parsed.drones).toEqual([]);
    expect(parsed.sessions).toEqual([]);
    expect(parsed.cards).toEqual([]);
    expect(parsed.devices).toEqual([]);
    expect(parsed.standingDirections).toEqual([]);
    expect(parsed.settings).toEqual({});
    expect(JSON.stringify(parsed)).toBe(raw.trimEnd());
    expect(JSON.stringify(expected)).toBe(raw.trimEnd());
    expect(raw).toBe(`${JSON.stringify(expected)}\n`);
  });

  test("events.json round-trips as EventsResponse", async () => {
    const raw = await Bun.file(
      new URL("../../../../contract/fixtures/events.json", import.meta.url),
    ).text();
    const parsed = JSON.parse(raw) as EventsResponse;
    const expected: EventsResponse = {
      events: [
        {
          actor: { kind: ActorKind.Host },
          createdAt: "2026-12-16T16:50:20.617Z",
          payload: {},
          refs: {
            cardId: null,
            droneId: null,
            projectId: null,
            sessionId: null,
            taskId: null,
          },
          seq: 1,
          type: "example_event",
        },
      ],
    };

    expect(raw.endsWith("\n")).toBe(true);
    expect(parsed).toEqual(expected);
    expect(parsed.events).toHaveLength(1);
    const event = parsed.events[0];
    expect(event.seq).toBe(1);
    expect(event.type).toBe("example_event");
    expect(event.actor.kind).toBe(ActorKind.Host);
    expect(event.createdAt).toBe("2026-12-16T16:50:20.617Z");
    expect(event.payload).toEqual({});
    expect(event.refs.projectId).toBeNull();
    expect(event.refs.taskId).toBeNull();
    expect(event.refs.droneId).toBeNull();
    expect(event.refs.cardId).toBeNull();
    expect(event.refs.sessionId).toBeNull();
    expect(JSON.stringify(parsed)).toBe(raw.trimEnd());
    expect(JSON.stringify(expected)).toBe(raw.trimEnd());
    expect(raw).toBe(`${JSON.stringify(expected)}\n`);
  });
});
