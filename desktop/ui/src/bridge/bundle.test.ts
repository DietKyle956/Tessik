import { describe, expect, test } from "bun:test";
import { readdirSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { buildBridgeText } from "../../scripts/build-bridge";
import { parseBridgeEnvelope } from "./envelope";

const RESOURCE_URL = new URL(
  "../../../../resources/bridge/bridge.js",
  import.meta.url,
);
const FIXTURE_DIR = fileURLToPath(
  new URL("../../../../contract/fixtures/", import.meta.url),
);

describe("bridge bundle", () => {
  test("rebuilds byte-identical to committed resources/bridge/bridge.js", async () => {
    const built = await buildBridgeText();
    const committed = await Bun.file(RESOURCE_URL).text();
    expect(built).toBe(committed);
  });

  test("is one self-contained IIFE with no import or export statements", async () => {
    const text = await buildBridgeText();
    expect(text.length).toBeGreaterThan(0);
    expect(text.trimStart().startsWith("(")).toBe(true);
    expect(/\bimport\b/.test(text)).toBe(false);
    expect(/\bexport\b/.test(text)).toBe(false);
    expect(/\brequire\s*\(/.test(text)).toBe(false);
  });

  test("strict parser accepts every contract bridge fixture", async () => {
    const names = readdirSync(FIXTURE_DIR)
      .filter((name) => /^bridge_.*\.json$/.test(name))
      .sort();
    expect(names.length).toBeGreaterThanOrEqual(7);
    for (const name of names) {
      const text = await Bun.file(
        new URL(`../../../../contract/fixtures/${name}`, import.meta.url),
      ).text();
      const parsedObject = parseBridgeEnvelope(JSON.parse(text));
      const parsedText = parseBridgeEnvelope(text);
      expect(parsedObject, name).not.toBeNull();
      expect(parsedText, name).toEqual(parsedObject);
    }
  });
});
