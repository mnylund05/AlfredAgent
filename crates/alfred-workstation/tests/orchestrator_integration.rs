/// Integration tests for the deployment orchestrator.
///
/// Uses in-memory SQLite databases to test deployment lifecycle
/// without requiring network access or real SSH connections.
use sqlx::SqlitePool;

async fn setup_db() -> SqlitePool {
    let pool = SqlitePool::connect(":memory:").await.unwrap();

    // Run migrations
    sqlx::query(include_str!("../migrations/001_initial.sql"))
        .execute(&pool)
        .await
        .unwrap();

    // Seed the nodes table from cluster topology so FK constraints pass
    alfred_common::cluster_topology::init_topology_for_tests();
    for node in alfred_common::cluster_topology::default_nodes() {
        let role = format!("{}", node.role).to_uppercase();
        let hw = match role.as_str() {
            "SATELLITE" => "PI_ZERO_2W",
            _ => "PI5_8GB",
        };
        sqlx::query(
            "INSERT INTO nodes (hostname, ip_address, role, hardware_type) VALUES (?, ?, ?, ?)",
        )
        .bind(&node.hostname)
        .bind(&node.ip)
        .bind(&role)
        .bind(hw)
        .execute(&pool)
        .await
        .unwrap();
    }

    pool
}

#[tokio::test]
async fn test_create_deployment_record() {
    let pool = setup_db().await;
    let id = uuid::Uuid::new_v4().to_string();

    sqlx::query(
        "INSERT INTO deployments (id, type, name, status) VALUES (?, 'FULL', 'test', 'PENDING')",
    )
    .bind(&id)
    .execute(&pool)
    .await
    .unwrap();

    let row = sqlx::query_as::<_, (String, String, String)>(
        "SELECT id, type, status FROM deployments WHERE id = ?",
    )
    .bind(&id)
    .fetch_one(&pool)
    .await
    .unwrap();

    assert_eq!(row.0, id);
    assert_eq!(row.1, "FULL");
    assert_eq!(row.2, "PENDING");
}

#[tokio::test]
async fn test_deployment_status_transitions() {
    let pool = setup_db().await;
    let id = uuid::Uuid::new_v4().to_string();

    sqlx::query(
        "INSERT INTO deployments (id, type, status) VALUES (?, 'FULL', 'PENDING')",
    )
    .bind(&id)
    .execute(&pool)
    .await
    .unwrap();

    // Transition to RUNNING
    sqlx::query("UPDATE deployments SET status = 'RUNNING', started_at = datetime('now') WHERE id = ?")
        .bind(&id)
        .execute(&pool)
        .await
        .unwrap();

    let status: (String,) =
        sqlx::query_as("SELECT status FROM deployments WHERE id = ?")
            .bind(&id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(status.0, "RUNNING");

    // Transition to COMPLETED
    sqlx::query("UPDATE deployments SET status = 'COMPLETED', completed_at = datetime('now') WHERE id = ?")
        .bind(&id)
        .execute(&pool)
        .await
        .unwrap();

    let status: (String,) =
        sqlx::query_as("SELECT status FROM deployments WHERE id = ?")
            .bind(&id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(status.0, "COMPLETED");
}

#[tokio::test]
async fn test_deployment_cancellation() {
    let pool = setup_db().await;
    let id = uuid::Uuid::new_v4().to_string();

    sqlx::query(
        "INSERT INTO deployments (id, type, status) VALUES (?, 'FULL', 'RUNNING')",
    )
    .bind(&id)
    .execute(&pool)
    .await
    .unwrap();

    // Cancel
    sqlx::query("UPDATE deployments SET status = 'CANCELLED', completed_at = datetime('now') WHERE id = ?")
        .bind(&id)
        .execute(&pool)
        .await
        .unwrap();

    let status: (String,) =
        sqlx::query_as("SELECT status FROM deployments WHERE id = ?")
            .bind(&id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(status.0, "CANCELLED");
}

#[tokio::test]
async fn test_concurrent_deployment_detection() {
    let pool = setup_db().await;

    // Insert a RUNNING deployment
    let id1 = uuid::Uuid::new_v4().to_string();
    sqlx::query(
        "INSERT INTO deployments (id, type, status) VALUES (?, 'FULL', 'RUNNING')",
    )
    .bind(&id1)
    .execute(&pool)
    .await
    .unwrap();

    // Check if there's already a running deployment
    let running: Option<(String,)> = sqlx::query_as(
        "SELECT id FROM deployments WHERE status = 'RUNNING' LIMIT 1",
    )
    .fetch_optional(&pool)
    .await
    .unwrap();

    assert!(running.is_some(), "Should detect running deployment");
    assert_eq!(running.unwrap().0, id1);
}

#[tokio::test]
async fn test_phase_execution_recording() {
    let pool = setup_db().await;
    let dep_id = uuid::Uuid::new_v4().to_string();
    let phase_id = uuid::Uuid::new_v4().to_string();

    sqlx::query(
        "INSERT INTO deployments (id, type, status) VALUES (?, 'FULL', 'RUNNING')",
    )
    .bind(&dep_id)
    .execute(&pool)
    .await
    .unwrap();

    sqlx::query(
        "INSERT INTO phase_executions (id, deployment_id, phase_number, phase_name, node_hostname, status) VALUES (?, ?, 1, 'System Update', 'alfred-mgmt', 'COMPLETED')",
    )
    .bind(&phase_id)
    .bind(&dep_id)
    .execute(&pool)
    .await
    .unwrap();

    let count: (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM phase_executions WHERE deployment_id = ?",
    )
    .bind(&dep_id)
    .fetch_one(&pool)
    .await
    .unwrap();

    assert_eq!(count.0, 1);
}

#[tokio::test]
async fn test_deployment_error_message_stored() {
    let pool = setup_db().await;
    let id = uuid::Uuid::new_v4().to_string();

    sqlx::query(
        "INSERT INTO deployments (id, type, status) VALUES (?, 'FULL', 'RUNNING')",
    )
    .bind(&id)
    .execute(&pool)
    .await
    .unwrap();

    let error_msg = "Phase 3 on alfred-speech: Connection refused";
    sqlx::query(
        "UPDATE deployments SET status = 'FAILED', error_message = ?, completed_at = datetime('now') WHERE id = ?",
    )
    .bind(error_msg)
    .bind(&id)
    .execute(&pool)
    .await
    .unwrap();

    let row: (String, Option<String>) = sqlx::query_as(
        "SELECT status, error_message FROM deployments WHERE id = ?",
    )
    .bind(&id)
    .fetch_one(&pool)
    .await
    .unwrap();

    assert_eq!(row.0, "FAILED");
    assert_eq!(row.1.as_deref(), Some(error_msg));
}
