//! Tools that extensions add, and what an assistant needs to write one.

use serde::Deserialize;
use serde_json::{Value, json};

use super::tools::{Outcome, args};
use super::view;
use crate::app::App;
use crate::extensions::{GUIDE, Kind, State};

/// Lines of its log shown for one extension.
const LOG_LINES: usize = 15;
const MAX_RESULT: usize = 100_000;

pub fn tools() -> Vec<Value> {
    let read = json!({ "readOnlyHint": true, "openWorldHint": false });
    vec![
        json!({
            "name": "list_extensions",
            "description": "The user's extensions: whether each is on, the tools it adds (call \
                them with run_extension_tool), its latest log lines and errors. After you write or \
                change an extension, look here to see whether it runs. Only the user can turn one \
                on, in Hermaion on the Extensions screen.",
            "inputSchema": { "type": "object", "properties": {
                "name": { "type": "string", "description": "Only this one, with more of its log" },
            }, "additionalProperties": false },
            "annotations": read,
        }),
        json!({
            "name": "run_extension_tool",
            "description": "Call a tool that one of the user's extensions adds. list_extensions \
                has their names, descriptions and arguments.",
            "inputSchema": { "type": "object", "properties": {
                "extension": { "type": "string" },
                "tool": { "type": "string" },
                "arguments": { "type": "object", "description": "As list_extensions describes" },
            }, "required": ["extension", "tool"], "additionalProperties": false },
            "annotations": { "readOnlyHint": false, "destructiveHint": true, "openWorldHint": true },
        }),
        json!({
            "name": "extension_guide",
            "description": "How to write a Hermaion extension, and the folder to put it in. Read it \
                when the user asks for an extension, or for something Hermaion does not do by \
                itself: watch traffic and mark things, change requests or responses, or a new tool.",
            "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false },
            "annotations": read,
        }),
    ]
}

pub fn list(app: &App, a: Value) -> Outcome {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct A {
        name: Option<String>,
    }
    let a: A = args(a)?;
    let all = app.extensions.list();
    let shown: Vec<_> = all
        .iter()
        .filter(|x| a.name.as_ref().is_none_or(|n| *n == x.name))
        .collect();
    if shown.is_empty() {
        return Err(format!(
            "no such extension. The folder is {}",
            app.extensions.dir.display()
        ));
    }
    let lines = if a.name.is_some() {
        usize::MAX
    } else {
        LOG_LINES
    };
    let mut out = format!("folder: {}\n", app.extensions.dir.display());
    for x in shown {
        let state = match x.state {
            State::Off => "off (the user can turn it on, on the Extensions screen)",
            State::Starting => "starting",
            State::On => "on",
            State::Failed => "failed",
        };
        out.push_str(&format!(
            "\n## {}: {state}\nfile: {}\n",
            x.name,
            x.file.display()
        ));
        if !x.description.is_empty() {
            out.push_str(&format!("{}\n", x.description));
        }
        if let Some(e) = &x.error {
            out.push_str(&format!("error: {}\n", view::clean(e)));
        }
        if !x.hooks.is_empty() {
            out.push_str(&format!("called for: {}\n", json!(x.hooks)));
        }
        for t in &x.tools {
            out.push_str(&format!(
                "tool {}: {}\n  arguments: {}\n",
                t.name, t.description, t.input
            ));
        }
        let skip = x.log.len().saturating_sub(lines);
        if x.log.len() > skip {
            // What it prints may well come from a target.
            let log: Vec<String> = x.log[skip..]
                .iter()
                .map(|l| {
                    let kind = match l.kind {
                        Kind::Log => "",
                        Kind::Flag => "flag: ",
                        Kind::Error => "ERROR: ",
                        Kind::Note => "Hermaion: ",
                    };
                    let flow = l
                        .flow_id
                        .map(|f| format!(" (flow {f})"))
                        .unwrap_or_default();
                    format!("{kind}{}{flow}", view::clean(&l.text))
                })
                .collect();
            out.push_str(&format!("log:\n{}\n", view::untrusted(&log.join("\n"))));
        }
    }
    Ok(out)
}

pub async fn run(app: &App, a: Value) -> Outcome {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct A {
        extension: String,
        tool: String,
        #[serde(default)]
        arguments: Value,
    }
    let a: A = args(a)?;
    let arguments = match a.arguments {
        Value::Null => json!({}),
        v if v.is_object() => v,
        _ => return Err("arguments is an object".into()),
    };
    let result = app.extensions.call_tool(&a.extension, &a.tool, arguments);
    let show = |v: Value| {
        let mut text = match v {
            Value::String(s) => s,
            v => serde_json::to_string_pretty(&v).unwrap_or_default(),
        };
        let len = text.len();
        if len > MAX_RESULT {
            text.truncate(text.floor_char_boundary(MAX_RESULT));
            text.push_str(&format!("\n[cut: {len} bytes in all]"));
        }
        // Made from traffic, as a rule.
        view::untrusted(&view::clean(&text))
    };
    result.await.map(show).map_err(|e| show(Value::String(e)))
}

pub fn guide(app: &App, a: Value) -> Outcome {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct A {}
    args::<A>(a)?;
    Ok(format!(
        "Put extensions in this folder: {}\n\n{GUIDE}",
        app.extensions.dir.display()
    ))
}
