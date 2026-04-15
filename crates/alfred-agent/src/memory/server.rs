// Memory service Zenoh subscriber.
//
// Replaces the HTTP server with Zenoh pub/sub for memory operations.
// Subscribes to chat requests, store requests, search requests, and delete requests.
// Publishes chat responses and search responses.

use std::sync::Arc;
use std::time::Duration;

use tokio::sync::{broadcast, Mutex};
use tokio::time::Instant;
use tracing::{error, info, warn};

use super::db;
use super::vectors::ChromaClient;

use alfred_common::cluster_topology;
use alfred_common::config::OllamaConfig;
use alfred_common::ollama::OllamaClient;
use alfred_common::zenoh_ipc::{
    self, topics, MemoryChatRequest, MemoryChatResponse, MemoryDeleteRequest,
    MemorySearchRequest, MemorySearchResponse, MemoryStoreRequest,
};

/// Build the default PostgreSQL URL from cluster topology.
fn default_postgres_url() -> String {
    let ip = cluster_topology::get_node_ip("alfred-db").unwrap_or_else(|_| {
        tracing::warn!("alfred-db not found in topology, using compiled-in default IP");
        "192.168.8.32"
    });
    format!("postgres://alfred:alfred@{ip}:5432/alfred")
}

/// Cached ChromaDB availability state.
struct ChromaAvailability {
    available: bool,
    last_checked: Instant,
}

/// Check ChromaDB availability using a cached result (re-checked every 60s).
async fn check_chroma_available(
    chroma: &ChromaClient,
    cache: &Mutex<ChromaAvailability>,
) -> bool {
    let mut c = cache.lock().await;
    if c.last_checked.elapsed() > Duration::from_secs(60) {
        c.available = chroma.is_available().await;
        c.last_checked = Instant::now();
    }
    c.available
}

/// Build the default ChromaDB URL from cluster topology.
///
/// Default URL uses HTTP for internal LAN. Override with HTTPS via
/// `ALFRED_MEMORY__CHROMADB_URL` or `config/agent.toml` `[memory] chromadb_url`.
fn default_chromadb_url() -> String {
    let ip = cluster_topology::get_node_ip("alfred-db").unwrap_or_else(|_| {
        tracing::warn!("alfred-db not found in topology, using compiled-in default IP");
        "192.168.8.32"
    });
    format!("http://{ip}:8000")
}

/// Run the memory service as a Zenoh subscriber.
pub async fn run(
    session: Arc<zenoh::Session>,
    mut shutdown: broadcast::Receiver<()>,
    memory_config: crate::MemoryConfig,
    ollama_config: OllamaConfig,
) {
    info!("Memory server task started");

    let postgres_url = memory_config.postgres_url
        .unwrap_or_else(|| {
            warn!("ALFRED_MEMORY__POSTGRES_URL not set, falling back to default topology-based URL");
            default_postgres_url()
        });

    let pool = match sqlx::postgres::PgPoolOptions::new()
        .max_connections(memory_config.pool_max_connections)
        .acquire_timeout(Duration::from_secs(memory_config.pool_timeout_secs))
        .connect(&postgres_url)
        .await
    {
        Ok(p) => p,
        Err(e) => {
            error!(error = %e, "Memory server: failed to connect to PostgreSQL");
            let _ = shutdown.recv().await;
            return;
        }
    };

    // Initialize schema
    if let Err(e) = db::init_schema(&pool).await {
        error!(error = %e, "Memory server: schema init failed, cannot continue");
        pool.close().await;
        let _ = shutdown.recv().await;
        return;
    }

    let ollama = match OllamaClient::new(&ollama_config) {
        Ok(c) => c,
        Err(e) => {
            error!(error = %e, "Memory server: failed to create Ollama client");
            pool.close().await;
            let _ = shutdown.recv().await;
            return;
        }
    };

    let chroma_url = memory_config.chromadb_url
        .unwrap_or_else(default_chromadb_url);
    let chroma = ChromaClient::new(&chroma_url, "alfred_memories");

    // Cached ChromaDB availability (re-checked every 60 seconds)
    let chroma_cache = Arc::new(Mutex::new(ChromaAvailability {
        available: false,
        last_checked: Instant::now() - Duration::from_secs(120), // Force immediate check
    }));

    // Check ChromaDB availability at startup
    {
        let available = chroma.is_available().await;
        let mut cache = chroma_cache.lock().await;
        cache.available = available;
        cache.last_checked = Instant::now();
        if available {
            info!("ChromaDB available for vector search");
        } else {
            warn!("ChromaDB not available, falling back to text search only");
        }
    }

    let chroma_cache_ref = chroma_cache.clone();

    // Declare Zenoh subscribers
    let chat_sub = match session.declare_subscriber(topics::subscribe::MEMORY_CHAT_REQUEST).await {
        Ok(s) => s,
        Err(e) => {
            error!(error = %e, "Failed to subscribe to memory chat requests");
            pool.close().await;
            return;
        }
    };

    let store_sub = match session.declare_subscriber(topics::subscribe::MEMORY_STORE).await {
        Ok(s) => s,
        Err(e) => {
            error!(error = %e, "Failed to subscribe to memory store requests");
            pool.close().await;
            return;
        }
    };

    let search_sub = match session.declare_subscriber(topics::subscribe::MEMORY_SEARCH).await {
        Ok(s) => s,
        Err(e) => {
            error!(error = %e, "Failed to subscribe to memory search requests");
            pool.close().await;
            return;
        }
    };

    let delete_sub = match session.declare_subscriber(topics::subscribe::MEMORY_DELETE).await {
        Ok(s) => s,
        Err(e) => {
            error!(error = %e, "Failed to subscribe to memory delete requests");
            pool.close().await;
            return;
        }
    };

    info!("Memory server subscribed to Zenoh topics");

    // Background reconciliation: retry ChromaDB indexing for flagged memories
    let reindex_pool = pool.clone();
    let reindex_chroma = ChromaClient::new(&chroma_url, "alfred_memories");
    let reindex_cache = chroma_cache.clone();
    let mut reindex_shutdown = shutdown.resubscribe();
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(300)); // 5 minutes
        loop {
            tokio::select! {
                _ = interval.tick() => {
                    if !check_chroma_available(&reindex_chroma, &reindex_cache).await {
                        continue;
                    }
                    match db::get_needs_reindex(&reindex_pool, 50).await {
                        Ok(memories) if memories.is_empty() => {}
                        Ok(memories) => {
                            info!(count = memories.len(), "Reconciling ChromaDB index");
                            for mem in memories {
                                if let Err(e) = reindex_chroma.add_documents(
                                    vec![mem.id.to_string()],
                                    vec![mem.text.clone()],
                                    None,
                                    mem.metadata.map(|m| vec![m]),
                                ).await {
                                    warn!(memory_id = mem.id, error = %e, "Reindex failed, will retry");
                                } else if let Err(e) = db::clear_needs_reindex(&reindex_pool, mem.id).await {
                                    error!(memory_id = mem.id, error = %e, "Failed to clear reindex flag");
                                }
                            }
                        }
                        Err(e) => {
                            warn!(error = %e, "Failed to query memories needing reindex");
                        }
                    }
                }
                _ = reindex_shutdown.recv() => break,
            }
        }
    });

    loop {
        tokio::select! {
            // Chat request
            Ok(sample) = chat_sub.recv_async() => {
                let payload = sample.payload().to_bytes();
                match zenoh_ipc::deserialize_message::<MemoryChatRequest>(&payload) {
                    Ok(req) => {
                        info!(request_id = %req.request_id, session_id = %req.session_id, "Processing chat request");

                        match super::chat::process_chat(
                            &pool,
                            &chroma,
                            &ollama,
                            &req.session_id,
                            &req.message,
                            5,
                            20,
                        ).await {
                            Ok(response) => {
                                let resp = MemoryChatResponse {
                                    request_id: req.request_id.clone(),
                                    session_id: req.session_id,
                                    response,
                                };
                                let topic = topics::publish::memory_chat_response();
                                if let Err(e) = zenoh_ipc::publish_message(&session, &topic, &resp).await {
                                    error!(request_id = %req.request_id, error = %e, "Failed to publish chat response");
                                }
                            }
                            Err(e) => {
                                error!(request_id = %req.request_id, error = %e, "Chat processing failed");
                            }
                        }
                    }
                    Err(e) => warn!(error = %e, "Failed to deserialize chat request"),
                }
            }

            // Store memory request
            Ok(sample) = store_sub.recv_async() => {
                let payload = sample.payload().to_bytes();
                match zenoh_ipc::deserialize_message::<MemoryStoreRequest>(&payload) {
                    Ok(req) => {
                        info!(request_id = %req.request_id, "Storing memory");
                        match db::store_memory(&pool, &req.text, req.metadata.as_ref()).await {
                            Ok(id) => {
                                info!(request_id = %req.request_id, memory_id = id, "Memory stored");

                                // Also index in ChromaDB if available (cached check)
                                if check_chroma_available(&chroma, &chroma_cache_ref).await {
                                    if let Err(e) = chroma.add_documents(
                                        vec![id.to_string()],
                                        vec![req.text.clone()],
                                        None, // embeddings computed by ChromaDB
                                        req.metadata.map(|m| vec![m]),
                                    ).await {
                                        warn!(error = %e, "Failed to index in ChromaDB, flagging for reindex");
                                        if let Err(e2) = db::mark_needs_reindex(&pool, id).await {
                                            error!(error = %e2, "Failed to flag memory for reindex");
                                        }
                                    }
                                }
                            }
                            Err(e) => error!(request_id = %req.request_id, error = %e, "Memory storage failed"),
                        }
                    }
                    Err(e) => warn!(error = %e, "Failed to deserialize store request"),
                }
            }

            // Search request — try ChromaDB first, fall back to text search
            Ok(sample) = search_sub.recv_async() => {
                let payload = sample.payload().to_bytes();
                match zenoh_ipc::deserialize_message::<MemorySearchRequest>(&payload) {
                    Ok(req) => {
                        info!(request_id = %req.request_id, query = %req.query, "Processing search request");
                        let limit = req.limit.unwrap_or(10);

                        // Try ChromaDB vector search first, fall back to PostgreSQL ILIKE
                        let json_results = if check_chroma_available(&chroma, &chroma_cache_ref).await {
                            match chroma.query_by_text(&req.query, limit as usize).await {
                                Ok(results) => {
                                    info!(
                                        request_id = %req.request_id,
                                        count = results.len(),
                                        "ChromaDB vector search returned results"
                                    );
                                    results.iter().map(|r| serde_json::json!({
                                        "id": r.id,
                                        "text": r.document,
                                        "metadata": r.metadata,
                                        "distance": r.distance,
                                    })).collect::<Vec<_>>()
                                }
                                Err(e) => {
                                    warn!(
                                        request_id = %req.request_id,
                                        error = %e,
                                        "ChromaDB search failed, falling back to text search"
                                    );
                                    // Fall through to text search
                                    match db::search_memories(&pool, &req.query, limit).await {
                                        Ok(results) => results.iter().map(|m| serde_json::json!({
                                            "id": m.id,
                                            "text": m.text,
                                            "metadata": m.metadata,
                                            "created_at": m.created_at.to_rfc3339(),
                                        })).collect::<Vec<_>>(),
                                        Err(e) => {
                                            error!(request_id = %req.request_id, error = %e, "Memory search failed");
                                            continue;
                                        }
                                    }
                                }
                            }
                        } else {
                            match db::search_memories(&pool, &req.query, limit).await {
                                Ok(results) => results.iter().map(|m| serde_json::json!({
                                    "id": m.id,
                                    "text": m.text,
                                    "metadata": m.metadata,
                                    "created_at": m.created_at.to_rfc3339(),
                                })).collect::<Vec<_>>(),
                                Err(e) => {
                                    error!(request_id = %req.request_id, error = %e, "Memory search failed");
                                    continue;
                                }
                            }
                        };

                        let resp = MemorySearchResponse {
                            request_id: req.request_id.clone(),
                            results: json_results,
                        };
                        let topic = topics::publish::memory_search_response();
                        if let Err(e) = zenoh_ipc::publish_message(&session, &topic, &resp).await {
                            error!(request_id = %req.request_id, error = %e, "Failed to publish search response");
                        }
                    }
                    Err(e) => warn!(error = %e, "Failed to deserialize search request"),
                }
            }

            // Delete memory request
            Ok(sample) = delete_sub.recv_async() => {
                let payload = sample.payload().to_bytes();
                match zenoh_ipc::deserialize_message::<MemoryDeleteRequest>(&payload) {
                    Ok(req) => {
                        info!(request_id = %req.request_id, memory_id = req.memory_id, "Deleting memory");
                        match db::delete_memory(&pool, req.memory_id).await {
                            Ok(true) => {
                                info!(request_id = %req.request_id, memory_id = req.memory_id, "Memory deleted");

                                // Also remove from ChromaDB if available (use cached availability)
                                if check_chroma_available(&chroma, &chroma_cache_ref).await {
                                    if let Err(e) = chroma.delete(vec![req.memory_id.to_string()]).await {
                                        warn!(error = %e, "Failed to delete from ChromaDB");
                                    }
                                }
                            }
                            Ok(false) => {
                                warn!(request_id = %req.request_id, memory_id = req.memory_id, "Memory not found");
                            }
                            Err(e) => {
                                error!(request_id = %req.request_id, error = %e, "Memory deletion failed");
                            }
                        }
                    }
                    Err(e) => warn!(error = %e, "Failed to deserialize delete request"),
                }
            }

            _ = shutdown.recv() => {
                info!("Memory server shutting down");
                break;
            }
        }
    }

    pool.close().await;
    info!("Memory server task stopped");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_default_postgres_url_uses_topology() {
        let url = default_postgres_url();
        // Should contain the alfred-db node IP from cluster topology
        assert!(url.starts_with("postgres://alfred:alfred@"));
        assert!(url.contains("192.168.8.32"));
        assert!(url.ends_with(":5432/alfred"));
    }

    #[test]
    fn test_default_ollama_config_host() {
        let config = OllamaConfig::default();
        // Default Ollama host from compiled-in defaults
        assert!(config.host.starts_with("http://"));
        assert!(config.host.contains("localhost") || config.host.contains("11434"));
    }

    #[test]
    fn test_default_chromadb_url_uses_topology() {
        let url = default_chromadb_url();
        // Should contain the alfred-db node IP from cluster topology
        assert!(url.starts_with("http://"));
        assert!(url.contains("192.168.8.32"));
        assert!(url.ends_with(":8000"));
    }

    #[test]
    fn test_memory_config_defaults() {
        let config = crate::MemoryConfig::default();
        // No postgres/chromadb URLs set by default (falls back to topology-derived)
        assert!(config.postgres_url.is_none());
        assert!(config.chromadb_url.is_none());
        assert_eq!(config.pool_max_connections, 5);
        assert_eq!(config.pool_timeout_secs, 10);
    }

    #[test]
    fn test_memory_config_with_explicit_urls() {
        let config = crate::MemoryConfig {
            postgres_url: Some("postgres://test:test@localhost:5432/test".into()),
            chromadb_url: Some("http://custom-chroma:9000".into()),
            ..Default::default()
        };
        assert_eq!(config.postgres_url.unwrap(), "postgres://test:test@localhost:5432/test");
        assert_eq!(config.chromadb_url.unwrap(), "http://custom-chroma:9000");
    }

    #[test]
    fn test_default_urls_are_valid_format() {
        let postgres = default_postgres_url();
        assert!(postgres.starts_with("postgres://"), "Postgres URL should start with postgres://");

        let chroma = default_chromadb_url();
        assert!(chroma.starts_with("http://"), "ChromaDB URL should start with http://");
    }
}
