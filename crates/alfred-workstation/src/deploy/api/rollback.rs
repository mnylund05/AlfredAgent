/// Rollback API routes.
use axum::routing::get;
use axum::{Json, Router};

use crate::AppState;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/phases", get(list_rollback_phases))
        .route("/stacks", get(list_stack_names))
        .route("/history", get(rollback_history))
}

async fn list_rollback_phases() -> Json<serde_json::Value> {
    use crate::deploy::core::rollback::rollback_commands_for_phase;
    let phases: Vec<serde_json::Value> = (1..=15)
        .filter_map(|num| {
            let steps = rollback_commands_for_phase(num);
            if steps.is_empty() {
                None
            } else {
                Some(serde_json::json!({
                    "phase": num,
                    "steps": steps.len(),
                }))
            }
        })
        .collect();
    Json(serde_json::json!(phases))
}

async fn list_stack_names() -> Json<serde_json::Value> {
    Json(serde_json::json!(crate::deploy::core::rollback::STACK_NAMES))
}

async fn rollback_history(
    axum::extract::State(state): axum::extract::State<AppState>,
) -> Result<Json<serde_json::Value>, alfred_web::error::AppError> {
    let deployments: Vec<crate::db::deploy_models::Deployment> = sqlx::query_as(
        "SELECT * FROM deployments WHERE type = 'ROLLBACK' ORDER BY created_at DESC LIMIT 20"
    )
    .fetch_all(&state.db)
    .await
    .map_err(|e| alfred_web::error::AppError::internal(e.to_string()))?;

    let value = serde_json::to_value(&deployments)
        .map_err(|e| alfred_web::error::AppError::internal(format!("Failed to serialize deployments: {e}")))?;
    Ok(Json(value))
}
