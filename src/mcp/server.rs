//! MCP over Streamable HTTP (spec 2025-03-26), JSON-RPC 2.0, on 127.0.0.1.
//!
//! `POST /mcp` answers with JSON (no server-initiated stream), `DELETE /mcp`
//! ends a session. Requests from a non-loopback `Origin` get 403 and a foreign
//! `Host` 421 (DNS rebinding); with `requireAuth` every request needs the
//! bearer token.

use super::tools::Tools;
use axum::{
    Router,
    body::Bytes,
    extract::{Request, State},
    http::{HeaderMap, HeaderValue, Method, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::post,
};
use serde_json::{Value, json};
use std::collections::HashSet;
use std::sync::{Arc, Mutex};

pub const PROTOCOL_VERSION: &str = "2025-03-26";
const SUPPORTED_VERSIONS: &[&str] = &["2025-06-18", "2025-03-26", "2024-11-05"];
const BODY_MAX_BYTES: usize = 4 * 1024 * 1024;

#[derive(Clone)]
pub struct McpState {
    pub tools: Tools,
    pub auth_token: Option<String>,
    sessions: Arc<Mutex<HashSet<String>>>,
}

pub async fn serve(tools: Tools, port: u16, auth_token: Option<String>) -> anyhow::Result<()> {
    let state = McpState { tools, auth_token, sessions: Arc::default() };
    let app = Router::new()
        .route("/mcp", post(mcp_post).get(mcp_get).delete(mcp_delete).options(preflight))
        .layer(axum::extract::DefaultBodyLimit::max(BODY_MAX_BYTES))
        .layer(middleware::from_fn_with_state(state.clone(), guard))
        .with_state(state);
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port)).await?;
    log::info!("MCP server on http://127.0.0.1:{port}/mcp");
    crate::health::set_mcp(crate::health::State::Running);
    axum::serve(listener, app).await?;
    Err(anyhow::anyhow!("MCP server stopped"))
}

fn is_loopback_origin(origin: &str) -> bool {
    url::Url::parse(origin)
        .ok()
        .and_then(|u| u.host_str().map(|h| matches!(h, "127.0.0.1" | "localhost" | "[::1]")))
        .unwrap_or(false)
}

fn cors(mut res: Response) -> Response {
    let h = res.headers_mut();
    h.insert("Access-Control-Allow-Origin", HeaderValue::from_static("*"));
    h.insert(
        "Access-Control-Allow-Headers",
        HeaderValue::from_static("Content-Type, Authorization, Mcp-Session-Id, MCP-Protocol-Version, Accept"),
    );
    h.insert("Access-Control-Allow-Methods", HeaderValue::from_static("GET, POST, DELETE, OPTIONS"));
    h.insert("Access-Control-Expose-Headers", HeaderValue::from_static("Mcp-Session-Id"));
    res
}

fn rpc_error(status: StatusCode, code: i64, message: &str) -> Response {
    let body = json!({ "jsonrpc": "2.0", "id": null, "error": { "code": code, "message": message } });
    (status, axum::Json(body)).into_response()
}

async fn guard(State(st): State<McpState>, req: Request, next: Next) -> Response {
    let headers = req.headers();
    if let Some(origin) = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok())
        && origin != "null" && !is_loopback_origin(origin) {
            return rpc_error(StatusCode::FORBIDDEN, -32000, "Forbidden origin");
        }
    if let Some(host) = headers.get(header::HOST).and_then(|v| v.to_str().ok()) {
        let name = host.rsplit_once(':').map(|(h, _)| h).unwrap_or(host);
        if !matches!(name, "127.0.0.1" | "localhost" | "[::1]") {
            return rpc_error(StatusCode::MISDIRECTED_REQUEST, -32000, "Invalid Host header");
        }
    }
    let exempt = req.method() == Method::OPTIONS;
    if let (Some(token), false) = (&st.auth_token, exempt) {
        let given = headers
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.strip_prefix("Bearer "))
            .unwrap_or("");
        if !constant_time_eq(given.as_bytes(), token.as_bytes()) {
            let mut res = rpc_error(StatusCode::UNAUTHORIZED, -32001, "Missing or invalid bearer token");
            res.headers_mut().insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
            return cors(res);
        }
    }
    cors(next.run(req).await)
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    use sha2::{Digest, Sha256};
    let (x, y) = (Sha256::digest(a), Sha256::digest(b));
    x.iter().zip(y.iter()).fold(0u8, |acc, (p, q)| acc | (p ^ q)) == 0
}

async fn preflight() -> StatusCode {
    StatusCode::NO_CONTENT
}

/// No server-initiated stream: the spec lets a server answer 405 here.
async fn mcp_get() -> StatusCode {
    StatusCode::METHOD_NOT_ALLOWED
}

async fn mcp_delete(State(st): State<McpState>, headers: HeaderMap) -> StatusCode {
    if let Some(id) = headers.get("mcp-session-id").and_then(|v| v.to_str().ok()) {
        st.sessions.lock().unwrap().remove(id);
    }
    StatusCode::OK
}

async fn mcp_post(State(st): State<McpState>, headers: HeaderMap, body: Bytes) -> Response {
    let msg: Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(_) => return rpc_error(StatusCode::BAD_REQUEST, -32700, "Parse error"),
    };

    let session = headers.get("mcp-session-id").and_then(|v| v.to_str().ok()).map(str::to_owned);
    let is_init = |m: &Value| m.get("method").and_then(Value::as_str) == Some("initialize");
    let has_init = match &msg {
        Value::Array(items) => items.iter().any(is_init),
        m => is_init(m),
    };
    if let (Some(id), false) = (&session, has_init)
        && !st.sessions.lock().unwrap().contains(id) {
            return rpc_error(StatusCode::NOT_FOUND, -32001, "Session not found; initialize again");
        }

    let mut new_session = None;
    let response = match msg {
        Value::Array(items) => {
            let mut out = Vec::new();
            for item in items {
                if let Some(r) = handle(&st, item, &mut new_session).await {
                    out.push(r);
                }
            }
            if out.is_empty() { None } else { Some(Value::Array(out)) }
        }
        single => handle(&st, single, &mut new_session).await,
    };

    let mut res = match response {
        Some(v) => (StatusCode::OK, axum::Json(v)).into_response(),
        None => StatusCode::ACCEPTED.into_response(),
    };
    if let Some(id) = new_session
        && let Ok(v) = HeaderValue::from_str(&id) {
            res.headers_mut().insert("Mcp-Session-Id", v);
        }
    res
}

/// One JSON-RPC message; None for notifications and responses.
async fn handle(st: &McpState, msg: Value, new_session: &mut Option<String>) -> Option<Value> {
    let id = msg.get("id").cloned();
    let method = msg.get("method").and_then(Value::as_str).unwrap_or_default().to_string();
    let id = id?;
    if method.is_empty() {
        return None;
    }
    let params = msg.get("params").cloned().unwrap_or(Value::Null);
    let ok = |result: Value| json!({ "jsonrpc": "2.0", "id": id, "result": result });

    Some(match method.as_str() {
        "initialize" => {
            let asked = params.get("protocolVersion").and_then(Value::as_str).unwrap_or(PROTOCOL_VERSION);
            let version = if SUPPORTED_VERSIONS.contains(&asked) { asked } else { PROTOCOL_VERSION };
            let sid = uuid::Uuid::new_v4().to_string();
            st.sessions.lock().unwrap().insert(sid.clone());
            *new_session = Some(sid);
            ok(json!({
                "protocolVersion": version,
                "capabilities": { "tools": { "listChanged": true } },
                "serverInfo": { "name": "figrust", "version": env!("CARGO_PKG_VERSION") },
                "instructions": "FigRust: the Figma desktop app. Tools act on the Figma tab in front, or on the tab showing `fileKey` (see list_open_files). Start with get_metadata to find node ids, then get_design_context / get_screenshot / get_variable_defs for a layer.",
            }))
        }
        "ping" => ok(json!({})),
        "tools/list" => ok(json!({ "tools": st.tools.list() })),
        "tools/call" => {
            let name = params.get("name").and_then(Value::as_str).unwrap_or_default();
            let args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
            let started = std::time::Instant::now();
            let result = st.tools.call(name, &args).await;
            log::info!(
                "tool {name} in {} ms{}",
                started.elapsed().as_millis(),
                if result.get("isError").and_then(Value::as_bool) == Some(true) { " (error)" } else { "" }
            );
            ok(result)
        }
        "resources/list" => ok(json!({ "resources": [] })),
        "prompts/list" => ok(json!({ "prompts": [] })),
        _ => json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": { "code": -32601, "message": format!("Method not found: {method}") },
        }),
    })
}

