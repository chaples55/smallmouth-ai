//! Readiness probing: `/health` AND `/v1/models` (and optionally a 1-token completion while idle).
use crate::config::Backend;
use crate::state::{App, ProbingGuard};
use crate::util::now_ms;
use api_types::BackendStatus;
use serde_json::{json, Value};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

struct Probed {
    ms: i64,
    status: Option<u16>,
    body: String,
    err: Option<String>,
}

async fn breq(app: &App, b: &Backend, method: &str, path: &str, timeout_ms: u64, body: Option<Value>) -> Probed {
    let t0 = now_ms();
    let url = format!("{}{}", b.url, path);
    let mut rb = app.probe_client.request(reqwest::Method::from_bytes(method.as_bytes()).unwrap(), url).timeout(Duration::from_millis(timeout_ms)).header("accept-encoding", "identity");
    if !b.api_key.is_empty() {
        rb = rb.header("authorization", format!("Bearer {}", b.api_key)).header("x-api-key", &b.api_key);
    }
    if let Some(j) = body {
        rb = rb.json(&j);
    }
    match rb.send().await {
        Ok(r) => {
            let status = r.status().as_u16();
            let body = match r.bytes().await {
                Ok(bs) => String::from_utf8_lossy(&bs[..bs.len().min(2_000_000)]).into_owned(),
                Err(_) => String::new(),
            };
            Probed { ms: now_ms() - t0, status: Some(status), body, err: None }
        }
        Err(e) => {
            let err = if e.is_timeout() { "TIMEOUT".to_string() } else if is_refused(&e) { "ECONNREFUSED".to_string() } else if e.is_connect() { "UNREACHABLE".to_string() } else { "ERR".to_string() };
            Probed { ms: now_ms() - t0, status: None, body: String::new(), err: Some(err) }
        }
    }
}

pub fn is_refused(e: &reqwest::Error) -> bool {
    let mut src: Option<&(dyn std::error::Error + 'static)> = std::error::Error::source(e);
    while let Some(s) = src {
        if let Some(io) = s.downcast_ref::<std::io::Error>() {
            if io.kind() == std::io::ErrorKind::ConnectionRefused {
                return true;
            }
        }
        src = s.source();
    }
    false
}

pub async fn probe_backend(app: &Arc<App>, b: &Backend) {
    let rt = app.rt(&b.id);
    if !b.enabled {
        return;
    }
    let snap = app.snap();
    let p = &snap.cfg.probe;
    let Some(_probe_guard) = ProbingGuard::try_acquire(&rt) else {
        return;
    };
    {
        let mut s = rt.st.lock().unwrap();
        // a server that is demonstrably streaming bytes right now is alive — skip the probe
        if rt.inflight.load(Ordering::Relaxed) > 0 && now_ms() - rt.last_byte_at.load(Ordering::Relaxed) < p.interval_ms.saturating_mul(2) as i64 && s.ready {
            s.last_probe_at = now_ms();
            return;
        }
    }
    let hp = match b.health_path.as_deref().map(str::trim).filter(|h| !h.is_empty()) {
        Some(h) if h.starts_with('/') => h.to_string(),
        Some(h) => format!("/{h}"),
        None => "/health".into(),
    };
    let (h, m) = tokio::join!(breq(app, b, "GET", &hp, p.timeout_ms, None), breq(app, b, "GET", "/v1/models", p.timeout_ms, None));
    {
        let mut s = rt.st.lock().unwrap();
        s.last_probe_at = now_ms();
        s.probe_ms = Some(h.ms.max(m.ms));
    }
    let mut ready = false;
    let mut reason = String::new();
    let mut models: Vec<String> = vec![];
    match m.status {
        Some(200) => {
            if let Ok(j) = serde_json::from_str::<Value>(&m.body) {
                models = j.get("data").and_then(|d| d.as_array()).map(|a| a.iter().filter_map(|x| x.get("id").and_then(|i| i.as_str()).map(String::from)).collect()).unwrap_or_default();
            }
            if models.is_empty() { reason = "no model loaded".into(); } else { ready = true; }
        }
        Some(404) | Some(405) | Some(501) => {
            if h.status == Some(200) { ready = true; } else { reason = format!("no /v1/models, health {}", h.status.map(|s| s.to_string()).or(h.err.clone()).unwrap_or_default()); }
        }
        Some(401) | Some(403) => reason = "auth failed — check API key".into(),
        Some(s) => reason = format!("models HTTP {s}"),
        None => reason = match m.err.as_deref() { Some("ECONNREFUSED") => "connection refused".into(), Some(e) => e.to_lowercase(), None => "unreachable".into() },
    }
    if ready && h.status == Some(503) { ready = false; reason = "loading (health 503)".into(); }
    else if ready && h.status.map(|s| s >= 500).unwrap_or(false) { ready = false; reason = format!("health HTTP {}", h.status.unwrap()); }

    let mut deep_timed_out = false;
    let mut deep_loading = false;
    if ready && b.deep_probe {
        let due = rt.inflight.load(Ordering::Relaxed) == 0 && now_ms() - rt.st.lock().unwrap().last_deep_at > p.deep_interval_ms as i64;
        if due {
            rt.st.lock().unwrap().last_deep_at = now_ms();
            let d = breq(app, b, "POST", "/v1/chat/completions", 60_000, Some(json!({"model": models.first().cloned().unwrap_or_else(|| "x".into()), "max_tokens": 1, "messages": [{"role": "user", "content": "hi"}], "stream": false}))).await;
            deep_timed_out = d.err.as_deref() == Some("TIMEOUT");
            deep_loading = d.status == Some(503);
            let mut s = rt.st.lock().unwrap();
            s.deep_ok = d.status == Some(200);
            if !s.deep_ok { s.deep_reason = format!("deep probe {}", d.status.map(|x| x.to_string()).or(d.err).unwrap_or_default()); }
        }
        let s = rt.st.lock().unwrap();
        if !s.deep_ok { ready = false; reason = s.deep_reason.clone(); }
    }

    if ready {
        {
            let mut s = rt.st.lock().unwrap();
            s.fails = 0; s.soft_since = 0; s.models = models.clone(); s.served = models.first().cloned();
        }
        app.set_ready(b, true, &if models.is_empty() { "health ok".to_string() } else { format!("serving {}", models[0]) }, Some(BackendStatus::Ready));
        return;
    }
    let timed_out = h.err.as_deref() == Some("TIMEOUT") || m.err.as_deref() == Some("TIMEOUT") || deep_timed_out;
    if !timed_out {
        {
            let mut s = rt.st.lock().unwrap();
            s.fails = 0; s.soft_since = 0;
        }
        let loading = h.status == Some(503) || m.status == Some(503) || deep_loading;
        app.set_ready(b, false, if reason.is_empty() { "unreachable" } else { &reason }, Some(if loading { BackendStatus::Loading } else { BackendStatus::Down }));
        return;
    }
    // soft failure (timeouts): tolerate while busy, otherwise need N consecutive
    let mark_down;
    {
        let mut s = rt.st.lock().unwrap();
        if s.soft_since == 0 { s.soft_since = now_ms(); }
        if rt.inflight.load(Ordering::Relaxed) > 0 && now_ms() - s.soft_since < p.busy_grace_ms as i64 {
            return;
        }
        s.fails += 1;
        mark_down = s.fails >= p.fail_threshold;
    }
    if mark_down {
        app.set_ready(b, false, "probe timeouts", Some(BackendStatus::Down));
    }
}

/// Scheduler: ready servers every `interval_ms`, down/loading ones faster (max 1.5 s).
pub fn start(app: Arc<App>) {
    tokio::spawn(async move {
        let mut last: std::collections::HashMap<String, i64> = Default::default();
        let mut tick = tokio::time::interval(Duration::from_millis(250));
        loop {
            tick.tick().await;
            let snap = app.snap();
            let t = now_ms();
            for b in &snap.cfg.backends {
                if !b.enabled { continue; }
                let ready = app.is_ready(&b.id);
                let gap = if ready { snap.cfg.probe.interval_ms } else { snap.cfg.probe.interval_ms.min(1500) } as i64;
                if t - last.get(&b.id).copied().unwrap_or(0) >= gap {
                    last.insert(b.id.clone(), t);
                    let (a, bb) = (app.clone(), b.clone());
                    tokio::spawn(async move { probe_backend(&a, &bb).await });
                }
            }
        }
    });
}

/// Block until every enabled server has been probed at least once (or `max` elapsed).
pub async fn warm_up(app: &Arc<App>, max: Duration) {
    let start = std::time::Instant::now();
    loop {
        let snap = app.snap();
        let all = snap.cfg.backends.iter().filter(|b| b.enabled).all(|b| app.rt(&b.id).st.lock().unwrap().last_probe_at > 0);
        if all || start.elapsed() > max {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}
