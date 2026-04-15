/// Deployments API routes.
///
/// Ported from `alfred-deploy-manager/backend/app/api/deployments.py`.
use axum::extract::{Path, Query, State};
use axum::routing::{get, post};
use axum::{Json, Router};

use crate::db::deploy_models::{
    Deployment, PhaseExecution, StartDeploymentRequest, StartPhaseRequest,
};
use crate::deploy::core::phase_definitions;
use crate::AppState;
use alfred_web::error::AppError;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/phases", get(list_phases))
        .route("/phases/order", get(execution_order))
        .route("/active", get(active_deployment))
        .route("/validate", post(validate_deployment))
        .route("/", get(list_deployments).post(start_deployment))
        .route("/phase", post(start_phase))
        .route("/{deployment_id}", get(get_deployment))
        .route("/{deployment_id}/status", get(deployment_status))
        .route("/{deployment_id}/cancel", post(cancel_deployment))
        .route("/{deployment_id}/retry", post(retry_deployment))
        .route(
            "/{deployment_id}/logs/{phase}/{node}",
            get(phase_logs),
        )
}

async fn list_phases() -> Result<Json<serde_json::Value>, AppError> {
    let phases = phase_definitions::get_all_phases();
    let value = serde_json::to_value(phases)
        .map_err(|e| AppError::internal(format!("Failed to serialize phases: {e}")))?;
    Ok(Json(value))
}

async fn execution_order() -> Result<Json<serde_json::Value>, AppError> {
    let order = phase_definitions::get_execution_order();
    let mut levels: Vec<serde_json::Value> = Vec::with_capacity(order.len());
    for (i, phases) in order.iter().enumerate() {
        let mut phase_info: Vec<serde_json::Value> = Vec::new();
        for &p in phases {
            if let Some(phase) = phase_definitions::get_phase(p) {
                let value = serde_json::to_value(phase).map_err(|e| {
                    AppError::internal(format!("Failed to serialize phase {p}: {e}"))
                })?;
                phase_info.push(value);
            }
        }
        levels.push(serde_json::json!({
            "level": i + 1,
            "can_run_parallel": phases.len() > 1,
            "phases": phase_info,
        }));
    }
    Ok(Json(serde_json::json!(levels)))
}

async fn active_deployment(
    State(state): State<AppState>,
) -> Result<Json<serde_json::Value>, AppError> {
    let active: Option<Deployment> = sqlx::query_as(
        "SELECT * FROM deployments WHERE status IN ('PENDING', 'RUNNING') ORDER BY created_at DESC LIMIT 1"
    )
    .fetch_optional(&state.db)
    .await
    .map_err(AppError::from_internal)?;

    match active {
        Some(dep) => Ok(Json(serde_json::json!({
            "status": "active",
            "deployment_id": dep.id,
            "name": dep.name,
            "progress_percent": dep.progress_percent(),
        }))),
        None => Ok(Json(serde_json::json!({"status": "idle"}))),
    }
}

async fn validate_deployment(
    Json(input): Json<StartDeploymentRequest>,
) -> Json<serde_json::Value> {
    let mut warnings: Vec<String> = Vec::new();
    let mut errors: Vec<String> = Vec::new();

    if let Some(ref phases) = input.phases {
        for &p in phases {
            if phase_definitions::get_phase(p).is_none() {
                errors.push(format!("Unknown phase: {p}"));
            }
        }

        // R1: Phase 2 must include alfred-mgmt
        if phases.contains(&2) {
            if let Some(ref overrides) = input.node_overrides {
                if let Some(nodes) = overrides.get(&2) {
                    if !nodes.contains(&"alfred-mgmt".to_string()) {
                        errors.push("Phase 2 must include alfred-mgmt".into());
                    }
                }
            }
        }

        // R2: Phase 10 must include alfred-mgmt
        if phases.contains(&10) {
            if let Some(ref overrides) = input.node_overrides {
                if let Some(nodes) = overrides.get(&10) {
                    if !nodes.contains(&"alfred-mgmt".to_string()) {
                        errors.push("Phase 10 must include alfred-mgmt".into());
                    }
                }
            }
        }

        // DAG dependency warnings: 1 → 2 → 3-7 → 8-9 → 10 → 11-13 → 14 → 15
        // Phases 3-7 and 9 depend on Phase 2 (swarm join token)
        let worker_phases: Vec<i32> = (3..=7).chain(std::iter::once(9)).collect();
        if worker_phases.iter().any(|p| phases.contains(p)) && !phases.contains(&2) {
            warnings.push("Phases 3-7 and 9 depend on Phase 2 (swarm join token). Consider including Phase 2.".into());
        }

        // Phase 10 (stack deploy) depends on worker join phases
        if phases.contains(&10) && !phases.iter().any(|p| (3..=7).contains(p)) {
            warnings.push("Phase 10 (stack deploy) depends on worker join phases (3-7). Consider including them.".into());
        }

        // Phase 14 (memory deploy) depends on phases 11-13 (memory prep)
        if phases.contains(&14) && !(11..=13).all(|p| phases.contains(&p)) {
            warnings.push("Phase 14 (memory deploy) depends on phases 11-13 (memory prep). Consider including them.".into());
        }
    }

    Json(serde_json::json!({
        "valid": errors.is_empty(),
        "warnings": warnings,
        "errors": errors,
    }))
}

async fn start_deployment(
    State(state): State<AppState>,
    Json(input): Json<StartDeploymentRequest>,
) -> Result<Json<Deployment>, AppError> {
    let deployment = state
        .orchestrator
        .start_full_deployment(
            input.name,
            input.phases,
            input.description,
            input.node_overrides,
            None,
        )
        .await
        .map_err(AppError::from_internal)?;

    Ok(Json(deployment))
}

async fn start_phase(
    State(state): State<AppState>,
    Json(input): Json<StartPhaseRequest>,
) -> Result<Json<Deployment>, AppError> {
    let deployment = state
        .orchestrator
        .start_phase_deployment(input.phase_number, input.node_hostname, None)
        .await
        .map_err(AppError::from_internal)?;

    Ok(Json(deployment))
}

#[derive(serde::Deserialize)]
struct ListParams {
    limit: Option<i32>,
    offset: Option<i32>,
    status: Option<String>,
}

async fn list_deployments(
    State(state): State<AppState>,
    Query(params): Query<ListParams>,
) -> Result<Json<Vec<Deployment>>, AppError> {
    let limit = params.limit.unwrap_or(20);
    let offset = params.offset.unwrap_or(0);

    let deployments: Vec<Deployment> = if let Some(status) = params.status {
        sqlx::query_as(
            "SELECT * FROM deployments WHERE status = ? ORDER BY created_at DESC LIMIT ? OFFSET ?"
        )
        .bind(&status)
        .bind(limit)
        .bind(offset)
        .fetch_all(&state.db)
        .await
        .map_err(AppError::from_internal)?
    } else {
        sqlx::query_as(
            "SELECT * FROM deployments ORDER BY created_at DESC LIMIT ? OFFSET ?"
        )
        .bind(limit)
        .bind(offset)
        .fetch_all(&state.db)
        .await
        .map_err(AppError::from_internal)?
    };

    Ok(Json(deployments))
}

async fn get_deployment(
    State(state): State<AppState>,
    Path(deployment_id): Path<String>,
) -> Result<Json<serde_json::Value>, AppError> {
    let deployment: Deployment = sqlx::query_as("SELECT * FROM deployments WHERE id = ?")
        .bind(&deployment_id)
        .fetch_optional(&state.db)
        .await
        .map_err(AppError::from_internal)?
        .ok_or_else(|| AppError::not_found("Deployment not found"))?;

    let phases: Vec<PhaseExecution> =
        sqlx::query_as("SELECT * FROM phase_executions WHERE deployment_id = ? ORDER BY phase_number, node_hostname")
            .bind(&deployment_id)
            .fetch_all(&state.db)
            .await
            .map_err(AppError::from_internal)?;

    Ok(Json(serde_json::json!({
        "deployment": deployment,
        "phase_executions": phases,
    })))
}

async fn deployment_status(
    State(state): State<AppState>,
    Path(deployment_id): Path<String>,
) -> Result<Json<serde_json::Value>, AppError> {
    let deployment: Deployment = sqlx::query_as("SELECT * FROM deployments WHERE id = ?")
        .bind(&deployment_id)
        .fetch_optional(&state.db)
        .await
        .map_err(AppError::from_internal)?
        .ok_or_else(|| AppError::not_found("Deployment not found"))?;

    let phases: Vec<PhaseExecution> =
        sqlx::query_as("SELECT * FROM phase_executions WHERE deployment_id = ?")
            .bind(&deployment_id)
            .fetch_all(&state.db)
            .await
            .map_err(AppError::from_internal)?;

    // Group by phase number and node
    let mut phase_map = serde_json::Map::new();
    for pe in &phases {
        let phase_key = pe.phase_number.to_string();
        let entry = phase_map
            .entry(&phase_key)
            .or_insert_with(|| serde_json::json!({"nodes": {}}));
        if let Some(nodes) = entry.get_mut("nodes") {
            if let Some(nodes_obj) = nodes.as_object_mut() {
                nodes_obj.insert(
                    pe.node_hostname.clone(),
                    serde_json::json!({
                        "status": pe.status,
                        "progress_percent": pe.progress_percent,
                        "current_step": pe.current_step,
                        "exit_code": pe.exit_code,
                    }),
                );
            }
        }
    }

    Ok(Json(serde_json::json!({
        "status": deployment.status,
        "progress_percent": deployment.progress_percent(),
        "phases": phase_map,
    })))
}

async fn cancel_deployment(
    State(state): State<AppState>,
    Path(deployment_id): Path<String>,
) -> Result<Json<serde_json::Value>, AppError> {
    state
        .orchestrator
        .cancel_deployment(&deployment_id)
        .await
        .map_err(AppError::from_internal)?;

    Ok(Json(serde_json::json!({
        "status": "cancelled",
        "deployment_id": deployment_id,
    })))
}

async fn retry_deployment(
    State(state): State<AppState>,
    Path(deployment_id): Path<String>,
) -> Result<Json<Deployment>, AppError> {
    // Get original deployment config
    let original: Deployment = sqlx::query_as("SELECT * FROM deployments WHERE id = ?")
        .bind(&deployment_id)
        .fetch_optional(&state.db)
        .await
        .map_err(AppError::from_internal)?
        .ok_or_else(|| AppError::not_found("Deployment not found"))?;

    let config: serde_json::Value = original
        .configuration
        .as_deref()
        .and_then(|c| serde_json::from_str(c).ok())
        .unwrap_or_default();

    let phases: Option<Vec<i32>> = config
        .get("phases")
        .and_then(|v| serde_json::from_value(v.clone()).ok());

    let node_overrides: Option<std::collections::HashMap<i32, Vec<String>>> = config
        .get("node_overrides")
        .and_then(|v| serde_json::from_value(v.clone()).ok());

    let deployment = state
        .orchestrator
        .start_full_deployment(
            original.name,
            phases,
            Some(format!("Retry of {deployment_id}")),
            node_overrides,
            None,
        )
        .await
        .map_err(AppError::from_internal)?;

    Ok(Json(deployment))
}

async fn phase_logs(
    State(state): State<AppState>,
    Path((deployment_id, phase, node)): Path<(String, i32, String)>,
) -> Result<Json<serde_json::Value>, AppError> {
    let exec: PhaseExecution = sqlx::query_as(
        "SELECT * FROM phase_executions WHERE deployment_id = ? AND phase_number = ? AND node_hostname = ?"
    )
    .bind(&deployment_id)
    .bind(phase)
    .bind(&node)
    .fetch_optional(&state.db)
    .await
    .map_err(AppError::from_internal)?
    .ok_or_else(|| AppError::not_found("Phase execution not found"))?;

    Ok(Json(serde_json::json!({
        "stdout": exec.output_log,
        "stderr": exec.error_log,
        "exit_code": exec.exit_code,
    })))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::deploy_models::StartDeploymentRequest;

    #[test]
    fn test_routes_compile() {
        // Verify routes() returns a Router without panicking
        let _router: Router<AppState> = routes();
    }

    /// Helper: run the validate_deployment logic inline (same logic as the handler).
    fn run_validation(input: &StartDeploymentRequest) -> (bool, Vec<String>, Vec<String>) {
        let mut warnings: Vec<String> = Vec::new();
        let mut errors: Vec<String> = Vec::new();

        if let Some(ref phases) = input.phases {
            for &p in phases {
                if phase_definitions::get_phase(p).is_none() {
                    errors.push(format!("Unknown phase: {p}"));
                }
            }

            if phases.contains(&2) {
                if let Some(ref overrides) = input.node_overrides {
                    if let Some(nodes) = overrides.get(&2) {
                        if !nodes.contains(&"alfred-mgmt".to_string()) {
                            errors.push("Phase 2 must include alfred-mgmt".into());
                        }
                    }
                }
            }

            if phases.contains(&10) {
                if let Some(ref overrides) = input.node_overrides {
                    if let Some(nodes) = overrides.get(&10) {
                        if !nodes.contains(&"alfred-mgmt".to_string()) {
                            errors.push("Phase 10 must include alfred-mgmt".into());
                        }
                    }
                }
            }

            // DAG dependency warnings
            let worker_phases: Vec<i32> = (3..=7).chain(std::iter::once(9)).collect();
            if worker_phases.iter().any(|p| phases.contains(p)) && !phases.contains(&2) {
                warnings.push("Phases 3-7 and 9 depend on Phase 2 (swarm join token). Consider including Phase 2.".into());
            }
            if phases.contains(&10) && !phases.iter().any(|p| (3..=7).contains(p)) {
                warnings.push("Phase 10 (stack deploy) depends on worker join phases (3-7). Consider including them.".into());
            }
            if phases.contains(&14) && !(11..=13).all(|p| phases.contains(&p)) {
                warnings.push("Phase 14 (memory deploy) depends on phases 11-13 (memory prep). Consider including them.".into());
            }
        }

        (errors.is_empty(), errors, warnings)
    }

    #[test]
    fn test_validate_deployment_valid_phases() {
        let input = StartDeploymentRequest {
            name: Some("test".into()),
            phases: Some(vec![1, 2, 3]),
            description: None,
            node_overrides: None,
        };
        let (valid, errors, _warnings) = run_validation(&input);
        assert!(valid, "Valid phases should pass: {:?}", errors);
    }

    #[test]
    fn test_validate_deployment_unknown_phase() {
        let input = StartDeploymentRequest {
            name: None,
            phases: Some(vec![1, 99]),
            description: None,
            node_overrides: None,
        };
        let (valid, errors, _warnings) = run_validation(&input);
        assert!(!valid);
        assert!(
            errors.iter().any(|e| e.contains("Unknown phase: 99")),
            "Should report unknown phase 99, got: {:?}",
            errors
        );
    }

    #[test]
    fn test_validate_deployment_phase2_requires_mgmt() {
        let mut overrides = std::collections::HashMap::new();
        overrides.insert(2, vec!["alfred-speech".to_string()]);

        let input = StartDeploymentRequest {
            name: None,
            phases: Some(vec![2]),
            description: None,
            node_overrides: Some(overrides),
        };
        let (valid, errors, _warnings) = run_validation(&input);
        assert!(!valid);
        assert!(
            errors.iter().any(|e| e.contains("Phase 2 must include alfred-mgmt")),
            "Should require alfred-mgmt for phase 2, got: {:?}",
            errors
        );
    }

    #[test]
    fn test_validate_deployment_phase10_requires_mgmt() {
        let mut overrides = std::collections::HashMap::new();
        overrides.insert(10, vec!["alfred-db".to_string()]);

        let input = StartDeploymentRequest {
            name: None,
            phases: Some(vec![10]),
            description: None,
            node_overrides: Some(overrides),
        };
        let (valid, errors, _warnings) = run_validation(&input);
        assert!(!valid);
        assert!(
            errors.iter().any(|e| e.contains("Phase 10 must include alfred-mgmt")),
            "Should require alfred-mgmt for phase 10, got: {:?}",
            errors
        );
    }

    #[test]
    fn test_validate_deployment_phase2_with_mgmt_passes() {
        let mut overrides = std::collections::HashMap::new();
        overrides.insert(2, vec!["alfred-mgmt".to_string()]);

        let input = StartDeploymentRequest {
            name: None,
            phases: Some(vec![2]),
            description: None,
            node_overrides: Some(overrides),
        };
        let (valid, _, _) = run_validation(&input);
        assert!(valid);
    }

    #[test]
    fn test_validate_deployment_no_phases() {
        let input = StartDeploymentRequest {
            name: None,
            phases: None,
            description: None,
            node_overrides: None,
        };
        let (valid, errors, _warnings) = run_validation(&input);
        assert!(valid, "No phases specified should be valid: {:?}", errors);
    }

    #[test]
    fn test_validate_deployment_empty_phases() {
        let input = StartDeploymentRequest {
            name: None,
            phases: Some(vec![]),
            description: None,
            node_overrides: None,
        };
        let (valid, _, _) = run_validation(&input);
        assert!(valid);
    }

    #[test]
    fn test_validate_warns_phases_3_7_without_phase_2() {
        let input = StartDeploymentRequest {
            name: None,
            phases: Some(vec![3, 5, 7]),
            description: None,
            node_overrides: None,
        };
        let (valid, _errors, warnings) = run_validation(&input);
        assert!(valid, "Should be valid (warnings only, not errors)");
        assert!(
            warnings.iter().any(|w| w.contains("Phase 2")),
            "Should warn about missing Phase 2, got: {:?}",
            warnings
        );
    }

    #[test]
    fn test_validate_warns_phase_10_without_worker_phases() {
        let input = StartDeploymentRequest {
            name: None,
            phases: Some(vec![10]),
            description: None,
            node_overrides: None,
        };
        let (valid, _errors, warnings) = run_validation(&input);
        assert!(valid);
        assert!(
            warnings.iter().any(|w| w.contains("worker join phases")),
            "Should warn about missing worker phases, got: {:?}",
            warnings
        );
    }

    #[test]
    fn test_validate_warns_phase_14_without_memory_prep() {
        let input = StartDeploymentRequest {
            name: None,
            phases: Some(vec![14]),
            description: None,
            node_overrides: None,
        };
        let (valid, _errors, warnings) = run_validation(&input);
        assert!(valid);
        assert!(
            warnings.iter().any(|w| w.contains("phases 11-13")),
            "Should warn about missing memory prep phases, got: {:?}",
            warnings
        );
    }

    #[test]
    fn test_validate_full_deployment_no_warnings() {
        let input = StartDeploymentRequest {
            name: Some("full".into()),
            phases: Some((1..=15).collect()),
            description: None,
            node_overrides: None,
        };
        let (valid, errors, warnings) = run_validation(&input);
        assert!(valid, "Full deployment should be valid: {:?}", errors);
        assert!(warnings.is_empty(), "Full deployment should have no warnings: {:?}", warnings);
    }

    #[test]
    fn test_validate_deployment_multiple_errors() {
        let mut overrides = std::collections::HashMap::new();
        overrides.insert(2, vec!["alfred-speech".to_string()]);
        overrides.insert(10, vec!["alfred-db".to_string()]);

        let input = StartDeploymentRequest {
            name: None,
            phases: Some(vec![2, 10, 99]),
            description: None,
            node_overrides: Some(overrides),
        };
        let (valid, errors, _warnings) = run_validation(&input);
        assert!(!valid);
        assert!(errors.len() >= 3, "Should have at least 3 errors, got: {:?}", errors);
    }
}
