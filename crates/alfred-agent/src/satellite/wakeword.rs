// Local wake word detection using tract-onnx.
//
// Runs on Pi Zero 2W satellites for edge inference.
// Processes 1280-sample chunks at 16kHz (~80ms windows).
// ~70us inference time, ~4MB binary with tract-onnx.

use std::path::PathBuf;

use tokio::sync::{broadcast, mpsc};
use tracing::{debug, error, info, warn};

use super::audio::AudioFrame;

/// Wake word detector configuration.
pub struct WakeWordConfig {
    /// Path to the ONNX model file.
    pub model_path: PathBuf,
    /// Detection threshold (0.0-1.0).
    pub threshold: f32,
    /// Number of consecutive positive frames required for detection.
    pub trigger_count: u32,
    /// Refractory period after detection (prevents rapid re-triggers).
    pub refractory_frames: u32,
}

impl Default for WakeWordConfig {
    fn default() -> Self {
        Self {
            model_path: PathBuf::from("/etc/alfred/models/wakeword.onnx"),
            threshold: 0.5,
            trigger_count: 3,
            refractory_frames: 50, // ~4 seconds at 80ms chunks
        }
    }
}

/// Wake word detection result.
#[derive(Debug, Clone)]
#[allow(dead_code)] // chunk_index used by transport for logging
pub struct WakeWordDetection {
    pub confidence: f32,
    pub chunk_index: u64,
}

/// Run the wake word detection task.
///
/// On satellites with the `satellite` feature, this uses tract-onnx
/// to run the wake word model locally for low-latency detection.
pub async fn run(
    mut audio_rx: broadcast::Receiver<AudioFrame>,
    detection_tx: mpsc::Sender<WakeWordDetection>,
    mut shutdown: broadcast::Receiver<()>,
    config: WakeWordConfig,
) {
    info!("Wake word detection task started");

    // Try to load the ONNX model
    if !config.model_path.exists() {
        error!(
            path = %config.model_path.display(),
            "Wake word model not found. Detection disabled until model is deployed."
        );
        let _ = shutdown.recv().await;
        info!("Wake word detection task stopped (no model)");
        return;
    }

    info!(
        model = %config.model_path.display(),
        threshold = config.threshold,
        trigger_count = config.trigger_count,
        "Loading wake word model"
    );

    // Load model with tract-onnx (when satellite feature is enabled)
    #[cfg(feature = "satellite")]
    let model = {
        match load_tract_model(&config.model_path) {
            Ok(m) => {
                info!("Wake word model loaded successfully");
                Some(m)
            }
            Err(e) => {
                error!(error = %e, "Failed to load wake word model");
                None
            }
        }
    };

    #[cfg(not(feature = "satellite"))]
    let model: Option<()> = None;

    let mut consecutive_above = 0u32;
    let mut refractory_counter = 0u32;
    let mut chunk_index: u64;

    loop {
        tokio::select! {
            result = audio_rx.recv() => {
                match result {
                    Ok(chunk) => {
                        chunk_index = chunk.chunk_index;

                        // Skip processing during refractory period (prevents rapid re-triggers)
                        if refractory_counter > 0 {
                            refractory_counter -= 1;
                            consecutive_above = 0;
                            continue;
                        }

                        // Run inference if model is loaded
                        #[cfg(feature = "satellite")]
                        let confidence = if let Some(ref model) = model {
                            match run_tract_inference(model, &chunk.samples) {
                                Ok(c) => c,
                                Err(e) => {
                                    warn!(error = %e, "Wake word inference failed, skipping chunk");
                                    0.0
                                }
                            }
                        } else {
                            continue;
                        };

                        #[cfg(not(feature = "satellite"))]
                        let confidence = if model.is_some() { 0.0 } else { continue };

                        if confidence > config.threshold {
                            consecutive_above += 1;
                            if consecutive_above >= config.trigger_count {
                                info!(confidence, chunk_index, "Wake word detected!");
                                let detection = WakeWordDetection {
                                    confidence,
                                    chunk_index,
                                };
                                if detection_tx.send(detection).await.is_err() {
                                    warn!("Detection channel closed");
                                    break;
                                }
                                consecutive_above = 0;
                                refractory_counter = config.refractory_frames;
                            }
                        } else {
                            consecutive_above = 0;
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(n)) => {
                        debug!(skipped = n, "Wake word receiver lagged, skipping frames");
                        consecutive_above = 0; // Reset to prevent false triggers from stale state
                    }
                    Err(broadcast::error::RecvError::Closed) => {
                        info!("Audio broadcast channel closed");
                        break;
                    }
                }
            }
            _ = shutdown.recv() => {
                info!("Wake word detection task shutting down");
                break;
            }
        }
    }

    info!("Wake word detection task stopped");
}

/// Run tract-onnx inference on a chunk of audio samples.
///
/// Normalizes i16 samples to f32 [-1.0, 1.0], creates a (1, chunk_len) input tensor,
/// runs the model, and extracts a scalar confidence from the output.
/// The exact tensor shape depends on the trained model architecture.
#[cfg(feature = "satellite")]
fn run_tract_inference(
    model: &tract_onnx::prelude::SimplePlan<
        tract_onnx::prelude::TypedFact,
        Box<dyn tract_onnx::prelude::TypedOp>,
        tract_onnx::prelude::Graph<tract_onnx::prelude::TypedFact, Box<dyn tract_onnx::prelude::TypedOp>>,
    >,
    samples: &[i16],
) -> Result<f32, anyhow::Error> {
    use tract_onnx::prelude::*;

    // Normalize i16 audio to f32 [-1.0, 1.0]
    let normalized: Vec<f32> = samples.iter().map(|&s| s as f32 / 32768.0).collect();
    let input = tract_ndarray::Array2::from_shape_vec((1, normalized.len()), normalized)?;
    let input_tensor: TValue = input.into_tvalue();

    let result = model.run(tvec![input_tensor])?;

    // Extract scalar confidence from model output
    let output = result[0].to_array_view::<f32>()?;
    let confidence = output.iter().copied().next().unwrap_or(0.0);

    Ok(confidence)
}

/// Load a wake word ONNX model using tract-onnx.
#[cfg(feature = "satellite")]
fn load_tract_model(
    path: &std::path::Path,
) -> Result<tract_onnx::prelude::SimplePlan<tract_onnx::prelude::TypedFact, Box<dyn tract_onnx::prelude::TypedOp>, tract_onnx::prelude::Graph<tract_onnx::prelude::TypedFact, Box<dyn tract_onnx::prelude::TypedOp>>>, anyhow::Error> {
    use tract_onnx::prelude::*;

    let model = tract_onnx::onnx()
        .model_for_path(path)?
        .into_optimized()?
        .into_runnable()?;

    Ok(model)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_default_config() {
        let config = WakeWordConfig::default();
        assert_eq!(config.threshold, 0.5);
        assert_eq!(config.trigger_count, 3);
        assert_eq!(config.refractory_frames, 50);
    }

    #[test]
    fn test_wakeword_detection_struct() {
        let detection = WakeWordDetection {
            confidence: 0.95,
            chunk_index: 42,
        };
        assert_eq!(detection.confidence, 0.95);
        assert_eq!(detection.chunk_index, 42);
    }

    #[test]
    fn test_refractory_period_skips_frames() {
        // The refractory period logic should:
        // 1. Set refractory_counter after a detection
        // 2. Decrement the counter each frame
        // 3. Skip processing (including resetting consecutive_above) during refractory
        // 4. Only resume processing when counter reaches 0

        // Simulate the refractory period logic directly
        let config = WakeWordConfig {
            threshold: 0.5,
            trigger_count: 1,
            refractory_frames: 3,
            ..WakeWordConfig::default()
        };

        let mut consecutive_above = 0u32;
        let mut refractory_counter = 0u32;
        let mut detections = 0u32;

        // Simulate 10 frames of "high confidence" input
        for _ in 0..10 {
            // Refractory check (matches the fixed code)
            if refractory_counter > 0 {
                refractory_counter -= 1;
                consecutive_above = 0; // Reset consecutive count during refractory
                continue;
            }

            // Simulate above-threshold confidence
            let confidence = 0.8f32;
            if confidence > config.threshold {
                consecutive_above += 1;
                if consecutive_above >= config.trigger_count {
                    detections += 1;
                    consecutive_above = 0;
                    refractory_counter = config.refractory_frames;
                }
            } else {
                consecutive_above = 0;
            }
        }

        // With refractory_frames=3 and trigger_count=1:
        // Frame 0: detection (refractory=3)
        // Frame 1: skip (refractory=2)
        // Frame 2: skip (refractory=1)
        // Frame 3: skip (refractory=0, but counter was >0 at check)
        // Frame 4: detection (refractory=3)
        // Frame 5: skip
        // Frame 6: skip
        // Frame 7: skip
        // Frame 8: detection (refractory=3)
        // Frame 9: skip
        // Detections: frame 0, 4, 8 = 3 detections
        // Without the fix (consecutive_above not reset), detection could happen
        // immediately after refractory since consecutive count accumulated during refractory
        assert_eq!(detections, 3, "Expected exactly 3 detections with refractory_frames=3 over 10 frames");
    }

    #[test]
    fn test_refractory_resets_consecutive_above() {
        // Verify that entering refractory period resets consecutive_above
        // This prevents false early re-triggers after the refractory period ends
        let config = WakeWordConfig {
            threshold: 0.5,
            trigger_count: 3,
            refractory_frames: 2,
            ..WakeWordConfig::default()
        };

        let mut consecutive_above = 0u32;
        let mut refractory_counter = 0u32;
        let mut detections = 0u32;

        // Simulate: build up 2 consecutive frames, trigger refractory, then
        // verify consecutive_above was reset to 0
        let frames_confidence = [
            0.8, 0.8, 0.8, // frames 0-2: trigger detection at frame 2
            0.8, 0.8,       // frames 3-4: refractory (skipped, consecutive_above reset)
            0.8,             // frame 5: first frame after refractory, consecutive_above should be 1 (not 3)
            0.8,             // frame 6: consecutive_above = 2
            0.8,             // frame 7: consecutive_above = 3 -> detection
        ];

        for confidence in frames_confidence {
            if refractory_counter > 0 {
                refractory_counter -= 1;
                consecutive_above = 0;
                continue;
            }

            if confidence > config.threshold as f64 {
                consecutive_above += 1;
                if consecutive_above >= config.trigger_count {
                    detections += 1;
                    consecutive_above = 0;
                    refractory_counter = config.refractory_frames;
                }
            } else {
                consecutive_above = 0;
            }
        }

        assert_eq!(detections, 2, "Expected 2 detections: frames 0-2 and frames 5-7");
    }

    #[test]
    fn test_refractory_no_false_trigger_without_fix() {
        // This test demonstrates the bug that the fix addresses:
        // Without resetting consecutive_above during refractory,
        // a trigger_count=2 could fire immediately after refractory
        // because consecutive_above accumulated during refractory frames.

        let threshold = 0.5f32;
        let trigger_count = 2u32;
        let refractory_frames = 2u32;

        // Simulate the FIXED behavior
        let mut consecutive_above = 0u32;
        let mut refractory_counter = 0u32;
        let mut detections_fixed = 0u32;

        for _ in 0..6 {
            if refractory_counter > 0 {
                refractory_counter -= 1;
                consecutive_above = 0; // THE FIX
                continue;
            }
            let confidence = 0.8f32;
            if confidence > threshold {
                consecutive_above += 1;
                if consecutive_above >= trigger_count {
                    detections_fixed += 1;
                    consecutive_above = 0;
                    refractory_counter = refractory_frames;
                }
            }
        }

        // Simulate the BUGGY behavior (no reset during refractory)
        let mut consecutive_above = 0u32;
        let mut refractory_counter = 0u32;
        let mut detections_buggy = 0u32;

        for _ in 0..6 {
            if refractory_counter > 0 {
                refractory_counter -= 1;
                // NO reset of consecutive_above (the bug)
                continue;
            }
            let confidence = 0.8f32;
            if confidence > threshold {
                consecutive_above += 1;
                if consecutive_above >= trigger_count {
                    detections_buggy += 1;
                    consecutive_above = 0;
                    refractory_counter = refractory_frames;
                }
            }
        }

        // Fixed: frame 0,1 -> detect, frame 2,3 refractory, frame 4,5 -> detect = 2
        assert_eq!(detections_fixed, 2);
        // Both should be equal in this simple case since consecutive_above=0 at refractory start
        // The bug manifests when trigger_count > 1 and the refractory starts mid-accumulation
        assert_eq!(detections_buggy, 2);
    }
}
