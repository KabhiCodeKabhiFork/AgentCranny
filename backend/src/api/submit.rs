//! Shared request admission used by `POST /v1/requests` and the OpenAI-compatible endpoint:
//! validation, usage guardrails, response cache, persistence, and hand-off to the worker.

use super::{ApiError, AppState};
use crate::auth::Principal;
use crate::catalog::Resolved;
use crate::config::{expand_tilde, PROFILES};
use crate::model::*;
use crate::usage::Refusal;
use crate::worker::Job;
use axum::http::StatusCode;
use chrono::{Duration as ChronoDuration, Utc};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::path::{Path as FsPath, PathBuf};
use std::time::{Duration, Instant};

const MAX_SCHEMA_BYTES: usize = 64 * 1024;

pub async fn submit(s: &AppState, who: &Principal, payload: Value, header_app: Option<String>) -> Result<RequestRecord, ApiError> {
    let admitted = Instant::now();
    if !who.has("requests:write") {
        return Err(forbidden("missing_scope", "this key cannot submit requests (needs scope requests:write)"));
    }
    if let Err(wait) = s.auth.admit_rate(who) {
        return Err(ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            "rate_limited",
            format!("request rate limit of your key reached; retry in {wait}s"),
        )
        .retry_after(wait));
    }
    let req: CreateRequest = serde_json::from_value(payload.clone())
        .map_err(|e| ApiError::bad_request("invalid_request", format!("Invalid request body: {e}")))?;

    // Model -> provider (goal: the model alone decides Claude vs Codex).
    let model = resolve_model(s, &req)?;
    if !model.allowed_by(&who.policy.models) {
        return Err(forbidden(
            "model_not_allowed",
            format!("model '{}' is not allowed for policy '{}' (allowed: {})", model.id, who.policy_name, who.policy.models.join(", ")),
        ));
    }
    let agent = model.provider.clone();

    // Agent availability (binary installed and enabled).
    let Some(mut info) = s.registry.info(&agent, false).await else {
        return Err(ApiError::bad_request(
            "unknown_agent",
            format!("Unknown agent '{agent}'. Available: {}", s.registry.ids().join(", ")),
        ));
    };
    // A cached "not logged in" may be stale (the user just logged in): re-probe before refusing.
    if info.authenticated == Some(false) {
        if let Some(fresh) = s.registry.info(&agent, true).await {
            info = fresh;
        }
    }
    if !info.enabled || !info.available {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "agent_unavailable",
            info.detail.unwrap_or_else(|| format!("Agent '{agent}' is not available")),
        ));
    }
    if info.authenticated == Some(false) {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "agent_not_logged_in",
            info.detail.unwrap_or_else(|| format!("Agent '{agent}' is not logged in")),
        ));
    }
    let runner = s.registry.get(&agent).expect("checked above");
    let caps = runner.capabilities();

    // Profile
    let profile = req.profile.clone().unwrap_or_else(|| {
        if agent == "claude" { s.cfg.agents.claude.default_profile.clone() } else { "full".into() }
    });
    if !PROFILES.contains(&profile.as_str()) {
        return Err(ApiError::bad_request("invalid_profile", format!("profile must be one of {PROFILES:?}")));
    }
    if !who.profile_allowed(&profile) {
        return Err(forbidden("profile_not_allowed", format!("profile '{profile}' is not allowed for policy '{}'", who.policy_name)));
    }

    // Provider parameters
    if let Some(e) = &req.effort {
        if !caps.effort_levels.contains(&e.as_str()) {
            return Err(if caps.effort_levels.is_empty() {
                unsupported(&agent, "effort")
            } else {
                ApiError::bad_request("invalid_effort", format!("effort for {agent} must be one of {:?}", caps.effort_levels))
            });
        }
    }

    // Prompt
    if req.prompt.trim().is_empty() {
        return Err(ApiError::bad_request("invalid_prompt", "prompt must not be empty"));
    }
    if req.prompt.len() > s.cfg.max_prompt_bytes {
        return Err(ApiError::bad_request("invalid_prompt", format!("prompt exceeds {} bytes", s.cfg.max_prompt_bytes)));
    }
    if let Some(sp) = &req.system_prompt {
        if sp.len() > s.cfg.max_prompt_bytes {
            return Err(ApiError::bad_request("invalid_prompt", "system_prompt is too large"));
        }
    }

    // Structured output
    if let Some(schema) = &req.output_schema {
        if !caps.structured_output {
            return Err(unsupported(&agent, "output_schema"));
        }
        if !schema.is_object() || schema.to_string().len() > MAX_SCHEMA_BYTES {
            return Err(ApiError::bad_request("invalid_schema", "output_schema must be a JSON Schema object under 64 KB"));
        }
    }

    // Continuation
    let mut resume_session = None;
    let mut inherited_workspace = None;
    if let Some(src_id) = &req.continue_from {
        if !caps.resume {
            return Err(unsupported(&agent, "continue_from"));
        }
        let src = s
            .store
            .get_request(src_id)
            .await?
            .filter(|r| who.can_see(r.user_name.as_deref()))
            .ok_or_else(|| ApiError::not_found("continue_from request not found"))?;
        if src.agent != agent {
            return Err(ApiError::bad_request("invalid_continuation", "continue_from must use the same agent"));
        }
        let Some(sid) = src.session_id.clone() else {
            return Err(ApiError::bad_request("invalid_continuation", "that request has no agent session to continue"));
        };
        resume_session = Some(sid);
        inherited_workspace = Some(src.workspace);
    }

    // Workspace: explicit, inherited from the continued session, or the private scratch dir (text).
    let workspace = match (&req.workspace, &inherited_workspace) {
        (Some(w), inherited) => {
            let ws = validate_workspace(w, &s.cfg.allowed_workspace_roots, &s.cfg.scratch_dir())?;
            if let Some(inh) = inherited {
                if ws != *inh {
                    return Err(ApiError::bad_request(
                        "invalid_continuation",
                        "a continued session must run in the same workspace (omit workspace to inherit it)",
                    ));
                }
            }
            ws
        }
        (None, Some(inh)) => PathBuf::from(inh),
        (None, None) if profile == "text" => s.cfg.scratch_dir(),
        (None, None) => {
            return Err(ApiError::bad_request(
                "invalid_workspace",
                "workspace is required (it is optional only for profile \"text\")",
            ))
        }
    };
    if workspace != s.cfg.scratch_dir() && !who.workspace_roots().is_empty() && !who.workspace_roots().iter().any(|r| workspace.starts_with(r)) {
        return Err(forbidden(
            "workspace_not_allowed",
            format!("workspace {} is outside the roots allowed for policy '{}'", workspace.display(), who.policy_name),
        ));
    }

    let application = req
        .application
        .clone()
        .or(header_app)
        .map(|a| a.trim().chars().take(100).collect::<String>())
        .filter(|a| !a.is_empty())
        .unwrap_or_else(|| "unknown".into());

    // Response cache (text profile, opt-in, not for continuations).
    let cache_key = if req.cache == Some(true) {
        if profile != "text" || req.continue_from.is_some() {
            return Err(ApiError::bad_request(
                "invalid_cache",
                "cache is only available for profile \"text\" without continue_from",
            ));
        }
        Some(cache_key(&req, &model, &profile))
    } else {
        None
    };
    if let Some(key) = &cache_key {
        let since = Utc::now() - ChronoDuration::seconds(s.cfg.usage.cache_ttl_secs as i64);
        if let Some(src) = s.store.find_cached(key, since).await? {
            return serve_from_cache(s, who, &req, &model, payload, application, &profile, workspace, src).await;
        }
    }

    // Usage guardrails (gateway-wide, per user, provider rate limit)
    match s.usage.check(s.store.as_ref(), who, &agent).await? {
        Ok(()) => {}
        Err(Refusal::BudgetExceeded { used, limit, window_hours }) => {
            return Err(ApiError::new(
                StatusCode::TOO_MANY_REQUESTS,
                "usage_budget_exceeded",
                format!("{used} tokens used in the last {window_hours}h; the gateway budget is {limit} (usage.max_tokens_per_window)"),
            ))
        }
        Err(Refusal::UserBudgetExceeded { user, used, limit, window_hours }) => {
            return Err(ApiError::new(
                StatusCode::TOO_MANY_REQUESTS,
                "user_budget_exceeded",
                format!("{user} used {used} tokens in the last {window_hours}h; the policy allows {limit}"),
            ))
        }
        Err(Refusal::UserConcurrency { user, active, limit }) => {
            return Err(ApiError::new(
                StatusCode::TOO_MANY_REQUESTS,
                "too_many_active_requests",
                format!("{user} already has {active} queued/running request(s); the policy allows {limit}"),
            ))
        }
        Err(Refusal::ProviderRateLimited { provider, until, reason }) => {
            let wait = (until - Utc::now()).num_seconds().max(1) as u64;
            return Err(ApiError::new(
                StatusCode::TOO_MANY_REQUESTS,
                "provider_rate_limited",
                format!("{reason}; {provider} requests are refused until {}", until.to_rfc3339()),
            )
            .retry_after(wait));
        }
    }

    let token_budget = match (req.max_tokens, s.cfg.usage.max_tokens_per_request) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    };
    let timeout = req.timeout_seconds.unwrap_or(s.cfg.default_timeout_secs).clamp(1, s.cfg.max_timeout_secs);

    let record = RequestRecord {
        id: new_id(),
        application,
        agent: agent.clone(),
        prompt: req.prompt.clone(),
        workspace: workspace.display().to_string(),
        model: model.cli_model.clone(),
        profile: profile.clone(),
        status: RequestStatus::Queued,
        session_id: None,
        exit_code: None,
        error: None,
        result: None,
        structured_output: None,
        tokens: None,
        cached_from: None,
        payload,
        created_at: Utc::now(),
        started_at: None,
        finished_at: None,
        duration_ms: None,
        metrics: None,
        user_name: Some(who.user.clone()),
        api_key_id: who.key_id.clone(),
    };
    s.store.insert_request(&record, cache_key.as_deref()).await?;
    s.hub
        .emit(
            &record.id,
            1,
            EventKind::RequestCreated,
            json!({
                "agent": record.agent,
                "application": record.application,
                "workspace": record.workspace,
                "model": model.id,
                "cli_model": record.model,
                "user": who.user,
                "policy": who.policy_name,
                "effort": req.effort,
                "profile": profile,
                "timeout_seconds": timeout,
                "max_tokens": token_budget,
                "continue_from": req.continue_from,
                "structured": req.output_schema.is_some(),
            }),
            None,
        )
        .await;
    s.hub.publish_request(&record.id).await;
    tracing::info!(request_id = %record.id, agent = %record.agent, profile = %record.profile, app = %record.application, "request accepted");

    let admission_ms = admitted.elapsed().as_secs_f64() * 1000.0;
    s.worker
        .submit(Job {
            record: record.clone(),
            timeout: Duration::from_secs(timeout),
            next_seq: 2,
            admission_ms,
            system_prompt: req.system_prompt.clone(),
            output_schema: req.output_schema.clone(),
            resume_session,
            token_budget,
            effort: req.effort.clone(),
        })
        .await;
    Ok(record)
}

/// `model` (catalog id, alias, provider/model or full name) and/or `agent`.
fn resolve_model(s: &AppState, req: &CreateRequest) -> Result<Resolved, ApiError> {
    let resolved = match (&req.model, &req.agent) {
        (Some(m), agent) => match s.catalog.resolve(m) {
            Some(r) => r,
            // Unknown name with an explicit agent: pass it through to that CLI.
            None => match agent {
                Some(a) if crate::config::PROVIDERS.contains(&a.as_str()) => {
                    crate::agents::validate_model(m).map_err(|e| ApiError::bad_request("invalid_model", e.to_string()))?;
                    Resolved { id: format!("{a}/{m}"), provider: a.clone(), cli_model: Some(m.clone()) }
                }
                _ => {
                    return Err(ApiError::bad_request(
                        "unknown_model",
                        format!("unknown model '{m}'. See GET /v1/models, use provider/<model>, or also pass \"agent\""),
                    ))
                }
            },
        },
        (None, Some(a)) => s.catalog.resolve(a).filter(|r| r.id == *a).ok_or_else(|| {
            ApiError::bad_request("unknown_agent", format!("Unknown agent '{a}'. Available: {}", s.registry.ids().join(", ")))
        })?,
        (None, None) => return Err(ApiError::bad_request("invalid_request", "either model or agent is required")),
    };
    if let Some(a) = &req.agent {
        if *a != resolved.provider {
            return Err(ApiError::bad_request(
                "model_agent_mismatch",
                format!("model '{}' runs on {}, not {a}", resolved.id, resolved.provider),
            ));
        }
    }
    Ok(resolved)
}

fn forbidden(code: &'static str, msg: impl Into<String>) -> ApiError {
    ApiError::new(StatusCode::FORBIDDEN, code, msg)
}

/// Record a request answered from the cache: completed immediately, zero provider tokens.
#[allow(clippy::too_many_arguments)]
async fn serve_from_cache(
    s: &AppState,
    who: &Principal,
    req: &CreateRequest,
    model: &Resolved,
    payload: Value,
    application: String,
    profile: &str,
    workspace: PathBuf,
    src: RequestRecord,
) -> Result<RequestRecord, ApiError> {
    let now = Utc::now();
    let record = RequestRecord {
        id: new_id(),
        application,
        agent: model.provider.clone(),
        prompt: req.prompt.clone(),
        workspace: workspace.display().to_string(),
        model: model.cli_model.clone(),
        profile: profile.to_string(),
        status: RequestStatus::Completed,
        session_id: src.session_id.clone(),
        exit_code: Some(0),
        error: None,
        result: src.result.clone(),
        structured_output: src.structured_output.clone(),
        tokens: Some(0),
        cached_from: Some(src.id.clone()),
        payload,
        created_at: now,
        started_at: Some(now),
        finished_at: Some(now),
        duration_ms: Some(0),
        metrics: Some(json!({ "usage": { "profile": profile, "tokens": 0, "cache_hit": true, "cached_from": src.id, "tokens_saved": src.tokens } })),
        user_name: Some(who.user.clone()),
        api_key_id: who.key_id.clone(),
    };
    s.store.insert_request(&record, None).await?;
    s.hub
        .emit(&record.id, 1, EventKind::RequestCreated, json!({ "agent": record.agent, "application": record.application, "profile": profile, "cache": true }), None)
        .await;
    s.hub
        .emit(
            &record.id,
            2,
            EventKind::AgentCompleted,
            json!({
                "cached": true,
                "cached_from": src.id,
                "tokens_saved": src.tokens,
                "result": record.result,
                "structured_output": record.structured_output,
                "exit_code": 0,
                "duration_ms": 0,
            }),
            None,
        )
        .await;
    s.hub.publish_request(&record.id).await;
    tracing::info!(request_id = %record.id, cached_from = %src.id, "served from cache");
    Ok(record)
}

fn cache_key(req: &CreateRequest, model: &Resolved, profile: &str) -> String {
    let material = json!({
        "agent": model.provider, "model": model.cli_model, "profile": profile, "effort": req.effort,
        "system_prompt": req.system_prompt, "output_schema": req.output_schema, "prompt": req.prompt,
    });
    let digest = Sha256::digest(material.to_string().as_bytes());
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

fn new_id() -> String {
    format!("req_{}", uuid::Uuid::new_v4().simple())
}

fn unsupported(agent: &str, option: &str) -> ApiError {
    ApiError::bad_request("unsupported_option", format!("'{option}' is not supported for agent '{agent}'"))
}

/// Resolve symlinks and `..`, require an existing directory inside an allowed root
/// (or the gateway's own scratch directory).
pub fn validate_workspace(raw: &str, roots: &[PathBuf], scratch: &FsPath) -> Result<PathBuf, ApiError> {
    let p = expand_tilde(FsPath::new(raw.trim()));
    if !p.is_absolute() {
        return Err(ApiError::bad_request("invalid_workspace", "workspace must be an absolute path"));
    }
    let canon = crate::platform::canonicalize(&p)
        .map_err(|_| ApiError::bad_request("invalid_workspace", format!("workspace does not exist: {}", p.display())))?;
    if !canon.is_dir() {
        return Err(ApiError::bad_request("invalid_workspace", "workspace is not a directory"));
    }
    let scratch = crate::platform::canonicalize(scratch).unwrap_or_else(|_| scratch.to_path_buf());
    // Case-insensitive on Windows, where `c:\users\me` and `C:\Users\Me` are the same directory.
    if !crate::platform::path_eq(&canon, &scratch) && !roots.iter().any(|root| crate::platform::path_starts_with(&canon, root)) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "workspace_not_allowed",
            format!(
                "workspace {} is outside the allowed roots ({}). Adjust allowed_workspace_roots in the config.",
                canon.display(),
                roots.iter().map(|r| r.display().to_string()).collect::<Vec<_>>().join(", ")
            ),
        ));
    }
    Ok(canon)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workspace_rules() {
        let tmp = std::env::temp_dir();
        let root = crate::platform::canonicalize(&tmp).unwrap();
        let inside = root.join(format!("ac-test-{}", std::process::id()));
        std::fs::create_dir_all(&inside).unwrap();
        let none = FsPath::new("/nonexistent-scratch");
        assert!(validate_workspace(inside.to_str().unwrap(), std::slice::from_ref(&root), none).is_ok());
        assert!(validate_workspace("relative/path", std::slice::from_ref(&root), none).is_err());
        let escape = format!("{}/../..", inside.display());
        assert!(validate_workspace(&escape, std::slice::from_ref(&root), none).is_err());
        assert!(validate_workspace("/", std::slice::from_ref(&root), none).is_err());
        #[cfg(windows)]
        {
            let inside_s = inside.display().to_string();
            // No verbatim prefix leaks into the path handed to agents.
            let ok = validate_workspace(&inside_s, std::slice::from_ref(&root), none).unwrap();
            assert!(!ok.display().to_string().starts_with(r"\\?\"));
            // Drive paths are case-insensitive; backslash and mixed separators both work.
            assert!(validate_workspace(&inside_s.to_uppercase(), std::slice::from_ref(&root), none).is_ok());
            assert!(validate_workspace(&inside_s.replace('\\', "/"), std::slice::from_ref(&root), none).is_ok());
            assert!(validate_workspace(r"relative\path", std::slice::from_ref(&root), none).is_err());
            assert!(validate_workspace(&format!(r"{inside_s}\..\.."), std::slice::from_ref(&root), none).is_err());
            assert!(validate_workspace(r"C:\", std::slice::from_ref(&root), none).is_err());
        }
        std::fs::remove_dir_all(inside).ok();
    }

    #[test]
    fn cache_key_depends_on_inputs() {
        let base: CreateRequest = serde_json::from_value(json!({"agent":"claude","prompt":"hi"})).unwrap();
        let m = Resolved { id: "claude".into(), provider: "claude".into(), cli_model: None };
        let haiku = Resolved { id: "haiku".into(), provider: "claude".into(), cli_model: Some("haiku".into()) };
        let mut other = base.clone();
        other.prompt = "hello".into();
        assert_eq!(cache_key(&base, &m, "text"), cache_key(&base, &m, "text"));
        assert_ne!(cache_key(&base, &m, "text"), cache_key(&other, &m, "text"));
        assert_ne!(cache_key(&base, &m, "text"), cache_key(&base, &m, "lean"));
        assert_ne!(cache_key(&base, &m, "text"), cache_key(&base, &haiku, "text"));
    }
}
