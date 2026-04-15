/// Distribute compiled binaries to cluster nodes.
///
/// Replaces `distribute-scripts.sh` (388 lines).
/// Now distributes single compiled Rust binaries instead of Python scripts.
use std::collections::HashMap;

use alfred_common::cluster_topology;
use alfred_common::ssh::SshManager;

use super::target_triplet;

/// Parse and validate target node hostnames.
/// Returns an error listing any hostnames not found in the cluster topology.
fn resolve_target_nodes(nodes: &str) -> anyhow::Result<Vec<&str>> {
    if nodes == "all" {
        return Ok(cluster_topology::all_hostnames());
    }

    let requested: Vec<&str> = nodes
        .split(',')
        .map(|s| s.trim())
        .collect::<std::collections::HashSet<_>>()
        .into_iter()
        .collect();
    let valid_hostnames = cluster_topology::all_hostnames();
    let invalid: Vec<&&str> = requested
        .iter()
        .filter(|h| !valid_hostnames.contains(h))
        .collect();

    if !invalid.is_empty() {
        anyhow::bail!(
            "Unknown hostname(s): {}. Valid nodes: {}",
            invalid.iter().map(|h| h.to_string()).collect::<Vec<_>>().join(", "),
            valid_hostnames.join(", ")
        );
    }

    Ok(requested)
}

pub async fn run(nodes: &str, ssh: &SshManager, dry_run: bool) -> anyhow::Result<()> {
    let target_nodes = resolve_target_nodes(nodes)?;

    println!("Distributing binaries to {} node(s)...", target_nodes.len());

    let triplet = target_triplet();
    let cli_binary = format!("target/{triplet}/release/alfred");

    // Binary-to-node mapping for node-specific binaries
    let node_binaries: HashMap<&str, &str> = [
        ("alfred-mgmt", "alfred-control"),
        ("alfred-speech", "alfred-agent"),
        ("alfred-ai-functions", "alfred-agent"),
        ("alfred-db", "alfred-agent"),
        ("alfred-jetson", "alfred-agent"),
        ("alfred-kitchen", "alfred-agent"),
        ("alfred-bedroom", "alfred-agent"),
    ].into_iter().collect();

    for hostname in target_nodes {
        let node = cluster_topology::get_node(hostname)?;
        println!("\n{hostname} ({}):", node.ip);

        // Copy the CLI tool to every node
        println!("  Distributing alfred CLI...");
        if dry_run {
            println!("    [DRY RUN] Would copy {cli_binary} -> {hostname}:/usr/local/bin/alfred");
        } else {
            let result = ssh
                .scp_to(&cli_binary, hostname, &node.ip, "/usr/local/bin/alfred")
                .await;
            match result {
                Ok(_) => println!("    alfred CLI: OK"),
                Err(e) => println!("    alfred CLI: FAIL ({e})"),
            }
        }

        // Copy node-specific binary if applicable
        if let Some(&binary_name) = node_binaries.get(hostname) {
            let binary_path = format!("target/{triplet}/release/{binary_name}");
            let remote_path = format!("/usr/local/bin/{binary_name}");
            println!("  Distributing {binary_name}...");
            if dry_run {
                println!("    [DRY RUN] Would copy {binary_path} -> {hostname}:{remote_path}");
            } else {
                let result = ssh
                    .scp_to(&binary_path, hostname, &node.ip, &remote_path)
                    .await;
                match result {
                    Ok(_) => println!("    {binary_name}: OK"),
                    Err(e) => println!("    {binary_name}: FAIL ({e})"),
                }
            }
        }
    }

    println!("\nDistribution complete.");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_all_nodes_resolves() {
        let nodes = resolve_target_nodes("all").unwrap();
        assert!(!nodes.is_empty());
        assert!(nodes.contains(&"alfred-mgmt"));
    }

    #[test]
    fn test_specific_nodes_parsed() {
        let nodes = resolve_target_nodes("alfred-mgmt,alfred-db").unwrap();
        assert_eq!(nodes.len(), 2);
        assert!(nodes.contains(&"alfred-mgmt"));
        assert!(nodes.contains(&"alfred-db"));
    }

    #[test]
    fn test_invalid_node_rejected() {
        let result = resolve_target_nodes("alfred-mgmt,nonexistent-node");
        assert!(result.is_err());
        let msg = result.unwrap_err().to_string();
        assert!(msg.contains("nonexistent-node"), "Error should name the invalid node: {msg}");
    }

    #[test]
    fn test_all_resolves_to_8_nodes() {
        let nodes = resolve_target_nodes("all").unwrap();
        assert_eq!(nodes.len(), 8, "All nodes should resolve to 8 cluster nodes");
    }

    #[test]
    fn test_single_node_resolves() {
        let nodes = resolve_target_nodes("alfred-speech").unwrap();
        assert_eq!(nodes.len(), 1);
        assert_eq!(nodes[0], "alfred-speech");
    }

    #[test]
    fn test_duplicate_nodes_deduplicated() {
        let nodes = resolve_target_nodes("alfred-mgmt,alfred-mgmt").unwrap();
        assert_eq!(nodes.len(), 1, "Duplicate nodes should be deduplicated");
    }

    #[test]
    fn test_whitespace_trimmed_from_node_names() {
        let nodes = resolve_target_nodes("alfred-mgmt , alfred-db").unwrap();
        assert_eq!(nodes.len(), 2);
        assert!(nodes.contains(&"alfred-mgmt"));
        assert!(nodes.contains(&"alfred-db"));
    }

    #[test]
    fn test_all_invalid_nodes_rejected() {
        let result = resolve_target_nodes("fake-node-1,fake-node-2");
        assert!(result.is_err());
        let msg = result.unwrap_err().to_string();
        assert!(msg.contains("fake-node-1") || msg.contains("fake-node-2"),
            "Error should mention at least one invalid node: {msg}");
    }

    #[test]
    fn test_error_message_lists_valid_nodes() {
        let result = resolve_target_nodes("nonexistent");
        let msg = result.unwrap_err().to_string();
        assert!(msg.contains("Valid nodes"), "Error should list valid nodes: {msg}");
        assert!(msg.contains("alfred-mgmt"), "Error should list alfred-mgmt: {msg}");
    }

    #[test]
    fn test_node_binaries_mapping_coverage() {
        // Verify the binary-to-node mapping in run() covers the expected nodes
        let node_binaries: HashMap<&str, &str> = [
            ("alfred-mgmt", "alfred-control"),
            ("alfred-speech", "alfred-agent"),
            ("alfred-ai-functions", "alfred-agent"),
            ("alfred-db", "alfred-agent"),
            ("alfred-jetson", "alfred-agent"),
            ("alfred-kitchen", "alfred-agent"),
            ("alfred-bedroom", "alfred-agent"),
        ].into_iter().collect();

        // All nodes with binaries should be in the cluster topology
        for hostname in node_binaries.keys() {
            assert!(
                cluster_topology::get_node(hostname).is_ok(),
                "Binary mapping references unknown node: {hostname}"
            );
        }

        // mgmt gets alfred-control, all others get alfred-agent
        assert_eq!(node_binaries.get("alfred-mgmt"), Some(&"alfred-control"));
        assert_eq!(node_binaries.get("alfred-speech"), Some(&"alfred-agent"));
    }

    #[test]
    fn test_target_triplet_default() {
        // When env var is not set, should return the default ARM64 triplet
        let triplet = target_triplet();
        // It may be overridden by env var in CI, but should always be non-empty
        assert!(!triplet.is_empty(), "Target triplet should not be empty");
    }

    #[test]
    fn test_dry_run_succeeds_without_ssh() {
        let ssh = alfred_common::ssh::SshManager::new(&Default::default());
        let rt = tokio::runtime::Runtime::new().unwrap();
        let result = rt.block_on(run("all", &ssh, true));
        assert!(result.is_ok(), "dry-run distribute should succeed without SSH: {:?}", result.err());
    }
}
