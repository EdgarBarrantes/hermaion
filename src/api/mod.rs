//! The app listener: REST, events, the UI and MCP.

mod active;
mod events;
mod extensions;
mod flows;
mod guard;
mod ui;

pub use flows::BodySearch;
pub(crate) use flows::find_flows;

use std::sync::Arc;

use axum::Router;
use axum::extract::{DefaultBodyLimit, Query, State};
use axum::http::{StatusCode, header};
use axum::middleware;
use axum::response::{IntoResponse, Json, Response};
use axum::routing::{get, post};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::app::App;
use crate::intercept::InterceptState;
use crate::model::{InterceptItem, Settings};
use crate::rules::ReplaceRule;
use crate::scope::Scope;

pub type AppState = Arc<App>;

pub struct ApiError(pub StatusCode, pub String);

pub type ApiResult<T> = Result<Json<T>, ApiError>;

impl ApiError {
    pub fn bad(message: impl Into<String>) -> ApiError {
        ApiError(StatusCode::BAD_REQUEST, message.into())
    }

    pub fn not_found(what: &str) -> ApiError {
        ApiError(StatusCode::NOT_FOUND, format!("no such {what}"))
    }

    /// For an error that is usually the caller's: its text goes out unless it came from the
    /// database or the disk.
    pub fn rejected(e: anyhow::Error) -> ApiError {
        let internal = |c: &(dyn std::error::Error + 'static)| {
            c.is::<rusqlite::Error>()
                || c.is::<std::io::Error>()
                || c.is::<tokio::task::JoinError>()
                || c.is::<crate::store::Closed>()
        };
        if e.chain().any(internal) {
            return e.into();
        }
        ApiError::bad(e.to_string())
    }
}

impl From<anyhow::Error> for ApiError {
    fn from(e: anyhow::Error) -> ApiError {
        // The text can name files of the data directory, so only the log gets it.
        tracing::error!("API: {e:#}");
        ApiError(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal error, the details are in the log of Hermaion".into(),
        )
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.0, Json(json!({ "error": self.1 }))).into_response()
    }
}

pub fn router(app: AppState) -> Router {
    let api = Router::new()
        .route("/status", get(status))
        .route("/flows", get(flows::list).delete(flows::delete))
        .route("/flows/{id}", get(flows::detail).patch(flows::annotate))
        .route("/flows/{id}/ws", get(flows::ws_messages))
        .route("/sitemap", get(flows::sitemap))
        .route("/intercept", get(intercept_get).put(intercept_put))
        .route("/intercept/forward_all", post(intercept_forward_all))
        .route("/intercept/{id}", get(intercept_item))
        .route("/intercept/{id}/forward", post(intercept_forward))
        .route("/intercept/{id}/drop", post(intercept_drop))
        .route("/scope", get(scope_get).put(scope_put))
        .route("/rules", get(rules_get).put(rules_put))
        .route("/settings", get(settings_get).put(settings_put))
        .route("/ca.pem", get(ca_pem))
        .route("/ca.der", get(ca_der))
        .route("/events", get(events::events))
        .merge(active::routes())
        .merge(extensions::routes())
        .fallback(|| async { ApiError::not_found("API route") });
    Router::new()
        .nest("/api", api)
        .route("/mcp", crate::mcp::endpoint())
        .fallback(ui::serve)
        // Room for large edited messages.
        .layer(DefaultBodyLimit::max(128 << 20))
        .layer(middleware::from_fn_with_state(app.clone(), guard::guard))
        .with_state(app)
}

async fn status(State(app): State<AppState>) -> ApiResult<Value> {
    let (enabled, responses, _, queued) = app.intercept.state();
    // Counted first: that waits for the writer, which then knows the size.
    let flows = app.store.count().await?;
    Ok(Json(json!({
        "version": env!("CARGO_PKG_VERSION"),
        "project": app.project,
        "proxy_addr": app.proxy_addr.to_string(),
        "app_addr": app.app_addr.to_string(),
        "intercept": { "enabled": enabled, "responses": responses, "queued": queued },
        "flows": flows,
        "storage": app.store.storage(),
        "ca_sha256": app.ca.sha256,
        "lab": crate::lab::ports(&app),
    })))
}

#[derive(Deserialize)]
struct InterceptQuery {
    /// Off: every item has `message: null`.
    #[serde(default, deserialize_with = "flows::flag")]
    bodies: Option<bool>,
}

/// Shows up to 16 MiB of messages, which takes a moment to unpack.
async fn intercept_state(app: AppState, q: InterceptQuery) -> ApiResult<InterceptState> {
    let bodies = q.bodies.unwrap_or(true);
    tokio::task::spawn_blocking(move || app.intercept.state_with_queue(bodies))
        .await
        .map(Json)
        .map_err(|e| anyhow::Error::from(e).into())
}

async fn intercept_get(
    State(app): State<AppState>,
    Query(q): Query<InterceptQuery>,
) -> ApiResult<InterceptState> {
    intercept_state(app, q).await
}

async fn intercept_item(
    State(app): State<AppState>,
    axum::extract::Path(id): axum::extract::Path<u64>,
) -> ApiResult<InterceptItem> {
    tokio::task::spawn_blocking(move || app.intercept.item(id))
        .await
        .map_err(anyhow::Error::from)?
        .map(Json)
        .ok_or_else(|| ApiError::not_found("intercepted item"))
}

#[derive(Deserialize)]
struct InterceptPut {
    enabled: Option<bool>,
    responses: Option<bool>,
    scope_only: Option<bool>,
}

async fn intercept_put(
    State(app): State<AppState>,
    Query(q): Query<InterceptQuery>,
    Json(p): Json<InterceptPut>,
) -> ApiResult<InterceptState> {
    app.intercept
        .configure(p.enabled, p.responses, p.scope_only);
    intercept_state(app, q).await
}

#[derive(Deserialize, Default)]
struct Forward {
    raw_b64: Option<String>,
}

async fn intercept_forward(
    State(app): State<AppState>,
    axum::extract::Path(id): axum::extract::Path<u64>,
    body: axum::body::Bytes,
) -> ApiResult<Value> {
    use base64::{Engine, engine::general_purpose::STANDARD};
    let forward: Forward = if body.is_empty() {
        Forward::default()
    } else {
        serde_json::from_slice(&body).map_err(|e| ApiError::bad(e.to_string()))?
    };
    let raw = forward
        .raw_b64
        .map(|b| {
            STANDARD
                .decode(b)
                .map_err(|_| ApiError::bad("raw_b64 is not valid base64"))
        })
        .transpose()?;
    if !app.intercept.forward(id, raw) {
        return Err(ApiError::not_found("intercepted item"));
    }
    Ok(Json(json!({ "ok": true })))
}

async fn intercept_drop(
    State(app): State<AppState>,
    axum::extract::Path(id): axum::extract::Path<u64>,
) -> ApiResult<Value> {
    if !app.intercept.drop_item(id) {
        return Err(ApiError::not_found("intercepted item"));
    }
    Ok(Json(json!({ "ok": true })))
}

async fn intercept_forward_all(State(app): State<AppState>) -> ApiResult<Value> {
    Ok(Json(json!({ "forwarded": app.intercept.forward_all() })))
}

async fn scope_get(State(app): State<AppState>) -> Json<Scope> {
    Json(app.scope().source.clone())
}

async fn scope_put(State(app): State<AppState>, Json(scope): Json<Scope>) -> ApiResult<Scope> {
    scope.check().map_err(ApiError::bad)?;
    app.set_scope(scope).await.map_err(ApiError::rejected)?;
    Ok(scope_get(State(app)).await)
}

async fn rules_get(State(app): State<AppState>) -> Json<Vec<ReplaceRule>> {
    Json(app.rules().source.clone())
}

async fn rules_put(
    State(app): State<AppState>,
    Json(rules): Json<Vec<ReplaceRule>>,
) -> ApiResult<Vec<ReplaceRule>> {
    app.set_rules(rules).await.map_err(ApiError::rejected)?;
    Ok(rules_get(State(app)).await)
}

async fn settings_get(State(app): State<AppState>) -> Json<Settings> {
    Json((*app.settings()).clone())
}

async fn settings_put(
    State(app): State<AppState>,
    Json(settings): Json<Settings>,
) -> ApiResult<Settings> {
    app.set_settings(settings)
        .await
        .map_err(ApiError::rejected)?;
    Ok(settings_get(State(app)).await)
}

async fn ca_pem(State(app): State<AppState>) -> impl IntoResponse {
    (
        [
            (header::CONTENT_TYPE, "application/x-pem-file"),
            (
                header::CONTENT_DISPOSITION,
                "attachment; filename=\"hermaion-ca.pem\"",
            ),
        ],
        app.ca.cert_pem.clone(),
    )
}

async fn ca_der(State(app): State<AppState>) -> impl IntoResponse {
    (
        [
            (header::CONTENT_TYPE, "application/x-x509-ca-cert"),
            (
                header::CONTENT_DISPOSITION,
                "attachment; filename=\"hermaion-ca.der\"",
            ),
        ],
        app.ca.cert_der.to_vec(),
    )
}
