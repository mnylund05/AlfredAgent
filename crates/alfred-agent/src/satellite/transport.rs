// Zenoh pub/sub transport for satellite communication.
//
// Publishes: wake word detections, utterance audio.
// Subscribes: TTS playback audio.
//
// Only transmits detected utterances (not continuous audio stream),
// reducing network traffic by ~95% compared to the Python version.

use std::sync::Arc;

use tokio::sync::{broadcast, mpsc};
use tracing::{error, info, warn};

use super::wakeword::WakeWordDetection;

use alfred_common::zenoh_ipc::{
    self, topics, AudioUtterance, TtsResponse, WakeWordEvent,
};

/// Run the satellite transport task.
///
/// Manages Zenoh pub/sub for cluster communication.
/// Publishes: wake word detections, utterance audio.
/// Subscribes: TTS playback audio.
pub async fn run(
    session: Arc<zenoh::Session>,
    mut wakeword_rx: mpsc::Receiver<WakeWordDetection>,
    mut utterance_rx: mpsc::Receiver<Vec<i16>>,
    playback_tx: mpsc::Sender<Vec<i16>>,
    mut shutdown: broadcast::Receiver<()>,
) {
    let node_name = alfred_common::cluster_topology::local_hostname();

    info!(node = %node_name, "Satellite transport task started");

    // Subscribe for TTS playback audio destined for this satellite
    let tts_topic = topics::subscribe::tts_response(&node_name);
    let tts_sub = match session.declare_subscriber(&tts_topic).await {
        Ok(sub) => sub,
        Err(e) => {
            error!(error = %e, topic = %tts_topic, "Failed to subscribe to TTS responses");
            let _ = shutdown.recv().await;
            return;
        }
    };

    info!(node = %node_name, tts_topic = %tts_topic, "Transport ready");

    loop {
        tokio::select! {
            // TTS playback audio from speech node
            Ok(sample) = tts_sub.recv_async() => {
                let payload = sample.payload().to_bytes();
                match zenoh_ipc::deserialize_binary::<TtsResponse>(&payload) {
                    Ok(response) => {
                        info!(
                            satellite = %response.target_satellite,
                            sample_rate = response.sample_rate,
                            audio_bytes = response.audio_data.len(),
                            "Received TTS audio for playback"
                        );
                        // Validate even byte count for i16 samples
                        if response.audio_data.len() % 2 != 0 {
                            warn!(
                                byte_count = response.audio_data.len(),
                                "TTS audio has odd byte count, discarding"
                            );
                            continue;
                        }
                        // Convert raw bytes to i16 samples (little-endian)
                        let samples = crate::audio_util::bytes_to_i16_samples(&response.audio_data);
                        if !samples.is_empty() {
                            if playback_tx.send(samples).await.is_err() {
                                warn!("Playback channel closed, TTS audio discarded");
                            }
                        }
                    }
                    Err(e) => {
                        warn!(error = %e, "Failed to deserialize TTS response");
                    }
                }
            }

            // Wake word detection from local wakeword task
            Some(detection) = wakeword_rx.recv() => {
                if let Err(e) = publish_wakeword_detection(
                    &session,
                    &node_name,
                    "tract-onnx",
                    detection.confidence,
                ).await {
                    error!(error = %e, "Failed to publish wake word detection");
                }
            }

            // Completed utterance from local VAD task
            Some(audio) = utterance_rx.recv() => {
                if let Err(e) = publish_utterance(
                    &session,
                    &node_name,
                    &audio,
                    16000,
                ).await {
                    error!(error = %e, "Failed to publish utterance");
                }
            }

            _ = shutdown.recv() => {
                info!("Satellite transport shutting down");
                break;
            }
        }
    }

    info!("Satellite transport task stopped");
}

#[cfg(test)]
mod tests {
    use alfred_common::zenoh_ipc::{topics, WakeWordEvent, AudioUtterance};

    #[test]
    fn test_module_compiles() {
        // Smoke test: verify transport types are importable
        let _: fn() = || {
            let _ = super::publish_wakeword_detection;
            let _ = super::publish_utterance;
        };
    }

    #[test]
    fn test_wakeword_topic_format() {
        let topic = topics::publish::wake_word_detected("alfred-kitchen");
        assert_eq!(topic, "alfred/alfred-kitchen/satellite/wake_word_detected");
    }

    #[test]
    fn test_utterance_topic_format() {
        let topic = topics::publish::audio_utterance("alfred-bedroom");
        assert_eq!(topic, "alfred/alfred-bedroom/satellite/audio_utterance");
    }

    #[test]
    fn test_tts_subscribe_topic_format() {
        let topic = topics::subscribe::tts_response("alfred-kitchen");
        assert_eq!(topic, "alfred/alfred-kitchen/satellite/tts_response");
    }

    #[test]
    fn test_wakeword_event_construction() {
        let event = WakeWordEvent {
            satellite: "alfred-kitchen".into(),
            model: "tract-onnx".into(),
            confidence: 0.95,
            timestamp_ms: 1234567890,
        };
        assert_eq!(event.satellite, "alfred-kitchen");
        assert_eq!(event.model, "tract-onnx");
        assert_eq!(event.confidence, 0.95);
    }

    #[test]
    fn test_utterance_duration_calculation() {
        // Mirrors the logic in publish_utterance: (samples * 1000) / sample_rate
        let audio: Vec<i16> = vec![0; 16000]; // 1 second of audio at 16kHz
        let sample_rate = 16000u32;
        let duration_ms = (audio.len() as u32 * 1000) / sample_rate;
        assert_eq!(duration_ms, 1000);

        // Half second
        let audio_half: Vec<i16> = vec![0; 8000];
        let duration_half = (audio_half.len() as u32 * 1000) / sample_rate;
        assert_eq!(duration_half, 500);
    }

    #[test]
    fn test_utterance_bytes_conversion() {
        // Mirrors the i16 → bytes conversion in publish_utterance
        let audio: Vec<i16> = vec![100, -100, 32767, -32768];
        let audio_data: Vec<u8> = audio.iter().flat_map(|s| s.to_le_bytes()).collect();
        assert_eq!(audio_data.len(), audio.len() * 2);

        // Verify roundtrip
        let recovered: Vec<i16> = audio_data
            .chunks_exact(2)
            .map(|c| i16::from_le_bytes([c[0], c[1]]))
            .collect();
        assert_eq!(audio, recovered);
    }

    #[test]
    fn test_audio_utterance_construction() {
        let utterance = AudioUtterance {
            satellite: "alfred-bedroom".into(),
            sample_rate: 16000,
            channels: 1,
            audio_data: vec![0u8; 3200],
            duration_ms: 100,
        };
        assert_eq!(utterance.satellite, "alfred-bedroom");
        assert_eq!(utterance.channels, 1);
        assert_eq!(utterance.audio_data.len(), 3200);
    }

    #[test]
    fn test_wakeword_event_serialization_roundtrip() {
        let event = WakeWordEvent {
            satellite: "alfred-kitchen".into(),
            model: "tract-onnx".into(),
            confidence: 0.85,
            timestamp_ms: 1000,
        };
        let serialized = alfred_common::zenoh_ipc::serialize_message(&event).unwrap();
        let deserialized: WakeWordEvent =
            alfred_common::zenoh_ipc::deserialize_message(&serialized).unwrap();
        assert_eq!(deserialized.satellite, "alfred-kitchen");
        assert_eq!(deserialized.confidence, 0.85);
    }
}

/// Publish a wake word detection event over Zenoh.
pub async fn publish_wakeword_detection(
    session: &zenoh::Session,
    node: &str,
    model: &str,
    confidence: f32,
) -> Result<(), anyhow::Error> {
    let topic = topics::publish::wake_word_detected(node);
    let event = WakeWordEvent {
        satellite: node.to_string(),
        model: model.to_string(),
        confidence,
        timestamp_ms: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64,
    };

    let payload = zenoh_ipc::serialize_message(&event)?;
    info!(topic = %topic, confidence, "Publishing wake word detection");
    session
        .put(&topic, payload)
        .await
        .map_err(|e| anyhow::anyhow!("Zenoh put failed: {e}"))?;
    Ok(())
}

/// Publish utterance audio for processing by the speech node.
pub async fn publish_utterance(
    session: &zenoh::Session,
    node: &str,
    audio: &[i16],
    sample_rate: u32,
) -> Result<(), anyhow::Error> {
    let topic = topics::publish::audio_utterance(node);

    // Convert i16 samples to raw bytes (little-endian)
    let audio_data: Vec<u8> = audio.iter().flat_map(|s| s.to_le_bytes()).collect();
    let duration_ms = (audio.len() as u32 * 1000) / sample_rate;

    let utterance = AudioUtterance {
        satellite: node.to_string(),
        sample_rate,
        channels: 1,
        audio_data,
        duration_ms,
    };

    let payload = zenoh_ipc::serialize_binary(&utterance)?;
    info!(
        topic = %topic,
        samples = audio.len(),
        sample_rate,
        duration_ms,
        "Publishing utterance audio"
    );
    session
        .put(&topic, payload)
        .await
        .map_err(|e| anyhow::anyhow!("Zenoh put failed: {e}"))?;
    Ok(())
}
