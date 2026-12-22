//! A hostile page or server must not grow memory or disk without limit, or stall the API.
//!
//! Memory is measured with a counting allocator. The clients and servers of a test live in the
//! same process, so they use small fixed buffers and the live size before a test is subtracted.
//! The tests share the counters and therefore run one at a time.
mod common;

use std::alloc::{GlobalAlloc, Layout, System};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::time::{Duration, Instant};

use base64::{Engine, engine::general_purpose::STANDARD as B64};
use common::*;
use futures_util::StreamExt;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::timeout;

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

/// Growth of the heap since this was made, in MiB.
struct Heap(usize);

impl Heap {
    fn start() -> Heap {
        let live = LIVE.load(Relaxed);
        PEAK.store(live, Relaxed);
        Heap(live)
    }
    fn live(&self) -> usize {
        LIVE.load(Relaxed).saturating_sub(self.0) >> 20
    }
    fn peak(&self) -> usize {
        PEAK.load(Relaxed).saturating_sub(self.0) >> 20
    }
}

/// A WebSocket server that answers 101 and then writes `frames`, `repeat` times.
async fn ws_server(extensions: &'static str, frames: Vec<u8>, repeat: usize) -> SocketAddr {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move {
        let (mut c, _) = l.accept().await.unwrap();
        let _ = c.read(&mut [0; 4096]).await;
        let _ = c.write_all(SWITCH.as_bytes()).await;
        let _ = c.write_all(format!("{extensions}\r\n").as_bytes()).await;
        for _ in 0..repeat {
            if c.write_all(&frames).await.is_err() {
                return;
            }
        }
        tokio::time::sleep(Duration::from_secs(600)).await;
    });
    addr
}

const SWITCH: &str =
    "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n";
const DEFLATE: &str = "Sec-WebSocket-Extensions: permessage-deflate\r\n";

/// Open a WebSocket through the proxy; returns the socket after the 101 head.
async fn ws_open(env: &Env, up: SocketAddr) -> TcpStream {
    let mut c = TcpStream::connect(env.proxy).await.unwrap();
    c.write_all(
        format!(
            "GET http://{up}/ws HTTP/1.1\r\nHost: {up}\r\nUpgrade: websocket\r\n\
             Connection: Upgrade\r\nSec-WebSocket-Key: AAAAAAAAAAAAAAAAAAAAAA==\r\n\
             Sec-WebSocket-Version: 13\r\n\r\n"
        )
        .as_bytes(),
    )
    .await
    .unwrap();
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        head.push(c.read_u8().await.unwrap());
    }
    assert!(head.starts_with(b"HTTP/1.1 101"));
    c
}

/// Read `repeat` copies of `frames`, checking every byte.
async fn expect_frames(c: &mut TcpStream, frames: &[u8], repeat: usize) {
    let mut buf = vec![0u8; 1 << 16];
    let (mut at, mut left) = (0, frames.len() * repeat);
    while left > 0 {
        let n = timeout(Duration::from_secs(60), c.read(&mut buf))
            .await
            .expect("the relay stalled")
            .unwrap();
        assert!(n > 0, "closed with {left} bytes to come");
        let mut got = &buf[..n];
        while !got.is_empty() {
            let k = got.len().min(frames.len() - at);
            assert!(got[..k] == frames[at..at + k], "relayed bytes differ");
            at = (at + k) % frames.len();
            got = &got[k..];
        }
        left -= n;
    }
}

fn frame(first: u8, payload: &[u8]) -> Vec<u8> {
    let mut f = vec![first, 127];
    f.extend_from_slice(&(payload.len() as u64).to_be_bytes());
    f.extend_from_slice(payload);
    f
}

/// A raw-deflate message as permessage-deflate sends it.
fn deflated(plain: &[u8]) -> Vec<u8> {
    use flate2::{Compress, Compression, FlushCompress};
    let mut z = Compress::new(Compression::best(), false);
    let mut out = Vec::with_capacity(plain.len() / 100 + 1024);
    z.compress_vec(plain, &mut out, FlushCompress::Sync)
        .unwrap();
    assert!(out.ends_with(&[0, 0, 0xff, 0xff]));
    out.truncate(out.len() - 4);
    out
}

fn disk(env: &Env) -> u64 {
    ["projects/test.db", "projects/test.db-wal"]
        .iter()
        .filter_map(|f| std::fs::metadata(env.dir.path().join(f)).ok())
        .map(|m| m.len() >> 20)
        .sum()
}

/// The slowest `/api/status` while `work` runs.
async fn slowest_status(env: &Env, work: impl Future<Output = ()>) -> Duration {
    tokio::pin!(work);
    let mut worst = Duration::ZERO;
    loop {
        tokio::select! {
            () = &mut work => return worst,
            () = tokio::time::sleep(Duration::from_millis(100)) => {
                let t = Instant::now();
                env.get("/status").await;
                worst = worst.max(t.elapsed());
            }
        }
    }
}

type Subscriber = tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<TcpStream>>;

async fn subscribe(env: &Env) -> Subscriber {
    tokio_tungstenite::connect_async(format!("ws://{}/api/events", env.app))
        .await
        .unwrap()
        .0
}

async fn next_event(ws: &mut Subscriber, kind: &str) -> Value {
    loop {
        let m = timeout(Duration::from_secs(10), ws.next())
            .await
            .unwrap_or_else(|_| panic!("no {kind} event"))
            .unwrap()
            .unwrap();
        let v: Value = serde_json::from_str(m.to_text().unwrap()).unwrap();
        if v["type"] == kind {
            return v;
        }
    }
}

async fn ws_records(env: &Env) -> Vec<Value> {
    let id = env.get("/flows?limit=1").await["flows"][0]["id"].clone();
    let (mut all, mut after) = (Vec::new(), json!(0));
    loop {
        let page = env
            .get(&format!("/flows/{id}/ws?limit=5000&after_id={after}"))
            .await;
        all.extend(page["messages"].as_array().unwrap().iter().cloned());
        if page["more"] != true {
            return all;
        }
        after = all.last().unwrap()["id"].clone();
    }
}

/// Backend High 1: tiny frames cost more to record than to send.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_flood_of_tiny_frames_is_bounded() {
    let _one = ONE_AT_A_TIME.lock().await;
    let env = start().await;
    let frames = [0x8a, 0x00].repeat(32 * 1024);
    let repeat = 100; // 3.3 million empty pongs, 6.5 MB on the wire
    let up = ws_server("", frames.clone(), repeat).await;
    let mut c = ws_open(&env, up).await;
    let heap = Heap::start();
    let worst = slowest_status(&env, expect_frames(&mut c, &frames, repeat)).await;
    let t = Instant::now();
    env.get("/status").await;
    let after = t.elapsed();
    println!(
        "flood: peak +{} MiB, slowest status {worst:?}, status after {after:?}, disk {} MiB",
        heap.peak(),
        disk(&env)
    );
    assert!(heap.peak() < 100, "peak +{} MiB", heap.peak());
    assert!(worst.max(after) < Duration::from_secs(1));
    assert!(disk(&env) < 100);
}

/// Backend High 1, with the disk standing still: the recorded connections wait, nothing is lost,
/// and neither the API nor a plain request waits with them.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_stalled_disk_slows_only_what_is_recorded_in_bulk() {
    let _one = ONE_AT_A_TIME.lock().await;
    let env = start().await;
    let web = http_upstream().await;
    let f = frame(0x82, &[b'x'; 1 << 20]);
    let mut open = Vec::new();
    for _ in 0..4 {
        let up = ws_server("", f.clone(), 50).await;
        open.push(ws_open(&env, up).await);
    }
    env.get("/status").await;
    let heap = Heap::start();
    let store = env.hermes.app.store.clone();
    let stall = tokio::spawn(async move {
        store
            .write(|_, _| {
                std::thread::sleep(Duration::from_secs(4));
                Ok(())
            })
            .await
            .unwrap();
    });
    let mut readers = tokio::task::JoinSet::new();
    for mut c in open {
        let f = f.clone();
        readers.spawn(async move { expect_frames(&mut c, &f, 50).await });
    }
    tokio::time::sleep(Duration::from_secs(1)).await;
    let t = Instant::now();
    env.get("/status").await;
    let status = t.elapsed();
    let t = Instant::now();
    let client = env.client().build().unwrap();
    client
        .get(format!("http://{web}/quick"))
        .send()
        .await
        .unwrap();
    let plain = t.elapsed();
    assert!(
        !stall.is_finished(),
        "the machine is too slow for this test"
    );
    println!(
        "stalled disk: live +{} MiB, status {status:?}, a plain request {plain:?}",
        heap.live()
    );
    assert!(status < Duration::from_secs(1), "status took {status:?}");
    assert!(plain < Duration::from_secs(1), "a request took {plain:?}");
    while let Some(r) = readers.join_next().await {
        r.unwrap();
    }
    println!("stalled disk: peak +{} MiB", heap.peak());
    assert!(heap.peak() < 100, "peak +{} MiB", heap.peak());
    env.flow("/quick").await;
    stall.await.unwrap();
}

/// Ordinary requests also wait once the queue is full, and all of them are recorded.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn requests_wait_for_a_full_queue_and_none_is_lost() {
    let _one = ONE_AT_A_TIME.lock().await;
    let env = start().await;
    let web = http_upstream().await;
    let store = env.hermes.app.store.clone();
    let stall = tokio::spawn(async move {
        store
            .write(|_, _| {
                std::thread::sleep(Duration::from_secs(4));
                Ok(())
            })
            .await
    });
    let heap = Heap::start();
    let mut set = tokio::task::JoinSet::new();
    // 8 connections, 20 responses of 3 MiB each: 480 MiB offered while the disk stands still.
    for _ in 0..8 {
        let mut c = TcpStream::connect(env.proxy).await.unwrap();
        set.spawn(async move {
            let mut buf = vec![0; 1 << 16];
            for _ in 0..20 {
                c.write_all(
                    format!("GET http://{web}/big HTTP/1.1\r\nHost: {web}\r\n\r\n").as_bytes(),
                )
                .await
                .unwrap();
                while !matches!(c.read_u8().await.unwrap(), b'\n')
                    || c.read_u8().await.unwrap() != b'\r'
                {}
                c.read_u8().await.unwrap();
                let mut got = 0;
                while got < BIG {
                    let n = timeout(Duration::from_secs(30), c.read(&mut buf))
                        .await
                        .unwrap()
                        .unwrap();
                    assert!(n > 0);
                    got += n;
                }
            }
        });
    }
    while let Some(r) = set.join_next().await {
        r.unwrap();
    }
    println!("full queue: peak +{} MiB", heap.peak());
    assert!(heap.peak() < 300, "peak +{} MiB", heap.peak());
    stall.await.unwrap().unwrap();
    // A count that saw every write.
    let store = env.hermes.app.store.clone();
    store.write(|_, _| Ok(())).await.unwrap();
    let list = env.get("/flows?limit=1000").await;
    assert_eq!(list["total"], 160);
    for f in list["flows"].as_array().unwrap() {
        assert_eq!(f["resp_len"], BIG);
    }
    let cut: u64 = store
        .write(|c, _| {
            Ok(
                c.query_row("SELECT COUNT(*) FROM messages WHERE truncated", [], |r| {
                    r.get(0)
                })?,
            )
        })
        .await
        .unwrap();
    assert_eq!(cut, 0, "bodies were left out");
}

/// Backend High 2: 2 MB on the wire, 2 GiB inflated.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn compressed_messages_are_recorded_up_to_a_cap() {
    let _one = ONE_AT_A_TIME.lock().await;
    let env = start().await;
    let f = frame(0xc2, &deflated(&vec![0u8; 10 << 20]));
    let n = 200;
    let up = ws_server(DEFLATE, f.clone(), n).await;
    let mut events = subscribe(&env).await;
    tokio::spawn(async move { while events.next().await.is_some() {} });
    tokio::time::sleep(Duration::from_millis(200)).await;
    let heap = Heap::start();
    let t = Instant::now();
    let mut c = ws_open(&env, up).await;
    let worst = slowest_status(&env, expect_frames(&mut c, &f, n)).await;
    println!(
        "deflate: relayed in {:?}, peak +{} MiB, disk {} MiB, slowest status {worst:?}",
        t.elapsed(),
        heap.peak(),
        disk(&env)
    );
    assert!(heap.peak() < 100, "peak +{} MiB", heap.peak());
    assert!(disk(&env) < 200, "{} MiB on disk", disk(&env));
    let records = ws_records(&env).await;
    let first = &records[0];
    assert_eq!(first["len"], 10 << 20);
    assert_eq!(first["stored"], 1 << 20);
    let data = B64.decode(first["data_b64"].as_str().unwrap()).unwrap();
    assert!(data.len() == 1 << 20 && data.iter().all(|b| *b == 0));
    let last = records.last().unwrap();
    assert_eq!(last["opcode"], "notice");
    let text = B64.decode(last["data_b64"].as_str().unwrap()).unwrap();
    assert!(String::from_utf8_lossy(&text).contains("stopped recording"));
}

/// Many connections share one allowance for messages that inflate out of proportion.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_used_up_allowance_cuts_what_inflates_most() {
    let _one = ONE_AT_A_TIME.lock().await;
    let env = start().await;
    env.hermes.app.store.ws_excess.store(1 << 30, Relaxed);
    let bomb = deflated(&vec![0u8; 1 << 20]);
    let text: String = (0..300).map(|i| format!("{{\"row\":{i}}},")).collect();
    let frames = [
        frame(0xc2, &bomb),
        frame(0x81, b"in between"),
        frame(0xc1, &deflated(text.as_bytes())),
    ]
    .concat();
    let up = ws_server(DEFLATE, frames.clone(), 1).await;
    let mut c = ws_open(&env, up).await;
    expect_frames(&mut c, &frames, 1).await;
    let m = ws_records(&env).await;
    assert_eq!(
        (&m[0]["len"], &m[0]["stored"]),
        (&json!(1 << 20), &json!(32 * bomb.len()))
    );
    // Ordinary compression is not touched.
    assert_eq!(m[2]["stored"], m[2]["len"]);
    assert_eq!(m[2]["len"], text.len());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn unknown_opcodes_are_not_called_text() {
    let _one = ONE_AT_A_TIME.lock().await;
    let env = start().await;
    let frames = [&[0x83, 1, b'a'][..], &[0x8f, 1, b'b'], &[0x81, 1, b'c']].concat();
    let up = ws_server("", frames.clone(), 1).await;
    let mut c = ws_open(&env, up).await;
    expect_frames(&mut c, &frames, 1).await;
    let kinds: Vec<Value> = ws_records(&env)
        .await
        .iter()
        .map(|m| m["opcode"].clone())
        .collect();
    assert_eq!(kinds, ["other", "other", "text"]);
}

async fn many_requests(env: &Env, up: SocketAddr, n: usize) -> Vec<TcpStream> {
    let mut socks = Vec::new();
    for i in 0..n {
        let mut c = TcpStream::connect(env.proxy).await.unwrap();
        c.write_all(
            format!("GET http://{up}/echo?n={i} HTTP/1.1\r\nHost: {up}\r\n\r\n").as_bytes(),
        )
        .await
        .unwrap();
        socks.push(c);
    }
    socks
}

/// Backend High 5: the queue is capped, and an event says what changed, not the whole queue.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_intercept_queue_is_capped_and_announced_in_steps() {
    let _one = ONE_AT_A_TIME.lock().await;
    let env = start().await;
    let up = http_upstream().await;
    env.put("/settings", json!({"max_proxy_connections": 4000}))
        .await;
    // What as many connections cost by themselves, with their servers and clients.
    let heap = Heap::start();
    let mut plain = many_requests(&env, up, 1500).await;
    for c in &mut plain {
        c.read_exact(&mut [0; 12]).await.unwrap();
    }
    let connections = heap.live();
    drop(plain);
    tokio::time::sleep(Duration::from_secs(1)).await;
    let mut events = subscribe(&env).await;
    env.put("/intercept", json!({"enabled": true})).await;
    let start_seq = next_event(&mut events, "intercept.changed").await["seq"]
        .as_u64()
        .unwrap_or(0);
    let total = 1500;
    let heap = Heap::start();
    let mut socks = many_requests(&env, up, total).await;
    let mut state = Value::Null;
    for _ in 0..200 {
        state = env.get("/intercept").await;
        if state["queue"].as_array().unwrap().len() + state["passed"].as_u64().unwrap_or(0) as usize
            >= total
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    println!(
        "intercept: {total} requests, live +{} MiB, of which the connections {connections} MiB",
        heap.live()
    );
    assert!(heap.live() < connections + 25, "live +{} MiB", heap.live());
    let queue = state["queue"].as_array().unwrap();
    assert_eq!((queue.len(), &state["passed"]), (500, &json!(total - 500)));
    assert_eq!(state["queued"], 500);

    // The steps rebuild the same queue.
    let mut ids = std::collections::BTreeSet::new();
    let mut seq = start_seq;
    let mut largest = 0;
    let mut apply = |e: &Value, ids: &mut std::collections::BTreeSet<u64>| {
        let s = e["seq"].as_u64().unwrap();
        assert!(s == seq || s == seq + 1, "a step is missing: {seq} to {s}");
        seq = s;
        largest = largest.max(e.to_string().len());
        if let Some(a) = e["added"].as_object() {
            assert_eq!(a["summary"]["host"], "127.0.0.1");
            ids.insert(a["id"].as_u64().unwrap());
        }
        for id in e["removed"].as_array().unwrap() {
            ids.remove(&id.as_u64().unwrap());
        }
        assert_eq!(e["queued"], ids.len());
        e["passed"].as_u64().unwrap()
    };
    while apply(
        &next_event(&mut events, "intercept.changed").await,
        &mut ids,
    ) < 1000
    {}
    let held: std::collections::BTreeSet<u64> =
        queue.iter().map(|i| i["id"].as_u64().unwrap()).collect();
    assert_eq!(ids, held);
    env.post("/intercept/forward_all", json!({})).await;
    while !ids.is_empty() {
        apply(
            &next_event(&mut events, "intercept.changed").await,
            &mut ids,
        );
    }
    assert!(largest < 8192, "an event of {largest} bytes");
    // The held and the passed are all answered.
    for c in &mut socks {
        let mut b = [0; 12];
        timeout(Duration::from_secs(20), c.read_exact(&mut b))
            .await
            .expect("a request was not answered")
            .unwrap();
        assert_eq!(&b, b"HTTP/1.1 200");
    }
}

/// `GET /intercept` carries messages up to a limit; the others are read one by one.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_intercept_list_does_not_unpack_everything() {
    let _one = ONE_AT_A_TIME.lock().await;
    let env = start().await;
    let up = http_upstream().await;
    env.put("/intercept", json!({"enabled": true})).await;
    // Each shows as 10 MiB.
    let mut z = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    std::io::Write::write_all(&mut z, &vec![0; 10 << 20]).unwrap();
    let body = z.finish().unwrap();
    let mut socks = Vec::new();
    for _ in 0..12 {
        let mut c = TcpStream::connect(env.proxy).await.unwrap();
        c.write_all(
            format!(
                "POST http://{up}/bomb HTTP/1.1\r\nHost: {up}\r\nContent-Encoding: gzip\r\nContent-Length: {}\r\n\r\n",
                body.len()
            )
            .as_bytes(),
        )
        .await
        .unwrap();
        c.write_all(&body).await.unwrap();
        socks.push(c);
    }
    for _ in 0..200 {
        if env.get("/status").await["intercept"]["queued"] == 12 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let state = env.get("/intercept").await;
    let queue = state["queue"].as_array().unwrap();
    let shown = queue.iter().filter(|i| !i["message"].is_null()).count();
    assert_eq!((queue.len(), shown), (12, 2), "16 MiB is reached by two");
    let last = &queue[11];
    let one = env.get(&format!("/intercept/{}", last["id"])).await;
    assert_eq!(one["flow_id"], last["flow_id"]);
    assert_eq!(one["message"]["body_len"], 10 << 20);
}

/// Backend High 6: whoever stops reading is cut off and pins next to nothing meanwhile.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_stuck_subscriber_is_disconnected() {
    let _one = ONE_AT_A_TIME.lock().await;
    let env = start().await;
    let mut stuck = TcpStream::connect(env.app).await.unwrap();
    stuck
        .write_all(
            format!(
                "GET /api/events HTTP/1.1\r\nHost: {}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\
                 Sec-WebSocket-Version: 13\r\nSec-WebSocket-Key: AAAAAAAAAAAAAAAAAAAAAA==\r\n\r\n",
                env.app
            )
            .as_bytes(),
        )
        .await
        .unwrap();
    stuck.read_exact(&mut [0; 12]).await.unwrap();
    let mut reading = subscribe(&env).await;
    let seen = tokio::spawn(async move {
        let mut largest = 0;
        while let Some(Ok(m)) = reading.next().await {
            largest = largest.max(m.len());
        }
        largest
    });
    let f = frame(0x82, &vec![b'x'; 1 << 20]);
    let small = frame(0x82, &[b'y'; 4096]).repeat(256);
    let heap = Heap::start();
    for _ in 0..3 {
        let up = ws_server("", f.clone(), 60).await;
        expect_frames(&mut ws_open(&env, up).await, &f, 60).await;
        let up = ws_server("", small.clone(), 60).await;
        expect_frames(&mut ws_open(&env, up).await, &small, 60).await;
    }
    env.get("/status").await;
    println!(
        "stuck subscriber: live +{} MiB, peak +{} MiB",
        heap.live(),
        heap.peak()
    );
    assert!(heap.live() < 60, "live +{} MiB", heap.live());
    // The server ends it: everything it had buffered, then the end of the stream.
    let mut tail = Vec::new();
    tokio::time::sleep(Duration::from_secs(7)).await;
    let ended = timeout(Duration::from_secs(20), stuck.read_to_end(&mut tail)).await;
    assert!(ended.is_ok(), "still connected");
    drop(env);
    seen.abort();
}

/// One that falls behind but still reads learns why it is disconnected.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_slow_subscriber_is_told_to_reload() {
    use tokio_tungstenite::tungstenite::Message;
    let _one = ONE_AT_A_TIME.lock().await;
    let env = start().await;
    let mut slow = subscribe(&env).await;
    let heap = Heap::start();
    for id in 0..20_000 {
        let flow = hermes::model::Flow {
            id,
            path: "/".repeat(4000),
            ..Default::default()
        };
        let event = hermes::events::Event::FlowNew { flow };
        env.hermes.app.events.send(event);
    }
    assert!(heap.peak() < 40, "peak +{} MiB", heap.peak());
    let code = timeout(Duration::from_secs(20), async {
        loop {
            if let Message::Close(why) = slow.next().await.unwrap().unwrap() {
                return why.map(|w| u16::from(w.code));
            }
        }
    });
    assert_eq!(code.await.expect("not disconnected"), Some(4008));
    // It can come straight back.
    let mut again = subscribe(&env).await;
    env.put("/intercept", json!({"enabled": true})).await;
    next_event(&mut again, "intercept.changed").await;
}

/// A `ws.message` event is a preview; a burst is announced once instead of message by message.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn websocket_events_carry_previews() {
    let _one = ONE_AT_A_TIME.lock().await;
    let env = start().await;
    let mut events = subscribe(&env).await;
    let f = frame(0x82, &[b'x'; 100_000]);
    let up = ws_server("", f.clone(), 1).await;
    expect_frames(&mut ws_open(&env, up).await, &f, 1).await;
    let m = next_event(&mut events, "ws.message").await["message"].clone();
    let data = B64.decode(m["data_b64"].as_str().unwrap()).unwrap();
    assert_eq!(data.len(), 4096);
    assert_eq!(
        (&m["len"], &m["stored"]),
        (&json!(100_000), &json!(100_000))
    );
    // The whole of it, from its id.
    let after = m["id"].as_u64().unwrap() - 1;
    let page = env
        .get(&format!(
            "/flows/{}/ws?after_id={after}&limit=1",
            m["flow_id"]
        ))
        .await;
    let full = B64
        .decode(page["messages"][0]["data_b64"].as_str().unwrap())
        .unwrap();
    assert_eq!(full.len(), 100_000);

    let burst = [0x81, 1, b'z'].repeat(5000);
    let up = ws_server("", burst.clone(), 1).await;
    expect_frames(&mut ws_open(&env, up).await, &burst, 1).await;
    let more = next_event(&mut events, "ws.more").await;
    let list = env
        .get(&format!("/flows/{}/ws?limit=5000", more["flow_id"]))
        .await;
    assert!(!list["messages"].as_array().unwrap().is_empty());
}

/// Normal use: 10,000 small requests over 16 connections. Run with `--ignored --nocapture`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "a measurement"]
async fn ten_thousand_small_flows() {
    let _one = ONE_AT_A_TIME.lock().await;
    let env = start().await;
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let up = l.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let (mut c, _) = l.accept().await.unwrap();
            tokio::spawn(async move {
                let mut b = [0; 1024];
                while let Ok(n) = c.read(&mut b).await {
                    let r = b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 12\r\n\r\n<p>hello</p>";
                    if n == 0 || c.write_all(r).await.is_err() {
                        return;
                    }
                }
            });
        }
    });
    for round in 1..=4 {
        let heap = Heap::start();
        let t = Instant::now();
        let mut set = tokio::task::JoinSet::new();
        for k in 0..16 {
            let mut c = TcpStream::connect(env.proxy).await.unwrap();
            c.set_nodelay(true).unwrap();
            set.spawn(async move {
                let mut b = [0; 1024];
                for i in 0..625 {
                    let r =
                        format!("GET http://{up}/r{round}/{k}/{i} HTTP/1.1\r\nHost: {up}\r\n\r\n");
                    c.write_all(r.as_bytes()).await.unwrap();
                    let mut n = 0;
                    while !b[..n].ends_with(b"</p>") {
                        n += c.read(&mut b[n..]).await.unwrap();
                    }
                }
            });
        }
        while let Some(r) = set.join_next().await {
            r.unwrap();
        }
        let sent = t.elapsed();
        let store = env.hermes.app.store.clone();
        store.write(|_, _| Ok(())).await.unwrap();
        println!(
            "10,000 flows: answered in {sent:?}, stored after {:?}, peak +{} MiB",
            t.elapsed(),
            heap.peak()
        );
    }
    assert_eq!(env.get("/status").await["flows"], 40_000);
}
