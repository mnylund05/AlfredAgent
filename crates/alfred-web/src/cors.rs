/// CORS configuration shared across Alfred web applications.
use axum::http::{header, Method};
use tower_http::cors::CorsLayer;

use alfred_common::cluster_topology::{get_nodes_by_role, NodeRole};

/// Derive production CORS origins from cluster topology.
///
/// Uses the manager node's IP from `cluster_topology` instead of hardcoded values.
/// Returns origins for both IP-based and hostname-based access on port 8000.
fn production_origins() -> Vec<axum::http::HeaderValue> {
    let managers = get_nodes_by_role(NodeRole::Manager);
    let mut origins = Vec::new();
    for mgr in &managers {
        if let Ok(val) = format!("http://{}:8000", mgr.ip).parse() {
            origins.push(val);
        }
        if let Ok(val) = format!("http://{}:8000", mgr.hostname).parse() {
            origins.push(val);
        }
    }
    if origins.is_empty() {
        tracing::warn!(
            "No CORS origins derived from cluster topology — production requests will be blocked"
        );
    }
    origins
}

/// Create a CORS layer for production (restrictive).
///
/// Only allows requests from the cluster manager node(s) on port 8000.
/// Origins are derived from cluster topology, not hardcoded.
pub fn production() -> CorsLayer {
    CorsLayer::new()
        .allow_origin(production_origins())
        .allow_methods([
            Method::GET,
            Method::POST,
            Method::PUT,
            Method::DELETE,
            Method::PATCH,
            Method::OPTIONS,
        ])
        .allow_headers([header::CONTENT_TYPE, header::AUTHORIZATION, header::ACCEPT])
        .allow_credentials(true)
}

/// Returns the production CORS layer.
pub fn from_env() -> CorsLayer {
    production()
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::routing::get;
    use axum::Router;
    use http::Request;
    use tower::ServiceExt;

    async fn test_app_with_cors(cors: CorsLayer) -> Router {
        Router::new()
            .route("/test", get(|| async { "ok" }))
            .layer(cors)
    }

    #[test]
    fn test_production_cors_creates_layer() {
        let _layer = production();
    }

    #[test]
    fn test_production_origins_derived_from_topology() {
        let origins = production_origins();
        // Must include the manager node IP-based origin
        let origin_strings: Vec<String> = origins.iter().map(|o| o.to_str().unwrap().to_string()).collect();
        assert!(
            origin_strings.contains(&"http://192.168.8.30:8000".to_string()),
            "Production origins should contain manager IP: {:?}",
            origin_strings
        );
        assert!(
            origin_strings.contains(&"http://alfred-mgmt:8000".to_string()),
            "Production origins should contain manager hostname: {:?}",
            origin_strings
        );
        // localhost:8000 should NOT be in production origins
        assert!(
            !origin_strings.contains(&"http://localhost:8000".to_string()),
            "Production origins should NOT contain localhost: {:?}",
            origin_strings
        );
    }

    #[tokio::test]
    async fn test_production_cors_allows_manager_origin() {
        let app = test_app_with_cors(production()).await;
        let request = Request::builder()
            .uri("/test")
            .header("Origin", "http://192.168.8.30:8000")
            .body(Body::empty())
            .unwrap();

        let response = app.oneshot(request).await.unwrap();
        let cors_header = response
            .headers()
            .get("access-control-allow-origin")
            .map(|v| v.to_str().unwrap().to_string());
        assert_eq!(
            cors_header.as_deref(),
            Some("http://192.168.8.30:8000"),
            "Production CORS should allow manager IP origin"
        );
    }

    #[tokio::test]
    async fn test_production_cors_rejects_localhost() {
        let app = test_app_with_cors(production()).await;
        let request = Request::builder()
            .uri("/test")
            .header("Origin", "http://localhost:8000")
            .body(Body::empty())
            .unwrap();

        let response = app.oneshot(request).await.unwrap();
        let cors_header = response.headers().get("access-control-allow-origin");
        assert!(
            cors_header.is_none(),
            "Production CORS should not allow localhost origin"
        );
    }

    #[test]
    fn test_from_env_returns_production() {
        let _layer = from_env();
    }
}
