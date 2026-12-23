//! The listeners and what protects them: connection budgets, self-connection guard,
//! `--allow-remote`, leaf certificates, CA and data files, shutdown. Localhost only: the tests
//! that need another address run in a private network namespace (`unshare -rn`).

mod common;

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const BIN: &str = env!("CARGO_BIN_EXE_hermaion");

/// The `hermaion` binary on free ports. Killed by pid when dropped.
struct Proc {
    child: Child,
    proxy: SocketAddr,
    app: SocketAddr,
    stderr: Arc<Mutex<String>>,
}

impl Proc {
    /// `limit` is `soft:hard` for the number of open files.
    fn start(dir: &Path, limit: Option<&str>) -> Proc {
        Proc::with(dir, limit, &["--proxy-addr", "127.0.0.1:0"])
    }

    fn with(dir: &Path, limit: Option<&str>, args: &[&str]) -> Proc {
        let mut cmd = match limit {
            Some(l) => {
                let mut c = Command::new("prlimit");
                c.arg(format!("--nofile={l}")).arg(BIN);
                c
            }
            None => Command::new(BIN),
        };
        cmd.arg("--data-dir").arg(dir).args(args);
        if !args.contains(&"--app-addr") {
            cmd.args(["--app-addr", "127.0.0.1:0"]);
        }
        let child = cmd
            .env("RUST_LOG", "info")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        // Made at once, so a failed start still stops the process.
        let unset = SocketAddr::from(([127, 0, 0, 1], 0));
        let mut hermaion = Proc {
            child,
            proxy: unset,
            app: unset,
            stderr: Arc::default(),
        };
        let (sink, err) = (
            hermaion.stderr.clone(),
            hermaion.child.stderr.take().unwrap(),
        );
        std::thread::spawn(move || {
            for line in BufReader::new(err).lines().map_while(Result::ok) {
                let mut s = sink.lock().unwrap();
                if s.len() < 1 << 20 {
                    s.push_str(&line);
                    s.push('\n');
                }
            }
        });
        let mut out = BufReader::new(hermaion.child.stdout.take().unwrap());
        let stderr = hermaion.stderr.clone();
        let mut next = |prefix: &str| {
            let mut line = String::new();
            out.read_line(&mut line).unwrap();
            assert!(
                line.starts_with(prefix),
                "did not start: {line:?} {}",
                stderr.lock().unwrap()
            );
            line.split_whitespace()
                .last()
                .unwrap()
                .trim_start_matches("http://")
                .trim_end_matches('/')
                .parse()
                .unwrap()
        };
        hermaion.proxy = next("proxy");
        hermaion.app = next("ui");
        // The last line of the banner: read it before the pipe is closed.
        out.read_line(&mut String::new()).unwrap();
        hermaion
    }

    fn pid(&self) -> u32 {
        self.child.id()
    }

    fn status(&self) -> String {
        exchange(
            self.app,
            &format!(
                "GET /api/status HTTP/1.1\r\nHost: {}\r\nX-Hermaion: 1\r\nConnection: close\r\n\r\n",
                self.app
            ),
        )
    }

    fn rss_mb(&self) -> u64 {
        let status = std::fs::read_to_string(format!("/proc/{}/status", self.pid())).unwrap();
        let line = status.lines().find(|l| l.starts_with("VmRSS")).unwrap();
        line.split_whitespace()
            .nth(1)
            .unwrap()
            .parse::<u64>()
            .unwrap()
            / 1024
    }

    /// User and system time in clock ticks (100 a second).
    fn cpu_ticks(&self) -> u64 {
        let stat = std::fs::read_to_string(format!("/proc/{}/stat", self.pid())).unwrap();
        let fields: Vec<&str> = stat
            .rsplit_once(')')
            .unwrap()
            .1
            .split_whitespace()
            .collect();
        fields[11].parse::<u64>().unwrap() + fields[12].parse::<u64>().unwrap()
    }
}

impl Drop for Proc {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Send and read until the other side closes. Generous: other builds load the machine.
fn exchange(to: SocketAddr, request: &str) -> String {
    let Ok(mut tcp) = TcpStream::connect_timeout(&to, Duration::from_secs(5)) else {
        return String::new();
    };
    tcp.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
    if tcp.write_all(request.as_bytes()).is_err() {
        return String::new();
    }
    let mut out = Vec::new();
    let _ = tcp.read_to_end(&mut out);
    String::from_utf8_lossy(&out).into_owned()
}

/// A web server on loopback that waits `delay` before it answers "ok".
fn web(bind: &str, delay: Duration) -> SocketAddr {
    let listener = TcpListener::bind(bind).unwrap();
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        for tcp in listener.incoming() {
            let Ok(mut tcp) = tcp else { return };
            std::thread::spawn(move || {
                let mut buf = [0; 4096];
                if tcp.read(&mut buf).is_ok_and(|n| n > 0) {
                    std::thread::sleep(delay);
                    let _ = tcp.write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok",
                    );
                }
            });
        }
    });
    addr
}

fn get(target: &str) -> String {
    format!("GET http://{target}/x HTTP/1.1\r\nHost: {target}\r\nConnection: close\r\n\r\n")
}

fn silent(to: SocketAddr, n: usize) -> Vec<TcpStream> {
    let mut open = Vec::new();
    let mut failed = 0;
    for _ in 0..n {
        match TcpStream::connect_timeout(&to, Duration::from_millis(500)) {
            Ok(s) => open.push(s),
            Err(_) => failed += 1,
        }
        // A listener that stopped accepting is visible by now.
        if failed > 5 {
            break;
        }
    }
    open
}

// --- connection budgets ---

#[test]
fn ui_answers_while_2000_silent_connections_sit_on_the_proxy() {
    let dir = tempfile::tempdir().unwrap();
    // The usual limit outside a tuned shell, and it cannot be raised.
    let hermaion = Proc::start(dir.path(), Some("1024:1024"));
    let held = silent(hermaion.proxy, 2000);
    std::thread::sleep(Duration::from_millis(1500));

    let status = hermaion.status();
    assert!(
        status.starts_with("HTTP/1.1 200"),
        "UI did not answer: {status:?}"
    );
    let refused = exchange(hermaion.proxy, &get("127.0.0.1:1"));
    assert!(
        refused.starts_with("HTTP/1.1 503") && refused.contains("too many connections"),
        "{refused:?}"
    );
    // Nothing spins while the listener is full.
    let before = hermaion.cpu_ticks();
    std::thread::sleep(Duration::from_secs(1));
    assert!(
        hermaion.cpu_ticks() - before < 30,
        "busy while idle connections wait"
    );
    let log = hermaion.stderr.lock().unwrap().clone();
    assert!(!log.contains("Too many open files"), "{log}");
    assert!(log.lines().count() < 30, "log flood:\n{log}");

    // Room again once they go.
    drop(held);
    std::thread::sleep(Duration::from_millis(500));
    let origin = web("127.0.0.1:0", Duration::ZERO);
    let res = exchange(hermaion.proxy, &get(&origin.to_string()));
    assert!(res.starts_with("HTTP/1.1 200"), "{res:?}");
}

#[test]
fn soft_descriptor_limit_is_raised_to_the_hard_one() {
    let dir = tempfile::tempdir().unwrap();
    let hermaion = Proc::start(dir.path(), Some("1024:4096"));
    let limits = std::fs::read_to_string(format!("/proc/{}/limits", hermaion.pid())).unwrap();
    let line = limits
        .lines()
        .find(|l| l.starts_with("Max open files"))
        .unwrap();
    let soft = line.split_whitespace().nth(3).unwrap();
    assert_eq!(soft, "4096", "{line}");
}

#[test]
fn accept_errors_neither_spin_nor_kill() {
    let dir = tempfile::tempdir().unwrap();
    let hermaion = Proc::start(dir.path(), None);
    assert!(hermaion.status().starts_with("HTTP/1.1 200"));
    let set = |limit: &str| {
        let ok = Command::new("prlimit")
            .args([
                format!("--pid={}", hermaion.pid()),
                format!("--nofile={limit}"),
            ])
            .status()
            .unwrap();
        assert!(ok.success());
    };
    // Below what is already open: every accept now fails with EMFILE.
    set("3:");
    let held = silent(hermaion.proxy, 20);
    let held_app = silent(hermaion.app, 5);
    let before = hermaion.cpu_ticks();
    std::thread::sleep(Duration::from_secs(2));
    assert!(
        hermaion.cpu_ticks() - before < 40,
        "spinning on accept errors"
    );
    let log = hermaion.stderr.lock().unwrap().clone();
    assert!(
        log.matches("Too many open files").count() <= 8,
        "log flood:\n{log}"
    );
    set("4096:");
    drop((held, held_app));
    std::thread::sleep(Duration::from_millis(1500));
    assert!(
        hermaion.status().starts_with("HTTP/1.1 200"),
        "did not recover"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn connection_cap_is_a_setting() {
    let env = common::start().await;
    let settings = env.get("/settings").await;
    assert_eq!(settings["max_proxy_connections"], 512);
    env.put("/settings", serde_json::json!({"max_proxy_connections": 3}))
        .await;
    let proxy = env.proxy;
    tokio::task::spawn_blocking(move || {
        let held = silent(proxy, 3);
        std::thread::sleep(Duration::from_millis(200));
        let res = exchange(proxy, &get("127.0.0.1:1"));
        assert!(res.starts_with("HTTP/1.1 503"), "{res:?}");
        drop(held);
        std::thread::sleep(Duration::from_millis(200));
        let res = exchange(proxy, &get("127.0.0.1:1"));
        assert!(res.starts_with("HTTP/1.1 502"), "{res:?}");
    })
    .await
    .unwrap();
    let res = reqwest::Client::builder()
        .no_proxy()
        .build()
        .unwrap()
        .put(env.url("/settings"))
        .header("X-Hermaion", "1")
        .header("content-type", "application/json")
        .body(r#"{"max_proxy_connections": 0}"#)
        .send()
        .await
        .unwrap();
    assert!(res.status().is_client_error() || res.status().is_server_error());
}

// --- leaf certificates ---

#[tokio::test]
async fn leaves_are_only_issued_for_host_names_and_addresses() {
    let env = common::start().await;
    let ca = &env.hermaion.app.ca;
    for name in [
        "example.localhost",
        "a_b-c.localhost",
        "EXAMPLE.localhost.",
        "127.0.0.9",
        "::1",
        "[::1]",
    ] {
        assert!(ca.server_config(name, false).is_ok(), "{name}");
    }
    let long_label = format!("{}.localhost", "x".repeat(64));
    let long = format!("{}localhost", "x.".repeat(30_000));
    for name in [
        "*",
        "*.localhost",
        "*.example.localhost",
        "",
        ".",
        "a..localhost",
        "a\0b.localhost",
        "a\tb.localhost",
        "ex ample.localhost",
        "über.localhost",
        "example.localhost,DNS:bank.localhost",
        &long_label,
        &long,
    ] {
        assert!(ca.server_config(name, false).is_err(), "{name:.60?}");
    }
}

/// CONNECT without SNI, so the CONNECT authority names the certificate.
async fn handshake(
    proxy: SocketAddr,
    authority: &str,
) -> std::io::Result<tokio_rustls::client::TlsStream<tokio::net::TcpStream>> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut tcp = tokio::net::TcpStream::connect(proxy).await?;
    tcp.write_all(format!("CONNECT {authority} HTTP/1.1\r\n\r\n").as_bytes())
        .await?;
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        head.push(tcp.read_u8().await?);
    }
    let config = rustls::ClientConfig::builder_with_provider(hermaion::proxy::upstream::crypto())
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(rustls::RootCertStore::empty())
        .with_no_client_auth();
    let name = rustls::pki_types::ServerName::try_from("127.0.0.1").unwrap();
    tokio_rustls::TlsConnector::from(Arc::new(config))
        .connect(name, tcp)
        .await
}

#[tokio::test]
async fn a_wildcard_connect_gets_an_alert_not_a_certificate() {
    let env = common::start().await;
    let error = handshake(env.proxy, "*.localhost:1")
        .await
        .expect_err("handshake went through")
        .to_string();
    // The client rejects any certificate here, so only an alert proves none was sent.
    assert!(
        error.contains("fatal alert") || error.contains("AlertReceived"),
        "{error}"
    );
}

#[test]
fn many_host_names_cost_little_memory() {
    let dir = tempfile::tempdir().unwrap();
    let hermaion = Proc::start(dir.path(), None);
    let runtime = tokio::runtime::Runtime::new().unwrap();
    common::init();
    let visit = |from: usize, to: usize| {
        runtime.block_on(async {
            for i in from..to {
                // Port 1 refuses at once; the certificate is made all the same.
                let _ = handshake(hermaion.proxy, &format!("h{i}.localhost:1")).await;
            }
        })
    };
    visit(0, 100);
    let start = hermaion.rss_mb();
    visit(100, 1600);
    let grown = hermaion.rss_mb().saturating_sub(start);
    println!("grew {grown} MiB");
    assert!(grown < 25, "1500 names grew the process by {grown} MiB");
}

// --- CA and data files ---

fn mode(path: &Path) -> u32 {
    std::fs::metadata(path).unwrap().permissions().mode() & 0o7777
}

fn chmod(path: &Path, mode: u32) {
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
}

async fn start_error(dir: &Path) -> String {
    common::init();
    let any: SocketAddr = "127.0.0.1:0".parse().unwrap();
    let result = hermaion::Hermaion::start(hermaion::Config {
        project: "test".into(),
        data_dir: dir.into(),
        proxy_addr: any,
        app_addr: any,
        allow_remote: false,
    })
    .await;
    match result {
        Ok(h) => {
            h.shutdown().await;
            panic!("started although the CA files are broken");
        }
        Err(e) => format!("{e:#}"),
    }
}

#[tokio::test]
async fn existing_data_is_tightened() {
    let dir = tempfile::tempdir().unwrap();
    for sub in ["ca", "projects"] {
        std::fs::create_dir(dir.path().join(sub)).unwrap();
        chmod(&dir.path().join(sub), 0o755);
    }
    for file in ["projects/test.db", "projects/other.db"] {
        std::fs::write(dir.path().join(file), b"").unwrap();
        chmod(&dir.path().join(file), 0o644);
    }
    let env = common::start_in(dir).await;
    let dir = env.dir.path();
    assert_eq!(mode(&dir.join("ca")), 0o700);
    assert_eq!(mode(&dir.join("projects")), 0o700);
    assert_eq!(mode(&dir.join("ca/ca.key")), 0o600);
    for entry in std::fs::read_dir(dir.join("projects")).unwrap() {
        let path = entry.unwrap().path();
        assert_eq!(mode(&path), 0o600, "{}", path.display());
    }
}

#[tokio::test]
async fn a_new_database_is_private() {
    let env = common::start().await;
    env.put("/scope", serde_json::json!({"include": [], "exclude": []}))
        .await;
    let mut seen = 0;
    for entry in std::fs::read_dir(env.dir.path().join("projects")).unwrap() {
        let path = entry.unwrap().path();
        assert_eq!(mode(&path), 0o600, "{}", path.display());
        seen += 1;
    }
    assert!(seen >= 1);
}

#[tokio::test]
async fn broken_ca_files_stop_the_start_and_are_not_replaced() {
    let env = common::start().await;
    let other = common::start().await;
    let dir = tempfile::tempdir().unwrap();
    let ca: PathBuf = dir.path().join("ca");
    std::fs::create_dir(&ca).unwrap();
    let (pem, key) = (ca.join("ca.pem"), ca.join("ca.key"));
    let good_pem = std::fs::read(env.dir.path().join("ca/ca.pem")).unwrap();
    // The keys are moved as files and never looked at.
    let good_key = env.dir.path().join("ca/ca.key");
    let both = |error: &str| {
        error.contains(pem.to_str().unwrap()) && error.contains(key.to_str().unwrap())
    };

    // A key that belongs to another certificate.
    std::fs::write(&pem, &good_pem).unwrap();
    std::fs::copy(other.dir.path().join("ca/ca.key"), &key).unwrap();
    let error = start_error(dir.path()).await;
    assert!(both(&error) && error.contains("does not belong"), "{error}");

    // A certificate cut short.
    std::fs::copy(&good_key, &key).unwrap();
    std::fs::write(&pem, &good_pem[..200]).unwrap();
    let error = start_error(dir.path()).await;
    assert!(
        error.contains(pem.to_str().unwrap()) && error.contains("delete"),
        "{error}"
    );
    assert_eq!(std::fs::read(&pem).unwrap().len(), 200);

    // A missing key must not replace the certificate the browser trusts.
    std::fs::write(&pem, &good_pem).unwrap();
    std::fs::remove_file(&key).unwrap();
    let error = start_error(dir.path()).await;
    assert!(both(&error) && error.contains("missing"), "{error}");
    assert!(std::fs::read(&pem).unwrap() == good_pem, "CA was replaced");
    assert!(!key.exists());

    // And the other way round.
    std::fs::remove_file(&pem).unwrap();
    std::fs::copy(&good_key, &key).unwrap();
    let error = start_error(dir.path()).await;
    assert!(both(&error) && error.contains("missing"), "{error}");
    assert!(!pem.exists());
}

// --- shutdown ---

#[test]
fn terminate_finishes_exchanges_stores_them_and_exits_cleanly() {
    let dir = tempfile::tempdir().unwrap();
    let mut hermaion = Proc::start(dir.path(), None);
    let slow = web("127.0.0.1:0", Duration::from_millis(600));
    let never = web("127.0.0.1:0", Duration::from_secs(60));
    let proxy = hermaion.proxy;
    let answered = std::thread::spawn(move || {
        exchange(
            proxy,
            &format!("GET http://{slow}/slow HTTP/1.1\r\nHost: {slow}\r\n\r\n"),
        )
    });
    let hung = std::thread::spawn(move || {
        exchange(
            proxy,
            &format!("GET http://{never}/never HTTP/1.1\r\nHost: {never}\r\n\r\n"),
        )
    });
    // A silent connection does not count as in flight.
    let _idle = silent(hermaion.proxy, 3);
    std::thread::sleep(Duration::from_millis(200));

    let began = Instant::now();
    let ok = Command::new("kill")
        .args(["-INT", &hermaion.pid().to_string()])
        .status();
    assert!(ok.unwrap().success());
    std::thread::sleep(Duration::from_millis(150));
    assert!(
        TcpStream::connect(hermaion.proxy).is_err(),
        "still accepting while shutting down"
    );
    let status = hermaion.child.wait().unwrap();
    assert!(
        status.success(),
        "{status}\n{}",
        hermaion.stderr.lock().unwrap()
    );
    assert!(
        began.elapsed() < Duration::from_secs(4),
        "{:?}",
        began.elapsed()
    );
    let answer = answered.join().unwrap();
    assert!(answer.starts_with("HTTP/1.1 200"), "{answer:?}");
    hung.join().unwrap();

    let again = Proc::start(dir.path(), None);
    let flows = exchange(
        again.app,
        &format!(
            "GET /api/flows HTTP/1.1\r\nHost: {}\r\nX-Hermaion: 1\r\nConnection: close\r\n\r\n",
            again.app
        ),
    );
    let body = flows
        .find('{')
        .zip(flows.rfind('}'))
        .map(|(from, to)| &flows[from..=to])
        .unwrap_or_else(|| panic!("no JSON: {flows:?}\n{}", again.stderr.lock().unwrap()));
    let flows: serde_json::Value = serde_json::from_str(body).unwrap();
    let flow = |path: &str| {
        flows["flows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["path"] == path)
            .unwrap_or_else(|| panic!("no flow {path}: {flows}"))
            .clone()
    };
    assert_eq!(flow("/slow")["status"], 200);
    assert!(flow("/never")["error"].is_string(), "{}", flow("/never"));
    assert_ne!(flow("/never")["error"], "interrupted");
}

// --- in a private network namespace ---

/// Run the ignored test `name` as root of a new network namespace with `lo`, a dummy
/// interface `d0` (10.9.9.9 and a link-local address) and a second namespace behind a veth
/// pair (10.8.0.2) that plays "another host". Nothing can leave the machine.
fn in_namespace(name: &str) {
    let usable = Command::new("unshare")
        .args(["-rn", "true"])
        .status()
        .is_ok_and(|s| s.success());
    if !usable {
        eprintln!("SKIPPED {name}: `unshare -rn` does not work here");
        return;
    }
    let script = r#"
        set -e
        ip link set lo up
        ip link add d0 type dummy
        ip addr add 10.9.9.9/24 dev d0
        ip link set d0 up
        unshare -n sleep 60 & PEER=$!
        trap 'kill $PEER' EXIT
        sleep 0.3
        ip link add v0 type veth peer name v1
        ip link set v1 netns $PEER
        ip addr add 10.8.0.1/24 dev v0
        ip link set v0 up
        nsenter -t $PEER -n sh -c 'ip link set lo up; ip addr add 10.8.0.2/24 dev v1; ip link set v1 up'
        sleep 2
        PEER=$PEER "$0" --exact "$1" --ignored --nocapture
    "#;
    let out = Command::new("unshare")
        .args(["-rn", "sh", "-c", script])
        .arg(std::env::current_exe().unwrap())
        .arg(name)
        .output()
        .unwrap();
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(out.status.success(), "{text}");
    assert!(
        text.contains("1 passed"),
        "the inner test did not run: {text}"
    );
}

fn link_local() -> String {
    let out = Command::new("ip")
        .args(["-6", "addr", "show", "dev", "d0", "scope", "link"])
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout)
        .split_whitespace()
        .find(|w| w.starts_with("fe80"))
        .expect("no link-local address")
        .split('/')
        .next()
        .unwrap()
        .to_string()
}

#[test]
fn link_local_with_zone_does_not_reach_hermaion() {
    in_namespace("inner_link_local");
}

#[test]
#[ignore = "run by link_local_with_zone_does_not_reach_hermaion"]
fn inner_link_local() {
    let dir = tempfile::tempdir().unwrap();
    let hermaion = Proc::with(
        dir.path(),
        None,
        &[
            "--allow-remote",
            "--proxy-addr",
            "[::]:0",
            "--app-addr",
            "[::1]:0",
        ],
    );
    let via = SocketAddr::from(([127, 0, 0, 1], hermaion.proxy.port()));
    let ll = link_local();
    for port in [hermaion.proxy.port(), hermaion.app.port()] {
        let target = format!("[{ll}%d0]:{port}");
        let res = exchange(via, &get(&target));
        assert!(
            res.contains("does not proxy to its own listeners"),
            "{target}: {res:?}"
        );
        let res = exchange(via, &format!("CONNECT {target} HTTP/1.1\r\n\r\n"));
        assert!(res.starts_with("HTTP/1.1 403"), "{target}: {res:?}");
    }
}

#[test]
fn allow_remote_opens_the_proxy_only() {
    in_namespace("inner_allow_remote");
}

#[test]
#[ignore = "run by allow_remote_opens_the_proxy_only"]
fn inner_allow_remote() {
    let dir = tempfile::tempdir().unwrap();
    // The app listener never leaves loopback.
    for app in ["0.0.0.0:0", "10.9.9.9:0", "[::]:0"] {
        let mut child = Command::new(BIN)
            .arg("--data-dir")
            .arg(dir.path())
            .args([
                "--allow-remote",
                "--proxy-addr",
                "127.0.0.1:0",
                "--app-addr",
                app,
            ])
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let began = Instant::now();
        while child.try_wait().unwrap().is_none() {
            if began.elapsed() > Duration::from_secs(5) {
                child.kill().unwrap();
                panic!("the app listener was bound to {app}");
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let out = child.wait_with_output().unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success() && err.contains("ssh -L"), "{err}");
    }

    let hermaion = Proc::with(
        dir.path(),
        None,
        &["--allow-remote", "--proxy-addr", "0.0.0.0:0"],
    );
    std::thread::sleep(Duration::from_millis(200));
    let warning = hermaion.stderr.lock().unwrap().clone();
    println!("{warning}");
    for part in [
        "WARNING: --allow-remote",
        "no password",
        "open proxy",
        "history",
        "ssh -L",
    ] {
        assert!(warning.contains(part), "{part:?} missing in {warning}");
    }

    let port = hermaion.proxy.port();
    let outside: SocketAddr = format!("10.9.9.9:{port}").parse().unwrap();
    let inside: SocketAddr = format!("127.0.0.1:{port}").parse().unwrap();
    let local = web("0.0.0.0:0", Duration::ZERO).port();
    let local6 = web("[::]:0", Duration::ZERO).port();
    let ll = link_local();
    for target in [
        format!("127.0.0.1:{local}"),
        format!("localhost:{local}"),
        format!("lab.localhost:{local}"),
        format!("127.1:{local}"),
        format!("0.0.0.0:{local}"),
        format!("10.9.9.9:{local}"),
        format!("10.8.0.1:{local}"),
        format!("[::1]:{local6}"),
        format!("[::ffff:127.0.0.1]:{local}"),
        format!("[{ll}%d0]:{local6}"),
        "169.254.1.1:80".into(),
        hermaion.app.to_string(),
    ] {
        // Not every system knows the names below localhost. Then there is nothing to reach.
        if target.starts_with("lab.") && target.to_socket_addrs().is_err() {
            eprintln!("SKIPPED {target}: this system does not know the name");
            continue;
        }
        let res = exchange(outside, &get(&target));
        assert!(res.starts_with("HTTP/1.1 403"), "{target}: {res:?}");
        let res = exchange(outside, &format!("CONNECT {target} HTTP/1.1\r\n\r\n"));
        assert!(res.starts_with("HTTP/1.1 403"), "CONNECT {target}: {res:?}");
    }
    let flows = format!(
        "GET /api/flows HTTP/1.1\r\nHost: {}\r\nX-Hermaion: 1\r\nConnection: close\r\n\r\n",
        hermaion.app
    );
    let recorded = exchange(hermaion.app, &flows);
    assert!(recorded.contains("\"total\":0"), "{recorded}");

    // Another host is what a remote client may use the proxy for.
    let peer = std::env::var("PEER").unwrap();
    let mut server = Command::new("nsenter")
        .args(["-t", &peer, "-n", "python3", "-I", "-m", "http.server"])
        .args(["8099", "--bind", "10.8.0.2", "--directory"])
        .arg(dir.path().join("projects"))
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    std::thread::sleep(Duration::from_millis(700));
    let res = exchange(outside, &get("10.8.0.2:8099"));
    let _ = server.kill();
    let _ = server.wait();
    // The lab has no such file: what matters is that its answer came through.
    assert!(res.contains("404") && res.contains("SimpleHTTP"), "{res:?}");

    // A client on this machine is not restricted.
    let res = exchange(inside, &get(&format!("127.0.0.1:{local}")));
    assert!(res.starts_with("HTTP/1.1 200"), "{res:?}");
}

#[test]
fn upstream_proxy_is_never_asked_for_hermaion_itself() {
    in_namespace("inner_upstream_guard");
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "run by upstream_proxy_is_never_asked_for_hermaion_itself"]
async fn inner_upstream_guard() {
    // An upstream proxy that records every request line it gets and answers 200.
    let seen = Arc::new(Mutex::new(Vec::<String>::new()));
    let upstream = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = upstream.local_addr().unwrap();
    let log = seen.clone();
    std::thread::spawn(move || {
        for tcp in upstream.incoming() {
            let mut tcp = tcp.unwrap();
            let log = log.clone();
            std::thread::spawn(move || {
                let mut buf = [0; 4096];
                let n = tcp.read(&mut buf).unwrap_or(0);
                let text = String::from_utf8_lossy(&buf[..n]).into_owned();
                log.lock()
                    .unwrap()
                    .push(text.lines().next().unwrap_or("").into());
                let _ = tcp.write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok",
                );
            });
        }
    });
    let env = common::start().await;
    env.put(
        "/settings",
        serde_json::json!({ "upstream_proxy": address.to_string() }),
    )
    .await;
    let proxy = env.proxy;
    for port in [env.app.port(), env.proxy.port()] {
        // Spellings the local resolver accepts and ones only the upstream might.
        for host in [
            "127.0.0.1",
            "127.1",
            "LOCALHOST.",
            "app.localhost",
            "[::1]",
            "127.0.0.1.",
            "[::1%nosuchzone]",
            "１２７.0.0.1",
            "%6c%6f%63%61%6c%68%6f%73%74",
            "only-the-upstream-knows",
        ] {
            let target = format!("{host}:{port}");
            let request = get(&target);
            let connect = format!("CONNECT {target} HTTP/1.1\r\n\r\n");
            let (res, tunnel) = tokio::task::spawn_blocking(move || {
                (exchange(proxy, &request), exchange(proxy, &connect))
            })
            .await
            .unwrap();
            assert!(!res.starts_with("HTTP/1.1 200"), "{target}: {res:?}");
            assert!(
                tunnel.starts_with("HTTP/1.1 403"),
                "CONNECT {target}: {tunnel:?}"
            );
        }
    }
    assert_eq!(*seen.lock().unwrap(), Vec::<String>::new());
    // A name only the upstream knows still works on any other port.
    let res =
        tokio::task::spawn_blocking(move || exchange(proxy, &get("only-the-upstream-knows:8123")))
            .await
            .unwrap();
    assert!(res.starts_with("HTTP/1.1 200"), "{res:?}");
}
