//! The lab that comes in the binary. Needs Node, like the lab. Localhost only.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::time::{Duration, Instant};

use hermaion::lab;

fn get(port: u16, path: &str) -> String {
    let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    write!(
        s,
        "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
    )
    .unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).unwrap();
    out
}

fn closed(port: u16) -> bool {
    let until = Instant::now() + Duration::from_secs(10);
    while Instant::now() < until {
        if TcpStream::connect(("127.0.0.1", port)).is_err() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    false
}

#[tokio::test]
async fn runs_from_the_binary_and_moves_off_a_taken_port() {
    let dir = tempfile::tempdir().unwrap();
    let taken = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = taken.local_addr().unwrap().port();
    let lab = lab::start(dir.path(), (port, 0)).await.unwrap();
    assert_ne!(lab.http, port);
    let page = get(lab.http, "/learn");
    assert!(page.starts_with("HTTP/1.1 200 "), "{page}");
    assert!(page.contains("/learn/A10"));
    assert!(!dir.path().join("lab/test.mjs").exists());
    let http = lab.http;
    lab.stop().await;
    assert!(closed(http));
}

#[tokio::test]
async fn says_what_to_install() {
    let missing = lab::check_node("no-such-node").await.unwrap_err();
    assert!(missing.to_string().contains("Node.js 24"), "{missing}");
    // Answers --version, but not as Node does.
    let wrong = lab::check_node("true").await.unwrap_err();
    assert!(wrong.to_string().contains("Node.js 24"), "{wrong}");
    lab::check_node("node").await.unwrap();
}

/// `hermaion learn` as a user runs it, without a display: no browser opens, and that is no error.
#[test]
fn learn_starts_everything_and_ends_it() {
    use std::io::{BufRead, BufReader};
    use std::process::{Command, Stdio};
    for signal in ["TERM", "HUP", "KILL"] {
        let dir = tempfile::tempdir().unwrap();
        let mut child = Command::new(env!("CARGO_BIN_EXE_hermaion"))
            .args(["learn", "--no-browser", "--proxy-addr=127.0.0.1:0"])
            .args(["--app-addr=127.0.0.1:0", "--data-dir"])
            .arg(dir.path())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut port = None;
        for line in BufReader::new(child.stdout.take().unwrap()).lines() {
            if let Some(rest) = line.unwrap().strip_prefix("course http://127.0.0.1:") {
                port = rest.strip_suffix("/learn").unwrap().parse().ok();
                break;
            }
        }
        let port: u16 = port.expect("the address of the course");
        assert!(get(port, "/learn").starts_with("HTTP/1.1 200 "));
        let sent = Command::new("kill")
            .args(["-s", signal, &child.id().to_string()])
            .status()
            .unwrap();
        assert!(sent.success());
        let status = child.wait().unwrap();
        assert_eq!(status.success(), signal != "KILL", "{signal}: {status}");
        assert!(closed(port), "the lab outlived a {signal}");
    }
}

#[test]
fn nohup_still_works() {
    use std::io::{BufRead, BufReader};
    use std::process::{Command, Stdio};
    let dir = tempfile::tempdir().unwrap();
    let mut child = Command::new("sh")
        .args(["-c", "trap '' HUP; exec \"$@\"", "sh"])
        .arg(env!("CARGO_BIN_EXE_hermaion"))
        .args(["--proxy-addr=127.0.0.1:0", "--app-addr=127.0.0.1:0"])
        .arg("--data-dir")
        .arg(dir.path())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    assert!(lines.any(|l| l.unwrap().starts_with("CA ")));
    std::thread::sleep(Duration::from_millis(200));
    let kill = |signal: &str, pid: u32| {
        let pid = pid.to_string();
        Command::new("kill").args(["-s", signal, &pid]).status()
    };
    kill("HUP", child.id()).unwrap();
    std::thread::sleep(Duration::from_millis(500));
    assert!(child.try_wait().unwrap().is_none(), "ended by a hangup");
    kill("TERM", child.id()).unwrap();
    assert!(child.wait().unwrap().success());
}

/// The button on the Start screen: once started, the same lab answers, and it ends with Hermaion.
#[tokio::test]
async fn the_api_starts_it_once() {
    let dir = tempfile::tempdir().unwrap();
    let any = "127.0.0.1:0".parse().unwrap();
    let running = hermaion::Hermaion::start(hermaion::Config {
        project: "default".into(),
        data_dir: dir.path().into(),
        proxy_addr: any,
        app_addr: any,
        allow_remote: false,
    })
    .await
    .unwrap();
    let port = running.app.app_addr.port();
    let call = move |method: &'static str, path: &'static str, header: &'static str| {
        tokio::task::spawn_blocking(move || {
            let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
            write!(
                s,
                "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n{header}Content-Length: 0\r\nConnection: close\r\n\r\n"
            )
            .unwrap();
            let mut out = String::new();
            s.read_to_string(&mut out).unwrap();
            out
        })
    };
    const OURS: &str = "X-Hermaion: 1\r\n";
    let refused = call("POST", "/api/lab/start", "").await.unwrap();
    assert!(refused.starts_with("HTTP/1.1 403"), "{refused}");
    let before = call("GET", "/api/status", OURS).await.unwrap();
    assert!(before.contains("\"lab\":null"), "{before}");
    let first = call("POST", "/api/lab/start", OURS).await.unwrap();
    assert!(first.starts_with("HTTP/1.1 200"), "{first}");
    let body = |r: &str| r.split("\r\n\r\n").nth(1).unwrap().to_string();
    let again = call("POST", "/api/lab/start", OURS).await.unwrap();
    assert_eq!(body(&first), body(&again));
    let after = call("GET", "/api/status", OURS).await.unwrap();
    assert!(after.contains(&body(&first)), "{after}");
    let lab = hermaion::lab::ports(&running.app).unwrap().http;
    assert!(get(lab, "/learn").starts_with("HTTP/1.1 200 "));
    running.shutdown().await;
    assert!(closed(lab));
}
