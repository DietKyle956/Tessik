/**
 * Held-until-activate motion control for card documents.
 *
 * Prepared held documents must ensure body scripts are pre-paused and marked
 * held at assembly time (for example type="text/x-tessik-held" plus
 * data-tessik-original-type="module") because a script running in the head
 * cannot intercept scripts the parser executes later in the body. This runtime
 * records and restores those inline scripts when the host activates the frame.
 */

const HELD_SCRIPT_TYPE = "text/x-tessik-held";
// Mirrors `script_type_is_javascript` in `crates/tessik-core/src/card_body.rs`
// so every inline script the host pre-marks held is restored on activate.
const JS_SCRIPT_TYPES: Readonly<Record<string, true>> = {
  "application/ecmascript": true,
  "application/javascript": true,
  "application/x-ecmascript": true,
  "application/x-javascript": true,
  "text/ecmascript": true,
  "text/javascript": true,
  "text/javascript1.0": true,
  "text/javascript1.1": true,
  "text/javascript1.2": true,
  "text/javascript1.3": true,
  "text/javascript1.4": true,
  "text/javascript1.5": true,
  "text/jscript": true,
  "text/livescript": true,
  "text/x-ecmascript": true,
  "text/x-javascript": true,
};

function isHtmlWhitespace(ch: string): boolean {
  return (
    ch === " " ||
    ch === "\t" ||
    ch === "\n" ||
    ch === "\r" ||
    ch === "\u000C"
  );
}

function trimHtmlWhitespace(value: string): string {
  let start = 0;
  let end = value.length;
  while (start < end && isHtmlWhitespace(value.charAt(start))) start += 1;
  while (end > start && isHtmlWhitespace(value.charAt(end - 1))) end -= 1;
  return value.slice(start, end);
}

function isJavascriptScriptType(rawType: string): boolean {
  const trimmed = trimHtmlWhitespace(rawType);
  if (trimmed.length === 0) return true;
  const lower = trimmed.toLowerCase();
  if (lower === "module") return true;
  const semicolon = lower.indexOf(";");
  const essence = trimHtmlWhitespace(
    semicolon === -1 ? lower : lower.slice(0, semicolon),
  );
  return JS_SCRIPT_TYPES[essence] === true;
}

const HELD_STYLE_CSS =
  "*, *::before, *::after { animation-play-state: paused !important; transition-duration: 0s !important; }";

interface StructuralAttributes {
  readonly length?: number;
  [index: number]: unknown;
  item?(index: number): unknown;
  [Symbol.iterator]?(): Iterator<unknown>;
}

export interface BridgeElement {
  getAttribute?(name: string): string | null;
  setAttribute?(name: string, value: string): void;
  removeAttribute?(name: string): void;
  hasAttribute?(name: string): boolean;
  parentNode?: {
    replaceChild?(newChild: unknown, oldChild: unknown): unknown;
    removeChild?(child: unknown): unknown;
  } | null;
  attributes?: StructuralAttributes | unknown[] | null;
  textContent?: string | null;
  text?: string;
  appendChild?(child: unknown): unknown;
  remove?(): void;
  scrollHeight?: number;
  style?: unknown;
  dataset?: Record<string, unknown>;
  tagName?: string;
  name?: string;
  type?: string;
  value?: string;
  checked?: boolean;
}

export interface MotionDocument {
  currentScript?: BridgeElement | null;
  head?: BridgeElement | null;
  documentElement?: BridgeElement | null;
  body?: BridgeElement | null;
  querySelectorAll(selector: string): unknown;
  createElement?(tagName: string): BridgeElement;
  getAnimations?(): unknown;
}

interface PausableAnimation {
  pause(): void;
  play(): void;
}

interface HeldScript {
  element: BridgeElement;
  originalType: string;
}

interface ScriptState {
  originalType: string;
  alreadyHeld: boolean;
  executable: boolean;
}

function readScriptState(script: BridgeElement): ScriptState {
  const rawType = getAttribute(script, "type") ?? "";
  const normalizedType = rawType.trim().toLowerCase();
  const heldMarker = getAttribute(script, "data-tessik-held");
  const originalMarker = getAttribute(script, "data-tessik-original-type");
  const typeIsHeld = normalizedType === HELD_SCRIPT_TYPE;
  const alreadyHeld =
    typeIsHeld || heldMarker === "true" || originalMarker !== null;
  let originalType: string;
  if (!alreadyHeld) {
    originalType = rawType;
  } else if (originalMarker !== null) {
    originalType = originalMarker;
  } else if (typeIsHeld) {
    originalType = "";
  } else {
    originalType = rawType;
  }
  return {
    originalType,
    alreadyHeld,
    executable: isJavascriptScriptType(originalType),
  };
}

function getAttribute(element: BridgeElement, name: string): string | null {
  if (typeof element.getAttribute === "function") {
    const value = element.getAttribute(name);
    return value === undefined ? null : value;
  }
  return null;
}

function hasAttribute(element: BridgeElement, name: string): boolean {
  if (typeof element.hasAttribute === "function") {
    return element.hasAttribute(name);
  }
  return getAttribute(element, name) !== null;
}

function setAttribute(
  element: BridgeElement,
  name: string,
  value: string,
): void {
  element.setAttribute?.(name, value);
}

function removeAttribute(element: BridgeElement, name: string): void {
  if (typeof element.removeAttribute === "function") {
    element.removeAttribute(name);
  } else {
    element.setAttribute?.(name, "");
  }
}

interface AttributeLike {
  name?: unknown;
  value?: unknown;
}

function readAttributes(element: BridgeElement): Array<{
  name: string;
  value: string;
}> {
  const raw: unknown = element.attributes;
  if (raw === null || raw === undefined) return [];
  const result: Array<{ name: string; value: string }> = [];
  const iterable = raw as Partial<Iterable<unknown>>;
  if (typeof iterable[Symbol.iterator] === "function") {
    for (const item of iterable as Iterable<unknown>) {
      const attribute = item as AttributeLike | null;
      if (attribute && typeof attribute.name === "string") {
        result.push({
          name: attribute.name,
          value:
            attribute.value === undefined || attribute.value === null
              ? ""
              : String(attribute.value),
        });
      }
    }
    return result;
  }
  const arrayLike = raw as StructuralAttributes;
  const length = typeof arrayLike.length === "number" ? arrayLike.length : 0;
  for (let index = 0; index < length; index += 1) {
    const item =
      typeof arrayLike.item === "function"
        ? arrayLike.item(index)
        : arrayLike[index];
    const attribute = item as AttributeLike | null;
    if (attribute && typeof attribute.name === "string") {
      result.push({
        name: attribute.name,
        value:
          attribute.value === undefined || attribute.value === null
            ? ""
            : String(attribute.value),
      });
    }
  }
  return result;
}

function toArray(list: unknown): BridgeElement[] {
  if (list === null || list === undefined) return [];
  const iterable = list as Partial<Iterable<BridgeElement>>;
  if (typeof iterable[Symbol.iterator] === "function") {
    return Array.from(iterable as Iterable<BridgeElement>);
  }
  return Array.from(list as ArrayLike<BridgeElement>);
}

export interface HeldMotion {
  activate(): void;
  dispose(): void;
  isHeld(): boolean;
}

export function holdMotion(doc: MotionDocument): HeldMotion {
  const heldScripts: HeldScript[] = [];
  const trackedScripts = new Set<BridgeElement>();
  const pausedAnimations: PausableAnimation[] = [];
  const pausedSvgs: BridgeElement[] = [];
  let heldStyle: BridgeElement | null = null;
  let finished = false;

  const holdScript = (script: BridgeElement, originalType: string) => {
    trackedScripts.add(script);
    setAttribute(script, "data-tessik-original-type", originalType);
    setAttribute(script, "data-tessik-held", "true");
    setAttribute(script, "type", HELD_SCRIPT_TYPE);
    heldScripts.push({ element: script, originalType });
  };

  const scripts = toArray(doc.querySelectorAll("script"));
  for (const script of scripts) {
    if (script === doc.currentScript) continue;
    if (hasAttribute(script, "data-tessik-bridge")) continue;
    if (trackedScripts.has(script)) continue;
    const state = readScriptState(script);
    if (!state.executable) continue;
    holdScript(script, state.originalType);
  }

  const styleHost = doc.head ?? doc.documentElement ?? null;
  if (styleHost && typeof doc.createElement === "function") {
    const style = doc.createElement("style");
    setAttribute(style, "data-tessik-held-style", "true");
    style.textContent = HELD_STYLE_CSS;
    styleHost.appendChild?.(style);
    heldStyle = style;
  }

  if (typeof doc.getAnimations === "function") {
    for (const animation of toArray(doc.getAnimations())) {
      const pausable = animation as unknown as PausableAnimation;
      if (
        pausable &&
        typeof pausable.pause === "function" &&
        typeof pausable.play === "function"
      ) {
        pausable.pause();
        pausedAnimations.push(pausable);
      }
    }
  }

  const svgs = toArray(doc.querySelectorAll("svg"));
  for (const svg of svgs) {
    const control = svg as unknown as {
      pauseAnimations?: () => void;
      unpauseAnimations?: () => void;
    };
    if (typeof control.pauseAnimations === "function") {
      control.pauseAnimations();
      pausedSvgs.push(svg);
    }
  }

  const removeHeldStyle = () => {
    if (!heldStyle) return;
    const style = heldStyle;
    heldStyle = null;
    if (typeof style.remove === "function") {
      style.remove();
    } else {
      style.parentNode?.removeChild?.(style);
    }
  };

  const resumeMotion = () => {
    removeHeldStyle();
    for (const animation of pausedAnimations) {
      animation.play();
    }
    pausedAnimations.length = 0;
    for (const svg of pausedSvgs) {
      const control = svg as unknown as { unpauseAnimations?: () => void };
      control.unpauseAnimations?.();
    }
    pausedSvgs.length = 0;
  };

  const discoverPreMarkedScripts = () => {
    for (const script of toArray(doc.querySelectorAll("script"))) {
      if (script === doc.currentScript) continue;
      if (hasAttribute(script, "data-tessik-bridge")) continue;
      if (trackedScripts.has(script)) continue;
      const state = readScriptState(script);
      if (!state.alreadyHeld || !state.executable) continue;
      holdScript(script, state.originalType);
    }
  };

  const restoreInlineScripts = () => {
    for (const held of heldScripts) {
      const oldScript = held.element;
      if (hasAttribute(oldScript, "src")) {
        // External scripts are never restored or executed by the bridge.
        continue;
      }
      const parent = oldScript.parentNode;
      if (
        !parent ||
        typeof parent.replaceChild !== "function" ||
        typeof doc.createElement !== "function"
      ) {
        continue;
      }
      const replacement = doc.createElement("script");
      for (const attribute of readAttributes(oldScript)) {
        if (
          attribute.name === "type" ||
          attribute.name === "data-tessik-held" ||
          attribute.name === "data-tessik-original-type"
        ) {
          continue;
        }
        setAttribute(replacement, attribute.name, attribute.value);
      }
      if (held.originalType.length > 0) {
        setAttribute(replacement, "type", held.originalType);
      } else {
        removeAttribute(replacement, "type");
      }
      const textContent =
        typeof oldScript.textContent === "string"
          ? oldScript.textContent
          : "";
      const textProperty =
        typeof oldScript.text === "string" ? oldScript.text : "";
      const sourceText =
        textContent.length > 0 ? textContent : textProperty;
      replacement.textContent = sourceText;
      replacement.text = sourceText;
      parent.replaceChild(replacement, oldScript);
    }
    heldScripts.length = 0;
    trackedScripts.clear();
  };

  return {
    activate() {
      if (finished) return;
      finished = true;
      discoverPreMarkedScripts();
      restoreInlineScripts();
      resumeMotion();
    },
    dispose() {
      if (finished) return;
      finished = true;
      heldScripts.length = 0;
      trackedScripts.clear();
      resumeMotion();
    },
    isHeld() {
      return !finished;
    },
  };
}
