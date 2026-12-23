//! Memory for bodies while they are being recorded, shared by all exchanges.
//!
//! Each exchange may keep a body of the size of the `max_body_mb` setting, so without a common
//! limit a few hundred large downloads at once would take gigabytes. Traffic never waits for
//! this memory. When it is used up, the newest exchange that holds a large body stops
//! recording: what it kept is cut to [`KEPT`] bytes and marked, and older ones go on. So the
//! downloads that began first are recorded whole.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

/// A body up to this size is small: it is never cut to make room, and an eighth of the budget is
/// open to small bodies only, so a few long downloads do not empty the rest of the history.
const KEPT: usize = 64 << 10;

pub struct Budget {
    limit: AtomicUsize,
    used: AtomicUsize,
    /// Bodies over `KEPT`, by age. Never locked while a `Buf` is.
    large: Mutex<BTreeMap<Age, Arc<Buf>>>,
}

/// Flow id, then request or response.
pub type Age = (u64, u8);

#[derive(Default)]
struct Buf(Mutex<Inner>);

#[derive(Default)]
struct Inner {
    data: Vec<u8>,
    /// What `used` has for it.
    charged: usize,
    /// Nothing more is recorded.
    closed: bool,
    /// Closed because the budget was used up.
    cut: bool,
}

impl Budget {
    pub fn new(limit: usize) -> Arc<Budget> {
        Arc::new(Budget {
            limit: AtomicUsize::new(limit),
            used: AtomicUsize::new(0),
            large: Mutex::default(),
        })
    }

    pub fn set_limit(&self, limit: usize) {
        self.limit.store(limit, Ordering::Relaxed);
    }

    /// Bytes held now.
    pub fn used(&self) -> usize {
        self.used.load(Ordering::Relaxed)
    }

    fn give(&self, bytes: usize) {
        self.used.fetch_sub(bytes, Ordering::Relaxed);
    }

    /// Take `bytes` more for a body that will then hold `size`. Usually one atomic addition.
    fn take(&self, age: Age, bytes: usize, size: usize) -> bool {
        let limit = self.limit.load(Ordering::Relaxed);
        let limit = if size > KEPT {
            limit - limit / 8
        } else {
            limit
        };
        if self.used.fetch_add(bytes, Ordering::Relaxed) + bytes <= limit {
            return true;
        }
        let mut large = self.large.lock().unwrap();
        while self.used() > limit {
            let newest = large.last_entry().filter(|e| *e.key() > age);
            let Some(newest) = newest else {
                self.give(bytes);
                return false;
            };
            let mut buf = newest.get().0.lock().unwrap();
            buf.closed = true;
            buf.cut = true;
            buf.data.truncate(KEPT);
            buf.data.shrink_to(KEPT);
            let freed = buf.charged.saturating_sub(KEPT);
            buf.charged -= freed;
            self.give(freed);
            drop(buf);
            newest.remove();
        }
        true
    }
}

/// One body being recorded.
pub struct Body {
    budget: Arc<Budget>,
    age: Age,
    /// Made with the first byte: most requests have no body.
    buf: Option<Arc<Buf>>,
    listed: bool,
}

impl Body {
    pub fn new(budget: Arc<Budget>, age: Age) -> Body {
        Body {
            budget,
            age,
            buf: None,
            listed: false,
        }
    }

    /// Append what fits in `cap` bytes altogether. False when something was left out.
    pub fn push(&mut self, data: &[u8], cap: usize) -> bool {
        if data.is_empty() {
            return true;
        }
        let shared = self.buf.get_or_insert_default().clone();
        let mut buf = shared.0.lock().unwrap();
        if buf.closed {
            return false;
        }
        let fits = &data[..data.len().min(cap.saturating_sub(buf.data.len()))];
        let need = buf.data.len() + fits.len();
        if need > buf.charged {
            // In doubling steps, but never beyond what the body may have.
            let size = need.max((buf.charged * 2).min(cap));
            let more = size - buf.charged;
            drop(buf);
            let granted = self.budget.take(self.age, more, size);
            if granted && size > KEPT && !self.listed {
                self.listed = true;
                let mut large = self.budget.large.lock().unwrap();
                large.insert(self.age, shared.clone());
            }
            buf = shared.0.lock().unwrap();
            if !granted {
                buf.closed = true;
                buf.cut = true;
                return false;
            }
            if buf.closed {
                // Cut by an older one in the meantime.
                drop(buf);
                self.budget.give(more);
                return false;
            }
            buf.charged = size;
            let extra = size - buf.data.len();
            buf.data.reserve_exact(extra);
        }
        buf.data.extend_from_slice(fits);
        fits.len() == data.len()
    }

    pub fn copy(&self) -> Vec<u8> {
        let buf = self.buf.as_ref();
        buf.map_or_else(Vec::new, |b| b.0.lock().unwrap().data.clone())
    }

    /// Whether the budget cut it short.
    pub fn is_cut(&self) -> bool {
        self.buf.as_ref().is_some_and(|b| b.0.lock().unwrap().cut)
    }

    /// The body, no longer counted. What is pushed after this is not kept.
    pub fn take(&mut self) -> Vec<u8> {
        let shared = self.buf.get_or_insert_default().clone();
        if std::mem::take(&mut self.listed) {
            self.budget.large.lock().unwrap().remove(&self.age);
        }
        let mut buf = shared.0.lock().unwrap();
        buf.closed = true;
        self.budget.give(std::mem::take(&mut buf.charged));
        std::mem::take(&mut buf.data)
    }

    /// Start again with an empty body.
    pub fn clear(&mut self) {
        if self.buf.is_some() {
            self.take();
            self.buf = None;
        }
    }
}

impl Drop for Body {
    fn drop(&mut self) {
        self.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MB: usize = 1 << 20;

    fn body(budget: &Arc<Budget>, id: u64) -> Body {
        Body::new(budget.clone(), (id, 1))
    }

    #[test]
    fn the_newest_large_body_makes_room() {
        let budget = Budget::new(8 * MB);
        let mut bodies: Vec<Body> = (0..4).map(|id| body(&budget, id)).collect();
        let piece = vec![b'x'; 256 << 10];
        let mut whole = [true; 4];
        for _ in 0..12 {
            for (b, whole) in bodies.iter_mut().zip(&mut whole) {
                *whole &= b.push(&piece, 4 * MB);
                assert!(budget.used() <= 8 * MB);
            }
        }
        // 3 MiB each, and 7 MiB for large ones.
        assert_eq!(whole, [true, false, false, false]);
        assert_eq!(bodies[0].copy().len(), 3 * MB);
        assert!(bodies[3].is_cut() && bodies[3].copy().len() == KEPT);
        // A small one still finds room, a new large one keeps its start only.
        assert!(body(&budget, 9).push(&[1; 1000], MB));
        let mut late = body(&budget, 9);
        while late.push(&piece[..KEPT / 2], MB) {}
        assert!(late.is_cut() && late.copy().len() >= KEPT / 2);
        drop((bodies, late));
        assert_eq!(budget.used(), 0);
        assert!(budget.large.lock().unwrap().is_empty());
    }

    #[test]
    fn the_cap_is_no_cut_and_taking_gives_back() {
        let budget = Budget::new(8 * MB);
        let mut b = body(&budget, 1);
        assert!(b.push(&[1; 10], 15));
        assert!(!b.push(&[2; 10], 15));
        assert!(!b.is_cut());
        assert_eq!(b.take(), [&[1; 10][..], &[2; 5]].concat());
        assert_eq!(budget.used(), 0);
        assert!(!b.push(&[3; 10], 15));
        b.clear();
        assert!(b.push(&[4; 10], 15) && b.copy() == [4; 10]);
    }

    #[test]
    fn many_threads_leave_nothing_counted() {
        let budget = Budget::new(4 * MB);
        std::thread::scope(|s| {
            for t in 0..8u64 {
                let budget = &budget;
                s.spawn(move || {
                    for i in 0..200 {
                        let mut b = body(budget, i * 8 + (t * 5) % 8);
                        for _ in 0..12 {
                            b.push(&[7; 100_000], MB);
                        }
                        assert!(b.copy().iter().all(|x| *x == 7));
                        if i % 2 == 0 {
                            b.take();
                        }
                    }
                });
            }
        });
        assert_eq!(budget.used(), 0);
        assert!(budget.large.lock().unwrap().is_empty());
    }
}
