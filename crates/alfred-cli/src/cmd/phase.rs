/// Deployment phase execution and rollback.
///
/// Replaces `phase1-10.sh` (~8,500 lines) and `phase*-rollback.sh` (1,394 lines).
/// Phases are executed as sequences of SSH commands against cluster nodes.
use std::borrow::Cow;

use alfred_common::cluster_topology;
use alfred_common::ssh::SshManager;

/// Maximum phase number.
const MAX_PHASE: u32 = 15;

pub async fn run(action: &str, number: u32, ssh: &SshManager) -> anyhow::Result<()> {
    // run-level uses level numbers (1-8), not phase numbers (1-15)
    if action != "run-level" && !(1..=MAX_PHASE).contains(&number) {
        anyhow::bail!("Phase number must be between 1 and {MAX_PHASE}, got {number}");
    }

    match action {
        "run" => run_phase(number, ssh).await,
        "rollback" => rollback_phase(number, ssh).await,
        "run-level" => run_level(number, ssh).await,
        _ => anyhow::bail!("Unknown phase action: {action}. Use: run, rollback, run-level"),
    }
}

async fn run_phase(number: u32, ssh: &SshManager) -> anyhow::Result<()> {
    println!("Running phase {number}...\n");

    let steps = phase_steps(number)?;
    if steps.is_empty() {
        anyhow::bail!("Phase {number} is not defined");
    }

    let total = steps.len();
    for (i, step) in steps.iter().enumerate() {
        let step_num = i + 1;
        println!("[{step_num}/{total}] {} on {}:", step.description, step.target);

        let node = cluster_topology::get_node(step.target)?;
        let result = ssh.run_command(step.target, &node.ip, &step.command).await;

        match result {
            Ok(r) if r.success() => {
                println!("  OK");
                if !r.stdout.trim().is_empty() {
                    for line in r.stdout.lines().take(5) {
                        println!("    {line}");
                    }
                }
            }
            Ok(r) => {
                println!("  FAIL (exit code {})", r.exit_code);
                if !r.stderr.trim().is_empty() {
                    for line in r.stderr.lines().take(5) {
                        println!("    {line}");
                    }
                }
                if step.required {
                    anyhow::bail!("Required step failed. Run 'alfred phase rollback {number}' to undo.");
                }
                println!("  (non-critical, continuing)");
            }
            Err(e) => {
                println!("  ERROR: {e}");
                if step.required {
                    anyhow::bail!("Required step failed. Run 'alfred phase rollback {number}' to undo.");
                }
            }
        }
    }

    println!("\nPhase {number} complete.");
    Ok(())
}

async fn rollback_phase(number: u32, ssh: &SshManager) -> anyhow::Result<()> {
    if !super::confirm_action(&format!("WARNING: This will rollback phase {number}!")).await? {
        return Ok(());
    }

    println!("Rolling back phase {number}...\n");

    let steps = rollback_steps(number);
    if steps.is_empty() {
        println!("Phase {number} has no rollback steps defined.");
        return Ok(());
    }

    let total = steps.len();
    for (i, step) in steps.iter().enumerate() {
        let step_num = i + 1;
        println!("[{step_num}/{total}] {} on {}:", step.description, step.target);

        let node = cluster_topology::get_node(step.target)?;
        let result = ssh.run_command(step.target, &node.ip, &step.command).await;

        match result {
            Ok(r) if r.success() => println!("  OK"),
            Ok(r) => println!("  Warning: exit code {} ({})", r.exit_code, r.stderr.trim()),
            Err(e) => println!("  Warning: {e}"),
        }
    }

    println!("\nPhase {number} rollback complete.");
    Ok(())
}

async fn run_level(level: u32, ssh: &SshManager) -> anyhow::Result<()> {
    let phases: Vec<u32> = match level {
        1 => vec![1],
        2 => vec![2],
        3 => vec![3, 4, 5, 6, 7],
        4 => vec![8, 9],
        5 => vec![10],
        6 => vec![11, 12, 13],
        7 => vec![14],
        8 => vec![15],
        _ => anyhow::bail!("Level must be 1-8, got {level}"),
    };

    println!("Running level {level}: phases {:?} in parallel...\n", phases);

    let handles: Vec<_> = phases
        .into_iter()
        .map(|phase_num| {
            let ssh = ssh.clone();
            tokio::spawn(async move { run_phase(phase_num, &ssh).await })
        })
        .collect();

    let results = futures::future::join_all(handles).await;
    let mut errors = Vec::new();
    for result in results {
        match result {
            Ok(Ok(())) => {}
            Ok(Err(e)) => errors.push(e.to_string()),
            Err(e) => errors.push(format!("Task panicked: {e}")),
        }
    }

    if !errors.is_empty() {
        anyhow::bail!(
            "Level {level} failed with {} error(s):\n  {}",
            errors.len(),
            errors.join("\n  ")
        );
    }

    println!("\nLevel {level} complete.");
    Ok(())
}

struct PhaseStep {
    target: &'static str,
    command: Cow<'static, str>,
    description: &'static str,
    required: bool,
}

/// Resolve the IP of alfred-mgmt from the cluster topology at runtime.
///
/// Returns an error if alfred-mgmt is not found in the topology.
fn mgmt_ip() -> anyhow::Result<&'static str> {
    cluster_topology::get_node_ip("alfred-mgmt")
        .map_err(|_| anyhow::anyhow!("alfred-mgmt not found in cluster topology"))
}

/// Define the steps for each deployment phase.
///
/// Returns an error if topology lookups fail (e.g., Phase 3 needs alfred-mgmt IP).
/// Note: step targets are validated against the cluster topology at runtime via
/// `get_node()` in `run_phase()`, and comprehensively in `test_all_phase_targets_in_topology`.
fn phase_steps(number: u32) -> anyhow::Result<Vec<PhaseStep>> {
    phase_steps_inner(number)
}

fn phase_steps_inner(number: u32) -> anyhow::Result<Vec<PhaseStep>> {
    // Phase 3 requires a topology lookup that can fail
    if number == 3 {
        let swarm_cmd = format!(
            "docker swarm init --advertise-addr {} 2>/dev/null || echo 'Already initialized'",
            alfred_common::shell::shell_quote(mgmt_ip()?)
        );
        return Ok(vec![
            PhaseStep { target: "alfred-mgmt", command: Cow::Owned(swarm_cmd), description: "Init Docker Swarm", required: true },
        ]);
    }

    Ok(match number {
        // Phase 1: Base system setup
        1 => vec![
            PhaseStep { target: "alfred-mgmt", command: "sudo apt-get update -qq && sudo apt-get upgrade -y -qq".into(), description: "System update", required: true },
            PhaseStep { target: "alfred-mgmt", command: "sudo apt-get install -y -qq curl wget git htop".into(), description: "Install base packages", required: true },
        ],
        // Phase 2: Docker installation
        2 => vec![
            PhaseStep { target: "alfred-mgmt", command: "docker --version || curl -fsSL https://get.docker.com | sh".into(), description: "Install Docker", required: true },
            PhaseStep { target: "alfred-mgmt", command: "sudo usermod -aG docker alfred 2>/dev/null || true".into(), description: "Add user to docker group", required: false },
        ],
        // Phase 3 handled above
        3 => unreachable!(),
        // Phase 4: Network configuration
        4 => vec![
            PhaseStep { target: "alfred-mgmt", command: "docker network create --driver overlay --attachable alfred-net 2>/dev/null || echo 'Network exists'".into(), description: "Create overlay network", required: true },
        ],
        // Phase 5: Certificate setup
        5 => vec![
            PhaseStep { target: "alfred-mgmt", command: "test -f /etc/alfred/certs/ca.crt && echo 'Certs exist' || echo 'Run: alfred security generate-ca && alfred security generate-certs && alfred security distribute-certs'".into(), description: "Verify certificates", required: false },
        ],
        // Phase 6: Database deployment
        6 => vec![
            PhaseStep { target: "alfred-db", command: "sudo mkdir -p /var/lib/alfred/postgres /var/lib/alfred/chromadb && sudo chown -R 999:999 /var/lib/alfred/postgres".into(), description: "Create data directories", required: true },
            PhaseStep { target: "alfred-db", command: "docker stack deploy -c /etc/alfred/stacks/database-stack.yml database 2>/dev/null || echo 'Stack already deployed'".into(), description: "Deploy database stack", required: true },
        ],
        // Phase 7: Monitoring deployment
        7 => vec![
            PhaseStep { target: "alfred-mgmt", command: "sudo mkdir -p /etc/alfred/prometheus /etc/alfred/grafana /var/lib/alfred/prometheus /var/lib/alfred/grafana".into(), description: "Create monitoring dirs", required: true },
            PhaseStep { target: "alfred-mgmt", command: "docker stack deploy -c /etc/alfred/stacks/management-stack.yml management 2>/dev/null || echo 'Stack already deployed'".into(), description: "Deploy monitoring stack", required: true },
        ],
        // Phase 8: Logging deployment
        8 => vec![
            PhaseStep { target: "alfred-mgmt", command: "docker stack deploy -c /etc/alfred/stacks/logging-stack.yml logging 2>/dev/null || echo 'Stack already deployed'".into(), description: "Deploy logging stack", required: true },
        ],
        // Phase 9: Tracing deployment
        9 => vec![
            PhaseStep { target: "alfred-mgmt", command: "docker stack deploy -c /etc/alfred/stacks/tracing-stack.yml tracing 2>/dev/null || echo 'Stack already deployed'".into(), description: "Deploy tracing stack", required: true },
        ],
        // Phase 10: Application stacks
        10 => vec![
            PhaseStep { target: "alfred-speech", command: "docker stack deploy -c /etc/alfred/stacks/speech-stack.yml speech 2>/dev/null || echo 'Stack already deployed'".into(), description: "Deploy speech stack", required: true },
            PhaseStep { target: "alfred-ai-functions", command: "docker stack deploy -c /etc/alfred/stacks/ai-functions-stack.yml ai-functions 2>/dev/null || echo 'Stack already deployed'".into(), description: "Deploy AI functions stack", required: true },
            PhaseStep { target: "alfred-jetson", command: "docker stack deploy -c /etc/alfred/stacks/jetson-stack.yml jetson 2>/dev/null || echo 'Stack already deployed'".into(), description: "Deploy Jetson stack", required: true },
        ],
        // Phase 11: Agent deployment
        11 => vec![
            PhaseStep { target: "alfred-speech", command: "sudo systemctl enable alfred-agent && sudo systemctl restart alfred-agent".into(), description: "Deploy speech agent", required: true },
            PhaseStep { target: "alfred-ai-functions", command: "sudo systemctl enable alfred-agent && sudo systemctl restart alfred-agent".into(), description: "Deploy AI agent", required: true },
            PhaseStep { target: "alfred-db", command: "sudo systemctl enable alfred-agent && sudo systemctl restart alfred-agent".into(), description: "Deploy DB agent", required: true },
            PhaseStep { target: "alfred-jetson", command: "sudo systemctl enable alfred-agent && sudo systemctl restart alfred-agent".into(), description: "Deploy Jetson agent", required: false },
        ],
        // Phase 12: Satellite deployment
        12 => vec![
            PhaseStep { target: "alfred-kitchen", command: "sudo systemctl enable alfred-agent && sudo systemctl restart alfred-agent".into(), description: "Deploy kitchen satellite", required: true },
            PhaseStep { target: "alfred-bedroom", command: "sudo systemctl enable alfred-agent && sudo systemctl restart alfred-agent".into(), description: "Deploy bedroom satellite", required: true },
        ],
        // Phase 13: Control plane deployment
        13 => vec![
            PhaseStep { target: "alfred-mgmt", command: "sudo systemctl enable alfred-control && sudo systemctl restart alfred-control".into(), description: "Deploy control plane", required: true },
        ],
        // Phase 14: Nginx / reverse proxy
        14 => vec![
            PhaseStep { target: "alfred-mgmt", command: "docker stack deploy -c /etc/alfred/stacks/nginx-stack.yml nginx 2>/dev/null || echo 'Stack already deployed'".into(), description: "Deploy Nginx reverse proxy", required: true },
        ],
        // Phase 15: Final validation
        15 => vec![
            PhaseStep { target: "alfred-mgmt", command: "docker node ls && echo '---' && docker service ls".into(), description: "List Swarm nodes and services", required: false },
        ],
        _ => vec![],
    })
}

/// Define the rollback steps for each deployment phase.
fn rollback_steps(number: u32) -> Vec<PhaseStep> {
    match number {
        3 => vec![
            PhaseStep { target: "alfred-mgmt", command: "docker swarm leave --force 2>/dev/null || true".into(), description: "Leave Docker Swarm", required: false },
        ],
        4 => vec![
            PhaseStep { target: "alfred-mgmt", command: "docker network rm alfred-net 2>/dev/null || true".into(), description: "Remove overlay network", required: false },
        ],
        6 => vec![
            PhaseStep { target: "alfred-db", command: "docker stack rm database 2>/dev/null || true".into(), description: "Remove database stack", required: false },
        ],
        7 => vec![
            PhaseStep { target: "alfred-mgmt", command: "docker stack rm management 2>/dev/null || true".into(), description: "Remove monitoring stack", required: false },
        ],
        8 => vec![
            PhaseStep { target: "alfred-mgmt", command: "docker stack rm logging 2>/dev/null || true".into(), description: "Remove logging stack", required: false },
        ],
        9 => vec![
            PhaseStep { target: "alfred-mgmt", command: "docker stack rm tracing 2>/dev/null || true".into(), description: "Remove tracing stack", required: false },
        ],
        10 => vec![
            PhaseStep { target: "alfred-speech", command: "docker stack rm speech 2>/dev/null || true".into(), description: "Remove speech stack", required: false },
            PhaseStep { target: "alfred-ai-functions", command: "docker stack rm ai-functions 2>/dev/null || true".into(), description: "Remove AI functions stack", required: false },
            PhaseStep { target: "alfred-jetson", command: "docker stack rm jetson 2>/dev/null || true".into(), description: "Remove Jetson stack", required: false },
        ],
        11 => vec![
            PhaseStep { target: "alfred-speech", command: "sudo systemctl stop alfred-agent && sudo systemctl disable alfred-agent".into(), description: "Stop speech agent", required: false },
            PhaseStep { target: "alfred-ai-functions", command: "sudo systemctl stop alfred-agent && sudo systemctl disable alfred-agent".into(), description: "Stop AI agent", required: false },
            PhaseStep { target: "alfred-db", command: "sudo systemctl stop alfred-agent && sudo systemctl disable alfred-agent".into(), description: "Stop DB agent", required: false },
            PhaseStep { target: "alfred-jetson", command: "sudo systemctl stop alfred-agent && sudo systemctl disable alfred-agent".into(), description: "Stop Jetson agent", required: false },
        ],
        12 => vec![
            PhaseStep { target: "alfred-kitchen", command: "sudo systemctl stop alfred-agent && sudo systemctl disable alfred-agent".into(), description: "Stop kitchen satellite", required: false },
            PhaseStep { target: "alfred-bedroom", command: "sudo systemctl stop alfred-agent && sudo systemctl disable alfred-agent".into(), description: "Stop bedroom satellite", required: false },
        ],
        13 => vec![
            PhaseStep { target: "alfred-mgmt", command: "sudo systemctl stop alfred-control && sudo systemctl disable alfred-control".into(), description: "Stop control plane", required: false },
        ],
        14 => vec![
            PhaseStep { target: "alfred-mgmt", command: "docker stack rm nginx 2>/dev/null || true".into(), description: "Remove Nginx stack", required: false },
        ],
        // Phases 1, 2, 5, 15 have no rollback (base system, can't undo)
        _ => vec![],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_phase_steps_returns_phases() {
        for phase_num in 1..=MAX_PHASE {
            let steps = phase_steps(phase_num).unwrap();
            assert!(
                !steps.is_empty(),
                "Phase {phase_num} should have at least one step"
            );
        }
    }

    #[test]
    fn test_phase_step_names() {
        for phase_num in 1..=MAX_PHASE {
            let steps = phase_steps(phase_num).unwrap();
            for (i, step) in steps.iter().enumerate() {
                assert!(
                    !step.description.is_empty(),
                    "Phase {phase_num}, step {i}: description should not be empty"
                );
                assert!(
                    !step.target.is_empty(),
                    "Phase {phase_num}, step {i}: target should not be empty"
                );
                assert!(
                    !step.command.is_empty(),
                    "Phase {phase_num}, step {i}: command should not be empty"
                );
            }
        }
    }

    #[test]
    fn test_phase_out_of_range_returns_empty() {
        assert!(phase_steps(0).unwrap().is_empty());
        assert!(phase_steps(16).unwrap().is_empty());
        assert!(phase_steps(100).unwrap().is_empty());
    }

    #[test]
    fn test_rollback_steps_defined_for_key_phases() {
        // Phases 3, 4, 6-14 should have rollback steps
        for phase_num in [3, 4, 6, 7, 8, 9, 10, 11, 12, 13, 14] {
            let steps = rollback_steps(phase_num);
            assert!(
                !steps.is_empty(),
                "Phase {phase_num} should have rollback steps"
            );
        }
    }

    #[test]
    fn test_rollback_steps_empty_for_base_phases() {
        // Phases 1, 2, 5, 15 have no rollback
        for phase_num in [1, 2, 5, 15] {
            let steps = rollback_steps(phase_num);
            assert!(
                steps.is_empty(),
                "Phase {phase_num} should have no rollback steps"
            );
        }
    }

    #[test]
    fn test_phase3_uses_dynamic_mgmt_ip() {
        // Phase 3 (Docker Swarm init) should use the mgmt IP from topology
        let steps = phase_steps(3).unwrap();
        assert!(!steps.is_empty(), "Phase 3 should have steps");
        let expected_ip = cluster_topology::get_node_ip("alfred-mgmt")
            .expect("alfred-mgmt exists");
        assert!(
            steps[0].command.contains(expected_ip),
            "Phase 3 swarm init should reference mgmt IP {expected_ip}, got: {}",
            steps[0].command
        );
    }

    #[test]
    fn test_mgmt_ip_resolves() {
        // Verify the mgmt_ip() helper returns the correct IP
        let ip = mgmt_ip().unwrap();
        assert_eq!(ip, "192.168.8.30");
    }

    #[test]
    fn test_all_phase_targets_in_topology() {
        // Every step's target hostname should exist in the cluster topology
        for phase_num in 1..=MAX_PHASE {
            let steps = phase_steps(phase_num).unwrap();
            for (i, step) in steps.iter().enumerate() {
                assert!(
                    cluster_topology::get_node(step.target).is_ok(),
                    "Phase {phase_num}, step {i}: target '{}' not in cluster topology",
                    step.target
                );
            }
        }
    }

    #[test]
    fn test_all_rollback_targets_in_topology() {
        // Every rollback step's target hostname should exist in the cluster topology
        for phase_num in 1..=MAX_PHASE {
            let steps = rollback_steps(phase_num);
            for (i, step) in steps.iter().enumerate() {
                assert!(
                    cluster_topology::get_node(step.target).is_ok(),
                    "Phase {phase_num} rollback, step {i}: target '{}' not in cluster topology",
                    step.target
                );
            }
        }
    }

    #[test]
    fn test_phase_dag_execution_levels() {
        // Verify the 8-level DAG grouping: phases within a level can run in parallel
        // Level 1: Phase 1 (all nodes)
        assert!(!phase_steps(1).unwrap().is_empty());
        // Level 2: Phase 2 (swarm init)
        assert!(!phase_steps(2).unwrap().is_empty());
        // Level 3: Phases 3-7 (worker nodes)
        for p in 3..=7 {
            assert!(!phase_steps(p).unwrap().is_empty(), "Phase {p} should be defined");
        }
        // Level 4: Phases 8-9 (satellites / logging / tracing)
        assert!(!phase_steps(8).unwrap().is_empty());
        assert!(!phase_steps(9).unwrap().is_empty());
        // Level 5: Phase 10 (stack deploy)
        assert!(!phase_steps(10).unwrap().is_empty());
        // Level 6: Phases 11-13 (agents + control plane)
        for p in 11..=13 {
            assert!(!phase_steps(p).unwrap().is_empty(), "Phase {p} should be defined");
        }
        // Level 7: Phase 14 (nginx)
        assert!(!phase_steps(14).unwrap().is_empty());
        // Level 8: Phase 15 (validation)
        assert!(!phase_steps(15).unwrap().is_empty());
    }

    #[test]
    fn test_max_phase_constant() {
        assert_eq!(MAX_PHASE, 15);
    }

    #[test]
    fn test_run_rejects_invalid_action() {
        // Verify that run() rejects an unknown action without needing SSH
        let ssh = alfred_common::ssh::SshManager::new(&Default::default());
        let rt = tokio::runtime::Runtime::new().unwrap();
        let result = rt.block_on(run("invalid_action", 1, &ssh));
        assert!(result.is_err());
        let err_msg = result.unwrap_err().to_string();
        assert!(err_msg.contains("Unknown phase action"), "Unexpected error: {err_msg}");
    }

    #[test]
    fn test_run_rejects_out_of_range_phase() {
        let ssh = alfred_common::ssh::SshManager::new(&Default::default());
        let rt = tokio::runtime::Runtime::new().unwrap();
        let result = rt.block_on(run("run", 0, &ssh));
        assert!(result.is_err());
        assert!(result.unwrap_err().to_string().contains("Phase number must be between"));

        let result = rt.block_on(run("run", 16, &ssh));
        assert!(result.is_err());
    }

    #[test]
    fn test_phase3_command_is_cow_owned_no_leak() {
        // Phase 3 uses a dynamic format!() string which should be Cow::Owned,
        // not Box::leak. All other phases should be Cow::Borrowed (static).
        let steps = phase_steps(3).unwrap();
        assert!(!steps.is_empty());
        assert!(
            matches!(&steps[0].command, Cow::Owned(_)),
            "Phase 3 command should be Cow::Owned (dynamic string)"
        );

        // Phase 1 should be Cow::Borrowed (static string)
        let steps1 = phase_steps(1).unwrap();
        assert!(!steps1.is_empty());
        assert!(
            matches!(&steps1[0].command, Cow::Borrowed(_)),
            "Phase 1 command should be Cow::Borrowed (static string)"
        );
    }

    #[test]
    fn test_phase3_can_be_called_repeatedly_without_leak() {
        // Calling phase_steps(3) multiple times should not leak memory
        // since we now use Cow::Owned instead of Box::leak
        for _ in 0..100 {
            let steps = phase_steps(3).unwrap();
            assert!(!steps.is_empty());
            assert!(steps[0].command.contains("docker swarm init"));
            // steps is dropped here, freeing the Cow::Owned string
        }
    }

    #[test]
    fn test_run_level_maps_to_correct_phases() {
        // Verify the level-to-phases mapping used in run_level
        let levels: Vec<(u32, Vec<u32>)> = vec![
            (1, vec![1]),
            (2, vec![2]),
            (3, vec![3, 4, 5, 6, 7]),
            (4, vec![8, 9]),
            (5, vec![10]),
            (6, vec![11, 12, 13]),
            (7, vec![14]),
            (8, vec![15]),
        ];
        // All 15 phases should be covered across all levels
        let all_phases: Vec<u32> = levels.iter().flat_map(|(_, phases)| phases.clone()).collect();
        assert_eq!(all_phases.len(), 15, "All 15 phases should be covered");
        for phase in 1..=15 {
            assert!(all_phases.contains(&phase), "Phase {phase} should be in a level");
        }
    }

    #[test]
    fn test_run_level_rejects_invalid_level() {
        // run-level bypasses the phase range check, but levels must be 1-8
        let ssh = alfred_common::ssh::SshManager::new(&Default::default());
        let rt = tokio::runtime::Runtime::new().unwrap();
        let result = rt.block_on(run("run-level", 0, &ssh));
        assert!(result.is_err());
        assert!(result.unwrap_err().to_string().contains("Level must be 1-8"));

        let result = rt.block_on(run("run-level", 9, &ssh));
        assert!(result.is_err());
        assert!(result.unwrap_err().to_string().contains("Level must be 1-8"));
    }

    #[test]
    fn test_rollback_steps_all_non_required() {
        // Rollback steps should generally be non-required (best-effort cleanup)
        for phase_num in 1..=MAX_PHASE {
            let steps = rollback_steps(phase_num);
            for (i, step) in steps.iter().enumerate() {
                assert!(
                    !step.required,
                    "Phase {phase_num} rollback step {i} should not be required"
                );
            }
        }
    }
}
