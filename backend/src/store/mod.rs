//! Persistence abstraction. The API and worker only see `dyn Store`, so a PostgreSQL
//! implementation can be added alongside `SqliteStore` without touching callers.

mod sqlite;

pub use sqlite::SqliteStore;

use crate::model::{AgentEvent, KeyRecord, ListQuery, RequestRecord, RequestStatus, StatusCounts};
use anyhow::Result;
use async_trait::async_trait;
use chrono::{DateTime, Utc};

/// Fields written when a request reaches a terminal state.
#[derive(Debug, Clone)]
pub struct Finish {
    pub status: RequestStatus,
    pub exit_code: Option<i32>,
    pub error: Option<String>,
    pub result: Option<String>,
    pub finished_at: DateTime<Utc>,
    pub duration_ms: Option<i64>,
    pub metrics: Option<serde_json::Value>,
    pub structured_output: Option<serde_json::Value>,
    pub tokens: Option<i64>,
}

#[async_trait]
pub trait Store: Send + Sync {
    /// `cache_key` marks a cacheable text request (see `find_cached`).
    async fn insert_request(&self, r: &RequestRecord, cache_key: Option<&str>) -> Result<()>;
    async fn get_request(&self, id: &str) -> Result<Option<RequestRecord>>;
    /// Returns (page, number matching the filter). `result` is omitted from list rows.
    async fn list_requests(&self, q: &ListQuery) -> Result<(Vec<RequestRecord>, i64)>;
    /// Counts by status, for one owner or (None) everyone.
    async fn counts(&self, user: Option<&str>) -> Result<StatusCounts>;
    async fn mark_running(&self, id: &str, started_at: DateTime<Utc>) -> Result<()>;
    async fn set_session_id(&self, id: &str, session_id: &str) -> Result<()>;
    async fn finish_request(&self, id: &str, f: &Finish) -> Result<()>;
    async fn insert_event(&self, e: &AgentEvent) -> Result<()>;
    async fn list_events(&self, request_id: &str, after_seq: i64) -> Result<Vec<AgentEvent>>;
    /// Most recent requests that have metrics (list shape + metrics), newest first.
    async fn recent_metrics(&self, limit: i64) -> Result<Vec<RequestRecord>>;
    /// Most recent completed, non-cached request with this cache key created after `since`.
    async fn find_cached(&self, cache_key: &str, since: DateTime<Utc>) -> Result<Option<RequestRecord>>;
    /// Total tokens processed by requests created after `since`.
    async fn tokens_since(&self, since: DateTime<Utc>) -> Result<i64>;
    async fn tokens_since_for_user(&self, user: &str, since: DateTime<Utc>) -> Result<i64>;
    /// Queued + running requests owned by `user`.
    async fn active_for_user(&self, user: &str) -> Result<i64>;
    async fn insert_key(&self, k: &KeyRecord, key_hash: &str) -> Result<()>;
    async fn list_keys(&self) -> Result<Vec<KeyRecord>>;
    async fn find_key(&self, key_hash: &str) -> Result<Option<KeyRecord>>;
    /// Returns false when no such (unrevoked) key exists.
    async fn revoke_key(&self, id: &str, at: DateTime<Utc>) -> Result<bool>;
    async fn touch_key(&self, id: &str, at: DateTime<Utc>) -> Result<()>;
    /// (request id, pid, program) recorded by `agent.started` for requests still marked running.
    async fn interrupted_processes(&self) -> Result<Vec<(String, i64, String)>>;
    /// Mark requests left queued/running by a previous process as failed. Returns count.
    async fn fail_interrupted(&self) -> Result<u64>;
}
