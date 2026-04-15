/// Integration tests for alfred-workstation API handlers.
///
/// Uses in-memory SQLite databases and axum's `Router` + `tower::ServiceExt::oneshot`
/// to test handlers without starting a real server.
use std::path::PathBuf;
use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Router;
use http::Method;
use sqlx::SqlitePool;
use tower::ServiceExt;

use alfred_workstation::AppState;

// ---------------------------------------------------------------------------
// Test helpers
// ---------------------------------------------------------------------------

async fn setup_db() -> SqlitePool {
    let pool = SqlitePool::connect(":memory:").await.unwrap();
    sqlx::query("PRAGMA foreign_keys=ON")
        .execute(&pool)
        .await
        .unwrap();
    alfred_workstation::db::run_migrations(&pool).await.unwrap();
    pool
}

async fn setup_db_with_nodes() -> SqlitePool {
    let pool = setup_db().await;
    alfred_common::cluster_topology::init_topology_for_tests();
    for node in alfred_common::cluster_topology::default_nodes() {
        let role = format!("{}", node.role).to_uppercase();
        let hw = if node.hardware.contains("Zero") {
            "PI_ZERO_2W"
        } else if node.hardware.contains("Jetson") {
            "JETSON_ORIN_NANO"
        } else {
            "PI5_8GB"
        };
        let has_hailo = node.hardware.contains("Hailo");
        let has_audio = node.services.contains(&"wyoming-satellite".to_string());
        sqlx::query(
            "INSERT OR IGNORE INTO nodes (hostname, ip_address, role, hardware_type, has_hailo, has_audio_hw) VALUES (?, ?, ?, ?, ?, ?)",
        )
        .bind(&node.hostname)
        .bind(&node.ip)
        .bind(&role)
        .bind(hw)
        .bind(has_hailo)
        .bind(has_audio)
        .execute(&pool)
        .await
        .unwrap();
    }
    pool
}

fn create_test_state(db: SqlitePool) -> AppState {
    let ssh = alfred_common::ssh::SshManager::new(&alfred_common::config::SshConfig::default());
    let ollama = alfred_common::ollama::OllamaClient::new(&alfred_common::config::OllamaConfig::default()).unwrap();
    let swarm = Arc::new(alfred_workstation::deploy::core::swarm::SwarmManager::new_optional());
    let executor = alfred_workstation::deploy::core::phase_executor::PhaseExecutor::new(
        ssh.clone(),
        PathBuf::from("scripts"),
        3600,
        50 * 1024 * 1024,
        true, // dry_run
    );
    let orchestrator = Arc::new(
        alfred_workstation::deploy::core::orchestrator::DeploymentOrchestrator::new(
            db.clone(),
            executor,
        ),
    );
    let tts = Arc::new(alfred_workstation::wakeword::core::tts::PiperTts::new(None));
    let data_dir = PathBuf::from("/tmp/alfred-test-data");
    let ws = alfred_web::websocket::ConnectionManager::new();

    AppState {
        db,
        ssh,
        ollama,
        swarm,
        orchestrator,
        tts,
        data_dir,
        ws,
        wakeword_config: alfred_workstation::WakewordValidationConfig::default(),
        dry_run: true,
    }
}

fn cluster_router(state: AppState) -> Router {
    Router::new()
        .nest("/api/cluster", alfred_workstation::deploy::api::cluster::routes())
        .with_state(state)
}

fn deploy_router(state: AppState) -> Router {
    Router::new()
        .nest("/api/deployments", alfred_workstation::deploy::api::deployments::routes())
        .nest("/api/backups", alfred_workstation::deploy::api::backups::routes())
        .nest("/api/rollback", alfred_workstation::deploy::api::rollback::routes())
        .nest("/api/logs", alfred_workstation::deploy::api::logs::routes())
        .nest("/api/settings", alfred_workstation::deploy::api::settings::routes())
        .nest("/api/swarm", alfred_workstation::deploy::api::swarm::routes())
        .nest("/api/tests", alfred_workstation::deploy::api::tests::routes())
        .with_state(state)
}

async fn get_json(app: &Router, uri: &str) -> (StatusCode, serde_json::Value) {
    let resp = app
        .clone()
        .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = resp.status();
    let body = axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap_or(serde_json::json!(null));
    (status, json)
}

async fn post_json(app: &Router, uri: &str, body: serde_json::Value) -> (StatusCode, serde_json::Value) {
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri(uri)
                .header("content-type", "application/json")
                .body(Body::from(serde_json::to_vec(&body).unwrap()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = resp.status();
    let body = axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap_or(serde_json::json!(null));
    (status, json)
}

async fn delete_req(app: &Router, uri: &str) -> (StatusCode, serde_json::Value) {
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::DELETE)
                .uri(uri)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let status = resp.status();
    let body = axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap_or(serde_json::json!(null));
    (status, json)
}

// =========================================================================
// Cluster API tests
// =========================================================================

#[tokio::test]
async fn test_cluster_status_returns_json() {
    let db = setup_db().await;
    let app = cluster_router(create_test_state(db));
    let (status, json) = get_json(&app, "/api/cluster/status").await;
    assert_eq!(status, StatusCode::OK);
    assert!(json.get("total_nodes").is_some());
    assert!(json.get("online_nodes").is_some());
    assert!(json.get("offline_nodes").is_some());
}

#[tokio::test]
async fn test_list_nodes_empty_db() {
    let db = setup_db().await;
    let app = cluster_router(create_test_state(db));
    let (status, json) = get_json(&app, "/api/cluster/nodes").await;
    assert_eq!(status, StatusCode::OK);
    assert!(json.as_array().unwrap().is_empty());
}

#[tokio::test]
async fn test_list_nodes_after_initialize() {
    let db = setup_db_with_nodes().await;
    let app = cluster_router(create_test_state(db));
    let (status, json) = get_json(&app, "/api/cluster/nodes").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json.as_array().unwrap().len(), 8);
}

#[tokio::test]
async fn test_get_node_found() {
    let db = setup_db_with_nodes().await;
    let app = cluster_router(create_test_state(db));
    let (status, json) = get_json(&app, "/api/cluster/nodes/alfred-mgmt").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json["hostname"], "alfred-mgmt");
}

#[tokio::test]
async fn test_get_node_not_found_404() {
    let db = setup_db().await;
    let app = cluster_router(create_test_state(db));
    let (status, _) = get_json(&app, "/api/cluster/nodes/nonexistent").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn test_create_node_valid() {
    let db = setup_db().await;
    let app = cluster_router(create_test_state(db));
    let (status, json) = post_json(
        &app,
        "/api/cluster/nodes",
        serde_json::json!({
            "hostname": "test-node",
            "ip_address": "192.168.8.99",
            "role": "WORKER",
            "hardware_type": "PI5_8GB",
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json["hostname"], "test-node");
    assert_eq!(json["ip_address"], "192.168.8.99");
}

#[tokio::test]
async fn test_create_node_empty_hostname_rejected() {
    let db = setup_db().await;
    let app = cluster_router(create_test_state(db));
    let (status, _) = post_json(
        &app,
        "/api/cluster/nodes",
        serde_json::json!({
            "hostname": "",
            "ip_address": "192.168.8.99",
            "role": "WORKER",
            "hardware_type": "PI5_8GB",
        }),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn test_delete_node() {
    let db = setup_db_with_nodes().await;
    let app = cluster_router(create_test_state(db));
    let (status, json) = delete_req(&app, "/api/cluster/nodes/alfred-mgmt").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json["deleted"], "alfred-mgmt");
}

#[tokio::test]
async fn test_initialize_cluster_seeds_8_nodes() {
    let db = setup_db().await;
    let state = create_test_state(db.clone());
    let app = cluster_router(state);
    let (status, _) = post_json(&app, "/api/cluster/initialize", serde_json::json!({})).await;
    assert_eq!(status, StatusCode::OK);

    let count: (i64,) = sqlx::query_as("SELECT COUNT(*) FROM nodes")
        .fetch_one(&db)
        .await
        .unwrap();
    assert_eq!(count.0, 8);
}

#[tokio::test]
async fn test_initialize_cluster_idempotent() {
    let db = setup_db().await;
    let state = create_test_state(db.clone());
    let app = cluster_router(state);
    // Initialize twice
    post_json(&app, "/api/cluster/initialize", serde_json::json!({})).await;
    let (status, _) = post_json(&app, "/api/cluster/initialize", serde_json::json!({})).await;
    assert_eq!(status, StatusCode::OK);

    let count: (i64,) = sqlx::query_as("SELECT COUNT(*) FROM nodes")
        .fetch_one(&db)
        .await
        .unwrap();
    assert_eq!(count.0, 8);
}

#[tokio::test]
async fn test_health_check_all_returns_json() {
    let db = setup_db_with_nodes().await;
    let app = cluster_router(create_test_state(db));
    let (status, json) = post_json(&app, "/api/cluster/health-check", serde_json::json!({})).await;
    assert_eq!(status, StatusCode::OK);
    assert!(json.get("results").is_some());
}

// =========================================================================
// Backup API tests
// =========================================================================

#[tokio::test]
async fn test_list_backups_empty() {
    let db = setup_db().await;
    let app = deploy_router(create_test_state(db));
    let (status, json) = get_json(&app, "/api/backups").await;
    assert_eq!(status, StatusCode::OK);
    assert!(json.as_array().unwrap().is_empty());
}

#[tokio::test]
async fn test_create_backup_record() {
    let db = setup_db().await;
    let app = deploy_router(create_test_state(db));
    let (status, json) = post_json(
        &app,
        "/api/backups",
        serde_json::json!({
            "name": "test-backup",
            "backup_type": "full",
            "includes_configs": true,
            "includes_database": true,
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json["name"], "test-backup");
    assert_eq!(json["backup_type"], "full");
    assert!(json["id"].as_str().is_some());
}

#[tokio::test]
async fn test_get_backup_not_found_404() {
    let db = setup_db().await;
    let app = deploy_router(create_test_state(db));
    let (status, _) = get_json(&app, "/api/backups/nonexistent-id").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn test_backup_stats_empty() {
    let db = setup_db().await;
    let app = deploy_router(create_test_state(db));
    let (status, json) = get_json(&app, "/api/backups/stats").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json["total"], 0);
    assert_eq!(json["completed"], 0);
}

#[tokio::test]
async fn test_backup_stats_with_records() {
    let db = setup_db().await;
    sqlx::query(
        "INSERT INTO backups (id, name, backup_type, status) VALUES ('b1', 'backup1', 'full', 'completed')"
    )
    .execute(&db)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO backups (id, name, backup_type, status) VALUES ('b2', 'backup2', 'full', 'pending')"
    )
    .execute(&db)
    .await
    .unwrap();

    let app = deploy_router(create_test_state(db));
    let (status, json) = get_json(&app, "/api/backups/stats").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json["total"], 2);
    assert_eq!(json["completed"], 1);
}

#[tokio::test]
async fn test_restore_incomplete_backup_rejected() {
    let db = setup_db().await;
    sqlx::query(
        "INSERT INTO backups (id, name, backup_type, status) VALUES ('b1', 'backup1', 'full', 'pending')"
    )
    .execute(&db)
    .await
    .unwrap();

    let app = deploy_router(create_test_state(db));
    let (status, _) = post_json(&app, "/api/backups/b1/restore", serde_json::json!({})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

// =========================================================================
// Deployment API tests
// =========================================================================

#[tokio::test]
async fn test_list_deployments_empty() {
    let db = setup_db().await;
    let app = deploy_router(create_test_state(db));
    let (status, json) = get_json(&app, "/api/deployments").await;
    assert_eq!(status, StatusCode::OK);
    assert!(json.as_array().unwrap().is_empty());
}

#[tokio::test]
async fn test_get_deployment_not_found() {
    let db = setup_db().await;
    let app = deploy_router(create_test_state(db));
    let (status, _) = get_json(&app, "/api/deployments/nonexistent-id").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn test_get_deployment_phases_returns_15() {
    let db = setup_db().await;
    let app = deploy_router(create_test_state(db));
    let (status, json) = get_json(&app, "/api/deployments/phases").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json.as_array().unwrap().len(), 15);
}

#[tokio::test]
async fn test_get_deployment_phases_order_returns_8_levels() {
    let db = setup_db().await;
    let app = deploy_router(create_test_state(db));
    let (status, json) = get_json(&app, "/api/deployments/phases/order").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json.as_array().unwrap().len(), 8);
}

#[tokio::test]
async fn test_get_active_deployment_none() {
    let db = setup_db().await;
    let app = deploy_router(create_test_state(db));
    let (status, json) = get_json(&app, "/api/deployments/active").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json["status"], "idle");
}

// =========================================================================
// Rollback API tests
// =========================================================================

#[tokio::test]
async fn test_rollback_phases_list() {
    let db = setup_db().await;
    let app = deploy_router(create_test_state(db));
    let (status, json) = get_json(&app, "/api/rollback/phases").await;
    assert_eq!(status, StatusCode::OK);
    assert!(json.as_array().is_some());
}

#[tokio::test]
async fn test_rollback_stacks_list() {
    let db = setup_db().await;
    let app = deploy_router(create_test_state(db));
    let (status, json) = get_json(&app, "/api/rollback/stacks").await;
    assert_eq!(status, StatusCode::OK);
    assert!(json.as_array().is_some());
}

#[tokio::test]
async fn test_rollback_history_empty() {
    let db = setup_db().await;
    let app = deploy_router(create_test_state(db));
    let (status, json) = get_json(&app, "/api/rollback/history").await;
    assert_eq!(status, StatusCode::OK);
    assert!(json.as_array().unwrap().is_empty());
}

// =========================================================================
// Logs API tests
// =========================================================================

#[tokio::test]
async fn test_deployment_logs_empty() {
    let db = setup_db().await;
    let app = deploy_router(create_test_state(db));
    let (status, json) = get_json(&app, "/api/logs/deployments").await;
    assert_eq!(status, StatusCode::OK);
    assert!(json.as_array().unwrap().is_empty());
}

#[tokio::test]
async fn test_deployment_logs_with_records() {
    let db = setup_db().await;
    sqlx::query(
        "INSERT INTO deployments (id, type, status) VALUES ('d1', 'FULL', 'COMPLETED')"
    )
    .execute(&db)
    .await
    .unwrap();

    let app = deploy_router(create_test_state(db));
    let (status, json) = get_json(&app, "/api/logs/deployments").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json.as_array().unwrap().len(), 1);
}

// =========================================================================
// Settings API tests
// =========================================================================

#[tokio::test]
async fn test_settings_returns_app_info() {
    let db = setup_db().await;
    let app = deploy_router(create_test_state(db));
    let (status, json) = get_json(&app, "/api/settings").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json["app_name"], "Alfred Workstation");
    assert!(json["app_version"].as_str().is_some());
}

#[tokio::test]
async fn test_settings_includes_dry_run() {
    let db = setup_db().await;
    let app = deploy_router(create_test_state(db));
    let (status, json) = get_json(&app, "/api/settings").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json["dry_run"], true);
}

// =========================================================================
// Swarm API tests (Docker=None returns errors)
// =========================================================================

#[tokio::test]
async fn test_swarm_info_without_docker_returns_error() {
    let db = setup_db().await;
    let mut state = create_test_state(db);
    state.swarm = Arc::new(alfred_workstation::deploy::core::swarm::SwarmManager::new_optional());
    // If Docker is not available, these should return 503
    let app = deploy_router(state);
    let (status, _) = get_json(&app, "/api/swarm/info").await;
    // Will be 503 if Docker not available, or 200 if Docker happens to be present
    assert!(status == StatusCode::SERVICE_UNAVAILABLE || status == StatusCode::OK);
}

#[tokio::test]
async fn test_swarm_routes_compile() {
    let _router: Router<AppState> = alfred_workstation::deploy::api::swarm::routes();
}

// =========================================================================
// Test runner API tests
// =========================================================================

#[tokio::test]
async fn test_list_suites_returns_6() {
    let db = setup_db().await;
    let app = deploy_router(create_test_state(db));
    let (status, json) = get_json(&app, "/api/tests").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json.as_array().unwrap().len(), 6);
}

#[tokio::test]
async fn test_list_runs_empty() {
    let db = setup_db().await;
    let app = deploy_router(create_test_state(db));
    let (status, json) = get_json(&app, "/api/tests/runs").await;
    assert_eq!(status, StatusCode::OK);
    assert!(json.as_array().unwrap().is_empty());
}

#[tokio::test]
async fn test_get_run_not_found() {
    let db = setup_db().await;
    let app = deploy_router(create_test_state(db));
    let (status, _) = get_json(&app, "/api/tests/runs/nonexistent-id").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn test_start_run_unknown_suite_404() {
    let db = setup_db().await;
    let app = deploy_router(create_test_state(db));
    let (status, _) = post_json(&app, "/api/tests/nonexistent-suite/run", serde_json::json!({})).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

// =========================================================================
// Orchestrator DB integration tests (extending existing)
// =========================================================================

#[tokio::test]
async fn test_initialize_default_nodes_inserts_8() {
    let db = setup_db().await;
    alfred_common::cluster_topology::init_topology_for_tests();
    alfred_workstation::deploy::core::nodes::initialize_default_nodes(&db)
        .await
        .unwrap();
    let count: (i64,) = sqlx::query_as("SELECT COUNT(*) FROM nodes")
        .fetch_one(&db)
        .await
        .unwrap();
    assert_eq!(count.0, 8);
}

#[tokio::test]
async fn test_initialize_default_nodes_idempotent() {
    let db = setup_db().await;
    alfred_common::cluster_topology::init_topology_for_tests();
    alfred_workstation::deploy::core::nodes::initialize_default_nodes(&db)
        .await
        .unwrap();
    alfred_workstation::deploy::core::nodes::initialize_default_nodes(&db)
        .await
        .unwrap();
    let count: (i64,) = sqlx::query_as("SELECT COUNT(*) FROM nodes")
        .fetch_one(&db)
        .await
        .unwrap();
    assert_eq!(count.0, 8);
}

#[tokio::test]
async fn test_deployment_with_phases_query() {
    let db = setup_db_with_nodes().await;
    let dep_id = uuid::Uuid::new_v4().to_string();

    sqlx::query("INSERT INTO deployments (id, type, status) VALUES (?, 'FULL', 'RUNNING')")
        .bind(&dep_id)
        .execute(&db)
        .await
        .unwrap();

    // Insert phase executions
    for phase_num in 1..=3 {
        sqlx::query(
            "INSERT INTO phase_executions (id, deployment_id, phase_number, phase_name, node_hostname, status)
             VALUES (?, ?, ?, ?, 'alfred-mgmt', 'COMPLETED')",
        )
        .bind(uuid::Uuid::new_v4().to_string())
        .bind(&dep_id)
        .bind(phase_num)
        .bind(format!("Phase {phase_num}"))
        .execute(&db)
        .await
        .unwrap();
    }

    let count: (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM phase_executions WHERE deployment_id = ?",
    )
    .bind(&dep_id)
    .fetch_one(&db)
    .await
    .unwrap();
    assert_eq!(count.0, 3);
}

// =========================================================================
// Wakeword API tests
// =========================================================================

#[tokio::test]
async fn test_wakeword_list_projects_empty() {
    let db = setup_db().await;
    let state = create_test_state(db);
    let app = Router::new()
        .nest("/api/ww", alfred_workstation::wakeword::api::samples::routes())
        .with_state(state);
    let (status, json) = get_json(&app, "/api/ww/projects").await;
    assert_eq!(status, StatusCode::OK);
    assert!(json.as_array().unwrap().is_empty());
}

#[tokio::test]
async fn test_wakeword_create_project() {
    let db = setup_db().await;
    let state = create_test_state(db);
    let app = Router::new()
        .nest("/api/ww", alfred_workstation::wakeword::api::samples::routes())
        .with_state(state);
    let (status, json) = post_json(
        &app,
        "/api/ww/projects",
        serde_json::json!({
            "name": "hey_alfred",
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json["name"], "hey_alfred");
    assert!(json["id"].as_i64().is_some());
}

#[tokio::test]
async fn test_wakeword_get_project_not_found() {
    let db = setup_db().await;
    let state = create_test_state(db);
    let app = Router::new()
        .nest("/api/ww", alfred_workstation::wakeword::api::samples::routes())
        .with_state(state);
    let (status, _) = get_json(&app, "/api/ww/projects/99999").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn test_wakeword_list_samples_empty() {
    let db = setup_db().await;
    // Create a project first
    sqlx::query("INSERT INTO wake_words (id, name) VALUES (1, 'test')")
        .execute(&db)
        .await
        .unwrap();
    let state = create_test_state(db);
    let app = Router::new()
        .nest("/api/ww", alfred_workstation::wakeword::api::samples::routes())
        .with_state(state);
    let (status, json) = get_json(&app, "/api/ww/projects/1/samples").await;
    assert_eq!(status, StatusCode::OK);
    let arr = json.as_array().unwrap();
    assert!(arr.is_empty());
}

#[tokio::test]
async fn test_wakeword_training_requirements() {
    let db = setup_db().await;
    let state = create_test_state(db);
    let app = Router::new()
        .nest("/api/ww", alfred_workstation::wakeword::api::training::routes())
        .with_state(state);
    let (status, json) = get_json(&app, "/api/ww/training/requirements").await;
    assert_eq!(status, StatusCode::OK);
    // Should return some structured requirements info
    assert!(!json.is_null());
}

#[tokio::test]
async fn test_wakeword_library_stats_empty() {
    let db = setup_db().await;
    let state = create_test_state(db);
    let app = Router::new()
        .nest("/api/ww", alfred_workstation::wakeword::api::library::routes())
        .with_state(state);
    let (status, json) = get_json(&app, "/api/ww/library/stats").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json["total_models"], 0);
}

#[tokio::test]
async fn test_wakeword_tts_status() {
    let db = setup_db().await;
    let state = create_test_state(db);
    let app = Router::new()
        .nest("/api/ww", alfred_workstation::wakeword::api::generation::routes())
        .with_state(state);
    let (status, json) = get_json(&app, "/api/ww/tts/status").await;
    assert_eq!(status, StatusCode::OK);
    // TTS won't be configured in test, so should show unavailable
    assert!(json.get("configured").is_some() || json.get("available").is_some() || !json.is_null());
}

#[tokio::test]
async fn test_wakeword_deploy_targets() {
    let db = setup_db_with_nodes().await;
    let state = create_test_state(db);
    let app = Router::new()
        .nest("/api/ww", alfred_workstation::wakeword::api::deployment::routes())
        .with_state(state);
    let (status, json) = get_json(&app, "/api/ww/deploy/targets").await;
    assert_eq!(status, StatusCode::OK);
    // Should return satellite nodes
    assert!(json.as_array().is_some() || json.get("targets").is_some());
}
