//! Persistent configuration stored in `config.json`.
use crate::util::*;
use api_types::{HaRole, ReasoningMode};
use base64::Engine;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase", default)]
pub struct Backend {
    pub id: String,
    pub name: String,
    pub url: String,
    pub api_key: String,
    pub enabled: bool,
    pub extra_body: Value,
    pub deep_probe: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub health_path: Option<String>,
}
impl Default for Backend {
    fn default() -> Self {
        Backend { id: String::new(), name: String::new(), url: String::new(), api_key: String::new(), enabled: true, extra_body: json!({}), deep_probe: false, health_path: None }
    }
}
pub fn mk_backend(name: &str, url: &str) -> Backend {
    Backend { id: format!("b_{}", rid(3)), name: name.into(), url: url.into(), ..Default::default() }
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct User {
    pub id: String,
    pub name: String,
    pub key_hash: String,
    pub key_hint: String,
    pub enabled: bool,
    pub priority: Option<Vec<String>>,
    pub created_at: i64,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase", default)]
pub struct Probe {
    pub interval_ms: u64,
    pub timeout_ms: u64,
    pub fail_threshold: u32,
    pub busy_grace_ms: u64,
    pub deep_interval_ms: u64,
}
impl Default for Probe {
    fn default() -> Self {
        Probe { interval_ms: 2000, timeout_ms: 5000, fail_threshold: 3, busy_grace_ms: 120_000, deep_interval_ms: 30_000 }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default)]
pub struct Reasoning {
    pub mode: ReasoningMode,
    pub value: String,
}
impl Default for Reasoning {
    fn default() -> Self {
        Reasoning { mode: ReasoningMode::ServerDefault, value: "high".into() }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase", default)]
pub struct Ha {
    pub role: HaRole,
    pub peer_url: String,
    pub sync_token: String,
    pub node_name: String,
}
impl Default for Ha {
    fn default() -> Self {
        let host = std::env::var("HOSTNAME").or_else(|_| std::env::var("COMPUTERNAME")).unwrap_or_else(|_| "node".into());
        Ha { role: HaRole::Primary, peer_url: String::new(), sync_token: rid(16), node_name: host }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase", default)]
pub struct Config {
    pub public_model_name: String,
    pub context_window: u64,
    pub no_server_message: String,
    pub reasoning: Reasoning,
    pub inject_stream_usage: bool,
    #[serde(rename = "maxBodyMB")]
    pub max_body_mb: u64,
    pub busy_wait_ms: u64,
    pub probe: Probe,
    pub admin_password_hash: Option<String>,
    pub rev: i64,
    pub ha: Ha,
    pub backends: Vec<Backend>,
    pub users: Vec<User>,
}
impl Default for Config {
    fn default() -> Self {
        Config {
            public_model_name: "smaLLMouth".into(),
            context_window: 262_144,
            no_server_message: "No server is up right now. The smaLLMouth backends are all offline or still loading — please try again in a few minutes.".into(),
            reasoning: Reasoning::default(),
            inject_stream_usage: true,
            max_body_mb: 64,
            busy_wait_ms: 900_000,
            probe: Probe::default(),
            admin_password_hash: None,
            rev: 0,
            ha: Ha::default(),
            backends: vec![],
            users: vec![],
        }
    }
}

/// Immutable view of the config plus a key-hash → user-id index, swapped atomically on change.
pub struct Snapshot {
    pub cfg: Config,
    pub keys: HashMap<String, String>,
}
impl Snapshot {
    pub fn new(cfg: Config) -> Self {
        let keys = cfg.users.iter().map(|u| (u.key_hash.clone(), u.id.clone())).collect();
        Snapshot { cfg, keys }
    }
    pub fn user(&self, id: &str) -> Option<&User> {
        self.cfg.users.iter().find(|u| u.id == id)
    }
    pub fn backend(&self, id: &str) -> Option<&Backend> {
        self.cfg.backends.iter().find(|b| b.id == id)
    }
}

pub fn write_atomic_mode<T: Serialize>(path: &Path, v: &T, secret: bool) -> std::io::Result<()> {
    use std::io::Write;
    let data = serde_json::to_vec_pretty(v).map_err(std::io::Error::other)?;
    let tmp = path.with_extension("json.tmp");
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    if secret {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    #[cfg(not(unix))]
    let _ = secret;
    let mut f = opts.open(&tmp)?;
    f.write_all(&data)?;
    f.sync_all()?;
    drop(f);
    #[cfg(unix)]
    if secret {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
    }
    std::fs::rename(&tmp, path)
}

pub fn write_atomic<T: Serialize>(path: &Path, v: &T) -> std::io::Result<()> {
    write_atomic_mode(path, v, false)
}

fn write_secret_text(path: &Path, text: &str) -> std::io::Result<()> {
    use std::io::Write;
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut f = opts.open(path)?;
    f.write_all(text.as_bytes())?;
    f.sync_all()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    }
    Ok(())
}

pub fn config_path(dir: &Path) -> PathBuf {
    dir.join("config.json")
}

pub fn load_from_disk(dir: &Path) -> Option<Config> {
    let s = std::fs::read_to_string(config_path(dir)).ok()?;
    match serde_json::from_str::<Config>(&s) {
        Ok(c) => Some(c),
        Err(e) => {
            crate::warn!("config.json unreadable: {e}");
            None
        }
    }
}

pub fn new_key() -> String {
    let mut b = [0u8; 24];
    rand::thread_rng().fill_bytes(&mut b);
    format!("sk-sm-{}", base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(b))
}
pub fn key_hint(k: &str) -> String {
    let chars: Vec<char> = k.chars().collect();
    format!("{}…{}", chars.iter().take(11).collect::<String>(), chars[chars.len().saturating_sub(4)..].iter().collect::<String>())
}
pub fn mk_user(name: &str, priority: Option<Vec<String>>) -> (User, String) {
    let key = new_key();
    (User { id: format!("u_{}", rid(3)), name: name.into(), key_hash: sha(&key), key_hint: key_hint(&key), enabled: true, priority, created_at: now_ms() }, key)
}

pub fn norm_url(u: &str) -> Result<String, String> {
    let mut s = u.trim().to_string();
    if s.is_empty() {
        return Err("url required".into());
    }
    if !s.to_lowercase().starts_with("http://") && !s.to_lowercase().starts_with("https://") {
        s = format!("http://{s}");
    }
    let parsed = reqwest::Url::parse(&s).map_err(|e| e.to_string())?;
    let mut p = parsed.path().trim_end_matches('/').to_string();
    if p.ends_with("/v1") {
        p.truncate(p.len() - 3);
    }
    Ok(format!("{}{}", parsed.origin().ascii_serialization(), p))
}

/// Load or create the config. On first run writes `first-run.txt` with generated credentials.
pub fn load_or_init(dir: &Path) -> Config {
    std::fs::create_dir_all(dir).ok();
    if let Some(c) = load_from_disk(dir) {
        return c;
    }
    if config_path(dir).exists() {
        // an existing config we cannot read must never be replaced by a fresh one (that would wipe users and keys)
        eprintln!("refusing to start: {} exists but cannot be parsed (see the warning above). Fix or move it, then restart.", config_path(dir).display());
        std::process::exit(1);
    }
    let mut c = Config::default();
    let replica = std::env::var("HA_ROLE").map(|v| v == "replica").unwrap_or(false);
    if replica {
        c.ha.role = HaRole::Replica;
        c.ha.peer_url = std::env::var("HA_PEER").unwrap_or_default();
        if let Ok(t) = std::env::var("HA_TOKEN") {
            if !t.is_empty() {
                c.ha.sync_token = t;
            }
        }
        c.backends.clear(); // arrives via config sync
    }
    let mut key = "(none — synced from primary)".to_string();
    if !replica {
        let (u, k) = mk_user("owner", None);
        c.users.push(u);
        key = k;
    }
    let pw = rid(8);
    c.admin_password_hash = Some(hash_password(&pw));
    c.rev = if replica { 0 } else { now_ms() };
    let txt = format!("FIRST RUN CREDENTIALS (delete this file once stored)\nadmin password: {pw}\nowner API key:  {key}\nHA sync token:  {}\n", c.ha.sync_token);
    let f = dir.join("first-run.txt");
    if write_secret_text(&f, &txt).is_ok() {
        crate::info!("First run — credentials written to {}", f.display());
    }
    let _ = write_atomic_mode(&config_path(dir), &c, true);
    c
}

/// Shared secret between the dashboard and the router (env wins, else a file in the data dir).
pub fn control_token(dir: &Path) -> String {
    if let Ok(t) = std::env::var("CONTROL_TOKEN") {
        if !t.is_empty() {
            return t;
        }
    }
    let f = dir.join("control-token");
    if let Ok(t) = std::fs::read_to_string(&f) {
        if !t.trim().is_empty() {
            return t.trim().to_string();
        }
    }
    let t = rid(24);
    let _ = write_secret_text(&f, &format!("{t}\n"));
    crate::info!("Generated control token at {}", f.display());
    t
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn norm_url_handles_schemes_and_v1_suffix() {
        assert_eq!(norm_url("10.0.0.10:8080").unwrap(), "http://10.0.0.10:8080");
        assert_eq!(norm_url("http://10.0.0.10:8080/v1/").unwrap(), "http://10.0.0.10:8080");
        assert_eq!(norm_url("https://llm.example.com/api/v1").unwrap(), "https://llm.example.com/api");
        assert!(norm_url("   ").is_err());
    }

    #[test]
    fn default_config_has_no_personal_backends() {
        let cfg = Config::default();
        assert!(cfg.backends.is_empty());
        assert_eq!(cfg.public_model_name, "smaLLMouth");
    }

    #[test]
    fn write_atomic_preserves_existing_file_on_serialize_error() {
        struct Failing;
        impl Serialize for Failing {
            fn serialize<S: serde::Serializer>(&self, _: S) -> Result<S::Ok, S::Error> {
                Err(serde::ser::Error::custom("boom"))
            }
        }
        let dir = std::env::temp_dir().join(format!("smallmouth-cfg-test-{}", rid(4)));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("test.json");
        write_atomic(&p, &json!({"ok": true})).unwrap();
        assert!(write_atomic(&p, &Failing).is_err());
        let after = std::fs::read_to_string(&p).unwrap();
        assert!(after.contains("\"ok\": true"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
