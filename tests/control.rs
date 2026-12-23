//! Intercept, rules, scope, filters, the API's defences and events.

mod common;

use common::*;
use futures_util::StreamExt;
use reqwest::{Method, Version};
use serde_json::{Value, json};

/// A message with its body framed by a `content-length` that is right, and no codings.
fn with_length(message: &str) -> String {
    let (head, body) = message.split_once("\r\n\r\n").unwrap();
    let mut lines: Vec<String> = head
        .split("\r\n")
        .filter(|l| {
            let l = l.to_ascii_lowercase();
            !["content-length:", "content-encoding:", "transfer-encoding:"]
                .iter()
                .any(|name| l.starts_with(name))
        })
        .map(String::from)
        .collect();
    lines.push(format!("content-length: {}", body.len()));
    format!("{}\r\n\r\n{body}", lines.join("\r\n"))
}

#[tokio::test]
async fn intercept_request_forward_edit_drop() {
    let env = start().await;
    let up = http_upstream().await;
    env.put("/intercept", json!({"enabled": true})).await;
    let client = env.client().build().unwrap();
    let send = |path: &str| {
        let req = client.post(format!("http://{up}{path}")).body("original");
        tokio::spawn(async move {
            let res = req.send().await.unwrap();
            (res.status().as_u16(), res.text().await.unwrap())
        })
    };

    let pending = send("/as-is");
    let item = env.held(1).await.remove(0);
    assert_eq!(item["kind"], "request");
    assert_eq!(item["summary"]["path"], "/as-is");
    assert!(raw(&item["message"]).ends_with("original"));
    env.post(&format!("/intercept/{}/forward", item["id"]), json!({}))
        .await;
    assert_eq!(
        pending.await.unwrap().1,
        "POST /as-is x-test= body=original"
    );
    assert_eq!(env.flow("/as-is").await["edited"], false);

    let pending = send("/before");
    let item = env.held(1).await.remove(0);
    // An edit goes out exactly as given, so the editor states the new length itself, as
    // the UI does with "Update Content-Length" on.
    let edited = with_length(
        &raw(&item["message"])
            .replace("/before", "/after")
            .replace("original", "changed by hand"),
    );
    env.post(
        &format!("/intercept/{}/forward", item["id"]),
        json!({"raw_b64": b64(&edited)}),
    )
    .await;
    assert_eq!(
        pending.await.unwrap().1,
        "POST /after x-test= body=changed by hand"
    );
    let f = env.flow("/after").await;
    assert_eq!(f["edited"], true);
    assert!(raw(&f["request"]).contains("ontent-length: 15\r\n"));
    assert_eq!(raw(&f["request"]), edited);
    assert!(raw(&f["original_request"]).starts_with("POST /before "));
    assert!(raw(&f["original_request"]).ends_with("original"));

    let pending = send("/dropped");
    let item = env.held(1).await.remove(0);
    env.post(&format!("/intercept/{}/drop", item["id"]), json!({}))
        .await;
    assert_eq!(pending.await.unwrap().0, 502);
    assert_eq!(env.flow("/dropped").await["error"], "dropped by user");

    // Switching off releases what is queued.
    let a = send("/a");
    let b = send("/b");
    env.held(2).await;
    env.put("/intercept", json!({"enabled": false})).await;
    assert_eq!(a.await.unwrap().0, 200);
    assert_eq!(b.await.unwrap().0, 200);
    env.held(0).await;
}

#[tokio::test]
async fn intercept_responses_and_h2() {
    let env = start().await;
    env.put("/intercept", json!({"enabled": true, "responses": true}))
        .await;
    let cases = [
        ("http", http_upstream().await, Version::HTTP_11),
        ("https", https_upstream(true).await, Version::HTTP_2),
    ];
    for (scheme, up, version) in cases {
        let client = env.client().build().unwrap();
        let get = |path: &str| {
            let req = client.get(format!("{scheme}://{up}{path}"));
            tokio::spawn(async move {
                let res = req.send().await.unwrap();
                (
                    res.status().as_u16(),
                    res.version(),
                    res.text().await.unwrap(),
                )
            })
        };
        let forward = |item: &Value, body: Value| {
            let env = &env;
            let path = format!("/intercept/{}/forward", item["id"]);
            async move { env.post(&path, body).await }
        };

        // A compressed response is edited as plain text.
        let pending = get("/gzip");
        forward(&env.held(1).await[0], json!({})).await;
        let item = env.held(1).await.remove(0);
        assert_eq!(item["kind"], "response");
        assert!(raw(&item["message"]).ends_with(GZIP_TEXT));
        // The body was shown decoded and de-chunked, and the edit is sent as given: the
        // editor takes the codings out of the head and states the length, as the UI does.
        assert_eq!(item["message"]["decoded"], true);
        let edited = with_length(&raw(&item["message"]).replace("quick brown", "slow green"));
        forward(&item, json!({"raw_b64": b64(&edited)})).await;
        let (status, got_version, text) = pending.await.unwrap();
        assert_eq!((status, got_version), (200, version));
        assert_eq!(text, GZIP_TEXT.replace("quick brown", "slow green"));

        let pending = get("/status-edit");
        forward(&env.held(1).await[0], json!({})).await;
        let item = env.held(1).await.remove(0);
        let edited = raw(&item["message"]).replacen("200 OK", "418 Teapot", 1);
        forward(&item, json!({"raw_b64": b64(&edited)})).await;
        assert_eq!(pending.await.unwrap().0, 418);

        let pending = get("/drop-response");
        forward(&env.held(1).await[0], json!({})).await;
        let item = env.held(1).await.remove(0);
        env.post(&format!("/intercept/{}/drop", item["id"]), json!({}))
            .await;
        assert_eq!(pending.await.unwrap().0, 502);

        let pending = get("/edit-request");
        let item = env.held(1).await.remove(0);
        let edited = raw(&item["message"]).replace("/edit-request", "/edited-request");
        forward(&item, json!({"raw_b64": b64(&edited)})).await;
        env.put("/intercept", json!({"enabled": false})).await;
        assert!(pending.await.unwrap().2.starts_with("GET /edited-request "));
        env.put("/intercept", json!({"enabled": true})).await;

        // Images are skipped by default.
        assert_eq!(get("/image.png").await.unwrap().0, 200);
    }
    let f = env.get("/flows?q=status-edit").await;
    let id = &f["flows"][0]["id"];
    let detail = env.get(&format!("/flows/{id}")).await;
    assert_eq!(detail["status"], 418);
    assert_eq!(detail["edited"], true);
    assert!(raw(&detail["original_response"]).contains("200"));
}

#[tokio::test]
async fn scope_flags_intercept_scope_only_and_filters() {
    let env = start().await;
    let up = http_upstream().await;
    let client = env.client().build().unwrap();
    client
        .get(format!("http://{up}/admin/a"))
        .send()
        .await
        .unwrap()
        .bytes()
        .await
        .unwrap();
    assert_eq!(env.flow("/admin/a").await["in_scope"], false);

    env.put(
        "/scope",
        json!({"include": [{"enabled": true, "scheme": "http", "host": "127.0.0.1", "port": up.port(), "path_prefix": "/admin"}],
               "exclude": []}),
    )
    .await;
    // The history follows the scope.
    assert_eq!(env.flow("/admin/a").await["in_scope"], true);
    assert_eq!(
        env.get("/scope").await["include"][0]["path_prefix"],
        "/admin"
    );
    client
        .get(format!("http://{up}/missing"))
        .send()
        .await
        .unwrap()
        .bytes()
        .await
        .unwrap();
    client
        .post(format!("http://{up}/admin/b"))
        .body("x")
        .send()
        .await
        .unwrap()
        .bytes()
        .await
        .unwrap();
    client
        .get(format!("http://{up}/image.png"))
        .send()
        .await
        .unwrap()
        .bytes()
        .await
        .unwrap();
    env.flow("/image.png").await;
    assert_eq!(env.flow("/admin/b").await["in_scope"], true);
    assert_eq!(env.flow("/missing").await["in_scope"], false);

    let count = |query: &str| {
        let env = &env;
        let path = format!("/flows?{query}");
        async move { env.get(&path).await["total"].as_u64().unwrap() }
    };
    assert_eq!(count("").await, 4);
    assert_eq!(count("scope_only=1").await, 2);
    assert_eq!(count("method=post").await, 1);
    assert_eq!(count("status=404").await, 1);
    assert_eq!(count("status=4xx").await, 1);
    assert_eq!(count("status=2xx").await, 3);
    assert_eq!(count("mime=image").await, 1);
    assert_eq!(count("host=127.0.0.1").await, 4);
    assert_eq!(count("host=other").await, 0);
    assert_eq!(count("source=repeater").await, 0);
    assert_eq!(count("q=admin&method=GET").await, 1);
    let page = env.get("/flows?limit=2").await;
    assert_eq!(page["total"], 4);
    assert_eq!(page["flows"].as_array().unwrap().len(), 2);
    assert_eq!(page["flows"][0]["path"], "/image.png");
    let older = env
        .get(&format!("/flows?before_id={}", page["flows"][1]["id"]))
        .await;
    assert_eq!(older["flows"].as_array().unwrap().len(), 2);

    let map = env.get("/sitemap?scope_only=1").await;
    assert_eq!(map["hosts"][0]["count"], 2);
    assert_eq!(map["hosts"][0]["paths"][0]["path"], "/admin/a");
    assert_eq!(map["hosts"][0]["paths"][1]["methods"], json!(["POST"]));

    // Only in-scope messages are held when asked.
    env.put("/intercept", json!({"enabled": true, "scope_only": true}))
        .await;
    let out = client
        .get(format!("http://{up}/free"))
        .send()
        .await
        .unwrap();
    assert_eq!(out.status(), 200);
    env.put("/intercept", json!({"enabled": false})).await;

    // Annotations survive, can be cleared, and flows can be deleted.
    let id = page["flows"][0]["id"].clone();
    let patch = |body: Value| env.api(Method::PATCH, "/flows/1", Some(body));
    assert_eq!(
        patch(json!({"comment": "look", "highlight": "red"})).await["highlight"],
        "red"
    );
    let f = patch(json!({"highlight": null})).await;
    assert_eq!(
        (f["comment"].as_str(), f["highlight"].as_str()),
        (Some("look"), None)
    );
    assert_eq!(count("q=look").await, 1);
    assert_eq!(
        env.api(Method::DELETE, &format!("/flows?ids={id}"), None)
            .await["deleted"],
        1
    );
    assert_eq!(
        env.api(Method::DELETE, "/flows", Some(json!({"ids": [1]})))
            .await["deleted"],
        1
    );
    assert_eq!(count("").await, 3);
    assert_eq!(env.api(Method::DELETE, "/flows", None).await["deleted"], 3);
    assert_eq!(count("").await, 0);
}

#[tokio::test]
async fn replace_rules_on_all_targets() {
    let env = start().await;
    let rules = env
        .put(
            "/rules",
            json!([
                {"target": "request_head", "is_regex": true, "find": "^x-test: .*$", "replace": "x-test: swapped"},
                {"target": "request_body", "find": "secret", "replace": "public!!"},
                {"target": "response_head", "is_regex": false, "find": "200 OK", "replace": "201 Created"},
                {"target": "response_body", "is_regex": true, "find": "(quick) (brown)", "replace": "$2 $1"},
                {"target": "response_body", "find": "GET", "replace": "never", "scope_only": true},
                {"target": "response_body", "find": "GET", "replace": "off", "enabled": false}
            ]),
        )
        .await;
    assert_eq!(rules[0]["id"], 1);
    for up in [http_upstream().await, https_upstream(true).await] {
        let scheme = if env.get("/status").await["flows"] == 0 {
            "http"
        } else {
            "https"
        };
        let client = env.client().build().unwrap();
        let res = client
            .post(format!("{scheme}://{up}/r"))
            .header("x-test", "typed")
            .body("a secret")
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), 201);
        assert_eq!(
            res.text().await.unwrap(),
            "POST /r x-test=swapped body=a public!!"
        );
        let f = env.flow("/r").await;
        assert_eq!(f["edited"], true);
        assert!(raw(&f["original_request"]).ends_with("a secret"));
        assert!(raw(&f["original_response"]).contains("200"));

        let text = client
            .get(format!("{scheme}://{up}/gzip"))
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        assert!(text.contains("brown quick"), "{text}");
    }
    // Invalid patterns are refused.
    let bad = reqwest::Client::new()
        .put(env.url("/rules"))
        .header("X-Hermaion", "1")
        .header("content-type", "application/json")
        .body(r#"[{"target":"request_head","is_regex":true,"find":"("}]"#)
        .send()
        .await
        .unwrap();
    assert_eq!(bad.status(), 400);
    assert!(bad.text().await.unwrap().contains("\"error\""));
}

#[tokio::test]
async fn app_listener_refuses_web_pages() {
    let env = start().await;
    let app = env.app;
    let port = app.port();
    let ask = |method: &str, path: &str, headers: String| {
        let request = format!("{method} {path} HTTP/1.1\r\n{headers}Connection: close\r\n\r\n");
        async move { roundtrip(app, &request).await }
    };
    let status = |r: &str| r.split_whitespace().nth(1).unwrap().parse::<u16>().unwrap();
    let ours = format!("Host: 127.0.0.1:{port}\r\n");

    for host in [
        format!("127.0.0.1:{port}"),
        format!("localhost:{port}"),
        format!("[::1]:{port}"),
    ] {
        assert_eq!(
            status(
                &ask(
                    "GET",
                    "/api/status",
                    format!("Host: {host}\r\nX-Hermaion: 1\r\n")
                )
                .await
            ),
            200,
            "{host}"
        );
    }
    for host in [
        format!("evil.test:{port}"),
        "127.0.0.1:1".into(),
        "127.0.0.1".into(),
        format!("a@127.0.0.1:{port}"),
    ] {
        for path in ["/api/status", "/", "/api/events", "/mcp"] {
            assert_eq!(
                status(&ask("GET", path, format!("Host: {host}\r\n")).await),
                403,
                "{host} {path}"
            );
        }
    }
    assert_eq!(status(&ask("GET", "/api/status", String::new()).await), 403);
    for origin in ["http://evil.test", "null", "https://127.0.0.1"] {
        let r = ask("GET", "/api/flows", format!("{ours}Origin: {origin}\r\n")).await;
        assert_eq!(status(&r), 403, "{origin}");
    }
    let r = ask(
        "GET",
        "/api/flows",
        format!("{ours}Origin: http://localhost:{port}\r\nX-Hermaion: 1\r\n"),
    )
    .await;
    assert_eq!(status(&r), 200);
    assert!(!r.to_ascii_lowercase().contains("access-control-"));

    // Writes need the header a cross-site page cannot set.
    let r = ask("DELETE", "/api/flows", ours.clone()).await;
    assert_eq!(status(&r), 403);
    assert!(r.contains("\"error\""));
    assert_eq!(
        status(&ask("OPTIONS", "/api/flows", ours.clone()).await),
        403
    );
    assert_eq!(
        status(&ask("DELETE", "/api/flows", format!("{ours}X-Hermaion: 1\r\n")).await),
        200
    );
    assert_eq!(status(&ask("POST", "/api/send", ours.clone()).await), 403);
    // Past the guard, and refused only for having no JSON body.
    assert_eq!(
        status(&ask("POST", "/api/send", format!("{ours}X-Hermaion: 1\r\n")).await),
        415
    );
    assert_eq!(status(&ask("POST", "/mcp", ours.clone()).await), 415);
    assert_eq!(
        status(&ask("GET", "/api/nothing", format!("{ours}X-Hermaion: 1\r\n")).await),
        404
    );
    assert_eq!(status(&ask("GET", "/", ours.clone()).await), 200);
    // Every active route has the same defence: foreign Host, foreign Origin, missing X-Hermaion.
    for (method, path) in [
        ("POST", "/api/send"),
        ("PUT", "/api/repeater/tabs"),
        ("POST", "/api/intruder/attacks"),
        ("POST", "/api/intruder/attacks/1/pause"),
        ("POST", "/api/intruder/attacks/1/resume"),
        ("POST", "/api/intruder/attacks/1/stop"),
        ("DELETE", "/api/intruder/attacks/1"),
        ("POST", "/api/browser/launch"),
    ] {
        for headers in [
            format!("Host: evil.test:{port}\r\nX-Hermaion: 1\r\n"),
            format!("{ours}Origin: http://evil.test\r\nX-Hermaion: 1\r\n"),
            ours.clone(),
        ] {
            assert_eq!(
                status(&ask(method, path, headers.clone()).await),
                403,
                "{path} {headers}"
            );
        }
    }
    let r = ask(
        "POST",
        "/mcp",
        format!("{ours}Origin: http://evil.test\r\n"),
    )
    .await;
    assert_eq!(status(&r), 403);
    // Path tricks only ever reach the UI's own files.
    assert!(
        !ask("GET", "/../../../etc/passwd", ours.clone())
            .await
            .contains("root:")
    );
    assert_eq!(
        status(&ask("GET", "/../Cargo.toml", ours.clone()).await),
        404
    );
}

#[tokio::test]
async fn proxy_refuses_its_own_listeners() {
    let env = start().await;
    for port in [env.app.port(), env.proxy.port()] {
        for host in [
            "127.0.0.1",
            "localhost",
            "127.1",
            "0.0.0.0",
            "[::ffff:127.0.0.1]",
            "[::1]",
            "127.0.0.2",
        ] {
            let r = roundtrip(
                env.proxy,
                &format!("GET http://{host}:{port}/api/status HTTP/1.1\r\nHost: {host}:{port}\r\nConnection: close\r\n\r\n"),
            )
            .await;
            assert!(r.starts_with("HTTP/1.1 403"), "{host}:{port} {r}");
            assert!(!r.contains("ca_sha256"));
            let r = roundtrip(
                env.proxy,
                &format!("CONNECT {host}:{port} HTTP/1.1\r\n\r\n"),
            )
            .await;
            assert!(r.starts_with("HTTP/1.1 403"), "CONNECT {host}:{port} {r}");
        }
    }
}

#[tokio::test]
async fn events_arrive_batched_and_readable() {
    let env = start().await;
    let up = http_upstream().await;
    let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{}/api/events", env.app))
        .await
        .unwrap();
    env.client()
        .build()
        .unwrap()
        .get(format!("http://{up}/ev"))
        .send()
        .await
        .unwrap();
    env.put("/scope", json!({"include": [], "exclude": []}))
        .await;
    let mut kinds = Vec::new();
    while !kinds.iter().any(|k| k == "scope.changed") {
        let message = tokio::time::timeout(std::time::Duration::from_secs(5), ws.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let event: Value = serde_json::from_str(message.to_text().unwrap()).unwrap();
        if event["type"] == "flow.new" {
            // The flow can be read as soon as it is announced.
            env.get(&format!("/flows/{}", event["flow"]["id"])).await;
        }
        kinds.push(event["type"].as_str().unwrap().to_string());
    }
    assert!(kinds.contains(&"flow.new".to_string()), "{kinds:?}");
}

#[tokio::test]
async fn ca_and_history_persist_with_private_permissions() {
    use std::os::unix::fs::PermissionsExt;
    let env = start().await;
    let up = http_upstream().await;
    env.client()
        .build()
        .unwrap()
        .get(format!("http://{up}/kept"))
        .send()
        .await
        .unwrap();
    env.flow("/kept").await;
    env.put("/scope", json!({"include": [{"host": "lab.test"}]}))
        .await;
    let mode = |p: &str| {
        std::fs::metadata(env.dir.path().join(p))
            .unwrap()
            .permissions()
            .mode()
            & 0o777
    };
    assert_eq!(mode("ca/ca.key"), 0o600);
    assert_eq!(mode("projects"), 0o700);
    let fingerprint = env.get("/status").await["ca_sha256"].clone();

    let Env { hermaion, dir, .. } = env;
    hermaion.shutdown().await;
    let any = "127.0.0.1:0".parse().unwrap();
    let again = hermaion::Hermaion::start(hermaion::Config {
        project: "test".into(),
        data_dir: dir.path().into(),
        proxy_addr: any,
        app_addr: any,
        allow_remote: false,
    })
    .await
    .unwrap();
    assert_eq!(again.app.ca.sha256, fingerprint.as_str().unwrap());
    assert_eq!(again.app.store.count().await.unwrap(), 1);
    assert_eq!(again.app.scope().source.include[0].host, "lab.test");
}

#[tokio::test]
async fn a_client_that_leaves_is_cleaned_up() {
    let env = start().await;
    let up = http_upstream().await;
    let tls = https_upstream(true).await;
    env.put("/intercept", json!({"enabled": true})).await;
    // Held requests leave the queue with their client, over HTTP/1 and HTTP/2.
    for url in [format!("http://{up}/left1"), format!("https://{tls}/left2")] {
        let request = env.client().build().unwrap().get(url).send();
        let pending = tokio::spawn(request);
        env.held(1).await;
        pending.abort();
        env.held(0).await;
    }
    assert!(env.flow("/left1").await["error"].is_string());
    assert!(env.flow("/left2").await["error"].is_string());
    env.put("/intercept", json!({"enabled": false})).await;

    // Gone in the middle of a streamed upload.
    let mut tcp = tokio::net::TcpStream::connect(env.proxy).await.unwrap();
    let head =
        format!("POST http://{up}/half HTTP/1.1\r\nHost: {up}\r\nContent-Length: 100\r\n\r\npart");
    tokio::io::AsyncWriteExt::write_all(&mut tcp, head.as_bytes())
        .await
        .unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    drop(tcp);
    let f = env.flow("/half").await;
    assert!(f["error"].is_string(), "{f}");
    assert_eq!(f["req_len"], 4);
}
