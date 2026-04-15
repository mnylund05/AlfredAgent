/// Node management: health checks, SSH verification, metrics collection.
///
/// Ported from `alfred-deploy-manager/backend/app/core/node_manager.py`.
use alfred_common::cluster_topology;
use alfred_common::ssh::SshManager;
use sqlx::SqlitePool;
use tracing::{debug, info, warn};

/// Initialize default cluster nodes in the database.
pub async fn initialize_default_nodes(pool: &SqlitePool) -> Result<(), sqlx::Error> {
    for hostname in cluster_topology::all_hostnames() {
        let node_info = cluster_topology::get_node(hostname)
            .map_err(|e| sqlx::Error::Configuration(
                format!("Topology error for {hostname}: {e}").into()
            ))?;
        let role = match node_info.role {
            alfred_common::cluster_topology::NodeRole::Manager => "MANAGER",
            alfred_common::cluster_topology::NodeRole::Worker => "WORKER",
            alfred_common::cluster_topology::NodeRole::Satellite => "SATELLITE",
        };

        let hardware = match node_info.hardware.as_str() {
            "Pi 5" => "PI5_8GB",
            "Pi Zero 2W" => "PI_ZERO_2W",
            "Jetson Orin Nano" => "JETSON_ORIN_NANO",
            h if h.contains("Pi 5") => "PI5_8GB",
            _ => "PI5_4GB",
        };

        let has_hailo = node_info.hardware.contains("Hailo");
        let has_audio = node_info.services.contains(&"wyoming-satellite".to_string());

        sqlx::query(
            "INSERT OR IGNORE INTO nodes (hostname, ip_address, role, hardware_type, has_hailo, has_audio_hw)
             VALUES (?, ?, ?, ?, ?, ?)"
        )
        .bind(hostname)
        .bind(&node_info.ip)
        .bind(role)
        .bind(hardware)
        .bind(has_hailo)
        .bind(has_audio)
        .execute(pool)
        .await?;
    }

    info!("Default cluster nodes initialized");
    Ok(())
}

/// Run health check on a single node.
pub async fn check_node_health(
    ssh: &SshManager,
    hostname: &str,
    ip: &str,
    pool: &SqlitePool,
) -> Result<bool, anyhow::Error> {
    let reachable = ssh.test_connection(hostname, ip).await?;

    sqlx::query(
        "UPDATE nodes SET is_reachable = ?, ssh_verified = ?, last_seen = CASE WHEN ? THEN datetime('now') ELSE last_seen END,
         updated_at = datetime('now') WHERE hostname = ?"
    )
    .bind(reachable)
    .bind(reachable)
    .bind(reachable)
    .bind(hostname)
    .execute(pool)
    .await?;

    if reachable {
        debug!(hostname, "Node health check passed");
    } else {
        warn!(hostname, "Node health check failed");
    }

    Ok(reachable)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_node_functions_exist() {
        cluster_topology::init_topology_for_tests();
        // Verify the public functions exist and have correct signatures.
        // We cannot call them without a database, but we confirm compilation.
        let _: fn(&SqlitePool) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), sqlx::Error>> + Send + '_>> =
            |pool| Box::pin(initialize_default_nodes(pool));

        // Verify cluster topology is accessible
        assert!(!cluster_topology::all_hostnames().is_empty(), "Cluster should have nodes defined");
    }
}
