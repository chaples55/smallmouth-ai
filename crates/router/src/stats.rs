//! Daily usage aggregation, recent request log, and hot-swap late-stats handoff.
use crate::config::write_atomic;
use crate::util::{day_key, now_ms};
use api_types::{RequestRec, UsageStat};
use std::collections::{BTreeMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

#[derive(Default, Clone, serde::Serialize, serde::Deserialize)]
pub struct DayStats {
    #[serde(default)]
    pub backend: BTreeMap<String, UsageStat>,
    #[serde(default)]
    pub user: BTreeMap<String, UsageStat>,
}

#[derive(Default, serde::Serialize, serde::Deserialize)]
pub struct StatsFile {
    #[serde(default)]
    pub daily: BTreeMap<String, DayStats>,
    #[serde(default)]
    pub recent: Vec<RequestRec>,
}

/// Late stats handed off by a draining predecessor after releasing control-port ownership.
#[derive(Default, serde::Serialize, serde::Deserialize)]
pub struct LateStats {
    #[serde(default)]
    pub daily: BTreeMap<String, DayStats>,
    #[serde(default)]
    pub recent: Vec<RequestRec>,
}

pub const RECENT_MAX: usize = 500;
pub const DAILY_RETENTION_DAYS: i64 = 365;

#[derive(Default)]
pub struct Stats {
    /// Totals (what the dashboard shows).
    pub daily: BTreeMap<String, DayStats>,
    pub recent: VecDeque<RequestRec>,
    /// Counts recorded since the last owner flush (so a draining process can hand them to its successor).
    pub delta: BTreeMap<String, DayStats>,
    /// Recent records recorded since the last owner flush (handed off on drain exit).
    pub delta_recent: Vec<RequestRec>,
    /// True whenever in-memory state has changes not yet flushed to `stats.json`.
    pub dirty: bool,
}

fn add(a: &mut UsageStat, b: &UsageStat) {
    a.req += b.req; a.err += b.err; a.fake += b.fake; a.pt += b.pt; a.ct += b.ct;
    a.gen_tok += b.gen_tok; a.gen_ms += b.gen_ms; a.ttfb_ms += b.ttfb_ms; a.ttfb_n += b.ttfb_n;
}

fn merge_days(into: &mut BTreeMap<String, DayStats>, from: &BTreeMap<String, DayStats>) {
    for (day, d) in from {
        let t = into.entry(day.clone()).or_default();
        for (id, s) in &d.backend { add(t.backend.entry(id.clone()).or_default(), s); }
        for (id, s) in &d.user { add(t.user.entry(id.clone()).or_default(), s); }
    }
}

fn merge_recent(target: &mut VecDeque<RequestRec>, extra: impl IntoIterator<Item = RequestRec>) {
    let mut ids: HashSet<String> = target.iter().map(|r| r.id.clone()).collect();
    let mut all: Vec<RequestRec> = target.drain(..).collect();
    for r in extra {
        if ids.insert(r.id.clone()) {
            all.push(r);
        }
    }
    all.sort_by_key(|r| r.ts);
    let skip = all.len().saturating_sub(RECENT_MAX);
    *target = all.into_iter().skip(skip).collect();
}

fn prune_old_days(daily: &mut BTreeMap<String, DayStats>) {
    let cutoff = day_key(now_ms() - DAILY_RETENTION_DAYS * 86_400_000);
    daily.retain(|day, _| day.as_str() >= cutoff.as_str());
}

fn read_late_files(dir: &Path) -> Vec<(PathBuf, LateStats)> {
    let mut out = Vec::new();
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            if name.starts_with("stats-late-") && name.ends_with(".json") {
                if let Ok(s) = std::fs::read_to_string(e.path()) {
                    // Accept both LateStats ({daily, recent}) and legacy bare day-map format
                    let parsed = serde_json::from_str::<LateStats>(&s)
                        .ok()
                        .filter(|l| !l.daily.is_empty() || !l.recent.is_empty())
                        .or_else(|| serde_json::from_str::<BTreeMap<String, DayStats>>(&s).ok().map(|daily| LateStats { daily, recent: vec![] }));
                    if let Some(late) = parsed {
                        out.push((e.path(), late));
                    } else {
                        let _ = std::fs::remove_file(e.path());
                    }
                }
            }
        }
    }
    out
}

impl Stats {
    pub fn record(&mut self, rec: RequestRec) {
        let mut one = UsageStat { req: 1, ..Default::default() };
        if rec.error.is_some() || rec.status >= 400 { one.err = 1; }
        if rec.fake == Some(true) { one.fake = 1; }
        one.pt = rec.pt.unwrap_or(0);
        one.ct = rec.ct.unwrap_or(0);
        if let (Some(g), Some(ct)) = (rec.gen_ms, rec.ct) {
            if ct > 1 { one.gen_tok = (ct - 1) as f64; one.gen_ms = g; }
        }
        if let Some(t) = rec.ttfb_ms.filter(|&t| t >= 0) { one.ttfb_ms = t as u64; one.ttfb_n = 1; }
        let day = day_key(rec.ts);
        let bid = rec.backend_id.clone().unwrap_or_else(|| "_none".into());
        let uid = if rec.user_id.is_empty() { "_anon".to_string() } else { rec.user_id.clone() };
        for map in [&mut self.daily, &mut self.delta] {
            let d = map.entry(day.clone()).or_default();
            add(d.backend.entry(bid.clone()).or_default(), &one);
            add(d.user.entry(uid.clone()).or_default(), &one);
        }
        self.delta_recent.push(rec.clone());
        if self.delta_recent.len() > RECENT_MAX {
            let drop_n = self.delta_recent.len() - RECENT_MAX;
            self.delta_recent.drain(..drop_n);
        }
        self.recent.push_back(rec);
        if self.recent.len() > RECENT_MAX { self.recent.pop_front(); }
        self.dirty = true;
    }

    pub fn load(dir: &Path) -> Stats {
        let path = dir.join("stats.json");
        let f: StatsFile = match std::fs::read_to_string(&path) {
            Ok(s) => match serde_json::from_str(&s) {
                Ok(f) => f,
                Err(e) => {
                    // never silently discard history: keep the unreadable file next to the new one
                    let keep = dir.join(format!("stats.json.unreadable-{}", now_ms()));
                    let _ = std::fs::rename(&path, &keep);
                    crate::warn!("stats.json unreadable ({e}) — moved to {}", keep.display());
                    StatsFile::default()
                }
            },
            Err(_) => StatsFile::default(),
        };
        let mut s = Stats { daily: f.daily, ..Default::default() };
        prune_old_days(&mut s.daily);
        s.recent = f.recent.into_iter().rev().take(RECENT_MAX).collect::<Vec<_>>().into_iter().rev().collect();
        s
    }

    /// Merge absorbed late files and snapshot `StatsFile` if anything changed; returns `None` when idle.
    pub fn prepare_flush(&mut self, late: Vec<LateStats>) -> Option<StatsFile> {
        for l in late {
            merge_days(&mut self.daily, &l.daily);
            if !l.recent.is_empty() {
                merge_recent(&mut self.recent, l.recent);
            }
            self.dirty = true;
        }
        if !self.dirty {
            return None;
        }
        prune_old_days(&mut self.daily);
        let f = StatsFile {
            daily: self.daily.clone(),
            recent: self.recent.iter().rev().take(RECENT_MAX).cloned().collect::<Vec<_>>().into_iter().rev().collect(),
        };
        self.delta.clear();
        self.delta_recent.clear();
        self.dirty = false;
        Some(f)
    }

    /// Synchronous owner flush (used during shutdown handoff).
    pub fn flush_owner(&mut self, dir: &Path) {
        let late_files = read_late_files(dir);
        let paths: Vec<PathBuf> = late_files.iter().map(|(p, _)| p.clone()).collect();
        let late: Vec<LateStats> = late_files.into_iter().map(|(_, l)| l).collect();
        if let Some(f) = self.prepare_flush(late) {
            if let Err(e) = write_atomic(&dir.join("stats.json"), &f) {
                crate::warn!("stats save failed: {e}");
                self.dirty = true;
            } else {
                for p in paths {
                    let _ = std::fs::remove_file(p);
                }
            }
        }
    }

    /// Non-owner exit: hand what we counted since the last flush to whoever owns the data now.
    pub fn flush_late(&mut self, dir: &Path) {
        if self.delta.is_empty() && self.delta_recent.is_empty() {
            return;
        }
        let payload = LateStats {
            daily: std::mem::take(&mut self.delta),
            recent: std::mem::take(&mut self.delta_recent),
        };
        if let Err(e) = write_atomic(&dir.join(format!("stats-late-{}.json", std::process::id())), &payload) {
            crate::warn!("late stats save failed: {e}");
        }
    }

    /// Becoming owner: totals on disk + whatever we counted ourselves meanwhile.
    pub fn reload_on_acquire(&mut self, dir: &Path) {
        let disk = Stats::load(dir);
        let had_delta = !self.delta.is_empty() || !self.delta_recent.is_empty();
        let mut daily = disk.daily;
        merge_days(&mut daily, &self.delta);
        prune_old_days(&mut daily);
        self.daily = daily;
        let mine: Vec<RequestRec> = self.recent.drain(..).collect();
        self.recent = disk.recent;
        merge_recent(&mut self.recent, mine);
        if had_delta {
            self.dirty = true;
        }
    }
}

/// Periodic owner flush that performs disk I/O off Tokio worker threads and outside the `Stats` mutex.
pub async fn flush_owner_async(stats: &Arc<Mutex<Stats>>, dir: PathBuf) {
    let dir_read = dir.clone();
    let late_files = tokio::task::spawn_blocking(move || read_late_files(&dir_read)).await.unwrap_or_default();
    let paths: Vec<PathBuf> = late_files.iter().map(|(p, _)| p.clone()).collect();
    let late: Vec<LateStats> = late_files.into_iter().map(|(_, l)| l).collect();
    let snapshot = stats.lock().unwrap().prepare_flush(late);
    let Some(f) = snapshot else { return };
    let res = tokio::task::spawn_blocking(move || -> std::io::Result<()> {
        write_atomic(&dir.join("stats.json"), &f)?;
        for p in paths {
            let _ = std::fs::remove_file(p);
        }
        Ok(())
    })
    .await;
    match res {
        Ok(Ok(())) => {}
        Ok(Err(e)) => {
            crate::warn!("stats save failed: {e}");
            stats.lock().unwrap().dirty = true;
        }
        Err(e) => {
            crate::warn!("stats flush task failed: {e}");
            stats.lock().unwrap().dirty = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::rid;

    fn sample_rec(id: &str, ts: i64) -> RequestRec {
        RequestRec {
            id: id.into(),
            ts,
            user_id: "u_1".into(),
            user_name: "alice".into(),
            backend_id: Some("b_1".into()),
            backend_name: Some("gpu-a".into()),
            path: "/v1/chat/completions".into(),
            stream: false,
            status: 200,
            ttfb_ms: Some(12),
            total_ms: Some(50),
            pt: Some(10),
            ct: Some(5),
            ..Default::default()
        }
    }

    #[test]
    fn dirty_flag_skips_idle_flushes_and_late_preserves_recent() {
        let dir = std::env::temp_dir().join(format!("smallmouth-stats-test-{}", rid(4)));
        std::fs::create_dir_all(&dir).unwrap();
        let now = now_ms();

        let mut owner = Stats::default();
        assert!(owner.prepare_flush(vec![]).is_none(), "idle stats should not flush");

        owner.record(sample_rec("r1", now - 1000));
        owner.flush_owner(&dir);
        assert!(owner.prepare_flush(vec![]).is_none(), "clean after flush");

        // Simulate draining predecessor writing late stats (daily + recent)
        let mut draining = Stats::default();
        draining.record(sample_rec("r2", now));
        draining.flush_late(&dir);

        // Owner absorbs late file including recent record r2
        owner.flush_owner(&dir);
        let reloaded = Stats::load(&dir);
        assert_eq!(reloaded.recent.len(), 2);
        assert!(reloaded.recent.iter().any(|r| r.id == "r2"));
        let day = day_key(now);
        assert_eq!(reloaded.daily[&day].backend["b_1"].req, 2);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn old_daily_buckets_are_pruned() {
        let mut s = Stats::default();
        s.daily.insert("2020-01-01".into(), DayStats::default());
        s.dirty = true;
        let snap = s.prepare_flush(vec![]).unwrap();
        assert!(!snap.daily.contains_key("2020-01-01"));
    }
}
