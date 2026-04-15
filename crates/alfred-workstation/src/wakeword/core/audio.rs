/// Audio validation and utility functions.
///
/// Ported from `alfred-wake-word/backend/app/core/audio.py`.
use std::path::Path;

use crate::db::wakeword_models::AudioValidation;
use crate::WakewordValidationConfig;

/// Maximum WAV file size (100 MB) to prevent resource exhaustion.
const MAX_WAV_FILE_SIZE: u64 = 100 * 1024 * 1024;

/// Check that a WAV file is within the size limit before processing.
fn check_wav_file_size(path: &Path) -> Result<(), String> {
    match std::fs::metadata(path) {
        Ok(meta) if meta.len() > MAX_WAV_FILE_SIZE => {
            Err(format!(
                "WAV file too large: {} bytes (max {} bytes)",
                meta.len(),
                MAX_WAV_FILE_SIZE
            ))
        }
        Err(e) => Err(format!("Cannot stat WAV file: {e}")),
        _ => Ok(()),
    }
}

/// Validate a WAV file for wake word training using the given configuration.
pub fn validate_wav(path: &Path, cfg: &WakewordValidationConfig) -> AudioValidation {
    let mut notes = Vec::new();

    if let Err(e) = check_wav_file_size(path) {
        return AudioValidation {
            is_valid: false,
            duration_ms: 0,
            sample_rate: 0,
            channels: 0,
            peak_amplitude: 0.0,
            notes: vec![e],
        };
    }

    let reader = match hound::WavReader::open(path) {
        Ok(r) => r,
        Err(e) => {
            return AudioValidation {
                is_valid: false,
                duration_ms: 0,
                sample_rate: 0,
                channels: 0,
                peak_amplitude: 0.0,
                notes: vec![format!("Cannot read WAV file: {e}")],
            };
        }
    };

    let spec = reader.spec();
    let sample_rate = spec.sample_rate;
    let channels = spec.channels;
    // reader.duration() returns frames (channel-independent), unlike len() which returns total interleaved samples
    let duration_ms = (reader.duration() as f64 / sample_rate as f64 * 1000.0) as i32;

    // Check sample rate
    if sample_rate != cfg.required_sample_rate {
        notes.push(format!(
            "Sample rate must be {}Hz, got {sample_rate}Hz",
            cfg.required_sample_rate
        ));
    }

    // Check channels
    if channels != cfg.required_channels {
        notes.push(format!(
            "Must be mono ({} channel), got {channels} channels",
            cfg.required_channels
        ));
    }

    // Check duration
    if duration_ms < cfg.min_duration_ms {
        notes.push(format!(
            "Duration too short: {duration_ms}ms (minimum {}ms)",
            cfg.min_duration_ms
        ));
    }
    if duration_ms > cfg.max_duration_ms {
        notes.push(format!(
            "Duration too long: {duration_ms}ms (maximum {}ms)",
            cfg.max_duration_ms
        ));
    }

    // Calculate peak amplitude
    let peak_amplitude = calculate_peak_amplitude(path);

    if peak_amplitude < cfg.min_peak_amplitude {
        notes.push(format!(
            "Audio too quiet: peak amplitude {peak_amplitude:.3} (minimum {})",
            cfg.min_peak_amplitude
        ));
    }

    if peak_amplitude > cfg.clipping_threshold {
        notes.push(format!(
            "Warning: possible clipping detected (peak {peak_amplitude:.3})"
        ));
    }

    let is_valid = sample_rate == cfg.required_sample_rate
        && channels == cfg.required_channels
        && duration_ms >= cfg.min_duration_ms
        && duration_ms <= cfg.max_duration_ms
        && peak_amplitude >= cfg.min_peak_amplitude;

    AudioValidation {
        is_valid,
        duration_ms,
        sample_rate: sample_rate as i32,
        channels: channels as i32,
        peak_amplitude,
        notes,
    }
}

/// Calculate the peak amplitude of a WAV file (normalized to 0.0-1.0).
fn calculate_peak_amplitude(path: &Path) -> f64 {
    if check_wav_file_size(path).is_err() {
        return 0.0;
    }
    let reader = match hound::WavReader::open(path) {
        Ok(r) => r,
        Err(_) => return 0.0,
    };

    let spec = reader.spec();
    let max_val = match spec.bits_per_sample {
        16 => i16::MAX as f64,
        24 => (1 << 23) as f64 - 1.0,
        32 => i32::MAX as f64,
        bps => {
            tracing::warn!(bits_per_sample = bps, path = %path.display(), "Unsupported bit depth for peak amplitude calculation");
            return 0.0;
        }
    };

    let mut peak: f64 = 0.0;

    if spec.sample_format == hound::SampleFormat::Int {
        for s in reader.into_samples::<i32>().flatten() {
            let abs = (s as f64).abs() / max_val;
            if abs > peak {
                peak = abs;
            }
        }
    } else {
        for s in reader.into_samples::<f32>().flatten() {
            let abs = s.abs() as f64;
            if abs > peak {
                peak = abs;
            }
        }
    }

    peak
}

/// Read WAV file as float32 samples normalized to [-1.0, 1.0].
pub fn read_wav_samples(path: &Path) -> Result<Vec<f32>, String> {
    check_wav_file_size(path)?;
    let reader = hound::WavReader::open(path).map_err(|e| e.to_string())?;
    let spec = reader.spec();

    if spec.sample_format == hound::SampleFormat::Int {
        let max_val = match spec.bits_per_sample {
            16 => i16::MAX as f32,
            24 => (1 << 23) as f32 - 1.0,
            32 => i32::MAX as f32,
            _ => return Err(format!("Unsupported bit depth: {}", spec.bits_per_sample)),
        };
        Ok(reader
            .into_samples::<i32>()
            .filter_map(|s| s.ok())
            .map(|s| s as f32 / max_val)
            .collect())
    } else {
        Ok(reader
            .into_samples::<f32>()
            .filter_map(|s| s.ok())
            .collect())
    }
}

/// Write float32 samples as a 16-bit mono WAV file.
pub fn write_wav_samples(path: &Path, samples: &[f32], sample_rate: u32) -> Result<(), String> {
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };

    let mut writer = hound::WavWriter::create(path, spec).map_err(|e| e.to_string())?;

    for &sample in samples {
        let clamped = sample.clamp(-1.0, 1.0);
        let int_sample = (clamped * i16::MAX as f32) as i16;
        writer.write_sample(int_sample).map_err(|e| e.to_string())?;
    }

    writer.finalize().map_err(|e| e.to_string())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn default_cfg() -> WakewordValidationConfig {
        WakewordValidationConfig::default()
    }

    #[test]
    fn test_default_config_values() {
        let cfg = default_cfg();
        assert_eq!(cfg.required_sample_rate, 16000);
        assert_eq!(cfg.required_channels, 1);
        assert_eq!(cfg.min_duration_ms, 300);
        assert_eq!(cfg.max_duration_ms, 5000);
    }

    /// Helper: write a 16-bit mono WAV with the given i16 samples.
    fn write_test_wav(path: &std::path::Path, samples: &[i16], sample_rate: u32) {
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut writer = hound::WavWriter::create(path, spec).unwrap();
        for &s in samples {
            writer.write_sample(s).unwrap();
        }
        writer.finalize().unwrap();
    }

    #[test]
    fn test_calculate_peak_amplitude_silence() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("silence.wav");
        let samples = vec![0i16; 16000];
        write_test_wav(&path, &samples, 16000);

        let result = validate_wav(&path, &default_cfg());
        assert!(
            result.peak_amplitude.abs() < 1e-9,
            "Expected peak ~0.0 for silence, got {}",
            result.peak_amplitude
        );
    }

    #[test]
    fn test_calculate_peak_amplitude_max() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("max.wav");
        let mut samples = vec![0i16; 16000];
        samples[8000] = i16::MAX;
        write_test_wav(&path, &samples, 16000);

        let result = validate_wav(&path, &default_cfg());
        assert!(
            (result.peak_amplitude - 1.0).abs() < 0.01,
            "Expected peak ~1.0 for i16::MAX, got {}",
            result.peak_amplitude
        );
    }

    #[test]
    fn test_calculate_peak_amplitude_mixed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mixed.wav");
        let half_max = (i16::MAX / 2) as i16;
        let mut samples = vec![0i16; 16000];
        samples[0] = half_max;
        samples[1] = -half_max;
        write_test_wav(&path, &samples, 16000);

        let result = validate_wav(&path, &default_cfg());
        let expected = half_max as f64 / i16::MAX as f64;
        assert!(
            (result.peak_amplitude - expected).abs() < 0.01,
            "Expected peak ~{expected:.3}, got {}",
            result.peak_amplitude
        );
    }

    #[test]
    fn test_validate_wav_nonexistent_file() {
        let result = validate_wav(Path::new("/nonexistent/path/audio.wav"), &default_cfg());
        assert!(!result.is_valid);
        assert_eq!(result.duration_ms, 0);
        assert_eq!(result.sample_rate, 0);
        assert_eq!(result.channels, 0);
        assert!(!result.notes.is_empty());
        assert!(
            result.notes[0].contains("Cannot") && (result.notes[0].contains("WAV") || result.notes[0].contains("stat")),
            "Expected error note about WAV file, got: {}",
            result.notes[0]
        );
    }

    #[test]
    fn test_validate_wav_wrong_sample_rate() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("wrong_rate.wav");
        let samples = vec![1000i16; 44100];
        write_test_wav(&path, &samples, 44100);

        let result = validate_wav(&path, &default_cfg());
        assert!(!result.is_valid);
        assert_eq!(result.sample_rate, 44100);
        assert!(
            result.notes.iter().any(|n| n.contains("Sample rate")),
            "Should report sample rate mismatch"
        );
    }

    #[test]
    fn test_validate_wav_too_short() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("short.wav");
        let cfg = default_cfg();
        let samples = vec![1000i16; 1600];
        write_test_wav(&path, &samples, 16000);

        let result = validate_wav(&path, &cfg);
        assert!(!result.is_valid);
        assert!(result.duration_ms < cfg.min_duration_ms);
        assert!(
            result.notes.iter().any(|n| n.contains("too short")),
            "Should report duration too short"
        );
    }

    #[test]
    fn test_validate_wav_too_long() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("long.wav");
        let cfg = default_cfg();
        let samples = vec![1000i16; 96000];
        write_test_wav(&path, &samples, 16000);

        let result = validate_wav(&path, &cfg);
        assert!(!result.is_valid);
        assert!(result.duration_ms > cfg.max_duration_ms);
        assert!(
            result.notes.iter().any(|n| n.contains("too long")),
            "Should report duration too long"
        );
    }

    #[test]
    fn test_validate_wav_too_quiet() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("quiet.wav");
        let cfg = default_cfg();
        let mut samples = vec![0i16; 16000];
        samples[0] = 100;
        write_test_wav(&path, &samples, 16000);

        let result = validate_wav(&path, &cfg);
        assert!(!result.is_valid);
        assert!(result.peak_amplitude < cfg.min_peak_amplitude);
        assert!(
            result.notes.iter().any(|n| n.contains("too quiet")),
            "Should report audio too quiet"
        );
    }

    #[test]
    fn test_validate_wav_valid_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("valid.wav");
        let cfg = default_cfg();
        let mut samples = vec![0i16; 16000];
        for i in 0..16000 {
            samples[i] = (10000.0 * (2.0 * std::f64::consts::PI * 440.0 * i as f64 / 16000.0).sin()) as i16;
        }
        write_test_wav(&path, &samples, 16000);

        let result = validate_wav(&path, &cfg);
        assert!(result.is_valid, "Expected valid WAV, notes: {:?}", result.notes);
        assert_eq!(result.sample_rate, 16000);
        assert_eq!(result.channels, 1);
        assert!(result.duration_ms >= cfg.min_duration_ms);
        assert!(result.duration_ms <= cfg.max_duration_ms);
        assert!(result.peak_amplitude >= cfg.min_peak_amplitude);
    }

    #[test]
    fn test_validate_wav_stereo() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("stereo.wav");
        let spec = hound::WavSpec {
            channels: 2,
            sample_rate: 16000,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut writer = hound::WavWriter::create(&path, spec).unwrap();
        for _ in 0..32000 {
            writer.write_sample(5000i16).unwrap();
        }
        writer.finalize().unwrap();

        let result = validate_wav(&path, &default_cfg());
        assert!(!result.is_valid);
        assert_eq!(result.channels, 2);
        assert!(
            result.notes.iter().any(|n| n.contains("mono")),
            "Should report stereo mismatch"
        );
    }

    #[test]
    fn test_read_wav_samples_nonexistent() {
        let result = read_wav_samples(Path::new("/nonexistent/audio.wav"));
        assert!(result.is_err());
    }

    #[test]
    fn test_write_and_read_wav_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("roundtrip.wav");
        let original: Vec<f32> = vec![0.0, 0.5, -0.5, 1.0, -1.0];
        write_wav_samples(&path, &original, 16000).unwrap();

        let read_back = read_wav_samples(&path).unwrap();
        assert_eq!(read_back.len(), original.len());
        for (a, b) in original.iter().zip(read_back.iter()) {
            assert!(
                (a - b).abs() < 0.001,
                "Sample mismatch: original {a}, read back {b}"
            );
        }
    }

    #[test]
    fn test_calculate_peak_amplitude_nonexistent_file() {
        let peak = calculate_peak_amplitude(Path::new("/nonexistent/file.wav"));
        assert!(
            peak.abs() < f64::EPSILON,
            "Peak amplitude for nonexistent file should be 0.0"
        );
    }
}
