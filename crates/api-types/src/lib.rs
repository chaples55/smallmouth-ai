//! Control-API contract between the router service and the dashboard service.
//! Types only — the two services share no logic. `cargo test -p api-types` regenerates the
//! TypeScript definitions in `web/src/generated/` so the UI is checked against this file.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use ts_rs::TS;

/// JSON numbers (timestamps in ms, counters). Plain `number` on the TypeScript side.
pub type Num = f64;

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
    pub ts: Num,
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
    pub status: Num,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub ttfb_ms: Option<Num>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub total_ms: Option<Num>,
    #[serde(default)]
    pub pt: Option<Num>,
    #[serde(default)]
    pub ct: Option<Num>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub tps: Option<Num>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub ptps: Option<Num>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub gen_ms: Option<Num>,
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
    pub req: Num,
    pub err: Num,
    pub fake: Num,
    pub pt: Num,
    pub ct: Num,
    pub gen_tok: Num,
    pub gen_ms: Num,
    pub ttfb_ms: Num,
    pub ttfb_n: Num,
}

/// Counters plus derived averages.
#[derive(Serialize, Deserialize, Clone, Debug, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct UsageRow {
    #[serde(flatten)]
    pub stat: UsageStat,
    pub tps: Option<Num>,
    pub ttfb: Option<Num>,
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
    pub inflight: Num,
    pub last_probe_at: Num,
    pub last_change: Num,
    pub probe_ms: Option<Num>,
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
    pub created_at: Num,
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
    pub ts: Num,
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
    pub started_at: Num,
    pub pid: Num,
    pub draining: bool,
    /// Requests currently being handled (health checks excluded).
    pub inflight: Num,
    /// Open client connections on the API port.
    pub connections: Num,
    pub last_activity_at: Num,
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
    pub last_sync_at: Num,
}

#[derive(Serialize, Deserialize, Clone, Debug, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct StateView {
    pub now: Num,
    pub primary: Option<String>,
    pub public_model_name: String,
    pub ha: HaBrief,
    pub node: NodeInfo,
    pub online: Num,
    pub total: Num,
    pub inflight: Num,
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
    pub req: Num,
    pub pt: Num,
    pub ct: Num,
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
    pub interval_ms: Num,
    pub timeout_ms: Num,
    pub fail_threshold: Num,
    pub busy_grace_ms: Num,
    pub deep_interval_ms: Num,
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
    pub context_window: Num,
    pub no_server_message: String,
    pub reasoning: ReasoningSettings,
    pub inject_stream_usage: bool,
    #[serde(rename = "maxBodyMB")]
    #[ts(rename = "maxBodyMB")]
    pub max_body_mb: Num,
    pub busy_wait_ms: Num,
    pub probe: ProbeSettings,
    pub admin_password_from_env: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ProbeUpdate {
    pub interval_ms: Option<Num>,
    pub timeout_ms: Option<Num>,
    pub fail_threshold: Option<Num>,
    pub busy_grace_ms: Option<Num>,
    pub deep_interval_ms: Option<Num>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ReasoningUpdate {
    pub mode: Option<ReasoningMode>,
    pub value: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ConfigUpdate {
    pub public_model_name: Option<String>,
    pub context_window: Option<Num>,
    pub no_server_message: Option<String>,
    pub reasoning: Option<ReasoningUpdate>,
    pub inject_stream_usage: Option<bool>,
    #[serde(rename = "maxBodyMB")]
    #[ts(rename = "maxBodyMB")]
    pub max_body_mb: Option<Num>,
    pub busy_wait_ms: Option<Num>,
    pub probe: Option<ProbeUpdate>,
    pub new_admin_password: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct BackendInput {
    pub name: Option<String>,
    pub url: Option<String>,
    pub api_key: Option<String>,
    pub enabled: Option<bool>,
    pub deep_probe: Option<bool>,
    pub health_path: Option<String>,
    /// Either a JSON object or a JSON string to parse.
    #[ts(type = "Record<string, unknown> | string")]
    pub extra_body: Option<Value>,
}

#[derive(Serialize, Deserialize, Clone, Debug, TS)]
#[ts(export)]
pub struct OrderInput {
    pub ids: Vec<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, TS)]
#[ts(export)]
pub struct UserCreate {
    pub name: String,
    pub priority: Option<Vec<String>>,
}

/// `priority` distinguishes "absent" (leave alone) from `null` (use the global order).
#[derive(Serialize, Deserialize, Clone, Debug, Default, TS)]
#[ts(export)]
pub struct UserUpdate {
    pub name: Option<String>,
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
    pub rev: Num,
    pub last_sync_at: Num,
    pub sync_ok: Option<bool>,
    pub sync_error: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct HaUpdate {
    pub role: Option<HaRole>,
    pub peer_url: Option<String>,
    pub sync_token: Option<String>,
    pub node_name: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug, TS)]
#[ts(export)]
pub struct DrainInput {
    pub on: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug, TS)]
#[ts(export)]
pub struct LoginInput {
    pub password: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, TS)]
#[ts(export)]
pub struct ApiError {
    pub error: String,
}
