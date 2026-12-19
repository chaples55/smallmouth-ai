//! Shared application state: config snapshot, per-server runtime, stats, process counters.
use crate::config::*;
use crate::stats::Stats;
use crate::util::*;
use api_types::{BackendStatus, EventRec};
use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use tokio::sync::Notify;

/* ───────────── per-server runtime ───────────── */

pub struct RtState {
    pub ready: bool,
    pub status: BackendStatus,
    pub reason: String,
    pub models: Vec<String>,
    pub served: Option<String>,
    pub fails: u32,
    pub soft_since: i64,
    pub last_probe_at: i64,
    pub last_change: i64,
    pub probe_ms: Option<i64>,
    pub deep_ok: bool,
    pub deep_reason: String,
    pub last_deep_at: i64,
}

pub struct Rt {
    pub st: Mutex<RtState>,
    pub probing: AtomicBool,
    pub inflight: AtomicI64,
    pub last_byte_at: AtomicI64,
    /// Fired when the server goes down so requests still waiting for a first byte can fail over.
    pub down: Notify,
}
impl Rt {
    fn new() -> Self {
        Rt {
            st: Mutex::new(RtState {
                ready: false, status: BackendStatus::Unknown, reason: "not probed yet".into(), models: vec![], served: None, fails: 0, soft_since: 0,
                last_probe_at: 0, last_change: now_ms(), probe_ms: None, deep_ok: true, deep_reason: String::new(), last_deep_at: 0,
            }),
            probing: AtomicBool::new(false),
            inflight: AtomicI64::new(0),
            last_byte_at: AtomicI64::new(0),
            down: Notify::new(),
        }
    }
}

/// Holds a backend's probing lock for the lifetime of an in-flight probe (even across future cancellation).
pub struct ProbingGuard(Arc<Rt>);
impl ProbingGuard {
    pub fn try_acquire(rt: &Arc<Rt>) -> Option<Self> {
        rt.probing.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire).ok().map(|_| ProbingGuard(rt.clone()))
    }
}
impl Drop for ProbingGuard {
    fn drop(&mut self) {
        self.0.probing.store(false, Ordering::Release);
    }
}

/// Counts a request against a server for as long as it lives.
pub struct RtGuard(pub Arc<Rt>);
impl RtGuard {
    pub fn new(rt: &Arc<Rt>) -> Self {
        rt.inflight.fetch_add(1, Ordering::Relaxed);
        RtGuard(rt.clone())
    }
}
impl Drop for RtGuard {
    fn drop(&mut self) {
        self.0.inflight.fetch_sub(1, Ordering::Relaxed);
    }
}

/* ───────────── HA bookkeeping ───────────── */

#[derive(Default, Clone)]
pub struct HaState {
    pub last_sync_at: i64,
    pub ok: Option<bool>,
    pub error: String,
}

/* ───────────── the app ───────────── */

pub struct App {
    pub data_dir: PathBuf,
    snap: RwLock<Arc<Snapshot>>,
    pub rts: RwLock<HashMap<String, Arc<Rt>>>,
    pub events: Mutex<VecDeque<EventRec>>,
    pub stats: Mutex<Stats>,
    pub ha: Mutex<HaState>,
    pub client: reqwest::Client,
    pub probe_client: reqwest::Client,
    pub control_token: String,
    pub version: String,
    pub started_at: i64,
    /// True while this process owns the control port and the on-disk state.
    pub owner: AtomicBool,
    pub draining: AtomicBool,
    pub inflight: AtomicI64,
    pub connections: AtomicI64,
    pub last_activity: AtomicI64,
}

impl App {
    pub fn new(data_dir: PathBuf, cfg: Config, version: String) -> Arc<App> {
        let client = reqwest::Client::builder()
            .connect_timeout(std::time::Duration::from_secs(3))
            .pool_idle_timeout(std::time::Duration::from_secs(30))
            .tcp_nodelay(true)
            .tcp_keepalive(std::time::Duration::from_secs(10))
            .build()
            .expect("http client");
        let probe_client = reqwest::Client::builder().pool_idle_timeout(std::time::Duration::from_secs(20)).tcp_nodelay(true).build().expect("probe client");
        let stats = Stats::load(&data_dir);
        let token = control_token(&data_dir);
        let app = Arc::new(App {
            data_dir, snap: RwLock::new(Arc::new(Snapshot::new(cfg))), rts: RwLock::new(HashMap::new()), events: Mutex::new(VecDeque::new()),
            stats: Mutex::new(stats), ha: Mutex::new(HaState::default()), client, probe_client, control_token: token, version, started_at: now_ms(),
            owner: AtomicBool::new(false), draining: AtomicBool::new(false), inflight: AtomicI64::new(0), connections: AtomicI64::new(0),
            last_activity: AtomicI64::new(now_ms()),
        });
        app.sync_rts();
        app
    }

    pub fn snap(&self) -> Arc<Snapshot> {
        self.snap.read().unwrap().clone()
    }

    /// Change the config: clone, mutate, bump revision, swap, persist.
    /// Nothing is stored (and `rev` is not bumped) when `f` returns `Err`.
    pub fn try_mutate<R, E>(&self, f: impl FnOnce(&mut Config) -> Result<R, E>) -> Result<R, E> {
        let r;
        {
            let mut g = self.snap.write().unwrap();
            let mut c = g.cfg.clone();
            r = f(&mut c)?;
            c.rev = now_ms();
            self.persist(&c);
            *g = Arc::new(Snapshot::new(c));
        }
        self.sync_rts();
        Ok(r)
    }

    /// Mutate the config atomically under the write lock without changing `rev` (e.g. local HA settings or sync).
    /// Returning `Ok(None)` leaves the config untouched.
    pub fn try_mutate_raw<R, E>(&self, f: impl FnOnce(&mut Config) -> Result<Option<R>, E>) -> Result<Option<R>, E> {
        let r;
        {
            let mut g = self.snap.write().unwrap();
            let mut c = g.cfg.clone();
            r = f(&mut c)?;
            if r.is_some() {
                self.persist(&c);
                *g = Arc::new(Snapshot::new(c));
            }
        }
        if r.is_some() {
            self.sync_rts();
        }
        Ok(r)
    }

    /// Replace the whole config (reload from disk); `rev` is kept exactly as given.
    pub fn replace(&self, c: Config) {
        {
            let mut g = self.snap.write().unwrap();
            self.persist(&c);
            *g = Arc::new(Snapshot::new(c));
        }
        self.sync_rts();
    }

    /// Only the owner (the process holding the control port) ever writes the shared file.
    fn persist(&self, c: &Config) {
        if self.owner.load(Ordering::Relaxed) {
            if let Err(e) = write_atomic_mode(&config_path(&self.data_dir), c, true) {
                crate::warn!("config save failed: {e}");
            }
        }
    }

    /// Make sure every configured server has a runtime entry; drop entries of removed ones.
    pub fn sync_rts(&self) {
        let snap = self.snap();
        let mut m = self.rts.write().unwrap();
        for b in &snap.cfg.backends {
            m.entry(b.id.clone()).or_insert_with(|| Arc::new(Rt::new()));
        }
        m.retain(|id, _| snap.backend(id).is_some());
    }

    pub fn rt(&self, id: &str) -> Arc<Rt> {
        if let Some(r) = self.rts.read().unwrap().get(id) {
            return r.clone();
        }
        self.rts.write().unwrap().entry(id.to_string()).or_insert_with(|| Arc::new(Rt::new())).clone()
    }

    pub fn event(&self, kind: &str, msg: String) {
        crate::info!("[{kind}] {msg}");
        let mut e = self.events.lock().unwrap();
        e.push_back(EventRec { ts: now_ms() as f64, kind: kind.into(), msg });
        if e.len() > 200 { e.pop_front(); }
    }

    /// Flip a server's readiness; going down aborts requests that have not received a first byte yet.
    pub fn set_ready(&self, b: &Backend, ready: bool, reason: &str, status: Option<BackendStatus>) {
        let rt = self.rt(&b.id);
        let changed;
        {
            let mut s = rt.st.lock().unwrap();
            s.reason = reason.to_string();
            s.status = status.unwrap_or(if ready { BackendStatus::Ready } else { BackendStatus::Down });
            changed = s.ready != ready;
            if changed { s.ready = ready; s.last_change = now_ms(); }
        }
        if changed {
            self.event(if ready { "online" } else { "offline" }, format!("{} {} — {}", b.name, if ready { "is READY" } else { "went down" }, reason));
            if !ready { rt.down.notify_waiters(); }
        }
    }

    pub fn is_ready(&self, id: &str) -> bool {
        self.rt(id).st.lock().unwrap().ready
    }

    /// Ready servers in the order `user` should try them.
    pub fn candidates(&self, snap: &Snapshot, user: Option<&User>) -> Vec<Backend> {
        let ordered: Vec<&Backend> = match user.and_then(|u| u.priority.as_ref()) {
            Some(p) => p.iter().filter_map(|id| snap.backend(id)).collect(),
            None => snap.cfg.backends.iter().collect(),
        };
        ordered.into_iter().filter(|b| b.enabled && self.is_ready(&b.id)).cloned().collect()
    }

    pub fn global_primary(&self, snap: &Snapshot) -> Option<Backend> {
        self.candidates(snap, None).into_iter().next()
    }

    pub fn touch(&self) {
        self.last_activity.store(now_ms(), Ordering::Relaxed);
    }
}
