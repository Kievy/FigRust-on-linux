// Exercises src/mcp/page/runtime.js against a small fake of the Figma Plugin
// API. Run: node --test tests/
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";

const RUNTIME = readFileSync(new URL("../src/mcp/page/runtime.js", import.meta.url), "utf8");
const AsyncFunction = Object.getPrototypeOf(async () => {}).constructor;

function fakeFigma() {
  const mk = (props, children = []) => {
    const n = { visible: true, opacity: 1, blendMode: "PASS_THROUGH", ...props, children };
    for (const c of children) c.parent = n;
    n.findAll = (f) => {
      const out = [];
      const walk = (x) => (x.children || []).forEach((c) => { if (f(c)) out.push(c); walk(c); });
      walk(n);
      return out;
    };
    n.findAllWithCriteria = ({ types }) => n.findAll((c) => types.includes(c.type));
    n.exportAsync = async (s) => (s.format === "SVG_STRING" ? "<svg/>" : new Uint8Array([137, 80, 78, 71]));
    return n;
  };
  const text = mk({
    id: "1:3", name: "Title", type: "TEXT", x: 24, y: 24, width: 200, height: 32,
    characters: "Hello <world>", fontName: { family: "Inter", style: "Semi Bold" }, fontSize: 24,
    lineHeight: { unit: "PIXELS", value: 32 }, letterSpacing: { unit: "PERCENT", value: 0 },
    textAlignHorizontal: "LEFT", textCase: "ORIGINAL", textDecoration: "NONE",
    fills: [{ type: "SOLID", color: { r: 0, g: 0, b: 0 }, opacity: 1, visible: true }],
    layoutSizingHorizontal: "HUG", layoutSizingVertical: "HUG",
  });
  const icon = mk({ id: "1:4", name: "icon", type: "VECTOR", x: 0, y: 0, width: 16, height: 16, fills: [] });
  const card = mk({
    id: "1:2", name: "Card", type: "FRAME", x: 0, y: 0, width: 320, height: 200,
    layoutMode: "VERTICAL", primaryAxisAlignItems: "MIN", counterAxisAlignItems: "CENTER", itemSpacing: 12,
    paddingTop: 24, paddingRight: 24, paddingBottom: 24, paddingLeft: 24,
    layoutSizingHorizontal: "FIXED", layoutSizingVertical: "HUG",
    fills: [{ type: "SOLID", color: { r: 1, g: 1, b: 1 }, opacity: 1, visible: true, boundVariables: { color: { type: "VARIABLE_ALIAS", id: "V:1" } } }],
    strokes: [], cornerRadius: 12, clipsContent: true,
    effects: [{ type: "DROP_SHADOW", visible: true, color: { r: 0, g: 0, b: 0, a: 0.1 }, offset: { x: 0, y: 4 }, radius: 16, spread: 0 }],
  }, [text, icon]);
  const page = mk({ id: "0:1", name: "Page 1", type: "PAGE", selection: [card], loadAsync: async () => {} }, [card]);
  const root = mk({ id: "0:0", name: "Demo file", type: "DOCUMENT" }, [page]);
  const nodes = new Map([card, text, icon, page].map((n) => [n.id, n]));
  const variable = { id: "V:1", name: "color/surface", resolvedType: "COLOR", variableCollectionId: "C:1", valuesByMode: { m1: { r: 1, g: 1, b: 1, a: 1 } }, scopes: ["ALL_FILLS"] };
  let undos = 0;
  return {
    root, currentPage: page, editorType: "figma", currentUser: { id: "42", name: "Tester" },
    getNodeByIdAsync: async (id) => nodes.get(id) || null,
    getStyleByIdAsync: async () => null,
    variables: {
      getVariableByIdAsync: async (id) => (id === "V:1" ? variable : null),
      getLocalVariablesAsync: async () => [variable],
      getLocalVariableCollectionsAsync: async () => [{ id: "C:1", name: "Theme", modes: [{ modeId: "m1", name: "Light" }] }],
    },
    loadFontAsync: async () => {},
    commitUndo: () => {},
    triggerUndo: () => { undos++; },
    get undos() { return undos; },
  };
}

async function run(op, params = {}, userCode = null) {
  globalThis.window = { figma: fakeFigma() };
  globalThis.location = { pathname: "/design/KEY1/Demo", href: "https://www.figma.com/design/KEY1/Demo" };
  globalThis.document = { readyState: "complete", title: "Demo" };
  const head = userCode ? `const __userCode = async function (figma, print) {\n${userCode}\n};\n` : "const __userCode = null;\n";
  const fn = new AsyncFunction("args", head + RUNTIME);
  return fn(JSON.stringify({ op, ...params }));
}

test("file_info", async () => {
  const r = await run("file_info");
  assert.equal(r.fileName, "Demo file");
  assert.equal(r.fileKey, "KEY1");
  assert.equal(r.selection[0].id, "1:2");
});

test("metadata outlines the page", async () => {
  const r = await run("metadata", { depth: 3 });
  assert.match(r.text, /frame "Card" id=1:2/);
  assert.match(r.text, /text "Title" id=1:3 .*text="Hello <world>"/);
});

test("design_context: flexbox, tokens, escaping, vector assets", async () => {
  const r = await run("design_context", {});
  assert.match(r.markup, /display: flex; flex-direction: column/);
  assert.match(r.markup, /gap: 12px/);
  assert.match(r.markup, /padding: 24px 24px 24px 24px/);
  assert.match(r.markup, /background: var\(--color-surface, #ffffff\)/);
  assert.match(r.markup, /border-radius: 12px/);
  assert.match(r.markup, /box-shadow: 0px 4px 16px 0px rgba\(0, 0, 0, 0.1\)/);
  assert.match(r.markup, /font-weight: 600/);
  assert.match(r.markup, /Hello &lt;world&gt;/);
  assert.deepEqual(r.assets, ["1:4"]);
  assert.ok(r.tokens.some((t) => t.startsWith("--color-surface: #ffffff")));
});

test("screenshot returns base64 PNG", async () => {
  const r = await run("screenshot", { nodeId: "1-2", scale: 2 });
  assert.equal(r.base64, "iVBORw==");
  assert.equal(r.width, 640);
});

test("variables bound to the selection", async () => {
  const r = await run("variables", {});
  assert.equal(r.collections[0].variables[0].name, "color/surface");
  assert.equal(r.collections[0].variables[0].values.Light, "#ffffff");
});

test("find by type and text", async () => {
  const r = await run("find", { type: "TEXT", text: "hello" });
  assert.equal(r.matches.length, 1);
});

test("run returns values, prints, and nodes as summaries", async () => {
  const r = await run("run", {}, "print('hi', 1); return figma.currentPage.selection;");
  assert.deepEqual(r.result, [{ id: "1:2", name: "Card", type: "FRAME" }]);
  assert.deepEqual(r.logs, ["hi 1"]);
});

test("a failing run reports the error and never triggers undo", async () => {
  globalThis.window = { figma: fakeFigma() };
  const r = await run("run", {}, "throw new Error('nope')");
  assert.match(r.__error, /nope/);
  assert.equal(r.partial, true);
  assert.equal(globalThis.window.figma.undos, 0);
});

test("not a file page → final, not retried", async () => {
  globalThis.window = {};
  globalThis.location = { pathname: "/files/recents" };
  globalThis.document = { readyState: "complete" };
  const fn = new AsyncFunction("args", "const __userCode = null;\n" + RUNTIME);
  const r = await fn(JSON.stringify({ op: "file_info" }));
  assert.match(r.__error, /not showing a Figma file/);
  assert.equal(r.notReady, false);
});
