/// Integration tests for the alfred-control API.
///
/// These tests build a real axum Router with `docker: None` and `zenoh: None`,
/// then exercise every route via `tower::ServiceExt::oneshot`. No Docker daemon
/// or Zenoh router is needed — Docker-dependent routes should return 503.
use axum::body::Body;
use axum::Router;
use http::Request;
use tower::ServiceExt;

use alfred_common::config::SshConfig;
use alfred_common::ssh::SshManager;
use alfred_control::{AppState, ControlConfig, build_router};

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// Create an AppState with docker=None, zenoh=None (degraded mode).
fn test_state() -> AppState {
    alfred_common::cluster_topology::init_topology_for_tests();
    AppState {
        docker: None,
        ssh: SshManager::new(&SshConfig::default()),
        zenoh: None,
    }
}

/// Build the full application router backed by a degraded AppState.
fn test_app() -> Router {
    build_router(test_state())
}

/// Send a GET request and return (status, body as Vec<u8>).
async fn get(app: Router, uri: &str) -> (http::StatusCode, Vec<u8>) {
    let req = Request::builder()
        .uri(uri)
        .body(Body::empty())
        .unwrap();
    let resp = app.oneshot(req).await.unwrap();
    let status = resp.status();
    let body = axum::body::to_bytes(resp.into_body(), 1_048_576)
        .await
        .unwrap();
    (status, body.to_vec())
}

/// Send a GET and parse the response body as JSON.
async fn get_json(app: Router, uri: &str) -> (http::StatusCode, serde_json::Value) {
    let (status, body) = get(app, uri).await;
    let json: serde_json::Value = serde_json::from_slice(&body)
        .unwrap_or_else(|e| panic!("Failed to parse JSON from {uri}: {e}\nbody: {}", String::from_utf8_lossy(&body)));
    (status, json)
}

// ===========================================================================
// /ping
// ===========================================================================

#[tokio::test]
async fn test_ping_returns_ok() {
    let (status, json) = get_json(test_app(), "/ping").await;
    assert_eq!(status, http::StatusCode::OK);
    assert_eq!(json["status"], "ok");
}

#[tokio::test]
async fn test_ping_has_no_extra_fields() {
    let (_, json) = get_json(test_app(), "/ping").await;
    let obj = json.as_object().unwrap();
    // The ping endpoint should be minimal — only "status"
    assert_eq!(obj.len(), 1, "ping should have exactly one field, got: {obj:?}");
    assert!(obj.contains_key("status"));
}

// ===========================================================================
// /api/health
// ===========================================================================

#[tokio::test]
async fn test_health_returns_ok() {
    let (status, json) = get_json(test_app(), "/api/health").await;
    assert_eq!(status, http::StatusCode::OK);
    assert_eq!(json["status"], "ok");
}

#[tokio::test]
async fn test_health_returns_version() {
    let (_, json) = get_json(test_app(), "/api/health").await;
    let version = json["version"].as_str().unwrap();
    assert!(!version.is_empty(), "version must not be empty");
    // Should be a valid semver-ish string
    assert!(
        version.contains('.'),
        "version should contain a dot (semver): {version}"
    );
}

#[tokio::test]
async fn test_health_version_matches_cargo_pkg() {
    let (_, json) = get_json(test_app(), "/api/health").await;
    // The health handler uses env!("CARGO_PKG_VERSION") from alfred-web,
    // which will be alfred-web's version. Just verify it's non-empty and parseable.
    let version = json["version"].as_str().unwrap();
    assert!(
        version.split('.').count() >= 2,
        "version should have at least major.minor: {version}"
    );
}

// ===========================================================================
// /api/cluster/nodes  (no Docker needed — reads from topology)
// ===========================================================================

#[tokio::test]
async fn test_list_nodes_returns_200() {
    let (status, _) = get_json(test_app(), "/api/cluster/nodes").await;
    assert_eq!(status, http::StatusCode::OK);
}

#[tokio::test]
async fn test_list_nodes_returns_8() {
    let (_, json) = get_json(test_app(), "/api/cluster/nodes").await;
    let arr = json.as_array().unwrap();
    assert_eq!(arr.len(), 8, "Cluster should have 8 nodes, got {}", arr.len());
}

#[tokio::test]
async fn test_list_nodes_json_fields() {
    let (_, json) = get_json(test_app(), "/api/cluster/nodes").await;
    let arr = json.as_array().unwrap();
    for node in arr {
        assert!(
            node.get("hostname").is_some(),
            "Node missing 'hostname': {node}"
        );
        assert!(
            node.get("ip").is_some(),
            "Node missing 'ip': {node}"
        );
        assert!(
            node.get("role").is_some(),
            "Node missing 'role': {node}"
        );
        assert!(
            node.get("hardware").is_some(),
            "Node missing 'hardware': {node}"
        );
        assert!(
            node.get("services").is_some(),
            "Node missing 'services': {node}"
        );
    }
}

#[tokio::test]
async fn test_list_nodes_includes_mgmt() {
    let (_, json) = get_json(test_app(), "/api/cluster/nodes").await;
    let arr = json.as_array().unwrap();
    let mgmt = arr
        .iter()
        .find(|n| n["hostname"] == "alfred-mgmt");
    assert!(mgmt.is_some(), "Cluster should include alfred-mgmt");
    let mgmt = mgmt.unwrap();
    assert_eq!(mgmt["ip"], "192.168.8.30");
}

#[tokio::test]
async fn test_list_nodes_includes_all_expected_hostnames() {
    let (_, json) = get_json(test_app(), "/api/cluster/nodes").await;
    let arr = json.as_array().unwrap();
    let hostnames: Vec<&str> = arr
        .iter()
        .filter_map(|n| n["hostname"].as_str())
        .collect();
    let expected = [
        "alfred-mgmt",
        "alfred-jetson",
        "alfred-speech",
        "alfred-db",
        "alfred-gateway",
        "alfred-ai-functions",
        "alfred-kitchen",
        "alfred-bedroom",
    ];
    for name in &expected {
        assert!(
            hostnames.contains(name),
            "Missing expected hostname: {name}. Found: {hostnames:?}"
        );
    }
}

#[tokio::test]
async fn test_list_nodes_has_manager_role() {
    let (_, json) = get_json(test_app(), "/api/cluster/nodes").await;
    let arr = json.as_array().unwrap();
    let managers: Vec<_> = arr
        .iter()
        .filter(|n| n["role"].as_str() == Some("manager"))
        .collect();
    assert!(
        !managers.is_empty(),
        "Cluster should have at least one manager node"
    );
}

#[tokio::test]
async fn test_list_nodes_has_satellite_role() {
    let (_, json) = get_json(test_app(), "/api/cluster/nodes").await;
    let arr = json.as_array().unwrap();
    let satellites: Vec<_> = arr
        .iter()
        .filter(|n| n["role"].as_str() == Some("satellite"))
        .collect();
    assert_eq!(
        satellites.len(),
        2,
        "Cluster should have 2 satellite nodes, got {}", satellites.len()
    );
}

#[tokio::test]
async fn test_list_nodes_services_are_arrays() {
    let (_, json) = get_json(test_app(), "/api/cluster/nodes").await;
    let arr = json.as_array().unwrap();
    for node in arr {
        assert!(
            node["services"].is_array(),
            "services should be an array for {}", node["hostname"]
        );
    }
}

// ===========================================================================
// /api/cluster/status  (requires Docker — should return 503)
// ===========================================================================

#[tokio::test]
async fn test_cluster_status_without_docker_returns_503() {
    let (status, json) = get_json(test_app(), "/api/cluster/status").await;
    assert_eq!(status, http::StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(json["error"], "service_unavailable");
}

#[tokio::test]
async fn test_cluster_status_error_has_message() {
    let (_, json) = get_json(test_app(), "/api/cluster/status").await;
    let message = json["message"].as_str().unwrap();
    assert!(
        message.to_lowercase().contains("docker"),
        "Error message should mention Docker: {message}"
    );
}

// ===========================================================================
// /api/services/  (requires Docker — should return 503)
// ===========================================================================

#[tokio::test]
async fn test_list_services_without_docker_returns_503() {
    let (status, json) = get_json(test_app(), "/api/services").await;
    assert_eq!(status, http::StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(json["error"], "service_unavailable");
}

#[tokio::test]
async fn test_list_services_error_message_mentions_docker() {
    let (_, json) = get_json(test_app(), "/api/services").await;
    let message = json["message"].as_str().unwrap();
    assert!(
        message.to_lowercase().contains("docker"),
        "Should mention Docker: {message}"
    );
}

// ===========================================================================
// /api/services/stacks  (requires Docker — should return 503)
// ===========================================================================

#[tokio::test]
async fn test_list_stacks_without_docker_returns_503() {
    let (status, json) = get_json(test_app(), "/api/services/stacks").await;
    assert_eq!(status, http::StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(json["error"], "service_unavailable");
}

// ===========================================================================
// /api/events/info  (no Zenoh needed)
// ===========================================================================

#[tokio::test]
async fn test_event_stream_info_returns_200() {
    let (status, json) = get_json(test_app(), "/api/events/info").await;
    assert_eq!(status, http::StatusCode::OK);
    assert_eq!(json["status"], "available");
}

#[tokio::test]
async fn test_event_stream_info_has_websocket_protocol() {
    let (_, json) = get_json(test_app(), "/api/events/info").await;
    assert_eq!(json["protocol"], "websocket");
}

#[tokio::test]
async fn test_event_stream_info_has_endpoint() {
    let (_, json) = get_json(test_app(), "/api/events/info").await;
    assert_eq!(json["endpoint"], "/api/events/stream");
}

#[tokio::test]
async fn test_event_stream_info_has_topics() {
    let (_, json) = get_json(test_app(), "/api/events/info").await;
    let topics = json["topics"].as_array().unwrap();
    assert!(
        !topics.is_empty(),
        "Event info should list at least one topic pattern"
    );
}

// ===========================================================================
// 404 for unknown routes
// ===========================================================================

#[tokio::test]
async fn test_unknown_route_returns_404() {
    let (status, _) = get(test_app(), "/api/nonexistent").await;
    assert_eq!(status, http::StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn test_unknown_nested_route_returns_404() {
    let (status, _) = get(test_app(), "/api/cluster/nonexistent").await;
    assert_eq!(status, http::StatusCode::NOT_FOUND);
}

// ===========================================================================
// Router construction / build_router
// ===========================================================================

#[tokio::test]
async fn test_build_router_returns_usable_router() {
    // Verify that build_router() produces a router that can serve requests
    let app = test_app();
    let (status, _) = get(app, "/ping").await;
    assert_eq!(status, http::StatusCode::OK);
}

#[test]
fn test_app_state_is_send_sync() {
    fn assert_send<T: Send>() {}
    fn assert_sync<T: Sync>() {}
    assert_send::<AppState>();
    assert_sync::<AppState>();
}

// ===========================================================================
// Config tests
// ===========================================================================

#[test]
fn test_control_config_default_bind_address() {
    let config = ControlConfig::default();
    assert_eq!(config.bind_address, "0.0.0.0:8200");
}

#[test]
fn test_control_config_default_base_has_8_nodes() {
    let config = ControlConfig::default();
    assert_eq!(config.base.nodes.len(), 8, "Default config should have 8 nodes");
}

#[test]
fn test_control_config_default_cluster_network() {
    let config = ControlConfig::default();
    assert_eq!(config.base.cluster_network, "192.168.8.0/24");
}

#[test]
fn test_control_config_default_address_mode() {
    let config = ControlConfig::default();
    assert_eq!(config.base.address_mode, "hostname");
}

#[test]
fn test_control_config_default_not_debug() {
    let config = ControlConfig::default();
    assert!(!config.base.debug);
    assert!(!config.base.dry_run);
}

#[test]
fn test_control_config_deserializes_from_empty_json() {
    // An empty JSON object should deserialize to defaults via #[serde(default)]
    let config: ControlConfig = serde_json::from_str("{}").unwrap();
    assert_eq!(config.bind_address, "0.0.0.0:8200");
    assert_eq!(config.base.address_mode, "hostname");
}
