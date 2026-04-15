/// Log viewing API routes.
use axum::routing::get;
use axum::{Json, Router};

use crate::AppState;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/deployments", get(deployment_logs))
}

async fn deployment_logs(
    axum::extract::State(state): axum::extract::State<AppState>,
) -> Result<Json<serde_json::Value>, alfred_web::error::AppError> {
    let deployments: Vec<crate::db::deploy_models::Deployment> = sqlx::query_as(
        "SELECT * FROM deployments ORDER BY created_at DESC LIMIT 20"
    )
    .fetch_all(&state.db)
    .await
    .map_err(|e| alfred_web::error::AppError::internal(e.to_string()))?;

    let value = serde_json::to_value(&deployments)
        .map_err(|e| alfred_web::error::AppError::internal(format!("Failed to serialize deployments: {e}")))?;
    Ok(Json(value))
}
