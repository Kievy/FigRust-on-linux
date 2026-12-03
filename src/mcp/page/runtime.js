// FigRust page runtime.
//
// Rust runs this file as the body of an async function inside the Figma tab
// (webkit_web_view_call_async_javascript_function), with one argument:
// `args`, a JSON string {op, ...params}. The body ends by returning the
// result of `ops[op](params)`, which WebKit awaits and hands back as JSON.
//
// Everything here uses Figma's public Plugin API, which the editor exposes
// on `window.figma` while a file is open.

const A = JSON.parse(args);

const fail = (message, extra) => ({ __error: message, ...(extra || {}) });

function editorState() {
  const path = location.pathname;
  const isFile = /^\/(file|design|board|slides|proto|site|make|deck)\/[^/]+/.test(path);
  if (window.figma && window.figma.root) return { ready: true };
  if (!isFile) {
    return {
      ready: false,
      final: true,
      reason: `this tab is not showing a Figma file (${path}). Open a design file first.`,
    };
  }
  if (document.readyState !== "complete") {
    return { ready: false, final: false, reason: "the file is still loading" };
  }
  return {
    ready: false,
    final: false,
    reason: "the editor has not exposed its Plugin API yet (still loading, view-only access, or plugins disabled by your organization)",
  };
}

const state = editorState();
if (A.op === "__state") return state;
if (!state.ready && A.op !== "tab_info") return fail(`Figma editor not ready: ${state.reason}`, { notReady: !state.final });

const figma = window.figma;

// ── small helpers ────────────────────────────────────────────────────────────

const round = (n, d = 2) => (typeof n === "number" ? Math.round(n * 10 ** d) / 10 ** d : n);
const isMixed = (v) => typeof v === "symbol";
const esc = (s) =>
  String(s).replace(/[&<>"]/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;" })[c]);

function hex(c, opacity) {
  const h = (x) => Math.round(Math.max(0, Math.min(1, x)) * 255).toString(16).padStart(2, "0");
  const a = opacity == null ? (c.a == null ? 1 : c.a) : opacity * (c.a == null ? 1 : c.a);
  return a >= 0.999 ? `#${h(c.r)}${h(c.g)}${h(c.b)}` : `rgba(${Math.round(c.r * 255)}, ${Math.round(c.g * 255)}, ${Math.round(c.b * 255)}, ${round(a, 3)})`;
}

function bytesToBase64(bytes) {
  let bin = "";
  const chunk = 0x8000;
  for (let i = 0; i < bytes.length; i += chunk) {
    bin += String.fromCharCode.apply(null, bytes.subarray(i, i + chunk));
  }
  return btoa(bin);
}

async function nodeById(id) {
  if (!id) return null;
  const clean = String(id).replace(/-/g, ":");
  return figma.getNodeByIdAsync ? figma.getNodeByIdAsync(clean) : figma.getNodeById(clean);
}

/** The nodes a read tool works on: nodeId, else the selection, else the page. */
async function targets(nodeId, { pageFallback = true } = {}) {
  if (nodeId) {
    const n = await nodeById(nodeId);
    if (!n) throw new Error(`No node with id ${nodeId}. Call get_metadata to list node ids.`);
    if (n.type === "PAGE" && n.loadAsync) await n.loadAsync();
    return [n];
  }
  const sel = figma.currentPage.selection;
  if (sel.length) return sel.slice();
  return pageFallback ? [figma.currentPage] : [];
}

function brief(n) {
  return n ? { id: n.id, name: n.name, type: n.type } : null;
}

/** JSON-safe copy of anything user code returns (nodes become summaries). */
function plain(value, depth = 0, seen = new WeakSet()) {
  if (value == null || typeof value === "boolean" || typeof value === "number" || typeof value === "string") return value;
  if (typeof value === "bigint") return String(value);
  if (typeof value === "symbol") return "mixed";
  if (typeof value === "function") return undefined;
  if (depth > 12) return "[depth limit]";
  if (value instanceof Uint8Array) return { bytes: value.length };
  if (typeof value === "object" && "id" in value && "type" in value && "name" in value && "parent" in value) {
    return brief(value);
  }
  if (seen.has(value)) return "[circular]";
  seen.add(value);
  if (Array.isArray(value)) return value.slice(0, 2000).map((v) => plain(v, depth + 1, seen));
  const out = {};
  for (const k of Object.keys(value)) {
    const v = plain(value[k], depth + 1, seen);
    if (v !== undefined) out[k] = v;
  }
  return out;
}

// ── variables ────────────────────────────────────────────────────────────────

const varCache = new Map();
async function variableName(id) {
  if (!figma.variables || !id) return null;
  if (varCache.has(id)) return varCache.get(id);
  let name = null;
  try {
    const v = await figma.variables.getVariableByIdAsync(id);
    name = v ? v.name : null;
  } catch (_) {}
  varCache.set(id, name);
  return name;
}

function cssVar(name) {
  return `--${String(name).toLowerCase().replace(/[^a-z0-9]+/g, "-").replace(/^-|-$/g, "")}`;
}

async function boundToken(node, field, index) {
  const b = node.boundVariables && node.boundVariables[field];
  if (!b) return null;
  const alias = Array.isArray(b) ? b[index || 0] : b;
  if (!alias || !alias.id) return null;
  const name = await variableName(alias.id);
  return name ? { name, css: `var(${cssVar(name)})` } : null;
}

async function describeValue(v) {
  if (v && typeof v === "object" && v.type === "VARIABLE_ALIAS") {
    const n = await variableName(v.id);
    return n ? `{${n}}` : "{alias}";
  }
  if (v && typeof v === "object" && "r" in v) return hex(v);
  return v;
}

// ── styles → CSS ─────────────────────────────────────────────────────────────

/** CSS for a paint list: a plain color for one solid paint, else layered backgrounds. */
async function paintCss(node, paints, tokens) {
  if (isMixed(paints) || !paints || !paints.length) return null;
  const layers = []; // top-most first, like CSS backgrounds
  for (let i = paints.length - 1; i >= 0; i--) {
    const p = paints[i];
    if (p.visible === false) continue;
    if (p.type === "SOLID") {
      const tok = p.boundVariables && p.boundVariables.color ? await variableName(p.boundVariables.color.id) : null;
      if (tok) tokens.add(tok);
      layers.push({ solid: tok ? `var(${cssVar(tok)}, ${hex(p.color, p.opacity)})` : hex(p.color, p.opacity) });
    } else if (p.type.startsWith("GRADIENT_")) {
      const stops = p.gradientStops.map((s) => `${hex(s.color, p.opacity)} ${round(s.position * 100, 1)}%`).join(", ");
      if (p.type === "GRADIENT_LINEAR") {
        const t = p.gradientTransform;
        const angle = t ? round((Math.atan2(t[1][0], t[0][0]) * 180) / Math.PI + 90, 1) : 180;
        layers.push({ css: `linear-gradient(${angle}deg, ${stops})` });
      } else if (p.type === "GRADIENT_RADIAL") {
        layers.push({ css: `radial-gradient(${stops})` });
      } else {
        layers.push({ css: `conic-gradient(${stops})` });
      }
    } else if (p.type === "IMAGE") {
      layers.push({ css: `url(figma-image:${p.imageHash}) center/${p.scaleMode === "FIT" ? "contain" : "cover"} no-repeat` });
    }
  }
  if (!layers.length) return null;
  if (layers.length === 1 && layers[0].solid) return layers[0].solid;
  return layers.map((l) => (l.solid ? `linear-gradient(${l.solid}, ${l.solid})` : l.css)).join(", ");
}

async function nodeCss(node, tokens, parentAuto) {
  const css = {};
  const has = (k) => k in node && !isMixed(node[k]);

  // size / position
  if ("width" in node) {
    const hs = node.layoutSizingHorizontal;
    const vs = node.layoutSizingVertical;
    css.width = hs === "FILL" ? "100%" : hs === "HUG" ? "auto" : `${round(node.width)}px`;
    css.height = vs === "FILL" ? "100%" : vs === "HUG" ? "auto" : `${round(node.height)}px`;
    if (!parentAuto && node.parent && node.parent.type !== "PAGE" && "x" in node) {
      css.position = "absolute";
      css.left = `${round(node.x)}px`;
      css.top = `${round(node.y)}px`;
    }
    if (parentAuto && node.layoutPositioning === "ABSOLUTE") {
      css.position = "absolute";
      css.left = `${round(node.x)}px`;
      css.top = `${round(node.y)}px`;
    }
    if (node.layoutGrow === 1) css.flex = "1 0 0";
  }

  // auto layout
  if (node.layoutMode && node.layoutMode !== "NONE") {
    css.display = node.layoutMode === "GRID" ? "grid" : "flex";
    if (node.layoutMode !== "GRID") css["flex-direction"] = node.layoutMode === "HORIZONTAL" ? "row" : "column";
    if (node.layoutWrap === "WRAP") css["flex-wrap"] = "wrap";
    const main = { MIN: "flex-start", CENTER: "center", MAX: "flex-end", SPACE_BETWEEN: "space-between" };
    const cross = { MIN: "flex-start", CENTER: "center", MAX: "flex-end", BASELINE: "baseline" };
    if (node.primaryAxisAlignItems) css["justify-content"] = main[node.primaryAxisAlignItems];
    if (node.counterAxisAlignItems) css["align-items"] = cross[node.counterAxisAlignItems];
    if (node.itemSpacing && node.primaryAxisAlignItems !== "SPACE_BETWEEN") {
      const t = await boundToken(node, "itemSpacing");
      if (t) tokens.add(t.name);
      css.gap = t ? `var(${cssVar(t.name)}, ${node.itemSpacing}px)` : `${round(node.itemSpacing)}px`;
    }
    const pads = ["paddingTop", "paddingRight", "paddingBottom", "paddingLeft"].map((k) => round(node[k] || 0));
    if (pads.some((p) => p)) css.padding = pads.map((p) => `${p}px`).join(" ");
  }

  // fills
  if (node.type === "TEXT") {
    const color = await paintCss(node, node.fills, tokens);
    if (color) css[color.includes("gradient(") || color.startsWith("url(") ? "background" : "color"] = color;
  } else if (has("fills")) {
    const bg = await paintCss(node, node.fills, tokens);
    if (bg) css.background = bg;
  }

  // strokes
  if (has("strokes") && node.strokes.length && node.strokes.some((s) => s.visible !== false)) {
    const s = node.strokes.find((x) => x.visible !== false);
    const w = isMixed(node.strokeWeight) ? node.strokeTopWeight || 1 : node.strokeWeight;
    if (s && s.type === "SOLID") {
      const prop = node.strokeAlign === "OUTSIDE" ? "outline" : "border";
      css[prop] = `${round(w)}px ${node.dashPattern && node.dashPattern.length ? "dashed" : "solid"} ${hex(s.color, s.opacity)}`;
    }
  }

  // corners
  if ("cornerRadius" in node) {
    if (isMixed(node.cornerRadius)) {
      css["border-radius"] = [node.topLeftRadius, node.topRightRadius, node.bottomRightRadius, node.bottomLeftRadius]
        .map((r) => `${round(r || 0)}px`)
        .join(" ");
    } else if (node.cornerRadius) {
      const t = await boundToken(node, "topLeftRadius");
      if (t) tokens.add(t.name);
      css["border-radius"] = t ? `var(${cssVar(t.name)}, ${node.cornerRadius}px)` : `${round(node.cornerRadius)}px`;
    }
  }

  // effects
  if (has("effects") && node.effects.length) {
    const shadows = [];
    for (const e of node.effects) {
      if (e.visible === false) continue;
      if (e.type === "DROP_SHADOW" || e.type === "INNER_SHADOW") {
        shadows.push(`${e.type === "INNER_SHADOW" ? "inset " : ""}${round(e.offset.x)}px ${round(e.offset.y)}px ${round(e.radius)}px ${round(e.spread || 0)}px ${hex(e.color)}`);
      } else if (e.type === "LAYER_BLUR") {
        css.filter = `blur(${round(e.radius)}px)`;
      } else if (e.type === "BACKGROUND_BLUR") {
        css["backdrop-filter"] = `blur(${round(e.radius)}px)`;
      }
    }
    if (shadows.length) css["box-shadow"] = shadows.join(", ");
  }

  if (has("opacity") && node.opacity < 1) css.opacity = round(node.opacity, 3);
  if (has("blendMode") && !["NORMAL", "PASS_THROUGH"].includes(node.blendMode)) css["mix-blend-mode"] = node.blendMode.toLowerCase().replace(/_/g, "-");
  if (node.clipsContent) css.overflow = "hidden";
  if (has("rotation") && Math.abs(node.rotation) > 0.01) css.transform = `rotate(${round(-node.rotation, 2)}deg)`;

  // text
  if (node.type === "TEXT") {
    const fn = node.fontName;
    if (!isMixed(fn)) {
      css["font-family"] = `"${fn.family}"`;
      const w = /thin/i.test(fn.style) ? 100 : /extra ?light|ultra ?light/i.test(fn.style) ? 200 : /light/i.test(fn.style) ? 300
        : /medium/i.test(fn.style) ? 500 : /semi ?bold|demi ?bold/i.test(fn.style) ? 600 : /extra ?bold|ultra ?bold/i.test(fn.style) ? 800
        : /black|heavy/i.test(fn.style) ? 900 : /bold/i.test(fn.style) ? 700 : 400;
      css["font-weight"] = w;
      if (/italic/i.test(fn.style)) css["font-style"] = "italic";
    }
    if (!isMixed(node.fontSize)) css["font-size"] = `${round(node.fontSize)}px`;
    const lh = node.lineHeight;
    if (!isMixed(lh) && lh.unit !== "AUTO") css["line-height"] = lh.unit === "PIXELS" ? `${round(lh.value)}px` : `${round(lh.value)}%`;
    const ls = node.letterSpacing;
    if (!isMixed(ls) && ls.value) css["letter-spacing"] = ls.unit === "PIXELS" ? `${round(ls.value)}px` : `${round(ls.value / 100, 3)}em`;
    const align = { LEFT: "left", CENTER: "center", RIGHT: "right", JUSTIFIED: "justify" };
    if (node.textAlignHorizontal && node.textAlignHorizontal !== "LEFT") css["text-align"] = align[node.textAlignHorizontal];
    if (!isMixed(node.textCase) && node.textCase === "UPPER") css["text-transform"] = "uppercase";
    if (!isMixed(node.textCase) && node.textCase === "LOWER") css["text-transform"] = "lowercase";
    if (!isMixed(node.textDecoration) && node.textDecoration !== "NONE") css["text-decoration"] = node.textDecoration.toLowerCase();
    if (node.textStyleId && !isMixed(node.textStyleId)) {
      try {
        const st = await figma.getStyleByIdAsync(node.textStyleId);
        if (st) tokens.add(`text-style:${st.name}`);
      } catch (_) {}
    }
  }
  return css;
}

function cssText(css) {
  return Object.entries(css)
    .map(([k, v]) => `${k}: ${v}`)
    .join("; ");
}

const VECTOR_TYPES = new Set(["VECTOR", "BOOLEAN_OPERATION", "STAR", "LINE", "ELLIPSE", "POLYGON"]);

/** Markup with inline CSS for one node and its descendants. */
async function markup(node, ctx, depth, parentAuto) {
  if (ctx.count >= ctx.maxNodes) {
    ctx.truncated = true;
    return "";
  }
  if (node.visible === false && !ctx.includeHidden) return "";
  ctx.count++;
  const pad = "  ".repeat(depth);
  const css = await nodeCss(node, ctx.tokens, parentAuto);
  const attrs = [`data-node-id="${esc(node.id)}"`, `data-name="${esc(node.name)}"`];
  if (node.type === "INSTANCE") {
    try {
      const main = await node.getMainComponentAsync();
      if (main) {
        const setName = main.parent && main.parent.type === "COMPONENT_SET" ? main.parent.name : null;
        attrs.push(`data-component="${esc(setName || main.name)}"`);
        if (setName) attrs.push(`data-variant="${esc(main.name)}"`);
        ctx.components.add(setName || main.name);
      }
      const props = node.componentProperties || {};
      const shown = Object.entries(props)
        .map(([k, p]) => `${k.split("#")[0]}=${p.value}`)
        .slice(0, 12);
      if (shown.length) attrs.push(`data-props="${esc(shown.join(", "))}"`);
    } catch (_) {}
  }
  const style = cssText(css);
  if (style) attrs.push(`style="${esc(style)}"`);

  if (node.type === "TEXT") {
    return `${pad}<p ${attrs.join(" ")}>${esc(node.characters)}</p>\n`;
  }
  if (VECTOR_TYPES.has(node.type) || (node.isAsset && node.type !== "INSTANCE" && depth > 0 && !("children" in node && node.children.length > 3))) {
    ctx.assets.push(node.id);
    return `${pad}<svg ${attrs.join(" ")} data-asset="${esc(node.id)}" />\n`;
  }
  const kids = "children" in node ? node.children : [];
  if (!kids.length || depth >= ctx.maxDepth) {
    if (kids.length) attrs.push(`data-children="${kids.length}"`);
    return `${pad}<div ${attrs.join(" ")}></div>\n`;
  }
  const auto = node.layoutMode && node.layoutMode !== "NONE";
  let inner = "";
  for (const k of kids) inner += await markup(k, ctx, depth + 1, auto);
  const pos = css.position ? "" : auto ? "" : ' data-layout="absolute-children"';
  return `${pad}<div ${attrs.join(" ")}${pos}>\n${inner}${pad}</div>\n`;
}

// ── operations ───────────────────────────────────────────────────────────────

const ops = {};

ops.tab_info = async () => ({
  url: location.href,
  title: document.title,
  editor: editorState(),
});

ops.file_info = async () => {
  const pages = figma.root.children;
  const sel = figma.currentPage.selection;
  return {
    fileName: figma.root.name,
    fileKey: figma.fileKey || (location.pathname.split("/")[2] || null),
    editorType: figma.editorType,
    user: figma.currentUser ? { id: figma.currentUser.id, name: figma.currentUser.name } : null,
    currentPage: brief(figma.currentPage),
    pages: pages.map(brief),
    selection: sel.slice(0, 100).map(brief),
    selectionCount: sel.length,
  };
};

ops.metadata = async ({ nodeId, depth = 3, maxNodes = 3000 }) => {
  const roots = nodeId ? await targets(nodeId) : [figma.currentPage];
  let count = 0;
  let truncated = false;
  const lines = [];
  const walk = (n, level) => {
    if (count >= maxNodes) {
      truncated = true;
      return;
    }
    count++;
    const bits = [`${"  ".repeat(level)}${n.type.toLowerCase()} "${n.name}" id=${n.id}`];
    if ("width" in n) bits.push(`${round(n.x, 0)},${round(n.y, 0)} ${round(n.width, 0)}×${round(n.height, 0)}`);
    if (n.type === "TEXT") bits.push(`text="${String(n.characters).slice(0, 60).replace(/\n/g, "⏎")}"`);
    if (n.visible === false) bits.push("hidden");
    if (n.layoutMode && n.layoutMode !== "NONE") bits.push(`auto-layout:${n.layoutMode.toLowerCase()}`);
    lines.push(bits.join("  "));
    if ("children" in n && n.type !== "INSTANCE") {
      if (level >= depth) {
        if (n.children.length) lines.push(`${"  ".repeat(level + 1)}… ${n.children.length} children (pass nodeId=${n.id} to expand)`);
      } else {
        for (const c of n.children) walk(c, level + 1);
      }
    }
  };
  for (const r of roots) walk(r, 0);
  const sel = figma.currentPage.selection;
  const head = [
    `file: ${figma.root.name}`,
    `page: ${figma.currentPage.name} (${figma.currentPage.id})`,
    `pages: ${figma.root.children.map((p) => `${p.name} (${p.id})`).join(", ")}`,
    sel.length ? `selection: ${sel.slice(0, 20).map((n) => `${n.name} (${n.id})`).join(", ")}` : "selection: none",
    "",
  ];
  return { text: head.concat(lines).join("\n") + (truncated ? `\n… stopped after ${maxNodes} nodes` : "") };
};

ops.design_context = async ({ nodeId, maxDepth = 12, maxNodes = 1500, includeHidden = false }) => {
  const roots = await targets(nodeId, { pageFallback: false });
  if (!roots.length) return fail("Select a layer in Figma or pass nodeId.");
  const ctx = { tokens: new Set(), components: new Set(), assets: [], count: 0, maxNodes, maxDepth, includeHidden, truncated: false };
  let html = "";
  for (const r of roots) html += await markup(r, ctx, 0, false);

  // Resolve the tokens that were used to their values in the current mode.
  const tokenLines = [];
  if (figma.variables) {
    const locals = await figma.variables.getLocalVariablesAsync().catch(() => []);
    const byName = new Map(locals.map((v) => [v.name, v]));
    for (const t of ctx.tokens) {
      if (t.startsWith("text-style:")) {
        tokenLines.push(`${t}`);
        continue;
      }
      const v = byName.get(t);
      let val = "";
      if (v) {
        const first = Object.values(v.valuesByMode)[0];
        val = String(await describeValue(first));
      }
      tokenLines.push(`${cssVar(t)}: ${val}  /* ${t} */`);
    }
  }
  return {
    markup: html,
    tokens: tokenLines,
    components: [...ctx.components],
    assets: ctx.assets.slice(0, 200),
    truncated: ctx.truncated,
    nodeCount: ctx.count,
  };
};

ops.screenshot = async ({ nodeId, format = "PNG", scale = 1, maxEdge = 4096 }) => {
  const roots = await targets(nodeId, { pageFallback: false });
  if (!roots.length) return { useWindowSnapshot: true };
  const node = roots[0];
  if (typeof node.exportAsync !== "function") return fail(`${node.type} nodes cannot be exported`);
  const w = node.width || 1;
  const h = node.height || 1;
  const s = Math.max(0.01, Math.min(scale, maxEdge / Math.max(w, h)));
  const fmt = String(format).toUpperCase();
  const bytes = await node.exportAsync({ format: fmt === "JPG" ? "JPG" : "PNG", constraint: { type: "SCALE", value: s } });
  return {
    node: brief(node),
    width: Math.round(w * s),
    height: Math.round(h * s),
    scale: round(s, 3),
    mimeType: fmt === "JPG" ? "image/jpeg" : "image/png",
    base64: bytesToBase64(bytes),
    others: roots.length > 1 ? roots.slice(1).map(brief) : [],
  };
};

ops.export = async ({ nodeIds, format = "PNG", scale = 2 }) => {
  const fmt = String(format).toUpperCase();
  const out = [];
  const ids = nodeIds && nodeIds.length ? nodeIds : figma.currentPage.selection.map((n) => n.id);
  if (!ids.length) return fail("Pass nodeIds or select layers in Figma.");
  for (const id of ids.slice(0, 50)) {
    const node = await nodeById(id);
    if (!node || typeof node.exportAsync !== "function") {
      out.push({ id, error: "not found or not exportable" });
      continue;
    }
    try {
      if (fmt === "SVG") {
        const svg = await node.exportAsync({ format: "SVG_STRING" });
        out.push({ ...brief(node), ext: "svg", text: svg });
      } else {
        const settings = fmt === "PDF" ? { format: "PDF" } : { format: fmt === "JPG" ? "JPG" : "PNG", constraint: { type: "SCALE", value: scale } };
        const bytes = await node.exportAsync(settings);
        out.push({ ...brief(node), ext: fmt.toLowerCase(), base64: bytesToBase64(bytes) });
      }
    } catch (e) {
      out.push({ ...brief(node), error: String(e && e.message || e) });
    }
  }
  return { files: out };
};

ops.variables = async ({ nodeId }) => {
  if (!figma.variables) return fail("Variables are not available in this file");
  const collections = await figma.variables.getLocalVariableCollectionsAsync();
  const vars = await figma.variables.getLocalVariablesAsync();
  const used = new Set();
  if (nodeId || figma.currentPage.selection.length) {
    const roots = await targets(nodeId, { pageFallback: false });
    const visit = (n) => {
      const b = n.boundVariables || {};
      for (const v of Object.values(b)) {
        for (const a of Array.isArray(v) ? v : [v]) if (a && a.id) used.add(a.id);
      }
      for (const key of ["fills", "strokes"]) {
        if (Array.isArray(n[key])) for (const p of n[key]) if (p.boundVariables && p.boundVariables.color) used.add(p.boundVariables.color.id);
      }
      if ("children" in n) n.children.forEach(visit);
    };
    roots.forEach(visit);
  }
  const out = [];
  for (const c of collections) {
    const modes = c.modes.map((m) => m.name);
    const items = [];
    for (const v of vars.filter((x) => x.variableCollectionId === c.id)) {
      if (used.size && !used.has(v.id)) continue;
      const values = {};
      for (const m of c.modes) values[m.name] = await describeValue(v.valuesByMode[m.modeId]);
      items.push({ name: v.name, css: cssVar(v.name), type: v.resolvedType, values, scopes: v.scopes, description: v.description || undefined });
    }
    if (items.length) out.push({ collection: c.name, modes, variables: items });
  }
  return { scope: used.size ? "bound to the selected nodes" : "all local variables", collections: out };
};

ops.styles = async () => {
  const [paints, texts, effects, grids] = await Promise.all([
    figma.getLocalPaintStylesAsync(),
    figma.getLocalTextStylesAsync(),
    figma.getLocalEffectStylesAsync(),
    figma.getLocalGridStylesAsync(),
  ]);
  const tokens = new Set();
  const paint = [];
  for (const s of paints) paint.push({ name: s.name, value: await paintCss(null, s.paints, tokens), id: s.id });
  return {
    paint,
    text: texts.map((s) => ({
      name: s.name,
      id: s.id,
      font: `${s.fontName.family} ${s.fontName.style}`,
      size: s.fontSize,
      lineHeight: s.lineHeight.unit === "AUTO" ? "auto" : `${round(s.lineHeight.value)}${s.lineHeight.unit === "PIXELS" ? "px" : "%"}`,
      letterSpacing: `${round(s.letterSpacing.value)}${s.letterSpacing.unit === "PIXELS" ? "px" : "%"}`,
    })),
    effect: effects.map((s) => ({ name: s.name, id: s.id, effects: s.effects.map((e) => e.type) })),
    grid: grids.map((s) => ({ name: s.name, id: s.id })),
  };
};

ops.components = async ({ query, limit = 200 }) => {
  const q = query ? String(query).toLowerCase() : null;
  const found = [];
  for (const page of figma.root.children) {
    if (page.loadAsync) await page.loadAsync();
    const nodes = page.findAllWithCriteria({ types: ["COMPONENT_SET", "COMPONENT"] });
    for (const n of nodes) {
      if (n.type === "COMPONENT" && n.parent && n.parent.type === "COMPONENT_SET") continue;
      if (q && !n.name.toLowerCase().includes(q)) continue;
      found.push({
        id: n.id,
        name: n.name,
        type: n.type,
        page: page.name,
        key: n.key,
        description: n.description || undefined,
        variants: n.type === "COMPONENT_SET" ? n.children.length : undefined,
        properties: n.componentPropertyDefinitions ? Object.keys(n.componentPropertyDefinitions).map((k) => k.split("#")[0]) : undefined,
      });
      if (found.length >= limit) return { components: found, truncated: true };
    }
  }
  return { components: found, truncated: false };
};

ops.find = async ({ nodeId, name, type, text, limit = 100 }) => {
  const roots = nodeId ? await targets(nodeId) : [figma.currentPage];
  const nameRe = name ? new RegExp(String(name).replace(/[.+?^${}()|[\]\\]/g, "\\$&").replace(/\*/g, ".*"), "i") : null;
  const types = type ? String(type).toUpperCase().split(/[,\s|]+/) : null;
  const t = text ? String(text).toLowerCase() : null;
  const hits = [];
  for (const r of roots) {
    const pool = "findAll" in r ? r.findAll(() => true) : [];
    for (const n of pool) {
      if (types && !types.includes(n.type)) continue;
      if (nameRe && !nameRe.test(n.name)) continue;
      if (t && !(n.type === "TEXT" && String(n.characters).toLowerCase().includes(t))) continue;
      hits.push({ ...brief(n), parent: n.parent ? n.parent.name : null, text: n.type === "TEXT" ? String(n.characters).slice(0, 120) : undefined });
      if (hits.length >= limit) return { matches: hits, truncated: true };
    }
  }
  return { matches: hits, truncated: false };
};

ops.text = async ({ nodeId }) => {
  const roots = await targets(nodeId);
  const out = [];
  for (const r of roots) {
    const all = r.type === "TEXT" ? [r] : "findAllWithCriteria" in r ? r.findAllWithCriteria({ types: ["TEXT"] }) : [];
    for (const n of all) out.push({ id: n.id, name: n.name, text: n.characters });
  }
  return { texts: out.slice(0, 2000), count: out.length };
};

ops.select = async ({ nodeIds, zoom = true }) => {
  const nodes = [];
  for (const id of nodeIds || []) {
    const n = await nodeById(id);
    if (n && n.type !== "PAGE" && n.type !== "DOCUMENT") nodes.push(n);
  }
  if (!nodes.length) return fail("None of the node ids were found");
  let page = nodes[0];
  while (page && page.type !== "PAGE") page = page.parent;
  if (page && page !== figma.currentPage) await figma.setCurrentPageAsync(page);
  figma.currentPage.selection = nodes;
  if (zoom) figma.viewport.scrollAndZoomIntoView(nodes);
  return { selected: nodes.map(brief) };
};

ops.set_text = async ({ nodeId, text }) => {
  const n = await nodeById(nodeId);
  if (!n || n.type !== "TEXT") return fail(`${nodeId} is not a text node`);
  const fonts = n.characters.length ? n.getRangeAllFontNames(0, n.characters.length) : [n.fontName];
  for (const f of fonts) if (!isMixed(f)) await figma.loadFontAsync(f);
  n.characters = String(text);
  return { updated: brief(n), text: n.characters };
};

ops.run = async ({ code }) => {
  if (typeof __userCode !== "function") return fail("no code");
  const logs = [];
  const print = (...xs) => {
    logs.push(xs.map((x) => (typeof x === "string" ? x : JSON.stringify(plain(x)))).join(" "));
  };
  // Close the user's pending undo step first, so everything this run changes
  // is one step of its own (Ctrl+Z undoes the whole run). Nothing is undone
  // automatically: a run that failed before changing anything would otherwise
  // undo the user's own last edit.
  figma.commitUndo();
  try {
    const result = await __userCode(figma, print);
    return { result: plain(result), logs };
  } catch (e) {
    return fail(`${e && e.name ? e.name + ": " : ""}${e && e.message ? e.message : e}`, { logs, partial: true });
  } finally {
    figma.commitUndo();
  }
};

if (!(A.op in ops)) return fail(`unknown op ${A.op}`);
try {
  return await ops[A.op](A);
} catch (e) {
  return fail(String((e && e.message) || e));
}
