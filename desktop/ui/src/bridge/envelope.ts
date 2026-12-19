import {
  BridgeTheme,
  decodeBridgeEnvelope,
  type BridgeEnvelope,
} from "../contract/generated";
import {
  BRIDGE_ACTION_ID_MAX_BYTES,
  BRIDGE_CONTROL_NAME_MAX_BYTES,
  BRIDGE_DOCUMENT_ID_MAX_BYTES,
  BRIDGE_DRAFT_MAX_CHARS,
  BRIDGE_MAX_ACTION_IDS,
  BRIDGE_MAX_ANSWERS,
  BRIDGE_MAX_DRAFT_ENTRIES,
  BRIDGE_PROTOCOL_VERSION,
  BRIDGE_RESIZE_HEIGHT_MAX,
  BRIDGE_TEXT_SCALE_MAX,
  BRIDGE_TEXT_SCALE_MIN,
  BRIDGE_VALUE_MAX_BYTES,
} from "./constants";

const TOP_LEVEL_KEYS = ["type", "content"] as const;

type VariantSpec = {
  readonly required: readonly string[];
  readonly allowed: readonly string[];
};

const VARIANT_SPECS: Readonly<Record<string, VariantSpec>> = {
  ready: {
    required: ["documentId", "protocolVersion"],
    allowed: ["documentId", "protocolVersion"],
  },
  init: {
    required: [
      "documentId",
      "theme",
      "answers",
      "draft",
      "actionIds",
      "held",
    ],
    allowed: [
      "documentId",
      "theme",
      "textScale",
      "answers",
      "draft",
      "actionIds",
      "held",
    ],
  },
  theme: {
    required: ["documentId", "theme"],
    allowed: ["documentId", "theme"],
  },
  resize: {
    required: ["documentId", "height"],
    allowed: ["documentId", "height"],
  },
  activate: {
    required: ["documentId"],
    allowed: ["documentId"],
  },
  ping: {
    required: ["documentId"],
    allowed: ["documentId"],
  },
  pong: {
    required: ["documentId"],
    allowed: ["documentId"],
  },
};

function utf8ByteLength(value: string): number {
  let bytes = 0;
  for (let index = 0; index < value.length; index += 1) {
    const code = value.charCodeAt(index);
    if (code < 0x80) {
      bytes += 1;
    } else if (code < 0x800) {
      bytes += 2;
    } else if (code >= 0xd800 && code <= 0xdbff) {
      const next =
        index + 1 < value.length ? value.charCodeAt(index + 1) : 0;
      if (next >= 0xdc00 && next <= 0xdfff) {
        bytes += 4;
        index += 1;
      } else {
        bytes += 3;
      }
    } else {
      bytes += 3;
    }
  }
  return bytes;
}

function isPlainRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function hasOwn(record: Record<string, unknown>, key: string): boolean {
  return Object.prototype.hasOwnProperty.call(record, key);
}

function hasExactKeys(
  record: Record<string, unknown>,
  keys: readonly string[],
): boolean {
  const actual = Object.keys(record);
  if (actual.length !== keys.length) return false;
  for (const key of keys) {
    if (!hasOwn(record, key)) return false;
  }
  return true;
}

function allKeysAllowed(
  record: Record<string, unknown>,
  allowed: readonly string[],
): boolean {
  for (const key of Object.keys(record)) {
    if (!allowed.includes(key)) return false;
  }
  return true;
}

const U64_MAX = 18446744073709551615n;

function parseProtocolMajor(version: string): bigint | null {
  if (typeof version !== "string") return null;
  const parts = version.split(".");
  if (parts.length !== 3) return null;
  let major: bigint | null = null;
  for (let index = 0; index < parts.length; index += 1) {
    const part = parts[index];
    if (part.length === 0 || !/^[0-9]+$/.test(part)) return null;
    const parsed = BigInt(part);
    if (parsed > U64_MAX) return null;
    if (index === 0) major = parsed;
  }
  return major;
}

/** Returns whether `version` has the same protocol major as the runtime. */
export function isProtocolCompatible(version: string): boolean {
  const expected = parseProtocolMajor(BRIDGE_PROTOCOL_VERSION);
  if (expected === null) return false;
  return parseProtocolMajor(version) === expected;
}

function validateDocumentId(documentId: string): boolean {
  return (
    documentId.length > 0 &&
    utf8ByteLength(documentId) <= BRIDGE_DOCUMENT_ID_MAX_BYTES
  );
}

function validateControlName(
  name: string,
  seen: Set<string>,
): boolean {
  if (name.length === 0) return false;
  if (utf8ByteLength(name) > BRIDGE_CONTROL_NAME_MAX_BYTES) return false;
  if (seen.has(name)) return false;
  seen.add(name);
  return true;
}

function validateControlEntries(
  entries: readonly { name: string; value: string }[],
  maxEntries: number,
  valueCheck: (value: string) => boolean,
): boolean {
  if (entries.length > maxEntries) return false;
  const names = new Set<string>();
  for (const entry of entries) {
    if (!validateControlName(entry.name, names)) return false;
    if (!valueCheck(entry.value)) return false;
  }
  return true;
}

function validateDecodedEnvelope(envelope: BridgeEnvelope): boolean {
  switch (envelope.type) {
    case "ready": {
      if (!validateDocumentId(envelope.content.documentId)) return false;
      return (
        parseProtocolMajor(envelope.content.protocolVersion) !== null &&
        isProtocolCompatible(envelope.content.protocolVersion)
      );
    }
    case "init": {
      const { content } = envelope;
      if (!validateDocumentId(content.documentId)) return false;
      if (content.textScale !== undefined) {
        if (
          !Number.isInteger(content.textScale) ||
          content.textScale < BRIDGE_TEXT_SCALE_MIN ||
          content.textScale > BRIDGE_TEXT_SCALE_MAX
        ) {
          return false;
        }
      }
      if (
        !validateControlEntries(
          content.answers,
          BRIDGE_MAX_ANSWERS,
          (value) => utf8ByteLength(value) <= BRIDGE_VALUE_MAX_BYTES,
        )
      ) {
        return false;
      }
      if (
        !validateControlEntries(
          content.draft,
          BRIDGE_MAX_DRAFT_ENTRIES,
          (value) => Array.from(value).length <= BRIDGE_DRAFT_MAX_CHARS,
        )
      ) {
        return false;
      }
      if (content.actionIds.length > BRIDGE_MAX_ACTION_IDS) return false;
      const actionIds = new Set<string>();
      for (const actionId of content.actionIds) {
        if (actionId.length === 0) return false;
        if (utf8ByteLength(actionId) > BRIDGE_ACTION_ID_MAX_BYTES) {
          return false;
        }
        if (actionIds.has(actionId)) return false;
        actionIds.add(actionId);
      }
      return true;
    }
    case "theme": {
      return (
        validateDocumentId(envelope.content.documentId) &&
        (envelope.content.theme === BridgeTheme.Dark ||
          envelope.content.theme === BridgeTheme.Light)
      );
    }
    case "resize": {
      const { height } = envelope.content;
      return (
        validateDocumentId(envelope.content.documentId) &&
        Number.isInteger(height) &&
        height >= 0 &&
        height <= BRIDGE_RESIZE_HEIGHT_MAX
      );
    }
    case "activate":
    case "ping":
    case "pong": {
      return validateDocumentId(envelope.content.documentId);
    }
  }
}

/**
 * Strictly parse and validate a bridge envelope.
 *
 * The shared generated decoder is used for structural wire decoding, but it
 * intentionally ignores unknown fields and does not enforce bounds. This
 * wrapper rejects unknown fields at every level and enforces all shared
 * bridge bounds before returning the decoded envelope.
 */
export function parseBridgeEnvelope(value: unknown): BridgeEnvelope | null {
  let root: unknown = value;
  if (typeof root === "string") {
    try {
      root = JSON.parse(root);
    } catch {
      return null;
    }
  }
  if (!isPlainRecord(root)) return null;
  if (!hasExactKeys(root, TOP_LEVEL_KEYS)) return null;

  const tag = root["type"];
  if (typeof tag !== "string") return null;
  const spec = VARIANT_SPECS[tag];
  if (spec === undefined) return null;
  if (!hasOwn(VARIANT_SPECS, tag)) return null;

  const content = root["content"];
  if (!isPlainRecord(content)) return null;
  if (!allKeysAllowed(content, spec.allowed)) return null;
  for (const field of spec.required) {
    if (!hasOwn(content, field)) return null;
  }

  let decodeRoot = root;
  if (tag === "init") {
    if (hasOwn(content, "textScale")) {
      const textScale = content["textScale"];
      if (textScale === null) {
        const normalizedContent = { ...content };
        delete normalizedContent["textScale"];
        decodeRoot = { ...root, content: normalizedContent };
      } else if (
        typeof textScale !== "number" ||
        !Number.isFinite(textScale)
      ) {
        return null;
      }
    }
    for (const field of ["answers", "draft"] as const) {
      const entries = content[field];
      if (Array.isArray(entries)) {
        for (const entry of entries) {
          if (
            isPlainRecord(entry) &&
            !hasExactKeys(entry, ["name", "value"])
          ) {
            return null;
          }
        }
      }
    }
  }

  let envelope: BridgeEnvelope;
  try {
    envelope = decodeBridgeEnvelope(decodeRoot);
  } catch {
    return null;
  }
  if (!validateDecodedEnvelope(envelope)) return null;
  return envelope;
}

/** Returns true for envelopes the child sends to the host. */
export function isChildToHost(envelope: BridgeEnvelope): boolean {
  return (
    envelope.type === "ready" ||
    envelope.type === "resize" ||
    envelope.type === "pong"
  );
}

/** Returns true for envelopes the host sends to the child. */
export function isHostToChild(envelope: BridgeEnvelope): boolean {
  return (
    envelope.type === "init" ||
    envelope.type === "theme" ||
    envelope.type === "activate" ||
    envelope.type === "ping"
  );
}

export { BridgeTheme };
export type { BridgeEnvelope };
export type {
  BridgeReady,
  BridgeInit,
  BridgeThemeChange,
  BridgeResize,
  BridgeActivate,
  BridgePing,
  BridgePong,
  BridgeControlValue,
} from "../contract/generated";
