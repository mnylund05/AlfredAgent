/// Alfred Workstation: unified deployment manager + wake word creator.
///
/// Single binary serving both the deploy manager and wake word creator
/// on port 8000 (replaces the former Python backends).
use std::path::PathBuf;
use std::sync::Arc;

use axum::middleware;
use axum::routing::get;
use axum::Router;
use sqlx::SqlitePool;
use tokio::net::TcpListener;
use tracing_subscriber::EnvFilter;

use alfred_common::ollama::OllamaClient;
use alfred_common::ssh::SshManager;

// Re-use library crate types and modules
use alfred_workstation::{
    AppState, WorkstationConfig,
    db, deploy, wakeword,
};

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

    tracing::info!("Alfred Workstation starting...");

    // Load configuration (common.toml + workstation.toml + .env + env vars)
    let config: WorkstationConfig =
        alfred_common::config::load_config_layered(Some("config/common"), Some("config/workstation"))
            .unwrap_or_default();

    // Validate base configuration (SSH, Ollama, address_mode)
    config.base.validate()?;

    // Initialize cluster topology from config
    alfred_common::cluster_topology::init_topology(config.base.nodes.clone())?;

    // Database
    let db = SqlitePool::connect(&config.database_url).await?;

    // Enable WAL mode for better concurrent read performance
    sqlx::query("PRAGMA journal_mode=WAL")
        .execute(&db)
        .await?;
    sqlx::query("PRAGMA foreign_keys=ON")
        .execute(&db)
        .await?;

    // Run migrations
    db::run_migrations(&db).await?;
    tracing::info!("Database initialized");

    // SSH manager
    let ssh = SshManager::new(&config.base.ssh);

    // Ollama client
    let ollama = OllamaClient::new(&config.base.ollama)?;

    // Docker Swarm manager (optional — server starts even without Docker)
    let swarm = Arc::new(deploy::core::swarm::SwarmManager::new_optional());

    // Phase executor and deployment orchestrator
    let scripts_dir = PathBuf::from(&config.scripts_dir);
    let executor = deploy::core::phase_executor::PhaseExecutor::new(
        ssh.clone(),
        scripts_dir,
        config.deploy.phase_timeout_secs,
        config.deploy.max_output_bytes,
        config.base.dry_run,
    );
    let orchestrator = Arc::new(deploy::core::orchestrator::DeploymentOrchestrator::new(
        db.clone(),
        executor,
    ));

    // Piper TTS client
    let tts = Arc::new(wakeword::core::tts::PiperTts::new(
        config.piper_tts_url.clone(),
    ));

    // Data directory for samples, models, etc.
    let data_dir = PathBuf::from(&config.data_dir);
    tokio::fs::create_dir_all(&data_dir).await?;

    // WebSocket connection manager
    let ws = alfred_web::websocket::ConnectionManager::new();

    let state = AppState {
        db,
        ssh,
        ollama,
        swarm,
        orchestrator,
        tts,
        data_dir,
        ws,
        wakeword_config: config.wakeword.clone(),
        dry_run: config.base.dry_run,
    };

    // Wake word routes merged into a single router to avoid prefix duplication
    let wakeword_routes = Router::new()
        .merge(wakeword::api::samples::routes())
        .merge(wakeword::api::training::routes())
        .merge(wakeword::api::library::routes())
        .merge(wakeword::api::deployment::routes())
        .merge(wakeword::api::generation::routes());

    // API key authentication
    let api_auth = alfred_web::auth::ApiKeyAuth::from_env();

    // Authenticated API routes
    let api_routes = Router::new()
        .nest("/api/cluster", deploy::api::cluster::routes())
        .nest("/api/deployments", deploy::api::deployments::routes())
        .nest("/api/swarm", deploy::api::swarm::routes())
        .nest("/api/rollback", deploy::api::rollback::routes())
        .nest("/api/assistant", deploy::api::assistant::routes())
        .nest("/api/backups", deploy::api::backups::routes())
        .nest("/api/logs", deploy::api::logs::routes())
        .nest("/api/settings", deploy::api::settings::routes())
        .nest("/api/tests", deploy::api::tests::routes())
        .nest("/api/ws", deploy::api::ws::routes())
        .nest("/api/ww", wakeword_routes)
        .layer(middleware::from_fn_with_state(
            api_auth,
            alfred_web::auth::require_api_key,
        ));

    // Build the application router
    let app = Router::new()
        // Authenticated API routes
        .merge(api_routes)
        // Public health checks
        .route("/ping", get(alfred_web::health::ping))
        .route("/api/health", get(alfred_web::health::health))
        // SPA: serve deploy-manager frontend at /
        .fallback_service(alfred_web::spa::serve_spa("static/deploy-manager"))
        // CORS
        .layer(alfred_web::cors::from_env())
        .with_state(state);

    let bind_addr = config.bind_address.as_str();
    let listener = TcpListener::bind(bind_addr).await?;
    tracing::info!("Listening on {bind_addr}");

    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await?;

    Ok(())
}

async fn shutdown_signal() {
    match tokio::signal::ctrl_c().await {
        Ok(()) => {}
        Err(e) => {
            tracing::error!(error = %e, "Failed to install CTRL+C handler, waiting forever");
            // Fall back to waiting indefinitely so the server keeps running
            std::future::pending::<()>().await;
        }
    }
    tracing::info!("Shutdown signal received");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_workstation_config_fields() {
        // Verify WorkstationConfig default construction and field access
        let config = WorkstationConfig::default();
        assert_eq!(config.base.address_mode, "hostname");
        assert!(!config.base.debug);
        assert!(!config.base.dry_run);
        assert_eq!(config.database_url, "sqlite:alfred-workstation.db?mode=rwc");
        assert_eq!(config.bind_address, "0.0.0.0:8000");
        assert!(config.piper_tts_url.is_none());
        assert_eq!(config.data_dir, "data");
        assert_eq!(config.scripts_dir, "scripts");
        assert_eq!(config.deploy.phase_timeout_secs, 3600);
        assert_eq!(config.deploy.max_output_bytes, 50 * 1024 * 1024);
        assert_eq!(config.wakeword.required_sample_rate, 16000);
        assert_eq!(config.wakeword.required_channels, 1);
        assert_eq!(config.wakeword.min_duration_ms, 300);
        assert_eq!(config.wakeword.max_duration_ms, 5000);

        // Verify deploy::core and wakeword::core modules are accessible
        // by checking type sizes (proves compilation)
        assert!(std::mem::size_of::<deploy::core::swarm::SwarmManager>() > 0);
        assert!(std::mem::size_of::<wakeword::core::tts::PiperTts>() > 0);
    }
}
