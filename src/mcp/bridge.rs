//! `hermaion mcp`: stdio on one side, a running Hermaion's `/mcp` on the other. One JSON-RPC
//! message per line; nothing else is ever written to stdout.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use http_body_util::{BodyExt, Full, Limited};
use hyper::body::Bytes;
use hyper::{Request, StatusCode, header};
use hyper_util::rt::TokioIo;
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio::task::JoinSet;

use super::{META_VERSION, codecs, rpc_error};

async fn http(addr: SocketAddr, request: Request<Full<Bytes>>) -> Result<(StatusCode, Bytes)> {
    let tcp = tokio::time::timeout(Duration::from_secs(5), TcpStream::connect(addr)).await??;
    let (mut sender, connection) = hyper::client::conn::http1::handshake(TokioIo::new(tcp)).await?;
    let task = tokio::spawn(connection);
    let response = sender.send_request(request).await?;
    let status = response.status();
    let body = Limited::new(response.into_body(), 64 << 20)
        .collect()
        .await
        .map_err(|e| anyhow::anyhow!(e))?
        .to_bytes();
    task.abort();
    Ok((status, body))
}

async fn check_running(addr: SocketAddr) -> Result<()> {
    let request = Request::get("/api/status")
        .header(header::HOST, addr.to_string())
        .header("x-hermaion", "1")
        .body(Full::default())?;
    let (status, body) = http(addr, request).await?;
    let status_json: Value = serde_json::from_slice(&body).unwrap_or_default();
    if status != StatusCode::OK || status_json["ca_sha256"].is_null() {
        bail!("something else is listening there");
    }
    Ok(())
}

/// Send one message; `None` when there is nothing to answer.
async fn forward(addr: SocketAddr, line: String) -> Option<String> {
    let message: Value = match serde_json::from_str(&line) {
        Ok(m) => m,
        Err(e) => {
            let why = format!("parse error: {e}");
            return Some(rpc_error(&Value::Null, -32700, &why).to_string());
        }
    };
    let id = message.get("id").cloned();
    let mut request = Request::post("/mcp")
        .header(header::HOST, addr.to_string())
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::ACCEPT, "application/json, text/event-stream");
    // The stateless revision repeats parts of the body in headers.
    if let Some(version) = message["params"]["_meta"][META_VERSION].as_str() {
        request = request
            .header("mcp-protocol-version", codecs::to_header_value(version))
            .header(
                "mcp-method",
                codecs::to_header_value(message["method"].as_str().unwrap_or("")),
            );
        if message["method"] == "tools/call" {
            let name = message["params"]["name"].as_str().unwrap_or("");
            request = request.header("mcp-name", codecs::to_header_value(name));
        }
    }
    let sent = match request.body(Full::new(Bytes::from(line))) {
        Ok(request) => http(addr, request).await,
        Err(e) => Err(e.into()),
    };
    let error = |why: String| {
        id.as_ref()
            .map(|id| rpc_error(id, -32603, &why).to_string())
    };
    match sent {
        Err(e) => error(format!("Hermaion is not reachable at {addr}: {e}")),
        Ok((_, body)) if body.is_empty() => None,
        Ok((status, body)) => match serde_json::from_slice::<Value>(&body) {
            Ok(v) if v.get("jsonrpc").is_some() || v.is_array() => Some(v.to_string()),
            other => {
                let detail = other.unwrap_or(Value::Null);
                error(format!("Hermaion answered {status}: {}", detail["error"]))
            }
        },
    }
}

/// Run until stdin closes. Requests are served concurrently, so a slow one blocks none.
pub async fn run(mut addr: SocketAddr) -> Result<()> {
    if addr.ip().is_unspecified() {
        addr.set_ip([127, 0, 0, 1].into());
    }
    check_running(addr).await.with_context(|| {
        format!("no Hermaion is running at {addr}; start `hermaion` first, or pass --app-addr")
    })?;
    let (tx, mut rx) = mpsc::channel::<String>(64);
    let writer = tokio::spawn(async move {
        let mut out = tokio::io::stdout();
        while let Some(mut line) = rx.recv().await {
            line.push('\n');
            if out.write_all(line.as_bytes()).await.is_err() || out.flush().await.is_err() {
                break;
            }
        }
    });
    let mut lines = BufReader::new(tokio::io::stdin()).split(b'\n');
    let mut tasks = JoinSet::new();
    let limit = Arc::new(tokio::sync::Semaphore::new(16));
    while let Some(line) = lines.next_segment().await? {
        let line = String::from_utf8_lossy(&line).trim().to_string();
        if line.is_empty() {
            continue;
        }
        let permit = limit.clone().acquire_owned().await?;
        let tx = tx.clone();
        tasks.spawn(async move {
            if let Some(reply) = forward(addr, line).await {
                let _ = tx.send(reply).await;
            }
            drop(permit);
        });
        while tasks.try_join_next().is_some() {}
    }
    while tasks.join_next().await.is_some() {}
    drop(tx);
    writer.await?;
    Ok(())
}
