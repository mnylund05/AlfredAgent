// Shared Prometheus metrics endpoint for all agent roles.

use axum::routing::get;
use axum::Router;
use prometheus::{Encoder, TextEncoder};
use tokio::sync::broadcast;
use tracing::info;

/// Create the metrics router (no state needed).
pub fn routes() -> Router {
    Router::new().route("/metrics", get(metrics_handler))
}

async fn metrics_handler() -> Result<String, axum::http::StatusCode> {
    let encoder = TextEncoder::new();
    let metric_families = prometheus::gather();
    let mut buffer = Vec::new();
    encoder
        .encode(&metric_families, &mut buffer)
        .map_err(|e| {
            tracing::error!(error = %e, "Failed to encode metrics");
            axum::http::StatusCode::INTERNAL_SERVER_ERROR
        })?;
    String::from_utf8(buffer).map_err(|e| {
        tracing::error!(error = %e, "Metrics buffer contains invalid UTF-8");
        axum::http::StatusCode::INTERNAL_SERVER_ERROR
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_metrics_routes_exist() {
        let _router = routes();
    }

    #[tokio::test]
    async fn test_metrics_handler_returns_ok() {
        // metrics_handler should return Ok(String) for normal prometheus metrics
        let result = metrics_handler().await;
        assert!(result.is_ok(), "metrics_handler should return Ok");
        // The output should be valid text (possibly empty if no metrics registered)
        let text = result.unwrap();
        // Empty or contains prometheus format
        assert!(text.is_empty() || text.is_ascii());
    }

    #[tokio::test]
    async fn test_metrics_handler_returns_valid_prometheus_text() {
        let result = metrics_handler().await.unwrap();
        // Prometheus text format lines are either comments (# ...) or metric lines
        for line in result.lines() {
            assert!(
                line.starts_with('#') || line.contains(' ') || line.is_empty(),
                "Unexpected line format: {line}"
            );
        }
    }

    #[test]
    fn test_metrics_routes_merge_with_health() {
        // Verify combined router compiles (as used in serve())
        let app = axum::Router::new()
            .merge(routes())
            .merge(crate::health::routes());
        let _ = app;
    }
}

/// Run a metrics + health HTTP server on the given port.
pub async fn serve(port: u16, mut shutdown: broadcast::Receiver<()>) {
    let app = Router::new().merge(routes()).merge(super::health::routes());

    let addr = format!("0.0.0.0:{port}");
    let listener = match tokio::net::TcpListener::bind(&addr).await {
        Ok(l) => l,
        Err(e) => {
            tracing::error!("Failed to bind metrics server on {addr}: {e}");
            return;
        }
    };

    info!("Metrics server listening on {addr}");

    axum::serve(listener, app)
        .with_graceful_shutdown(async move {
            let _ = shutdown.recv().await;
        })
        .await
        .unwrap_or_else(|e| tracing::error!("Metrics server error: {e}"));
}
