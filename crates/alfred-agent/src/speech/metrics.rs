// Speech service metrics.
//
// Unified Prometheus metrics for the speech role,
// replacing separate wyoming_exporter.py and hailo_exporter.py.

use std::sync::Arc;

use prometheus::{HistogramVec, IntCounterVec, IntGauge, Opts, Registry};
use tokio::sync::broadcast;
use tracing::info;

/// Speech service metrics.
pub struct SpeechMetrics {
    pub stt_requests: IntCounterVec,
    pub stt_duration: HistogramVec,
    pub tts_requests: IntCounterVec,
    pub tts_duration: HistogramVec,
    pub active_sessions: IntGauge,
    pub audio_chunks_processed: IntCounterVec,
}

impl SpeechMetrics {
    pub fn register(registry: &Registry) -> Result<Self, prometheus::Error> {
        let stt_requests = IntCounterVec::new(
            Opts::new("stt_requests_total", "Total STT requests"),
            &["status"],
        )?;
        registry.register(Box::new(stt_requests.clone()))?;

        let stt_duration = HistogramVec::new(
            prometheus::HistogramOpts::new("stt_duration_seconds", "STT processing duration")
                .buckets(vec![0.1, 0.25, 0.5, 1.0, 2.0, 5.0, 10.0]),
            &["model"],
        )?;
        registry.register(Box::new(stt_duration.clone()))?;

        let tts_requests = IntCounterVec::new(
            Opts::new("tts_requests_total", "Total TTS requests"),
            &["status"],
        )?;
        registry.register(Box::new(tts_requests.clone()))?;

        let tts_duration = HistogramVec::new(
            prometheus::HistogramOpts::new("tts_duration_seconds", "TTS processing duration")
                .buckets(vec![0.05, 0.1, 0.25, 0.5, 1.0, 2.0]),
            &["voice"],
        )?;
        registry.register(Box::new(tts_duration.clone()))?;

        let active_sessions = IntGauge::new(
            "pipeline_active_sessions",
            "Number of active voice pipeline sessions",
        )?;
        registry.register(Box::new(active_sessions.clone()))?;

        let audio_chunks_processed = IntCounterVec::new(
            Opts::new("audio_chunks_processed_total", "Total audio chunks processed"),
            &["source"],
        )?;
        registry.register(Box::new(audio_chunks_processed.clone()))?;

        Ok(Self {
            stt_requests,
            stt_duration,
            tts_requests,
            tts_duration,
            active_sessions,
            audio_chunks_processed,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_register_speech_metrics() {
        let registry = Registry::new();
        let result = SpeechMetrics::register(&registry);
        assert!(result.is_ok());
    }

    #[test]
    fn test_register_creates_all_metrics() {
        let registry = Registry::new();
        let metrics = SpeechMetrics::register(&registry).unwrap();
        metrics.stt_requests.with_label_values(&["ok"]).inc();
        metrics.stt_duration.with_label_values(&["whisper"]).observe(1.5);
        metrics.tts_requests.with_label_values(&["ok"]).inc();
        metrics.tts_duration.with_label_values(&["amy"]).observe(0.3);
        metrics.active_sessions.set(2);
        metrics.audio_chunks_processed.with_label_values(&["mic"]).inc();
        assert_eq!(metrics.active_sessions.get(), 2);
    }
}

/// Run the speech metrics keepalive task.
///
/// Holds the `Arc<SpeechMetrics>` alive so Prometheus can scrape the counters.
/// The actual metrics are incremented by worker tasks (whisper, piper) that hold their own Arc clones.
pub async fn run(mut shutdown: broadcast::Receiver<()>, _metrics: Arc<SpeechMetrics>) {
    info!("Speech metrics task started");
    let _ = shutdown.recv().await;
    info!("Speech metrics task stopped");
}
