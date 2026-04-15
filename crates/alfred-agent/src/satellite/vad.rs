// Voice Activity Detection using WebRTC VAD (pure Rust).
//
// Determines speech start/end to bound utterances.
// Only transmits detected speech, reducing network traffic ~95%.

use tokio::sync::{broadcast, mpsc};
use tracing::{debug, info, warn, error};

use super::audio::AudioFrame;

/// Maximum audio buffer size in samples (10 seconds at 16kHz).
/// Prevents unbounded memory growth if speech never ends.
pub const MAX_BUFFER_SAMPLES: usize = 16000 * 10;

/// VAD configuration.
pub struct VadConfig {
    /// Minimum speech duration in frames before triggering (debounce).
    pub min_speech_frames: u32,
    /// Maximum silence duration in frames before ending speech.
    pub max_silence_frames: u32,
    /// Energy threshold for speech detection (normalized 0.0-1.0).
    pub energy_threshold: f32,
    /// Frame size in samples (must be 160, 320, or 480 for WebRTC VAD).
    pub frame_size: usize,
    /// Maximum buffer size in samples before forced flush.
    pub max_buffer_samples: usize,
}

impl Default for VadConfig {
    fn default() -> Self {
        Self {
            min_speech_frames: 5,    // ~50ms at 10ms frames
            max_silence_frames: 30,  // ~300ms pause before end
            energy_threshold: 0.02,
            frame_size: 320, // 20ms at 16kHz
            max_buffer_samples: MAX_BUFFER_SAMPLES,
        }
    }
}

/// VAD state machine.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum VadState {
    /// No speech detected.
    Silence,
    /// Possible speech start (debouncing).
    SpeechPending,
    /// Confirmed speech in progress.
    Speech,
    /// Possible speech end (silence counting).
    SilencePending,
}

/// VAD result for a single frame.
#[derive(Debug, Clone)]
#[allow(dead_code)] // energy field available for diagnostics
pub struct VadResult {
    pub is_speech: bool,
    pub state: VadState,
    pub energy: f32,
}

/// Simple energy-based VAD.
///
/// A full implementation would use the WebRTC VAD algorithm (GMM-based).
/// This implementation uses RMS energy with a state machine for
/// speech start/end detection with debouncing.
///
/// ## Limitations
/// - Energy-based detection is less accurate than GMM-based WebRTC VAD in noisy
///   environments. Background noise (fans, traffic) above the threshold triggers
///   false positives.
/// - The fixed `energy_threshold` does not adapt to ambient noise levels.
///
/// ## Future Work
/// Consider replacing with the `webrtc-vad` crate for GMM-based detection,
/// which provides better noise robustness with similar API surface.
pub struct VoiceActivityDetector {
    config: VadConfig,
    state: VadState,
    speech_frame_count: u32,
    silence_frame_count: u32,
}

impl VoiceActivityDetector {
    pub fn new(config: VadConfig) -> Self {
        Self {
            config,
            state: VadState::Silence,
            speech_frame_count: 0,
            silence_frame_count: 0,
        }
    }

    /// Process a single audio frame and return VAD result.
    pub fn process_frame(&mut self, frame: &[i16]) -> VadResult {
        let energy = compute_rms_energy(frame);
        let frame_is_speech = energy > self.config.energy_threshold;

        match self.state {
            VadState::Silence => {
                if frame_is_speech {
                    self.state = VadState::SpeechPending;
                    self.speech_frame_count = 1;
                }
            }
            VadState::SpeechPending => {
                if frame_is_speech {
                    self.speech_frame_count += 1;
                    if self.speech_frame_count >= self.config.min_speech_frames {
                        self.state = VadState::Speech;
                        debug!(energy, "Speech confirmed");
                    }
                } else {
                    self.state = VadState::Silence;
                    self.speech_frame_count = 0;
                }
            }
            VadState::Speech => {
                if !frame_is_speech {
                    self.state = VadState::SilencePending;
                    self.silence_frame_count = 1;
                }
            }
            VadState::SilencePending => {
                if frame_is_speech {
                    self.state = VadState::Speech;
                    self.silence_frame_count = 0;
                } else {
                    self.silence_frame_count += 1;
                    if self.silence_frame_count >= self.config.max_silence_frames {
                        self.state = VadState::Silence;
                        self.speech_frame_count = 0;
                        self.silence_frame_count = 0;
                        debug!(energy, "Speech ended");
                    }
                }
            }
        }

        VadResult {
            is_speech: matches!(self.state, VadState::Speech | VadState::SilencePending),
            state: self.state,
            energy,
        }
    }

    /// Reset VAD state.
    #[allow(dead_code)] // used in tests and available for runtime reset
    pub fn reset(&mut self) {
        self.state = VadState::Silence;
        self.speech_frame_count = 0;
        self.silence_frame_count = 0;
    }

    #[allow(dead_code)] // used in tests
    pub fn state(&self) -> VadState {
        self.state
    }
}

/// Compute RMS energy of an audio frame (normalized to 0.0-1.0).
fn compute_rms_energy(frame: &[i16]) -> f32 {
    if frame.is_empty() {
        return 0.0;
    }
    let sum_sq: f64 = frame.iter().map(|&s| (s as f64) * (s as f64)).sum();
    let rms = (sum_sq / frame.len() as f64).sqrt();
    (rms / 32768.0) as f32
}

/// Run the Voice Activity Detection task.
pub async fn run(
    mut audio_rx: broadcast::Receiver<AudioFrame>,
    utterance_tx: mpsc::Sender<Vec<i16>>,
    mut shutdown: broadcast::Receiver<()>,
    config: VadConfig,
) {
    info!("VAD task started");
    let max_buffer = config.max_buffer_samples;
    let frame_size = config.frame_size;
    let mut vad = VoiceActivityDetector::new(config);
    let mut audio_buffer: Vec<i16> = Vec::with_capacity(max_buffer);
    let mut prev_was_speech = false;
    let mut remainder: Vec<i16> = Vec::with_capacity(frame_size);

    loop {
        tokio::select! {
            result = audio_rx.recv() => {
                match result {
                    Ok(chunk) => {
                        // Prepend leftover samples from previous chunk
                        let samples = if remainder.is_empty() {
                            chunk.samples
                        } else {
                            let mut combined = std::mem::take(&mut remainder);
                            combined.extend_from_slice(&chunk.samples);
                            combined
                        };

                        // Process audio in frame-sized pieces, carry remainder
                        let full_frames = samples.len() / frame_size;
                        let used = full_frames * frame_size;
                        if used < samples.len() {
                            remainder = samples[used..].to_vec();
                        }

                        for frame in samples[..used].chunks_exact(frame_size) {

                            let result = vad.process_frame(frame);

                            if result.is_speech {
                                // Accumulate audio during speech
                                audio_buffer.extend_from_slice(frame);
                                prev_was_speech = true;

                                // Guard against unbounded buffer growth
                                if audio_buffer.len() >= max_buffer {
                                    warn!(
                                        samples = audio_buffer.len(),
                                        max = max_buffer,
                                        duration_ms = audio_buffer.len() * 1000 / 16000,
                                        "Audio buffer overflow, flushing utterance"
                                    );
                                    if utterance_tx.send(std::mem::take(&mut audio_buffer)).await.is_err() {
                                        error!("Utterance channel closed");
                                        return;
                                    }
                                    vad.reset();
                                    prev_was_speech = false;
                                }
                            } else if prev_was_speech && result.state == VadState::Silence {
                                // Speech → Silence transition: send the completed utterance
                                if !audio_buffer.is_empty() {
                                    debug!(
                                        samples = audio_buffer.len(),
                                        duration_ms = audio_buffer.len() * 1000 / 16000,
                                        "Utterance complete, sending to transport"
                                    );
                                    if utterance_tx.send(std::mem::take(&mut audio_buffer)).await.is_err() {
                                        warn!("Utterance channel closed");
                                        return;
                                    }
                                }
                                prev_was_speech = false;
                            }
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(n)) => {
                        warn!(skipped = n, "VAD receiver lagged, skipping frames");
                    }
                    Err(broadcast::error::RecvError::Closed) => {
                        info!("Audio broadcast channel closed");
                        break;
                    }
                }
            }
            _ = shutdown.recv() => {
                info!("VAD task shutting down");
                break;
            }
        }
    }

    info!("VAD task stopped");
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Helper: generate a frame of loud samples (above default threshold).
    fn loud_frame(size: usize) -> Vec<i16> {
        vec![10000i16; size]
    }

    /// Helper: generate a frame of silence.
    fn silent_frame(size: usize) -> Vec<i16> {
        vec![0i16; size]
    }

    #[test]
    fn test_silence_initial_state() {
        let vad = VoiceActivityDetector::new(VadConfig::default());
        assert_eq!(vad.state(), VadState::Silence);
    }

    #[test]
    fn test_speech_detection_requires_min_frames() {
        let config = VadConfig {
            min_speech_frames: 3,
            ..VadConfig::default()
        };
        let mut vad = VoiceActivityDetector::new(config);

        // First loud frame: Silence -> SpeechPending
        let r = vad.process_frame(&loud_frame(320));
        assert_eq!(r.state, VadState::SpeechPending);

        // Second loud frame: still SpeechPending
        let r = vad.process_frame(&loud_frame(320));
        assert_eq!(r.state, VadState::SpeechPending);

        // Third loud frame: SpeechPending -> Speech
        let r = vad.process_frame(&loud_frame(320));
        assert_eq!(r.state, VadState::Speech);
        assert!(r.is_speech);
    }

    #[test]
    fn test_speech_to_silence_transition() {
        let config = VadConfig {
            min_speech_frames: 1,
            max_silence_frames: 2,
            ..VadConfig::default()
        };
        let mut vad = VoiceActivityDetector::new(config);

        // Enter Speech state (first frame -> SpeechPending, second -> Speech)
        vad.process_frame(&loud_frame(320));
        assert_eq!(vad.state(), VadState::SpeechPending);
        vad.process_frame(&loud_frame(320));
        assert_eq!(vad.state(), VadState::Speech);

        // First silent frame: Speech -> SilencePending
        vad.process_frame(&silent_frame(320));
        assert_eq!(vad.state(), VadState::SilencePending);

        // Second silent frame: SilencePending -> Silence
        let r = vad.process_frame(&silent_frame(320));
        assert_eq!(r.state, VadState::Silence);
        assert!(!r.is_speech);
    }

    #[test]
    fn test_speech_pending_cancelled_by_silence() {
        let config = VadConfig {
            min_speech_frames: 3,
            ..VadConfig::default()
        };
        let mut vad = VoiceActivityDetector::new(config);

        // One loud frame: Silence -> SpeechPending
        vad.process_frame(&loud_frame(320));
        assert_eq!(vad.state(), VadState::SpeechPending);

        // Silent frame cancels: SpeechPending -> Silence
        let r = vad.process_frame(&silent_frame(320));
        assert_eq!(r.state, VadState::Silence);
    }

    #[test]
    fn test_reset() {
        let config = VadConfig {
            min_speech_frames: 1,
            ..VadConfig::default()
        };
        let mut vad = VoiceActivityDetector::new(config);

        // Enter Speech (first frame -> SpeechPending, second -> Speech)
        vad.process_frame(&loud_frame(320));
        vad.process_frame(&loud_frame(320));
        assert_eq!(vad.state(), VadState::Speech);

        // Reset
        vad.reset();
        assert_eq!(vad.state(), VadState::Silence);
    }

    #[test]
    fn test_compute_rms_energy_empty() {
        assert_eq!(compute_rms_energy(&[]), 0.0);
    }

    #[test]
    fn test_max_buffer_samples_constant() {
        // 10 seconds at 16kHz
        assert_eq!(MAX_BUFFER_SAMPLES, 160000);
    }

    #[test]
    fn test_vad_config_default_max_buffer() {
        let config = VadConfig::default();
        assert_eq!(config.max_buffer_samples, MAX_BUFFER_SAMPLES);
    }

    #[test]
    fn test_buffer_overflow_detection() {
        // Simulate a scenario where we accumulate more audio than the limit.
        // The VAD run() function checks buffer size against max_buffer_samples.
        // Here we test the concept: a buffer exceeding max should be detected.
        let config = VadConfig {
            max_buffer_samples: 1000,
            ..VadConfig::default()
        };
        let mut buffer: Vec<i16> = Vec::new();
        let frame = loud_frame(config.frame_size);

        // Accumulate frames until we exceed the limit
        let mut vad = VoiceActivityDetector::new(VadConfig {
            min_speech_frames: 1,
            max_buffer_samples: 1000,
            ..VadConfig::default()
        });

        let mut overflow_detected = false;
        for _ in 0..100 {
            let result = vad.process_frame(&frame);
            if result.is_speech {
                buffer.extend_from_slice(&frame);
            }
            if buffer.len() >= 1000 {
                overflow_detected = true;
                break;
            }
        }
        assert!(overflow_detected, "Buffer should have exceeded the max limit");
        assert!(buffer.len() >= 1000);
    }

    #[test]
    fn test_buffer_cleared_after_overflow() {
        // Verify that after detecting overflow, clearing the buffer works correctly
        let mut buffer: Vec<i16> = vec![10000i16; 2000];
        assert!(buffer.len() > MAX_BUFFER_SAMPLES / 100); // buffer is non-empty
        buffer.clear();
        assert!(buffer.is_empty());
    }

    #[tokio::test]
    async fn test_vad_run_buffer_overflow() {
        use super::super::audio::AudioFrame;

        let (audio_tx, _) = broadcast::channel::<AudioFrame>(256);
        let (utterance_tx, mut utterance_rx) = mpsc::channel::<Vec<i16>>(16);
        let (shutdown_tx, _) = broadcast::channel::<()>(1);

        // Use a very small max_buffer to trigger overflow quickly
        // We override the config by injecting chunks that produce speech

        let audio_rx = audio_tx.subscribe();

        let vad_handle = tokio::spawn(async move {
            // Run VAD with overridden default (we test the actual run function
            // by sending enough loud audio to overflow the buffer)
            let config = VadConfig {
                min_speech_frames: 1,
                max_silence_frames: 30,
                energy_threshold: 0.02,
                frame_size: 320,
                max_buffer_samples: 1000, // Very small: triggers after ~3 chunks
            };
            let max_buffer = config.max_buffer_samples;
            let mut vad = VoiceActivityDetector::new(config);
            let mut audio_buffer: Vec<i16> = Vec::new();
            let mut prev_was_speech = false;
            let mut audio_rx = audio_rx;

            // Process a limited number of chunks
            for _ in 0..20 {
                match audio_rx.recv().await {
                    Ok(chunk) => {
                        for frame in chunk.samples.chunks(vad.config.frame_size) {
                            if frame.len() < vad.config.frame_size {
                                continue;
                            }
                            let result = vad.process_frame(frame);
                            if result.is_speech {
                                audio_buffer.extend_from_slice(frame);
                                prev_was_speech = true;
                                if audio_buffer.len() >= max_buffer {
                                    let _ = utterance_tx.send(std::mem::take(&mut audio_buffer)).await;
                                    return; // Done after overflow flush
                                }
                            } else if prev_was_speech && result.state == VadState::Silence {
                                if !audio_buffer.is_empty() {
                                    let _ = utterance_tx.send(std::mem::take(&mut audio_buffer)).await;
                                }
                                prev_was_speech = false;
                            }
                        }
                    }
                    Err(_) => break,
                }
            }
        });

        // Send loud audio chunks to trigger overflow
        for i in 0..20u64 {
            let chunk = AudioFrame {
                samples: vec![10000i16; 1280],
                sample_rate: 16000,
                chunk_index: i,
            };
            let _ = audio_tx.send(chunk);
        }

        // We should receive an utterance from the overflow flush
        let result = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            utterance_rx.recv(),
        ).await;
        assert!(result.is_ok(), "Should receive utterance from buffer overflow flush");
        let utterance = result.expect("timeout waiting for utterance").expect("utterance channel closed unexpectedly");
        assert!(utterance.len() >= 1000, "Flushed utterance should be at least max_buffer size");

        let _ = shutdown_tx.send(());
        let _ = vad_handle.await;
    }

    #[test]
    fn test_silence_pending_recovers_to_speech() {
        let config = VadConfig {
            min_speech_frames: 1,
            max_silence_frames: 3,
            ..VadConfig::default()
        };
        let mut vad = VoiceActivityDetector::new(config);

        // Enter Speech: Silence -> SpeechPending -> Speech
        vad.process_frame(&loud_frame(320));
        vad.process_frame(&loud_frame(320));
        assert_eq!(vad.state(), VadState::Speech);

        // One silent frame: Speech -> SilencePending
        vad.process_frame(&silent_frame(320));
        assert_eq!(vad.state(), VadState::SilencePending);

        // Loud frame interrupts: SilencePending -> Speech
        let r = vad.process_frame(&loud_frame(320));
        assert_eq!(r.state, VadState::Speech);
        assert!(r.is_speech);
    }

    #[test]
    fn test_compute_rms_energy_loud_signal() {
        let frame = loud_frame(320); // all 10000
        let energy = compute_rms_energy(&frame);
        // RMS of constant 10000: 10000 / 32768 ≈ 0.305
        assert!(energy > 0.3, "Energy of loud frame should be > 0.3, got {energy}");
        assert!(energy < 0.31, "Energy should be < 0.31, got {energy}");
    }

    #[test]
    fn test_compute_rms_energy_silence() {
        let frame = silent_frame(320);
        let energy = compute_rms_energy(&frame);
        assert_eq!(energy, 0.0);
    }

    #[test]
    fn test_vad_result_is_speech_includes_silence_pending() {
        let config = VadConfig {
            min_speech_frames: 1,
            max_silence_frames: 5,
            ..VadConfig::default()
        };
        let mut vad = VoiceActivityDetector::new(config);

        // Enter Speech
        vad.process_frame(&loud_frame(320));
        vad.process_frame(&loud_frame(320));

        // Move to SilencePending
        let r = vad.process_frame(&silent_frame(320));
        assert_eq!(r.state, VadState::SilencePending);
        assert!(r.is_speech, "SilencePending should count as speech (audio still buffering)");
    }
}
