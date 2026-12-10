//! Callers and what they may do.
//!
//! Two kinds of credential reach `/v1`:
//!   - the gateway token (`~/.agentcranny/token`): the built-in admin, user `admin`;
//!   - per-person API keys (`ac_key_...`), created with `agentcranny keys create` or
//!     `POST /v1/admin/keys`. Only a SHA-256 hash is stored. Each key names a policy from the
//!     config, which limits models, profiles, workspaces, budgets and endpoints (scopes).

use crate::config::{Config, PolicyConfig};
use crate::model::KeyRecord;
use crate::store::Store;
use chrono::{DateTime, Utc};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Instant;

#[derive(Debug, Clone)]
pub struct Principal {
    pub user: String,
    pub key_id: Option<String>,
    pub policy_name: String,
    pub policy: Arc<PolicyConfig>,
}

impl Principal {
    pub fn has(&self, scope: &str) -> bool {
        self.policy.scopes.iter().any(|s| s == scope || s == "admin")
    }

    /// May read a request owned by `owner`?
    pub fn can_see(&self, owner: Option<&str>) -> bool {
        self.has("requests:read:all") || (self.has("requests:read:own") && owner == Some(self.user.as_str()))
    }

    pub fn profile_allowed(&self, profile: &str) -> bool {
        self.policy.profiles.iter().any(|p| p == profile)
    }

    /// Extra workspace restriction from the policy (empty = only the global roots apply).
    pub fn workspace_roots(&self) -> &[PathBuf] {
        &self.policy.workspace_roots
    }
}

pub enum AuthError {
    Invalid,
    Revoked,
    Expired,
    UnknownPolicy(String),
    Internal(anyhow::Error),
}

pub struct Auth {
    master: String,
    policies: BTreeMap<String, Arc<PolicyConfig>>,
    /// key id -> last time `last_used_at` was written (throttles writes to once a minute).
    touched: Mutex<HashMap<String, Instant>>,
    buckets: Mutex<HashMap<String, Bucket>>,
}

struct Bucket {
    tokens: f64,
    at: Instant,
}

pub const KEY_PREFIX: &str = "ac_key_";

impl Auth {
    pub fn new(cfg: &Config, master: String) -> Arc<Self> {
        Arc::new(Self {
            master,
            policies: cfg.policies.iter().map(|(k, v)| (k.clone(), Arc::new(v.clone()))).collect(),
            touched: Mutex::new(HashMap::new()),
            buckets: Mutex::new(HashMap::new()),
        })
    }

    pub fn policies(&self) -> &BTreeMap<String, Arc<PolicyConfig>> {
        &self.policies
    }

    pub fn master_principal(&self) -> Principal {
        Principal {
            user: "admin".into(),
            key_id: None,
            policy_name: "admin".into(),
            policy: Arc::new(PolicyConfig::admin()),
        }
    }

    pub async fn authenticate(&self, store: &dyn Store, presented: &str) -> Result<Principal, AuthError> {
        if constant_time_eq(presented.as_bytes(), self.master.as_bytes()) {
            return Ok(self.master_principal());
        }
        if !presented.starts_with(KEY_PREFIX) {
            return Err(AuthError::Invalid);
        }
        // The lookup is by hash, so comparing in constant time is unnecessary: an attacker
        // learns nothing about stored keys from timing a hash-indexed lookup.
        let key = store.find_key(&hash_key(presented)).await.map_err(AuthError::Internal)?.ok_or(AuthError::Invalid)?;
        if key.revoked_at.is_some() {
            return Err(AuthError::Revoked);
        }
        if key.expires_at.map(|t| t <= Utc::now()).unwrap_or(false) {
            return Err(AuthError::Expired);
        }
        let policy = self.policies.get(&key.policy).cloned().ok_or_else(|| AuthError::UnknownPolicy(key.policy.clone()))?;
        self.touch(store, &key.id).await;
        Ok(Principal { user: key.user_name, key_id: Some(key.id), policy_name: key.policy, policy })
    }

    async fn touch(&self, store: &dyn Store, id: &str) {
        let due = {
            let mut t = self.touched.lock().unwrap();
            let due = t.get(id).map(|at| at.elapsed().as_secs() >= 60).unwrap_or(true);
            if due {
                t.insert(id.to_string(), Instant::now());
            }
            due
        };
        if due {
            if let Err(e) = store.touch_key(id, Utc::now()).await {
                tracing::warn!(error = %e, "could not update key last_used_at");
            }
        }
    }

    /// Token bucket per caller for request admission: `requests_per_minute` capacity, refilled
    /// continuously. Returns seconds to wait when empty.
    pub fn admit_rate(&self, p: &Principal) -> Result<(), u64> {
        let Some(rpm) = p.policy.requests_per_minute.filter(|r| *r > 0) else { return Ok(()) };
        let cap = rpm as f64;
        let per_sec = cap / 60.0;
        let id = p.key_id.clone().unwrap_or_else(|| p.user.clone());
        let mut b = self.buckets.lock().unwrap();
        let bucket = b.entry(id).or_insert(Bucket { tokens: cap, at: Instant::now() });
        bucket.tokens = (bucket.tokens + bucket.at.elapsed().as_secs_f64() * per_sec).min(cap);
        bucket.at = Instant::now();
        if bucket.tokens >= 1.0 {
            bucket.tokens -= 1.0;
            Ok(())
        } else {
            Err(((1.0 - bucket.tokens) / per_sec).ceil() as u64)
        }
    }
}

/// New key: `ac_key_` + 48 hex chars (192 bits). Returns (key, record, hash).
pub fn new_key(user: &str, policy: &str, expires_at: Option<DateTime<Utc>>) -> (String, KeyRecord, String) {
    use rand::RngCore;
    let mut bytes = [0u8; 24];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    let key = format!("{KEY_PREFIX}{}", hex(&bytes));
    let record = KeyRecord {
        id: format!("key_{}", &uuid::Uuid::new_v4().simple().to_string()[..12]),
        user_name: user.to_string(),
        policy: policy.to_string(),
        prefix: key[..KEY_PREFIX.len() + 6].to_string(),
        created_at: Utc::now(),
        last_used_at: None,
        expires_at,
        revoked_at: None,
    };
    let hash = hash_key(&key);
    (key, record, hash)
}

pub fn hash_key(key: &str) -> String {
    hex(&Sha256::digest(key.as_bytes()))
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

pub fn valid_user_name(u: &str) -> bool {
    !u.is_empty() && u.len() <= 64 && u.chars().all(|c| c.is_ascii_alphanumeric() || "-_.@".contains(c))
}

pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_hash_and_prefix() {
        let (key, rec, hash) = new_key("alice", "member", None);
        assert!(key.starts_with(KEY_PREFIX) && key.len() == KEY_PREFIX.len() + 48);
        assert!(key.starts_with(&rec.prefix));
        assert_eq!(hash, hash_key(&key));
        assert_ne!(hash, hash_key(&new_key("alice", "member", None).0));
    }

    #[test]
    fn scopes_and_visibility() {
        let p = Principal {
            user: "bob".into(),
            key_id: Some("k".into()),
            policy_name: "member".into(),
            policy: Arc::new(PolicyConfig::default()),
        };
        assert!(p.has("requests:write") && !p.has("metrics:read") && !p.has("admin"));
        assert!(p.can_see(Some("bob")) && !p.can_see(Some("alice")) && !p.can_see(None));
        let mut cfg = Config::default();
        cfg.policies.insert("x".into(), PolicyConfig::default());
        let a = Auth::new(&cfg, "m".repeat(20));
        let admin = a.master_principal();
        assert!(admin.has("metrics:read") && admin.can_see(Some("alice")));
    }

    #[test]
    fn token_bucket_limits_bursts() {
        let cfg = Config::default();
        let a = Auth::new(&cfg, "m".repeat(20));
        let p = Principal {
            user: "c".into(),
            key_id: Some("k1".into()),
            policy_name: "x".into(),
            policy: Arc::new(PolicyConfig { requests_per_minute: Some(2), ..Default::default() }),
        };
        assert!(a.admit_rate(&p).is_ok());
        assert!(a.admit_rate(&p).is_ok());
        let wait = a.admit_rate(&p).unwrap_err();
        assert!((1..=30).contains(&wait));
    }
}
