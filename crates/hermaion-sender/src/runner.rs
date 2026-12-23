//! Runs an attack with bounded concurrency and delivers results in request order.

use crate::http1::MAX_HEAD;
use crate::intruder::{AttackError, AttackMode, PlannedRequest, Requests, Template};
use crate::pool::Pool;
use crate::send::{send_with, unix_ms};
use crate::types::{ErrorKind, Exchange, SendError, SendOptions, Target};
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;
use tokio::sync::{mpsc, watch, OwnedSemaphorePermit, Semaphore};
use tokio::task::JoinHandle;
use tokio::time::Instant;

/// How many results may wait behind a slow one, per unit of concurrency.
const WINDOW_PER_WORKER: usize = 4;

/// Bytes that the requests in flight and the results waiting behind them may hold together.
const WINDOW_BYTES: usize = 128 * 1024 * 1024;

/// Allowance per result for bytes read past the end of the response and for small allocations.
const RESULT_OVERHEAD: usize = 32 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AttackState {
    Running,
    Paused,
    Stopped,
}

/// Pause, resume and stop an attack. Clones control the same attack; use one per attack.
/// Stop is final. Requests already in flight finish and are still delivered.
#[derive(Debug, Clone)]
pub struct AttackControl(Arc<watch::Sender<AttackState>>);

impl Default for AttackControl {
    fn default() -> Self {
        AttackControl(Arc::new(watch::Sender::new(AttackState::Running)))
    }
}

impl AttackControl {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn pause(&self) {
        self.set(AttackState::Running, AttackState::Paused);
    }

    pub fn resume(&self) {
        self.set(AttackState::Paused, AttackState::Running);
    }

    pub fn stop(&self) {
        self.0.send_replace(AttackState::Stopped);
    }

    pub fn state(&self) -> AttackState {
        *self.0.borrow()
    }

    fn set(&self, from: AttackState, to: AttackState) {
        self.0.send_if_modified(|s| {
            let change = *s == from;
            if change {
                *s = to;
            }
            change
        });
    }
}

#[derive(Debug)]
pub struct AttackResult {
    /// 1-based position in the attack's request order.
    pub n: u64,
    pub payloads: Vec<String>,
    pub position: Option<usize>,
    /// The rendered request before any `Content-Length` update; the bytes actually sent are in
    /// the exchange.
    pub request: Vec<u8>,
    pub outcome: Result<Exchange, SendError>,
    /// Wall-clock time the request's send started, in milliseconds since the Unix epoch.
    pub started_ms: u64,
}

type Outcome = Result<Exchange, SendError>;

struct Task {
    /// Kept here too, so that a task that panics still gives a result.
    planned: Arc<PlannedRequest>,
    /// When it was handed to a worker; used if the send gives no time of its own.
    spawned_ms: u64,
    /// The permit is the result's share of [`WINDOW_BYTES`], freed when the result is taken.
    handle: JoinHandle<(Outcome, OwnedSemaphorePermit)>,
}

impl Drop for Task {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

/// Results in order of `n`. Dropping it stops the attack and aborts requests in flight.
pub struct AttackStream {
    total: u64,
    receiver: mpsc::Receiver<Task>,
    current: Option<Task>,
}

impl AttackStream {
    /// Requests the attack will make if it is not stopped.
    pub fn total(&self) -> u64 {
        self.total
    }

    pub async fn next(&mut self) -> Option<AttackResult> {
        std::future::poll_fn(|cx| Pin::new(&mut *self).poll_result(cx)).await
    }

    fn poll_result(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<AttackResult>> {
        loop {
            if let Some(task) = self.current.as_mut() {
                let outcome = match Pin::new(&mut task.handle).poll(cx) {
                    Poll::Ready(Ok((outcome, _share))) => outcome,
                    // A panic (or a runtime shutdown): the bug must not hide the request.
                    Poll::Ready(Err(e)) => Err(SendError {
                        kind: ErrorKind::Invalid,
                        message: format!("internal error while sending: {e}"),
                        partial: Box::default(),
                    }),
                    Poll::Pending => return Poll::Pending,
                };
                let planned = task.planned.clone();
                let spawned_ms = task.spawned_ms;
                self.current = None;
                let started_ms = match &outcome {
                    Ok(ex) => ex.timings.started_ms,
                    Err(e) => e.partial.timings.started_ms,
                };
                let started_ms = if started_ms == 0 {
                    spawned_ms
                } else {
                    started_ms
                };
                let planned = Arc::unwrap_or_clone(planned);
                return Poll::Ready(Some(AttackResult {
                    n: planned.n,
                    payloads: planned.payloads,
                    position: planned.position,
                    request: planned.request,
                    outcome,
                    started_ms,
                }));
            }
            match self.receiver.poll_recv(cx) {
                Poll::Ready(Some(task)) => self.current = Some(task),
                Poll::Ready(None) => return Poll::Ready(None),
                Poll::Pending => return Poll::Pending,
            }
        }
    }
}

impl futures_core::Stream for AttackStream {
    type Item = AttackResult;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<AttackResult>> {
        self.poll_result(cx)
    }
}

/// Starts an attack. Must be called inside a tokio runtime.
///
/// `concurrency` is clamped to 1..=50; `delay_ms` is the minimum gap between the starts of two
/// requests. Every request opens its own connection unless
/// [`reuse_connections`](SendOptions::reuse_connections) is set; then at most `concurrency`
/// connections are kept. A failed request is a result like any other and does not stop the
/// attack. There is no scope check or rate limit here.
///
/// Results come in order of `n`: a slow request holds back later ones, and after four times
/// `concurrency` results are waiting, no new request starts until it finishes.
///
/// Memory: requests in flight and results not yet taken from the stream keep at most 128 MiB
/// together, whatever the concurrency. The peak can be higher for a moment, up to half as much
/// again (192 MiB), because a body buffer that grows holds the old and the new one while it is
/// copied. A request sets aside room for its largest possible
/// result (`max_body` + 1 MiB of head + twice its own size) before it starts, and gives back
/// what it did not use when it finishes. So a large `max_body` lowers the real concurrency:
/// 50 at once fit with a `max_body` of 1 MiB, 11 with 10 MiB. A request that could need more
/// than the whole budget runs alone.
#[allow(clippy::too_many_arguments)]
pub fn run_attack(
    target: Target,
    template: &[u8],
    mode: AttackMode,
    payload_sets: Vec<Vec<String>>,
    concurrency: usize,
    delay_ms: u64,
    options: SendOptions,
    control: AttackControl,
) -> Result<AttackStream, AttackError> {
    let requests = Requests::new(Template::parse(template)?, mode, payload_sets)?;
    Ok(run_requests(
        target,
        requests,
        concurrency,
        delay_ms,
        options,
        control,
    ))
}

/// [`run_attack`] for requests already planned, from any kind of [`Template`].
pub fn run_requests(
    target: Target,
    requests: Requests,
    concurrency: usize,
    delay_ms: u64,
    options: SendOptions,
    control: AttackControl,
) -> AttackStream {
    let total = requests.total();
    let concurrency = concurrency.clamp(1, 50);
    let (sender, receiver) = mpsc::channel(concurrency * WINDOW_PER_WORKER);
    let pool = options
        .reuse_connections
        .then(|| Arc::new(Pool::new(concurrency, options.reuse_max_idle)));
    tokio::spawn(schedule(
        pool,
        Arc::new(target),
        requests,
        concurrency,
        Duration::from_millis(delay_ms),
        Arc::new(options),
        control,
        sender,
    ));
    AttackStream {
        total,
        receiver,
        current: None,
    }
}

#[allow(clippy::too_many_arguments)]
async fn schedule(
    pool: Option<Arc<Pool>>,
    target: Arc<Target>,
    requests: Requests,
    concurrency: usize,
    delay: Duration,
    options: Arc<SendOptions>,
    control: AttackControl,
    sender: mpsc::Sender<Task>,
) {
    let permits = Arc::new(Semaphore::new(concurrency));
    let budget = Arc::new(Semaphore::new(WINDOW_BYTES));
    let mut state = control.0.subscribe();
    let mut earliest = Instant::now();
    for planned in requests {
        let most = options
            .max_body
            .saturating_add(MAX_HEAD + RESULT_OVERHEAD)
            .saturating_add(planned.request.len().saturating_mul(2))
            .min(WINDOW_BYTES);
        // Take a slot and bytes in the result window and a worker, then re-check the state last so a
        // pause or stop during the waits is honoured. Bail out if the stream is dropped.
        let ready = tokio::select! {
            ready = async {
                let slot = sender.reserve().await.ok()?;
                let share = budget.clone().acquire_many_owned(most as u32).await.ok()?;
                loop {
                    // Nothing is held open through a pause.
                    if let (Some(pool), AttackState::Paused) = (&pool, *state.borrow()) {
                        pool.clear();
                    }
                    // This marks a stop as seen, so `changed` below would not report it.
                    let now = *state.wait_for(|s| *s != AttackState::Paused).await.ok()?;
                    if now == AttackState::Stopped { return None; }
                    let permit = tokio::select! {
                        p = permits.clone().acquire_owned() => p.ok()?,
                        _ = state.changed() => {
                            if *state.borrow() == AttackState::Stopped { return None; }
                            continue;
                        }
                    };
                    // Not even a look at the timer when no wait is due: it rounds up to
                    // the next millisecond.
                    if Instant::now() < earliest {
                        tokio::select! {
                            _ = tokio::time::sleep_until(earliest) => {}
                            _ = state.changed() => {}
                        }
                    }
                    let now = *state.borrow_and_update();
                    match now {
                        AttackState::Running if Instant::now() >= earliest => return Some((slot, share, permit)),
                        AttackState::Stopped => return None,
                        _ => drop(permit),
                    }
                }
            } => ready,
            _ = sender.closed() => None,
        };
        let Some((slot, share, permit)) = ready else {
            return;
        };
        earliest = Instant::now() + delay;
        let planned = Arc::new(planned);
        let spawned_ms = unix_ms();
        let handle = tokio::spawn(perform(
            pool.clone(),
            target.clone(),
            planned.clone(),
            options.clone(),
            share,
            permit,
        ));
        slot.send(Task {
            planned,
            spawned_ms,
            handle,
        });
    }
}

async fn perform(
    pool: Option<Arc<Pool>>,
    target: Arc<Target>,
    planned: Arc<PlannedRequest>,
    options: Arc<SendOptions>,
    mut share: OwnedSemaphorePermit,
    _permit: OwnedSemaphorePermit,
) -> (Outcome, OwnedSemaphorePermit) {
    let outcome = send_with(&target, &planned.request, &options, pool.as_deref()).await;
    // Twice the request: as planned and as sent (a cut upload still holds the whole buffer).
    let used = 2 * planned.request.len() + response_size(&outcome) + RESULT_OVERHEAD;
    drop(share.split(share.num_permits().saturating_sub(used)));
    (outcome, share)
}

/// Bytes of response a finished exchange keeps in memory.
fn response_size(outcome: &Outcome) -> usize {
    let ex = match outcome {
        Ok(ex) => ex,
        Err(e) => &e.partial,
    };
    let interim: usize = ex.interim.iter().map(|b| b.len()).sum();
    [&ex.head, &ex.body, &ex.trailers, &ex.leftover]
        .iter()
        .map(|b| b.len())
        .sum::<usize>()
        + interim
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Review finding 8: a panic in a send is a result with its number and payloads, and the
    /// results after it still come.
    #[tokio::test]
    async fn finding_8_a_panicked_task_is_an_error_result() {
        let budget = Arc::new(Semaphore::new(10));
        let (sender, receiver) = mpsc::channel(2);
        for n in 1..=2 {
            let share = budget.clone().acquire_many_owned(5).await.unwrap();
            let handle = tokio::spawn(async move {
                assert!(n != 1, "boom");
                (Ok(Exchange::default()), share)
            });
            let planned = Arc::new(PlannedRequest {
                n,
                payloads: vec![format!("p{n}")],
                position: Some(0),
                request: b"GET".to_vec(),
            });
            let task = Task {
                planned,
                spawned_ms: 7,
                handle,
            };
            assert!(sender.send(task).await.is_ok());
        }
        drop(sender);
        let mut stream = AttackStream {
            total: 2,
            receiver,
            current: None,
        };
        let r = stream.next().await.unwrap();
        assert_eq!((r.n, r.position), (1, Some(0)));
        assert_eq!(
            (r.payloads, r.request),
            (vec!["p1".into()], b"GET".to_vec())
        );
        let err = r.outcome.unwrap_err();
        assert!(err.message.contains("internal error"), "{err}");
        assert_eq!(r.started_ms, 7);
        let r = stream.next().await.unwrap();
        assert!(r.n == 2 && r.outcome.is_ok());
        assert!(stream.next().await.is_none());
        assert_eq!(budget.available_permits(), 10);
    }
}
