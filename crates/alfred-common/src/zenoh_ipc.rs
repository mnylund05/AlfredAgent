/// Zenoh IPC and pub/sub integration for the Alfred cluster.
///
/// Zenoh replaces both Mosquitto (MQTT) and RabbitMQ with a single
/// router-based mesh. A Zenoh router runs on alfred-mgmt (192.168.8.30:7447)
/// and all agents connect as TCP clients.
///
/// Topic namespace: `alfred/{node}/{service}/{event}`
/// Examples:
///   - `alfred/kitchen/satellite/wake_word_detected`
///   - `alfred/speech/pipeline/transcript`
///   - `alfred/ai-functions/bridge/inference_result`
use std::sync::Arc;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::error::AlfredError;

// ---------------------------------------------------------------------------
// Topics
// ---------------------------------------------------------------------------

/// Zenoh topic namespace.
///
/// `publish` contains functions that return concrete key expressions (no wildcards).
/// `subscribe` contains constants/functions with wildcard patterns for subscribers.
pub mod topics {
    /// Concrete key expressions for publishing (no wildcards).
    pub mod publish {
        pub fn wake_word_detected(satellite: &str) -> String {
            format!("alfred/{satellite}/satellite/wake_word_detected")
        }

        pub fn audio_utterance(satellite: &str) -> String {
            format!("alfred/{satellite}/satellite/audio_utterance")
        }

        pub fn tts_response(target_satellite: &str) -> String {
            format!("alfred/{target_satellite}/satellite/tts_response")
        }

        pub fn inference_request() -> String {
            "alfred/ai-functions/bridge/inference_request".into()
        }

        pub fn inference_result() -> String {
            "alfred/ai-functions/bridge/inference_result".into()
        }

        pub fn health_heartbeat(node: &str) -> String {
            format!("alfred/{node}/health/heartbeat")
        }

        pub fn memory_chat_response() -> String {
            "alfred/db/memory/chat_response".into()
        }

        pub fn memory_search_response() -> String {
            "alfred/db/memory/search_response".into()
        }
    }

    /// Wildcard key expressions for subscribing.
    pub mod subscribe {
        /// Wake word events from any satellite.
        pub const WAKE_WORD_ALL: &str = "alfred/*/satellite/wake_word_detected";

        /// Audio utterances from any satellite.
        pub const AUDIO_UTTERANCE_ALL: &str = "alfred/*/satellite/audio_utterance";

        /// TTS response for a specific satellite.
        pub fn tts_response(satellite: &str) -> String {
            format!("alfred/{satellite}/satellite/tts_response")
        }

        /// Inference requests (subscribed by the AI node).
        pub const INFERENCE_REQUEST: &str = "alfred/ai-functions/bridge/inference_request";

        /// Inference results (subscribed by the speech node).
        pub const INFERENCE_RESULT: &str = "alfred/ai-functions/bridge/inference_result";

        /// Health heartbeats from all nodes.
        pub const HEALTH_HEARTBEAT_ALL: &str = "alfred/*/health/heartbeat";

        /// All Alfred events (used by the control plane event stream).
        pub const ALL_EVENTS: &str = "alfred/**";

        /// Memory chat requests (subscribed by the db node).
        pub const MEMORY_CHAT_REQUEST: &str = "alfred/db/memory/chat_request";

        /// Memory store requests (subscribed by the db node).
        pub const MEMORY_STORE: &str = "alfred/db/memory/store";

        /// Memory search requests (subscribed by the db node).
        pub const MEMORY_SEARCH: &str = "alfred/db/memory/search";

        /// Memory delete requests (subscribed by the db node).
        pub const MEMORY_DELETE: &str = "alfred/db/memory/delete";
    }

    /// Build a topic string for a specific node.
    pub fn for_node(node: &str, service: &str, event: &str) -> String {
        format!("alfred/{node}/{service}/{event}")
    }
}

// ---------------------------------------------------------------------------
// Message types
// ---------------------------------------------------------------------------

/// A wake word detection event published by a satellite.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WakeWordEvent {
    pub satellite: String,
    pub model: String,
    pub confidence: f32,
    pub timestamp_ms: u64,
}

/// An audio utterance captured after wake word + VAD.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AudioUtterance {
    pub satellite: String,
    pub sample_rate: u32,
    pub channels: u16,
    /// PCM audio data (16-bit signed, little-endian)
    pub audio_data: Vec<u8>,
    pub duration_ms: u32,
}

/// A speech-to-text transcript result.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TranscriptEvent {
    pub satellite: String,
    pub text: String,
    pub language: Option<String>,
    pub confidence: Option<f32>,
}

/// A TTS audio response to play on a satellite.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TtsResponse {
    pub target_satellite: String,
    pub sample_rate: u32,
    pub audio_data: Vec<u8>,
}

/// An inference request to the AI functions node.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InferenceRequest {
    pub request_id: String,
    pub prompt: String,
    pub model: Option<String>,
    pub source_satellite: String,
}

/// An inference result from the AI functions node.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InferenceResult {
    pub request_id: String,
    pub response: String,
    pub model: String,
}

/// Health heartbeat published by every node agent.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HealthHeartbeat {
    pub hostname: String,
    pub role: String,
    pub uptime_seconds: u64,
    pub memory_used_mb: u64,
    pub memory_total_mb: u64,
    pub services_healthy: Vec<String>,
    pub services_unhealthy: Vec<String>,
}

/// A chat request to the memory service.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemoryChatRequest {
    pub request_id: String,
    pub session_id: String,
    pub message: String,
}

/// A chat response from the memory service.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemoryChatResponse {
    pub request_id: String,
    pub session_id: String,
    pub response: String,
}

/// A request to store a memory entry.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemoryStoreRequest {
    pub request_id: String,
    pub text: String,
    pub metadata: Option<serde_json::Value>,
}

/// A request to search memories.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemorySearchRequest {
    pub request_id: String,
    pub query: String,
    pub limit: Option<i64>,
}

/// A search response from the memory service.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemorySearchResponse {
    pub request_id: String,
    pub results: Vec<serde_json::Value>,
}

/// A request to delete a memory entry.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemoryDeleteRequest {
    pub request_id: String,
    pub memory_id: i64,
}

// ---------------------------------------------------------------------------
// Configuration
// ---------------------------------------------------------------------------

/// Configuration for Zenoh session initialization.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ZenohConfig {
    /// Zenoh mode: "client" (default — connects to router) or "peer"
    #[serde(default = "default_zenoh_mode")]
    pub mode: String,

    /// Connect endpoints (e.g., "tcp/192.168.8.30:7447")
    #[serde(default = "default_connect")]
    pub connect: Vec<String>,

    /// Listen endpoints (e.g., "tcp/0.0.0.0:7447" for router mode)
    #[serde(default)]
    pub listen: Vec<String>,

    /// Enable shared memory transport for same-node IPC
    #[serde(default)]
    pub shared_memory: bool,
}

impl Default for ZenohConfig {
    fn default() -> Self {
        Self {
            mode: default_zenoh_mode(),
            connect: default_connect(),
            listen: vec![],
            shared_memory: false,
        }
    }
}

/// Valid Zenoh session modes.
const VALID_ZENOH_MODES: &[&str] = &["client", "peer", "router"];

/// Valid transport prefixes for Zenoh endpoints.
const VALID_ENDPOINT_PREFIXES: &[&str] = &["tcp/", "tls/", "udp/"];

impl ZenohConfig {
    /// Validate the Zenoh configuration.
    pub fn validate(&self) -> crate::error::Result<()> {
        if !VALID_ZENOH_MODES.contains(&self.mode.as_str()) {
            return Err(AlfredError::Config {
                message: format!(
                    "Invalid Zenoh mode '{}', must be one of: {}",
                    self.mode,
                    VALID_ZENOH_MODES.join(", ")
                ),
            });
        }
        if self.mode == "client" && self.connect.is_empty() {
            return Err(AlfredError::Config {
                message: "Zenoh client mode requires at least one connect endpoint".to_string(),
            });
        }
        for ep in &self.connect {
            if !VALID_ENDPOINT_PREFIXES.iter().any(|p| ep.starts_with(p)) {
                return Err(AlfredError::Config {
                    message: format!(
                        "Zenoh connect endpoint '{}' must start with one of: {}",
                        ep,
                        VALID_ENDPOINT_PREFIXES.join(", ")
                    ),
                });
            }
        }
        for ep in &self.listen {
            if !VALID_ENDPOINT_PREFIXES.iter().any(|p| ep.starts_with(p)) {
                return Err(AlfredError::Config {
                    message: format!(
                        "Zenoh listen endpoint '{}' must start with one of: {}",
                        ep,
                        VALID_ENDPOINT_PREFIXES.join(", ")
                    ),
                });
            }
        }
        Ok(())
    }
}

fn default_zenoh_mode() -> String {
    "client".into()
}

fn default_connect() -> Vec<String> {
    vec!["tcp/192.168.8.30:7447".into()]
}

// ---------------------------------------------------------------------------
// Session creation
// ---------------------------------------------------------------------------

/// Create a Zenoh session from the given configuration.
///
/// All agents should call this once at startup and share the returned
/// `Arc<Session>` across tasks.
///
/// Retries up to 3 times with exponential backoff (500ms, 1s, 2s) if the
/// initial connection fails, which handles transient network issues during
/// cluster startup.
pub async fn create_session(cfg: &ZenohConfig) -> crate::error::Result<Arc<zenoh::Session>> {
    let mut config = zenoh::Config::default();

    let mode_json = serde_json::to_string(&cfg.mode).map_err(|e| AlfredError::Zenoh {
        message: format!("Failed to serialize Zenoh mode: {e}"),
    })?;
    config
        .insert_json5("mode", &mode_json)
        .map_err(|e| AlfredError::Zenoh {
            message: format!("Failed to set Zenoh mode: {e}"),
        })?;

    if !cfg.connect.is_empty() {
        let endpoints_json = serde_json::to_string(&cfg.connect).map_err(|e| {
            AlfredError::Zenoh {
                message: format!("Failed to serialize connect endpoints: {e}"),
            }
        })?;
        config
            .insert_json5("connect/endpoints", &endpoints_json)
            .map_err(|e| AlfredError::Zenoh {
                message: format!("Failed to set connect endpoints: {e}"),
            })?;
    }

    if !cfg.listen.is_empty() {
        let listen_json = serde_json::to_string(&cfg.listen).map_err(|e| AlfredError::Zenoh {
            message: format!("Failed to serialize listen endpoints: {e}"),
        })?;
        config
            .insert_json5("listen/endpoints", &listen_json)
            .map_err(|e| AlfredError::Zenoh {
                message: format!("Failed to set listen endpoints: {e}"),
            })?;
    }

    tracing::info!(
        mode = %cfg.mode,
        connect = ?cfg.connect,
        "Opening Zenoh session"
    );

    const MAX_RETRIES: u32 = 3;
    const BASE_DELAY_MS: u64 = 500;
    const MAX_DELAY_MS: u64 = 4000;

    let mut last_err: Option<zenoh::Error> = None;
    for attempt in 0..=MAX_RETRIES {
        match zenoh::open(config.clone()).await {
            Ok(session) => {
                if attempt > 0 {
                    tracing::info!(attempt, "Zenoh session opened after retry");
                } else {
                    tracing::info!("Zenoh session opened");
                }
                return Ok(Arc::new(session));
            }
            Err(e) => {
                if attempt < MAX_RETRIES {
                    let delay_ms = (BASE_DELAY_MS * 2u64.pow(attempt)).min(MAX_DELAY_MS);
                    let delay = std::time::Duration::from_millis(delay_ms);
                    tracing::warn!(
                        attempt = attempt + 1,
                        max_retries = MAX_RETRIES,
                        delay_ms = delay.as_millis() as u64,
                        error = %e,
                        "Zenoh connection failed, retrying"
                    );
                    tokio::time::sleep(delay).await;
                }
                last_err = Some(e);
            }
        }
    }

    // last_err is guaranteed to be Some because the loop runs at least once and
    // we only reach here if all attempts failed (the Ok branch returns early).
    let err = last_err.unwrap_or_else(|| {
        // This branch is unreachable: the loop always runs at least once, so
        // last_err is always set. But we avoid panicking in library code.
        zenoh::Error::from(std::io::Error::other(
            "connection failed with no error captured",
        ))
    });
    Err(AlfredError::Zenoh {
        message: format!(
            "Failed to open Zenoh session after {} attempts: {}",
            MAX_RETRIES + 1,
            err
        ),
    })
}

// ---------------------------------------------------------------------------
// Serialization helpers
// ---------------------------------------------------------------------------

/// Serialize a message to JSON and publish it to a Zenoh topic.
///
/// Combines [`serialize_message`] and `session.put()` into a single call.
/// Use this to replace the common serialize-then-put pattern.
pub async fn publish_message<T: Serialize>(
    session: &zenoh::Session,
    topic: &str,
    msg: &T,
) -> crate::error::Result<()> {
    let payload = serialize_message(msg)?;
    session.put(topic, payload).await.map_err(|e| AlfredError::Zenoh {
        message: format!("Failed to publish to '{topic}': {e}"),
    })?;
    Ok(())
}

/// Serialize a message to bincode and publish it to a Zenoh topic.
///
/// Use this for high-throughput binary payloads (audio data) where JSON's
/// `Vec<u8>` → number-array encoding inflates size 4-6x.
pub async fn publish_binary<T: Serialize>(
    session: &zenoh::Session,
    topic: &str,
    msg: &T,
) -> crate::error::Result<()> {
    let payload = serialize_binary(msg)?;
    session.put(topic, payload).await.map_err(|e| AlfredError::Zenoh {
        message: format!("Failed to publish binary to '{topic}': {e}"),
    })?;
    Ok(())
}

/// Serialize a message to JSON bytes for publishing over Zenoh.
pub fn serialize_message<T: Serialize>(msg: &T) -> crate::error::Result<Vec<u8>> {
    serde_json::to_vec(msg).map_err(|e| AlfredError::Zenoh {
        message: format!("Serialization failed: {e}"),
    })
}

/// Deserialize a message from JSON bytes received over Zenoh.
pub fn deserialize_message<T: DeserializeOwned>(bytes: &[u8]) -> crate::error::Result<T> {
    serde_json::from_slice(bytes).map_err(|e| AlfredError::Zenoh {
        message: format!("Deserialization failed: {e}"),
    })
}

/// Serialize a message to bincode bytes for publishing over Zenoh.
///
/// Use this for high-throughput binary payloads (audio data) where JSON's
/// `Vec<u8>` → number-array encoding inflates size 4-6x.
pub fn serialize_binary<T: Serialize>(msg: &T) -> crate::error::Result<Vec<u8>> {
    bincode::serialize(msg).map_err(|e| AlfredError::Zenoh {
        message: format!("Binary serialization failed: {e}"),
    })
}

/// Deserialize a message from bincode bytes received over Zenoh.
pub fn deserialize_binary<T: DeserializeOwned>(bytes: &[u8]) -> crate::error::Result<T> {
    bincode::deserialize(bytes).map_err(|e| AlfredError::Zenoh {
        message: format!("Binary deserialization failed: {e}"),
    })
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_wake_word_event() {
        let msg = WakeWordEvent {
            satellite: "kitchen".into(),
            model: "hey_alfred_v2".into(),
            confidence: 0.95,
            timestamp_ms: 1234567890,
        };
        let bytes = serialize_message(&msg).unwrap();
        let decoded: WakeWordEvent = deserialize_message(&bytes).unwrap();
        assert_eq!(decoded.satellite, "kitchen");
        assert_eq!(decoded.confidence, 0.95);
    }

    #[test]
    fn roundtrip_audio_utterance() {
        let msg = AudioUtterance {
            satellite: "bedroom".into(),
            sample_rate: 16000,
            channels: 1,
            audio_data: vec![0u8; 32000],
            duration_ms: 1000,
        };
        let bytes = serialize_message(&msg).unwrap();
        let decoded: AudioUtterance = deserialize_message(&bytes).unwrap();
        assert_eq!(decoded.satellite, "bedroom");
        assert_eq!(decoded.audio_data.len(), 32000);
    }

    #[test]
    fn roundtrip_inference_request() {
        let msg = InferenceRequest {
            request_id: "req-001".into(),
            prompt: "What is the weather?".into(),
            model: Some("llama3.2:3b".into()),
            source_satellite: "kitchen".into(),
        };
        let bytes = serialize_message(&msg).unwrap();
        let decoded: InferenceRequest = deserialize_message(&bytes).unwrap();
        assert_eq!(decoded.request_id, "req-001");
        assert_eq!(decoded.source_satellite, "kitchen");
    }

    #[test]
    fn roundtrip_inference_result() {
        let msg = InferenceResult {
            request_id: "req-001".into(),
            response: "It is sunny.".into(),
            model: "llama3.2:3b".into(),
        };
        let bytes = serialize_message(&msg).unwrap();
        let decoded: InferenceResult = deserialize_message(&bytes).unwrap();
        assert_eq!(decoded.response, "It is sunny.");
    }

    #[test]
    fn roundtrip_health_heartbeat() {
        let msg = HealthHeartbeat {
            hostname: "alfred-speech".into(),
            role: "speech".into(),
            uptime_seconds: 3600,
            memory_used_mb: 512,
            memory_total_mb: 2048,
            services_healthy: vec!["whisper".into(), "piper".into()],
            services_unhealthy: vec![],
        };
        let bytes = serialize_message(&msg).unwrap();
        let decoded: HealthHeartbeat = deserialize_message(&bytes).unwrap();
        assert_eq!(decoded.hostname, "alfred-speech");
        assert_eq!(decoded.services_healthy.len(), 2);
    }

    #[test]
    fn roundtrip_memory_chat_request() {
        let msg = MemoryChatRequest {
            request_id: "chat-001".into(),
            session_id: "sess-abc".into(),
            message: "Remember to buy milk".into(),
        };
        let bytes = serialize_message(&msg).unwrap();
        let decoded: MemoryChatRequest = deserialize_message(&bytes).unwrap();
        assert_eq!(decoded.request_id, "chat-001");
        assert_eq!(decoded.message, "Remember to buy milk");
    }

    #[test]
    fn roundtrip_memory_search_request() {
        let msg = MemorySearchRequest {
            request_id: "search-001".into(),
            query: "milk".into(),
            limit: Some(5),
        };
        let bytes = serialize_message(&msg).unwrap();
        let decoded: MemorySearchRequest = deserialize_message(&bytes).unwrap();
        assert_eq!(decoded.query, "milk");
        assert_eq!(decoded.limit, Some(5));
    }

    #[test]
    fn publish_topics_have_no_wildcards() {
        let topics = [
            topics::publish::wake_word_detected("kitchen"),
            topics::publish::audio_utterance("kitchen"),
            topics::publish::tts_response("kitchen"),
            topics::publish::inference_request(),
            topics::publish::inference_result(),
            topics::publish::health_heartbeat("speech"),
            topics::publish::memory_chat_response(),
            topics::publish::memory_search_response(),
        ];
        for topic in &topics {
            assert!(!topic.contains('*'), "Publish topic contains wildcard: {topic}");
            assert!(
                !topic.contains("**"),
                "Publish topic contains double wildcard: {topic}"
            );
        }
    }

    #[test]
    fn subscribe_topics_are_valid() {
        // Wildcard patterns should contain * or **
        assert!(topics::subscribe::WAKE_WORD_ALL.contains('*'));
        assert!(topics::subscribe::AUDIO_UTTERANCE_ALL.contains('*'));
        assert!(topics::subscribe::HEALTH_HEARTBEAT_ALL.contains('*'));
        assert!(topics::subscribe::ALL_EVENTS.contains("**"));

        // Non-wildcard subscribe topics are exact matches
        assert_eq!(
            topics::subscribe::INFERENCE_REQUEST,
            "alfred/ai-functions/bridge/inference_request"
        );
        assert_eq!(
            topics::subscribe::INFERENCE_RESULT,
            "alfred/ai-functions/bridge/inference_result"
        );
    }

    #[test]
    fn roundtrip_tts_response() {
        let msg = TtsResponse {
            target_satellite: "kitchen".into(),
            sample_rate: 22050,
            audio_data: vec![0u8; 44100],
        };
        let bytes = serialize_message(&msg).unwrap();
        let decoded: TtsResponse = deserialize_message(&bytes).unwrap();
        assert_eq!(decoded.target_satellite, "kitchen");
        assert_eq!(decoded.sample_rate, 22050);
        assert_eq!(decoded.audio_data.len(), 44100);
    }

    #[test]
    fn binary_roundtrip_audio_utterance() {
        let msg = AudioUtterance {
            satellite: "bedroom".into(),
            sample_rate: 16000,
            channels: 1,
            audio_data: vec![0xABu8; 32000],
            duration_ms: 1000,
        };
        let bytes = serialize_binary(&msg).unwrap();
        let decoded: AudioUtterance = deserialize_binary(&bytes).unwrap();
        assert_eq!(decoded.satellite, "bedroom");
        assert_eq!(decoded.sample_rate, 16000);
        assert_eq!(decoded.channels, 1);
        assert_eq!(decoded.audio_data.len(), 32000);
        assert_eq!(decoded.audio_data[0], 0xAB);
        assert_eq!(decoded.duration_ms, 1000);
    }

    #[test]
    fn binary_roundtrip_tts_response() {
        let msg = TtsResponse {
            target_satellite: "kitchen".into(),
            sample_rate: 22050,
            audio_data: vec![0xCDu8; 44100],
        };
        let bytes = serialize_binary(&msg).unwrap();
        let decoded: TtsResponse = deserialize_binary(&bytes).unwrap();
        assert_eq!(decoded.target_satellite, "kitchen");
        assert_eq!(decoded.sample_rate, 22050);
        assert_eq!(decoded.audio_data.len(), 44100);
        assert_eq!(decoded.audio_data[0], 0xCD);
    }

    #[test]
    fn binary_is_smaller_than_json_for_audio() {
        let msg = AudioUtterance {
            satellite: "bedroom".into(),
            sample_rate: 16000,
            channels: 1,
            audio_data: vec![128u8; 32000], // 1 second of audio
            duration_ms: 1000,
        };
        let json_bytes = serialize_message(&msg).unwrap();
        let bin_bytes = serialize_binary(&msg).unwrap();
        // Binary should be dramatically smaller for audio payloads
        assert!(
            bin_bytes.len() < json_bytes.len() / 2,
            "Expected binary ({}) to be less than half of JSON ({})",
            bin_bytes.len(),
            json_bytes.len(),
        );
    }

    #[test]
    fn roundtrip_memory_chat_response() {
        let msg = MemoryChatResponse {
            request_id: "resp-001".into(),
            session_id: "sess-abc".into(),
            response: "I'll remember that.".into(),
        };
        let bytes = serialize_message(&msg).unwrap();
        let decoded: MemoryChatResponse = deserialize_message(&bytes).unwrap();
        assert_eq!(decoded.request_id, "resp-001");
        assert_eq!(decoded.response, "I'll remember that.");
    }

    #[test]
    fn roundtrip_memory_store_request() {
        let msg = MemoryStoreRequest {
            request_id: "store-001".into(),
            text: "Buy milk tomorrow".into(),
            metadata: Some(serde_json::json!({"priority": "low"})),
        };
        let bytes = serialize_message(&msg).unwrap();
        let decoded: MemoryStoreRequest = deserialize_message(&bytes).unwrap();
        assert_eq!(decoded.text, "Buy milk tomorrow");
        assert!(decoded.metadata.is_some());
    }

    #[test]
    fn roundtrip_memory_delete_request() {
        let msg = MemoryDeleteRequest {
            request_id: "del-001".into(),
            memory_id: 42,
        };
        let bytes = serialize_message(&msg).unwrap();
        let decoded: MemoryDeleteRequest = deserialize_message(&bytes).unwrap();
        assert_eq!(decoded.memory_id, 42);
    }

    #[test]
    fn roundtrip_memory_search_response() {
        let msg = MemorySearchResponse {
            request_id: "search-001".into(),
            results: vec![serde_json::json!({"id": 1, "text": "Buy milk"})],
        };
        let bytes = serialize_message(&msg).unwrap();
        let decoded: MemorySearchResponse = deserialize_message(&bytes).unwrap();
        assert_eq!(decoded.results.len(), 1);
    }

    #[test]
    fn roundtrip_transcript_event() {
        let msg = TranscriptEvent {
            satellite: "kitchen".into(),
            text: "Turn on the lights".into(),
            language: Some("en".into()),
            confidence: Some(0.97),
        };
        let bytes = serialize_message(&msg).unwrap();
        let decoded: TranscriptEvent = deserialize_message(&bytes).unwrap();
        assert_eq!(decoded.text, "Turn on the lights");
        assert_eq!(decoded.language, Some("en".into()));
    }

    #[test]
    fn topic_for_node_builds_correctly() {
        assert_eq!(
            topics::for_node("kitchen", "satellite", "wake_word_detected"),
            "alfred/kitchen/satellite/wake_word_detected"
        );
        assert_eq!(
            topics::for_node("speech", "pipeline", "transcript"),
            "alfred/speech/pipeline/transcript"
        );
    }

    #[test]
    fn serialize_deserialize_error_on_invalid_input() {
        let result: Result<WakeWordEvent, _> = deserialize_message(b"not valid json");
        assert!(result.is_err());
    }

    #[test]
    fn binary_deserialize_error_on_invalid_input() {
        let result: Result<WakeWordEvent, _> = deserialize_binary(b"not valid bincode either");
        assert!(result.is_err());
    }

    #[test]
    fn test_zenoh_validate_valid() {
        let cfg = ZenohConfig::default();
        assert!(cfg.validate().is_ok());
    }

    #[test]
    fn test_zenoh_validate_invalid_mode() {
        let cfg = ZenohConfig {
            mode: "invalid".into(),
            ..ZenohConfig::default()
        };
        assert!(cfg.validate().is_err());
    }

    #[test]
    fn test_zenoh_validate_client_no_endpoints() {
        let cfg = ZenohConfig {
            mode: "client".into(),
            connect: vec![],
            ..ZenohConfig::default()
        };
        assert!(cfg.validate().is_err());
    }

    #[test]
    fn test_zenoh_validate_peer_no_endpoints_ok() {
        let cfg = ZenohConfig {
            mode: "peer".into(),
            connect: vec![],
            ..ZenohConfig::default()
        };
        assert!(cfg.validate().is_ok());
    }

    #[test]
    fn test_zenoh_validate_invalid_endpoint_prefix() {
        let cfg = ZenohConfig {
            mode: "client".into(),
            connect: vec!["http://192.168.8.30:7447".into()],
            ..ZenohConfig::default()
        };
        assert!(cfg.validate().is_err());
    }

    #[test]
    fn test_zenoh_validate_tls_endpoint() {
        let cfg = ZenohConfig {
            mode: "client".into(),
            connect: vec!["tls/192.168.8.30:7447".into()],
            ..ZenohConfig::default()
        };
        assert!(cfg.validate().is_ok());
    }

    #[test]
    fn default_config_is_client_mode() {
        let cfg = ZenohConfig::default();
        assert_eq!(cfg.mode, "client");
        assert!(!cfg.connect.is_empty());
        assert!(cfg.connect[0].contains("192.168.8.30"));
        assert!(!cfg.shared_memory);
    }

    #[test]
    fn default_connect_uses_mgmt_ip() {
        let endpoints = default_connect();
        assert!(!endpoints.is_empty());
        assert_eq!(
            endpoints[0], "tcp/192.168.8.30:7447",
            "default_connect should use alfred-mgmt IP"
        );
    }
}
