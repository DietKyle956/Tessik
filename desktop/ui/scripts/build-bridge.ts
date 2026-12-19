import { mkdir, writeFile } from "node:fs/promises";
import path from "node:path";
import { fileURLToPath } from "node:url";

const ENTRY_PATH = fileURLToPath(
  new URL("../src/bridge/entry.ts", import.meta.url),
);
const OUTPUT_PATH = fileURLToPath(
  new URL("../../../resources/bridge/bridge.js", import.meta.url),
);

/** Build the single self-contained bridge browser bundle text. */
export async function buildBridgeText(): Promise<string> {
  const result = await Bun.build({
    entrypoints: [ENTRY_PATH],
    target: "browser",
    format: "iife",
    // Keep names unmangled: generated short identifiers can collide with typos
    // dictionary entries, whereas source identifiers are already vetted.
    // Whitespace and syntax minification stay enabled.
    minify: { identifiers: false, syntax: true, whitespace: true },
    sourcemap: "none",
    write: false,
  });
  if (!result.success) {
    const logs = result.logs.map((log) => String(log)).join("\n");
    throw new Error(`bridge bundle build failed:\n${logs}`);
  }
  if (result.outputs.length !== 1) {
    throw new Error(
      `bridge bundle must produce exactly one output, got ${result.outputs.length}`,
    );
  }
  return await result.outputs[0].text();
}

if ((import.meta as { main?: boolean }).main === true) {
  const text = await buildBridgeText();
  await mkdir(path.dirname(OUTPUT_PATH), { recursive: true });
  await writeFile(OUTPUT_PATH, text, "utf8");
  console.log(`wrote ${path.relative(process.cwd(), OUTPUT_PATH)}`);
}
