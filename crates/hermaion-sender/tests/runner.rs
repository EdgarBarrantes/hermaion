mod common;

use common::*;
use hermaion_sender::{
    run_attack, AttackControl, AttackMode, AttackState, AttackStream, ErrorKind, SendOptions,
};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::AsyncWriteExt;

#[derive(Default)]
struct Stats {
    started: AtomicUsize,
    active: AtomicUsize,
    peak: AtomicUsize,
}

/// Answers `/<n>` with `<n>` after `delay(n)` ms; `None` drops the connection.
async fn server(delay: fn(u64) -> Option<u64>) -> (u16, Arc<Stats>) {
    let (l, port) = listen().await;
    let stats = Arc::new(Stats::default());
    let shared = stats.clone();
    tokio::spawn(async move {
        loop {
            let mut s = accept(&l).await;
            let stats = shared.clone();
            tokio::spawn(async move {
                let head = read_head(&mut s).await;
                let text = String::from_utf8(head).unwrap();
                let n: u64 = text.split(['/', ' ']).nth(2).unwrap().parse().unwrap();
                stats.started.fetch_add(1, Ordering::SeqCst);
                let now = stats.active.fetch_add(1, Ordering::SeqCst) + 1;
                stats.peak.fetch_max(now, Ordering::SeqCst);
                let wait = delay(n);
                tokio::time::sleep(Duration::from_millis(wait.unwrap_or(0))).await;
                stats.active.fetch_sub(1, Ordering::SeqCst);
                if wait.is_some() {
                    let body = n.to_string();
                    let reply = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = s.write_all(reply.as_bytes()).await;
                }
            });
        }
    });
    (port, stats)
}

fn attack(
    port: u16,
    count: u64,
    concurrency: usize,
    delay_ms: u64,
    control: &AttackControl,
) -> AttackStream {
    run_attack(
        http(port),
        "GET /§x§ HTTP/1.1\r\n\r\n".as_bytes(),
        AttackMode::Sniper,
        vec![(0..count).map(|i| i.to_string()).collect()],
        concurrency,
        delay_ms,
        options(),
        control.clone(),
    )
    .unwrap()
}

#[tokio::test]
async fn results_in_order_with_bounded_concurrency_and_errors() {
    let (port, stats) = server(|n| match n {
        7 => None,
        n => Some(40 - (n % 8) * 5),
    })
    .await;
    let mut stream = attack(port, 40, 4, 0, &AttackControl::new());
    assert_eq!(stream.total(), 40);
    let mut expected = 1;
    while let Some(r) = stream.next().await {
        assert_eq!(r.n, expected);
        assert_eq!(r.payloads, [(expected - 1).to_string()]);
        assert_eq!(r.position, Some(0));
        if r.n == 8 {
            assert_eq!(r.outcome.unwrap_err().kind, ErrorKind::Reset);
        } else {
            assert_eq!(&r.outcome.unwrap().body[..], r.payloads[0].as_bytes());
        }
        expected += 1;
    }
    assert_eq!(expected, 41);
    let peak = stats.peak.load(Ordering::SeqCst);
    assert!((2..=4).contains(&peak), "peak {peak}");
}

#[tokio::test]
async fn concurrency_is_clamped_to_one() {
    let (port, stats) = server(|_| Some(5)).await;
    let mut stream = attack(port, 5, 0, 0, &AttackControl::new());
    while stream.next().await.is_some() {}
    assert_eq!(stats.peak.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn delay_spaces_the_starts() {
    let (port, _) = server(|_| Some(0)).await;
    let began = Instant::now();
    let mut stream = attack(port, 5, 5, 40, &AttackControl::new());
    while stream.next().await.is_some() {}
    assert!(began.elapsed() >= Duration::from_millis(160));
}

#[tokio::test]
async fn pause_resume_and_stop() {
    let (port, stats) = server(|_| Some(10)).await;
    let control = AttackControl::new();
    let started = || stats.started.load(Ordering::SeqCst);

    control.pause();
    let mut stream = attack(port, 1000, 2, 0, &control);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(started(), 0);

    control.resume();
    for n in 1..=3 {
        assert_eq!(stream.next().await.unwrap().n, n);
    }
    control.pause();
    assert_eq!(control.state(), AttackState::Paused);
    tokio::time::sleep(Duration::from_millis(100)).await;
    let at_pause = started();
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(started(), at_pause);

    control.resume();
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(started() > at_pause);

    control.stop();
    control.resume();
    assert_eq!(control.state(), AttackState::Stopped);
    let mut last = 3;
    while let Some(r) = stream.next().await {
        assert_eq!(r.n, last + 1);
        assert!(r.outcome.is_ok());
        last = r.n;
    }
    assert!(last < 1000);
    // Everything that reached the server was delivered.
    assert_eq!(started() as u64, last);
}

#[tokio::test]
async fn stop_while_paused_or_delayed_ends_the_stream() {
    let (port, _) = server(|_| Some(0)).await;
    let control = AttackControl::new();
    let mut stream = attack(port, 10, 2, 60_000, &control);
    assert_eq!(stream.next().await.unwrap().n, 1);
    control.stop();
    let end = tokio::time::timeout(Duration::from_secs(1), stream.next()).await;
    assert!(end.unwrap().is_none());
}

#[tokio::test]
async fn dropping_the_stream_stops_the_attack() {
    let (port, stats) = server(|_| Some(10)).await;
    let mut stream = attack(port, 1000, 2, 0, &AttackControl::new());
    stream.next().await.unwrap();
    drop(stream);
    tokio::time::sleep(Duration::from_millis(100)).await;
    let n = stats.started.load(Ordering::SeqCst);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(stats.started.load(Ordering::SeqCst), n);
}

#[tokio::test]
async fn content_length_follows_the_payload() {
    let (port, rx) = scripted(
        b"POST / HTTP/1.1\r\nContent-Length: 6\r\n\r\nq=long".len(),
        vec![b"HTTP/1.1 204 No\r\n\r\n".to_vec()],
        After::Close,
    )
    .await;
    let mut stream = run_attack(
        http(port),
        "POST / HTTP/1.1\r\nContent-Length: 0\r\n\r\nq=§§".as_bytes(),
        AttackMode::BatteringRam,
        vec![vec!["long".into()]],
        1,
        0,
        SendOptions {
            update_content_length: true,
            ..options()
        },
        AttackControl::new(),
    )
    .unwrap();
    let r = stream.next().await.unwrap();
    assert_eq!(r.outcome.unwrap().status, Some(204));
    assert!(rx.await.unwrap().ends_with(b"6\r\n\r\nq=long"));
}

/// Review finding 5.
#[tokio::test]
async fn finding_5_stop_after_a_pause_ends_a_long_delay() {
    let (port, _) = server(|_| Some(0)).await;
    for gap in [100, 0] {
        let control = AttackControl::new();
        let mut stream = attack(port, 10, 1, 6000, &control);
        assert_eq!(stream.next().await.unwrap().n, 1);
        control.pause();
        tokio::time::sleep(Duration::from_millis(gap)).await;
        control.stop();
        let end = tokio::time::timeout(Duration::from_secs(1), stream.next()).await;
        assert!(end.expect("stop was ignored").is_none());
    }
}

/// Review finding 8: with 30,000 headers over HTTP/2 the send used to panic, and the results
/// vanished. The panic itself is covered by a unit test in `runner.rs`.
#[tokio::test]
async fn finding_8_every_planned_request_gives_a_result() {
    let mut template = "GET / HTTP/1.1\r\nHost: lab\r\nA: §x§\r\n"
        .as_bytes()
        .to_vec();
    for i in 0..30_000 {
        template.extend_from_slice(format!("x{i}: a\r\n").as_bytes());
    }
    template.extend_from_slice(b"\r\n");
    let (l, port) = listen().await;
    drop(l);
    let mut stream = run_attack(
        http(port),
        &template,
        AttackMode::Sniper,
        vec![vec!["a".into(), "b".into()]],
        1,
        0,
        SendOptions {
            http2: true,
            ..options()
        },
        AttackControl::new(),
    )
    .unwrap();
    for (n, payload) in [(1, "a"), (2, "b")] {
        let r = stream.next().await.expect("a result for every request");
        assert_eq!((r.n, r.position), (n, Some(0)));
        assert_eq!(r.payloads, [payload]);
        assert!(!r.request.is_empty());
        assert_eq!(r.outcome.unwrap_err().kind, ErrorKind::Invalid);
    }
    assert!(stream.next().await.is_none());
}
