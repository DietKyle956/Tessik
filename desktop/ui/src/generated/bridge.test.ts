import { describe, expect, test } from "bun:test";
import { FRAME_BRIDGE_SCRIPT, FRAME_BRIDGE_SHA256 } from "./bridge";

const RESOURCE_URL = new URL(
  "../../../../resources/bridge/bridge.js",
  import.meta.url,
);

function sha256Hex(bytes: Uint8Array | string): string {
  return new Bun.CryptoHasher("sha256").update(bytes).digest("hex");
}

describe("generated bridge pin", () => {
  test("embeds exact committed bundle bytes and matching lowercase sha256", async () => {
    const resourceBytes = new Uint8Array(
      await Bun.file(RESOURCE_URL).arrayBuffer(),
    );
    const resourceText = await Bun.file(RESOURCE_URL).text();

    expect(resourceBytes.length).toBeGreaterThan(0);
    expect(FRAME_BRIDGE_SCRIPT).toBe(resourceText);
    expect(FRAME_BRIDGE_SCRIPT).toBe(new TextDecoder().decode(resourceBytes));
    expect(sha256Hex(FRAME_BRIDGE_SCRIPT)).toBe(FRAME_BRIDGE_SHA256);
    expect(sha256Hex(resourceBytes)).toBe(FRAME_BRIDGE_SHA256);
    expect(FRAME_BRIDGE_SHA256).toMatch(/^[0-9a-f]{64}$/);
  });
});
