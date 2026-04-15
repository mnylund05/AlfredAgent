/// Shared configuration loading patterns for Alfred applications.
///
/// Uses the `config` crate to merge settings from (highest wins):
/// 1. `ALFRED_` env vars (double-underscore separator for nesting)
/// 2. `.env` file
/// 3. Binary-specific TOML (e.g., `config/agent.toml`)
/// 4. Common TOML (`config/common.toml`)
/// 5. Compiled-in `#[serde(default)]` values
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::cluster_topology::NodeInfo;
use crate::zenoh_ipc::ZenohConfig;

/// Base configuration shared by all Alfred applications.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct BaseConfig {
    /// Enable debug logging
    #[serde(default)]
    pub debug: bool,

    /// Enable dry-run mode (no actual changes)
    #[serde(default)]
    pub dry_run: bool,

    /// Node addressing mode: "hostname" or "ip"
    #[serde(default = "default_address_mode")]
    pub address_mode: String,

    /// Cluster network CIDR
    #[serde(default = "default_cluster_network")]
    pub cluster_network: String,

    /// SSH configuration
    #[serde(default)]
    pub ssh: SshConfig,

    /// Ollama configuration
    #[serde(default)]
    pub ollama: OllamaConfig,

    /// Zenoh configuration
    #[serde(default)]
    pub zenoh: ZenohConfig,

    /// Cluster node definitions (overridable via TOML)
    #[serde(default = "crate::cluster_topology::default_nodes")]
    pub nodes: Vec<NodeInfo>,
}

/// SSH connection settings.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct SshConfig {
    /// Default SSH username for cluster operations
    #[serde(default = "default_ssh_user")]
    pub default_user: String,

    /// SSH connection timeout in seconds
    #[serde(default = "default_ssh_timeout")]
    pub timeout_seconds: u64,

    /// Path to SSH private key
    pub key_path: Option<PathBuf>,

    /// Path to known_hosts file
    pub known_hosts_path: Option<PathBuf>,
}

impl Default for SshConfig {
    fn default() -> Self {
        Self {
            default_user: default_ssh_user(),
            timeout_seconds: default_ssh_timeout(),
            key_path: None,
            known_hosts_path: None,
        }
    }
}

/// Supported address modes for node resolution.
const VALID_ADDRESS_MODES: &[&str] = &["hostname", "ip"];

impl BaseConfig {
    /// Validate configuration values. Returns an error if any values are invalid.
    pub fn validate(&self) -> crate::error::Result<()> {
        if !VALID_ADDRESS_MODES.contains(&self.address_mode.as_str()) {
            return Err(crate::error::AlfredError::Config {
                message: format!(
                    "Invalid address_mode '{}', must be one of: {}",
                    self.address_mode,
                    VALID_ADDRESS_MODES.join(", ")
                ),
            });
        }
        self.ssh.validate()?;
        self.ollama.validate()?;
        self.zenoh.validate()?;
        Ok(())
    }
}

impl Default for BaseConfig {
    fn default() -> Self {
        Self {
            debug: false,
            dry_run: false,
            address_mode: default_address_mode(),
            cluster_network: default_cluster_network(),
            ssh: SshConfig::default(),
            ollama: OllamaConfig::default(),
            zenoh: ZenohConfig::default(),
            nodes: crate::cluster_topology::default_nodes(),
        }
    }
}

impl SshConfig {
    /// Validate SSH configuration values.
    pub fn validate(&self) -> crate::error::Result<()> {
        if self.timeout_seconds == 0 {
            return Err(crate::error::AlfredError::Config {
                message: "SSH timeout_seconds must be greater than 0".to_string(),
            });
        }
        if self.default_user.is_empty() {
            return Err(crate::error::AlfredError::Config {
                message: "SSH default_user must not be empty".to_string(),
            });
        }
        if let Some(ref key) = self.key_path {
            if !key.exists() {
                return Err(crate::error::AlfredError::Config {
                    message: format!("SSH key file not found: {}", key.display()),
                });
            }
        }
        if let Some(ref hosts) = self.known_hosts_path {
            if !hosts.exists() {
                return Err(crate::error::AlfredError::Config {
                    message: format!("SSH known_hosts file not found: {}", hosts.display()),
                });
            }
        }
        Ok(())
    }
}

impl OllamaConfig {
    /// Validate Ollama configuration values.
    pub fn validate(&self) -> crate::error::Result<()> {
        if self.timeout_seconds == 0 {
            return Err(crate::error::AlfredError::Config {
                message: "Ollama timeout_seconds must be greater than 0".to_string(),
            });
        }
        if self.host.is_empty() {
            return Err(crate::error::AlfredError::Config {
                message: "Ollama host must not be empty".to_string(),
            });
        }
        if !self.host.starts_with("http://") && !self.host.starts_with("https://") {
            return Err(crate::error::AlfredError::Config {
                message: format!(
                    "Ollama host must start with http:// or https://, got '{}'",
                    self.host
                ),
            });
        }
        Ok(())
    }
}

/// Ollama LLM configuration.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct OllamaConfig {
    /// Ollama API host URL
    #[serde(default = "default_ollama_host")]
    pub host: String,

    /// Default model for inference
    #[serde(default = "default_ollama_model")]
    pub model: String,

    /// Request timeout in seconds
    #[serde(default = "default_ollama_timeout")]
    pub timeout_seconds: u64,
}

impl Default for OllamaConfig {
    fn default() -> Self {
        Self {
            host: default_ollama_host(),
            model: default_ollama_model(),
            timeout_seconds: default_ollama_timeout(),
        }
    }
}

/// Load configuration from file and environment.
///
/// Priority (highest to lowest):
/// 1. Environment variables (prefixed with `ALFRED_`)
/// 2. `.env` file in current directory
/// 3. Config file at the given path
/// 4. Compiled-in defaults
pub fn load_config<T: serde::de::DeserializeOwned>(
    config_path: Option<&str>,
) -> Result<T, crate::error::AlfredError> {
    let mut builder = config::Config::builder();

    // Add config file if provided
    if let Some(path) = config_path {
        builder = builder.add_source(config::File::with_name(path).required(false));
    }

    // Add .env file
    builder = builder.add_source(config::File::with_name(".env").required(false));

    // Add environment variables with ALFRED_ prefix.
    // Double underscore separator means ALFRED_SSH__DEFAULT_USER maps to ssh.default_user
    // (single underscore within field names is preserved).
    builder = builder.add_source(
        config::Environment::with_prefix("ALFRED")
            .separator("__")
            .try_parsing(true),
    );

    builder
        .build()
        .and_then(|c| c.try_deserialize())
        .map_err(|e| crate::error::AlfredError::Config {
            message: e.to_string(),
        })
}

/// Load configuration with layered TOML files.
///
/// Priority (highest to lowest):
/// 1. `ALFRED_` env vars (double-underscore separator for nesting)
/// 2. `.env` file
/// 3. Binary-specific TOML (e.g., `config/agent.toml`)
/// 4. Common TOML (`config/common.toml`)
/// 5. Compiled-in `#[serde(default)]` values
pub fn load_config_layered<T: serde::de::DeserializeOwned>(
    common_path: Option<&str>,
    specific_path: Option<&str>,
) -> Result<T, crate::error::AlfredError> {
    let mut builder = config::Config::builder();

    // Layer 4: Common TOML (lowest priority of file sources)
    if let Some(path) = common_path {
        builder = builder.add_source(config::File::with_name(path).required(false));
    }

    // Layer 3: Binary-specific TOML
    if let Some(path) = specific_path {
        builder = builder.add_source(config::File::with_name(path).required(false));
    }

    // Layer 2: .env file
    builder = builder.add_source(config::File::with_name(".env").required(false));

    // Layer 1: Environment variables (highest priority)
    builder = builder.add_source(
        config::Environment::with_prefix("ALFRED")
            .separator("__")
            .try_parsing(true),
    );

    builder
        .build()
        .and_then(|c| c.try_deserialize())
        .map_err(|e| crate::error::AlfredError::Config {
            message: e.to_string(),
        })
}

fn default_address_mode() -> String {
    "hostname".into()
}

fn default_cluster_network() -> String {
    "192.168.8.0/24".into()
}

pub fn default_ssh_user() -> String {
    "alfred".into()
}

fn default_ssh_timeout() -> u64 {
    30
}

fn default_ollama_host() -> String {
    "http://localhost:11434".into()
}

fn default_ollama_model() -> String {
    "llama3.2:3b".into()
}

fn default_ollama_timeout() -> u64 {
    120
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_default_ssh_user() {
        assert_eq!(default_ssh_user(), "alfred");
    }

    #[test]
    fn test_default_ssh_timeout() {
        assert_eq!(default_ssh_timeout(), 30);
    }

    #[test]
    fn test_default_ollama_host() {
        assert_eq!(default_ollama_host(), "http://localhost:11434");
    }

    #[test]
    fn test_default_ollama_model() {
        assert_eq!(default_ollama_model(), "llama3.2:3b");
    }

    #[test]
    fn test_default_ollama_timeout() {
        assert_eq!(default_ollama_timeout(), 120);
    }

    #[test]
    fn test_default_address_mode() {
        assert_eq!(default_address_mode(), "hostname");
    }

    #[test]
    fn test_ssh_config_default() {
        let config = SshConfig::default();
        assert_eq!(config.default_user, "alfred");
        assert_eq!(config.timeout_seconds, 30);
        assert!(config.key_path.is_none());
        assert!(config.known_hosts_path.is_none());
    }

    #[test]
    fn test_ollama_config_default() {
        let config = OllamaConfig::default();
        assert_eq!(config.host, "http://localhost:11434");
        assert_eq!(config.model, "llama3.2:3b");
        assert_eq!(config.timeout_seconds, 120);
    }

    #[test]
    fn test_base_config_validate_defaults() {
        let config = BaseConfig {
            debug: false,
            dry_run: false,
            address_mode: "hostname".into(),
            cluster_network: default_cluster_network(),
            ssh: SshConfig::default(),
            ollama: OllamaConfig::default(),
            zenoh: ZenohConfig::default(),
            nodes: crate::cluster_topology::default_nodes(),
        };
        assert!(config.validate().is_ok());
    }

    #[test]
    fn test_base_config_validate_ip_mode() {
        let config = BaseConfig {
            debug: false,
            dry_run: false,
            address_mode: "ip".into(),
            cluster_network: default_cluster_network(),
            ssh: SshConfig::default(),
            ollama: OllamaConfig::default(),
            zenoh: ZenohConfig::default(),
            nodes: crate::cluster_topology::default_nodes(),
        };
        assert!(config.validate().is_ok());
    }

    #[test]
    fn test_base_config_validate_invalid_address_mode() {
        let config = BaseConfig {
            debug: false,
            dry_run: false,
            address_mode: "fqdn".into(),
            cluster_network: default_cluster_network(),
            ssh: SshConfig::default(),
            ollama: OllamaConfig::default(),
            zenoh: ZenohConfig::default(),
            nodes: crate::cluster_topology::default_nodes(),
        };
        assert!(config.validate().is_err());
    }

    #[test]
    fn test_default_cluster_network() {
        assert_eq!(default_cluster_network(), "192.168.8.0/24");
    }

    #[test]
    fn test_load_config_layered_with_missing_files() {
        // Should succeed with compiled-in defaults when files don't exist
        let result: Result<BaseConfig, _> =
            load_config_layered(Some("nonexistent/common"), Some("nonexistent/specific"));
        assert!(
            result.is_ok(),
            "load_config_layered should succeed with missing files: {:?}",
            result.err()
        );
        let config = result.unwrap();
        assert_eq!(config.address_mode, "hostname");
        assert_eq!(config.cluster_network, "192.168.8.0/24");
    }

    #[test]
    fn test_ssh_config_validate_zero_timeout() {
        let config = SshConfig {
            timeout_seconds: 0,
            ..SshConfig::default()
        };
        assert!(config.validate().is_err());
    }

    #[test]
    fn test_ssh_config_validate_empty_user() {
        let config = SshConfig {
            default_user: String::new(),
            ..SshConfig::default()
        };
        assert!(config.validate().is_err());
    }

    #[test]
    fn test_ollama_config_validate_zero_timeout() {
        let config = OllamaConfig {
            timeout_seconds: 0,
            ..OllamaConfig::default()
        };
        assert!(config.validate().is_err());
    }

    #[test]
    fn test_ollama_config_validate_empty_host() {
        let config = OllamaConfig {
            host: String::new(),
            ..OllamaConfig::default()
        };
        assert!(config.validate().is_err());
    }

    #[test]
    fn test_ollama_config_validate_invalid_host_scheme() {
        let config = OllamaConfig {
            host: "ftp://localhost:11434".into(),
            ..OllamaConfig::default()
        };
        assert!(config.validate().is_err());
    }

    #[test]
    fn test_ollama_config_validate_https() {
        let config = OllamaConfig {
            host: "https://ollama.example.com".into(),
            ..OllamaConfig::default()
        };
        assert!(config.validate().is_ok());
    }

    #[test]
    fn test_ssh_config_validate_missing_key_path() {
        let config = SshConfig {
            key_path: Some(PathBuf::from("/nonexistent/path/to/key")),
            ..SshConfig::default()
        };
        let err = config.validate().unwrap_err();
        let msg = format!("{err}");
        assert!(msg.contains("SSH key file not found"), "Error was: {msg}");
    }

    #[test]
    fn test_ssh_config_validate_missing_known_hosts() {
        let config = SshConfig {
            known_hosts_path: Some(PathBuf::from("/nonexistent/path/to/known_hosts")),
            ..SshConfig::default()
        };
        let err = config.validate().unwrap_err();
        let msg = format!("{err}");
        assert!(msg.contains("SSH known_hosts file not found"), "Error was: {msg}");
    }

    #[test]
    fn test_ssh_config_validate_none_paths_ok() {
        let config = SshConfig {
            key_path: None,
            known_hosts_path: None,
            ..SshConfig::default()
        };
        assert!(config.validate().is_ok());
    }

    #[test]
    fn test_load_config_layered_with_both_none_returns_default() {
        let result: Result<BaseConfig, _> = load_config_layered(None, None);
        assert!(result.is_ok(), "load_config_layered(None, None) should succeed: {:?}", result.err());
        let config = result.unwrap();
        assert_eq!(config.address_mode, "hostname");
        assert_eq!(config.ssh.default_user, "alfred");
        assert_eq!(config.ollama.host, "http://localhost:11434");
    }

    #[test]
    fn test_base_config_default_values() {
        let config = BaseConfig::default();
        assert!(!config.debug);
        assert!(!config.dry_run);
        assert_eq!(config.address_mode, "hostname");
        assert_eq!(config.cluster_network, "192.168.8.0/24");
        assert_eq!(config.ssh.default_user, "alfred");
        assert_eq!(config.ollama.model, "llama3.2:3b");
        assert_eq!(config.nodes.len(), 8);
    }

    #[test]
    fn test_base_config_validate_cascades_ssh_error() {
        let config = BaseConfig {
            ssh: SshConfig {
                timeout_seconds: 0,
                ..SshConfig::default()
            },
            ..BaseConfig::default()
        };
        let err = config.validate().unwrap_err();
        let msg = format!("{err}");
        assert!(msg.contains("SSH timeout"), "Expected SSH validation error: {msg}");
    }

    #[test]
    fn test_base_config_validate_cascades_ollama_error() {
        let config = BaseConfig {
            ollama: OllamaConfig {
                host: String::new(),
                ..OllamaConfig::default()
            },
            ..BaseConfig::default()
        };
        let err = config.validate().unwrap_err();
        let msg = format!("{err}");
        assert!(msg.contains("Ollama host"), "Expected Ollama validation error: {msg}");
    }

    #[test]
    fn test_zenoh_config_default_values() {
        let config = crate::zenoh_ipc::ZenohConfig::default();
        assert_eq!(config.mode, "client");
        assert!(!config.connect.is_empty());
        assert!(config.listen.is_empty());
        assert!(!config.shared_memory);
    }

    #[test]
    fn test_zenoh_config_validate_invalid_mode() {
        let config = crate::zenoh_ipc::ZenohConfig {
            mode: "broadcast".into(),
            ..crate::zenoh_ipc::ZenohConfig::default()
        };
        let err = config.validate().unwrap_err();
        let msg = format!("{err}");
        assert!(msg.contains("Invalid Zenoh mode"), "Expected mode error: {msg}");
    }

    #[test]
    fn test_base_config_validate_invalid_address_mode_message() {
        let config = BaseConfig {
            address_mode: "dns".into(),
            ..BaseConfig::default()
        };
        let err = config.validate().unwrap_err();
        let msg = format!("{err}");
        assert!(msg.contains("dns"), "Error should contain invalid mode: {msg}");
        assert!(msg.contains("hostname"), "Error should list valid modes: {msg}");
    }
}
