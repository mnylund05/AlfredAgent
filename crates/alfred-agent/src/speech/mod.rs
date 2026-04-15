pub mod pipeline;
pub mod whisper;
pub mod piper;
pub mod metrics;

use std::sync::Arc;

use tokio::sync::{broadcast, mpsc};
use tracing::info;

/// A request to transcribe audio via the Whisper STT server.
pub struct WhisperRequest {
    pub audio: Arc<Vec<i16>>,
    pub satellite: String,
    pub reply: mpsc::Sender<pipeline::PipelineEvent>,
}

/// A request to synthesize speech via the Piper TTS server.
pub struct PiperRequest {
    pub text: String,
    pub satellite: String,
    pub reply: mpsc::Sender<pipeline::PipelineEvent>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_whisper_request_construction() {
        let (tx, _rx) = mpsc::channel(1);
        let req = WhisperRequest {
            audio: Arc::new(vec![0i16; 16000]),
            satellite: "alfred-kitchen".into(),
            reply: tx,
        };
        assert_eq!(req.audio.len(), 16000);
        assert_eq!(req.satellite, "alfred-kitchen");
    }

    #[test]
    fn test_piper_request_construction() {
        let (tx, _rx) = mpsc::channel(1);
        let req = PiperRequest {
            text: "hello world".into(),
            satellite: "alfred-bedroom".into(),
            reply: tx,
        };
        assert_eq!(req.text, "hello world");
        assert_eq!(req.satellite, "alfred-bedroom");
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

/// Start all speech role tasks.
pub async fn run(
    shutdown: broadcast::Receiver<()>,
    session: Arc<zenoh::Session>,
    config: crate::SpeechConfig,
    // Reserved for future Ollama-based intent detection in the speech pipeline.
    _ollama_config: alfred_common::config::OllamaConfig,
) -> anyhow::Result<()> {
    info!("Starting speech role tasks...");

    let (shutdown_tx, _) = broadcast::channel::<()>(16);

    // Register speech metrics with Prometheus and share via Arc
    let speech_metrics = register_metrics_with_fallback(metrics::SpeechMetrics::register)?;

    // Pipeline → whisper: audio for transcription
    let (whisper_tx, whisper_rx) = mpsc::channel::<WhisperRequest>(16);

    // Pipeline → piper: text for synthesis
    let (piper_tx, piper_rx) = mpsc::channel::<PiperRequest>(16);

    // Whisper/piper → pipeline: results
    let (event_tx, event_rx) = mpsc::channel::<pipeline::PipelineEvent>(256);

    let pipeline_config = pipeline::PipelineConfig {
        state_timeout_secs: config.pipeline_timeout_secs,
        max_audio_buffer_samples: config.max_audio_buffer_seconds as usize * 16000,
        tts_sample_rate: 22050,
    };
    let whisper_config = whisper::WhisperConfig {
        host: config.whisper.host.clone(),
        port: config.whisper.port,
    };
    let piper_config = piper::PiperConfig {
        host: config.piper.host.clone(),
        port: config.piper.port,
    };

    let pipeline_handle = tokio::spawn(pipeline::run(session, whisper_tx, piper_tx, event_tx, event_rx, shutdown_tx.subscribe(), pipeline_config));
    let whisper_handle = tokio::spawn(whisper::run(whisper_rx, shutdown_tx.subscribe(), whisper_config, speech_metrics.clone()));
    let piper_handle = tokio::spawn(piper::run(piper_rx, shutdown_tx.subscribe(), piper_config, speech_metrics.clone()));
    let metrics_handle = tokio::spawn(metrics::run(shutdown_tx.subscribe(), speech_metrics));

    // Wait for external shutdown signal
    let mut shutdown = shutdown;
    let _ = shutdown.recv().await;
    info!("Speech role shutting down...");

    // Signal internal tasks to stop
    let _ = shutdown_tx.send(());

    // Wait for tasks to complete
    let _ = tokio::join!(pipeline_handle, whisper_handle, piper_handle, metrics_handle);

    info!("Speech role stopped");
    Ok(())
}
