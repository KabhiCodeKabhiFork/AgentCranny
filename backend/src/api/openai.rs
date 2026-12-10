//! OpenAI-compatible surface: `POST /v1/chat/completions` (incl. `stream: true`) and
//! `GET /v1/models`, so existing SDKs and tools can use agentCranny by changing the base URL
//! to `http://127.0.0.1:8787/v1` and the API key to the gateway token.
//!
//! Requests go through the normal pipeline (guardrails, dashboard, metrics). Defaults to the
//! `text` profile. Supported: text messages, system/developer prompts, `response_format`
//! (json_schema / json_object), streaming. Not supported: client-side tool calling
//! (`tools`/`functions`), images, `n > 1` — those return a 400 instead of being ignored.
//!
//! agentCranny-specific options can be passed in an `agentcranny` object (SDK `extra_body`):
//! `{ "profile", "workspace", "cache", "continue_from", "max_tokens", "timeout_seconds" }`.

use super::{ApiError, AppState};
use crate::auth::Principal;
use crate::hub::HubMessage;
use crate::model::{AgentEvent, EventKind, RequestRecord};
use crate::worker::Worker;
use axum::extract::{Extension, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::{json, Map, Value};
use std::convert::Infallible;
use std::sync::Arc;
use tokio::sync::{broadcast, mpsc};
use tokio_stream::wrappers::ReceiverStream;

/// The model catalog, limited to providers that are installed and models the caller's
/// policy allows. Extra fields (`provider`, `cli_model`) are agentCranny-specific.
pub async fn list_models(State(s): State<AppState>, Extension(who): Extension<Principal>) -> Json<Value> {
    let available: Vec<String> = s.registry.all(false).await.into_iter().filter(|a| a.available).map(|a| a.id).collect();
    let data: Vec<Value> = s
        .catalog
        .entries()
        .iter()
        .filter(|e| available.contains(&e.provider))
        .filter(|e| {
            let r = crate::catalog::Resolved { id: e.id.clone(), provider: e.provider.clone(), cli_model: e.cli_model.clone() };
            r.allowed_by(&who.policy.models)
        })
        .map(|e| {
            json!({
                "id": e.id, "object": "model", "created": 0, "owned_by": "agentcranny",
                "provider": e.provider, "cli_model": e.cli_model, "aliases": e.aliases,
                "description": e.description,
            })
        })
        .collect();
    Json(json!({ "object": "list", "data": data }))
}

fn content_text(c: &Value) -> Result<String, ApiError> {
    match c {
        Value::String(s) => Ok(s.clone()),
        Value::Null => Ok(String::new()),
        Value::Array(parts) => {
            let mut out = vec![];
            for p in parts {
                match p.get("type").and_then(Value::as_str) {
                    Some("text") => out.push(p.get("text").and_then(Value::as_str).unwrap_or_default().to_string()),
                    Some(other) => {
                        return Err(ApiError::bad_request("unsupported_content", format!("content part '{other}' is not supported (text only)")))
                    }
                    None => {}
                }
            }
            Ok(out.join("\n"))
        }
        _ => Err(ApiError::bad_request("invalid_request", "message content must be a string or an array of parts")),
    }
}

/// Translate an OpenAI chat request into an agentCranny request payload.
fn to_payload(body: &Value, header_app: Option<String>) -> Result<(Value, bool, bool), ApiError> {
    let model = body.get("model").and_then(Value::as_str).ok_or_else(|| ApiError::bad_request("invalid_request", "model is required"))?;
    let messages = body
        .get("messages")
        .and_then(Value::as_array)
        .filter(|m| !m.is_empty())
        .ok_or_else(|| ApiError::bad_request("invalid_request", "messages must be a non-empty array"))?;
    for key in ["tools", "functions"] {
        if body.get(key).and_then(Value::as_array).map(|a| !a.is_empty()).unwrap_or(false) {
            return Err(ApiError::bad_request(
                "unsupported_option",
                "client-side tool calling (tools/functions) is not supported; the agent runs its own tools",
            ));
        }
    }
    if body.get("n").and_then(Value::as_u64).map(|n| n > 1).unwrap_or(false) {
        return Err(ApiError::bad_request("unsupported_option", "n > 1 is not supported"));
    }

    let mut system = vec![];
    let mut turns: Vec<(String, String)> = vec![];
    for m in messages {
        let role = m.get("role").and_then(Value::as_str).unwrap_or("user");
        let text = content_text(m.get("content").unwrap_or(&Value::Null))?;
        match role {
            "system" | "developer" => system.push(text),
            "user" | "assistant" => turns.push((role.to_string(), text)),
            "tool" | "function" => return Err(ApiError::bad_request("unsupported_option", "tool messages are not supported")),
            other => return Err(ApiError::bad_request("invalid_request", format!("unknown role '{other}'"))),
        }
    }
    if turns.last().map(|t| t.0.as_str()) != Some("user") {
        return Err(ApiError::bad_request("invalid_request", "the last message must be from the user"));
    }
    // A single user turn is sent verbatim; a multi-turn history is rendered as a transcript.
    let prompt = if turns.len() == 1 {
        turns[0].1.clone()
    } else {
        let mut t = String::from("Conversation so far:\n\n");
        for (role, text) in &turns[..turns.len() - 1] {
            t.push_str(&format!("<{role}>\n{text}\n</{role}>\n\n"));
        }
        t.push_str(&format!("Respond to the latest user message:\n\n{}", turns.last().unwrap().1));
        t
    };

    let output_schema = match body.pointer("/response_format/type").and_then(Value::as_str) {
        Some("json_schema") => Some(
            body.pointer("/response_format/json_schema/schema")
                .cloned()
                .ok_or_else(|| ApiError::bad_request("invalid_request", "response_format.json_schema.schema is required"))?,
        ),
        Some("json_object") => Some(json!({ "type": "object" })),
        _ => None,
    };
    let structured = output_schema.is_some();

    // The model name is resolved by the catalog in `submit` (it decides Claude vs Codex).
    let ext = body.get("agentcranny").and_then(Value::as_object).cloned().unwrap_or_default();
    let mut p = Map::new();
    p.insert("prompt".into(), json!(prompt));
    p.insert("model".into(), json!(model));
    // OpenAI's `reasoning_effort` maps onto the provider's effort setting.
    if let Some(e) = body.get("reasoning_effort").or_else(|| ext.get("effort")) {
        p.insert("effort".into(), e.clone());
    }
    p.insert("profile".into(), ext.get("profile").cloned().unwrap_or(json!("text")));
    if !system.is_empty() {
        p.insert("system_prompt".into(), json!(system.join("\n\n")));
    }
    if let Some(schema) = output_schema {
        p.insert("output_schema".into(), schema);
    }
    for k in ["workspace", "cache", "continue_from", "max_tokens", "timeout_seconds"] {
        if let Some(v) = ext.get(k) {
            p.insert(k.into(), v.clone());
        }
    }
    let app = ext
        .get("application")
        .and_then(Value::as_str)
        .map(str::to_string)
        .or(header_app)
        .unwrap_or_else(|| "openai-compat".into());
    p.insert("application".into(), json!(app));
    let stream = body.get("stream").and_then(Value::as_bool).unwrap_or(false);
    Ok((Value::Object(p), stream, structured))
}

/// Cancels the underlying request if the HTTP client goes away before it finishes.
struct CancelOnDrop {
    worker: Arc<dyn Worker>,
    id: String,
    armed: bool,
}

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        if self.armed {
            let (w, id) = (self.worker.clone(), self.id.clone());
            tokio::spawn(async move {
                w.cancel(&id).await;
            });
        }
    }
}

pub async fn chat_completions(
    State(s): State<AppState>,
    Extension(who): Extension<Principal>,
    headers: HeaderMap,
    body: Json<Value>,
) -> Response {
    let header_app = headers.get("x-agentcranny-application").and_then(|v| v.to_str().ok()).map(str::to_string);
    let (payload, stream, structured) = match to_payload(&body.0, header_app) {
        Ok(v) => v,
        Err(e) => return e.into_response(),
    };
    let model = body.0.get("model").and_then(Value::as_str).unwrap_or_default().to_string();
    let include_usage = body.0.pointer("/stream_options/include_usage").and_then(Value::as_bool).unwrap_or(false);

    // Subscribe before submitting so no event can be missed.
    let rx = s.hub.subscribe();
    let record = match super::submit::submit(&s, &who, payload, None).await {
        Ok(r) => r,
        Err(e) => return e.into_response(),
    };
    let guard = CancelOnDrop { worker: s.worker.clone(), id: record.id.clone(), armed: !record.status.is_terminal() };

    if stream {
        stream_response(s, rx, record, guard, model, structured, include_usage).into_response()
    } else {
        blocking_response(s, rx, record, guard, model, structured).await
    }
}

async fn wait_terminal(rx: &mut broadcast::Receiver<HubMessage>, s: &AppState, id: &str) {
    loop {
        if matches!(s.store.get_request(id).await, Ok(Some(r)) if r.status.is_terminal()) {
            return;
        }
        // Wait for the row update published *after* the final status is persisted; the
        // terminal event itself is broadcast slightly earlier, before the store write.
        match rx.recv().await {
            Ok(HubMessage::Request(r)) if r.id == id && r.status.is_terminal() => return,
            Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
            Err(broadcast::error::RecvError::Closed) => return,
        }
    }
}

async fn blocking_response(
    s: AppState,
    mut rx: broadcast::Receiver<HubMessage>,
    record: RequestRecord,
    mut guard: CancelOnDrop,
    model: String,
    structured: bool,
) -> Response {
    wait_terminal(&mut rx, &s, &record.id).await;
    guard.armed = false;
    let r = match s.store.get_request(&record.id).await {
        Ok(Some(r)) => r,
        _ => return ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "internal", "request vanished").into_response(),
    };
    if r.status.as_str() != "completed" {
        return agent_error(&r).into_response();
    }
    let content = final_content(&r, structured);
    Json(json!({
        "id": format!("chatcmpl-{}", r.id),
        "object": "chat.completion",
        "created": r.created_at.timestamp(),
        "model": model,
        "choices": [{ "index": 0, "message": { "role": "assistant", "content": content }, "finish_reason": "stop" }],
        "usage": usage_block(&r),
        "agentcranny": extension(&r),
    }))
    .into_response()
}

fn final_content(r: &RequestRecord, structured: bool) -> String {
    match (&r.structured_output, structured) {
        (Some(v), true) => v.to_string(),
        _ => r.result.clone().unwrap_or_default(),
    }
}

fn agent_error(r: &RequestRecord) -> ApiError {
    let code = if r.status.as_str() == "cancelled" { "request_cancelled" } else { "agent_failed" };
    ApiError::new(StatusCode::BAD_GATEWAY, code, r.error.clone().unwrap_or_else(|| format!("request {}", r.status.as_str())))
}

/// OpenAI-style usage from the provider's own counts (prompt = input incl. cache reads/writes).
fn usage_block(r: &RequestRecord) -> Value {
    let u = r.metrics.as_ref().and_then(|m| m.pointer("/usage/usage")).cloned().unwrap_or(Value::Null);
    let g = |k: &str| u.get(k).and_then(Value::as_i64).unwrap_or(0);
    let prompt = g("input_tokens") + g("cache_creation_input_tokens") + g("cache_read_input_tokens");
    let completion = g("output_tokens");
    json!({ "prompt_tokens": prompt, "completion_tokens": completion, "total_tokens": prompt + completion })
}

fn extension(r: &RequestRecord) -> Value {
    json!({ "request_id": r.id, "profile": r.profile, "tokens": r.tokens, "cached_from": r.cached_from, "session_id": r.session_id })
}

fn stream_response(
    s: AppState,
    mut rx: broadcast::Receiver<HubMessage>,
    record: RequestRecord,
    guard: CancelOnDrop,
    model: String,
    structured: bool,
    include_usage: bool,
) -> Sse<axum::response::sse::KeepAliveStream<ReceiverStream<Result<Event, Infallible>>>> {
    let (tx, out) = mpsc::channel::<Result<Event, Infallible>>(64);
    tokio::spawn(async move {
        // Move the whole guard into the task (closures otherwise capture only `guard.armed`,
        // which would drop the guard — and cancel the request — as soon as the handler returns).
        let mut guard = guard;
        let id = format!("chatcmpl-{}", record.id);
        let created = record.created_at.timestamp();
        let chunk = |delta: Value, finish: Value| {
            let c = json!({ "id": id, "object": "chat.completion.chunk", "created": created, "model": model,
                            "choices": [{ "index": 0, "delta": delta, "finish_reason": finish }] });
            Event::default().data(c.to_string())
        };
        if tx.send(Ok(chunk(json!({ "role": "assistant", "content": "" }), Value::Null))).await.is_err() {
            return;
        }
        // Replay anything already stored (e.g. instant cache hits), then follow live events.
        let mut last = 0i64;
        let mut sent_text = false;
        let mut pending: Vec<AgentEvent> = s.store.list_events(&record.id, 0).await.unwrap_or_default();
        let finished = loop {
            for e in pending.drain(..) {
                if e.seq <= last {
                    continue;
                }
                last = e.seq;
                // Stream assistant text live, except for structured output (sent whole at the end).
                if e.kind == EventKind::Output && !structured && e.data.get("stream").and_then(Value::as_str) == Some("assistant") {
                    let text = e.data.get("text").and_then(Value::as_str).unwrap_or_default();
                    let piece = if sent_text { format!("\n\n{text}") } else { text.to_string() };
                    sent_text = true;
                    if tx.send(Ok(chunk(json!({ "content": piece }), Value::Null))).await.is_err() {
                        return;
                    }
                }
                if e.kind.is_terminal() {
                    break;
                }
            }
            if matches!(s.store.get_request(&record.id).await, Ok(Some(r)) if r.status.is_terminal()) && last > 0 {
                let tail = s.store.list_events(&record.id, last).await.unwrap_or_default();
                if tail.is_empty() {
                    break true;
                }
                pending = tail;
                continue;
            }
            tokio::select! {
                _ = tx.closed() => return, // client left: guard cancels the request
                msg = rx.recv() => match msg {
                    Ok(HubMessage::Event(e)) if e.request_id == record.id => pending.push(e),
                    Ok(_) => {}
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        pending = s.store.list_events(&record.id, last).await.unwrap_or_default();
                    }
                    Err(broadcast::error::RecvError::Closed) => break false,
                }
            }
        };
        guard.armed = false;
        if !finished {
            return;
        }
        let Ok(Some(r)) = s.store.get_request(&record.id).await else { return };
        if r.status.as_str() != "completed" {
            let err = json!({ "error": { "message": r.error.clone().unwrap_or_default(), "type": "agent_error",
                                         "code": if r.status.as_str() == "cancelled" { "request_cancelled" } else { "agent_failed" } } });
            let _ = tx.send(Ok(Event::default().data(err.to_string()))).await;
        } else {
            // Structured output, cache hits, or runs whose text arrived only in the final result.
            if structured || !sent_text {
                let content = final_content(&r, structured);
                let _ = tx.send(Ok(chunk(json!({ "content": content }), Value::Null))).await;
            }
            let _ = tx.send(Ok(chunk(json!({}), json!("stop")))).await;
            if include_usage {
                let u = json!({ "id": id, "object": "chat.completion.chunk", "created": created, "model": model,
                                "choices": [], "usage": usage_block(&r), "agentcranny": extension(&r) });
                let _ = tx.send(Ok(Event::default().data(u.to_string()))).await;
            }
        }
        let _ = tx.send(Ok(Event::default().data("[DONE]"))).await;
    });
    Sse::new(ReceiverStream::new(out)).keep_alive(KeepAlive::default())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_openai_request() {
        let body = json!({
            "model": "claude/haiku",
            "messages": [
                {"role": "system", "content": "Be brief."},
                {"role": "user", "content": "Hi"},
                {"role": "assistant", "content": "Hello"},
                {"role": "user", "content": [{"type": "text", "text": "Summarize: abc"}]}
            ],
            "response_format": {"type": "json_schema", "json_schema": {"name": "x", "schema": {"type": "object"}}},
            "agentcranny": {"cache": true}
        });
        let (p, stream, structured) = to_payload(&body, None).unwrap();
        assert!(!stream && structured);
        assert!(p.get("agent").is_none());
        assert_eq!(p["model"], "claude/haiku");
        assert_eq!(p["profile"], "text");
        assert_eq!(p["system_prompt"], "Be brief.");
        assert_eq!(p["cache"], true);
        assert!(p["prompt"].as_str().unwrap().contains("Summarize: abc"));
    }

    #[test]
    fn rejects_tools() {
        let body = json!({"model": "claude", "messages": [{"role": "user", "content": "x"}], "tools": [{"type": "function"}]});
        assert!(to_payload(&body, None).is_err());
    }
}
