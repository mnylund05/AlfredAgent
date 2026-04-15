/// Backup API routes.
use axum::extract::{Path, State};
use axum::routing::{get, post};
use axum::{Json, Router};
use uuid::Uuid;

use crate::db::deploy_models::{Backup, CreateBackup};
use crate::AppState;
use alfred_web::error::AppError;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/", get(list_backups).post(create_backup))
        .route("/stats", get(backup_stats))
        .route("/{backup_id}", get(get_backup))
        .route("/{backup_id}/restore", post(restore_backup))
}

async fn list_backups(State(state): State<AppState>) -> Result<Json<Vec<Backup>>, AppError> {
    let backups: Vec<Backup> = sqlx::query_as("SELECT * FROM backups ORDER BY created_at DESC")
        .fetch_all(&state.db)
        .await
        .map_err(AppError::from_internal)?;
    Ok(Json(backups))
}

async fn backup_stats(
    State(state): State<AppState>,
) -> Result<Json<serde_json::Value>, AppError> {
    let total: (i64,) = sqlx::query_as("SELECT COUNT(*) FROM backups")
        .fetch_one(&state.db)
        .await
        .map_err(AppError::from_internal)?;

    let completed: (i64,) =
        sqlx::query_as("SELECT COUNT(*) FROM backups WHERE status = 'completed'")
            .fetch_one(&state.db)
            .await
            .map_err(AppError::from_internal)?;

    Ok(Json(serde_json::json!({
        "total": total.0,
        "completed": completed.0,
    })))
}

async fn get_backup(
    State(state): State<AppState>,
    Path(backup_id): Path<String>,
) -> Result<Json<Backup>, AppError> {
    let backup: Backup = sqlx::query_as("SELECT * FROM backups WHERE id = ?")
        .bind(&backup_id)
        .fetch_optional(&state.db)
        .await
        .map_err(AppError::from_internal)?
        .ok_or_else(|| AppError::not_found("Backup not found"))?;
    Ok(Json(backup))
}

async fn create_backup(
    State(state): State<AppState>,
    Json(input): Json<CreateBackup>,
) -> Result<Json<Backup>, AppError> {
    let id = Uuid::new_v4().to_string();
    let source_nodes = input
        .source_nodes
        .as_ref()
        .map(serde_json::to_string)
        .transpose()
        .map_err(|e| AppError::internal(format!("Failed to serialize source_nodes: {e}")))?;
    let source_stacks = input
        .source_stacks
        .as_ref()
        .map(serde_json::to_string)
        .transpose()
        .map_err(|e| AppError::internal(format!("Failed to serialize source_stacks: {e}")))?;

    sqlx::query(
        "INSERT INTO backups (id, name, description, backup_type, includes_configs, includes_database,
         includes_volumes, includes_secrets, source_nodes, source_stacks)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)"
    )
    .bind(&id)
    .bind(&input.name)
    .bind(&input.description)
    .bind(&input.backup_type)
    .bind(input.includes_configs)
    .bind(input.includes_database)
    .bind(input.includes_volumes)
    .bind(input.includes_secrets)
    .bind(&source_nodes)
    .bind(&source_stacks)
    .execute(&state.db)
    .await
    .map_err(AppError::from_internal)?;

    let backup: Backup = sqlx::query_as("SELECT * FROM backups WHERE id = ?")
        .bind(&id)
        .fetch_one(&state.db)
        .await
        .map_err(AppError::from_internal)?;

    Ok(Json(backup))
}

async fn restore_backup(
    State(state): State<AppState>,
    Path(backup_id): Path<String>,
) -> Result<Json<serde_json::Value>, AppError> {
    // Look up the backup record
    let backup: Backup = sqlx::query_as("SELECT * FROM backups WHERE id = ?")
        .bind(&backup_id)
        .fetch_optional(&state.db)
        .await
        .map_err(AppError::from_internal)?
        .ok_or_else(|| AppError::not_found("Backup not found"))?;

    if backup.status != "completed" {
        return Err(AppError::bad_request(format!(
            "Cannot restore backup with status '{}', expected 'completed'",
            backup.status
        )));
    }

    // Use the BackupManager from deploy::core::backup for the actual restore
    let backup_manager = crate::deploy::core::backup::BackupManager::new(
        state.db.clone(),
        state.ssh.clone(),
    );

    match backup_manager
        .restore_backup(&backup_id, backup.includes_database, backup.includes_configs)
        .await
    {
        Ok(()) => {
            // Update restored timestamp
            let _ = sqlx::query(
                "UPDATE backups SET restored_at = datetime('now'), status = 'restored' WHERE id = ?"
            )
            .bind(&backup_id)
            .execute(&state.db)
            .await;

            Ok(Json(serde_json::json!({
                "status": "restored",
                "backup_id": backup_id,
            })))
        }
        Err(e) => {
            // Record the error
            let _ = sqlx::query("UPDATE backups SET error_message = ? WHERE id = ?")
                .bind(e.to_string())
                .bind(&backup_id)
                .execute(&state.db)
                .await;

            Err(AppError::internal(format!("Backup restoration failed: {e}")))
        }
    }
}
