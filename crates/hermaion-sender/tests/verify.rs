//! Defects found when the first round of fixes was verified.
mod common;

use common::*;
use hermaion_sender::{
    decode_content, run_attack, send, update_content_length, AttackControl, AttackMode, ErrorKind,
    Exchange, Scheme, SendOptions, Target,
};
use std::io::Write;
use std::time::{Duration, Instant};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::oneshot;

/// Reads a little, answers (or not), stalls, then reads all there is and reports how much came.
async fn stalls<S>(mut s: S, early: bool, tx: oneshot::Sender<usize>)
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let mut n = read_exact_len(&mut s, 1000).await.len();
    if early {
        let _ = s
            .write_all(b"HTTP/1.1 413 No\r\nContent-Length: 0\r\n\r\n")
            .await;
        let _ = s.flush().await;
    }
    tokio::time::sleep(Duration::from_millis(2500)).await;
    let mut chunk = vec![0; 65536];
    loop {
        match tokio::time::timeout(Duration::from_secs(1), s.read(&mut chunk)).await {
            Ok(Ok(k)) if k > 0 => n += k,
            _ => break,
        }
    }
    let _ = tx.send(n);
}

/// A: over TLS a cut upload was recorded as empty though megabytes had left.
#[tokio::test(flavor = "multi_thread")]
async fn a_cut_upload_shows_what_the_server_received_over_tcp_and_tls() {
    let mut raw = b"POST / HTTP/1.1\r\nHost: x\r\n\r\n".to_vec();
    raw.resize(16_000_000, b'a');
    for tls in [false, true] {
        for (early, limit) in [(true, 20), (false, 1)] {
            let (l, port) = listen().await;
            let (tx, rx) = oneshot::channel();
            let (acceptor, _) = acceptor(b"http/1.1");
            tokio::spawn(async move {
                let s = accept(&l).await;
                if tls {
                    stalls(acceptor.accept(s).await.unwrap(), early, tx).await;
                } else {
                    stalls(s, early, tx).await;
                }
            });
            let target = if tls { https(port) } else { http(port) };
            let opts = SendOptions {
                total_timeout: Duration::from_secs(limit),
                ..options()
            };
            let shown = match send(&target, &raw, &opts).await {
                Ok(ex) => ex.request,
                Err(e) => e.partial.request,
            };
            let got = rx.await.unwrap();
            assert!(got < raw.len(), "the upload was meant to be cut");
            assert_eq!(shown.len(), got, "tls {tls}, early answer {early}");
        }
    }
}

fn text(len: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(len + 64);
    let mut i = 0u64;
    while out.len() < len {
        writeln!(out, "<li>item {i} {}</li>", i * 7919 % 10007).unwrap();
        i += 1;
    }
    out.truncate(len);
    out
}

fn compress(encoding: &str, data: &[u8]) -> Vec<u8> {
    match encoding {
        "br" => {
            let mut out = Vec::new();
            brotli::CompressorWriter::new(&mut out, 4096, 4, 22)
                .write_all(data)
                .unwrap();
            out
        }
        "zstd" => zstd::encode_all(data, 3).unwrap(),
        "deflate" => {
            let mut z = flate2::write::ZlibEncoder::new(Vec::new(), Default::default());
            z.write_all(data).unwrap();
            z.finish().unwrap()
        }
        _ => {
            let mut g = flate2::write::GzEncoder::new(Vec::new(), Default::default());
            g.write_all(data).unwrap();
            g.finish().unwrap()
        }
    }
}

/// B: brotli had dropped to 8 MB/s. Intact and cut bodies of 10 MB, release only.
#[test]
#[cfg_attr(debug_assertions, ignore = "speed is judged in release")]
fn every_encoding_decodes_at_20_mb_a_second_or_more() {
    let data = text(10_000_000);
    for encoding in ["gzip", "deflate", "br", "zstd"] {
        let packed = compress(encoding, &data);
        for cut in [packed.len(), packed.len() - 1] {
            let mut best = Duration::MAX;
            for _ in 0..3 {
                let began = Instant::now();
                let out = decode_content(encoding, &packed[..cut], 20 << 20).unwrap();
                best = best.min(began.elapsed());
                assert!(data.starts_with(&out.data));
                assert_eq!(out.truncated, cut < packed.len(), "{encoding}");
                assert!(out.data.len() > data.len() * 9 / 10, "{encoding}");
            }
            let rate = 10.0 / best.as_secs_f64();
            println!("{encoding} {cut} of {}: {rate:.0} MB/s", packed.len());
            assert!(rate >= 20.0, "{encoding}: {rate:.0} MB/s");
        }
    }
}

/// C: with no delay every start still waited for the next timer tick.
#[tokio::test(flavor = "multi_thread")]
#[cfg_attr(debug_assertions, ignore = "speed is judged in release")]
async fn no_delay_means_no_waiting() {
    let (l, port) = listen().await;
    tokio::spawn(async move {
        loop {
            let mut s = accept(&l).await;
            tokio::spawn(async move {
                while !read_head(&mut s).await.is_empty() {
                    let _ = s
                        .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n")
                        .await;
                }
            });
        }
    });
    let mut best = Duration::MAX;
    for _ in 0..3 {
        let began = Instant::now();
        let mut stream = run_attack(
            http(port),
            "GET /§§ HTTP/1.1\r\n\r\n".as_bytes(),
            AttackMode::Sniper,
            vec![(0..5000).map(|i| i.to_string()).collect()],
            50,
            0,
            SendOptions {
                reuse_connections: true,
                ..options()
            },
            AttackControl::new(),
        )
        .unwrap();
        while let Some(r) = stream.next().await {
            assert!(r.outcome.is_ok());
        }
        best = best.min(began.elapsed());
    }
    // A tick a request would be five seconds at the least.
    assert!(best < Duration::from_secs(3), "{best:?}");
}

/// D: forms of `Transfer-Encoding` that some parser may honour.
#[test]
fn an_obfuscated_transfer_encoding_leaves_the_request_alone() {
    for header in [
        "Transfer-Encoding\x0b: chunked",
        "Transfer-Encoding\x0c: chunked",
        "\x00Transfer-Encoding: chunked",
        "X: y\rTransfer-Encoding: chunked",
        "X: y\x0bTransfer-Encoding: chunked",
        "Transfer-Encoding chunked",
        "TRANSFER-ENCODING\t\x01:chunked",
        "Transfer_Encoding: chunked",
        "Transfer-\x00Encoding: chunked",
    ] {
        let raw = format!("POST / HTTP/1.1\r\n{header}\r\nContent-Length: 3\r\n\r\nabcdef");
        assert_eq!(
            String::from_utf8_lossy(&update_content_length(raw.as_bytes())),
            raw
        );
    }
    let raw = b"POST / HTTP/1.1\r\nVary: Transfer-Encoding\r\nContent-Length: 3\r\n\r\nabcdef";
    assert!(update_content_length(raw).ends_with(b"Length: 6\r\n\r\nabcdef"));
}

/// E: only names and IP literals are hosts.
#[tokio::test]
async fn a_host_that_is_no_name_and_no_address_is_refused() {
    let (l, proxy) = listen().await;
    let opts = SendOptions {
        upstream_proxy: Some(format!("127.0.0.1:{proxy}")),
        total_timeout: Duration::from_millis(100),
        ..options()
    };
    let try_host = |host: &str| {
        let target = Target::new(Scheme::Http, host, 80);
        let opts = opts.clone();
        async move { send(&target, b"GET / HTTP/1.1\r\n\r\n", &opts).await }
    };
    for host in [
        "evil.test:25",
        "evil.test]:25",
        "[evil.test]",
        "[evil.test]:25.scope.test",
        "[[::1]]",
        "[::1",
        "::1]",
        "[127.0.0.1]",
        "1:2",
        "evil%2e.scope.test",
        "evil%00.scope.test",
        "evil.test\\.scope.test",
        "b\u{fc}cher.test",
        "a\u{200b}b",
        "a,b",
        "a;b",
        "fe80::1%a:b",
        "",
        "[]",
    ] {
        let error = try_host(host).await.unwrap_err();
        assert_eq!(error.kind, ErrorKind::Invalid, "{host:?}: {error}");
    }
    for host in [
        "EVIL.Test",
        "lab.test.",
        "a_b-c.test",
        "127.0.0.1",
        "::1",
        "[::1]",
        "fe80::1%eth0",
        "[::ffff:127.0.0.1]",
    ] {
        // Nothing answers at the proxy, so a host that is accepted times out.
        let error = try_host(host).await.unwrap_err();
        assert_ne!(error.kind, ErrorKind::Invalid, "{host:?}: {error}");
    }
    drop(l);
}

/// F: trailers over the budget after a cut body were reported as bytes past the response.
#[tokio::test]
async fn refused_trailers_are_not_left_over() {
    for trailer_end in ["\r\n\r\n", ""] {
        let mut reply =
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n0\r\nT: ".to_vec();
        reply.resize(reply.len() + 2 * 1024 * 1024, b'a');
        reply.extend_from_slice(trailer_end.as_bytes());
        let (port, _got) = scripted(18, vec![reply], After::Hold).await;
        let opts = SendOptions {
            max_body: 2,
            ..options()
        };
        let ex: Exchange = send(&http(port), b"GET / HTTP/1.1\r\n\r\n", &opts)
            .await
            .unwrap();
        assert!(ex.truncated);
        assert_eq!(&ex.body[..], b"he");
        assert_eq!(ex.trailers.len(), 0);
        assert_eq!(ex.leftover.len(), 0);
    }
}
