//! Rule 2: nothing on a web page may read or burden the app listener.

mod common;

use std::io::Write;

use common::{Env, roundtrip, start};
use serde_json::json;
use tokio::io::AsyncWriteExt;

fn status(answer: &str) -> u16 {
    answer.split_whitespace().nth(1).unwrap().parse().unwrap()
}

/// One request to the app listener with `Host: 127.0.0.1:<port>` and these header lines.
async fn ask(env: &Env, method: &str, path: &str, headers: &[&str]) -> String {
    let mut request = format!("{method} {path} HTTP/1.1\r\nHost: {}\r\n", env.app);
    for h in headers {
        request += &format!("{h}\r\n");
    }
    roundtrip(env.app, &(request + "Connection: close\r\n\r\n")).await
}

const READS: [&str; 13] = [
    "/api/status",
    "/api/flows",
    "/api/flows?q=x&search_bodies=1",
    "/api/flows/1",
    "/api/flows/1/ws",
    "/api/sitemap",
    "/api/intercept",
    "/api/scope",
    "/api/rules",
    "/api/settings",
    "/api/repeater/tabs",
    "/api/intruder/attacks",
    "/api/nothing",
];
const UPGRADE: [&str; 4] = [
    "Upgrade: websocket",
    "Connection: Upgrade",
    "Sec-WebSocket-Version: 13",
    "Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==",
];

#[tokio::test]
async fn reads_need_the_header() {
    let env = start().await;
    for path in READS {
        for method in ["GET", "HEAD"] {
            assert_eq!(
                status(&ask(&env, method, path, &[]).await),
                403,
                "{method} {path}"
            );
        }
        for wrong in ["X-Hermaion: 0", "X-Hermaion:", "X-Hermaion: 1, 1"] {
            assert_eq!(
                status(&ask(&env, "GET", path, &[wrong]).await),
                403,
                "{wrong}"
            );
        }
        assert_ne!(
            status(&ask(&env, "GET", path, &["X-Hermaion: 1"]).await),
            403,
            "{path}"
        );
    }
    // What a browser loads without custom headers.
    for path in ["/", "/index.html", "/api/ca.pem", "/api/ca.der"] {
        assert_eq!(status(&ask(&env, "GET", path, &[]).await), 200, "{path}");
    }
    assert_eq!(status(&ask(&env, "POST", "/api/ca.pem", &[]).await), 403);
    // Spellings that might be routed like the exceptions or miss the rule.
    for path in [
        "/api/ca.pem/",
        "/api/ca.pem/../flows",
        "/api//flows",
        "/api/",
        "/api",
    ] {
        assert_eq!(status(&ask(&env, "GET", path, &[]).await), 403, "{path}");
    }
    assert!(
        !ask(&env, "GET", "/%61pi/flows", &[])
            .await
            .contains("\"flows\"")
    );
}

#[tokio::test]
async fn other_sites_get_nothing() {
    let env = start().await;
    let mut routes = READS.to_vec();
    routes.extend([
        "/",
        "/index.html",
        "/assets/x.js",
        "/api/ca.pem",
        "/api/ca.der",
        "/api/events",
    ]);
    for site in ["cross-site", "same-site", "Cross-Site", "what"] {
        let site = format!("Sec-Fetch-Site: {site}");
        for path in &routes {
            let r = ask(&env, "GET", path, &[&site, "X-Hermaion: 1"]).await;
            assert_eq!(status(&r), 403, "{site} {path}");
        }
        let r = ask(
            &env,
            "POST",
            "/mcp",
            &[&site, "Content-Type: application/json"],
        )
        .await;
        assert_eq!(status(&r), 403, "{site} /mcp");
    }
    // One good value does not excuse a bad one.
    let both = [
        "Sec-Fetch-Site: same-origin",
        "Sec-Fetch-Site: cross-site",
        "X-Hermaion: 1",
    ];
    assert_eq!(status(&ask(&env, "GET", "/api/status", &both).await), 403);
    for site in ["Sec-Fetch-Site: same-origin", "Sec-Fetch-Site: none"] {
        assert_eq!(status(&ask(&env, "GET", "/", &[site]).await), 200);
        assert_eq!(status(&ask(&env, "GET", "/api/ca.pem", &[site]).await), 200);
        assert_eq!(
            status(&ask(&env, "GET", "/api/status", &[site, "X-Hermaion: 1"]).await),
            200
        );
    }
}

/// The status of an events upgrade.
async fn upgrade(env: &Env, extra: &[&str]) -> u16 {
    let mut request = format!("GET /api/events HTTP/1.1\r\nHost: {}\r\n", env.app);
    for h in UPGRADE.iter().chain(extra) {
        request += &format!("{h}\r\n");
    }
    let mut tcp = tokio::net::TcpStream::connect(env.app).await.unwrap();
    tcp.write_all((request + "\r\n").as_bytes()).await.unwrap();
    let mut first = [0; 12];
    tokio::io::AsyncReadExt::read_exact(&mut tcp, &mut first)
        .await
        .unwrap();
    status(std::str::from_utf8(&first).unwrap())
}

#[tokio::test]
async fn events_socket() {
    let env = start().await;
    let own = format!("Origin: http://{}", env.app);
    assert_eq!(upgrade(&env, &[]).await, 101);
    assert_eq!(upgrade(&env, &[&own]).await, 101);
    assert_eq!(
        upgrade(&env, &[&own, "Sec-Fetch-Site: same-origin"]).await,
        101
    );
    for site in ["cross-site", "same-site", "none"] {
        let site = format!("Sec-Fetch-Site: {site}");
        assert_eq!(upgrade(&env, &[&own, &site]).await, 403, "{site}");
        assert_eq!(upgrade(&env, &[&site]).await, 403, "{site}");
    }
    for origin in ["null", "http://127.0.0.1:1", "http://evil.test"] {
        let origin = format!("Origin: {origin}");
        assert_eq!(upgrade(&env, &[&origin]).await, 403, "{origin}");
        assert_eq!(
            upgrade(&env, &[&origin, "X-Hermaion: 1"]).await,
            403,
            "{origin}"
        );
    }
}

#[tokio::test]
async fn answers_stay_out_of_other_pages() {
    let env = start().await;
    for (path, headers) in [
        ("/api/status", &["X-Hermaion: 1"][..]),
        ("/api/status", &[]),
        ("/api/flows/99", &["X-Hermaion: 1"]),
        ("/api/ca.pem", &[]),
        ("/api/ca.der", &[]),
        ("/mcp", &[]),
        ("/", &[]),
    ] {
        let r = ask(&env, "GET", path, headers).await.to_ascii_lowercase();
        let head = r.split("\r\n\r\n").next().unwrap();
        for line in [
            "x-content-type-options: nosniff",
            "cross-origin-resource-policy: same-origin",
            "x-frame-options: deny",
        ] {
            assert_eq!(head.matches(line).count(), 1, "{path} {line}: {head}");
        }
        assert_eq!(
            head.contains("cache-control: no-store"),
            path != "/",
            "{path}"
        );
        assert!(!head.contains("access-control-"), "{path}");
    }
}

#[tokio::test]
async fn host_port_is_digits() {
    let env = start().await;
    let port = env.app.port();
    for (host, expected) in [
        (format!("127.0.0.1:{port}"), 200),
        (format!("127.0.0.1:+{port}"), 403),
        (format!("[::1]:+{port}"), 403),
        (format!("[::1]x:{port}"), 403),
        (format!("127.0.0.1:0{port}"), 403),
        ("127.0.0.1:".into(), 403),
    ] {
        let r = format!("GET / HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n");
        assert_eq!(status(&roundtrip(env.app, &r).await), expected, "{host}");
    }
}

#[tokio::test]
async fn internal_errors_say_nothing() {
    let env = start().await;
    // Every read fails from here on.
    let db = rusqlite::Connection::open(env.dir.path().join("projects/test.db")).unwrap();
    db.execute_batch("DROP TABLE flows").unwrap();
    for path in [
        "/api/status",
        "/api/flows",
        "/api/flows?q=x&search_bodies=1",
        "/api/sitemap",
    ] {
        let r = ask(&env, "GET", path, &["X-Hermaion: 1"]).await;
        assert_eq!(status(&r), 500, "{path}");
        assert!(
            r.contains("internal error") && !r.contains("no such table"),
            "{r}"
        );
    }
    // The caller's own mistakes are still explained.
    let r = ask(&env, "GET", "/api/flows?status=abc", &["X-Hermaion: 1"]).await;
    assert_eq!(status(&r), 400);
    assert!(r.contains("status must be"), "{r}");
}

#[tokio::test]
async fn scope_rules_that_mean_nothing_are_refused() {
    let env = start().await;
    for rule in [
        json!({"host": "http://lab.test"}),
        json!({"host": "a", "scheme": "ftp"}),
    ] {
        let body = json!({"include": [], "exclude": [rule]}).to_string();
        let request = format!(
            "PUT /api/scope HTTP/1.1\r\nHost: {}\r\nX-Hermaion: 1\r\nContent-Type: application/json\r\n\
             Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
            env.app,
            body.len()
        );
        assert_eq!(status(&roundtrip(env.app, &request).await), 400);
    }
    // An exclude for every host, over the API.
    env.put(
        "/scope",
        json!({"include": [{"host": "*"}], "exclude": [{"host": "", "path_prefix": "/logout"}]}),
    )
    .await;
    assert_eq!(
        env.get("/scope").await["exclude"][0]["path_prefix"],
        "/logout"
    );
}

/// A server that answers every request with this gzip body.
async fn gzip_server(body: Vec<u8>) -> std::net::SocketAddr {
    let app = axum::Router::new().fallback(move || {
        let body = body.clone();
        async move {
            (
                [("content-type", "text/html"), ("content-encoding", "gzip")],
                body,
            )
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    addr
}

#[tokio::test]
async fn a_body_rule_never_shortens_a_response() {
    let env = start().await;
    env.put(
        "/rules",
        json!([{"target": "response_body", "find": "AAAAAAAAAAAAAAAA", "replace": "AAAAAAAAAAAAAAAB"}]),
    )
    .await;
    let gzip = |extra: usize| {
        let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        e.write_all(&vec![b'A'; (64 << 20) - 7 + extra]).unwrap();
        e.write_all(b"THE-END").unwrap();
        e.finish().unwrap()
    };
    let client = env.client().build().unwrap();

    let sent = gzip(1);
    let up = gzip_server(sent.clone()).await;
    let res = client
        .get(format!("http://{up}/over"))
        .send()
        .await
        .unwrap();
    assert_eq!(res.headers()["content-encoding"], "gzip");
    assert!(res.bytes().await.unwrap() == sent, "the bytes were changed");
    let f = env.flow("/over").await;
    assert_eq!((&f["status"], &f["edited"]), (&json!(200), &json!(false)));
    let note = f["error"].as_str().unwrap();
    assert!(
        note.starts_with("note: ") && note.contains("64 MiB"),
        "{note}"
    );
    // Not shown as if it were all there.
    assert_eq!(f["response"]["decoded"], false);

    // Exactly at the limit the rule works.
    let up = gzip_server(gzip(0)).await;
    let res = client
        .get(format!("http://{up}/fits"))
        .send()
        .await
        .unwrap();
    assert!(res.headers().get("content-encoding").is_none());
    let body = res.bytes().await.unwrap();
    assert_eq!(body.len(), 64 << 20);
    assert!(body.starts_with(b"AAAAAAAAAAAAAAABA") && body.ends_with(b"THE-END"));
    let f = env.flow("/fits").await;
    assert_eq!((&f["error"], &f["edited"]), (&json!(null), &json!(true)));
}
