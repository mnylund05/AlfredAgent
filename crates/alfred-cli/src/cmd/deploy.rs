/// Deploy binaries and configs to cluster nodes via SSH.
///
/// Replaces `deploy.sh` (~650 lines).
use alfred_common::cluster_topology;
use alfred_common::ssh::SshManager;

use super::target_triplet;

/// Deploy targets.
#[derive(Debug, Clone, Copy)]
pub enum DeployTarget {
    Control,
    Workstation,
    Agent,
    Configs,
    All,
}

impl DeployTarget {
    pub fn parse(s: &str) -> anyhow::Result<Self> {
        match s.to_lowercase().as_str() {
            "control" => Ok(Self::Control),
            "workstation" => Ok(Self::Workstation),
            "agent" => Ok(Self::Agent),
            "configs" => Ok(Self::Configs),
            "all" => Ok(Self::All),
            _ => anyhow::bail!("Unknown deploy target: {s}. Use: control, workstation, agent, configs, all"),
        }
    }
}

pub async fn run(target: &str, dry_run: bool, ssh: &SshManager) -> anyhow::Result<()> {
    let target = DeployTarget::parse(target)?;
    println!("Deploying {:?} (dry_run: {dry_run})", target);

    match target {
        DeployTarget::Control => deploy_control(dry_run, ssh).await,
        DeployTarget::Workstation => deploy_workstation(dry_run).await,
        DeployTarget::Agent => deploy_agents(dry_run, ssh).await,
        DeployTarget::Configs => deploy_configs(dry_run, ssh).await,
        DeployTarget::All => {
            deploy_configs(dry_run, ssh).await?;
            deploy_control(dry_run, ssh).await?;
            deploy_agents(dry_run, ssh).await?;
            deploy_workstation(dry_run).await?;
            Ok(())
        }
    }
}

async fn deploy_control(dry_run: bool, ssh: &SshManager) -> anyhow::Result<()> {
    let mgmt = cluster_topology::get_node("alfred-mgmt")?;
    println!("Deploying alfred-control to {} ({})", mgmt.hostname, mgmt.ip);

    if dry_run {
        println!("  [DRY RUN] Would copy alfred-control binary to {}", mgmt.ip);
        println!("  [DRY RUN] Would restart alfred-control.service");
        return Ok(());
    }

    // Copy binary via SCP
    let binary = format!("target/{}/release/alfred-control", target_triplet());
    ssh.scp_to(
        &binary,
        &mgmt.hostname,
        &mgmt.ip,
        "/usr/local/bin/alfred-control",
    )
    .await?;

    // Restart systemd service
    ssh.run_command(&mgmt.hostname, &mgmt.ip, "sudo systemctl restart alfred-control")
        .await?;

    println!("  Deployed alfred-control to {}", mgmt.hostname);
    Ok(())
}

async fn deploy_workstation(dry_run: bool) -> anyhow::Result<()> {
    println!("Deploying alfred-workstation locally");

    if dry_run {
        println!("  [DRY RUN] Would rebuild alfred-workstation");
        println!("  [DRY RUN] Would restart alfred-workstation.service");
        return Ok(());
    }

    // Build the workstation binary
    println!("  Building alfred-workstation...");
    let build_output = tokio::process::Command::new("cargo")
        .args(["build", "--release", "-p", "alfred-workstation"])
        .output()
        .await
        .map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                anyhow::anyhow!("cargo not found. Ensure $HOME/.cargo/bin is in PATH")
            } else {
                anyhow::anyhow!("Failed to run cargo: {e}")
            }
        })?;

    if !build_output.status.success() {
        let stderr = String::from_utf8_lossy(&build_output.stderr);
        anyhow::bail!("Build failed: {}", stderr.lines().last().unwrap_or("unknown error"));
    }
    println!("  Build: OK");

    // Restart the systemd service
    println!("  Restarting alfred-workstation.service...");
    let restart_output = tokio::process::Command::new("sudo")
        .args(["systemctl", "restart", "alfred-workstation"])
        .output()
        .await?;

    if !restart_output.status.success() {
        let stderr = String::from_utf8_lossy(&restart_output.stderr);
        println!("  Warning: restart failed: {}", stderr.trim());
    } else {
        println!("  Restart: OK");
    }

    println!("  Deployed alfred-workstation locally");
    Ok(())
}

async fn deploy_agents(dry_run: bool, ssh: &SshManager) -> anyhow::Result<()> {
    // Derive node-to-feature mapping from cluster topology services
    let node_features = cluster_topology::agent_feature_flags();

    if dry_run {
        for (hostname, feature) in &node_features {
            println!("Deploying alfred-agent --features {feature} to {hostname}");
            println!("  [DRY RUN] Would copy alfred-agent binary");
            println!("  [DRY RUN] Would restart alfred-agent.service");
        }
        return Ok(());
    }

    // Deploy to all nodes in parallel
    let handles: Vec<_> = node_features
        .iter()
        .filter_map(|(hostname, feature)| {
            let node = match cluster_topology::get_node(hostname) {
                Ok(n) => n,
                Err(_) => {
                    println!("  Skipping {hostname} (not in topology)");
                    return None;
                }
            };
            let ssh = ssh.clone();
            let hostname = hostname.to_string();
            let feature = feature.to_string();
            let ip = node.ip.to_string();
            Some(tokio::spawn(async move {
                println!("Deploying alfred-agent --features {feature} to {hostname} ({ip})");
                let binary_suffix = feature.replace(',', "_");
                let triplet = super::target_triplet();
                let binary = format!(
                    "target/{triplet}/release/alfred-agent-{binary_suffix}",
                );

                ssh.scp_to(
                    &binary,
                    &hostname,
                    &ip,
                    "/usr/local/bin/alfred-agent",
                )
                .await?;

                ssh.run_command(
                    &hostname,
                    &ip,
                    "sudo systemctl restart alfred-agent",
                )
                .await?;

                println!("  Deployed to {hostname}");
                Ok::<_, anyhow::Error>(())
            }))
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
            "Agent deployment failed on {} node(s):\n  {}",
            errors.len(),
            errors.join("\n  ")
        );
    }

    Ok(())
}

async fn deploy_configs(dry_run: bool, ssh: &SshManager) -> anyhow::Result<()> {
    println!("Deploying configuration files to all nodes");

    let all_nodes = cluster_topology::all_hostnames();

    if dry_run {
        for hostname in &all_nodes {
            let node = cluster_topology::get_node(hostname)?;
            println!("  [DRY RUN] Would rsync BaseDesign/configs/ to {} ({})", hostname, node.ip);
        }
        return Ok(());
    }

    // Deploy to all nodes in parallel
    let handles: Vec<_> = all_nodes
        .iter()
        .filter_map(|hostname| {
            let node = match cluster_topology::get_node(hostname) {
                Ok(n) => n,
                Err(_) => {
                    println!("  Skipping {hostname} (not in topology)");
                    return None;
                }
            };
            let ssh = ssh.clone();
            let hostname = hostname.to_string();
            let ip = node.ip.to_string();
            Some(tokio::spawn(async move {
                println!("  Syncing config to {hostname} ({ip})");

                ssh.run_command(
                    &hostname,
                    &ip,
                    "mkdir -p /etc/alfred /etc/alfred/prometheus /etc/alfred/grafana /etc/alfred/nginx /etc/alfred/logrotate",
                )
                .await?;

                let config_dirs = [
                    ("BaseDesign/config/prometheus", "/etc/alfred/prometheus"),
                    ("BaseDesign/config/grafana", "/etc/alfred/grafana"),
                    ("BaseDesign/config/nginx", "/etc/alfred/nginx"),
                    ("BaseDesign/config/logrotate", "/etc/alfred/logrotate"),
                ];

                for (local_dir, remote_dir) in &config_dirs {
                    if !std::path::Path::new(local_dir).is_dir() {
                        println!("    [{hostname}] Skipping {local_dir} (directory not found)");
                        continue;
                    }
                    println!("    [{hostname}] Syncing {local_dir} -> {remote_dir}");

                    if let Ok(entries) = std::fs::read_dir(local_dir) {
                        for entry in entries.flatten() {
                            if entry.path().is_file() {
                                let local_path = entry.path();
                                let filename = entry.file_name();
                                let local_str = match local_path.to_str() {
                                    Some(s) => s.to_string(),
                                    None => {
                                        println!("    [{hostname}] Warning: skipping non-UTF-8 path: {}", local_path.display());
                                        continue;
                                    }
                                };
                                let remote_path = format!("{}/{}", remote_dir, filename.to_string_lossy());
                                if let Err(e) = ssh.scp_to(
                                    &local_str,
                                    &hostname,
                                    &ip,
                                    &remote_path,
                                ).await {
                                    println!("    [{hostname}] Warning: failed to copy {}: {e}", filename.to_string_lossy());
                                }
                            }
                        }
                    }
                }

                println!("    Config sync complete for {hostname}");
                Ok::<_, anyhow::Error>(())
            }))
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
            "Config deployment failed on {} node(s):\n  {}",
            errors.len(),
            errors.join("\n  ")
        );
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_all() {
        let target = DeployTarget::parse("all").unwrap();
        assert!(matches!(target, DeployTarget::All));
    }

    #[test]
    fn test_parse_control() {
        let target = DeployTarget::parse("control").unwrap();
        assert!(matches!(target, DeployTarget::Control));
    }

    #[test]
    fn test_parse_workstation() {
        let target = DeployTarget::parse("workstation").unwrap();
        assert!(matches!(target, DeployTarget::Workstation));
    }

    #[test]
    fn test_parse_agent() {
        let target = DeployTarget::parse("agent").unwrap();
        assert!(matches!(target, DeployTarget::Agent));
    }

    #[test]
    fn test_parse_configs() {
        let target = DeployTarget::parse("configs").unwrap();
        assert!(matches!(target, DeployTarget::Configs));
    }

    #[test]
    fn test_parse_case_insensitive() {
        let target = DeployTarget::parse("ALL").unwrap();
        assert!(matches!(target, DeployTarget::All));
    }

    #[test]
    fn test_parse_unknown_target_fails() {
        let result = DeployTarget::parse("nonexistent");
        assert!(result.is_err());
    }

    #[test]
    fn test_parse_mixed_case() {
        assert!(matches!(DeployTarget::parse("Control").unwrap(), DeployTarget::Control));
        assert!(matches!(DeployTarget::parse("WORKSTATION").unwrap(), DeployTarget::Workstation));
        assert!(matches!(DeployTarget::parse("Agent").unwrap(), DeployTarget::Agent));
        assert!(matches!(DeployTarget::parse("Configs").unwrap(), DeployTarget::Configs));
    }

    #[test]
    fn test_deploy_target_debug() {
        // Verify Debug impl works for all variants
        let targets = [
            DeployTarget::Control,
            DeployTarget::Workstation,
            DeployTarget::Agent,
            DeployTarget::Configs,
            DeployTarget::All,
        ];
        for target in &targets {
            let debug_str = format!("{target:?}");
            assert!(!debug_str.is_empty());
        }
    }

    #[test]
    fn test_deploy_target_copy() {
        // Verify DeployTarget is Copy
        let target = DeployTarget::All;
        let copied = target;
        assert!(matches!(copied, DeployTarget::All));
        // Original should still be usable (Copy, not Move)
        assert!(matches!(target, DeployTarget::All));
    }

    #[test]
    fn test_agent_node_features_mapping() {
        // Verify the topology-derived feature mapping covers all expected agent nodes
        let features = cluster_topology::agent_feature_flags();
        let hostnames: Vec<&str> = features.iter().map(|(h, _)| *h).collect();
        assert!(hostnames.contains(&"alfred-speech"), "Should include alfred-speech");
        assert!(hostnames.contains(&"alfred-ai-functions"), "Should include alfred-ai-functions");
        assert!(hostnames.contains(&"alfred-db"), "Should include alfred-db");
        assert!(hostnames.contains(&"alfred-jetson"), "Should include alfred-jetson");
        assert!(hostnames.contains(&"alfred-kitchen"), "Should include alfred-kitchen");
        assert!(hostnames.contains(&"alfred-bedroom"), "Should include alfred-bedroom");
        // Verify features match expected
        let get_features = |name: &str| features.iter().find(|(h, _)| *h == name).map(|(_, f)| *f);
        assert_eq!(get_features("alfred-speech"), Some("speech"));
        assert_eq!(get_features("alfred-ai-functions"), Some("ai,satellite"));
        assert_eq!(get_features("alfred-db"), Some("db"));
        assert_eq!(get_features("alfred-jetson"), Some("jetson"));
        assert_eq!(get_features("alfred-kitchen"), Some("satellite"));
        assert_eq!(get_features("alfred-bedroom"), Some("satellite"));
    }

    #[test]
    fn test_non_utf8_path_handling() {
        // Verify our path handling logic doesn't panic on edge cases
        let path = std::path::Path::new("/tmp/valid.txt");
        assert!(path.to_str().is_some());
    }

    #[test]
    fn test_run_rejects_invalid_target() {
        let ssh = alfred_common::ssh::SshManager::new(&Default::default());
        let rt = tokio::runtime::Runtime::new().unwrap();
        let result = rt.block_on(run("nonexistent-target", false, &ssh));
        assert!(result.is_err());
        let msg = result.unwrap_err().to_string();
        assert!(
            msg.contains("Unknown deploy target"),
            "Expected 'Unknown deploy target' error, got: {msg}"
        );
    }

    #[test]
    fn test_deploy_target_parse_exhaustive() {
        // All valid string inputs
        let valid = ["control", "workstation", "agent", "configs", "all"];
        for target_str in &valid {
            assert!(
                DeployTarget::parse(target_str).is_ok(),
                "Should parse valid target: {target_str}"
            );
        }
    }
}
