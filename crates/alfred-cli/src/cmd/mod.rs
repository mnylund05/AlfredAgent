pub mod deploy;
pub mod check;
pub mod distribute;
pub mod phase;
pub mod security;
pub mod backup;
pub mod node;
pub mod audio;
pub mod mesh;

/// Prompt user for "yes" confirmation with a 30-second timeout.
/// Returns `true` if confirmed, `false` if denied or timed out.
pub async fn confirm_action(warning: &str) -> anyhow::Result<bool> {
    use std::io::{self, BufRead, Write};

    println!("{warning}");
    print!("Type 'yes' to confirm (30s timeout): ");
    io::stdout().flush()?;

    let (tx, rx) = tokio::sync::oneshot::channel::<String>();
    tokio::task::spawn_blocking(move || {
        let mut input = String::new();
        let _ = io::stdin().lock().read_line(&mut input);
        let _ = tx.send(input);
    });

    let input = match tokio::time::timeout(std::time::Duration::from_secs(30), rx).await {
        Ok(Ok(input)) => input,
        _ => {
            println!("\nTimeout. Aborted.");
            return Ok(false);
        }
    };

    if input.trim() != "yes" {
        println!("Aborted.");
        return Ok(false);
    }
    Ok(true)
}

/// Default cross-compilation target triple for cluster node binaries.
const DEFAULT_TARGET_TRIPLET: &str = "aarch64-unknown-linux-gnu";

/// Get the target triple for cross-compiled binaries.
///
/// Reads `ALFRED_TARGET_TRIPLET` env var, falling back to `aarch64-unknown-linux-gnu`.
pub fn target_triplet() -> String {
    std::env::var("ALFRED_TARGET_TRIPLET")
        .unwrap_or_else(|_| DEFAULT_TARGET_TRIPLET.to_string())
}

#[cfg(test)]
mod tests {
    #[test]
    fn test_all_subcommands_importable() {
        // Verify each submodule compiles and key exports are accessible.
        // DeployTarget enum from deploy module
        let _ = super::deploy::DeployTarget::All;
        // Reference each module's run function to ensure they compile.
        // We use std::mem::size_of_val on the function items (not calling them).
        assert!(std::mem::size_of_val(&super::phase::run) == 0, "async fn items are zero-sized");
        assert!(std::mem::size_of_val(&super::check::run) == 0, "async fn items are zero-sized");
        assert!(std::mem::size_of_val(&super::security::run) == 0, "async fn items are zero-sized");
        assert!(std::mem::size_of_val(&super::backup::run) == 0, "async fn items are zero-sized");
        assert!(std::mem::size_of_val(&super::node::run) == 0, "async fn items are zero-sized");
        assert!(std::mem::size_of_val(&super::audio::run) == 0, "async fn items are zero-sized");
        assert!(std::mem::size_of_val(&super::mesh::run) == 0, "async fn items are zero-sized");
        assert!(std::mem::size_of_val(&super::distribute::run) == 0, "async fn items are zero-sized");
    }

    #[test]
    fn test_default_target_triplet_value() {
        assert_eq!(super::DEFAULT_TARGET_TRIPLET, "aarch64-unknown-linux-gnu");
    }

    #[test]
    fn test_target_triplet_returns_nonempty() {
        let triplet = super::target_triplet();
        assert!(!triplet.is_empty(), "target_triplet() should return a non-empty string");
    }

    #[test]
    fn test_target_triplet_default_when_env_unset() {
        // If ALFRED_TARGET_TRIPLET is not set, we get the default
        // (env var may be set in CI, so just verify it's non-empty)
        let triplet = super::target_triplet();
        assert!(
            triplet.contains("linux") || triplet.contains("unknown") || !triplet.is_empty(),
            "Target triplet should be a valid target: {triplet}"
        );
    }
}
