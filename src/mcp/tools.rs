//! FigRust's MCP tools.
//!
//! Each tool is a thin Rust wrapper around one operation of the page runtime
//! (`page/runtime.js`), which runs inside the Figma tab against Figma's public
//! Plugin API. Rust picks the tab (`fileKey` or the tab in front), waits for
//! the editor while a file is still loading, bounds every call with a timeout,
//! and turns page results into MCP content (text, images, files on disk).

use crate::bridge::Bridge;
use crate::util;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

const RUNTIME: &str = include_str!("page/runtime.js");
const CALL_TIMEOUT: Duration = Duration::from_secs(60);
/// How long a tool waits for a tab whose file is still opening.
const EDITOR_WAIT: Duration = Duration::from_secs(20);
const MAX_CODE_CHARS: usize = 100_000;
const MAX_TEXT_CHARS: usize = 400_000;

#[derive(Debug, Clone)]
pub struct ToolConfig {
    pub write_tools: bool,
    pub export_dir: PathBuf,
}

#[derive(Clone)]
pub struct Tools {
    bridge: Bridge,
    config: Arc<RwLock<ToolConfig>>,
}

struct Def {
    name: &'static str,
    write: bool,
    description: &'static str,
    schema: fn() -> Value,
}

fn file_key_prop() -> Value {
    json!({
        "type": "string",
        "description": "File to act on: a file key or a figma.com URL. Defaults to the tab in front. The file must be open in a FigRust tab."
    })
}

fn node_prop(what: &str) -> Value {
    json!({ "type": "string", "description": format!("Node id like \"12:34\" (or \"12-34\" from a URL). {what}") })
}

fn obj(props: Value, required: &[&str]) -> Value {
    let mut props = props;
    props["fileKey"] = file_key_prop();
    json!({ "type": "object", "properties": props, "required": required })
}

const DEFS: &[Def] = &[
    Def {
        name: "list_open_files",
        write: false,
        description: "List the Figma tabs open in FigRust with their file keys and which one is in front. Use the fileKey with other tools to target a background tab.",
        schema: || json!({ "type": "object", "properties": {} }),
    },
    Def {
        name: "open_file",
        write: false,
        description: "Open a figma.com URL in a FigRust tab (or focus the tab already showing it).",
        schema: || json!({ "type": "object", "properties": { "url": { "type": "string" } }, "required": ["url"] }),
    },
    Def {
        name: "get_file_info",
        write: false,
        description: "File name, key, editor type, signed-in user, pages and the current selection.",
        schema: || obj(json!({}), &[]),
    },
    Def {
        name: "get_metadata",
        write: false,
        description: "Outline of the layer tree: type, name, id, position, size and text of each layer. Start here to find node ids. Without nodeId, outlines the current page.",
        schema: || obj(json!({
            "nodeId": node_prop("Layer or page to outline."),
            "depth": { "type": "integer", "description": "Levels to expand (default 3).", "minimum": 0, "maximum": 50 },
        }), &[]),
    },
    Def {
        name: "get_design_context",
        write: false,
        description: "Implementation reference for a layer: HTML-like markup with inline CSS (auto layout as flexbox, fills, borders, radii, shadows, typography), the design tokens (variables) it uses with their values, the components it instantiates and the vector assets to export. Without nodeId, uses the selection.",
        schema: || obj(json!({
            "nodeId": node_prop("Layer to describe. Defaults to the selection."),
            "maxDepth": { "type": "integer", "description": "Levels of children to include (default 12)." },
            "maxNodes": { "type": "integer", "description": "Stop after this many layers (default 1500)." },
            "includeHidden": { "type": "boolean", "description": "Include hidden layers." },
        }), &[]),
    },
    Def {
        name: "get_screenshot",
        write: false,
        description: "Image of a layer, rendered by Figma. Without nodeId, the selection; with nothing selected, a snapshot of the visible editor. Optionally saved to a file.",
        schema: || obj(json!({
            "nodeId": node_prop("Layer to render."),
            "scale": { "type": "number", "description": "Render scale (default 1)." },
            "format": { "type": "string", "enum": ["png", "jpg"] },
            "maxEdge": { "type": "integer", "description": "Longest edge in pixels (default 4096)." },
            "savePath": { "type": "string", "description": "Also write the image here (relative paths go under the export directory)." },
        }), &[]),
    },
    Def {
        name: "get_variable_defs",
        write: false,
        description: "Design tokens: variables with their values per mode, grouped by collection, plus CSS custom-property names. With nodeId or a selection, only the variables those layers use.",
        schema: || obj(json!({ "nodeId": node_prop("Limit to the variables this layer uses.") }), &[]),
    },
    Def {
        name: "get_styles",
        write: false,
        description: "The file's local color, text, effect and grid styles.",
        schema: || obj(json!({}), &[]),
    },
    Def {
        name: "search_components",
        write: false,
        description: "Components and component sets defined in this file (name, page, key, variant count, properties).",
        schema: || obj(json!({
            "query": { "type": "string", "description": "Case-insensitive name filter." },
            "limit": { "type": "integer" },
        }), &[]),
    },
    Def {
        name: "find_nodes",
        write: false,
        description: "Search layers by name (* wildcards), type (e.g. FRAME, TEXT, INSTANCE; comma-separated) and/or text content.",
        schema: || obj(json!({
            "nodeId": node_prop("Search inside this layer (default: current page)."),
            "name": { "type": "string" },
            "type": { "type": "string" },
            "text": { "type": "string" },
            "limit": { "type": "integer" },
        }), &[]),
    },
    Def {
        name: "get_text",
        write: false,
        description: "All text content under a layer (or the selection / current page), with node ids.",
        schema: || obj(json!({ "nodeId": node_prop("Layer to read.") }), &[]),
    },
    Def {
        name: "export_assets",
        write: false,
        description: "Export layers as PNG, JPG, SVG or PDF files into a directory on disk. Returns the written paths.",
        schema: || obj(json!({
            "nodeIds": { "type": "array", "items": { "type": "string" }, "description": "Layers to export (default: the selection)." },
            "format": { "type": "string", "enum": ["png", "jpg", "svg", "pdf"] },
            "scale": { "type": "number", "description": "For PNG/JPG (default 2)." },
            "outputDir": { "type": "string", "description": "Directory (relative paths go under the export directory)." },
        }), &[]),
    },
    Def {
        name: "select_nodes",
        write: false,
        description: "Select layers in the editor (switching page if needed) and zoom to them, to show the user something.",
        schema: || obj(json!({
            "nodeIds": { "type": "array", "items": { "type": "string" } },
            "zoom": { "type": "boolean" },
        }), &["nodeIds"]),
    },
    Def {
        name: "use_figma",
        write: true,
        description: "Run JavaScript against the Figma Plugin API in the open file. The code is the body of an async function with `figma` and `print(...)` in scope; `return` a value to get it back (nodes come back as {id,name,type}). Load fonts with `await figma.loadFontAsync(...)` before editing text. Each run is one undo step. If the code throws, changes it made before the error stay in the file: check with get_metadata, or ask the user to press Ctrl+Z.",
        schema: || obj(json!({ "code": { "type": "string" } }), &["code"]),
    },
    Def {
        name: "set_text",
        write: true,
        description: "Replace the characters of a text layer (its fonts are loaded for you).",
        schema: || obj(json!({ "nodeId": node_prop("Text layer."), "text": { "type": "string" } }), &["nodeId", "text"]),
    },
];

fn ok_text(text: impl Into<String>) -> Value {
    let mut text: String = text.into();
    if text.len() > MAX_TEXT_CHARS {
        let cut = (0..=MAX_TEXT_CHARS).rev().find(|i| text.is_char_boundary(*i)).unwrap_or(0);
        text.truncate(cut);
        text.push_str("\n… (truncated; narrow the request with nodeId / depth)");
    }
    json!({ "content": [{ "type": "text", "text": text }] })
}

fn ok_json(v: &Value) -> Value {
    ok_text(serde_json::to_string_pretty(v).unwrap_or_default())
}

fn err(text: impl Into<String>) -> Value {
    json!({ "isError": true, "content": [{ "type": "text", "text": text.into() }] })
}

/// A `fileKey` argument: a bare key or a figma.com URL.
fn file_key_arg(args: &Value) -> Result<Option<String>, String> {
    let Some(raw) = args.get("fileKey").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    if raw.contains("figma.com") {
        return util::file_keys_of_url(raw)
            .pop()
            .map(Some)
            .ok_or_else(|| format!("No file key in {raw}"));
    }
    if raw.chars().all(|c| c.is_ascii_alphanumeric()) {
        return Ok(Some(raw.to_string()));
    }
    Err(format!("fileKey must be a file key or a figma.com URL, got {raw:?}"))
}

impl Tools {
    pub fn new(bridge: Bridge, config: ToolConfig) -> Self {
        Self { bridge, config: Arc::new(RwLock::new(config)) }
    }

    pub fn configure(&self, config: ToolConfig) {
        if let Ok(mut c) = self.config.write() {
            *c = config;
        }
    }

    fn write_enabled(&self) -> bool {
        self.config.read().map(|c| c.write_tools).unwrap_or(false)
    }

    fn export_dir(&self) -> PathBuf {
        self.config.read().map(|c| c.export_dir.clone()).unwrap_or_else(|_| PathBuf::from("."))
    }

    pub fn list(&self) -> Value {
        let write = self.write_enabled();
        let tools: Vec<Value> = DEFS
            .iter()
            .filter(|d| write || !d.write)
            .map(|d| {
                json!({
                    "name": d.name,
                    "description": d.description,
                    "inputSchema": (d.schema)(),
                    "annotations": { "readOnlyHint": !d.write, "destructiveHint": d.write, "openWorldHint": false },
                })
            })
            .collect();
        Value::Array(tools)
    }

    pub async fn call(&self, name: &str, args: &Value) -> Value {
        let Some(def) = DEFS.iter().find(|d| d.name == name) else {
            return err(format!("Unknown tool: {name}"));
        };
        if def.write && !self.write_enabled() {
            return err("Editing tools are off. Turn on \"MCP: allow editing tools\" in the FigRust menu (☰).");
        }
        match self.run(name, args).await {
            Ok(v) => v,
            Err(e) => err(e),
        }
    }

    async fn run(&self, name: &str, args: &Value) -> Result<Value, String> {
        let key = file_key_arg(args)?;
        let s = |k: &str| args.get(k).cloned().unwrap_or(Value::Null);
        match name {
            "list_open_files" => Ok(ok_json(&self.open_files())),
            "open_file" => {
                let url = args.get("url").and_then(Value::as_str).unwrap_or_default();
                let url = util::normalize_open_url(url).ok_or("url must be a figma.com link")?;
                self.bridge
                    .ui
                    .send(crate::bridge::UiCmd::OpenUrl(url.clone()))
                    .await
                    .map_err(|_| "app is shutting down")?;
                Ok(ok_text(format!("Opened {url}. The editor takes a few seconds to load; tools wait for it.")))
            }
            "get_file_info" => self.page(key, json!({ "op": "file_info" }), None).await.map(|v| ok_json(&v)),
            "get_metadata" => {
                let v = self.page(key, json!({ "op": "metadata", "nodeId": s("nodeId"), "depth": args.get("depth").and_then(Value::as_u64).unwrap_or(3) }), None).await?;
                Ok(ok_text(v["text"].as_str().unwrap_or_default()))
            }
            "get_design_context" => {
                let mut a = json!({ "op": "design_context", "nodeId": s("nodeId"), "includeHidden": s("includeHidden").as_bool().unwrap_or(false) });
                if let Some(d) = args.get("maxDepth").and_then(Value::as_u64) {
                    a["maxDepth"] = json!(d);
                }
                if let Some(n) = args.get("maxNodes").and_then(Value::as_u64) {
                    a["maxNodes"] = json!(n);
                }
                let v = self.page(key, a, None).await?;
                Ok(ok_text(format_design_context(&v)))
            }
            "get_screenshot" => self.screenshot(key, args).await,
            "get_variable_defs" => self.page(key, json!({ "op": "variables", "nodeId": s("nodeId") }), None).await.map(|v| ok_json(&v)),
            "get_styles" => self.page(key, json!({ "op": "styles" }), None).await.map(|v| ok_json(&v)),
            "search_components" => self
                .page(key, json!({ "op": "components", "query": s("query"), "limit": args.get("limit").and_then(Value::as_u64).unwrap_or(200) }), None)
                .await
                .map(|v| ok_json(&v)),
            "find_nodes" => self
                .page(key, json!({ "op": "find", "nodeId": s("nodeId"), "name": s("name"), "type": s("type"), "text": s("text"), "limit": args.get("limit").and_then(Value::as_u64).unwrap_or(100) }), None)
                .await
                .map(|v| ok_json(&v)),
            "get_text" => self.page(key, json!({ "op": "text", "nodeId": s("nodeId") }), None).await.map(|v| ok_json(&v)),
            "export_assets" => self.export(key, args).await,
            "select_nodes" => self
                .page(key, json!({ "op": "select", "nodeIds": s("nodeIds"), "zoom": s("zoom").as_bool().unwrap_or(true) }), None)
                .await
                .map(|v| ok_json(&v)),
            "use_figma" => {
                let code = args.get("code").and_then(Value::as_str).unwrap_or_default();
                if code.trim().is_empty() {
                    return Err("code is empty".into());
                }
                if code.len() > MAX_CODE_CHARS {
                    return Err(format!("code is longer than {MAX_CODE_CHARS} characters"));
                }
                let v = self.page(key, json!({ "op": "run" }), Some(code)).await?;
                let mut text = serde_json::to_string_pretty(&v["result"]).unwrap_or_default();
                if let Some(logs) = v["logs"].as_array().filter(|l| !l.is_empty()) {
                    text.push_str("\n\n--- print ---\n");
                    for l in logs {
                        text.push_str(l.as_str().unwrap_or_default());
                        text.push('\n');
                    }
                }
                Ok(ok_text(text))
            }
            "set_text" => self
                .page(key, json!({ "op": "set_text", "nodeId": s("nodeId"), "text": s("text") }), None)
                .await
                .map(|v| ok_json(&v)),
            _ => Err(format!("Unknown tool: {name}")),
        }
    }

    fn open_files(&self) -> Value {
        let snap = self.bridge.tabs.read().map(|s| s.clone()).unwrap_or_default();
        let files: Vec<Value> = snap
            .tabs
            .iter()
            .map(|t| {
                json!({
                    "fileKey": util::file_keys_of_url(&t.url).pop(),
                    "title": t.title,
                    "url": t.url,
                    "inFront": Some(t.id) == snap.active,
                })
            })
            .collect();
        json!({ "tabs": files })
    }

    /// Run one runtime op in the tab, waiting for the editor if the file is
    /// still opening. `code` (use_figma) is compiled into the function body.
    async fn page(&self, file_key: Option<String>, args: Value, code: Option<&str>) -> Result<Value, String> {
        let user = match code {
            Some(c) => format!("const __userCode = async function (figma, print) {{\n{c}\n}};\n"),
            None => "const __userCode = null;\n".to_string(),
        };
        let body = format!("{user}{RUNTIME}");
        let args = args.to_string();
        let started = Instant::now();
        loop {
            let call = self.bridge.exec(file_key.clone(), body.clone(), args.clone());
            let raw = match tokio::time::timeout(CALL_TIMEOUT, call).await {
                Ok(Ok(raw)) => raw,
                Ok(Err(e)) if e.contains("SyntaxError") && code.is_some() => {
                    return Err(format!("Your code does not parse: {e}"));
                }
                Ok(Err(e)) => return Err(e),
                Err(_) => {
                    return Err(format!(
                        "Figma did not answer within {} s. If the tab is in the background, some operations (exports, library loads) wait for it to draw: bring it to the front and retry.",
                        CALL_TIMEOUT.as_secs()
                    ));
                }
            };
            let v: Value = serde_json::from_str(&raw).map_err(|e| format!("bad page result: {e}"))?;
            let Some(msg) = v.get("__error").and_then(Value::as_str) else { return Ok(v) };
            let retry = v.get("notReady").and_then(Value::as_bool).unwrap_or(false);
            if retry && started.elapsed() < EDITOR_WAIT {
                tokio::time::sleep(Duration::from_millis(700)).await;
                continue;
            }
            let mut out = msg.to_string();
            if let Some(logs) = v.get("logs").and_then(Value::as_array).filter(|l| !l.is_empty()) {
                out.push_str("\n\n--- print ---\n");
                out.push_str(&logs.iter().filter_map(Value::as_str).collect::<Vec<_>>().join("\n"));
            }
            if v.get("partial").and_then(Value::as_bool) == Some(true) {
                out.push_str("\n\nChanges made before the error were kept (one undo step).");
            }
            return Err(out);
        }
    }

    fn resolve_path(&self, p: &str) -> PathBuf {
        let p = Path::new(p);
        if p.is_absolute() { p.to_path_buf() } else { self.export_dir().join(p) }
    }

    async fn screenshot(&self, key: Option<String>, args: &Value) -> Result<Value, String> {
        let a = json!({
            "op": "screenshot",
            "nodeId": args.get("nodeId").cloned().unwrap_or(Value::Null),
            "scale": args.get("scale").and_then(Value::as_f64).unwrap_or(1.0),
            "format": args.get("format").and_then(Value::as_str).unwrap_or("png"),
            "maxEdge": args.get("maxEdge").and_then(Value::as_u64).unwrap_or(4096),
        });
        let v = self.page(key.clone(), a, None).await?;
        let (b64, mime, caption) = if v.get("useWindowSnapshot").is_some() {
            let png = self.bridge.capture(key).await?;
            (png, "image/png".to_string(), "Nothing selected: snapshot of the visible editor.".to_string())
        } else {
            let node = &v["node"];
            (
                v["base64"].as_str().unwrap_or_default().to_string(),
                v["mimeType"].as_str().unwrap_or("image/png").to_string(),
                format!(
                    "{} \"{}\" ({}) at {}x, {}×{} px",
                    node["type"].as_str().unwrap_or(""),
                    node["name"].as_str().unwrap_or(""),
                    node["id"].as_str().unwrap_or(""),
                    v["scale"],
                    v["width"],
                    v["height"]
                ),
            )
        };
        let mut caption = caption;
        if let Some(path) = args.get("savePath").and_then(Value::as_str).filter(|s| !s.is_empty()) {
            let path = self.resolve_path(path);
            let bytes = B64.decode(&b64).map_err(|e| e.to_string())?;
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
            }
            std::fs::write(&path, bytes).map_err(|e| format!("{}: {e}", path.display()))?;
            caption.push_str(&format!("\nSaved to {}", path.display()));
        }
        Ok(json!({ "content": [
            { "type": "text", "text": caption },
            { "type": "image", "data": b64, "mimeType": mime },
        ]}))
    }

    async fn export(&self, key: Option<String>, args: &Value) -> Result<Value, String> {
        let format = args.get("format").and_then(Value::as_str).unwrap_or("png").to_lowercase();
        let a = json!({
            "op": "export",
            "nodeIds": args.get("nodeIds").cloned().unwrap_or(Value::Null),
            "format": format,
            "scale": args.get("scale").and_then(Value::as_f64).unwrap_or(2.0),
        });
        let v = self.page(key, a, None).await?;
        let dir = self.resolve_path(args.get("outputDir").and_then(Value::as_str).unwrap_or("figrust-export"));
        std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        let mut written = Vec::new();
        let mut failed = Vec::new();
        for f in v["files"].as_array().into_iter().flatten() {
            let id = f["id"].as_str().unwrap_or("node");
            if let Some(e) = f["error"].as_str() {
                failed.push(json!({ "id": id, "error": e }));
                continue;
            }
            let name = sanitize(&format!("{} {}", f["name"].as_str().unwrap_or("layer"), id.replace(':', "-")));
            let path = unique(&dir, &name, f["ext"].as_str().unwrap_or("png"));
            let bytes = match (f["text"].as_str(), f["base64"].as_str()) {
                (Some(t), _) => t.as_bytes().to_vec(),
                (_, Some(b)) => B64.decode(b).map_err(|e| e.to_string())?,
                _ => continue,
            };
            std::fs::write(&path, bytes).map_err(|e| format!("{}: {e}", path.display()))?;
            written.push(json!({ "id": id, "path": path.display().to_string() }));
        }
        Ok(ok_json(&json!({ "written": written, "failed": failed })))
    }
}

fn sanitize(s: &str) -> String {
    let out: String = s
        .chars()
        .map(|c| if c.is_alphanumeric() || matches!(c, '-' | '_' | '.') { c } else { '-' })
        .collect();
    let out = out.trim_matches('-').to_string();
    if out.is_empty() { "layer".into() } else { out.chars().take(80).collect() }
}

fn unique(dir: &Path, stem: &str, ext: &str) -> PathBuf {
    let mut p = dir.join(format!("{stem}.{ext}"));
    let mut n = 2;
    while p.exists() {
        p = dir.join(format!("{stem}-{n}.{ext}"));
        n += 1;
    }
    p
}

fn format_design_context(v: &Value) -> String {
    let mut out = String::from("## Markup\n```html\n");
    out.push_str(v["markup"].as_str().unwrap_or_default());
    out.push_str("```\n");
    if let Some(tokens) = v["tokens"].as_array().filter(|t| !t.is_empty()) {
        out.push_str("\n## Tokens used\n```css\n:root {\n");
        for t in tokens {
            out.push_str(&format!("  {}\n", t.as_str().unwrap_or_default()));
        }
        out.push_str("}\n```\n");
    }
    if let Some(c) = v["components"].as_array().filter(|t| !t.is_empty()) {
        let names: Vec<&str> = c.iter().filter_map(Value::as_str).collect();
        out.push_str(&format!("\n## Components\n{}\n", names.join(", ")));
    }
    if let Some(a) = v["assets"].as_array().filter(|t| !t.is_empty()) {
        let ids: Vec<&str> = a.iter().filter_map(Value::as_str).collect();
        out.push_str(&format!(
            "\n## Vector assets\nExport these with export_assets (format svg): {}\n",
            ids.join(", ")
        ));
    }
    out.push_str(
        "\nNotes: `data-node-id` maps elements to Figma layers; `data-layout=\"absolute-children\"` marks frames without auto layout (children are positioned with left/top). Adapt to the project's components and tokens rather than copying literally.",
    );
    if v["truncated"].as_bool() == Some(true) {
        out.push_str("\n\n(Truncated: pass a child nodeId or a larger maxNodes for the rest.)");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bridge::{TabInfo, TabsSnapshot, UiCmd};

    fn tools_with(answer: fn(&str) -> Result<String, String>, write: bool) -> Tools {
        let (tx, rx) = async_channel::unbounded::<UiCmd>();
        let snap = TabsSnapshot {
            tabs: vec![TabInfo { id: 1, url: "https://www.figma.com/design/KEY123/Test".into(), title: "Test".into() }],
            active: Some(1),
            user_ids: vec![],
        };
        std::thread::spawn(move || {
            while let Ok(cmd) = rx.recv_blocking() {
                if let UiCmd::Exec { args, reply, .. } = cmd {
                    let _ = reply.send(answer(&args));
                }
            }
        });
        let bridge = Bridge { ui: tx, tabs: Arc::new(RwLock::new(snap)) };
        Tools::new(bridge, ToolConfig { write_tools: write, export_dir: std::env::temp_dir() })
    }

    fn text(v: &Value) -> String {
        v["content"][0]["text"].as_str().unwrap_or_default().to_string()
    }

    #[test]
    fn write_tools_hidden_until_enabled() {
        let t = tools_with(|_| Ok("null".into()), false);
        let names: Vec<String> = t.list().as_array().unwrap().iter().map(|d| d["name"].as_str().unwrap().to_string()).collect();
        assert!(names.contains(&"get_design_context".to_string()));
        assert!(!names.contains(&"use_figma".to_string()));
        t.configure(ToolConfig { write_tools: true, export_dir: std::env::temp_dir() });
        assert!(t.list().as_array().unwrap().iter().any(|d| d["name"] == "use_figma"));
    }

    #[tokio::test]
    async fn write_tool_refused_when_off() {
        let t = tools_with(|_| Ok("null".into()), false);
        let out = t.call("use_figma", &json!({ "code": "return 1" })).await;
        assert_eq!(out["isError"], true);
    }

    #[tokio::test]
    async fn read_tool_round_trip() {
        let t = tools_with(
            |args| {
                assert!(args.contains("\"op\":\"metadata\""), "{args}");
                Ok(r#"{"text":"file: Test\npage: Page 1"}"#.into())
            },
            false,
        );
        let out = t.call("get_metadata", &json!({})).await;
        assert!(out.get("isError").is_none(), "{out}");
        assert!(text(&out).contains("file: Test"));
    }

    #[tokio::test]
    async fn page_errors_are_tool_errors() {
        let t = tools_with(|_| Ok(r#"{"__error":"No node with id 9:9"}"#.into()), false);
        let out = t.call("get_design_context", &json!({ "nodeId": "9:9" })).await;
        assert_eq!(out["isError"], true);
        assert!(text(&out).contains("9:9"));
    }

    #[tokio::test]
    async fn bad_file_key_rejected() {
        let t = tools_with(|_| Ok("{}".into()), false);
        let out = t.call("get_file_info", &json!({ "fileKey": "../../etc" })).await;
        assert_eq!(out["isError"], true);
    }

    #[test]
    fn file_key_from_url() {
        let k = file_key_arg(&json!({ "fileKey": "https://www.figma.com/design/AbC123/x?node-id=1-2" })).unwrap();
        assert_eq!(k.as_deref(), Some("AbC123"));
    }

    #[test]
    fn runtime_is_valid_function_body() {
        // The runtime must not declare names the wrapper also declares.
        assert!(!RUNTIME.contains("const __userCode"));
        assert!(RUNTIME.contains("JSON.parse(args)"));
    }
}
