import {
  BridgeOpenerKind,
  BridgeTheme,
  decodeBridgeEnvelope,
  type BridgeDeclaredSurface,
  type BridgeEnvelope,
} from "../contract/generated";
import {
  BRIDGE_ACTION_ID_MAX_BYTES,
  BRIDGE_CONTROL_NAME_MAX_BYTES,
  BRIDGE_DOCUMENT_ID_MAX_BYTES,
  BRIDGE_DRAFT_MAX_CHARS,
  BRIDGE_EXPAND_STATE_MAX_BYTES,
  BRIDGE_FIND_COUNT_MAX,
  BRIDGE_FIND_MARKS_MAX,
  BRIDGE_FIND_OFFSET_MAX,
  BRIDGE_FIND_PAGE_INDEX_MAX,
  BRIDGE_FIND_WORDS_MAX,
  BRIDGE_FIND_WORD_MAX_BYTES,
  BRIDGE_KEY_MAX_BYTES,
  BRIDGE_MAX_ACTION_IDS,
  BRIDGE_MAX_ANSWERS,
  BRIDGE_MAX_DECLARED_READS,
  BRIDGE_MAX_DRAFT_ENTRIES,
  BRIDGE_MAX_EXPAND_PARTS,
  BRIDGE_MAX_OPENER_ARTIFACTS,
  BRIDGE_MAX_OPENER_LINKS,
  BRIDGE_PROTOCOL_VERSION,
  BRIDGE_QUESTIONS_MAX,
  BRIDGE_REQUEST_ID_MAX_BYTES,
  BRIDGE_RESIZE_HEIGHT_MAX,
  BRIDGE_TEXT_SCALE_MAX,
  BRIDGE_TEXT_SCALE_MIN,
  BRIDGE_VALUE_MAX_BYTES,
} from "./constants";

const TOP_LEVEL_KEYS = ["type", "content"] as const;
const NESTED_CONTROL_KEYS = ["name", "value"] as const;
const NESTED_SURFACE_KEYS = [
  "actionIds",
  "questions",
  "reads",
  "expandParts",
  "openerArtifacts",
  "openerExternalLinks",
  "openerDraftInsertion",
] as const;
const DECLARED_ID_MAX_BYTES = 128;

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
      "surface",
      "held",
    ],
    allowed: [
      "documentId",
      "theme",
      "textScale",
      "answers",
      "draft",
      "surface",
      "expandState",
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
  collect: {
    required: ["documentId", "requestId"],
    allowed: ["documentId", "requestId"],
  },
  collected: {
    required: ["documentId", "requestId", "values"],
    allowed: ["documentId", "requestId", "values"],
  },
  action: {
    required: ["documentId", "actionId", "value"],
    allowed: ["documentId", "actionId", "value"],
  },
  read_text: {
    required: ["documentId", "requestId", "targetId"],
    allowed: ["documentId", "requestId", "targetId"],
  },
  read_text_result: {
    required: ["documentId", "requestId", "targetId", "text"],
    allowed: ["documentId", "requestId", "targetId", "text"],
  },
  expand_request: {
    required: ["documentId", "partId", "state"],
    allowed: ["documentId", "partId", "state"],
  },
  find_page: {
    required: ["documentId", "pageIndex", "words"],
    allowed: ["documentId", "pageIndex", "words"],
  },
  find_marks: {
    required: ["documentId", "pageIndex", "marks", "count"],
    allowed: ["documentId", "pageIndex", "marks", "count"],
  },
  key_offer: {
    required: [
      "documentId",
      "key",
      "code",
      "ctrlKey",
      "altKey",
      "shiftKey",
      "metaKey",
    ],
    allowed: [
      "documentId",
      "key",
      "code",
      "ctrlKey",
      "altKey",
      "shiftKey",
      "metaKey",
    ],
  },
  opener_request: {
    required: ["documentId", "kind", "value"],
    allowed: ["documentId", "kind", "value"],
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

function validateRequestId(requestId: string): boolean {
  return (
    requestId.length > 0 &&
    utf8ByteLength(requestId) <= BRIDGE_REQUEST_ID_MAX_BYTES
  );
}

function validateTargetId(targetId: string): boolean {
  return (
    targetId.length > 0 &&
    utf8ByteLength(targetId) <= DECLARED_ID_MAX_BYTES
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

function validateStringArray(
  values: readonly string[],
  maxEntries: number,
  maxBytes: number,
): boolean {
  if (values.length > maxEntries) return false;
  const seen = new Set<string>();
  for (const value of values) {
    if (value.length === 0) return false;
    if (utf8ByteLength(value) > maxBytes) return false;
    if (seen.has(value)) return false;
    seen.add(value);
  }
  return true;
}

function isUnsafeUrlChar(codePoint: number): boolean {
  return (
    codePoint <= 0x1f ||
    codePoint === 0x20 ||
    (codePoint >= 0x7f && codePoint <= 0xa0) ||
    codePoint === 0x1680 ||
    (codePoint >= 0x2000 && codePoint <= 0x200a) ||
    codePoint === 0x2028 ||
    codePoint === 0x2029 ||
    codePoint === 0x202f ||
    codePoint === 0x205f ||
    codePoint === 0x3000
  );
}

function validateSafeHttpUrl(value: string): boolean {
  for (const character of value) {
    const codePoint = character.codePointAt(0);
    if (codePoint === undefined || isUnsafeUrlChar(codePoint)) return false;
  }
  let rest: string;
  if (value.slice(0, 7).toLowerCase() === "http://") {
    rest = value.slice(7);
  } else if (value.slice(0, 8).toLowerCase() === "https://") {
    rest = value.slice(8);
  } else {
    return false;
  }
  if (rest.length === 0 || rest.startsWith("/") || rest.includes("\\")) {
    return false;
  }
  let authorityEnd = rest.length;
  for (let index = 0; index < rest.length; index += 1) {
    const character = rest[index];
    if (character === "/" || character === "?" || character === "#") {
      authorityEnd = index;
      break;
    }
  }
  const authority = rest.slice(0, authorityEnd);
  if (
    authority.length === 0 ||
    authority.includes("@") ||
    authority.includes("\\")
  ) {
    return false;
  }
  let host: string;
  if (authority.startsWith("[")) {
    const withoutOpen = authority.slice(1);
    const close = withoutOpen.indexOf("]");
    if (close === -1 || close === 0) return false;
    const after = withoutOpen.slice(close + 1);
    if (after.length > 0 && !after.startsWith(":")) return false;
    host = withoutOpen.slice(0, close);
  } else {
    const segments = authority.split(":");
    host = segments[0] ?? "";
    if (host.length === 0) return false;
    if (segments.length > 2) return false;
  }
  return host.length > 0;
}

function validateDeclaredSurface(surface: BridgeDeclaredSurface): boolean {
  if (
    !validateStringArray(
      surface.actionIds,
      BRIDGE_MAX_ACTION_IDS,
      BRIDGE_ACTION_ID_MAX_BYTES,
    )
  ) {
    return false;
  }
  if (
    !validateStringArray(
      surface.questions,
      BRIDGE_QUESTIONS_MAX,
      BRIDGE_CONTROL_NAME_MAX_BYTES,
    )
  ) {
    return false;
  }
  if (
    !validateStringArray(
      surface.reads,
      BRIDGE_MAX_DECLARED_READS,
      DECLARED_ID_MAX_BYTES,
    )
  ) {
    return false;
  }
  if (
    !validateStringArray(
      surface.expandParts,
      BRIDGE_MAX_EXPAND_PARTS,
      DECLARED_ID_MAX_BYTES,
    )
  ) {
    return false;
  }
  if (
    !validateStringArray(
      surface.openerArtifacts,
      BRIDGE_MAX_OPENER_ARTIFACTS,
      DECLARED_ID_MAX_BYTES,
    )
  ) {
    return false;
  }
  if (surface.openerExternalLinks.length > BRIDGE_MAX_OPENER_LINKS) {
    return false;
  }
  const links = new Set<string>();
  for (const link of surface.openerExternalLinks) {
    if (utf8ByteLength(link) > BRIDGE_VALUE_MAX_BYTES) return false;
    if (!validateSafeHttpUrl(link)) return false;
    if (links.has(link)) return false;
    links.add(link);
  }
  return typeof surface.openerDraftInsertion === "boolean";
}

function isUnsignedIntegerInRange(
  value: number,
  max: number,
): boolean {
  return Number.isInteger(value) && value >= 0 && value <= max;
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
      if (!validateDeclaredSurface(content.surface)) return false;
      const declaredQuestions = new Set(content.surface.questions);
      if (
        !validateControlEntries(
          content.answers,
          BRIDGE_MAX_ANSWERS,
          (value) => utf8ByteLength(value) <= BRIDGE_VALUE_MAX_BYTES,
        )
      ) {
        return false;
      }
      for (const answer of content.answers) {
        if (!declaredQuestions.has(answer.name)) return false;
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
      for (const entry of content.draft) {
        if (!declaredQuestions.has(entry.name)) return false;
      }
      if (
        content.expandState !== undefined &&
        utf8ByteLength(content.expandState) > BRIDGE_EXPAND_STATE_MAX_BYTES
      ) {
        return false;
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
        isUnsignedIntegerInRange(height, BRIDGE_RESIZE_HEIGHT_MAX)
      );
    }
    case "activate":
    case "ping":
    case "pong": {
      return validateDocumentId(envelope.content.documentId);
    }
    case "collect": {
      return (
        validateDocumentId(envelope.content.documentId) &&
        validateRequestId(envelope.content.requestId)
      );
    }
    case "collected": {
      if (!validateDocumentId(envelope.content.documentId)) return false;
      if (!validateRequestId(envelope.content.requestId)) return false;
      return validateControlEntries(
        envelope.content.values,
        BRIDGE_QUESTIONS_MAX,
        (value) => utf8ByteLength(value) <= BRIDGE_VALUE_MAX_BYTES,
      );
    }
    case "action": {
      const { actionId, value } = envelope.content;
      return (
        validateDocumentId(envelope.content.documentId) &&
        actionId.length > 0 &&
        utf8ByteLength(actionId) <= BRIDGE_ACTION_ID_MAX_BYTES &&
        utf8ByteLength(value) <= BRIDGE_VALUE_MAX_BYTES
      );
    }
    case "read_text": {
      return (
        validateDocumentId(envelope.content.documentId) &&
        validateRequestId(envelope.content.requestId) &&
        validateTargetId(envelope.content.targetId)
      );
    }
    case "read_text_result": {
      return (
        validateDocumentId(envelope.content.documentId) &&
        validateRequestId(envelope.content.requestId) &&
        validateTargetId(envelope.content.targetId) &&
        utf8ByteLength(envelope.content.text) <= BRIDGE_VALUE_MAX_BYTES
      );
    }
    case "expand_request": {
      const { partId, state } = envelope.content;
      return (
        validateDocumentId(envelope.content.documentId) &&
        partId.length > 0 &&
        utf8ByteLength(partId) <= DECLARED_ID_MAX_BYTES &&
        utf8ByteLength(state) <= BRIDGE_EXPAND_STATE_MAX_BYTES
      );
    }
    case "find_page": {
      const { pageIndex, words } = envelope.content;
      if (!validateDocumentId(envelope.content.documentId)) return false;
      if (!isUnsignedIntegerInRange(pageIndex, BRIDGE_FIND_PAGE_INDEX_MAX)) {
        return false;
      }
      if (words.length > BRIDGE_FIND_WORDS_MAX) return false;
      for (const word of words) {
        if (utf8ByteLength(word) > BRIDGE_FIND_WORD_MAX_BYTES) return false;
      }
      return true;
    }
    case "find_marks": {
      const { pageIndex, marks, count } = envelope.content;
      if (!validateDocumentId(envelope.content.documentId)) return false;
      if (!isUnsignedIntegerInRange(pageIndex, BRIDGE_FIND_PAGE_INDEX_MAX)) {
        return false;
      }
      if (marks.length > BRIDGE_FIND_MARKS_MAX) return false;
      for (const mark of marks) {
        if (!isUnsignedIntegerInRange(mark, BRIDGE_FIND_OFFSET_MAX)) {
          return false;
        }
      }
      return isUnsignedIntegerInRange(count, BRIDGE_FIND_COUNT_MAX);
    }
    case "key_offer": {
      const { key, code } = envelope.content;
      return (
        validateDocumentId(envelope.content.documentId) &&
        key.length > 0 &&
        utf8ByteLength(key) <= BRIDGE_KEY_MAX_BYTES &&
        code.length > 0 &&
        utf8ByteLength(code) <= BRIDGE_KEY_MAX_BYTES
      );
    }
    case "opener_request": {
      const { kind, value } = envelope.content;
      if (!validateDocumentId(envelope.content.documentId)) return false;
      if (value.length === 0) return false;
      if (utf8ByteLength(value) > BRIDGE_VALUE_MAX_BYTES) return false;
      if (
        kind === BridgeOpenerKind.ExternalLink &&
        !validateSafeHttpUrl(value)
      ) {
        return false;
      }
      return true;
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
  if (!hasOwn(VARIANT_SPECS, tag)) return null;
  const spec = VARIANT_SPECS[tag];
  if (spec === undefined) return null;

  const content = root["content"];
  if (!isPlainRecord(content)) return null;
  if (!allKeysAllowed(content, spec.allowed)) return null;
  for (const field of spec.required) {
    if (!hasOwn(content, field)) return null;
  }

  let decodeRoot = root;
  let normalizedContent = content;
  if (tag === "init") {
    for (const optional of ["textScale", "expandState"] as const) {
      if (hasOwn(content, optional) && content[optional] === null) {
        if (normalizedContent === content) {
          normalizedContent = { ...content };
        }
        delete normalizedContent[optional];
      }
    }
    if (hasOwn(normalizedContent, "textScale")) {
      const textScale = normalizedContent["textScale"];
      if (typeof textScale !== "number" || !Number.isFinite(textScale)) {
        return null;
      }
    }
    for (const field of ["answers", "draft"] as const) {
      const entries = normalizedContent[field];
      if (Array.isArray(entries)) {
        for (const entry of entries) {
          if (
            isPlainRecord(entry) &&
            !hasExactKeys(entry, NESTED_CONTROL_KEYS)
          ) {
            return null;
          }
        }
      }
    }
    if (hasOwn(normalizedContent, "surface")) {
      const surface = normalizedContent["surface"];
      if (
        !isPlainRecord(surface) ||
        !hasExactKeys(surface, NESTED_SURFACE_KEYS)
      ) {
        return null;
      }
    }
    if (normalizedContent !== content) {
      decodeRoot = { ...root, content: normalizedContent };
    }
  }
  if (tag === "collected") {
    const entries = normalizedContent["values"];
    if (Array.isArray(entries)) {
      for (const entry of entries) {
        if (
          isPlainRecord(entry) &&
          !hasExactKeys(entry, NESTED_CONTROL_KEYS)
        ) {
          return null;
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
  switch (envelope.type) {
    case "ready":
    case "resize":
    case "pong":
    case "collected":
    case "action":
    case "read_text":
    case "expand_request":
    case "find_page":
    case "opener_request":
      return true;
    default:
      return false;
  }
}

/** Returns true for envelopes the host sends to the child. */
export function isHostToChild(envelope: BridgeEnvelope): boolean {
  switch (envelope.type) {
    case "init":
    case "theme":
    case "activate":
    case "ping":
    case "collect":
    case "read_text_result":
    case "find_marks":
    case "key_offer":
      return true;
    default:
      return false;
  }
}

export { BridgeOpenerKind, BridgeTheme };
export type { BridgeEnvelope };
export type {
  BridgeReady,
  BridgeInit,
  BridgeDeclaredSurface,
  BridgeThemeChange,
  BridgeResize,
  BridgeActivate,
  BridgePing,
  BridgePong,
  BridgeControlValue,
  BridgeCollect,
  BridgeCollected,
  BridgeActionRaise,
  BridgeReadText,
  BridgeReadTextResult,
  BridgeExpandRequest,
  BridgeFindPage,
  BridgeFindMarks,
  BridgeKeyOffer,
  BridgeOpenerRequest,
} from "../contract/generated";
