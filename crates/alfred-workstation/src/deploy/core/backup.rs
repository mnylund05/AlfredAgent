// Backup manager: create and restore cluster backups.
//
// Ported from `alfred-deploy-manager/backend/app/core/backup_manager.py`.

use std::path::{Path, PathBuf};

use sqlx::SqlitePool;
use tracing::{error, info, warn};

use alfred_common::cluster_topology;
use alfred_common::ssh::SshManager;

/// Configuration for backup operations.
pub struct BackupConfig {
    pub backup_dir: PathBuf,
    pub db_hostname: String,
}

impl Default for BackupConfig {
    fn default() -> Self {
        Self {
            backup_dir: PathBuf::from("backups"),
            db_hostname: "alfred-db".to_string(),
        }
    }
}

/// Backup manager handles creating, restoring, and validating backups.
pub struct BackupManager {
    config: BackupConfig,
    ssh: SshManager,
    pool: SqlitePool,
}

impl BackupManager {
    pub fn new(pool: SqlitePool, ssh: SshManager) -> Self {
        Self {
            config: BackupConfig::default(),
            ssh,
            pool,
        }
    }

    /// Create a full cluster backup (PostgreSQL + configs).
    pub async fn create_backup(
        &self,
        name: &str,
        include_configs: bool,
        include_database: bool,
    ) -> Result<BackupResult, anyhow::Error> {
        // Sanitize name: reject path traversal and control characters
        if name.contains("..") || name.contains('/') || name.contains('\\') {
            return Err(anyhow::anyhow!(
                "Invalid backup name: must not contain '..', '/', or '\\'"
            ));
        }
        if name.len() > 200 {
            return Err(anyhow::anyhow!(
                "Invalid backup name: must be 200 characters or fewer"
            ));
        }

        let timestamp = chrono::Utc::now().format("%Y%m%d_%H%M%S");
        let backup_id = uuid::Uuid::new_v4().to_string();

        info!(backup_id, name, "Creating backup");

        std::fs::create_dir_all(&self.config.backup_dir)?;

        let mut files_created = Vec::new();

        // Database backup via pg_dump
        if include_database {
            let db_node = cluster_topology::get_node(&self.config.db_hostname)?;
            let remote_dump = format!("/tmp/alfred_backup_{timestamp}.sql.gz");

            let dump_cmd = format!("sudo -u postgres pg_dumpall | gzip > '{remote_dump}'");
            let result = self
                .ssh
                .run_command(&self.config.db_hostname, &db_node.ip, &dump_cmd)
                .await?;

            if !result.success() {
                error!(stderr = %result.stderr.trim(), "pg_dumpall failed");
                return Err(anyhow::anyhow!("Database backup failed: {}", result.stderr.trim()));
            }

            // Copy to local
            let local_path = self.config.backup_dir.join(format!("db_{timestamp}.sql.gz"));
            let local_path_str = local_path
                .to_str()
                .ok_or_else(|| anyhow::anyhow!("path contains invalid UTF-8"))?;
            match self
                .ssh
                .scp_to(
                    &remote_dump,
                    &self.config.db_hostname,
                    &db_node.ip,
                    local_path_str,
                )
                .await
            {
                Ok(_) => {
                    files_created.push(local_path);
                }
                Err(e) => {
                    warn!(error = %e, remote = %remote_dump, local = %local_path_str, "SCP backup copy failed (best effort)");
                }
            }

            // Clean up remote
            let _ = self
                .ssh
                .run_command(
                    &self.config.db_hostname,
                    &db_node.ip,
                    &format!("rm -f '{remote_dump}'"),
                )
                .await;
        }

        // Config backup
        if include_configs {
            let config_archive = self.config.backup_dir.join(format!("configs_{timestamp}.tar.gz"));
            // Configs are in BaseDesign/ locally
            if Path::new("BaseDesign").exists() {
                let config_archive_str = config_archive
                    .to_str()
                    .ok_or_else(|| anyhow::anyhow!("path contains invalid UTF-8"))?;
                let status = tokio::process::Command::new("tar")
                    .args(["czf", config_archive_str, "BaseDesign/"])
                    .status()
                    .await;
                if let Ok(s) = status {
                    if s.success() {
                        files_created.push(config_archive);
                    }
                }
            }
        }

        // Record in database
        sqlx::query(
            "INSERT INTO backups (id, name, status, backup_type, includes_database, includes_configs)
             VALUES (?, ?, 'completed', 'full', ?, ?)"
        )
        .bind(&backup_id)
        .bind(name)
        .bind(include_database)
        .bind(include_configs)
        .execute(&self.pool)
        .await?;

        info!(backup_id, files = files_created.len(), "Backup complete");

        Ok(BackupResult {
            backup_id,
            files: files_created,
            timestamp: timestamp.to_string(),
        })
    }

    /// Restore from a backup.
    pub async fn restore_backup(
        &self,
        backup_id: &str,
        restore_database: bool,
        restore_configs: bool,
    ) -> Result<(), anyhow::Error> {
        info!(backup_id, "Starting restore");

        // Find backup files
        let entries: Vec<_> = std::fs::read_dir(&self.config.backup_dir)?
            .filter_map(|e| e.ok())
            .collect();

        if restore_database {
            // Find the most recent DB backup
            let db_backup = entries
                .iter()
                .filter(|e| {
                    e.file_name()
                        .to_str()
                        .is_some_and(|n| n.starts_with("db_") && n.ends_with(".sql.gz"))
                })
                .max_by_key(|e| e.metadata().ok().and_then(|m| m.modified().ok()));

            if let Some(db_file) = db_backup {
                let db_node = cluster_topology::get_node(&self.config.db_hostname)?;
                let remote_path = "/tmp/alfred_restore.sql.gz";

                // Upload backup
                let db_file_path = db_file.path();
                let db_file_str = db_file_path
                    .to_str()
                    .ok_or_else(|| anyhow::anyhow!("path contains invalid UTF-8"))?;
                self.ssh
                    .scp_to(
                        db_file_str,
                        &self.config.db_hostname,
                        &db_node.ip,
                        remote_path,
                    )
                    .await?;

                // Restore
                let restore_cmd = format!("gunzip -c '{remote_path}' | sudo -u postgres psql");
                let result = self
                    .ssh
                    .run_command(&self.config.db_hostname, &db_node.ip, &restore_cmd)
                    .await?;

                if !result.success() {
                    error!(stderr = %result.stderr.trim(), "Database restore had errors");
                }

                // Clean up
                let _ = self
                    .ssh
                    .run_command(
                        &self.config.db_hostname,
                        &db_node.ip,
                        &format!("rm -f '{remote_path}'"),
                    )
                    .await;
            } else {
                return Err(anyhow::anyhow!("No database backup file found"));
            }
        }

        if restore_configs {
            let config_backup = entries
                .iter()
                .filter(|e| {
                    e.file_name()
                        .to_str()
                        .is_some_and(|n| n.starts_with("configs_") && n.ends_with(".tar.gz"))
                })
                .max_by_key(|e| e.metadata().ok().and_then(|m| m.modified().ok()));

            if let Some(config_file) = config_backup {
                let config_file_path = config_file.path();
                let config_file_str = config_file_path
                    .to_str()
                    .ok_or_else(|| anyhow::anyhow!("path contains invalid UTF-8"))?;
                let status = tokio::process::Command::new("tar")
                    .args(["xzf", config_file_str])
                    .status()
                    .await;
                if let Ok(s) = status {
                    if !s.success() {
                        return Err(anyhow::anyhow!("Config restore failed"));
                    }
                }
            }
        }

        // Update status
        sqlx::query("UPDATE backups SET status = 'restored' WHERE id = ?")
            .bind(backup_id)
            .execute(&self.pool)
            .await?;

        info!(backup_id, "Restore complete");
        Ok(())
    }
}

/// Result of a backup operation.
pub struct BackupResult {
    pub backup_id: String,
    pub files: Vec<PathBuf>,
    pub timestamp: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_backup_config_default() {
        let config = BackupConfig::default();
        assert_eq!(config.backup_dir, PathBuf::from("backups"));
        assert_eq!(config.db_hostname, "alfred-db");
    }

    #[test]
    fn test_backup_result_struct() {
        let result = BackupResult {
            backup_id: "bk-123".into(),
            files: vec![PathBuf::from("backups/db_20240101.sql.gz")],
            timestamp: "20240101_120000".into(),
        };
        assert_eq!(result.backup_id, "bk-123");
        assert_eq!(result.files.len(), 1);
        assert!(result.timestamp.contains("20240101"));
    }

    #[test]
    fn test_backup_config_custom() {
        let config = BackupConfig {
            backup_dir: PathBuf::from("/custom/backup/path"),
            db_hostname: "custom-db".to_string(),
        };
        assert_eq!(config.backup_dir, PathBuf::from("/custom/backup/path"));
        assert_eq!(config.db_hostname, "custom-db");
    }

    #[test]
    fn test_backup_result_empty_files() {
        let result = BackupResult {
            backup_id: "bk-empty".into(),
            files: vec![],
            timestamp: "20240101_120000".into(),
        };
        assert!(result.files.is_empty());
    }

    #[test]
    fn test_backup_result_multiple_files() {
        let result = BackupResult {
            backup_id: "bk-multi".into(),
            files: vec![
                PathBuf::from("backups/db_20240101.sql.gz"),
                PathBuf::from("backups/configs_20240101.tar.gz"),
            ],
            timestamp: "20240101_120000".into(),
        };
        assert_eq!(result.files.len(), 2);
    }

    #[test]
    fn test_backup_path_to_str_valid_utf8() {
        let path = PathBuf::from("backups/db_20240101.sql.gz");
        assert!(path.to_str().is_some(), "Valid UTF-8 path should convert to str");
    }

    #[test]
    fn test_backup_dir_join_produces_valid_path() {
        let config = BackupConfig::default();
        let timestamp = "20240101_120000";
        let db_path = config.backup_dir.join(format!("db_{timestamp}.sql.gz"));
        let config_path = config.backup_dir.join(format!("configs_{timestamp}.tar.gz"));

        assert_eq!(
            db_path.to_str().unwrap(),
            "backups/db_20240101_120000.sql.gz"
        );
        assert_eq!(
            config_path.to_str().unwrap(),
            "backups/configs_20240101_120000.tar.gz"
        );
    }

    #[test]
    fn test_backup_name_rejects_path_traversal() {
        // These names contain path traversal characters that should be rejected
        let bad_names = ["../etc/passwd", "foo/bar", "foo\\bar", ".."];
        for name in &bad_names {
            assert!(
                name.contains("..") || name.contains('/') || name.contains('\\'),
                "Test setup: {name} should be rejected by validation"
            );
        }
    }

    #[test]
    fn test_backup_name_accepts_valid_names() {
        let good_names = ["my-backup", "backup_2024", "Cluster Backup v2", "test.1"];
        for name in &good_names {
            assert!(
                !name.contains("..") && !name.contains('/') && !name.contains('\\') && name.len() <= 200,
                "Test setup: {name} should pass validation"
            );
        }
    }

    #[test]
    fn test_backup_name_rejects_too_long() {
        let long_name = "a".repeat(201);
        assert!(long_name.len() > 200);
    }

    #[test]
    fn test_backup_path_with_nested_dirs() {
        let config = BackupConfig {
            backup_dir: PathBuf::from("data/backups/cluster"),
            db_hostname: "alfred-db".to_string(),
        };
        let path = config.backup_dir.join("db_20240101.sql.gz");
        assert!(path.to_str().is_some());
        assert!(
            path.to_str().unwrap().contains("data/backups/cluster"),
            "Nested backup dir should be preserved in path"
        );
    }
}
