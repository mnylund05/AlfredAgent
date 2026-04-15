/// AI assistant API routes.
use axum::extract::State;
use axum::routing::post;
use axum::{Json, Router};

use crate::AppState;
use alfred_web::error::AppError;

pub fn routes() -> Router<AppState> {
    Router::new().route("/chat", post(chat))
}

#[derive(serde::Deserialize)]
struct ChatRequest {
    message: String,
    #[serde(default)]
    history: Vec<alfred_common::ollama::ChatMessage>,
}

async fn chat(
    State(state): State<AppState>,
    Json(input): Json<ChatRequest>,
) -> Result<Json<serde_json::Value>, AppError> {
    let response =
        crate::deploy::core::assistant::chat(&state.ollama, &input.message, &input.history)
            .await
            .map_err(AppError::from_internal)?;

    Ok(Json(serde_json::json!({"response": response})))
}
