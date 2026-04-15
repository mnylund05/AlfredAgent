//! Integration tests for SSH operations against real hosts.
//!
//! These tests require actual SSH connectivity to cluster nodes (or localhost)
//! and are marked `#[ignore]` so they only run when explicitly invoked:
//!
//!     cargo test -p alfred-common --test ssh_integration -- --ignored

use alfred_common::config::SshConfig;
use alfred_common::ssh::SshManager;

fn make_ssh() -> SshManager {
    SshManager::new(&SshConfig::default())
}

#[tokio::test]
#[ignore] // requires real SSH access to localhost
async fn test_ssh_run_command_localhost() {
    let ssh = make_ssh();
    let result = ssh.run_command("localhost", "127.0.0.1", "echo hello").await;
    assert!(result.is_ok(), "SSH run_command should succeed: {:?}", result.err());
    let output = result.unwrap();
    assert!(output.success(), "Command should exit 0, got {}", output.exit_code);
    assert!(
        output.stdout.contains("hello"),
        "stdout should contain 'hello', got: {}",
        output.stdout
    );
}

#[tokio::test]
#[ignore] // requires real SSH access to localhost
async fn test_ssh_test_connection_localhost() {
    let ssh = make_ssh();
    let ok = ssh
        .test_connection("localhost", "127.0.0.1")
        .await
        .expect("test_connection should not return Err");
    assert!(ok, "SSH test_connection to localhost should succeed");
}

#[tokio::test]
#[ignore] // requires localhost to respond to ICMP ping
async fn test_ssh_ping_localhost() {
    let ssh = make_ssh();
    let reachable = ssh.ping("127.0.0.1").await;
    assert!(reachable, "ping to 127.0.0.1 should succeed");
}

#[tokio::test]
#[ignore] // requires real SSH access to localhost
async fn test_ssh_run_command_captures_exit_code() {
    let ssh = make_ssh();
    let result = ssh
        .run_command("localhost", "127.0.0.1", "exit 42")
        .await
        .expect("run_command should return Ok even for non-zero exit");
    assert_eq!(result.exit_code, 42, "Should capture non-zero exit code");
    assert!(!result.success());
}

#[tokio::test]
#[ignore] // requires real SSH access to localhost
async fn test_ssh_run_command_captures_stderr() {
    let ssh = make_ssh();
    let result = ssh
        .run_command("localhost", "127.0.0.1", "echo err_msg >&2")
        .await
        .expect("run_command should succeed");
    assert!(
        result.stderr.contains("err_msg"),
        "stderr should contain 'err_msg', got: {}",
        result.stderr
    );
}

#[tokio::test]
#[ignore] // requires real SSH access to localhost
async fn test_ssh_run_command_multiline_output() {
    let ssh = make_ssh();
    let result = ssh
        .run_command("localhost", "127.0.0.1", "echo line1 && echo line2 && echo line3")
        .await
        .expect("run_command should succeed");
    assert!(result.success());
    let lines: Vec<&str> = result.stdout.lines().collect();
    assert_eq!(lines.len(), 3, "Should capture 3 lines, got: {:?}", lines);
}

#[tokio::test]
#[ignore] // requires real SSH access to localhost
async fn test_ssh_is_service_active_sshd() {
    let ssh = make_ssh();
    // sshd (or ssh) should be running if we can SSH in
    let active = ssh
        .is_service_active("localhost", "127.0.0.1", "sshd")
        .await;
    // Don't assert true because the service name might be "ssh" on some systems,
    // just verify the call completes without error
    assert!(active.is_ok(), "is_service_active should not error: {:?}", active.err());
}

#[tokio::test]
#[ignore] // requires real SSH access to localhost
async fn test_ssh_run_command_stream_localhost() {
    let ssh = make_ssh();
    let (mut rx, handle) = ssh
        .run_command_stream("localhost", "127.0.0.1", "echo stream_line_1 && echo stream_line_2")
        .await
        .expect("run_command_stream should succeed");

    let mut lines = Vec::new();
    while let Some(line) = rx.recv().await {
        lines.push(line);
    }

    let result = handle.await.expect("task should not panic").expect("command should succeed");
    assert!(result.success(), "Streamed command should exit 0");
    assert_eq!(lines.len(), 2, "Should stream 2 lines, got: {:?}", lines);
    assert_eq!(lines[0], "stream_line_1");
    assert_eq!(lines[1], "stream_line_2");
}

#[tokio::test]
#[ignore] // requires real SSH access to localhost
async fn test_ssh_run_command_with_stdin_localhost() {
    let ssh = make_ssh();
    let result = ssh
        .run_command_with_stdin(
            "localhost",
            "127.0.0.1",
            "cat",
            b"hello from stdin",
        )
        .await
        .expect("run_command_with_stdin should succeed");
    assert!(result.success());
    assert!(
        result.stdout.contains("hello from stdin"),
        "stdout should contain stdin data, got: {}",
        result.stdout
    );
}
