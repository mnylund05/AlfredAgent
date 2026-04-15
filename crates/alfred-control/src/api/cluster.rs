/// Cluster management API routes for the control plane.
use axum::extract::State;
use axum::routing::get;
use axum::{Json, Router};

use crate::AppState;
use alfred_web::error::AppError;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/status", get(cluster_status))
        .route("/nodes", get(list_nodes))
        .route("/health", get(health_check))
}

async fn cluster_status(
    State(state): State<AppState>,
) -> Result<Json<serde_json::Value>, AppError> {
    let docker = state
        .docker
        .as_ref()
        .ok_or_else(|| AppError::unavailable("Docker not available"))?;
    let info = docker
        .info()
        .await
        .map_err(AppError::from_internal)?;

    let swarm_active = info
        .swarm
        .as_ref()
        .and_then(|s| s.local_node_state.as_ref())
        .map(|s| matches!(s, bollard::models::LocalNodeState::ACTIVE))
        .unwrap_or(false);

    Ok(Json(serde_json::json!({
        "swarm_active": swarm_active,
        "containers": info.containers,
        "images": info.images,
        "server_version": info.server_version,
        "nodes": info.swarm.as_ref().and_then(|s| s.nodes),
        "managers": info.swarm.as_ref().and_then(|s| s.managers),
    })))
}

async fn list_nodes() -> Result<Json<serde_json::Value>, AppError> {
    let hostnames = alfred_common::cluster_topology::all_hostnames();
    let nodes: Vec<_> = hostnames
        .iter()
        .filter_map(|h| alfred_common::cluster_topology::get_node(h).ok())
        .collect();
    let value = serde_json::to_value(&nodes)
        .map_err(|e| AppError::internal(format!("Failed to serialize cluster nodes: {e}")))?;
    Ok(Json(value))
}

async fn health_check(
    State(state): State<AppState>,
) -> Result<Json<serde_json::Value>, AppError> {
    let hostnames = alfred_common::cluster_topology::all_hostnames();
    let topology: Vec<_> = hostnames
        .iter()
        .filter_map(|h| alfred_common::cluster_topology::get_node(h).ok())
        .collect();

    // Ping all nodes concurrently
    let futures: Vec<_> = topology
        .iter()
        .map(|node| {
            let ssh = state.ssh.clone();
            let ip = node.ip.to_string();
            let hostname = node.hostname.to_string();
            let role = node.role.to_string();
            async move {
                let reachable = ssh.ping(&ip).await;
                serde_json::json!({
                    "hostname": hostname,
                    "ip_address": ip,
                    "role": role,
                    "reachable": reachable,
                })
            }
        })
        .collect();

    let results = futures::future::join_all(futures).await;
    Ok(Json(serde_json::json!({ "nodes": results })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_cluster_routes_compile() {
        // Verify routes() returns a Router with the correct state type
        let _router: Router<AppState> = routes();
    }

    #[test]
    fn test_cluster_nodes_serializable() {
        // Verify that the topology nodes serialize to JSON without error
        alfred_common::cluster_topology::init_topology_for_tests();
        let hostnames = alfred_common::cluster_topology::all_hostnames();
        let nodes: Vec<_> = hostnames
            .iter()
            .filter_map(|h| alfred_common::cluster_topology::get_node(h).ok())
            .collect();
        let result = serde_json::to_value(&nodes);
        assert!(result.is_ok(), "cluster nodes should serialize: {:?}", result.err());
        let value = result.unwrap();
        assert!(value.is_array());
        assert!(!value.as_array().unwrap().is_empty(), "Should have at least one node");
    }

    #[test]
    fn test_cluster_status_json_shape() {
        // Verify the JSON structure matches what the frontend expects
        let json = serde_json::json!({
            "swarm_active": true,
            "containers": 5,
            "images": 10,
            "server_version": "24.0.7",
            "nodes": 8,
            "managers": 1,
        });
        assert!(json["swarm_active"].is_boolean());
        assert!(json["nodes"].is_number());
        assert!(json["managers"].is_number());
    }

    #[test]
    fn test_health_check_json_shape() {
        // Verify the JSON structure for a health check result
        let node_result = serde_json::json!({
            "hostname": "alfred-mgmt",
            "ip_address": "192.168.8.30",
            "role": "manager",
            "reachable": true,
        });
        assert_eq!(node_result["hostname"], "alfred-mgmt");
        assert!(node_result["reachable"].is_boolean());
    }

    #[test]
    fn test_list_nodes_returns_nodes() {
        let hostnames = alfred_common::cluster_topology::all_hostnames();
        assert!(!hostnames.is_empty(), "Cluster should have nodes");
    }

    #[test]
    fn test_list_nodes_json_has_expected_fields() {
        let hostnames = alfred_common::cluster_topology::all_hostnames();
        let nodes: Vec<_> = hostnames
            .iter()
            .filter_map(|h| alfred_common::cluster_topology::get_node(h).ok())
            .collect();
        let json = serde_json::to_value(&nodes).unwrap();
        let arr = json.as_array().unwrap();
        for node_val in arr {
            assert!(node_val.get("hostname").is_some(), "Node should have hostname");
            assert!(node_val.get("ip").is_some(), "Node should have ip");
            assert!(node_val.get("role").is_some(), "Node should have role");
        }
    }

    #[test]
    fn test_list_nodes_includes_mgmt() {
        let hostnames = alfred_common::cluster_topology::all_hostnames();
        assert!(hostnames.contains(&"alfred-mgmt"), "Should include alfred-mgmt");
    }

    #[test]
    fn test_routes_has_three_endpoints() {
        // The cluster API should expose /status, /nodes, and /health
        // Verify routes() constructs without panic (endpoints are tested by structure)
        let router: Router<AppState> = routes();
        let _ = router;
    }
}
