use super::{require, ApiDoc, ApiError, AppState};
use crate::auth::Principal;
use crate::model::*;
use axum::extract::rejection::JsonRejection;
use axum::extract::{Extension, Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};
use utoipa::{IntoParams, OpenApi};

#[utoipa::path(get, path = "/health", tag = "system",
    responses((status = 200, description = "Service is up", body = HealthResponse)))]
pub async fn health(State(s): State<AppState>) -> Json<HealthResponse> {
    Json(HealthResponse {
        status: "ok".into(),
        version: env!("CARGO_PKG_VERSION").into(),
        running: s.worker.running(),
        max_concurrent: s.cfg.max_concurrent,
        platform: std::env::consts::OS.into(),
    })
}

pub async fn openapi_json() -> Json<utoipa::openapi::OpenApi> {
    Json(ApiDoc::openapi())
}

#[utoipa::path(post, path = "/v1/requests", tag = "requests",
    request_body = CreateRequest,
    params(("X-AgentCranny-Application" = Option<String>, Header, description = "Caller name if not given in the body")),
    responses(
        (status = 202, description = "Accepted; the agent runs in the background", body = CreateResponse),
        (status = 400, description = "Validation error", body = ErrorBody),
        (status = 401, description = "Missing or invalid token", body = ErrorBody),
        (status = 403, description = "Not allowed by the key's policy (model, profile, workspace, scope)", body = ErrorBody),
        (status = 429, description = "Provider rate limited, budget exhausted or key rate limit (see Retry-After)", body = ErrorBody),
        (status = 503, description = "Agent CLI missing or disabled", body = ErrorBody),
    ),
    security(("bearer" = [])))]
pub async fn create_request(
    State(s): State<AppState>,
    Extension(who): Extension<Principal>,
    headers: HeaderMap,
    body: Result<Json<Value>, JsonRejection>,
) -> Result<(StatusCode, Json<CreateResponse>), ApiError> {
    let Json(payload) = body.map_err(|e| ApiError::bad_request("invalid_json", e.body_text()))?;
    let header_app = headers.get("x-agentcranny-application").and_then(|v| v.to_str().ok()).map(str::to_string);
    let r = super::submit::submit(&s, &who, payload, header_app).await?;
    Ok((
        StatusCode::ACCEPTED,
        Json(CreateResponse {
            url: format!("/v1/requests/{}", r.id),
            events_url: format!("/v1/requests/{}/events", r.id),
            id: r.id,
            status: r.status,
        }),
    ))
}

#[utoipa::path(get, path = "/v1/requests", tag = "requests",
    params(ListQuery),
    responses((status = 200, body = RequestList), (status = 401, body = ErrorBody)),
    security(("bearer" = [])))]
pub async fn list_requests(
    State(s): State<AppState>,
    Extension(who): Extension<Principal>,
    Query(mut q): Query<ListQuery>,
) -> Result<Json<RequestList>, ApiError> {
    let all = who.has("requests:read:all");
    if !all {
        require(&who, "requests:read:own")?;
        q.user = Some(who.user.clone());
    }
    if let Some(st) = q.status.as_deref().filter(|v| !v.is_empty()) {
        if RequestStatus::parse(st).is_none() {
            return Err(ApiError::bad_request("invalid_status", format!("unknown status '{st}'")));
        }
    }
    let (requests, matched) = s.store.list_requests(&q).await?;
    let counts = s.store.counts(if all { None } else { Some(who.user.as_str()) }).await?;
    Ok(Json(RequestList { requests, matched, counts }))
}

#[utoipa::path(get, path = "/v1/requests/{id}", tag = "requests",
    params(("id" = String, Path, description = "Request id")),
    responses((status = 200, description = "Request with its full event history", body = RequestDetail),
              (status = 404, body = ErrorBody)),
    security(("bearer" = [])))]
pub async fn get_request(
    State(s): State<AppState>,
    Extension(who): Extension<Principal>,
    Path(id): Path<String>,
) -> Result<Json<RequestDetail>, ApiError> {
    let request = visible(&s, &who, &id).await?;
    let events = s.store.list_events(&id, 0).await?;
    Ok(Json(RequestDetail { request, events }))
}

#[utoipa::path(post, path = "/v1/requests/{id}/cancel", tag = "requests",
    params(("id" = String, Path, description = "Request id")),
    responses((status = 202, description = "Cancellation signalled", body = CancelResponse),
              (status = 404, body = ErrorBody),
              (status = 409, description = "Request already finished", body = ErrorBody)),
    security(("bearer" = [])))]
pub async fn cancel_request(
    State(s): State<AppState>,
    Extension(who): Extension<Principal>,
    Path(id): Path<String>,
) -> Result<(StatusCode, Json<CancelResponse>), ApiError> {
    require(&who, "requests:write")?;
    let r = visible(&s, &who, &id).await?;
    if r.status.is_terminal() {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "already_finished",
            format!("request is already {}", r.status.as_str()),
        ));
    }
    if !s.worker.cancel(&id).await {
        return Err(ApiError::new(StatusCode::CONFLICT, "not_active", "request is not active in this worker"));
    }
    Ok((
        StatusCode::ACCEPTED,
        Json(CancelResponse { id, status: r.status, message: "Cancellation requested; watch for request.cancelled".into() }),
    ))
}

/// A request the caller may see. Others' requests look like missing ones (404).
pub async fn visible(s: &AppState, who: &Principal, id: &str) -> Result<RequestRecord, ApiError> {
    s.store
        .get_request(id)
        .await?
        .filter(|r| who.can_see(r.user_name.as_deref()))
        .ok_or_else(|| ApiError::not_found("request not found"))
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct AgentsQuery {
    /// Bypass the 30s probe cache.
    pub refresh: Option<bool>,
}

#[utoipa::path(get, path = "/v1/agents", tag = "agents",
    params(AgentsQuery),
    responses((status = 200, body = [AgentInfo])),
    security(("bearer" = [])))]
pub async fn list_agents(State(s): State<AppState>, Query(q): Query<AgentsQuery>) -> Json<Vec<AgentInfo>> {
    Json(s.registry.all(q.refresh.unwrap_or(false)).await)
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct MetricsQuery {
    /// Number of most recent finished requests to aggregate (default 50, max 500).
    pub window: Option<i64>,
}

#[utoipa::path(get, path = "/v1/metrics", tag = "system",
    params(MetricsQuery),
    responses((status = 200, description = "Gateway load plus aggregates of per-request run metrics", body = Object)),
    security(("bearer" = [])))]
pub async fn metrics(
    State(s): State<AppState>,
    Extension(who): Extension<Principal>,
    Query(q): Query<MetricsQuery>,
) -> Result<Json<Value>, ApiError> {
    require(&who, "metrics:read")?;
    let window = q.window.unwrap_or(50).clamp(1, 500);
    let rows = s.store.recent_metrics(window).await?;
    let counts = s.store.counts(None).await?;

    let get = |m: &Value, ptr: &str| m.pointer(ptr).and_then(Value::as_f64);
    let series = |ptr: &str| -> Vec<f64> { rows.iter().filter_map(|r| r.metrics.as_ref().and_then(|m| get(m, ptr))).collect() };
    let sum_u = |ptr: &str| -> f64 { series(ptr).iter().sum() };

    let tool_calls = sum_u("/tools/calls");
    let tool_completed = sum_u("/tools/completed");
    let tool_errors = sum_u("/tools/errors");
    let adh_pass = sum_u("/adherence/passed");
    let adh_fail = sum_u("/adherence/failed");
    let degraded = rows.iter().filter(|r| r.metrics.as_ref().and_then(|m| m.pointer("/degradation/degraded")).and_then(Value::as_bool) == Some(true)).count();

    let mut by_profile = serde_json::Map::new();
    // Only requests with a known token count (cache hits count as 0; pre-accounting rows are skipped).
    for r in rows.iter().filter(|r| r.tokens.is_some()) {
        let e = by_profile.entry(r.profile.clone()).or_insert_with(|| json!({ "requests": 0, "tokens": 0 }));
        e["requests"] = json!(e["requests"].as_i64().unwrap_or(0) + 1);
        e["tokens"] = json!(e["tokens"].as_i64().unwrap_or(0) + r.tokens.unwrap_or(0));
    }
    for v in by_profile.values_mut() {
        let (n, t) = (v["requests"].as_i64().unwrap_or(0), v["tokens"].as_i64().unwrap_or(0));
        v["avg_tokens"] = json!(if n > 0 { t / n } else { 0 });
    }

    // Who sent the requests.
    let mut by_user = serde_json::Map::new();
    for r in &rows {
        let tokens = r.tokens.unwrap_or(0);
        let u = by_user.entry(r.user_name.clone().unwrap_or_else(|| "(unknown)".into())).or_insert_with(|| json!({ "requests": 0, "tokens": 0 }));
        u["requests"] = json!(u["requests"].as_i64().unwrap_or(0) + 1);
        u["tokens"] = json!(u["tokens"].as_i64().unwrap_or(0) + tokens);
    }

    let recent: Vec<Value> = rows
        .iter()
        .map(|r| {
            let m = r.metrics.clone().unwrap_or(Value::Null);
            json!({
                "id": r.id, "agent": r.agent, "application": r.application, "status": r.status,
                "user": r.user_name,
                "profile": r.profile, "tokens": r.tokens, "cached": r.cached_from.is_some(),
                "created_at": r.created_at,
                "gateway_overhead_ms": m.pointer("/timing/gateway_overhead_ms"),
                "gateway_overhead_pct": m.pointer("/timing/gateway_overhead_pct"),
                "agent_process_ms": m.pointer("/timing/agent_process_ms"),
                "queue_wait_ms": m.pointer("/timing/queue_wait_ms"),
                "time_to_first_output_ms": m.pointer("/timing/time_to_first_output_ms"),
                "ingest_max_ms": m.pointer("/pipeline/ingest_max_ms"),
                "agent_peak_rss_bytes": m.pointer("/load/agent_peak_rss_bytes"),
                "agent_avg_cpu_pct": m.pointer("/load/agent_avg_cpu_pct"),
                "gateway_peak_rss_bytes": m.pointer("/load/gateway_peak_rss_bytes"),
                "tool_calls": m.pointer("/tools/calls"),
                "tool_errors": m.pointer("/tools/errors"),
                "parameter_errors": m.pointer("/tools/parameter_errors"),
                "adherence_score_pct": m.pointer("/adherence/score_pct"),
                "degraded": m.pointer("/degradation/degraded"),
                "degradation_reasons": m.pointer("/degradation/reasons"),
            })
        })
        .collect();

    Ok(Json(json!({
        "gateway": s.load.snapshot(),
        "running": s.worker.running(),
        "queued": counts.queued,
        "max_concurrent": s.cfg.max_concurrent,
        "window": rows.len(),
        "time": {
            "gateway_overhead_ms": stats(series("/timing/gateway_overhead_ms")),
            "gateway_overhead_pct": stats(series("/timing/gateway_overhead_pct")),
            "agent_process_ms": stats(series("/timing/agent_process_ms")),
            "queue_wait_ms": stats(series("/timing/queue_wait_ms")),
            "time_to_first_output_ms": stats(series("/timing/time_to_first_output_ms")),
        },
        "load": {
            "agent_peak_rss_bytes": stats(series("/load/agent_peak_rss_bytes")),
            "agent_avg_cpu_pct": stats(series("/load/agent_avg_cpu_pct")),
            "gateway_peak_rss_bytes": stats(series("/load/gateway_peak_rss_bytes")),
            "gateway_avg_cpu_pct": stats(series("/load/gateway_avg_cpu_pct")),
        },
        "degradation": {
            "degraded_requests": degraded,
            "ingest_max_ms": stats(series("/pipeline/ingest_max_ms")),
            "ingest_p95_ms": stats(series("/pipeline/ingest_p95_ms")),
        },
        "tools": {
            "calls": tool_calls,
            "errors": tool_errors,
            "parameter_errors": sum_u("/tools/parameter_errors"),
            "duplicate_calls": sum_u("/tools/duplicate_calls"),
            "permission_denials": sum_u("/tools/permission_denials"),
            "success_rate_pct": (tool_completed > 0.0).then(|| ((tool_completed - tool_errors) / tool_completed * 1000.0).round() / 10.0),
        },
        "adherence": {
            "checks_passed": adh_pass,
            "checks_failed": adh_fail,
            "score_pct": (adh_pass + adh_fail > 0.0).then(|| (adh_pass / (adh_pass + adh_fail) * 1000.0).round() / 10.0),
        },
        "usage": {
            "guard": s.usage.snapshot(s.store.as_ref()).await,
            "tokens_in_view": sum_u("/usage/tokens"),
            "tokens": stats(series("/usage/tokens")),
            "cache_hits": rows.iter().filter(|r| r.cached_from.is_some()).count(),
            "tokens_saved_by_cache": sum_u("/usage/tokens_saved"),
            "budget_stops": rows.iter().filter(|r| r.metrics.as_ref().and_then(|m| m.pointer("/usage/budget_exceeded")).and_then(Value::as_bool) == Some(true)).count(),
            "by_profile": by_profile,
            "by_user": by_user,
        },
        "recent": recent,
    })))
}

/// avg / p50 / p95 / max of a series (null when empty).
fn stats(mut v: Vec<f64>) -> Value {
    if v.is_empty() {
        return Value::Null;
    }
    v.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let q = |p: f64| v[((v.len() as f64 - 1.0) * p).round() as usize];
    let r = |x: f64| (x * 100.0).round() / 100.0;
    json!({ "avg": r(v.iter().sum::<f64>() / v.len() as f64), "p50": r(q(0.5)), "p95": r(q(0.95)), "max": r(v[v.len() - 1]), "n": v.len() })
}
