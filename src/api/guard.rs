//! Rule 2: pages opened through the proxy can reach this listener, so it only answers
//! requests addressed to it by its own name and, for writes, carrying `X-Hermes: 1`.

use std::net::{IpAddr, SocketAddr};

use axum::body::{Body, to_bytes};
use axum::extract::{Request, State};
use axum::http::{Method, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

use super::{ApiError, AppState};
use crate::proxy::upstream::split_authority;

fn is_own(app_addr: SocketAddr, authority: &str) -> bool {
    if authority.contains('@') {
        return false;
    }
    let Some((host, port)) = split_authority(authority, Some(80)) else {
        return false;
    };
    if port != app_addr.port() {
        return false;
    }
    if host == "localhost" {
        return true;
    }
    // Literal addresses only: a name could be rebound to point here.
    host.parse::<IpAddr>().is_ok_and(|ip| {
        ip == IpAddr::from([127, 0, 0, 1])
            || ip == IpAddr::from(std::net::Ipv6Addr::LOCALHOST)
            || ip == app_addr.ip()
            || app_addr.ip().is_unspecified() && std::net::UdpSocket::bind((ip, 0)).is_ok()
    })
}

fn check(app_addr: SocketAddr, req: &Request) -> Result<(), &'static str> {
    let mut hosts = req.headers().get_all(header::HOST).iter();
    let (Some(host), None) = (hosts.next(), hosts.next()) else {
        return Err("exactly one Host header is required");
    };
    if !host.to_str().is_ok_and(|h| is_own(app_addr, h)) {
        return Err("Host is not this application");
    }
    for origin in req.headers().get_all(header::ORIGIN) {
        let own = origin
            .to_str()
            .ok()
            .and_then(|o| o.strip_prefix("http://"))
            .is_some_and(|a| is_own(app_addr, a));
        if !own {
            return Err("Origin is not this application");
        }
    }
    let read = matches!(*req.method(), Method::GET | Method::HEAD);
    // MCP clients are not browsers and cannot be asked for the header.
    if !read && req.uri().path() != "/mcp" && req.headers().get("x-hermes").is_none_or(|v| v != "1")
    {
        return Err("writes need the header X-Hermes: 1");
    }
    Ok(())
}

pub async fn guard(State(app): State<AppState>, req: Request, next: Next) -> Response {
    if let Err(why) = check(app.app_addr, &req) {
        return ApiError(StatusCode::FORBIDDEN, why.into()).into_response();
    }
    let api = req.uri().path().starts_with("/api/");
    let res = next.run(req).await;
    // The framework's own errors are plain text; the contract says JSON.
    let status = res.status();
    let json = res
        .headers()
        .get(header::CONTENT_TYPE)
        .is_some_and(|v| v.as_bytes().starts_with(b"application/json"));
    if api && !json && (status.is_client_error() || status.is_server_error()) {
        let text = to_bytes(Body::new(res.into_body()), 4096)
            .await
            .unwrap_or_default();
        let mut message = String::from_utf8_lossy(&text).into_owned();
        if message.is_empty() {
            message = status.canonical_reason().unwrap_or("error").into();
        }
        return ApiError(status, message).into_response();
    }
    res
}
