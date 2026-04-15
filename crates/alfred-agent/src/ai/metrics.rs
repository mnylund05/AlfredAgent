// AI service metrics.
//
// Unified Prometheus metrics replacing hailo_exporter.py and ollama_exporter.py.

use std::sync::Arc;

use prometheus::{IntCounter, IntCounterVec, HistogramVec, IntGauge, Opts, Registry};
use tokio::sync::broadcast;
use tracing::info;

/// AI service metrics.
pub struct AiMetrics {
    pub inference_requests: IntCounterVec,
    pub inference_duration: HistogramVec,
    pub queue_depth: IntGauge,
    pub search_requests: IntCounter,
    pub search_hits: IntCounter,
    pub search_failures: IntCounter,
}

impl AiMetrics {
    pub fn register(registry: &Registry) -> Result<Self, prometheus::Error> {
        let inference_requests = IntCounterVec::new(
            Opts::new("inference_requests_total", "Total inference requests"),
            &["backend", "status"],
        )?;
        registry.register(Box::new(inference_requests.clone()))?;

        let inference_duration = HistogramVec::new(
            prometheus::HistogramOpts::new(
                "inference_duration_seconds",
                "Inference request duration",
            )
            .buckets(vec![0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0, 30.0]),
            &["backend"],
        )?;
        registry.register(Box::new(inference_duration.clone()))?;

        let queue_depth = IntGauge::new("inference_queue_depth", "Current inference queue depth")?;
        registry.register(Box::new(queue_depth.clone()))?;

        let search_requests =
            IntCounter::new("search_requests_total", "Total search queries sent to SearXNG")?;
        registry.register(Box::new(search_requests.clone()))?;

        let search_hits =
            IntCounter::new("search_hits_total", "Searches that returned results")?;
        registry.register(Box::new(search_hits.clone()))?;

        let search_failures =
            IntCounter::new("search_failures_total", "Searches that failed (timeout, connection error)")?;
        registry.register(Box::new(search_failures.clone()))?;

        Ok(Self {
            inference_requests,
            inference_duration,
            queue_depth,
            search_requests,
            search_hits,
            search_failures,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_register_ai_metrics() {
        let registry = Registry::new();
        let result = AiMetrics::register(&registry);
        assert!(result.is_ok());
    }

    #[test]
    fn test_register_creates_all_metrics() {
        let registry = Registry::new();
        let metrics = AiMetrics::register(&registry).unwrap();
        // Verify all metric types exist
        metrics.inference_requests.with_label_values(&["ollama", "ok"]).inc();
        metrics.inference_duration.with_label_values(&["ollama"]).observe(1.0);
        metrics.queue_depth.set(5);
        assert_eq!(metrics.queue_depth.get(), 5);
        // Search metrics
        metrics.search_requests.inc();
        metrics.search_hits.inc();
        metrics.search_failures.inc();
        assert_eq!(metrics.search_requests.get(), 1);
        assert_eq!(metrics.search_hits.get(), 1);
        assert_eq!(metrics.search_failures.get(), 1);
    }

    #[test]
    fn test_register_duplicate_on_same_registry_fails() {
        let registry = Registry::new();
        let _first = AiMetrics::register(&registry).unwrap();
        // Second registration on the same registry should fail (duplicate metric names)
        let second = AiMetrics::register(&registry);
        assert!(second.is_err());
    }

    #[test]
    fn test_inference_request_counter_labels() {
        let registry = Registry::new();
        let metrics = AiMetrics::register(&registry).unwrap();
        metrics.inference_requests.with_label_values(&["ollama", "ok"]).inc();
        metrics.inference_requests.with_label_values(&["ollama", "error"]).inc();
        // Both label combinations should be distinct counters
        let ok_count = metrics.inference_requests.with_label_values(&["ollama", "ok"]).get();
        let err_count = metrics.inference_requests.with_label_values(&["ollama", "error"]).get();
        assert_eq!(ok_count, 1);
        assert_eq!(err_count, 1);
    }

    #[test]
    fn test_inference_duration_histogram_buckets() {
        let registry = Registry::new();
        let metrics = AiMetrics::register(&registry).unwrap();
        // Observe a few different durations
        metrics.inference_duration.with_label_values(&["ollama"]).observe(0.05);
        metrics.inference_duration.with_label_values(&["ollama"]).observe(2.5);
        metrics.inference_duration.with_label_values(&["ollama"]).observe(15.0);
        // Just verify it doesn't panic; bucket counts are Prometheus internals
    }
}

/// Run the AI metrics keepalive task.
///
/// Holds the `Arc<AiMetrics>` alive so Prometheus can scrape the counters.
/// The actual metrics are incremented by worker tasks (bridge, zenoh bridge) that hold their own Arc clones.
pub async fn run(mut shutdown: broadcast::Receiver<()>, _metrics: Arc<AiMetrics>) {
    info!("AI metrics task started");
    let _ = shutdown.recv().await;
    info!("AI metrics task stopped");
}
