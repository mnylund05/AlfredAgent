pub mod deploy_models;
pub mod wakeword_models;

use sqlx::SqlitePool;

/// Run database migrations within a single transaction.
///
/// All migrations succeed or fail atomically, preventing partial schema states.
pub async fn run_migrations(pool: &SqlitePool) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin().await?;
    sqlx::query(include_str!("../../migrations/001_initial.sql"))
        .execute(&mut *tx)
        .await?;
    sqlx::query(include_str!("../../migrations/002_rename_audio_hat.sql"))
        .execute(&mut *tx)
        .await?;
    sqlx::query(include_str!("../../migrations/003_add_deployments_index.sql"))
        .execute(&mut *tx)
        .await?;
    sqlx::query(include_str!("../../migrations/004_swarm_tokens.sql"))
        .execute(&mut *tx)
        .await?;
    sqlx::query(include_str!("../../migrations/005_test_runs.sql"))
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_models_accessible() {
        // Verify deploy_models submodule is accessible by referencing a type
        let _node = deploy_models::Node {
            hostname: "test".into(),
            ip_address: "1.2.3.4".into(),
            mac_address: None,
            role: "WORKER".into(),
            hardware_type: "PI5_8GB".into(),
            swarm_status: None,
            swarm_node_id: None,
            is_reachable: false,
            ssh_verified: false,
            last_seen: None,
            last_error: None,
            has_hailo: false,
            has_audio_hw: false,
            has_nvme: false,
            metrics: None,
            ssh_user: "alfred".into(),
            ssh_port: 22,
            created_at: "2024-01-01".into(),
            updated_at: "2024-01-01".into(),
        };
        assert_eq!(_node.hostname, "test");

        // Verify wakeword_models submodule is accessible by referencing a type
        let _ww = wakeword_models::WakeWord {
            id: 1,
            name: "hey_alfred".into(),
            description: None,
            created_at: "2024-01-01".into(),
            updated_at: "2024-01-01".into(),
        };
        assert_eq!(_ww.name, "hey_alfred");
    }
}
