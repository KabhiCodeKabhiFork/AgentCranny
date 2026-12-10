//! Identity and API key administration.
//!
//!   GET  /v1/me                         who am I, my policy and my usage
//!   GET  /v1/admin/keys                 list keys                       (admin)
//!   POST /v1/admin/keys                 create a key (shown once)       (admin)
//!   POST /v1/admin/keys/{id}/revoke     revoke                          (admin)
//!   GET  /v1/admin/policies             policies from the config        (admin)

use super::{require, ApiError, AppState};
use crate::auth::{new_key, valid_user_name, Principal};
use crate::model::{CreateKey, CreatedKey, KeyRecord};
use axum::extract::{Extension, Path, State};
use axum::http::StatusCode;
use axum::Json;
use chrono::{Duration, Utc};
use serde_json::{json, Value};

#[utoipa::path(get, path = "/v1/me", tag = "keys",
    responses((status = 200, description = "Caller identity, policy and usage against it", body = Object)),
    security(("bearer" = [])))]
pub async fn me(State(s): State<AppState>, Extension(who): Extension<Principal>) -> Json<Value> {
    Json(json!({
        "user": who.user,
        "key_id": who.key_id,
        "policy": who.policy_name,
        "limits": *who.policy,
        "usage": s.usage.user_snapshot(s.store.as_ref(), &who).await,
    }))
}

#[utoipa::path(get, path = "/v1/admin/keys", tag = "keys",
    responses((status = 200, body = [KeyRecord])), security(("bearer" = [])))]
pub async fn list_keys(State(s): State<AppState>, Extension(who): Extension<Principal>) -> Result<Json<Vec<KeyRecord>>, ApiError> {
    require(&who, "admin")?;
    Ok(Json(s.store.list_keys().await?))
}

#[utoipa::path(post, path = "/v1/admin/keys", tag = "keys", request_body = CreateKey,
    responses((status = 201, description = "Key created; `key` is shown only in this response", body = CreatedKey),
              (status = 400, body = crate::model::ErrorBody)),
    security(("bearer" = [])))]
pub async fn create_key(
    State(s): State<AppState>,
    Extension(who): Extension<Principal>,
    Json(body): Json<CreateKey>,
) -> Result<(StatusCode, Json<CreatedKey>), ApiError> {
    require(&who, "admin")?;
    let created = issue_key(&s, &body).await?;
    tracing::info!(key_id = %created.record.id, user = %created.record.user_name, policy = %created.record.policy, "API key created");
    Ok((StatusCode::CREATED, Json(created)))
}

pub async fn issue_key(s: &AppState, body: &CreateKey) -> Result<CreatedKey, ApiError> {
    let user = body.user.trim();
    if !valid_user_name(user) {
        return Err(ApiError::bad_request("invalid_user", "user must be 1-64 characters: letters, digits, - _ . @"));
    }
    let policy = body.policy.clone().unwrap_or_else(|| "member".into());
    if !s.auth.policies().contains_key(&policy) {
        return Err(ApiError::bad_request(
            "unknown_policy",
            format!("unknown policy '{policy}' (defined: {})", s.auth.policies().keys().cloned().collect::<Vec<_>>().join(", ")),
        ));
    }
    let expires = body.expires_in_days.map(|d| Utc::now() + Duration::days(d.min(3650) as i64));
    let (key, record, hash) = new_key(user, &policy, expires);
    s.store.insert_key(&record, &hash).await?;
    Ok(CreatedKey { key, record })
}

#[utoipa::path(post, path = "/v1/admin/keys/{id}/revoke", tag = "keys",
    params(("id" = String, Path, description = "Key id")),
    responses((status = 200, body = Object), (status = 404, body = crate::model::ErrorBody)),
    security(("bearer" = [])))]
pub async fn revoke_key(
    State(s): State<AppState>,
    Extension(who): Extension<Principal>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    require(&who, "admin")?;
    if !s.store.revoke_key(&id, Utc::now()).await? {
        return Err(ApiError::not_found("no active key with that id"));
    }
    tracing::info!(key_id = %id, "API key revoked");
    Ok(Json(json!({ "id": id, "revoked": true })))
}

#[utoipa::path(get, path = "/v1/admin/policies", tag = "keys",
    responses((status = 200, body = Object)), security(("bearer" = [])))]
pub async fn policies(State(s): State<AppState>, Extension(who): Extension<Principal>) -> Result<Json<Value>, ApiError> {
    require(&who, "admin")?;
    let map: serde_json::Map<String, Value> =
        s.auth.policies().iter().map(|(k, v)| (k.clone(), serde_json::to_value(&**v).unwrap_or(Value::Null))).collect();
    Ok(Json(Value::Object(map)))
}
