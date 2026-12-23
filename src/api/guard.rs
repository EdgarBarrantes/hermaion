//! Rule 2: any web page the user opens can send requests to this listener, so it only
//! answers those addressed to it by its own name, not sent by another site, and (for all of
//! `/api` but the certificate downloads and the events socket) carrying `X-Hermaion: 1`, which
//! a page cannot add to a request for another origin. The table is in docs/ARCHITECTURE.md.

use std::net::{IpAddr, SocketAddr};

use axum::body::{Body, to_bytes};
use axum::extract::{Request, State};
use axum::http::{HeaderValue, Method, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

use super::{ApiError, AppState};
use crate::proxy::upstream::split_authority;

fn is_own(app_addr: SocketAddr, authority: &str) -> bool {
    let Some((host, port)) = split_authority(authority, Some(80)) else {
        return false;
    };
    // Exactly the usual spelling: no user part, no `:+80`, nothing behind the brackets.
    let name = if host.contains(':') {
        format!("[{host}]")
    } else {
        host.clone()
    };
    let usual = authority.eq_ignore_ascii_case(&format!("{name}:{port}"))
        || port == 80 && authority.eq_ignore_ascii_case(&name);
    if !usual || port != app_addr.port() {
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
    let path = req.uri().path();
    let events = path == "/api/events" && read;
    // Browsers say who sent a request, also where they send no Origin (an <img>, a link).
    for site in req.headers().get_all("sec-fetch-site") {
        match site.as_bytes() {
            b"same-origin" => {}
            b"none" if !events => {}
            _ => {
                return Err(
                    "requests from other pages are refused; to open Hermaion, type its address",
                );
            }
        }
    }
    // MCP clients are not browsers and cannot be asked for the header; `/mcp` wants a JSON
    // content type instead. A browser cannot add it to a download or a WebSocket.
    let exempt = path == "/mcp"
        || read && !(path == "/api" || path.starts_with("/api/"))
        || read && matches!(path, "/api/ca.pem" | "/api/ca.der")
        || events;
    let mut marks = req.headers().get_all("x-hermaion").iter();
    let marked = marks.next().is_some_and(|v| v == "1") && marks.next().is_none();
    if !exempt && !marked {
        return Err("this request needs the header X-Hermaion: 1");
    }
    Ok(())
}

pub async fn guard(State(app): State<AppState>, req: Request, next: Next) -> Response {
    let path = req.uri().path();
    let data = path == "/api" || path.starts_with("/api/") || path == "/mcp";
    let mut res = match check(app.app_addr, &req) {
        Err(why) => ApiError(StatusCode::FORBIDDEN, why.into()).into_response(),
        Ok(()) => answer(req, next).await,
    };
    // Keeps answers out of the pages (and renderer processes) of other sites. No CORS
    // header is ever sent.
    let headers = res.headers_mut();
    let mut set = |name, value| headers.insert(name, HeaderValue::from_static(value));
    set(header::X_CONTENT_TYPE_OPTIONS, "nosniff");
    set(header::X_FRAME_OPTIONS, "DENY");
    set(
        header::HeaderName::from_static("cross-origin-resource-policy"),
        "same-origin",
    );
    if data {
        set(header::CACHE_CONTROL, "no-store");
    }
    res
}

async fn answer(req: Request, next: Next) -> Response {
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
