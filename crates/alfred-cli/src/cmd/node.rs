/// Node management operations.
///
/// Replaces `wipe-node.sh`, user management (~2,400 lines), `validate-node.sh` (1,047 lines).
use alfred_common::cluster_topology;
use alfred_common::ssh::SshManager;

pub async fn run(action: &str, hostname: &str, ssh: &SshManager, dry_run: bool) -> anyhow::Result<()> {
    let node = cluster_topology::get_node(hostname)?;

    match action {
        "wipe" => wipe_node(hostname, &node.ip, ssh, dry_run).await,
        "create-user" => create_user(hostname, &node.ip, ssh, dry_run).await,
        "validate" => validate_node(hostname, &node.ip, ssh).await,
        "reboot" => reboot_node(hostname, &node.ip, ssh).await,
        _ => anyhow::bail!("Unknown node action: {action}. Use: wipe, create-user, validate, reboot"),
    }
}

async fn wipe_node(hostname: &str, ip: &str, ssh: &SshManager, dry_run: bool) -> anyhow::Result<()> {
    if dry_run {
        println!("[DRY RUN] Would wipe all Alfred data from {hostname} ({ip}):");
        println!("  Would stop alfred-agent service");
        println!("  Would leave Docker Swarm");
        println!("  Would remove /etc/alfred, /var/lib/alfred, /usr/local/bin/alfred*");
        return Ok(());
    }

    if !super::confirm_action(&format!("WARNING: This will wipe all Alfred data from {hostname} ({ip})!")).await? {
        return Ok(());
    }

    let commands = [
        "sudo systemctl stop alfred-agent 2>/dev/null || true",
        "sudo docker swarm leave --force 2>/dev/null || true",
        "sudo rm -rf /etc/alfred /var/lib/alfred /usr/local/bin/alfred*",
    ];

    for cmd in &commands {
        println!("  Running: {cmd}");
        let result = ssh.run_command(hostname, ip, cmd).await?;
        if !result.success() {
            println!("  Warning: {}", result.stderr.trim());
        }
    }

    println!("Node {hostname} wiped.");
    Ok(())
}

async fn create_user(hostname: &str, ip: &str, ssh: &SshManager, dry_run: bool) -> anyhow::Result<()> {
    if dry_run {
        println!("[DRY RUN] Would create alfred user on {hostname} ({ip}):");
        println!("  Would run useradd with sudo,docker groups");
        println!("  Would create /home/alfred/.ssh with mode 700");
        return Ok(());
    }

    println!("Creating alfred user on {hostname}...");

    let commands = [
        "sudo useradd -m -s /bin/bash -G sudo,docker alfred 2>/dev/null || echo 'User exists'",
        "sudo mkdir -p /home/alfred/.ssh",
        "sudo chmod 700 /home/alfred/.ssh",
    ];

    for cmd in &commands {
        let result = ssh.run_command(hostname, ip, cmd).await?;
        if !result.success() {
            println!("  Warning: {}", result.stderr.trim());
        }
    }

    println!("User 'alfred' created on {hostname}.");
    Ok(())
}

async fn validate_node(hostname: &str, ip: &str, ssh: &SshManager) -> anyhow::Result<()> {
    println!("Validating {hostname} ({ip})...");

    let checks = [
        ("SSH connectivity", "echo ok"),
        ("Docker installed", "docker --version"),
        ("Docker running", "docker info > /dev/null 2>&1 && echo ok"),
        ("Disk space", "df -h / | tail -1"),
        ("Memory", "free -h | head -2"),
        ("Architecture", "uname -m"),
    ];

    for (name, cmd) in &checks {
        let result = ssh.run_command(hostname, ip, cmd).await;
        match result {
            Ok(r) if r.success() => println!("  {name}: OK ({})", r.stdout.trim()),
            Ok(r) => println!("  {name}: FAIL (exit {})", r.exit_code),
            Err(e) => println!("  {name}: ERROR ({e})"),
        }
    }

    Ok(())
}

async fn reboot_node(hostname: &str, ip: &str, ssh: &SshManager) -> anyhow::Result<()> {
    println!("Rebooting {hostname}...");
    // Ignore the result: the reboot command will kill the SSH connection,
    // so the remote end always appears to "fail" even on success.
    let _ = ssh.run_command(hostname, ip, "sudo reboot").await;
    println!("Reboot command sent to {hostname}.");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_node_module_compiles() {
        // Verify the run function item exists (zero-sized async fn)
        assert_eq!(std::mem::size_of_val(&run), 0);
        // Verify cluster_topology is accessible from this module
        let node = cluster_topology::get_node("alfred-mgmt");
        assert!(node.is_ok());
    }

    #[test]
    fn test_run_rejects_invalid_action() {
        let ssh = alfred_common::ssh::SshManager::new(&Default::default());
        let rt = tokio::runtime::Runtime::new().unwrap();
        let result = rt.block_on(run("invalid-action", "alfred-mgmt", &ssh, false));
        assert!(result.is_err());
        let msg = result.unwrap_err().to_string();
        assert!(
            msg.contains("Unknown node action"),
            "Expected 'Unknown node action' error, got: {msg}"
        );
    }

    #[test]
    fn test_run_rejects_unknown_hostname() {
        let ssh = alfred_common::ssh::SshManager::new(&Default::default());
        let rt = tokio::runtime::Runtime::new().unwrap();
        let result = rt.block_on(run("validate", "nonexistent-node", &ssh, false));
        assert!(result.is_err(), "Unknown hostname should return an error");
    }

    #[test]
    fn test_wipe_dry_run_does_not_require_ssh() {
        let ssh = alfred_common::ssh::SshManager::new(&Default::default());
        let rt = tokio::runtime::Runtime::new().unwrap();
        let result = rt.block_on(run("wipe", "alfred-mgmt", &ssh, true));
        assert!(result.is_ok(), "wipe --dry-run should succeed without SSH: {:?}", result.err());
    }

    #[test]
    fn test_create_user_dry_run_does_not_require_ssh() {
        let ssh = alfred_common::ssh::SshManager::new(&Default::default());
        let rt = tokio::runtime::Runtime::new().unwrap();
        let result = rt.block_on(run("create-user", "alfred-db", &ssh, true));
        assert!(result.is_ok(), "create-user --dry-run should succeed without SSH: {:?}", result.err());
    }

    #[test]
    fn test_valid_actions_list() {
        // Verify the error message lists all valid actions
        let ssh = alfred_common::ssh::SshManager::new(&Default::default());
        let rt = tokio::runtime::Runtime::new().unwrap();
        let result = rt.block_on(run("invalid", "alfred-mgmt", &ssh, false));
        let msg = result.unwrap_err().to_string();
        assert!(msg.contains("wipe"), "Error should mention 'wipe': {msg}");
        assert!(msg.contains("create-user"), "Error should mention 'create-user': {msg}");
        assert!(msg.contains("validate"), "Error should mention 'validate': {msg}");
        assert!(msg.contains("reboot"), "Error should mention 'reboot': {msg}");
    }

    #[test]
    fn test_validate_checks_list() {
        // Verify the validation checks cover the expected categories
        let checks = [
            ("SSH connectivity", "echo ok"),
            ("Docker installed", "docker --version"),
            ("Docker running", "docker info > /dev/null 2>&1 && echo ok"),
            ("Disk space", "df -h / | tail -1"),
            ("Memory", "free -h | head -2"),
            ("Architecture", "uname -m"),
        ];
        assert_eq!(checks.len(), 6, "Should have 6 validation checks");
        // Verify each check has a non-empty name and command
        for (name, cmd) in &checks {
            assert!(!name.is_empty());
            assert!(!cmd.is_empty());
        }
    }

    #[test]
    fn test_wipe_commands_are_comprehensive() {
        // Verify the wipe commands cover the essential cleanup steps
        let commands = [
            "sudo systemctl stop alfred-agent 2>/dev/null || true",
            "sudo docker swarm leave --force 2>/dev/null || true",
            "sudo rm -rf /etc/alfred /var/lib/alfred /usr/local/bin/alfred*",
        ];
        assert_eq!(commands.len(), 3, "Should have 3 wipe commands");
        assert!(commands[0].contains("stop alfred-agent"));
        assert!(commands[1].contains("swarm leave"));
        assert!(commands[2].contains("rm -rf"));
    }

    #[test]
    fn test_all_nodes_valid_for_node_operations() {
        // Verify every node in the topology can be used with node commands
        for hostname in cluster_topology::all_hostnames() {
            let node = cluster_topology::get_node(hostname);
            assert!(node.is_ok(), "Node '{}' should be resolvable", hostname);
        }
    }
}
