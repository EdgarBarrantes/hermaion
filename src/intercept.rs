//! The queue of messages held for the user.

use std::collections::BTreeMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use tokio::sync::oneshot;

use crate::events::{Event, Events};
use crate::model::{Flow, InterceptItem, InterceptSummary, StoredMessage};
use crate::proxy::head;

pub enum Decision {
    /// `Some` carries the edited message.
    Forward(Option<(Vec<u8>, Vec<u8>)>),
    Drop,
}

struct Held {
    item: InterceptSummary,
    msg: StoredMessage,
    tx: oneshot::Sender<Decision>,
}

#[derive(Default)]
pub struct Intercept {
    enabled: AtomicBool,
    responses: AtomicBool,
    scope_only: AtomicBool,
    queue: Mutex<BTreeMap<u64, Held>>,
    next: AtomicU64,
    events: Events,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Kind {
    Request,
    Response,
}

/// Removes a held item whose connection went away before the user decided.
struct Guard<'a> {
    intercept: &'a Intercept,
    id: u64,
}

impl Drop for Guard<'_> {
    fn drop(&mut self) {
        let removed = self
            .intercept
            .queue
            .lock()
            .unwrap()
            .remove(&self.id)
            .is_some();
        if removed {
            self.intercept.changed();
        }
    }
}

impl Intercept {
    pub fn new(events: Events) -> Self {
        Intercept {
            events,
            ..Default::default()
        }
    }

    /// Whether a message of this kind from a flow would be held. Cheap when intercept is off.
    pub fn wants(&self, kind: Kind, in_scope: bool, mime: Option<&str>, skip: &[String]) -> bool {
        self.enabled.load(Ordering::Acquire)
            && (kind == Kind::Request || self.responses.load(Ordering::Acquire))
            && (in_scope || !self.scope_only.load(Ordering::Acquire))
            && !mime.is_some_and(|m| skip.iter().any(|s| s.eq_ignore_ascii_case(m)))
    }

    /// `(enabled, responses, scope_only, queued)`
    pub fn state(&self) -> (bool, bool, bool, usize) {
        (
            self.enabled.load(Ordering::Acquire),
            self.responses.load(Ordering::Acquire),
            self.scope_only.load(Ordering::Acquire),
            self.queue.lock().unwrap().len(),
        )
    }

    pub fn items(&self) -> Vec<InterceptItem> {
        self.queue
            .lock()
            .unwrap()
            .values()
            .map(|h| InterceptItem {
                item: h.item.clone(),
                message: h.msg.to_message(true),
            })
            .collect()
    }

    fn changed(&self) {
        let queue = self
            .queue
            .lock()
            .unwrap()
            .values()
            .map(|h| h.item.clone())
            .collect();
        let enabled = self.enabled.load(Ordering::Acquire);
        let responses = self.responses.load(Ordering::Acquire);
        self.events.send(Event::InterceptChanged {
            enabled,
            responses,
            queue,
        });
    }

    /// Wait for the user's decision about one message.
    pub async fn hold(&self, kind: Kind, flow: &Flow, msg: StoredMessage) -> Decision {
        let (tx, rx) = oneshot::channel();
        let id = self.next.fetch_add(1, Ordering::Relaxed) + 1;
        {
            let mut queue = self.queue.lock().unwrap();
            // Checked under the lock so nothing is queued after a switch-off released all.
            if !self.enabled.load(Ordering::Acquire)
                || kind == Kind::Response && !self.responses.load(Ordering::Acquire)
            {
                return Decision::Forward(None);
            }
            let item = InterceptSummary {
                id,
                flow_id: flow.id,
                kind: if kind == Kind::Request {
                    "request"
                } else {
                    "response"
                },
                summary: flow.clone(),
            };
            queue.insert(id, Held { item, msg, tx });
        }
        let _guard = Guard {
            intercept: self,
            id,
        };
        self.changed();
        rx.await.unwrap_or(Decision::Forward(None))
    }

    pub fn configure(
        &self,
        enabled: Option<bool>,
        responses: Option<bool>,
        scope_only: Option<bool>,
    ) {
        let released: Vec<Held> = {
            let mut queue = self.queue.lock().unwrap();
            if let Some(v) = enabled {
                self.enabled.store(v, Ordering::Release);
            }
            if let Some(v) = responses {
                self.responses.store(v, Ordering::Release);
            }
            if let Some(v) = scope_only {
                self.scope_only.store(v, Ordering::Release);
            }
            let ids: Vec<u64> = queue
                .iter()
                .filter(|(_, h)| {
                    enabled == Some(false) || responses == Some(false) && h.item.kind == "response"
                })
                .map(|(id, _)| *id)
                .collect();
            ids.iter().filter_map(|id| queue.remove(id)).collect()
        };
        for h in released {
            let _ = h.tx.send(Decision::Forward(None));
        }
        self.changed();
    }

    /// Forward one held item, optionally replaced by `raw` (head and body as shown).
    pub fn forward(&self, id: u64, raw: Option<Vec<u8>>) -> bool {
        let Some(held) = self.queue.lock().unwrap().remove(&id) else {
            return false;
        };
        let edited = raw.and_then(|raw| apply_edit(&held.msg, &raw));
        let _ = held.tx.send(Decision::Forward(edited));
        self.changed();
        true
    }

    pub fn drop_item(&self, id: u64) -> bool {
        let Some(held) = self.queue.lock().unwrap().remove(&id) else {
            return false;
        };
        let _ = held.tx.send(Decision::Drop);
        self.changed();
        true
    }

    pub fn forward_all(&self) -> usize {
        let all = std::mem::take(&mut *self.queue.lock().unwrap());
        let n = all.len();
        for h in all.into_values() {
            let _ = h.tx.send(Decision::Forward(None));
        }
        if n > 0 {
            self.changed();
        }
        n
    }
}

/// Turn what the user sent back into wire head and body. `None` when nothing changed.
fn apply_edit(original: &StoredMessage, raw: &[u8]) -> Option<(Vec<u8>, Vec<u8>)> {
    let (shown, decoded) = original.raw(true);
    if raw == shown {
        return None;
    }
    let (mut h, b) = head::split_edited(raw);
    if decoded {
        // The body was shown decoded and is sent as edited, so the coding no longer applies.
        h = head::remove(&h, &["content-encoding"]);
    }
    let chunked = head::has_token(&h, "transfer-encoding", "chunked");
    // An empty body stays as described: HEAD and 304 responses announce a length they lack.
    if !chunked && !(b.is_empty() && original.body.is_empty()) {
        h = head::set(&h, "Content-Length", &b.len().to_string());
    }
    Some((h, b))
}
