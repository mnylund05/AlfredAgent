//! Integration tests for PostgreSQL connection pool.
//!
//! These tests require a running PostgreSQL instance and are marked `#[ignore]`
//! so they only run when explicitly invoked:
//!
//!     ALFRED_MEMORY__POSTGRES_URL="postgres://user:pass@localhost/alfred_test" \
//!       cargo test -p alfred-common --test postgres_integration -- --ignored

use alfred_common::database::create_postgres_pool;

/// Get the PostgreSQL URL from the environment, falling back to a local default.
fn pg_url() -> String {
    std::env::var("ALFRED_MEMORY__POSTGRES_URL")
        .unwrap_or_else(|_| "postgres://alfred:alfred@localhost:5432/alfred_test".to_string())
}

#[tokio::test]
#[ignore] // requires a running PostgreSQL instance
async fn test_create_postgres_pool_success() {
    let url = pg_url();
    let pool = create_postgres_pool(&url, Some(2)).await;
    assert!(
        pool.is_ok(),
        "Should connect to PostgreSQL at {}: {:?}",
        url,
        pool.err()
    );
    let pool = pool.unwrap();

    // Verify the pool is functional by running a trivial query
    let row: (i32,) = sqlx::query_as("SELECT 1")
        .fetch_one(&pool)
        .await
        .expect("Simple query should succeed on a valid pool");
    assert_eq!(row.0, 1);

    pool.close().await;
}

#[tokio::test]
#[ignore] // verifies error handling with an unreachable PG instance
async fn test_create_postgres_pool_invalid_url() {
    // Use a definitely-unreachable URL
    let result = create_postgres_pool("postgres://nobody:wrong@192.0.2.1:5432/nonexistent", Some(1)).await;
    assert!(
        result.is_err(),
        "Connecting to an invalid PostgreSQL URL should fail"
    );
}

#[tokio::test]
#[ignore] // requires a running PostgreSQL instance
async fn test_postgres_pool_max_connections() {
    let url = pg_url();
    let pool = create_postgres_pool(&url, Some(3))
        .await
        .expect("Should connect to PostgreSQL");

    // Run concurrent queries to exercise the pool
    let mut handles = Vec::new();
    for i in 0..5 {
        let pool = pool.clone();
        handles.push(tokio::spawn(async move {
            let row: (i32,) = sqlx::query_as("SELECT $1::int4")
                .bind(i)
                .fetch_one(&pool)
                .await
                .expect("Concurrent query should succeed");
            row.0
        }));
    }

    let mut results = Vec::new();
    for handle in handles {
        results.push(handle.await.expect("task should not panic"));
    }
    results.sort();
    assert_eq!(results, vec![0, 1, 2, 3, 4]);

    pool.close().await;
}

#[tokio::test]
#[ignore] // requires a running PostgreSQL instance
async fn test_postgres_pool_version_query() {
    let url = pg_url();
    let pool = create_postgres_pool(&url, Some(1))
        .await
        .expect("Should connect to PostgreSQL");

    let row: (String,) = sqlx::query_as("SELECT version()")
        .fetch_one(&pool)
        .await
        .expect("version() query should succeed");
    assert!(
        row.0.contains("PostgreSQL"),
        "version() should mention PostgreSQL, got: {}",
        row.0
    );

    pool.close().await;
}
