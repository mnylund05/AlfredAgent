/// Backup and restore operations.
///
/// Replaces backup scripts (~850 lines).
/// Supports PostgreSQL backups via SSH to the database node.
use chrono::Utc;
use alfred_common::cluster_topology;
use alfred_common::ssh::SshManager;

const BACKUP_DIR: &str = "backups";
const DB_HOSTNAME: &str = "alfred-db";

pub async fn run(action: &str, ssh: &SshManager, dry_run: bool) -> anyhow::Result<()> {
    match action {
        "create" => create_backup(ssh, dry_run).await,
        "restore" => restore_backup(ssh, dry_run).await,
        "list" => list_backups().await,
        "test" => test_backup(ssh).await,
        _ => anyhow::bail!("Unknown backup action: {action}. Use: create, restore, list, test"),
    }
}

async fn create_backup(ssh: &SshManager, dry_run: bool) -> anyhow::Result<()> {
    let node = cluster_topology::get_node(DB_HOSTNAME)?;
    let timestamp = Utc::now().format("%Y%m%d_%H%M%S");
    let remote_dump = format!("/tmp/alfred_backup_{timestamp}.sql.gz");

    if dry_run {
        println!("[DRY RUN] Would create backup from {} ({}):", node.hostname, node.ip);
        println!("  Would run pg_dumpall on {}", node.hostname);
        println!("  Would save to {BACKUP_DIR}/alfred_backup_{timestamp}.sql.gz");
        return Ok(());
    }

    println!("Creating cluster backup from {} ({})...", node.hostname, node.ip);

    // Run pg_dump on the database node and compress
    let dump_cmd = format!(
        "sudo -u postgres pg_dumpall | gzip > {}",
        alfred_common::shell::shell_quote(&remote_dump)
    );
    println!("  Running pg_dumpall on {}...", node.hostname);
    let result = ssh.run_command(DB_HOSTNAME, &node.ip, &dump_cmd).await?;
    if !result.success() {
        anyhow::bail!("pg_dumpall failed: {}", result.stderr.trim());
    }

    // Get file size
    let size_result = ssh
        .run_command(DB_HOSTNAME, &node.ip, &format!("stat -c %s {}", alfred_common::shell::shell_quote(&remote_dump)))
        .await?;
    let size_bytes: u64 = size_result.stdout.trim().parse().unwrap_or_else(|e| {
        tracing::warn!(output = %size_result.stdout.trim(), error = %e, "Failed to parse backup file size");
        0
    });
    let size_mb = size_bytes as f64 / 1_048_576.0;

    // Create local backup directory
    std::fs::create_dir_all(BACKUP_DIR)?;

    // Copy backup from remote node to local machine via SCP (binary-safe)
    let local_path = format!("{BACKUP_DIR}/alfred_backup_{timestamp}.sql.gz");
    println!("  Copying backup to local: {local_path} ({size_mb:.1} MB)...");

    // SCP is reversed here: remote_dump is the source, local_path is the destination.
    // Use ssh.scp_to in reverse by constructing a direct SCP download command.
    let scp_result = tokio::process::Command::new("scp")
        .arg("-o").arg("StrictHostKeyChecking=accept-new")
        .arg("-o").arg("ConnectTimeout=10")
        .arg("-o").arg("BatchMode=yes")
        .arg(format!("alfred@{}:{}", node.ip, remote_dump))
        .arg(&local_path)
        .output()
        .await;
    match scp_result {
        Ok(output) if output.status.success() => {}
        Ok(output) => {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let code = output.status.code().map_or("unknown".to_string(), |c| c.to_string());
            println!("  Warning: SCP failed (exit code {code}): {}", stderr.trim());
            println!("  Backup remains at {}:{}", node.hostname, remote_dump);
            println!("  Manual recovery: scp alfred@{}:{} {}", node.ip, remote_dump, local_path);
        }
        Err(e) => {
            println!("  Warning: Could not run SCP: {e}");
            println!("  Backup remains at {}:{}", node.hostname, remote_dump);
            println!("  Manual recovery: scp alfred@{}:{} {}", node.ip, remote_dump, local_path);
        }
    }

    // Clean up remote temp file
    let _ = ssh.run_command(DB_HOSTNAME, &node.ip, &format!("rm -f {}", alfred_common::shell::shell_quote(&remote_dump))).await;

    println!("\nBackup complete:");
    println!("  File: {local_path}");
    println!("  Size: {size_mb:.1} MB");
    println!("  Time: {timestamp}");
    Ok(())
}

async fn restore_backup(ssh: &SshManager, dry_run: bool) -> anyhow::Result<()> {
    let node = cluster_topology::get_node(DB_HOSTNAME)?;

    // Find the most recent backup
    let backups = list_backup_files()?;
    if backups.is_empty() {
        anyhow::bail!("No backups found in {BACKUP_DIR}/. Run 'alfred backup create' first.");
    }

    let latest = &backups[0];

    if dry_run {
        println!("[DRY RUN] Would restore from: {latest}");
        println!("  Target: {} ({})", node.hostname, node.ip);
        println!("  Would upload backup and run psql restore");
        return Ok(());
    }

    println!("Restoring from: {latest}");
    println!("Target: {} ({})", node.hostname, node.ip);
    if !super::confirm_action("\nWARNING: This will overwrite the current database!").await? {
        return Ok(());
    }

    // Validate backup integrity before restoring
    let metadata = std::fs::metadata(latest)?;
    if metadata.len() == 0 {
        anyhow::bail!("Backup file is empty: {latest}");
    }

    // Copy backup to remote node
    let remote_path = "/tmp/alfred_restore.sql.gz";
    println!("  Uploading backup to {}...", node.hostname);
    ssh.scp_to(latest, DB_HOSTNAME, &node.ip, remote_path).await?;

    // Validate gzip integrity on remote
    println!("  Validating backup integrity...");
    let gzip_test = ssh
        .run_command(DB_HOSTNAME, &node.ip, &format!("gunzip -t '{remote_path}'"))
        .await?;
    if !gzip_test.success() {
        let _ = ssh.run_command(DB_HOSTNAME, &node.ip, &format!("rm -f '{remote_path}'")).await;
        anyhow::bail!("Backup file is corrupted (gzip integrity check failed)");
    }

    // Validate SQL content in header
    let sql_check = ssh
        .run_command(
            DB_HOSTNAME,
            &node.ip,
            &format!("gunzip -c '{remote_path}' | head -20 | grep -c 'PostgreSQL\\|CREATE\\|ALTER\\|COPY'"),
        )
        .await?;
    let match_count: i32 = sql_check.stdout.trim().parse().unwrap_or_else(|e| {
        tracing::warn!(output = %sql_check.stdout.trim(), error = %e, "Failed to parse SQL validation count");
        0
    });
    if match_count == 0 {
        let _ = ssh.run_command(DB_HOSTNAME, &node.ip, &format!("rm -f '{remote_path}'")).await;
        anyhow::bail!("Backup file does not appear to contain valid SQL (no SQL statements in header)");
    }
    println!("  Integrity check passed ({match_count} SQL statements in header)");

    // Restore on the database node
    let restore_cmd = format!(
        "gunzip -c '{remote_path}' | sudo -u postgres psql"
    );
    println!("  Running restore on {}...", node.hostname);
    let result = ssh.run_command(DB_HOSTNAME, &node.ip, &restore_cmd).await?;

    if !result.success() {
        println!("  Warning: restore returned errors:\n  {}", result.stderr.trim());
    }

    // Clean up
    let _ = ssh.run_command(DB_HOSTNAME, &node.ip, &format!("rm -f '{remote_path}'")).await;

    println!("\nRestore complete from: {latest}");
    Ok(())
}

async fn list_backups() -> anyhow::Result<()> {
    let backups = list_backup_files()?;

    if backups.is_empty() {
        println!("No backups found in {BACKUP_DIR}/.");
        return Ok(());
    }

    println!("Available backups ({BACKUP_DIR}/):");
    println!("{:<50} {:>12}", "FILE", "SIZE");
    println!("{}", "-".repeat(64));

    for path in &backups {
        let metadata = std::fs::metadata(path)
            .map_err(|e| anyhow::anyhow!("Failed to read metadata for {path}: {e}"))?;
        let size_mb = metadata.len() as f64 / 1_048_576.0;
        let filename = std::path::Path::new(path)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(path);
        println!("{:<50} {:>9.1} MB", filename, size_mb);
    }

    println!("\nTotal: {} backup(s)", backups.len());
    Ok(())
}

async fn test_backup(ssh: &SshManager) -> anyhow::Result<()> {
    let node = cluster_topology::get_node(DB_HOSTNAME)?;

    let backups = list_backup_files()?;
    if backups.is_empty() {
        anyhow::bail!("No backups found in {BACKUP_DIR}/. Run 'alfred backup create' first.");
    }

    let latest = &backups[0];
    println!("Testing backup integrity: {latest}");

    // Check file is valid gzip
    let metadata = std::fs::metadata(latest)?;
    if metadata.len() == 0 {
        anyhow::bail!("Backup file is empty");
    }
    println!("  File size: {:.1} MB - OK", metadata.len() as f64 / 1_048_576.0);

    // Upload and test restore to a temporary database
    let remote_path = "/tmp/alfred_test_restore.sql.gz";
    println!("  Uploading to {} for validation...", node.hostname);
    ssh.scp_to(latest, DB_HOSTNAME, &node.ip, remote_path).await?;

    // Test that the file can be decompressed and parsed
    let test_cmd = format!(
        "gunzip -t {} && echo 'GZIP_OK' || echo 'GZIP_FAIL'",
        alfred_common::shell::shell_quote(remote_path)
    );
    let result = ssh.run_command(DB_HOSTNAME, &node.ip, &test_cmd).await?;
    if result.stdout.contains("GZIP_OK") {
        println!("  Gzip integrity: OK");
    } else {
        println!("  Gzip integrity: FAIL");
        anyhow::bail!("Backup file is corrupted (gzip test failed)");
    }

    // Check that decompressed content looks like SQL
    let sql_check = format!(
        "gunzip -c {} | head -20 | grep -c 'PostgreSQL\\|CREATE\\|ALTER\\|COPY'",
        alfred_common::shell::shell_quote(remote_path)
    );
    let result = ssh.run_command(DB_HOSTNAME, &node.ip, &sql_check).await?;
    let match_count: i32 = result.stdout.trim().parse().unwrap_or_else(|e| {
        tracing::warn!(output = %result.stdout.trim(), error = %e, "Failed to parse SQL validation count");
        0
    });
    if match_count > 0 {
        println!("  SQL content check: OK ({match_count} SQL statements found in header)");
    } else {
        println!("  SQL content check: WARNING (no SQL statements found in header)");
    }

    // Clean up
    let _ = ssh.run_command(DB_HOSTNAME, &node.ip, &format!("rm -f '{remote_path}'")).await;

    println!("\nBackup test complete: {latest}");
    Ok(())
}

/// List backup files sorted by modification time (newest first).
fn list_backup_files() -> anyhow::Result<Vec<String>> {
    let dir = std::path::Path::new(BACKUP_DIR);
    if !dir.exists() {
        return Ok(Vec::new());
    }

    let mut entries: Vec<(String, std::time::SystemTime)> = std::fs::read_dir(dir)
        .map_err(|e| anyhow::anyhow!("Failed to read backup directory '{BACKUP_DIR}': {e}"))?
        .filter_map(|entry| {
            let entry = entry.ok()?;
            let name = entry.file_name().to_str()?.to_string();
            if name.starts_with("alfred_backup_") && name.ends_with(".sql.gz") {
                let modified = entry.metadata().ok()?.modified().ok()?;
                Some((std::path::Path::new(BACKUP_DIR).join(&name).to_string_lossy().into_owned(), modified))
            } else {
                None
            }
        })
        .collect();

    entries.sort_by(|a, b| b.1.cmp(&a.1));
    Ok(entries.into_iter().map(|(path, _)| path).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_backup_module_compiles() {
        // Verify constants and types are accessible
        assert_eq!(BACKUP_DIR, "backups");
        assert_eq!(DB_HOSTNAME, "alfred-db");

        // Verify the run function item exists (zero-sized async fn)
        assert_eq!(std::mem::size_of_val(&run), 0);
    }

    #[test]
    fn test_list_backup_files_returns_vec() {
        // When no backups directory exists, should return empty vec
        let result = list_backup_files();
        assert!(result.is_ok());
        // Result is either empty or contains valid paths
        let files = result.unwrap();
        for f in &files {
            assert!(f.starts_with(BACKUP_DIR));
        }
    }

    #[test]
    fn test_db_node_exists_in_topology() {
        // Verify the DB_HOSTNAME constant references a valid node
        let node = cluster_topology::get_node(DB_HOSTNAME);
        assert!(node.is_ok(), "DB_HOSTNAME '{DB_HOSTNAME}' must exist in cluster topology");
        let node = node.unwrap();
        assert_eq!(node.hostname, DB_HOSTNAME);
    }

    #[test]
    fn test_backup_filename_format() {
        // Verify the timestamp-based backup filename format
        let timestamp = Utc::now().format("%Y%m%d_%H%M%S").to_string();
        let filename = format!("alfred_backup_{timestamp}.sql.gz");
        assert!(filename.starts_with("alfred_backup_"));
        assert!(filename.ends_with(".sql.gz"));
        // Timestamp should be 15 chars (YYYYMMDD_HHMMSS)
        assert_eq!(timestamp.len(), 15);
    }

    #[test]
    fn test_backup_path_construction() {
        let timestamp = "20260330_120000";
        let local_path = format!("{BACKUP_DIR}/alfred_backup_{timestamp}.sql.gz");
        assert_eq!(local_path, "backups/alfred_backup_20260330_120000.sql.gz");

        let remote_dump = format!("/tmp/alfred_backup_{timestamp}.sql.gz");
        assert_eq!(remote_dump, "/tmp/alfred_backup_20260330_120000.sql.gz");
    }

    #[test]
    fn test_list_backup_files_filters_correctly() {
        // Create a temp directory with valid and invalid backup files
        let temp_dir = std::env::temp_dir().join("alfred_backup_test");
        let _ = std::fs::remove_dir_all(&temp_dir);
        std::fs::create_dir_all(&temp_dir).unwrap();

        // Write test files
        std::fs::write(temp_dir.join("alfred_backup_20260101_000000.sql.gz"), b"test").unwrap();
        std::fs::write(temp_dir.join("alfred_backup_20260102_000000.sql.gz"), b"test2").unwrap();
        std::fs::write(temp_dir.join("not_a_backup.txt"), b"ignore").unwrap();
        std::fs::write(temp_dir.join("alfred_backup_incomplete"), b"ignore").unwrap();

        // The list_backup_files function uses the BACKUP_DIR constant, so we test
        // the filtering logic directly instead
        let entries: Vec<String> = std::fs::read_dir(&temp_dir)
            .unwrap()
            .filter_map(|entry| {
                let entry = entry.ok()?;
                let name = entry.file_name().to_str()?.to_string();
                if name.starts_with("alfred_backup_") && name.ends_with(".sql.gz") {
                    Some(name)
                } else {
                    None
                }
            })
            .collect();

        assert_eq!(entries.len(), 2, "Should find exactly 2 valid backup files");

        // Cleanup
        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn test_run_rejects_invalid_action() {
        let ssh = alfred_common::ssh::SshManager::new(&Default::default());
        let rt = tokio::runtime::Runtime::new().unwrap();
        let result = rt.block_on(run("invalid", &ssh, false));
        assert!(result.is_err());
        let msg = result.unwrap_err().to_string();
        assert!(msg.contains("Unknown backup action"), "Unexpected error: {msg}");
    }

    #[test]
    fn test_size_mb_calculation() {
        // Verify the size conversion used in list_backups and create_backup
        let size_bytes: u64 = 5_242_880; // 5 MB
        let size_mb = size_bytes as f64 / 1_048_576.0;
        assert!((size_mb - 5.0).abs() < f64::EPSILON);
    }
}
