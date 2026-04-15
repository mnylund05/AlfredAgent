// Synthetic data generation pipeline.
//
// Ported from `alfred-wake-word/backend/app/core/synthetic.py`.
// Generates synthetic wake word samples by combining TTS with audio augmentation.

use std::path::{Path, PathBuf};

use ndarray::Array1;
use tracing::{debug, info};

use super::tts::PiperTts;

/// Configuration for synthetic sample generation.
#[derive(Debug, Clone)]
pub struct SynthGenConfig {
    /// Target number of positive samples to generate.
    pub target_positive_count: usize,
    /// Target number of negative samples to generate.
    pub target_negative_count: usize,
    /// Speaker IDs for TTS variation.
    pub speaker_ids: Vec<i32>,
    /// Length scales for TTS variation (e.g., [0.8, 1.0, 1.2]).
    pub length_scales: Vec<f64>,
    /// Output directory for generated samples.
    pub output_dir: PathBuf,
}

impl Default for SynthGenConfig {
    fn default() -> Self {
        Self {
            target_positive_count: 500,
            target_negative_count: 1500,
            speaker_ids: vec![0, 1],
            length_scales: vec![0.85, 0.9, 0.95, 1.0, 1.05, 1.1, 1.15],
            output_dir: PathBuf::from("data/synthetic"),
        }
    }
}

/// Progress callback for generation pipeline.
pub struct GenerationProgress {
    pub phase: String,
    pub current: usize,
    pub total: usize,
    pub message: String,
}

/// Result of synthetic generation.
#[derive(Debug)]
pub struct GenerationResult {
    pub positive_count: usize,
    pub negative_count: usize,
    pub output_dir: PathBuf,
}

/// Run the synthetic sample generation pipeline.
pub async fn generate(
    wake_word: &str,
    config: &SynthGenConfig,
    tts: &PiperTts,
    progress_tx: Option<tokio::sync::mpsc::Sender<GenerationProgress>>,
) -> Result<GenerationResult, anyhow::Error> {
    info!(wake_word, "Starting synthetic sample generation");

    std::fs::create_dir_all(&config.output_dir)?;
    let positive_dir = config.output_dir.join("positive");
    let negative_dir = config.output_dir.join("negative");
    std::fs::create_dir_all(&positive_dir)?;
    std::fs::create_dir_all(&negative_dir)?;

    let mut positive_count = 0usize;
    let mut negative_count = 0usize;

    // Phase 1: Generate base TTS samples with varying speakers and speeds
    let total_base = config.speaker_ids.len() * config.length_scales.len();
    let mut base_wav_paths = Vec::new();

    for (si, &speaker_id) in config.speaker_ids.iter().enumerate() {
        for (li, &length_scale) in config.length_scales.iter().enumerate() {
            let idx = si * config.length_scales.len() + li;

            if let Some(ref tx) = progress_tx {
                let _ = tx
                    .send(GenerationProgress {
                        phase: "tts".to_string(),
                        current: idx + 1,
                        total: total_base,
                        message: format!("Generating TTS: speaker={speaker_id} speed={length_scale:.2}"),
                    })
                    .await;
            }

            let filename = format!("base_s{speaker_id}_l{length_scale:.2}.wav");
            let path = positive_dir.join(&filename);

            match tts.synthesize(wake_word, &path, Some(speaker_id), Some(length_scale)).await {
                Ok(true) => {
                    base_wav_paths.push(path);
                    positive_count += 1;
                }
                Ok(false) => {
                    debug!(speaker_id, length_scale, "TTS returned false, skipping");
                }
                Err(e) => {
                    debug!(speaker_id, length_scale, error = %e, "TTS generation failed, skipping");
                }
            }
        }
    }

    // Phase 2: Augment to reach target positive count
    let augmentations_needed = config.target_positive_count.saturating_sub(positive_count);
    if !base_wav_paths.is_empty() && augmentations_needed > 0 {
        for i in 0..augmentations_needed {
            if let Some(ref tx) = progress_tx {
                let _ = tx
                    .send(GenerationProgress {
                        phase: "augment_positive".to_string(),
                        current: i + 1,
                        total: augmentations_needed,
                        message: format!("Augmenting positive sample {}/{}", i + 1, augmentations_needed),
                    })
                    .await;
            }

            let base_path = &base_wav_paths[i % base_wav_paths.len()];
            if let Ok(samples) = read_wav_samples(base_path) {
                let augmented = augment_audio(&samples, i);
                let path = positive_dir.join(format!("aug_{:05}.wav", i));
                write_wav(&path, &augmented, 16000)?;
                positive_count += 1;
            }
        }
    }

    // Phase 3: Generate negative samples
    let negative_types = ["noise", "silence", "distorted", "other_words"];
    let per_type = config.target_negative_count / negative_types.len();

    for (ti, neg_type) in negative_types.iter().enumerate() {
        for i in 0..per_type {
            if let Some(ref tx) = progress_tx {
                let _ = tx
                    .send(GenerationProgress {
                        phase: "negative".to_string(),
                        current: ti * per_type + i + 1,
                        total: config.target_negative_count,
                        message: format!("Generating negative ({neg_type}): {}/{}", i + 1, per_type),
                    })
                    .await;
            }

            let audio = generate_negative_sample(neg_type, i);
            let path = negative_dir.join(format!("{neg_type}_{:05}.wav", i));
            write_wav(&path, &audio, 16000)?;
            negative_count += 1;
        }
    }

    info!(positive_count, negative_count, "Synthetic generation complete");

    Ok(GenerationResult {
        positive_count,
        negative_count,
        output_dir: config.output_dir.clone(),
    })
}

/// Read WAV file and return samples as f32 array.
fn read_wav_samples(path: &Path) -> Result<Array1<f32>, anyhow::Error> {
    let mut reader = hound::WavReader::open(path)?;
    let samples: Vec<f32> = reader
        .samples::<i16>()
        .map(|s| s.unwrap_or(0) as f32 / 32768.0)
        .collect();
    Ok(Array1::from_vec(samples))
}

/// Apply augmentation to audio data.
fn augment_audio(samples: &Array1<f32>, seed: usize) -> Array1<f32> {
    let mut augmented = samples.clone();
    let len = augmented.len();

    match seed % 5 {
        0 => {
            // Volume variation
            let gain = 0.7 + (seed % 7) as f32 * 0.1;
            augmented.mapv_inplace(|s| (s * gain).clamp(-1.0, 1.0));
        }
        1 => {
            // Add white noise
            let noise_level = 0.005 + (seed % 5) as f32 * 0.002;
            for i in 0..len {
                let noise = ((seed * 31 + i * 17) % 1000) as f32 / 1000.0 * 2.0 - 1.0;
                augmented[i] = (augmented[i] + noise * noise_level).clamp(-1.0, 1.0);
            }
        }
        2 => {
            // Time stretch
            let factor = if seed.is_multiple_of(2) { 0.95 } else { 1.05 };
            let new_len = (len as f32 * factor) as usize;
            let mut stretched = Array1::zeros(new_len);
            for i in 0..new_len {
                let src = (i as f32 / factor) as usize;
                stretched[i] = augmented[src.min(len - 1)];
            }
            augmented = stretched;
        }
        3 => {
            // Pitch shift
            let shift = if seed.is_multiple_of(2) { 0.97 } else { 1.03 };
            let new_len = (len as f32 / shift) as usize;
            let mut shifted = Array1::zeros(new_len);
            for i in 0..new_len {
                let src = (i as f32 * shift) as usize;
                shifted[i] = augmented[src.min(len - 1)];
            }
            augmented = shifted;
        }
        _ => {
            // Combination: slight noise + volume
            let gain = 0.85 + (seed % 4) as f32 * 0.1;
            let noise_level = 0.003;
            for i in 0..len {
                let noise = ((seed * 13 + i * 7) % 1000) as f32 / 1000.0 * 2.0 - 1.0;
                augmented[i] = (augmented[i] * gain + noise * noise_level).clamp(-1.0, 1.0);
            }
        }
    }

    augmented
}

/// Generate a negative sample of the given type.
fn generate_negative_sample(neg_type: &str, seed: usize) -> Array1<f32> {
    let duration_samples = 16000; // 1 second at 16kHz

    match neg_type {
        "silence" => {
            let mut audio = Array1::zeros(duration_samples);
            let noise_level = 0.001;
            for i in 0..duration_samples {
                let noise = ((seed * 31 + i * 17) % 1000) as f32 / 1000.0 * 2.0 - 1.0;
                audio[i] = noise * noise_level;
            }
            audio
        }
        "noise" => {
            let mut audio = Array1::zeros(duration_samples);
            let noise_level = 0.1 + (seed % 5) as f32 * 0.05;
            for i in 0..duration_samples {
                let noise = ((seed * 37 + i * 23) % 1000) as f32 / 1000.0 * 2.0 - 1.0;
                audio[i] = noise * noise_level;
            }
            audio
        }
        "distorted" => {
            let mut audio = Array1::zeros(duration_samples);
            let freq = 200.0 + (seed % 10) as f32 * 50.0;
            for i in 0..duration_samples {
                let t = i as f32 / 16000.0;
                let sample = (t * freq * 2.0 * std::f32::consts::PI).sin() * 1.5;
                audio[i] = sample.clamp(-0.8, 0.8);
            }
            audio
        }
        _ => {
            let mut audio = Array1::zeros(duration_samples);
            let freq = 300.0 + (seed % 20) as f32 * 100.0;
            for i in 0..duration_samples {
                let t = i as f32 / 16000.0;
                let envelope = if t < 0.1 { t / 0.1 } else if t > 0.8 { (1.0 - t) / 0.2 } else { 1.0 };
                audio[i] = (t * freq * 2.0 * std::f32::consts::PI).sin() * 0.3 * envelope;
            }
            audio
        }
    }
}

/// Write audio samples to a WAV file.
fn write_wav(path: &Path, samples: &Array1<f32>, sample_rate: u32) -> Result<(), anyhow::Error> {
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };

    let mut writer = hound::WavWriter::create(path, spec)?;
    for &sample in samples.iter() {
        let i16_sample = (sample * 32767.0).clamp(-32768.0, 32767.0) as i16;
        writer.write_sample(i16_sample)?;
    }
    writer.finalize()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_synth_gen_config_defaults() {
        let config = SynthGenConfig::default();
        assert_eq!(config.target_positive_count, 500);
        assert_eq!(config.target_negative_count, 1500);
        assert!(!config.speaker_ids.is_empty(), "Default speaker_ids should not be empty");
        assert!(!config.length_scales.is_empty(), "Default length_scales should not be empty");
        assert_eq!(config.output_dir, PathBuf::from("data/synthetic"));
    }

    #[test]
    fn test_synth_gen_config_custom() {
        let config = SynthGenConfig {
            target_positive_count: 100,
            target_negative_count: 300,
            speaker_ids: vec![0],
            length_scales: vec![1.0],
            output_dir: PathBuf::from("/tmp/test_synth"),
        };
        assert_eq!(config.target_positive_count, 100);
        assert_eq!(config.target_negative_count, 300);
        assert_eq!(config.speaker_ids.len(), 1);
        assert_eq!(config.length_scales.len(), 1);
    }

    #[test]
    fn test_generation_progress_fields() {
        let progress = GenerationProgress {
            phase: "tts".to_string(),
            current: 5,
            total: 10,
            message: "Generating samples".to_string(),
        };
        assert_eq!(progress.phase, "tts");
        assert_eq!(progress.current, 5);
        assert_eq!(progress.total, 10);
    }

    #[test]
    fn test_generate_negative_sample_silence() {
        let sample = generate_negative_sample("silence", 0);
        assert_eq!(sample.len(), 16000, "1 second at 16kHz = 16000 samples");
        // Silence samples should have very low amplitude.
        let max_abs = sample.iter().fold(0.0_f32, |acc, &s| acc.max(s.abs()));
        assert!(
            max_abs < 0.01,
            "Silence sample max amplitude {max_abs} should be very small"
        );
    }

    #[test]
    fn test_generate_negative_sample_noise() {
        let sample = generate_negative_sample("noise", 0);
        assert_eq!(sample.len(), 16000);
        // Noise should have some non-zero values.
        let non_zero = sample.iter().filter(|s| s.abs() > 0.001).count();
        assert!(non_zero > 0, "Noise sample should contain non-zero values");
    }

    #[test]
    fn test_augment_audio_preserves_length_for_volume() {
        // Seed 0 % 5 == 0, which triggers volume variation.
        let input = Array1::from_vec(vec![0.5_f32; 1000]);
        let output = augment_audio(&input, 0);
        assert_eq!(
            output.len(),
            input.len(),
            "Volume augmentation should preserve sample count"
        );
    }
}
