//! `/api/events`: one JSON object per text frame, flushed at most every 50 ms.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::State;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::response::Response;
use tokio::sync::broadcast::{self, error::RecvError};
use tokio::time::Instant;

use super::AppState;
use crate::events::Event;

const BATCH: Duration = Duration::from_millis(50);

pub async fn events(State(app): State<AppState>, ws: WebSocketUpgrade) -> Response {
    let events = app.events.subscribe();
    ws.on_upgrade(move |socket| feed(socket, events))
}

/// Events waiting for the next flush; updates to one flow collapse into its latest state.
#[derive(Default)]
struct Batch {
    events: Vec<Arc<Event>>,
    flows: HashMap<u64, usize>,
}

impl Batch {
    fn push(&mut self, event: Arc<Event>) {
        match &*event {
            Event::FlowNew { flow } => {
                self.flows.insert(flow.id, self.events.len());
            }
            Event::FlowUpdate { flow } => {
                if let Some(&at) = self.flows.get(&flow.id) {
                    self.events[at] = match &*self.events[at] {
                        Event::FlowNew { .. } => Arc::new(Event::FlowNew { flow: flow.clone() }),
                        _ => event.clone(),
                    };
                    return;
                }
                self.flows.insert(flow.id, self.events.len());
            }
            Event::FlowsCleared => self.flows.clear(),
            _ => {}
        }
        self.events.push(event);
    }
}

async fn feed(mut socket: WebSocket, mut events: broadcast::Receiver<Arc<Event>>) {
    let mut batch = Batch::default();
    let mut due = Instant::now();
    loop {
        tokio::select! {
            event = events.recv() => match event {
                Ok(e) => {
                    if batch.events.is_empty() {
                        due = Instant::now() + BATCH;
                    }
                    batch.push(e);
                }
                // Events were lost: closing makes the UI reconnect and reload.
                Err(RecvError::Lagged(_) | RecvError::Closed) => break,
            },
            () = tokio::time::sleep_until(due), if !batch.events.is_empty() => {
                batch.flows.clear();
                for e in batch.events.drain(..) {
                    let Ok(json) = serde_json::to_string(&*e) else { continue };
                    if socket.send(Message::Text(json.into())).await.is_err() {
                        return;
                    }
                }
            }
            message = socket.recv() => match message {
                Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
                _ => {}
            },
        }
    }
    let _ = socket.send(Message::Close(None)).await;
}
