//! Routes of the contract that phase 2 fills in: sender and repeater, intruder, browser
//! launch and (mounted by the router at `/mcp`) MCP. Replace these handlers one by one.

use axum::Router;
use axum::http::StatusCode;
use axum::routing::{any, delete, get, post};

use super::{ApiError, AppState};

pub async fn not_implemented() -> ApiError {
    ApiError(StatusCode::NOT_IMPLEMENTED, "not implemented yet".into())
}

pub fn api_routes() -> Router<AppState> {
    Router::new()
        .route("/send", post(not_implemented))
        .route("/repeater/tabs", get(not_implemented).put(not_implemented))
        .route(
            "/intruder/attacks",
            get(not_implemented).post(not_implemented),
        )
        .route("/intruder/attacks/{id}", delete(not_implemented))
        .route("/intruder/attacks/{id}/{action}", any(not_implemented))
        .route("/browser/launch", post(not_implemented))
}
