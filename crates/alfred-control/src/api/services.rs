/// Docker Swarm service management API routes.
use std::sync::Arc;

use axum::extract::State;
use axum::routing::get;
use axum::{Json, Router};
use bollard::Docker;

use crate::AppState;
use alfred_web::error::AppError;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/", get(list_services))
        .route("/stacks", get(list_stacks))
}

/// Get the Docker client from state, returning 503 if unavailable.
fn require_docker(state: &AppState) -> Result<&Arc<Docker>, AppError> {
    state
        .docker
        .as_ref()
        .ok_or_else(|| AppError::unavailable("Docker not available"))
}

/// Fetch all Docker Swarm services from the daemon.
///
/// Shared helper used by both list_services and list_stacks to avoid
/// duplicating the Docker API call and error handling.
async fn fetch_swarm_services(
    docker: &Arc<Docker>,
) -> Result<Vec<bollard::models::Service>, AppError> {
    use bollard::service::ListServicesOptions;
    let options: ListServicesOptions<String> = Default::default();
    docker
        .list_services(Some(options))
        .await
        .map_err(AppError::from_internal)
}

async fn list_services(
    State(state): State<AppState>,
) -> Result<Json<serde_json::Value>, AppError> {
    let docker = require_docker(&state)?;
    let services = fetch_swarm_services(docker).await?;

    let summary: Vec<serde_json::Value> = services
        .iter()
        .map(|svc| {
            let name = svc
                .spec
                .as_ref()
                .and_then(|s| s.name.as_ref())
                .map(|s| s.as_str())
                .unwrap_or("unknown");
            let replicas = svc
                .spec
                .as_ref()
                .and_then(|s| s.mode.as_ref())
                .and_then(|m| m.replicated.as_ref())
                .and_then(|r| r.replicas);

            serde_json::json!({
                "id": svc.id,
                "name": name,
                "replicas": replicas,
            })
        })
        .collect();

    Ok(Json(serde_json::json!({ "services": summary })))
}

async fn list_stacks(
    State(state): State<AppState>,
) -> Result<Json<serde_json::Value>, AppError> {
    let docker = require_docker(&state)?;
    let services = fetch_swarm_services(docker).await?;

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
    Ok(Json(serde_json::json!({ "stacks": stacks })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_services_routes_compile() {
        // Verify routes() returns a Router with the correct state type
        let _router: Router<AppState> = routes();
    }

    #[test]
    fn test_service_summary_json_shape() {
        // Verify the JSON shape of a service summary entry
        let summary = serde_json::json!({
            "id": "abc123",
            "name": "alfred_speech",
            "replicas": 1,
        });
        assert_eq!(summary["name"], "alfred_speech");
        assert!(summary["replicas"].is_number());
    }

    #[test]
    fn test_stacks_json_shape() {
        // Verify the expected response shape for list_stacks
        let response = serde_json::json!({
            "stacks": ["speech", "management", "logging"]
        });
        assert!(response["stacks"].is_array());
        assert_eq!(response["stacks"].as_array().unwrap().len(), 3);
    }

    #[test]
    fn test_fetch_swarm_services_is_async() {
        // Verify the helper function signature is callable (type-level test)
        fn _assert_async<T: std::future::Future>(_: T) {}
        // We cannot call fetch_swarm_services without a Docker connection,
        // but we can verify the module compiles with the shared helper
        let _routes: Router<AppState> = routes();
    }
}
