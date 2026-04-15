/// Alfred Agent: per-node cluster agent with feature-flagged roles.
///
/// A single binary that runs all services for a node's role as tokio tasks.
/// Roles are selected via --roles flag and compile-time feature flags.
/// Multiple roles can run concurrently (e.g., `--roles ai,satellite`).
/// All roles share a single Zenoh session for cluster communication.
use clap::Parser;
use tokio::sync::broadcast;
use tokio::task::JoinHandle;
use tracing_subscriber::EnvFilter;

use alfred_common::zenoh_ipc;

// Import all types from the library crate
use alfred_agent::config::*;
use alfred_agent::health;
use alfred_agent::metrics;

#[cfg(feature = "speech")]
use alfred_agent::speech;

#[cfg(feature = "ai")]
use alfred_agent::ai;

#[cfg(feature = "satellite")]
use alfred_agent::satellite;

#[cfg(feature = "db")]
use alfred_agent::memory;

// ---------------------------------------------------------------------------
// CLI and role definitions
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
enum Role {
    Speech,
    Ai,
    Satellite,
    Db,
    Jetson,
}

impl Role {
    fn as_str(self) -> &'static str {
        match self {
            Role::Speech => "speech",
            Role::Ai => "ai",
            Role::Satellite => "satellite",
            Role::Db => "db",
            Role::Jetson => "jetson",
        }
    }
}

/// Build a combined role string for heartbeats (e.g., "ai+satellite").
fn combined_role_string(roles: &[Role]) -> String {
    roles
        .iter()
        .map(|r| r.as_str())
        .collect::<Vec<_>>()
        .join("+")
}

#[derive(Parser)]
#[command(name = "alfred-agent", about = "Alfred per-node cluster agent")]
struct Args {
    /// Node roles to run (comma-separated, e.g. "ai,satellite")
    #[arg(long, alias = "role", value_delimiter = ',', required = true)]
    roles: Vec<Role>,

    /// Path to configuration file
    #[arg(long, default_value = "config.toml")]
    config: String,

    /// Port for the metrics/health HTTP server
    #[arg(long, default_value = "9100")]
    metrics_port: u16,
}

fn main() -> anyhow::Result<()> {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?
        .block_on(async_main())
}

async fn async_main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::from_default_env().add_directive("alfred=info".parse().expect("valid log directive")),
        )
        .init();

    let args = Args::parse();

    // Validate no duplicate roles
    let mut seen = std::collections::HashSet::new();
    for role in &args.roles {
        if !seen.insert(role.as_str()) {
            anyhow::bail!("Duplicate role: {}", role.as_str());
        }
    }

    let role_string = combined_role_string(&args.roles);
    tracing::info!(roles = %role_string, "Alfred Agent starting...");

    // Load configuration (common.toml + agent.toml + .env + env vars)
    let config: AgentConfig =
        alfred_common::config::load_config_layered(Some("config/common"), Some("config/agent"))
            .unwrap_or_default();

    // Validate base configuration (SSH, Ollama, address_mode)
    config.base.validate()?;

    // Initialize cluster topology from config
    alfred_common::cluster_topology::init_topology(config.base.nodes.clone())?;

    // CLI --metrics-port overrides config if explicitly provided
    let metrics_port = if args.metrics_port != 9100 { args.metrics_port } else { config.metrics_port };

    // Open Zenoh session (shared across all tasks)
    let zenoh_session = zenoh_ipc::create_session(&config.base.zenoh)
        .await
        .map_err(|e| anyhow::anyhow!("Zenoh session failed: {e}"))?;

    let (shutdown_tx, _) = broadcast::channel::<()>(16);

    // Start metrics/health server (all roles)
    let metrics_handle = tokio::spawn(metrics::serve(
        metrics_port,
        shutdown_tx.subscribe(),
    ));

    // Start Zenoh heartbeat publisher (all roles)
    let heartbeat_handle = tokio::spawn(health::publish_heartbeats(
        zenoh_session.clone(),
        role_string,
        shutdown_tx.subscribe(),
        config.heartbeat_interval_secs,
    ));

    // Start role-specific tasks
    let mut role_handles: Vec<JoinHandle<()>> = Vec::new();

    for role in &args.roles {
        let role_shutdown = shutdown_tx.subscribe();
        let session = zenoh_session.clone();

        let handle = match role {
            #[cfg(feature = "speech")]
            Role::Speech => {
                let speech_cfg = config.speech.clone();
                let ollama_cfg = config.base.ollama.clone();
                tokio::spawn(async move {
                    speech::run(role_shutdown, session, speech_cfg, ollama_cfg)
                        .await
                        .unwrap_or_else(|e| tracing::error!("Speech role error: {e}"));
                })
            }
            #[cfg(not(feature = "speech"))]
            Role::Speech => {
                anyhow::bail!("Speech role requires the 'speech' feature flag. Build with: cargo build --features speech");
            }

            #[cfg(feature = "ai")]
            Role::Ai => {
                let ai_cfg = config.ai.clone();
                let ollama_cfg = config.base.ollama.clone();
                tokio::spawn(async move {
                    ai::run(role_shutdown, session, ai_cfg, ollama_cfg)
                        .await
                        .unwrap_or_else(|e| tracing::error!("AI role error: {e}"));
                })
            }
            #[cfg(not(feature = "ai"))]
            Role::Ai => {
                anyhow::bail!("AI role requires the 'ai' feature flag. Build with: cargo build --features ai");
            }

            #[cfg(feature = "satellite")]
            Role::Satellite => {
                let sat_cfg = config.satellite.clone();
                tokio::spawn(async move {
                    satellite::run(role_shutdown, session, sat_cfg)
                        .await
                        .unwrap_or_else(|e| tracing::error!("Satellite role error: {e}"));
                })
            }
            #[cfg(not(feature = "satellite"))]
            Role::Satellite => {
                anyhow::bail!("Satellite role requires the 'satellite' feature flag. Build with: cargo build --features satellite");
            }

            #[cfg(feature = "db")]
            Role::Db => {
                let mem_cfg = config.memory.clone();
                let ollama_cfg = config.base.ollama.clone();
                tokio::spawn(async move {
                    memory::run(role_shutdown, session, mem_cfg, ollama_cfg)
                        .await
                        .unwrap_or_else(|e| tracing::error!("DB role error: {e}"));
                })
            }
            #[cfg(not(feature = "db"))]
            Role::Db => {
                anyhow::bail!("DB role requires the 'db' feature flag. Build with: cargo build --features db");
            }

            // Jetson role has no extra dependencies (feature `jetson = []`),
            // so it's always available — just runs metrics + health.
            Role::Jetson => tokio::spawn(async move {
                drop(session); // session unused for Jetson role (heartbeats handled separately)
                tracing::info!("Jetson role active (metrics + health only)");
                let mut shutdown = role_shutdown;
                let _ = shutdown.recv().await;
            }),
        };

        role_handles.push(handle);
    }

    // Wait for shutdown signal
    shutdown_signal().await;
    tracing::info!("Shutdown signal received, stopping agent...");
    let _ = shutdown_tx.send(());

    // Await all role handles
    for handle in role_handles {
        if let Err(e) = handle.await {
            tracing::error!(error = %e, "Role task terminated unexpectedly");
        }
    }
    let (metrics_result, heartbeat_result) = tokio::join!(metrics_handle, heartbeat_handle);
    if let Err(e) = metrics_result {
        tracing::error!(error = %e, "Metrics task terminated unexpectedly");
    }
    if let Err(e) = heartbeat_result {
        tracing::error!(error = %e, "Heartbeat task terminated unexpectedly");
    }

    tracing::info!("Alfred Agent stopped");
    Ok(())
}

async fn shutdown_signal() {
    if let Err(e) = tokio::signal::ctrl_c().await {
        tracing::error!(error = %e, "Failed to install CTRL+C handler, shutting down");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_role_as_str() {
        assert_eq!(Role::Speech.as_str(), "speech");
        assert_eq!(Role::Ai.as_str(), "ai");
        assert_eq!(Role::Satellite.as_str(), "satellite");
        assert_eq!(Role::Db.as_str(), "db");
        assert_eq!(Role::Jetson.as_str(), "jetson");
    }

    #[test]
    fn test_all_roles_unique() {
        let roles = [Role::Speech, Role::Ai, Role::Satellite, Role::Db, Role::Jetson];
        let strs: Vec<&str> = roles.iter().map(|r| r.as_str()).collect();
        let mut deduped = strs.clone();
        deduped.sort();
        deduped.dedup();
        assert_eq!(strs.len(), deduped.len(), "Role::as_str() values must be unique");
    }

    #[test]
    fn test_combined_role_string_single() {
        assert_eq!(combined_role_string(&[Role::Ai]), "ai");
        assert_eq!(combined_role_string(&[Role::Satellite]), "satellite");
    }

    #[test]
    fn test_combined_role_string_multiple() {
        assert_eq!(combined_role_string(&[Role::Ai, Role::Satellite]), "ai+satellite");
        assert_eq!(
            combined_role_string(&[Role::Speech, Role::Db, Role::Jetson]),
            "speech+db+jetson"
        );
    }

    // --- Multi-role combination tests ---

    #[test]
    fn test_combined_role_string_empty() {
        assert_eq!(combined_role_string(&[]), "");
    }

    #[test]
    fn test_combined_role_string_all_roles() {
        let all_roles = vec![Role::Speech, Role::Ai, Role::Satellite, Role::Db, Role::Jetson];
        let result = combined_role_string(&all_roles);
        assert_eq!(result, "speech+ai+satellite+db+jetson");
        // Verify all roles are present
        assert_eq!(result.split('+').count(), 5);
    }

    #[test]
    fn test_combined_role_string_ai_satellite() {
        // Most common multi-role combo: alfred-ai-functions runs ai+satellite
        let result = combined_role_string(&[Role::Ai, Role::Satellite]);
        assert_eq!(result, "ai+satellite");
    }

    #[test]
    fn test_duplicate_detection() {
        let roles = [Role::Ai, Role::Satellite, Role::Ai];
        let mut seen = std::collections::HashSet::new();
        let mut has_dup = false;
        for role in &roles {
            if !seen.insert(role.as_str()) {
                has_dup = true;
                break;
            }
        }
        assert!(has_dup, "Should detect duplicate Ai role");
    }

    #[test]
    fn test_no_duplicate_in_valid_combo() {
        let roles = [Role::Ai, Role::Satellite];
        let mut seen = std::collections::HashSet::new();
        for role in &roles {
            assert!(seen.insert(role.as_str()), "Unexpected duplicate: {}", role.as_str());
        }
    }

    #[test]
    fn test_role_as_str_matches_valueenum() {
        // Verify Role::as_str matches what would be parsed from CLI
        assert_eq!(Role::Speech.as_str(), "speech");
        assert_eq!(Role::Ai.as_str(), "ai");
        assert_eq!(Role::Satellite.as_str(), "satellite");
        assert_eq!(Role::Db.as_str(), "db");
        assert_eq!(Role::Jetson.as_str(), "jetson");
    }

    #[test]
    fn test_combined_role_string_preserves_order() {
        // Order should be preserved as specified
        let result1 = combined_role_string(&[Role::Ai, Role::Satellite]);
        let result2 = combined_role_string(&[Role::Satellite, Role::Ai]);
        assert_eq!(result1, "ai+satellite");
        assert_eq!(result2, "satellite+ai");
        assert_ne!(result1, result2, "Order should be preserved");
    }
}
