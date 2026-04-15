// Wake word model inference engine.
//
// Ported from `alfred-wake-word/backend/app/core/inference.py`.
// Uses ort (ONNX Runtime) for model inference.

use std::path::Path;

use tracing::info;

/// Inference engine wrapping an ONNX model session.
///
/// # Thread Safety
///
/// `InferenceEngine` is **not** `Sync` because `ort::session::Session::run()` requires
/// `&mut self`. Each thread or task that needs inference must own its own `InferenceEngine`
/// instance, or access must be serialized through a `Mutex`. Do not wrap in `Arc` without
/// an accompanying `Mutex` or `RwLock` guard.
pub struct InferenceEngine {
    session: ort::session::Session,
    threshold: f32,
    trigger_count: u32,
}

impl InferenceEngine {
    /// Load an ONNX model from the given path.
    pub fn load(model_path: &Path, threshold: f32, trigger_count: u32) -> Result<Self, anyhow::Error> {
        info!(path = %model_path.display(), "Loading ONNX model for inference");

        let session = ort::session::Session::builder()?
            .commit_from_file(model_path)?;

        Ok(Self {
            session,
            threshold,
            trigger_count,
        })
    }

    /// Run inference on a single embedding vector.
    /// Returns the confidence score (0.0 - 1.0).
    pub fn predict(&mut self, embedding: &[f32]) -> Result<f32, anyhow::Error> {
        let shape = vec![1, embedding.len() as i64];
        let input = ort::value::Value::from_array(
            (shape.as_slice(), embedding.to_vec()),
        )?;

        let outputs = self.session.run(ort::inputs![input])?;

        let (_, output_data) = outputs[0].try_extract_tensor::<f32>()?;
        let confidence = output_data[0];
        Ok(confidence)
    }

    /// Run inference on a batch of embeddings.
    /// Returns a vector of confidence scores.
    pub fn predict_batch(&mut self, embeddings: &[f32], batch_size: usize, embedding_dim: usize) -> Result<Vec<f32>, anyhow::Error> {
        let shape = vec![batch_size as i64, embedding_dim as i64];
        let input = ort::value::Value::from_array(
            (shape.as_slice(), embeddings.to_vec()),
        )?;

        let outputs = self.session.run(ort::inputs![input])?;

        let (_, output_data) = outputs[0].try_extract_tensor::<f32>()?;
        let result: Vec<f32> = output_data.to_vec();
        Ok(result)
    }

    /// Process a stream of embeddings and detect wake word activations.
    /// Uses threshold + trigger count logic: the model must report confidence
    /// above threshold for `trigger_count` consecutive chunks to trigger.
    pub fn detect(&mut self, embeddings: &[Vec<f32>]) -> Vec<InferenceDetection> {
        let mut detections = Vec::new();
        let mut consecutive_above = 0u32;
        let mut max_confidence = 0.0f32;

        for (i, embedding) in embeddings.iter().enumerate() {
            let confidence = self.predict(embedding).unwrap_or(0.0);

            if confidence >= self.threshold {
                consecutive_above += 1;
                max_confidence = max_confidence.max(confidence);

                if consecutive_above >= self.trigger_count {
                    detections.push(InferenceDetection {
                        chunk_index: i,
                        confidence: max_confidence,
                        trigger_count: consecutive_above,
                    });
                    consecutive_above = 0;
                    max_confidence = 0.0;
                }
            } else {
                consecutive_above = 0;
                max_confidence = 0.0;
            }
        }

        detections
    }

    pub fn threshold(&self) -> f32 {
        self.threshold
    }

    pub fn trigger_count(&self) -> u32 {
        self.trigger_count
    }
}

/// A detected wake word activation.
#[derive(Debug, Clone)]
pub struct InferenceDetection {
    pub chunk_index: usize,
    pub confidence: f32,
    pub trigger_count: u32,
}

/// Test results from running inference on a test dataset.
#[derive(Debug, Clone, serde::Serialize)]
pub struct TestResult {
    pub total_samples: usize,
    pub positive_samples: usize,
    pub negative_samples: usize,
    pub true_positives: usize,
    pub false_positives: usize,
    pub true_negatives: usize,
    pub false_negatives: usize,
    pub accuracy: f64,
    pub precision: f64,
    pub recall: f64,
    pub f1_score: f64,
    pub false_accept_rate: f64,
    pub false_reject_rate: f64,
}

impl TestResult {
    pub fn compute(
        true_positives: usize,
        false_positives: usize,
        true_negatives: usize,
        false_negatives: usize,
    ) -> Self {
        let total = true_positives + false_positives + true_negatives + false_negatives;
        let positive = true_positives + false_negatives;
        let negative = true_negatives + false_positives;

        let accuracy = if total > 0 {
            (true_positives + true_negatives) as f64 / total as f64
        } else {
            0.0
        };

        let precision = if true_positives + false_positives > 0 {
            true_positives as f64 / (true_positives + false_positives) as f64
        } else {
            0.0
        };

        let recall = if positive > 0 {
            true_positives as f64 / positive as f64
        } else {
            0.0
        };

        let f1_score = if precision + recall > 0.0 {
            2.0 * precision * recall / (precision + recall)
        } else {
            0.0
        };

        let false_accept_rate = if negative > 0 {
            false_positives as f64 / negative as f64
        } else {
            0.0
        };

        let false_reject_rate = if positive > 0 {
            false_negatives as f64 / positive as f64
        } else {
            0.0
        };

        Self {
            total_samples: total,
            positive_samples: positive,
            negative_samples: negative,
            true_positives,
            false_positives,
            true_negatives,
            false_negatives,
            accuracy,
            precision,
            recall,
            f1_score,
            false_accept_rate,
            false_reject_rate,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_detection_fields() {
        let detection = InferenceDetection {
            chunk_index: 42,
            confidence: 0.95,
            trigger_count: 3,
        };
        assert_eq!(detection.chunk_index, 42);
        assert!((detection.confidence - 0.95).abs() < f32::EPSILON);
        assert_eq!(detection.trigger_count, 3);
    }

    #[test]
    fn test_test_result_perfect_classifier() {
        let result = TestResult::compute(50, 0, 50, 0);
        assert_eq!(result.total_samples, 100);
        assert_eq!(result.positive_samples, 50);
        assert_eq!(result.negative_samples, 50);
        assert!((result.accuracy - 1.0).abs() < f64::EPSILON);
        assert!((result.precision - 1.0).abs() < f64::EPSILON);
        assert!((result.recall - 1.0).abs() < f64::EPSILON);
        assert!((result.f1_score - 1.0).abs() < f64::EPSILON);
        assert!((result.false_accept_rate - 0.0).abs() < f64::EPSILON);
        assert!((result.false_reject_rate - 0.0).abs() < f64::EPSILON);
    }

    #[test]
    fn test_test_result_all_wrong() {
        let result = TestResult::compute(0, 50, 0, 50);
        assert_eq!(result.total_samples, 100);
        assert!((result.accuracy - 0.0).abs() < f64::EPSILON);
        assert!((result.precision - 0.0).abs() < f64::EPSILON);
        assert!((result.recall - 0.0).abs() < f64::EPSILON);
        assert!((result.f1_score - 0.0).abs() < f64::EPSILON);
        assert!((result.false_accept_rate - 1.0).abs() < f64::EPSILON);
        assert!((result.false_reject_rate - 1.0).abs() < f64::EPSILON);
    }

    #[test]
    fn test_test_result_empty() {
        let result = TestResult::compute(0, 0, 0, 0);
        assert_eq!(result.total_samples, 0);
        assert!((result.accuracy - 0.0).abs() < f64::EPSILON);
        assert!((result.precision - 0.0).abs() < f64::EPSILON);
    }

    #[test]
    fn test_test_result_mixed() {
        // TP=40, FP=10, TN=45, FN=5 -> 100 total
        let result = TestResult::compute(40, 10, 45, 5);
        assert_eq!(result.total_samples, 100);
        assert_eq!(result.positive_samples, 45); // TP + FN
        assert_eq!(result.negative_samples, 55); // TN + FP

        let expected_accuracy = 85.0 / 100.0;
        assert!((result.accuracy - expected_accuracy).abs() < 1e-9);

        let expected_precision = 40.0 / 50.0;
        assert!((result.precision - expected_precision).abs() < 1e-9);

        let expected_recall = 40.0 / 45.0;
        assert!((result.recall - expected_recall).abs() < 1e-9);

        // F1 = 2 * P * R / (P + R)
        let expected_f1 = 2.0 * expected_precision * expected_recall / (expected_precision + expected_recall);
        assert!((result.f1_score - expected_f1).abs() < 1e-9);
    }
}
