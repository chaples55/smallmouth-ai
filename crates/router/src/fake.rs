//! In-chat "no server is up" replies for each supported generation API (streamed or not).
use crate::config::Snapshot;
use crate::util::{now_ms, rid};
use axum::body::Body;
use axum::http::{header, Method, StatusCode};
use axum::response::Response;
use serde_json::{json, Value};

fn words(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_space = false;
    for ch in s.chars() {
        if ch.is_whitespace() {
            in_space = true;
            cur.push(ch);
        } else {
            if in_space {
                out.push(std::mem::take(&mut cur));
                in_space = false;
            }
            cur.push(ch);
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn json_resp(v: Value) -> Response {
    Response::builder().status(StatusCode::OK).header(header::CONTENT_TYPE, "application/json").body(Body::from(v.to_string())).unwrap()
}
fn sse_resp(body: String) -> Response {
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "text/event-stream")
        .header(header::CACHE_CONTROL, "no-cache")
        .header("x-accel-buffering", "no")
        .body(Body::from(body))
        .unwrap()
}
fn ev(out: &mut String, name: Option<&str>, data: Value) {
    if let Some(n) = name {
        out.push_str(&format!("event: {n}\n"));
    }
    out.push_str(&format!("data: {data}\n\n"));
}

/// Returns (response, status). Non-generation or non-POST paths get a plain 503 error.
pub fn fake_response(snap: &Snapshot, method: &Method, path: &str, parsed: Option<&Value>) -> (Response, u16) {
    let msg = snap.cfg.no_server_message.clone();
    let model = snap.cfg.public_model_name.clone();
    if *method != Method::POST {
        let r = Response::builder()
            .status(StatusCode::SERVICE_UNAVAILABLE)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(json!({"error": {"message": msg, "type": "server_unavailable", "code": "503"}}).to_string()))
            .unwrap();
        return (r, 503);
    }
    let stream = parsed.and_then(|p| p.get("stream")).and_then(|s| s.as_bool()).unwrap_or(false);
    let want_usage = parsed.and_then(|p| p.pointer("/stream_options/include_usage")).and_then(|s| s.as_bool()).unwrap_or(false);
    let created = now_ms() / 1000;
    let id = rid(12);
    let toks = std::cmp::max(1, (msg.chars().count() as f64 / 4.0).round() as i64);
    let p = path.split('?').next().unwrap_or(path);

    if p.ends_with("/chat/completions") {
        if !stream {
            return (json_resp(json!({"id": format!("chatcmpl-{id}"), "object": "chat.completion", "created": created, "model": model,
                "choices": [{"index": 0, "message": {"role": "assistant", "content": msg}, "finish_reason": "stop"}],
                "usage": {"prompt_tokens": 0, "completion_tokens": toks, "total_tokens": toks}})), 200);
        }
        let mut o = String::new();
        let base = |extra: Value| {
            let mut b = json!({"id": format!("chatcmpl-{id}"), "object": "chat.completion.chunk", "created": created, "model": model});
            b.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            b
        };
        ev(&mut o, None, base(json!({"choices": [{"index": 0, "delta": {"role": "assistant", "content": ""}, "finish_reason": null}]})));
        for w in words(&msg) {
            ev(&mut o, None, base(json!({"choices": [{"index": 0, "delta": {"content": w}, "finish_reason": null}]})));
        }
        ev(&mut o, None, base(json!({"choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}]})));
        if want_usage {
            ev(&mut o, None, base(json!({"choices": [], "usage": {"prompt_tokens": 0, "completion_tokens": toks, "total_tokens": toks}})));
        }
        o.push_str("data: [DONE]\n\n");
        return (sse_resp(o), 200);
    }
    if p.ends_with("/completions") {
        if !stream {
            return (json_resp(json!({"id": format!("cmpl-{id}"), "object": "text_completion", "created": created, "model": model,
                "choices": [{"index": 0, "text": msg, "finish_reason": "stop"}], "usage": {"prompt_tokens": 0, "completion_tokens": toks, "total_tokens": toks}})), 200);
        }
        let mut o = String::new();
        for w in words(&msg) {
            ev(&mut o, None, json!({"id": format!("cmpl-{id}"), "object": "text_completion", "created": created, "model": model, "choices": [{"index": 0, "text": w, "finish_reason": null}]}));
        }
        ev(&mut o, None, json!({"id": format!("cmpl-{id}"), "object": "text_completion", "created": created, "model": model, "choices": [{"index": 0, "text": "", "finish_reason": "stop"}]}));
        o.push_str("data: [DONE]\n\n");
        return (sse_resp(o), 200);
    }
    if p.ends_with("/messages") && !p.contains("/batches") {
        let mid = format!("msg_{id}");
        if !stream {
            return (json_resp(json!({"id": mid, "type": "message", "role": "assistant", "model": model, "content": [{"type": "text", "text": msg}],
                "stop_reason": "end_turn", "stop_sequence": null, "usage": {"input_tokens": 0, "output_tokens": toks}})), 200);
        }
        let mut o = String::new();
        ev(&mut o, Some("message_start"), json!({"type": "message_start", "message": {"id": mid, "type": "message", "role": "assistant", "model": model, "content": [], "stop_reason": null, "stop_sequence": null, "usage": {"input_tokens": 0, "output_tokens": 1}}}));
        ev(&mut o, Some("content_block_start"), json!({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}}));
        for w in words(&msg) {
            ev(&mut o, Some("content_block_delta"), json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": w}}));
        }
        ev(&mut o, Some("content_block_stop"), json!({"type": "content_block_stop", "index": 0}));
        ev(&mut o, Some("message_delta"), json!({"type": "message_delta", "delta": {"stop_reason": "end_turn", "stop_sequence": null}, "usage": {"output_tokens": toks}}));
        ev(&mut o, Some("message_stop"), json!({"type": "message_stop"}));
        return (sse_resp(o), 200);
    }
    if p.ends_with("/responses") {
        let rid_ = format!("resp_{id}");
        let mid = format!("msg_{id}");
        let item = json!({"id": mid, "type": "message", "status": "completed", "role": "assistant", "content": [{"type": "output_text", "text": msg, "annotations": []}]});
        let full = json!({"id": rid_, "object": "response", "created_at": created, "status": "completed", "model": model, "output": [item],
            "usage": {"input_tokens": 0, "output_tokens": toks, "total_tokens": toks}});
        if !stream {
            return (json_resp(full), 200);
        }
        let mut o = String::new();
        let mut inprog = full.clone();
        inprog["status"] = json!("in_progress");
        inprog["output"] = json!([]);
        ev(&mut o, Some("response.created"), json!({"type": "response.created", "response": inprog}));
        let mut item_open = item.clone();
        item_open["status"] = json!("in_progress");
        item_open["content"] = json!([]);
        ev(&mut o, Some("response.output_item.added"), json!({"type": "response.output_item.added", "output_index": 0, "item": item_open}));
        ev(&mut o, Some("response.content_part.added"), json!({"type": "response.content_part.added", "item_id": mid, "output_index": 0, "content_index": 0, "part": {"type": "output_text", "text": "", "annotations": []}}));
        for w in words(&msg) {
            ev(&mut o, Some("response.output_text.delta"), json!({"type": "response.output_text.delta", "item_id": mid, "output_index": 0, "content_index": 0, "delta": w}));
        }
        ev(&mut o, Some("response.output_text.done"), json!({"type": "response.output_text.done", "item_id": mid, "output_index": 0, "content_index": 0, "text": msg}));
        ev(&mut o, Some("response.content_part.done"), json!({"type": "response.content_part.done", "item_id": mid, "output_index": 0, "content_index": 0, "part": item["content"][0]}));
        ev(&mut o, Some("response.output_item.done"), json!({"type": "response.output_item.done", "output_index": 0, "item": item}));
        ev(&mut o, Some("response.completed"), json!({"type": "response.completed", "response": full}));
        return (sse_resp(o), 200);
    }
    let r = Response::builder()
        .status(StatusCode::SERVICE_UNAVAILABLE)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(json!({"error": {"message": msg, "type": "server_unavailable", "code": "503"}}).to_string()))
        .unwrap();
    (r, 503)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Config, Snapshot};

    #[test]
    fn fake_response_only_answers_post_on_generation_paths() {
        let snap = Snapshot::new(Config::default());
        let (_, st_get) = fake_response(&snap, &Method::GET, "/v1/chat/completions", None);
        assert_eq!(st_get, 503);
        let (_, st_post) = fake_response(&snap, &Method::POST, "/v1/chat/completions", None);
        assert_eq!(st_post, 200);
        let (_, st_emb) = fake_response(&snap, &Method::POST, "/v1/embeddings", None);
        assert_eq!(st_emb, 503);
    }
}
