//! Attacks: started, controlled and recorded here; the engine is in `hermaion-sender`.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::{Engine, engine::general_purpose::STANDARD as B64};
use hermaion_sender::{
    AttackControl, AttackMode, AttackStream, Requests, SendOptions, Template, TrustStore,
};
use rusqlite::OptionalExtension;
use serde::{Deserialize, Serialize};
use tokio::sync::watch;
use tokio::time::MissedTickBehavior;

use crate::actions::{
    ActionError, AttackSpec, Origin, base_options, decode_b64, finish_flow, invalid, new_flow,
    sender_target, stored,
};
use crate::app::App;
use crate::events::Event;
use crate::gate::{self, CheckError, ScopeGate};
use crate::model::*;

/// Attacks running at the same time.
pub const MAX_RUNNING: usize = 3;
/// Requests in one attack. A larger one is a mistake more often than a plan.
pub const MAX_TOTAL: u64 = 1_000_000;
/// Response body bytes kept per result.
const MAX_BODY: usize = 1 << 20;

/// Payloads kept with an attack, counted as the JSON they are stored in.
const MAX_KEPT_PAYLOADS: usize = 5 << 20;

/// Progress events go out in bursts: at most `BURST` results every `TICK`.
const TICK: Duration = Duration::from_millis(100);
const BURST: usize = 500;
/// Results waiting for their event before the attack itself is slowed down.
const MAX_WAITING: usize = 10_000;
/// Recorded bytes after which the attack waits for the disk to catch up.
const FLUSH_BYTES: usize = 32 << 20;

/// The attacks that are not finished, and what all senders share.
pub struct Intruder {
    live: Mutex<HashMap<u64, Arc<Live>>>,
    next_id: AtomicU64,
    /// Shared so the system certificates are read once.
    pub trust: TrustStore,
}

struct Live {
    attack: Mutex<Attack>,
    control: AttackControl,
    /// Set to abandon the attack at once: it was deleted, or Hermaion is stopping.
    cancel: watch::Sender<bool>,
}

impl Live {
    fn snapshot(&self) -> Attack {
        self.attack.lock().unwrap().clone()
    }
}

impl Intruder {
    pub fn new(next_id: u64) -> Intruder {
        Intruder {
            live: Mutex::default(),
            next_id: AtomicU64::new(next_id),
            trust: TrustStore::default(),
        }
    }

    fn get(&self, id: u64) -> Option<Arc<Live>> {
        self.live.lock().unwrap().get(&id).cloned()
    }

    /// Abandon every attack; the next start shows them as stopped.
    pub fn shutdown(&self) {
        for live in self.live.lock().unwrap().values() {
            live.control.stop();
            live.cancel.send_replace(true);
        }
    }
}

fn room_for_one(live: &HashMap<u64, Arc<Live>>) -> Result<(), ActionError> {
    let running = live
        .values()
        .filter(|l| l.attack.lock().unwrap().state == "running")
        .count();
    if running < MAX_RUNNING {
        return Ok(());
    }
    Err(ActionError::Conflict(format!(
        "{MAX_RUNNING} attacks are already running; pause or stop one, or wait for it to finish"
    )))
}

fn mode_name(mode: AttackMode) -> &'static str {
    match mode {
        AttackMode::Sniper => "sniper",
        AttackMode::BatteringRam => "battering_ram",
        AttackMode::Pitchfork => "pitchfork",
        AttackMode::ClusterBomb => "cluster_bomb",
    }
}

pub(crate) async fn start(
    app: &Arc<App>,
    spec: AttackSpec,
    origin: Origin,
) -> Result<Attack, ActionError> {
    let template = decode_b64("template_b64", &spec.template_b64)?;
    if !(1..=50).contains(&spec.concurrency) {
        return Err(invalid("concurrency must be 1 to 50"));
    }
    let target = gate::check_target(&spec.target)?;
    let parsed = match &spec.positions {
        Some(at) => Template::from_positions(&template, at),
        None => Template::parse(&template),
    }
    .map_err(|e| invalid(e.to_string()))?;
    drop(template);
    let kept = Kept::new(&spec, &parsed);
    let requests =
        Requests::new(parsed, spec.mode, spec.payload_sets).map_err(|e| invalid(e.to_string()))?;
    let total = requests.total();
    if total == 0 {
        return Err(invalid("every payload set needs at least one payload"));
    }
    if total > MAX_TOTAL {
        return Err(invalid(format!(
            "this attack would send {total} requests; the limit is {MAX_TOTAL}"
        )));
    }
    if origin == Origin::Mcp {
        // Payloads can land in the path or the Host header, so every request is checked.
        let gate = ScopeGate::new(app.scope(), &target)?;
        let updates = spec.update_content_length;
        // A copy of the plan, not of the payloads.
        let requests = requests.clone();
        tokio::task::spawn_blocking(move || {
            for r in requests {
                gate.check(&r.request, updates).map_err(|e| {
                    ActionError::Refused(format!("request {} of the attack: {e}", r.n))
                })?;
            }
            Ok::<_, ActionError>(())
        })
        .await
        .map_err(|e| ActionError::Internal(e.into()))??;
    }
    let settings = app.settings();
    let checked = gate::refuse_self(app, &settings, &target)
        .await
        .map_err(|e| match e {
            CheckError::Refused(e) => e,
            CheckError::Unresolved(why) => invalid(why),
        })?;

    let name = match spec.name.trim() {
        "" => format!("{} attack", target.host),
        name => name.chars().take(200).collect(),
    };
    let live = Arc::new(Live {
        attack: Mutex::new(Attack {
            id: app.intruder.next_id.fetch_add(1, Ordering::Relaxed),
            name,
            state: "running".into(),
            mode: mode_name(spec.mode).into(),
            target: target.clone(),
            total,
            sent: 0,
            created: now_ms(),
        }),
        control: AttackControl::new(),
        cancel: watch::Sender::new(false),
    });
    let attack = live.snapshot();
    {
        // Counted and entered under one lock, so two starts cannot both take the last place.
        let mut all = app.intruder.live.lock().unwrap();
        room_for_one(&all)?;
        all.insert(attack.id, live.clone());
    }
    let options = SendOptions {
        update_content_length: spec.update_content_length,
        reuse_connections: !spec.new_connection_per_request,
        ..base_options(
            app,
            &settings,
            Some(&checked),
            settings.max_body().min(MAX_BODY),
        )
    };
    let stored = async {
        app.store.insert_attack(attack.clone()).await?;
        kept.store(app, attack.id).await
    };
    match stored.await {
        Ok(()) => {
            let stream = hermaion_sender::run_requests(
                sender_target(&target),
                requests,
                spec.concurrency,
                spec.delay_ms,
                options,
                live.control.clone(),
            );
            app.events.send(Event::IntruderProgress {
                attack: attack.clone(),
                result: None,
            });
            tokio::spawn(run(app.clone(), live, stream, target));
            Ok(attack)
        }
        Err(e) => {
            app.intruder.live.lock().unwrap().remove(&attack.id);
            Err(e.into())
        }
    }
}

/// What an attack was started with, apart from what [`Attack`] has. The template is stored
/// without markers and with positions, whichever form was used.
#[derive(Serialize, Deserialize)]
struct Options {
    positions: Vec<(usize, usize)>,
    concurrency: usize,
    delay_ms: u64,
    update_content_length: bool,
    new_connection_per_request: bool,
}

struct Kept {
    template: Vec<u8>,
    options: Options,
    /// The payload sets as JSON, or why they are not there.
    payloads: Result<String, String>,
}

/// The answer of `GET /api/intruder/attacks/{id}`.
#[derive(Debug, Serialize)]
pub struct Opened {
    pub attack: Attack,
    /// A body for `POST /api/intruder/attacks`, with `payload_sets` null when they were too
    /// large to keep. Null for an attack from before this was stored.
    pub setup: Option<serde_json::Value>,
    pub payloads_note: Option<String>,
}

/// Made on first use here, so a project from before this table works too.
const SETUPS: &str = "CREATE TABLE IF NOT EXISTS attack_setups(
  attack_id INTEGER PRIMARY KEY, template BLOB NOT NULL, options TEXT NOT NULL,
  payloads TEXT, note TEXT)";

impl Kept {
    fn new(spec: &AttackSpec, template: &Template) -> Kept {
        let count: usize = spec.payload_sets.iter().map(Vec::len).sum();
        let bytes: usize = spec.payload_sets.iter().flatten().map(String::len).sum();
        // The quotes and the comma: a cheap lower bound before anything is written out.
        let payloads = (bytes + 3 * count <= MAX_KEPT_PAYLOADS)
            .then(|| serde_json::to_string(&spec.payload_sets).ok())
            .flatten()
            .filter(|json| json.len() <= MAX_KEPT_PAYLOADS)
            .ok_or_else(|| {
                format!(
                    "the payloads were not kept: {count} payloads with {bytes} bytes are more \
                     than the {} MiB stored with an attack",
                    MAX_KEPT_PAYLOADS >> 20
                )
            });
        Kept {
            template: template.baseline(),
            options: Options {
                positions: template.ranges(),
                concurrency: spec.concurrency,
                delay_ms: spec.delay_ms,
                update_content_length: spec.update_content_length,
                new_connection_per_request: spec.new_connection_per_request,
            },
            payloads,
        }
    }

    async fn store(self, app: &App, id: u64) -> anyhow::Result<()> {
        let options = serde_json::to_string(&self.options)?;
        let (payloads, note) = match self.payloads {
            Ok(json) => (Some(json), None),
            Err(note) => (None, Some(note)),
        };
        app.store
            .write(move |c, _| {
                c.execute_batch(SETUPS)?;
                c.execute(
                    "INSERT OR REPLACE INTO attack_setups(attack_id, template, options, payloads, \
                     note) VALUES(?1, ?2, ?3, ?4, ?5)",
                    rusqlite::params![id, self.template, options, payloads, note],
                )?;
                Ok(())
            })
            .await
    }
}

/// Whether this project has the table: reading must not create it.
fn has_setups(c: &rusqlite::Connection) -> rusqlite::Result<bool> {
    c.prepare("SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'attack_setups'")?
        .exists([])
}

pub(crate) async fn open(app: &App, id: u64) -> Result<Opened, ActionError> {
    let attack = find(app, id).await?;
    type Row = (Vec<u8>, String, Option<String>, Option<String>);
    let row: Option<Row> = app
        .store
        .read_settled(move |c| {
            if !has_setups(c)? {
                return Ok(None);
            }
            Ok(c.query_row(
                "SELECT template, options, payloads, note FROM attack_setups WHERE attack_id = ?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?)
        })
        .await?;
    let Some((template, options, payloads, note)) = row else {
        return Ok(Opened {
            attack,
            setup: None,
            payloads_note: None,
        });
    };
    let options: Options = serde_json::from_str(&options).map_err(anyhow::Error::from)?;
    let sets: Option<Vec<Vec<String>>> = payloads
        .map(|p| serde_json::from_str(&p))
        .transpose()
        .map_err(anyhow::Error::from)?;
    let setup = serde_json::json!({
        "name": attack.name,
        "target": attack.target,
        "mode": attack.mode,
        "template_b64": B64.encode(template),
        "positions": options.positions,
        "payload_sets": sets,
        "concurrency": options.concurrency,
        "delay_ms": options.delay_ms,
        "update_content_length": options.update_content_length,
        "new_connection_per_request": options.new_connection_per_request,
    });
    Ok(Opened {
        attack,
        setup: Some(setup),
        payloads_note: note,
    })
}

/// Leaves the list of live attacks when the runner ends, however it ends.
struct Leave<'a>(&'a App, u64);

impl Drop for Leave<'_> {
    fn drop(&mut self) {
        self.0.intruder.live.lock().unwrap().remove(&self.1);
    }
}

async fn cancelled(cancel: &mut watch::Receiver<bool>) {
    let _ = cancel.wait_for(|c| *c).await;
}

async fn run(app: Arc<App>, live: Arc<Live>, mut stream: AttackStream, target: Target) {
    let id = live.snapshot().id;
    let _leave = Leave(&app, id);
    let mut cancel = live.cancel.subscribe();
    let cap = app.settings().max_body();
    let mut waiting: VecDeque<AttackResult> = VecDeque::new();
    let mut unflushed = 0;
    let mut tick = tokio::time::interval(TICK);
    tick.set_missed_tick_behavior(MissedTickBehavior::Delay);

    loop {
        tokio::select! {
            biased;
            // Dropping the stream aborts what is in flight.
            () = cancelled(&mut cancel) => return,
            _ = tick.tick(), if !waiting.is_empty() => publish(&app, &live, &mut waiting),
            result = stream.next(), if waiting.len() < MAX_WAITING => {
                let Some(result) = result else { break };
                let (row, bytes) = record(&app, id, &target, result, cap);
                {
                    // Queued under the lock: whoever sees the new count can read the row.
                    let mut attack = live.attack.lock().unwrap();
                    attack.sent += 1;
                    app.store.put_attack_result(id, attack.sent, row.clone());
                }
                waiting.push_back(row);
                unflushed += bytes;
                if unflushed > FLUSH_BYTES {
                    unflushed = 0;
                    if app.store.write(|_, _| Ok(())).await.is_err() {
                        return;
                    }
                }
            }
        }
    }

    // The last flows are stored and announced before the attack is called done.
    let _ = app.store.write(|_, _| Ok(())).await;
    {
        let mut attack = live.attack.lock().unwrap();
        if attack.state != "stopped" {
            attack.state = "done".into();
            app.store.put_attack_state(id, "done");
        }
    }
    while !waiting.is_empty() {
        tokio::select! {
            biased;
            () = cancelled(&mut cancel) => return,
            _ = tick.tick() => publish(&app, &live, &mut waiting),
        }
    }
    if !*cancel.borrow() {
        app.events.send(Event::IntruderProgress {
            attack: live.snapshot(),
            result: None,
        });
    }
}

fn publish(app: &App, live: &Live, waiting: &mut VecDeque<AttackResult>) {
    if !app.events.has_listeners() {
        // Whoever connects later reads the results from the API first.
        waiting.clear();
        return;
    }
    let attack = live.snapshot();
    for result in waiting.drain(..waiting.len().min(BURST)) {
        app.events.send(Event::IntruderProgress {
            attack: attack.clone(),
            result: Some(result),
        });
    }
}

/// Store one result as a flow. Returns the result row and roughly how many bytes were stored.
fn record(
    app: &App,
    attack_id: u64,
    target: &Target,
    result: hermaion_sender::AttackResult,
    cap: usize,
) -> (AttackResult, usize) {
    let mut flow = new_flow(app, "intruder", target, &result.request);
    let done = finish_flow(&mut flow, &result.outcome, cap);
    let ex = match &result.outcome {
        Ok(ex) => ex,
        Err(e) => &e.partial,
    };
    flow.ts = result.started_ms as i64;
    tracing::debug!("attack {attack_id} request {}: {:?}", result.n, flow.status);
    let row = AttackResult {
        n: result.n,
        payloads: result.payloads,
        flow_id: flow.id,
        status: flow.status,
        resp_len: flow.resp_len,
        duration_ms: flow.duration_ms,
        error: flow.error.clone(),
        reused: flow.reused,
        retried: flow.retried,
    };
    let bytes = result.request.len() + ex.head.len() + ex.body.len();
    let id = flow.id;
    // Already complete, so one insert (and one event) is enough.
    app.store.insert_flow(flow);
    if ex.request.is_empty() {
        app.store
            .put_message(id, MsgKind::Request, stored(&result.request, cap));
    }
    done.store(app, id);
    (row, bytes)
}

pub(crate) async fn list(app: &App) -> Result<Vec<Attack>, ActionError> {
    let mut attacks = app.store.attacks(None).await?;
    for a in &mut attacks {
        if let Some(live) = app.intruder.get(a.id) {
            *a = live.snapshot();
        }
    }
    Ok(attacks)
}

async fn find(app: &App, id: u64) -> Result<Attack, ActionError> {
    if let Some(live) = app.intruder.get(id) {
        return Ok(live.snapshot());
    }
    let found = app.store.attacks(Some(id)).await?.pop();
    found.ok_or_else(|| ActionError::NotFound("no such attack".into()))
}

pub(crate) async fn results(
    app: &App,
    id: u64,
    after_n: u64,
    limit: u32,
) -> Result<AttackResults, ActionError> {
    // Read before the results, so an attack shown as done never lacks its last ones.
    let mut attack = find(app, id).await?;
    let results = app
        .store
        .attack_results(id, after_n, limit.min(1000))
        .await?;
    attack.sent = attack.sent.max(results.last().map_or(0, |r| r.n));
    Ok(AttackResults { attack, results })
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Change {
    Pause,
    Resume,
    Stop,
}

pub(crate) async fn change(app: &App, id: u64, change: Change) -> Result<Attack, ActionError> {
    let live = app.intruder.get(id);
    if let Some(live) = live {
        let all = app.intruder.live.lock().unwrap();
        let mut attack = live.attack.lock().unwrap();
        let state = attack.state.clone();
        if matches!(state.as_str(), "running" | "paused") {
            let next = match change {
                Change::Pause => "paused",
                Change::Resume => "running",
                Change::Stop => "stopped",
            };
            if next == "running" && state == "paused" {
                drop(attack);
                room_for_one(&all)?;
                attack = live.attack.lock().unwrap();
                // It may have finished in between.
                if attack.state != "paused" {
                    return Ok(attack.clone());
                }
            }
            match change {
                Change::Pause => live.control.pause(),
                Change::Resume => live.control.resume(),
                Change::Stop => live.control.stop(),
            }
            attack.state = next.into();
            let attack = attack.clone();
            app.store.put_attack_state(id, next);
            app.events.send(Event::IntruderProgress {
                attack: attack.clone(),
                result: None,
            });
            return Ok(attack);
        }
    }
    let attack = find(app, id).await?;
    if change == Change::Stop {
        return Ok(attack);
    }
    Err(ActionError::Conflict(format!(
        "the attack is already {}",
        attack.state
    )))
}

pub(crate) async fn delete(app: &App, id: u64) -> Result<(), ActionError> {
    if let Some(live) = app.intruder.get(id) {
        live.control.stop();
        live.cancel.send_replace(true);
    }
    app.store
        .write(move |c, _| {
            if has_setups(c)? {
                c.execute("DELETE FROM attack_setups WHERE attack_id = ?1", [id])?;
            }
            Ok(())
        })
        .await?;
    if !app.store.delete_attack(id).await? {
        return Err(ActionError::NotFound("no such attack".into()));
    }
    Ok(())
}
