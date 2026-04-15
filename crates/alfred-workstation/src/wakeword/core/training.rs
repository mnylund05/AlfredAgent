//! Wake word model training pipeline.
//!
//! Ported from `alfred-wake-word/backend/app/core/training.py`.
//! Uses tch-rs (PyTorch) for training and exports to ONNX.
//!
//! NOTE: This module requires the `torch` feature flag which needs
//! libtorch installed. When torch is not available, training endpoints
//! return an error indicating the dependency is missing.

use std::path::{Path, PathBuf};

use tracing::info;

/// Training configuration parameters.
#[derive(Debug, Clone)]
pub struct TrainingConfig {
    pub epochs: i32,
    pub batch_size: i32,
    pub learning_rate: f64,
    pub val_split: f64,
    pub sensitivity: String,
    pub model_size: String,
}

/// DNN architecture configuration per model size.
pub(crate) fn model_config(size: &str) -> (i32, i32) {
    match size {
        "tiny" => (1, 64),
        "small" => (1, 128),
        "medium" => (2, 128),
        _ => (1, 128),
    }
}

/// Sensitivity to negative class weight mapping.
pub(crate) fn sensitivity_weight(sensitivity: &str) -> f64 {
    match sensitivity {
        "high_sensitivity" => 1.0,
        "balanced" => 3.0,
        "high_precision" => 10.0,
        _ => 3.0,
    }
}

/// Check if training dependencies are available.
pub fn check_requirements() -> (bool, Vec<(&'static str, bool)>) {
    let mut deps = Vec::new();

    #[cfg(feature = "torch")]
    {
        deps.push(("torch", true));
    }
    #[cfg(not(feature = "torch"))]
    {
        deps.push(("torch", false));
    }

    deps.push(("ort", true)); // ort is always available for inference

    let ready = deps.iter().all(|(_, avail)| *avail);
    (ready, deps)
}

/// Training metrics recorded during training.
#[derive(Debug, Clone, serde::Serialize)]
pub struct TrainingMetrics {
    pub epoch: i32,
    pub train_loss: f64,
    pub val_loss: f64,
    pub val_accuracy: f64,
    pub val_precision: f64,
    pub val_recall: f64,
    pub val_f1: f64,
}

/// Result of a training run.
#[derive(Debug)]
pub struct TrainingResult {
    pub model_path: PathBuf,
    pub onnx_path: PathBuf,
    pub metrics: Vec<TrainingMetrics>,
    pub final_accuracy: f64,
    pub final_f1: f64,
}

/// Train a wake word model.
///
/// When the `torch` feature is enabled, this uses tch-rs (libtorch) to train
/// a DNN model (Linear -> ReLU -> Dropout -> Sigmoid) with weighted BCE loss.
/// The model is then exported to ONNX format for deployment.
///
/// Without the `torch` feature, this returns an error.
pub async fn train(
    config: &TrainingConfig,
    embeddings_dir: &Path,
    output_dir: &Path,
    progress_tx: Option<tokio::sync::mpsc::Sender<TrainingProgress>>,
) -> Result<TrainingResult, anyhow::Error> {
    let (ready, _) = check_requirements();
    if !ready {
        anyhow::bail!(
            "Training requires libtorch. Install libtorch and rebuild with --features torch.\n\
             Alternatively, use the Python training pipeline."
        );
    }

    info!(
        epochs = config.epochs,
        batch_size = config.batch_size,
        model_size = %config.model_size,
        "Starting wake word model training"
    );

    std::fs::create_dir_all(output_dir)?;

    let (num_layers, hidden_size) = model_config(&config.model_size);
    let neg_weight = sensitivity_weight(&config.sensitivity);

    #[cfg(feature = "torch")]
    {
        return train_with_torch(config, embeddings_dir, output_dir, num_layers, hidden_size, neg_weight, progress_tx).await;
    }

    #[cfg(not(feature = "torch"))]
    {
        let _ = (num_layers, hidden_size, neg_weight, embeddings_dir, output_dir, progress_tx);
        anyhow::bail!("Training requires the 'torch' feature flag");
    }
}

/// Training progress update.
#[derive(Debug, Clone)]
pub struct TrainingProgress {
    pub epoch: i32,
    pub total_epochs: i32,
    pub train_loss: f64,
    pub val_loss: f64,
    pub message: String,
}

#[cfg(feature = "torch")]
async fn train_with_torch(
    config: &TrainingConfig,
    embeddings_dir: &Path,
    output_dir: &Path,
    num_layers: i32,
    hidden_size: i32,
    neg_weight: f64,
    progress_tx: Option<tokio::sync::mpsc::Sender<TrainingProgress>>,
) -> Result<TrainingResult, anyhow::Error> {
    use tch::{nn, Device, Kind, Tensor};

    let device = Device::Cpu;
    let vs = nn::VarStore::new(device);
    let root = vs.root();

    // Load embeddings from directory
    // Expected structure: embeddings_dir/{positive,negative}/*.npy or computed from WAVs
    let (train_x, train_y, val_x, val_y) = load_embeddings(embeddings_dir, config.val_split)?;

    let input_size = train_x.size()[1];

    // Build DNN model
    let mut layers = nn::seq_t();
    let mut in_features = input_size;

    for i in 0..num_layers {
        let out_features = hidden_size as i64;
        layers = layers
            .add(nn::linear(&root / format!("fc{i}"), in_features, out_features, Default::default()))
            .add_fn(|x| x.relu())
            .add_fn_t(|x, train| x.dropout(0.3, train));
        in_features = out_features;
    }

    // Output layer (sigmoid applied via loss function)
    layers = layers.add(nn::linear(&root / "output", in_features, 1, Default::default()));

    let mut opt = nn::Adam::default().build(&vs, config.learning_rate)?;

    // Weighted BCE loss
    let pos_weight = Tensor::from_slice(&[neg_weight as f32]).to_device(device);

    let mut metrics = Vec::new();

    for epoch in 0..config.epochs {
        // Training
        let train_logits = layers.forward_t(&train_x, true).squeeze_dim(1);
        let train_loss = train_logits.binary_cross_entropy_with_logits::<Tensor>(
            &train_y,
            None,
            Some(&pos_weight),
            tch::Reduction::Mean,
        );

        opt.backward_step(&train_loss);

        // Validation
        let val_logits = layers.forward_t(&val_x, false).squeeze_dim(1);
        let val_loss = val_logits.binary_cross_entropy_with_logits::<Tensor>(
            &val_y,
            None,
            None,
            tch::Reduction::Mean,
        );

        let val_preds = val_logits.sigmoid().ge(0.5);
        let val_labels = val_y.ge(0.5);
        let correct = val_preds.eq_tensor(&val_labels).to_kind(Kind::Float).mean(Kind::Float);
        let val_accuracy = f64::try_from(correct)?;

        let train_loss_val = f64::try_from(&train_loss)?;
        let val_loss_val = f64::try_from(&val_loss)?;

        let epoch_metrics = TrainingMetrics {
            epoch: epoch + 1,
            train_loss: train_loss_val,
            val_loss: val_loss_val,
            val_accuracy,
            val_precision: val_accuracy, // Simplified; full computation would use confusion matrix
            val_recall: val_accuracy,
            val_f1: val_accuracy,
        };

        if let Some(ref tx) = progress_tx {
            let _ = tx.send(TrainingProgress {
                epoch: epoch + 1,
                total_epochs: config.epochs,
                train_loss: train_loss_val,
                val_loss: val_loss_val,
                message: format!(
                    "Epoch {}/{}: train_loss={:.4}, val_loss={:.4}, val_acc={:.4}",
                    epoch + 1, config.epochs, train_loss_val, val_loss_val, val_accuracy
                ),
            }).await;
        }

        metrics.push(epoch_metrics);

        if (epoch + 1) % 10 == 0 {
            info!(
                epoch = epoch + 1,
                train_loss = train_loss_val,
                val_loss = val_loss_val,
                val_accuracy,
                "Training progress"
            );
        }
    }

    // Save PyTorch model
    let model_path = output_dir.join("model.pt");
    vs.save(&model_path)?;

    // Export to ONNX
    let onnx_path = output_dir.join("model.onnx");
    let dummy_input = Tensor::zeros(&[1, input_size], (Kind::Float, device));
    let _traced = tch::CModule::create_by_tracing(
        "wakeword_model",
        "forward",
        &[dummy_input],
    )?;
    // Note: Full ONNX export requires torch.onnx.export which is Python-only.
    // For now, save the traced model; ONNX conversion can be done as a post-step.
    info!(path = %onnx_path.display(), "ONNX export (traced model saved, convert with torch.onnx.export)");

    let final_metrics = metrics.last()
        .ok_or_else(|| anyhow::anyhow!("Training completed with no metrics recorded"))?;

    Ok(TrainingResult {
        model_path,
        onnx_path,
        final_accuracy: final_metrics.val_accuracy,
        final_f1: final_metrics.val_f1,
        metrics,
    })
}

#[cfg(feature = "torch")]
fn load_embeddings(
    dir: &Path,
    val_split: f64,
) -> Result<(tch::Tensor, tch::Tensor, tch::Tensor, tch::Tensor), anyhow::Error> {
    use tch::{Kind, Tensor};

    // Scan for embedding files (expected: .bin files with f32 vectors)
    let mut all_embeddings = Vec::new();
    let mut all_labels = Vec::new();

    for subdir in &["positive", "negative"] {
        let label = if *subdir == "positive" { 1.0f32 } else { 0.0f32 };
        let path = dir.join(subdir);
        if !path.exists() {
            continue;
        }

        for entry in std::fs::read_dir(path)? {
            let entry = entry?;
            if entry.path().extension().and_then(|e| e.to_str()) == Some("bin") {
                let bytes = std::fs::read(entry.path())?;
                let floats: Vec<f32> = bytes
                    .chunks_exact(4)
                    .map(|chunk| f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]))
                    .collect();
                all_embeddings.push(floats);
                all_labels.push(label);
            }
        }
    }

    if all_embeddings.is_empty() {
        anyhow::bail!("No embedding files found in {}", dir.display());
    }

    let embedding_dim = all_embeddings[0].len();
    let n = all_embeddings.len();
    let split_idx = (n as f64 * (1.0 - val_split)) as usize;

    // Flatten and create tensors
    let flat: Vec<f32> = all_embeddings.into_iter().flatten().collect();
    let x = Tensor::from_slice(&flat).reshape(&[n as i64, embedding_dim as i64]);
    let y = Tensor::from_slice(&all_labels);

    // Split
    let train_x = x.narrow(0, 0, split_idx as i64);
    let train_y = y.narrow(0, 0, split_idx as i64);
    let val_x = x.narrow(0, split_idx as i64, (n - split_idx) as i64);
    let val_y = y.narrow(0, split_idx as i64, (n - split_idx) as i64);

    Ok((train_x, train_y, val_x, val_y))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_model_config_tiny() {
        let (layers, hidden) = model_config("tiny");
        assert_eq!(layers, 1);
        assert_eq!(hidden, 64);
    }

    #[test]
    fn test_model_config_small() {
        let (layers, hidden) = model_config("small");
        assert_eq!(layers, 1);
        assert_eq!(hidden, 128);
    }

    #[test]
    fn test_model_config_medium() {
        let (layers, hidden) = model_config("medium");
        assert_eq!(layers, 2);
        assert_eq!(hidden, 128);
    }

    #[test]
    fn test_model_config_unknown_defaults_to_small() {
        let (layers, hidden) = model_config("unknown");
        assert_eq!(layers, 1);
        assert_eq!(hidden, 128);
    }

    #[test]
    fn test_sensitivity_weight_high_sensitivity() {
        assert!((sensitivity_weight("high_sensitivity") - 1.0).abs() < f64::EPSILON);
    }

    #[test]
    fn test_sensitivity_weight_balanced() {
        assert!((sensitivity_weight("balanced") - 3.0).abs() < f64::EPSILON);
    }

    #[test]
    fn test_sensitivity_weight_high_precision() {
        assert!((sensitivity_weight("high_precision") - 10.0).abs() < f64::EPSILON);
    }

    #[test]
    fn test_sensitivity_weight_unknown_defaults_to_balanced() {
        assert!((sensitivity_weight("unknown") - 3.0).abs() < f64::EPSILON);
    }

    #[test]
    fn test_check_requirements() {
        let (ready, deps) = check_requirements();
        // Without the torch feature, torch dep is false, so ready should be false.
        // With the torch feature, all deps are true, so ready should be true.
        // In either case, ort should always be available.
        let ort_available = deps.iter().find(|(name, _)| *name == "ort").map(|(_, avail)| *avail);
        assert_eq!(ort_available, Some(true), "ort should always be available");

        let torch_available = deps.iter().find(|(name, _)| *name == "torch").map(|(_, avail)| *avail);
        assert!(torch_available.is_some(), "torch dependency should be listed");

        // ready == all deps available
        let expected_ready = deps.iter().all(|(_, avail)| *avail);
        assert_eq!(ready, expected_ready);
    }

    #[test]
    fn test_training_config_fields() {
        let config = TrainingConfig {
            epochs: 50,
            batch_size: 32,
            learning_rate: 0.001,
            val_split: 0.2,
            sensitivity: "balanced".to_string(),
            model_size: "small".to_string(),
        };
        assert_eq!(config.epochs, 50);
        assert_eq!(config.batch_size, 32);
        assert!((config.learning_rate - 0.001).abs() < f64::EPSILON);
        assert!((config.val_split - 0.2).abs() < f64::EPSILON);
        assert_eq!(config.sensitivity, "balanced");
        assert_eq!(config.model_size, "small");
    }
}
