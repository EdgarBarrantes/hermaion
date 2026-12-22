//! Memory held by an attack whose results wait behind a slow one, measured with a counting
//! allocator. One test only: the count is for the whole process.
mod common;

use common::*;
use hermes_sender::{run_attack, AttackControl, AttackMode, SendOptions};
use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::AsyncWriteExt;

struct Counting;
static CURRENT: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

fn add(n: usize) {
    PEAK.fetch_max(CURRENT.fetch_add(n, SeqCst) + n, SeqCst);
}

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        add(l.size());
        System.alloc(l)
    }
    unsafe fn alloc_zeroed(&self, l: Layout) -> *mut u8 {
        add(l.size());
        System.alloc_zeroed(l)
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        CURRENT.fetch_sub(l.size(), SeqCst);
        System.dealloc(p, l)
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

const MIB: usize = 1024 * 1024;

/// Review finding 3. The first request hangs for 3 s while the other workers fill the window.
#[tokio::test(flavor = "multi_thread")]
async fn finding_3_attack_window_has_a_byte_budget() {
    let mut early = b"HTTP/1.1 103 Early Hints\r\nX: ".to_vec();
    early.resize(1_000_000, b'a');
    early.extend_from_slice(b"\r\n\r\n");
    let flood = Arc::new(early.repeat(32));
    let mut plain = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", 5 * MIB).into_bytes();
    plain.resize(plain.len() + 5 * MIB, b'b');
    let plain = Arc::new(plain);

    for (what, reply, ok) in [
        ("interim flood", flood, false),
        ("5 MiB bodies", plain, true),
    ] {
        let (l, port) = listen().await;
        let server = tokio::spawn(async move {
            loop {
                let mut s = accept(&l).await;
                let reply = reply.clone();
                tokio::spawn(async move {
                    if read_head(&mut s).await.starts_with(b"GET /0 ") {
                        tokio::time::sleep(Duration::from_secs(3)).await;
                    }
                    let _ = s.write_all(&reply).await;
                });
            }
        });
        let before = CURRENT.load(SeqCst);
        PEAK.store(before, SeqCst);
        let mut stream = run_attack(
            http(port),
            "GET /§x§ HTTP/1.1\r\n\r\n".as_bytes(),
            AttackMode::Sniper,
            vec![(0..120).map(|i| i.to_string()).collect()],
            50,
            0,
            SendOptions {
                max_body: 5 * MIB,
                total_timeout: Duration::from_secs(30),
                ..options()
            },
            AttackControl::new(),
        )
        .unwrap();
        tokio::time::sleep(Duration::from_millis(2500)).await;
        let held = (CURRENT.load(SeqCst) - before) / MIB;
        let peak = (PEAK.load(SeqCst) - before) / MIB;
        println!("{what}: held {held} MiB, peak {peak} MiB");
        assert!(held <= 140, "{what}: held {held} MiB");
        assert!(peak <= 250, "{what}: peak {peak} MiB");

        // The budget only delays: every result still arrives, in order.
        let mut n = 0;
        while let Some(r) = stream.next().await {
            n += 1;
            assert_eq!(r.n, n);
            assert_eq!(r.outcome.is_ok(), ok, "{what} {n}");
        }
        assert_eq!(n, 120);
        server.abort();
    }
}
