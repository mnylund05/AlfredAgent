/// Database models for the wake word creator.
use serde::{Deserialize, Serialize};
use sqlx::FromRow;

// ── Wake Word Project ──

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct WakeWord {
    pub id: i64,
    pub name: String,
    pub description: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

/// Response includes computed sample counts.
#[derive(Debug, Clone, Serialize)]
pub struct WakeWordResponse {
    pub id: i64,
    pub name: String,
    pub description: Option<String>,
    pub created_at: String,
    pub updated_at: String,
    pub sample_count: i64,
    pub positive_count: i64,
    pub negative_count: i64,
}

#[derive(Debug, Deserialize)]
pub struct CreateWakeWord {
    pub name: String,
    pub description: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct UpdateWakeWord {
    pub name: Option<String>,
    pub description: Option<String>,
}

// ── Sample ──

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct Sample {
    pub id: i64,
    pub wake_word_id: i64,
    pub filename: String,
    pub sample_type: String,
    pub duration_ms: i32,
    pub sample_rate: i32,
    pub is_valid: bool,
    pub quality_notes: Option<String>,
    pub created_at: String,
}

// ── Trained Model ──

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct TrainedModel {
    pub id: i64,
    pub wake_word_id: i64,
    pub version: i32,
    pub model_path: String,
    pub model_size: String,
    pub epochs: i32,
    pub accuracy: f64,
    pub false_accept_rate: f64,
    pub false_reject_rate: f64,
    pub val_loss: f64,
    pub train_positive: i32,
    pub train_negative: i32,
    pub file_size_bytes: i64,
    pub created_at: String,
}

// ── Wake Word Deployment ──

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct WwDeployment {
    pub id: i64,
    pub model_id: Option<i64>,
    pub node_name: String,
    pub node_ip: String,
    pub status: String,
    pub remote_model_path: Option<String>,
    pub previous_model_path: Option<String>,
    pub error_message: Option<String>,
    pub deployed_at: String,
}

// ── Request/Response types ──

#[derive(Debug, Deserialize)]
pub struct TrainRequest {
    #[serde(default = "default_epochs")]
    pub epochs: i32,
    #[serde(default = "default_batch_size")]
    pub batch_size: i32,
    #[serde(default = "default_learning_rate")]
    pub learning_rate: f64,
    #[serde(default = "default_val_split")]
    pub val_split: f64,
    #[serde(default = "default_sensitivity")]
    pub sensitivity: String,
    #[serde(default = "default_model_size")]
    pub model_size: String,
}

fn default_epochs() -> i32 { 50 }
fn default_batch_size() -> i32 { 32 }
fn default_learning_rate() -> f64 { 0.001 }
fn default_val_split() -> f64 { 0.2 }
fn default_sensitivity() -> String { "balanced".into() }
fn default_model_size() -> String { "small".into() }

#[derive(Debug, Deserialize)]
pub struct GenerateRequest {
    #[serde(default = "default_target_positive")]
    pub target_positive: i32,
    #[serde(default = "default_target_negative")]
    pub target_negative: i32,
    #[serde(default = "default_base_tts_count")]
    pub base_tts_count: i32,
    pub speaker_ids: Option<Vec<i32>>,
    pub length_scales: Option<Vec<f64>>,
}

fn default_target_positive() -> i32 { 500 }
fn default_target_negative() -> i32 { 200 }
fn default_base_tts_count() -> i32 { 20 }

#[derive(Debug, Deserialize)]
pub struct DeployRequest {
    pub target_nodes: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct TrainingProgress {
    pub status: String,
    pub message: String,
    pub progress_percent: i32,
    pub epoch: i32,
    pub total_epochs: i32,
    pub metrics: Option<TrainingMetrics>,
    pub model_path: Option<String>,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct TrainingMetrics {
    pub accuracy: f64,
    pub false_accept_rate: f64,
    pub false_reject_rate: f64,
    pub val_loss: f64,
    pub n_train_positive: i32,
    pub n_train_negative: i32,
    pub n_val_positive: i32,
    pub n_val_negative: i32,
}

#[derive(Debug, Clone, Serialize)]
pub struct AudioValidation {
    pub is_valid: bool,
    pub duration_ms: i32,
    pub sample_rate: i32,
    pub channels: i32,
    pub peak_amplitude: f64,
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct TestResult {
    pub frame_scores: Vec<f64>,
    pub frame_timestamps_ms: Vec<f64>,
    pub detections: Vec<DetectionRecord>,
    pub total_frames: i32,
    pub duration_ms: f64,
    pub inference_time_ms: f64,
    pub peak_confidence: f64,
    pub mean_confidence: f64,
    pub threshold: f64,
    pub model_id: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct DetectionRecord {
    pub timestamp_ms: f64,
    pub confidence: f64,
    pub frame_index: i32,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_default_epochs() {
        assert_eq!(default_epochs(), 50);
    }

    #[test]
    fn test_default_batch_size() {
        assert_eq!(default_batch_size(), 32);
    }

    #[test]
    fn test_default_learning_rate() {
        assert!((default_learning_rate() - 0.001).abs() < f64::EPSILON);
    }

    #[test]
    fn test_default_val_split() {
        assert!((default_val_split() - 0.2).abs() < f64::EPSILON);
    }

    #[test]
    fn test_default_sensitivity() {
        assert_eq!(default_sensitivity(), "balanced");
    }

    #[test]
    fn test_default_model_size() {
        assert_eq!(default_model_size(), "small");
    }

    #[test]
    fn test_default_target_positive() {
        assert_eq!(default_target_positive(), 500);
    }

    #[test]
    fn test_default_target_negative() {
        assert_eq!(default_target_negative(), 200);
    }

    #[test]
    fn test_default_base_tts_count() {
        assert_eq!(default_base_tts_count(), 20);
    }

    #[test]
    fn test_train_request_defaults() {
        let req = TrainRequest {
            epochs: default_epochs(),
            batch_size: default_batch_size(),
            learning_rate: default_learning_rate(),
            val_split: default_val_split(),
            sensitivity: default_sensitivity(),
            model_size: default_model_size(),
        };
        assert_eq!(req.epochs, 50);
        assert_eq!(req.batch_size, 32);
        assert_eq!(req.model_size, "small");
    }

    #[test]
    fn test_generate_request_defaults() {
        let req = GenerateRequest {
            target_positive: default_target_positive(),
            target_negative: default_target_negative(),
            base_tts_count: default_base_tts_count(),
            speaker_ids: None,
            length_scales: None,
        };
        assert_eq!(req.target_positive, 500);
        assert_eq!(req.target_negative, 200);
        assert_eq!(req.base_tts_count, 20);
    }

    #[test]
    fn test_detection_struct() {
        let det = DetectionRecord {
            timestamp_ms: 1500.0,
            confidence: 0.95,
            frame_index: 30,
        };
        assert!((det.confidence - 0.95).abs() < f64::EPSILON);
        assert_eq!(det.frame_index, 30);
    }

    #[test]
    fn test_audio_validation_struct() {
        let av = AudioValidation {
            is_valid: true,
            duration_ms: 1000,
            sample_rate: 16000,
            channels: 1,
            peak_amplitude: 0.8,
            notes: vec!["Good quality".into()],
        };
        assert!(av.is_valid);
        assert_eq!(av.sample_rate, 16000);
        assert_eq!(av.notes.len(), 1);
    }
}
