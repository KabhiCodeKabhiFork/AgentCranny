//! Server-Sent Events.
//!
//! `/v1/requests/{id}/events`: replays stored events (after `?after=` or `Last-Event-ID`),
//! then streams live ones. Each message's `data` is an `AgentEvent` JSON and its `id` is the
//! event `seq`. After a terminal event the server sends `event: end` and closes the stream.
//!
//! `/v1/stream`: dashboard feed of request row changes (`data` = `RequestRecord` without result).

use super::{ApiError, AppState};
use crate::hub::HubMessage;
use crate::model::AgentEvent;
use crate::auth::Principal;
use axum::extract::{Extension, Path, Query, State};
use axum::http::HeaderMap;
use axum::response::sse::{Event, KeepAlive, Sse};
use serde::Deserialize;
use std::convert::Infallible;
use tokio::sync::{broadcast::error::RecvError, mpsc};
use tokio_stream::wrappers::ReceiverStream;

type SseStream = Sse<axum::response::sse::KeepAliveStream<ReceiverStream<Result<Event, Infallible>>>>;

#[derive(Debug, Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct EventsQuery {
    /// Only send events with `seq` greater than this (alternative to `Last-Event-ID`).
    pub after: Option<i64>,
}

fn to_sse(e: &AgentEvent) -> Event {
    Event::default().id(e.seq.to_string()).data(serde_json::to_string(e).unwrap_or_default())
}

#[utoipa::path(get, path = "/v1/requests/{id}/events", tag = "requests",
    params(("id" = String, Path, description = "Request id"), EventsQuery,
           ("Last-Event-ID" = Option<String>, Header, description = "Resume after this seq")),
    responses((status = 200, description = "text/event-stream of AgentEvent JSON messages; ends with `event: end`",
               content_type = "text/event-stream", body = AgentEvent),
              (status = 404, body = crate::model::ErrorBody)),
    security(("bearer" = [])))]
pub async fn request_events(
    State(s): State<AppState>,
    Extension(who): Extension<Principal>,
    Path(id): Path<String>,
    Query(q): Query<EventsQuery>,
    headers: HeaderMap,
) -> Result<SseStream, ApiError> {
    super::handlers::visible(&s, &who, &id).await?;
    let after = q
        .after
        .or_else(|| headers.get("last-event-id").and_then(|v| v.to_str().ok()).and_then(|v| v.parse().ok()))
        .unwrap_or(0);

    let (tx, rx) = mpsc::channel::<Result<Event, Infallible>>(64);
    // Subscribe before replaying so nothing emitted in between is missed (dedup by seq).
    let mut live = s.hub.subscribe();
    let store = s.store.clone();

    tokio::spawn(async move {
        let mut last = after;
        // Returns true when the stream should end.
        macro_rules! replay {
            () => {{
                let mut done = false;
                match store.list_events(&id, last).await {
                    Ok(events) => {
                        for e in events {
                            last = e.seq;
                            if tx.send(Ok(to_sse(&e))).await.is_err() { return; }
                            if e.kind.is_terminal() { done = true; break; }
                        }
                    }
                    Err(err) => tracing::error!(error = %err, "event replay failed"),
                }
                done
            }};
        }

        let mut finished = replay!();
        if !finished {
            // Already terminal but the client has seen everything (e.g. reconnect after the end).
            finished = matches!(store.get_request(&id).await, Ok(Some(r)) if r.status.is_terminal())
                && store.list_events(&id, last).await.map(|v| v.is_empty()).unwrap_or(true);
        }
        while !finished {
            tokio::select! {
                _ = tx.closed() => return,
                msg = live.recv() => match msg {
                    Ok(HubMessage::Event(e)) if e.request_id == id && e.seq > last => {
                        last = e.seq;
                        if tx.send(Ok(to_sse(&e))).await.is_err() { return; }
                        finished = e.kind.is_terminal();
                    }
                    Ok(_) => {}
                    Err(RecvError::Lagged(_)) => finished = replay!(),
                    Err(RecvError::Closed) => return,
                }
            }
        }
        let _ = tx.send(Ok(Event::default().event("end").data("{}"))).await;
    });

    Ok(Sse::new(ReceiverStream::new(rx)).keep_alive(KeepAlive::default()))
}

/// Dashboard feed. Sends `event: resync` if the subscriber lagged and should refetch.
/// Callers without `requests:read:all` only see their own requests.
pub async fn dashboard_stream(State(s): State<AppState>, Extension(who): Extension<Principal>) -> SseStream {
    let (tx, rx) = mpsc::channel::<Result<Event, Infallible>>(64);
    let mut live = s.hub.subscribe();
    tokio::spawn(async move {
        let _ = tx.send(Ok(Event::default().event("ready").data("{}"))).await;
        loop {
            tokio::select! {
                _ = tx.closed() => return,
                msg = live.recv() => {
                    let ev = match msg {
                        Ok(HubMessage::Request(r)) if who.can_see(r.user_name.as_deref()) => Event::default().data(serde_json::to_string(&r).unwrap_or_default()),
                        Ok(HubMessage::Request(_)) => continue,
                        Ok(HubMessage::Event(_)) => continue,
                        Err(RecvError::Lagged(_)) => Event::default().event("resync").data("{}"),
                        Err(RecvError::Closed) => return,
                    };
                    if tx.send(Ok(ev)).await.is_err() { return; }
                }
            }
        }
    });
    Sse::new(ReceiverStream::new(rx)).keep_alive(KeepAlive::default())
}
