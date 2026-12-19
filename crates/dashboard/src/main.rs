//! smaLLMouth dashboard service. Knows nothing about routing: it serves the built web UI, owns login
//! sessions, and forwards authenticated `/api/*` calls to the router's private control API.
use api_types::{ApiError, LoginInput};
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

const LOGIN_WINDOW_MS: i64 = 300_000;
const LOGIN_MAX_TRIES: usize = 10;
const EPOCH_TTL_MS: i64 = 5_000;
const CSP: &str = "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; connect-src 'self'; base-uri 'none'; frame-ancestors 'none'";

struct Dash {
    router: String,
    token: String,
    secret: Vec<u8>,
    web: PathBuf,
    client: reqwest::Client,
    tries: Mutex<HashMap<String, Vec<i64>>>,
    /// Revoked session nonces mapped to their expiration timestamp (ms), pruned opportunistically.
    revoked: Mutex<HashMap<String, i64>>,
    /// Cached `(epoch, fetched_at_ms)` from the router's `/api/auth/epoch` endpoint.
    epoch_cache: Mutex<(Option<String>, i64)>,
}

fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}
fn env_or(k: &str, d: &str) -> String {
    std::env::var(k).ok().filter(|v| !v.is_empty()).unwrap_or_else(|| d.to_string())
}
fn err(status: u16, msg: &str) -> Response {
    (StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR), Json(ApiError { error: msg.to_string() })).into_response()
}

fn sign(secret: &[u8], msg: &str) -> String {
    let mut m = HmacSha::new_from_slice(secret).unwrap();
    m.update(msg.as_bytes());
    hex::encode(m.finalize().into_bytes())
}
fn make_cookie(d: &Dash, epoch: &str) -> String {
    let exp = now_ms() + 7 * 86_400_000;
    let nonce = hex::encode(rand::random::<[u8; 8]>());
    let body = format!("{exp}.{nonce}.{epoch}");
    format!("{body}.{}", sign(&d.secret, &body))
}

struct ParsedCookie<'a> {
    exp: i64,
    nonce: &'a str,
    epoch: &'a str,
}

fn parse_signed_cookie<'a>(d: &Dash, h: &'a HeaderMap) -> Option<ParsedCookie<'a>> {
    let c = h.get(header::COOKIE)?.to_str().ok()?;
    let sid = c.split(';').filter_map(|p| p.trim().strip_prefix("sid=")).next()?;
    let parts: Vec<&str> = sid.split('.').collect();
    if parts.len() != 4 {
        return None;
    }
    let body = format!("{}.{}.{}", parts[0], parts[1], parts[2]);
    let good = sign(&d.secret, &body);
    let ok = good.len() == parts[3].len() && good.bytes().zip(parts[3].bytes()).fold(0u8, |a, (x, y)| a | (x ^ y)) == 0;
    if !ok {
        return None;
    }
    let exp = parts[0].parse::<i64>().ok()?;
    if exp <= now_ms() {
        return None;
    }
    Some(ParsedCookie { exp, nonce: parts[1], epoch: parts[2] })
}

async fn current_epoch(d: &Dash) -> Option<String> {
    let now = now_ms();
    {
        let c = d.epoch_cache.lock().unwrap();
        if let (Some(ref ep), ts) = *c {
            if now - ts < EPOCH_TTL_MS {
                return Some(ep.clone());
            }
        }
    }
    let r = d
        .client
        .get(format!("{}/api/auth/epoch", d.router))
        .bearer_auth(&d.token)
        .timeout(std::time::Duration::from_secs(3))
        .send()
        .await
        .ok()?;
    if !r.status().is_success() {
        return d.epoch_cache.lock().unwrap().0.clone();
    }
    let j = r.json::<Value>().await.ok()?;
    let ep = j.get("epoch").and_then(|v| v.as_str())?.to_string();
    *d.epoch_cache.lock().unwrap() = (Some(ep.clone()), now_ms());
    Some(ep)
}

async fn valid_cookie(d: &Dash, h: &HeaderMap) -> bool {
    let Some(c) = parse_signed_cookie(d, h) else { return false };
    {
        let rev = d.revoked.lock().unwrap();
        if rev.contains_key(c.nonce) {
            return false;
        }
    }
    match current_epoch(d).await {
        Some(ep) => ep == c.epoch,
        // If router is momentarily unreachable, fall back to cached epoch if known; otherwise keep signed cookie valid until router returns
        None => true,
    }
}

fn is_https(h: &HeaderMap) -> bool {
    h.get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok())
        .map(|s| s.split(',').next().unwrap_or("").trim().eq_ignore_ascii_case("https"))
        .unwrap_or(false)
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
            Response::builder()
                .status(status)
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::CACHE_CONTROL, "no-store")
                .body(Body::from(bytes))
                .unwrap()
        }
        Err(_) => err(502, "the router's control API is not reachable"),
    }
}

async fn login(State(d): State<Arc<Dash>>, ConnectInfo(addr): ConnectInfo<SocketAddr>, headers: HeaderMap, body: bytes::Bytes) -> Response {
    let ip = addr.ip().to_string();
    let now = now_ms();
    // Reserve the attempt slot before awaiting the router so concurrent bursts cannot bypass rate limiting.
    {
        let mut t = d.tries.lock().unwrap();
        let cutoff = now - LOGIN_WINDOW_MS;
        t.retain(|_, v| {
            v.retain(|x| *x > cutoff);
            !v.is_empty()
        });
        let v = t.entry(ip.clone()).or_default();
        if v.len() >= LOGIN_MAX_TRIES {
            return err(429, "too many attempts, wait 5 minutes");
        }
        v.push(now);
    }
    let Ok(input) = serde_json::from_slice::<LoginInput>(&body) else { return err(400, "invalid JSON") };
    let payload = bytes::Bytes::from(serde_json::to_vec(&input).unwrap_or_default());
    let r = d
        .client
        .post(format!("{}/api/auth/verify", d.router))
        .bearer_auth(&d.token)
        .header(header::CONTENT_TYPE, "application/json")
        .body(payload)
        .timeout(std::time::Duration::from_secs(30))
        .send()
        .await;
    match r {
        Ok(resp) if resp.status().as_u16() == 200 => {
            // Release the reserved failure slot on success.
            {
                let mut t = d.tries.lock().unwrap();
                if let Some(v) = t.get_mut(&ip) {
                    if let Some(pos) = v.iter().rposition(|x| *x == now) {
                        v.remove(pos);
                    }
                    if v.is_empty() {
                        t.remove(&ip);
                    }
                }
            }
            let epoch = resp
                .json::<Value>()
                .await
                .ok()
                .and_then(|j| j.get("epoch").and_then(|e| e.as_str()).map(String::from))
                .unwrap_or_default();
            *d.epoch_cache.lock().unwrap() = (Some(epoch.clone()), now_ms());
            let secure = if is_https(&headers) { "; Secure" } else { "" };
            let cookie = format!("sid={}; HttpOnly; SameSite=Strict; Path=/; Max-Age=604800{secure}", make_cookie(&d, &epoch));
            let mut resp = Json(json!({"ok": true})).into_response();
            resp.headers_mut().insert(header::SET_COOKIE, HeaderValue::from_str(&cookie).unwrap());
            resp
        }
        Ok(resp) if resp.status().as_u16() == 401 => err(401, "wrong password"),
        Ok(resp) => {
            let status = resp.status().as_u16();
            let bytes = resp.bytes().await.unwrap_or_default();
            Response::builder()
                .status(status)
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::CACHE_CONTROL, "no-store")
                .body(Body::from(bytes))
                .unwrap()
        }
        Err(_) => err(502, "the router's control API is not reachable"),
    }
}

async fn logout(State(d): State<Arc<Dash>>, headers: HeaderMap) -> Response {
    if let Some(c) = parse_signed_cookie(&d, &headers) {
        let now = now_ms();
        let mut rev = d.revoked.lock().unwrap();
        rev.retain(|_, exp| *exp > now);
        rev.insert(c.nonce.to_string(), c.exp);
    }
    let secure = if is_https(&headers) { "; Secure" } else { "" };
    let mut resp = Json(json!({"ok": true})).into_response();
    resp.headers_mut()
        .insert(header::SET_COOKIE, HeaderValue::from_str(&format!("sid=; Max-Age=0; Path=/; HttpOnly; SameSite=Strict{secure}")).unwrap());
    resp
}

async fn api(State(d): State<Arc<Dash>>, req: Request) -> Response {
    if !valid_cookie(&d, req.headers()).await {
        return err(401, "login required");
    }
    let (parts, body) = req.into_parts();
    let path_q = parts.uri.path_and_query().map(|p| p.as_str().to_string()).unwrap_or_else(|| "/".into());
    let path = parts.uri.path().to_string();
    if path.starts_with("/api/auth/") || path == "/api/auth" || path.starts_with("/api/login") {
        return err(404, "not found");
    }
    let bytes = match axum::body::to_bytes(body, 1_000_000).await {
        Ok(b) => b,
        Err(_) => return err(413, "request too large"),
    };
    let is_cfg_put = parts.method == Method::PUT && path == "/api/config";
    let resp = to_router(&d, parts.method, &path_q, if bytes.is_empty() { None } else { Some(bytes) }).await;
    if is_cfg_put && resp.status().is_success() {
        // Force immediate re-check of auth epoch in case the admin password was changed.
        d.epoch_cache.lock().unwrap().1 = 0;
    }
    resp
}

async fn session(State(d): State<Arc<Dash>>, headers: HeaderMap) -> Response {
    if valid_cookie(&d, &headers).await { Json(json!({"ok": true})).into_response() } else { err(401, "login required") }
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

fn is_static_path(p: &str) -> bool {
    if p.starts_with("assets/") {
        return true;
    }
    matches!(
        p.rsplit('.').next().unwrap_or(""),
        "js" | "mjs" | "css" | "json" | "svg" | "png" | "ico" | "woff2" | "map"
    )
}

async fn files(State(d): State<Arc<Dash>>, req: Request) -> Response {
    if req.method() != Method::GET && req.method() != Method::HEAD {
        return err(405, "method not allowed");
    }
    let p = req.uri().path().trim_start_matches('/');
    if p.split('/').any(|s| s == ".." || s.contains('\\') || s.contains(':')) {
        return err(400, "bad path");
    }
    let target = d.web.join(if p.is_empty() { "index.html" } else { p });
    let exists = tokio::fs::metadata(&target).await.map(|m| m.is_file()).unwrap_or(false);
    let (file, cache_immutable) = if exists {
        (target, p.starts_with("assets/"))
    } else if is_static_path(p) {
        // Never fall back to index.html for missing hashed JS/CSS assets (especially with immutable caching).
        return (
            StatusCode::NOT_FOUND,
            [(header::CACHE_CONTROL, "no-store"), (header::CONTENT_TYPE, "application/json")],
            Json(ApiError { error: "asset not found".into() }),
        )
            .into_response();
    } else {
        (d.web.join("index.html"), false)
    };
    match tokio::fs::read(&file).await {
        Ok(b) => Response::builder()
            .header(header::CONTENT_TYPE, mime(file.to_str().unwrap_or("")))
            .header(header::CACHE_CONTROL, if cache_immutable { "public, max-age=31536000, immutable" } else { "no-store" })
            .header("content-security-policy", CSP)
            .header("x-content-type-options", "nosniff")
            .header("x-frame-options", "DENY")
            .header("referrer-policy", "no-referrer")
            .body(Body::from(b))
            .unwrap(),
        Err(_) => err(404, "UI not built — run `npm run build:web` and set WEB_DIR"),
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
        token,
        secret,
        web: PathBuf::from(env_or("WEB_DIR", "./web/dist")),
        client: reqwest::Client::builder().tcp_nodelay(true).build().unwrap(),
        tries: Mutex::new(HashMap::new()),
        revoked: Mutex::new(HashMap::new()),
        epoch_cache: Mutex::new((None, 0)),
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
