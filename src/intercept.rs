//! The queue of messages held for the user.
//!
//! The queue has a limit in messages and in bytes. When it is full, further messages pass
//! through as if intercept were off, and `passed` counts them.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use tokio::sync::oneshot;

use crate::events::{self, Event, Events};
use crate::model::{Flow, InterceptEntry, InterceptItem, InterceptSummary, StoredMessage};
use crate::proxy::head;

pub enum Decision {
    /// `Some` carries the edited message.
    Forward(Option<(Vec<u8>, Vec<u8>)>),
    Drop,
}

/// Messages held at once.
pub const MAX_HELD: usize = 500;
/// Bytes of all held messages. A larger message is still held when it is the only one.
pub const MAX_HELD_BYTES: usize = 64 << 20;
/// `entries` stops adding messages once it has shown this much.
const MAX_LISTED: usize = 16 << 20;

struct Held {
    item: InterceptSummary,
    msg: Arc<StoredMessage>,
    tx: oneshot::Sender<Decision>,
}

#[derive(Default)]
struct Queue {
    held: BTreeMap<u64, Held>,
    /// Sum of the held messages.
    bytes: usize,
    last_id: u64,
    /// Events so far: each has the next number, so a reader can tell whether it missed one.
    seq: u64,
    /// Messages let through because the queue was full, since intercept was switched on.
    passed: u64,
}

impl Queue {
    fn remove(&mut self, id: u64) -> Option<Held> {
        let held = self.held.remove(&id)?;
        self.bytes -= size(&held.msg);
        Some(held)
    }
}

fn size(m: &StoredMessage) -> usize {
    m.head.len() + m.body.len()
}

/// What `GET /api/intercept` returns.
#[derive(serde::Serialize)]
pub struct InterceptState {
    pub enabled: bool,
    pub responses: bool,
    pub scope_only: bool,
    pub seq: u64,
    pub queued: usize,
    pub passed: u64,
    pub queue: Vec<InterceptEntry>,
}

#[derive(Default)]
pub struct Intercept {
    enabled: AtomicBool,
    responses: AtomicBool,
    scope_only: AtomicBool,
    queue: Mutex<Queue>,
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
        self.intercept.take(self.id);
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
            self.queue.lock().unwrap().held.len(),
        )
    }

    /// Every held message in full. This can be very large: prefer `state_with_queue` or `item`.
    pub fn items(&self) -> Vec<InterceptItem> {
        // Unpacking takes time, so it happens outside the lock.
        let items = self.snapshot(&self.queue.lock().unwrap());
        items
            .into_iter()
            .map(|(item, msg)| InterceptItem {
                item,
                message: msg.to_message(true),
            })
            .collect()
    }

    /// The held messages without their content, oldest first.
    pub fn summaries(&self) -> Vec<InterceptSummary> {
        let queue = self.queue.lock().unwrap();
        queue.held.values().map(|h| h.item.clone()).collect()
    }

    /// One held message in full.
    pub fn item(&self, id: u64) -> Option<InterceptItem> {
        let (item, msg) = {
            let queue = self.queue.lock().unwrap();
            let held = queue.held.get(&id)?;
            (held.item.clone(), held.msg.clone())
        };
        Some(InterceptItem {
            item,
            message: msg.to_message(true),
        })
    }

    /// The switches and the queue. The oldest messages come with their content, until 16 MiB
    /// have been shown; the others have `message: null`. Without `bodies` all of them do.
    pub fn state_with_queue(&self, bodies: bool) -> InterceptState {
        let (mut state, items) = {
            let queue = self.queue.lock().unwrap();
            let state = InterceptState {
                enabled: self.enabled.load(Ordering::Acquire),
                responses: self.responses.load(Ordering::Acquire),
                scope_only: self.scope_only.load(Ordering::Acquire),
                seq: queue.seq,
                queued: queue.held.len(),
                passed: queue.passed,
                queue: Vec::new(),
            };
            (state, self.snapshot(&queue))
        };
        let mut shown = 0;
        for (mut item, msg) in items {
            events::cut_flow(&mut item.summary);
            let message = (bodies && shown < MAX_LISTED).then(|| msg.to_message(true));
            shown += message.as_ref().map_or(0, |m| m.head_len + m.body_len);
            state.queue.push(InterceptEntry { item, message });
        }
        state
    }

    fn snapshot(&self, queue: &Queue) -> Vec<(InterceptSummary, Arc<StoredMessage>)> {
        let held = queue.held.values();
        held.map(|h| (h.item.clone(), h.msg.clone())).collect()
    }

    /// Announce one step. Every event goes through here and takes the next number, whatever it
    /// says. Sent under the lock, so the steps arrive in the order they happened.
    fn changed(
        &self,
        queue: &mut MutexGuard<Queue>,
        added: Option<InterceptSummary>,
        removed: Vec<u64>,
    ) {
        queue.seq += 1;
        self.events.send(Event::InterceptChanged {
            enabled: self.enabled.load(Ordering::Acquire),
            responses: self.responses.load(Ordering::Acquire),
            scope_only: self.scope_only.load(Ordering::Acquire),
            seq: queue.seq,
            queued: queue.held.len(),
            passed: queue.passed,
            added,
            removed,
        });
    }

    /// Take one message out of the queue.
    fn take(&self, id: u64) -> Option<Held> {
        let mut queue = self.queue.lock().unwrap();
        let held = queue.remove(id)?;
        self.changed(&mut queue, None, vec![id]);
        Some(held)
    }

    /// Wait for the user's decision about one message. Comes back at once when the queue is full.
    pub async fn hold(&self, kind: Kind, flow: &Flow, msg: StoredMessage) -> Decision {
        let (tx, rx) = oneshot::channel();
        let id = {
            let mut queue = self.queue.lock().unwrap();
            // Checked under the lock so nothing is queued after a switch-off released all.
            if !self.enabled.load(Ordering::Acquire)
                || kind == Kind::Response && !self.responses.load(Ordering::Acquire)
            {
                return Decision::Forward(None);
            }
            let bytes = size(&msg);
            if queue.held.len() >= MAX_HELD
                || !queue.held.is_empty() && queue.bytes + bytes > MAX_HELD_BYTES
            {
                queue.passed += 1;
                self.changed(&mut queue, None, Vec::new());
                return Decision::Forward(None);
            }
            queue.last_id += 1;
            let id = queue.last_id;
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
            queue.bytes += bytes;
            queue.held.insert(
                id,
                Held {
                    item: item.clone(),
                    msg: Arc::new(msg),
                    tx,
                },
            );
            self.changed(&mut queue, Some(item), Vec::new());
            id
        };
        let _guard = Guard {
            intercept: self,
            id,
        };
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
            if let Some(v) = enabled
                && !self.enabled.swap(v, Ordering::AcqRel)
                && v
            {
                queue.passed = 0;
            }
            if let Some(v) = responses {
                self.responses.store(v, Ordering::Release);
            }
            if let Some(v) = scope_only {
                self.scope_only.store(v, Ordering::Release);
            }
            let ids: Vec<u64> = queue
                .held
                .iter()
                .filter(|(_, h)| {
                    enabled == Some(false) || responses == Some(false) && h.item.kind == "response"
                })
                .map(|(id, _)| *id)
                .collect();
            let released = ids.iter().filter_map(|id| queue.remove(*id)).collect();
            self.changed(&mut queue, None, ids);
            released
        };
        for h in released {
            let _ = h.tx.send(Decision::Forward(None));
        }
    }

    /// Forward one held item, optionally replaced by `raw` (head and body as shown).
    pub fn forward(&self, id: u64, raw: Option<Vec<u8>>) -> bool {
        let Some(held) = self.take(id) else {
            return false;
        };
        let edited = raw.and_then(|raw| apply_edit(&held.msg, &raw));
        let _ = held.tx.send(Decision::Forward(edited));
        true
    }

    pub fn drop_item(&self, id: u64) -> bool {
        let Some(held) = self.take(id) else {
            return false;
        };
        let _ = held.tx.send(Decision::Drop);
        true
    }

    pub fn forward_all(&self) -> usize {
        let all = {
            let mut queue = self.queue.lock().unwrap();
            let all = std::mem::take(&mut queue.held);
            queue.bytes = 0;
            if !all.is_empty() {
                self.changed(&mut queue, None, all.keys().copied().collect());
            }
            all
        };
        let n = all.len();
        for h in all.into_values() {
            let _ = h.tx.send(Decision::Forward(None));
        }
        n
    }
}

/// What the user sent back, split into head and body and otherwise untouched (rule 5): no
/// header is added, removed or corrected, no line ending changed, no blank line supplied.
/// The two parts joined are `raw` again. `None` when nothing changed.
fn apply_edit(original: &StoredMessage, raw: &[u8]) -> Option<(Vec<u8>, Vec<u8>)> {
    let (shown, _) = original.raw(true);
    if raw == shown {
        return None;
    }
    Some(head::split_as_given(raw))
}
