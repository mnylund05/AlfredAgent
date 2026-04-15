/// Rollback orchestrator: reverses deployment phases.
///
/// Ported from `alfred-deploy-manager/backend/app/core/rollback_orchestrator.py`.
use sqlx::SqlitePool;
use tracing::{error, info, warn};
use uuid::Uuid;

use alfred_common::cluster_topology::{self, NodeRole};
use alfred_common::ssh::SshManager;

/// Build rollback commands for a given phase, deriving node hostnames from
/// the cluster topology instead of hardcoding them.
pub fn rollback_commands_for_phase(phase: i32) -> Vec<RollbackStep> {
    let managers: Vec<&str> = cluster_topology::get_nodes_by_role(NodeRole::Manager)
        .into_iter()
        .map(|n| n.hostname.as_str())
        .collect();
    let mgmt = managers.first().copied().unwrap_or("alfred-mgmt");

    match phase {
        3 => vec![
            RollbackStep { target: mgmt.to_string(), command: "docker swarm leave --force 2>/dev/null || true".into(), description: "Leave Docker Swarm".into() },
        ],
        4 => vec![
            RollbackStep { target: mgmt.to_string(), command: "docker network rm alfred-net 2>/dev/null || true".into(), description: "Remove overlay network".into() },
        ],
        6 => {
            let db_nodes: Vec<&str> = cluster_topology::get_nodes_by_role(NodeRole::Worker)
                .into_iter()
                .filter(|n| n.services.contains(&"postgres".to_string()))
                .map(|n| n.hostname.as_str())
                .collect();
            let db_host = db_nodes.first().copied().unwrap_or("alfred-db");
            vec![
                RollbackStep { target: db_host.to_string(), command: "docker stack rm database 2>/dev/null || true".into(), description: "Remove database stack".into() },
            ]
        }
        7 => vec![
            RollbackStep { target: mgmt.to_string(), command: "docker stack rm management 2>/dev/null || true".into(), description: "Remove monitoring stack".into() },
        ],
        8 => vec![
            RollbackStep { target: mgmt.to_string(), command: "docker stack rm logging 2>/dev/null || true".into(), description: "Remove logging stack".into() },
        ],
        9 => vec![
            RollbackStep { target: mgmt.to_string(), command: "docker stack rm tracing 2>/dev/null || true".into(), description: "Remove tracing stack".into() },
        ],
        10 => {
            let speech_nodes: Vec<_> = cluster_topology::get_nodes_by_role(NodeRole::Worker)
                .into_iter()
                .filter(|n| n.services.contains(&"wyoming-whisper".to_string()))
                .collect();
            let ai_nodes: Vec<_> = cluster_topology::get_nodes_by_role(NodeRole::Worker)
                .into_iter()
                .filter(|n| n.services.contains(&"ollama-bridge".to_string()))
                .collect();
            let jetson_nodes: Vec<_> = cluster_topology::get_nodes_by_role(NodeRole::Worker)
                .into_iter()
                .filter(|n| n.hardware.to_lowercase().contains("jetson"))
                .collect();

            let mut steps = Vec::new();
            for n in &speech_nodes {
                steps.push(RollbackStep { target: n.hostname.clone(), command: "docker stack rm speech 2>/dev/null || true".into(), description: "Remove speech stack".into() });
            }
            for n in &ai_nodes {
                steps.push(RollbackStep { target: n.hostname.clone(), command: "docker stack rm ai-functions 2>/dev/null || true".into(), description: "Remove AI functions stack".into() });
            }
            for n in &jetson_nodes {
                steps.push(RollbackStep { target: n.hostname.clone(), command: "docker stack rm jetson 2>/dev/null || true".into(), description: "Remove Jetson stack".into() });
            }
            steps
        }
        11 => {
            // Worker nodes that run alfred-agent (derived from topology, not hardcoded)
            cluster_topology::get_nodes_by_role(NodeRole::Worker)
                .into_iter()
                .filter(|n| !n.services.is_empty() && n.hostname != "alfred-gateway")
                .map(|n| RollbackStep {
                    target: n.hostname.clone(),
                    command: "sudo systemctl stop alfred-agent && sudo systemctl disable alfred-agent".into(),
                    description: format!("Stop {} agent", n.hostname.strip_prefix("alfred-").unwrap_or(&n.hostname)),
                })
                .collect()
        }
        12 => {
            cluster_topology::get_nodes_by_role(NodeRole::Satellite)
                .into_iter()
                .map(|n| RollbackStep {
                    target: n.hostname.clone(),
                    command: "sudo systemctl stop alfred-agent && sudo systemctl disable alfred-agent".into(),
                    description: format!("Stop {} satellite", n.hostname.strip_prefix("alfred-").unwrap_or(&n.hostname)),
                })
                .collect()
        }
        13 => vec![
            RollbackStep { target: mgmt.to_string(), command: "sudo systemctl stop alfred-control && sudo systemctl disable alfred-control".into(), description: "Stop control plane".into() },
        ],
        14 => vec![
            RollbackStep { target: mgmt.to_string(), command: "docker stack rm nginx 2>/dev/null || true".into(), description: "Remove Nginx stack".into() },
        ],
        _ => vec![],
    }
}

/// Stack names for granular Phase 10 rollback.
pub const STACK_NAMES: &[&str] = &[
    "ai-functions",
    "speech",
    "jetson",
    "gateway",
    "database",
    "tracing",
    "logging",
    "management",
];

/// A single rollback step.
pub struct RollbackStep {
    pub target: String,
    pub command: String,
    pub description: String,
}

/// Rollback orchestrator manages phase rollbacks.
pub struct RollbackOrchestrator {
    pool: SqlitePool,
    ssh: SshManager,
}

impl RollbackOrchestrator {
    pub fn new(pool: SqlitePool, ssh: SshManager) -> Self {
        Self { pool, ssh }
    }

    /// Execute a rollback for a specific phase.
    pub async fn rollback_phase(
        &self,
        deployment_id: &str,
        phase_number: i32,
    ) -> Result<RollbackResult, anyhow::Error> {
        let rollback_id = Uuid::new_v4().to_string();
        info!(rollback_id, deployment_id, phase_number, "Starting rollback");

        let steps = rollback_commands_for_phase(phase_number);
        if steps.is_empty() {
            warn!(phase_number, "No rollback steps defined for phase");
            return Ok(RollbackResult {
                rollback_id,
                phase_number,
                success: true,
                steps_executed: 0,
                steps_failed: 0,
            });
        }

        let mut steps_executed = 0;
        let mut steps_failed = 0;

        for step in &steps {
            info!(
                node = %step.target,
                description = %step.description,
                "Executing rollback step"
            );

            let node = match cluster_topology::get_node(&step.target) {
                Ok(n) => n,
                Err(e) => {
                    error!(node = %step.target, error = %e, "Node not found");
                    steps_failed += 1;
                    continue;
                }
            };

            let result = self
                .ssh
                .run_command(&step.target, &node.ip, &step.command)
                .await;

            match result {
                Ok(r) if r.success() => {
                    steps_executed += 1;
                }
                Ok(r) => {
                    warn!(
                        node = %step.target,
                        exit_code = r.exit_code,
                        stderr = %r.stderr.trim(),
                        "Rollback step had non-zero exit"
                    );
                    steps_executed += 1; // Still counts as executed
                }
                Err(e) => {
                    error!(node = %step.target, error = %e, "Rollback step failed");
                    steps_failed += 1;
                }
            }
        }

        // Update deployment status
        sqlx::query(
            "UPDATE deployments SET status = 'ROLLED_BACK' WHERE id = ?"
        )
        .bind(deployment_id)
        .execute(&self.pool)
        .await?;

        let success = steps_failed == 0;
        info!(
            rollback_id,
            phase_number,
            steps_executed,
            steps_failed,
            success,
            "Rollback complete"
        );

        Ok(RollbackResult {
            rollback_id,
            phase_number,
            success,
            steps_executed,
            steps_failed,
        })
    }

    /// Execute a full rollback (phases in reverse order).
    pub async fn rollback_deployment(
        &self,
        deployment_id: &str,
        from_phase: i32,
    ) -> Result<Vec<RollbackResult>, anyhow::Error> {
        info!(deployment_id, from_phase, "Starting full rollback");

        let mut results = Vec::new();

        // Rollback in reverse phase order
        for phase_num in (1..=from_phase).rev() {
            if !rollback_commands_for_phase(phase_num).is_empty() {
                let result = self.rollback_phase(deployment_id, phase_num).await?;
                results.push(result);
            }
        }

        Ok(results)
    }
}

/// Result of a rollback operation.
pub struct RollbackResult {
    pub rollback_id: String,
    pub phase_number: i32,
    pub success: bool,
    pub steps_executed: u32,
    pub steps_failed: u32,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_rollback_commands_non_empty() {
        // Multiple phases should have rollback steps
        let phases_with_rollback: Vec<i32> = (1..=15)
            .filter(|&p| !rollback_commands_for_phase(p).is_empty())
            .collect();
        assert!(phases_with_rollback.len() >= 5);
    }

    #[test]
    fn test_rollback_commands_contain_known_phases() {
        assert!(!rollback_commands_for_phase(3).is_empty());
        assert!(!rollback_commands_for_phase(10).is_empty());
        assert!(!rollback_commands_for_phase(14).is_empty());
    }

    #[test]
    fn test_stack_names_non_empty() {
        assert!(!STACK_NAMES.is_empty());
        assert!(STACK_NAMES.contains(&"speech"));
        assert!(STACK_NAMES.contains(&"database"));
        assert!(STACK_NAMES.contains(&"ai-functions"));
    }

    #[test]
    fn test_rollback_step_construction() {
        let step = RollbackStep {
            target: "alfred-mgmt".into(),
            command: "docker stack rm test".into(),
            description: "Remove test stack".into(),
        };
        assert_eq!(step.target, "alfred-mgmt");
        assert_eq!(step.command, "docker stack rm test");
        assert_eq!(step.description, "Remove test stack");
    }

    #[test]
    fn test_rollback_result_struct() {
        let result = RollbackResult {
            rollback_id: "rb-1".into(),
            phase_number: 10,
            success: true,
            steps_executed: 3,
            steps_failed: 0,
        };
        assert!(result.success);
        assert_eq!(result.steps_executed, 3);
        assert_eq!(result.steps_failed, 0);
    }

    #[test]
    fn test_phase_10_has_multiple_rollback_steps() {
        let steps = rollback_commands_for_phase(10);
        assert!(steps.len() >= 3, "Phase 10 should have multiple rollback steps");
        for step in &steps {
            assert!(!step.target.is_empty());
            assert!(!step.command.is_empty());
            assert!(!step.description.is_empty());
        }
    }

    #[test]
    fn test_rollback_step_retrieval_for_undefined_phase() {
        assert!(rollback_commands_for_phase(1).is_empty());
        assert!(rollback_commands_for_phase(0).is_empty());
        assert!(rollback_commands_for_phase(99).is_empty());
    }

    #[test]
    fn test_rollback_step_retrieval_for_all_defined_phases() {
        for phase_num in [3, 4, 6, 7, 8, 9, 10, 11, 12, 13, 14] {
            let steps = rollback_commands_for_phase(phase_num);
            assert!(
                !steps.is_empty(),
                "Phase {phase_num} should have at least one rollback step"
            );
            for step in &steps {
                assert!(!step.target.is_empty(), "Phase {phase_num} has a step with empty target");
                assert!(!step.command.is_empty(), "Phase {phase_num} has a step with empty command");
                assert!(!step.description.is_empty(), "Phase {phase_num} has a step with empty description");
            }
        }
    }

    #[test]
    fn test_rollback_commands_target_known_cluster_nodes() {
        let topology_nodes = cluster_topology::all_hostnames();
        for phase_num in [3, 4, 6, 7, 8, 9, 10, 11, 12, 13, 14] {
            let steps = rollback_commands_for_phase(phase_num);
            for step in &steps {
                assert!(
                    topology_nodes.contains(&step.target.as_str()),
                    "Phase {phase_num} targets '{}' which is not in cluster topology: {:?}",
                    step.target,
                    topology_nodes
                );
            }
        }
    }

    #[test]
    fn test_rollback_result_failed() {
        let result = RollbackResult {
            rollback_id: "rb-fail".into(),
            phase_number: 10,
            success: false,
            steps_executed: 2,
            steps_failed: 1,
        };
        assert!(!result.success);
        assert_eq!(result.steps_executed, 2);
        assert_eq!(result.steps_failed, 1);
    }

    #[test]
    fn test_stack_names_no_duplicates() {
        let mut names = STACK_NAMES.to_vec();
        names.sort();
        names.dedup();
        assert_eq!(names.len(), STACK_NAMES.len(), "STACK_NAMES should have no duplicates");
    }
}
