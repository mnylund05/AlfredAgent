pub mod scheduler;
pub mod bridge;
#[cfg(feature = "hailo")]
pub mod hailo;
pub mod metrics;
pub mod search;

use std::sync::Arc;

use tokio::sync::{broadcast, mpsc, oneshot};
use tracing::{error, info, warn};

use alfred_common::zenoh_ipc::{
    self, topics,
    InferenceRequest as ZenohInferenceRequest,
    InferenceResult as ZenohInferenceResult,
    MemoryStoreRequest,
};
use search::{SearchConfig, SearxngClient};

/// Inference request sent between AI tasks via typed mpsc channels.
#[derive(Debug)]
pub enum InferenceRequest {
    Ollama {
        prompt: String,
        model: Option<String>,
        reply: tokio::sync::oneshot::Sender<Result<String, String>>,
    },
    /// Ollama inference with additional system context (e.g., web search results).
    OllamaWithContext {
        prompt: String,
        context: String,
        model: Option<String>,
        reply: tokio::sync::oneshot::Sender<Result<String, String>>,
    },
    #[cfg(feature = "hailo")]
    Hailo {
        model: String,
        input: Vec<f32>,
        reply: tokio::sync::oneshot::Sender<Result<Vec<f32>, String>>,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_inference_request_ollama_variant() {
        let (tx, _rx) = tokio::sync::oneshot::channel();
        let req = InferenceRequest::Ollama {
            prompt: "hello".into(),
            model: Some("llama3.2:3b".into()),
            reply: tx,
        };
        match req {
            InferenceRequest::Ollama { prompt, model, .. } => {
                assert_eq!(prompt, "hello");
                assert_eq!(model.as_deref(), Some("llama3.2:3b"));
            }
            _ => panic!("Expected Ollama variant"),
        }
    }

    #[test]
    fn test_inference_request_ollama_with_context_variant() {
        let (tx, _rx) = tokio::sync::oneshot::channel();
        let req = InferenceRequest::OllamaWithContext {
            prompt: "what is the latest on AI?".into(),
            context: "Search results here".into(),
            model: None,
            reply: tx,
        };
        match req {
            InferenceRequest::OllamaWithContext {
                prompt, context, ..
            } => {
                assert_eq!(prompt, "what is the latest on AI?");
                assert_eq!(context, "Search results here");
            }
            _ => panic!("Expected OllamaWithContext variant"),
        }
    }

    #[cfg(feature = "hailo")]
    #[test]
    fn test_inference_request_hailo_variant() {
        let (tx, _rx) = tokio::sync::oneshot::channel();
        let req = InferenceRequest::Hailo {
            model: "resnet50".into(),
            input: vec![1.0, 2.0, 3.0],
            reply: tx,
        };
        match req {
            InferenceRequest::Hailo { model, input, .. } => {
                assert_eq!(model, "resnet50");
                assert_eq!(input.len(), 3);
            }
            _ => panic!("Expected Hailo variant"),
        }
    }

    #[test]
    fn test_inference_request_ollama_default_model_none() {
        let (tx, _rx) = tokio::sync::oneshot::channel();
        let req = InferenceRequest::Ollama {
            prompt: "test".into(),
            model: None,
            reply: tx,
        };
        match req {
            InferenceRequest::Ollama { model, .. } => assert!(model.is_none()),
            _ => panic!("Expected Ollama variant"),
        }
    }

    #[test]
    fn test_inference_topics() {
        let req_topic = topics::subscribe::INFERENCE_REQUEST;
        assert_eq!(req_topic, "alfred/ai-functions/bridge/inference_request");
        let result_topic = topics::subscribe::INFERENCE_RESULT;
        assert_eq!(result_topic, "alfred/ai-functions/bridge/inference_result");
    }

    #[test]
    fn test_zenoh_inference_request_serialization() {
        let req = ZenohInferenceRequest {
            request_id: "req-123".into(),
            prompt: "hello".into(),
            model: Some("llama3.2:3b".into()),
            source_satellite: "alfred-kitchen".into(),
        };
        let serialized = zenoh_ipc::serialize_message(&req).unwrap();
        let deserialized: ZenohInferenceRequest =
            zenoh_ipc::deserialize_message(&serialized).unwrap();
        assert_eq!(deserialized.request_id, "req-123");
        assert_eq!(deserialized.prompt, "hello");
        assert_eq!(deserialized.model.as_deref(), Some("llama3.2:3b"));
        assert_eq!(deserialized.source_satellite, "alfred-kitchen");
    }

    #[test]
    fn test_zenoh_inference_result_serialization() {
        let result = ZenohInferenceResult {
            request_id: "req-123".into(),
            response: "Hello! How can I help?".into(),
            model: "llama3.2:3b".into(),
        };
        let serialized = zenoh_ipc::serialize_message(&result).unwrap();
        let deserialized: ZenohInferenceResult =
            zenoh_ipc::deserialize_message(&serialized).unwrap();
        assert_eq!(deserialized.request_id, "req-123");
        assert_eq!(deserialized.response, "Hello! How can I help?");
    }

    #[test]
    fn test_memory_store_request_construction() {
        let req = MemoryStoreRequest {
            request_id: "req-123-search".into(),
            text: "Web search for \"rust async\": Results here".into(),
            metadata: Some(serde_json::json!({
                "type": "web_search",
                "query": "rust async",
                "urls": ["https://example.com"],
            })),
        };
        assert!(req.request_id.ends_with("-search"));
        assert!(req.text.contains("Web search"));
        let meta = req.metadata.unwrap();
        assert_eq!(meta["type"], "web_search");
    }

    #[test]
    fn test_register_metrics_with_fallback_succeeds() {
        // First registration should succeed
        let result = register_metrics_with_fallback(metrics::AiMetrics::register);
        assert!(result.is_ok());
    }
}

/// Register metrics with Prometheus, falling back to a private registry on conflict.
fn register_metrics_with_fallback<M, F>(register_fn: F) -> anyhow::Result<Arc<M>>
where
    F: Fn(&prometheus::Registry) -> Result<M, prometheus::Error>,
{
    match register_fn(prometheus::default_registry()) {
        Ok(m) => {
            tracing::info!("Metrics registered with Prometheus");
            Ok(Arc::new(m))
        }
        Err(e) => {
            tracing::warn!("Could not register metrics with default registry: {e}");
            let fallback = prometheus::Registry::new();
            match register_fn(&fallback) {
                Ok(m) => Ok(Arc::new(m)),
                Err(e2) => {
                    tracing::error!("Failed to register metrics even on fallback registry: {e2}");
                    Err(anyhow::anyhow!("metrics registration failed: {e2}"))
                }
            }
        }
    }
}

/// Start all AI role tasks.
pub async fn run(
    shutdown: broadcast::Receiver<()>,
    session: Arc<zenoh::Session>,
    ai_config: crate::AiConfig,
    ollama_config: alfred_common::config::OllamaConfig,
) -> anyhow::Result<()> {
    info!("Starting AI role tasks...");

    let (shutdown_tx, _) = broadcast::channel::<()>(16);

    // Register AI metrics with Prometheus and share via Arc
    let ai_metrics = register_metrics_with_fallback(metrics::AiMetrics::register)?;

    // Typed channels for zero-serialization inter-task communication
    let (sched_tx, sched_rx) = mpsc::channel::<InferenceRequest>(128);
    let (bridge_tx, bridge_rx) = mpsc::channel::<InferenceRequest>(128);

    // SearXNG search client for web search augmented inference
    let search_config = SearchConfig {
        searxng_url: ai_config.searxng_url,
        enabled: ai_config.search_enabled,
        max_results: ai_config.search_max_results as usize,
        timeout_secs: ai_config.search_timeout_secs,
        store_in_memory: ai_config.search_store_memory,
    };
    let search_client = Arc::new(
        SearxngClient::new(search_config)
            .map_err(|e| anyhow::anyhow!("Failed to create search client: {e}"))?
    );

    let scheduler_handle = tokio::spawn(scheduler::run(sched_rx, bridge_tx, shutdown_tx.subscribe()));
    let bridge_handle = tokio::spawn(bridge::run(bridge_rx, shutdown_tx.subscribe(), ollama_config, ai_metrics.clone()));
    let zenoh_handle = tokio::spawn(zenoh_inference_bridge(
        session,
        sched_tx,
        search_client,
        shutdown_tx.subscribe(),
        ai_metrics.clone(),
    ));
    let metrics_handle = tokio::spawn(metrics::run(shutdown_tx.subscribe(), ai_metrics));

    // Wait for external shutdown
    let mut shutdown = shutdown;
    let _ = shutdown.recv().await;
    info!("AI role shutting down...");
    let _ = shutdown_tx.send(());

    let _ = tokio::join!(scheduler_handle, bridge_handle, zenoh_handle, metrics_handle);

    info!("AI role stopped");
    Ok(())
}

/// Bridge between Zenoh inference requests and the internal mpsc pipeline.
///
/// Subscribes to inference requests on Zenoh, converts them to internal
/// `InferenceRequest::Ollama` or `InferenceRequest::OllamaWithContext`
/// messages with oneshot reply channels, and publishes results back over Zenoh.
///
/// When search intent is detected in the prompt and search is enabled,
/// queries SearXNG for web results and augments the prompt with search context.
async fn zenoh_inference_bridge(
    session: Arc<zenoh::Session>,
    sched_tx: mpsc::Sender<InferenceRequest>,
    search_client: Arc<SearxngClient>,
    mut shutdown: broadcast::Receiver<()>,
    ai_metrics: Arc<metrics::AiMetrics>,
) {
    info!("Zenoh inference bridge started");

    let sub = match session.declare_subscriber(topics::subscribe::INFERENCE_REQUEST).await {
        Ok(s) => s,
        Err(e) => {
            error!(error = %e, "Failed to subscribe to inference requests");
            let _ = shutdown.recv().await;
            return;
        }
    };

    info!(topic = topics::subscribe::INFERENCE_REQUEST, "Listening for inference requests");

    loop {
        tokio::select! {
            Ok(sample) = sub.recv_async() => {
                let payload = sample.payload().to_bytes();
                let zenoh_req = match zenoh_ipc::deserialize_message::<ZenohInferenceRequest>(&payload) {
                    Ok(r) => r,
                    Err(e) => {
                        warn!(error = %e, "Failed to deserialize inference request");
                        continue;
                    }
                };

                const MAX_PROMPT_BYTES: usize = 32 * 1024; // 32 KB
                if zenoh_req.prompt.len() > MAX_PROMPT_BYTES {
                    warn!(
                        request_id = %zenoh_req.request_id,
                        prompt_len = zenoh_req.prompt.len(),
                        max = MAX_PROMPT_BYTES,
                        "Inference prompt exceeds size limit, rejecting"
                    );
                    continue;
                }

                info!(
                    request_id = %zenoh_req.request_id,
                    source = %zenoh_req.source_satellite,
                    "Received inference request via Zenoh"
                );

                // Detect search intent and optionally augment with web results
                let search_client = search_client.clone();
                let session_clone = session.clone();
                let sched_tx = sched_tx.clone();
                let zenoh_req_clone = zenoh_req.clone();
                let task_metrics = ai_metrics.clone();

                tokio::spawn(async move {
                    let (reply_tx, reply_rx) = oneshot::channel();
                    let inference_start = std::time::Instant::now();

                    // Destructure once to avoid repeated field access and clones
                    let ZenohInferenceRequest { request_id, prompt, model, source_satellite: _ } = zenoh_req_clone;
                    let model_name = model.as_deref().unwrap_or_default().to_string();

                    let search_performed = if search_client.is_enabled()
                        && SearxngClient::detect_search_intent(&prompt)
                    {
                        let query = SearxngClient::extract_search_query(&prompt);
                        info!(request_id = %request_id, query = %query, "Search intent detected, querying SearXNG");
                        task_metrics.search_requests.inc();

                        match search_client.search(&query).await {
                            Ok(results) if !results.is_empty() => {
                                task_metrics.search_hits.inc();
                                let context = SearxngClient::format_search_context(&results);
                                let urls: Vec<String> = results.iter().map(|r| r.url.clone()).collect();

                                let internal_req = InferenceRequest::OllamaWithContext {
                                    prompt: prompt.clone(),
                                    context,
                                    model: model.clone(),
                                    reply: reply_tx,
                                };

                                if let Err(mpsc::error::SendError(req)) = sched_tx.send(internal_req).await {
                                    error!("Scheduler channel closed");
                                    if let InferenceRequest::OllamaWithContext { reply, .. } = req {
                                        if reply.send(Err("Scheduler unavailable".into())).is_err() {
                                            warn!("Reply channel also closed, inference result lost");
                                        }
                                    }
                                    return;
                                }

                                Some((query, urls))
                            }
                            Ok(_) => {
                                info!(request_id = %request_id, "Search returned no results, falling back to plain Ollama");
                                if send_plain_ollama(&sched_tx, prompt.clone(), model.clone(), reply_tx).await.is_err() {
                                    return;
                                }
                                Some((query, vec![]))
                            }
                            Err(e) => {
                                task_metrics.search_failures.inc();
                                warn!(request_id = %request_id, error = %e, "Search failed, falling back to plain Ollama");
                                if send_plain_ollama(&sched_tx, prompt.clone(), model.clone(), reply_tx).await.is_err() {
                                    return;
                                }
                                Some((query, vec![]))
                            }
                        }
                    } else {
                        let internal_req = InferenceRequest::Ollama {
                            prompt: prompt.clone(),
                            model: model.clone(),
                            reply: reply_tx,
                        };
                        if sched_tx.send(internal_req).await.is_err() {
                            error!("Scheduler channel closed");
                            return;
                        }
                        None
                    };

                    // Await inference reply and publish result over Zenoh
                    match reply_rx.await {
                        Ok(Ok(response)) => {
                            let elapsed = inference_start.elapsed().as_secs_f64();
                            task_metrics.inference_requests.with_label_values(&["ollama", "ok"]).inc();
                            task_metrics.inference_duration.with_label_values(&["ollama"]).observe(elapsed);
                            let result = ZenohInferenceResult {
                                request_id: request_id.clone(),
                                response: response.clone(),
                                model: model_name,
                            };
                            let topic = topics::publish::inference_result();
                            if let Err(e) = zenoh_ipc::publish_message(&session_clone, &topic, &result).await {
                                error!(request_id = %request_id, error = %e, "Failed to publish inference result");
                            } else {
                                info!(request_id = %request_id, "Published inference result");
                            }

                            // Store search results in memory service if search was performed
                            if let Some((query, urls)) = search_performed {
                                if search_client.store_in_memory() {
                                    store_search_in_memory(
                                        &session_clone,
                                        &request_id,
                                        &query,
                                        &urls,
                                        &response,
                                    ).await;
                                }
                            }
                        }
                        Ok(Err(e)) => {
                            task_metrics.inference_requests.with_label_values(&["ollama", "error"]).inc();
                            error!(request_id = %request_id, error = %e, "Inference failed");
                        }
                        Err(_) => {
                            task_metrics.inference_requests.with_label_values(&["ollama", "error"]).inc();
                            error!(request_id = %request_id, "Reply channel dropped");
                        }
                    }
                });
            }
            _ = shutdown.recv() => {
                info!("Zenoh inference bridge stopping");
                break;
            }
        }
    }

    info!("Zenoh inference bridge stopped");
}

/// Store search results and the AI response in the memory service via Zenoh.
async fn store_search_in_memory(
    session: &zenoh::Session,
    request_id: &str,
    query: &str,
    urls: &[String],
    response: &str,
) {
    let store_req = MemoryStoreRequest {
        request_id: format!("{request_id}-search"),
        text: format!("Web search for \"{query}\": {response}"),
        metadata: Some(serde_json::json!({
            "type": "web_search",
            "query": query,
            "urls": urls,
        })),
    };

    let topic = topics::subscribe::MEMORY_STORE;
    if let Err(e) = zenoh_ipc::publish_message(session, topic, &store_req).await {
        warn!(request_id = %request_id, error = %e, "Failed to store search in memory");
    } else {
        info!(request_id = %request_id, "Stored search results in memory");
    }
}

/// Send a plain Ollama inference request through the scheduler channel.
/// Returns `Err(())` if the channel is closed (caller should return early).
async fn send_plain_ollama(
    sched_tx: &mpsc::Sender<InferenceRequest>,
    prompt: String,
    model: Option<String>,
    reply: oneshot::Sender<Result<String, String>>,
) -> Result<(), ()> {
    let req = InferenceRequest::Ollama { prompt, model, reply };
    if let Err(mpsc::error::SendError(req)) = sched_tx.send(req).await {
        error!("Scheduler channel closed");
        if let InferenceRequest::Ollama { reply, .. } = req {
            let _ = reply.send(Err("Scheduler unavailable".into()));
        }
        return Err(());
    }
    Ok(())
}
