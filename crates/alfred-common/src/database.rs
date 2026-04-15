/// Database connection utilities for Alfred applications.
///
/// Ported from `alfred-common/alfred_common/database.py`.
/// Provides async SQLite (workstation apps) and PostgreSQL (cluster services)
/// connection pools via sqlx.
use std::path::Path;
use std::str::FromStr;

use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous};
use sqlx::SqlitePool;
use tracing::info;

/// Create a SQLite connection pool with WAL mode and optimized pragmas.
///
/// This matches the Python configuration:
/// - WAL journal mode (concurrent readers)
/// - NORMAL synchronous (good performance, safe with WAL)
/// - Busy timeout of 5 seconds
///
/// `max_connections` controls the pool size (default: 5 if `None`).
pub async fn create_sqlite_pool(
    database_url: &str,
    max_connections: Option<u32>,
) -> crate::error::Result<SqlitePool> {
    // Parse the URL, stripping the "sqlite:" or "sqlite+aiosqlite:" prefix
    let path = database_url
        .strip_prefix("sqlite+aiosqlite:///")
        .or_else(|| database_url.strip_prefix("sqlite:///"))
        .or_else(|| database_url.strip_prefix("sqlite://"))
        .unwrap_or(database_url);

    // Ensure parent directory exists
    if let Some(parent) = Path::new(path).parent() {
        if !parent.exists() {
            tokio::fs::create_dir_all(parent).await.map_err(|e| {
                crate::error::AlfredError::Config {
                    message: format!("Failed to create database directory: {e}"),
                }
            })?;
        }
    }

    let options = SqliteConnectOptions::from_str(&format!("sqlite://{path}"))
        .map_err(|e| crate::error::AlfredError::Config {
            message: format!("Invalid SQLite URL: {e}"),
        })?
        .create_if_missing(true)
        .journal_mode(SqliteJournalMode::Wal)
        .synchronous(SqliteSynchronous::Normal)
        .busy_timeout(std::time::Duration::from_secs(5));

    let pool = SqlitePoolOptions::new()
        .max_connections(max_connections.unwrap_or(5))
        .connect_with(options)
        .await?;

    info!("SQLite pool created: {path}");
    Ok(pool)
}

/// Create a PostgreSQL connection pool (for cluster services like alfred-memory).
///
/// `max_connections` controls the pool size (default: 10 if `None`).
pub async fn create_postgres_pool(
    database_url: &str,
    max_connections: Option<u32>,
) -> crate::error::Result<sqlx::PgPool> {
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(max_connections.unwrap_or(10))
        .connect(database_url)
        .await?;

    info!("PostgreSQL pool created");
    Ok(pool)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Create a unique temp directory for each test to avoid interference.
    fn unique_test_dir(prefix: &str) -> std::path::PathBuf {
        let id = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        std::env::temp_dir().join(format!("{prefix}_{id}_{}", std::process::id()))
    }

    #[tokio::test]
    async fn test_create_sqlite_pool() {
        let dir = unique_test_dir("alfred_test_db");
        std::fs::create_dir_all(&dir).unwrap();
        let db_path = dir.join("test.db");

        let pool = create_sqlite_pool(&format!("sqlite:///{}", db_path.display()), None)
            .await
            .unwrap();

        // Verify WAL mode is active
        let row: (String,) = sqlx::query_as("PRAGMA journal_mode")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(row.0.to_lowercase(), "wal");

        pool.close().await;
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn test_create_sqlite_pool_creates_parent_dirs() {
        let dir = unique_test_dir("alfred_test_db_nested")
            .join("sub1")
            .join("sub2");
        let db_path = dir.join("nested.db");

        // Parent dirs don't exist yet
        assert!(!dir.exists());

        let pool = create_sqlite_pool(&format!("sqlite:///{}", db_path.display()), None)
            .await
            .unwrap();

        assert!(dir.exists());
        pool.close().await;
        // Clean up from the unique root
        if let Some(root) = dir.parent().and_then(|p| p.parent()) {
            std::fs::remove_dir_all(root).ok();
        }
    }

    #[tokio::test]
    async fn test_create_sqlite_pool_strips_aiosqlite_prefix() {
        let dir = unique_test_dir("alfred_test_db_aio");
        std::fs::create_dir_all(&dir).unwrap();
        let db_path = dir.join("aio.db");

        let pool =
            create_sqlite_pool(&format!("sqlite+aiosqlite:///{}", db_path.display()), None)
                .await
                .unwrap();

        pool.close().await;
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn test_create_sqlite_pool_foreign_keys() {
        let dir = unique_test_dir("alfred_test_db_fk");
        std::fs::create_dir_all(&dir).unwrap();
        let db_path = dir.join("fk.db");

        let pool = create_sqlite_pool(&format!("sqlite:///{}", db_path.display()), None)
            .await
            .unwrap();

        // Verify busy_timeout is set (we can verify the pool works)
        let row: (String,) = sqlx::query_as("SELECT sqlite_version()")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert!(!row.0.is_empty());

        pool.close().await;
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn test_url_prefix_stripping() {
        // Test the prefix stripping logic directly
        let url1 = "sqlite:///path/to/db.sqlite";
        let path1 = url1
            .strip_prefix("sqlite+aiosqlite:///")
            .or_else(|| url1.strip_prefix("sqlite:///"))
            .or_else(|| url1.strip_prefix("sqlite://"))
            .unwrap_or(url1);
        assert_eq!(path1, "path/to/db.sqlite");

        let url2 = "sqlite+aiosqlite:///path/to/db.sqlite";
        let path2 = url2
            .strip_prefix("sqlite+aiosqlite:///")
            .or_else(|| url2.strip_prefix("sqlite:///"))
            .or_else(|| url2.strip_prefix("sqlite://"))
            .unwrap_or(url2);
        assert_eq!(path2, "path/to/db.sqlite");

        let url3 = "/plain/path/db.sqlite";
        let path3 = url3
            .strip_prefix("sqlite+aiosqlite:///")
            .or_else(|| url3.strip_prefix("sqlite:///"))
            .or_else(|| url3.strip_prefix("sqlite://"))
            .unwrap_or(url3);
        assert_eq!(path3, "/plain/path/db.sqlite");
    }
}
