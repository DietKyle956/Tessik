import { describe, expect, test } from "bun:test";
import {
  ActorKind,
  ClientFrameKind,
  ErrorCode,
  ResyncReason,
  ServerFrameKind,
  StreamTopicKind,
} from "./generated";
import type {
  CommandRequest,
  CommandResponse,
  ErrorEnvelope,
  ErrorFrame,
  EventFrame,
  EventsResponse,
  HelloFrame,
  HubNameSetEvent,
  MetaResponse,
  ResyncRequiredFrame,
  Snapshot,
  StreamFrame,
  SubscribeStreamFrame,
  UnsubscribeStreamFrame,
  WelcomeFrame,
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
      [ErrorCode.UnsupportedTopic, "unsupported_topic"],
      [ErrorCode.SubscriptionLimit, "subscription_limit"],
      [ErrorCode.Internal, "internal"],
    ];

    for (const [code, wire] of wireValues) {
      expect(code).toBe(wire);
    }
  });

  test("ResyncReason wire values match the contract", () => {
    const wireValues: ReadonlyArray<readonly [ResyncReason, string]> = [
      [ResyncReason.RecordMismatch, "record_mismatch"],
      [ResyncReason.InvalidCursor, "invalid_cursor"],
      [ResyncReason.CursorOutOfRange, "cursor_out_of_range"],
      [ResyncReason.GapDetected, "gap_detected"],
    ];

    for (const [reason, wire] of wireValues) {
      expect(reason).toBe(wire);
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

  test("command.json round-trips as CommandRequest", async () => {
    const raw = await Bun.file(
      new URL("../../../../contract/fixtures/command.json", import.meta.url),
    ).text();
    const parsed = JSON.parse(raw) as CommandRequest;
    const expected: CommandRequest = {
      command: {
        content: { hubName: "Studio" },
        type: "set_hub_name",
      },
      commandId: "0190d8f0-0000-7000-8000-000000000000",
    };

    expect(raw.endsWith("\n")).toBe(true);
    expect(raw.trimEnd()).not.toContain("\n");
    expect(parsed).toEqual(expected);
    expect(parsed.commandId).toBe("0190d8f0-0000-7000-8000-000000000000");
    expect(parsed.command.type).toBe("set_hub_name");
    expect(parsed.command.content.hubName).toBe("Studio");
    expect(JSON.stringify(parsed)).toBe(raw.trimEnd());
    expect(JSON.stringify(expected)).toBe(raw.trimEnd());
    expect(raw).toBe(`${JSON.stringify(expected)}\n`);
  });

  test("command_response.json round-trips as CommandResponse", async () => {
    const raw = await Bun.file(
      new URL(
        "../../../../contract/fixtures/command_response.json",
        import.meta.url,
      ),
    ).text();
    const parsed = JSON.parse(raw) as CommandResponse;
    const expected: CommandResponse = {
      commandId: "0190d8f0-0000-7000-8000-000000000000",
      result: {
        content: { hubName: "Studio" },
        type: "hub_name_set",
      },
    };

    expect(raw.endsWith("\n")).toBe(true);
    expect(raw.trimEnd()).not.toContain("\n");
    expect(parsed).toEqual(expected);
    expect(parsed.commandId).toBe("0190d8f0-0000-7000-8000-000000000000");
    expect(parsed.result.type).toBe("hub_name_set");
    expect(parsed.result.content.hubName).toBe("Studio");
    expect(JSON.stringify(parsed)).toBe(raw.trimEnd());
    expect(JSON.stringify(expected)).toBe(raw.trimEnd());
    expect(raw).toBe(`${JSON.stringify(expected)}\n`);
  });

  test("hub_name_set_event.json round-trips as HubNameSetEvent", async () => {
    const raw = await Bun.file(
      new URL(
        "../../../../contract/fixtures/hub_name_set_event.json",
        import.meta.url,
      ),
    ).text();
    const parsed = JSON.parse(raw) as HubNameSetEvent;
    const expected: HubNameSetEvent = {
      actor: { kind: ActorKind.Host },
      createdAt: "2026-12-16T16:50:20.617Z",
      payload: { hubName: "Studio" },
      refs: {
        cardId: null,
        droneId: null,
        projectId: null,
        sessionId: null,
        taskId: null,
      },
      seq: 1,
      type: "hub_name_set",
    };

    expect(raw.endsWith("\n")).toBe(true);
    expect(raw.trimEnd()).not.toContain("\n");
    expect(parsed).toEqual(expected);
    expect(parsed.seq).toBe(1);
    expect(parsed.type).toBe("hub_name_set");
    expect(parsed.actor.kind).toBe(ActorKind.Host);
    expect(parsed.createdAt).toBe("2026-12-16T16:50:20.617Z");
    expect(parsed.refs.projectId).toBeNull();
    expect(parsed.refs.taskId).toBeNull();
    expect(parsed.refs.droneId).toBeNull();
    expect(parsed.refs.cardId).toBeNull();
    expect(parsed.refs.sessionId).toBeNull();
    expect(parsed.payload.hubName).toBe("Studio");
    expect(JSON.stringify(parsed)).toBe(raw.trimEnd());
    expect(JSON.stringify(expected)).toBe(raw.trimEnd());
    expect(raw).toBe(`${JSON.stringify(expected)}\n`);
  });

  test("ws_hello.json round-trips as HelloFrame", async () => {
    const raw = await Bun.file(
      new URL("../../../../contract/fixtures/ws_hello.json", import.meta.url),
    ).text();
    const parsed = JSON.parse(raw) as HelloFrame;
    const expected: HelloFrame = {
      afterSeq: 1234,
      kind: ClientFrameKind.Hello,
      protocolVersion: "1.0.0",
      recordId: "0190d8f0-0000-7000-8000-000000000000",
    };

    expect(raw.endsWith("\n")).toBe(true);
    expect(raw.trimEnd()).not.toContain("\n");
    expect(parsed).toEqual(expected);
    expect(parsed.afterSeq).toBe(1234);
    expect(parsed.kind).toBe("hello");
    expect(parsed.protocolVersion).toBe("1.0.0");
    expect(parsed.recordId).toBe("0190d8f0-0000-7000-8000-000000000000");
    expect(JSON.stringify(parsed)).toBe(raw.trimEnd());
    expect(JSON.stringify(expected)).toBe(raw.trimEnd());
    expect(raw).toBe(`${JSON.stringify(expected)}\n`);
  });

  test("ws_welcome.json round-trips as WelcomeFrame", async () => {
    const raw = await Bun.file(
      new URL("../../../../contract/fixtures/ws_welcome.json", import.meta.url),
    ).text();
    const parsed = JSON.parse(raw) as WelcomeFrame;
    const expected: WelcomeFrame = {
      kind: ServerFrameKind.Welcome,
      protocolVersion: "1.0.0",
      recordId: "0190d8f0-0000-7000-8000-000000000000",
      seq: 1234,
    };

    expect(raw.endsWith("\n")).toBe(true);
    expect(raw.trimEnd()).not.toContain("\n");
    expect(parsed).toEqual(expected);
    expect(parsed.kind).toBe("welcome");
    expect(parsed.protocolVersion).toBe("1.0.0");
    expect(parsed.recordId).toBe("0190d8f0-0000-7000-8000-000000000000");
    expect(parsed.seq).toBe(1234);
    expect(JSON.stringify(parsed)).toBe(raw.trimEnd());
    expect(JSON.stringify(expected)).toBe(raw.trimEnd());
    expect(raw).toBe(`${JSON.stringify(expected)}\n`);
  });

  test("ws_event.json round-trips as EventFrame", async () => {
    const raw = await Bun.file(
      new URL("../../../../contract/fixtures/ws_event.json", import.meta.url),
    ).text();
    const parsed = JSON.parse(raw) as EventFrame;
    const expected: EventFrame = {
      event: {
        actor: { kind: ActorKind.Host },
        createdAt: "2026-12-16T16:50:20.617Z",
        payload: {},
        refs: {
          cardId: "0190d8f0-0000-7000-8000-000000000006",
          droneId: "0190d8f0-0000-7000-8000-000000000005",
          projectId: "0190d8f0-0000-7000-8000-000000000003",
          sessionId: "0190d8f0-0000-7000-8000-000000000002",
          taskId: "0190d8f0-0000-7000-8000-000000000004",
        },
        seq: 1235,
        type: "example_event",
      },
      kind: ServerFrameKind.Event,
    };

    expect(raw.endsWith("\n")).toBe(true);
    expect(raw.trimEnd()).not.toContain("\n");
    expect(parsed).toEqual(expected);
    expect(parsed.kind).toBe("event");
    expect(parsed.event.seq).toBe(1235);
    expect(parsed.event.type).toBe("example_event");
    expect(parsed.event.actor.kind).toBe(ActorKind.Host);
    expect(parsed.event.createdAt).toBe("2026-12-16T16:50:20.617Z");
    expect(parsed.event.payload).toEqual({});
    expect(parsed.event.refs.cardId).toBe(
      "0190d8f0-0000-7000-8000-000000000006",
    );
    expect(parsed.event.refs.droneId).toBe(
      "0190d8f0-0000-7000-8000-000000000005",
    );
    expect(parsed.event.refs.projectId).toBe(
      "0190d8f0-0000-7000-8000-000000000003",
    );
    expect(parsed.event.refs.sessionId).toBe(
      "0190d8f0-0000-7000-8000-000000000002",
    );
    expect(parsed.event.refs.taskId).toBe(
      "0190d8f0-0000-7000-8000-000000000004",
    );
    expect(JSON.stringify(parsed)).toBe(raw.trimEnd());
    expect(JSON.stringify(expected)).toBe(raw.trimEnd());
    expect(raw).toBe(`${JSON.stringify(expected)}\n`);
  });

  test("ws_error.json round-trips as ErrorFrame", async () => {
    const raw = await Bun.file(
      new URL("../../../../contract/fixtures/ws_error.json", import.meta.url),
    ).text();
    const parsed = JSON.parse(raw) as ErrorFrame;
    const expected: ErrorFrame = {
      error: {
        code: ErrorCode.ProtocolIncompatible,
        message: "protocol version incompatible",
        requestId: "0190d8f0-0000-7000-8000-000000000000",
        retryable: false,
      },
      kind: ServerFrameKind.Error,
    };

    expect(raw.endsWith("\n")).toBe(true);
    expect(raw.trimEnd()).not.toContain("\n");
    expect(parsed).toEqual(expected);
    expect(parsed.kind).toBe("error");
    expect(parsed.error.code).toBe("protocol_incompatible");
    expect(parsed.error.message).toBe("protocol version incompatible");
    expect(parsed.error.requestId).toBe(
      "0190d8f0-0000-7000-8000-000000000000",
    );
    expect(parsed.error.retryable).toBe(false);
    expect(JSON.stringify(parsed)).toBe(raw.trimEnd());
    expect(JSON.stringify(expected)).toBe(raw.trimEnd());
    expect(raw).toBe(`${JSON.stringify(expected)}\n`);
  });

  test("ws_resync_required.json round-trips as ResyncRequiredFrame", async () => {
    const raw = await Bun.file(
      new URL(
        "../../../../contract/fixtures/ws_resync_required.json",
        import.meta.url,
      ),
    ).text();
    const parsed = JSON.parse(raw) as ResyncRequiredFrame;
    const expected: ResyncRequiredFrame = {
      kind: ServerFrameKind.ResyncRequired,
      reason: ResyncReason.RecordMismatch,
    };

    expect(raw.endsWith("\n")).toBe(true);
    expect(raw.trimEnd()).not.toContain("\n");
    expect(parsed).toEqual(expected);
    expect(parsed.kind).toBe("resync_required");
    expect(parsed.reason).toBe("record_mismatch");
    expect(JSON.stringify(parsed)).toBe(raw.trimEnd());
    expect(JSON.stringify(expected)).toBe(raw.trimEnd());
    expect(raw).toBe(`${JSON.stringify(expected)}\n`);
  });

  test("ws_subscribe_stream.json round-trips as SubscribeStreamFrame", async () => {
    const raw = await Bun.file(
      new URL(
        "../../../../contract/fixtures/ws_subscribe_stream.json",
        import.meta.url,
      ),
    ).text();
    const parsed = JSON.parse(raw) as SubscribeStreamFrame;
    const expected: SubscribeStreamFrame = {
      kind: ClientFrameKind.SubscribeStream,
      streamId: "0190d8f0-0000-7000-8000-000000000001",
      topic: {
        kind: StreamTopicKind.Session,
        sessionId: "0190d8f0-0000-7000-8000-000000000002",
      },
    };

    expect(raw.endsWith("\n")).toBe(true);
    expect(raw.trimEnd()).not.toContain("\n");
    expect(parsed).toEqual(expected);
    expect(parsed.kind).toBe("subscribe_stream");
    expect(parsed.streamId).toBe("0190d8f0-0000-7000-8000-000000000001");
    expect(parsed.topic.kind).toBe("session");
    expect(parsed.topic.sessionId).toBe(
      "0190d8f0-0000-7000-8000-000000000002",
    );
    expect(JSON.stringify(parsed)).toBe(raw.trimEnd());
    expect(JSON.stringify(expected)).toBe(raw.trimEnd());
    expect(raw).toBe(`${JSON.stringify(expected)}\n`);
  });

  test("ws_unsubscribe_stream.json round-trips as UnsubscribeStreamFrame", async () => {
    const raw = await Bun.file(
      new URL(
        "../../../../contract/fixtures/ws_unsubscribe_stream.json",
        import.meta.url,
      ),
    ).text();
    const parsed = JSON.parse(raw) as UnsubscribeStreamFrame;
    const expected: UnsubscribeStreamFrame = {
      kind: ClientFrameKind.UnsubscribeStream,
      streamId: "0190d8f0-0000-7000-8000-000000000001",
    };

    expect(raw.endsWith("\n")).toBe(true);
    expect(raw.trimEnd()).not.toContain("\n");
    expect(parsed).toEqual(expected);
    expect(parsed.kind).toBe("unsubscribe_stream");
    expect(parsed.streamId).toBe("0190d8f0-0000-7000-8000-000000000001");
    expect(JSON.stringify(parsed)).toBe(raw.trimEnd());
    expect(JSON.stringify(expected)).toBe(raw.trimEnd());
    expect(raw).toBe(`${JSON.stringify(expected)}\n`);
  });

  test("ws_stream.json round-trips as StreamFrame", async () => {
    const raw = await Bun.file(
      new URL("../../../../contract/fixtures/ws_stream.json", import.meta.url),
    ).text();
    const parsed = JSON.parse(raw) as StreamFrame;
    const expected: StreamFrame = {
      kind: ServerFrameKind.Stream,
      payload: {},
      streamId: "0190d8f0-0000-7000-8000-000000000001",
      streamSeq: 1,
    };

    expect(raw.endsWith("\n")).toBe(true);
    expect(raw.trimEnd()).not.toContain("\n");
    expect(parsed).toEqual(expected);
    expect(parsed.kind).toBe("stream");
    expect(parsed.payload).toEqual({});
    expect(parsed.streamId).toBe("0190d8f0-0000-7000-8000-000000000001");
    expect(parsed.streamSeq).toBe(1);
    expect(JSON.stringify(parsed)).toBe(raw.trimEnd());
    expect(JSON.stringify(expected)).toBe(raw.trimEnd());
    expect(raw).toBe(`${JSON.stringify(expected)}\n`);
  });
});
