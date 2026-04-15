// Wyoming event handler pipeline.
//
// Ported from `wyoming-event-handler/handler.py`.
// Manages the full voice conversation lifecycle:
//   audio in -> wake word -> STT -> NLU/AI -> TTS -> audio out
//
// Zenoh subscribers feed external events (wake word, audio, AI responses)
// into the pipeline. Internal mpsc channels connect to whisper/piper tasks.

use std::sync::Arc;
use std::time::Duration;

use tokio::sync::{broadcast, mpsc};
use tokio::time::Instant;
use tracing::{debug, error, info, warn};

use super::{WhisperRequest, PiperRequest};

use alfred_common::zenoh_ipc::{
    self, topics, AudioUtterance, InferenceRequest as ZenohInferenceRequest,
    InferenceResult as ZenohInferenceResult, TtsResponse, WakeWordEvent,
};

/// Pipeline configuration.
pub struct PipelineConfig {
    /// Pipeline state timeout in seconds.
    pub state_timeout_secs: u64,
    /// Maximum audio buffer size in samples.
    pub max_audio_buffer_samples: usize,
    /// TTS output sample rate in Hz (must match Piper's output rate).
    pub tts_sample_rate: u32,
}

impl Default for PipelineConfig {
    fn default() -> Self {
        Self {
            state_timeout_secs: 30,
            max_audio_buffer_samples: 16000 * 30,
            tts_sample_rate: 22050,
        }
    }
}

/// Voice pipeline state machine.
#[derive(Debug, Clone, Copy, PartialEq)]
enum PipelineState {
    /// Waiting for wake word detection.
    Idle,
    /// Recording audio after wake word detection.
    Listening,
    /// Audio sent to STT, waiting for transcript.
    Transcribing,
    /// Transcript sent to AI, waiting for response.
    Processing,
    /// Response sent to TTS, waiting for audio.
    Synthesizing,
}

/// Events flowing through the pipeline from internal tasks.
///
/// Each variant represents a stage in the voice interaction lifecycle:
/// - `Transcript`: STT (Whisper) has transcribed audio into text, ready for AI processing.
/// - `SynthesizedAudio`: TTS (Piper) has synthesized the AI response into audio samples.
/// - `PlaybackComplete`: The satellite has finished playing the synthesized audio back to the user.
/// - `Error`: An error occurred at any stage; includes the originating satellite for routing.
#[derive(Debug)]
pub enum PipelineEvent {
    /// STT completed: transcribed text from a satellite's audio input.
    Transcript { text: String, satellite: String },
    /// TTS completed: synthesized audio samples to send back to the satellite.
    SynthesizedAudio { data: Vec<i16>, satellite: String },
    /// An error occurred during pipeline processing for a satellite.
    Error { message: String, satellite: String },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_pipeline_state_idle_default() {
        let state = PipelineState::Idle;
        assert_eq!(state, PipelineState::Idle);
    }

    #[test]
    fn test_pipeline_state_equality() {
        assert_eq!(PipelineState::Listening, PipelineState::Listening);
        assert_ne!(PipelineState::Idle, PipelineState::Transcribing);
        assert_ne!(PipelineState::Processing, PipelineState::Synthesizing);
    }

    #[test]
    fn test_pipeline_event_transcript() {
        let event = PipelineEvent::Transcript {
            text: "hello world".into(),
            satellite: "alfred-kitchen".into(),
        };
        match event {
            PipelineEvent::Transcript { text, satellite } => {
                assert_eq!(text, "hello world");
                assert_eq!(satellite, "alfred-kitchen");
            }
            _ => panic!("Expected Transcript"),
        }
    }

    #[test]
    fn test_pipeline_event_error() {
        let event = PipelineEvent::Error {
            message: "something broke".into(),
            satellite: "alfred-bedroom".into(),
        };
        match event {
            PipelineEvent::Error { message, satellite } => {
                assert!(message.contains("broke"));
                assert_eq!(satellite, "alfred-bedroom");
            }
            _ => panic!("Expected Error"),
        }
    }

    #[test]
    fn test_pipeline_config_defaults() {
        let config = PipelineConfig::default();
        // 30 seconds at 16kHz
        assert_eq!(config.max_audio_buffer_samples, 480000);
        assert_eq!(config.state_timeout_secs, 30);
    }

    #[test]
    fn test_time_until_timeout_idle_returns_long_duration() {
        let entered_at = Instant::now();
        let timeout = Duration::from_secs(30);
        let remaining = time_until_timeout(PipelineState::Idle, entered_at, timeout);
        // Idle state should return a very long duration (no timeout)
        assert!(remaining >= Duration::from_secs(3599));
    }

    #[test]
    fn test_time_until_timeout_non_idle_fresh() {
        let entered_at = Instant::now();
        let timeout = Duration::from_secs(30);
        let remaining = time_until_timeout(PipelineState::Listening, entered_at, timeout);
        // Just entered state, should have nearly full timeout remaining
        assert!(remaining >= Duration::from_secs(29));
    }

    #[test]
    fn test_time_until_timeout_non_idle_expired() {
        // Simulate an instant that was 60 seconds ago
        let entered_at = Instant::now() - Duration::from_secs(60);
        let timeout = Duration::from_secs(30);
        let remaining = time_until_timeout(PipelineState::Processing, entered_at, timeout);
        // Should be zero (saturating_sub)
        assert_eq!(remaining, Duration::ZERO);
    }

    #[test]
    fn test_all_non_idle_states_have_timeout() {
        let entered_at = Instant::now() - Duration::from_secs(60);
        let timeout = Duration::from_secs(30);
        let non_idle_states = [
            PipelineState::Listening,
            PipelineState::Transcribing,
            PipelineState::Processing,
            PipelineState::Synthesizing,
        ];
        for state in non_idle_states {
            let remaining = time_until_timeout(state, entered_at, timeout);
            assert_eq!(remaining, Duration::ZERO, "State {:?} should have timed out", state);
        }
    }

    #[test]
    fn test_audio_buffer_drain_keeps_newest() {
        // Test the buffer drain logic: oldest samples are dropped, newest kept.
        // Use a small buffer to avoid i16 overflow issues with large indices.
        let max = 100usize;
        let extra = 30usize;
        let mut buffer: Vec<i16> = (0..(max + extra) as i16).collect();
        assert!(buffer.len() > max);

        let excess = buffer.len() - max;
        buffer.drain(..excess);

        assert_eq!(buffer.len(), max);
        // The last element should be the original last element (newest data preserved)
        assert_eq!(*buffer.last().unwrap(), (max + extra - 1) as i16);
        // The first element should be `excess` (oldest data was removed)
        assert_eq!(buffer[0], excess as i16);
    }
}

/// Helper: compute time remaining before state timeout.
/// Returns a long duration for Idle state (no timeout), or the remaining
/// time until timeout for non-idle states. Returns Duration::ZERO if expired.
fn time_until_timeout(state: PipelineState, entered_at: Instant, timeout: Duration) -> Duration {
    if state == PipelineState::Idle {
        Duration::from_secs(3600)
    } else {
        timeout.saturating_sub(entered_at.elapsed())
    }
}

/// Run the speech pipeline event handler.
pub async fn run(
    session: Arc<zenoh::Session>,
    whisper_tx: mpsc::Sender<WhisperRequest>,
    piper_tx: mpsc::Sender<PiperRequest>,
    event_tx: mpsc::Sender<PipelineEvent>,
    mut event_rx: mpsc::Receiver<PipelineEvent>,
    mut shutdown: broadcast::Receiver<()>,
    config: PipelineConfig,
) {
    info!("Speech pipeline task started");

    let mut state = PipelineState::Idle;
    let mut state_entered_at = Instant::now();

    let max_audio_buffer = config.max_audio_buffer_samples;

    // Audio buffer for accumulating chunks during listening
    let mut audio_buffer: Vec<i16> = Vec::with_capacity(max_audio_buffer);
    let mut current_satellite = String::new();
    let mut pending_request_id: Option<String> = None;
    let state_timeout = Duration::from_secs(config.state_timeout_secs);
    let tts_sample_rate = config.tts_sample_rate;

    // Declare Zenoh subscribers for external events
    let wake_sub = match session.declare_subscriber(topics::subscribe::WAKE_WORD_ALL).await {
        Ok(s) => s,
        Err(e) => {
            error!(error = %e, "Failed to subscribe to wake word events");
            let _ = shutdown.recv().await;
            return;
        }
    };

    let audio_sub = match session.declare_subscriber(topics::subscribe::AUDIO_UTTERANCE_ALL).await {
        Ok(s) => s,
        Err(e) => {
            error!(error = %e, "Failed to subscribe to audio utterances");
            let _ = shutdown.recv().await;
            return;
        }
    };

    let inference_sub = match session.declare_subscriber(topics::subscribe::INFERENCE_RESULT).await {
        Ok(s) => s,
        Err(e) => {
            error!(error = %e, "Failed to subscribe to inference results");
            let _ = shutdown.recv().await;
            return;
        }
    };

    info!("Speech pipeline subscribed to Zenoh topics");

    loop {
        let timeout_remaining = time_until_timeout(state, state_entered_at, state_timeout);
        tokio::select! {
            // Pipeline state timeout — reset to Idle if stuck
            _ = tokio::time::sleep(timeout_remaining), if state != PipelineState::Idle => {
                warn!(
                    current_state = ?state,
                    satellite = %current_satellite,
                    elapsed_secs = state_entered_at.elapsed().as_secs(),
                    "Pipeline state timeout, resetting to Idle"
                );
                state = PipelineState::Idle;
                state_entered_at = Instant::now();
                audio_buffer.clear();
                current_satellite.clear();
                pending_request_id = None;
            }

            // Wake word detection from any satellite
            Ok(sample) = wake_sub.recv_async() => {
                let payload = sample.payload().to_bytes();
                match zenoh_ipc::deserialize_message::<WakeWordEvent>(&payload) {
                    Ok(event) => {
                        if state == PipelineState::Idle {
                            info!(satellite = %event.satellite, confidence = event.confidence, "Wake word detected, entering listening state");
                            state = PipelineState::Listening;
                            state_entered_at = Instant::now();
                            audio_buffer.clear();
                            current_satellite = event.satellite;
                        } else {
                            debug!(satellite = %event.satellite, current_state = ?state, "Wake word ignored (pipeline busy)");
                        }
                    }
                    Err(e) => warn!(error = %e, "Failed to deserialize wake word event"),
                }
            }

            // Audio utterance from a satellite (complete utterance after VAD)
            Ok(sample) = audio_sub.recv_async() => {
                let payload = sample.payload().to_bytes();
                match zenoh_ipc::deserialize_binary::<AudioUtterance>(&payload) {
                    Ok(utterance) => {
                        if state == PipelineState::Listening && utterance.satellite == current_satellite {
                            if utterance.audio_data.len() % 2 != 0 {
                                warn!(
                                    satellite = %utterance.satellite,
                                    byte_count = utterance.audio_data.len(),
                                    "Odd audio byte count, discarding utterance"
                                );
                                continue;
                            }
                            // Convert raw bytes back to i16 samples
                            let samples = crate::audio_util::bytes_to_i16_samples(&utterance.audio_data);
                            audio_buffer.extend_from_slice(&samples);

                            // Enforce max audio buffer size (keep newest samples)
                            if audio_buffer.len() > max_audio_buffer {
                                let excess = audio_buffer.len() - max_audio_buffer;
                                warn!(
                                    samples = audio_buffer.len(),
                                    max = max_audio_buffer,
                                    dropped = excess,
                                    "Audio buffer exceeds maximum, dropping oldest samples"
                                );
                                audio_buffer.drain(..excess);
                            }

                            info!(
                                satellite = %utterance.satellite,
                                audio_samples = audio_buffer.len(),
                                duration_ms = utterance.duration_ms,
                                "Audio utterance received, sending to STT"
                            );
                            state = PipelineState::Transcribing;
                            state_entered_at = Instant::now();

                            // Send audio to whisper task via mpsc (Arc avoids cloning large buffer)
                            let req = WhisperRequest {
                                audio: Arc::new(std::mem::take(&mut audio_buffer)),
                                satellite: current_satellite.clone(),
                                reply: event_tx.clone(),
                            };
                            if let Err(e) = whisper_tx.send(req).await {
                                error!(error = %e, "Failed to send audio to whisper task");
                                state = PipelineState::Idle;
                                state_entered_at = Instant::now();
                                audio_buffer.clear();
                                current_satellite.clear();
                            }
                        }
                    }
                    Err(e) => warn!(error = %e, "Failed to deserialize audio utterance"),
                }
            }

            // AI inference result
            Ok(sample) = inference_sub.recv_async() => {
                let payload = sample.payload().to_bytes();
                match zenoh_ipc::deserialize_message::<ZenohInferenceResult>(&payload) {
                    Ok(result) => {
                        if state == PipelineState::Processing
                            && pending_request_id.as_deref() == Some(&result.request_id)
                        {
                            info!(
                                request_id = %result.request_id,
                                response_len = result.response.len(),
                                "AI response received, synthesizing"
                            );
                            state = PipelineState::Synthesizing;
                            state_entered_at = Instant::now();

                            // Send response text to piper task via mpsc
                            let req = PiperRequest {
                                text: result.response.clone(),
                                satellite: current_satellite.clone(),
                                reply: event_tx.clone(),
                            };
                            if let Err(e) = piper_tx.send(req).await {
                                error!(error = %e, "Failed to send text to piper task");
                                state = PipelineState::Idle;
                                state_entered_at = Instant::now();
                                audio_buffer.clear();
                                current_satellite.clear();
                            }
                        } else {
                            warn!(
                                request_id = %result.request_id,
                                state = ?state,
                                pending = ?pending_request_id,
                                "Inference result discarded: state or request_id mismatch"
                            );
                        }
                    }
                    Err(e) => warn!(error = %e, "Failed to deserialize inference result"),
                }
            }

            // Internal pipeline events (from whisper/piper tasks)
            Some(event) = event_rx.recv() => {
                match event {
                    PipelineEvent::Transcript { text, satellite } => {
                        if state == PipelineState::Transcribing && satellite == current_satellite {
                            info!(satellite = %satellite, transcript = %text, "Transcript received, sending to AI");
                            state = PipelineState::Processing;
                            state_entered_at = Instant::now();

                            // Publish inference request over Zenoh
                            match publish_inference_request(&session, &satellite, &text).await {
                                Ok(req_id) => {
                                    pending_request_id = Some(req_id);
                                }
                                Err(e) => {
                                    error!(error = %e, "Failed to publish inference request");
                                    state = PipelineState::Idle;
                                    state_entered_at = Instant::now();
                                    audio_buffer.clear();
                                    current_satellite.clear();
                                    pending_request_id = None;
                                }
                            }
                        }
                    }

                    PipelineEvent::SynthesizedAudio { data, satellite } => {
                        if state == PipelineState::Synthesizing && satellite == current_satellite {
                            info!(satellite = %satellite, audio_samples = data.len(), "Audio synthesized, sending to satellite");

                            // Publish TTS response over Zenoh
                            if let Err(e) = publish_tts_response(&session, &satellite, &data, tts_sample_rate).await {
                                error!(error = %e, "Failed to publish TTS response");
                            }
                            // Return to idle after sending (no playback confirmation yet)
                            state = PipelineState::Idle;
                            state_entered_at = Instant::now();
                            audio_buffer.clear();
                            current_satellite.clear();
                            pending_request_id = None;
                        }
                    }

                    PipelineEvent::Error { message, satellite } => {
                        error!(satellite = %satellite, error = %message, "Pipeline error, resetting to idle");
                        state = PipelineState::Idle;
                        state_entered_at = Instant::now();
                        audio_buffer.clear();
                        current_satellite.clear();
                    }
                }
            }

            _ = shutdown.recv() => {
                info!("Speech pipeline task stopping");
                break;
            }
        }
    }

    info!("Speech pipeline task stopped");
}

/// Publish an inference request to the AI node. Returns the request_id for correlation.
async fn publish_inference_request(
    session: &zenoh::Session,
    satellite: &str,
    text: &str,
) -> Result<String, anyhow::Error> {
    let request = ZenohInferenceRequest {
        request_id: uuid::Uuid::new_v4().to_string(),
        prompt: text.to_string(),
        model: None,
        source_satellite: satellite.to_string(),
    };

    let topic = topics::publish::inference_request();
    zenoh_ipc::publish_message(session, &topic, &request).await?;

    let request_id = request.request_id.clone();
    info!(request_id = %request_id, topic = %topic, "Published inference request");
    Ok(request_id)
}

/// Publish a TTS response back to a satellite.
async fn publish_tts_response(
    session: &zenoh::Session,
    satellite: &str,
    audio: &[i16],
    sample_rate: u32,
) -> Result<(), anyhow::Error> {
    let audio_data: Vec<u8> = audio.iter().flat_map(|s| s.to_le_bytes()).collect();

    let response = TtsResponse {
        target_satellite: satellite.to_string(),
        sample_rate,
        audio_data,
    };

    let topic = topics::publish::tts_response(satellite);
    zenoh_ipc::publish_binary(session, &topic, &response).await?;

    info!(satellite = %satellite, topic = %topic, "Published TTS response");
    Ok(())
}
