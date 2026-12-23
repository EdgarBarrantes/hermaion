//! Sending, repeater tabs, the intruder and the browser's arguments. Localhost only.

mod common;

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use axum::Router;
use axum::routing::any;
use base64::{Engine, engine::general_purpose::STANDARD as B64};
use common::*;
use futures_util::StreamExt;
use hermaion::actions::{self, ActionError, AttackSpec, Origin, SendRequest};
use reqwest::Method;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;

fn target(addr: SocketAddr, scheme: &str) -> Value {
    json!({ "scheme": scheme, "host": addr.ip().to_string(), "port": addr.port() })
}

/// An API call that must fail; returns the status and the error text.
async fn refuse(env: &Env, method: Method, path: &str, body: Value) -> (u16, String) {
    let res = reqwest::Client::builder()
        .no_proxy()
        .build()
        .unwrap()
        .request(method, env.url(path))
        .header("X-Hermaion", "1")
        .header("content-type", "application/json")
        .body(body.to_string())
        .send()
        .await
        .unwrap();
    let status = res.status().as_u16();
    let body: Value = serde_json::from_str(&res.text().await.unwrap()).unwrap();
    (
        status,
        body["error"].as_str().unwrap_or_default().to_string(),
    )
}

#[tokio::test]
async fn send_http_https_h2() {
    let env = start().await;
    let http = http_upstream().await;
    let https = https_upstream(true).await;
    for (addr, scheme, h2) in [
        (http, "http", false),
        (https, "https", false),
        (https, "https", true),
    ] {
        let raw =
            format!("POST /s?{scheme}{h2} HTTP/1.1\r\nHost: {addr}\r\nx-test: a\r\n\r\nhello");
        let f = env
            .post(
                "/send",
                json!({"target": target(addr, scheme), "raw_b64": b64(&raw), "http2": h2, "source": "repeater"}),
            )
            .await;
        assert_eq!(f["status"], 200, "{f}");
        assert_eq!(f["source"], "repeater");
        assert_eq!(f["error"], Value::Null);
        assert_eq!(f["http_version"], if h2 { "2" } else { "1.1" });
        assert_eq!(f["path"], format!("/s?{scheme}{h2}"));
        assert_eq!(f["req_len"], 5);
        assert_eq!(f["mime"], "text");
        assert_eq!(f["remote_addr"], addr.to_string());
        let response = common::raw(&f["response"]);
        assert!(response.ends_with("x-test=a body=hello"), "{response}");
        assert_eq!(f["tls"].is_object(), scheme == "https");
        if scheme == "https" {
            assert_eq!(f["tls"]["verified"], false);
        }
        if !h2 {
            assert!(common::raw(&f["request"]).contains("\r\nContent-Length: 5\r\n\r\nhello"));
        }
        // The same thing is in the history.
        assert_eq!(env.get(&format!("/flows/{}", f["id"])).await, f);
    }
    assert_eq!(env.get("/flows").await["total"], 3);
}

#[tokio::test]
async fn failed_and_cancelled_sends_are_recorded() {
    let env = start().await;
    // A port nobody listens on.
    let closed = {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        l.local_addr().unwrap()
    };
    let raw = b64("GET /nobody HTTP/1.1\r\nHost: x\r\n\r\n");
    let f = env
        .post(
            "/send",
            json!({"target": target(closed, "http"), "raw_b64": raw}),
        )
        .await;
    assert!(f["error"].as_str().unwrap().contains("connect"), "{f}");
    assert_eq!(f["status"], Value::Null);
    assert_eq!(f["response"], Value::Null);
    assert!(common::raw(&f["request"]).starts_with("GET /nobody "));
    assert_eq!(
        env.get(&format!("/flows/{}", f["id"])).await["error"],
        f["error"]
    );

    // A server that never answers: timeout, then a caller that goes away.
    let silent = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let to = target(silent.local_addr().unwrap(), "http");
    let f = env
        .post(
            "/send",
            json!({"target": to, "raw_b64": raw, "timeout_ms": 200}),
        )
        .await;
    assert!(f["error"].as_str().unwrap().contains("200 ms"), "{f}");
    let req: SendRequest = serde_json::from_value(json!({"target": to, "raw_b64": raw})).unwrap();
    let gone = tokio::time::timeout(
        Duration::from_millis(200),
        actions::send(&env.hermaion.app, req, Origin::Ui),
    );
    assert!(gone.await.is_err());
    let last = env.get("/flows?limit=1").await["flows"][0].clone();
    assert_eq!(last["error"], "cancelled");

    // Verification failures are errors once the setting is on.
    let https = https_upstream(false).await;
    env.put("/settings", json!({"verify_upstream_tls": true}))
        .await;
    let f = env
        .post(
            "/send",
            json!({"target": target(https, "https"), "raw_b64": raw}),
        )
        .await;
    assert!(f["error"].as_str().unwrap().contains("Tls"), "{f}");
}

#[tokio::test]
async fn malformed_bytes_arrive_untouched() {
    let env = start().await;
    // Rules and intercept are for the proxy; a send must not meet them.
    env.put(
        "/rules",
        json!([{"enabled": true, "comment": "", "target": "request_head", "is_regex": false,
                "find": "weird", "replace": "CHANGED", "scope_only": false}]),
    )
    .await;
    env.put("/intercept", json!({"enabled": true, "responses": true}))
        .await;
    let (addr, mut seen) = raw_upstream("HTTP/1.1 299 Odd\r\nX: 1\r\n\r\nbody").await;
    let bytes = "gEt   /weird\t path HTTP/9.9\r\nno colon here\r\n fold: x\r\nContent-Length: 3\r\n\
                 content-length:  7\r\nTransfer-Encoding : chunked\r\nHost:\r\n\r\n";
    let f = env
        .post(
            "/send",
            json!({"target": target(addr, "http"), "raw_b64": b64(bytes), "update_content_length": false}),
        )
        .await;
    assert_eq!(seen.recv().await.unwrap(), bytes);
    assert_eq!(common::raw(&f["request"]), bytes);
    assert_eq!(f["status"], 299);
    assert_eq!(
        common::raw(&f["response"]),
        "HTTP/1.1 299 Odd\r\nX: 1\r\n\r\nbody"
    );
    assert_eq!(f["edited"], false);
}

#[tokio::test]
async fn bad_targets_and_own_listeners_are_refused() {
    let env = start().await;
    let raw = b64("GET /api/status HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n");
    let send = |host: &str, port: u16| json!({"target": {"scheme": "http", "host": host, "port": port}, "raw_b64": raw});
    for host in [
        "a/b",
        "u@a",
        "a?b",
        "a#b",
        "a b",
        "a\r\nX: y",
        "a\0",
        "a\u{a0}b",
        "",
        "[]",
        // What the sender would refuse too, but once per request.
        "a,b",
        "a\\b",
        "a%b",
        "a:b",
        "[a]",
        "::1]",
        "[[::1]]",
        "münchen.test",
        "ｌab.test",
    ] {
        let (status, _) = refuse(&env, Method::POST, "/send", send(host, 80)).await;
        assert_eq!(status, 400, "{host:?}");
        let attack = json!({"target": {"scheme": "http", "host": host, "port": 80}, "mode": "sniper",
            "template_b64": b64("GET /§a§ HTTP/1.1\r\n\r\n"), "payload_sets": [["x"]]});
        let (status, _) = refuse(&env, Method::POST, "/intruder/attacks", attack).await;
        assert_eq!(status, 400, "attack on {host:?}");
    }
    let attack = |host: &str, port: u16| {
        json!({"target": {"scheme": "https", "host": host, "port": port}, "mode": "sniper",
               "template_b64": b64("GET /§a§ HTTP/1.1\r\n\r\n"), "payload_sets": [["x"]]})
    };
    for port in [env.app.port(), env.proxy.port()] {
        for host in [
            "localhost",
            "LOCALHOST",
            "localhost.",
            "127.0.0.1",
            "127.0.0.2",
            "127.1",
            "[::1]",
            "::1",
            "::ffff:127.0.0.1",
            "0.0.0.0",
            "0",
            "::",
            "2130706433",
            "0x7f000001",
            "0x7f.0.0.1",
            "0177.0.0.1",
        ] {
            let (status, why) = refuse(&env, Method::POST, "/send", send(host, port)).await;
            assert_eq!(status, 403, "{host}: {why}");
            let (status, _) =
                refuse(&env, Method::POST, "/intruder/attacks", attack(host, port)).await;
            assert_eq!(status, 403, "attack on {host}");
        }
    }
    // Nor through an upstream proxy setting that points back at us.
    env.put(
        "/settings",
        json!({"upstream_proxy": format!("http://localhost:{}", env.proxy.port())}),
    )
    .await;
    let other = http_upstream().await;
    let (status, why) = refuse(&env, Method::POST, "/send", send("127.0.0.1", other.port())).await;
    assert_eq!(status, 403, "{why}");
    assert_eq!(env.get("/flows").await["total"], 0);
}

#[tokio::test]
async fn mcp_sends_stay_in_scope() {
    let env = start().await;
    let app = &env.hermaion.app;
    let (addr, mut seen) = raw_upstream("HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n").await;
    let send = |raw: &str| {
        let req: SendRequest =
            serde_json::from_value(json!({"target": target(addr, "http"), "raw_b64": b64(raw)}))
                .unwrap();
        actions::send(app, req, Origin::Mcp)
    };
    let get = |path: &str| format!("GET {path} HTTP/1.1\r\nHost: {addr}\r\n\r\n");
    let refused = |r: Result<_, ActionError>| matches!(r, Err(ActionError::Refused(_)));

    assert!(
        refused(send(&get("/app/")).await.map(|_| ())),
        "empty scope"
    );
    env.put("/scope", json!({"include": [{"host": "other.test"}]}))
        .await;
    assert!(refused(send(&get("/app/")).await.map(|_| ())), "other host");
    env.put(
        "/scope",
        json!({"include": [{"host": "127.0.0.1", "port": addr.port(), "path_prefix": "/app"}]}),
    )
    .await;
    for raw in [
        get("/admin"),
        get("/app/../admin"),
        get("http://evil.test/app/"),
        "GET /app/ HTTP/1.1\r\nHost: evil.test\r\n\r\n".into(),
        get("/app/") + &get("/admin"),
    ] {
        assert!(refused(send(&raw).await.map(|_| ())), "{raw:?}");
    }
    assert!(seen.try_recv().is_err(), "nothing may have been sent");
    assert_eq!(env.get("/flows").await["total"], 0);

    let f = send(&get("/app/ok")).await.unwrap();
    assert_eq!(f.flow.source, "mcp");
    assert_eq!(f.flow.status, Some(200));
    assert!(f.flow.in_scope);
    assert_eq!(seen.recv().await.unwrap(), get("/app/ok"));

    // An attack is judged on every request it would make.
    let attack = |payloads: Value| {
        let spec: AttackSpec = serde_json::from_value(json!({
            "target": target(addr, "http"), "mode": "sniper", "payload_sets": [payloads],
            "template_b64": b64(&get("/app/§x§")),
        }))
        .unwrap();
        actions::intruder_start(app, spec, Origin::Mcp)
    };
    assert!(refused(attack(json!(["a", "../admin"])).await.map(|_| ())));
    let a = attack(json!(["a", "b"])).await.unwrap();
    assert_eq!(finished(&env, a.id).await["attack"]["sent"], 2);
    // The UI is not held to the scope.
    env.post(
        "/send",
        json!({"target": target(addr, "http"), "raw_b64": b64(&get("/admin"))}),
    )
    .await;
}

#[tokio::test]
async fn repeater_tabs_round_trip() {
    let env = start().await;
    assert_eq!(env.get("/repeater/tabs").await, json!([]));
    let tabs = json!([{"id": 3, "name": "é", "target": {"scheme": "http", "host": "h", "port": 1},
                       "raw_b64": "AAE=", "history": [1, 2], "later_field": {"x": null}}]);
    assert_eq!(env.put("/repeater/tabs", tabs.clone()).await, tabs);
    assert_eq!(env.get("/repeater/tabs").await, tabs);
    assert_eq!(
        refuse(&env, Method::PUT, "/repeater/tabs", json!({"a": 1}))
            .await
            .0,
        400
    );
}

/// Poll until the attack is over; returns the results answer.
async fn finished(env: &Env, id: u64) -> Value {
    for _ in 0..400 {
        let r = env.get(&format!("/intruder/attacks/{id}/results")).await;
        if matches!(r["attack"]["state"].as_str(), Some("done" | "stopped")) {
            return r;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("attack {id} did not finish");
}

#[tokio::test]
async fn every_attack_mode() {
    let env = start().await;
    let up = http_upstream().await;
    let cases = [
        ("sniper", json!([["1", "2", "3"]]), 6, "/1/b", "/a/3"),
        ("battering_ram", json!([["1", "2", "3"]]), 3, "/1/1", "/3/3"),
        (
            "pitchfork",
            json!([["1", "2", "3"], ["x", "y"]]),
            2,
            "/1/x",
            "/2/y",
        ),
        (
            "cluster_bomb",
            json!([["1", "2", "3"], ["x", "y"]]),
            6,
            "/1/x",
            "/3/y",
        ),
    ];
    let mut flows = 0;
    for (mode, sets, count, first, last) in cases {
        let a = env
            .post(
                "/intruder/attacks",
                json!({"name": mode, "target": target(up, "http"), "mode": mode, "payload_sets": sets,
                       "template_b64": b64(&format!("GET /§a§/§b§ HTTP/1.1\r\nHost: {up}\r\n\r\n"))}),
            )
            .await;
        assert_eq!(a["total"], count);
        assert_eq!(a["state"], "running");
        assert_eq!(a["mode"], mode);
        let r = finished(&env, a["id"].as_u64().unwrap()).await;
        assert_eq!(r["attack"]["state"], "done");
        assert_eq!(r["attack"]["sent"], count);
        let results = r["results"].as_array().unwrap();
        let ns: Vec<u64> = results.iter().map(|r| r["n"].as_u64().unwrap()).collect();
        assert_eq!(ns, (1..=count).collect::<Vec<u64>>());
        for (result, path) in [(&results[0], first), (results.last().unwrap(), last)] {
            assert_eq!(result["status"], 200);
            let f = env.get(&format!("/flows/{}", result["flow_id"])).await;
            assert_eq!(f["path"], path);
            assert_eq!(f["source"], "intruder");
            assert!(common::raw(&f["response"]).contains(&format!("GET {path} ")));
        }
        flows += count;
    }
    assert_eq!(env.get("/flows?source=intruder").await["total"], flows);

    // Paging, listing, deleting.
    let page = env
        .get("/intruder/attacks/1/results?after_n=2&limit=2")
        .await;
    let ns: Vec<&Value> = page["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| &r["n"])
        .collect();
    assert_eq!(ns, [3, 4]);
    assert_eq!(
        env.get("/intruder/attacks").await.as_array().unwrap().len(),
        4
    );
    env.api(Method::DELETE, "/intruder/attacks/1", None).await;
    assert_eq!(
        env.get("/intruder/attacks").await.as_array().unwrap().len(),
        3
    );
    assert_eq!(env.get("/flows?source=intruder").await["total"], flows);
    let gone = refuse(
        &env,
        Method::GET,
        "/intruder/attacks/1/results",
        json!(null),
    )
    .await;
    assert_eq!(gone.0, 404);
}

#[tokio::test]
async fn bad_attacks_are_refused() {
    let env = start().await;
    let up = http_upstream().await;
    let good = json!({"name": "", "target": target(up, "http"), "mode": "sniper", "payload_sets": [["1"]],
                      "template_b64": b64("GET /§a§ HTTP/1.1\r\n\r\n")});
    let many: Vec<String> = (0..1001).map(|i| i.to_string()).collect();
    for (field, value) in [
        ("template_b64", b64("GET /a HTTP/1.1\r\n\r\n")),
        ("template_b64", b64("GET /§a HTTP/1.1\r\n\r\n")),
        ("template_b64", json!("***")),
        ("payload_sets", json!([])),
        ("payload_sets", json!([["1"], ["2"]])),
        ("payload_sets", json!([[]])),
        ("concurrency", json!(0)),
        ("concurrency", json!(51)),
    ] {
        let mut spec = good.clone();
        spec[field] = value;
        let (status, why) = refuse(&env, Method::POST, "/intruder/attacks", spec).await;
        assert_eq!(status, 400, "{field}: {why}");
    }
    let mut spec = good;
    spec["mode"] = json!("cluster_bomb");
    spec["payload_sets"] = json!([many, many]);
    spec["template_b64"] = b64("GET /§a§/§b§ HTTP/1.1\r\n\r\n");
    let (status, why) = refuse(&env, Method::POST, "/intruder/attacks", spec).await;
    assert_eq!(status, 400);
    assert!(why.contains("1002001"), "{why}");
}

/// Answers after `ms` and counts requests.
async fn slow_upstream(ms: u64) -> (SocketAddr, Arc<AtomicUsize>) {
    let hits = Arc::new(AtomicUsize::new(0));
    let counter = hits.clone();
    let router = Router::new().fallback(any(move || {
        counter.fetch_add(1, Ordering::SeqCst);
        async move {
            tokio::time::sleep(Duration::from_millis(ms)).await;
            "ok"
        }
    }));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    (addr, hits)
}

fn numbers(up: SocketAddr, count: usize, concurrency: usize) -> Value {
    let payloads: Vec<String> = (0..count).map(|i| i.to_string()).collect();
    json!({"name": "n", "target": target(up, "http"), "mode": "sniper", "payload_sets": [payloads],
           "concurrency": concurrency, "template_b64": b64("GET /§a§ HTTP/1.1\r\nHost: x\r\n\r\n")})
}

#[tokio::test]
async fn pause_resume_stop_delete() {
    let env = start().await;
    let (up, hits) = slow_upstream(20).await;
    let hits = || hits.load(Ordering::SeqCst);
    let id = env.post("/intruder/attacks", numbers(up, 60, 2)).await["id"].clone();
    let act = |what: &str| format!("/intruder/attacks/{id}/{what}");
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(env.post(&act("pause"), json!({})).await["state"], "paused");
    tokio::time::sleep(Duration::from_millis(100)).await;
    let at = hits();
    assert!(at > 0 && at < 60, "{at}");
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(hits(), at, "no request may start while paused");
    let list = env.get("/intruder/attacks").await;
    assert_eq!(list[0]["state"], "paused");
    assert_eq!(list[0]["sent"], at);
    assert_eq!(
        env.post(&act("resume"), json!({})).await["state"],
        "running"
    );
    let r = finished(&env, id.as_u64().unwrap()).await;
    assert_eq!(r["attack"]["state"], "done");
    assert_eq!(r["results"].as_array().unwrap().len(), 60);
    assert_eq!(hits(), 60);
    assert_eq!(
        refuse(&env, Method::POST, &act("pause"), json!({})).await.0,
        409
    );
    assert_eq!(
        refuse(&env, Method::POST, &act("resume"), json!({}))
            .await
            .0,
        409
    );
    assert_eq!(env.post(&act("stop"), json!({})).await["state"], "done");
    assert_eq!(
        refuse(&env, Method::POST, &act("explode"), json!({}))
            .await
            .0,
        404
    );

    let id = env.post("/intruder/attacks", numbers(up, 500, 2)).await["id"]
        .as_u64()
        .unwrap();
    tokio::time::sleep(Duration::from_millis(150)).await;
    let a = env
        .post(&format!("/intruder/attacks/{id}/stop"), json!({}))
        .await;
    assert_eq!(a["state"], "stopped");
    tokio::time::sleep(Duration::from_millis(200)).await;
    let r = finished(&env, id).await;
    let (sent, now) = (r["attack"]["sent"].as_u64().unwrap() as usize, hits() - 60);
    assert_eq!(sent, now, "what was in flight is still recorded");
    assert!(sent < 500);
    assert_eq!(r["results"].as_array().unwrap().len(), sent);

    // Deleting a running attack ends it.
    let id = env.post("/intruder/attacks", numbers(up, 500, 2)).await["id"].clone();
    tokio::time::sleep(Duration::from_millis(100)).await;
    env.api(Method::DELETE, &format!("/intruder/attacks/{id}"), None)
        .await;
    let at = hits();
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert!(hits() <= at + 2);
    assert_eq!(
        env.get("/intruder/attacks").await.as_array().unwrap().len(),
        2
    );
}

#[tokio::test]
async fn at_most_three_run_at_once() {
    let env = start().await;
    let (up, _) = slow_upstream(50).await;
    let start = || numbers(up, 1000, 1);
    let mut ids = Vec::new();
    for _ in 0..3 {
        ids.push(env.post("/intruder/attacks", start()).await["id"].clone());
    }
    let (status, why) = refuse(&env, Method::POST, "/intruder/attacks", start()).await;
    assert_eq!(status, 409);
    assert!(why.contains("3 attacks are already running"), "{why}");
    // Pausing makes room, and then resuming has to wait.
    env.post(&format!("/intruder/attacks/{}/pause", ids[0]), json!({}))
        .await;
    let fourth = env.post("/intruder/attacks", start()).await["id"].clone();
    let resume = format!("/intruder/attacks/{}/resume", ids[0]);
    assert_eq!(refuse(&env, Method::POST, &resume, json!({})).await.0, 409);
    env.post(&format!("/intruder/attacks/{fourth}/stop"), json!({}))
        .await;
    assert_eq!(env.post(&resume, json!({})).await["state"], "running");
    assert_eq!(
        env.get("/intruder/attacks").await.as_array().unwrap().len(),
        4
    );
}

#[tokio::test]
async fn progress_events() {
    let env = start().await;
    let up = http_upstream().await;
    let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{}/api/events", env.app))
        .await
        .unwrap();
    let id = env.post("/intruder/attacks", numbers(up, 1200, 20)).await["id"].clone();
    let mut ns = Vec::new();
    let mut flows = 0;
    let last = loop {
        let m = tokio::time::timeout(Duration::from_secs(20), ws.next())
            .await
            .expect("events stopped")
            .unwrap()
            .unwrap();
        let e: Value = serde_json::from_str(m.to_text().unwrap()).unwrap();
        match e["type"].as_str().unwrap() {
            "flow.new" => flows += 1,
            "flow.update" => panic!("an attack flow is announced once"),
            "intruder.progress" => {
                assert_eq!(e["attack"]["id"], id);
                assert_eq!(e["attack"]["total"], 1200);
                if let Some(n) = e["result"]["n"].as_u64() {
                    assert!(e["result"]["flow_id"].is_u64());
                    ns.push(n);
                } else if e["attack"]["state"] != "running" {
                    break e;
                }
            }
            _ => {}
        }
    };
    // Every result once, in order, and the final state after them.
    assert_eq!(ns, (1..=1200).collect::<Vec<u64>>());
    assert_eq!(flows, 1200);
    assert_eq!(last["attack"]["state"], "done");
    assert_eq!(last["attack"]["sent"], 1200);
}

#[tokio::test]
async fn restart_shows_unfinished_attacks_as_stopped() {
    let env = start().await;
    let (up, _) = slow_upstream(30).await;
    env.put("/repeater/tabs", json!([{"id": 1}])).await;
    let running = env.post("/intruder/attacks", numbers(up, 1000, 2)).await["id"].clone();
    let paused = env.post("/intruder/attacks", numbers(up, 1000, 2)).await["id"].clone();
    env.post(&format!("/intruder/attacks/{paused}/pause"), json!({}))
        .await;
    tokio::time::sleep(Duration::from_millis(150)).await;
    let Env { hermaion, dir, .. } = env;
    hermaion.shutdown().await;
    let env = start_in(dir).await;
    let list = env.get("/intruder/attacks").await;
    for (i, id) in [running, paused].iter().enumerate() {
        assert_eq!(&list[i]["id"], id);
        assert_eq!(list[i]["state"], "stopped");
    }
    let sent = list[0]["sent"].as_u64().unwrap();
    assert!(sent > 0);
    let r = env.get("/intruder/attacks/1/results").await;
    assert_eq!(r["results"].as_array().unwrap().len() as u64, sent);
    assert_eq!(env.get("/repeater/tabs").await, json!([{"id": 1}]));
    let next = env.post("/intruder/attacks", numbers(up, 1, 1)).await["id"].clone();
    assert_eq!(next, 3);
}

#[tokio::test]
async fn attack_bodies_are_capped_and_failures_are_results() {
    let env = start().await;
    let up = http_upstream().await;
    let spec = |addr: SocketAddr| {
        json!({"target": target(addr, "http"), "mode": "sniper", "payload_sets": [["big"]],
               "template_b64": b64(&format!("GET /§x§ HTTP/1.1\r\nHost: {addr}\r\n\r\n"))})
    };
    let id = env.post("/intruder/attacks", spec(up)).await["id"]
        .as_u64()
        .unwrap();
    let r = finished(&env, id).await["results"][0].clone();
    assert_eq!(r["resp_len"], BIG);
    let f = env.get(&format!("/flows/{}", r["flow_id"])).await;
    assert_eq!(f["response"]["body_len"], 1 << 20);
    assert_eq!(f["response"]["truncated"], true);

    let closed = {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        l.local_addr().unwrap()
    };
    let id = env.post("/intruder/attacks", spec(closed)).await["id"]
        .as_u64()
        .unwrap();
    let r = finished(&env, id).await;
    assert_eq!(r["attack"]["state"], "done");
    assert_eq!(r["results"][0]["status"], Value::Null);
    assert!(
        r["results"][0]["error"]
            .as_str()
            .unwrap()
            .contains("connect")
    );
    let f = env
        .get(&format!("/flows/{}", r["results"][0]["flow_id"]))
        .await;
    assert!(common::raw(&f["request"]).starts_with("GET /big "));
}

#[tokio::test]
async fn decoded_is_truthful() {
    let env = start().await;
    let up = http_upstream().await;
    let send = async |addr: SocketAddr, path: &str| {
        let raw = format!("GET {path} HTTP/1.1\r\nHost: {addr}\r\n\r\n");
        env.post(
            "/send",
            json!({"target": target(addr, "http"), "raw_b64": b64(&raw)}),
        )
        .await
    };
    let f = send(up, "/gzip").await;
    assert_eq!(f["request"]["decoded"], false);
    assert_eq!(f["response"]["decoded"], true);
    assert!(common::raw(&f["response"]).ends_with(GZIP_TEXT));
    let kept = env.get(&format!("/flows/{}?decode=0", f["id"])).await;
    assert_eq!(kept["response"]["decoded"], false);
    assert_eq!(kept["response"]["content_encoding"], "gzip");
    assert_eq!(send(up, "/plain").await["response"]["decoded"], false);
    // Says gzip and is not; identity; nothing to decode; too many codings.
    for reply in [
        "HTTP/1.1 200 OK\r\nContent-Encoding: br,br,br,br,br,br\r\nContent-Length: 1\r\n\r\n\x06",
        "HTTP/1.1 200 OK\r\nContent-Encoding: gzip\r\nContent-Length: 5\r\n\r\nplain",
        "HTTP/1.1 200 OK\r\nContent-Encoding: identity\r\nContent-Length: 5\r\n\r\nplain",
        "HTTP/1.1 200 OK\r\nContent-Encoding: gzip\r\nContent-Length: 0\r\n\r\n",
    ] {
        let (addr, _seen) = raw_upstream(reply).await;
        let f = send(addr, "/").await;
        assert_eq!(f["response"]["decoded"], false, "{reply}");
        assert_eq!(common::raw(&f["response"]), reply);
    }
}

#[tokio::test]
async fn browser_arguments() {
    let env = start().await;
    let app = &env.hermaion.app;
    let text = |args: Vec<std::ffi::OsString>| -> Vec<String> {
        args.into_iter().map(|a| a.into_string().unwrap()).collect()
    };
    let dir = std::path::Path::new("/data/browser");
    let args = text(hermaion::browser::proxied_args(
        dir,
        "0.0.0.0:9".parse().unwrap(),
        &app.ca.spki_sha256,
        "https://lab/",
    ));
    assert_eq!(
        args,
        [
            "--user-data-dir=/data/browser",
            "--proxy-server=127.0.0.1:9",
            "--proxy-bypass-list=<-loopback>",
            &format!(
                "--ignore-certificate-errors-spki-list={}",
                app.ca.spki_sha256
            ),
            "--no-first-run",
            "--no-default-browser-check",
            // Chrome's own services stay quiet.
            "--disable-background-networking",
            "--disable-component-update",
            "--disable-sync",
            "--disable-default-apps",
            "--no-pings",
            "--disable-domain-reliability",
            "--disable-features=SafeBrowsingHashPrefixRealTimeLookups,AimEnabled,\
             PreconnectToSearch,PreconnectToSearchDesktop,OptimizationHints,\
             NetworkTimeServiceQuerying,AutofillServerCommunication",
            "https://lab/",
        ]
    );
    // Base64 of 32 bytes.
    assert_eq!(app.ca.spki_sha256.len(), 44);
    let ui = text(hermaion::browser::ui_args(dir, "http://127.0.0.1:1/"));
    assert!(ui.contains(&"--app=http://127.0.0.1:1/".to_string()));
    assert!(ui.contains(&"--no-proxy-server".to_string()));
    // Nothing between that window and the internet: it needs them even more.
    let quiet = |args: &[String]| {
        let own = |a: &&String| a.starts_with("--disable") || *a == "--no-pings";
        args.iter().filter(own).cloned().collect::<Vec<_>>()
    };
    assert_eq!(quiet(&ui).len(), 7);
    assert_eq!(quiet(&ui), quiet(&args));
    assert!(!ui.iter().any(|a| a.starts_with("--proxy-server")));

    // What the user can do something about is told, not hidden as an internal error.
    for (program, expected) in [
        (None, "no Chrome or Chromium found"),
        (Some("/bin/false"), "is there a display"),
        (Some("/etc/hostname"), "could not be started"),
    ] {
        let e = hermaion::browser::launch_program(app, program.map(Into::into), None)
            .await
            .unwrap_err();
        assert!(!matches!(e, ActionError::Internal(_)), "{e:?}");
        assert!(e.to_string().contains(expected), "{e}");
    }

    // Refused before any browser is looked for.
    for url in [
        "--no-sandbox",
        "file:///etc/hosts",
        "javascript:1",
        "http://a b",
        "x",
    ] {
        let (status, _) = refuse(&env, Method::POST, "/browser/launch", json!({"url": url})).await;
        assert_eq!(status, 400, "{url}");
    }
}

/// Keeps connections open, counts them, and answers every request with its request line.
/// `/slow` takes 800 ms.
async fn keep_alive_upstream(at: &str) -> (SocketAddr, Arc<AtomicUsize>) {
    let listener = TcpListener::bind(at).await.unwrap();
    let addr = listener.local_addr().unwrap();
    let opened = Arc::new(AtomicUsize::new(0));
    let counter = opened.clone();
    tokio::spawn(async move {
        loop {
            let (tcp, _) = listener.accept().await.unwrap();
            counter.fetch_add(1, Ordering::SeqCst);
            tokio::spawn(async move {
                let mut tcp = BufReader::new(tcp);
                loop {
                    let mut head = String::new();
                    while !head.ends_with("\r\n\r\n") {
                        if tcp.read_line(&mut head).await.unwrap_or(0) == 0 {
                            return;
                        }
                    }
                    let line = head.lines().next().unwrap();
                    if line.contains("/slow") {
                        tokio::time::sleep(Duration::from_millis(800)).await;
                    }
                    let body = format!("{addr} {line}");
                    let reply = if line.starts_with("CONNECT ") {
                        "HTTP/1.1 200 OK\r\n\r\n".into()
                    } else {
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
                            body.len()
                        )
                    };
                    if tcp.write_all(reply.as_bytes()).await.is_err() {
                        return;
                    }
                }
            });
        }
    });
    (addr, opened)
}

#[tokio::test]
async fn attacks_reuse_connections_unless_told_not_to() {
    let env = start().await;
    let (up, opened) = keep_alive_upstream("127.0.0.1:0").await;
    let mut before = 0;
    let mut since = || {
        let now = opened.load(Ordering::SeqCst);
        now - std::mem::replace(&mut before, now)
    };
    let id = env.post("/intruder/attacks", numbers(up, 40, 2)).await["id"].clone();
    let r = finished(&env, id.as_u64().unwrap()).await;
    assert_eq!(r["attack"]["sent"], 40);
    let n = since();
    assert!((1..=2).contains(&n), "{n} connections");
    let reused = |r: &Value| -> Vec<bool> {
        let list = r["results"].as_array().unwrap();
        list.iter()
            .map(|x| x["reused"].as_bool().unwrap())
            .collect()
    };
    // All but the first on each connection, and the flow of a result says the same.
    let marks = reused(&r);
    assert_eq!(marks.iter().filter(|x| !**x).count(), n);
    for (i, mark) in marks.iter().enumerate() {
        let flow = env
            .get(&format!("/flows/{}", r["results"][i]["flow_id"]))
            .await;
        assert_eq!(
            (&flow["reused"], &flow["retried"]),
            (&json!(mark), &json!(false))
        );
    }

    let mut spec = numbers(up, 40, 2);
    spec["new_connection_per_request"] = json!(true);
    let id = env.post("/intruder/attacks", spec).await["id"].clone();
    let r = finished(&env, id.as_u64().unwrap()).await;
    assert_eq!(since(), 40);
    assert_eq!(reused(&r), [false; 40]);

    for _ in 0..3 {
        let raw = b64("GET /r HTTP/1.1\r\nHost: x\r\n\r\n");
        env.post(
            "/send",
            json!({"target": target(up, "http"), "raw_b64": raw}),
        )
        .await;
    }
    assert_eq!(since(), 3, "a repeater send never shares a connection");
}

/// A request that was sent twice is marked, as the server may have acted on both.
#[tokio::test]
async fn a_retried_request_is_marked() {
    let env = start().await;
    let up = dies_once_upstream().await;
    let id = env.post("/intruder/attacks", numbers(up, 3, 1)).await["id"]
        .as_u64()
        .unwrap();
    let r = finished(&env, id).await;
    let marks: Vec<_> = (0..3)
        .map(|i| {
            (
                r["results"][i]["reused"] == true,
                r["results"][i]["retried"] == true,
            )
        })
        .collect();
    assert_eq!(marks, [(false, false), (false, true), (true, false)]);
    let flow = env
        .get(&format!("/flows/{}", r["results"][1]["flow_id"]))
        .await;
    assert_eq!(
        (&flow["reused"], &flow["retried"]),
        (&json!(false), &json!(true))
    );
}

#[tokio::test]
async fn attack_flows_carry_the_time_they_started() {
    let env = start().await;
    let (up, _) = keep_alive_upstream("127.0.0.1:0").await;
    let mut spec = numbers(up, 0, 2);
    // The second result waits for the first one: its flow is recorded long after it was sent.
    spec["payload_sets"] = json!([["slow", "quick"]]);
    let id = env.post("/intruder/attacks", spec).await["id"]
        .as_u64()
        .unwrap();
    let r = finished(&env, id).await;
    let mut ts = Vec::new();
    for i in 0..2 {
        let id = &r["results"][i]["flow_id"];
        ts.push(
            env.get(&format!("/flows/{id}")).await["ts"]
                .as_i64()
                .unwrap(),
        );
    }
    assert!((ts[1] - ts[0]).abs() < 400, "{ts:?}");
    assert!((ts[0] - r["attack"]["created"].as_i64().unwrap()).abs() < 400);
}

/// A DNS server on port 53 of this network namespace. The first lookup of a name gives
/// 127.0.0.1, every later one 127.0.0.2; names with `gone` in them do not exist. Returns how
/// often each was looked up.
async fn fickle_dns() -> Arc<std::sync::Mutex<std::collections::HashMap<String, u8>>> {
    let socket = tokio::net::UdpSocket::bind("127.0.0.1:53").await.unwrap();
    let asked = Arc::<std::sync::Mutex<std::collections::HashMap<String, u8>>>::default();
    let seen = asked.clone();
    tokio::spawn(async move {
        let mut buf = [0; 512];
        loop {
            let (n, from) = socket.recv_from(&mut buf).await.unwrap();
            let q = &buf[..n];
            let (mut at, mut name) = (12, String::new());
            while q[at] != 0 {
                let end = at + 1 + q[at] as usize;
                name += std::str::from_utf8(&q[at + 1..end]).unwrap();
                name.push('.');
                at = end;
            }
            let end = at + 5;
            let mut answer = None;
            if q[at + 2] == 1 {
                let mut seen = seen.lock().unwrap();
                let times = seen.entry(name.trim_end_matches('.').into()).or_default();
                *times += 1;
                answer = Some(if *times == 1 { 1 } else { 2 });
            }
            let gone = name.contains("gone");
            let answer = answer.filter(|_| !gone);
            let mut reply = q[..end].to_vec();
            reply[2..12].copy_from_slice(&[
                0x81,
                if gone { 0x83 } else { 0x80 },
                0,
                1,
                0,
                answer.is_some() as u8,
                0,
                0,
                0,
                0,
            ]);
            if let Some(last) = answer {
                // Pointer to the name, A, IN, TTL 0, 4 bytes.
                reply.extend([0xc0, 12, 0, 1, 0, 1, 0, 0, 0, 0, 0, 4, 127, 0, 0, last]);
            }
            socket.send_to(&reply, from).await.unwrap();
        }
    });
    asked
}

/// Rule 8: the address that was checked is the address that is used. The real resolver is asked,
/// so this runs in a network namespace with nothing but loopback and its own resolv.conf.
#[test]
fn a_name_is_resolved_once() {
    let dir = tempfile::tempdir().unwrap();
    let file = |name: &str, text: &str| {
        let path = dir.path().join(name);
        std::fs::write(&path, text).unwrap();
        path
    };
    let resolv = file(
        "resolv.conf",
        "nameserver 127.0.0.1\noptions timeout:2 attempts:1\n",
    );
    let nsswitch = file("nsswitch.conf", "hosts: files dns\n");
    let mut unshare = std::process::Command::new("unshare");
    unshare.args(["-Urnm", "sh", "-ec"]);
    if !unshare
        .args(["true"])
        .output()
        .is_ok_and(|o| o.status.success())
    {
        eprintln!("SKIPPED: this machine does not allow unprivileged user namespaces");
        return;
    }
    let out = std::process::Command::new("unshare")
        .args(["-Urnm", "sh", "-ec"])
        .arg(
            "ip link set lo up; mount --bind \"$1\" /etc/resolv.conf; \
             mount --bind \"$2\" /etc/nsswitch.conf; \
             exec \"$0\" --ignored --exact inside_the_namespace --nocapture",
        )
        .arg(std::env::current_exe().unwrap())
        .args([resolv, nsswitch])
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout) + String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success() && text.contains("1 passed"), "{text}");
}

#[tokio::test]
#[ignore = "started by a_name_is_resolved_once"]
async fn inside_the_namespace() {
    let asked = fickle_dns().await;
    let times = |name: &str| asked.lock().unwrap().get(name).copied().unwrap_or(0);
    let env = start().await;
    let (right, _) = keep_alive_upstream("127.0.0.1:0").await;
    let port = right.port();
    let (_, wrong) = keep_alive_upstream(&format!("127.0.0.2:{port}")).await;
    let to = |host: &str| json!({"scheme": "http", "host": host, "port": port});
    let raw = b64("GET /x HTTP/1.1\r\nHost: x\r\n\r\n");
    let attack = |host: &str| {
        let mut spec = numbers(right, 5, 1);
        spec["target"] = to(host);
        spec["new_connection_per_request"] = json!(true);
        spec
    };

    let f = env
        .post("/send", json!({"target": to("once.test"), "raw_b64": raw}))
        .await;
    assert_eq!(f["remote_addr"], right.to_string(), "{f}");
    assert_eq!(times("once.test"), 1);
    let id = env.post("/intruder/attacks", attack("attack.test")).await["id"].clone();
    let r = finished(&env, id.as_u64().unwrap()).await;
    assert_eq!(r["results"][4]["status"], 200);
    assert_eq!(times("attack.test"), 1);
    assert_eq!(wrong.load(Ordering::SeqCst), 0);

    // No address at the check: nothing asks again.
    let f = env
        .post("/send", json!({"target": to("gone.test"), "raw_b64": raw}))
        .await;
    let why = f["error"].as_str().unwrap();
    assert!(why.contains("cannot resolve gone.test"), "{why}");
    assert_eq!(times("gone.test"), 1);
    let (status, why) = refuse(
        &env,
        Method::POST,
        "/intruder/attacks",
        attack("gone2.test"),
    )
    .await;
    assert_eq!(status, 400);
    assert!(why.contains("cannot resolve gone2.test"), "{why}");
    assert_eq!(times("gone2.test"), 1);

    // A name that is out of scope is not even looked up for a model.
    env.put("/scope", json!({"include": [{"host": "lab.test"}]}))
        .await;
    let app = &env.hermaion.app;
    let send: SendRequest =
        serde_json::from_value(json!({"target": to("secret.test"), "raw_b64": raw})).unwrap();
    let e = actions::send(app, send, Origin::Mcp).await.unwrap_err();
    assert!(matches!(e, ActionError::Refused(_)), "{e}");
    let spec: AttackSpec = serde_json::from_value(attack("secret.test")).unwrap();
    let e = actions::intruder_start(app, spec, Origin::Mcp)
        .await
        .unwrap_err();
    assert!(matches!(e, ActionError::Refused(_)), "{e}");
    assert_eq!(times("secret.test"), 0);

    // The upstream proxy's own name is pinned; the target's name is for the proxy to resolve.
    env.put(
        "/settings",
        json!({"upstream_proxy": format!("http://proxy.test:{port}")}),
    )
    .await;
    let f = env
        .post("/send", json!({"target": to("gone3.test"), "raw_b64": raw}))
        .await;
    assert_eq!(
        (&f["status"], &f["error"]),
        (&json!(200), &Value::Null),
        "{f}"
    );
    assert_eq!(f["remote_addr"], right.to_string());
    assert_eq!(times("proxy.test"), 1);
    env.put(
        "/settings",
        json!({"upstream_proxy": format!("http://goneproxy.test:{port}")}),
    )
    .await;
    let f = env
        .post("/send", json!({"target": to("gone3.test"), "raw_b64": raw}))
        .await;
    let why = f["error"].as_str().unwrap();
    assert!(why.contains("cannot resolve goneproxy.test"), "{why}");
    assert_eq!(times("goneproxy.test"), 1);
    assert_eq!(wrong.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn positions_by_offset() {
    let env = start().await;
    let (up, mut seen) = raw_upstream("HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n").await;
    // One § pair and one single byte of it are part of the captured request.
    let head = "GET /a?price=§5§&id=7 HTTP/1.1\r\nHost: x\r\nX-Odd: ";
    let mut template = head.as_bytes().to_vec();
    template.extend(b"\xc2\r\n\r\n");
    let at = head.find("id=7").unwrap() + 3;
    let template_b64 = json!(B64.encode(&template));
    let spec = |positions: Value| {
        json!({"target": target(up, "http"), "mode": "sniper", "payload_sets": [["8§"]],
               "template_b64": template_b64, "positions": positions})
    };
    let a = env
        .post("/intruder/attacks", spec(json!([[at, at + 1]])))
        .await;
    assert_eq!(a["total"], 1);
    let r = finished(&env, a["id"].as_u64().unwrap()).await;
    let f = env
        .get(&format!("/flows/{}", r["results"][0]["flow_id"]))
        .await;
    let mut expected = template.clone();
    expected.splice(at..at + 1, "8§".bytes());
    let sent = B64
        .decode(f["request"]["raw_b64"].as_str().unwrap())
        .unwrap();
    assert_eq!(sent, expected);
    assert!(seen.recv().await.unwrap().contains("price=§5§&id=8§ "));

    let len = template.len();
    for bad in [
        json!([]),
        json!([[3, 2]]),
        json!([[0, len + 1]]),
        json!([[5, 9], [8, 10]]),
        json!([[5, 9], [1, 2]]),
    ] {
        let (status, why) =
            refuse(&env, Method::POST, "/intruder/attacks", spec(bad.clone())).await;
        assert_eq!(status, 400, "{bad}");
        assert!(why.contains("position"), "{why}");
    }
    // Without positions the same bytes are read with markers, as before.
    let marked = env.post("/intruder/attacks", spec(Value::Null)).await;
    finished(&env, marked["id"].as_u64().unwrap()).await;
    assert!(seen.recv().await.unwrap().contains("price=8§&id=7 "));
}

#[tokio::test]
async fn an_old_attack_can_be_opened_and_repeated() {
    let env = start().await;
    let (up, mut seen) = raw_upstream("HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n").await;
    let spec = json!({"name": "logins", "target": target(up, "http"), "mode": "pitchfork",
        "payload_sets": [["é", "b"], ["1", "2", "unused"]], "concurrency": 1, "delay_ms": 3,
        "update_content_length": false, "new_connection_per_request": true,
        "template_b64": b64("GET /§u§/§§ HTTP/1.1\r\nHost: x\r\n\r\n")});
    let id = env.post("/intruder/attacks", spec.clone()).await["id"].clone();
    finished(&env, id.as_u64().unwrap()).await;
    let first = [seen.recv().await.unwrap(), seen.recv().await.unwrap()];

    let Env { hermaion, dir, .. } = env;
    hermaion.shutdown().await;
    let env = start_in(dir).await;
    let opened = env.get(&format!("/intruder/attacks/{id}")).await;
    assert_eq!(opened["attack"]["state"], "done");
    assert_eq!(opened["payloads_note"], Value::Null);
    // Whichever form it was started with, it comes back without markers and with positions.
    let mut expected = spec;
    expected["template_b64"] = b64("GET /u/ HTTP/1.1\r\nHost: x\r\n\r\n");
    expected["positions"] = json!([[5, 6], [7, 7]]);
    assert_eq!(opened["setup"], expected);

    let again = env.post("/intruder/attacks", opened["setup"].clone()).await;
    assert_eq!(again["total"], 2);
    finished(&env, again["id"].as_u64().unwrap()).await;
    assert_eq!(
        [seen.recv().await.unwrap(), seen.recv().await.unwrap()],
        first
    );
    let copy = env.get(&format!("/intruder/attacks/{}", again["id"])).await;
    assert_eq!(copy["setup"], expected);

    // Too many payloads to keep: said, not cut.
    let mut large = expected.clone();
    large["payload_sets"] = json!([["x"], ["y".repeat(6 << 20)]]);
    large["positions"] = json!([[5, 6], [29, 29]]);
    let id = env.post("/intruder/attacks", large).await["id"].clone();
    env.post(&format!("/intruder/attacks/{id}/stop"), json!({}))
        .await;
    let opened = env.get(&format!("/intruder/attacks/{id}")).await;
    assert_eq!(opened["setup"]["payload_sets"], Value::Null);
    assert_eq!(opened["setup"]["positions"], json!([[5, 6], [29, 29]]));
    let note = opened["payloads_note"].as_str().unwrap();
    assert!(note.contains("5 MiB"), "{note}");

    // An attack from before setups were kept, and one that is gone.
    let app = &env.hermaion.app;
    app.store
        .write(|c, _| Ok(c.execute("DELETE FROM attack_setups WHERE attack_id = 1", [])?))
        .await
        .unwrap();
    let old = env.get("/intruder/attacks/1").await;
    assert_eq!(
        (&old["attack"]["id"], &old["setup"]),
        (&json!(1), &Value::Null)
    );
    env.api(Method::DELETE, "/intruder/attacks/2", None).await;
    let gone = refuse(&env, Method::GET, "/intruder/attacks/2", Value::Null).await;
    assert_eq!(gone.0, 404);
    let left: u64 = app
        .store
        .read(|c| {
            Ok(c.query_row(
                "SELECT COUNT(*) FROM attack_setups WHERE attack_id = 2",
                [],
                |r| r.get(0),
            )?)
        })
        .await
        .unwrap();
    assert_eq!(left, 0);
}
