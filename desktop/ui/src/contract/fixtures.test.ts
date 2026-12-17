import { describe, expect, test } from "bun:test";
import { ErrorCode } from "./generated";
import type { ErrorEnvelope, MetaResponse } from "./generated";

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
});
