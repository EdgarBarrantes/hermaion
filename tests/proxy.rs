//! What passes through the proxy and how it is recorded.

mod common;

use std::time::Duration;

use common::*;
use futures_util::{SinkExt, StreamExt};
use reqwest::Version;
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_tungstenite::tungstenite::Message;

#[tokio::test]
async fn http_history_head_and_body() {
    let env = start().await;
    let up = http_upstream().await;
    let client = env.client().build().unwrap();
    let res = client
        .post(format!("http://{up}/login?next=1"))
        .header("x-test", "yes")
        .body("user=a&pass=b")
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    assert_eq!(
        res.text().await.unwrap(),
        "POST /login?next=1 x-test=yes body=user=a&pass=b"
    );

    let f = env.flow("/login?next=1").await;
    assert_eq!(f["method"], "POST");
    assert_eq!(f["scheme"], "http");
    assert_eq!(f["host"], "127.0.0.1");
    assert_eq!(f["port"], up.port());
    assert_eq!(f["status"], 200);
    assert_eq!(f["mime"], "text");
    assert_eq!(f["req_len"], 13);
    assert_eq!(f["source"], "proxy");
    assert_eq!(f["tls"], serde_json::Value::Null);
    assert_eq!(f["remote_addr"], up.to_string());
    let req = raw(&f["request"]);
    assert!(req.starts_with("POST /login?next=1 HTTP/1.1\r\n"), "{req}");
    assert!(req.ends_with("\r\n\r\nuser=a&pass=b"), "{req}");
    assert_eq!(f["request"]["body_len"], 13);
    assert!(raw(&f["response"]).contains("body=user=a&pass=b"));
}

#[tokio::test]
async fn bytes_keep_order_case_and_duplicates() {
    let env = start().await;
    let (up, mut seen) = raw_upstream(
        "HTTP/1.1 200 Fine\r\nZeta: 1\r\nalpha: 2\r\nZETA: 3\r\nContent-Length: 2\r\n\r\nok",
    )
    .await;
    let response = roundtrip(
        env.proxy,
        &format!(
            "GET http://{up}/x HTTP/1.1\r\nhOsT: {up}\r\nX-b: 1\r\nProxy-Connection: keep-alive\r\n\
             a-A:2\r\nx-B:  3 \r\nConnection: close\r\n\r\n"
        ),
    )
    .await;
    let sent = seen.recv().await.unwrap();
    assert_eq!(
        sent,
        format!(
            "GET /x HTTP/1.1\r\nhOsT: {up}\r\nX-b: 1\r\na-A:2\r\nx-B:  3 \r\nConnection: close\r\n\r\n"
        )
    );
    assert_eq!(
        response,
        "HTTP/1.1 200 Fine\r\nZeta: 1\r\nalpha: 2\r\nZETA: 3\r\nContent-Length: 2\r\n\r\nok"
    );
    let f = env.flow("/x").await;
    assert_eq!(raw(&f["request"]), sent);
    assert_eq!(raw(&f["response"]), response);
}

#[tokio::test]
async fn keep_alive_connection_carries_several_flows() {
    let env = start().await;
    let up = http_upstream().await;
    let client = env.client().build().unwrap();
    for i in 0..5 {
        let text = client
            .get(format!("http://{up}/n{i}"))
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        assert!(text.starts_with(&format!("GET /n{i} ")));
    }
    env.flow("/n4").await;
    assert_eq!(env.get("/status").await["flows"], 5);
}

#[tokio::test]
async fn https_is_intercepted_over_http1_and_http2() {
    let env = start().await;
    let up = https_upstream(true).await;

    let h1 = env.client().http1_only().build().unwrap();
    let res = h1
        .get(format!("https://{up}/one"))
        .header("x-test", "h1")
        .send()
        .await
        .unwrap();
    assert_eq!(res.version(), Version::HTTP_11);
    assert_eq!(res.text().await.unwrap(), "GET /one x-test=h1 body=");
    let f = env.flow("/one").await;
    assert_eq!(f["scheme"], "https");
    assert_eq!(f["http_version"], "1.1");
    // The upstream certificate is self-signed: accepted, and noted.
    assert_eq!(f["tls"]["verified"], false);
    assert!(f["tls"]["version"].as_str().unwrap().starts_with("TLS"));

    let h2 = env.client().build().unwrap();
    let res = h2
        .post(format!("https://{up}/two"))
        .header("x-test", "h2")
        .body("abc")
        .send()
        .await
        .unwrap();
    assert_eq!(res.version(), Version::HTTP_2);
    assert_eq!(res.text().await.unwrap(), "POST /two x-test=h2 body=abc");
    let f = env.flow("/two").await;
    assert_eq!(f["http_version"], "2");
    assert_eq!(f["status"], 200);
    assert_eq!(f["req_len"], 3);
    let req = raw(&f["request"]);
    assert!(
        req.starts_with(&format!("POST /two HTTP/2\r\nHost: {up}\r\n")),
        "{req}"
    );
    assert!(req.ends_with("\r\n\r\nabc"), "{req}");
    assert!(raw(&f["response"]).starts_with("HTTP/2 200 OK\r\n"));
}

#[tokio::test]
async fn h2_is_not_offered_when_the_server_lacks_it() {
    let env = start().await;
    let up = https_upstream(false).await;
    let res = env
        .client()
        .build()
        .unwrap()
        .get(format!("https://{up}/h1only"))
        .send()
        .await
        .unwrap();
    assert_eq!(res.version(), Version::HTTP_11);
    assert_eq!(env.flow("/h1only").await["http_version"], "1.1");
}

#[tokio::test]
async fn chunked_gzip_is_stored_encoded_and_shown_decoded() {
    let env = start().await;
    let up = http_upstream().await;
    let res = env
        .client()
        .build()
        .unwrap()
        .get(format!("http://{up}/gzip"))
        .send()
        .await
        .unwrap();
    assert_eq!(res.headers()["content-encoding"], "gzip");
    let wire = res.bytes().await.unwrap();
    assert_eq!(&wire[..2], [0x1f, 0x8b]);

    let f = env.flow("/gzip").await;
    assert_eq!(f["resp_len"], wire.len());
    assert_eq!(f["response"]["content_encoding"], "gzip");
    assert!(raw(&f["response"]).ends_with(GZIP_TEXT));
    let encoded = env.get(&format!("/flows/{}?decode=0", f["id"])).await;
    assert_eq!(encoded["response"]["body_len"], wire.len());
    // Body search looks inside the compression.
    let hit = env.get("/flows?q=QUICK%20BROWN&search_bodies=1").await;
    assert_eq!(hit["total"], 1);
    assert_eq!(env.get("/flows?q=QUICK%20BROWN").await["total"], 0);
}

#[tokio::test]
async fn event_stream_is_not_buffered() {
    let env = start().await;
    for (scheme, up) in [
        ("http", http_upstream().await),
        ("https", https_upstream(true).await),
    ] {
        // Even with responses intercepted an endless stream must flow.
        env.put("/intercept", json!({"enabled": false, "responses": true}))
            .await;
        let started = std::time::Instant::now();
        let mut res = env
            .client()
            .build()
            .unwrap()
            .get(format!("{scheme}://{up}/sse"))
            .send()
            .await
            .unwrap();
        let first = res.chunk().await.unwrap().unwrap();
        assert_eq!(&first[..], b"data: one\n\n");
        assert!(
            started.elapsed() < Duration::from_millis(2500),
            "first event was delayed"
        );
        let mut rest = Vec::new();
        while let Some(c) = res.chunk().await.unwrap() {
            rest.extend_from_slice(&c);
        }
        assert_eq!(rest, b"data: two\n\n");
    }
}

#[tokio::test]
async fn large_bodies_are_relayed_whole_and_stored_capped() {
    let env = start().await;
    env.put("/settings", json!({"max_body_mb": 1})).await;
    for up in [http_upstream().await, https_upstream(true).await] {
        let scheme = if env.get("/status").await["flows"] == 0 {
            "http"
        } else {
            "https"
        };
        let body = env
            .client()
            .build()
            .unwrap()
            .get(format!("{scheme}://{up}/big"))
            .send()
            .await
            .unwrap();
        assert_eq!(body.bytes().await.unwrap().len(), BIG);
        let f = env.flow("/big").await;
        assert_eq!(f["resp_len"], BIG);
        assert_eq!(f["response"]["truncated"], true);
        assert_eq!(f["response"]["body_len"], 1 << 20);
    }
}

async fn ws_exchange<S>(env: &Env, stream: S, url: String)
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    let (mut ws, _) = tokio_tungstenite::client_async(url, stream).await.unwrap();
    ws.send(Message::text("hello")).await.unwrap();
    assert_eq!(ws.next().await.unwrap().unwrap(), Message::text("hello"));
    ws.send(Message::binary(vec![0u8, 1, 2])).await.unwrap();
    assert_eq!(
        ws.next().await.unwrap().unwrap(),
        Message::binary(vec![0u8, 1, 2])
    );
    ws.close(None).await.unwrap();
    while ws.next().await.is_some() {}

    let f = env.flow("/ws").await;
    assert_eq!(f["is_websocket"], true);
    assert_eq!(f["status"], 101);
    let messages = env.get(&format!("/flows/{}/ws", f["id"])).await;
    let got: Vec<(String, String, String)> = messages["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| {
            let s = |k: &str| m[k].as_str().unwrap().to_string();
            (s("dir"), s("opcode"), s("data_b64"))
        })
        .collect();
    for (dir, opcode, data) in [
        ("out", "text", "aGVsbG8="),
        ("in", "text", "aGVsbG8="),
        ("out", "binary", "AAEC"),
        ("in", "binary", "AAEC"),
    ] {
        assert!(
            got.contains(&(dir.into(), opcode.into(), data.into())),
            "{got:?}"
        );
    }
    assert!(
        got.iter().any(|m| m.0 == "out" && m.1 == "close"),
        "{got:?}"
    );
}

#[tokio::test]
async fn websocket_frames_are_recorded_over_plain_tunnel() {
    let env = start().await;
    let up = http_upstream().await;
    // Browsers send ws:// through a proxy with CONNECT.
    let tunnel = env.tunnel(up).await;
    ws_exchange(&env, tunnel, format!("ws://{up}/ws")).await;
}

#[tokio::test]
async fn websocket_frames_are_recorded_over_tls() {
    let env = start().await;
    let up = https_upstream(true).await;
    // No ALPN from this client, so HTTP/1.1.
    let tls = env.tls_tunnel(up).await;
    ws_exchange(&env, tls, format!("ws://{up}/ws")).await;
}

#[tokio::test]
async fn other_protocols_are_tunnelled_untouched() {
    let env = start().await;
    // One where the client talks first and one where the server does.
    for banner in [None, Some(b"SSH-2.0-lab\r\n")] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let up = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut s, _) = listener.accept().await.unwrap();
            if let Some(b) = banner {
                s.write_all(b).await.unwrap();
            }
            let mut buf = [0; 4];
            s.read_exact(&mut buf).await.unwrap();
            s.write_all(&buf).await.unwrap();
        });
        let mut t = env.tunnel(up).await;
        if let Some(b) = banner {
            let mut got = vec![0; b.len()];
            t.read_exact(&mut got).await.unwrap();
            assert_eq!(got, b);
        }
        t.write_all(&[0, 1, 2, 3]).await.unwrap();
        let mut back = [0; 4];
        t.read_exact(&mut back).await.unwrap();
        assert_eq!(back, [0, 1, 2, 3]);
    }
    assert_eq!(env.get("/status").await["flows"], 0);
}

#[tokio::test]
async fn upstream_errors_are_recorded() {
    let env = start().await;
    // A port that was free a moment ago.
    let port = TcpListener::bind("127.0.0.1:0")
        .await
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let res = env
        .client()
        .build()
        .unwrap()
        .get(format!("http://127.0.0.1:{port}/gone"))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 502);
    let f = env.flow("/gone").await;
    assert_eq!(f["status"], serde_json::Value::Null);
    assert!(f["error"].as_str().is_some_and(|e| !e.is_empty()));
}

#[tokio::test]
async fn upstream_proxy_is_used() {
    let first = start().await;
    let second = start().await;
    let up = https_upstream(true).await;
    let plain = http_upstream().await;
    first
        .put(
            "/settings",
            json!({"upstream_proxy": format!("http://{}", second.proxy)}),
        )
        .await;
    let client = first.client().build().unwrap();
    for url in [
        format!("https://{up}/chained"),
        format!("http://{plain}/chained-plain"),
    ] {
        assert_eq!(client.get(url).send().await.unwrap().status(), 200);
    }
    second.flow("/chained").await;
    second.flow("/chained-plain").await;
    first.flow("/chained").await;
}

#[tokio::test]
async fn head_chunked_upload_and_expect_continue() {
    let env = start().await;
    let up = http_upstream().await;
    let client = env.client().build().unwrap();
    // HEAD describes a body that never comes; the connection stays usable.
    for _ in 0..2 {
        let res = client
            .head(format!("http://{up}/head"))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), 200);
        assert!(res.headers().contains_key("content-length"));
    }
    assert_eq!(env.get("/status").await["flows"], 2);

    for (path, held) in [("/chunked", false), ("/chunked-held", true)] {
        env.put("/intercept", json!({"enabled": held})).await;
        let request = format!(
            "POST http://{up}{path} HTTP/1.1\r\nHost: {up}\r\nTransfer-Encoding: chunked\r\n\
             Expect: 100-continue\r\nConnection: close\r\n\r\n3\r\nabc\r\n2;x=1\r\nde\r\n0\r\n\r\n"
        );
        let proxy = env.proxy;
        let pending = tokio::spawn(async move { roundtrip(proxy, &request).await });
        if held {
            let item = env.held(1).await.remove(0);
            env.post(&format!("/intercept/{}/forward", item["id"]), json!({}))
                .await;
        }
        let response = pending.await.unwrap();
        assert!(
            response.starts_with("HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 200"),
            "{response}"
        );
        assert!(response.ends_with("body=abcde"), "{response}");
        let f = env.flow(path).await;
        assert_eq!(f["req_len"], 5);
        assert!(raw(&f["request"]).ends_with("\r\n\r\nabcde"));
    }
}

/// A connection a browser opened to spare and never used is no error. One that is refused for
/// its certificate is, and only that one asks whether the CA is trusted.
#[tokio::test]
async fn only_a_rejected_certificate_asks_about_the_ca() {
    use rustls::pki_types::ServerName;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let env = start().await;
    let up = https_upstream(false).await;
    let config = |roots: rustls::RootCertStore| {
        let builder =
            rustls::ClientConfig::builder_with_provider(hermaion::proxy::upstream::crypto());
        std::sync::Arc::new(
            builder
                .with_safe_default_protocol_versions()
                .unwrap()
                .with_root_certificates(roots)
                .with_no_client_auth(),
        )
    };
    let name = || ServerName::try_from("127.0.0.1").unwrap();
    let hello = || {
        let config = config(rustls::RootCertStore::empty());
        let mut tls = rustls::ClientConnection::new(config, name()).unwrap();
        let mut bytes = Vec::new();
        tls.write_tls(&mut bytes).unwrap();
        bytes
    };

    // Closed inside the handshake, before and after the certificate has come.
    for wait in [false, true] {
        for reset in [false, true] {
            let mut tcp = env.tunnel(up).await;
            tcp.write_all(&hello()).await.unwrap();
            if wait {
                tcp.read_exact(&mut [0; 5]).await.unwrap();
            }
            if reset {
                tcp.set_zero_linger().unwrap();
            }
            drop(tcp);
        }
    }
    // Said nothing but goodbye: close_notify.
    let mut tcp = env.tunnel(up).await;
    tcp.write_all(&hello()).await.unwrap();
    tcp.read_exact(&mut [0; 5]).await.unwrap();
    tcp.write_all(&[0x15, 3, 3, 0, 2, 1, 0]).await.unwrap();
    drop(tcp);
    // Closed after a complete handshake.
    drop(env.tls_tunnel(up).await);
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    let list = env.get("/flows").await;
    assert_eq!(list["total"], 0, "{list}");

    // Does not trust the CA, and says so.
    let tcp = env.tunnel(up).await;
    tokio_rustls::TlsConnector::from(config(rustls::RootCertStore::empty()))
        .connect(name(), tcp)
        .await
        .unwrap_err();
    let error = async |n: u64| {
        for _ in 0..100 {
            let list = env.get("/flows").await;
            if list["total"] == n {
                return list["flows"][0].clone();
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        panic!("no flow {n}: {}", env.get("/flows").await);
    };
    let f = error(1).await;
    assert_eq!(f["method"], "CONNECT");
    let text = f["error"].as_str().unwrap();
    assert!(text.contains("is the Hermaion CA trusted?"), "{text}");

    // Another complaint (handshake_failure) is a failure with another reason.
    let mut tcp = env.tunnel(up).await;
    tcp.write_all(&hello()).await.unwrap();
    tcp.read_exact(&mut [0; 5]).await.unwrap();
    tcp.write_all(&[0x15, 3, 3, 0, 2, 2, 40]).await.unwrap();
    let f = error(2).await;
    let text = f["error"].as_str().unwrap();
    assert!(
        text.contains("handshake") && !text.contains("trusted"),
        "{text}"
    );
}
