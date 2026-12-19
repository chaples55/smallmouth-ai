//! Private control API (:8002) used by the dashboard service and the rollout tool.
//! Bearer CONTROL_TOKEN guards `/api/*`; the HA peer uses `/ha/export` with the sync token.
use crate::config::*;
use crate::state::App;
use crate::stats::DayStats;
use crate::util::*;
use api_types::*;
use axum::extract::{Path, Query, Request, State};
use axum::http::{header, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::atomic::Ordering;
use std::sync::Arc;

type S = State<Arc<App>>;

pub struct ApiErr(pub u16, pub String);
impl IntoResponse for ApiErr {
    fn into_response(self) -> Response {
        (StatusCode::from_u16(self.0).unwrap_or(StatusCode::BAD_REQUEST), Json(ApiError { error: self.1 })).into_response()
    }
}
fn bad<T>(m: impl Into<String>) -> Result<T, ApiErr> {
    Err(ApiErr(400, m.into()))
}
fn nf<T>(m: impl Into<String>) -> Result<T, ApiErr> {
    Err(ApiErr(404, m.into()))
}
type R<T> = Result<Json<T>, ApiErr>;
fn ok() -> Json<Value> {
    Json(json!({"ok": true}))
}

fn bearer(h: &axum::http::HeaderMap) -> Option<String> {
    let a = h.get(header::AUTHORIZATION)?.to_str().ok()?.trim();
    if a.len() > 7 && a[..7].eq_ignore_ascii_case("bearer ") { Some(a[7..].trim().to_string()) } else { None }
}

async fn guard(State(app): S, req: Request, next: Next) -> Response {
    let p = req.uri().path().to_string();
    if p == "/ha/export" {
        let snap = app.snap();
        return match bearer(req.headers()) {
            Some(t) if safe_eq(&t, &snap.cfg.ha.sync_token) => next.run(req).await,
            _ => ApiErr(401, "bad sync token".into()).into_response(),
        };
    }
    if !p.starts_with("/api/") {
        return ApiErr(404, "not found".into()).into_response();
    }
    match bearer(req.headers()) {
        Some(t) if safe_eq(&t, &app.control_token) => {}
        _ => return ApiErr(401, "bad control token".into()).into_response(),
    }
    let snap = app.snap();
    let is_write = req.method() != axum::http::Method::GET;
    if snap.cfg.ha.role == HaRole::Replica && is_write && !p.starts_with("/api/ha") && !p.starts_with("/api/auth/") {
        return ApiErr(409, "this node is a read-only replica — edit on the primary, or Promote this node in Settings → High availability".into()).into_response();
    }
    next.run(req).await
}

pub fn router(app: Arc<App>) -> Router {
    Router::new()
        .route("/ha/export", get(ha_export))
        .route("/api/state", get(state))
        .route("/api/node", get(node))
        .route("/api/requests", get(requests))
        .route("/api/usage", get(usage))
        .route("/api/config", get(get_config).put(put_config))
        .route("/api/backends", post(add_backend))
        .route("/api/backends/order", put(order_backends))
        .route("/api/backends/{id}", put(edit_backend).delete(del_backend))
        .route("/api/backends/{id}/probe", post(probe_one))
        .route("/api/users", get(list_users).post(add_user))
        .route("/api/users/{id}", put(edit_user).delete(del_user))
        .route("/api/users/{id}/regenerate", post(regen_user))
        .route("/api/ha", get(get_ha).put(put_ha))
        .route("/api/ha/promote", post(promote))
        .route("/api/auth/verify", post(verify))
        .route("/api/auth/epoch", get(auth_epoch_ep))
        .layer(middleware::from_fn_with_state(app.clone(), guard))
        .with_state(app)
}

/* ───────────── views ───────────── */

fn admin_ok(app: &App, pw: &str) -> bool {
    if let Ok(e) = std::env::var("ADMIN_PASSWORD") {
        if !e.is_empty() {
            return safe_eq(pw, &e);
        }
    }
    match &app.snap().cfg.admin_password_hash {
        Some(h) => verify_password(pw, h),
        None => false,
    }
}

/// Short opaque fingerprint of the active admin credential so password changes invalidate dashboard sessions.
fn auth_epoch(app: &App) -> String {
    let material = std::env::var("ADMIN_PASSWORD")
        .ok()
        .filter(|e| !e.is_empty())
        .map(|e| format!("env:{e}"))
        .unwrap_or_else(|| app.snap().cfg.admin_password_hash.clone().unwrap_or_default());
    sha(&format!("smallmouth-auth-epoch|{material}"))[..16].to_string()
}

fn finish(s: UsageStat) -> UsageRow {
    let tps = if s.gen_ms > 0.0 { Some(((s.gen_tok / s.gen_ms * 1000.0) * 10.0).round() / 10.0) } else { None };
    let ttfb = if s.ttfb_n > 0.0 { Some((s.ttfb_ms / s.ttfb_n).round()) } else { None };
    UsageRow { stat: s, tps, ttfb }
}

fn aggregate(app: &App, users: bool, days: i64) -> BTreeMap<String, UsageStat> {
    let cutoff = if days > 0 { day_key(now_ms() - (days - 1) * 86_400_000) } else { "0000".to_string() };
    let st = app.stats.lock().unwrap();
    let mut out: BTreeMap<String, UsageStat> = BTreeMap::new();
    for (day, d) in st.daily.iter() {
        if day.as_str() < cutoff.as_str() {
            continue;
        }
        let m: &BTreeMap<String, UsageStat> = if users { &d.user } else { &d.backend };
        for (id, a) in m {
            let o = out.entry(id.clone()).or_default();
            o.req += a.req; o.err += a.err; o.fake += a.fake; o.pt += a.pt; o.ct += a.ct;
            o.gen_tok += a.gen_tok; o.gen_ms += a.gen_ms; o.ttfb_ms += a.ttfb_ms; o.ttfb_n += a.ttfb_n;
        }
    }
    out
}

fn backend_view(app: &App, b: &Backend) -> BackendView {
    let rt = app.rt(&b.id);
    let s = rt.st.lock().unwrap();
    BackendView {
        id: b.id.clone(), name: b.name.clone(), url: b.url.clone(), enabled: b.enabled, has_key: !b.api_key.is_empty(), extra_body: b.extra_body.clone(),
        deep_probe: b.deep_probe, health_path: b.health_path.clone().unwrap_or_default(), ready: s.ready && b.enabled,
        status: if b.enabled { s.status.clone() } else { BackendStatus::Disabled }, reason: s.reason.clone(), models: s.models.clone(), served: s.served.clone(),
        inflight: rt.inflight.load(Ordering::Relaxed) as f64, last_probe_at: s.last_probe_at as f64, last_change: s.last_change as f64, probe_ms: s.probe_ms.map(|x| x as f64),
    }
}
fn user_view(u: &User) -> UserView {
    UserView { id: u.id.clone(), name: u.name.clone(), key_hint: u.key_hint.clone(), enabled: u.enabled, priority: u.priority.clone(), created_at: u.created_at as f64 }
}

pub fn node_info(app: &App) -> NodeInfo {
    let snap = app.snap();
    let inflight = app.inflight.load(Ordering::Relaxed) as f64;
    NodeInfo {
        name: snap.cfg.ha.node_name.clone(), role: snap.cfg.ha.role, version: app.version.clone(), started_at: app.started_at as f64, pid: std::process::id() as f64,
        draining: app.draining.load(Ordering::Relaxed), inflight, connections: inflight, last_activity_at: app.last_activity.load(Ordering::Relaxed) as f64,
        owner: app.owner.load(Ordering::Relaxed),
    }
}

async fn node(State(app): S) -> Json<NodeInfo> {
    Json(node_info(&app))
}

async fn state(State(app): S) -> Json<StateView> {
    let snap = app.snap();
    let primary = app.global_primary(&snap).map(|b| b.id);
    let today = aggregate(&app, false, 1);
    let backends: Vec<BackendStateView> = snap.cfg.backends.iter().map(|b| {
        let v = backend_view(&app, b);
        BackendStateView { today: finish(today.get(&b.id).cloned().unwrap_or_default()), backend: v }
    }).collect();
    let online = backends.iter().filter(|b| b.backend.ready && b.backend.enabled).count() as f64;
    let inflight = backends.iter().map(|b| b.backend.inflight).sum();
    let ha = app.ha.lock().unwrap().clone();
    let events: Vec<EventRec> = app.events.lock().unwrap().iter().rev().take(40).cloned().collect();
    let users = snap.cfg.users.iter().map(|u| UserStateView { user: user_view(u), primary: app.candidates(&snap, Some(u)).first().map(|b| b.id.clone()) }).collect();
    Json(StateView {
        now: now_ms() as f64, primary, public_model_name: snap.cfg.public_model_name.clone(),
        ha: HaBrief { role: snap.cfg.ha.role, node_name: snap.cfg.ha.node_name.clone(), peer_url: snap.cfg.ha.peer_url.clone(), sync_ok: ha.ok, last_sync_at: ha.last_sync_at as f64 },
        node: node_info(&app), online, total: backends.len() as f64, inflight, backends, events, users,
    })
}

#[derive(Deserialize)]
struct Lim {
    limit: Option<usize>,
    days: Option<i64>,
}

async fn requests(State(app): S, Query(q): Query<Lim>) -> Json<Vec<RequestRec>> {
    let n = q.limit.unwrap_or(100).clamp(1, crate::stats::RECENT_MAX);
    Json(app.stats.lock().unwrap().recent.iter().rev().take(n).cloned().collect())
}

async fn usage(State(app): S, Query(q): Query<Lim>) -> Json<UsageView> {
    let days = q.days.unwrap_or(0);
    let snap = app.snap();
    let be = aggregate(&app, false, days);
    let us = aggregate(&app, true, days);
    let daily: Vec<DailyTotal> = {
        let st = app.stats.lock().unwrap();
        let all: Vec<(&String, &DayStats)> = st.daily.iter().collect();
        let skip = all.len().saturating_sub(30);
        all.into_iter().skip(skip).map(|(day, d)| {
            let mut t = DailyTotal { day: day.clone(), req: 0.0, pt: 0.0, ct: 0.0 };
            for a in d.backend.values() { t.req += a.req; t.pt += a.pt; t.ct += a.ct; }
            t
        }).collect()
    };
    Json(UsageView {
        backends: be.into_iter().map(|(id, a)| {
            let name = snap.backend(&id).map(|b| b.name.clone()).unwrap_or_else(|| if id == "_none" { "(no server — fallback reply)".into() } else { format!("{id} (removed)") });
            NamedUsage { id, name, row: finish(a) }
        }).collect(),
        users: us.into_iter().map(|(id, a)| {
            let name = snap.user(&id).map(|u| u.name.clone()).unwrap_or_else(|| format!("{id} (removed)"));
            NamedUsage { id, name, row: finish(a) }
        }).collect(),
        daily,
    })
}

/* ───────────── config ───────────── */

async fn get_config(State(app): S) -> Json<ConfigView> {
    let c = app.snap().cfg.clone();
    Json(ConfigView {
        public_model_name: c.public_model_name, context_window: c.context_window as f64, no_server_message: c.no_server_message,
        reasoning: ReasoningSettings { mode: c.reasoning.mode, value: c.reasoning.value }, inject_stream_usage: c.inject_stream_usage,
        max_body_mb: c.max_body_mb as f64, busy_wait_ms: c.busy_wait_ms as f64,
        probe: ProbeSettings { interval_ms: c.probe.interval_ms as f64, timeout_ms: c.probe.timeout_ms as f64, fail_threshold: c.probe.fail_threshold as f64, busy_grace_ms: c.probe.busy_grace_ms as f64, deep_interval_ms: c.probe.deep_interval_ms as f64 },
        admin_password_from_env: std::env::var("ADMIN_PASSWORD").map(|v| !v.is_empty()).unwrap_or(false),
    })
}

fn valid_model_name(s: &str) -> bool {
    let n = s.chars().count();
    (1..=64).contains(&n) && s.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '.' || c == '-' || c == ' ' || c == ':')
}

async fn put_config(State(app): S, Json(b): Json<ConfigUpdate>) -> R<Value> {
    if std::env::var("ADMIN_PASSWORD").map(|v| !v.is_empty()).unwrap_or(false) && b.new_admin_password.is_some() {
        return bad("admin password is set via ADMIN_PASSWORD env");
    }
    app.try_mutate(|c| {
        if let Some(n) = &b.public_model_name {
            if !valid_model_name(n) { return bad("invalid model name"); }
            c.public_model_name = n.clone();
        }
        if let Some(n) = b.context_window {
            if !(512.0..=1e8).contains(&n) { return bad("invalid context window"); }
            c.context_window = n.round() as u64;
        }
        if let Some(m) = &b.no_server_message {
            if m.trim().is_empty() { return bad("message cannot be empty"); }
            c.no_server_message = m.chars().take(2000).collect();
        }
        if let Some(r) = &b.reasoning {
            if let Some(mode) = r.mode { c.reasoning.mode = mode; }
            if let Some(v) = &r.value { if !v.trim().is_empty() { c.reasoning.value = v.trim().to_string(); } }
            if c.reasoning.mode == ReasoningMode::Force && c.reasoning.value.trim().is_empty() {
                return bad("reasoning value required in force mode");
            }
        }
        if let Some(v) = b.inject_stream_usage { c.inject_stream_usage = v; }
        if let Some(v) = b.max_body_mb { c.max_body_mb = v.clamp(1.0, 512.0) as u64; }
        if let Some(v) = b.busy_wait_ms { c.busy_wait_ms = v.clamp(0.0, 3_600_000.0) as u64; }
        if let Some(p) = &b.probe {
            if let Some(v) = p.interval_ms { c.probe.interval_ms = v.clamp(200.0, 300_000.0) as u64; }
            if let Some(v) = p.timeout_ms { c.probe.timeout_ms = v.clamp(200.0, 120_000.0) as u64; }
            if let Some(v) = p.fail_threshold { c.probe.fail_threshold = v.clamp(1.0, 100.0) as u32; }
            if let Some(v) = p.busy_grace_ms { c.probe.busy_grace_ms = v.clamp(0.0, 3_600_000.0) as u64; }
            if let Some(v) = p.deep_interval_ms { c.probe.deep_interval_ms = v.clamp(1_000.0, 3_600_000.0) as u64; }
        }
        if let Some(pw) = &b.new_admin_password {
            if !pw.is_empty() {
                if pw.chars().count() < 8 { return bad("password must be at least 8 characters"); }
                c.admin_password_hash = Some(hash_password(pw));
            }
        }
        Ok(())
    })?;
    Ok(ok())
}

/* ───────────── servers ───────────── */

fn read_backend(b: &BackendInput, o: &mut Backend) -> Result<(), ApiErr> {
    if let Some(n) = &b.name {
        if n.trim().is_empty() { return bad("name required"); }
        o.name = n.trim().chars().take(60).collect();
    }
    if let Some(u) = &b.url {
        o.url = norm_url(u).map_err(|e| ApiErr(400, format!("invalid URL: {e}")))?;
    }
    if let Some(k) = &b.api_key { o.api_key = k.trim().to_string(); }
    if let Some(v) = b.enabled { o.enabled = v; }
    if let Some(v) = b.deep_probe { o.deep_probe = v; }
    if let Some(h) = &b.health_path {
        let h = h.trim();
        if h.is_empty() {
            o.health_path = None;
        } else {
            if h.chars().any(|c| c.is_whitespace() || c.is_control()) {
                return bad("invalid healthPath");
            }
            o.health_path = Some(if h.starts_with('/') { h.to_string() } else { format!("/{h}") });
        }
    }
    if let Some(x) = &b.extra_body {
        let v = match x {
            Value::String(s) if s.trim().is_empty() => json!({}),
            Value::String(s) => serde_json::from_str::<Value>(s).map_err(|_| ApiErr(400, "extraBody must be valid JSON".into()))?,
            other => other.clone(),
        };
        if !v.is_object() { return bad("extraBody must be a JSON object"); }
        o.extra_body = v;
    }
    if o.name.is_empty() || o.url.is_empty() { return bad("name and url required"); }
    Ok(())
}

fn spawn_probe(app: &Arc<App>, b: Backend) {
    let a = app.clone();
    tokio::spawn(async move { crate::probe::probe_backend(&a, &b).await });
}

async fn add_backend(State(app): S, Json(i): Json<BackendInput>) -> R<BackendView> {
    let b = app.try_mutate(|c| {
        let mut o = mk_backend("", "");
        read_backend(&i, &mut o)?;
        if c.backends.iter().any(|x| x.url == o.url) { return bad("that server is already in the list"); }
        c.backends.push(o.clone());
        Ok(o)
    })?;
    app.event("config", format!("added server {} ({})", b.name, b.url));
    spawn_probe(&app, b.clone());
    Ok(Json(backend_view(&app, &b)))
}

async fn order_backends(State(app): S, Json(i): Json<OrderInput>) -> R<Value> {
    app.try_mutate(|c| {
        let mut set = std::collections::HashSet::new();
        if i.ids.len() != c.backends.len() || !i.ids.iter().all(|id| set.insert(id.clone()) && c.backends.iter().any(|b| &b.id == id)) {
            return bad("ids must list every server exactly once");
        }
        let mut nb = Vec::new();
        for id in &i.ids { nb.push(c.backends.iter().find(|b| &b.id == id).unwrap().clone()); }
        c.backends = nb;
        Ok(())
    })?;
    let names: Vec<String> = app.snap().cfg.backends.iter().map(|b| b.name.clone()).collect();
    app.event("config", format!("priority order changed: {}", names.join(" > ")));
    Ok(ok())
}

async fn edit_backend(State(app): S, Path(id): Path<String>, Json(i): Json<BackendInput>) -> R<BackendView> {
    let b = app.try_mutate(|c| {
        let Some(pos) = c.backends.iter().position(|b| b.id == id) else { return nf("no such server") };
        let before = c.backends[pos].url.clone();
        let mut n = c.backends[pos].clone();
        read_backend(&i, &mut n)?;
        if c.backends.iter().any(|x| x.id != id && x.url == n.url) {
            return bad("that server is already in the list");
        }
        let changed = n.url != before;
        c.backends[pos] = n.clone();
        Ok((n, changed))
    })?;
    let (b, url_changed) = b;
    if url_changed {
        let rt = app.rt(&b.id);
        let mut s = rt.st.lock().unwrap();
        s.ready = false; s.status = BackendStatus::Unknown; s.reason = "URL changed".into(); s.models.clear(); s.served = None;
    }
    spawn_probe(&app, b.clone());
    Ok(Json(backend_view(&app, &b)))
}

async fn del_backend(State(app): S, Path(id): Path<String>) -> R<Value> {
    let name = app.try_mutate(|c| {
        let Some(pos) = c.backends.iter().position(|b| b.id == id) else { return nf("no such server") };
        let b = c.backends.remove(pos);
        for u in c.users.iter_mut() { if let Some(p) = &mut u.priority { p.retain(|x| x != &id); } }
        Ok(b.name)
    })?;
    app.event("config", format!("removed server {name}"));
    Ok(ok())
}

async fn probe_one(State(app): S, Path(id): Path<String>) -> R<BackendView> {
    let Some(b) = app.snap().backend(&id).cloned() else { return nf("no such server") };
    crate::probe::probe_backend(&app, &b).await;
    Ok(Json(backend_view(&app, &b)))
}

/* ───────────── users ───────────── */

fn read_priority(c: &Config, p: &Option<Vec<String>>) -> Result<Option<Vec<String>>, ApiErr> {
    let Some(p) = p else { return Ok(None) };
    let mut set = std::collections::HashSet::new();
    if !p.iter().all(|id| set.insert(id.clone()) && c.backends.iter().any(|b| &b.id == id)) { return bad("invalid priority list"); }
    Ok(Some(p.clone()))
}

async fn list_users(State(app): S) -> Json<Vec<UserView>> {
    Json(app.snap().cfg.users.iter().map(user_view).collect())
}

async fn add_user(State(app): S, Json(i): Json<UserCreate>) -> R<UserCreated> {
    let name: String = i.name.trim().chars().take(40).collect();
    if name.is_empty() { return bad("name required"); }
    let (user, key) = app.try_mutate(|c| {
        if c.users.iter().any(|u| u.name.to_lowercase() == name.to_lowercase()) { return bad("a user with that name already exists"); }
        let pr = read_priority(c, &i.priority)?;
        let (u, k) = mk_user(&name, pr);
        c.users.push(u.clone());
        Ok((u, k))
    })?;
    app.event("config", format!("created user {name}"));
    Ok(Json(UserCreated { user: user_view(&user), key }))
}

async fn edit_user(State(app): S, Path(id): Path<String>, Json(i): Json<UserUpdate>) -> R<UserView> {
    let u = app.try_mutate(|c| {
        let prio = match &i.priority { Some(p) => Some(read_priority(c, p)?), None => None };
        let Some(pos) = c.users.iter().position(|u| u.id == id) else { return nf("no such user") };
        if let Some(n) = &i.name {
            let n: String = n.trim().chars().take(40).collect();
            if n.is_empty() { return bad("name required"); }
            if c.users.iter().any(|x| x.id != id && x.name.to_lowercase() == n.to_lowercase()) {
                return bad("a user with that name already exists");
            }
            c.users[pos].name = n;
        }
        if let Some(e) = i.enabled { c.users[pos].enabled = e; }
        if let Some(p) = prio { c.users[pos].priority = p; }
        Ok(c.users[pos].clone())
    })?;
    Ok(Json(user_view(&u)))
}

async fn regen_user(State(app): S, Path(id): Path<String>) -> R<UserCreated> {
    let key = new_key();
    let u = app.try_mutate(|c| {
        let Some(u) = c.users.iter_mut().find(|u| u.id == id) else { return nf("no such user") };
        u.key_hash = sha(&key);
        u.key_hint = key_hint(&key);
        Ok(u.clone())
    })?;
    Ok(Json(UserCreated { user: user_view(&u), key }))
}

async fn del_user(State(app): S, Path(id): Path<String>) -> R<Value> {
    app.try_mutate(|c| {
        let n = c.users.len();
        c.users.retain(|u| u.id != id);
        if c.users.len() == n { return nf("no such user"); }
        Ok(())
    })?;
    Ok(ok())
}

/* ───────────── HA ───────────── */

fn ha_view(app: &App) -> HaView {
    let c = app.snap().cfg.clone();
    let h = app.ha.lock().unwrap().clone();
    HaView { role: c.ha.role, peer_url: c.ha.peer_url, node_name: c.ha.node_name, sync_token: c.ha.sync_token, rev: c.rev as f64, last_sync_at: h.last_sync_at as f64, sync_ok: h.ok, sync_error: h.error }
}

async fn ha_export(State(app): S) -> Json<Value> {
    let c = app.snap().cfg.clone();
    let v = serde_json::to_value(&c).unwrap_or(Value::Null);
    let mut config = serde_json::Map::new();
    for k in crate::ha::SYNC_KEYS {
        if let Some(x) = v.get(k) { config.insert(k.to_string(), x.clone()); }
    }
    Json(json!({"rev": c.rev, "node": c.ha.node_name, "role": c.ha.role, "config": config}))
}

async fn get_ha(State(app): S) -> Json<HaView> {
    Json(ha_view(&app))
}

async fn put_ha(State(app): S, Json(i): Json<HaUpdate>) -> R<HaView> {
    let role = app.try_mutate_raw(|cfg| -> Result<Option<HaRole>, ApiErr> {
        if let Some(r) = i.role { cfg.ha.role = r; }
        if let Some(p) = &i.peer_url {
            let v = p.trim();
            if v.is_empty() {
                cfg.ha.peer_url.clear();
            } else {
                cfg.ha.peer_url = norm_url(v).map_err(|e| ApiErr(400, format!("invalid peerUrl: {e}")))?;
            }
        }
        if let Some(t) = &i.sync_token { if !t.trim().is_empty() { cfg.ha.sync_token = t.trim().to_string(); } }
        if let Some(n) = &i.node_name { let n: String = n.trim().chars().take(40).collect(); if !n.is_empty() { cfg.ha.node_name = n; } }
        if cfg.ha.role == HaRole::Replica && cfg.ha.peer_url.is_empty() { return bad("a replica needs the primary's control URL"); }
        Ok(Some(cfg.ha.role))
    })?.unwrap();
    app.ha.lock().unwrap().ok = None;
    app.event("ha", format!("HA role is now {role:?}"));
    if role == HaRole::Replica { crate::ha::sync_once(&app).await; }
    Ok(Json(ha_view(&app)))
}

async fn promote(State(app): S) -> R<HaView> {
    app.try_mutate(|cfg| -> Result<(), ApiErr> {
        cfg.ha.role = HaRole::Primary;
        Ok(())
    })?;
    app.event("ha", "promoted to PRIMARY — this node now owns the config".into());
    Ok(Json(ha_view(&app)))
}

async fn verify(State(app): S, Json(i): Json<LoginInput>) -> R<Value> {
    if admin_ok(&app, &i.password) {
        Ok(Json(json!({"ok": true, "epoch": auth_epoch(&app)})))
    } else {
        Err(ApiErr(401, "wrong password".into()))
    }
}

async fn auth_epoch_ep(State(app): S) -> Json<Value> {
    Json(json!({"epoch": auth_epoch(&app)}))
}
