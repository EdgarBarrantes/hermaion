//! Events pushed to the UI over `/api/events`.
//!
//! Every subscriber has its own queue with a limit in bytes. One that falls behind loses its
//! queue at once and is told so, which ends its connection: it reloads and starts again.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, Weak};

use serde::Serialize;
use tokio::sync::Notify;

use crate::model::{Attack, AttackResult, Flow, InterceptSummary, Storage, WsMessage};

/// Events one subscriber can leave unread, in bytes.
pub const MAX_BEHIND: usize = 4 << 20;
/// Longest text of a flow in an event or a list. Longer ones are cut and end in `…`.
pub const MAX_TEXT: usize = 4096;
/// Payload bytes of a WebSocket message in an event.
pub const WS_PREVIEW: usize = 4096;

#[derive(Debug, Serialize)]
#[serde(tag = "type")]
pub enum Event {
    #[serde(rename = "flow.new")]
    FlowNew { flow: Flow },
    #[serde(rename = "flow.update")]
    FlowUpdate { flow: Flow },
    #[serde(rename = "flows.cleared")]
    FlowsCleared,
    /// `data_b64` holds at most [`WS_PREVIEW`] bytes.
    #[serde(rename = "ws.message")]
    WsMessage { message: WsMessage },
    /// Messages of this flow were stored without an event each.
    #[serde(rename = "ws.more")]
    WsMore { flow_id: u64 },
    #[serde(rename = "intercept.changed")]
    InterceptChanged {
        enabled: bool,
        responses: bool,
        scope_only: bool,
        /// One more than in the event before, always.
        seq: u64,
        queued: usize,
        passed: u64,
        added: Option<InterceptSummary>,
        removed: Vec<u64>,
    },
    #[serde(rename = "intruder.progress")]
    IntruderProgress {
        attack: Attack,
        result: Option<AttackResult>,
    },
    #[serde(rename = "scope.changed")]
    ScopeChanged,
    #[serde(rename = "rules.changed")]
    RulesChanged,
    #[serde(rename = "settings.changed")]
    SettingsChanged,
    /// Extensions were added, turned on or off, or said something: read the list again.
    #[serde(rename = "extensions.changed")]
    ExtensionsChanged,
    /// The project has become full, or is no longer.
    #[serde(rename = "storage.changed")]
    StorageChanged { storage: Storage },
}

fn cut(s: &mut String) {
    cut_to(s, MAX_TEXT);
}

fn cut_to(s: &mut String, max: usize) {
    if s.len() > max {
        s.truncate(s.floor_char_boundary(max - '…'.len_utf8()));
        s.push('…');
        s.shrink_to_fit();
    }
}

/// A flow for lists and events. A page chooses the method, path and type it sends, and each
/// can be as long as a head may be.
pub fn cut_flow(flow: &mut Flow) {
    for s in [
        &mut flow.method,
        &mut flow.host,
        &mut flow.path,
        &mut flow.comment,
    ] {
        cut(s);
    }
    for s in [&mut flow.mime, &mut flow.error].into_iter().flatten() {
        cut(s);
    }
}

fn flow_cost(f: &Flow) -> usize {
    let texts = [&f.method, &f.host, &f.path, &f.comment];
    let options = [&f.mime, &f.error];
    400 + texts.iter().map(|s| s.len()).sum::<usize>()
        + options
            .iter()
            .filter_map(|s| s.as_ref())
            .map(String::len)
            .sum::<usize>()
}

impl Event {
    /// Roughly what it takes in memory, and as JSON.
    pub fn cost(&self) -> usize {
        match self {
            Event::FlowNew { flow } | Event::FlowUpdate { flow } => flow_cost(flow),
            Event::WsMessage { message } => 250 + message.data_b64.len(),
            Event::InterceptChanged { added, removed, .. } => {
                250 + removed.len() * 8 + added.as_ref().map_or(0, |a| flow_cost(&a.summary))
            }
            Event::IntruderProgress { attack, result } => {
                400 + attack.name.len()
                    + result.as_ref().map_or(0, |r| {
                        let payloads: usize = r.payloads.iter().map(|p| p.len() + 24).sum();
                        payloads + r.error.as_ref().map_or(0, String::len)
                    })
            }
            _ => 100,
        }
    }

    fn trim(&mut self) {
        match self {
            Event::FlowNew { flow } | Event::FlowUpdate { flow } => cut_flow(flow),
            Event::InterceptChanged {
                added: Some(item), ..
            } => cut_flow(&mut item.summary),
            Event::IntruderProgress { attack, result } => {
                cut(&mut attack.name);
                if let Some(r) = result {
                    // The payloads share the length of one text.
                    let each = (MAX_TEXT / r.payloads.len().max(1)).max(16);
                    r.payloads.iter_mut().for_each(|p| cut_to(p, each));
                    r.error.iter_mut().for_each(cut);
                }
            }
            _ => {}
        }
    }
}

#[derive(Default)]
struct Queue {
    events: VecDeque<Arc<Event>>,
    bytes: usize,
    lagged: bool,
    closed: bool,
}

#[derive(Default)]
struct Shared {
    queue: Mutex<Queue>,
    wake: Notify,
}

#[derive(Default)]
struct Hub(Mutex<Vec<Weak<Shared>>>);

impl Drop for Hub {
    fn drop(&mut self) {
        for s in self.0.lock().unwrap().iter().filter_map(Weak::upgrade) {
            s.queue.lock().unwrap().closed = true;
            s.wake.notify_one();
        }
    }
}

#[derive(Clone, Default)]
pub struct Events(Arc<Hub>);

impl Events {
    /// Never waits for a subscriber.
    pub fn send(&self, mut event: Event) {
        let mut all = self.0.0.lock().unwrap();
        if all.is_empty() {
            return;
        }
        event.trim();
        let cost = event.cost();
        let event = Arc::new(event);
        all.retain(|s| {
            let Some(s) = s.upgrade() else { return false };
            let mut q = s.queue.lock().unwrap();
            if q.lagged {
                return false;
            }
            // One event always fits, however large the user's own payload in it.
            if q.bytes > 0 && q.bytes + cost > MAX_BEHIND {
                q.lagged = true;
                q.events = VecDeque::new();
                q.bytes = 0;
            } else {
                q.bytes += cost;
                q.events.push_back(event.clone());
            }
            drop(q);
            s.wake.notify_one();
            true
        });
    }

    pub fn has_listeners(&self) -> bool {
        self.0
            .0
            .lock()
            .unwrap()
            .iter()
            .any(|s| s.strong_count() > 0)
    }

    pub fn subscribe(&self) -> Subscription {
        let shared = Arc::new(Shared::default());
        self.0.0.lock().unwrap().push(Arc::downgrade(&shared));
        Subscription(shared)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum RecvError {
    /// Events were lost: this subscription is over.
    Lagged,
    Closed,
}

pub struct Subscription(Arc<Shared>);

impl Subscription {
    /// The next event. Nothing is lost when the future is dropped.
    pub async fn recv(&mut self) -> Result<Arc<Event>, RecvError> {
        loop {
            {
                let mut q = self.0.queue.lock().unwrap();
                if q.lagged {
                    return Err(RecvError::Lagged);
                }
                if let Some(e) = q.events.pop_front() {
                    q.bytes -= e.cost();
                    return Ok(e);
                }
                if q.closed {
                    return Err(RecvError::Closed);
                }
            }
            self.0.wake.notified().await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flow(path: String) -> Event {
        Event::FlowNew {
            flow: Flow {
                path,
                ..Default::default()
            },
        }
    }

    #[tokio::test]
    async fn a_subscriber_that_falls_behind_is_told_once_and_holds_nothing() {
        let events = Events::default();
        let mut slow = events.subscribe();
        let mut quick = events.subscribe();
        for _ in 0..3000 {
            events.send(flow("/".repeat(4000)));
            quick.recv().await.unwrap();
        }
        assert_eq!(slow.recv().await.unwrap_err(), RecvError::Lagged);
        assert!(slow.0.queue.lock().unwrap().events.is_empty());
        drop((slow, quick));
        assert!(!events.has_listeners());
    }

    #[tokio::test]
    async fn long_texts_are_cut() {
        let events = Events::default();
        let mut s = events.subscribe();
        events.send(flow("é".repeat(100_000)));
        let Event::FlowNew { flow } = &*s.recv().await.unwrap() else {
            panic!()
        };
        assert!(flow.path.len() <= MAX_TEXT && flow.path.ends_with("é…"));
    }
}
