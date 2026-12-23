//! Repeater, intruder and browser launch: thin wrappers over `actions.rs`.

use axum::Router;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::Json;
use axum::routing::{get, post};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{ApiError, ApiResult, AppState};
use crate::actions::{self, ActionError, AttackSpec, Origin, SendRequest};
use crate::browser;
use crate::intruder::Opened;
use crate::lab;
use crate::model::{Attack, AttackResults, FlowDetail};

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/send", post(send))
        .route("/repeater/tabs", get(tabs_get).put(tabs_put))
        .route("/intruder/attacks", get(attacks).post(start))
        .route("/intruder/attacks/{id}", get(open).delete(remove))
        .route("/intruder/attacks/{id}/results", get(results))
        .route("/intruder/attacks/{id}/pause", post(pause))
        .route("/intruder/attacks/{id}/resume", post(resume))
        .route("/intruder/attacks/{id}/stop", post(stop))
        .route("/browser/launch", post(launch))
        .route("/lab/start", post(lab_start))
}

impl From<ActionError> for ApiError {
    fn from(e: ActionError) -> ApiError {
        let text = e.to_string();
        let status = match e {
            // Logged, and only named as internal: the text can hold paths of the data directory.
            ActionError::Internal(e) => return e.into(),
            ActionError::Invalid(_) => StatusCode::BAD_REQUEST,
            ActionError::Refused(_) => StatusCode::FORBIDDEN,
            ActionError::NotFound(_) => StatusCode::NOT_FOUND,
            ActionError::Conflict(_) => StatusCode::CONFLICT,
        };
        ApiError(status, text)
    }
}

async fn send(State(app): State<AppState>, Json(req): Json<SendRequest>) -> ApiResult<FlowDetail> {
    Ok(Json(actions::send(&app, req, Origin::Ui).await?))
}

const TABS: &str = "repeater_tabs";

async fn tabs_get(State(app): State<AppState>) -> ApiResult<Value> {
    let saved = app.store.kv_get(TABS).await?;
    Ok(Json(
        saved
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_else(|| json!([])),
    ))
}

async fn tabs_put(State(app): State<AppState>, Json(tabs): Json<Value>) -> ApiResult<Value> {
    if !tabs.is_array() {
        return Err(ApiError::bad("tabs must be a list"));
    }
    app.store.kv_set(TABS, tabs.to_string()).await?;
    Ok(Json(tabs))
}

async fn attacks(State(app): State<AppState>) -> ApiResult<Vec<Attack>> {
    Ok(Json(actions::intruder_list(&app).await?))
}

async fn open(State(app): State<AppState>, Path(id): Path<u64>) -> ApiResult<Opened> {
    Ok(Json(actions::intruder_get(&app, id).await?))
}

async fn start(State(app): State<AppState>, Json(spec): Json<AttackSpec>) -> ApiResult<Attack> {
    Ok(Json(actions::intruder_start(&app, spec, Origin::Ui).await?))
}

#[derive(Deserialize)]
struct ResultsQuery {
    after_n: Option<u64>,
    limit: Option<u32>,
}

async fn results(
    State(app): State<AppState>,
    Path(id): Path<u64>,
    Query(q): Query<ResultsQuery>,
) -> ApiResult<AttackResults> {
    let (after, limit) = (q.after_n.unwrap_or(0), q.limit.unwrap_or(1000));
    Ok(Json(
        actions::intruder_results(&app, id, after, limit).await?,
    ))
}

async fn pause(State(app): State<AppState>, Path(id): Path<u64>) -> ApiResult<Attack> {
    Ok(Json(actions::intruder_pause(&app, id).await?))
}

async fn resume(State(app): State<AppState>, Path(id): Path<u64>) -> ApiResult<Attack> {
    Ok(Json(actions::intruder_resume(&app, id).await?))
}

async fn stop(State(app): State<AppState>, Path(id): Path<u64>) -> ApiResult<Attack> {
    Ok(Json(actions::intruder_stop(&app, id).await?))
}

async fn remove(State(app): State<AppState>, Path(id): Path<u64>) -> ApiResult<Value> {
    actions::intruder_delete(&app, id).await?;
    Ok(Json(json!({ "ok": true })))
}

async fn lab_start(State(app): State<AppState>) -> ApiResult<lab::Ports> {
    // Says what to install, so it is shown as it is.
    if let Err(e) = lab::check_node("node").await {
        return Err(ApiError(StatusCode::CONFLICT, format!("{e:#}")));
    }
    Ok(Json(lab::ensure(&app, lab::PORTS).await?))
}

#[derive(Deserialize, Default)]
struct Launch {
    url: Option<String>,
}

async fn launch(State(app): State<AppState>, body: axum::body::Bytes) -> ApiResult<Value> {
    let launch: Launch = if body.is_empty() {
        Launch::default()
    } else {
        serde_json::from_slice(&body).map_err(|e| ApiError::bad(e.to_string()))?
    };
    let pid = browser::launch(&app, launch.url.as_deref()).await?;
    Ok(Json(json!({ "ok": true, "pid": pid })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_internal_error_is_not_spelled_out() {
        let e = anyhow::anyhow!("disk I/O error").context("writing /home/me/.local/x.db");
        let ApiError(status, text) = ActionError::from(e).into();
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
        assert!(!text.contains("/home") && !text.contains("disk"), "{text}");
        let ApiError(status, text) = ActionError::Conflict("already done".into()).into();
        assert_eq!(
            (status, text.as_str()),
            (StatusCode::CONFLICT, "already done")
        );
    }
}
