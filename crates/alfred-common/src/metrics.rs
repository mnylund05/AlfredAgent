/// Shared Prometheus metrics infrastructure.
///
/// Provides a common metrics registry and HTTP endpoint handler
/// that all Alfred binaries (workstation, agent, control) can use.
use prometheus::{Encoder, Registry, TextEncoder};

/// Create a new empty Prometheus registry.
///
/// NOTE: Process metrics (RSS, CPU, open FDs) are NOT automatically registered.
/// Register them manually if needed (e.g., via `prometheus::process_collector`).
pub fn create_registry() -> Registry {
    Registry::new()
}

/// Encode all metrics from a registry into Prometheus text format.
///
/// Returns an error if encoding fails or the buffer contains invalid UTF-8.
pub fn encode_metrics(registry: &Registry) -> crate::error::Result<String> {
    let encoder = TextEncoder::new();
    let metric_families = registry.gather();
    let mut buffer = Vec::new();
    encoder
        .encode(&metric_families, &mut buffer)
        .map_err(|e| crate::error::AlfredError::Io(std::io::Error::other(e)))?;
    String::from_utf8(buffer).map_err(|e| crate::error::AlfredError::Config {
        message: format!("Metrics encoding produced invalid UTF-8: {e}"),
    })
}

/// Common metric names used across Alfred services.
pub mod names {
    pub const SSH_COMMANDS_TOTAL: &str = "alfred_ssh_commands_total";
    pub const SSH_COMMAND_DURATION: &str = "alfred_ssh_command_duration_seconds";
    pub const SSH_ERRORS_TOTAL: &str = "alfred_ssh_errors_total";

    pub const OLLAMA_REQUESTS_TOTAL: &str = "alfred_ollama_requests_total";
    pub const OLLAMA_REQUEST_DURATION: &str = "alfred_ollama_request_duration_seconds";
    pub const OLLAMA_TOKENS_GENERATED: &str = "alfred_ollama_tokens_generated_total";

    pub const DEPLOYMENT_PHASES_TOTAL: &str = "alfred_deployment_phases_total";
    pub const DEPLOYMENT_PHASE_DURATION: &str = "alfred_deployment_phase_duration_seconds";

    pub const ZENOH_MESSAGES_PUBLISHED: &str = "alfred_zenoh_messages_published_total";
    pub const ZENOH_MESSAGES_RECEIVED: &str = "alfred_zenoh_messages_received_total";

    pub const WAKE_WORD_DETECTIONS: &str = "alfred_wake_word_detections_total";
    pub const WAKE_WORD_INFERENCE_DURATION: &str = "alfred_wake_word_inference_duration_seconds";

    pub const HEALTH_CHECK_DURATION: &str = "alfred_health_check_duration_seconds";
    pub const NODE_UP: &str = "alfred_node_up";
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_create_registry() {
        let registry = create_registry();
        // Registry is valid and can gather (even if empty)
        let _ = registry.gather();
    }

    #[test]
    fn test_encode_metrics_returns_result() {
        let registry = create_registry();
        let counter = prometheus::Counter::new("test_counter", "A test counter").unwrap();
        registry.register(Box::new(counter.clone())).unwrap();
        counter.inc();
        let output = encode_metrics(&registry).unwrap();
        assert!(output.contains("test_counter"));
    }

    #[test]
    fn test_encode_empty_registry() {
        let registry = create_registry();
        let output = encode_metrics(&registry).unwrap();
        // Empty registry should produce valid (possibly empty) output
        assert!(output.is_empty() || output.contains('#'));
    }

    #[test]
    fn test_encode_metrics_with_multiple_counters() {
        let registry = create_registry();
        let c1 = prometheus::Counter::new("counter_a", "Counter A").unwrap();
        let c2 = prometheus::Counter::new("counter_b", "Counter B").unwrap();
        registry.register(Box::new(c1.clone())).unwrap();
        registry.register(Box::new(c2.clone())).unwrap();
        c1.inc_by(5.0);
        c2.inc_by(10.0);
        let output = encode_metrics(&registry).unwrap();
        assert!(output.contains("counter_a"));
        assert!(output.contains("counter_b"));
    }

    #[test]
    fn test_metric_names_constants() {
        assert!(!names::SSH_COMMANDS_TOTAL.is_empty());
        assert!(!names::SSH_COMMAND_DURATION.is_empty());
        assert!(!names::SSH_ERRORS_TOTAL.is_empty());
        assert!(!names::OLLAMA_REQUESTS_TOTAL.is_empty());
        assert!(!names::DEPLOYMENT_PHASES_TOTAL.is_empty());
        assert!(!names::ZENOH_MESSAGES_PUBLISHED.is_empty());
        assert!(!names::WAKE_WORD_DETECTIONS.is_empty());
        assert!(!names::HEALTH_CHECK_DURATION.is_empty());
        assert!(!names::NODE_UP.is_empty());
        // All start with "alfred_"
        assert!(names::SSH_COMMANDS_TOTAL.starts_with("alfred_"));
        assert!(names::NODE_UP.starts_with("alfred_"));
    }

    #[test]
    fn test_metric_names_are_unique() {
        let all_names = [
            names::SSH_COMMANDS_TOTAL,
            names::SSH_COMMAND_DURATION,
            names::SSH_ERRORS_TOTAL,
            names::OLLAMA_REQUESTS_TOTAL,
            names::OLLAMA_REQUEST_DURATION,
            names::OLLAMA_TOKENS_GENERATED,
            names::DEPLOYMENT_PHASES_TOTAL,
            names::DEPLOYMENT_PHASE_DURATION,
            names::ZENOH_MESSAGES_PUBLISHED,
            names::ZENOH_MESSAGES_RECEIVED,
            names::WAKE_WORD_DETECTIONS,
            names::WAKE_WORD_INFERENCE_DURATION,
            names::HEALTH_CHECK_DURATION,
            names::NODE_UP,
        ];
        let mut unique = std::collections::HashSet::new();
        for name in &all_names {
            assert!(unique.insert(name), "Duplicate metric name: {name}");
        }
    }
}
