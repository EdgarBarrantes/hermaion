//! `/api/events`: one JSON object per text frame, flushed at most every 50 ms.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use axum::extract::State;
use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::response::Response;
use tokio::time::{Instant, timeout};

use super::AppState;
use crate::events::{Event, RecvError, Subscription};

const BATCH: Duration = Duration::from_millis(50);
/// A batch this large goes out without waiting for the 50 ms.
const BATCH_BYTES: usize = 1 << 20;
/// How long a subscriber may take to accept one event.
const SEND_TIMEOUT: Duration = Duration::from_secs(5);
/// Open connections at once.
const MAX_SUBSCRIBERS: usize = 32;
/// Close code: events were lost, reload and reconnect.
const FELL_BEHIND: u16 = 4008;
/// Close code: every place is taken.
const TOO_MANY: u16 = 4009;

static OPEN: AtomicUsize = AtomicUsize::new(0);

struct Place;

impl Place {
    fn take() -> Option<Place> {
        OPEN.try_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
            (n < MAX_SUBSCRIBERS).then_some(n + 1)
        })
        .ok()
        .map(|_| Place)
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        OPEN.fetch_sub(1, Ordering::Relaxed);
    }
}

pub async fn events(State(app): State<AppState>, ws: WebSocketUpgrade) -> Response {
    // Nothing is expected from the subscriber.
    let ws = ws.max_message_size(4096);
    let Some(place) = Place::take() else {
        // A page cannot see the status of a refused handshake, only the code of a close.
        return ws.on_upgrade(|socket| {
            close(
                socket,
                Some(CloseFrame {
                    code: TOO_MANY,
                    reason: "too many subscribers".into(),
                }),
            )
        });
    };
    let events = app.events.subscribe();
    ws.on_upgrade(move |socket| async move {
        feed(socket, events).await;
        drop(place);
    })
}

/// Events waiting for the next flush; updates to one flow collapse into its latest state.
#[derive(Default)]
struct Batch {
    events: Vec<Arc<Event>>,
    bytes: usize,
    flows: HashMap<u64, usize>,
    /// Flows whose `ws.more` is already in the batch.
    more: HashSet<u64>,
}

impl Batch {
    fn push(&mut self, event: Arc<Event>) {
        match &*event {
            Event::FlowNew { flow } => {
                self.flows.insert(flow.id, self.events.len());
            }
            Event::FlowUpdate { flow } => {
                if let Some(&at) = self.flows.get(&flow.id) {
                    self.bytes = (self.bytes + event.cost()).saturating_sub(self.events[at].cost());
                    self.events[at] = match &*self.events[at] {
                        Event::FlowNew { .. } => Arc::new(Event::FlowNew { flow: flow.clone() }),
                        _ => event.clone(),
                    };
                    return;
                }
                self.flows.insert(flow.id, self.events.len());
            }
            Event::FlowsCleared => self.flows.clear(),
            Event::WsMore { flow_id } if !self.more.insert(*flow_id) => return,
            // Not `InterceptChanged`: a missing number means a lost step to the subscriber.
            _ => {}
        }
        self.bytes += event.cost();
        self.events.push(event);
    }
}

/// Whether the subscriber took it in time.
async fn send(socket: &mut WebSocket, message: Message) -> bool {
    matches!(
        timeout(SEND_TIMEOUT, socket.send(message)).await,
        Ok(Ok(()))
    )
}

async fn feed(mut socket: WebSocket, mut events: Subscription) {
    let mut batch = Batch::default();
    let mut due = Instant::now();
    let close = loop {
        tokio::select! {
            event = events.recv() => match event {
                Ok(e) => {
                    if batch.events.is_empty() {
                        due = Instant::now() + BATCH;
                    }
                    batch.push(e);
                }
                Err(RecvError::Lagged) => break Some(CloseFrame {
                    code: FELL_BEHIND,
                    reason: "events were lost: reload".into(),
                }),
                Err(RecvError::Closed) => break None,
            },
            () = tokio::time::sleep_until(due), if !batch.events.is_empty() => {
                if !flush(&mut socket, &mut batch).await {
                    return;
                }
            }
            message = socket.recv() => match message {
                Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break None,
                _ => {}
            },
        }
        if batch.bytes >= BATCH_BYTES && !flush(&mut socket, &mut batch).await {
            return;
        }
    };
    self::close(socket, close).await;
}

/// Say why, and give the subscriber a moment to answer: ending the connection on something it
/// has just sent could overtake the reason.
async fn close(mut socket: WebSocket, why: Option<CloseFrame>) {
    let _ = timeout(Duration::from_secs(1), async {
        if socket.send(Message::Close(why)).await.is_ok() {
            while let Some(Ok(_)) = socket.recv().await {}
        }
    })
    .await;
}

/// False when the subscriber is gone or too slow; dropping the socket disconnects it.
async fn flush(socket: &mut WebSocket, batch: &mut Batch) -> bool {
    for e in std::mem::take(batch).events {
        let Ok(json) = serde_json::to_string(&*e) else {
            continue;
        };
        if !send(socket, Message::Text(json.into())).await {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Flow;

    #[test]
    fn a_batch_collapses_what_repeats() {
        let mut b = Batch::default();
        let flow = |id, status| Flow {
            id,
            status,
            ..Default::default()
        };
        b.push(Arc::new(Event::FlowNew {
            flow: flow(1, None),
        }));
        b.push(Arc::new(Event::WsMore { flow_id: 1 }));
        b.push(Arc::new(Event::FlowUpdate {
            flow: flow(1, Some(200)),
        }));
        b.push(Arc::new(Event::WsMore { flow_id: 1 }));
        assert_eq!(b.events.len(), 2);
        assert!(matches!(&*b.events[0], Event::FlowNew { flow } if flow.status == Some(200)));
    }
}
