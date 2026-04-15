/// Shared health check endpoints.
use std::sync::Arc;

use axum::extract::State;
use axum::http::StatusCode;
use axum::Json;
use serde::Serialize;
use tokio::sync::RwLock;

#[derive(Serialize)]
pub struct PingResponse {
    pub status: &'static str,
}

#[derive(Serialize)]
pub struct HealthResponse {
    pub status: &'static str,
    pub version: &'static str,
}

#[derive(Serialize)]
pub struct ReadinessResponse {
    pub status: &'static str,
    pub ready: bool,
    pub version: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// Shared readiness state that services can update as subsystems become ready.
///
/// Use `HealthState::new()` to create, then pass as axum `State` to the `readiness` handler.
/// Services update readiness via `set_ready()` / `set_not_ready()`.
#[derive(Clone)]
pub struct HealthState {
    inner: Arc<RwLock<HealthStateInner>>,
}

struct HealthStateInner {
    ready: bool,
    reason: Option<String>,
}

impl HealthState {
    /// Create a new health state, initially not ready.
    pub fn new() -> Self {
        Self {
            inner: Arc::new(RwLock::new(HealthStateInner {
                ready: false,
                reason: Some("Service starting up".into()),
            })),
        }
    }

    /// Mark the service as ready.
    pub async fn set_ready(&self) {
        let mut inner = self.inner.write().await;
        inner.ready = true;
        inner.reason = None;
    }

    /// Mark the service as not ready, with a reason.
    pub async fn set_not_ready(&self, reason: impl Into<String>) {
        let mut inner = self.inner.write().await;
        inner.ready = false;
        inner.reason = Some(reason.into());
    }

    /// Check if the service is ready.
    pub async fn is_ready(&self) -> bool {
        self.inner.read().await.ready
    }
}

impl Default for HealthState {
    fn default() -> Self {
        Self::new()
    }
}

/// Simple ping endpoint for load balancer health checks.
/// `GET /ping`
pub async fn ping() -> Json<PingResponse> {
    Json(PingResponse { status: "ok" })
}

/// Detailed health check endpoint (liveness).
/// `GET /api/health`
pub async fn health() -> Json<HealthResponse> {
    Json(HealthResponse {
        status: "ok",
        version: env!("CARGO_PKG_VERSION"),
    })
}

/// Readiness check endpoint.
///
/// Returns 200 if the service is ready, 503 if not.
/// Use with `HealthState` as axum state:
///
/// ```ignore
/// let health_state = HealthState::new();
/// let app = Router::new()
///     .route("/api/ready", get(readiness))
///     .with_state(health_state);
/// ```
///
/// `GET /api/ready`
pub async fn readiness(
    State(state): State<HealthState>,
) -> (StatusCode, Json<ReadinessResponse>) {
    let inner = state.inner.read().await;
    let status_code = if inner.ready {
        StatusCode::OK
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    };

    (
        status_code,
        Json(ReadinessResponse {
            status: if inner.ready { "ok" } else { "unavailable" },
            ready: inner.ready,
            version: env!("CARGO_PKG_VERSION"),
            reason: inner.reason.clone(),
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::routing::get;
    use axum::Router;
    use http::Request;
    use tower::ServiceExt;

    #[tokio::test]
    async fn test_ping_response() {
        let Json(resp) = ping().await;
        assert_eq!(resp.status, "ok");
    }

    #[tokio::test]
    async fn test_health_response() {
        let Json(resp) = health().await;
        assert_eq!(resp.status, "ok");
        assert!(!resp.version.is_empty());
    }

    #[tokio::test]
    async fn test_health_version_matches_cargo() {
        let Json(resp) = health().await;
        assert_eq!(resp.version, env!("CARGO_PKG_VERSION"));
    }

    #[tokio::test]
    async fn test_health_state_defaults_to_not_ready() {
        let state = HealthState::new();
        assert!(!state.is_ready().await);
    }

    #[tokio::test]
    async fn test_health_state_set_ready() {
        let state = HealthState::new();
        assert!(!state.is_ready().await);

        state.set_ready().await;
        assert!(state.is_ready().await);
    }

    #[tokio::test]
    async fn test_health_state_set_not_ready() {
        let state = HealthState::new();
        state.set_ready().await;
        assert!(state.is_ready().await);

        state.set_not_ready("database down").await;
        assert!(!state.is_ready().await);
    }

    #[tokio::test]
    async fn test_readiness_returns_503_when_not_ready() {
        let state = HealthState::new();
        let app = Router::new()
            .route("/api/ready", get(readiness))
            .with_state(state);

        let request = Request::builder()
            .uri("/api/ready")
            .body(Body::empty())
            .unwrap();

        let response = app.oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);

        let body = axum::body::to_bytes(response.into_body(), 4096)
            .await
            .unwrap();
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(json["status"], "unavailable");
        assert_eq!(json["ready"], false);
        assert!(json["reason"].as_str().is_some());
    }

    #[tokio::test]
    async fn test_readiness_returns_200_when_ready() {
        let state = HealthState::new();
        state.set_ready().await;

        let app = Router::new()
            .route("/api/ready", get(readiness))
            .with_state(state);

        let request = Request::builder()
            .uri("/api/ready")
            .body(Body::empty())
            .unwrap();

        let response = app.oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);

        let body = axum::body::to_bytes(response.into_body(), 4096)
            .await
            .unwrap();
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(json["status"], "ok");
        assert_eq!(json["ready"], true);
        // "reason" should be absent when ready
        assert!(json.get("reason").is_none() || json["reason"].is_null());
    }

    #[tokio::test]
    async fn test_readiness_reason_updates() {
        let state = HealthState::new();

        // Initially has a startup reason
        state.set_not_ready("waiting for database").await;

        let app = Router::new()
            .route("/api/ready", get(readiness))
            .with_state(state.clone());

        let request = Request::builder()
            .uri("/api/ready")
            .body(Body::empty())
            .unwrap();

        let response = app.oneshot(request).await.unwrap();
        let body = axum::body::to_bytes(response.into_body(), 4096)
            .await
            .unwrap();
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(json["reason"], "waiting for database");
    }

    #[tokio::test]
    async fn test_health_state_is_clone_safe() {
        let state = HealthState::new();
        let state2 = state.clone();

        state.set_ready().await;
        assert!(state2.is_ready().await, "Cloned state should share readiness");
    }
}
