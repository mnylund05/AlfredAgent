/// Synthetic sample generation API routes.
use axum::extract::{Path, State};
use axum::routing::{get, post};
use axum::{Json, Router};
use tracing::{error, info};

use crate::AppState;
use alfred_web::error::AppError;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/projects/{project_id}/generate", post(start_generation))
        .route(
            "/projects/{project_id}/generate/status",
            get(generation_status),
        )
        .route("/tts/status", get(tts_status))
}

async fn start_generation(
    State(state): State<AppState>,
    Path(project_id): Path<i64>,
    Json(input): Json<crate::db::wakeword_models::GenerateRequest>,
) -> Result<Json<serde_json::Value>, AppError> {
    // Validate TTS availability
    if !state.tts.is_available().await {
        return Err(AppError::bad_request(
            "TTS service is not available. Ensure Piper TTS is running.",
        ));
    }

    // Build generation config from request
    let config = crate::wakeword::core::synthetic::SynthGenConfig {
        target_positive_count: input.target_positive as usize,
        target_negative_count: input.target_negative as usize,
        speaker_ids: input.speaker_ids.unwrap_or_else(|| vec![0, 1]),
        length_scales: input.length_scales.unwrap_or_else(|| vec![0.85, 0.9, 0.95, 1.0, 1.05, 1.1, 1.15]),
        output_dir: state.data_dir.join(format!("projects/{project_id}/synthetic")),
    };

    // Look up wake word name for this project
    let wake_word: Option<(String,)> = sqlx::query_as(
        "SELECT name FROM wake_words WHERE id = ?"
    )
    .bind(project_id)
    .fetch_optional(&state.db)
    .await
    .map_err(AppError::from_internal)?;

    let wake_word = wake_word
        .map(|w| w.0)
        .unwrap_or_else(|| "hey alfred".to_string());

    // Spawn background generation task
    let tts = state.tts.clone();
    let db = state.db.clone();
    tokio::spawn(async move {
        info!(project_id, wake_word = %wake_word, "Starting background generation");

        let (progress_tx, mut progress_rx) = tokio::sync::mpsc::channel::<crate::wakeword::core::synthetic::GenerationProgress>(64);

        // Log progress in background
        let db_clone = db.clone();
        let progress_logger = tokio::spawn(async move {
            while let Some(progress) = progress_rx.recv().await {
                // Update project generation status in DB
                let _ = sqlx::query(
                    "UPDATE wake_words SET generation_status = ? WHERE id = ?",
                )
                .bind(&progress.message)
                .bind(project_id)
                .execute(&db_clone)
                .await;
            }
        });

        match crate::wakeword::core::synthetic::generate(
            &wake_word,
            &config,
            &tts,
            Some(progress_tx),
        ).await {
            Ok(result) => {
                info!(
                    project_id,
                    positive = result.positive_count,
                    negative = result.negative_count,
                    "Generation complete"
                );
                let _ = sqlx::query(
                    "UPDATE wake_words SET generation_status = 'completed' WHERE id = ?",
                )
                .bind(project_id)
                .execute(&db)
                .await;
            }
            Err(e) => {
                error!(project_id, error = %e, "Generation failed");
                let _ = sqlx::query(
                    "UPDATE wake_words SET generation_status = ? WHERE id = ?",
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

async fn generation_status(
    State(state): State<AppState>,
    Path(project_id): Path<i64>,
) -> Result<Json<serde_json::Value>, AppError> {
    let status: Option<(Option<String>,)> = sqlx::query_as(
        "SELECT generation_status FROM wake_words WHERE id = ?"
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

async fn tts_status(State(state): State<AppState>) -> Json<serde_json::Value> {
    let available = state.tts.is_available().await;
    Json(serde_json::json!({
        "available": available,
    }))
}
