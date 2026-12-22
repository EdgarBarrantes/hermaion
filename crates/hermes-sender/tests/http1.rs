mod common;

use common::*;
use hermes_sender::{send, ErrorKind, SendOptions};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const GET: &[u8] = b"GET / HTTP/1.1\r\nHost: x\r\n\r\n";

/// Sends `request` to a server that answers with `chunks`.
async fn round(
    request: &[u8],
    chunks: &[&[u8]],
    after: After,
    opts: SendOptions,
) -> Result<hermes_sender::Exchange, hermes_sender::SendError> {
    let expect = if opts.update_content_length {
        0
    } else {
        request.len()
    };
    let chunks = chunks.iter().map(|c| c.to_vec()).collect();
    let (port, _rx) = scripted(expect, chunks, after).await;
    send(&http(port), request, &opts).await
}

#[tokio::test]
async fn malformed_request_goes_out_untouched() {
    let request: &[u8] = b"POST /a b\x00 HTTP/9.9\nHost: one\r\nhOsT:two\r\n Folded\r\n\
Content-Length: 4\r\nContent-Length: 99\r\nTransfer-Encoding : chunked\r\nno colon here\n\r\n\
0\r\n\r\nGET /smuggled HTTP/1.1\r\n\xff\xfe";
    let (port, rx) = scripted(
        request.len(),
        vec![b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok".to_vec()],
        After::Close,
    )
    .await;
    let ex = send(&http(port), request, &options()).await.unwrap();
    assert_eq!(rx.await.unwrap(), request);
    assert_eq!(&ex.request[..], request);
    assert_eq!(&ex.body[..], b"ok");
    assert!(ex.remote_addr.unwrap().starts_with("127.0.0.1:"));
}

#[tokio::test]
async fn content_length_update_on_and_off() {
    let request: &[u8] = b"POST / HTTP/1.1\r\nHost: x\r\ncontent-LENGTH:  999\r\nA: b\r\n\r\nhello";
    let expected: &[u8] = b"POST / HTTP/1.1\r\nHost: x\r\ncontent-LENGTH:  5\r\nA: b\r\n\r\nhello";
    for (update, wire) in [(true, expected), (false, request)] {
        let (port, rx) = scripted(
            wire.len(),
            vec![b"HTTP/1.1 204 No Content\r\n\r\n".to_vec()],
            After::Close,
        )
        .await;
        let opts = SendOptions {
            update_content_length: update,
            ..options()
        };
        let ex = send(&http(port), request, &opts).await.unwrap();
        assert_eq!(rx.await.unwrap(), wire);
        assert_eq!(&ex.request[..], wire);
    }
}

#[tokio::test]
async fn content_length_body_keeps_head_as_received_and_leftover() {
    let ex = round(
        GET,
        &[
            b"HTTP/1.1 201 Made It\r\nX-b: 1\r\nx-A:  2 \r\nContent-Le",
            b"ngth: 5\r\n\r\nhel",
            b"loEXTRA",
        ],
        After::Hold,
        options(),
    )
    .await
    .unwrap();
    assert_eq!(ex.status, Some(201));
    assert_eq!(
        &ex.head[..],
        b"HTTP/1.1 201 Made It\r\nX-b: 1\r\nx-A:  2 \r\nContent-Length: 5\r\n\r\n"
    );
    assert_eq!(&ex.body[..], b"hello");
    assert_eq!(&ex.leftover[..], b"EXTRA");
    assert!(!ex.truncated);
    assert!(ex.timings.first_byte_ms.is_some() && ex.timings.connect_ms.is_some());
}

#[tokio::test]
async fn chunked_body_with_extensions_and_trailers() {
    let ex = round(
        GET,
        &[
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nContent-Length: 1\r\n\r\n",
            b"5;ext=1\r\nhel",
            b"lo\r\n6\r\n world\r\n0\r\nX-T: 1\r\n\r\n",
        ],
        After::Hold,
        options(),
    )
    .await
    .unwrap();
    assert_eq!(&ex.body[..], b"hello world");
    assert_eq!(&ex.trailers[..], b"X-T: 1\r\n");
}

#[tokio::test]
async fn bad_chunk_size_is_malformed_with_partial_data() {
    let err = round(
        GET,
        &[b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2\r\nab\r\nzz\r\n"],
        After::Close,
        options(),
    )
    .await
    .unwrap_err();
    assert_eq!(err.kind, ErrorKind::Malformed);
    assert_eq!(&err.partial.body[..], b"ab");
    assert_eq!(err.partial.status, Some(200));
}

#[tokio::test]
async fn read_to_close() {
    let ex = round(
        GET,
        &[b"HTTP/1.0 200 OK\r\n\r\nabc", b"def"],
        After::Close,
        options(),
    )
    .await
    .unwrap();
    assert_eq!(&ex.body[..], b"abcdef");
}

#[tokio::test]
async fn head_204_and_304_have_no_body() {
    let cases: [(&[u8], &[u8]); 3] = [
        (
            b"HEAD / HTTP/1.1\r\n\r\n",
            b"HTTP/1.1 200 OK\r\nContent-Length: 50\r\n\r\n",
        ),
        (
            GET,
            b"HTTP/1.1 204 No Content\r\nContent-Length: 50\r\n\r\n",
        ),
        (
            GET,
            b"HTTP/1.1 304 Not Modified\r\nTransfer-Encoding: chunked\r\n\r\n",
        ),
    ];
    for (request, response) in cases {
        let ex = round(request, &[response], After::Hold, options())
            .await
            .unwrap();
        assert!(ex.body.is_empty());
        assert_eq!(&ex.head[..], response);
    }
}

#[tokio::test]
async fn interim_responses_are_recorded_and_skipped() {
    let request = b"POST / HTTP/1.1\r\nExpect: 100-continue\r\nContent-Length: 2\r\n\r\nhi";
    let ex = round(
        request,
        &[
            b"HTTP/1.1 100 Continue\r\n\r\n",
            b"HTTP/1.1 103 Early Hints\r\nLink: x\r\n\r\nHTTP/1.1 200 OK\r\nContent-Length: 1\r\n\r\nz",
        ],
        After::Hold,
        options(),
    )
    .await
    .unwrap();
    assert_eq!(ex.status, Some(200));
    assert_eq!(ex.interim.len(), 2);
    assert_eq!(&ex.interim[0][..], b"HTTP/1.1 100 Continue\r\n\r\n");
    assert_eq!(&ex.body[..], b"z");
}

#[tokio::test]
async fn truncation_cap_drains_every_framing() {
    let opts = || SendOptions {
        max_body: 4,
        ..options()
    };
    let cases: [(&[u8], After); 3] = [
        (
            b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\n0123456789",
            After::Hold,
        ),
        (
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\na\r\n0123456789\r\n0\r\n\r\n",
            After::Hold,
        ),
        (b"HTTP/1.1 200 OK\r\n\r\n0123456789", After::Close),
    ];
    for (response, after) in cases {
        let ex = round(GET, &[response], after, opts()).await.unwrap();
        assert_eq!(&ex.body[..], b"0123");
        assert!(ex.truncated);
        assert_eq!(ex.body_bytes_seen, 10);
    }
    // An endless body past the cap ends at the timeout, still as a success.
    let ex = round(
        GET,
        &[b"HTTP/1.1 200 OK\r\n\r\n0123456789"],
        After::Hold,
        SendOptions {
            total_timeout: Duration::from_millis(200),
            ..opts()
        },
    )
    .await
    .unwrap();
    assert!(ex.truncated);
}

#[tokio::test]
async fn total_timeout_keeps_partial_data() {
    let opts = SendOptions {
        total_timeout: Duration::from_millis(200),
        ..options()
    };
    let err = round(
        GET,
        &[b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\nabc"],
        After::Hold,
        opts,
    )
    .await
    .unwrap_err();
    assert_eq!(err.kind, ErrorKind::Timeout);
    assert_eq!(&err.partial.body[..], b"abc");
    assert_eq!(&err.partial.request[..], GET);
    assert!(err.partial.timings.total_ms >= 190);
}

#[tokio::test]
async fn connect_timeout() {
    // A silent upstream proxy: TCP connects, the CONNECT never gets an answer.
    let (port, _rx) = scripted(1, vec![], After::Hold).await;
    let opts = SendOptions {
        connect_timeout: Duration::from_millis(150),
        upstream_proxy: Some(format!("127.0.0.1:{port}")),
        ..options()
    };
    let err = send(&https(443), GET, &opts).await.unwrap_err();
    assert_eq!(err.kind, ErrorKind::Timeout);
    assert!(err.message.contains("connect timeout"), "{}", err.message);
    assert!(err.partial.request.is_empty());
}

#[tokio::test]
async fn refused_dns_reset_and_garbage() {
    let (l, port) = listen().await;
    drop(l);
    let err = send(&http(port), GET, &options()).await.unwrap_err();
    assert_eq!(err.kind, ErrorKind::Connect);

    let mut target = http(1);
    target.host = "bad host name".into();
    let err = send(&target, GET, &options()).await.unwrap_err();
    assert_eq!(err.kind, ErrorKind::Dns);

    let err = round(GET, &[], After::Close, options()).await.unwrap_err();
    assert_eq!(err.kind, ErrorKind::Reset);

    let err = round(GET, &[b"HTTP/1.1 200 OK\r\nX: "], After::Close, options())
        .await
        .unwrap_err();
    assert_eq!(err.kind, ErrorKind::Reset);
    assert_eq!(&err.partial.head[..], b"HTTP/1.1 200 OK\r\nX: ");

    let err = round(
        GET,
        &[b"HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\nab"],
        After::Close,
        options(),
    )
    .await
    .unwrap_err();
    assert_eq!(err.kind, ErrorKind::Reset);
    assert_eq!(&err.partial.body[..], b"ab");

    let err = round(GET, &[b"SSH-2.0-nope\r\n"], After::Hold, options())
        .await
        .unwrap_err();
    assert_eq!(err.kind, ErrorKind::Malformed);
    assert_eq!(&err.partial.head[..], b"SSH-2.0-nope\r\n");
}

#[tokio::test]
async fn early_response_to_a_large_request() {
    let (l, port) = listen().await;
    tokio::spawn(async move {
        let mut s = accept(&l).await;
        read_head(&mut s).await;
        s.write_all(b"HTTP/1.1 413 Too Large\r\nContent-Length: 0\r\n\r\n")
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_secs(30)).await;
    });
    let mut request = b"POST / HTTP/1.1\r\nContent-Length: 20000000\r\n\r\n".to_vec();
    request.resize(request.len() + 20_000_000, b'a');
    let ex = send(&http(port), &request, &options()).await.unwrap();
    assert_eq!(ex.status, Some(413));
}

#[tokio::test]
async fn upstream_proxy_absolute_form_for_http() {
    let wire: &[u8] = b"GET http://lab.invalid:81/p?q=1 HTTP/1.1\r\nHost: lab.invalid\r\n\r\n";
    let (port, rx) = scripted(
        wire.len(),
        vec![b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n".to_vec()],
        After::Close,
    )
    .await;
    let opts = SendOptions {
        upstream_proxy: Some(format!("http://127.0.0.1:{port}")),
        ..options()
    };
    // The name never resolves: only the proxy is contacted.
    let target = hermes_sender::Target::new(hermes_sender::Scheme::Http, "lab.invalid", 81);
    let ex = send(
        &target,
        b"GET /p?q=1 HTTP/1.1\r\nHost: lab.invalid\r\n\r\n",
        &opts,
    )
    .await
    .unwrap();
    assert_eq!(rx.await.unwrap(), wire);
    assert_eq!(&ex.request[..], wire);
}

#[tokio::test]
async fn upstream_proxy_connect_for_https() {
    let (tls, _) = acceptor(b"http/1.1");
    let (l, port) = listen().await;
    let server = tokio::spawn(async move {
        let mut s = accept(&l).await;
        let connect = read_head(&mut s).await;
        s.write_all(b"HTTP/1.1 200 Connection established\r\n\r\n")
            .await
            .unwrap();
        let mut s = tls.accept(s).await.unwrap();
        let request = read_head(&mut s).await;
        s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\n\r\ntls")
            .await
            .unwrap();
        s.flush().await.unwrap();
        let _ = s.read(&mut [0; 1]).await;
        (connect, request)
    });
    let opts = SendOptions {
        upstream_proxy: Some(format!("127.0.0.1:{port}")),
        ..options()
    };
    let target = hermes_sender::Target::new(hermes_sender::Scheme::Https, "lab.invalid", 8443);
    let ex = send(&target, GET, &opts).await.unwrap();
    assert_eq!(&ex.body[..], b"tls");
    let (connect, request) = server.await.unwrap();
    assert_eq!(
        connect,
        b"CONNECT lab.invalid:8443 HTTP/1.1\r\nHost: lab.invalid:8443\r\n\r\n"
    );
    assert_eq!(request, GET);
}

#[tokio::test]
async fn upstream_proxy_refusal() {
    let (port, _rx) = scripted(
        1,
        vec![b"HTTP/1.1 403 Forbidden\r\n\r\n".to_vec()],
        After::Hold,
    )
    .await;
    let opts = SendOptions {
        upstream_proxy: Some(format!("127.0.0.1:{port}")),
        ..options()
    };
    let err = send(&https(443), GET, &opts).await.unwrap_err();
    assert_eq!(err.kind, ErrorKind::Connect);
    assert!(err.message.contains("403"));
}
