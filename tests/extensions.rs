//! Extensions as their authors use them: a file in a folder. Needs Node and Python 3.
//! Localhost only.

mod common;

use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use common::*;
use reqwest::Method;
use serde_json::{Value, json};

struct Ext {
    env: Env,
    site: SocketAddr,
}

impl Ext {
    async fn new() -> Ext {
        Ext {
            env: start().await,
            site: http_upstream().await,
        }
    }

    fn dir(&self) -> PathBuf {
        self.env.dir.path().join("extensions")
    }

    fn write(&self, file: &str, code: &str) {
        let path = self.dir().join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, code).unwrap();
    }

    async fn view(&self, name: &str) -> Value {
        let all = self.env.get("/extensions").await;
        let all = all["extensions"].as_array().unwrap();
        all.iter()
            .find(|x| x["name"] == name)
            .cloned()
            .unwrap_or_default()
    }

    /// Waits until `f` holds for the extension.
    async fn until(&self, name: &str, what: &str, f: impl Fn(&Value) -> bool) -> Value {
        let end = Instant::now() + Duration::from_secs(20);
        loop {
            let v = self.view(name).await;
            if f(&v) {
                return v;
            }
            assert!(Instant::now() < end, "{name} never {what}: {v:#}");
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    }

    async fn turn(&self, name: &str, on: bool) {
        self.env
            .put(&format!("/extensions/{name}"), json!({ "enabled": on }))
            .await;
    }

    /// Writes it, turns it on and waits until it runs.
    async fn run(&self, file: &str, code: &str) -> Value {
        self.write(file, code);
        let name = file.split(['.', '/']).next().unwrap();
        self.until(name, "seen", |v| !v.is_null()).await;
        self.turn(name, true).await;
        self.until(name, "on", |v| v["state"] == "on").await
    }

    async fn fetch(&self, path: &str) -> reqwest::Response {
        let url = format!("http://{}{path}", self.site);
        self.env
            .client()
            .build()
            .unwrap()
            .get(url)
            .send()
            .await
            .unwrap()
    }

    async fn scope(&self) {
        let include = json!([{ "enabled": true, "scheme": "any", "host": "127.0.0.1", "port": null,
                               "path_prefix": "" }]);
        self.env
            .put("/scope", json!({ "include": include, "exclude": [] }))
            .await;
    }

    async fn mcp(&self, name: &str, arguments: Value) -> (String, bool) {
        let body = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                           "params": { "name": name, "arguments": arguments } });
        let res = reqwest::Client::builder()
            .no_proxy()
            .build()
            .unwrap()
            .post(format!("http://{}/mcp", self.env.app))
            .header("content-type", "application/json")
            .body(body.to_string())
            .send()
            .await
            .unwrap();
        let reply: Value = serde_json::from_str(&res.text().await.unwrap()).unwrap();
        let result = &reply["result"];
        (
            result["content"][0]["text"].as_str().unwrap().into(),
            result["isError"].as_bool().unwrap(),
        )
    }
}

fn logged(v: &Value, text: &str) -> bool {
    let log = v["log"].as_array().unwrap();
    log.iter()
        .any(|l| l["text"].as_str().unwrap().contains(text))
}

const CHANGE: [(&str, &str); 2] = [
    (
        "js.mjs",
        "export function request(req) {
           req.headers.set('x-one', req.url);
           req.headers.append('X-Two', 'two');
           req.headers.delete('accept');
           if (req.method === 'POST') req.body = req.body.toUpperCase() + '!';
           req.path += '&more=1';
         }
         export async function response(res) {
           res.status = 201;
           res.headers.set('X-Seen', String(res.flow.path.length));
           if (res.hasBody) res.body = res.body + '<ü>';
         }",
    ),
    (
        "py.py",
        "def request(req):
    req.headers['x-one'] = req.url
    req.headers.append('X-Two', 'two')
    del req.headers['accept']
    if req.method == 'POST':
        req.body = req.body.upper() + '!'
    req.path += '&more=1'

def response(res):
    res.status = 201
    res.headers['X-Seen'] = len(res.flow.path)
    if res.has_body:
        res.body += '<ü>'
",
    ),
];

#[tokio::test]
async fn changes_requests_and_responses_in_both_languages() {
    for (file, code) in CHANGE {
        let x = Ext::new().await;
        x.run(file, code).await;
        let url = format!("http://{}/echo?a=1", x.site);
        let client = x.env.client().build().unwrap();
        let res = client.post(&url).body("shout").send().await.unwrap();
        assert_eq!(res.status(), 201, "{file}");
        assert!(res.headers().contains_key("x-seen"));
        let body = res.text().await.unwrap();
        assert!(body.ends_with("<ü>"), "{file}: {body}");

        let d = x.env.flow("/echo?a=1&more=1").await;
        let (sent, was) = (raw(&d["request"]), raw(&d["original_request"]));
        assert!(sent.starts_with("POST /echo?a=1&more=1 HTTP/1.1\r\n"));
        assert!(sent.contains(&format!("x-one: {url}\r\n")), "{sent}");
        assert!(sent.contains("X-Two: two\r\n"), "{sent}");
        assert!(!sent.to_lowercase().contains("accept:"));
        assert!(sent.to_lowercase().contains("content-length: 6\r\n"));
        assert!(sent.ends_with("\r\n\r\nSHOUT!"), "{sent}");
        assert!(was.ends_with("\r\n\r\nshout"), "{was}");
        assert_eq!(d["edited"], true);
        assert_eq!(d["status"], 201);
        assert!(!raw(&d["original_response"]).ends_with("<ü>"));

        // Compressed on the way, plain for the extension and after it.
        let res = client
            .get(format!("http://{}/gzip?", x.site))
            .send()
            .await
            .unwrap();
        assert!(res.headers().get("content-encoding").is_none());
        assert!(res.text().await.unwrap().ends_with("<ü>"));
        // No body can be put where there is none, and the connection stays usable.
        let res = client.head(&url).send().await.unwrap();
        assert_eq!(res.status(), 201);
        // And over HTTP/2.
        let site = https_upstream(true).await;
        let res = client.post(format!("https://{site}/echo?h2")).body("shout");
        let res = res.send().await.unwrap();
        assert_eq!(
            (res.status().as_u16(), res.version()),
            (201, reqwest::Version::HTTP_2)
        );
        let body = res.text().await.unwrap();
        assert!(
            body.contains("body=SHOUT!") && body.ends_with("<ü>"),
            "{body}"
        );
        x.env.hermaion.shutdown().await;
    }
}

#[tokio::test]
async fn sees_flows_and_flags_them_once() {
    let x = Ext::new().await;
    let code = "export async function flow(f) {
        console.log('saw', f.method, f.path, f.status, f.response.body.length);
        f.flag('dull', 'blue');
        await f.flag('grave', 'red');
        await f.flag('grave', 'red');
        await f.flag('mild');
      }";
    x.run("eyes.mjs", code).await;
    x.fetch("/seen").await;
    let v = x.until("eyes", "flagged", |v| logged(v, "mild")).await;
    let id = x.env.flow("/seen").await["id"].as_u64().unwrap();
    let flow = x.env.get(&format!("/flows/{id}")).await;
    assert_eq!(flow["comment"], "eyes: dull; eyes: grave; eyes: mild");
    assert_eq!(flow["highlight"], "red");
    let log = v["log"].as_array().unwrap();
    let count = |t: &str| {
        log.iter()
            .filter(|l| l["text"].as_str().unwrap().contains(t))
            .count()
    };
    // The flags changed the flow, which is no new flow.
    assert_eq!((count("saw GET /seen 200"), count("grave")), (1, 1));
    let flag = log.iter().find(|l| l["text"] == "grave").unwrap();
    assert_eq!(
        (&flag["kind"], &flag["flow_id"]),
        (&json!("flag"), &json!(id))
    );

    // A comment on an old flow does not bring it back.
    x.env
        .api(
            Method::PATCH,
            &format!("/flows/{id}"),
            Some(json!({ "comment": "mine" })),
        )
        .await;
    x.fetch("/next").await;
    let v = x
        .until("eyes", "saw the next", |v| logged(v, "/next"))
        .await;
    let log = v["log"].as_array().unwrap();
    assert_eq!(
        log.iter()
            .filter(|l| l["text"].as_str().unwrap().contains("/seen"))
            .count(),
        1
    );
}

#[tokio::test]
async fn sends_only_in_scope_and_not_in_circles() {
    let x = Ext::new().await;
    let code = format!(
        "def flow(f):
    print('saw', f.path)
    r = hermaion.send('http://{}/echo?from=ext', method='PUT', headers={{'X-A': '1'}}, body={{'a': 1}})
    print('got', r.status, r.source, hermaion.flow(r.id).request.json(), len(hermaion.flows(host='127.0.0.1')))
",
        x.site
    );
    x.run("sender.py", &code).await;
    x.fetch("/first").await;
    let v = x
        .until("sender", "was refused", |v| logged(v, "scope is empty"))
        .await;
    assert!(logged(&v, "line 3 of sender.py"), "{v:#}");
    x.scope().await;
    x.fetch("/second").await;
    x.until("sender", "sent", |v| {
        logged(v, "got 200 extension {'a': 1} 3")
    })
    .await;
    let d = x.env.flow("/echo?from=ext").await;
    assert_eq!(d["source"], "extension");
    let sent = raw(&d["request"]);
    assert!(
        sent.starts_with("PUT /echo?from=ext HTTP/1.1\r\nHost: 127.0.0.1:"),
        "{sent}"
    );
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert!(!logged(&x.view("sender").await, "saw /echo"));
}

#[tokio::test]
async fn gives_an_assistant_tools() {
    let x = Ext::new().await;
    let js = "// Adds things.
      export const tools = { add: { description: 'Add two numbers.', input: { a: 'number', 'b?': 'number' },
        run: ({ a, b = 1 }) => ({ sum: a + b }) },
        bad: { run() { throw new Error('no luck'); } } };";
    let py = "def tool_join(words: list, sep: str = '-'):\n    \"\"\"Join words.\"\"\"\n    return sep.join(words)\n";
    let v = x.run("sums.mjs", js).await;
    assert_eq!(v["description"], "Adds things.");
    assert_eq!(v["tools"][0]["input"]["required"], json!(["a"]));
    let v = x.run("words.py", py).await;
    assert_eq!(v["tools"][0]["name"], "join");
    let input = &v["tools"][0]["input"];
    assert_eq!(input["properties"]["words"]["type"], "array");
    assert_eq!(input["required"], json!(["words"]));

    let run = |x, t, a| x_args(x, t, a);
    let (text, failed) = x
        .mcp("run_extension_tool", run("sums", "add", json!({ "a": 2 })))
        .await;
    assert!(!failed && text.contains("\"sum\": 3"), "{text}");
    let (text, failed) = x
        .mcp(
            "run_extension_tool",
            run("words", "join", json!({ "words": ["a", "b"] })),
        )
        .await;
    assert!(!failed && text.contains("a-b"), "{text}");
    for (a, want) in [
        (run("sums", "bad", json!({})), "no luck"),
        (run("sums", "nope", json!({})), "has no tool"),
        (
            run("form-finder", "list_forms", json!({})),
            "The user turns extensions on",
        ),
    ] {
        let (text, failed) = x.mcp("run_extension_tool", a).await;
        assert!(failed && text.contains(want), "{text}");
    }
    let (text, _) = x.mcp("list_extensions", json!({})).await;
    assert!(text.contains("tool add: Add two numbers."), "{text}");
    assert!(text.contains("## form-finder: off"), "{text}");
    let (text, _) = x.mcp("status", json!({})).await;
    assert!(text.contains("sums/add, sums/bad, words/join"), "{text}");
    let (text, _) = x.mcp("extension_guide", json!({})).await;
    assert!(text.contains(x.dir().to_str().unwrap()) && text.contains("export function flow"));
}

fn x_args(extension: &str, tool: &str, arguments: Value) -> Value {
    json!({ "extension": extension, "tool": tool, "arguments": arguments })
}

#[tokio::test]
async fn reloads_when_saved_and_says_what_is_wrong() {
    let x = Ext::new().await;
    let say =
        |word: &str| format!("export function response(r) {{ r.headers.set('X-Say', '{word}'); }}");
    x.run("talk.mjs", &say("one")).await;
    assert_eq!(x.fetch("/a").await.headers()["x-say"], "one");
    x.write("talk.mjs", &say("second"));
    let end = Instant::now() + Duration::from_secs(20);
    while x
        .fetch("/b")
        .await
        .headers()
        .get("x-say")
        .is_none_or(|v| v != "second")
    {
        assert!(Instant::now() < end);
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    // Broken: traffic goes on without it, and the error names the line.
    x.write("talk.mjs", "export function response(r) {\n  let = ;\n}");
    let v = x.until("talk", "failed", |v| v["state"] == "failed").await;
    assert!(
        v["error"].as_str().unwrap().contains("line 2 of talk.mjs"),
        "{v:#}"
    );
    assert!(x.fetch("/c").await.headers().get("x-say").is_none());
    x.write("talk.mjs", &say("third!"));
    x.until("talk", "on again", |v| v["state"] == "on").await;
    assert_eq!(x.fetch("/d").await.headers()["x-say"], "third!");
    x.turn("talk", false).await;
    assert_eq!(x.view("talk").await["state"], "off");
    assert!(x.fetch("/e").await.headers().get("x-say").is_none());

    // One that is deleted and comes back is not on by itself.
    x.turn("talk", true).await;
    x.until("talk", "on", |v| v["state"] == "on").await;
    std::fs::remove_file(x.dir().join("talk.mjs")).unwrap();
    x.until("talk", "gone", Value::is_null).await;
    x.write("talk.mjs", &say("back"));
    let v = x.until("talk", "back", |v| !v.is_null()).await;
    assert_eq!((&v["state"], &v["enabled"]), (&json!("off"), &json!(false)));
}

#[tokio::test]
async fn a_bad_extension_harms_nobody() {
    let x = Ext::new().await;
    // An error, a change that is no HTTP, and an end in the middle of a request.
    let code = "import os
def response(res):
    if 'error' in res.flow.path:
        res.headers['X-Never'] = '1'
        raise ValueError('mine')
    if 'broken' in res.flow.path:
        res.first_line = 'what'
    if 'die' in res.flow.path:
        os._exit(3)
";
    x.run("bad.py", code).await;
    for path in ["/error", "/broken", "/die", "/after"] {
        let res = x.fetch(path).await;
        assert_eq!(res.status(), 200, "{path}");
        assert!(res.headers().get("x-never").is_none());
    }
    let v = x.until("bad", "failed", |v| v["state"] == "failed").await;
    assert!(
        logged(&v, "ValueError: mine") && logged(&v, "not valid HTTP"),
        "{v:#}"
    );
    assert!(
        v["error"].as_str().unwrap().contains("exit status: 3"),
        "{v:#}"
    );
}

#[tokio::test]
async fn one_that_hangs_is_stopped_with_what_it_started() {
    let x = Ext::new().await;
    let pid = x.dir().join("pid");
    let code = format!(
        "import subprocess
open({pid:?}, 'w').write(str(subprocess.Popen(['sleep', '1000']).pid))
def request(req):
    while True: pass
"
    );
    x.run("stuck.py", &code).await;
    let begun = Instant::now();
    let (a, b, c) = tokio::join!(x.fetch("/1"), x.fetch("/2"), x.fetch("/3"));
    assert!([a, b, c].iter().all(|r| r.status() == 200));
    assert!(begun.elapsed() < Duration::from_secs(12));
    let v = x.until("stuck", "failed", |v| v["state"] == "failed").await;
    assert!(
        logged(&v, "went on unchanged") && logged(&v, "took too long"),
        "{v:#}"
    );
    let child = std::fs::read_to_string(pid).unwrap();
    let running = || {
        std::fs::read_to_string(format!("/proc/{child}/stat"))
            .is_ok_and(|s| !s.rsplit(')').next().unwrap().trim_start().starts_with('Z'))
    };
    let end = Instant::now() + Duration::from_secs(5);
    while running() {
        assert!(Instant::now() < end, "its child still runs");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn an_event_stream_is_not_held_up() {
    let x = Ext::new().await;
    let code = "export function response(res) {
        res.headers.set('X-Body', String(res.hasBody));
        res.body = 'gone';
      }";
    x.run("stream.mjs", code).await;
    let mut res = tokio::time::timeout(Duration::from_secs(5), x.fetch("/sse"))
        .await
        .unwrap();
    assert_eq!(res.headers()["x-body"], "false");
    let first = res.chunk().await.unwrap().unwrap();
    assert!(!first.starts_with(b"gone"));
    x.until("stream", "said so", |v| logged(v, "is a stream"))
        .await;
}

#[tokio::test]
async fn starts_from_a_template_and_remembers_what_is_on() {
    let x = Ext::new().await;
    let new = json!({ "name": "mine", "language": "python", "idea": "Finds \"odd\" things" });
    let made = x.env.post("/extensions", new.clone()).await;
    assert!(
        made["file"]
            .as_str()
            .unwrap()
            .ends_with("/extensions/mine.py")
    );
    let v = x.view("mine").await;
    assert_eq!(
        (&v["description"], &v["enabled"]),
        (&json!("Finds odd things"), &json!(false))
    );
    let again = reqwest::Client::builder()
        .no_proxy()
        .build()
        .unwrap()
        .post(x.env.url("/extensions"))
        .header("X-Hermaion", "1")
        .header("content-type", "application/json")
        .body(new.to_string())
        .send()
        .await
        .unwrap();
    assert_eq!(again.status(), 409);
    x.turn("mine", true).await;
    x.until("mine", "on", |v| v["state"] == "on").await;
    let Ext { env, .. } = x;
    let Env { hermaion, dir, .. } = env;
    hermaion.shutdown().await;
    std::fs::remove_file(dir.path().join("extensions/upside-down.mjs")).unwrap();
    let x = Ext {
        env: start_in(dir).await,
        site: http_upstream().await,
    };
    x.until("mine", "on after a restart", |v| v["state"] == "on")
        .await;
    // An example that was deleted stays away.
    assert!(x.view("upside-down").await.is_null());
    assert_eq!(x.view("form-finder").await["state"], "off");
}

#[tokio::test]
async fn a_program_in_any_language() {
    let x = Ext::new().await;
    x.write("plain/main", "#!/bin/sh\necho '{\"hello\":{\"hooks\":[\"flow\"]}}'\nwhile read -r line; do echo 'one flow' >&2; done\n");
    let main = x.dir().join("plain/main");
    std::fs::set_permissions(&main, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    x.until("plain", "seen", |v| v["language"] == "other").await;
    x.turn("plain", true).await;
    x.until("plain", "on", |v| v["state"] == "on").await;
    x.fetch("/x").await;
    x.until("plain", "called", |v| logged(v, "one flow")).await;
}
