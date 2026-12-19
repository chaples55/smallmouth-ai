//! Control-API contract between the router service and the dashboard service.
//! Types only — the two services share no logic. `cargo test -p api-types` regenerates the
//! TypeScript definitions in `web/src/generated/` so the UI is checked against this file.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use ts_rs::TS;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export)]
pub enum BackendStatus {
    Ready,
    Loading,
    Down,
    Unknown,
    Disabled,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, TS)]
#[serde(rename_all = "kebab-case")]
#[ts(export)]
pub enum ReasoningMode {
    ServerDefault,
    Passthrough,
    Force,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export)]
pub enum HaRole {
    Primary,
    Replica,
}

/// One finished (or fake-answered) request as shown in the Requests tab.
#[derive(Serialize, Deserialize, Clone, Debug, Default, TS)]
#[serde(rename_all = "camelCase", default)]
#[ts(export)]
pub struct RequestRec {
    pub id: String,
    #[ts(type = "number")]
    pub ts: i64,
    pub user_id: String,
    pub user_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub backend_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub backend_name: Option<String>,
    pub path: String,
    pub stream: bool,
    pub status: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub ttfb_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub total_ms: Option<i64>,
    #[serde(default)]
    #[ts(type = "number | null")]
    pub pt: Option<u64>,
    #[serde(default)]
    #[ts(type = "number | null")]
    pub ct: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub tps: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub ptps: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub gen_ms: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub fake: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub error: Option<String>,
}

/// Raw counters summed over a range.
#[derive(Serialize, Deserialize, Clone, Debug, Default, TS)]
#[serde(rename_all = "camelCase", default)]
#[ts(export)]
pub struct UsageStat {
    #[ts(type = "number")]
    pub req: u64,
    #[ts(type = "number")]
    pub err: u64,
    #[ts(type = "number")]
    pub fake: u64,
    #[ts(type = "number")]
    pub pt: u64,
    #[ts(type = "number")]
    pub ct: u64,
    pub gen_tok: f64,
    pub gen_ms: f64,
    #[ts(type = "number")]
    pub ttfb_ms: u64,
    #[ts(type = "number")]
    pub ttfb_n: u64,
}

/// Counters plus derived averages.
#[derive(Serialize, Deserialize, Clone, Debug, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct UsageRow {
    #[serde(flatten)]
    pub stat: UsageStat,
    pub tps: Option<f64>,
    #[ts(type = "number | null")]
    pub ttfb: Option<u64>,
}

#[derive(Serialize, Deserialize, Clone, Debug, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct BackendView {
    pub id: String,
    pub name: String,
    pub url: String,
    pub enabled: bool,
    pub has_key: bool,
    #[ts(type = "Record<string, unknown>")]
    pub extra_body: Value,
    pub deep_probe: bool,
    pub health_path: String,
    pub ready: bool,
    pub status: BackendStatus,
    pub reason: String,
    pub models: Vec<String>,
    pub served: Option<String>,
    #[ts(type = "number")]
    pub inflight: i64,
    #[ts(type = "number")]
    pub last_probe_at: i64,
    #[ts(type = "number")]
    pub last_change: i64,
    #[ts(type = "number | null")]
    pub probe_ms: Option<i64>,
}

#[derive(Serialize, Deserialize, Clone, Debug, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct BackendStateView {
    #[serde(flatten)]
    pub backend: BackendView,
    pub today: UsageRow,
}

#[derive(Serialize, Deserialize, Clone, Debug, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct UserView {
    pub id: String,
    pub name: String,
    pub key_hint: String,
    pub enabled: bool,
    pub priority: Option<Vec<String>>,
    #[ts(type = "number")]
    pub created_at: i64,
}

#[derive(Serialize, Deserialize, Clone, Debug, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct UserStateView {
    #[serde(flatten)]
    pub user: UserView,
    pub primary: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug, TS)]
#[ts(export)]
pub struct EventRec {
    #[ts(type = "number")]
    pub ts: i64,
    #[serde(rename = "type")]
    #[ts(rename = "type")]
    pub kind: String,
    pub msg: String,
}

/// Runtime facts about the router process (dashboard header, rollout tool).
#[derive(Serialize, Deserialize, Clone, Debug, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct NodeInfo {
    pub name: String,
    pub role: HaRole,
    pub version: String,
    #[ts(type = "number")]
    pub started_at: i64,
    pub pid: u32,
    pub draining: bool,
    /// Requests currently being handled (health checks excluded).
    #[ts(type = "number")]
    pub inflight: i64,
    #[ts(type = "number")]
    pub last_activity_at: i64,
    /// True when this process owns the control port (i.e. is the live instance, not a draining one).
    pub owner: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct HaBrief {
    pub role: HaRole,
    pub node_name: String,
    pub peer_url: String,
    pub sync_ok: Option<bool>,
    #[ts(type = "number")]
    pub last_sync_at: i64,
}

#[derive(Serialize, Deserialize, Clone, Debug, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct StateView {
    #[ts(type = "number")]
    pub now: i64,
    pub primary: Option<String>,
    pub public_model_name: String,
    pub ha: HaBrief,
    pub node: NodeInfo,
    pub online: u32,
    pub total: u32,
    #[ts(type = "number")]
    pub inflight: i64,
    /// Total requests handled today (including fallback replies and removed backends).
    #[ts(type = "number")]
    pub today_requests: u64,
    pub backends: Vec<BackendStateView>,
    pub events: Vec<EventRec>,
    pub users: Vec<UserStateView>,
}

#[derive(Serialize, Deserialize, Clone, Debug, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct NamedUsage {
    pub id: String,
    pub name: String,
    #[serde(flatten)]
    pub row: UsageRow,
}

#[derive(Serialize, Deserialize, Clone, Debug, TS)]
#[ts(export)]
pub struct DailyTotal {
    pub day: String,
    #[ts(type = "number")]
    pub req: u64,
    #[ts(type = "number")]
    pub pt: u64,
    #[ts(type = "number")]
    pub ct: u64,
}

#[derive(Serialize, Deserialize, Clone, Debug, TS)]
#[ts(export)]
pub struct UsageView {
    pub backends: Vec<NamedUsage>,
    pub users: Vec<NamedUsage>,
    pub daily: Vec<DailyTotal>,
}

#[derive(Serialize, Deserialize, Clone, Debug, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ProbeSettings {
    #[ts(type = "number")]
    pub interval_ms: u64,
    #[ts(type = "number")]
    pub timeout_ms: u64,
    pub fail_threshold: u32,
    #[ts(type = "number")]
    pub busy_grace_ms: u64,
    #[ts(type = "number")]
    pub deep_interval_ms: u64,
}

#[derive(Serialize, Deserialize, Clone, Debug, TS)]
#[ts(export)]
pub struct ReasoningSettings {
    pub mode: ReasoningMode,
    pub value: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ConfigView {
    pub public_model_name: String,
    #[ts(type = "number")]
    pub context_window: u64,
    pub no_server_message: String,
    pub reasoning: ReasoningSettings,
    pub inject_stream_usage: bool,
    #[serde(rename = "maxBodyMB")]
    #[ts(rename = "maxBodyMB", type = "number")]
    pub max_body_mb: u64,
    #[ts(type = "number")]
    pub busy_wait_ms: u64,
    pub probe: ProbeSettings,
    pub admin_password_from_env: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, TS)]
#[serde(rename_all = "camelCase", default)]
#[ts(export)]
pub struct ProbeUpdate {
    #[ts(optional, type = "number")]
    pub interval_ms: Option<u64>,
    #[ts(optional, type = "number")]
    pub timeout_ms: Option<u64>,
    #[ts(optional)]
    pub fail_threshold: Option<u32>,
    #[ts(optional, type = "number")]
    pub busy_grace_ms: Option<u64>,
    #[ts(optional, type = "number")]
    pub deep_interval_ms: Option<u64>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, TS)]
#[serde(rename_all = "camelCase", default)]
#[ts(export)]
pub struct ReasoningUpdate {
    #[ts(optional)]
    pub mode: Option<ReasoningMode>,
    #[ts(optional)]
    pub value: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, TS)]
#[serde(rename_all = "camelCase", default)]
#[ts(export)]
pub struct ConfigUpdate {
    #[ts(optional)]
    pub public_model_name: Option<String>,
    #[ts(optional, type = "number")]
    pub context_window: Option<u64>,
    #[ts(optional)]
    pub no_server_message: Option<String>,
    #[ts(optional)]
    pub reasoning: Option<ReasoningUpdate>,
    #[ts(optional)]
    pub inject_stream_usage: Option<bool>,
    #[serde(rename = "maxBodyMB")]
    #[ts(rename = "maxBodyMB", optional, type = "number")]
    pub max_body_mb: Option<u64>,
    #[ts(optional, type = "number")]
    pub busy_wait_ms: Option<u64>,
    #[ts(optional)]
    pub probe: Option<ProbeUpdate>,
    #[ts(optional)]
    pub new_admin_password: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, TS)]
#[serde(rename_all = "camelCase", default)]
#[ts(export)]
pub struct BackendInput {
    #[ts(optional)]
    pub name: Option<String>,
    #[ts(optional)]
    pub url: Option<String>,
    #[ts(optional)]
    pub api_key: Option<String>,
    #[ts(optional)]
    pub enabled: Option<bool>,
    #[ts(optional)]
    pub deep_probe: Option<bool>,
    #[ts(optional)]
    pub health_path: Option<String>,
    /// Either a JSON object or a JSON string to parse.
    #[ts(optional, type = "Record<string, unknown> | string")]
    pub extra_body: Option<Value>,
}

#[derive(Serialize, Deserialize, Clone, Debug, TS)]
#[ts(export)]
pub struct OrderInput {
    pub ids: Vec<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, TS)]
#[serde(default)]
#[ts(export)]
pub struct UserCreate {
    pub name: String,
    #[ts(optional)]
    pub priority: Option<Vec<String>>,
}

/// `priority` distinguishes "absent" (leave alone) from `null` (use the global order).
#[derive(Serialize, Deserialize, Clone, Debug, Default, TS)]
#[serde(default)]
#[ts(export)]
pub struct UserUpdate {
    #[ts(optional)]
    pub name: Option<String>,
    #[ts(optional)]
    pub enabled: Option<bool>,
    #[serde(default, deserialize_with = "double_option")]
    #[ts(type = "string[] | null", optional)]
    pub priority: Option<Option<Vec<String>>>,
}

fn double_option<'de, T, D>(d: D) -> Result<Option<Option<T>>, D::Error>
where
    T: Deserialize<'de>,
    D: serde::Deserializer<'de>,
{
    Ok(Some(Option::deserialize(d)?))
}

#[derive(Serialize, Deserialize, Clone, Debug, TS)]
#[ts(export)]
pub struct UserCreated {
    pub user: UserView,
    pub key: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct HaView {
    pub role: HaRole,
    pub peer_url: String,
    pub node_name: String,
    pub sync_token: String,
    #[ts(type = "number")]
    pub rev: i64,
    #[ts(type = "number")]
    pub last_sync_at: i64,
    pub sync_ok: Option<bool>,
    pub sync_error: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, TS)]
#[serde(rename_all = "camelCase", default)]
#[ts(export)]
pub struct HaUpdate {
    #[ts(optional)]
    pub role: Option<HaRole>,
    #[ts(optional)]
    pub peer_url: Option<String>,
    #[ts(optional)]
    pub sync_token: Option<String>,
    #[ts(optional)]
    pub node_name: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug, TS)]
#[ts(export)]
pub struct LoginInput {
    pub password: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, TS)]
#[ts(export)]
pub struct OkResp {
    pub ok: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug, TS)]
#[ts(export)]
pub struct ApiError {
    pub error: String,
}
