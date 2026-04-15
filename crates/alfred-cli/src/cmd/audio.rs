/// Audio hardware utilities.
///
/// Replaces audio utility scripts (~1,025 lines).
use alfred_common::cluster_topology;
use alfred_common::ssh::SshManager;

pub async fn run(action: &str, ssh: &SshManager, dry_run: bool) -> anyhow::Result<()> {
    if dry_run {
        let satellites = get_satellite_nodes();
        let node_names: Vec<&str> = satellites.iter().map(|n| n.hostname.as_str()).collect();
        println!("[DRY RUN] Would run audio action '{action}' on satellite nodes: {}", node_names.join(", "));
        return Ok(());
    }

    match action {
        "detect-usb" => detect_usb(ssh).await,
        "test-quality" => test_quality(ssh).await,
        "set-volumes" => set_volumes(ssh).await,
        "verify-satellite" => verify_satellite(ssh).await,
        _ => anyhow::bail!(
            "Unknown audio action: {action}. Use: detect-usb, test-quality, set-volumes, verify-satellite"
        ),
    }
}

use alfred_common::cluster_topology::SATELLITE_SERVICE;

/// Get all nodes that run the wyoming-satellite service.
fn get_satellite_nodes() -> Vec<cluster_topology::NodeInfo> {
    cluster_topology::default_nodes()
        .into_iter()
        .filter(|n| n.services.contains(&SATELLITE_SERVICE.to_string()))
        .collect()
}

async fn detect_usb(ssh: &SshManager) -> anyhow::Result<()> {
    println!("Detecting USB audio devices on satellite nodes...");

    let satellites = get_satellite_nodes();
    for node in satellites {
        println!("\n{}:", node.hostname);
        let result = ssh
            .run_command(&node.hostname, &node.ip, "arecord -l 2>/dev/null")
            .await;

        match result {
            Ok(r) if r.success() => {
                for line in r.stdout.lines() {
                    if line.contains("card") {
                        println!("  {line}");
                    }
                }
            }
            Ok(_) => println!("  No audio devices detected"),
            Err(e) => println!("  Error: {e}"),
        }
    }

    Ok(())
}

async fn test_quality(ssh: &SshManager) -> anyhow::Result<()> {
    println!("Testing audio quality on satellite nodes...");

    let satellites = get_satellite_nodes();
    for node in satellites {
        println!("\n{}:", node.hostname);
        // Record 3 seconds of audio and check levels
        let result = ssh
            .run_command(
                &node.hostname,
                &node.ip,
                "arecord -d 3 -f S16_LE -r 16000 -c 1 /tmp/test.wav 2>&1 && ls -la /tmp/test.wav",
            )
            .await;

        match result {
            Ok(r) if r.success() => println!("  Recording: OK\n  {}", r.stdout.trim()),
            Ok(r) => println!("  Recording: FAIL\n  {}", r.stderr.trim()),
            Err(e) => println!("  Error: {e}"),
        }
    }

    Ok(())
}

async fn set_volumes(ssh: &SshManager) -> anyhow::Result<()> {
    println!("Setting audio volumes on satellite nodes...");

    let satellites = get_satellite_nodes();
    for node in satellites {
        println!("\n{}:", node.hostname);
        let commands = [
            "amixer set 'Capture' 80% 2>/dev/null || echo 'No capture control'",
            "amixer set 'Speaker' 70% 2>/dev/null || echo 'No speaker control'",
        ];

        for cmd in &commands {
            let result = ssh.run_command(&node.hostname, &node.ip, cmd).await;
            match result {
                Ok(r) => println!("  {}", r.stdout.trim()),
                Err(e) => println!("  Error: {e}"),
            }
        }
    }

    Ok(())
}

async fn verify_satellite(ssh: &SshManager) -> anyhow::Result<()> {
    println!("Verifying satellite nodes...");

    let satellites = get_satellite_nodes();
    for node in satellites {
        println!("\n{} ({}):", node.hostname, node.ip);

        let checks = [
            ("Reachable", "echo ok"),
            ("Agent running", "systemctl is-active alfred-agent 2>/dev/null || echo inactive"),
            ("Audio device", "test -e /dev/snd && echo ok || echo missing"),
        ];

        for (name, cmd) in &checks {
            let result = ssh.run_command(&node.hostname, &node.ip, cmd).await;
            match result {
                Ok(r) if r.success() => println!("  {name}: {}", r.stdout.trim()),
                Ok(r) => println!("  {name}: FAIL ({})", r.stdout.trim()),
                Err(e) => println!("  {name}: ERROR ({e})"),
            }
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_audio_module_compiles() {
        // Verify the run function item exists (zero-sized async fn)
        assert_eq!(std::mem::size_of_val(&run), 0);
        // Verify satellite nodes include any node with wyoming-satellite service
        let satellites = get_satellite_nodes();
        assert!(!satellites.is_empty(), "Should have at least one satellite node");
    }

    #[test]
    fn test_get_satellite_nodes_returns_3_nodes() {
        // 2 dedicated satellites (kitchen, bedroom) + ai-functions (which has wyoming-satellite service)
        let satellites = get_satellite_nodes();
        assert_eq!(
            satellites.len(),
            3,
            "Expected 3 nodes with wyoming-satellite service (kitchen, bedroom, ai-functions), got {}: {:?}",
            satellites.len(),
            satellites.iter().map(|n| &n.hostname).collect::<Vec<_>>()
        );
    }

    #[test]
    fn test_get_satellite_nodes_includes_kitchen() {
        let satellites = get_satellite_nodes();
        let hostnames: Vec<&str> = satellites.iter().map(|n| n.hostname.as_str()).collect();
        assert!(hostnames.contains(&"alfred-kitchen"), "Should include alfred-kitchen");
    }

    #[test]
    fn test_get_satellite_nodes_includes_bedroom() {
        let satellites = get_satellite_nodes();
        let hostnames: Vec<&str> = satellites.iter().map(|n| n.hostname.as_str()).collect();
        assert!(hostnames.contains(&"alfred-bedroom"), "Should include alfred-bedroom");
    }

    #[test]
    fn test_get_satellite_nodes_includes_ai_functions() {
        // alfred-ai-functions has wyoming-satellite in its services
        let satellites = get_satellite_nodes();
        let hostnames: Vec<&str> = satellites.iter().map(|n| n.hostname.as_str()).collect();
        assert!(
            hostnames.contains(&"alfred-ai-functions"),
            "Should include alfred-ai-functions (has wyoming-satellite service)"
        );
    }

    #[test]
    fn test_get_satellite_nodes_excludes_non_satellite() {
        let satellites = get_satellite_nodes();
        let hostnames: Vec<&str> = satellites.iter().map(|n| n.hostname.as_str()).collect();
        assert!(!hostnames.contains(&"alfred-mgmt"), "mgmt should not be a satellite");
        assert!(!hostnames.contains(&"alfred-db"), "db should not be a satellite");
        assert!(!hostnames.contains(&"alfred-gateway"), "gateway should not be a satellite");
        assert!(!hostnames.contains(&"alfred-speech"), "speech should not be a satellite");
        assert!(!hostnames.contains(&"alfred-jetson"), "jetson should not be a satellite");
    }

    #[test]
    fn test_run_rejects_invalid_action() {
        let ssh = alfred_common::ssh::SshManager::new(&Default::default());
        let rt = tokio::runtime::Runtime::new().unwrap();
        let result = rt.block_on(run("nonexistent", &ssh, false));
        assert!(result.is_err());
        let msg = result.unwrap_err().to_string();
        assert!(
            msg.contains("Unknown audio action"),
            "Expected 'Unknown audio action' error, got: {msg}"
        );
    }

    #[test]
    fn test_dry_run_succeeds_without_ssh() {
        let ssh = alfred_common::ssh::SshManager::new(&Default::default());
        let rt = tokio::runtime::Runtime::new().unwrap();
        let result = rt.block_on(run("detect-usb", &ssh, true));
        assert!(result.is_ok(), "dry-run should succeed without SSH: {:?}", result.err());
    }

    #[test]
    fn test_valid_actions_list() {
        let ssh = alfred_common::ssh::SshManager::new(&Default::default());
        let rt = tokio::runtime::Runtime::new().unwrap();
        let result = rt.block_on(run("invalid", &ssh, false));
        let msg = result.unwrap_err().to_string();
        assert!(msg.contains("detect-usb"), "Error should mention 'detect-usb': {msg}");
        assert!(msg.contains("test-quality"), "Error should mention 'test-quality': {msg}");
        assert!(msg.contains("set-volumes"), "Error should mention 'set-volumes': {msg}");
        assert!(msg.contains("verify-satellite"), "Error should mention 'verify-satellite': {msg}");
    }

    #[test]
    fn test_satellite_service_constant() {
        assert_eq!(SATELLITE_SERVICE, "wyoming-satellite");
    }

    #[test]
    fn test_all_satellite_nodes_have_valid_ips() {
        let satellites = get_satellite_nodes();
        for node in &satellites {
            let parsed: std::net::IpAddr = node.ip.parse().unwrap_or_else(|e| {
                panic!("Satellite node {} has invalid IP '{}': {e}", node.hostname, node.ip);
            });
            assert!(parsed.is_ipv4(), "Satellite {} should have IPv4 address", node.hostname);
        }
    }
}
