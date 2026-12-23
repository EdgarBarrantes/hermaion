//! Memory held by an attack whose results wait behind a slow one, measured with a counting
//! allocator. One test only: the count is for the whole process.
mod common;

use common::*;
use hermaion_sender::{run_attack, AttackControl, AttackMode, SendOptions};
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
    let mut chunked = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n".to_vec();
    for _ in 0..160 {
        chunked.extend_from_slice(b"10000\r\n");
        chunked.resize(chunked.len() + 65_536, b'c');
        chunked.extend_from_slice(b"\r\n");
    }
    chunked.extend_from_slice(b"0\r\n\r\n");
    let chunked = Arc::new(chunked);

    for (what, reply, ok, reuse_connections, max_body) in [
        ("interim flood", flood.clone(), false, false, 5 * MIB),
        ("5 MiB bodies", plain.clone(), true, false, 5 * MIB),
        ("10 MiB chunked bodies", chunked, true, false, 10 * MIB),
        ("interim flood, reuse", flood, false, true, 5 * MIB),
        ("5 MiB bodies, reuse", plain, true, true, 5 * MIB),
    ] {
        let (l, port) = listen().await;
        let server = tokio::spawn(async move {
            loop {
                let mut s = accept(&l).await;
                let reply = reply.clone();
                tokio::spawn(async move {
                    loop {
                        let head = read_head(&mut s).await;
                        if head.is_empty() {
                            return;
                        }
                        if head.starts_with(b"GET /0 ") {
                            tokio::time::sleep(Duration::from_secs(3)).await;
                        }
                        if s.write_all(&reply).await.is_err() {
                            return;
                        }
                    }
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
                max_body,
                total_timeout: Duration::from_secs(30),
                reuse_connections,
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
        // The documented peak: the window and half as much again, and the server's own
        // buffers here.
        assert!(peak <= 200, "{what}: peak {peak} MiB");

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
