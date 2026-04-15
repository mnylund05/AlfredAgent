/// Training API routes.
use axum::extract::{Path, State};
use axum::routing::{get, post};
use axum::{Json, Router};
use tracing::{error, info};

use crate::AppState;
use alfred_web::error::AppError;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/projects/{project_id}/train", post(start_training))
        .route(
            "/projects/{project_id}/training-status",
            get(training_status),
        )
        .route("/training/requirements", get(training_requirements))
}

async fn start_training(
    State(state): State<AppState>,
    Path(project_id): Path<i64>,
    Json(input): Json<crate::db::wakeword_models::TrainRequest>,
) -> Result<Json<serde_json::Value>, AppError> {
    // Check training requirements
    let (ready, _deps) = crate::wakeword::core::training::check_requirements();
    if !ready {
        return Err(AppError::bad_request(
            "Training dependencies not satisfied. Install libtorch and rebuild with --features torch.",
        ));
    }

    // Build TrainingConfig from request
    let config = crate::wakeword::core::training::TrainingConfig {
        epochs: input.epochs,
        batch_size: input.batch_size,
        learning_rate: input.learning_rate,
        val_split: input.val_split,
        sensitivity: input.sensitivity.clone(),
        model_size: input.model_size.clone(),
    };

    let embeddings_dir = state.data_dir.join(format!("projects/{project_id}/embeddings"));
    let output_dir = state.data_dir.join(format!("projects/{project_id}/models"));

    // Spawn background training task
    let db = state.db.clone();
    tokio::spawn(async move {
        info!(project_id, epochs = config.epochs, "Starting background training");

        let (progress_tx, mut progress_rx) = tokio::sync::mpsc::channel::<crate::wakeword::core::training::TrainingProgress>(64);

        // Log progress in background
        let db_clone = db.clone();
        let progress_logger = tokio::spawn(async move {
            while let Some(progress) = progress_rx.recv().await {
                let _ = sqlx::query(
                    "UPDATE wake_words SET training_status = ? WHERE id = ?",
                )
                .bind(&progress.message)
                .bind(project_id)
                .execute(&db_clone)
                .await;
            }
        });

        match crate::wakeword::core::training::train(
            &config,
            &embeddings_dir,
            &output_dir,
            Some(progress_tx),
        ).await {
            Ok(result) => {
                info!(
                    project_id,
                    accuracy = result.final_accuracy,
                    f1 = result.final_f1,
                    model_path = %result.model_path.display(),
                    "Training complete"
                );

                // Record the trained model in DB
                let onnx_path_str = match result.onnx_path.to_str() {
                    Some(p) => p.to_string(),
                    None => {
                        error!(project_id, path = %result.onnx_path.display(), "ONNX model path contains invalid UTF-8");
                        String::new()
                    }
                };
                let _ = sqlx::query(
                    "UPDATE wake_words SET training_status = 'completed', \
                     model_path = ?, model_accuracy = ? WHERE id = ?"
                )
                .bind(&onnx_path_str)
                .bind(result.final_accuracy)
                .bind(project_id)
                .execute(&db)
                .await;
            }
            Err(e) => {
                error!(project_id, error = %e, "Training failed");
                let _ = sqlx::query(
                    "UPDATE wake_words SET training_status = ? WHERE id = ?",
                )
                .bind(format!("failed: {e}"))
                .bind(project_id)
                .execute(&db)
                .await;
            }
        }

        let _ = progress_logger.await;
    });

    Ok(Json(serde_json::json!({
        "status": "started",
        "project_id": project_id,
    })))
}

async fn training_status(
    State(state): State<AppState>,
    Path(project_id): Path<i64>,
) -> Result<Json<serde_json::Value>, AppError> {
    let status: Option<(Option<String>,)> = sqlx::query_as(
        "SELECT training_status FROM wake_words WHERE id = ?"
    )
    .bind(project_id)
    .fetch_optional(&state.db)
    .await
    .map_err(AppError::from_internal)?;

    let status_msg = status
        .and_then(|s| s.0)
        .unwrap_or_else(|| "idle".to_string());

    Ok(Json(serde_json::json!({
        "status": status_msg,
        "project_id": project_id,
    })))
}

async fn training_requirements() -> Json<serde_json::Value> {
    let (ready, deps) = crate::wakeword::core::training::check_requirements();
    let dep_map: serde_json::Value = deps
        .into_iter()
        .map(|(name, avail)| (name.to_string(), serde_json::Value::Bool(avail)))
        .collect();

    Json(serde_json::json!({
        "ready": ready,
        "dependencies": dep_map,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_routes_compile() {
        // Smoke test: verify that the routes() function is accessible
        // and the router can be constructed.
        let _router = routes();
    }
}
