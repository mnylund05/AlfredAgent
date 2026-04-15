/// Zenoh mesh operations.
///
/// New capability for monitoring the Zenoh P2P mesh network.
use alfred_common::zenoh_ipc::{self, ZenohConfig};

pub async fn run(action: &str) -> anyhow::Result<()> {
    match action {
        "status" => mesh_status().await,
        "test" => mesh_test().await,
        _ => anyhow::bail!("Unknown mesh action: {action}. Use: status, test"),
    }
}

async fn mesh_status() -> anyhow::Result<()> {
    println!("Zenoh mesh status:");

    let cfg = ZenohConfig::default();
    println!("  Mode: {}", cfg.mode);
    println!("  Connect: {:?}", cfg.connect);

    let session = match zenoh_ipc::create_session(&cfg).await {
        Ok(s) => s,
        Err(e) => {
            println!("  Connection: FAILED ({e})");
            println!("\n  Ensure Zenoh router is running on alfred-mgmt (192.168.8.30:7447)");
            return Ok(());
        }
    };

    let zid = session.zid();
    println!("  Own ZID: {zid}");
    println!("  Connection: OK");

    // List routers
    println!("\n  Routers:");
    let mut router_count = 0;
    for zid in session.info().routers_zid().await {
        println!("    - {zid} (router)");
        router_count += 1;
    }
    if router_count == 0 {
        println!("    (none discovered)");
    }

    // List peers
    println!("\n  Peers:");
    let mut peer_count = 0;
    for zid in session.info().peers_zid().await {
        println!("    - {zid} (peer)");
        peer_count += 1;
    }
    if peer_count == 0 {
        println!("    (none discovered)");
    }

    println!("\n  Summary: {router_count} router(s), {peer_count} peer(s)");
    Ok(())
}

async fn mesh_test() -> anyhow::Result<()> {
    println!("Testing Zenoh mesh connectivity...");

    let cfg = ZenohConfig::default();
    let session = match zenoh_ipc::create_session(&cfg).await {
        Ok(s) => s,
        Err(e) => {
            println!("  Connection: FAILED ({e})");
            return Ok(());
        }
    };

    println!("  Connected (ZID: {})", session.zid());

    // Self-ping latency test: publish and subscribe on the same session
    // Use a unique per-session topic to avoid interference from concurrent mesh tests
    let ping_id = format!(
        "{}_{}", std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis()
    );
    let ping_topic = format!("alfred/cli/mesh/ping/{ping_id}");
    let sub = session.declare_subscriber(&ping_topic).await
        .map_err(|e| anyhow::anyhow!("Failed to subscribe: {e}"))?;

    // Perform multiple pings
    let mut latencies = Vec::new();
    for i in 0..5 {
        let start = std::time::Instant::now();
        let payload = format!("ping-{i}");

        session.put(&ping_topic, payload.as_bytes())
            .await
            .map_err(|e| anyhow::anyhow!("Zenoh put failed: {e}"))?;

        // Wait for the message to come back through the router
        match tokio::time::timeout(std::time::Duration::from_secs(2), sub.recv_async()).await {
            Ok(Ok(_)) => {
                let elapsed = start.elapsed();
                latencies.push(elapsed);
                println!("  Ping {}: {:.2}ms", i + 1, elapsed.as_secs_f64() * 1000.0);
            }
            Ok(Err(e)) => {
                println!("  Ping {}: receive error ({e})", i + 1);
            }
            Err(_) => {
                println!("  Ping {}: timeout (>2s)", i + 1);
            }
        }
    }

    if !latencies.is_empty() {
        let avg = latencies.iter().map(|l| l.as_secs_f64()).sum::<f64>() / latencies.len() as f64;
        let min = latencies.iter().map(|l| l.as_secs_f64()).fold(f64::MAX, f64::min);
        let max = latencies.iter().map(|l| l.as_secs_f64()).fold(0.0, f64::max);
        println!("\n  Results ({}/{} successful):", latencies.len(), 5);
        println!("    Min: {:.2}ms", min * 1000.0);
        println!("    Avg: {:.2}ms", avg * 1000.0);
        println!("    Max: {:.2}ms", max * 1000.0);
    } else {
        println!("\n  No successful pings. Check Zenoh router connectivity.");
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_mesh_module_compiles() {
        // Verify the run function item exists (zero-sized async fn)
        assert_eq!(std::mem::size_of_val(&run), 0);
        // Verify ZenohConfig default works
        let cfg = ZenohConfig::default();
        assert!(!cfg.mode.is_empty(), "ZenohConfig mode should not be empty");
    }

    #[test]
    fn test_run_rejects_invalid_action() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let result = rt.block_on(run("nonexistent"));
        assert!(result.is_err());
        let msg = result.unwrap_err().to_string();
        assert!(
            msg.contains("Unknown mesh action"),
            "Expected 'Unknown mesh action' error, got: {msg}"
        );
    }

    #[test]
    fn test_valid_actions_list() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let result = rt.block_on(run("invalid"));
        let msg = result.unwrap_err().to_string();
        assert!(msg.contains("status"), "Error should mention 'status': {msg}");
        assert!(msg.contains("test"), "Error should mention 'test': {msg}");
    }

    #[test]
    fn test_zenoh_config_default_mode_is_client() {
        let cfg = ZenohConfig::default();
        assert_eq!(cfg.mode, "client", "Default ZenohConfig mode should be 'client'");
    }

    #[test]
    fn test_zenoh_config_default_connect_endpoint() {
        let cfg = ZenohConfig::default();
        assert!(!cfg.connect.is_empty(), "Default ZenohConfig should have at least one connect endpoint");
        // Default connect should point to alfred-mgmt
        let connect_str = cfg.connect.join(",");
        assert!(
            connect_str.contains("192.168.8.30") || connect_str.contains("7447"),
            "Default connect should reference mgmt node or port 7447: {}",
            connect_str
        );
    }

    #[test]
    fn test_zenoh_config_default_listen_is_empty() {
        let cfg = ZenohConfig::default();
        assert!(cfg.listen.is_empty(), "Default listen should be empty (client mode doesn't listen)");
    }

    #[test]
    fn test_zenoh_config_shared_memory_default_off() {
        let cfg = ZenohConfig::default();
        assert!(!cfg.shared_memory, "Shared memory should default to off");
    }
}
