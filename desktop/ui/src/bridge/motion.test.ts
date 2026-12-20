import { describe, expect, test } from "bun:test";
import { holdMotion } from "./motion";
import { FakeAnimation, FakeDocument, FakeElement } from "./test-doubles";

function addScript(
  doc: FakeDocument,
  options: {
    type?: string;
    id?: string;
    src?: string;
    bridge?: boolean;
    text?: string;
    held?: boolean;
    originalType?: string;
  } = {},
): FakeElement {
  const script = new FakeElement("script");
  if (options.type !== undefined) script.setAttribute("type", options.type);
  if (options.id !== undefined) script.setAttribute("id", options.id);
  if (options.src !== undefined) script.setAttribute("src", options.src);
  if (options.bridge) script.setAttribute("data-tessik-bridge", "");
  if (options.held) script.setAttribute("data-tessik-held", "true");
  if (options.originalType !== undefined) {
    script.setAttribute("data-tessik-original-type", options.originalType);
  }
  script.textContent = options.text ?? "";
  script.text = options.text ?? "";
  doc.body.appendChild(script);
  doc.scripts.push(script);
  return script;
}



describe("holdMotion", () => {
  test("pauses JS scripts and skips current script, bridge scripts, and data scripts", () => {
    const doc = new FakeDocument();
    const plain = addScript(doc, { id: "plain" });
    const module = addScript(doc, { type: "module", id: "mod" });
    const classic = addScript(doc, {
      type: "application/javascript",
      id: "classic",
    });
    const ecma = addScript(doc, {
      type: "Text/ECMAScript",
      id: "ecma",
    });
    const data = addScript(doc, { type: "application/json", id: "data" });
    const bridge = addScript(doc, { bridge: true, id: "bridge" });
    const current = addScript(doc, { id: "current" });
    doc.currentScript = current;

    const motion = holdMotion(doc);
    expect(motion.isHeld()).toBe(true);

    for (const script of [plain, module, classic, ecma]) {
      expect(script.getAttribute("type")).toBe("text/x-tessik-held");
      expect(script.getAttribute("data-tessik-held")).toBe("true");
    }
    expect(plain.getAttribute("data-tessik-original-type")).toBe("");
    expect(module.getAttribute("data-tessik-original-type")).toBe("module");
    expect(classic.getAttribute("data-tessik-original-type")).toBe(
      "application/javascript",
    );
    expect(ecma.getAttribute("data-tessik-original-type")).toBe(
      "Text/ECMAScript",
    );
    expect(data.getAttribute("type")).toBe("application/json");
    expect(data.getAttribute("data-tessik-held")).toBeNull();
    expect(bridge.getAttribute("type")).toBeNull();
    expect(bridge.getAttribute("data-tessik-held")).toBeNull();
    expect(current.getAttribute("type")).toBeNull();
    expect(current.getAttribute("data-tessik-held")).toBeNull();

    motion.dispose();
  });

  test("preserves pre-marked held scripts and their original type", () => {
    const doc = new FakeDocument();
    const preMarked = addScript(doc, {
      type: "text/x-tessik-held",
      held: true,
      originalType: "module",
      id: "pre",
      text: "console.log(1)",
    });
    const motion = holdMotion(doc);
    expect(preMarked.getAttribute("data-tessik-original-type")).toBe("module");
    expect(preMarked.getAttribute("type")).toBe("text/x-tessik-held");
    motion.activate();
    expect(doc.body.children.length).toBe(1);
    const replacement = doc.body.children[0];
    expect(replacement.getAttribute("type")).toBe("module");
    expect(replacement.getAttribute("id")).toBe("pre");
    expect(replacement.textContent).toBe("console.log(1)");
  });

  test("discovered pre-marked body scripts restore on activate only once", () => {
    const doc = new FakeDocument();
    const motion = holdMotion(doc);

    const classic = addScript(doc, {
      id: "body-classic",
      type: "text/x-tessik-held",
      held: true,
      originalType: "",
      text: "bodyClassic()",
    });
    const moduleScript = addScript(doc, {
      id: "body-module",
      type: "text/x-tessik-held",
      held: true,
      originalType: "module",
      text: "export {}",
    });
    const data = addScript(doc, {
      id: "data",
      type: "application/json",
      text: '{"a":1}',
    });
    const plain = addScript(doc, {
      id: "plain",
      type: "text/javascript",
      text: "notPreMarked()",
    });
    const external = addScript(doc, {
      id: "external",
      type: "text/x-tessik-held",
      held: true,
      originalType: "text/javascript",
      src: "https://example.test/held.js",
      text: "ignored",
    });
    const heldData = addScript(doc, {
      id: "held-data",
      type: "text/x-tessik-held",
      held: true,
      originalType: "application/json",
      text: '{"b":2}',
    });

    motion.activate();
    expect(motion.isHeld()).toBe(false);
    expect(doc.body.children.length).toBe(6);

    const restoredClassic = doc.body.children[0];
    expect(restoredClassic).not.toBe(classic);
    expect(restoredClassic.getAttribute("id")).toBe("body-classic");
    expect(restoredClassic.hasAttribute("type")).toBe(false);
    expect(restoredClassic.hasAttribute("data-tessik-held")).toBe(false);
    expect(restoredClassic.hasAttribute("data-tessik-original-type")).toBe(false);
    expect(restoredClassic.textContent).toBe("bodyClassic()");

    const restoredModule = doc.body.children[1];
    expect(restoredModule).not.toBe(moduleScript);
    expect(restoredModule.getAttribute("id")).toBe("body-module");
    expect(restoredModule.getAttribute("type")).toBe("module");
    expect(restoredModule.textContent).toBe("export {}");

    expect(doc.body.children[2]).toBe(data);
    expect(data.getAttribute("type")).toBe("application/json");
    expect(doc.body.children[3]).toBe(plain);
    expect(plain.getAttribute("type")).toBe("text/javascript");
    expect(doc.body.children[4]).toBe(external);
    expect(external.getAttribute("type")).toBe("text/x-tessik-held");
    expect(doc.body.children[5]).toBe(heldData);
    expect(heldData.getAttribute("type")).toBe("text/x-tessik-held");

    const afterFirstActivate = [...doc.body.children];
    motion.activate();
    expect(doc.body.children).toEqual(afterFirstActivate);
    motion.dispose();
  });

  test("pre-marked scripts with every executable JavaScript alias restore on activate", () => {
    const aliases = [
      "",
      "text/javascript",
      "TEXT/JAVASCRIPT",
      "text/javascript; charset=utf-8",
      "text/javascript;version=1.8",
      "application/javascript",
      "application/ecmascript",
      "application/x-ecmascript",
      "application/x-javascript",
      "text/ecmascript",
      "text/javascript1.0",
      "text/javascript1.1",
      "text/javascript1.2",
      "text/javascript1.3",
      "text/javascript1.4",
      "text/javascript1.5",
      "text/jscript",
      "text/livescript",
      "text/x-ecmascript",
      "text/x-javascript",
      " module ",
      "MODULE",
    ];
    const doc = new FakeDocument();
    const motion = holdMotion(doc);
    const preMarked = aliases.map((originalType, index) =>
      addScript(doc, {
        id: `alias-${index}`,
        type: "text/x-tessik-held",
        held: true,
        originalType,
        text: `run(${index})`,
      }),
    );
    const nonJsTypes = [
      "application/json",
      "application/ld+json",
      "text/plain",
      "text/template",
      "text/html",
      "importmap",
      "speculationrules",
      "data-block",
      "application/octet-stream",
    ];
    const nonJs = nonJsTypes.map((originalType, index) =>
      addScript(doc, {
        id: `non-js-${index}`,
        type: "text/x-tessik-held",
        held: true,
        originalType,
        text: `data(${index})`,
      }),
    );
    const unmarkedData = addScript(doc, {
      id: "plain-data",
      type: "application/json",
      text: '{"unmarked":true}',
    });

    motion.activate();

    aliases.forEach((originalType, index) => {
      const restored = doc.body.children[index];
      expect(restored).not.toBe(preMarked[index]);
      expect(restored.getAttribute("id")).toBe(`alias-${index}`);
      expect(restored.getAttribute("type")).toBe(
        originalType.length > 0 ? originalType : null,
      );
      expect(restored.hasAttribute("data-tessik-held")).toBe(false);
      expect(restored.hasAttribute("data-tessik-original-type")).toBe(false);
      expect(restored.textContent).toBe(`run(${index})`);
    });

    const nonJsStart = aliases.length;
    nonJsTypes.forEach((originalType, index) => {
      const untouched = doc.body.children[nonJsStart + index];
      expect(untouched).toBe(nonJs[index]);
      expect(untouched.getAttribute("type")).toBe("text/x-tessik-held");
      expect(untouched.getAttribute("data-tessik-original-type")).toBe(
        originalType,
      );
      expect(untouched.textContent).toBe(`data(${index})`);
    });
    expect(doc.body.children[nonJsStart + nonJsTypes.length]).toBe(
      unmarkedData,
    );
    expect(unmarkedData.getAttribute("type")).toBe("application/json");
    motion.dispose();
  });

  test("injects a held stylesheet and removes it on activate", () => {
    const doc = new FakeDocument();
    const motion = holdMotion(doc);
    const styles = doc.head.children.filter((child) =>
      child.hasAttribute("data-tessik-held-style"),
    );
    expect(styles.length).toBe(1);
    expect(styles[0].tagName).toBe("STYLE");
    expect(styles[0].textContent).toContain("animation-play-state: paused");
    expect(styles[0].textContent).toContain("transition-duration: 0s");
    expect(doc.head.children.length).toBe(1);
    motion.activate();
    expect(doc.head.children.length).toBe(0);
    expect(motion.isHeld()).toBe(false);
  });

  test("pauses and resumes animations and SMIL, idempotently", () => {
    const doc = new FakeDocument();
    const animation = new FakeAnimation();
    doc.animations = [animation];
    const svg = new FakeElement("svg");
    doc.svgs.push(svg);

    const motion = holdMotion(doc);
    expect(animation.pauseCalls).toBe(1);
    expect(animation.playCalls).toBe(0);
    expect(svg.pauseAnimationsCalls).toBe(1);
    expect(svg.unpauseAnimationsCalls).toBe(0);

    motion.activate();
    expect(animation.playCalls).toBe(1);
    expect(svg.unpauseAnimationsCalls).toBe(1);
    expect(motion.isHeld()).toBe(false);

    motion.activate();
    expect(animation.playCalls).toBe(1);
    expect(svg.unpauseAnimationsCalls).toBe(1);
  });

  test("activate restores inline scripts with non-held attributes and original type", () => {
    const doc = new FakeDocument();
    const script = addScript(doc, {
      id: "inline",
      type: "module",
      text: "globalThis.ran = true;",
    });
    script.setAttribute("data-custom", "keep");
    const plain = addScript(doc, {
      id: "plain",
      text: "console.log('plain')",
    });
    const motion = holdMotion(doc);

    const parent = doc.body;
    expect(parent.children.length).toBe(2);
    motion.activate();
    expect(motion.isHeld()).toBe(false);
    expect(parent.children.length).toBe(2);

    const restored = parent.children[0];
    expect(restored).not.toBe(script);
    expect(restored.tagName).toBe("SCRIPT");
    expect(restored.getAttribute("id")).toBe("inline");
    expect(restored.getAttribute("type")).toBe("module");
    expect(restored.getAttribute("data-custom")).toBe("keep");
    expect(restored.hasAttribute("data-tessik-held")).toBe(false);
    expect(restored.hasAttribute("data-tessik-original-type")).toBe(false);
    expect(restored.textContent).toBe("globalThis.ran = true;");

    const restoredPlain = parent.children[1];
    expect(restoredPlain).not.toBe(plain);
    expect(restoredPlain.getAttribute("id")).toBe("plain");
    expect(restoredPlain.hasAttribute("type")).toBe(false);
    expect(restoredPlain.textContent).toBe("console.log('plain')");

    motion.activate();
    expect(parent.children.length).toBe(2);
    expect(parent.children[0]).toBe(restored);
  });

  test("external src scripts are never restored or executed", () => {
    const doc = new FakeDocument();
    const external = addScript(doc, {
      id: "external",
      type: "text/javascript",
      src: "https://example.test/evil.js",
      text: "ignored",
    });
    const inline = addScript(doc, { id: "inline", text: "ok" });
    const motion = holdMotion(doc);
    expect(external.getAttribute("type")).toBe("text/x-tessik-held");

    motion.activate();
    expect(doc.body.children[0]).toBe(external);
    expect(external.getAttribute("type")).toBe("text/x-tessik-held");
    expect(external.hasAttribute("src")).toBe(true);
    expect(doc.body.children[1]).not.toBe(inline);
    expect(doc.body.children[1].getAttribute("id")).toBe("inline");
    const styled = doc.head.children.filter((child) =>
      child.hasAttribute("data-tessik-held-style"),
    );
    expect(styled.length).toBe(0);
  });

  test("dispose cleans up style and motion without executing held scripts", () => {
    const doc = new FakeDocument();
    const script = addScript(doc, { id: "inline", text: "never" });
    const animation = new FakeAnimation();
    doc.animations = [animation];
    const svg = new FakeElement("svg");
    doc.svgs.push(svg);
    const motion = holdMotion(doc);

    motion.dispose();
    expect(motion.isHeld()).toBe(false);
    expect(doc.head.children.length).toBe(0);
    expect(animation.playCalls).toBe(1);
    expect(svg.unpauseAnimationsCalls).toBe(1);
    expect(doc.body.children[0]).toBe(script);

    motion.activate();
    expect(doc.body.children[0]).toBe(script);
    expect(doc.body.children.length).toBe(1);
    motion.dispose();
    expect(animation.playCalls).toBe(1);
  });
});
