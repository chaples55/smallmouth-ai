//! Daily usage aggregation, recent request log, and hot-swap late-stats handoff.
use crate::config::write_atomic;
use crate::util::{day_key, now_ms};
use api_types::{RequestRec, UsageStat};
use std::collections::{BTreeMap, VecDeque};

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

pub const RECENT_MAX: usize = 500;

#[derive(Default)]
pub struct Stats {
    /// Totals (what the dashboard shows).
    pub daily: BTreeMap<String, DayStats>,
    pub recent: VecDeque<RequestRec>,
    /// Counts recorded since the last owner flush (so a draining process can hand them to its successor).
    pub delta: BTreeMap<String, DayStats>,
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

impl Stats {
    pub fn record(&mut self, rec: RequestRec) {
        let mut one = UsageStat { req: 1.0, ..Default::default() };
        if rec.error.is_some() || rec.status >= 400.0 { one.err = 1.0; }
        if rec.fake == Some(true) { one.fake = 1.0; }
        one.pt = rec.pt.unwrap_or(0.0);
        one.ct = rec.ct.unwrap_or(0.0);
        if let (Some(g), Some(ct)) = (rec.gen_ms, rec.ct) {
            if ct > 1.0 { one.gen_tok = ct - 1.0; one.gen_ms = g; }
        }
        if let Some(t) = rec.ttfb_ms { one.ttfb_ms = t; one.ttfb_n = 1.0; }
        let day = day_key(rec.ts as i64);
        let bid = rec.backend_id.clone().unwrap_or_else(|| "_none".into());
        let uid = if rec.user_id.is_empty() { "_anon".to_string() } else { rec.user_id.clone() };
        for map in [&mut self.daily, &mut self.delta] {
            let d = map.entry(day.clone()).or_default();
            add(d.backend.entry(bid.clone()).or_default(), &one);
            add(d.user.entry(uid.clone()).or_default(), &one);
        }
        self.recent.push_back(rec);
        if self.recent.len() > RECENT_MAX { self.recent.pop_front(); }
    }

    pub fn load(dir: &std::path::Path) -> Stats {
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
        s.recent = f.recent.into_iter().rev().take(RECENT_MAX).collect::<Vec<_>>().into_iter().rev().collect();
        s
    }

    /// Owner flush: absorb late files from drained predecessors, then write totals.
    pub fn flush_owner(&mut self, dir: &std::path::Path) {
        if let Ok(rd) = std::fs::read_dir(dir) {
            for e in rd.flatten() {
                let name = e.file_name().to_string_lossy().to_string();
                if name.starts_with("stats-late-") && name.ends_with(".json") {
                    if let Ok(s) = std::fs::read_to_string(e.path()) {
                        if let Ok(late) = serde_json::from_str::<BTreeMap<String, DayStats>>(&s) {
                            merge_days(&mut self.daily, &late);
                        }
                    }
                    let _ = std::fs::remove_file(e.path());
                }
            }
        }
        let f = StatsFile { daily: self.daily.clone(), recent: self.recent.iter().rev().take(200).cloned().collect::<Vec<_>>().into_iter().rev().collect() };
        let _ = write_atomic(&dir.join("stats.json"), &f);
        self.delta.clear();
    }

    /// Non-owner exit: hand what we counted since the last flush to whoever owns the data now.
    pub fn flush_late(&mut self, dir: &std::path::Path) {
        if self.delta.is_empty() { return; }
        let _ = write_atomic(&dir.join(format!("stats-late-{}.json", std::process::id())), &self.delta);
        self.delta.clear();
    }

    /// Becoming owner: totals on disk + whatever we counted ourselves meanwhile.
    pub fn reload_on_acquire(&mut self, dir: &std::path::Path) {
        let disk = Stats::load(dir);
        let mut daily = disk.daily;
        merge_days(&mut daily, &self.delta);
        self.daily = daily;
        let mut ids: std::collections::HashSet<String> = disk.recent.iter().map(|r| r.id.clone()).collect();
        let mut all: Vec<RequestRec> = disk.recent.into_iter().collect();
        for r in self.recent.drain(..) { if ids.insert(r.id.clone()) { all.push(r); } }
        all.sort_by(|a, b| a.ts.partial_cmp(&b.ts).unwrap_or(std::cmp::Ordering::Equal));
        let skip = all.len().saturating_sub(RECENT_MAX);
        self.recent = all.into_iter().skip(skip).collect();
        // our delta is now inside `daily`; keep it for the next flush bookkeeping
    }
}
