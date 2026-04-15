/// Settings API routes.
use axum::routing::get;
use axum::{Json, Router};

use crate::AppState;

pub fn routes() -> Router<AppState> {
    Router::new().route("/", get(get_settings))
}

async fn get_settings(
    axum::extract::State(state): axum::extract::State<AppState>,
) -> Json<serde_json::Value> {
    Json(serde_json::json!({
        "app_name": "Alfred Workstation",
        "app_version": env!("CARGO_PKG_VERSION"),
        "dry_run": state.dry_run,
    }))
}
