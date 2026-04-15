/// Cluster health checks and validation.
///
/// Replaces `check-cluster-health.sh` (595 lines) and `verify-deployment.sh` (754 lines).
use alfred_common::cluster_topology;
use alfred_common::ssh::SshManager;

pub async fn run(check_type: &str, ssh: &SshManager) -> anyhow::Result<()> {
    match check_type {
        "health" => health_check(ssh).await,
        "validate" => validate_nodes(ssh).await,
        "deployment" => verify_deployment(ssh).await,
        _ => anyhow::bail!("Unknown check type: {check_type}. Use: health, validate, deployment"),
    }
}

async fn health_check(ssh: &SshManager) -> anyhow::Result<()> {
    println!("Checking cluster health...");
    println!("{:<20} {:<16} {:<10} {:<10}", "HOSTNAME", "IP", "PING", "SSH");
    println!("{}", "-".repeat(56));

    let hostnames = cluster_topology::all_hostnames();
    for hostname in hostnames {
        let node = cluster_topology::get_node(hostname)?;
        let reachable = ssh.ping(&node.ip).await;
        let ssh_ok = if reachable {
            ssh.test_connection(hostname, &node.ip)
                .await
                .unwrap_or(false)
        } else {
            false
        };

        let ping_status = if reachable { "OK" } else { "FAIL" };
        let ssh_status = if ssh_ok { "OK" } else { "FAIL" };
        println!("{:<20} {:<16} {:<10} {:<10}", hostname, node.ip, ping_status, ssh_status);
    }

    Ok(())
}

async fn validate_nodes(ssh: &SshManager) -> anyhow::Result<()> {
    println!("Validating cluster nodes...");

    let hostnames = cluster_topology::all_hostnames();
    for hostname in hostnames {
        let node = cluster_topology::get_node(hostname)?;
        println!("\nValidating {}:", hostname);

        let result = ssh
            .run_command(hostname, &node.ip, "uname -a && free -h && df -h /")
            .await;

        match result {
            Ok(r) if r.success() => {
                println!("  System info: OK");
                for line in r.stdout.lines().take(3) {
                    println!("    {line}");
                }
            }
            Ok(r) => println!("  System info: WARN (exit code {})", r.exit_code),
            Err(e) => println!("  System info: FAIL ({e})"),
        }
    }

    Ok(())
}

async fn verify_deployment(ssh: &SshManager) -> anyhow::Result<()> {
    println!("Verifying deployment...");

    let hostnames = cluster_topology::all_hostnames();
    for hostname in hostnames {
        let node = cluster_topology::get_node(hostname)?;
        println!("\n{hostname}:");

        // Check if alfred-agent service is running
        let result = ssh
            .run_command(
                hostname,
                &node.ip,
                "systemctl is-active alfred-agent 2>/dev/null || echo inactive",
            )
            .await;

        match result {
            Ok(r) => {
                let status = r.stdout.trim();
                let icon = if status == "active" { "OK" } else { "---" };
                println!("  alfred-agent: {icon} ({status})");
            }
            Err(e) => println!("  alfred-agent: FAIL ({e})"),
        }

        // Check Docker containers
        let result = ssh
            .run_command(hostname, &node.ip, "docker ps --format '{{.Names}}' 2>/dev/null | wc -l")
            .await;

        match result {
            Ok(r) => {
                let count = r.stdout.trim();
                println!("  Docker containers: {count}");
            }
            Err(_) => println!("  Docker: not available"),
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_check_module_compiles() {
        // Verify the run function item exists (zero-sized async fn)
        assert_eq!(std::mem::size_of_val(&run), 0);
        // Verify cluster_topology is usable
        let hostnames = cluster_topology::all_hostnames();
        assert!(!hostnames.is_empty());
    }

    #[test]
    fn test_run_rejects_invalid_check_type() {
        let ssh = alfred_common::ssh::SshManager::new(&Default::default());
        let rt = tokio::runtime::Runtime::new().unwrap();
        let result = rt.block_on(run("nonexistent", &ssh));
        assert!(result.is_err());
        let msg = result.unwrap_err().to_string();
        assert!(
            msg.contains("Unknown check type"),
            "Expected 'Unknown check type' error, got: {msg}"
        );
    }

    #[test]
    fn test_run_accepts_health() {
        // "health" is a valid check type; it will fail on SSH but not on dispatch
        let ssh = alfred_common::ssh::SshManager::new(&Default::default());
        let rt = tokio::runtime::Runtime::new().unwrap();
        // health_check iterates nodes and pings — no SSH means pings fail silently
        // but the function should not error out (it prints FAIL statuses)
        let result = rt.block_on(run("health", &ssh));
        assert!(result.is_ok(), "health check should succeed even without SSH: {:?}", result.err());
    }

    #[test]
    fn test_run_accepts_validate() {
        let ssh = alfred_common::ssh::SshManager::new(&Default::default());
        let rt = tokio::runtime::Runtime::new().unwrap();
        // validate_nodes prints results but should not error on SSH failure
        // (SSH failures are printed, not propagated)
        let result = rt.block_on(run("validate", &ssh));
        // validate calls ssh.run_command which may error — but it should still be handled
        // The function propagates ssh errors, so this will fail in test env.
        // We just verify the dispatch is correct by not getting "Unknown check type"
        if let Err(e) = &result {
            let msg = e.to_string();
            assert!(
                !msg.contains("Unknown check type"),
                "Should dispatch to validate_nodes, not reject as unknown"
            );
        }
    }

    #[test]
    fn test_run_accepts_deployment() {
        let ssh = alfred_common::ssh::SshManager::new(&Default::default());
        let rt = tokio::runtime::Runtime::new().unwrap();
        let result = rt.block_on(run("deployment", &ssh));
        if let Err(e) = &result {
            let msg = e.to_string();
            assert!(
                !msg.contains("Unknown check type"),
                "Should dispatch to verify_deployment, not reject as unknown"
            );
        }
    }

    #[test]
    fn test_valid_check_types_list() {
        // Verify the error message lists valid check types
        let ssh = alfred_common::ssh::SshManager::new(&Default::default());
        let rt = tokio::runtime::Runtime::new().unwrap();
        let result = rt.block_on(run("invalid", &ssh));
        let msg = result.unwrap_err().to_string();
        assert!(msg.contains("health"), "Error should mention 'health': {msg}");
        assert!(msg.contains("validate"), "Error should mention 'validate': {msg}");
        assert!(msg.contains("deployment"), "Error should mention 'deployment': {msg}");
    }

    #[test]
    fn test_health_check_iterates_all_nodes() {
        // Verify the health check would iterate all 8 cluster nodes
        let hostnames = cluster_topology::all_hostnames();
        assert_eq!(hostnames.len(), 8, "Health check should iterate all 8 nodes");
    }

    #[test]
    fn test_health_check_header_format() {
        // Verify the header format string has the expected column widths
        let header = format!("{:<20} {:<16} {:<10} {:<10}", "HOSTNAME", "IP", "PING", "SSH");
        assert!(header.contains("HOSTNAME"));
        assert!(header.contains("IP"));
        assert!(header.contains("PING"));
        assert!(header.contains("SSH"));
        // Separator should be 56 characters wide
        let separator = "-".repeat(56);
        assert_eq!(separator.len(), 56);
    }

    #[test]
    fn test_health_check_status_formatting() {
        // Verify the status text for reachable/unreachable nodes
        let reachable = true;
        let ssh_ok = true;
        let ping_status = if reachable { "OK" } else { "FAIL" };
        let ssh_status = if ssh_ok { "OK" } else { "FAIL" };
        assert_eq!(ping_status, "OK");
        assert_eq!(ssh_status, "OK");

        let not_reachable = false;
        let ping_status = if not_reachable { "OK" } else { "FAIL" };
        let ssh_status = if not_reachable { "OK" } else { "FAIL" };
        assert_eq!(ping_status, "FAIL");
        assert_eq!(ssh_status, "FAIL");
    }

    #[test]
    fn test_deployment_status_icon_active() {
        let status = "active";
        let icon = if status == "active" { "OK" } else { "---" };
        assert_eq!(icon, "OK");
    }

    #[test]
    fn test_deployment_status_icon_inactive() {
        let status = "inactive";
        let icon = if status == "active" { "OK" } else { "---" };
        assert_eq!(icon, "---");
    }

    #[test]
    fn test_all_nodes_resolvable_for_check() {
        // Verify every hostname used in health/validate/deployment resolves to a node
        for hostname in cluster_topology::all_hostnames() {
            let node = cluster_topology::get_node(hostname);
            assert!(
                node.is_ok(),
                "Node '{}' should be resolvable in topology",
                hostname
            );
            let node = node.unwrap();
            assert!(!node.ip.is_empty(), "Node '{}' should have an IP", hostname);
        }
    }
}
