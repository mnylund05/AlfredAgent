/// Model library API routes.
use axum::extract::{Path, State};
use axum::routing::get;
use axum::{Json, Router};

use crate::db::wakeword_models::TrainedModel;
use crate::AppState;
use alfred_web::error::AppError;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/models", get(list_models))
        .route("/models/{model_id}", get(get_model))
        .route("/library/stats", get(library_stats))
}

async fn list_models(State(state): State<AppState>) -> Result<Json<Vec<TrainedModel>>, AppError> {
    let models: Vec<TrainedModel> =
        sqlx::query_as("SELECT * FROM trained_models ORDER BY created_at DESC")
            .fetch_all(&state.db)
            .await
            .map_err(AppError::from_internal)?;
    Ok(Json(models))
}

async fn get_model(
    State(state): State<AppState>,
    Path(model_id): Path<i64>,
) -> Result<Json<TrainedModel>, AppError> {
    let model: TrainedModel = sqlx::query_as("SELECT * FROM trained_models WHERE id = ?")
        .bind(model_id)
        .fetch_optional(&state.db)
        .await
        .map_err(AppError::from_internal)?
        .ok_or_else(|| AppError::not_found("Model not found"))?;
    Ok(Json(model))
}

async fn library_stats(
    State(state): State<AppState>,
) -> Result<Json<serde_json::Value>, AppError> {
    let total: (i64,) = sqlx::query_as("SELECT COUNT(*) FROM trained_models")
        .fetch_one(&state.db)
        .await
        .map_err(AppError::from_internal)?;

    let total_size: (i64,) =
        sqlx::query_as("SELECT COALESCE(SUM(file_size_bytes), 0) FROM trained_models")
            .fetch_one(&state.db)
            .await
            .map_err(AppError::from_internal)?;

    Ok(Json(serde_json::json!({
        "total_models": total.0,
        "total_size_bytes": total_size.0,
    })))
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
