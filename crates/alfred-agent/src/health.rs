// Shared health check endpoint for all agent roles.

use std::sync::Arc;
use std::time::Instant;

use axum::routing::get;
use axum::{Json, Router};
use tokio::sync::broadcast;
use tracing::info;

use alfred_common::zenoh_ipc::{self, topics, HealthHeartbeat};

/// Create the health check router (no state needed).
pub fn routes() -> Router {
    Router::new()
        .route("/health", get(health_check))
        .route("/ping", get(ping))
}

async fn health_check() -> Json<serde_json::Value> {
    Json(serde_json::json!({
        "status": "ok",
        "service": "alfred-agent",
        "version": env!("CARGO_PKG_VERSION"),
    }))
}

async fn ping() -> &'static str {
    "pong"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn test_health_check_response() {
        let Json(resp) = health_check().await;
        assert_eq!(resp["status"], "ok");
        assert_eq!(resp["service"], "alfred-agent");
        assert!(!resp["version"].as_str().unwrap().is_empty());
    }

    #[tokio::test]
    async fn test_ping_response() {
        let resp = ping().await;
        assert_eq!(resp, "pong");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn test_read_memory_info_nonzero() {
        let (used, total) = super::read_memory_info();
        assert!(total > 0, "memory_total_mb should be > 0 on Linux");
        assert!(used > 0, "memory_used_mb should be > 0 on Linux");
        assert!(used <= total, "used should be <= total");
    }

    #[test]
    fn test_health_routes_compile() {
        let _router = routes();
    }

    #[tokio::test]
    async fn test_health_check_includes_version() {
        let Json(resp) = health_check().await;
        let version = resp["version"].as_str().unwrap();
        // Should match CARGO_PKG_VERSION
        assert_eq!(version, env!("CARGO_PKG_VERSION"));
    }

    #[test]
    fn test_heartbeat_topic_format() {
        let topic = alfred_common::zenoh_ipc::topics::publish::health_heartbeat("alfred-kitchen");
        assert_eq!(topic, "alfred/alfred-kitchen/health/heartbeat");
    }

    #[test]
    fn test_health_heartbeat_struct() {
        let hb = HealthHeartbeat {
            hostname: "alfred-kitchen".into(),
            role: "satellite".into(),
            uptime_seconds: 300,
            memory_used_mb: 128,
            memory_total_mb: 512,
            services_healthy: vec!["audio".into()],
            services_unhealthy: vec![],
        };
        assert_eq!(hb.hostname, "alfred-kitchen");
        assert_eq!(hb.uptime_seconds, 300);
        assert!(hb.services_unhealthy.is_empty());
    }
}

/// Read memory info from `/proc/meminfo` (Linux only).
/// Returns `(memory_used_mb, memory_total_mb)`.
fn read_memory_info() -> (u64, u64) {
    let contents = match std::fs::read_to_string("/proc/meminfo") {
        Ok(c) => c,
        Err(_) => return (0, 0),
    };

    let mut total_kb: u64 = 0;
    let mut available_kb: u64 = 0;

    for line in contents.lines() {
        if let Some(rest) = line.strip_prefix("MemTotal:") {
            total_kb = rest.trim().trim_end_matches(" kB").trim().parse().unwrap_or(0);
        } else if let Some(rest) = line.strip_prefix("MemAvailable:") {
            available_kb = rest.trim().trim_end_matches(" kB").trim().parse().unwrap_or(0);
        }
    }

    let total_mb = total_kb / 1024;
    let used_mb = total_mb.saturating_sub(available_kb / 1024);
    (used_mb, total_mb)
}

/// Publish periodic heartbeats over Zenoh.
///
/// Runs every 30 seconds until shutdown. Published to
/// `alfred/{hostname}/health/heartbeat`.
pub async fn publish_heartbeats(
    session: Arc<zenoh::Session>,
    role: String,
    mut shutdown: broadcast::Receiver<()>,
    heartbeat_interval_secs: u64,
) {
    let hostname = alfred_common::cluster_topology::local_hostname();

    let topic = topics::publish::health_heartbeat(&hostname);
    let start = Instant::now();
    let interval_secs = if heartbeat_interval_secs > 0 { heartbeat_interval_secs } else { 30 };
    let mut interval = tokio::time::interval(std::time::Duration::from_secs(interval_secs));

    info!(hostname = %hostname, role = %role, topic = %topic, "Heartbeat publisher started");

    loop {
        tokio::select! {
            _ = interval.tick() => {
                let (memory_used_mb, memory_total_mb) = read_memory_info();
                let heartbeat = HealthHeartbeat {
                    hostname: hostname.clone(),
                    role: role.clone(),
                    uptime_seconds: start.elapsed().as_secs(),
                    memory_used_mb,
                    memory_total_mb,
                    services_healthy: vec![],
                    services_unhealthy: vec![],
                };

                if let Err(e) = zenoh_ipc::publish_message(&session, &topic, &heartbeat).await {
                    tracing::warn!(error = %e, "Failed to publish heartbeat");
                }
            }
            _ = shutdown.recv() => {
                info!("Heartbeat publisher stopping");
                break;
            }
        }
    }
}
