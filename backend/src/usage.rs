//! Usage guardrails checked before a request is accepted:
//!  - an optional gateway-wide token budget over a rolling window;
//!  - the caller's policy: token budget per window and queued+running request cap per user.
//!  - the provider's own rate-limit signal: once a provider rejects a run, new requests for it
//!    are refused until the reported reset time (`respect_provider_rate_limits`).
//!
//! Per-request token caps are enforced by the worker while the agent runs.

use crate::auth::Principal;
use crate::config::UsageConfig;
use crate::store::Store;
use chrono::{DateTime, Duration, Utc};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Mutex;

/// Cool-down when a provider rate limits us without saying when the limit resets.
const DEFAULT_COOLDOWN_SECS: i64 = 900;

pub struct UsageGuard {
    cfg: UsageConfig,
    /// Last rate-limit state reported by each provider (claude | codex).
    limits: Mutex<HashMap<String, ProviderLimit>>,
}

#[derive(Debug, Clone, Default)]
struct ProviderLimit {
    /// allowed | allowed_warning | rejected
    status: Option<String>,
    window: Option<String>,
    cooling_until: Option<DateTime<Utc>>,
    reason: Option<String>,
}

pub enum Refusal {
    BudgetExceeded { used: i64, limit: u64, window_hours: u64 },
    UserBudgetExceeded { user: String, used: i64, limit: u64, window_hours: u64 },
    UserConcurrency { user: String, active: i64, limit: usize },
    ProviderRateLimited { provider: String, until: DateTime<Utc>, reason: String },
}

impl UsageGuard {
    pub fn new(cfg: UsageConfig) -> Self {
        Self { cfg, limits: Mutex::new(HashMap::new()) }
    }

    pub async fn check(&self, store: &dyn Store, p: &Principal, provider: &str) -> anyhow::Result<Result<(), Refusal>> {
        let wh = self.cfg.window_hours;
        if self.cfg.respect_provider_rate_limits {
            if let Some((until, reason)) = self.cooling(provider) {
                return Ok(Err(Refusal::ProviderRateLimited { provider: provider.into(), until, reason }));
            }
        }
        if let Some(limit) = self.cfg.max_tokens_per_window {
            let used = store.tokens_since(self.window_start()).await?;
            if used as u64 >= limit {
                return Ok(Err(Refusal::BudgetExceeded { used, limit, window_hours: wh }));
            }
        }
        if let Some(limit) = p.policy.max_tokens_per_window {
            let used = store.tokens_since_for_user(&p.user, self.window_start()).await?;
            if used as u64 >= limit {
                return Ok(Err(Refusal::UserBudgetExceeded { user: p.user.clone(), used, limit, window_hours: wh }));
            }
        }
        if let Some(limit) = p.policy.max_concurrent {
            let active = store.active_for_user(&p.user).await?;
            if active as usize >= limit {
                return Ok(Err(Refusal::UserConcurrency { user: p.user.clone(), active, limit }));
            }
        }
        Ok(Ok(()))
    }

    /// Provider rate-limit signal observed during a run.
    pub fn observe_limit(&self, provider: &str, status: &str, resets_at: Option<i64>, window: Option<String>) {
        let now = Utc::now();
        let mut limits = self.limits.lock().unwrap();
        let l = limits.entry(provider.to_string()).or_default();
        l.status = Some(status.to_string());
        l.window = window.clone();
        if status == "rejected" {
            let until = resets_at
                .and_then(|t| DateTime::<Utc>::from_timestamp(t, 0))
                .filter(|t| *t > now)
                .unwrap_or_else(|| now + Duration::seconds(DEFAULT_COOLDOWN_SECS));
            l.cooling_until = Some(until);
            l.reason = Some(format!("{provider} reported its {} limit reached", window.as_deref().unwrap_or("usage")));
            tracing::warn!(provider, until = %until, "provider rate limited; refusing new requests until reset");
        }
    }

    /// Rate limit inferred from an error message (no reset time known).
    pub fn mark_rate_limited(&self, provider: &str, reason: &str) {
        let mut limits = self.limits.lock().unwrap();
        let l = limits.entry(provider.to_string()).or_default();
        if l.cooling_until.map(|t| t <= Utc::now()).unwrap_or(true) {
            l.cooling_until = Some(Utc::now() + Duration::seconds(DEFAULT_COOLDOWN_SECS));
            l.reason = Some(reason.to_string());
        }
    }

    fn cooling(&self, provider: &str) -> Option<(DateTime<Utc>, String)> {
        let limits = self.limits.lock().unwrap();
        let l = limits.get(provider)?;
        let until = l.cooling_until.filter(|t| *t > Utc::now())?;
        Some((until, l.reason.clone().unwrap_or_else(|| format!("{provider} is rate limited"))))
    }

    pub fn window_start(&self) -> DateTime<Utc> {
        Utc::now() - Duration::hours(self.cfg.window_hours as i64)
    }

    pub async fn snapshot(&self, store: &dyn Store) -> Value {
        let used = store.tokens_since(self.window_start()).await.unwrap_or(0);
        json!({
            "window_hours": self.cfg.window_hours,
            "tokens_in_window": used,
            "max_tokens_per_window": self.cfg.max_tokens_per_window,
            "window_used_pct": self.cfg.max_tokens_per_window.map(|l| ((used as f64 / l as f64) * 1000.0).round() / 10.0),
            "max_tokens_per_request": self.cfg.max_tokens_per_request,
            "providers": self.providers_snapshot(),
        })
    }

    fn providers_snapshot(&self) -> Value {
        let now = Utc::now();
        let limits = self.limits.lock().unwrap();
        let mut out = serde_json::Map::new();
        for (provider, l) in limits.iter() {
            let cooling = l.cooling_until.filter(|t| *t > now);
            out.insert(
                provider.clone(),
                json!({
                    "limit_status": l.status,
                    "limit_window": l.window,
                    "cooling_until": cooling,
                    "cooling_reason": cooling.and(l.reason.clone()),
                }),
            );
        }
        Value::Object(out)
    }

    /// Usage of one caller against their policy (for `GET /v1/me`).
    pub async fn user_snapshot(&self, store: &dyn Store, p: &Principal) -> Value {
        let used = store.tokens_since_for_user(&p.user, self.window_start()).await.unwrap_or(0);
        let active = store.active_for_user(&p.user).await.unwrap_or(0);
        json!({
            "window_hours": self.cfg.window_hours,
            "tokens_in_window": used,
            "max_tokens_per_window": p.policy.max_tokens_per_window,
            "active_requests": active,
            "max_concurrent": p.policy.max_concurrent,
            "requests_per_minute": p.policy.requests_per_minute,
        })
    }
}
