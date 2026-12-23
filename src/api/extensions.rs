//! The extensions of the user: list, turn on and off, start a new one.

use axum::Router;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::Json;
use axum::routing::{get, put};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{ApiError, ApiResult, AppState};
use crate::extensions::{self, Language};

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/extensions", get(list).post(create))
        .route("/extensions/{name}", put(change))
}

async fn list(State(app): State<AppState>) -> Json<Value> {
    Json(json!({ "dir": app.extensions.dir, "extensions": app.extensions.list() }))
}

#[derive(Deserialize)]
struct Change {
    enabled: bool,
}

async fn change(
    State(app): State<AppState>,
    Path(name): Path<String>,
    Json(c): Json<Change>,
) -> ApiResult<Value> {
    if !extensions::set_enabled(&app, &name, c.enabled).await? {
        return Err(ApiError::not_found("extension"));
    }
    Ok(list(State(app)).await)
}

#[derive(Deserialize)]
struct New {
    name: String,
    language: Language,
    /// What it should do, for its first line.
    #[serde(default)]
    idea: String,
}

async fn create(State(app): State<AppState>, Json(new): Json<New>) -> ApiResult<Value> {
    let dir = app.extensions.dir.clone();
    let made = tokio::task::spawn_blocking(move || {
        extensions::create(&dir, &new.name, new.language, &new.idea)
    });
    let file = made.await.map_err(anyhow::Error::from)?.map_err(|e| {
        if e.chain().any(|c| c.is::<std::io::Error>()) {
            return e.into();
        }
        ApiError(StatusCode::CONFLICT, e.to_string())
    })?;
    extensions::look(&app).await;
    Ok(Json(json!({ "file": file })))
}
