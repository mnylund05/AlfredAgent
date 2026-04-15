//! End-to-end integration tests for the `alfred` CLI binary.
//!
//! These tests invoke the compiled `alfred` binary as a subprocess and verify
//! its behaviour against real cluster infrastructure. They are marked `#[ignore]`
//! so they only run when explicitly invoked:
//!
//!     cargo test -p alfred-cli --test e2e_integration -- --ignored
//!
//! Prerequisites:
//! - The `alfred` binary must be built: `cargo build -p alfred-cli`
//! - Cluster nodes must be reachable (SSH, Docker, etc.)

use std::process::Command;

/// Locate the `alfred` binary from the cargo build output directory.
fn alfred_bin() -> std::path::PathBuf {
    // Look for the binary in the target/debug directory (test builds use debug)
    let mut path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    path.pop(); // crates/
    path.pop(); // project root
    path.push("target");
    path.push("debug");
    path.push("alfred");
    if path.exists() {
        return path;
    }

    // Fallback: try to find it on PATH
    which_alfred().unwrap_or(path)
}

/// Try to find `alfred` on the system PATH.
fn which_alfred() -> Option<std::path::PathBuf> {
    Command::new("which")
        .arg("alfred")
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| std::path::PathBuf::from(String::from_utf8_lossy(&o.stdout).trim().to_string()))
}

#[test]
#[ignore] // requires built binary + cluster SSH access
fn test_alfred_check_health_e2e() {
    let bin = alfred_bin();
    let output = Command::new(&bin)
        .args(["check", "health"])
        .output()
        .unwrap_or_else(|e| panic!("Failed to run {}: {e}", bin.display()));

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);

    // The health check should always succeed (it prints FAIL for unreachable nodes)
    assert!(
        output.status.success(),
        "alfred check health should exit 0.\nstdout: {stdout}\nstderr: {stderr}"
    );

    // Output should contain the header
    assert!(
        stdout.contains("HOSTNAME") && stdout.contains("PING"),
        "Output should contain health check table header.\nstdout: {stdout}"
    );

    // Output should mention at least one cluster node
    assert!(
        stdout.contains("alfred-mgmt") || stdout.contains("192.168.8"),
        "Output should mention cluster nodes.\nstdout: {stdout}"
    );
}

#[test]
#[ignore] // requires built binary (no real cluster access needed for dry-run)
fn test_alfred_distribute_dry_run_e2e() {
    let bin = alfred_bin();
    let output = Command::new(&bin)
        .args(["distribute", "--dry-run"])
        .output()
        .unwrap_or_else(|e| panic!("Failed to run {}: {e}", bin.display()));

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);

    assert!(
        output.status.success(),
        "alfred distribute --dry-run should exit 0.\nstdout: {stdout}\nstderr: {stderr}"
    );

    // Dry-run should mention it's not actually copying
    assert!(
        stdout.contains("DRY RUN") || stdout.contains("dry"),
        "Dry-run output should indicate no real operations.\nstdout: {stdout}"
    );

    // Should mention distributing to nodes
    assert!(
        stdout.contains("Distributing") || stdout.contains("node"),
        "Output should mention distributing binaries.\nstdout: {stdout}"
    );
}

#[test]
#[ignore] // requires built binary
fn test_alfred_version_e2e() {
    let bin = alfred_bin();
    let output = Command::new(&bin)
        .arg("--version")
        .output()
        .unwrap_or_else(|e| panic!("Failed to run {}: {e}", bin.display()));

    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "alfred --version should exit 0"
    );
    assert!(
        stdout.contains("alfred"),
        "Version output should contain 'alfred': {stdout}"
    );
}

#[test]
#[ignore] // requires built binary + cluster SSH access
fn test_alfred_check_validate_e2e() {
    let bin = alfred_bin();
    let output = Command::new(&bin)
        .args(["check", "validate"])
        .output()
        .unwrap_or_else(|e| panic!("Failed to run {}: {e}", bin.display()));

    let stdout = String::from_utf8_lossy(&output.stdout);

    // validate may fail on SSH but should print validation output
    assert!(
        stdout.contains("Validating"),
        "Output should contain validation header.\nstdout: {stdout}"
    );
}

#[test]
#[ignore] // requires built binary + Zenoh router on alfred-mgmt
fn test_alfred_mesh_status_e2e() {
    let bin = alfred_bin();
    let output = Command::new(&bin)
        .args(["mesh", "status"])
        .output()
        .unwrap_or_else(|e| panic!("Failed to run {}: {e}", bin.display()));

    let stdout = String::from_utf8_lossy(&output.stdout);

    // mesh status should print zenoh info regardless of connection success
    assert!(
        stdout.contains("Zenoh") || stdout.contains("mesh") || stdout.contains("Mode"),
        "Output should contain Zenoh mesh information.\nstdout: {stdout}"
    );
}
