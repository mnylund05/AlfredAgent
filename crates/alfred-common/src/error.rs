/// Unified error types for the Alfred platform.
///
/// Library crates use typed errors via `thiserror`.
/// Application crates can convert these into `anyhow::Error` at the boundary.

#[derive(Debug, thiserror::Error)]
pub enum AlfredError {
    #[error("SSH connection failed to {hostname}: {message}")]
    SshConnection { hostname: String, message: String },

    #[error("SSH command failed on {hostname} (exit code {exit_code}): {stderr}")]
    SshCommand {
        hostname: String,
        exit_code: i32,
        stderr: String,
    },

    #[error("SSH timeout connecting to {hostname} after {seconds}s")]
    SshTimeout { hostname: String, seconds: u64 },

    #[error("Ollama request failed: {message}")]
    Ollama { message: String },

    #[error("Ollama model not found: {model}")]
    OllamaModelNotFound { model: String },

    #[error("Ollama streaming error: {message}")]
    OllamaStream { message: String },

    #[error("Database error: {0}")]
    Database(#[from] sqlx::Error),

    #[error("Database migration error: {0}")]
    Migration(#[from] sqlx::migrate::MigrateError),

    #[error("Zenoh error: {message}")]
    Zenoh { message: String },

    #[error("Unknown node: {hostname}")]
    UnknownNode { hostname: String },

    #[error("Unknown node role: {role}")]
    UnknownRole { role: String },

    #[error("Configuration error: {message}")]
    Config { message: String },

    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),

    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("HTTP request error: {0}")]
    Http(#[from] reqwest::Error),
}

pub type Result<T> = std::result::Result<T, AlfredError>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_ssh_connection_error_display() {
        let err = AlfredError::SshConnection {
            hostname: "alfred-mgmt".into(),
            message: "refused".into(),
        };
        let display = format!("{err}");
        assert!(display.contains("alfred-mgmt"));
        assert!(display.contains("refused"));
    }

    #[test]
    fn test_io_error_display() {
        let io_err = std::io::Error::new(std::io::ErrorKind::NotFound, "missing");
        let err = AlfredError::Io(io_err);
        let display = format!("{err}");
        assert!(display.contains("missing"));
    }

    #[test]
    fn test_result_type_alias() {
        let ok: Result<i32> = Ok(42);
        assert_eq!(ok.unwrap(), 42);

        let err: Result<i32> = Err(AlfredError::Config {
            message: "bad".into(),
        });
        assert!(err.is_err());
    }

    #[test]
    fn test_ssh_command_error_display() {
        let err = AlfredError::SshCommand {
            hostname: "alfred-speech".into(),
            exit_code: 127,
            stderr: "command not found".into(),
        };
        let display = format!("{err}");
        assert!(display.contains("alfred-speech"));
        assert!(display.contains("127"));
        assert!(display.contains("command not found"));
    }

    #[test]
    fn test_ssh_timeout_error_display() {
        let err = AlfredError::SshTimeout {
            hostname: "alfred-kitchen".into(),
            seconds: 30,
        };
        let display = format!("{err}");
        assert!(display.contains("alfred-kitchen"));
        assert!(display.contains("30"));
    }

    #[test]
    fn test_ollama_error_display() {
        let err = AlfredError::Ollama {
            message: "connection refused".into(),
        };
        assert!(format!("{err}").contains("connection refused"));
    }

    #[test]
    fn test_ollama_model_not_found_display() {
        let err = AlfredError::OllamaModelNotFound {
            model: "llama99".into(),
        };
        assert!(format!("{err}").contains("llama99"));
    }

    #[test]
    fn test_zenoh_error_display() {
        let err = AlfredError::Zenoh {
            message: "session closed".into(),
        };
        assert!(format!("{err}").contains("session closed"));
    }

    #[test]
    fn test_unknown_node_error_display() {
        let err = AlfredError::UnknownNode {
            hostname: "nonexistent".into(),
        };
        assert!(format!("{err}").contains("nonexistent"));
    }

    #[test]
    fn test_unknown_role_error_display() {
        let err = AlfredError::UnknownRole {
            role: "supervisor".into(),
        };
        assert!(format!("{err}").contains("supervisor"));
    }

    #[test]
    fn test_config_error_display() {
        let err = AlfredError::Config {
            message: "missing field".into(),
        };
        assert!(format!("{err}").contains("missing field"));
    }

    #[test]
    fn test_io_error_conversion() {
        let io_err = std::io::Error::new(std::io::ErrorKind::PermissionDenied, "access denied");
        let err: AlfredError = io_err.into();
        assert!(matches!(err, AlfredError::Io(_)));
    }

    #[test]
    fn test_json_error_conversion() {
        let json_err = serde_json::from_str::<serde_json::Value>("invalid").unwrap_err();
        let err: AlfredError = json_err.into();
        assert!(matches!(err, AlfredError::Json(_)));
    }
}
