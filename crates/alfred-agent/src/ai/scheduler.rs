// Hailo model scheduler.
//
// Ported from `hailo-scheduler/main.py`.
// Routes inference requests to Hailo accelerator or Ollama based on model type.

use tokio::sync::{broadcast, mpsc};
use tracing::info;

use super::InferenceRequest;

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::sync::broadcast;

    #[tokio::test]
    async fn test_scheduler_routes_ollama_to_bridge() {
        let (sched_tx, sched_rx) = mpsc::channel::<InferenceRequest>(16);
        let (bridge_tx, mut bridge_rx) = mpsc::channel::<InferenceRequest>(16);
        let (shutdown_tx, _) = broadcast::channel::<()>(1);
        let shutdown_rx = shutdown_tx.subscribe();

        let handle = tokio::spawn(run(sched_rx, bridge_tx, shutdown_rx));

        let (reply_tx, _reply_rx) = tokio::sync::oneshot::channel();
        sched_tx
            .send(InferenceRequest::Ollama {
                prompt: "hi".into(),
                model: None,
                reply: reply_tx,
            })
            .await
            .unwrap();

        let forwarded = tokio::time::timeout(
            std::time::Duration::from_secs(1),
            bridge_rx.recv(),
        )
        .await
        .unwrap();
        assert!(forwarded.is_some());
        let _ = shutdown_tx.send(());
        let _ = handle.await;
    }

    #[tokio::test]
    async fn test_scheduler_routes_ollama_with_context_to_bridge() {
        let (sched_tx, sched_rx) = mpsc::channel::<InferenceRequest>(16);
        let (bridge_tx, mut bridge_rx) = mpsc::channel::<InferenceRequest>(16);
        let (shutdown_tx, _) = broadcast::channel::<()>(1);
        let shutdown_rx = shutdown_tx.subscribe();

        let handle = tokio::spawn(run(sched_rx, bridge_tx, shutdown_rx));

        let (reply_tx, _reply_rx) = tokio::sync::oneshot::channel();
        sched_tx
            .send(InferenceRequest::OllamaWithContext {
                prompt: "what is the latest on Rust?".into(),
                context: "search results here".into(),
                model: None,
                reply: reply_tx,
            })
            .await
            .unwrap();

        let forwarded = tokio::time::timeout(
            std::time::Duration::from_secs(1),
            bridge_rx.recv(),
        )
        .await
        .unwrap();
        assert!(forwarded.is_some());
        match forwarded.unwrap() {
            InferenceRequest::OllamaWithContext {
                prompt, context, ..
            } => {
                assert_eq!(prompt, "what is the latest on Rust?");
                assert_eq!(context, "search results here");
            }
            _ => panic!("Expected OllamaWithContext to be routed to bridge"),
        }
        let _ = shutdown_tx.send(());
        let _ = handle.await;
    }

    #[cfg(feature = "hailo")]
    #[tokio::test]
    async fn test_scheduler_routes_hailo_request() {
        let (sched_tx, sched_rx) = mpsc::channel::<InferenceRequest>(16);
        let (bridge_tx, _bridge_rx) = mpsc::channel::<InferenceRequest>(16);
        let (shutdown_tx, _) = broadcast::channel::<()>(1);
        let shutdown_rx = shutdown_tx.subscribe();

        let handle = tokio::spawn(run(sched_rx, bridge_tx, shutdown_rx));

        let (reply_tx, reply_rx) = tokio::sync::oneshot::channel();
        sched_tx
            .send(InferenceRequest::Hailo {
                model: "resnet".into(),
                input: vec![1.0],
                reply: reply_tx,
            })
            .await
            .unwrap();

        let result = tokio::time::timeout(
            std::time::Duration::from_secs(1),
            reply_rx,
        )
        .await
        .unwrap()
        .unwrap();
        // Hailo feature is enabled, result depends on hailo module
        let _ = result;
        let _ = shutdown_tx.send(());
        let _ = handle.await;
    }

    #[tokio::test]
    async fn test_scheduler_shutdown() {
        let (_tx, rx) = mpsc::channel::<InferenceRequest>(1);
        let (bridge_tx, _bridge_rx) = mpsc::channel::<InferenceRequest>(1);
        let (shutdown_tx, _) = broadcast::channel::<()>(1);
        let shutdown_rx = shutdown_tx.subscribe();
        let handle = tokio::spawn(run(rx, bridge_tx, shutdown_rx));
        let _ = shutdown_tx.send(());
        handle.await.unwrap();
    }
}

/// Run the inference scheduler task.
pub async fn run(
    mut requests: mpsc::Receiver<InferenceRequest>,
    bridge: mpsc::Sender<InferenceRequest>,
    mut shutdown: broadcast::Receiver<()>,
) {
    info!("AI scheduler task started");

    loop {
        tokio::select! {
            Some(req) = requests.recv() => {
                match req {
                    #[cfg(feature = "hailo")]
                    InferenceRequest::Hailo { model, input, reply } => {
                        let result = super::hailo::infer(&model, &input).await;
                        let _ = reply.send(result);
                    }
                    InferenceRequest::Ollama { .. } | InferenceRequest::OllamaWithContext { .. } => {
                        let _ = bridge.send(req).await;
                    }
                }
            }
            _ = shutdown.recv() => {
                info!("AI scheduler task stopping");
                break;
            }
        }
    }
}
