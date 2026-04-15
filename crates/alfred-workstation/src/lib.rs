/// Alfred Workstation library: shared types and modules.
///
/// The `main.rs` binary imports from here; integration tests import this crate.
use std::path::PathBuf;
use std::sync::Arc;

use serde::Deserialize;
use sqlx::SqlitePool;

use alfred_common::config::BaseConfig;
use alfred_common::ollama::OllamaClient;
use alfred_common::ssh::SshManager;

pub mod db;
pub mod deploy;
pub mod wakeword;

/// Shared application state, injected into all route handlers via axum's `State` extractor.
#[derive(Clone)]
pub struct AppState {
    pub db: SqlitePool,
    pub ssh: SshManager,
    pub ollama: OllamaClient,
    pub swarm: Arc<deploy::core::swarm::SwarmManager>,
    pub orchestrator: Arc<deploy::core::orchestrator::DeploymentOrchestrator>,
    pub tts: Arc<wakeword::core::tts::PiperTts>,
    pub data_dir: PathBuf,
    pub ws: alfred_web::websocket::ConnectionManager,
    pub wakeword_config: WakewordValidationConfig,
    pub dry_run: bool,
}

/// Deploy orchestration configuration.
#[derive(Debug, Clone, Deserialize)]
pub struct DeployConfig {
    /// Maximum time (seconds) a single phase can run before timeout
    #[serde(default = "default_phase_timeout_secs")]
    pub phase_timeout_secs: u64,
    /// Maximum combined stdout+stderr bytes captured per phase
    #[serde(default = "default_max_output_bytes")]
    pub max_output_bytes: usize,
}

impl Default for DeployConfig {
    fn default() -> Self {
        Self {
            phase_timeout_secs: default_phase_timeout_secs(),
            max_output_bytes: default_max_output_bytes(),
        }
    }
}

fn default_phase_timeout_secs() -> u64 { 3600 }
fn default_max_output_bytes() -> usize { 50 * 1024 * 1024 }

/// Wake word audio validation configuration.
#[derive(Debug, Clone, Deserialize)]
pub struct WakewordValidationConfig {
    #[serde(default = "default_required_sample_rate")]
    pub required_sample_rate: u32,
    #[serde(default = "default_required_channels")]
    pub required_channels: u16,
    #[serde(default = "default_min_duration_ms")]
    pub min_duration_ms: i32,
    #[serde(default = "default_max_duration_ms")]
    pub max_duration_ms: i32,
    #[serde(default = "default_min_peak_amplitude")]
    pub min_peak_amplitude: f64,
    #[serde(default = "default_clipping_threshold")]
    pub clipping_threshold: f64,
}

impl Default for WakewordValidationConfig {
    fn default() -> Self {
        Self {
            required_sample_rate: default_required_sample_rate(),
            required_channels: default_required_channels(),
            min_duration_ms: default_min_duration_ms(),
            max_duration_ms: default_max_duration_ms(),
            min_peak_amplitude: default_min_peak_amplitude(),
            clipping_threshold: default_clipping_threshold(),
        }
    }
}

fn default_required_sample_rate() -> u32 { 16000 }
fn default_required_channels() -> u16 { 1 }
fn default_min_duration_ms() -> i32 { 300 }
fn default_max_duration_ms() -> i32 { 5000 }
fn default_min_peak_amplitude() -> f64 { 0.05 }
fn default_clipping_threshold() -> f64 { 0.95 }

/// Workstation-specific configuration.
#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct WorkstationConfig {
    #[serde(flatten)]
    pub base: BaseConfig,
    #[serde(default = "default_database_url")]
    pub database_url: String,
    #[serde(default = "default_bind_address")]
    pub bind_address: String,
    pub piper_tts_url: Option<String>,
    #[serde(default = "default_data_dir")]
    pub data_dir: String,
    #[serde(default = "default_scripts_dir")]
    pub scripts_dir: String,
    #[serde(default)]
    pub deploy: DeployConfig,
    #[serde(default)]
    pub wakeword: WakewordValidationConfig,
}

fn default_database_url() -> String { "sqlite:alfred-workstation.db?mode=rwc".into() }
fn default_bind_address() -> String { "0.0.0.0:8000".into() }
fn default_data_dir() -> String { "data".into() }
fn default_scripts_dir() -> String { "scripts".into() }

impl Default for WorkstationConfig {
    fn default() -> Self {
        Self {
            base: BaseConfig {
                debug: false,
                dry_run: false,
                address_mode: "hostname".to_string(),
                cluster_network: "192.168.8.0/24".to_string(),
                ssh: Default::default(),
                ollama: Default::default(),
                zenoh: Default::default(),
                nodes: alfred_common::cluster_topology::default_nodes(),
            },
            database_url: default_database_url(),
            bind_address: default_bind_address(),
            piper_tts_url: None,
            data_dir: default_data_dir(),
            scripts_dir: default_scripts_dir(),
            deploy: DeployConfig::default(),
            wakeword: WakewordValidationConfig::default(),
        }
    }
}
