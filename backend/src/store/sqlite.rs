use super::{Finish, Store};
use crate::config::Database;
use crate::model::{AgentEvent, EventKind, KeyRecord, ListQuery, RequestRecord, RequestStatus, StatusCounts};
use anyhow::{Context, Result};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde_json::Value;
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteRow, SqliteSynchronous};
use sqlx::{QueryBuilder, Row, Sqlite, SqlitePool};
use std::str::FromStr;
use std::time::Duration;

pub struct SqliteStore {
    pool: SqlitePool,
}

impl SqliteStore {
    pub async fn connect(db: &Database) -> Result<Self> {
        let base = match db {
            Database::Url(url) => SqliteConnectOptions::from_str(url).with_context(|| format!("invalid database url {url}"))?,
            Database::File(path) => SqliteConnectOptions::new().filename(path),
        };
        let opts = base
            .create_if_missing(true)
            .journal_mode(SqliteJournalMode::Wal)
            .synchronous(SqliteSynchronous::Normal)
            .foreign_keys(true)
            .busy_timeout(Duration::from_secs(5));
        let pool = SqlitePoolOptions::new().max_connections(4).connect_with(opts).await?;
        sqlx::migrate!("./migrations").run(&pool).await.context("running migrations")?;
        Ok(Self { pool })
    }
}

const BASE_COLS: &str = "id, application, agent, prompt, workspace, model, profile, status, session_id, exit_code, \
     error, payload, created_at, started_at, finished_at, duration_ms, tokens, cached_from, user_name, api_key_id";
/// Full row.
fn request_cols() -> String {
    format!("{BASE_COLS}, result, structured_output, metrics")
}
/// List rows: large columns omitted.
fn list_cols() -> String {
    format!("{BASE_COLS}, NULL AS result, NULL AS structured_output, NULL AS metrics")
}
/// List rows plus metrics (for the metrics endpoint).
fn list_cols_with_metrics() -> String {
    format!("{BASE_COLS}, NULL AS result, NULL AS structured_output, metrics")
}

fn ts(d: DateTime<Utc>) -> String {
    d.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

fn parse_ts(s: Option<String>) -> Option<DateTime<Utc>> {
    s.and_then(|s| DateTime::parse_from_rfc3339(&s).ok()).map(|d| d.with_timezone(&Utc))
}

fn row_to_request(row: &SqliteRow) -> Result<RequestRecord> {
    let status: String = row.try_get("status")?;
    let payload: String = row.try_get("payload")?;
    Ok(RequestRecord {
        id: row.try_get("id")?,
        application: row.try_get("application")?,
        agent: row.try_get("agent")?,
        prompt: row.try_get("prompt")?,
        workspace: row.try_get("workspace")?,
        model: row.try_get("model")?,
        profile: row.try_get("profile")?,
        status: RequestStatus::parse(&status).unwrap_or(RequestStatus::Failed),
        session_id: row.try_get("session_id")?,
        exit_code: row.try_get("exit_code")?,
        error: row.try_get("error")?,
        result: row.try_get("result")?,
        structured_output: row
            .try_get::<Option<String>, _>("structured_output")?
            .and_then(|m| serde_json::from_str(&m).ok()),
        tokens: row.try_get("tokens")?,
        cached_from: row.try_get("cached_from")?,
        payload: serde_json::from_str(&payload).unwrap_or(Value::Null),
        created_at: parse_ts(row.try_get("created_at")?).unwrap_or_else(Utc::now),
        started_at: parse_ts(row.try_get("started_at")?),
        finished_at: parse_ts(row.try_get("finished_at")?),
        duration_ms: row.try_get("duration_ms")?,
        metrics: row
            .try_get::<Option<String>, _>("metrics")?
            .and_then(|m| serde_json::from_str(&m).ok()),
        user_name: row.try_get("user_name")?,
        api_key_id: row.try_get("api_key_id")?,
    })
}

fn row_to_key(row: &SqliteRow) -> Result<KeyRecord> {
    Ok(KeyRecord {
        id: row.try_get("id")?,
        user_name: row.try_get("user_name")?,
        policy: row.try_get("policy")?,
        prefix: row.try_get("prefix")?,
        created_at: parse_ts(row.try_get("created_at")?).unwrap_or_else(Utc::now),
        last_used_at: parse_ts(row.try_get("last_used_at")?),
        expires_at: parse_ts(row.try_get("expires_at")?),
        revoked_at: parse_ts(row.try_get("revoked_at")?),
    })
}

const KEY_COLS: &str = "id, user_name, policy, prefix, created_at, last_used_at, expires_at, revoked_at";

fn push_filters(qb: &mut QueryBuilder<'_, Sqlite>, q: &ListQuery) {
    qb.push(" WHERE 1=1");
    if let Some(s) = q.status.as_deref().filter(|s| !s.is_empty()) {
        qb.push(" AND status = ").push_bind(s.to_string());
    }
    if let Some(a) = q.agent.as_deref().filter(|s| !s.is_empty()) {
        qb.push(" AND agent = ").push_bind(a.to_string());
    }
    if let Some(u) = q.user.as_deref().filter(|s| !s.is_empty()) {
        qb.push(" AND user_name = ").push_bind(u.to_string());
    }
    if let Some(term) = q.q.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let escaped = term.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_");
        let like = format!("%{}%", escaped.to_lowercase());
        qb.push(" AND (");
        for (i, col) in ["prompt", "application", "workspace", "id"].iter().enumerate() {
            if i > 0 {
                qb.push(" OR ");
            }
            qb.push(format!("LOWER({col}) LIKE ")).push_bind(like.clone()).push(" ESCAPE '\\'");
        }
        qb.push(")");
    }
}

#[async_trait]
impl Store for SqliteStore {
    async fn insert_request(&self, r: &RequestRecord, cache_key: Option<&str>) -> Result<()> {
        sqlx::query(&format!(
            "INSERT INTO requests ({}, cache_key) VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)",
            request_cols()
        ))
        .bind(&r.id)
        .bind(&r.application)
        .bind(&r.agent)
        .bind(&r.prompt)
        .bind(&r.workspace)
        .bind(&r.model)
        .bind(&r.profile)
        .bind(r.status.as_str())
        .bind(&r.session_id)
        .bind(r.exit_code)
        .bind(&r.error)
        .bind(r.payload.to_string())
        .bind(ts(r.created_at))
        .bind(r.started_at.map(ts))
        .bind(r.finished_at.map(ts))
        .bind(r.duration_ms)
        .bind(r.tokens)
        .bind(&r.cached_from)
        .bind(&r.user_name)
        .bind(&r.api_key_id)
        .bind(&r.result)
        .bind(r.structured_output.as_ref().map(Value::to_string))
        .bind(r.metrics.as_ref().map(Value::to_string))
        .bind(cache_key)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn get_request(&self, id: &str) -> Result<Option<RequestRecord>> {
        let row = sqlx::query(&format!("SELECT {} FROM requests WHERE id = ?", request_cols()))
            .bind(id)
            .fetch_optional(&self.pool)
            .await?;
        row.as_ref().map(row_to_request).transpose()
    }

    async fn list_requests(&self, q: &ListQuery) -> Result<(Vec<RequestRecord>, i64)> {
        let limit = q.limit.unwrap_or(50).clamp(1, 500);
        let offset = q.offset.unwrap_or(0).max(0);

        let mut qb = QueryBuilder::<Sqlite>::new(format!("SELECT {} FROM requests", list_cols()));
        push_filters(&mut qb, q);
        qb.push(" ORDER BY created_at DESC LIMIT ").push_bind(limit).push(" OFFSET ").push_bind(offset);
        let rows = qb.build().fetch_all(&self.pool).await?;
        let list = rows.iter().map(row_to_request).collect::<Result<Vec<_>>>()?;

        let mut cqb = QueryBuilder::<Sqlite>::new("SELECT COUNT(*) AS n FROM requests");
        push_filters(&mut cqb, q);
        let matched: i64 = cqb.build().fetch_one(&self.pool).await?.try_get("n")?;
        Ok((list, matched))
    }

    async fn counts(&self, user: Option<&str>) -> Result<StatusCounts> {
        let rows = match user {
            Some(u) => sqlx::query("SELECT status, COUNT(*) AS n FROM requests WHERE user_name = ? GROUP BY status").bind(u),
            None => sqlx::query("SELECT status, COUNT(*) AS n FROM requests GROUP BY status"),
        }
        .fetch_all(&self.pool)
        .await?;
        let mut c = StatusCounts::default();
        for row in rows {
            let status: String = row.try_get("status")?;
            let n: i64 = row.try_get("n")?;
            c.total += n;
            match RequestStatus::parse(&status) {
                Some(RequestStatus::Queued) => c.queued = n,
                Some(RequestStatus::Running) => c.running = n,
                Some(RequestStatus::Completed) => c.completed = n,
                Some(RequestStatus::Failed) => c.failed = n,
                Some(RequestStatus::Cancelled) => c.cancelled = n,
                None => {}
            }
        }
        Ok(c)
    }

    async fn mark_running(&self, id: &str, started_at: DateTime<Utc>) -> Result<()> {
        sqlx::query("UPDATE requests SET status = 'running', started_at = ? WHERE id = ?")
            .bind(ts(started_at))
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    async fn set_session_id(&self, id: &str, session_id: &str) -> Result<()> {
        sqlx::query("UPDATE requests SET session_id = ? WHERE id = ?")
            .bind(session_id)
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    async fn finish_request(&self, id: &str, f: &Finish) -> Result<()> {
        sqlx::query(
            "UPDATE requests SET status = ?, exit_code = ?, error = ?, result = ?, finished_at = ?, duration_ms = ?, \
             metrics = ?, structured_output = ?, tokens = ? WHERE id = ?",
        )
        .bind(f.status.as_str())
        .bind(f.exit_code)
        .bind(&f.error)
        .bind(&f.result)
        .bind(ts(f.finished_at))
        .bind(f.duration_ms)
        .bind(f.metrics.as_ref().map(Value::to_string))
        .bind(f.structured_output.as_ref().map(Value::to_string))
        .bind(f.tokens)
        .bind(id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn insert_event(&self, e: &AgentEvent) -> Result<()> {
        sqlx::query("INSERT INTO events (request_id, seq, kind, ts, data, raw) VALUES (?,?,?,?,?,?)")
            .bind(&e.request_id)
            .bind(e.seq)
            .bind(e.kind.as_str())
            .bind(ts(e.timestamp))
            .bind(e.data.to_string())
            .bind(e.raw.as_ref().map(Value::to_string))
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    async fn list_events(&self, request_id: &str, after_seq: i64) -> Result<Vec<AgentEvent>> {
        let rows = sqlx::query(
            "SELECT request_id, seq, kind, ts, data, raw FROM events WHERE request_id = ? AND seq > ? ORDER BY seq",
        )
        .bind(request_id)
        .bind(after_seq)
        .fetch_all(&self.pool)
        .await?;
        rows.iter()
            .map(|row| {
                let kind: String = row.try_get("kind")?;
                let data: String = row.try_get("data")?;
                let raw: Option<String> = row.try_get("raw")?;
                Ok(AgentEvent {
                    request_id: row.try_get("request_id")?,
                    seq: row.try_get("seq")?,
                    kind: EventKind::parse(&kind).unwrap_or(EventKind::ProviderEvent),
                    timestamp: parse_ts(row.try_get("ts")?).unwrap_or_else(Utc::now),
                    data: serde_json::from_str(&data).unwrap_or(Value::Null),
                    raw: raw.and_then(|r| serde_json::from_str(&r).ok()),
                })
            })
            .collect()
    }

    async fn recent_metrics(&self, limit: i64) -> Result<Vec<RequestRecord>> {
        let rows = sqlx::query(&format!(
            "SELECT {} FROM requests WHERE metrics IS NOT NULL ORDER BY created_at DESC LIMIT ?",
            list_cols_with_metrics()
        ))
        .bind(limit)
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(row_to_request).collect()
    }

    async fn find_cached(&self, cache_key: &str, since: DateTime<Utc>) -> Result<Option<RequestRecord>> {
        let row = sqlx::query(&format!(
            "SELECT {} FROM requests WHERE cache_key = ? AND status = 'completed' AND cached_from IS NULL \
             AND created_at >= ? ORDER BY created_at DESC LIMIT 1",
            request_cols()
        ))
        .bind(cache_key)
        .bind(ts(since))
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(row_to_request).transpose()
    }

    async fn tokens_since(&self, since: DateTime<Utc>) -> Result<i64> {
        let n: Option<i64> = sqlx::query_scalar("SELECT SUM(tokens) FROM requests WHERE created_at >= ?")
            .bind(ts(since))
            .fetch_one(&self.pool)
            .await?;
        Ok(n.unwrap_or(0))
    }

    async fn tokens_since_for_user(&self, user: &str, since: DateTime<Utc>) -> Result<i64> {
        let n: Option<i64> = sqlx::query_scalar("SELECT SUM(tokens) FROM requests WHERE user_name = ? AND created_at >= ?")
            .bind(user)
            .bind(ts(since))
            .fetch_one(&self.pool)
            .await?;
        Ok(n.unwrap_or(0))
    }

    async fn active_for_user(&self, user: &str) -> Result<i64> {
        let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM requests WHERE user_name = ? AND status IN ('queued','running')")
            .bind(user)
            .fetch_one(&self.pool)
            .await?;
        Ok(n)
    }

    async fn insert_key(&self, k: &KeyRecord, key_hash: &str) -> Result<()> {
        sqlx::query(&format!("INSERT INTO api_keys ({KEY_COLS}, key_hash) VALUES (?,?,?,?,?,?,?,?,?)"))
            .bind(&k.id)
            .bind(&k.user_name)
            .bind(&k.policy)
            .bind(&k.prefix)
            .bind(ts(k.created_at))
            .bind(k.last_used_at.map(ts))
            .bind(k.expires_at.map(ts))
            .bind(k.revoked_at.map(ts))
            .bind(key_hash)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    async fn list_keys(&self) -> Result<Vec<KeyRecord>> {
        let rows = sqlx::query(&format!("SELECT {KEY_COLS} FROM api_keys ORDER BY created_at DESC"))
            .fetch_all(&self.pool)
            .await?;
        rows.iter().map(row_to_key).collect()
    }

    async fn find_key(&self, key_hash: &str) -> Result<Option<KeyRecord>> {
        let row = sqlx::query(&format!("SELECT {KEY_COLS} FROM api_keys WHERE key_hash = ?"))
            .bind(key_hash)
            .fetch_optional(&self.pool)
            .await?;
        row.as_ref().map(row_to_key).transpose()
    }

    async fn revoke_key(&self, id: &str, at: DateTime<Utc>) -> Result<bool> {
        let r = sqlx::query("UPDATE api_keys SET revoked_at = ? WHERE id = ? AND revoked_at IS NULL")
            .bind(ts(at))
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(r.rows_affected() > 0)
    }

    async fn touch_key(&self, id: &str, at: DateTime<Utc>) -> Result<()> {
        sqlx::query("UPDATE api_keys SET last_used_at = ? WHERE id = ?").bind(ts(at)).bind(id).execute(&self.pool).await?;
        Ok(())
    }

    async fn interrupted_processes(&self) -> Result<Vec<(String, i64, String)>> {
        let rows = sqlx::query(
            "SELECT e.request_id, e.data FROM events e JOIN requests r ON r.id = e.request_id \
             WHERE r.status = 'running' AND e.kind = 'agent.started'",
        )
        .fetch_all(&self.pool)
        .await?;
        let mut out = vec![];
        for row in rows {
            let id: String = row.try_get("request_id")?;
            let data: String = row.try_get("data")?;
            let v: Value = serde_json::from_str(&data).unwrap_or(Value::Null);
            if let (Some(pid), Some(prog)) = (v.get("pid").and_then(Value::as_i64), v.get("program").and_then(Value::as_str)) {
                out.push((id, pid, prog.to_string()));
            }
        }
        Ok(out)
    }

    async fn fail_interrupted(&self) -> Result<u64> {
        let now = ts(Utc::now());
        let mut tx = self.pool.begin().await?;
        let ids: Vec<String> = sqlx::query_scalar("SELECT id FROM requests WHERE status IN ('queued','running')")
            .fetch_all(&mut *tx)
            .await?;
        for id in &ids {
            let msg = "agentCranny restarted before this request finished";
            sqlx::query(
                "UPDATE requests SET status = 'failed', error = ?, finished_at = ? WHERE id = ?",
            )
            .bind(msg)
            .bind(&now)
            .bind(id)
            .execute(&mut *tx)
            .await?;
            sqlx::query(
                "INSERT INTO events (request_id, seq, kind, ts, data) \
                 SELECT ?, COALESCE(MAX(seq), 0) + 1, 'agent.failed', ?, ? FROM events WHERE request_id = ?",
            )
            .bind(id)
            .bind(&now)
            .bind(serde_json::json!({ "error": msg, "reason": "interrupted" }).to_string())
            .bind(id)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(ids.len() as u64)
    }
}
