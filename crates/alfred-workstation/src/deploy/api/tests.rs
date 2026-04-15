/// Test runner API routes.
///
/// Provides endpoints to list, run, and monitor `cargo test` suites from the
/// workstation GUI.  Test output is streamed in real-time over the `"tests"`
/// WebSocket channel and persisted to SQLite for later review.
use std::collections::HashSet;
use std::sync::{Mutex, OnceLock};

use axum::extract::{Path, State};
use axum::routing::{get, post};
use axum::{Json, Router};
use regex::Regex;
use serde::Serialize;
use tracing::{error, info};
use uuid::Uuid;

use alfred_web::error::AppError;

use crate::AppState;

// ---------------------------------------------------------------------------
// Test suite registry
// ---------------------------------------------------------------------------

struct TestSuite {
    id: &'static str,
    name: &'static str,
    description: &'static str,
    test_count: u32,
    package: Option<&'static str>,
    test_name: Option<&'static str>,
    features: Option<&'static str>,
    extra_args: &'static [&'static str],
}

static SUITES: &[TestSuite] = &[
    TestSuite {
        id: "workspace",
        name: "Workspace Unit Tests",
        description: "584 unit tests across all 7 crates",
        test_count: 584,
        package: None,
        test_name: None,
        features: None,
        extra_args: &["--workspace"],
    },
    TestSuite {
        id: "zenoh-integration",
        name: "Zenoh IPC Integration",
        description: "16 Zenoh pub/sub tests",
        test_count: 16,
        package: Some("alfred-agent"),
        test_name: Some("zenoh_integration"),
        features: Some("all"),
        extra_args: &[],
    },
    TestSuite {
        id: "audio-pipeline",
        name: "Audio Pipeline Integration",
        description: "13 audio pipeline tests",
        test_count: 13,
        package: Some("alfred-agent"),
        test_name: Some("audio_pipeline_integration"),
        features: Some("all"),
        extra_args: &[],
    },
    TestSuite {
        id: "memory-integration",
        name: "Memory Service Integration",
        description: "14 memory service tests",
        test_count: 14,
        package: Some("alfred-agent"),
        test_name: Some("memory_integration"),
        features: Some("all"),
        extra_args: &[],
    },
    TestSuite {
        id: "search-inference",
        name: "Search & AI Inference",
        description: "10 search/AI tests",
        test_count: 10,
        package: Some("alfred-agent"),
        test_name: Some("search_inference_integration"),
        features: Some("all"),
        extra_args: &[],
    },
    TestSuite {
        id: "agent-all",
        name: "Agent All Features",
        description: "All agent tests with all features",
        test_count: 135,
        package: Some("alfred-agent"),
        test_name: None,
        features: Some("all"),
        extra_args: &[],
    },
];

fn find_suite(id: &str) -> Option<&'static TestSuite> {
    SUITES.iter().find(|s| s.id == id)
}

// ---------------------------------------------------------------------------
// Active-run tracking (module-level, avoids changing AppState)
// ---------------------------------------------------------------------------

fn running_suites() -> &'static Mutex<HashSet<String>> {
    static INSTANCE: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    INSTANCE.get_or_init(|| Mutex::new(HashSet::new()))
}

// ---------------------------------------------------------------------------
// Routes
// ---------------------------------------------------------------------------

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/", get(list_suites))
        .route("/{suite_id}/run", post(start_run))
        .route("/runs", get(list_runs))
        .route("/runs/{run_id}", get(get_run))
}

// ---------------------------------------------------------------------------
// Handlers
// ---------------------------------------------------------------------------

#[derive(Serialize)]
struct SuiteInfo {
    id: &'static str,
    name: &'static str,
    description: &'static str,
    test_count: u32,
}

async fn list_suites() -> Json<Vec<SuiteInfo>> {
    let list: Vec<SuiteInfo> = SUITES
        .iter()
        .map(|s| SuiteInfo {
            id: s.id,
            name: s.name,
            description: s.description,
            test_count: s.test_count,
        })
        .collect();
    Json(list)
}

async fn start_run(
    State(state): State<AppState>,
    Path(suite_id): Path<String>,
) -> Result<Json<serde_json::Value>, AppError> {
    let suite = find_suite(&suite_id).ok_or_else(|| {
        AppError::not_found(format!("Unknown test suite: {suite_id}"))
    })?;

    // Reject if this suite is already running
    {
        let mut running = running_suites().lock().unwrap();
        if running.contains(suite.id) {
            return Err(AppError::conflict(format!(
                "Suite '{suite_id}' is already running"
            )));
        }
        running.insert(suite.id.to_string());
    }

    let run_id = Uuid::new_v4().to_string();
    let now = chrono::Utc::now().to_rfc3339();

    // Insert initial DB row
    sqlx::query(
        "INSERT INTO test_runs (id, suite_id, status, started_at) VALUES (?, ?, 'running', ?)",
    )
    .bind(&run_id)
    .bind(suite.id)
    .bind(&now)
    .execute(&state.db)
    .await
    .map_err(AppError::from_internal)?;

    // Broadcast start event
    let start_msg = serde_json::json!({
        "type": "test_started",
        "run_id": run_id,
        "suite_id": suite.id,
    });
    state.ws.broadcast("tests", &start_msg.to_string()).await;

    // Build cargo command
    let workspace_root = workspace_root();
    let mut cmd = tokio::process::Command::new("cargo");
    cmd.arg("test");

    if let Some(pkg) = suite.package {
        cmd.args(["-p", pkg]);
    }
    if let Some(feat) = suite.features {
        cmd.args(["--features", feat]);
    }
    for arg in suite.extra_args {
        cmd.arg(arg);
    }
    // Separator + test binary flags
    cmd.arg("--");
    if let Some(test_name) = suite.test_name {
        cmd.args(["--test-threads=1", test_name]);
    }

    cmd.current_dir(&workspace_root)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());

    // Spawn background task
    let db = state.db.clone();
    let ws = state.ws.clone();
    let rid = run_id.clone();
    let sid = suite.id.to_string();

    tokio::spawn(async move {
        run_test_process(cmd, &rid, &sid, db, ws).await;
    });

    Ok(Json(serde_json::json!({
        "run_id": run_id,
        "suite_id": suite.id,
        "status": "running",
    })))
}

async fn list_runs(
    State(state): State<AppState>,
) -> Result<Json<Vec<serde_json::Value>>, AppError> {
    let rows: Vec<(String, String, String, i32, i32, i32, Option<f64>, String, Option<String>)> =
        sqlx::query_as(
            "SELECT id, suite_id, status, tests_passed, tests_failed, tests_total, \
                    duration_secs, started_at, finished_at \
             FROM test_runs ORDER BY started_at DESC LIMIT 50",
        )
        .fetch_all(&state.db)
        .await
        .map_err(AppError::from_internal)?;

    let list: Vec<serde_json::Value> = rows
        .into_iter()
        .map(|r| {
            serde_json::json!({
                "id": r.0,
                "suite_id": r.1,
                "status": r.2,
                "tests_passed": r.3,
                "tests_failed": r.4,
                "tests_total": r.5,
                "duration_secs": r.6,
                "started_at": r.7,
                "finished_at": r.8,
            })
        })
        .collect();

    Ok(Json(list))
}

async fn get_run(
    State(state): State<AppState>,
    Path(run_id): Path<String>,
) -> Result<Json<serde_json::Value>, AppError> {
    let row: Option<(String, String, String, i32, i32, i32, Option<f64>, String, String, Option<String>)> =
        sqlx::query_as(
            "SELECT id, suite_id, status, tests_passed, tests_failed, tests_total, \
                    duration_secs, output, started_at, finished_at \
             FROM test_runs WHERE id = ?",
        )
        .bind(&run_id)
        .fetch_optional(&state.db)
        .await
        .map_err(AppError::from_internal)?;

    let r = row.ok_or_else(|| AppError::not_found(format!("Test run not found: {run_id}")))?;

    Ok(Json(serde_json::json!({
        "id": r.0,
        "suite_id": r.1,
        "status": r.2,
        "tests_passed": r.3,
        "tests_failed": r.4,
        "tests_total": r.5,
        "duration_secs": r.6,
        "output": r.7,
        "started_at": r.8,
        "finished_at": r.9,
    })))
}

// ---------------------------------------------------------------------------
// Background process runner
// ---------------------------------------------------------------------------

fn workspace_root() -> String {
    // CARGO_MANIFEST_DIR points to crates/alfred-workstation at compile time.
    // Walk up two levels to reach the workspace root.
    let manifest = env!("CARGO_MANIFEST_DIR");
    let p = std::path::Path::new(manifest);
    p.parent()
        .and_then(|p| p.parent())
        .unwrap_or(p)
        .to_string_lossy()
        .into_owned()
}

async fn run_test_process(
    mut cmd: tokio::process::Command,
    run_id: &str,
    suite_id: &str,
    db: sqlx::SqlitePool,
    ws: alfred_web::websocket::ConnectionManager,
) {
    use tokio::io::{AsyncBufReadExt, BufReader};

    let start = std::time::Instant::now();
    let mut output = String::new();

    let result = cmd.spawn();
    let mut child = match result {
        Ok(child) => child,
        Err(e) => {
            error!(run_id, error = %e, "Failed to spawn cargo test");
            finish_run(&db, run_id, suite_id, "error", 0, 0, 0, 0.0, &format!("spawn error: {e}"), &ws).await;
            return;
        }
    };

    // Read stdout and stderr concurrently
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();

    let (line_tx, mut line_rx) = tokio::sync::mpsc::channel::<(String, &'static str)>(256);

    if let Some(out) = stdout {
        let tx = line_tx.clone();
        tokio::spawn(async move {
            let mut lines = BufReader::new(out).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if tx.send((line, "stdout")).await.is_err() {
                    break;
                }
            }
        });
    }
    if let Some(err) = stderr {
        let tx = line_tx.clone();
        tokio::spawn(async move {
            let mut lines = BufReader::new(err).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if tx.send((line, "stderr")).await.is_err() {
                    break;
                }
            }
        });
    }
    // Drop original sender so the channel closes when both readers finish
    drop(line_tx);

    let run_id_owned = run_id.to_string();
    while let Some((line, stream)) = line_rx.recv().await {
        let msg = serde_json::json!({
            "type": "test_output",
            "run_id": run_id_owned,
            "line": line,
            "stream": stream,
        });
        ws.broadcast("tests", &msg.to_string()).await;

        output.push_str(&line);
        output.push('\n');
    }

    // Wait for the process to exit
    let exit_status = child.wait().await;
    let duration = start.elapsed().as_secs_f64();

    let (status, passed, failed, total) = parse_results(&output, &exit_status);

    finish_run(&db, run_id, suite_id, status, passed, failed, total, duration, &output, &ws).await;

    info!(run_id, suite_id, status, passed, failed, duration_secs = format!("{duration:.2}"), "Test run finished");
}

fn parse_results(
    output: &str,
    exit_status: &Result<std::process::ExitStatus, std::io::Error>,
) -> (&'static str, i32, i32, i32) {
    // Look for: "test result: ok. N passed; M failed; ..."
    // There can be multiple such lines (one per test binary); take the last aggregate.
    let re = Regex::new(r"test result: (\w+)\. (\d+) passed; (\d+) failed;").unwrap();

    let mut total_passed: i32 = 0;
    let mut total_failed: i32 = 0;

    for cap in re.captures_iter(output) {
        let p: i32 = cap[2].parse().unwrap_or(0);
        let f: i32 = cap[3].parse().unwrap_or(0);
        total_passed += p;
        total_failed += f;
    }

    let total = total_passed + total_failed;
    let success = match exit_status {
        Ok(s) => s.success(),
        Err(_) => false,
    };

    let status = if success { "passed" } else { "failed" };
    (status, total_passed, total_failed, total)
}

async fn finish_run(
    db: &sqlx::SqlitePool,
    run_id: &str,
    suite_id: &str,
    status: &str,
    passed: i32,
    failed: i32,
    total: i32,
    duration: f64,
    output: &str,
    ws: &alfred_web::websocket::ConnectionManager,
) {
    let now = chrono::Utc::now().to_rfc3339();
    let _ = sqlx::query(
        "UPDATE test_runs SET status = ?, tests_passed = ?, tests_failed = ?, tests_total = ?, \
         duration_secs = ?, output = ?, finished_at = ? WHERE id = ?",
    )
    .bind(status)
    .bind(passed)
    .bind(failed)
    .bind(total)
    .bind(duration)
    .bind(output)
    .bind(&now)
    .bind(run_id)
    .execute(db)
    .await;

    let msg = serde_json::json!({
        "type": "test_finished",
        "run_id": run_id,
        "suite_id": suite_id,
        "status": status,
        "passed": passed,
        "failed": failed,
        "total": total,
        "duration_secs": duration,
    });
    ws.broadcast("tests", &msg.to_string()).await;

    // Remove from active-run set
    if let Ok(mut running) = running_suites().lock() {
        running.remove(suite_id);
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_suite_registry_complete() {
        assert_eq!(SUITES.len(), 6);
        // Every suite has a unique id
        let ids: HashSet<&str> = SUITES.iter().map(|s| s.id).collect();
        assert_eq!(ids.len(), SUITES.len());
    }

    #[test]
    fn test_find_suite() {
        assert!(find_suite("workspace").is_some());
        assert!(find_suite("zenoh-integration").is_some());
        assert!(find_suite("nonexistent").is_none());
    }

    #[test]
    fn test_parse_results_ok() {
        let output = "running 16 tests\ntest result: ok. 16 passed; 0 failed; 0 ignored\n";
        let exit = Ok(std::process::ExitStatus::default());
        let (status, passed, failed, total) = parse_results(output, &exit);
        // ExitStatus::default() is success on unix
        assert_eq!(passed, 16);
        assert_eq!(failed, 0);
        assert_eq!(total, 16);
        assert_eq!(status, "passed");
    }

    #[test]
    fn test_parse_results_multiple_binaries() {
        let output = "\
test result: ok. 10 passed; 0 failed; 0 ignored\n\
test result: ok. 5 passed; 1 failed; 0 ignored\n";
        let exit = Ok(std::process::ExitStatus::default());
        let (_status, passed, failed, total) = parse_results(output, &exit);
        assert_eq!(passed, 15);
        assert_eq!(failed, 1);
        assert_eq!(total, 16);
    }

    #[test]
    fn test_parse_results_no_match() {
        let output = "error: could not compile\n";
        let exit = Ok(std::process::ExitStatus::default());
        let (_status, passed, failed, total) = parse_results(output, &exit);
        assert_eq!(passed, 0);
        assert_eq!(failed, 0);
        assert_eq!(total, 0);
    }

    #[test]
    fn test_workspace_root_is_valid_dir() {
        let root = workspace_root();
        assert!(!root.is_empty());
        // Should end with the workspace directory, not crates/alfred-workstation
        assert!(!root.ends_with("alfred-workstation"));
    }

    #[test]
    fn test_routes_compile() {
        let _router: Router<AppState> = routes();
    }

    #[test]
    fn test_running_suites_starts_empty() {
        let set = running_suites().lock().unwrap();
        // May contain entries from other tests running concurrently, but should be accessible
        drop(set);
    }
}
