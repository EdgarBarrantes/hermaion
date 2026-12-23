//! `hermaion extension check`: tries an extension on made-up traffic, without a running
//! Hermaion, and says what it did.

use std::ffi::OsString;
use std::fmt::Write as _;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use base64::{Engine, engine::general_purpose::STANDARD as B64};
use serde_json::{Value, json};

use super::files;
use super::process::{Asked, Hook, Kind, Log, Process};

const LIMIT: Duration = Duration::from_secs(10);

const REQUEST: &str = "POST /login?next=/account HTTP/1.1\r\nHost: shop.example\r\n\
Content-Type: application/x-www-form-urlencoded\r\nCookie: theme=dark\r\nContent-Length: 34\r\n\r\n";
const REQUEST_BODY: &str = "username=alice&password=wonderland";
const RESPONSE: &str = "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\n\
Set-Cookie: session=abc123; Path=/\r\nServer: ExampleServer/1.0\r\nContent-Length: 303\r\n\r\n";
const RESPONSE_BODY: &str = "<!doctype html>\n<title>Welcome</title>\n<h1>Welcome, alice</h1>\n\
<form action=\"/transfer\" method=\"post\">\n  <input name=\"to\"> <input name=\"amount\" value=\"10\">\n  \
<input type=\"hidden\" name=\"user_id\" value=\"1002\">\n  <button>Send</button>\n</form>\n\
<script>const config = {\"api_key\": \"not-a-real-key\"};</script>\n";

fn flow() -> Value {
    json!({
        "id": 1, "ts": crate::model::now_ms(), "source": "proxy", "method": "POST", "scheme": "https",
        "host": "shop.example", "port": 443, "path": "/login?next=/account", "http_version": "1.1",
        "status": 200, "req_len": REQUEST_BODY.len(), "resp_len": RESPONSE_BODY.len(),
        "mime": "html", "duration_ms": 12, "in_scope": true, "is_websocket": false,
        "edited": false, "error": null, "comment": "", "highlight": null,
        "reused": false, "retried": false,
    })
}

fn message(head: &str, body: &str) -> Value {
    json!({ "head": head, "body_b64": B64.encode(body), "truncated": false })
}

fn whole_flow() -> Value {
    let mut f = flow();
    f["request"] = message(REQUEST, REQUEST_BODY);
    f["response"] = message(RESPONSE, RESPONSE_BODY);
    f
}

/// The lines that differ, as `- old` and `+ new`.
fn differences(old: &str, new: &str) -> String {
    let (a, b): (Vec<_>, Vec<_>) = (old.lines().collect(), new.lines().collect());
    let same = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let rest = a.len().min(b.len()) - same;
    let tail = a.iter().rev().zip(b.iter().rev()).take(rest);
    let tail = tail.take_while(|(x, y)| x == y).count();
    let mut out = String::new();
    for (mark, lines) in [
        ('-', &a[same..a.len() - tail]),
        ('+', &b[same..b.len() - tail]),
    ] {
        for line in lines.iter().take(20) {
            let _ = writeln!(
                out,
                "    {mark} {}",
                line.chars().take(200).collect::<String>()
            );
        }
        if lines.len() > 20 {
            let _ = writeln!(out, "    {mark} ... {} more lines", lines.len() - 20);
        }
    }
    out
}

/// Runs it once with everything it has. The text says what happened; `false` that something
/// went wrong. With `tool`, only that tool is called.
pub async fn check(
    data_dir: &Path,
    path: &Path,
    tool: Option<(String, Value)>,
) -> Result<(String, bool)> {
    let path = path
        .canonicalize()
        .with_context(|| format!("there is no {}", path.display()))?;
    let Some(found) = files::find(&path) else {
        bail!(
            "{} is not an extension: that is a .mjs, .js, .ts or .py file, an executable, or a \
             folder with a main file of that kind",
            path.display()
        );
    };
    if !files::good_name(&found.name) {
        bail!("rename it: a name has at most 32 letters, digits, - and _");
    }
    let argv: Vec<OsString> = files::command(&found, &files::unpack_hosts(data_dir)?);
    let log = Arc::new(Log::default());
    let did: Arc<Mutex<String>> = Arc::default();
    let asked: Asked = {
        let did = did.clone();
        Arc::new(move |what, data| {
            let answer = match what.as_str() {
                "flag" => {
                    let (text, color) = (&data["text"], &data["color"]);
                    let text = text.as_str().unwrap_or_default();
                    let color = color.as_str().unwrap_or_default();
                    let _ = writeln!(did.lock().unwrap(), "    flag {color}: {text}");
                    if super::COLOURS.contains(&color) {
                        Ok(Value::Null)
                    } else {
                        Err(format!("the color is one of {}", super::COLOURS.join(", ")))
                    }
                }
                "send" => {
                    let raw = B64.decode(data["raw_b64"].as_str().unwrap_or_default());
                    let raw = String::from_utf8_lossy(&raw.unwrap_or_default()).into_owned();
                    let first = raw.lines().next().unwrap_or_default().to_string();
                    let host = data["target"]["host"].as_str().unwrap_or_default();
                    let _ = writeln!(
                        did.lock().unwrap(),
                        "    would send to {host}: {first} (it gets the sample flow back)"
                    );
                    Ok(whole_flow())
                }
                "flow" => Ok(whole_flow()),
                "flows" => Ok(json!([flow()])),
                other => Err(format!("{other:?} is not something Hermaion can do")),
            };
            Box::pin(async move { answer })
        })
    };
    let dir = path.parent().unwrap_or(Path::new("/"));
    let dir = if path.is_dir() { &path } else { dir };
    let mut out = String::new();
    let mut good = true;
    let started = Process::start(&argv, dir, log.clone(), asked).await;
    let process = match started {
        Err(why) => {
            // Its last words may still be on their way.
            tokio::time::sleep(Duration::from_millis(100)).await;
            let _ = writeln!(out, "{} did not start: {why}", found.name);
            print_log(&mut out, &log);
            return Ok((out, false));
        }
        Ok(process) => process,
    };
    let hello = &process.hello;
    let _ = writeln!(out, "{} starts.", found.name);

    let mut calls: Vec<(String, &str, Value)> = Vec::new();
    match tool {
        Some((name, arguments)) => {
            if !hello.tools.iter().any(|t| t.name == name) {
                bail!("{} has no tool named {name}", found.name);
            }
            let data = json!({ "name": name, "arguments": arguments });
            calls.push((format!("tool {name}"), "tool", data));
        }
        None => {
            for (hook, name, head, body) in [
                (Hook::Request, "request", REQUEST, REQUEST_BODY),
                (Hook::Response, "response", RESPONSE, RESPONSE_BODY),
            ] {
                if hello.hooks.contains(&hook) {
                    let mut data = message(head, body);
                    data["flow"] = flow();
                    calls.push((name.into(), name, data));
                }
            }
            if hello.hooks.contains(&Hook::Flow) {
                calls.push(("flow".into(), "flow", whole_flow()));
            }
        }
    }
    let one_tool = calls.first().is_some_and(|c| c.1 == "tool");
    for (label, what, data) in calls {
        let before = (data["head"].clone(), data["body_b64"].clone());
        let answer = process.call(what, data, LIMIT).await;
        let _ = write!(out, "\n{label}: ");
        match answer {
            Err(e) => {
                good = false;
                let _ = writeln!(out, "FAILED\n    {}", e.to_string().replace('\n', "\n    "));
            }
            Ok(Value::Null) if what == "flow" => out.push_str("ok\n"),
            Ok(Value::Null) if what != "tool" => out.push_str("ok, nothing changed\n"),
            Ok(v) if what == "tool" => {
                let text = v.as_str().map(str::to_string);
                let text = text.unwrap_or(serde_json::to_string_pretty(&v)?);
                let _ = writeln!(out, "ok\n    {}", text.replace('\n', "\n    "));
            }
            Ok(v) => {
                out.push_str("ok, changed\n");
                let text = |v: &Value| {
                    let raw = B64
                        .decode(v.as_str().unwrap_or_default())
                        .unwrap_or_default();
                    String::from_utf8_lossy(&raw).into_owned()
                };
                if let Some(head) = v["head"].as_str() {
                    out.push_str(&differences(before.0.as_str().unwrap_or_default(), head));
                }
                if !v["body_b64"].is_null() {
                    out.push_str(&differences(&text(&before.1), &text(&v["body_b64"])));
                }
            }
        }
        out.push_str(&std::mem::take(&mut *did.lock().unwrap()));
    }
    if !one_tool {
        for t in &hello.tools {
            let _ = writeln!(
                out,
                "\ntool {}: {}\n    arguments: {}\n    not called. Try it: hermaion extension check \
                 {} --tool {} --args '{{...}}'",
                t.name,
                t.description,
                t.input["properties"],
                path.display(),
                t.name
            );
            if t.description.is_empty() {
                out.push_str(
                    "    It has no description: an assistant will not know when to use it\n",
                );
            }
        }
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
    process.stop().await;
    print_log(&mut out, &log);
    Ok((out, good))
}

fn print_log(out: &mut String, log: &Log) {
    let lines = log.lines();
    if !lines.is_empty() {
        out.push_str("\nIt printed:\n");
    }
    for l in lines {
        let mark = if l.kind == Kind::Error { "error: " } else { "" };
        let _ = writeln!(out, "    {mark}{}", l.text.replace('\n', "\n    "));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_sample_is_consistent() {
        let length = |head: &str| {
            let h = crate::proxy::head::value(head.as_bytes(), "content-length").unwrap();
            std::str::from_utf8(h).unwrap().parse::<usize>().unwrap()
        };
        assert_eq!(length(REQUEST), REQUEST_BODY.len());
        assert_eq!(length(RESPONSE), RESPONSE_BODY.len());
    }

    #[test]
    fn shows_what_changed() {
        assert_eq!(differences("a\nb\nc", "a\nx\nc"), "    - b\n    + x\n");
        assert_eq!(differences("a", "a\nb"), "    + b\n");
    }
}
