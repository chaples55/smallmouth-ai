//! High availability: the replica mirrors the primary's config over `GET <peer>/ha/export`.
use crate::config::Config;
use crate::state::App;
use crate::util::now_ms;
use api_types::HaRole;
use serde_json::Value;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

/// Config sections replicated from the primary (the node's own `ha` section stays local).
pub const SYNC_KEYS: [&str; 11] = [
    "publicModelName", "contextWindow", "noServerMessage", "reasoning", "injectStreamUsage", "maxBodyMB", "busyWaitMs", "probe", "adminPasswordHash", "backends", "users",
];

pub async fn sync_once(app: &Arc<App>) {
    let snap = app.snap();
    if snap.cfg.ha.role != HaRole::Replica || snap.cfg.ha.peer_url.is_empty() {
        return;
    }
    let url = format!("{}/ha/export", snap.cfg.ha.peer_url.trim_end_matches('/'));
    let res: Result<Value, String> = async {
        let r = app.probe_client.get(&url).bearer_auth(&snap.cfg.ha.sync_token).timeout(Duration::from_secs(4)).send().await.map_err(|e| e.to_string())?;
        if !r.status().is_success() {
            return Err(format!("peer answered HTTP {}", r.status().as_u16()));
        }
        r.json::<Value>().await.map_err(|e| e.to_string())
    }
    .await;
    match res {
        Ok(j) => {
            {
                let mut h = app.ha.lock().unwrap();
                h.last_sync_at = now_ms();
                h.ok = Some(true);
                h.error.clear();
            }
            let rev = j.get("rev").and_then(|r| r.as_i64()).unwrap_or(0);
            let Some(remote) = j.get("config").and_then(|c| c.as_object()) else { return };
            // Merge atomically under the write lock against the CURRENT config so a concurrent
            // promote or PUT /api/ha can never be clobbered by a stale pre-await snapshot.
            let applied = app.try_mutate_raw(|cur| -> Result<Option<(usize, usize)>, String> {
                if cur.ha.role != HaRole::Replica || cur.rev == rev {
                    return Ok(None);
                }
                let mut mine = serde_json::to_value(&*cur).map_err(|e| e.to_string())?;
                if let Some(m) = mine.as_object_mut() {
                    for k in SYNC_KEYS {
                        if let Some(v) = remote.get(k) {
                            m.insert(k.to_string(), v.clone());
                        }
                    }
                    m.insert("rev".into(), Value::from(rev));
                }
                let next = serde_json::from_value::<Config>(mine).map_err(|e| e.to_string())?;
                let counts = (next.backends.len(), next.users.len());
                *cur = next;
                Ok(Some(counts))
            });
            match applied {
                Ok(Some((nb, nu))) => app.event("config", format!("config synced from peer ({nb} servers, {nu} users)")),
                Ok(None) => {}
                Err(e) => crate::warn!("peer config not understood: {e}"),
            }
        }
        Err(e) => {
            let first = {
                let mut h = app.ha.lock().unwrap();
                let first = h.ok != Some(false);
                h.ok = Some(false);
                h.error = e.clone();
                first
            };
            if first {
                app.event("ha", format!("peer sync failed: {e}"));
            }
        }
    }
}

/// Runs for the life of the process but only does work while this process owns the control port.
pub fn start(app: Arc<App>) {
    tokio::spawn(async move {
        loop {
            if app.owner.load(Ordering::Relaxed) {
                sync_once(&app).await;
            }
            tokio::time::sleep(Duration::from_secs(5)).await;
        }
    });
}
