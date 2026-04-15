/// Async SSH connection manager with per-host connection pooling.
///
/// Ported from `alfred-common/alfred_common/ssh_manager.py`.
/// Uses `tokio::process::Command` for SSH/SCP operations (reliable, well-tested)
/// with an option to upgrade to `russh` for native async SSH later.
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use tokio::process::Command;
use tokio::sync::Mutex;
use tracing::{debug, error, info, warn};

/// Exit code used when a process was terminated by a signal (no exit code available).
/// On Unix, this happens when a process receives SIGKILL, SIGTERM, etc.
pub const SIGNAL_TERMINATED_EXIT_CODE: i32 = -1;

/// Convert bytes to a UTF-8 string, logging a warning if replacement characters were produced.
fn lossy_utf8_with_warning(bytes: &[u8], field: &str, hostname: &str) -> String {
    let s = String::from_utf8_lossy(bytes);
    if s.contains('\u{FFFD}') {
        tracing::warn!(hostname, field, "Lossy UTF-8 conversion produced replacement characters");
    }
    s.to_string()
}

/// Result of executing a remote command.
#[derive(Debug, Clone)]
pub struct CommandResult {
    pub exit_code: i32,
    pub stdout: String,
    pub stderr: String,
}

impl CommandResult {
    pub fn success(&self) -> bool {
        self.exit_code == 0
    }
}

/// SSH connection manager with per-host locking.
///
/// Ensures only one SSH command runs per host at a time to avoid
/// overwhelming constrained nodes (Pi Zero 2W) with concurrent sessions.
#[derive(Clone)]
pub struct SshManager {
    default_user: String,
    key_path: Option<PathBuf>,
    timeout: Duration,
    known_hosts_path: Option<PathBuf>,
    /// Per-host locks to serialize commands to the same node
    host_locks: Arc<Mutex<HashMap<String, Arc<Mutex<()>>>>>,
}

impl SshManager {
    pub fn new(config: &crate::config::SshConfig) -> Self {
        Self {
            default_user: config.default_user.clone(),
            key_path: config.key_path.clone(),
            timeout: Duration::from_secs(config.timeout_seconds),
            known_hosts_path: config.known_hosts_path.clone(),
            host_locks: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// Get or create a per-host lock.
    async fn host_lock(&self, host: &str) -> Arc<Mutex<()>> {
        let mut locks = self.host_locks.lock().await;
        locks
            .entry(host.to_string())
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone()
    }

    /// Apply standard SSH/SCP options to a command.
    fn apply_ssh_options(&self, cmd: &mut Command) {
        cmd.arg("-o").arg("StrictHostKeyChecking=accept-new");
        cmd.arg("-o").arg("ConnectTimeout=10");
        cmd.arg("-o").arg("BatchMode=yes");

        if let Some(ref key) = self.key_path {
            cmd.arg("-i").arg(key);
        }

        if let Some(ref known_hosts) = self.known_hosts_path {
            cmd.arg("-o")
                .arg(format!("UserKnownHostsFile={}", known_hosts.display()));
        }
    }

    /// Build the base SSH command with standard options.
    fn ssh_command_base(&self, host: &str) -> Command {
        let mut cmd = Command::new("ssh");
        self.apply_ssh_options(&mut cmd);
        cmd.arg(format!("{}@{}", self.default_user, host));
        cmd
    }

    /// Execute a command on a remote host and return the result.
    pub async fn run_command(
        &self,
        hostname: &str,
        address: &str,
        command: &str,
    ) -> crate::error::Result<CommandResult> {
        let lock = self.host_lock(address).await;
        let _guard = lock.lock().await;

        debug!(hostname, command, "Executing remote command");

        let mut cmd = self.ssh_command_base(address);
        cmd.arg(command);

        let output = tokio::time::timeout(self.timeout, cmd.output())
            .await
            .map_err(|_| crate::error::AlfredError::SshTimeout {
                hostname: hostname.to_string(),
                seconds: self.timeout.as_secs(),
            })?
            .map_err(|e| crate::error::AlfredError::SshConnection {
                hostname: hostname.to_string(),
                message: e.to_string(),
            })?;

        let result = CommandResult {
            exit_code: output.status.code().unwrap_or(SIGNAL_TERMINATED_EXIT_CODE),
            stdout: lossy_utf8_with_warning(&output.stdout, "stdout", hostname),
            stderr: lossy_utf8_with_warning(&output.stderr, "stderr", hostname),
        };

        if result.success() {
            debug!(hostname, exit_code = result.exit_code, "Command succeeded");
        } else {
            warn!(
                hostname,
                exit_code = result.exit_code,
                stderr = %result.stderr.trim(),
                "Command failed"
            );
        }

        Ok(result)
    }

    /// Execute a command on a remote host, piping `stdin_data` to its stdin.
    ///
    /// Use this when the command needs secret data that should not appear in
    /// process arguments (e.g., `docker secret create name -`).
    pub async fn run_command_with_stdin(
        &self,
        hostname: &str,
        address: &str,
        command: &str,
        stdin_data: &[u8],
    ) -> crate::error::Result<CommandResult> {
        use tokio::io::AsyncWriteExt;

        let lock = self.host_lock(address).await;
        let _guard = lock.lock().await;

        debug!(hostname, command, "Executing remote command with stdin");

        let mut cmd = self.ssh_command_base(address);
        cmd.arg(command);
        cmd.stdin(std::process::Stdio::piped());

        let mut child = cmd.spawn().map_err(|e| crate::error::AlfredError::SshConnection {
            hostname: hostname.to_string(),
            message: e.to_string(),
        })?;

        if let Some(mut stdin) = child.stdin.take() {
            if let Err(e) = stdin.write_all(stdin_data).await {
                warn!(hostname, error = %e, "Failed to write to SSH stdin");
            }
            // Drop stdin to close the pipe and signal EOF
        }

        let output = tokio::time::timeout(self.timeout, child.wait_with_output())
            .await
            .map_err(|_| crate::error::AlfredError::SshTimeout {
                hostname: hostname.to_string(),
                seconds: self.timeout.as_secs(),
            })?
            .map_err(|e| crate::error::AlfredError::SshConnection {
                hostname: hostname.to_string(),
                message: e.to_string(),
            })?;

        let result = CommandResult {
            exit_code: output.status.code().unwrap_or(SIGNAL_TERMINATED_EXIT_CODE),
            stdout: lossy_utf8_with_warning(&output.stdout, "stdout", hostname),
            stderr: lossy_utf8_with_warning(&output.stderr, "stderr", hostname),
        };

        if result.success() {
            debug!(hostname, exit_code = result.exit_code, "Command with stdin succeeded");
        } else {
            warn!(
                hostname,
                exit_code = result.exit_code,
                stderr = %result.stderr.trim(),
                "Command with stdin failed"
            );
        }

        Ok(result)
    }

    /// Execute a command and stream stdout line by line via a channel.
    ///
    /// Returns a receiver that yields each line of stdout as it arrives.
    /// The command runs in a spawned task.
    pub async fn run_command_stream(
        &self,
        hostname: &str,
        address: &str,
        command: &str,
    ) -> crate::error::Result<(
        tokio::sync::mpsc::Receiver<String>,
        tokio::task::JoinHandle<crate::error::Result<CommandResult>>,
    )> {
        use tokio::io::{AsyncBufReadExt, BufReader};

        let lock = self.host_lock(address).await;
        let hostname = hostname.to_string();
        let (tx, rx) = tokio::sync::mpsc::channel(256);

        let mut cmd = self.ssh_command_base(address);
        cmd.arg(command);
        cmd.stdout(std::process::Stdio::piped());
        cmd.stderr(std::process::Stdio::piped());

        let hostname_clone = hostname.clone();

        let handle = tokio::spawn(async move {
            // Acquire per-host lock BEFORE spawning child to serialize SSH sessions
            let _guard = lock.lock().await;

            let mut child = match cmd.spawn() {
                Ok(c) => c,
                Err(e) => {
                    return Err(crate::error::AlfredError::SshConnection {
                        hostname: hostname_clone,
                        message: e.to_string(),
                    });
                }
            };

            let stdout = child.stdout.take().ok_or_else(|| {
                crate::error::AlfredError::SshConnection {
                    hostname: hostname_clone.clone(),
                    message: "Failed to capture stdout pipe".to_string(),
                }
            })?;
            let stderr_handle = child.stderr.take().ok_or_else(|| {
                crate::error::AlfredError::SshConnection {
                    hostname: hostname_clone.clone(),
                    message: "Failed to capture stderr pipe".to_string(),
                }
            })?;

            // Read stderr concurrently to avoid pipe buffer deadlock
            let stderr_task = tokio::spawn(async move {
                let mut stderr_buf = String::new();
                let mut stderr_reader = BufReader::new(stderr_handle);
                tokio::io::AsyncReadExt::read_to_string(&mut stderr_reader, &mut stderr_buf)
                    .await
                    .ok();
                stderr_buf
            });

            let mut reader = BufReader::new(stdout).lines();
            while let Ok(Some(line)) = reader.next_line().await {
                if tx.send(line).await.is_err() {
                    break; // Receiver dropped
                }
            }

            let status = child.wait().await.map_err(|e| {
                crate::error::AlfredError::SshConnection {
                    hostname: hostname_clone.clone(),
                    message: e.to_string(),
                }
            })?;

            let stderr_buf = stderr_task.await.unwrap_or_default();

            Ok(CommandResult {
                exit_code: status.code().unwrap_or(SIGNAL_TERMINATED_EXIT_CODE),
                stdout: String::new(), // Already streamed
                stderr: stderr_buf,
            })
        });

        Ok((rx, handle))
    }

    /// Copy a file to a remote host via SCP.
    pub async fn scp_to(
        &self,
        local_path: &str,
        hostname: &str,
        address: &str,
        remote_path: &str,
    ) -> crate::error::Result<()> {
        let lock = self.host_lock(address).await;
        let _guard = lock.lock().await;

        info!(hostname, local_path, remote_path, "SCP upload");

        let mut cmd = Command::new("scp");
        self.apply_ssh_options(&mut cmd);

        cmd.arg(local_path);
        cmd.arg(format!(
            "{}@{}:{}",
            self.default_user, address, remote_path
        ));

        let output = tokio::time::timeout(self.timeout, cmd.output())
            .await
            .map_err(|_| crate::error::AlfredError::SshTimeout {
                hostname: hostname.to_string(),
                seconds: self.timeout.as_secs(),
            })?
            .map_err(|e| crate::error::AlfredError::SshConnection {
                hostname: hostname.to_string(),
                message: e.to_string(),
            })?;

        if !output.status.success() {
            return Err(crate::error::AlfredError::SshCommand {
                hostname: hostname.to_string(),
                exit_code: output.status.code().unwrap_or(SIGNAL_TERMINATED_EXIT_CODE),
                stderr: lossy_utf8_with_warning(&output.stderr, "stderr", hostname),
            });
        }

        Ok(())
    }

    /// Test SSH connectivity to a host.
    pub async fn test_connection(
        &self,
        hostname: &str,
        address: &str,
    ) -> crate::error::Result<bool> {
        match self.run_command(hostname, address, "echo ok").await {
            Ok(result) => Ok(result.success() && result.stdout.trim() == "ok"),
            Err(e) => {
                debug!(hostname, error = %e, "SSH connection test failed");
                Ok(false)
            }
        }
    }

    /// Validate a service name to prevent shell injection.
    ///
    /// Only allows ASCII alphanumeric characters, hyphens, underscores, dots, and `@`.
    /// Rejects empty strings and characters that could be used for command injection
    /// (spaces, semicolons, backticks, `$`, etc.).
    fn validate_service_name(service: &str) -> crate::error::Result<()> {
        if service.is_empty() || !service.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' || c == '@') {
            return Err(crate::error::AlfredError::Config {
                message: format!("Invalid service name: {service}"),
            });
        }
        Ok(())
    }

    /// Check if a systemd service is active on a remote host.
    pub async fn is_service_active(
        &self,
        hostname: &str,
        address: &str,
        service: &str,
    ) -> crate::error::Result<bool> {
        Self::validate_service_name(service)?;
        let result = self
            .run_command(
                hostname,
                address,
                &format!("systemctl is-active {service}"),
            )
            .await?;
        Ok(result.stdout.trim() == "active")
    }

    /// Restart a systemd service on a remote host.
    pub async fn restart_service(
        &self,
        hostname: &str,
        address: &str,
        service: &str,
    ) -> crate::error::Result<()> {
        Self::validate_service_name(service)?;
        info!(hostname, service, "Restarting service");
        let result = self
            .run_command(
                hostname,
                address,
                &format!("sudo systemctl restart {service}"),
            )
            .await?;

        if !result.success() {
            error!(
                hostname,
                service,
                stderr = %result.stderr.trim(),
                "Failed to restart service"
            );
            return Err(crate::error::AlfredError::SshCommand {
                hostname: hostname.to_string(),
                exit_code: result.exit_code,
                stderr: result.stderr,
            });
        }
        Ok(())
    }

    /// Ping a host to check if it's reachable.
    pub async fn ping(&self, address: &str) -> bool {
        let result = Command::new("ping")
            .args(["-c", "1", "-W", "2", address])
            .output()
            .await;

        matches!(result, Ok(output) if output.status.success())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::SshConfig;

    #[test]
    fn test_command_result_success_zero() {
        let result = CommandResult {
            exit_code: 0,
            stdout: "ok".into(),
            stderr: String::new(),
        };
        assert!(result.success());
    }

    #[test]
    fn test_command_result_success_nonzero() {
        let result = CommandResult {
            exit_code: 1,
            stdout: String::new(),
            stderr: "error".into(),
        };
        assert!(!result.success());
    }

    #[test]
    fn test_ssh_manager_new() {
        let config = SshConfig::default();
        let manager = SshManager::new(&config);
        assert_eq!(manager.default_user, "alfred");
        assert_eq!(manager.timeout, Duration::from_secs(30));
        assert!(manager.key_path.is_none());
    }

    #[test]
    fn test_command_result_captures_output() {
        let result = CommandResult {
            exit_code: 0,
            stdout: "line1\nline2".into(),
            stderr: "warning".into(),
        };
        assert!(result.stdout.contains("line1"));
        assert!(result.stderr.contains("warning"));
    }

    #[test]
    fn test_command_result_negative_exit_code() {
        let result = CommandResult {
            exit_code: -1,
            stdout: String::new(),
            stderr: "signal".into(),
        };
        assert!(!result.success());
        assert_eq!(result.exit_code, -1);
    }

    #[test]
    fn test_validate_service_name_valid() {
        assert!(SshManager::validate_service_name("alfred-agent").is_ok());
        assert!(SshManager::validate_service_name("docker.service").is_ok());
        assert!(SshManager::validate_service_name("my_service").is_ok());
        assert!(SshManager::validate_service_name("user@service").is_ok());
    }

    #[test]
    fn test_validate_service_name_invalid() {
        assert!(SshManager::validate_service_name("").is_err());
        assert!(SshManager::validate_service_name("rm -rf /").is_err());
        assert!(SshManager::validate_service_name("service; echo pwned").is_err());
        assert!(SshManager::validate_service_name("$(whoami)").is_err());
        assert!(SshManager::validate_service_name("service`id`").is_err());
    }

    #[test]
    fn test_ssh_manager_with_key_path() {
        let config = SshConfig {
            key_path: Some(std::path::PathBuf::from("/home/alfred/.ssh/id_ed25519")),
            ..SshConfig::default()
        };
        let manager = SshManager::new(&config);
        assert!(manager.key_path.is_some());
    }

    #[test]
    fn test_ssh_manager_custom_timeout() {
        let config = SshConfig {
            timeout_seconds: 60,
            ..SshConfig::default()
        };
        let manager = SshManager::new(&config);
        assert_eq!(manager.timeout, Duration::from_secs(60));
    }

    #[tokio::test]
    async fn test_host_lock_creates_per_host_locks() {
        let config = SshConfig::default();
        let manager = SshManager::new(&config);

        let lock1 = manager.host_lock("host-a").await;
        let lock2 = manager.host_lock("host-b").await;
        let lock3 = manager.host_lock("host-a").await;

        // Same host should return the same lock (Arc points to same allocation)
        assert!(Arc::ptr_eq(&lock1, &lock3));
        // Different hosts should have different locks
        assert!(!Arc::ptr_eq(&lock1, &lock2));
    }

    #[test]
    fn test_signal_terminated_exit_code_value() {
        assert_eq!(SIGNAL_TERMINATED_EXIT_CODE, -1);
    }

    #[test]
    fn test_command_result_with_signal_terminated_exit_code() {
        let result = CommandResult {
            exit_code: SIGNAL_TERMINATED_EXIT_CODE,
            stdout: String::new(),
            stderr: "killed by signal".into(),
        };
        assert!(!result.success());
        assert_eq!(result.exit_code, SIGNAL_TERMINATED_EXIT_CODE);
    }

    #[test]
    fn test_lossy_utf8_with_warning_clean_input() {
        let bytes = b"hello world";
        let result = lossy_utf8_with_warning(bytes, "stdout", "test-host");
        assert_eq!(result, "hello world");
    }

    #[test]
    fn test_lossy_utf8_with_warning_replacement_chars() {
        // Invalid UTF-8 sequence
        let bytes = &[0xFF, 0xFE, 0x68, 0x65, 0x6C, 0x6C, 0x6F];
        let result = lossy_utf8_with_warning(bytes, "stdout", "test-host");
        assert!(result.contains('\u{FFFD}'), "Expected replacement character in result: {result}");
        assert!(result.contains("hello"));
    }

    #[test]
    fn test_validate_service_name_with_at_sign() {
        assert!(SshManager::validate_service_name("user@service").is_ok());
    }

    #[test]
    fn test_validate_service_name_with_dot() {
        assert!(SshManager::validate_service_name("docker.service").is_ok());
    }

    #[test]
    fn test_validate_service_name_empty_rejects() {
        let err = SshManager::validate_service_name("").unwrap_err();
        let msg = format!("{err}");
        assert!(msg.contains("Invalid service name"), "Expected service name error: {msg}");
    }

    #[test]
    fn test_lossy_utf8_with_warning_empty_input() {
        let bytes = b"";
        let result = lossy_utf8_with_warning(bytes, "stderr", "test-host");
        assert_eq!(result, "");
    }

    #[test]
    fn test_validate_service_name_with_underscore() {
        assert!(SshManager::validate_service_name("my_service").is_ok());
    }

    #[test]
    fn test_validate_service_name_rejects_shell_metacharacters() {
        assert!(SshManager::validate_service_name("svc;rm -rf /").is_err());
        assert!(SshManager::validate_service_name("svc|cat /etc/passwd").is_err());
        assert!(SshManager::validate_service_name("svc&bg").is_err());
        assert!(SshManager::validate_service_name("$(cmd)").is_err());
    }
}
