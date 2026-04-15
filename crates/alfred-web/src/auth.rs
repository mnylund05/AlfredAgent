/// API key authentication middleware for Alfred web services.
///
/// Uses SHA256-hashed static API keys loaded from `ALFRED_API_KEYS` env var.
/// When no keys are configured, all requests are allowed (development convenience).
/// Health endpoints (`/ping`, `/api/health`) should be mounted outside the auth layer.
use std::collections::HashSet;
use std::sync::Arc;

use axum::extract::Request;
use axum::http::StatusCode;
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::Json;
use sha2::{Digest, Sha256};

use crate::error::ApiError;

/// Compute the SHA256 hex digest of the given input.
fn sha256_hex(input: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(input.as_bytes());
    format!("{:x}", hasher.finalize())
}

/// Holds a set of accepted API key hashes (SHA256 hex).
///
/// When the set is empty, authentication is disabled (dev mode).
#[derive(Clone)]
pub struct ApiKeyAuth {
    key_hashes: Arc<HashSet<String>>,
}

impl ApiKeyAuth {
    /// Load accepted key hashes from `ALFRED_API_KEYS` env var.
    ///
    /// The env var should contain comma-separated SHA256 hex hashes of accepted keys.
    /// Note: hashes are hex strings so commas are safe, but raw API keys containing
    /// commas must not be stored directly — always store their SHA256 hex hashes.
    /// When unset or empty, auth is disabled with a warning.
    pub fn from_env() -> Self {
        let hashes = match std::env::var("ALFRED_API_KEYS") {
            Ok(val) if !val.trim().is_empty() => {
                let set: HashSet<String> = val
                    .split(',')
                    .map(|s| s.trim().to_lowercase())
                    .filter(|s| !s.is_empty())
                    .collect();
                tracing::info!(count = set.len(), "API key authentication enabled");
                set
            }
            _ => {
                tracing::warn!(
                    "ALFRED_API_KEYS not set — API key authentication disabled (dev mode)"
                );
                HashSet::new()
            }
        };
        Self {
            key_hashes: Arc::new(hashes),
        }
    }

    /// Create from an explicit set of hashes (for testing).
    pub fn from_hashes(hashes: HashSet<String>) -> Self {
        Self {
            key_hashes: Arc::new(hashes),
        }
    }

    /// Returns true when no keys are configured (auth disabled).
    pub fn is_disabled(&self) -> bool {
        self.key_hashes.is_empty()
    }
}

/// Axum middleware that validates Bearer token API keys.
///
/// Use with `axum::middleware::from_fn_with_state`.
///
/// - Returns 401 for missing or non-Bearer Authorization header
/// - Returns 403 for invalid API key
/// - Passes through when auth is disabled (no keys configured)
pub async fn require_api_key(
    axum::extract::State(auth): axum::extract::State<ApiKeyAuth>,
    request: Request,
    next: Next,
) -> Response {
    // Dev mode: no keys configured, allow all
    if auth.is_disabled() {
        return next.run(request).await;
    }

    let auth_header = request
        .headers()
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok());

    let token = match auth_header {
        None => {
            return (
                StatusCode::UNAUTHORIZED,
                Json(ApiError {
                    error: "unauthorized".into(),
                    message: "Missing Authorization header".into(),
                }),
            )
                .into_response();
        }
        Some(val) if val.len() >= 7 && val[..7].eq_ignore_ascii_case("bearer ") => {
            let token = &val[7..];
            if token.is_empty() {
                return (
                    StatusCode::UNAUTHORIZED,
                    Json(ApiError {
                        error: "unauthorized".into(),
                        message: "Bearer token must not be empty".into(),
                    }),
                )
                    .into_response();
            }
            token.to_string()
        }
        Some(_) => {
            return (
                StatusCode::UNAUTHORIZED,
                Json(ApiError {
                    error: "unauthorized".into(),
                    message: "Authorization header must use Bearer scheme".into(),
                }),
            )
                .into_response();
        }
    };

    let hash = sha256_hex(&token);
    if auth.key_hashes.contains(&hash) {
        next.run(request).await
    } else {
        (
            StatusCode::FORBIDDEN,
            Json(ApiError {
                error: "forbidden".into(),
                message: "Invalid API key".into(),
            }),
        )
            .into_response()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::middleware;
    use axum::routing::get;
    use axum::Router;
    use http::Request as HttpRequest;
    use tower::ServiceExt;

    fn test_app(auth: ApiKeyAuth) -> Router {
        Router::new()
            .route("/protected", get(|| async { "ok" }))
            .layer(middleware::from_fn_with_state(
                auth.clone(),
                require_api_key,
            ))
            .with_state(auth)
    }

    #[test]
    fn test_sha256_determinism() {
        let h1 = sha256_hex("test-key");
        let h2 = sha256_hex("test-key");
        assert_eq!(h1, h2);
        // Verify it's 64 hex chars
        assert_eq!(h1.len(), 64);
        assert!(h1.chars().all(|c| c.is_ascii_hexdigit()));
    }

    #[test]
    fn test_sha256_different_inputs() {
        let h1 = sha256_hex("key1");
        let h2 = sha256_hex("key2");
        assert_ne!(h1, h2);
    }

    #[tokio::test]
    async fn test_no_keys_allows_all() {
        let auth = ApiKeyAuth::from_hashes(HashSet::new());
        assert!(auth.is_disabled());
        let app = test_app(auth);

        let req = HttpRequest::builder()
            .uri("/protected")
            .body(Body::empty())
            .unwrap();

        let resp = app.oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn test_valid_bearer_accepted() {
        let key = "my-secret-key";
        let hash = sha256_hex(key);
        let auth = ApiKeyAuth::from_hashes([hash].into_iter().collect());
        let app = test_app(auth);

        let req = HttpRequest::builder()
            .uri("/protected")
            .header("Authorization", format!("Bearer {key}"))
            .body(Body::empty())
            .unwrap();

        let resp = app.oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn test_invalid_bearer_rejected() {
        let hash = sha256_hex("correct-key");
        let auth = ApiKeyAuth::from_hashes([hash].into_iter().collect());
        let app = test_app(auth);

        let req = HttpRequest::builder()
            .uri("/protected")
            .header("Authorization", "Bearer wrong-key")
            .body(Body::empty())
            .unwrap();

        let resp = app.oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn test_missing_header_unauthorized() {
        let hash = sha256_hex("some-key");
        let auth = ApiKeyAuth::from_hashes([hash].into_iter().collect());
        let app = test_app(auth);

        let req = HttpRequest::builder()
            .uri("/protected")
            .body(Body::empty())
            .unwrap();

        let resp = app.oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn test_empty_bearer_token_rejected() {
        let hash = sha256_hex("some-key");
        let auth = ApiKeyAuth::from_hashes([hash].into_iter().collect());
        let app = test_app(auth);

        let req = HttpRequest::builder()
            .uri("/protected")
            .header("Authorization", "Bearer ")
            .body(Body::empty())
            .unwrap();

        let resp = app.oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn test_bearer_lowercase() {
        let key = "my-secret-key";
        let hash = sha256_hex(key);
        let auth = ApiKeyAuth::from_hashes([hash].into_iter().collect());
        let app = test_app(auth);

        let req = HttpRequest::builder()
            .uri("/protected")
            .header("Authorization", format!("bearer {key}"))
            .body(Body::empty())
            .unwrap();

        let resp = app.oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn test_bearer_uppercase() {
        let key = "my-secret-key";
        let hash = sha256_hex(key);
        let auth = ApiKeyAuth::from_hashes([hash].into_iter().collect());
        let app = test_app(auth);

        let req = HttpRequest::builder()
            .uri("/protected")
            .header("Authorization", format!("BEARER {key}"))
            .body(Body::empty())
            .unwrap();

        let resp = app.oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn test_non_bearer_scheme_unauthorized() {
        let hash = sha256_hex("some-key");
        let auth = ApiKeyAuth::from_hashes([hash].into_iter().collect());
        let app = test_app(auth);

        let req = HttpRequest::builder()
            .uri("/protected")
            .header("Authorization", "Basic dXNlcjpwYXNz")
            .body(Body::empty())
            .unwrap();

        let resp = app.oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    }

    // --- from_env tests ---
    // These tests use a mutex to serialize access to the ALFRED_API_KEYS env var.
    use std::sync::Mutex;
    static ENV_MUTEX: Mutex<()> = Mutex::new(());

    #[test]
    fn test_from_env_no_var_disables_auth() {
        let _lock = ENV_MUTEX.lock().unwrap();
        // Save and remove the env var
        let saved = std::env::var("ALFRED_API_KEYS").ok();
        std::env::remove_var("ALFRED_API_KEYS");

        let auth = ApiKeyAuth::from_env();
        assert!(auth.is_disabled(), "Auth should be disabled when ALFRED_API_KEYS is not set");

        // Restore
        if let Some(val) = saved {
            std::env::set_var("ALFRED_API_KEYS", val);
        }
    }

    #[test]
    fn test_from_env_with_keys_enables_auth() {
        let _lock = ENV_MUTEX.lock().unwrap();
        let saved = std::env::var("ALFRED_API_KEYS").ok();

        let hash = sha256_hex("test-api-key");
        std::env::set_var("ALFRED_API_KEYS", &hash);

        let auth = ApiKeyAuth::from_env();
        assert!(!auth.is_disabled(), "Auth should be enabled when ALFRED_API_KEYS has keys");
        assert!(
            auth.key_hashes.contains(&hash),
            "Auth should contain the configured key hash"
        );

        // Restore
        match saved {
            Some(val) => std::env::set_var("ALFRED_API_KEYS", val),
            None => std::env::remove_var("ALFRED_API_KEYS"),
        }
    }

    #[test]
    fn test_from_env_multiple_comma_separated_keys() {
        let _lock = ENV_MUTEX.lock().unwrap();
        let saved = std::env::var("ALFRED_API_KEYS").ok();

        let hash1 = sha256_hex("key-alpha");
        let hash2 = sha256_hex("key-beta");
        let hash3 = sha256_hex("key-gamma");
        std::env::set_var("ALFRED_API_KEYS", format!("{hash1}, {hash2}, {hash3}"));

        let auth = ApiKeyAuth::from_env();
        assert!(!auth.is_disabled(), "Auth should be enabled with multiple keys");
        assert_eq!(auth.key_hashes.len(), 3, "Should have 3 key hashes");
        assert!(auth.key_hashes.contains(&hash1), "Should contain first hash");
        assert!(auth.key_hashes.contains(&hash2), "Should contain second hash");
        assert!(auth.key_hashes.contains(&hash3), "Should contain third hash");

        // Restore
        match saved {
            Some(val) => std::env::set_var("ALFRED_API_KEYS", val),
            None => std::env::remove_var("ALFRED_API_KEYS"),
        }
    }
}
