/// Wake word model deployment API routes.
use axum::extract::State;
use axum::routing::get;
use axum::{Json, Router};

use crate::AppState;
use alfred_web::error::AppError;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/deploy/targets", get(deploy_targets))
        .route("/deploy/connectivity", get(connectivity))
        .route("/deployments", get(deployment_history))
}

async fn deploy_targets() -> Result<Json<serde_json::Value>, AppError> {
    let targets = crate::wakeword::core::deployer::get_deploy_targets();
    let value = serde_json::to_value(targets)
        .map_err(|e| AppError::internal(format!("Failed to serialize deploy targets: {e}")))?;
    Ok(Json(value))
}

async fn connectivity(
    State(state): State<AppState>,
) -> Result<Json<serde_json::Value>, AppError> {
    let targets = crate::wakeword::core::deployer::get_deploy_targets();
    let mut results = Vec::new();

    for target in &targets {
        let reachable = state
            .ssh
            .test_connection(&target.node_name, &target.node_ip)
            .await
            .unwrap_or(false);

        results.push(serde_json::json!({
            "node_name": target.node_name,
            "node_ip": target.node_ip,
            "reachable": reachable,
        }));
    }

    Ok(Json(serde_json::json!(results)))
}

async fn deployment_history(
    State(state): State<AppState>,
) -> Result<Json<serde_json::Value>, AppError> {
    let deployments: Vec<crate::db::wakeword_models::WwDeployment> =
        sqlx::query_as("SELECT * FROM ww_deployments ORDER BY deployed_at DESC LIMIT 50")
            .fetch_all(&state.db)
            .await
            .map_err(AppError::from_internal)?;

    let value = serde_json::to_value(deployments)
        .map_err(|e| AppError::internal(format!("Failed to serialize deployments: {e}")))?;
    Ok(Json(value))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_routes_compile() {
        // Smoke test: verify that the routes() function is accessible
        // and the router can be constructed.
        let _router = routes();
    }
}
