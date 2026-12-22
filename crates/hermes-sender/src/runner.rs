//! Runs an attack with bounded concurrency and delivers results in request order.

use crate::intruder::{AttackError, AttackMode, PlannedRequest, Requests, Template};
use crate::send::send;
use crate::types::{Exchange, SendError, SendOptions, Target};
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
}

struct Task(JoinHandle<AttackResult>);

impl Drop for Task {
    fn drop(&mut self) {
        self.0.abort();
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
                let joined = match Pin::new(&mut task.0).poll(cx) {
                    Poll::Ready(j) => j,
                    Poll::Pending => return Poll::Pending,
                };
                self.current = None;
                match joined {
                    Ok(result) => return Poll::Ready(Some(result)),
                    // Only a panic or a runtime shutdown can get here.
                    Err(_) => continue,
                }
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
/// requests. Every request opens its own connection. A failed request is a result like any
/// other and does not stop the attack. There is no scope check or rate limit here.
///
/// Results come in order of `n`: a slow request holds back later ones, and after four times
/// `concurrency` results are waiting, no new request starts until it finishes.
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
    let total = requests.total();
    let concurrency = concurrency.clamp(1, 50);
    let (sender, receiver) = mpsc::channel(concurrency * WINDOW_PER_WORKER);
    tokio::spawn(schedule(
        Arc::new(target),
        requests,
        concurrency,
        Duration::from_millis(delay_ms),
        Arc::new(options),
        control,
        sender,
    ));
    Ok(AttackStream {
        total,
        receiver,
        current: None,
    })
}

async fn schedule(
    target: Arc<Target>,
    requests: Requests,
    concurrency: usize,
    delay: Duration,
    options: Arc<SendOptions>,
    control: AttackControl,
    sender: mpsc::Sender<Task>,
) {
    let permits = Arc::new(Semaphore::new(concurrency));
    let mut state = control.0.subscribe();
    let mut earliest = Instant::now();
    for planned in requests {
        // Take a slot in the result window and a worker, then re-check the state last so a
        // pause or stop during the waits is honoured. Bail out if the stream is dropped.
        let ready = tokio::select! {
            ready = async {
                let slot = sender.reserve().await.ok()?;
                loop {
                    state.wait_for(|s| *s != AttackState::Paused).await.ok()?;
                    let permit = tokio::select! {
                        p = permits.clone().acquire_owned() => p.ok()?,
                        _ = state.changed() => {
                            if *state.borrow() == AttackState::Stopped { return None; }
                            continue;
                        }
                    };
                    tokio::select! {
                        _ = tokio::time::sleep_until(earliest) => {}
                        _ = state.changed() => {}
                    }
                    let now = *state.borrow_and_update();
                    match now {
                        AttackState::Running if Instant::now() >= earliest => return Some((slot, permit)),
                        AttackState::Stopped => return None,
                        _ => drop(permit),
                    }
                }
            } => ready,
            _ = sender.closed() => None,
        };
        let Some((slot, permit)) = ready else { return };
        earliest = Instant::now() + delay;
        let task = tokio::spawn(perform(target.clone(), planned, options.clone(), permit));
        slot.send(Task(task));
    }
}

async fn perform(
    target: Arc<Target>,
    planned: PlannedRequest,
    options: Arc<SendOptions>,
    _permit: OwnedSemaphorePermit,
) -> AttackResult {
    let outcome = send(&target, &planned.request, &options).await;
    AttackResult {
        n: planned.n,
        payloads: planned.payloads,
        position: planned.position,
        request: planned.request,
        outcome,
    }
}
