//! Request shaping (model / reasoning / extra body) and response rewriting (model name, usage metrics).
use crate::config::{Backend, Snapshot};
use crate::state::Rt;
use crate::util::now_ms;
use api_types::ReasoningMode;
use bytes::Bytes;
use serde_json::{Map, Value};

#[derive(Default, Clone, Debug)]
pub struct Timings {
    pub predicted_per_second: Option<f64>,
    pub predicted_ms: Option<f64>,
    pub prompt_per_second: Option<f64>,
}

#[derive(Default, Clone, Debug)]
pub struct Metrics {
    pub first_token_at: Option<i64>,
    pub pt: Option<f64>,
    pub ct: Option<f64>,
    pub timings: Option<Timings>,
}

const STRIP_TOP: [&str; 8] = ["reasoning_effort", "reasoning", "thinking", "think", "max_thinking_tokens", "thinking_budget", "thinking_budget_tokens", "enable_thinking"];
const STRIP_KWARGS: [&str; 4] = ["enable_thinking", "thinking", "reasoning_effort", "thinking_budget"];

fn strip_reasoning(o: &mut Map<String, Value>) {
    for k in STRIP_TOP {
        o.remove(k);
    }
    if let Some(Value::Object(kw)) = o.get_mut("chat_template_kwargs") {
        for k in STRIP_KWARGS {
            kw.remove(k);
        }
        if kw.is_empty() {
            o.remove("chat_template_kwargs");
        }
    }
}

/// Build the body sent to backend `b`: model → what the server reports, reasoning policy, usage request, per-server extras.
pub fn shape_body(snap: &Snapshot, b: &Backend, rt: &Rt, parsed: &Value, injected: bool) -> Bytes {
    let mut v = parsed.clone();
    if let Value::Object(o) = &mut v {
        {
            let s = rt.st.lock().unwrap();
            if let Some(served) = &s.served {
                let keep = o.get("model").and_then(|m| m.as_str()).map(|m| s.models.iter().any(|x| x == m)).unwrap_or(false);
                if !keep {
                    o.insert("model".into(), Value::String(served.clone()));
                }
            }
        }
        match snap.cfg.reasoning.mode {
            ReasoningMode::ServerDefault => strip_reasoning(o),
            ReasoningMode::Force if !snap.cfg.reasoning.value.is_empty() => {
                strip_reasoning(o);
                o.insert("reasoning_effort".into(), Value::String(snap.cfg.reasoning.value.clone()));
            }
            _ => {}
        }
        if injected {
            let so = o.entry("stream_options").or_insert_with(|| Value::Object(Default::default()));
            if let Value::Object(so) = so {
                so.insert("include_usage".into(), Value::Bool(true));
            }
        }
        if let Value::Object(extra) = &b.extra_body {
            for (k, val) in extra {
                o.insert(k.clone(), val.clone());
            }
        }
    }
    Bytes::from(serde_json::to_vec(&v).unwrap_or_default())
}

/// Rewrite model fields on a parsed non-streaming JSON response (OpenAI, Anthropic, Responses API).
pub fn rewrite_model_value(v: &mut Value, name: &str) -> bool {
    let mut changed = false;
    if let Value::Object(o) = v {
        if matches!(o.get("model"), Some(Value::String(_))) {
            o.insert("model".into(), Value::String(name.to_string()));
            changed = true;
        }
        for nested in ["message", "response"] {
            if let Some(Value::Object(inner)) = o.get_mut(nested) {
                if matches!(inner.get("model"), Some(Value::String(_))) {
                    inner.insert("model".into(), Value::String(name.to_string()));
                    changed = true;
                }
            }
        }
    }
    changed
}

/* ───────────── scanning helpers (no regex dependency) ───────────── */

fn skip_ws(b: &[u8], mut i: usize) -> usize {
    while i < b.len() && (b[i] == b' ' || b[i] == b'\t' || b[i] == b'\n' || b[i] == b'\r') {
        i += 1;
    }
    i
}

fn find(h: &[u8], n: &[u8], from: usize) -> Option<usize> {
    if n.is_empty() || h.len() < n.len() || from > h.len() - n.len() {
        return None;
    }
    h[from..].windows(n.len()).position(|w| w == n).map(|p| p + from)
}

/// Replace the value of the first `"model": "<…>"` key with `name`.
pub fn rewrite_model(s: &str, name: &str) -> String {
    let b = s.as_bytes();
    let key = b"\"model\"";
    let mut from = 0;
    while let Some(pos) = find(b, key, from) {
        let after = pos + key.len();
        let j = skip_ws(b, after);
        if b.get(j) == Some(&b':') {
            let j = skip_ws(b, j + 1);
            if b.get(j) == Some(&b'"') {
                let mut k = j + 1;
                while k < b.len() {
                    match b[k] {
                        b'\\' => {
                            k += 1;
                            if k < b.len() {
                                k += 1;
                            }
                        }
                        b'"' => break,
                        _ => k += 1,
                    }
                }
                if k < b.len() && b[k] == b'"' && s.is_char_boundary(pos) && s.is_char_boundary(k + 1) {
                    return format!("{}\"model\":{}{}", &s[..pos], serde_json::to_string(name).unwrap_or_default(), &s[k + 1..]);
                }
            }
        }
        from = after;
    }
    s.to_string()
}

/// `"usage": {` present (non-null usage object)?
fn has_usage(s: &str) -> bool {
    let b = s.as_bytes();
    let key = b"\"usage\"";
    let mut from = 0;
    while let Some(pos) = find(b, key, from) {
        let j = skip_ws(b, pos + key.len());
        if b.get(j) == Some(&b':') && b.get(skip_ws(b, j + 1)) == Some(&b'{') {
            return true;
        }
        from = pos + key.len();
    }
    false
}

/// `"choices": []` present (tolerating optional whitespace)?
fn has_empty_choices(s: &str) -> bool {
    let b = s.as_bytes();
    let key = b"\"choices\"";
    let mut from = 0;
    while let Some(pos) = find(b, key, from) {
        let j = skip_ws(b, pos + key.len());
        if b.get(j) == Some(&b':') {
            let j = skip_ws(b, j + 1);
            if b.get(j) == Some(&b'[') && b.get(skip_ws(b, j + 1)) == Some(&b']') {
                return true;
            }
        }
        from = pos + key.len();
    }
    false
}

/// Any generated-text-like key with a non-empty string value?
fn has_content(s: &str) -> bool {
    let b = s.as_bytes();
    for key in ["\"content\"", "\"reasoning_content\"", "\"reasoning\"", "\"arguments\"", "\"text\"", "\"partial_json\"", "\"thinking\"", "\"delta\""] {
        let k = key.as_bytes();
        let mut from = 0;
        while let Some(pos) = find(b, k, from) {
            let j = skip_ws(b, pos + k.len());
            if b.get(j) == Some(&b':') {
                let j = skip_ws(b, j + 1);
                if b.get(j) == Some(&b'"') && b.get(j + 1).map(|c| *c != b'"').unwrap_or(false) {
                    return true;
                }
            }
            from = pos + k.len();
        }
    }
    false
}

fn n(v: &Value) -> Option<f64> {
    v.as_f64().filter(|x| x.is_finite())
}

pub fn grab_usage(j: &Value, m: &mut Metrics) {
    let u = j.get("usage").filter(|u| u.is_object()).or_else(|| j.pointer("/response/usage")).or_else(|| j.pointer("/message/usage"));
    if let Some(u) = u {
        let p = u.get("prompt_tokens").and_then(n).or_else(|| u.get("input_tokens").and_then(n));
        let c = u.get("completion_tokens").and_then(n).or_else(|| u.get("output_tokens").and_then(n));
        if let Some(p) = p {
            if p > 0.0 {
                m.pt = Some(p);
            }
        }
        if let Some(c) = c {
            if c > 0.0 || m.ct.is_none() {
                m.ct = Some(c);
            }
        }
    }
    if let Some(t) = j.get("timings").filter(|t| t.is_object()) {
        m.timings = Some(Timings {
            predicted_per_second: t.get("predicted_per_second").and_then(n),
            predicted_ms: t.get("predicted_ms").and_then(n),
            prompt_per_second: t.get("prompt_per_second").and_then(n),
        });
    }
}

/// Line-buffered SSE rewriter: swaps the model name, gathers metrics, hides a usage chunk the client didn't ask for.
pub struct SseProc {
    buf: Vec<u8>,
    injected: bool,
    model: String,
}
impl SseProc {
    pub fn new(injected: bool, model: &str) -> Self {
        SseProc { buf: Vec::new(), injected, model: model.to_string() }
    }

    fn line(&self, l: &str, m: &mut Metrics) -> Option<String> {
        let Some(rest) = l.strip_prefix("data:") else { return Some(l.to_string()) };
        let payload = rest.trim();
        if payload.is_empty() || payload == "[DONE]" {
            return Some(l.to_string());
        }
        let usage = has_usage(payload) || payload.contains("\"timings\"");
        if usage {
            if let Ok(j) = serde_json::from_str::<Value>(payload) {
                grab_usage(&j, m);
            }
        }
        if m.first_token_at.is_none() && has_content(payload) {
            m.first_token_at = Some(now_ms());
        }
        if self.injected && usage && has_empty_choices(payload) {
            return None;
        }
        Some(format!("data: {}", rewrite_model(payload, &self.model)))
    }

    pub fn push(&mut self, chunk: &[u8], m: &mut Metrics) -> Vec<u8> {
        self.buf.extend_from_slice(chunk);
        let Some(i) = self.buf.iter().rposition(|&c| c == b'\n') else { return Vec::new() };
        let part: Vec<u8> = self.buf.drain(..=i).collect();
        let text = String::from_utf8_lossy(&part[..part.len() - 1]).into_owned();
        let mut out = String::with_capacity(text.len() + 16);
        for l in text.split('\n') {
            let l = l.strip_suffix('\r').unwrap_or(l);
            if let Some(r) = self.line(l, m) {
                out.push_str(&r);
                out.push('\n');
            }
        }
        out.into_bytes()
    }

    pub fn flush(&mut self, m: &mut Metrics) -> Vec<u8> {
        if self.buf.is_empty() {
            return Vec::new();
        }
        let rest = String::from_utf8_lossy(&std::mem::take(&mut self.buf)).into_owned();
        self.line(&rest, m).map(|s| s.into_bytes()).unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{mk_backend, Config, Snapshot};
    use crate::state::App;
    use serde_json::json;

    #[test]
    fn shape_body_strips_chat_template_kwargs_in_force_and_server_default() {
        let mut cfg = Config::default();
        cfg.reasoning.mode = ReasoningMode::Force;
        cfg.reasoning.value = "high".into();
        let b = mk_backend("A", "http://127.0.0.1:1");
        cfg.backends.push(b.clone());
        let dir = std::env::temp_dir().join(format!("smallmouth-xf-test-{}", crate::util::rid(4)));
        let app = App::new(dir.clone(), cfg.clone(), "0.1.0".into());
        let rt = app.rt(&b.id);
        rt.st.lock().unwrap().served = Some("backend-model".into());

        let snap = Snapshot::new(cfg);
        let input = json!({
            "model": "smaLLMouth",
            "reasoning_effort": "low",
            "chat_template_kwargs": { "enable_thinking": false, "keep_me": 42 },
            "messages": []
        });
        let out: Value = serde_json::from_slice(&shape_body(&snap, &b, &rt, &input, true)).unwrap();
        assert_eq!(out["model"], "backend-model");
        assert_eq!(out["reasoning_effort"], "high");
        assert!(out["chat_template_kwargs"].get("enable_thinking").is_none());
        assert_eq!(out["chat_template_kwargs"]["keep_me"], 42);
        assert_eq!(out["stream_options"]["include_usage"], true);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sse_proc_hides_spaced_empty_choices_usage_and_tracks_first_token() {
        let mut proc = SseProc::new(true, "smaLLMouth");
        let mut m = Metrics::default();

        // Chunk with BOTH content and timings still sets first_token_at
        let c1 = b"data: {\"model\":\"real-m\",\"choices\":[{\"delta\":{\"content\":\"hi\"}}],\"timings\":{\"predicted_per_second\":80.0}}\n\n";
        let out1 = String::from_utf8(proc.push(c1, &mut m)).unwrap();
        assert!(out1.contains("\"model\":\"smaLLMouth\""));
        assert!(m.first_token_at.is_some());
        assert_eq!(m.timings.as_ref().unwrap().predicted_per_second, Some(80.0));

        // Spaced `"choices": []` usage chunk must be hidden when injected
        let c2 = b"data: {\"model\": \"real-m\", \"choices\": [], \"usage\": {\"prompt_tokens\": 10, \"completion_tokens\": 4}}\n\n";
        let out2 = String::from_utf8(proc.push(c2, &mut m)).unwrap();
        assert!(!out2.contains("prompt_tokens"), "injected usage chunk leaked: {out2}");
        assert_eq!(m.pt, Some(10.0));
        assert_eq!(m.ct, Some(4.0));
    }

    #[test]
    fn rewrite_model_value_updates_top_level_and_nested() {
        let mut v = json!({"type": "message_start", "message": {"model": "raw-m", "id": "m1"}});
        assert!(rewrite_model_value(&mut v, "smaLLMouth"));
        assert_eq!(v["message"]["model"], "smaLLMouth");

        let mut v2 = json!({"model": "raw-m", "choices": []});
        assert!(rewrite_model_value(&mut v2, "smaLLMouth"));
        assert_eq!(v2["model"], "smaLLMouth");
    }
}
