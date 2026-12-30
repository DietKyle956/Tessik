import { describe, expect, test } from "bun:test";
import {
  decodeCardAnsweredEvent,
  decodeCardCreatedEvent,
  decodeCardReadEvent,
  decodeCardRepliedEvent,
  decodeCardRevisedEvent,
  decodeCardWithdrawnEvent,
  decodeCommand,
  decodeCommandResult,
  decodeErrorBody,
  decodeErrorFrame,
  decodeEventFrame,
  decodeHelloFrame,
  decodeHubNameSetEvent,
  decodeModelRoleChangedEvent,
  decodeProjectCreatedEvent,
  decodeProjectCurvedBindingChangedEvent,
  decodeProjectUpdatedEvent,
  decodeResyncRequiredFrame,
  decodeSessionRenewedEvent,
  decodeStreamFrame,
  decodeTurnCutoffOpenedEvent,
  decodeSubscribeStreamFrame,
  decodeUnsubscribeStreamFrame,
  decodeUsageRecordedEvent,
  decodeWelcomeFrame,
  dispatchClientFrame,
  dispatchCommand,
  dispatchCommandResult,
  dispatchError,
  dispatchEvent,
  dispatchServerFrame,
} from "./generated";

async function readFixture(name: string): Promise<string> {
  return Bun.file(
    new URL(`../../../../contract/fixtures/${name}`, import.meta.url),
  ).text();
}

async function readFixtureObject(
  name: string,
): Promise<Record<string, unknown>> {
  return JSON.parse(await readFixture(name)) as Record<string, unknown>;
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

function expectKind<T extends { kind: string }, K extends T["kind"]>(
  outcome: T,
  kind: K,
): Extract<T, { kind: K }> {
  expect(outcome.kind).toBe(kind);
  if (outcome.kind !== kind) {
    throw new Error(`expected outcome kind ${kind}, got ${outcome.kind}`);
  }
  return outcome as Extract<T, { kind: K }>;
}

describe("server frame dispatch", () => {
  test("welcome fixture dispatches to typed welcome frame", async () => {
    const raw = await readFixture("ws_welcome.json");
    const outcome = expectKind(dispatchServerFrame(raw), "welcome");
    expect(outcome.frame).toEqual(decodeWelcomeFrame(raw));
    expect(outcome.frame.kind).toBe("welcome");
    expect(outcome.frame.protocolVersion).toBe("1.0.0");
    expect(outcome.frame.recordId).toBe(
      "0190d8f0-0000-7000-8000-000000000000",
    );
    expect(outcome.frame.seq).toBe(1234);
  });

  test("ws_error fixture dispatches to typed error frame", async () => {
    const raw = await readFixture("ws_error.json");
    const outcome = expectKind(dispatchServerFrame(raw), "error");
    expect(outcome.frame).toEqual(decodeErrorFrame(raw));
    expect(outcome.frame.kind).toBe("error");
    expect(outcome.frame.error.code).toBe("protocol_incompatible");
    expect(outcome.frame.error.message).toBe("protocol version incompatible");
    expect(outcome.frame.error.requestId).toBe(
      "0190d8f0-0000-7000-8000-000000000000",
    );
    expect(outcome.frame.error.retryable).toBe(false);
  });

  test("ws_resync_required fixture dispatches to typed resync frame", async () => {
    const raw = await readFixture("ws_resync_required.json");
    const outcome = expectKind(dispatchServerFrame(raw), "resync_required");
    expect(outcome.frame).toEqual(decodeResyncRequiredFrame(raw));
    expect(outcome.frame.kind).toBe("resync_required");
    expect(outcome.frame.reason).toBe("record_mismatch");
  });

  test("ws_stream fixture dispatches to typed stream frame", async () => {
    const raw = await readFixture("ws_stream.json");
    const outcome = expectKind(dispatchServerFrame(raw), "stream");
    expect(outcome.frame).toEqual(decodeStreamFrame(raw));
    expect(outcome.frame.kind).toBe("stream");
    expect(outcome.frame.streamId).toBe(
      "0190d8f0-0000-7000-8000-000000000001",
    );
    expect(outcome.frame.streamSeq).toBe(1);
    expect(outcome.frame.payload).toEqual({});
  });

  test("event frame wrapping hub_name_set fixture dispatches to typed event", async () => {
    const event = await readFixtureObject("hub_name_set_event.json");
    const frameInput = { kind: "event", event };
    const outcome = expectKind(dispatchServerFrame(frameInput), "event");
    expect(outcome.frame).toEqual(decodeEventFrame(frameInput));
    expect(outcome.frame.kind).toBe("event");

    const eventOutcome = expectKind(outcome.event, "event");
    expect(eventOutcome.eventType).toBe("hub_name_set");
    expect(eventOutcome.event).toEqual(decodeHubNameSetEvent(event));
    expect(eventOutcome.event.seq).toBe(1);
    expect(eventOutcome.event.type).toBe("hub_name_set");
    expect(eventOutcome.event.actor.kind).toBe("host");
    expect(eventOutcome.event.createdAt).toBe("2026-12-16T16:50:20.617Z");
    expect(eventOutcome.event.payload.hubName).toBe("Studio");
  });

  test("event frame wrapping model_role_changed fixture dispatches to typed event", async () => {
    const event = await readFixtureObject("model_role_changed_event.json");
    const frameInput = { kind: "event", event };
    const outcome = expectKind(dispatchServerFrame(frameInput), "event");
    expect(outcome.frame).toEqual(decodeEventFrame(frameInput));
    expect(outcome.frame.kind).toBe("event");

    const eventOutcome = expectKind(outcome.event, "event");
    expect(eventOutcome.eventType).toBe("model_role_changed");
    expect(eventOutcome.event).toEqual(decodeModelRoleChangedEvent(event));
    expect(eventOutcome.event.seq).toBe(1);
    expect(eventOutcome.event.payload.role).toBe("special_circumstances");
    expect(eventOutcome.event.payload.provider).toBe("zai");
    expect(eventOutcome.event.payload.modelId).toBe("glm-5.3-flashx");
    expect(eventOutcome.event.payload.thinkingLevel).toBe("high");
  });

  test("event frame wrapping project_created fixture dispatches to typed event", async () => {
    const event = await readFixtureObject("project_created_event.json");
    const frameInput = { kind: "event", event };
    const outcome = expectKind(dispatchServerFrame(frameInput), "event");
    expect(outcome.frame).toEqual(decodeEventFrame(frameInput));
    expect(outcome.frame.kind).toBe("event");

    const eventOutcome = expectKind(outcome.event, "event");
    expect(eventOutcome.eventType).toBe("project_created");
    expect(eventOutcome.event).toEqual(decodeProjectCreatedEvent(event));
    expect(eventOutcome.event.seq).toBe(7);
    expect(eventOutcome.event.payload.key).toBe("ACME");
    expect(eventOutcome.event.refs.projectId).toBe(
      "0190d8f0-0000-7000-8000-000000000003",
    );
  });

  test("event frame wrapping project_updated fixture dispatches to typed event", async () => {
    const event = await readFixtureObject("project_updated_event.json");
    const frameInput = { kind: "event", event };
    const outcome = expectKind(dispatchServerFrame(frameInput), "event");
    expect(outcome.frame).toEqual(decodeEventFrame(frameInput));
    expect(outcome.frame.kind).toBe("event");

    const eventOutcome = expectKind(outcome.event, "event");
    expect(eventOutcome.eventType).toBe("project_updated");
    expect(eventOutcome.event).toEqual(decodeProjectUpdatedEvent(event));
    expect(eventOutcome.event.seq).toBe(8);
    expect(eventOutcome.event.payload.name).toBe("Acme Refined");
  });

  test("event frame wrapping project_curved_binding_changed fixture dispatches to typed event", async () => {
    const event = await readFixtureObject(
      "project_curved_binding_changed_event.json",
    );
    const frameInput = { kind: "event", event };
    const outcome = expectKind(dispatchServerFrame(frameInput), "event");
    expect(outcome.frame).toEqual(decodeEventFrame(frameInput));
    expect(outcome.frame.kind).toBe("event");

    const eventOutcome = expectKind(outcome.event, "event");
    expect(eventOutcome.eventType).toBe("project_curved_binding_changed");
    expect(eventOutcome.event).toEqual(
      decodeProjectCurvedBindingChangedEvent(event),
    );
    expect(eventOutcome.event.seq).toBe(9);
    expect(eventOutcome.event.payload.curvedProjectKey).toBe("TES");
  });

  test("event frame wrapping session_renewed fixture dispatches to typed event", async () => {
    const event = await readFixtureObject("session_renewed_event.json");
    const frameInput = { kind: "event", event };
    const outcome = expectKind(dispatchServerFrame(frameInput), "event");
    expect(outcome.frame).toEqual(decodeEventFrame(frameInput));
    expect(outcome.frame.kind).toBe("event");

    const eventOutcome = expectKind(outcome.event, "event");
    expect(eventOutcome.eventType).toBe("session_renewed");
    expect(eventOutcome.event).toEqual(decodeSessionRenewedEvent(event));
    expect(eventOutcome.event.seq).toBe(6);
    expect(eventOutcome.event.type).toBe("session_renewed");
    expect(eventOutcome.event.payload.reason).toBe("file_missing");
  });

  test("event frame wrapping session_renewed resume failure fixture dispatches to typed event", async () => {
    const event = await readFixtureObject("session_renewed_resume_failure_event.json");
    const frameInput = { kind: "event", event };
    const outcome = expectKind(dispatchServerFrame(frameInput), "event");
    expect(outcome.frame).toEqual(decodeEventFrame(frameInput));
    expect(outcome.frame.kind).toBe("event");

    const eventOutcome = expectKind(outcome.event, "event");
    expect(eventOutcome.eventType).toBe("session_renewed");
    expect(eventOutcome.event).toEqual(decodeSessionRenewedEvent(event));
    expect(eventOutcome.event.seq).toBe(7);
    expect(eventOutcome.event.type).toBe("session_renewed");
    expect(eventOutcome.event.payload.reason).toBe("file_corrupt");
    expect(eventOutcome.event.payload.resumeFailure).toBe(
      "reported_file_mismatch",
    );
  });

  test("event frame wrapping card_created fixture dispatches to typed event", async () => {
    const event = await readFixtureObject("card_created_event.json");
    const frameInput = { kind: "event", event };
    const outcome = expectKind(dispatchServerFrame(frameInput), "event");
    expect(outcome.frame).toEqual(decodeEventFrame(frameInput));
    expect(outcome.frame.kind).toBe("event");

    const eventOutcome = expectKind(outcome.event, "event");
    expect(eventOutcome.eventType).toBe("card_created");
    expect(eventOutcome.event).toEqual(decodeCardCreatedEvent(event));
    expect(eventOutcome.event.type).toBe("card_created");
    expect(eventOutcome.event.payload.cardId).toBe(
      "0190d8f0-0000-7000-8000-000000000101",
    );
  });

  test("event frame wrapping card_answered fixture dispatches to typed event", async () => {
    const event = await readFixtureObject("card_answered_event.json");
    const frameInput = { kind: "event", event };
    const outcome = expectKind(dispatchServerFrame(frameInput), "event");
    expect(outcome.frame).toEqual(decodeEventFrame(frameInput));
    expect(outcome.frame.kind).toBe("event");

    const eventOutcome = expectKind(outcome.event, "event");
    expect(eventOutcome.eventType).toBe("card_answered");
    expect(eventOutcome.event).toEqual(decodeCardAnsweredEvent(event));
    expect(eventOutcome.event.type).toBe("card_answered");
    expect(eventOutcome.event.payload.resolutionId).toBe(
      "0190d8f0-0000-7000-8000-000000000103",
    );
  });

  test("event frame wrapping card_revised fixture dispatches to typed event", async () => {
    const event = await readFixtureObject("card_revised_event.json");
    const frameInput = { kind: "event", event };
    const outcome = expectKind(dispatchServerFrame(frameInput), "event");
    expect(outcome.frame).toEqual(decodeEventFrame(frameInput));
    expect(outcome.frame.kind).toBe("event");

    const eventOutcome = expectKind(outcome.event, "event");
    expect(eventOutcome.eventType).toBe("card_revised");
    expect(eventOutcome.event).toEqual(decodeCardRevisedEvent(event));
    expect(eventOutcome.event.type).toBe("card_revised");
    expect(eventOutcome.event.payload.status).toBe("open");
  });

  test("event frame wrapping card_replied fixture dispatches to typed event", async () => {
    const event = await readFixtureObject("card_replied_event.json");
    const frameInput = { kind: "event", event };
    const outcome = expectKind(dispatchServerFrame(frameInput), "event");
    expect(outcome.frame).toEqual(decodeEventFrame(frameInput));
    expect(outcome.frame.kind).toBe("event");

    const eventOutcome = expectKind(outcome.event, "event");
    expect(eventOutcome.eventType).toBe("card_replied");
    expect(eventOutcome.event).toEqual(decodeCardRepliedEvent(event));
    expect(eventOutcome.event.type).toBe("card_replied");
    expect(eventOutcome.event.payload.messageId).toBe(
      "0190d8f0-0000-7000-8000-000000000104",
    );
    expect(eventOutcome.event.payload.status).toBe("open");
  });

  test("event frame wrapping card_read fixture dispatches to typed event", async () => {
    const event = await readFixtureObject("card_read_event.json");
    const frameInput = { kind: "event", event };
    const outcome = expectKind(dispatchServerFrame(frameInput), "event");
    expect(outcome.frame).toEqual(decodeEventFrame(frameInput));
    expect(outcome.frame.kind).toBe("event");

    const eventOutcome = expectKind(outcome.event, "event");
    expect(eventOutcome.eventType).toBe("card_read");
    expect(eventOutcome.event).toEqual(decodeCardReadEvent(event));
    expect(eventOutcome.event.type).toBe("card_read");
    expect(eventOutcome.event.payload.cardId).toBe(
      "0190d8f0-0000-7000-8000-000000000101",
    );
    expect(eventOutcome.event.payload.status).toBe("open");
  });

  test("event frame wrapping card_withdrawn fixture dispatches to typed event", async () => {
    const event = await readFixtureObject("card_withdrawn_event.json");
    const frameInput = { kind: "event", event };
    const outcome = expectKind(dispatchServerFrame(frameInput), "event");
    expect(outcome.frame).toEqual(decodeEventFrame(frameInput));
    expect(outcome.frame.kind).toBe("event");

    const eventOutcome = expectKind(outcome.event, "event");
    expect(eventOutcome.eventType).toBe("card_withdrawn");
    expect(eventOutcome.event).toEqual(decodeCardWithdrawnEvent(event));
    expect(eventOutcome.event.type).toBe("card_withdrawn");
    expect(eventOutcome.event.payload.status).toBe("withdrawn");
  });

  test("ws_event fixture with unknown example_event requests snapshot resync", async () => {
    const raw = await readFixture("ws_event.json");
    const outcome = expectKind(dispatchServerFrame(raw), "snapshot_resync");
    expect(outcome.reason).toBe("unknown_event_type:example_event");
  });

  test("error frame with unknown error code falls back to generic error", () => {
    const outcome = expectKind(
      dispatchServerFrame({
        kind: "error",
        error: {
          code: "future_error_code",
          message: "future failure",
          requestId: "req-future",
          retryable: true,
        },
      }),
      "generic_error",
    );
    expect(outcome.error).toEqual({
      code: "future_error_code",
      message: "future failure",
      requestId: "req-future",
      retryable: true,
    });
  });

  const malformedServerFrames: ReadonlyArray<{
    label: string;
    input: unknown;
    reason: string;
  }> = [
    {
      label: "unknown server frame kind",
      input: { kind: "mystery_frame" },
      reason: "unknown_server_frame_kind:mystery_frame",
    },
    {
      label: "missing server frame kind",
      input: { seq: 1 },
      reason: "missing_or_invalid_server_frame_kind",
    },
    {
      label: "welcome frame missing recordId",
      input: { kind: "welcome", protocolVersion: "1.0.0", seq: 1 },
      reason: "frame_decode_failed",
    },
    {
      label: "welcome frame wrong seq type",
      input: {
        kind: "welcome",
        protocolVersion: "1.0.0",
        recordId: "0190d8f0-0000-7000-8000-000000000000",
        seq: "1234",
      },
      reason: "frame_decode_failed",
    },
    {
      label: "resync_required frame with unknown reason",
      input: { kind: "resync_required", reason: "future_reason" },
      reason: "frame_decode_failed",
    },
    {
      label: "stream frame missing streamId",
      input: { kind: "stream", payload: {}, streamSeq: 1 },
      reason: "frame_decode_failed",
    },
    {
      label: "error frame with malformed known error body",
      input: {
        kind: "error",
        error: { code: "invalid_command", retryable: false },
      },
      reason: "error_body_decode_failed",
    },
    {
      label: "event frame missing event",
      input: { kind: "event" },
      reason: "invalid_event",
    },
    {
      label: "event frame with known type and malformed payload",
      input: {
        kind: "event",
        event: {
          seq: 1,
          type: "hub_name_set",
          actor: { kind: "host" },
          createdAt: "2026-12-16T16:50:20.617Z",
          refs: {},
          payload: {},
        },
      },
      reason: "event_payload_decode_failed",
    },
    {
      label: "malformed server frame JSON",
      input: "{not json",
      reason: "invalid_frame_json",
    },
    {
      label: "non-object server frame",
      input: [],
      reason: "invalid_frame",
    },
  ];

  for (const scenario of malformedServerFrames) {
    test(`${scenario.label} requests snapshot resync`, () => {
      const outcome = expectKind(
        dispatchServerFrame(scenario.input),
        "snapshot_resync",
      );
      expect(outcome.reason).toContain(scenario.reason);
    });
  }
});

describe("event dispatch", () => {
  test("hub_name_set_event fixture dispatches as typed hub_name_set event", async () => {
    const raw = await readFixture("hub_name_set_event.json");
    const outcome = expectKind(dispatchEvent(raw), "event");
    expect(outcome.eventType).toBe("hub_name_set");
    expect(outcome.event).toEqual(decodeHubNameSetEvent(raw));
    expect(outcome.event.payload.hubName).toBe("Studio");
  });

  test("model_role_changed_event fixture dispatches as typed model_role_changed event", async () => {
    const raw = await readFixture("model_role_changed_event.json");
    const outcome = expectKind(dispatchEvent(raw), "event");
    expect(outcome.eventType).toBe("model_role_changed");
    expect(outcome.event).toEqual(decodeModelRoleChangedEvent(raw));
    expect(outcome.event.seq).toBe(1);
    expect(outcome.event.type).toBe("model_role_changed");
    expect(outcome.event.actor.kind).toBe("host");
    expect(outcome.event.createdAt).toBe("2026-12-16T16:50:20.617Z");
    expect(outcome.event.payload).toEqual({
      role: "special_circumstances",
      provider: "zai",
      modelId: "glm-5.3-flashx",
      thinkingLevel: "high",
    });
  });

  test("model_role_changed_cleared_event fixture dispatches as typed cleared event", async () => {
    const raw = await readFixture("model_role_changed_cleared_event.json");
    const outcome = expectKind(dispatchEvent(raw), "event");
    expect(outcome.eventType).toBe("model_role_changed");
    expect(outcome.event).toEqual(decodeModelRoleChangedEvent(raw));
    expect(outcome.event.seq).toBe(2);
    expect(outcome.event.payload).toEqual({ role: "mind" });
  });

  test("project_created_event fixture dispatches as typed project_created event", async () => {
    const raw = await readFixture("project_created_event.json");
    const outcome = expectKind(dispatchEvent(raw), "event");
    expect(outcome.eventType).toBe("project_created");
    expect(outcome.event).toEqual(decodeProjectCreatedEvent(raw));
    expect(outcome.event.seq).toBe(7);
    expect(outcome.event.type).toBe("project_created");
    expect(outcome.event.actor.kind).toBe("host");
    expect(outcome.event.createdAt).toBe("2026-12-30T09:00:00.000Z");
    expect(outcome.event.refs.projectId).toBe(
      "0190d8f0-0000-7000-8000-000000000003",
    );
    expect(outcome.event.payload).toEqual({
      autonomy: "open_pr",
      key: "ACME",
      kind: "standard",
      name: "Acme Operations",
    });
  });

  test("project_updated_event fixture dispatches as typed project_updated event", async () => {
    const raw = await readFixture("project_updated_event.json");
    const outcome = expectKind(dispatchEvent(raw), "event");
    expect(outcome.eventType).toBe("project_updated");
    expect(outcome.event).toEqual(decodeProjectUpdatedEvent(raw));
    expect(outcome.event.seq).toBe(8);
    expect(outcome.event.refs.projectId).toBe(
      "0190d8f0-0000-7000-8000-000000000003",
    );
    expect(outcome.event.payload).toEqual({
      autonomy: "ask",
      key: "ACME",
      name: "Acme Refined",
    });
  });

  test("project_curved_binding_changed_event fixture dispatches as typed bound event", async () => {
    const raw = await readFixture("project_curved_binding_changed_event.json");
    const outcome = expectKind(dispatchEvent(raw), "event");
    expect(outcome.eventType).toBe("project_curved_binding_changed");
    expect(outcome.event).toEqual(decodeProjectCurvedBindingChangedEvent(raw));
    expect(outcome.event.seq).toBe(9);
    expect(outcome.event.refs.projectId).toBe(
      "0190d8f0-0000-7000-8000-000000000006",
    );
    expect(outcome.event.payload).toEqual({
      curvedBaseUrl: "https://tracker.example.com",
      curvedProjectKey: "TES",
      key: "BETA",
    });
  });

  test("project_curved_binding_cleared_event fixture dispatches as typed cleared event", async () => {
    const raw = await readFixture("project_curved_binding_cleared_event.json");
    const outcome = expectKind(dispatchEvent(raw), "event");
    expect(outcome.eventType).toBe("project_curved_binding_changed");
    expect(outcome.event).toEqual(decodeProjectCurvedBindingChangedEvent(raw));
    expect(outcome.event.seq).toBe(10);
    expect(outcome.event.payload).toEqual({ key: "BETA" });
    expect(outcome.event.payload).not.toHaveProperty("curvedBaseUrl");
    expect(outcome.event.payload).not.toHaveProperty("curvedProjectKey");
  });

  test("project_created event with unknown payload kind requests snapshot resync", async () => {
    const event = await readFixtureObject("project_created_event.json");
    objectAt(event, "payload").kind = "future_kind";
    const outcome = expectKind(dispatchEvent(event), "snapshot_resync");
    expect(outcome.reason).toContain("event_payload_decode_failed");
  });

  test("project_updated event missing payload field requests snapshot resync", async () => {
    const event = await readFixtureObject("project_updated_event.json");
    delete objectAt(event, "payload").name;
    const outcome = expectKind(dispatchEvent(event), "snapshot_resync");
    expect(outcome.reason).toContain("event_payload_decode_failed");
  });

  test("project_curved_binding_cleared event missing payload key requests snapshot resync", async () => {
    const event = await readFixtureObject(
      "project_curved_binding_cleared_event.json",
    );
    delete objectAt(event, "payload").key;
    const outcome = expectKind(dispatchEvent(event), "snapshot_resync");
    expect(outcome.reason).toContain("event_payload_decode_failed");
  });

  test("session_renewed_event fixture dispatches as typed session_renewed event", async () => {
    const raw = await readFixture("session_renewed_event.json");
    const outcome = expectKind(dispatchEvent(raw), "event");
    expect(outcome.eventType).toBe("session_renewed");
    expect(outcome.event).toEqual(decodeSessionRenewedEvent(raw));
    expect(outcome.event.seq).toBe(6);
    expect(outcome.event.type).toBe("session_renewed");
    expect(outcome.event.actor.kind).toBe("host");
    expect(outcome.event.createdAt).toBe("2026-12-16T16:53:00.000Z");
    expect(outcome.event.refs.sessionId).toBe(
      "0190d8f0-0000-7000-8000-000000000802",
    );
    expect(outcome.event.payload.previousSessionId).toBe(
      "0190d8f0-0000-7000-8000-000000000801",
    );
    expect(outcome.event.payload.sessionId).toBe(
      "0190d8f0-0000-7000-8000-000000000802",
    );
    expect(outcome.event.payload.reason).toBe("file_missing");
  });

  test("session_renewed_resume_failure_event fixture dispatches as typed session_renewed event", async () => {
    const raw = await readFixture("session_renewed_resume_failure_event.json");
    const outcome = expectKind(dispatchEvent(raw), "event");
    expect(outcome.eventType).toBe("session_renewed");
    expect(outcome.event).toEqual(decodeSessionRenewedEvent(raw));
    expect(outcome.event.seq).toBe(7);
    expect(outcome.event.payload.reason).toBe("file_corrupt");
    expect(outcome.event.payload.resumeFailure).toBe("reported_file_mismatch");
  });

  test("session_renewed event with unknown payload resumeFailure requests snapshot resync", async () => {
    const event = await readFixtureObject(
      "session_renewed_resume_failure_event.json",
    );
    objectAt(event, "payload").resumeFailure = "future_failure";
    const outcome = expectKind(dispatchEvent(event), "snapshot_resync");
    expect(outcome.reason).toContain("event_payload_decode_failed");
  });

  test("card_created_event fixture dispatches as typed card_created event", async () => {
    const raw = await readFixture("card_created_event.json");
    const outcome = expectKind(dispatchEvent(raw), "event");
    expect(outcome.eventType).toBe("card_created");
    expect(outcome.event).toEqual(decodeCardCreatedEvent(raw));
    expect(outcome.event.seq).toBe(1);
    expect(outcome.event.type).toBe("card_created");
    expect(outcome.event.actor.kind).toBe("host");
    expect(outcome.event.createdAt).toBe("2026-12-16T16:50:20.617Z");
    expect(outcome.event.refs.cardId).toBe(
      "0190d8f0-0000-7000-8000-000000000101",
    );
    expect(outcome.event.payload.cardId).toBe(
      "0190d8f0-0000-7000-8000-000000000101",
    );
    expect(outcome.event.payload.revisionId).toBe(
      "0190d8f0-0000-7000-8000-000000000102",
    );
    expect(outcome.event.payload.title).toBe("Could not reach DeepSeek");
    expect(outcome.event.payload.status).toBe("open");
  });

  test("card_answered_event fixture dispatches as typed card_answered event", async () => {
    const raw = await readFixture("card_answered_event.json");
    const outcome = expectKind(dispatchEvent(raw), "event");
    expect(outcome.eventType).toBe("card_answered");
    expect(outcome.event).toEqual(decodeCardAnsweredEvent(raw));
    expect(outcome.event.seq).toBe(2);
    expect(outcome.event.type).toBe("card_answered");
    expect(outcome.event.actor.kind).toBe("host");
    expect(outcome.event.createdAt).toBe("2026-12-16T16:50:20.617Z");
    expect(outcome.event.refs.cardId).toBe(
      "0190d8f0-0000-7000-8000-000000000101",
    );
    expect(outcome.event.payload.cardId).toBe(
      "0190d8f0-0000-7000-8000-000000000101",
    );
    expect(outcome.event.payload.revisionId).toBe(
      "0190d8f0-0000-7000-8000-000000000102",
    );
    expect(outcome.event.payload.actionId).toBe("action_wait");
    expect(outcome.event.payload.resolutionId).toBe(
      "0190d8f0-0000-7000-8000-000000000103",
    );
    expect(outcome.event.payload.status).toBe("answered");
  });

  test("card_answered event missing payload field requests snapshot resync", async () => {
    const event = await readFixtureObject("card_answered_event.json");
    delete objectAt(event, "payload").resolutionId;
    const outcome = expectKind(dispatchEvent(event), "snapshot_resync");
    expect(outcome.reason).toContain("event_payload_decode_failed");
  });

  test("session_renewed event with unknown payload reason requests snapshot resync", async () => {
    const event = await readFixtureObject("session_renewed_event.json");
    objectAt(event, "payload").reason = "future_reason";
    const outcome = expectKind(dispatchEvent(event), "snapshot_resync");
    expect(outcome.reason).toContain("event_payload_decode_failed");
  });

  test("session_renewed event missing payload field requests snapshot resync", async () => {
    const event = await readFixtureObject("session_renewed_event.json");
    delete objectAt(event, "payload").previousSessionId;
    const outcome = expectKind(dispatchEvent(event), "snapshot_resync");
    expect(outcome.reason).toContain("event_payload_decode_failed");
  });

  test("turn_cutoff_opened_event fixture dispatches as typed cutoff event", async () => {
    const raw = await readFixture("turn_cutoff_opened_event.json");
    const outcome = expectKind(dispatchEvent(raw), "event");
    expect(outcome.eventType).toBe("turn_cutoff_opened");
    expect(outcome.event).toEqual(decodeTurnCutoffOpenedEvent(raw));
    expect(outcome.event.seq).toBe(8);
    expect(outcome.event.payload.kind).toBe("rate_limited");
    expect(outcome.event.payload.status).toBe("open");
    expect(outcome.event.payload.stopReason).toBe("error");
    expect(outcome.event.payload.errorStatus).toBe(429);
    expect(outcome.event.payload.errorId).toBe(524288);
    expect(outcome.event.payload.retryable).toBe(true);
  });

  test("turn_cutoff_opened event with unknown kind requests snapshot resync", async () => {
    const event = await readFixtureObject("turn_cutoff_opened_event.json");
    objectAt(event, "payload").kind = "future_kind";
    const outcome = expectKind(dispatchEvent(event), "snapshot_resync");
    expect(outcome.reason).toContain("event_payload_decode_failed");
  });

  test("usage_recorded_event fixture dispatches as typed usage_recorded event", async () => {
    const raw = await readFixture("usage_recorded_event.json");
    const outcome = expectKind(dispatchEvent(raw), "event");
    expect(outcome.eventType).toBe("usage_recorded");
    expect(outcome.event).toEqual(decodeUsageRecordedEvent(raw));
    expect(outcome.event.seq).toBe(1);
    expect(outcome.event.type).toBe("usage_recorded");
    expect(outcome.event.actor.kind).toBe("host");
    expect(outcome.event.createdAt).toBe("2026-12-16T16:54:00.000Z");
    expect(outcome.event.refs.sessionId).toBe(
      "0190d8f0-0000-7000-8000-000000000902",
    );
    expect(outcome.event.payload.usageId).toBe(
      "0190d8f0-0000-7000-8000-000000000501",
    );
    expect(outcome.event.payload.role).toBe("drone");
    expect(outcome.event.payload.provider).toBe("deepseek");
    expect(outcome.event.payload.modelId).toBe("deepseek-v4-flash");
    expect(outcome.event.payload.messageId).toBe(
      "0190d8f0-0000-7000-8000-000000000302",
    );
    expect(outcome.event.payload.inputTokens).toBe(1200);
    expect(outcome.event.payload.outputTokens).toBe(340);
    expect(outcome.event.payload.totalTokens).toBe(1690);
    expect(outcome.event.payload.reasoningTokens).toBe(80);
    expect(outcome.event.payload.contextTokens).toBe(2048);
    expect(outcome.event.payload.costTotalUsd).toBe(0.0049);
  });

  test("usage_recorded_event_absent_optional fixture dispatches with absent optionals absent", async () => {
    const raw = await readFixture("usage_recorded_event_absent_optional.json");
    const outcome = expectKind(dispatchEvent(raw), "event");
    expect(outcome.eventType).toBe("usage_recorded");
    expect(outcome.event).toEqual(decodeUsageRecordedEvent(raw));
    expect(outcome.event.seq).toBe(2);
    expect(outcome.event.payload.role).toBe("mind");
    expect(outcome.event.payload.messageId).toBe(
      "0190d8f0-0000-7000-8000-000000000303",
    );
    expect(outcome.event.payload.cacheReadTokens).toBe(0);
    expect(outcome.event.payload.cacheWriteTokens).toBe(0);
    expect(outcome.event.payload).not.toHaveProperty("reasoningTokens");
    expect(outcome.event.payload).not.toHaveProperty("contextTokens");
    expect(outcome.event.payload).not.toHaveProperty("costTotalUsd");
  });

  test("usage_recorded event with unknown payload role requests snapshot resync", async () => {
    const event = await readFixtureObject("usage_recorded_event.json");
    objectAt(event, "payload").role = "future_role";
    const outcome = expectKind(dispatchEvent(event), "snapshot_resync");
    expect(outcome.reason).toContain("event_payload_decode_failed");
  });

  test("usage_recorded event missing payload field requests snapshot resync", async () => {
    const event = await readFixtureObject("usage_recorded_event.json");
    delete objectAt(event, "payload").modelId;
    const outcome = expectKind(dispatchEvent(event), "snapshot_resync");
    expect(outcome.reason).toContain("event_payload_decode_failed");
  });

  test("card_created event missing payload field requests snapshot resync", async () => {
    const event = await readFixtureObject("card_created_event.json");
    delete objectAt(event, "payload").title;
    const outcome = expectKind(dispatchEvent(event), "snapshot_resync");
    expect(outcome.reason).toContain("event_payload_decode_failed");
  });

  test("card_revised_event fixture dispatches as typed card_revised event", async () => {
    const raw = await readFixture("card_revised_event.json");
    const outcome = expectKind(dispatchEvent(raw), "event");
    expect(outcome.eventType).toBe("card_revised");
    expect(outcome.event).toEqual(decodeCardRevisedEvent(raw));
    expect(outcome.event.seq).toBe(2);
    expect(outcome.event.type).toBe("card_revised");
    expect(outcome.event.actor.kind).toBe("host");
    expect(outcome.event.createdAt).toBe("2026-12-16T16:50:20.617Z");
    expect(outcome.event.refs.cardId).toBe(
      "0190d8f0-0000-7000-8000-000000000101",
    );
    expect(outcome.event.payload.cardId).toBe(
      "0190d8f0-0000-7000-8000-000000000101",
    );
    expect(outcome.event.payload.revisionId).toBe(
      "0190d8f0-0000-7000-8000-000000000102",
    );
    expect(outcome.event.payload.title).toBe("Could not reach DeepSeek");
    expect(outcome.event.payload.status).toBe("open");
  });

  test("card_withdrawn_event fixture dispatches as typed card_withdrawn event", async () => {
    const raw = await readFixture("card_withdrawn_event.json");
    const outcome = expectKind(dispatchEvent(raw), "event");
    expect(outcome.eventType).toBe("card_withdrawn");
    expect(outcome.event).toEqual(decodeCardWithdrawnEvent(raw));
    expect(outcome.event.seq).toBe(3);
    expect(outcome.event.type).toBe("card_withdrawn");
    expect(outcome.event.actor.kind).toBe("host");
    expect(outcome.event.createdAt).toBe("2026-12-16T16:50:20.617Z");
    expect(outcome.event.refs.cardId).toBe(
      "0190d8f0-0000-7000-8000-000000000101",
    );
    expect(outcome.event.payload.cardId).toBe(
      "0190d8f0-0000-7000-8000-000000000101",
    );
    expect(outcome.event.payload.revisionId).toBe(
      "0190d8f0-0000-7000-8000-000000000102",
    );
    expect(outcome.event.payload.title).toBe("Could not reach DeepSeek");
    expect(outcome.event.payload.status).toBe("withdrawn");
  });

  test("card_replied_event fixture dispatches as typed card_replied event", async () => {
    const raw = await readFixture("card_replied_event.json");
    const outcome = expectKind(dispatchEvent(raw), "event");
    expect(outcome.eventType).toBe("card_replied");
    expect(outcome.event).toEqual(decodeCardRepliedEvent(raw));
    expect(outcome.event.seq).toBe(4);
    expect(outcome.event.type).toBe("card_replied");
    expect(outcome.event.actor.kind).toBe("host");
    expect(outcome.event.createdAt).toBe("2026-12-16T16:51:00.000Z");
    expect(outcome.event.refs.cardId).toBe(
      "0190d8f0-0000-7000-8000-000000000101",
    );
    expect(outcome.event.payload.cardId).toBe(
      "0190d8f0-0000-7000-8000-000000000101",
    );
    expect(outcome.event.payload.messageId).toBe(
      "0190d8f0-0000-7000-8000-000000000104",
    );
    expect(outcome.event.payload.status).toBe("open");
  });

  test("card_read_event fixture dispatches as typed card_read event", async () => {
    const raw = await readFixture("card_read_event.json");
    const outcome = expectKind(dispatchEvent(raw), "event");
    expect(outcome.eventType).toBe("card_read");
    expect(outcome.event).toEqual(decodeCardReadEvent(raw));
    expect(outcome.event.seq).toBe(5);
    expect(outcome.event.type).toBe("card_read");
    expect(outcome.event.actor.kind).toBe("host");
    expect(outcome.event.createdAt).toBe("2026-12-16T16:52:00.000Z");
    expect(outcome.event.refs.cardId).toBe(
      "0190d8f0-0000-7000-8000-000000000101",
    );
    expect(outcome.event.payload.cardId).toBe(
      "0190d8f0-0000-7000-8000-000000000101",
    );
    expect(outcome.event.payload.status).toBe("open");
  });

  test("card_replied event missing payload field requests snapshot resync", async () => {
    const event = await readFixtureObject("card_replied_event.json");
    delete objectAt(event, "payload").messageId;
    const outcome = expectKind(dispatchEvent(event), "snapshot_resync");
    expect(outcome.reason).toContain("event_payload_decode_failed");
  });

  test("card_read event with unknown payload status requests snapshot resync", async () => {
    const event = await readFixtureObject("card_read_event.json");
    objectAt(event, "payload").status = "future_status";
    const outcome = expectKind(dispatchEvent(event), "snapshot_resync");
    expect(outcome.reason).toContain("event_payload_decode_failed");
  });

  test("card_revised event missing payload field requests snapshot resync", async () => {
    const event = await readFixtureObject("card_revised_event.json");
    delete objectAt(event, "payload").title;
    const outcome = expectKind(dispatchEvent(event), "snapshot_resync");
    expect(outcome.reason).toContain("event_payload_decode_failed");
  });

  test("card_withdrawn event with unknown payload status requests snapshot resync", async () => {
    const event = await readFixtureObject("card_withdrawn_event.json");
    objectAt(event, "payload").status = "future_status";
    const outcome = expectKind(dispatchEvent(event), "snapshot_resync");
    expect(outcome.reason).toContain("event_payload_decode_failed");
  });

  test("events fixture example_event requests snapshot resync", async () => {
    const raw = await readFixture("events.json");
    const parsed = JSON.parse(raw) as { events: unknown[] };
    const outcome = expectKind(dispatchEvent(parsed.events[0]), "snapshot_resync");
    expect(outcome.reason).toBe("unknown_event_type:example_event");
  });

  test("model_role_changed event with unknown role requests snapshot resync", async () => {
    const event = await readFixtureObject("model_role_changed_event.json");
    objectAt(event, "payload").role = "future_role";
    const outcome = expectKind(dispatchEvent(event), "snapshot_resync");
    expect(outcome.reason).toContain("event_payload_decode_failed");
  });

  test("model_role_changed cleared event missing payload role requests snapshot resync", async () => {
    const event = await readFixtureObject("model_role_changed_cleared_event.json");
    delete objectAt(event, "payload").role;
    const outcome = expectKind(dispatchEvent(event), "snapshot_resync");
    expect(outcome.reason).toContain("event_payload_decode_failed");
  });

  test("unknown event type requests snapshot resync", () => {
    const outcome = expectKind(
      dispatchEvent({ type: "future_event", seq: 1 }),
      "snapshot_resync",
    );
    expect(outcome.reason).toBe("unknown_event_type:future_event");
  });

  const malformedEventMutations: ReadonlyArray<{
    label: string;
    mutate: (event: Record<string, unknown>) => void;
    reason: string;
  }> = [
    {
      label: "hub_name_set event missing payload field",
      mutate: (event) => {
        delete objectAt(event, "payload").hubName;
      },
      reason: "event_payload_decode_failed",
    },
    {
      label: "hub_name_set event with wrong payload field type",
      mutate: (event) => {
        objectAt(event, "payload").hubName = 42;
      },
      reason: "event_payload_decode_failed",
    },
    {
      label: "event missing type",
      mutate: (event) => {
        delete event.type;
      },
      reason: "missing_or_invalid_event_type",
    },
  ];

  for (const scenario of malformedEventMutations) {
    test(`${scenario.label} requests snapshot resync`, async () => {
      const event = await readFixtureObject("hub_name_set_event.json");
      scenario.mutate(event);
      const outcome = expectKind(dispatchEvent(event), "snapshot_resync");
      expect(outcome.reason).toContain(scenario.reason);
    });
  }

  test("malformed event JSON requests snapshot resync", () => {
    const outcome = expectKind(dispatchEvent("{bad"), "snapshot_resync");
    expect(outcome.reason).toContain("invalid_event_json");
  });
});

describe("error dispatch", () => {
  test("error fixture body dispatches as typed error", async () => {
    const envelope = await readFixtureObject("error.json");
    const body = objectAt(envelope, "error");
    const outcome = expectKind(dispatchError(body), "error");
    expect(outcome.error).toEqual(decodeErrorBody(body));
    expect(outcome.error.code).toBe("invalid_command");
    expect(outcome.error.message).toBe("command is invalid");
    expect(outcome.error.requestId).toBe(
      "0190d8f0-0000-7000-8000-000000000000",
    );
    expect(outcome.error.retryable).toBe(false);
  });

  test("error_without_request_id fixture body dispatches as typed error", async () => {
    const envelope = await readFixtureObject("error_without_request_id.json");
    const body = objectAt(envelope, "error");
    const outcome = expectKind(dispatchError(body), "error");
    expect(outcome.error).toEqual(decodeErrorBody(body));
    expect(outcome.error.code).toBe("rate_limited");
    expect(outcome.error.message).toBe("too many requests");
    expect(outcome.error.retryable).toBe(true);
    expect("requestId" in outcome.error).toBe(false);
  });

  test("error_personal_project_locked fixture body dispatches as typed error with details", async () => {
    const envelope = await readFixtureObject(
      "error_personal_project_locked.json",
    );
    const body = objectAt(envelope, "error");
    const outcome = expectKind(dispatchError(body), "error");
    expect(outcome.error).toEqual(decodeErrorBody(body));
    expect(outcome.error.code).toBe("personal_project_locked");
    expect(outcome.error.message).toBe("personal project is locked");
    expect(outcome.error.retryable).toBe(false);
    expect("requestId" in outcome.error).toBe(false);
    expect(outcome.error.details).toEqual({ field: "autonomy" });
  });

  test("error_personal_project_locked_curved_binding fixture body dispatches as typed error with details", async () => {
    const envelope = await readFixtureObject(
      "error_personal_project_locked_curved_binding.json",
    );
    const body = objectAt(envelope, "error");
    const outcome = expectKind(dispatchError(body), "error");
    expect(outcome.error).toEqual(decodeErrorBody(body));
    expect(outcome.error.code).toBe("personal_project_locked");
    expect(outcome.error.message).toBe("personal project is locked");
    expect(outcome.error.retryable).toBe(false);
    expect("requestId" in outcome.error).toBe(false);
    expect(outcome.error.details).toEqual({ field: "curvedBinding" });
  });

  test("unknown error code falls back to generic error preserving fields", () => {
    const outcome = expectKind(
      dispatchError({
        code: "future_error_code",
        message: "try again later",
        requestId: "0190d8f0-0000-7000-8000-0000000000ff",
        retryable: true,
        unknownField: "ignored",
      }),
      "generic_error",
    );
    expect(outcome.error).toEqual({
      code: "future_error_code",
      message: "try again later",
      requestId: "0190d8f0-0000-7000-8000-0000000000ff",
      retryable: true,
    });
    expect("unknownField" in outcome.error).toBe(false);
  });

  test("unknown error code omits absent requestId", () => {
    const outcome = expectKind(
      dispatchError({
        code: "future_error_code",
        message: "no request",
        retryable: false,
      }),
      "generic_error",
    );
    expect(outcome.error).toEqual({
      code: "future_error_code",
      message: "no request",
      retryable: false,
    });
    expect("requestId" in outcome.error).toBe(false);
  });

  const malformedErrors: ReadonlyArray<{
    label: string;
    input: unknown;
    reason: string;
  }> = [
    {
      label: "unknown error code missing message",
      input: { code: "future_error_code", retryable: true },
      reason: "generic_error_decode_failed",
    },
    {
      label: "unknown error code with wrong retryable type",
      input: { code: "future_error_code", message: "bad", retryable: "yes" },
      reason: "generic_error_decode_failed",
    },
    {
      label: "known error code missing message",
      input: { code: "invalid_command", retryable: false },
      reason: "error_body_decode_failed",
    },
    {
      label: "known error code with invalid retryable type",
      input: { code: "invalid_command", message: "bad", retryable: 1 },
      reason: "error_body_decode_failed",
    },
    {
      label: "missing error code",
      input: { message: "no code", retryable: false },
      reason: "error_code_decode_failed",
    },
    {
      label: "malformed error JSON",
      input: "{bad",
      reason: "invalid_error_json",
    },
    {
      label: "non-object error body",
      input: [],
      reason: "invalid_error_body",
    },
  ];

  for (const scenario of malformedErrors) {
    test(`${scenario.label} requests snapshot resync`, () => {
      const outcome = expectKind(dispatchError(scenario.input), "snapshot_resync");
      expect(outcome.reason).toContain(scenario.reason);
    });
  }
});

describe("command and result dispatch", () => {
  test("command fixture payload dispatches as typed set_hub_name command", async () => {
    const request = await readFixtureObject("command.json");
    const command = objectAt(request, "command");
    const outcome = expectKind(dispatchCommand(command), "command");
    expect(outcome.command).toEqual(decodeCommand(command));
    expect(outcome.command.type).toBe("set_hub_name");
    if (outcome.command.type !== "set_hub_name") {
      throw new Error("expected set_hub_name command");
    }
    expect(outcome.command.content.hubName).toBe("Studio");
  });

  test("command_response fixture result dispatches as typed hub_name_set result", async () => {
    const response = await readFixtureObject("command_response.json");
    const result = objectAt(response, "result");
    const outcome = expectKind(dispatchCommandResult(result), "result");
    expect(outcome.result).toEqual(decodeCommandResult(result));
    expect(outcome.result.type).toBe("hub_name_set");
    if (outcome.result.type !== "hub_name_set") {
      throw new Error("expected hub_name_set result");
    }
    expect(outcome.result.content.hubName).toBe("Studio");
  });

  test("set_role_override command fixture dispatches as typed set_role_override command", async () => {
    const request = await readFixtureObject("set_role_override_command.json");
    const command = objectAt(request, "command");
    const outcome = expectKind(dispatchCommand(command), "command");
    expect(outcome.command).toEqual(decodeCommand(command));
    expect(outcome.command.type).toBe("set_role_override");
    if (outcome.command.type !== "set_role_override") {
      throw new Error("expected set_role_override command");
    }
    expect(outcome.command.content).toEqual({
      role: "special_circumstances",
      provider: "zai",
      modelId: "glm-5.3-flashx",
      thinkingLevel: "high",
    });
  });

  test("clear_role_override command fixture dispatches as typed clear_role_override command", async () => {
    const request = await readFixtureObject("clear_role_override_command.json");
    const command = objectAt(request, "command");
    const outcome = expectKind(dispatchCommand(command), "command");
    expect(outcome.command).toEqual(decodeCommand(command));
    expect(outcome.command.type).toBe("clear_role_override");
    if (outcome.command.type !== "clear_role_override") {
      throw new Error("expected clear_role_override command");
    }
    expect(outcome.command.content).toEqual({ role: "mind" });
  });

  test("role_override_set_response fixture result dispatches as typed role_override_set result", async () => {
    const response = await readFixtureObject("role_override_set_response.json");
    const result = objectAt(response, "result");
    const outcome = expectKind(dispatchCommandResult(result), "result");
    expect(outcome.result).toEqual(decodeCommandResult(result));
    expect(outcome.result.type).toBe("role_override_set");
    if (outcome.result.type !== "role_override_set") {
      throw new Error("expected role_override_set result");
    }
    expect(outcome.result.content).toEqual({
      role: "special_circumstances",
      assignment: {
        provider: "zai",
        modelId: "glm-5.3-flashx",
        thinkingLevel: "high",
      },
    });
  });

  test("role_override_cleared_response fixture result dispatches as typed role_override_cleared result", async () => {
    const response = await readFixtureObject("role_override_cleared_response.json");
    const result = objectAt(response, "result");
    const outcome = expectKind(dispatchCommandResult(result), "result");
    expect(outcome.result).toEqual(decodeCommandResult(result));
    expect(outcome.result.type).toBe("role_override_cleared");
    if (outcome.result.type !== "role_override_cleared") {
      throw new Error("expected role_override_cleared result");
    }
    expect(outcome.result.content).toEqual({ role: "mind" });
  });

  test("create_project command fixture dispatches as typed create_project command", async () => {
    const request = await readFixtureObject("create_project_command.json");
    const command = objectAt(request, "command");
    const outcome = expectKind(dispatchCommand(command), "command");
    expect(outcome.command).toEqual(decodeCommand(command));
    expect(outcome.command.type).toBe("create_project");
    if (outcome.command.type !== "create_project") {
      throw new Error("expected create_project command");
    }
    expect(outcome.command.content).toEqual({
      autonomy: "open_pr",
      key: "ACME",
      name: "Acme Operations",
    });
  });

  test("update_project command fixture dispatches as typed update_project command", async () => {
    const request = await readFixtureObject("update_project_command.json");
    const command = objectAt(request, "command");
    const outcome = expectKind(dispatchCommand(command), "command");
    expect(outcome.command).toEqual(decodeCommand(command));
    expect(outcome.command.type).toBe("update_project");
    if (outcome.command.type !== "update_project") {
      throw new Error("expected update_project command");
    }
    expect(outcome.command.content).toEqual({
      autonomy: "ask",
      name: "Acme Refined",
      projectId: "0190d8f0-0000-7000-8000-000000000003",
    });
  });

  test("set_project_curved_binding command fixture dispatches as typed set_project_curved_binding command", async () => {
    const request = await readFixtureObject(
      "set_project_curved_binding_command.json",
    );
    const command = objectAt(request, "command");
    const outcome = expectKind(dispatchCommand(command), "command");
    expect(outcome.command).toEqual(decodeCommand(command));
    expect(outcome.command.type).toBe("set_project_curved_binding");
    if (outcome.command.type !== "set_project_curved_binding") {
      throw new Error("expected set_project_curved_binding command");
    }
    expect(outcome.command.content).toEqual({
      curvedBaseUrl: "https://tracker.example.com",
      curvedProjectKey: "TES",
      projectId: "0190d8f0-0000-7000-8000-000000000006",
    });
  });

  test("clear_project_curved_binding command fixture dispatches as typed clear_project_curved_binding command", async () => {
    const request = await readFixtureObject(
      "clear_project_curved_binding_command.json",
    );
    const command = objectAt(request, "command");
    const outcome = expectKind(dispatchCommand(command), "command");
    expect(outcome.command).toEqual(decodeCommand(command));
    expect(outcome.command.type).toBe("clear_project_curved_binding");
    if (outcome.command.type !== "clear_project_curved_binding") {
      throw new Error("expected clear_project_curved_binding command");
    }
    expect(outcome.command.content).toEqual({
      projectId: "0190d8f0-0000-7000-8000-000000000006",
    });
  });

  test("project_created_response fixture result dispatches as typed project_created result", async () => {
    const response = await readFixtureObject("project_created_response.json");
    const result = objectAt(response, "result");
    const outcome = expectKind(dispatchCommandResult(result), "result");
    expect(outcome.result).toEqual(decodeCommandResult(result));
    expect(outcome.result.type).toBe("project_created");
    if (outcome.result.type !== "project_created") {
      throw new Error("expected project_created result");
    }
    expect(outcome.result.content).toEqual({
      autonomy: "open_pr",
      createdAt: "2026-12-30T09:00:00.000Z",
      curvedBaseUrl: null,
      curvedProjectKey: null,
      defaultRepoId: null,
      id: "0190d8f0-0000-7000-8000-000000000003",
      key: "ACME",
      kind: "standard",
      name: "Acme Operations",
      updatedAt: "2026-12-30T09:00:00.000Z",
    });
  });

  test("project_updated_response fixture result dispatches as typed project_updated result", async () => {
    const response = await readFixtureObject("project_updated_response.json");
    const result = objectAt(response, "result");
    const outcome = expectKind(dispatchCommandResult(result), "result");
    expect(outcome.result).toEqual(decodeCommandResult(result));
    expect(outcome.result.type).toBe("project_updated");
    if (outcome.result.type !== "project_updated") {
      throw new Error("expected project_updated result");
    }
    expect(outcome.result.content.name).toBe("Acme Refined");
    expect(outcome.result.content.autonomy).toBe("ask");
    expect(outcome.result.content.updatedAt).toBe("2026-12-30T09:05:00.000Z");
  });

  test("project_curved_binding_changed_response fixture result dispatches as typed bound result", async () => {
    const response = await readFixtureObject(
      "project_curved_binding_changed_response.json",
    );
    const result = objectAt(response, "result");
    const outcome = expectKind(dispatchCommandResult(result), "result");
    expect(outcome.result).toEqual(decodeCommandResult(result));
    expect(outcome.result.type).toBe("project_curved_binding_changed");
    if (outcome.result.type !== "project_curved_binding_changed") {
      throw new Error("expected project_curved_binding_changed result");
    }
    expect(outcome.result.content.key).toBe("BETA");
    expect(outcome.result.content.curvedBaseUrl).toBe(
      "https://tracker.example.com",
    );
    expect(outcome.result.content.curvedProjectKey).toBe("TES");
  });

  test("answer_card command fixture dispatches as typed answer_card command", async () => {
    const request = await readFixtureObject("answer_card_command.json");
    const command = objectAt(request, "command");
    const outcome = expectKind(dispatchCommand(command), "command");
    expect(outcome.command).toEqual(decodeCommand(command));
    expect(outcome.command.type).toBe("answer_card");
    if (outcome.command.type !== "answer_card") {
      throw new Error("expected answer_card command");
    }
    expect(outcome.command.content.cardId).toBe(
      "0190d8f0-0000-7000-8000-000000000101",
    );
    expect(outcome.command.content.actionId).toBe("action_wait");
    expect("answers" in outcome.command.content).toBe(false);

    const withAnswers = await readFixtureObject("answer_card_command_answers.json");
    const withAnswersOutcome = expectKind(
      dispatchCommand(objectAt(withAnswers, "command")),
      "command",
    );
    expect(withAnswersOutcome.command.type).toBe("answer_card");
    if (withAnswersOutcome.command.type !== "answer_card") {
      throw new Error("expected answer_card command");
    }
    expect(withAnswersOutcome.command.content.answers).toEqual([
      { name: "q1", value: "Yes" },
    ]);
  });

  test("card_answered_response fixture result dispatches as typed card_answered result", async () => {
    const response = await readFixtureObject("card_answered_response.json");
    const result = objectAt(response, "result");
    const outcome = expectKind(dispatchCommandResult(result), "result");
    expect(outcome.result).toEqual(decodeCommandResult(result));
    expect(outcome.result.type).toBe("card_answered");
    if (outcome.result.type !== "card_answered") {
      throw new Error("expected card_answered result");
    }
    expect(outcome.result.content.cardId).toBe(
      "0190d8f0-0000-7000-8000-000000000101",
    );
    expect(outcome.result.content.resolutionId).toBe(
      "0190d8f0-0000-7000-8000-000000000103",
    );
  });

  test("withdraw_card command fixture dispatches as typed withdraw_card command", async () => {
    const request = await readFixtureObject("withdraw_card_command.json");
    const command = objectAt(request, "command");
    const outcome = expectKind(dispatchCommand(command), "command");
    expect(outcome.command).toEqual(decodeCommand(command));
    expect(outcome.command.type).toBe("withdraw_card");
    if (outcome.command.type !== "withdraw_card") {
      throw new Error("expected withdraw_card command");
    }
    expect(outcome.command.content.cardId).toBe(
      "0190d8f0-0000-7000-8000-000000000101",
    );
  });

  test("reply_to_card command fixture dispatches as typed reply_to_card command", async () => {
    const request = await readFixtureObject("reply_to_card_command.json");
    const command = objectAt(request, "command");
    const outcome = expectKind(dispatchCommand(command), "command");
    expect(outcome.command).toEqual(decodeCommand(command));
    expect(outcome.command.type).toBe("reply_to_card");
    if (outcome.command.type !== "reply_to_card") {
      throw new Error("expected reply_to_card command");
    }
    expect(outcome.command.content.cardId).toBe(
      "0190d8f0-0000-7000-8000-000000000101",
    );
    expect(outcome.command.content.body).toBe(
      "Retrying with the other provider.",
    );
  });

  test("mark_card_read command fixture dispatches as typed mark_card_read command", async () => {
    const request = await readFixtureObject("mark_card_read_command.json");
    const command = objectAt(request, "command");
    const outcome = expectKind(dispatchCommand(command), "command");
    expect(outcome.command).toEqual(decodeCommand(command));
    expect(outcome.command.type).toBe("mark_card_read");
    if (outcome.command.type !== "mark_card_read") {
      throw new Error("expected mark_card_read command");
    }
    expect(outcome.command.content.cardId).toBe(
      "0190d8f0-0000-7000-8000-000000000101",
    );
  });

  test("card_withdrawn_response fixture result dispatches as typed card_withdrawn result", async () => {
    const response = await readFixtureObject("card_withdrawn_response.json");
    const result = objectAt(response, "result");
    const outcome = expectKind(dispatchCommandResult(result), "result");
    expect(outcome.result).toEqual(decodeCommandResult(result));
    expect(outcome.result.type).toBe("card_withdrawn");
    if (outcome.result.type !== "card_withdrawn") {
      throw new Error("expected card_withdrawn result");
    }
    expect(outcome.result.content.cardId).toBe(
      "0190d8f0-0000-7000-8000-000000000101",
    );
  });

  test("card_replied_response fixture result dispatches as typed card_replied result", async () => {
    const response = await readFixtureObject("card_replied_response.json");
    const result = objectAt(response, "result");
    const outcome = expectKind(dispatchCommandResult(result), "result");
    expect(outcome.result).toEqual(decodeCommandResult(result));
    expect(outcome.result.type).toBe("card_replied");
    if (outcome.result.type !== "card_replied") {
      throw new Error("expected card_replied result");
    }
    expect(outcome.result.content.cardId).toBe(
      "0190d8f0-0000-7000-8000-000000000101",
    );
    expect(outcome.result.content.messageId).toBe(
      "0190d8f0-0000-7000-8000-000000000104",
    );
  });

  test("card_read_response fixture result dispatches as typed card_read result", async () => {
    const response = await readFixtureObject("card_read_response.json");
    const result = objectAt(response, "result");
    const outcome = expectKind(dispatchCommandResult(result), "result");
    expect(outcome.result).toEqual(decodeCommandResult(result));
    expect(outcome.result.type).toBe("card_read");
    if (outcome.result.type !== "card_read") {
      throw new Error("expected card_read result");
    }
    expect(outcome.result.content.cardId).toBe(
      "0190d8f0-0000-7000-8000-000000000101",
    );
  });

  const commandFailures: ReadonlyArray<{
    label: string;
    input: unknown;
    reason: string;
  }> = [
    {
      label: "unknown command tag",
      input: { type: "delete_everything", content: {} },
      reason: "unknown_command_type:delete_everything",
    },
    {
      label: "missing command tag",
      input: { content: {} },
      reason: "missing_or_invalid_command_type",
    },
    {
      label: "known command tag missing content",
      input: { type: "set_hub_name" },
      reason: "command_decode_failed",
    },
    {
      label: "known command tag with wrong hubName type",
      input: { type: "set_hub_name", content: { hubName: 42 } },
      reason: "command_decode_failed",
    },
    {
      label: "answer_card command missing content",
      input: { type: "answer_card" },
      reason: "command_decode_failed",
    },
    {
      label: "answer_card command with wrong answers type",
      input: {
        type: "answer_card",
        content: { cardId: "c", actionId: "a", answers: "nope" },
      },
      reason: "command_decode_failed",
    },
    {
      label: "withdraw_card command missing content",
      input: { type: "withdraw_card" },
      reason: "command_decode_failed",
    },
    {
      label: "withdraw_card command with wrong cardId type",
      input: { type: "withdraw_card", content: { cardId: 42 } },
      reason: "command_decode_failed",
    },
    {
      label: "reply_to_card command missing body",
      input: {
        type: "reply_to_card",
        content: { cardId: "0190d8f0-0000-7000-8000-000000000101" },
      },
      reason: "command_decode_failed",
    },
    {
      label: "mark_card_read command missing content",
      input: { type: "mark_card_read" },
      reason: "command_decode_failed",
    },
    {
      label: "set_role_override command missing content",
      input: { type: "set_role_override" },
      reason: "command_decode_failed",
    },
    {
      label: "set_role_override command with wrong role type",
      input: {
        type: "set_role_override",
        content: { role: 42, provider: "zai" },
      },
      reason: "command_decode_failed",
    },
    {
      label: "clear_role_override command missing role",
      input: { type: "clear_role_override", content: {} },
      reason: "command_decode_failed",
    },
    {
      label: "create_project command missing content",
      input: { type: "create_project" },
      reason: "command_decode_failed",
    },
    {
      label: "create_project command with wrong key type",
      input: { type: "create_project", content: { key: 42, name: "Acme" } },
      reason: "command_decode_failed",
    },
    {
      label: "set_project_curved_binding command missing curvedProjectKey",
      input: {
        type: "set_project_curved_binding",
        content: {
          curvedBaseUrl: "https://tracker.example.com",
          projectId: "0190d8f0-0000-7000-8000-000000000006",
        },
      },
      reason: "command_decode_failed",
    },
    {
      label: "malformed command JSON",
      input: "{nope",
      reason: "invalid_json",
    },
    {
      label: "non-object command",
      input: [],
      reason: "invalid_command",
    },
  ];

  for (const scenario of commandFailures) {
    test(`${scenario.label} produces command failure`, () => {
      const outcome = expectKind(dispatchCommand(scenario.input), "failure");
      expect(outcome.reason).toContain(scenario.reason);
    });
  }

  const resultFailures: ReadonlyArray<{
    label: string;
    input: unknown;
    reason: string;
  }> = [
    {
      label: "unknown result tag",
      input: { type: "future_result", content: {} },
      reason: "unknown_commandResult_type:future_result",
    },
    {
      label: "missing result tag",
      input: { content: {} },
      reason: "missing_or_invalid_commandResult_type",
    },
    {
      label: "known result tag missing content",
      input: { type: "hub_name_set" },
      reason: "commandResult_decode_failed",
    },
    {
      label: "known result tag with wrong hubName type",
      input: { type: "hub_name_set", content: { hubName: false } },
      reason: "commandResult_decode_failed",
    },
    {
      label: "card_answered result missing content",
      input: { type: "card_answered" },
      reason: "commandResult_decode_failed",
    },
    {
      label: "card_answered result missing resolutionId",
      input: { type: "card_answered", content: { cardId: "c" } },
      reason: "commandResult_decode_failed",
    },
    {
      label: "card_withdrawn result missing content",
      input: { type: "card_withdrawn" },
      reason: "commandResult_decode_failed",
    },
    {
      label: "card_withdrawn result missing cardId",
      input: { type: "card_withdrawn", content: {} },
      reason: "commandResult_decode_failed",
    },
    {
      label: "card_replied result missing messageId",
      input: {
        type: "card_replied",
        content: { cardId: "0190d8f0-0000-7000-8000-000000000101" },
      },
      reason: "commandResult_decode_failed",
    },
    {
      label: "card_read result missing cardId",
      input: { type: "card_read", content: {} },
      reason: "commandResult_decode_failed",
    },
    {
      label: "role_override_set result missing assignment",
      input: {
        type: "role_override_set",
        content: { role: "special_circumstances" },
      },
      reason: "commandResult_decode_failed",
    },
    {
      label: "role_override_set result with unknown provider",
      input: {
        type: "role_override_set",
        content: {
          role: "special_circumstances",
          assignment: { provider: "future_provider", modelId: "m" },
        },
      },
      reason: "commandResult_decode_failed",
    },
    {
      label: "role_override_cleared result with unknown role",
      input: {
        type: "role_override_cleared",
        content: { role: "future_role" },
      },
      reason: "commandResult_decode_failed",
    },
    {
      label: "project_created result missing content",
      input: { type: "project_created" },
      reason: "commandResult_decode_failed",
    },
    {
      label: "project_updated result with unknown kind",
      input: {
        type: "project_updated",
        content: {
          autonomy: "open_pr",
          createdAt: "2026-12-30T09:00:00.000Z",
          id: "0190d8f0-0000-7000-8000-000000000003",
          key: "ACME",
          kind: "future_kind",
          name: "Acme Operations",
          updatedAt: "2026-12-30T09:00:00.000Z",
        },
      },
      reason: "commandResult_decode_failed",
    },
    {
      label: "malformed result JSON",
      input: "{nope",
      reason: "invalid_json",
    },
    {
      label: "non-object result",
      input: [],
      reason: "invalid_commandResult",
    },
  ];

  for (const scenario of resultFailures) {
    test(`${scenario.label} produces result failure`, () => {
      const outcome = expectKind(dispatchCommandResult(scenario.input), "failure");
      expect(outcome.reason).toContain(scenario.reason);
    });
  }
});

describe("client frame dispatch", () => {
  test("ws_hello fixture dispatches to typed hello frame", async () => {
    const raw = await readFixture("ws_hello.json");
    const outcome = expectKind(dispatchClientFrame(raw), "hello");
    expect(outcome.frame).toEqual(decodeHelloFrame(raw));
    expect(outcome.frame.kind).toBe("hello");
    expect(outcome.frame.afterSeq).toBe(1234);
    expect(outcome.frame.protocolVersion).toBe("1.0.0");
    expect(outcome.frame.recordId).toBe(
      "0190d8f0-0000-7000-8000-000000000000",
    );
  });

  test("ws_subscribe_stream fixture dispatches to typed subscribe frame", async () => {
    const raw = await readFixture("ws_subscribe_stream.json");
    const outcome = expectKind(dispatchClientFrame(raw), "subscribe_stream");
    expect(outcome.frame).toEqual(decodeSubscribeStreamFrame(raw));
    expect(outcome.frame.kind).toBe("subscribe_stream");
    expect(outcome.frame.streamId).toBe(
      "0190d8f0-0000-7000-8000-000000000001",
    );
    expect(outcome.frame.topic.kind).toBe("session");
    expect(outcome.frame.topic.sessionId).toBe(
      "0190d8f0-0000-7000-8000-000000000002",
    );
  });

  test("ws_unsubscribe_stream fixture dispatches to typed unsubscribe frame", async () => {
    const raw = await readFixture("ws_unsubscribe_stream.json");
    const outcome = expectKind(dispatchClientFrame(raw), "unsubscribe_stream");
    expect(outcome.frame).toEqual(decodeUnsubscribeStreamFrame(raw));
    expect(outcome.frame.kind).toBe("unsubscribe_stream");
    expect(outcome.frame.streamId).toBe(
      "0190d8f0-0000-7000-8000-000000000001",
    );
  });

  const clientFrameFailures: ReadonlyArray<{
    label: string;
    input: unknown;
    reason: string;
  }> = [
    {
      label: "unknown client frame kind",
      input: { kind: "ping" },
      reason: "unknown_client_frame_kind:ping",
    },
    {
      label: "hello frame missing recordId",
      input: { kind: "hello", afterSeq: 0, protocolVersion: "1.0.0" },
      reason: "frame_decode_failed",
    },
    {
      label: "subscribe_stream frame missing topic",
      input: {
        kind: "subscribe_stream",
        streamId: "0190d8f0-0000-7000-8000-000000000001",
      },
      reason: "frame_decode_failed",
    },
    {
      label: "malformed client frame JSON",
      input: "{oops",
      reason: "invalid_frame_json",
    },
    {
      label: "non-object client frame",
      input: "[]",
      reason: "invalid_frame",
    },
    {
      label: "missing client frame kind",
      input: { streamId: "x" },
      reason: "missing_or_invalid_client_frame_kind",
    },
  ];

  for (const scenario of clientFrameFailures) {
    test(`${scenario.label} produces client frame failure`, () => {
      const outcome = expectKind(dispatchClientFrame(scenario.input), "failure");
      expect(outcome.reason).toContain(scenario.reason);
    });
  }
});
