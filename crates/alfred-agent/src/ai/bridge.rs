// Ollama bridge.
//
// Ported from `ollama-bridge/main.py`.
// Forwards inference requests to the Ollama API on the Jetson node.

use std::sync::Arc;

use alfred_common::config::OllamaConfig;
use alfred_common::ollama::{ChatMessage, OllamaClient};
use tokio::sync::{broadcast, mpsc};
use tracing::{error, info, warn};

use super::InferenceRequest;
use super::metrics::AiMetrics;

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::sync::broadcast;

    #[tokio::test]
    async fn test_bridge_shutdown() {
        let (_tx, rx) = mpsc::channel::<InferenceRequest>(1);
        let (shutdown_tx, _) = broadcast::channel::<()>(1);
        let shutdown_rx = shutdown_tx.subscribe();
        let registry = prometheus::Registry::new();
        let metrics = Arc::new(AiMetrics::register(&registry).unwrap());
        let handle = tokio::spawn(run(rx, shutdown_rx, OllamaConfig::default(), metrics));
        // Signal shutdown immediately
        let _ = shutdown_tx.send(());
        handle.await.unwrap();
    }

    #[tokio::test]
    async fn test_bridge_channel_accepts_requests() {
        // Verify the mpsc channel can transport InferenceRequest values
        let (tx, mut rx) = mpsc::channel::<InferenceRequest>(1);
        let (reply_tx, _reply_rx) = tokio::sync::oneshot::channel();
        tx.send(InferenceRequest::Ollama {
            prompt: "test".into(),
            model: None,
            reply: reply_tx,
        })
        .await
        .unwrap();

        let received = rx.recv().await;
        assert!(received.is_some());
        match received.unwrap() {
            InferenceRequest::Ollama { prompt, .. } => assert_eq!(prompt, "test"),
            _ => panic!("Expected Ollama variant"),
        }
    }

    #[tokio::test]
    async fn test_bridge_channel_accepts_ollama_with_context() {
        let (tx, mut rx) = mpsc::channel::<InferenceRequest>(1);
        let (reply_tx, _reply_rx) = tokio::sync::oneshot::channel();
        tx.send(InferenceRequest::OllamaWithContext {
            prompt: "what is the latest on Rust?".into(),
            context: "[1] Rust 2026 edition released".into(),
            model: Some("llama3.2:3b".into()),
            reply: reply_tx,
        })
        .await
        .unwrap();

        let received = rx.recv().await;
        assert!(received.is_some());
        match received.unwrap() {
            InferenceRequest::OllamaWithContext {
                prompt,
                context,
                model,
                ..
            } => {
                assert_eq!(prompt, "what is the latest on Rust?");
                assert_eq!(context, "[1] Rust 2026 edition released");
                assert_eq!(model.as_deref(), Some("llama3.2:3b"));
            }
            _ => panic!("Expected OllamaWithContext variant"),
        }
    }
}

/// Run the Ollama bridge task.
pub async fn run(
    mut requests: mpsc::Receiver<InferenceRequest>,
    mut shutdown: broadcast::Receiver<()>,
    config: OllamaConfig,
    metrics: Arc<AiMetrics>,
) {
    info!("Ollama bridge task started");

    let client = match OllamaClient::new(&config) {
        Ok(c) => c,
        Err(e) => {
            error!(error = %e, "Failed to create Ollama client");
            let _ = shutdown.recv().await;
            return;
        }
    };

    // Check initial connectivity
    if client.is_available().await {
        info!(host = %config.host, model = %config.model, "Ollama connection established");
    } else {
        warn!(host = %config.host, "Ollama not reachable, will retry on requests");
    }

    loop {
        tokio::select! {
            Some(req) = requests.recv() => {
                match req {
                    InferenceRequest::Ollama { prompt, model, reply } => {
                        let messages = vec![ChatMessage {
                            role: "user".to_string(),
                            content: prompt,
                        }];
                        execute_ollama_chat(&client, &metrics, messages, model.as_deref(), reply).await;
                    }
                    InferenceRequest::OllamaWithContext { prompt, context, model, reply } => {
                        let messages = vec![
                            ChatMessage {
                                role: "system".to_string(),
                                content: context,
                            },
                            ChatMessage {
                                role: "user".to_string(),
                                content: prompt,
                            },
                        ];
                        execute_ollama_chat(&client, &metrics, messages, model.as_deref(), reply).await;
                    }
                    #[cfg(feature = "hailo")]
                    InferenceRequest::Hailo { model, input, reply } => {
                        warn!(model, input_len = input.len(), "Hailo inference requested but not implemented");
                        let _ = reply.send(Err("Hailo inference not yet available".to_string()));
                    }
                }
            }
            _ = shutdown.recv() => {
                info!("Ollama bridge task stopping");
                break;
            }
        }
    }
}

/// Shared Ollama chat execution: send messages, record metrics, reply.
async fn execute_ollama_chat(
    client: &OllamaClient,
    metrics: &AiMetrics,
    messages: Vec<ChatMessage>,
    model_name: Option<&str>,
    reply: tokio::sync::oneshot::Sender<Result<String, String>>,
) {
    let start = std::time::Instant::now();
    match client.chat(&messages, model_name).await {
        Ok(resp) => {
            let elapsed = start.elapsed().as_secs_f64();
            metrics.inference_duration.with_label_values(&["ollama"]).observe(elapsed);
            let _ = reply.send(Ok(resp.message.content));
        }
        Err(e) => {
            error!(error = %e, "Ollama inference failed");
            let _ = reply.send(Err(e.to_string()));
        }
    }
}
