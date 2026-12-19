//! Public API: authentication, failover, 429-wait, streaming relay with metrics.
use crate::config::{Backend, Snapshot, User};
use crate::fake::fake_response;
use crate::state::{App, Rt, RtGuard};
use crate::transform::{grab_usage, rewrite_model_value, shape_body, Metrics, SseProc};
use crate::util::*;
use api_types::RequestRec;
use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{header, HeaderMap, HeaderName, HeaderValue, Method, StatusCode};
use axum::response::Response;
use bytes::Bytes;
use futures_util::Stream;
use serde_json::{json, Value};
use std::pin::Pin;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

fn json_resp(status: u16, v: Value) -> Response {
    Response::builder().status(status).header(header::CONTENT_TYPE, "application/json").body(Body::from(v.to_string())).unwrap()
}
fn err_resp(status: u16, msg: &str, kind: &str) -> Response {
    json_resp(status, json!({"error": {"message": msg, "type": kind, "code": status.to_string()}}))
}

fn bearer(h: &HeaderMap) -> Option<String> {
    if let Some(a) = h.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()) {
        let a = a.trim();
        if a.len() > 7 && a[..7].eq_ignore_ascii_case("bearer ") {
            return Some(a[7..].trim().to_string());
        }
    }
    h.get("x-api-key").and_then(|v| v.to_str().ok()).map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

struct Req {
    id: String,
    start: i64,
    user: User,
    path: String,
    stream: bool,
    injected: bool,
}

pub struct InflightGuard(Arc<App>);
impl InflightGuard {
    fn new(app: &Arc<App>) -> Self {
        app.inflight.fetch_add(1, Ordering::Relaxed);
        app.touch();
        InflightGuard(app.clone())
    }
}
impl Drop for InflightGuard {
    fn drop(&mut self) {
        self.0.inflight.fetch_sub(1, Ordering::Relaxed);
        self.0.touch();
    }
}

fn record(app: &App, r: &Req, backend: Option<&Backend>, status: u16, ttfb: Option<i64>, m: Option<&Metrics>, fake: bool, error: Option<String>) {
    let total = now_ms() - r.start;
    let mut rec = RequestRec {
        id: r.id.clone(), ts: r.start, user_id: r.user.id.clone(), user_name: r.user.name.clone(),
        backend_id: backend.map(|b| b.id.clone()), backend_name: backend.map(|b| b.name.clone()),
        path: r.path.clone(), stream: r.stream, status, ttfb_ms: ttfb, total_ms: Some(total),
        fake: if fake { Some(true) } else { None }, error, ..Default::default()
    };
    if let Some(m) = m {
        rec.pt = m.pt.filter(|&v| v >= 0.0).map(|v| v.round() as u64);
        rec.ct = m.ct.filter(|&v| v >= 0.0).map(|v| v.round() as u64);
        let mut gen_ms = m.timings.as_ref().and_then(|t| t.predicted_ms);
        if gen_ms.is_none() {
            gen_ms = match m.first_token_at {
                Some(t) => Some((r.start + total - t) as f64),
                None => ttfb.map(|t| (total - t) as f64),
            };
        }
        rec.gen_ms = gen_ms;
        let ct = m.ct.unwrap_or(0.0);
        rec.tps = m.timings.as_ref().and_then(|t| t.predicted_per_second).or_else(|| match gen_ms {
            Some(g) if g > 0.0 && ct > 1.0 => Some(((ct - 1.0) / g * 1000.0 * 10.0).round() / 10.0),
            _ => None,
        });
        rec.ptps = m.timings.as_ref().and_then(|t| t.prompt_per_second);
    }
    app.stats.lock().unwrap().record(rec);
}

/// Streams the upstream body to the client, rewriting/metering on the way; records the request when it ends or is dropped.
struct Relay {
    inner: Pin<Box<dyn Stream<Item = Result<Bytes, reqwest::Error>> + Send>>,
    sse: Option<SseProc>,
    m: Metrics,
    app: Arc<App>,
    req: Req,
    backend: Backend,
    rt: Arc<Rt>,
    status: u16,
    ttfb: i64,
    done: bool,
    error: Option<String>,
    _g: (RtGuard, InflightGuard),
}
impl Relay {
    fn finish(&mut self) {
        if self.done {
            return;
        }
        self.done = true;
        record(&self.app, &self.req, Some(&self.backend), self.status, Some(self.ttfb), Some(&self.m), false, self.error.take());
    }
}
impl Stream for Relay {
    type Item = Result<Bytes, std::io::Error>;
    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        loop {
            match self.inner.as_mut().poll_next(cx) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(Some(Ok(chunk))) => {
                    self.rt.last_byte_at.store(now_ms(), Ordering::Relaxed);
                    self.app.touch();
                    let out = match self.sse.take() {
                        Some(mut p) => {
                            let o = p.push(&chunk, &mut self.m);
                            self.sse = Some(p);
                            Bytes::from(o)
                        }
                        None => chunk,
                    };
                    if out.is_empty() {
                        continue;
                    }
                    return Poll::Ready(Some(Ok(out)));
                }
                Poll::Ready(Some(Err(e))) => {
                    self.error = Some(format!("upstream stream error: {e}"));
                    self.finish();
                    return Poll::Ready(Some(Err(std::io::Error::other(e.to_string()))));
                }
                Poll::Ready(None) => {
                    if let Some(mut p) = self.sse.take() {
                        let tail = p.flush(&mut self.m);
                        self.finish();
                        if !tail.is_empty() {
                            return Poll::Ready(Some(Ok(Bytes::from(tail))));
                        }
                    } else {
                        self.finish();
                    }
                    return Poll::Ready(None);
                }
            }
        }
    }
}
impl Drop for Relay {
    fn drop(&mut self) {
        if !self.done {
            self.error = Some("client disconnected".into());
            self.finish();
        }
    }
}

fn models_list(snap: &Snapshot) -> Value {
    let c = &snap.cfg;
    json!({"object": "list", "data": [model_obj(snap)], "_": c.context_window})
}
fn model_obj(snap: &Snapshot) -> Value {
    let c = &snap.cfg;
    json!({"id": c.public_model_name, "object": "model", "created": 1_700_000_000, "owned_by": "smallmouth",
        "context_length": c.context_window, "max_model_len": c.context_window, "context_window": c.context_window})
}

fn safe_header_value(s: &str) -> Option<HeaderValue> {
    if let Ok(v) = HeaderValue::from_str(s) {
        return Some(v);
    }
    let ascii: String = s.chars().map(|c| if c.is_ascii_graphic() || c == ' ' { c } else { '-' }).collect();
    HeaderValue::from_str(ascii.trim()).ok()
}
const SKIP_REQ: [&str; 14] = [
    "host", "content-length", "connection", "authorization", "x-api-key", "accept-encoding", "transfer-encoding",
    "keep-alive", "upgrade", "te", "trailer", "proxy-connection", "proxy-authenticate", "proxy-authorization",
];
const SKIP_RESP: [&str; 11] = [
    "content-length", "transfer-encoding", "connection", "content-encoding", "keep-alive", "upgrade",
    "te", "trailer", "proxy-connection", "proxy-authenticate", "proxy-authorization",
];

fn connection_tokens(h: &HeaderMap) -> Vec<String> {
    h.get_all(header::CONNECTION)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|s| s.split(','))
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .collect()
}

pub async fn handle(State(app): State<Arc<App>>, req: Request) -> Response {
    let (parts, body) = req.into_parts();
    let path_q = parts.uri.path_and_query().map(|p| p.as_str().to_string()).unwrap_or_else(|| "/".into());
    let path = parts.uri.path().to_string();
    let snap = app.snap();

    if parts.method == Method::GET && (path == "/health" || path == "/healthz") {
        let online = snap.cfg.backends.iter().filter(|b| b.enabled && app.is_ready(&b.id)).count();
        return json_resp(200, json!({"status": "ok", "online": online, "draining": app.draining.load(Ordering::Relaxed), "version": app.version}));
    }
    if parts.method == Method::GET && path == "/" {
        return json_resp(200, json!({"service": "smaLLMouth router", "model": snap.cfg.public_model_name}));
    }

    let Some(key) = bearer(&parts.headers) else { return err_resp(401, "Missing API key. Send 'Authorization: Bearer <key>'.", "invalid_request_error") };
    let Some(uid) = snap.keys.get(&sha(&key)).cloned() else { return err_resp(401, "Invalid API key.", "invalid_request_error") };
    let Some(user) = snap.user(&uid).cloned() else { return err_resp(401, "Invalid API key.", "invalid_request_error") };
    if !user.enabled {
        return err_resp(403, "This key has been disabled.", "permission_error");
    }

    if parts.method == Method::GET && (path == "/v1/models" || path == "/models") {
        let mut v = models_list(&snap);
        v.as_object_mut().unwrap().remove("_");
        return json_resp(200, v);
    }
    if parts.method == Method::GET && path.starts_with("/v1/models/") {
        return json_resp(200, model_obj(&snap));
    }

    let _ig = InflightGuard::new(&app);

    let limit = (snap.cfg.max_body_mb.max(1) as usize) * 1024 * 1024;
    let bytes = match axum::body::to_bytes(body, limit).await {
        Ok(b) => b,
        Err(_) => return err_resp(413, "Request body too large or interrupted.", "invalid_request_error"),
    };
    let is_json = parts.headers.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).map(|v| v.contains("json")).unwrap_or(false);
    let parsed: Option<Value> = if parts.method == Method::POST && (is_json || bytes.first() == Some(&b'{')) && !bytes.is_empty() {
        match serde_json::from_slice::<Value>(&bytes) {
            Ok(v) if v.is_object() => Some(v),
            Ok(_) => None,
            Err(_) => return err_resp(400, "Request body is not valid JSON.", "invalid_request_error"),
        }
    } else {
        None
    };
    let stream = parsed.as_ref().and_then(|p| p.get("stream")).and_then(|s| s.as_bool()).unwrap_or(false);
    let client_usage = parsed.as_ref().and_then(|p| p.pointer("/stream_options/include_usage")).and_then(|s| s.as_bool()).unwrap_or(false);
    let injected = stream && snap.cfg.inject_stream_usage && path.ends_with("/chat/completions") && !client_usage;
    let r = Req { id: rid(4), start: now_ms(), user: user.clone(), path: path.clone(), stream, injected };

    let mut tried: Vec<String> = vec![];
    loop {
        // Re-read current snapshot on every iteration so live config/user changes apply across failovers & 429 waits
        let cur_snap = app.snap();
        let cur_user = cur_snap.user(&user.id).cloned().unwrap_or_else(|| user.clone());
        if !cur_user.enabled {
            return err_resp(403, "This key has been disabled.", "permission_error");
        }
        // next ready server in this user's order that we have not already given up on
        let cands = app.candidates(&cur_snap, Some(&cur_user));
        let Some(b) = cands.into_iter().find(|b| !tried.contains(&b.id)) else {
            let (resp, status) = fake_response(&cur_snap, &parts.method, &path, parsed.as_ref());
            record(&app, &r, None, status, None, None, true, None);
            return resp;
        };
        tried.push(b.id.clone());
        match try_backend(&app, &cur_snap, &r, &b, &parts.method, &parts.headers, &path_q, &bytes, parsed.as_ref()).await {
            Attempt::Done(resp) => return resp,
            Attempt::Next(why) => app.event("failover", format!("{} → next server ({why})", b.name)),
        }
    }
}

enum Attempt {
    Done(Response),
    Next(String),
}

async fn try_backend(
    app: &Arc<App>, snap: &Arc<Snapshot>, r: &Req, b: &Backend, method: &Method, headers: &HeaderMap, path_q: &str, raw: &Bytes, parsed: Option<&Value>,
) -> Attempt {
    let rt = app.rt(&b.id);
    let guard = RtGuard::new(&rt);
    let body = match parsed {
        Some(p) => shape_body(snap, b, &rt, p, r.injected),
        None => raw.clone(),
    };
    let url = format!("{}{}", b.url, path_q);
    let t0 = std::time::Instant::now();
    let mut retried_stale = false;
    let busy_deadline = std::time::Instant::now() + Duration::from_millis(snap.cfg.busy_wait_ms);
    let mut busy_delay = 400u64;

    let req_conn = connection_tokens(headers);

    loop {
        let mut rb = app.client.request(method.clone(), &url).body(body.clone()).header("accept-encoding", "identity");
        let mut hm = HeaderMap::new();
        for (k, v) in headers.iter() {
            let ks = k.as_str();
            if SKIP_REQ.contains(&ks) || req_conn.iter().any(|c| c == ks) {
                continue;
            }
            hm.append(k.clone(), v.clone());
        }
        if parsed.is_some() {
            hm.insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json"));
        }
        if !b.api_key.is_empty() {
            if let Ok(v) = HeaderValue::from_str(&format!("Bearer {}", b.api_key)) {
                hm.insert(header::AUTHORIZATION, v);
            }
            if let Ok(v) = HeaderValue::from_str(&b.api_key) {
                hm.insert(HeaderName::from_static("x-api-key"), v);
            }
        }
        rb = rb.headers(hm);

        // go down while still waiting for the first byte → give up on this server immediately
        let down = rt.down.notified();
        tokio::pin!(down);
        down.as_mut().enable();
        let sent = tokio::select! {
            r = rb.send() => r,
            _ = &mut down => return Attempt::Next("server went down while waiting".into()),
        };
        let resp = match sent {
            Ok(r) => r,
            Err(e) => {
                if crate::probe::is_refused(&e) {
                    app.set_ready(b, false, "connection refused", None);
                    return Attempt::Next("connect refused".into());
                }
                if !e.is_connect() && !e.is_timeout() && !retried_stale && t0.elapsed() < Duration::from_millis(2000) {
                    retried_stale = true; // stale keep-alive socket: one retry on the same server
                    continue;
                }
                return Attempt::Next(if e.is_timeout() { "timeout".into() } else if e.is_connect() { "connect failed".into() } else { format!("{e}") });
            }
        };
        let status = resp.status().as_u16();
        if status == 429 {
            // server busy → wait on THIS server (the primary is the point), as long as it stays ready and enabled
            let latest = app.snap();
            let still_enabled = latest.backend(&b.id).map(|x| x.enabled).unwrap_or(false);
            if std::time::Instant::now() >= busy_deadline || !still_enabled || !app.is_ready(&b.id) {
                return Attempt::Next("busy for too long".into());
            }
            drop(resp);
            let wait_down = rt.down.notified();
            tokio::pin!(wait_down);
            wait_down.as_mut().enable();
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_millis(busy_delay)) => {}
                _ = &mut wait_down => return Attempt::Next("server went down while busy".into()),
            }
            busy_delay = (busy_delay * 3 / 2).min(2000);
            continue;
        }
        if status == 502 || status == 503 || status == 504 {
            let (a, bb) = (app.clone(), b.clone());
            tokio::spawn(async move { crate::probe::probe_backend(&a, &bb).await });
            return Attempt::Next(format!("HTTP {status}"));
        }

        let ttfb = t0.elapsed().as_millis() as i64;
        rt.last_byte_at.store(now_ms(), Ordering::Relaxed);
        let ctype = resp.headers().get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("").to_lowercase();
        let is_sse = ctype.contains("text/event-stream");
        let resp_conn = connection_tokens(resp.headers());
        let mut out = Response::builder().status(StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY));
        for (k, v) in resp.headers().iter() {
            let ks = k.as_str();
            if SKIP_RESP.contains(&ks) || resp_conn.iter().any(|c| c == ks) {
                continue;
            }
            if is_sse && (ks == "cache-control" || ks == "x-accel-buffering") {
                continue;
            }
            out = out.header(k, v);
        }
        if let Some(hv) = safe_header_value(&b.name) {
            out = out.header("x-smallmouth-backend", hv);
        }
        let name = snap.cfg.public_model_name.clone();

        if is_sse {
            out = out.header("x-accel-buffering", "no").header(header::CACHE_CONTROL, "no-cache");
            let relay = Relay {
                inner: Box::pin(resp.bytes_stream()), sse: Some(SseProc::new(r.injected, &name)), m: Metrics::default(), app: app.clone(),
                req: Req { id: r.id.clone(), start: r.start, user: r.user.clone(), path: r.path.clone(), stream: r.stream, injected: r.injected },
                backend: b.clone(), rt: rt.clone(), status, ttfb, done: false, error: None, _g: (guard, InflightGuard::new(app)),
            };
            return Attempt::Done(out.body(Body::from_stream(relay)).unwrap());
        }
        if ctype.contains("json") {
            let bytes = match resp.bytes().await {
                Ok(b) => b,
                Err(e) => return Attempt::Next(format!("body read failed: {e}")),
            };
            let mut m = Metrics::default();
            let rewritten = match serde_json::from_slice::<Value>(&bytes) {
                Ok(mut j) => {
                    grab_usage(&j, &mut m);
                    if rewrite_model_value(&mut j, &name) {
                        Bytes::from(serde_json::to_vec(&j).unwrap_or_else(|_| bytes.to_vec()))
                    } else {
                        bytes.clone()
                    }
                }
                Err(_) => bytes.clone(),
            };
            let err = if status >= 400 { Some(format!("HTTP {status}")) } else { None };
            record(app, r, Some(b), status, Some(ttfb), Some(&m), false, err);
            drop(guard);
            return Attempt::Done(out.body(Body::from(rewritten)).unwrap());
        }
        // anything else (audio, images, plain text): pass through untouched
        let relay = Relay {
            inner: Box::pin(resp.bytes_stream()), sse: None, m: Metrics::default(), app: app.clone(),
            req: Req { id: r.id.clone(), start: r.start, user: r.user.clone(), path: r.path.clone(), stream: r.stream, injected: false },
            backend: b.clone(), rt: rt.clone(), status, ttfb, done: false, error: None, _g: (guard, InflightGuard::new(app)),
        };
        return Attempt::Done(out.body(Body::from_stream(relay)).unwrap());
    }
}
