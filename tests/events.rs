//! The event socket's contract, seen by a client: every place taken, and the steps of the
//! intercept queue. `Reference` follows the "Events" section of docs/ARCHITECTURE.md word for
//! word, and nothing else, so what it needs is what the section has to say.

mod common;

use std::collections::VecDeque;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use common::*;
use futures_util::StreamExt;
use hermaion::events::Events;
use hermaion::intercept::{Decision, Intercept, Kind, MAX_HELD_BYTES};
use hermaion::model::{Flow, StoredMessage};
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::Message;

async fn connect(
    env: &Env,
) -> tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>> {
    let url = format!("ws://{}/api/events", env.app);
    tokio_tungstenite::connect_async(url)
        .await
        .expect("the handshake succeeds even with no place left")
        .0
}

/// A page is told nothing about a refused handshake, so the refusal is a close code.
#[tokio::test]
async fn one_subscriber_too_many_gets_a_close_code() {
    let env = start().await;
    let mut open = Vec::new();
    for _ in 0..32 {
        open.push(connect(&env).await);
    }
    for _ in 0..3 {
        let mut extra = connect(&env).await;
        let first = tokio::time::timeout(Duration::from_secs(5), extra.next()).await;
        let Ok(Some(Ok(Message::Close(Some(why))))) = first else {
            panic!("not refused: {first:?}");
        };
        assert_eq!(u16::from(why.code), 4009);
        assert_eq!(why.reason.as_str(), "too many subscribers");
    }
    // The refused ones took no place: one that leaves makes room for one.
    drop(open.pop());
    let mut last = loop {
        let mut ws = connect(&env).await;
        let refused = tokio::time::timeout(Duration::from_millis(300), ws.next()).await;
        if refused.is_err() {
            break ws;
        }
    };
    env.put("/intercept", json!({"enabled": true})).await;
    for ws in open.iter_mut().chain([&mut last]) {
        let next = tokio::time::timeout(Duration::from_secs(5), ws.next()).await;
        let text = next.unwrap().unwrap().unwrap();
        assert!(text.to_text().unwrap().contains("intercept.changed"));
    }
}

/// The client of the contract. `state` is an `InterceptState`, `None` before the first load.
#[derive(Default)]
struct Reference {
    state: Option<Value>,
    /// Events that came while `GET /intercept` was under way.
    kept: Vec<Value>,
    loading: bool,
    loads: usize,
}

impl Reference {
    fn load(&mut self) {
        self.loading = true;
        self.loads += 1;
        self.kept.clear();
    }

    fn event(&mut self, e: Value) {
        if self.loading {
            return self.kept.push(e);
        }
        let state = self.state.as_mut().expect("loaded once");
        let (have, seq) = (state["seq"].as_u64().unwrap(), e["seq"].as_u64().unwrap());
        if seq <= have {
            return;
        }
        if seq != have + 1 {
            self.load();
            return self.kept.push(e);
        }
        let queue = state["queue"].as_array_mut().unwrap();
        if !e["added"].is_null() {
            queue.push(e["added"].clone());
        }
        let removed = e["removed"].as_array().unwrap();
        queue.retain(|i| !removed.contains(&i["id"]));
        for field in [
            "enabled",
            "responses",
            "scope_only",
            "seq",
            "queued",
            "passed",
        ] {
            state[field] = e[field].clone();
        }
    }

    fn loaded(&mut self, answer: Value) {
        self.loading = false;
        self.state = Some(answer);
        for e in std::mem::take(&mut self.kept) {
            self.event(e);
        }
    }
}

/// xorshift: the same sequence for the same seed.
struct Dice(u64);

impl Dice {
    fn below(&mut self, n: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % n
    }
}

/// The state without messages, as `GET /intercept?bodies=0` gives it.
fn state(i: &Intercept) -> Value {
    let mut v = serde_json::to_value(i.state_with_queue(false)).unwrap();
    for item in v["queue"].as_array_mut().unwrap() {
        assert!(item["message"].is_null());
        item.as_object_mut().unwrap().remove("message");
    }
    v
}

type Held = Pin<Box<dyn Future<Output = Decision> + Send>>;

fn hold(i: &Arc<Intercept>, id: u64, kind: Kind, body: usize) -> Held {
    let i = i.clone();
    Box::pin(async move {
        let flow = Flow {
            id,
            ..Default::default()
        };
        let msg = StoredMessage {
            head: b"GET / HTTP/1.1\r\n\r\n".to_vec(),
            body: vec![0; body],
            truncated: false,
        };
        i.hold(kind, &flow, msg).await
    })
}

/// Random steps of every kind, a queue that is often full, events that get lost, and answers
/// of `GET /intercept` that arrive late: the client always ends up with the server's state, and
/// it only reloads when something was really lost.
#[tokio::test]
async fn a_client_that_loses_events_always_recovers() {
    let mut passed_only = 0;
    for seed in 1..=300u64 {
        let mut dice = Dice(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15));
        // A third of the runs lose nothing.
        let loses = !seed.is_multiple_of(3);
        let events = Events::default();
        let mut feed = events.subscribe();
        let server = Arc::new(Intercept::new(events.clone()));
        server.configure(Some(true), Some(true), None);
        let mut held: Vec<Held> = Vec::new();
        let mut client = Reference::default();
        client.load();
        // An answer on its way: taken from the server now, given to the client later.
        let mut answer: Option<Value> = None;
        let mut wire: VecDeque<Value> = VecDeque::new();
        let mut last_seq = 0;
        for step in 0..200u64 {
            match dice.below(12) {
                0..=4 => {
                    let kind = if dice.below(2) == 0 {
                        Kind::Request
                    } else {
                        Kind::Response
                    };
                    // One message of this size fills the queue: what follows passes.
                    let body = if dice.below(6) == 0 {
                        MAX_HELD_BYTES
                    } else {
                        0
                    };
                    let mut one = hold(&server, step, kind, body);
                    if futures_util::poll!(&mut one).is_pending() {
                        held.push(one);
                    }
                }
                5 | 6 if !held.is_empty() => {
                    // The client of a held message leaves.
                    let at = dice.below(held.len() as u64) as usize;
                    drop(held.swap_remove(at));
                }
                7 | 8 => {
                    if let Some(first) = server.summaries().first() {
                        server.forward(first.id, None);
                    }
                }
                9 => {
                    server.forward_all();
                }
                10 => {
                    let on = dice.below(4) != 0;
                    server.configure(Some(on), Some(dice.below(3) != 0), Some(!on));
                }
                _ => server.configure(Some(true), Some(true), Some(false)),
            }
            while let Some(Ok(e)) = futures_util::FutureExt::now_or_never(feed.recv()) {
                let e = serde_json::to_value(&*e).unwrap();
                let seq = e["seq"].as_u64().unwrap();
                assert_eq!(seq, last_seq + 1, "seed {seed}: two events share a number");
                last_seq = seq;
                passed_only += usize::from(
                    e["added"].is_null() && e["removed"].as_array().unwrap().is_empty(),
                );
                if !(loses && dice.below(5) == 0) {
                    wire.push_back(e);
                }
            }
            while !wire.is_empty() && dice.below(3) != 0 {
                client.event(wire.pop_front().unwrap());
            }
            if client.loading && dice.below(3) == 0 {
                match answer.take() {
                    None => answer = Some(state(&server)),
                    Some(a) => client.loaded(a),
                }
            }
        }
        // One last change that does arrive, then quiet.
        server.configure(Some(true), None, None);
        let e = feed.recv().await.unwrap();
        wire.push_back(serde_json::to_value(&*e).unwrap());
        wire.into_iter().for_each(|e| client.event(e));
        if client.loading {
            client.loaded(answer.unwrap_or_else(|| state(&server)));
        }
        if client.loading {
            client.loaded(state(&server));
        }
        assert_eq!(client.state.unwrap(), state(&server), "seed {seed}");
        assert!(
            loses || client.loads == 1,
            "seed {seed} reloaded for nothing"
        );
    }
    assert!(passed_only > 1000, "{passed_only}");
}

#[tokio::test]
async fn the_queue_can_be_read_without_messages() {
    let env = start().await;
    let up = http_upstream().await;
    env.put("/intercept", json!({"enabled": true})).await;
    let request = env.client().build().unwrap();
    let request = request.post(format!("http://{up}/held")).body("content");
    let pending = tokio::spawn(request.send());
    let with = env.held(1).await.remove(0);
    assert!(raw(&with["message"]).ends_with("content"));
    let without = env.get("/intercept?bodies=0").await;
    assert_eq!(without["queue"][0]["id"], with["id"]);
    assert_eq!(without["queue"][0]["summary"]["path"], "/held");
    assert_eq!(without["queue"][0]["message"], Value::Null);
    assert_eq!(without["queued"], 1);
    let put = env.put("/intercept?bodies=0", json!({})).await;
    assert_eq!(put["queue"][0]["message"], Value::Null);
    let one = env.get(&format!("/intercept/{}", with["id"])).await;
    assert_eq!(one["message"], with["message"]);
    env.post("/intercept/forward_all", json!({})).await;
    assert_eq!(pending.await.unwrap().unwrap().status(), 200);
}
