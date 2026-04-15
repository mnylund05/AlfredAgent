pub mod server;
pub mod chat;
pub mod db;
pub mod vectors;

use std::sync::Arc;

use tokio::sync::broadcast;
use tracing::info;

/// Start all memory/DB role tasks.
pub async fn run(
    shutdown: broadcast::Receiver<()>,
    session: Arc<zenoh::Session>,
    memory_config: crate::MemoryConfig,
    ollama_config: alfred_common::config::OllamaConfig,
) -> anyhow::Result<()> {
    info!("Starting DB/memory role tasks...");

    let (shutdown_tx, _) = broadcast::channel::<()>(1);

    let server_handle = tokio::spawn(server::run(session, shutdown_tx.subscribe(), memory_config, ollama_config));

    // Wait for external shutdown
    let mut shutdown = shutdown;
    let _ = shutdown.recv().await;
    info!("DB/memory role shutting down...");
    let _ = shutdown_tx.send(());

    let _ = server_handle.await;

    info!("DB/memory role stopped");
    Ok(())
}
