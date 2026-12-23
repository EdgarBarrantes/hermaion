//! The web UI from `ui/dist`: embedded in release builds, read from disk in debug builds.

use axum::http::{StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use rust_embed::RustEmbed;

#[derive(RustEmbed)]
#[folder = "ui/dist"]
#[allow_missing = true]
struct Dist;

const PLACEHOLDER: &str = "<!doctype html><meta charset=utf-8><title>Hermaion</title>\
<body style=\"font:16px system-ui;margin:3em\"><h1>Hermaion is running</h1>\
<p>The web UI is not built. Build <code>ui/</code> and, for a release binary, rebuild Hermaion.</p>\
<p>API: <code>/api/status</code>. CA certificate: <a href=/api/ca.pem>/api/ca.pem</a>.</p>";

fn file(path: &str) -> Option<Response> {
    let content = Dist::get(path)?;
    let mime = mime_guess::from_path(path).first_or_octet_stream();
    Some(
        (
            [
                (header::CONTENT_TYPE, mime.as_ref().to_string()),
                (header::X_CONTENT_TYPE_OPTIONS, "nosniff".into()),
                (header::X_FRAME_OPTIONS, "DENY".into()),
            ],
            content.data.into_owned(),
        )
            .into_response(),
    )
}

pub async fn serve(uri: Uri) -> Response {
    let path = uri.path().trim_start_matches('/');
    if !path.is_empty()
        && !path.split('/').any(|p| p == "..")
        && let Some(r) = file(path)
    {
        return r;
    }
    // Unknown paths without an extension are the UI's own routes.
    // (`index.html` itself falls through to the placeholder when the UI was not built.)
    if path != "index.html"
        && path
            .rsplit('/')
            .next()
            .is_some_and(|last| last.contains('.'))
    {
        return StatusCode::NOT_FOUND.into_response();
    }
    file("index.html").unwrap_or_else(|| {
        (
            [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
            PLACEHOLDER,
        )
            .into_response()
    })
}
