/// Wake word projects and samples API routes.
///
/// Ported from `alfred-wake-word/backend/app/api/samples.py`.
use axum::extract::{Multipart, Path, Query, State};
use axum::routing::{delete, get};
use axum::{Json, Router};
use uuid::Uuid;

use crate::db::wakeword_models::{
    CreateWakeWord, Sample, UpdateWakeWord, WakeWord, WakeWordResponse,
};
use crate::AppState;
use alfred_web::error::AppError;

/// Validate that a filename is safe (no path traversal or shell-unsafe characters).
fn validate_filename(filename: &str) -> Result<(), AppError> {
    if filename.is_empty()
        || filename.contains("..")
        || filename.contains('/')
        || filename.contains('\\')
        || filename.starts_with('.')
        || filename.contains('\0')
        || filename.contains(':')
        || filename.contains('<')
        || filename.contains('>')
        || filename.contains('"')
        || filename.contains('|')
        || filename.contains('?')
        || filename.contains('*')
    {
        return Err(AppError::bad_request("Invalid filename"));
    }
    Ok(())
}

/// Sanitize a filename for safe inclusion in HTTP Content-Disposition header.
/// Replaces characters that could cause header injection.
fn sanitize_filename_for_header(name: &str) -> String {
    name.replace(['\\', '"'], "_")
        .replace(['\r', '\n'], "")
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/projects", get(list_projects).post(create_project))
        .route(
            "/projects/{project_id}",
            get(get_project).patch(update_project).delete(delete_project),
        )
        .route(
            "/projects/{project_id}/samples",
            get(list_samples).post(upload_sample),
        )
        .route("/samples/{sample_id}/audio", get(get_sample_audio))
        .route("/samples/{sample_id}/validate", get(validate_sample))
        .route("/samples/{sample_id}", delete(delete_sample))
}

async fn list_projects(
    State(state): State<AppState>,
) -> Result<Json<Vec<WakeWordResponse>>, AppError> {
    let projects: Vec<WakeWord> =
        sqlx::query_as("SELECT * FROM wake_words ORDER BY created_at DESC")
            .fetch_all(&state.db)
            .await
            .map_err(AppError::from_internal)?;

    // Single query for all sample counts (O(1) instead of O(N))
    let counts: Vec<(i64, i64, i64)> = sqlx::query_as(
        "SELECT wake_word_id,
                COALESCE(SUM(CASE WHEN sample_type = 'positive' THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN sample_type = 'negative' THEN 1 ELSE 0 END), 0)
         FROM samples GROUP BY wake_word_id"
    )
    .fetch_all(&state.db)
    .await
    .map_err(AppError::from_internal)?;

    let count_map: std::collections::HashMap<i64, (i64, i64)> = counts
        .into_iter()
        .map(|(id, pos, neg)| (id, (pos, neg)))
        .collect();

    let responses = projects
        .into_iter()
        .map(|p| {
            let &(positive, negative) = count_map.get(&p.id).unwrap_or(&(0, 0));
            WakeWordResponse {
                id: p.id,
                name: p.name,
                description: p.description,
                created_at: p.created_at,
                updated_at: p.updated_at,
                sample_count: positive + negative,
                positive_count: positive,
                negative_count: negative,
            }
        })
        .collect();

    Ok(Json(responses))
}

async fn create_project(
    State(state): State<AppState>,
    Json(input): Json<CreateWakeWord>,
) -> Result<Json<WakeWordResponse>, AppError> {
    sqlx::query("INSERT INTO wake_words (name, description) VALUES (?, ?)")
        .bind(&input.name)
        .bind(&input.description)
        .execute(&state.db)
        .await
        .map_err(AppError::from_internal)?;

    let project: WakeWord =
        sqlx::query_as("SELECT * FROM wake_words WHERE name = ? ORDER BY id DESC LIMIT 1")
            .bind(&input.name)
            .fetch_one(&state.db)
            .await
            .map_err(AppError::from_internal)?;

    Ok(Json(WakeWordResponse {
        id: project.id,
        name: project.name,
        description: project.description,
        created_at: project.created_at,
        updated_at: project.updated_at,
        sample_count: 0,
        positive_count: 0,
        negative_count: 0,
    }))
}

async fn get_project(
    State(state): State<AppState>,
    Path(project_id): Path<i64>,
) -> Result<Json<serde_json::Value>, AppError> {
    let project: WakeWord =
        sqlx::query_as("SELECT * FROM wake_words WHERE id = ?")
            .bind(project_id)
            .fetch_optional(&state.db)
            .await
            .map_err(AppError::from_internal)?
            .ok_or_else(|| AppError::not_found(format!("Project {project_id} not found")))?;

    let samples: Vec<Sample> =
        sqlx::query_as("SELECT * FROM samples WHERE wake_word_id = ? ORDER BY created_at DESC LIMIT 1000")
            .bind(project_id)
            .fetch_all(&state.db)
            .await
            .map_err(AppError::from_internal)?;

    Ok(Json(serde_json::json!({
        "id": project.id,
        "name": project.name,
        "description": project.description,
        "created_at": project.created_at,
        "updated_at": project.updated_at,
        "sample_count": samples.len(),
        "samples": samples,
    })))
}

async fn update_project(
    State(state): State<AppState>,
    Path(project_id): Path<i64>,
    Json(input): Json<UpdateWakeWord>,
) -> Result<Json<WakeWord>, AppError> {
    if let Some(ref name) = input.name {
        sqlx::query("UPDATE wake_words SET name = ?, updated_at = datetime('now') WHERE id = ?")
            .bind(name)
            .bind(project_id)
            .execute(&state.db)
            .await
            .map_err(AppError::from_internal)?;
    }
    if let Some(ref desc) = input.description {
        sqlx::query(
            "UPDATE wake_words SET description = ?, updated_at = datetime('now') WHERE id = ?",
        )
        .bind(desc)
        .bind(project_id)
        .execute(&state.db)
        .await
        .map_err(AppError::from_internal)?;
    }

    let project: WakeWord = sqlx::query_as("SELECT * FROM wake_words WHERE id = ?")
        .bind(project_id)
        .fetch_one(&state.db)
        .await
        .map_err(AppError::from_internal)?;

    Ok(Json(project))
}

async fn delete_project(
    State(state): State<AppState>,
    Path(project_id): Path<i64>,
) -> Result<axum::http::StatusCode, AppError> {
    // Delete sample files
    let samples_dir = state.data_dir.join("samples").join(project_id.to_string());
    if samples_dir.exists() {
        let _ = std::fs::remove_dir_all(&samples_dir);
    }

    sqlx::query("DELETE FROM wake_words WHERE id = ?")
        .bind(project_id)
        .execute(&state.db)
        .await
        .map_err(AppError::from_internal)?;

    Ok(axum::http::StatusCode::NO_CONTENT)
}

#[derive(serde::Deserialize)]
struct SampleQuery {
    sample_type: Option<String>,
}

async fn list_samples(
    State(state): State<AppState>,
    Path(project_id): Path<i64>,
    Query(params): Query<SampleQuery>,
) -> Result<Json<Vec<Sample>>, AppError> {
    let samples: Vec<Sample> = if let Some(ref st) = params.sample_type {
        sqlx::query_as(
            "SELECT * FROM samples WHERE wake_word_id = ? AND sample_type = ? ORDER BY created_at DESC"
        )
        .bind(project_id)
        .bind(st)
        .fetch_all(&state.db)
        .await
        .map_err(AppError::from_internal)?
    } else {
        sqlx::query_as(
            "SELECT * FROM samples WHERE wake_word_id = ? ORDER BY created_at DESC"
        )
        .bind(project_id)
        .fetch_all(&state.db)
        .await
        .map_err(AppError::from_internal)?
    };

    Ok(Json(samples))
}

async fn upload_sample(
    State(state): State<AppState>,
    Path(project_id): Path<i64>,
    Query(params): Query<SampleQuery>,
    mut multipart: Multipart,
) -> Result<Json<Sample>, AppError> {
    let sample_type = params.sample_type.as_deref().unwrap_or("positive");
    if sample_type != "positive" && sample_type != "negative" {
        return Err(AppError::bad_request(format!(
            "Invalid sample_type '{sample_type}', must be 'positive' or 'negative'"
        )));
    }

    let field = multipart
        .next_field()
        .await
        .map_err(|e| AppError::bad_request(e.to_string()))?
        .ok_or_else(|| AppError::bad_request("No file uploaded"))?;

    let data = field
        .bytes()
        .await
        .map_err(|e| AppError::bad_request(e.to_string()))?;

    // Save file
    let samples_dir = state
        .data_dir
        .join("samples")
        .join(project_id.to_string());
    std::fs::create_dir_all(&samples_dir)
        .map_err(AppError::from_internal)?;

    let filename = format!("{}_{}.wav", sample_type, Uuid::new_v4());
    let file_path = samples_dir.join(&filename);
    std::fs::write(&file_path, &data).map_err(AppError::from_internal)?;

    // Validate
    let validation = crate::wakeword::core::audio::validate_wav(&file_path, &state.wakeword_config);

    // Create sample record; clean up file if DB insert fails
    if let Err(e) = sqlx::query(
        "INSERT INTO samples (wake_word_id, filename, sample_type, duration_ms, sample_rate, is_valid, quality_notes)
         VALUES (?, ?, ?, ?, ?, ?, ?)"
    )
    .bind(project_id)
    .bind(&filename)
    .bind(sample_type)
    .bind(validation.duration_ms)
    .bind(validation.sample_rate)
    .bind(validation.is_valid)
    .bind(if validation.notes.is_empty() { None } else { Some(validation.notes.join("; ")) })
    .execute(&state.db)
    .await
    {
        if let Err(remove_err) = std::fs::remove_file(&file_path) {
            tracing::warn!(
                path = %file_path.display(),
                error = %remove_err,
                "Failed to clean up sample file after DB insert failure"
            );
        }
        return Err(AppError::from_internal(e));
    }

    let sample: Sample = sqlx::query_as(
        "SELECT * FROM samples WHERE wake_word_id = ? AND filename = ?",
    )
    .bind(project_id)
    .bind(&filename)
    .fetch_one(&state.db)
    .await
    .map_err(AppError::from_internal)?;

    Ok(Json(sample))
}

async fn get_sample_audio(
    State(state): State<AppState>,
    Path(sample_id): Path<i64>,
) -> Result<axum::response::Response, AppError> {
    let sample: Sample = sqlx::query_as("SELECT * FROM samples WHERE id = ?")
        .bind(sample_id)
        .fetch_optional(&state.db)
        .await
        .map_err(AppError::from_internal)?
        .ok_or_else(|| AppError::not_found(format!("Sample {sample_id} not found")))?;

    validate_filename(&sample.filename)?;

    let file_path = state
        .data_dir
        .join("samples")
        .join(sample.wake_word_id.to_string())
        .join(&sample.filename);

    let data =
        std::fs::read(&file_path).map_err(AppError::from_internal)?;

    axum::response::Response::builder()
        .header("Content-Type", "audio/wav")
        .header(
            "Content-Disposition",
            format!("attachment; filename=\"{}\"", sanitize_filename_for_header(&sample.filename)),
        )
        .body(axum::body::Body::from(data))
        .map_err(|e| AppError::internal(format!("Failed to build response: {e}")))
}

async fn validate_sample(
    State(state): State<AppState>,
    Path(sample_id): Path<i64>,
) -> Result<Json<crate::db::wakeword_models::AudioValidation>, AppError> {
    let sample: Sample = sqlx::query_as("SELECT * FROM samples WHERE id = ?")
        .bind(sample_id)
        .fetch_optional(&state.db)
        .await
        .map_err(AppError::from_internal)?
        .ok_or_else(|| AppError::not_found(format!("Sample {sample_id} not found")))?;

    validate_filename(&sample.filename)?;

    let file_path = state
        .data_dir
        .join("samples")
        .join(sample.wake_word_id.to_string())
        .join(&sample.filename);

    let validation = crate::wakeword::core::audio::validate_wav(&file_path, &state.wakeword_config);

    // Update DB
    sqlx::query("UPDATE samples SET is_valid = ?, quality_notes = ? WHERE id = ?")
        .bind(validation.is_valid)
        .bind(if validation.notes.is_empty() { None } else { Some(validation.notes.join("; ")) })
        .bind(sample_id)
        .execute(&state.db)
        .await
        .map_err(AppError::from_internal)?;

    Ok(Json(validation))
}

async fn delete_sample(
    State(state): State<AppState>,
    Path(sample_id): Path<i64>,
) -> Result<axum::http::StatusCode, AppError> {
    let sample: Sample = sqlx::query_as("SELECT * FROM samples WHERE id = ?")
        .bind(sample_id)
        .fetch_optional(&state.db)
        .await
        .map_err(AppError::from_internal)?
        .ok_or_else(|| AppError::not_found(format!("Sample {sample_id} not found")))?;

    validate_filename(&sample.filename)?;

    let file_path = state
        .data_dir
        .join("samples")
        .join(sample.wake_word_id.to_string())
        .join(&sample.filename);

    let _ = std::fs::remove_file(&file_path);

    sqlx::query("DELETE FROM samples WHERE id = ?")
        .bind(sample_id)
        .execute(&state.db)
        .await
        .map_err(AppError::from_internal)?;

    Ok(axum::http::StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_routes_compile() {
        // Smoke test: verify that the routes() function and module types
        // are accessible and the router can be constructed.
        let _router = routes();
        // Also verify key types are reachable.
        let _ = std::any::type_name::<SampleQuery>();
    }

    #[test]
    fn test_validate_filename_safe() {
        assert!(validate_filename("positive_abc123.wav").is_ok());
        assert!(validate_filename("negative_def456.wav").is_ok());
        assert!(validate_filename("sample.wav").is_ok());
    }

    #[test]
    fn test_validate_filename_rejects_path_traversal() {
        assert!(validate_filename("../../../etc/passwd").is_err());
        assert!(validate_filename("..").is_err());
        assert!(validate_filename("foo/../bar").is_err());
    }

    #[test]
    fn test_validate_filename_rejects_slashes() {
        assert!(validate_filename("path/to/file.wav").is_err());
        assert!(validate_filename("path\\to\\file.wav").is_err());
    }

    #[test]
    fn test_validate_filename_rejects_dot_prefix() {
        assert!(validate_filename(".hidden").is_err());
        assert!(validate_filename(".env").is_err());
    }

    #[test]
    fn test_validate_filename_rejects_empty() {
        assert!(validate_filename("").is_err());
    }

    #[test]
    fn test_validate_filename_rejects_nul_and_special_chars() {
        assert!(validate_filename("file\0name.wav").is_err());
        assert!(validate_filename("file:name.wav").is_err());
        assert!(validate_filename("file<name.wav").is_err());
        assert!(validate_filename("file>name.wav").is_err());
        assert!(validate_filename("file\"name.wav").is_err());
        assert!(validate_filename("file|name.wav").is_err());
        assert!(validate_filename("file?name.wav").is_err());
        assert!(validate_filename("file*name.wav").is_err());
    }

    #[test]
    fn test_sanitize_filename_for_header_safe_input() {
        assert_eq!(sanitize_filename_for_header("sample.wav"), "sample.wav");
        assert_eq!(sanitize_filename_for_header("positive_abc.wav"), "positive_abc.wav");
    }

    #[test]
    fn test_sanitize_filename_for_header_removes_quotes() {
        assert_eq!(sanitize_filename_for_header("file\"name.wav"), "file_name.wav");
    }

    #[test]
    fn test_sanitize_filename_for_header_removes_backslash() {
        assert_eq!(sanitize_filename_for_header("file\\name.wav"), "file_name.wav");
    }

    #[test]
    fn test_sanitize_filename_for_header_removes_newlines() {
        assert_eq!(
            sanitize_filename_for_header("file\r\nname.wav"),
            "filename.wav"
        );
        assert_eq!(sanitize_filename_for_header("file\nname.wav"), "filename.wav");
        assert_eq!(sanitize_filename_for_header("file\rname.wav"), "filename.wav");
    }

    #[test]
    fn test_sanitize_filename_for_header_injection_attempt() {
        // Attempt to inject a second header value
        let malicious = "file.wav\r\nX-Injected: true";
        let sanitized = sanitize_filename_for_header(malicious);
        assert!(!sanitized.contains('\r'));
        assert!(!sanitized.contains('\n'));
        assert_eq!(sanitized, "file.wavX-Injected: true");
    }
}
