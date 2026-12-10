//! Event hub: persists events to the store, then fans them out to live subscribers.
//! Subscribers that fall behind re-read from the store, so the broadcast buffer can stay small.

use crate::model::{AgentEvent, EventKind, RequestRecord};
use crate::store::Store;
use chrono::Utc;
use serde_json::Value;
use std::sync::Arc;
use tokio::sync::broadcast;

#[derive(Debug, Clone)]
pub enum HubMessage {
    Event(AgentEvent),
    /// A request row changed (status, session id, ...). Carries the list-view shape (no result).
    Request(Box<RequestRecord>),
}

pub struct Hub {
    store: Arc<dyn Store>,
    tx: broadcast::Sender<HubMessage>,
}

/// Largest serialized `raw` payload kept per event; bigger ones are replaced with a preview.
const MAX_RAW_BYTES: usize = 32 * 1024;

impl Hub {
    pub fn new(store: Arc<dyn Store>) -> Arc<Self> {
        let (tx, _) = broadcast::channel(1024);
        Arc::new(Self { store, tx })
    }

    pub fn subscribe(&self) -> broadcast::Receiver<HubMessage> {
        self.tx.subscribe()
    }

    pub fn store(&self) -> &Arc<dyn Store> {
        &self.store
    }

    pub async fn emit(&self, request_id: &str, seq: i64, kind: EventKind, data: Value, raw: Option<Value>) {
        let event = AgentEvent {
            request_id: request_id.to_string(),
            seq,
            kind,
            timestamp: Utc::now(),
            data,
            raw: raw.map(cap_raw),
        };
        if let Err(e) = self.store.insert_event(&event).await {
            tracing::error!(request_id, seq, error = %e, "failed to persist event");
        }
        let _ = self.tx.send(HubMessage::Event(event));
    }

    /// Re-read a request and broadcast its current state to dashboard subscribers.
    pub async fn publish_request(&self, id: &str) {
        match self.store.get_request(id).await {
            Ok(Some(mut r)) => {
                r.result = None;
                let _ = self.tx.send(HubMessage::Request(Box::new(r)));
            }
            Ok(None) => {}
            Err(e) => tracing::error!(request_id = id, error = %e, "failed to load request"),
        }
    }
}

fn cap_raw(raw: Value) -> Value {
    let s = raw.to_string();
    if s.len() <= MAX_RAW_BYTES {
        return raw;
    }
    serde_json::json!({
        "truncated": true,
        "original_bytes": s.len(),
        "preview": truncate_str(&s, 4096),
    })
}

/// Truncate on a char boundary, appending an ellipsis marker when shortened.
pub fn truncate_str(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_string();
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}… [{} more bytes]", &s[..end], s.len() - end)
}
