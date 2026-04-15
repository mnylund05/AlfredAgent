/// Docker Swarm API routes.
///
/// Ported from `alfred-deploy-manager/backend/app/api/swarm.py`.
use axum::routing::get;
use axum::{Json, Router};

use crate::AppState;
use alfred_web::error::AppError;

/// Check if Docker Swarm is active from system info.
fn is_swarm_active(info: &bollard::models::SystemInfo) -> bool {
    info.swarm
        .as_ref()
        .and_then(|s| s.local_node_state.as_ref())
        .map(|s| format!("{s:?}") == "ACTIVE")
        .unwrap_or(false)
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/info", get(swarm_info))
        .route("/status", get(swarm_status))
        .route("/nodes", get(list_swarm_nodes))
        .route("/services", get(list_services))
        .route("/stacks", get(list_stacks))
        .route("/networks", get(list_networks))
}

async fn swarm_info(
    axum::extract::State(state): axum::extract::State<AppState>,
) -> Result<Json<serde_json::Value>, AppError> {
    let info = state.swarm.get_swarm_info().await?;
    let active = is_swarm_active(&info);

    Ok(Json(serde_json::json!({
        "swarm_active": active,
        "node_id": info.swarm.as_ref().and_then(|s| s.node_id.as_ref()),
        "nodes": info.swarm.as_ref().and_then(|s| s.nodes),
        "managers": info.swarm.as_ref().and_then(|s| s.managers),
    })))
}

async fn swarm_status(
    axum::extract::State(state): axum::extract::State<AppState>,
) -> Result<Json<serde_json::Value>, AppError> {
    let info = state.swarm.get_swarm_info().await?;
    let active = is_swarm_active(&info);

    Ok(Json(serde_json::json!({"active": active})))
}

async fn list_swarm_nodes(
    axum::extract::State(state): axum::extract::State<AppState>,
) -> Result<Json<serde_json::Value>, AppError> {
    // bollard 0.18 doesn't expose Docker Swarm node listing directly.
    // Return swarm membership info from system info instead.
    let info = state.swarm.get_swarm_info().await?;

    let node_count = info.swarm.as_ref().and_then(|s| s.nodes).unwrap_or(0);
    let manager_count = info.swarm.as_ref().and_then(|s| s.managers).unwrap_or(0);

    Ok(Json(serde_json::json!({
        "total_nodes": node_count,
        "managers": manager_count,
        "workers": node_count - manager_count,
    })))
}

async fn list_services(
    axum::extract::State(state): axum::extract::State<AppState>,
) -> Result<Json<serde_json::Value>, AppError> {
    let services = state.swarm.list_services().await?;

    let value = serde_json::to_value(&services)
        .map_err(|e| AppError::internal(format!("Failed to serialize services: {e}")))?;
    Ok(Json(value))
}

async fn list_stacks(
    axum::extract::State(state): axum::extract::State<AppState>,
) -> Result<Json<serde_json::Value>, AppError> {
    // Docker doesn't have a native "list stacks" API.
    // Stacks are identified by the com.docker.stack.namespace label on services.
    let services = state.swarm.list_services().await?;

    let mut stacks = std::collections::HashSet::new();
    for svc in &services {
        if let Some(ref spec) = svc.spec {
            if let Some(ref labels) = spec.labels {
                if let Some(stack) = labels.get("com.docker.stack.namespace") {
                    stacks.insert(stack.clone());
                }
            }
        }
    }

    let stacks: Vec<String> = stacks.into_iter().collect();
    Ok(Json(serde_json::json!({"stacks": stacks})))
}

async fn list_networks(
    axum::extract::State(state): axum::extract::State<AppState>,
) -> Result<Json<serde_json::Value>, AppError> {
    use bollard::network::ListNetworksOptions;
    let docker = state.swarm.docker()?;
    let options: ListNetworksOptions<String> = Default::default();
    let networks = docker
        .list_networks(Some(options))
        .await
        .map_err(AppError::from_internal)?;

    let value = serde_json::to_value(&networks)
        .map_err(|e| AppError::internal(format!("Failed to serialize networks: {e}")))?;
    Ok(Json(value))
}
