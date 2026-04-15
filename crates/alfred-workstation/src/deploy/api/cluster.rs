/// Cluster management API routes.
///
/// Ported from `alfred-deploy-manager/backend/app/api/cluster.py`.
use axum::extract::{Path, State};
use axum::routing::{get, post};
use axum::{Json, Router};

use crate::db::deploy_models::{CreateNode, Node, UpdateNode};
use crate::AppState;
use alfred_web::error::AppError;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/status", get(cluster_status))
        .route("/nodes", get(list_nodes).post(create_node))
        .route(
            "/nodes/{hostname}",
            get(get_node).patch(update_node).delete(delete_node),
        )
        .route("/nodes/{hostname}/check", post(check_node))
        .route("/nodes/{hostname}/ping", post(ping_node))
        .route("/nodes/{hostname}/ssh-test", post(ssh_test))
        // run_command endpoint removed (C1: was an unauthenticated RCE vector)
        .route("/health-check", post(health_check_all))
        .route("/initialize", post(initialize_cluster))
}

async fn cluster_status(
    State(state): State<AppState>,
) -> Result<Json<serde_json::Value>, AppError> {
    let nodes: Vec<Node> = sqlx::query_as("SELECT * FROM nodes ORDER BY hostname")
        .fetch_all(&state.db)
        .await
        .map_err(AppError::from_internal)?;

    let total = nodes.len();
    let online = nodes.iter().filter(|n| n.is_reachable).count();

    Ok(Json(serde_json::json!({
        "total_nodes": total,
        "online_nodes": online,
        "offline_nodes": total - online,
        "nodes": nodes,
    })))
}

async fn list_nodes(State(state): State<AppState>) -> Result<Json<Vec<Node>>, AppError> {
    let nodes: Vec<Node> = sqlx::query_as("SELECT * FROM nodes ORDER BY hostname")
        .fetch_all(&state.db)
        .await
        .map_err(AppError::from_internal)?;
    Ok(Json(nodes))
}

async fn get_node(
    State(state): State<AppState>,
    Path(hostname): Path<String>,
) -> Result<Json<Node>, AppError> {
    let node: Node = sqlx::query_as("SELECT * FROM nodes WHERE hostname = ?")
        .bind(&hostname)
        .fetch_optional(&state.db)
        .await
        .map_err(AppError::from_internal)?
        .ok_or_else(|| AppError::not_found(format!("Node not found: {hostname}")))?;
    Ok(Json(node))
}

async fn create_node(
    State(state): State<AppState>,
    Json(input): Json<CreateNode>,
) -> Result<Json<Node>, AppError> {
    input
        .validate()
        .map_err(AppError::bad_request)?;

    sqlx::query(
        "INSERT INTO nodes (hostname, ip_address, mac_address, role, hardware_type, has_hailo, has_audio_hw, has_nvme, ssh_user, ssh_port)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)"
    )
    .bind(&input.hostname)
    .bind(&input.ip_address)
    .bind(&input.mac_address)
    .bind(&input.role)
    .bind(&input.hardware_type)
    .bind(input.has_hailo)
    .bind(input.has_audio_hw)
    .bind(input.has_nvme)
    .bind(&input.ssh_user)
    .bind(input.ssh_port)
    .execute(&state.db)
    .await
    .map_err(AppError::from_internal)?;

    let node: Node = sqlx::query_as("SELECT * FROM nodes WHERE hostname = ?")
        .bind(&input.hostname)
        .fetch_one(&state.db)
        .await
        .map_err(AppError::from_internal)?;

    Ok(Json(node))
}

async fn update_node(
    State(state): State<AppState>,
    Path(hostname): Path<String>,
    Json(input): Json<UpdateNode>,
) -> Result<Json<Node>, AppError> {
    // Validate ssh_port range if provided
    if let Some(port) = input.ssh_port {
        if !(1..=65535).contains(&port) {
            return Err(AppError::bad_request(format!(
                "ssh_port must be between 1 and 65535, got {port}"
            )));
        }
    }

    // SAFETY: All column names in the `updates` vec below are hardcoded string
    // literals (never derived from user input). Only the values are bound via `?`.
    // The `format!()` merely joins these static column assignments with commas.
    let mut updates = Vec::new();
    let mut binds: Vec<String> = Vec::new();

    if let Some(ref v) = input.role {
        updates.push("role = ?");
        binds.push(v.clone());
    }
    if let Some(ref v) = input.hardware_type {
        updates.push("hardware_type = ?");
        binds.push(v.clone());
    }
    if let Some(ref v) = input.ssh_user {
        updates.push("ssh_user = ?");
        binds.push(v.clone());
    }
    if let Some(port) = input.ssh_port {
        updates.push("ssh_port = ?");
        binds.push(port.to_string());
    }
    if let Some(ref v) = input.mac_address {
        updates.push("mac_address = ?");
        binds.push(v.clone());
    }
    if let Some(ref v) = input.swarm_status {
        updates.push("swarm_status = ?");
        binds.push(v.clone());
    }

    // Wrap UPDATE + SELECT in a transaction to prevent TOCTOU inconsistency
    let mut tx = state.db.begin().await.map_err(AppError::from_internal)?;

    if !updates.is_empty() {
        updates.push("updated_at = datetime('now')");
        let sql = format!("UPDATE nodes SET {} WHERE hostname = ?", updates.join(", "));
        let mut query = sqlx::query(&sql);
        for b in &binds {
            query = query.bind(b);
        }
        query = query.bind(&hostname);
        query
            .execute(&mut *tx)
            .await
            .map_err(AppError::from_internal)?;
    }

    let node: Node = sqlx::query_as("SELECT * FROM nodes WHERE hostname = ?")
        .bind(&hostname)
        .fetch_one(&mut *tx)
        .await
        .map_err(AppError::from_internal)?;

    tx.commit().await.map_err(AppError::from_internal)?;

    Ok(Json(node))
}

async fn delete_node(
    State(state): State<AppState>,
    Path(hostname): Path<String>,
) -> Result<Json<serde_json::Value>, AppError> {
    sqlx::query("DELETE FROM nodes WHERE hostname = ?")
        .bind(&hostname)
        .execute(&state.db)
        .await
        .map_err(AppError::from_internal)?;
    Ok(Json(serde_json::json!({"deleted": hostname})))
}

async fn check_node(
    State(state): State<AppState>,
    Path(hostname): Path<String>,
) -> Result<Json<serde_json::Value>, AppError> {
    let node: Node = sqlx::query_as("SELECT * FROM nodes WHERE hostname = ?")
        .bind(&hostname)
        .fetch_optional(&state.db)
        .await
        .map_err(AppError::from_internal)?
        .ok_or_else(|| AppError::not_found(format!("Node not found: {hostname}")))?;

    let reachable = state
        .ssh
        .test_connection(&hostname, &node.ip_address)
        .await
        .unwrap_or(false);

    sqlx::query(
        "UPDATE nodes SET is_reachable = ?, ssh_verified = ?,
         last_seen = CASE WHEN ? THEN datetime('now') ELSE last_seen END,
         updated_at = datetime('now') WHERE hostname = ?"
    )
    .bind(reachable)
    .bind(reachable)
    .bind(reachable)
    .bind(&hostname)
    .execute(&state.db)
    .await
    .map_err(AppError::from_internal)?;

    Ok(Json(serde_json::json!({
        "hostname": hostname,
        "reachable": reachable,
    })))
}

async fn ping_node(
    State(state): State<AppState>,
    Path(hostname): Path<String>,
) -> Result<Json<serde_json::Value>, AppError> {
    let node: Node = sqlx::query_as("SELECT * FROM nodes WHERE hostname = ?")
        .bind(&hostname)
        .fetch_optional(&state.db)
        .await
        .map_err(AppError::from_internal)?
        .ok_or_else(|| AppError::not_found(format!("Node not found: {hostname}")))?;

    let reachable = state.ssh.ping(&node.ip_address).await;

    Ok(Json(serde_json::json!({
        "hostname": hostname,
        "reachable": reachable,
    })))
}

async fn ssh_test(
    State(state): State<AppState>,
    Path(hostname): Path<String>,
) -> Result<Json<serde_json::Value>, AppError> {
    let node: Node = sqlx::query_as("SELECT * FROM nodes WHERE hostname = ?")
        .bind(&hostname)
        .fetch_optional(&state.db)
        .await
        .map_err(AppError::from_internal)?
        .ok_or_else(|| AppError::not_found(format!("Node not found: {hostname}")))?;

    let ok = state
        .ssh
        .test_connection(&hostname, &node.ip_address)
        .await
        .unwrap_or(false);

    Ok(Json(serde_json::json!({
        "hostname": hostname,
        "ssh_ok": ok,
    })))
}

async fn health_check_all(
    State(state): State<AppState>,
) -> Result<Json<serde_json::Value>, AppError> {
    let nodes: Vec<Node> = sqlx::query_as("SELECT * FROM nodes")
        .fetch_all(&state.db)
        .await
        .map_err(AppError::from_internal)?;

    let mut results = Vec::new();
    for node in &nodes {
        let reachable = crate::deploy::core::nodes::check_node_health(
            &state.ssh,
            &node.hostname,
            &node.ip_address,
            &state.db,
        )
        .await
        .unwrap_or(false);

        results.push(serde_json::json!({
            "hostname": node.hostname,
            "reachable": reachable,
        }));
    }

    Ok(Json(serde_json::json!({ "results": results })))
}

async fn initialize_cluster(
    State(state): State<AppState>,
) -> Result<Json<serde_json::Value>, AppError> {
    crate::deploy::core::nodes::initialize_default_nodes(&state.db)
        .await
        .map_err(AppError::from_internal)?;
    Ok(Json(serde_json::json!({"status": "initialized"})))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_routes_compile() {
        // Verify routes() returns a Router without panicking
        let _router: Router<AppState> = routes();
    }
}
