/// Shared API error response format.
///
/// All Alfred web APIs return errors in a consistent JSON format:
/// ```json
/// { "error": "error_code", "message": "Human-readable description" }
/// ```
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Serialize;

#[derive(Debug, Serialize)]
pub struct ApiError {
    pub error: String,
    pub message: String,
}

/// Application-level error that maps to an HTTP status code + JSON body.
#[derive(Debug)]
pub struct AppError {
    pub status: StatusCode,
    pub error: String,
    pub message: String,
}

impl AppError {
    pub fn not_found(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::NOT_FOUND,
            error: "not_found".into(),
            message: message.into(),
        }
    }

    pub fn bad_request(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            error: "bad_request".into(),
            message: message.into(),
        }
    }

    pub fn internal(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            error: "internal_error".into(),
            message: message.into(),
        }
    }

    pub fn conflict(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::CONFLICT,
            error: "conflict".into(),
            message: message.into(),
        }
    }

    pub fn unavailable(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::SERVICE_UNAVAILABLE,
            error: "service_unavailable".into(),
            message: message.into(),
        }
    }

    /// Create an internal error from any Display type.
    /// Use this to replace `.map_err(|e| AppError::internal(e.to_string()))` patterns.
    pub fn from_internal(e: impl std::fmt::Display) -> Self {
        Self::internal(e.to_string())
    }
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        let body = Json(ApiError {
            error: self.error,
            message: self.message,
        });
        (self.status, body).into_response()
    }
}

/// Convert `alfred_common::error::AlfredError` into an `AppError`.
///
/// Uses exhaustive pattern matching so that adding a new `AlfredError` variant
/// produces a compile error here, forcing the developer to decide on the HTTP mapping.
impl From<alfred_common::error::AlfredError> for AppError {
    fn from(err: alfred_common::error::AlfredError) -> Self {
        use alfred_common::error::AlfredError;

        match &err {
            // 404 Not Found — the requested resource doesn't exist
            AlfredError::UnknownNode { .. } | AlfredError::UnknownRole { .. } => {
                AppError::not_found(err.to_string())
            }

            // 400 Bad Request — client-provided configuration is invalid
            AlfredError::Config { .. } => AppError::bad_request(err.to_string()),

            // 502 Bad Gateway — upstream service (Ollama) errors
            AlfredError::Ollama { .. }
            | AlfredError::OllamaModelNotFound { .. }
            | AlfredError::OllamaStream { .. } => {
                tracing::error!(error = %err, "Ollama upstream error");
                AppError {
                    status: StatusCode::BAD_GATEWAY,
                    error: "upstream_error".into(),
                    message: err.to_string(),
                }
            }

            // 503 Service Unavailable — infrastructure errors (SSH, Zenoh)
            AlfredError::SshConnection { .. }
            | AlfredError::SshTimeout { .. }
            | AlfredError::Zenoh { .. } => {
                tracing::error!(error = %err, "Service unavailable");
                AppError {
                    status: StatusCode::SERVICE_UNAVAILABLE,
                    error: "service_unavailable".into(),
                    message: "A required service is currently unavailable".into(),
                }
            }

            // 500 Internal Server Error — command execution failures
            AlfredError::SshCommand { .. } => {
                tracing::error!(error = %err, "SSH command failed");
                AppError::internal("An internal error occurred")
            }

            // 500 Internal Server Error — database errors
            AlfredError::Database(_) | AlfredError::Migration(_) => {
                tracing::error!(error = %err, "Database error");
                AppError::internal("An internal error occurred")
            }

            // 500 Internal Server Error — IO, serialization, HTTP client errors
            AlfredError::Io(_) | AlfredError::Json(_) | AlfredError::Http(_) => {
                tracing::error!(error = %err, "Internal error");
                AppError::internal("An internal error occurred")
            }
        }
    }
}

/// Convert `anyhow::Error` into an `AppError`.
impl From<anyhow::Error> for AppError {
    fn from(err: anyhow::Error) -> Self {
        tracing::error!(error = %err, "Internal error");
        AppError::internal("An internal error occurred")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::response::IntoResponse;

    #[test]
    fn test_not_found_status() {
        let err = AppError::not_found("missing");
        assert_eq!(err.status, StatusCode::NOT_FOUND);
        assert_eq!(err.error, "not_found");
        assert_eq!(err.message, "missing");
    }

    #[test]
    fn test_bad_request_status() {
        let err = AppError::bad_request("invalid input");
        assert_eq!(err.status, StatusCode::BAD_REQUEST);
        assert_eq!(err.error, "bad_request");
    }

    #[test]
    fn test_internal_status() {
        let err = AppError::internal("something broke");
        assert_eq!(err.status, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(err.error, "internal_error");
    }

    #[test]
    fn test_conflict_status() {
        let err = AppError::conflict("already exists");
        assert_eq!(err.status, StatusCode::CONFLICT);
        assert_eq!(err.error, "conflict");
    }

    #[test]
    fn test_unavailable_status() {
        let err = AppError::unavailable("Docker not available");
        assert_eq!(err.status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(err.error, "service_unavailable");
        assert_eq!(err.message, "Docker not available");
    }

    #[test]
    fn test_from_anyhow() {
        let anyhow_err = anyhow::anyhow!("unexpected failure");
        let app_err = AppError::from(anyhow_err);
        assert_eq!(app_err.status, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(app_err.message, "An internal error occurred");
    }

    #[tokio::test]
    async fn test_into_response_body() {
        let err = AppError::not_found("item not found");
        let response = err.into_response();
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        let body = axum::body::to_bytes(response.into_body(), 1024)
            .await
            .unwrap();
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(json["error"], "not_found");
        assert_eq!(json["message"], "item not found");
    }

    // --- Tests for specific AlfredError variant conversions ---

    #[test]
    fn test_from_unknown_node_is_404() {
        use alfred_common::error::AlfredError;
        let err = AlfredError::UnknownNode {
            hostname: "nonexistent".into(),
        };
        let app_err = AppError::from(err);
        assert_eq!(app_err.status, StatusCode::NOT_FOUND);
        assert_eq!(app_err.error, "not_found");
        assert!(app_err.message.contains("nonexistent"));
    }

    #[test]
    fn test_from_unknown_role_is_404() {
        use alfred_common::error::AlfredError;
        let err = AlfredError::UnknownRole {
            role: "invalid_role".into(),
        };
        let app_err = AppError::from(err);
        assert_eq!(app_err.status, StatusCode::NOT_FOUND);
        assert_eq!(app_err.error, "not_found");
        assert!(app_err.message.contains("invalid_role"));
    }

    #[test]
    fn test_from_config_is_400() {
        use alfred_common::error::AlfredError;
        let err = AlfredError::Config {
            message: "missing field".into(),
        };
        let app_err = AppError::from(err);
        assert_eq!(app_err.status, StatusCode::BAD_REQUEST);
        assert_eq!(app_err.error, "bad_request");
        assert!(app_err.message.contains("missing field"));
    }

    #[test]
    fn test_from_ollama_is_502() {
        use alfred_common::error::AlfredError;
        let err = AlfredError::Ollama {
            message: "connection refused".into(),
        };
        let app_err = AppError::from(err);
        assert_eq!(app_err.status, StatusCode::BAD_GATEWAY);
        assert_eq!(app_err.error, "upstream_error");
    }

    #[test]
    fn test_from_ollama_model_not_found_is_502() {
        use alfred_common::error::AlfredError;
        let err = AlfredError::OllamaModelNotFound {
            model: "llama3".into(),
        };
        let app_err = AppError::from(err);
        assert_eq!(app_err.status, StatusCode::BAD_GATEWAY);
        assert_eq!(app_err.error, "upstream_error");
    }

    #[test]
    fn test_from_ollama_stream_is_502() {
        use alfred_common::error::AlfredError;
        let err = AlfredError::OllamaStream {
            message: "stream broken".into(),
        };
        let app_err = AppError::from(err);
        assert_eq!(app_err.status, StatusCode::BAD_GATEWAY);
        assert_eq!(app_err.error, "upstream_error");
    }

    #[test]
    fn test_from_ssh_connection_is_503() {
        use alfred_common::error::AlfredError;
        let err = AlfredError::SshConnection {
            hostname: "alfred-db".into(),
            message: "refused".into(),
        };
        let app_err = AppError::from(err);
        assert_eq!(app_err.status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(app_err.error, "service_unavailable");
    }

    #[test]
    fn test_from_ssh_timeout_is_503() {
        use alfred_common::error::AlfredError;
        let err = AlfredError::SshTimeout {
            hostname: "alfred-speech".into(),
            seconds: 30,
        };
        let app_err = AppError::from(err);
        assert_eq!(app_err.status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(app_err.error, "service_unavailable");
    }

    #[test]
    fn test_from_zenoh_is_503() {
        use alfred_common::error::AlfredError;
        let err = AlfredError::Zenoh {
            message: "session closed".into(),
        };
        let app_err = AppError::from(err);
        assert_eq!(app_err.status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(app_err.error, "service_unavailable");
    }

    #[test]
    fn test_from_ssh_command_is_500() {
        use alfred_common::error::AlfredError;
        let err = AlfredError::SshCommand {
            hostname: "alfred-db".into(),
            exit_code: 1,
            stderr: "command failed".into(),
        };
        let app_err = AppError::from(err);
        assert_eq!(app_err.status, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(app_err.error, "internal_error");
    }

    #[test]
    fn test_from_io_error_is_500() {
        use alfred_common::error::AlfredError;
        let io_err = std::io::Error::new(std::io::ErrorKind::NotFound, "file missing");
        let err = AlfredError::Io(io_err);
        let app_err = AppError::from(err);
        assert_eq!(app_err.status, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(app_err.error, "internal_error");
    }

    #[test]
    fn test_from_json_error_is_500() {
        use alfred_common::error::AlfredError;
        let json_err = serde_json::from_str::<serde_json::Value>("not json").unwrap_err();
        let err = AlfredError::Json(json_err);
        let app_err = AppError::from(err);
        assert_eq!(app_err.status, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(app_err.error, "internal_error");
    }
}
