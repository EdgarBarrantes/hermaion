//! The app listener: REST, events, the UI and (phase 2) MCP.

mod events;
mod flows;
mod guard;
mod phase2;
mod ui;

use std::sync::Arc;

use axum::Router;
use axum::extract::{DefaultBodyLimit, State};
use axum::http::{StatusCode, header};
use axum::middleware;
use axum::response::{IntoResponse, Json, Response};
use axum::routing::{any, get, post};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::app::App;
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
}

impl From<anyhow::Error> for ApiError {
    fn from(e: anyhow::Error) -> ApiError {
        ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string())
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
        .route("/intercept/{id}/forward", post(intercept_forward))
        .route("/intercept/{id}/drop", post(intercept_drop))
        .route("/scope", get(scope_get).put(scope_put))
        .route("/rules", get(rules_get).put(rules_put))
        .route("/settings", get(settings_get).put(settings_put))
        .route("/ca.pem", get(ca_pem))
        .route("/ca.der", get(ca_der))
        .route("/events", get(events::events))
        .merge(phase2::api_routes())
        .fallback(|| async { ApiError::not_found("API route") });
    Router::new()
        .nest("/api", api)
        .route("/mcp", any(phase2::not_implemented))
        .fallback(ui::serve)
        // Room for large edited messages.
        .layer(DefaultBodyLimit::max(128 << 20))
        .layer(middleware::from_fn_with_state(app.clone(), guard::guard))
        .with_state(app)
}

async fn status(State(app): State<AppState>) -> ApiResult<Value> {
    let (enabled, responses, _, queued) = app.intercept.state();
    Ok(Json(json!({
        "version": env!("CARGO_PKG_VERSION"),
        "project": app.project,
        "proxy_addr": app.proxy_addr.to_string(),
        "app_addr": app.app_addr.to_string(),
        "intercept": { "enabled": enabled, "responses": responses, "queued": queued },
        "flows": app.store.count().await?,
        "ca_sha256": app.ca.sha256,
    })))
}

#[derive(serde::Serialize)]
struct InterceptState {
    enabled: bool,
    responses: bool,
    scope_only: bool,
    queue: Vec<InterceptItem>,
}

fn intercept_state(app: &App) -> Json<InterceptState> {
    let (enabled, responses, scope_only, _) = app.intercept.state();
    Json(InterceptState {
        enabled,
        responses,
        scope_only,
        queue: app.intercept.items(),
    })
}

async fn intercept_get(State(app): State<AppState>) -> impl IntoResponse {
    intercept_state(&app)
}

#[derive(Deserialize)]
struct InterceptPut {
    enabled: Option<bool>,
    responses: Option<bool>,
    scope_only: Option<bool>,
}

async fn intercept_put(
    State(app): State<AppState>,
    Json(p): Json<InterceptPut>,
) -> impl IntoResponse {
    app.intercept
        .configure(p.enabled, p.responses, p.scope_only);
    intercept_state(&app)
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
    app.set_scope(scope)
        .await
        .map_err(|e| ApiError::bad(e.to_string()))?;
    Ok(scope_get(State(app)).await)
}

async fn rules_get(State(app): State<AppState>) -> Json<Vec<ReplaceRule>> {
    Json(app.rules().source.clone())
}

async fn rules_put(
    State(app): State<AppState>,
    Json(rules): Json<Vec<ReplaceRule>>,
) -> ApiResult<Vec<ReplaceRule>> {
    app.set_rules(rules)
        .await
        .map_err(|e| ApiError::bad(e.to_string()))?;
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
        .map_err(|e| ApiError::bad(e.to_string()))?;
    Ok(settings_get(State(app)).await)
}

async fn ca_pem(State(app): State<AppState>) -> impl IntoResponse {
    (
        [
            (header::CONTENT_TYPE, "application/x-pem-file"),
            (
                header::CONTENT_DISPOSITION,
                "attachment; filename=\"hermes-ca.pem\"",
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
                "attachment; filename=\"hermes-ca.der\"",
            ),
        ],
        app.ca.cert_der.to_vec(),
    )
}
