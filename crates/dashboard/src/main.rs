//! smaLLMouth dashboard service. Knows nothing about routing: it serves the built web UI, owns login
//! sessions, and forwards authenticated `/api/*` calls to the router's private control API.
use axum::body::Body;
use axum::extract::{ConnectInfo, Request, State};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use hmac::{Hmac, Mac};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

type HmacSha = Hmac<Sha256>;

struct Dash {
    router: String,
    token: String,
    secret: Vec<u8>,
    web: PathBuf,
    client: reqwest::Client,
    tries: Mutex<HashMap<String, Vec<i64>>>,
}

fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}
fn env_or(k: &str, d: &str) -> String {
    std::env::var(k).ok().filter(|v| !v.is_empty()).unwrap_or_else(|| d.to_string())
}
fn err(status: u16, msg: &str) -> Response {
    (StatusCode::from_u16(status).unwrap(), Json(json!({"error": msg}))).into_response()
}

fn sign(secret: &[u8], msg: &str) -> String {
    let mut m = HmacSha::new_from_slice(secret).unwrap();
    m.update(msg.as_bytes());
    hex::encode(m.finalize().into_bytes())
}
fn make_cookie(d: &Dash) -> String {
    let exp = now_ms() + 7 * 86_400_000;
    let nonce = hex::encode(rand::random::<[u8; 8]>());
    let body = format!("{exp}.{nonce}");
    format!("{body}.{}", sign(&d.secret, &body))
}
fn valid_cookie(d: &Dash, h: &HeaderMap) -> bool {
    let Some(c) = h.get(header::COOKIE).and_then(|v| v.to_str().ok()) else { return false };
    let Some(sid) = c.split(';').filter_map(|p| p.trim().strip_prefix("sid=")).next() else { return false };
    let parts: Vec<&str> = sid.split('.').collect();
    if parts.len() != 3 {
        return false;
    }
    let body = format!("{}.{}", parts[0], parts[1]);
    let good = sign(&d.secret, &body);
    // constant-time compare of equal-length hex digests
    let ok = good.len() == parts[2].len() && good.bytes().zip(parts[2].bytes()).fold(0u8, |a, (x, y)| a | (x ^ y)) == 0;
    ok && parts[0].parse::<i64>().map(|e| e > now_ms()).unwrap_or(false)
}

async fn to_router(d: &Dash, method: Method, path_q: &str, body: Option<bytes::Bytes>) -> Response {
    let mut rb = d.client.request(method, format!("{}{}", d.router, path_q)).bearer_auth(&d.token).timeout(std::time::Duration::from_secs(30));
    if let Some(b) = body {
        rb = rb.header(header::CONTENT_TYPE, "application/json").body(b);
    }
    match rb.send().await {
        Ok(r) => {
            let status = r.status().as_u16();
            let bytes = r.bytes().await.unwrap_or_default();
            Response::builder().status(status).header(header::CONTENT_TYPE, "application/json").header(header::CACHE_CONTROL, "no-store").body(Body::from(bytes)).unwrap()
        }
        Err(_) => err(502, "the router's control API is not reachable"),
    }
}

async fn login(State(d): State<Arc<Dash>>, ConnectInfo(addr): ConnectInfo<SocketAddr>, body: bytes::Bytes) -> Response {
    let ip = addr.ip().to_string();
    {
        let mut t = d.tries.lock().unwrap();
        let v = t.entry(ip.clone()).or_default();
        v.retain(|x| *x > now_ms() - 300_000);
        if v.len() >= 10 {
            return err(429, "too many attempts, wait 5 minutes");
        }
    }
    let Ok(j) = serde_json::from_slice::<Value>(&body) else { return err(400, "invalid JSON") };
    let pw = j.get("password").and_then(|p| p.as_str()).unwrap_or("");
    let r = to_router(&d, Method::POST, "/api/auth/verify", Some(bytes::Bytes::from(json!({"password": pw}).to_string()))).await;
    match r.status().as_u16() {
        200 => {
            let cookie = format!("sid={}; HttpOnly; SameSite=Strict; Path=/; Max-Age=604800", make_cookie(&d));
            let mut resp = Json(json!({"ok": true})).into_response();
            resp.headers_mut().insert(header::SET_COOKIE, HeaderValue::from_str(&cookie).unwrap());
            resp
        }
        401 => {
            d.tries.lock().unwrap().entry(ip).or_default().push(now_ms());
            err(401, "wrong password")
        }
        _ => r,
    }
}

async fn logout() -> Response {
    let mut resp = Json(json!({"ok": true})).into_response();
    resp.headers_mut().insert(header::SET_COOKIE, HeaderValue::from_static("sid=; Max-Age=0; Path=/; HttpOnly; SameSite=Strict"));
    resp
}

async fn api(State(d): State<Arc<Dash>>, req: Request) -> Response {
    if !valid_cookie(&d, req.headers()) {
        return err(401, "login required");
    }
    let (parts, body) = req.into_parts();
    let path_q = parts.uri.path_and_query().map(|p| p.as_str().to_string()).unwrap_or_else(|| "/".into());
    let path = parts.uri.path();
    if path == "/api/auth/verify" || path.starts_with("/api/login") {
        return err(404, "not found");
    }
    let bytes = match axum::body::to_bytes(body, 1_000_000).await {
        Ok(b) => b,
        Err(_) => return err(413, "request too large"),
    };
    to_router(&d, parts.method, &path_q, if bytes.is_empty() { None } else { Some(bytes) }).await
}

async fn session(State(d): State<Arc<Dash>>, headers: HeaderMap) -> Response {
    if valid_cookie(&d, &headers) { Json(json!({"ok": true})).into_response() } else { err(401, "login required") }
}

fn mime(p: &str) -> &'static str {
    match p.rsplit('.').next().unwrap_or("") {
        "html" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" => "application/json",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "ico" => "image/x-icon",
        "woff2" => "font/woff2",
        "map" => "application/json",
        _ => "application/octet-stream",
    }
}

async fn files(State(d): State<Arc<Dash>>, req: Request) -> Response {
    if req.method() != Method::GET && req.method() != Method::HEAD {
        return err(405, "method not allowed");
    }
    let p = req.uri().path().trim_start_matches('/');
    if p.split('/').any(|s| s == ".." || s.contains('\\') || s.contains(':')) {
        return err(400, "bad path");
    }
    let mut file = d.web.join(if p.is_empty() { "index.html" } else { p });
    if !file.is_file() {
        file = d.web.join("index.html"); // single-page app fallback
    }
    match tokio::fs::read(&file).await {
        Ok(b) => {
            let is_asset = p.starts_with("assets/");
            Response::builder()
                .header(header::CONTENT_TYPE, mime(file.to_str().unwrap_or("")))
                .header(header::CACHE_CONTROL, if is_asset { "public, max-age=31536000, immutable" } else { "no-store" })
                .header("x-content-type-options", "nosniff")
                .header("x-frame-options", "DENY")
                .header("referrer-policy", "no-referrer")
                .body(Body::from(b))
                .unwrap()
        }
        Err(_) => err(404, "UI not built — run `npm run build` in web/ and set WEB_DIR"),
    }
}

#[tokio::main]
async fn main() {
    if std::env::args().any(|a| a == "--version") {
        println!("smallmouth-dashboard {}", env!("CARGO_PKG_VERSION"));
        return;
    }
    let data_dir = PathBuf::from(env_or("DATA_DIR", "./data"));
    let token = std::env::var("CONTROL_TOKEN").ok().filter(|t| !t.is_empty()).or_else(|| std::fs::read_to_string(data_dir.join("control-token")).ok().map(|t| t.trim().to_string()).filter(|t| !t.is_empty()));
    let Some(token) = token else {
        eprintln!("CONTROL_TOKEN not set and {} not found — start the router once first, or set CONTROL_TOKEN", data_dir.join("control-token").display());
        std::process::exit(1);
    };
    let secret = Sha256::digest(format!("smallmouth-dashboard-session|{token}").as_bytes()).to_vec();
    let d = Arc::new(Dash {
        router: env_or("ROUTER_CONTROL", "http://127.0.0.1:8002").trim_end_matches('/').to_string(),
        token, secret, web: PathBuf::from(env_or("WEB_DIR", "./web/dist")),
        client: reqwest::Client::builder().tcp_nodelay(true).build().unwrap(), tries: Mutex::new(HashMap::new()),
    });
    let app = Router::new()
        .route("/api/login", post(login))
        .route("/api/logout", post(logout))
        .route("/api/session", get(session))
        .route("/api/{*rest}", axum::routing::any(api))
        .fallback(files)
        .with_state(d.clone());
    let addr = format!("{}:{}", env_or("DASH_HOST", "0.0.0.0"), env_or("DASH_PORT", "8001"));
    let l = tokio::net::TcpListener::bind(&addr).await.unwrap_or_else(|e| {
        eprintln!("cannot bind {addr}: {e}");
        std::process::exit(1);
    });
    println!("[info] dashboard on {addr} → router control {} (web {})", d.router, d.web.display());
    let serve = axum::serve(l, app.into_make_service_with_connect_info::<SocketAddr>());
    let shutdown = async {
        #[cfg(unix)]
        {
            use tokio::signal::unix::{signal, SignalKind};
            let mut t = signal(SignalKind::terminate()).unwrap();
            tokio::select! { _ = t.recv() => {}, _ = tokio::signal::ctrl_c() => {} }
        }
        #[cfg(not(unix))]
        {
            let _ = tokio::signal::ctrl_c().await;
        }
    };
    let _ = serve.with_graceful_shutdown(shutdown).await;
}
