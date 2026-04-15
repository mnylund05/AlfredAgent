/// Alfred Control: cluster control plane backend.
///
/// Runs on alfred-mgmt node (192.168.8.30), provides API for cluster-wide
/// operations including Docker Swarm management and cluster health monitoring.
/// Subscribes to all Zenoh events and bridges them to WebSocket clients.
use std::sync::Arc;

use bollard::Docker;
use tokio::net::TcpListener;
use tracing_subscriber::EnvFilter;

use alfred_common::ssh::SshManager;
use alfred_common::zenoh_ipc;

use alfred_control::{AppState, ControlConfig, build_router};

fn main() -> anyhow::Result<()> {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?
        .block_on(async_main())
}

async fn async_main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::from_default_env()
                .add_directive("alfred=info".parse().expect("valid log directive")),
        )
        .init();

    tracing::info!("Alfred Control starting...");

    // Load configuration (common.toml + control.toml + .env + env vars)
    let config: ControlConfig =
        alfred_common::config::load_config_layered(Some("config/common"), Some("config/control"))
            .unwrap_or_default();

    // Validate base configuration (SSH, Ollama, address_mode)
    config.base.validate()?;

    // Initialize cluster topology from config
    alfred_common::cluster_topology::init_topology(config.base.nodes.clone())?;

    let docker = match Docker::connect_with_local_defaults() {
        Ok(d) => {
            tracing::info!("Connected to Docker daemon");
            Some(Arc::new(d))
        }
        Err(e) => {
            tracing::warn!("Docker not available: {e}. Docker-dependent endpoints will return 503.");
            None
        }
    };

    let ssh = SshManager::new(&config.base.ssh);

    // Open Zenoh session for cluster event streaming (optional)
    let zenoh = match zenoh_ipc::create_session(&config.base.zenoh).await {
        Ok(s) => {
            tracing::info!("Zenoh session established");
            Some(s)
        }
        Err(e) => {
            tracing::warn!("Zenoh not available: {e}. Event streaming disabled.");
            None
        }
    };

    // Log startup capability summary
    match (&docker, &zenoh) {
        (Some(_), Some(_)) => tracing::info!("Capabilities: Docker=available, Zenoh=available"),
        (Some(_), None) => tracing::warn!("Capabilities: Docker=available, Zenoh=unavailable"),
        (None, Some(_)) => tracing::warn!("Capabilities: Docker=unavailable, Zenoh=available"),
        (None, None) => tracing::warn!("Capabilities: Docker=unavailable, Zenoh=unavailable — limited functionality"),
    }

    let state = AppState { docker, ssh, zenoh };
    let app = build_router(state);

    let bind_addr = &config.bind_address;
    let listener = TcpListener::bind(bind_addr).await?;
    tracing::info!("Listening on {bind_addr}");

    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await?;

    Ok(())
}

async fn shutdown_signal() {
    if let Err(e) = tokio::signal::ctrl_c().await {
        tracing::warn!("Failed to install CTRL+C handler: {e}; server will run until killed");
        // Block forever so the server keeps running
        std::future::pending::<()>().await;
    }
    tracing::info!("Shutdown signal received");
}

#[cfg(test)]
mod tests {
    use super::*;
    use alfred_control::api;

    #[test]
    fn test_app_state_construction() {
        // Verify the AppState struct fields compile with correct types.
        // We cannot construct a real AppState without Docker/Zenoh connections,
        // but we can verify the type references compile.
        fn _assert_app_state_fields(state: &AppState) {
            let _docker: &Option<Arc<Docker>> = &state.docker;
            let _ssh: &SshManager = &state.ssh;
            let _zenoh: &Option<Arc<zenoh::Session>> = &state.zenoh;
        }
        // Verify AppState is Clone
        fn _assert_clone<T: Clone>() {}
        _assert_clone::<AppState>();
    }

    #[test]
    fn test_config_defaults() {
        let config = ControlConfig::default();
        assert_eq!(config.base.address_mode, "hostname");
        assert!(!config.base.debug);
        assert!(!config.base.dry_run);
        assert_eq!(config.bind_address, "0.0.0.0:8200");
    }

    #[test]
    fn test_config_loads_with_missing_file() {
        // load_config_layered treats config files as optional (required: false),
        // so a missing path still succeeds using env vars and defaults
        let result: Result<ControlConfig, _> =
            alfred_common::config::load_config_layered(Some("nonexistent_config_path_xyz"), None);
        assert!(
            result.is_ok(),
            "load_config_layered should succeed with missing file (uses defaults): {:?}",
            result.err()
        );
        let config = result.unwrap();
        assert_eq!(config.base.address_mode, "hostname");
    }

    #[test]
    fn test_log_directive_parses() {
        // Verify the exact directive string we use in main() is valid
        let directive: tracing_subscriber::filter::Directive = "alfred=info"
            .parse()
            .expect("valid log directive");
        // If we get here, the parse succeeded
        let _ = directive;
    }

    #[test]
    fn test_router_structure() {
        // Verify the full application router can be constructed
        // (without state, just checking route definitions)
        let _cluster: axum::Router<AppState> = api::cluster::routes();
        let _services: axum::Router<AppState> = api::services::routes();
        let _events: axum::Router<AppState> = api::events::routes();
    }

    #[test]
    fn test_bind_address_is_valid() {
        // Verify the bind address constant is parseable
        let bind_addr = "0.0.0.0:8200";
        let parsed: std::net::SocketAddr = bind_addr.parse().expect("valid socket addr");
        assert_eq!(parsed.port(), 8200);
    }
}
