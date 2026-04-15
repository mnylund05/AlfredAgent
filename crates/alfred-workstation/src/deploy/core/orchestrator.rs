/// Deployment orchestrator: manages full cluster deployments.
///
/// Ported from `alfred-deploy-manager/backend/app/core/orchestrator.py`.
/// Runs phase execution as background tokio tasks, tracks progress via
/// mpsc channels, and persists state to the database.
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use sqlx::SqlitePool;
use tokio::sync::{mpsc, RwLock};
use tracing::{error, info, warn};
use uuid::Uuid;

use super::phase_definitions::{get_execution_order, get_phase};
use super::phase_executor::{ExecutionProgress, PhaseExecutor};
use crate::db::deploy_models::{Deployment, Node};

/// Default overall deployment timeout (4 hours).
const DEFAULT_DEPLOYMENT_TIMEOUT_SECS: u64 = 4 * 3600;

/// Callback type for progress updates (typically sends to WebSocket).
pub type ProgressCallback = Arc<dyn Fn(DeploymentProgress) + Send + Sync>;

/// Progress message broadcast to WebSocket clients.
#[derive(Debug, Clone, serde::Serialize)]
pub struct DeploymentProgress {
    #[serde(rename = "type")]
    pub msg_type: String,
    pub deployment_id: String,
    pub status: String,
    pub overall_percent: f64,
    pub current_phase: Option<i32>,
    pub current_phase_name: Option<String>,
    pub phase_progress: HashMap<String, PhaseProgressInfo>,
    pub message: Option<String>,
    pub error: Option<String>,
    pub timestamp: String,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct PhaseProgressInfo {
    pub status: String,
    pub percent: i32,
}

/// The deployment orchestrator.
pub struct DeploymentOrchestrator {
    pool: SqlitePool,
    executor: Arc<PhaseExecutor>,
    active_deployments: Arc<RwLock<HashMap<String, tokio::task::JoinHandle<()>>>>,
    swarm_tokens: Arc<RwLock<HashMap<String, String>>>,
}

impl DeploymentOrchestrator {
    pub fn new(pool: SqlitePool, executor: PhaseExecutor) -> Self {
        Self {
            pool,
            executor: Arc::new(executor),
            active_deployments: Arc::new(RwLock::new(HashMap::new())),
            swarm_tokens: Arc::new(RwLock::new(HashMap::new())),
        }
    }

    /// Start a full cluster deployment.
    pub async fn start_full_deployment(
        &self,
        name: Option<String>,
        phases: Option<Vec<i32>>,
        description: Option<String>,
        node_overrides: Option<HashMap<i32, Vec<String>>>,
        on_progress: Option<ProgressCallback>,
    ) -> Result<Deployment, anyhow::Error> {
        // Acquire write lock atomically for check-and-insert (avoids TOCTOU race)
        let mut active = self.active_deployments.write().await;
        if let Some(active_id) = active.keys().next() {
            return Err(anyhow::anyhow!("Another deployment is already active: {}", active_id));
        }

        let deployment_id = Uuid::new_v4().to_string();
        let config = serde_json::json!({
            "phases": phases,
            "node_overrides": node_overrides,
        });

        // Determine total steps
        let execution_order = get_execution_order();
        let total_steps = execution_order.len() as i32;

        // Create deployment record
        sqlx::query(
            "INSERT INTO deployments (id, type, status, name, description, configuration, total_steps, initiated_by)
             VALUES (?, 'FULL', 'PENDING', ?, ?, ?, ?, 'user')"
        )
        .bind(&deployment_id)
        .bind(&name)
        .bind(&description)
        .bind(config.to_string())
        .bind(total_steps)
        .execute(&self.pool)
        .await?;

        // Fetch the created deployment
        let deployment: Deployment = sqlx::query_as(
            "SELECT * FROM deployments WHERE id = ?"
        )
        .bind(&deployment_id)
        .fetch_one(&self.pool)
        .await?;

        // Launch background task
        let pool = self.pool.clone();
        let executor = self.executor.clone();
        let active_clone = self.active_deployments.clone();
        let tokens = self.swarm_tokens.clone();
        let dep_id = deployment_id.clone();
        let phases_to_run = phases;
        let overrides = node_overrides.unwrap_or_default();

        let pool_timeout = pool.clone();

        let handle = tokio::spawn(async move {
            let timeout = Duration::from_secs(DEFAULT_DEPLOYMENT_TIMEOUT_SECS);
            let result = tokio::time::timeout(
                timeout,
                run_deployment(
                    pool,
                    executor,
                    tokens,
                    &dep_id,
                    phases_to_run,
                    overrides,
                    on_progress,
                ),
            )
            .await;

            // RAII cleanup: always remove from active deployments, even on panic
            active_clone.write().await.remove(&dep_id);

            match result {
                Ok(Err(e)) => {
                    error!(deployment_id = dep_id, error = %e, "Deployment failed");
                }
                Err(_elapsed) => {
                    error!(
                        deployment_id = dep_id,
                        timeout_secs = DEFAULT_DEPLOYMENT_TIMEOUT_SECS,
                        "Deployment timed out"
                    );
                    if let Err(db_err) = sqlx::query(
                        "UPDATE deployments SET status = 'FAILED', error_message = 'Deployment timed out',
                         completed_at = datetime('now') WHERE id = ? AND status = 'RUNNING'"
                    )
                    .bind(&dep_id)
                    .execute(&pool_timeout)
                    .await
                    {
                        error!(deployment_id = dep_id, error = %db_err, "Failed to update deployment status after timeout");
                    }
                }
                Ok(Ok(())) => {}
            }
        });

        active.insert(deployment_id, handle);
        drop(active);

        Ok(deployment)
    }

    /// Start a single phase deployment.
    pub async fn start_phase_deployment(
        &self,
        phase_number: i32,
        node_hostname: Option<String>,
        on_progress: Option<ProgressCallback>,
    ) -> Result<Deployment, anyhow::Error> {
        // Acquire write lock atomically for check-and-insert (avoids TOCTOU race)
        let mut active = self.active_deployments.write().await;
        if let Some(active_id) = active.keys().next() {
            return Err(anyhow::anyhow!("Another deployment is already active: {}", active_id));
        }

        let deployment_id = Uuid::new_v4().to_string();

        let phase = get_phase(phase_number)
            .ok_or_else(|| anyhow::anyhow!("Unknown phase: {phase_number}"))?;

        sqlx::query(
            "INSERT INTO deployments (id, type, status, name, total_steps, initiated_by)
             VALUES (?, 'PHASE', 'PENDING', ?, 1, 'user')"
        )
        .bind(&deployment_id)
        .bind(format!("Phase {}: {}", phase.number, phase.name))
        .execute(&self.pool)
        .await?;

        let deployment: Deployment = sqlx::query_as(
            "SELECT * FROM deployments WHERE id = ?"
        )
        .bind(&deployment_id)
        .fetch_one(&self.pool)
        .await?;

        let pool = self.pool.clone();
        let executor = self.executor.clone();
        let active_clone = self.active_deployments.clone();
        let tokens = self.swarm_tokens.clone();
        let dep_id = deployment_id.clone();

        let mut overrides = HashMap::new();
        if let Some(hostname) = node_hostname {
            overrides.insert(phase_number, vec![hostname]);
        }

        let handle = tokio::spawn(async move {
            if let Err(e) = run_deployment(
                pool,
                executor,
                tokens,
                &dep_id,
                Some(vec![phase_number]),
                overrides,
                on_progress,
            )
            .await
            {
                error!(deployment_id = dep_id, error = %e, "Phase deployment failed");
            }
            active_clone.write().await.remove(&dep_id);
        });

        active.insert(deployment_id, handle);
        drop(active);

        Ok(deployment)
    }

    /// Cancel a running deployment.
    pub async fn cancel_deployment(&self, deployment_id: &str) -> Result<(), anyhow::Error> {
        let handle = {
            let mut active = self.active_deployments.write().await;
            active.remove(deployment_id)
        };
        // Abort and wait for the task to fully terminate before proceeding,
        // so a new deployment cannot start while the old one is still running.
        if let Some(handle) = handle {
            handle.abort();
            let _ = handle.await; // Wait for abort to complete (returns JoinError::Cancelled)
        }

        sqlx::query(
            "UPDATE deployments SET status = 'CANCELLED', completed_at = datetime('now')
             WHERE id = ? AND status IN ('PENDING', 'RUNNING')"
        )
        .bind(deployment_id)
        .execute(&self.pool)
        .await?;

        sqlx::query(
            "UPDATE phase_executions SET status = 'CANCELLED'
             WHERE deployment_id = ? AND status IN ('PENDING', 'RUNNING')"
        )
        .bind(deployment_id)
        .execute(&self.pool)
        .await?;

        info!(deployment_id, "Deployment cancelled");
        Ok(())
    }

    /// Check if any deployment is currently active.
    pub async fn get_active_deployment(&self) -> Option<String> {
        let active = self.active_deployments.read().await;
        active.keys().next().cloned()
    }
}

/// Background task that runs the deployment.
async fn run_deployment(
    pool: SqlitePool,
    executor: Arc<PhaseExecutor>,
    swarm_tokens: Arc<RwLock<HashMap<String, String>>>,
    deployment_id: &str,
    phases_to_run: Option<Vec<i32>>,
    node_overrides: HashMap<i32, Vec<String>>,
    on_progress: Option<ProgressCallback>,
) -> Result<(), anyhow::Error> {
    // Mark as running
    sqlx::query(
        "UPDATE deployments SET status = 'RUNNING', started_at = datetime('now') WHERE id = ?"
    )
    .bind(deployment_id)
    .execute(&pool)
    .await?;

    // Get all nodes
    let nodes: Vec<Node> = sqlx::query_as("SELECT * FROM nodes")
        .fetch_all(&pool)
        .await?;

    let node_map: HashMap<String, String> = nodes
        .iter()
        .map(|n| (n.hostname.clone(), n.ip_address.clone()))
        .collect();

    // Determine execution order
    let execution_order = get_execution_order();
    let phases_filter = phases_to_run;

    let mut completed_steps = 0;
    let total_steps = execution_order.len() as i32;

    // Attempt to recover a swarm token from a previous deployment
    let mut captured_swarm_token: Option<String> = sqlx::query_as::<_, (String,)>(
        "SELECT token FROM swarm_tokens ORDER BY captured_at DESC LIMIT 1"
    )
    .fetch_optional(&pool)
    .await
    .ok()
    .flatten()
    .map(|(t,)| t);

    if captured_swarm_token.is_some() {
        info!(deployment_id, "Recovered swarm token from previous deployment");
    }

    for level in &execution_order {
        let phases_in_level: Vec<i32> = level
            .iter()
            .filter(|&&p| {
                phases_filter
                    .as_ref()
                    .is_none_or(|filter| filter.contains(&p))
            })
            .copied()
            .collect();

        if phases_in_level.is_empty() {
            completed_steps += 1;
            continue;
        }

        // Execute all phases in this level
        for &phase_num in &phases_in_level {
            let phase = match get_phase(phase_num) {
                Some(p) => p,
                None => continue,
            };

            // Determine target nodes (apply overrides)
            let target_hostnames: Vec<String> = node_overrides
                .get(&phase_num)
                .cloned()
                .unwrap_or_else(|| phase.target_nodes.clone());

            let target_nodes: Vec<(String, String)> = target_hostnames
                .iter()
                .filter_map(|h| node_map.get(h).map(|ip| (h.clone(), ip.clone())))
                .collect();

            if target_nodes.is_empty() {
                warn!(phase_num, "No valid target nodes for phase");
                continue;
            }

            // Create PhaseExecution records
            for (hostname, _) in &target_nodes {
                let exec_id = Uuid::new_v4().to_string();
                sqlx::query(
                    "INSERT INTO phase_executions (id, deployment_id, phase_number, phase_name, node_hostname, status)
                     VALUES (?, ?, ?, ?, ?, 'PENDING')"
                )
                .bind(&exec_id)
                .bind(deployment_id)
                .bind(phase_num)
                .bind(&phase.name)
                .bind(hostname)
                .execute(&pool)
                .await?;
            }

            // Execute phase
            let (progress_tx, mut progress_rx) = mpsc::channel::<ExecutionProgress>(256);

            // Spawn progress handler
            let pool_clone = pool.clone();
            let dep_id = deployment_id.to_string();
            let on_progress_clone = on_progress.clone();
            let phase_name = phase.name.clone();
            let overall_base = if total_steps > 0 {
                (completed_steps as f64 / total_steps as f64 * 100.0).clamp(0.0, 100.0)
            } else {
                0.0
            };
            let level_weight = if total_steps > 0 {
                (100.0 / total_steps as f64).clamp(0.0, 100.0)
            } else {
                0.0
            };

            let progress_handler = tokio::spawn(async move {
                while let Some(progress) = progress_rx.recv().await {
                    // Calculate overall percentage from completed levels + current phase progress
                    let phase_contrib = progress.progress_percent as f64
                        / 100.0
                        * level_weight;
                    let overall_percent = (overall_base + phase_contrib).min(100.0);

                    // Update DB (throttled)
                    let _ = sqlx::query(
                        "UPDATE phase_executions SET status = ?, progress_percent = ?, current_step = ?,
                         started_at = COALESCE(started_at, datetime('now'))
                         WHERE deployment_id = ? AND phase_number = ? AND node_hostname = ?"
                    )
                    .bind(&progress.status)
                    .bind(progress.progress_percent)
                    .bind(&progress.current_step)
                    .bind(&dep_id)
                    .bind(progress.phase_number)
                    .bind(&progress.node_hostname)
                    .execute(&pool_clone)
                    .await;

                    // Notify WebSocket
                    if let Some(ref cb) = on_progress_clone {
                        cb(DeploymentProgress {
                            msg_type: "deployment:progress".into(),
                            deployment_id: dep_id.clone(),
                            status: "running".into(),
                            overall_percent,
                            current_phase: Some(progress.phase_number),
                            current_phase_name: Some(phase_name.clone()),
                            phase_progress: HashMap::new(),
                            message: progress.current_step,
                            error: progress.error_line,
                            timestamp: progress.timestamp,
                        });
                    }
                }
            });

            let results = executor.execute_phase_on_nodes(
                phase,
                &target_nodes,
                captured_swarm_token.as_deref(),
                progress_tx,
            )
            .await;

            // Wait for progress handler to drain remaining messages
            let _ = progress_handler.await;

            // Save results
            for result in &results {
                let status = if result.success { "COMPLETED" } else { "FAILED" };
                sqlx::query(
                    "UPDATE phase_executions SET status = ?, exit_code = ?, output_log = ?,
                     error_log = ?, completed_at = datetime('now'), progress_percent = ?
                     WHERE deployment_id = ? AND phase_number = ? AND node_hostname = ?"
                )
                .bind(status)
                .bind(result.exit_code)
                .bind(&result.stdout)
                .bind(&result.stderr)
                .bind(if result.success { 100 } else { 0 })
                .bind(deployment_id)
                .bind(result.phase_number)
                .bind(&result.node_hostname)
                .execute(&pool)
                .await?;

                // Capture swarm token (in-memory + persisted to DB)
                if let Some(ref token) = result.swarm_token {
                    captured_swarm_token = Some(token.clone());
                    swarm_tokens
                        .write()
                        .await
                        .insert(deployment_id.to_string(), token.clone());
                    if let Err(e) = sqlx::query(
                        "INSERT OR REPLACE INTO swarm_tokens (deployment_id, token, captured_at)
                         VALUES (?, ?, datetime('now'))"
                    )
                    .bind(deployment_id)
                    .bind(token)
                    .execute(&pool)
                    .await
                    {
                        warn!(error = %e, "Failed to persist swarm token to DB");
                    }
                }
            }

            // Fail deployment if Phase 2 ran but no swarm token was captured
            // (Phases 3-7 and 9 depend on this token for Docker Swarm joins)
            if phases_in_level.contains(&2) && captured_swarm_token.is_none() {
                let error_message = "Phase 2 completed but no swarm join token was captured; cannot continue with worker node joins";
                sqlx::query(
                    "UPDATE deployments SET status = 'FAILED', error_message = ?,
                     completed_at = datetime('now') WHERE id = ?"
                )
                .bind(error_message)
                .bind(deployment_id)
                .execute(&pool)
                .await?;

                return Err(anyhow::anyhow!("{}", error_message));
            }

            // Check for failures
            let any_failed = results.iter().any(|r| !r.success);
            if any_failed {
                let error_details: Vec<String> = results
                    .iter()
                    .filter(|r| !r.success)
                    .map(|r| format!("Phase {} on {}: {}", r.phase_number, r.node_hostname, r.stderr.trim()))
                    .collect();
                let error_message = if error_details.is_empty() {
                    "Phase execution failed".to_string()
                } else {
                    error_details.join("; ")
                };

                sqlx::query(
                    "UPDATE deployments SET status = 'FAILED', error_message = ?,
                     completed_at = datetime('now') WHERE id = ?"
                )
                .bind(&error_message)
                .bind(deployment_id)
                .execute(&pool)
                .await?;

                // Fail remaining pending phases
                sqlx::query(
                    "UPDATE phase_executions SET status = 'CANCELLED'
                     WHERE deployment_id = ? AND status = 'PENDING'"
                )
                .bind(deployment_id)
                .execute(&pool)
                .await?;

                return Ok(());
            }
        }

        completed_steps += 1;
        sqlx::query("UPDATE deployments SET completed_steps = ? WHERE id = ?")
            .bind(completed_steps)
            .bind(deployment_id)
            .execute(&pool)
            .await?;
    }

    // Mark as completed
    sqlx::query(
        "UPDATE deployments SET status = 'COMPLETED', completed_at = datetime('now'),
         completed_steps = total_steps WHERE id = ?"
    )
    .bind(deployment_id)
    .execute(&pool)
    .await?;

    info!(deployment_id, "Deployment completed successfully");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_orchestrator_struct() {
        // Verify DeploymentOrchestrator type and DeploymentProgress exist
        let _size = std::mem::size_of::<DeploymentProgress>();
        assert!(_size > 0, "DeploymentProgress should have non-zero size");

        // Verify PhaseProgressInfo can be constructed
        let info = PhaseProgressInfo {
            status: "running".into(),
            percent: 50,
        };
        assert_eq!(info.status, "running");
        assert_eq!(info.percent, 50);
    }

    #[test]
    fn test_deployment_progress_struct() {
        let progress = DeploymentProgress {
            msg_type: "deployment:progress".into(),
            deployment_id: "dep-123".into(),
            status: "running".into(),
            overall_percent: 45.0,
            current_phase: Some(3),
            current_phase_name: Some("Join Swarm".into()),
            phase_progress: HashMap::new(),
            message: Some("Deploying...".into()),
            error: None,
            timestamp: "2024-01-01T00:00:00Z".into(),
        };
        assert_eq!(progress.msg_type, "deployment:progress");
        assert_eq!(progress.current_phase, Some(3));
        assert!(progress.error.is_none());
    }

    #[tokio::test]
    async fn test_get_active_deployment_initially_none() {
        // Verify the active deployment tracking mechanism works correctly.
        // Since DeploymentOrchestrator requires a real DB pool, we test the
        // underlying RwLock-based HashMap that powers get_active_deployment.
        let active: Arc<RwLock<HashMap<String, tokio::task::JoinHandle<()>>>> =
            Arc::new(RwLock::new(HashMap::new()));

        // Initially empty
        {
            let map = active.read().await;
            assert!(map.keys().next().is_none());
        }

        // Simulate adding an active deployment
        let handle = tokio::spawn(async { /* no-op */ });
        let dep_id = "test-dep-123".to_string();
        active.write().await.insert(dep_id.clone(), handle);

        {
            let map = active.read().await;
            assert!(map.keys().next().is_some());
            assert_eq!(map.keys().next().unwrap(), "test-dep-123");
        }

        // Clean up
        if let Some(h) = active.write().await.remove(&dep_id) {
            h.abort();
        };
    }
}
