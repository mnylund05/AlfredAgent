/// Phase executor: runs deployment scripts on remote nodes via SSH.
///
/// Ported from `alfred-deploy-manager/backend/app/core/phase_executor.py`.
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use alfred_common::ssh::SshManager;
use chrono::Utc;
use regex::Regex;
use serde::Serialize;
use tokio::sync::mpsc;
use tracing::{debug, error, info, warn};

/// Fallback timeout for phase execution (1 hour).
const FALLBACK_PHASE_TIMEOUT_SECS: u64 = 3600;

/// Fallback maximum output (50 MB).
const FALLBACK_MAX_OUTPUT_BYTES: usize = 50 * 1024 * 1024;

/// Progress update emitted during phase execution.
#[derive(Debug, Clone, Serialize)]
pub struct ExecutionProgress {
    pub phase_number: i32,
    pub node_hostname: String,
    pub status: String,
    pub progress_percent: i32,
    pub current_step: Option<String>,
    pub output_line: Option<String>,
    pub error_line: Option<String>,
    pub timestamp: String,
}

/// Result of executing a phase on a single node.
#[derive(Debug, Clone, Serialize)]
pub struct ExecutionResult {
    pub phase_number: i32,
    pub node_hostname: String,
    pub success: bool,
    pub exit_code: i32,
    pub stdout: String,
    pub stderr: String,
    pub duration_seconds: f64,
    pub started_at: String,
    pub completed_at: String,
    pub swarm_token: Option<String>,
}

/// Executes deployment phase scripts on remote nodes.
pub struct PhaseExecutor {
    ssh: SshManager,
    scripts_dir: PathBuf,
    phase_timeout_secs: u64,
    max_output_bytes: usize,
    dry_run: bool,
    progress_pattern: Arc<Regex>,
    step_pattern: Arc<Regex>,
    swarm_token_pattern: Arc<Regex>,
}

impl PhaseExecutor {
    pub fn new(
        ssh: SshManager,
        scripts_dir: PathBuf,
        phase_timeout_secs: u64,
        max_output_bytes: usize,
        dry_run: bool,
    ) -> Self {
        Self {
            ssh,
            scripts_dir,
            phase_timeout_secs: if phase_timeout_secs > 0 { phase_timeout_secs } else { FALLBACK_PHASE_TIMEOUT_SECS },
            max_output_bytes: if max_output_bytes > 0 { max_output_bytes } else { FALLBACK_MAX_OUTPUT_BYTES },
            dry_run,
            // SAFETY: All regex patterns below are compile-time string literals that have been
            // validated to be syntactically correct. The unwrap() calls cannot panic.
            progress_pattern: Arc::new(Regex::new(r"\[PROGRESS\]\s+(\d+)%").unwrap()),
            step_pattern: Arc::new(Regex::new(r"Step\s+(\d+)/(\d+):?\s*(.*)").unwrap()),
            swarm_token_pattern: Arc::new(Regex::new(
                r"docker swarm join --token (SWMTKN-[\w-]+) [\d.:]+",
            )
            .unwrap()),
        }
    }

    /// Execute a phase on multiple nodes in parallel.
    pub async fn execute_phase_on_nodes(
        &self,
        phase: &super::phase_definitions::PhaseDefinition,
        nodes: &[(String, String)], // (hostname, ip)
        swarm_token: Option<&str>,
        progress_tx: mpsc::Sender<ExecutionProgress>,
    ) -> Vec<ExecutionResult> {
        let mut handles = Vec::new();

        for (hostname, ip) in nodes {
            let ssh = self.ssh.clone();
            let scripts_dir = self.scripts_dir.clone();
            let phase_number = phase.number;
            let phase_name = phase.name.clone();
            let hostname = hostname.clone();
            let ip = ip.clone();
            let swarm_token = swarm_token.map(String::from);
            let tx = progress_tx.clone();
            let progress_pattern = self.progress_pattern.clone();
            let step_pattern = self.step_pattern.clone();
            let swarm_token_pattern = self.swarm_token_pattern.clone();
            let phase_timeout_secs = self.phase_timeout_secs;
            let max_output_bytes = self.max_output_bytes;
            let dry_run = self.dry_run;

            let handle = tokio::spawn(async move {
                execute_phase_on_node(PhaseExecutionParams {
                    ssh,
                    _scripts_dir: scripts_dir,
                    phase_number,
                    _phase_name: phase_name,
                    hostname,
                    address: ip,
                    swarm_token,
                    progress_tx: tx,
                    progress_pattern,
                    step_pattern,
                    swarm_token_pattern,
                    phase_timeout_secs,
                    max_output_bytes,
                    dry_run,
                })
                .await
            });

            handles.push(handle);
        }

        let mut results = Vec::new();
        for handle in handles {
            match handle.await {
                Ok(result) => results.push(result),
                Err(e) => {
                    error!(error = %e, "Phase execution task panicked");
                    results.push(ExecutionResult {
                        phase_number: phase.number,
                        node_hostname: "unknown".to_string(),
                        success: false,
                        exit_code: -1,
                        stdout: String::new(),
                        stderr: format!("Task panicked: {e}"),
                        duration_seconds: 0.0,
                        started_at: chrono::Utc::now().to_rfc3339(),
                        completed_at: chrono::Utc::now().to_rfc3339(),
                        swarm_token: None,
                    });
                }
            }
        }

        results
    }
}

/// Bundled parameters for phase execution on a single node.
struct PhaseExecutionParams {
    ssh: SshManager,
    /// Reserved for loading custom per-phase shell scripts from a directory,
    /// enabling user-defined pre/post hooks for each deployment phase.
    _scripts_dir: PathBuf,
    phase_number: i32,
    _phase_name: String,
    hostname: String,
    address: String,
    swarm_token: Option<String>,
    progress_tx: mpsc::Sender<ExecutionProgress>,
    progress_pattern: Arc<Regex>,
    step_pattern: Arc<Regex>,
    swarm_token_pattern: Arc<Regex>,
    phase_timeout_secs: u64,
    max_output_bytes: usize,
    dry_run: bool,
}

async fn execute_phase_on_node(params: PhaseExecutionParams) -> ExecutionResult {
    let PhaseExecutionParams {
        ssh,
        _scripts_dir: _,
        phase_number,
        _phase_name: _,
        hostname,
        address,
        swarm_token,
        progress_tx,
        progress_pattern,
        step_pattern,
        swarm_token_pattern,
        phase_timeout_secs,
        max_output_bytes,
        dry_run,
    } = params;
    let hostname = &hostname;
    let address = &address;
    let swarm_token = swarm_token.as_deref();
    let started_at = Utc::now();

    // Send initial progress
    let _ = progress_tx
        .send(ExecutionProgress {
            phase_number,
            node_hostname: hostname.to_string(),
            status: "running".into(),
            progress_percent: 0,
            current_step: Some("Starting phase execution".into()),
            output_line: None,
            error_line: None,
            timestamp: Utc::now().to_rfc3339(),
        })
        .await;

    // Build the remote command with properly quoted environment variables
    // to prevent shell injection via hostnames, IPs, or swarm tokens.
    let script_name = format!("phase{phase_number}.sh");
    let remote_script = format!("/opt/alfred/scripts/{script_name}");

    // Set up environment variables (all values single-quoted for shell safety)
    let mut env_vars = format!(
        "ALFRED_NODE={} ALFRED_NODE_IP={} PHASE_NUMBER={}",
        shell_quote(hostname),
        shell_quote(address),
        phase_number, // i32: safe without quoting
    );
    if let Some(token) = swarm_token {
        env_vars.push_str(&format!(" SWARM_TOKEN={}", shell_quote(token)));
    }

    let full_command = format!("{env_vars} bash {remote_script}");

    if dry_run {
        info!(hostname, phase_number, command = %full_command, "[DRY RUN] Would execute phase script");
        let now = Utc::now();
        let _ = progress_tx
            .send(ExecutionProgress {
                phase_number,
                node_hostname: hostname.to_string(),
                status: "completed".into(),
                progress_percent: 100,
                current_step: Some("[DRY RUN] Skipped".into()),
                output_line: None,
                error_line: None,
                timestamp: now.to_rfc3339(),
            })
            .await;
        return ExecutionResult {
            phase_number,
            node_hostname: hostname.to_string(),
            success: true,
            exit_code: 0,
            stdout: format!("[DRY RUN] Would execute: {full_command}"),
            stderr: String::new(),
            duration_seconds: 0.0,
            started_at: now.to_rfc3339(),
            completed_at: now.to_rfc3339(),
            swarm_token: None,
        };
    }

    info!(hostname, phase_number, "Executing phase script");

    // Execute with streaming output
    let (mut rx, handle) = match ssh.run_command_stream(hostname, address, &full_command).await {
        Ok(result) => result,
        Err(e) => {
            error!(hostname, phase_number, error = %e, "Failed to start phase execution");
            return ExecutionResult {
                phase_number,
                node_hostname: hostname.to_string(),
                success: false,
                exit_code: -1,
                stdout: String::new(),
                stderr: e.to_string(),
                duration_seconds: 0.0,
                started_at: started_at.to_rfc3339(),
                completed_at: Utc::now().to_rfc3339(),
                swarm_token: None,
            };
        }
    };

    // Process output lines with a timeout to prevent indefinite blocking
    let phase_timeout = Duration::from_secs(phase_timeout_secs);
    let timeout_result = tokio::time::timeout(phase_timeout, async {
        let mut stdout = String::new();
        let mut captured_token = None;

        while let Some(line) = rx.recv().await {
            if stdout.len() + line.len() < max_output_bytes {
                stdout.push_str(&line);
                stdout.push('\n');
            } else if !stdout.ends_with("[output truncated]\n") {
                stdout.push_str("[output truncated]\n");
                warn!(hostname, phase_number, "Phase output exceeded {}MB, truncating", max_output_bytes / (1024 * 1024));
            }

            // Extract progress
            let mut progress = None;
            let mut step = None;

            if let Some(caps) = progress_pattern.captures(&line) {
                if let Ok(pct) = caps[1].parse::<i32>() {
                    progress = Some(pct);
                }
            }

            if let Some(caps) = step_pattern.captures(&line) {
                if let (Ok(current), Ok(total)) = (caps[1].parse::<i32>(), caps[2].parse::<i32>()) {
                    progress = Some((current * 100) / total);
                    step = caps.get(3).map(|m| m.as_str().to_string());
                }
            }

            // Extract swarm token
            if let Some(caps) = swarm_token_pattern.captures(&line) {
                captured_token = Some(caps[1].to_string());
                debug!(hostname, "Captured swarm join token");
            }

            if progress.is_some() || step.is_some() {
                let _ = progress_tx
                    .send(ExecutionProgress {
                        phase_number,
                        node_hostname: hostname.to_string(),
                        status: "running".into(),
                        progress_percent: progress.unwrap_or(0),
                        current_step: step,
                        output_line: Some(line.clone()),
                        error_line: None,
                        timestamp: Utc::now().to_rfc3339(),
                    })
                    .await;
            }
        }
        (stdout, captured_token)
    }).await;

    let (stdout, captured_token) = match timeout_result {
        Ok(result) => result,
        Err(_) => {
            error!(hostname, phase_number, "Phase execution timed out after {}s", phase_timeout_secs);
            handle.abort();
            return ExecutionResult {
                phase_number,
                node_hostname: hostname.to_string(),
                success: false,
                exit_code: -1,
                stdout: String::new(),
                stderr: format!("Phase execution timed out after {phase_timeout_secs}s"),
                duration_seconds: phase_timeout_secs as f64,
                started_at: started_at.to_rfc3339(),
                completed_at: Utc::now().to_rfc3339(),
                swarm_token: None,
            };
        }
    };

    // Wait for command to finish
    let completed_at = Utc::now();
    let duration = (completed_at - started_at).num_milliseconds() as f64 / 1000.0;

    let (exit_code, stderr) = match handle.await {
        Ok(Ok(result)) => (result.exit_code, result.stderr),
        Ok(Err(e)) => (-1, e.to_string()),
        Err(e) => (-1, e.to_string()),
    };

    let success = exit_code == 0;

    let final_status = if success { "completed" } else { "failed" };
    let _ = progress_tx
        .send(ExecutionProgress {
            phase_number,
            node_hostname: hostname.to_string(),
            status: final_status.into(),
            progress_percent: if success { 100 } else { 0 },
            current_step: Some(if success {
                "Phase complete".into()
            } else {
                format!("Failed with exit code {exit_code}")
            }),
            output_line: None,
            error_line: if !success {
                Some(stderr.clone())
            } else {
                None
            },
            timestamp: Utc::now().to_rfc3339(),
        })
        .await;

    if success {
        info!(hostname, phase_number, duration, "Phase completed successfully");
    } else {
        warn!(hostname, phase_number, exit_code, "Phase failed");
    }

    ExecutionResult {
        phase_number,
        node_hostname: hostname.to_string(),
        success,
        exit_code,
        stdout,
        stderr,
        duration_seconds: duration,
        started_at: started_at.to_rfc3339(),
        completed_at: completed_at.to_rfc3339(),
        swarm_token: captured_token,
    }
}

/// Wrap a value in single quotes for safe shell interpolation.
///
/// In POSIX shells, single-quoted strings prevent all expansion. The only
/// character that must be escaped is the single quote itself, done by ending
/// the quoted region, inserting an escaped quote, and re-opening.
fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_shell_quote_plain() {
        assert_eq!(shell_quote("hello"), "'hello'");
    }

    #[test]
    fn test_shell_quote_with_spaces() {
        assert_eq!(shell_quote("hello world"), "'hello world'");
    }

    #[test]
    fn test_shell_quote_with_metacharacters() {
        assert_eq!(shell_quote("$(whoami)"), "'$(whoami)'");
        assert_eq!(shell_quote("`id`"), "'`id`'");
        assert_eq!(shell_quote("a;b"), "'a;b'");
        assert_eq!(shell_quote("a|b"), "'a|b'");
    }

    #[test]
    fn test_shell_quote_with_single_quotes() {
        assert_eq!(shell_quote("it's"), "'it'\\''s'");
    }

    #[test]
    fn test_shell_quote_swarm_token() {
        // Real swarm tokens are hex and safe, but verify quoting handles them
        assert_eq!(
            shell_quote("SWMTKN-1-abc123-def456"),
            "'SWMTKN-1-abc123-def456'"
        );
    }

    #[test]
    fn test_phase_executor_compiles() {
        // Verify key types exist and can be constructed
        let progress = ExecutionProgress {
            phase_number: 1,
            node_hostname: "test-node".into(),
            status: "running".into(),
            progress_percent: 50,
            current_step: Some("Deploying".into()),
            output_line: None,
            error_line: None,
            timestamp: "2024-01-01T00:00:00Z".into(),
        };
        assert_eq!(progress.phase_number, 1);
        assert_eq!(progress.progress_percent, 50);

        let result = ExecutionResult {
            phase_number: 2,
            node_hostname: "test-node".into(),
            success: true,
            exit_code: 0,
            stdout: "ok".into(),
            stderr: String::new(),
            duration_seconds: 5.0,
            started_at: "2024-01-01T00:00:00Z".into(),
            completed_at: "2024-01-01T00:00:05Z".into(),
            swarm_token: None,
        };
        assert!(result.success);
        assert_eq!(result.exit_code, 0);
    }

    #[test]
    fn test_progress_regex_extraction() {
        let pattern = Regex::new(r"\[PROGRESS\]\s+(\d+)%").unwrap();

        // Basic progress line
        let caps = pattern.captures("[PROGRESS] 50%").unwrap();
        assert_eq!(&caps[1], "50");

        // 100%
        let caps = pattern.captures("[PROGRESS] 100%").unwrap();
        assert_eq!(&caps[1], "100");

        // 0%
        let caps = pattern.captures("[PROGRESS] 0%").unwrap();
        assert_eq!(&caps[1], "0");

        // Extra whitespace
        let caps = pattern.captures("[PROGRESS]   75%").unwrap();
        assert_eq!(&caps[1], "75");

        // No match on malformed input
        assert!(pattern.captures("PROGRESS 50%").is_none());
        assert!(pattern.captures("[PROGRESS] abc%").is_none());
    }

    #[test]
    fn test_step_regex_extraction() {
        let pattern = Regex::new(r"Step\s+(\d+)/(\d+):?\s*(.*)").unwrap();

        // Standard step line
        let caps = pattern.captures("Step 3/10: Installing packages").unwrap();
        assert_eq!(&caps[1], "3");
        assert_eq!(&caps[2], "10");
        assert_eq!(&caps[3], "Installing packages");

        // Without colon
        let caps = pattern.captures("Step 1/5 Starting").unwrap();
        assert_eq!(&caps[1], "1");
        assert_eq!(&caps[2], "5");
        assert_eq!(caps[3].trim(), "Starting");

        // No description
        let caps = pattern.captures("Step 2/4:").unwrap();
        assert_eq!(&caps[1], "2");
        assert_eq!(&caps[2], "4");

        // No match
        assert!(pattern.captures("step 1/5").is_none()); // lowercase 's'
    }

    #[test]
    fn test_swarm_token_regex_extraction() {
        let pattern =
            Regex::new(r"docker swarm join --token (SWMTKN-[\w-]+) [\d.:]+").unwrap();

        let line = "docker swarm join --token SWMTKN-1-abc123-def456 192.168.8.30:2377";
        let caps = pattern.captures(line).unwrap();
        assert_eq!(&caps[1], "SWMTKN-1-abc123-def456");

        // Embedded in longer output
        let line = "To add a worker: docker swarm join --token SWMTKN-1-xyz789-uvw012 10.0.0.1:2377";
        let caps = pattern.captures(line).unwrap();
        assert_eq!(&caps[1], "SWMTKN-1-xyz789-uvw012");

        // No match on invalid token prefix
        assert!(pattern
            .captures("docker swarm join --token INVALID-token 192.168.8.30:2377")
            .is_none());
    }

    #[test]
    fn test_step_regex_progress_calculation() {
        let pattern = Regex::new(r"Step\s+(\d+)/(\d+):?\s*(.*)").unwrap();

        let caps = pattern.captures("Step 7/10: Configuring network").unwrap();
        let current: i32 = caps[1].parse().unwrap();
        let total: i32 = caps[2].parse().unwrap();
        let progress = (current * 100) / total;
        assert_eq!(progress, 70);

        let caps = pattern.captures("Step 1/1: Only step").unwrap();
        let current: i32 = caps[1].parse().unwrap();
        let total: i32 = caps[2].parse().unwrap();
        let progress = (current * 100) / total;
        assert_eq!(progress, 100);
    }
}
