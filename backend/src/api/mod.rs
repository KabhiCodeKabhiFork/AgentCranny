//! HTTP API (Axum). Independent of how agents are executed: it only uses `Store`, `Hub`,
//! `AgentRegistry` (for availability checks) and `dyn Worker`.

mod admin;
mod handlers;
mod openai;
mod openapi;
mod sse;
mod submit;

pub use openapi::ApiDoc;

use crate::agents::AgentRegistry;
use crate::auth::{Auth, AuthError, Principal};
use crate::catalog::Catalog;
use crate::config::Config;
use crate::hub::Hub;
use crate::model::{ErrorBody, ErrorDetail};
use crate::store::Store;
use crate::worker::Worker;
use axum::extract::{Request, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use std::path::PathBuf;
use std::sync::Arc;
use tower_http::services::{ServeDir, ServeFile};
use tower_http::trace::TraceLayer;

#[derive(Clone)]
pub struct AppState {
    pub cfg: Arc<Config>,
    pub store: Arc<dyn Store>,
    pub hub: Arc<Hub>,
    pub registry: Arc<AgentRegistry>,
    pub worker: Arc<dyn Worker>,
    pub auth: Arc<Auth>,
    pub catalog: Arc<Catalog>,
    pub load: Arc<crate::metrics::LoadMonitor>,
    pub usage: Arc<crate::usage::UsageGuard>,
}

pub fn router(state: AppState, frontend: Option<PathBuf>) -> Router {
    let v1 = Router::new()
        .route("/requests", post(handlers::create_request).get(handlers::list_requests))
        .route("/requests/{id}", get(handlers::get_request))
        .route("/requests/{id}/events", get(sse::request_events))
        .route("/requests/{id}/cancel", post(handlers::cancel_request))
        .route("/agents", get(handlers::list_agents))
        .route("/stream", get(sse::dashboard_stream))
        .route("/metrics", get(handlers::metrics))
        .route("/chat/completions", post(openai::chat_completions))
        .route("/models", get(openai::list_models))
        .route("/me", get(admin::me))
        .route("/admin/keys", get(admin::list_keys).post(admin::create_key))
        .route("/admin/keys/{id}/revoke", post(admin::revoke_key))
        .route("/admin/policies", get(admin::policies))
        .fallback(|| async { ApiError::new(StatusCode::NOT_FOUND, "not_found", "No such endpoint") })
        .layer(middleware::from_fn_with_state(state.clone(), require_token));

    let app = Router::new()
        .route("/health", get(handlers::health))
        .route("/openapi.json", get(handlers::openapi_json))
        .nest("/v1", v1)
        .with_state(state)
        .layer(TraceLayer::new_for_http());

    match frontend {
        Some(dir) => {
            let index = dir.join("index.html");
            app.fallback_service(ServeDir::new(dir).fallback(ServeFile::new(index)))
        }
        None => app.fallback(|| async {
            (
                StatusCode::NOT_FOUND,
                "agentCranny API is running. Dashboard not built: run `npm --prefix frontend install && npm --prefix frontend run build`.",
            )
        }),
    }
}

/// Accepts `Authorization: Bearer <token>`, `X-AgentCranny-Token: <token>`, or `?token=` (for
/// browser EventSource, which cannot set headers). The token is the gateway token or a
/// per-person API key; the resolved `Principal` is attached to the request.
async fn require_token(State(s): State<AppState>, mut req: Request, next: Next) -> Response {
    let presented = bearer(req.headers())
        .or_else(|| req.headers().get("x-agentcranny-token").and_then(|v| v.to_str().ok()).map(str::to_string))
        .or_else(|| {
            req.uri().query().and_then(|q| {
                q.split('&').find_map(|kv| kv.strip_prefix("token=").map(str::to_string))
            })
        });
    let Some(t) = presented else {
        return ApiError::new(
            StatusCode::UNAUTHORIZED,
            "missing_token",
            "Send the gateway token or an API key as `Authorization: Bearer <token>` (see ~/.agentcranny/token)",
        )
        .into_response();
    };
    match s.auth.authenticate(s.store.as_ref(), &t).await {
        Ok(p) => {
            req.extensions_mut().insert(p);
            next.run(req).await
        }
        Err(AuthError::Invalid) => ApiError::new(StatusCode::UNAUTHORIZED, "invalid_token", "Token or API key is invalid").into_response(),
        Err(AuthError::Revoked) => ApiError::new(StatusCode::UNAUTHORIZED, "key_revoked", "This API key was revoked").into_response(),
        Err(AuthError::Expired) => ApiError::new(StatusCode::UNAUTHORIZED, "key_expired", "This API key has expired").into_response(),
        Err(AuthError::UnknownPolicy(p)) => ApiError::new(
            StatusCode::FORBIDDEN,
            "unknown_policy",
            format!("This key's policy '{p}' is not defined in the config"),
        )
        .into_response(),
        Err(AuthError::Internal(e)) => ApiError::from(e).into_response(),
    }
}

/// Fail with 403 unless the caller has `scope`.
pub fn require(p: &Principal, scope: &str) -> Result<(), ApiError> {
    if p.has(scope) {
        Ok(())
    } else {
        Err(ApiError::new(StatusCode::FORBIDDEN, "missing_scope", format!("this key lacks the '{scope}' scope")))
    }
}

fn bearer(h: &HeaderMap) -> Option<String> {
    let v = h.get(header::AUTHORIZATION)?.to_str().ok()?;
    let (scheme, rest) = v.split_once(' ')?;
    scheme.eq_ignore_ascii_case("bearer").then(|| rest.trim().to_string())
}

#[derive(Debug)]
pub struct ApiError {
    status: StatusCode,
    code: &'static str,
    message: String,
    retry_after: Option<u64>,
}

impl ApiError {
    pub fn new(status: StatusCode, code: &'static str, message: impl Into<String>) -> Self {
        Self { status, code, message: message.into(), retry_after: None }
    }
    /// Adds a `Retry-After` header (seconds).
    pub fn retry_after(mut self, secs: u64) -> Self {
        self.retry_after = Some(secs);
        self
    }
    pub fn bad_request(code: &'static str, message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, code, message)
    }
    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new(StatusCode::NOT_FOUND, "not_found", message)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let body = ErrorBody { error: ErrorDetail { code: self.code.to_string(), message: self.message } };
        let mut res = (self.status, Json(body)).into_response();
        if let Some(secs) = self.retry_after {
            if let Ok(v) = HeaderValue::from_str(&secs.to_string()) {
                res.headers_mut().insert(header::RETRY_AFTER, v);
            }
        }
        res
    }
}

impl From<anyhow::Error> for ApiError {
    fn from(e: anyhow::Error) -> Self {
        tracing::error!(error = %e, "internal error");
        Self::new(StatusCode::INTERNAL_SERVER_ERROR, "internal", "Internal server error")
    }
}
