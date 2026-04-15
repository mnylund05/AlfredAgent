/// Agent configuration structs.
///
/// Extracted from main.rs so integration tests can access them via the lib target.
use serde::Deserialize;

use alfred_common::config::BaseConfig;

/// Top-level agent configuration, deserialized from config/common.toml + config/agent.toml.
#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct AgentConfig {
    #[serde(flatten)]
    pub base: BaseConfig,

    /// Prometheus metrics server port
    #[serde(default = "default_metrics_port")]
    pub metrics_port: u16,

    /// Zenoh heartbeat interval in seconds
    #[serde(default = "default_heartbeat_interval")]
    pub heartbeat_interval_secs: u64,

    /// Satellite role configuration
    #[serde(default)]
    pub satellite: SatelliteConfig,

    /// Speech role configuration
    #[serde(default)]
    pub speech: SpeechConfig,

    /// AI role configuration
    #[serde(default)]
    pub ai: AiConfig,

    /// Memory/DB role configuration
    #[serde(default)]
    pub memory: MemoryConfig,
}

fn default_metrics_port() -> u16 { 9100 }
fn default_heartbeat_interval() -> u64 { 30 }

impl Default for AgentConfig {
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
            metrics_port: default_metrics_port(),
            heartbeat_interval_secs: default_heartbeat_interval(),
            satellite: SatelliteConfig::default(),
            speech: SpeechConfig::default(),
            ai: AiConfig::default(),
            memory: MemoryConfig::default(),
        }
    }
}

/// Satellite role sub-config.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct SatelliteConfig {
    pub audio: SatelliteAudioConfig,
    pub wakeword: SatelliteWakewordConfig,
    pub vad: SatelliteVadConfig,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct SatelliteAudioConfig {
    pub sample_rate: u32,
    pub channels: u16,
    pub chunk_size: u32,
    pub noise_gate_threshold: f64,
    pub device: String,
    pub max_retries: u32,
    pub initial_backoff_secs: u64,
}

impl Default for SatelliteAudioConfig {
    fn default() -> Self {
        Self {
            sample_rate: 16000,
            channels: 1,
            chunk_size: 1280,
            noise_gate_threshold: 0.01,
            device: "default".into(),
            max_retries: 5,
            initial_backoff_secs: 1,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct SatelliteWakewordConfig {
    pub model_path: String,
    pub threshold: f64,
    pub trigger_count: u32,
    pub refractory_frames: u32,
}

impl Default for SatelliteWakewordConfig {
    fn default() -> Self {
        Self {
            model_path: "/etc/alfred/models/wakeword.onnx".into(),
            threshold: 0.5,
            trigger_count: 3,
            refractory_frames: 50,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct SatelliteVadConfig {
    pub energy_threshold: f64,
    pub frame_size: u32,
    pub min_speech_frames: u32,
    pub max_silence_frames: u32,
    pub max_buffer_seconds: u32,
}

impl Default for SatelliteVadConfig {
    fn default() -> Self {
        Self {
            energy_threshold: 0.02,
            frame_size: 320,
            min_speech_frames: 5,
            max_silence_frames: 30,
            max_buffer_seconds: 10,
        }
    }
}

/// Speech role sub-config.
#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct SpeechConfig {
    pub whisper: SpeechEndpointConfig,
    pub piper: SpeechEndpointConfig,
    pub pipeline_timeout_secs: u64,
    pub max_audio_buffer_seconds: u32,
}

impl Default for SpeechConfig {
    fn default() -> Self {
        Self {
            whisper: SpeechEndpointConfig { host: "127.0.0.1".into(), port: 10300 },
            piper: SpeechEndpointConfig { host: "127.0.0.1".into(), port: 10200 },
            pipeline_timeout_secs: 30,
            max_audio_buffer_seconds: 30,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct SpeechEndpointConfig {
    #[serde(default = "default_localhost")]
    pub host: String,
    pub port: u16,
}

fn default_localhost() -> String { "127.0.0.1".into() }

/// AI role sub-config.
#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct AiConfig {
    pub searxng_url: String,
    pub search_enabled: bool,
    pub search_max_results: u32,
    pub search_timeout_secs: u64,
    pub search_store_memory: bool,
}

impl Default for AiConfig {
    fn default() -> Self {
        Self {
            searxng_url: "http://192.168.8.33:8888".into(),
            search_enabled: true,
            search_max_results: 5,
            search_timeout_secs: 10,
            search_store_memory: true,
        }
    }
}

/// Memory/DB role sub-config.
#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct MemoryConfig {
    pub postgres_url: Option<String>,
    pub chromadb_url: Option<String>,
    pub pool_max_connections: u32,
    pub pool_timeout_secs: u64,
}

impl Default for MemoryConfig {
    fn default() -> Self {
        Self {
            postgres_url: None,
            chromadb_url: None,
            pool_max_connections: 5,
            pool_timeout_secs: 10,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_agent_config_default() {
        let config = AgentConfig::default();
        assert_eq!(config.metrics_port, 9100);
        assert_eq!(config.heartbeat_interval_secs, 30);
        assert!(!config.base.debug);
        assert!(!config.base.dry_run);
        assert_eq!(config.base.address_mode, "hostname");
        assert_eq!(config.base.cluster_network, "192.168.8.0/24");
    }

    #[test]
    fn test_satellite_audio_config_defaults() {
        let config = SatelliteAudioConfig::default();
        assert_eq!(config.sample_rate, 16000);
        assert_eq!(config.channels, 1);
        assert_eq!(config.chunk_size, 1280);
        assert!((config.noise_gate_threshold - 0.01).abs() < f64::EPSILON);
        assert_eq!(config.device, "default");
        assert_eq!(config.max_retries, 5);
        assert_eq!(config.initial_backoff_secs, 1);
    }

    #[test]
    fn test_satellite_wakeword_config_defaults() {
        let config = SatelliteWakewordConfig::default();
        assert_eq!(config.model_path, "/etc/alfred/models/wakeword.onnx");
        assert!((config.threshold - 0.5).abs() < f64::EPSILON);
        assert_eq!(config.trigger_count, 3);
        assert_eq!(config.refractory_frames, 50);
    }

    #[test]
    fn test_satellite_vad_config_defaults() {
        let config = SatelliteVadConfig::default();
        assert!((config.energy_threshold - 0.02).abs() < f64::EPSILON);
        assert_eq!(config.frame_size, 320);
        assert_eq!(config.min_speech_frames, 5);
        assert_eq!(config.max_silence_frames, 30);
        assert_eq!(config.max_buffer_seconds, 10);
    }

    #[test]
    fn test_speech_config_defaults() {
        let config = SpeechConfig::default();
        assert_eq!(config.whisper.host, "127.0.0.1");
        assert_eq!(config.whisper.port, 10300);
        assert_eq!(config.piper.host, "127.0.0.1");
        assert_eq!(config.piper.port, 10200);
        assert_eq!(config.pipeline_timeout_secs, 30);
        assert_eq!(config.max_audio_buffer_seconds, 30);
    }

    #[test]
    fn test_ai_config_defaults() {
        let config = AiConfig::default();
        assert_eq!(config.searxng_url, "http://192.168.8.33:8888");
        assert!(config.search_enabled);
        assert_eq!(config.search_max_results, 5);
        assert_eq!(config.search_timeout_secs, 10);
        assert!(config.search_store_memory);
    }

    #[test]
    fn test_memory_config_defaults() {
        let config = MemoryConfig::default();
        assert!(config.postgres_url.is_none());
        assert!(config.chromadb_url.is_none());
        assert_eq!(config.pool_max_connections, 5);
        assert_eq!(config.pool_timeout_secs, 10);
    }

    #[test]
    fn test_satellite_config_default_nested() {
        let config = SatelliteConfig::default();
        assert_eq!(config.audio.sample_rate, 16000);
        assert_eq!(config.wakeword.trigger_count, 3);
        assert_eq!(config.vad.min_speech_frames, 5);
    }

    #[test]
    fn test_agent_config_contains_all_sub_configs() {
        let config = AgentConfig::default();
        assert_eq!(config.satellite.audio.sample_rate, 16000);
        assert_eq!(config.speech.whisper.port, 10300);
        assert_eq!(config.ai.searxng_url, "http://192.168.8.33:8888");
        assert!(config.memory.postgres_url.is_none());
    }

    #[test]
    fn test_default_helper_functions() {
        assert_eq!(default_metrics_port(), 9100);
        assert_eq!(default_heartbeat_interval(), 30);
        assert_eq!(default_localhost(), "127.0.0.1");
    }

    #[test]
    fn test_agent_config_base_has_8_nodes() {
        let config = AgentConfig::default();
        assert_eq!(config.base.nodes.len(), 8);
    }

    #[test]
    fn test_memory_config_with_explicit_urls() {
        let config = MemoryConfig {
            postgres_url: Some("postgres://test:test@localhost/test".into()),
            chromadb_url: Some("http://custom:9000".into()),
            ..Default::default()
        };
        assert!(config.postgres_url.is_some());
        assert!(config.chromadb_url.is_some());
        assert_eq!(config.pool_max_connections, 5); // other defaults preserved
    }
}
