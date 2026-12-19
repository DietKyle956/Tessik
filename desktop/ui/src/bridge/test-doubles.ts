import type { BridgeHostTimers } from "./parent";

export class FakeElement {
  readonly tagName: string;
  private attrs = new Map<string, string>();
  children: FakeElement[] = [];
  parentNode: FakeElement | null = null;
  textContent = "";
  text = "";
  dataset: Record<string, string | undefined> = {};
  scrollHeight?: number;
  name?: string;
  type?: string;
  value?: string;
  checked?: boolean;
  pauseAnimationsCalls = 0;
  unpauseAnimationsCalls = 0;

  constructor(tagName: string) {
    this.tagName = tagName.toUpperCase();
  }

  get attributes(): Array<{ name: string; value: string }> {
    return Array.from(this.attrs.entries(), ([name, value]) => ({
      name,
      value,
    }));
  }

  getAttribute(name: string): string | null {
    const value = this.attrs.get(name);
    return value === undefined ? null : value;
  }

  setAttribute(name: string, value: string): void {
    this.attrs.set(name, String(value));
  }

  removeAttribute(name: string): void {
    this.attrs.delete(name);
  }

  hasAttribute(name: string): boolean {
    return this.attrs.has(name);
  }

  appendChild(child: unknown): unknown {
    if (!(child instanceof FakeElement)) return child;
    child.parentNode = this;
    this.children.push(child);
    return child;
  }

  removeChild(child: unknown): unknown {
    if (!(child instanceof FakeElement)) return child;
    const index = this.children.indexOf(child);
    if (index >= 0) this.children.splice(index, 1);
    child.parentNode = null;
    return child;
  }

  replaceChild(newChild: unknown, oldChild: unknown): unknown {
    if (
      !(newChild instanceof FakeElement) ||
      !(oldChild instanceof FakeElement)
    ) {
      return oldChild;
    }
    const index = this.children.indexOf(oldChild);
    if (index >= 0) {
      this.children[index] = newChild;
      newChild.parentNode = this;
      oldChild.parentNode = null;
    }
    return oldChild;
  }

  remove(): void {
    this.parentNode?.removeChild(this);
  }

  pauseAnimations(): void {
    this.pauseAnimationsCalls += 1;
  }

  unpauseAnimations(): void {
    this.unpauseAnimationsCalls += 1;
  }
}

export class FakeAnimation {
  pauseCalls = 0;
  playCalls = 0;

  pause(): void {
    this.pauseCalls += 1;
  }

  play(): void {
    this.playCalls += 1;
  }
}

export class FakeDocument {
  head = new FakeElement("HEAD");
  documentElement = new FakeElement("HTML");
  body = new FakeElement("BODY");
  currentScript: FakeElement | null = null;
  scripts: FakeElement[] = [];
  svgs: FakeElement[] = [];
  controls: FakeElement[] = [];
  meta: FakeElement | null = null;
  animations: FakeAnimation[] | null = null;

  querySelector(selector: string): FakeElement | null {
    if (selector.includes('meta[name="tessik-document-id"]')) {
      return this.meta;
    }
    return null;
  }

  querySelectorAll(selector: string): FakeElement[] {
    if (selector === "script") return this.scripts;
    if (selector === "svg") return this.svgs;
    if (selector === "input,textarea,select") return this.controls;
    return [];
  }

  createElement(tagName: string): FakeElement {
    return new FakeElement(tagName);
  }

  getAnimations(): FakeAnimation[] {
    return this.animations ?? [];
  }
}

export class FakeParentTarget {
  messages: Array<{ message: unknown; targetOrigin: string }> = [];

  postMessage(message: unknown, targetOrigin: string): void {
    this.messages.push({ message, targetOrigin });
  }

  clear(): void {
    this.messages = [];
  }
}

export class FakeResizeObserver {
  static instances: FakeResizeObserver[] = [];

  readonly observed: unknown[] = [];
  disconnected = false;
  private readonly callback: () => void;

  constructor(callback: () => void) {
    this.callback = callback;
    FakeResizeObserver.instances.push(this);
  }

  observe(target: unknown): void {
    this.observed.push(target);
  }

  disconnect(): void {
    this.disconnected = true;
  }

  trigger(): void {
    this.callback();
  }
}

export class FakeChildWindow {
  parent: FakeParentTarget | null;
  tessikBridge?: unknown;
  ResizeObserver?: new (callback: () => void) => FakeResizeObserver;
  private listeners = new Map<string, Set<(event: unknown) => void>>();

  constructor(parent: FakeParentTarget | null = new FakeParentTarget()) {
    this.parent = parent;
  }

  addEventListener(type: string, listener: (event: unknown) => void): void {
    let set = this.listeners.get(type);
    if (!set) {
      set = new Set();
      this.listeners.set(type, set);
    }
    set.add(listener);
  }

  removeEventListener(type: string, listener: (event: unknown) => void): void {
    this.listeners.get(type)?.delete(listener);
  }

  dispatch(type: string, event: unknown): void {
    const listeners = Array.from(this.listeners.get(type) ?? []);
    for (const listener of listeners) listener(event);
  }

  listenerCount(type: string): number {
    return this.listeners.get(type)?.size ?? 0;
  }

  dispatchMessage(data: unknown, source: unknown = this.parent): void {
    this.dispatch("message", { source, data });
  }
}

export class FakeMessageTarget {
  private listeners = new Map<string, Set<(event: unknown) => void>>();

  addEventListener(type: string, listener: (event: unknown) => void): void {
    let set = this.listeners.get(type);
    if (!set) {
      set = new Set();
      this.listeners.set(type, set);
    }
    set.add(listener);
  }

  removeEventListener(type: string, listener: (event: unknown) => void): void {
    this.listeners.get(type)?.delete(listener);
  }

  dispatch(type: string, event: unknown): void {
    const listeners = Array.from(this.listeners.get(type) ?? []);
    for (const listener of listeners) listener(event);
  }

  listenerCount(type: string): number {
    return this.listeners.get(type)?.size ?? 0;
  }
}

export class FakeFrameWindow {
  messages: Array<{ message: unknown; targetOrigin: string }> = [];

  postMessage(message: unknown, targetOrigin: string): void {
    this.messages.push({ message, targetOrigin });
  }

  clear(): void {
    this.messages = [];
  }
}

export class FakeFrame {
  contentWindow: FakeFrameWindow | null;

  constructor(contentWindow: FakeFrameWindow | null = new FakeFrameWindow()) {
    this.contentWindow = contentWindow;
  }
}

export class FakeTimers implements BridgeHostTimers {
  private nextId = 1;
  private intervals = new Map<
    number,
    { callback: () => void; intervalMs: number }
  >();
  private timeouts = new Map<
    number,
    { callback: () => void; timeoutMs: number }
  >();
  cleared: unknown[] = [];

  setInterval(callback: () => void, intervalMs: number): unknown {
    const id = this.nextId;
    this.nextId += 1;
    this.intervals.set(id, { callback, intervalMs });
    return id;
  }

  clearInterval(handle: unknown): void {
    this.cleared.push(handle);
    if (typeof handle === "number") {
      this.intervals.delete(handle);
    }
  }

  setTimeout(callback: () => void, timeoutMs: number): unknown {
    const id = this.nextId;
    this.nextId += 1;
    this.timeouts.set(id, { callback, timeoutMs });
    return id;
  }

  clearTimeout(handle: unknown): void {
    this.cleared.push(handle);
    if (typeof handle === "number") {
      this.timeouts.delete(handle);
    }
  }

  tick(): void {
    for (const [id, entry] of Array.from(this.intervals.entries())) {
      if (this.intervals.has(id)) entry.callback();
    }
    for (const [id, entry] of Array.from(this.timeouts.entries())) {
      if (this.timeouts.has(id)) {
        this.timeouts.delete(id);
        entry.callback();
      }
    }
  }

  activeCount(): number {
    return this.intervals.size + this.timeouts.size;
  }

  timeoutActiveCount(): number {
    return this.timeouts.size;
  }

  intervalMsList(): number[] {
    return Array.from(this.intervals.values(), (entry) => entry.intervalMs);
  }

  timeoutMsList(): number[] {
    return Array.from(this.timeouts.values(), (entry) => entry.timeoutMs);
  }
}

export class FakeVisibilityDocument {
  hidden = false;
  visibilityState = "visible";
  private listeners = new Set<() => void>();

  addEventListener(type: string, listener: () => void): void {
    if (type === "visibilitychange") this.listeners.add(listener);
  }

  removeEventListener(type: string, listener: () => void): void {
    if (type === "visibilitychange") this.listeners.delete(listener);
  }

  dispatchVisibilityChange(hidden: boolean): void {
    this.hidden = hidden;
    this.visibilityState = hidden ? "hidden" : "visible";
    for (const listener of Array.from(this.listeners)) listener();
  }

  listenerCount(): number {
    return this.listeners.size;
  }
}
