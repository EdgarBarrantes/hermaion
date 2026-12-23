//! What recording may cost: memory for bodies on their way, disk for a project, and the time
//! the user waits behind recorded traffic. Memory is measured with a counting allocator, so the
//! clients of the big test run in a child process.
mod common;

use std::alloc::{GlobalAlloc, Layout, System};
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::time::{Duration, Instant};

use common::*;
use futures_util::StreamExt;
use hermaion::model::{Flow, MsgKind, StoredMessage};
use reqwest::Method;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

struct Counting;
static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

fn grew(by: usize) {
    PEAK.fetch_max(LIVE.fetch_add(by, Relaxed) + by, Relaxed);
}

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        grew(l.size());
        unsafe { System.alloc(l) }
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        LIVE.fetch_sub(l.size(), Relaxed);
        unsafe { System.dealloc(p, l) }
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, new: usize) -> *mut u8 {
        if new >= l.size() {
            grew(new - l.size());
        } else {
            LIVE.fetch_sub(l.size() - new, Relaxed);
        }
        unsafe { System.realloc(p, l, new) }
    }
}

#[global_allocator]
static A: Counting = Counting;

static ONE_AT_A_TIME: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

const MB: usize = 1 << 20;
const LARGE: usize = 10 * MB;
const CLIENTS: usize = 300;

/// Byte `at` of every large body.
fn pattern(at: usize) -> u8 {
    (at % 251) as u8
}

/// Serves `LARGE` bytes, but nobody gets the last MiB before all `CLIENTS` have asked: so all
/// responses are on their way at the same moment.
async fn large_bodies() -> SocketAddr {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    // Any 64 KiB of the pattern start somewhere in here.
    let data: Arc<Vec<u8>> = Arc::new((0..(64 << 10) + 251).map(pattern).collect());
    let ready = Arc::new(tokio::sync::Barrier::new(CLIENTS));
    tokio::spawn(async move {
        loop {
            let (mut c, _) = l.accept().await.unwrap();
            let (data, ready) = (data.clone(), ready.clone());
            tokio::spawn(async move {
                let _ = c.read(&mut [0; 2048]).await;
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\n\
                     Content-Length: {LARGE}\r\nConnection: close\r\n\r\n"
                );
                c.write_all(head.as_bytes()).await.unwrap();
                let mut at = 0;
                while at < LARGE {
                    if at == LARGE - MB {
                        ready.wait().await;
                    }
                    let from = at % 251;
                    c.write_all(&data[from..from + (64 << 10)]).await.unwrap();
                    at += 64 << 10;
                }
            });
        }
    });
    addr
}

/// The 300 clients: each checks every byte it gets.
#[test]
#[ignore = "run by large_responses_share_a_memory_budget"]
fn clients() {
    let get = |name: &str| std::env::var(name).unwrap().parse::<SocketAddr>().unwrap();
    let (proxy, up) = (get("HERMAION_TEST_PROXY"), get("HERMAION_TEST_UP"));
    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        let mut set = tokio::task::JoinSet::new();
        for i in 0..CLIENTS {
            // One after the other, so that the flow ids tell the age.
            let mut c = TcpStream::connect(proxy).await.unwrap();
            let request = format!("GET http://{up}/large/{i} HTTP/1.1\r\nHost: {up}\r\n\r\n");
            c.write_all(request.as_bytes()).await.unwrap();
            let mut head = Vec::new();
            while !head.ends_with(b"\r\n\r\n") {
                head.push(c.read_u8().await.unwrap());
            }
            set.spawn(async move {
                let (mut buf, mut at) = (vec![0; 64 << 10], 0);
                loop {
                    let n = c.read(&mut buf).await.unwrap();
                    if n == 0 {
                        break;
                    }
                    for (k, b) in buf[..n].iter().enumerate() {
                        assert!(*b == pattern(at + k), "byte {} differs", at + k);
                    }
                    at += n;
                }
                assert_eq!(at, LARGE);
            });
        }
        while let Some(r) = set.join_next().await {
            r.unwrap();
        }
    });
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn large_responses_share_a_memory_budget() {
    let _one = ONE_AT_A_TIME.lock().await;
    let env = start().await;
    let up = large_bodies().await;
    let live = LIVE.load(Relaxed);
    PEAK.store(live, Relaxed);
    let t = Instant::now();
    let status = tokio::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "clients", "--ignored", "--nocapture"])
        .env("HERMAION_TEST_PROXY", env.proxy.to_string())
        .env("HERMAION_TEST_UP", up.to_string())
        .status()
        .await
        .unwrap();
    let peak = (PEAK.load(Relaxed) - live) / MB;
    println!(
        "{CLIENTS} responses of 10 MiB in {:?}: peak +{peak} MiB",
        t.elapsed()
    );
    assert!(
        status.success(),
        "a client did not get what the server sent"
    );
    let store = env.hermaion.app.store.clone();
    store.write(|_, _| Ok(())).await.unwrap();
    let rows: Vec<(u64, u64, bool, u64, Option<String>)> = store
        .read(|c| {
            let mut st = c.prepare(
                "SELECT id, resp_len, truncated, length(body), error FROM flows \
                 JOIN messages ON flow_id = id AND kind = 1 ORDER BY id",
            )?;
            let rows = st.query_map([], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
            })?;
            Ok(rows.collect::<Result<_, _>>()?)
        })
        .await
        .unwrap();
    assert_eq!(rows.len(), CLIENTS);
    let whole = rows.iter().filter(|r| !r.2).count();
    println!("{whole} recorded whole");
    // The budget (256 MiB) and what waits for the disk at the same time.
    assert!(peak < 600, "peak +{peak} MiB");
    assert!((20..CLIENTS / 2).contains(&whole), "{whole} whole");
    for (i, (id, len, truncated, stored, error)) in rows.iter().enumerate() {
        // The length seen is right in any case, and the first ones are complete.
        assert_eq!(*len, LARGE as u64);
        assert_eq!(*truncated, *stored < LARGE as u64, "flow {id}");
        assert!(i >= 20 || !truncated, "flow {id} is one of the first");
        let noted = error.as_deref().is_some_and(|e| e.starts_with("note: "));
        assert_eq!(noted, *truncated, "flow {id}: {error:?}");
        assert!(*stored > 0, "flow {id} kept nothing of its start");
    }
    assert_eq!(env.hermaion.app.budget.used(), 0);
}

fn message(body: usize) -> StoredMessage {
    StoredMessage {
        head: b"HTTP/1.1 200 OK\r\n\r\n".to_vec(),
        body: vec![b'x'; body],
        truncated: false,
    }
}

/// `n` flows as the proxy records them, with a response body each.
fn record(env: &Env, n: usize, body: usize) {
    let store = &env.hermaion.app.store;
    for _ in 0..n {
        let id = store.new_flow_id();
        store.insert_flow(Flow {
            id,
            method: "GET".into(),
            scheme: "http".into(),
            host: "bulk.test".into(),
            port: 80,
            path: "/bulk".into(),
            http_version: "1.1".into(),
            source: "proxy".into(),
            status: Some(200),
            duration_ms: Some(1),
            ..Default::default()
        });
        store.put_message(id, MsgKind::Request, message(0));
        store.put_message(id, MsgKind::Response, message(body));
    }
}

/// Changing the scope and clearing the history do not wait for queued traffic, and still hold
/// for the flows in the queue, as if they had waited.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn scope_and_delete_overtake_a_full_queue() {
    let _one = ONE_AT_A_TIME.lock().await;
    let env = start().await;
    let scope = json!({"include": [{"host": "bulk.test"}], "exclude": []});
    record(&env, 1000, 200 << 10);
    let queued = env.hermaion.app.store.queued() / MB;
    let t = Instant::now();
    env.put("/scope", scope).await;
    let scoped = t.elapsed();
    let left = env.hermaion.app.store.queued() / MB;
    println!("PUT /scope: {scoped:?}, {queued} MiB queued before, {left} after");
    assert!(left > 0, "the scope waited for the queue");
    record(&env, 1, 10);
    env.hermaion.app.store.write(|_, _| Ok(())).await.unwrap();
    let list = env.get("/flows?scope_only=1&limit=1").await;
    assert_eq!(list["total"], 1001);

    // Some by id, one of them certainly still queued.
    record(&env, 1000, 200 << 10);
    let deleted = env
        .api(Method::DELETE, "/flows", Some(json!({"ids": [5, 2001]})))
        .await;
    assert_eq!(deleted["deleted"], 1);
    assert!(env.hermaion.app.store.queued() > 0);
    env.hermaion.app.store.write(|_, _| Ok(())).await.unwrap();
    assert_eq!(env.get("/flows?limit=1").await["total"], 1999);

    record(&env, 1000, 200 << 10);
    let queued = env.hermaion.app.store.queued() / MB;
    let (mut events, _) = tokio_tungstenite::connect_async(format!("ws://{}/api/events", env.app))
        .await
        .unwrap();
    let t = Instant::now();
    env.api(Method::DELETE, "/flows", None).await;
    let cleared = t.elapsed();
    let left = env.hermaion.app.store.queued() / MB;
    println!("DELETE /flows: {cleared:?}, {queued} MiB queued before, {left} after");
    assert!(left > 0, "the deletion waited for the queue");
    // What is recorded from now on stays.
    record(&env, 3, 10);
    env.hermaion.app.store.write(|_, _| Ok(())).await.unwrap();
    assert_eq!(env.get("/flows").await["total"], 3);
    let bodies: u64 = env
        .hermaion
        .app
        .store
        .read(|c| Ok(c.query_row("SELECT COUNT(*) FROM messages", [], |r| r.get(0))?))
        .await
        .unwrap();
    assert_eq!(bodies, 6);
    // After `flows.cleared` only the new ones are announced.
    let mut new = None;
    while new != Some(3) {
        let m = tokio::time::timeout(Duration::from_secs(10), events.next()).await;
        let m = m.expect("no event").unwrap().unwrap();
        let e: Value = serde_json::from_str(m.to_text().unwrap()).unwrap();
        match e["type"].as_str() {
            Some("flows.cleared") => new = Some(0),
            Some("flow.new") => new = new.map(|n| n + 1),
            _ => {}
        }
    }
}

/// A full project keeps its flows and heads and goes on proxying; making room or a higher
/// limit brings the bodies back.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_full_project_stops_storing_bodies() {
    let _one = ONE_AT_A_TIME.lock().await;
    let env = start().await;
    let up = http_upstream().await;
    let client = env.client().build().unwrap();
    let (mut events, _) = tokio_tungstenite::connect_async(format!("ws://{}/api/events", env.app))
        .await
        .unwrap();
    let mut change = async || loop {
        let m = tokio::time::timeout(Duration::from_secs(10), events.next()).await;
        let m = m.expect("no storage.changed").unwrap().unwrap();
        let e: Value = serde_json::from_str(m.to_text().unwrap()).unwrap();
        if e["type"] == "storage.changed" {
            return e["storage"].clone();
        }
    };
    let fetch = async |tag: &str| {
        let url = format!("http://{up}/big?{tag}");
        let body = client.get(url).send().await.unwrap().bytes().await.unwrap();
        assert_eq!(body.len(), BIG);
        let flow = env.flow(&format!("/big?{tag}")).await;
        assert_eq!(
            (&flow["resp_len"], &flow["status"]),
            (&json!(BIG), &json!(200))
        );
        let m = &flow["response"];
        assert!(m["head_len"].as_u64().unwrap() > 0);
        assert_eq!(m["truncated"], m["body_len"] == 0);
        m["body_len"] == BIG
    };
    env.put("/settings", json!({"max_project_mb": 20})).await;
    let storage = env.get("/status").await["storage"].clone();
    assert_eq!(
        (&storage["limit_bytes"], &storage["full"]),
        (&json!(20 * MB), &json!(false))
    );
    let mut stored = 0;
    while fetch(&format!("a{stored}")).await {
        stored += 1;
    }
    assert_eq!(stored, 6, "of 3 MiB each");
    let told = change().await;
    assert_eq!(told["full"], true);
    let status = env.get("/status").await["storage"].clone();
    assert_eq!(status["full"], true);
    assert!(
        status["used_bytes"].as_u64().unwrap() < 20 * MB as u64,
        "{status}"
    );
    // It stays that way for small bodies too, instead of changing with each.
    client
        .get(format!("http://{up}/small"))
        .send()
        .await
        .unwrap();
    let small = env.flow("/small").await;
    assert_eq!(
        (
            &small["response"]["truncated"],
            &small["response"]["body_len"]
        ),
        (&json!(true), &json!(0))
    );

    // A higher limit.
    env.put("/settings", json!({"max_project_mb": 40})).await;
    assert_eq!(change().await["full"], false);
    assert!(fetch("b").await);
    // A lower one, below what is there.
    env.put("/settings", json!({"max_project_mb": 10})).await;
    assert_eq!(change().await["full"], true);
    assert!(!fetch("c").await);
    // Room: the file does not shrink, but what is freed counts.
    env.api(Method::DELETE, "/flows", None).await;
    assert_eq!(change().await["full"], false);
    assert!(fetch("d").await);
    // No limit.
    env.put("/settings", json!({"max_project_mb": 0})).await;
    for i in 0..5 {
        assert!(fetch(&format!("e{i}")).await);
    }
    assert_eq!(env.get("/status").await["storage"]["limit_bytes"], 0);
}

/// WebSocket messages of a full project are listed with their length and without content.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_full_project_counts_websocket_messages_only() {
    use hermaion::store::WsRow;
    let _one = ONE_AT_A_TIME.lock().await;
    let env = start().await;
    env.put("/settings", json!({"max_project_mb": 1})).await;
    record(&env, 1, 2 * MB);
    let store = &env.hermaion.app.store;
    let row = |opcode, data: &[u8]| WsRow {
        ts: 1,
        outgoing: true,
        opcode,
        data: data.to_vec(),
        len: data.len() as u64,
    };
    store
        .record_ws(
            1,
            vec![row("text", b"hello"), row("notice", b"said by Hermaion")],
        )
        .await;
    let page = env.get("/flows/1/ws").await;
    let m = &page["messages"];
    assert_eq!((&m[0]["len"], &m[0]["stored"]), (&json!(5), &json!(0)));
    assert_eq!(m[1]["stored"], "said by Hermaion".len());
}
