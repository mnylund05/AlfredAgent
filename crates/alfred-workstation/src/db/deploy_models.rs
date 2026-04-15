/// Database models for the deployment manager.
///
/// These map directly to the SQLite tables created in 001_initial.sql.
/// Uses sqlx query_as with FromRow for deserialization.
use serde::{Deserialize, Serialize};
use sqlx::FromRow;

use alfred_common::config::default_ssh_user;

// ── Node ──

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct Node {
    pub hostname: String,
    pub ip_address: String,
    pub mac_address: Option<String>,
    pub role: String,
    pub hardware_type: String,
    pub swarm_status: Option<String>,
    pub swarm_node_id: Option<String>,
    pub is_reachable: bool,
    pub ssh_verified: bool,
    pub last_seen: Option<String>,
    pub last_error: Option<String>,
    pub has_hailo: bool,
    pub has_audio_hw: bool,
    pub has_nvme: bool,
    pub metrics: Option<String>,
    pub ssh_user: String,
    pub ssh_port: i32,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Deserialize)]
pub struct CreateNode {
    pub hostname: String,
    pub ip_address: String,
    pub mac_address: Option<String>,
    pub role: String,
    pub hardware_type: String,
    #[serde(default)]
    pub has_hailo: bool,
    #[serde(default)]
    pub has_audio_hw: bool,
    #[serde(default)]
    pub has_nvme: bool,
    #[serde(default = "default_ssh_user")]
    pub ssh_user: String,
    #[serde(default = "default_ssh_port")]
    pub ssh_port: i32,
}


fn default_ssh_port() -> i32 {
    22
}

impl CreateNode {
    /// Validate input fields before inserting into the database.
    pub fn validate(&self) -> Result<(), String> {
        if !(1..=65535).contains(&self.ssh_port) {
            return Err(format!(
                "ssh_port must be between 1 and 65535, got {}",
                self.ssh_port
            ));
        }
        if self.hostname.is_empty() {
            return Err("hostname must not be empty".into());
        }
        if self.ip_address.is_empty() {
            return Err("ip_address must not be empty".into());
        }
        Ok(())
    }
}

#[derive(Debug, Deserialize)]
pub struct UpdateNode {
    pub mac_address: Option<String>,
    pub role: Option<String>,
    pub hardware_type: Option<String>,
    pub swarm_status: Option<String>,
    pub has_hailo: Option<bool>,
    pub has_audio_hw: Option<bool>,
    pub has_nvme: Option<bool>,
    pub ssh_user: Option<String>,
    pub ssh_port: Option<i32>,
}

// ── Deployment ──

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct Deployment {
    pub id: String,
    #[serde(rename = "type")]
    #[sqlx(rename = "type")]
    pub deployment_type: String,
    pub status: String,
    pub name: Option<String>,
    pub description: Option<String>,
    pub created_at: String,
    pub started_at: Option<String>,
    pub completed_at: Option<String>,
    pub initiated_by: String,
    pub configuration: Option<String>,
    pub result: Option<String>,
    pub error_message: Option<String>,
    pub error_details: Option<String>,
    pub total_steps: i32,
    pub completed_steps: i32,
    pub current_step: Option<String>,
}

impl Deployment {
    pub fn progress_percent(&self) -> f64 {
        if self.total_steps == 0 {
            return 0.0;
        }
        (self.completed_steps as f64 / self.total_steps as f64) * 100.0
    }
}

#[derive(Debug, Deserialize)]
pub struct StartDeploymentRequest {
    pub name: Option<String>,
    pub phases: Option<Vec<i32>>,
    pub description: Option<String>,
    pub node_overrides: Option<std::collections::HashMap<i32, Vec<String>>>,
}

#[derive(Debug, Deserialize)]
pub struct StartPhaseRequest {
    pub phase_number: i32,
    pub node_hostname: Option<String>,
}

// ── Phase Execution ──

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct PhaseExecution {
    pub id: String,
    pub deployment_id: String,
    pub phase_number: i32,
    pub phase_name: String,
    pub node_hostname: String,
    pub status: String,
    pub created_at: String,
    pub started_at: Option<String>,
    pub completed_at: Option<String>,
    pub output_log: Option<String>,
    pub error_log: Option<String>,
    pub exit_code: Option<i32>,
    pub progress_percent: i32,
    pub current_step: Option<String>,
}

// ── Backup ──

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct Backup {
    pub id: String,
    pub name: String,
    pub description: Option<String>,
    pub backup_type: String,
    pub status: String,
    pub file_path: Option<String>,
    pub file_size_bytes: Option<i64>,
    pub includes_configs: bool,
    pub includes_database: bool,
    pub includes_volumes: bool,
    pub includes_secrets: bool,
    pub backup_metadata: Option<String>,
    pub source_nodes: Option<String>,
    pub source_stacks: Option<String>,
    pub started_at: Option<String>,
    pub completed_at: Option<String>,
    pub error_message: Option<String>,
    pub restored_at: Option<String>,
    pub restored_by: Option<String>,
    pub created_at: String,
}

#[derive(Debug, Deserialize)]
pub struct CreateBackup {
    pub name: String,
    pub description: Option<String>,
    pub backup_type: String,
    #[serde(default)]
    pub includes_configs: bool,
    #[serde(default)]
    pub includes_database: bool,
    #[serde(default)]
    pub includes_volumes: bool,
    #[serde(default)]
    pub includes_secrets: bool,
    pub source_nodes: Option<Vec<String>>,
    pub source_stacks: Option<Vec<String>>,
}

// ── Audit Log ──

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct AuditLog {
    pub id: String,
    pub timestamp: String,
    pub user: String,
    pub action: String,
    pub resource_type: Option<String>,
    pub resource_id: Option<String>,
    pub details: Option<String>,
    pub message: Option<String>,
    pub ip_address: Option<String>,
    pub level: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_default_ssh_user() {
        assert_eq!(default_ssh_user(), "alfred");
    }

    #[test]
    fn test_default_ssh_port() {
        assert_eq!(default_ssh_port(), 22);
    }

    #[test]
    fn test_deployment_progress_percent_normal() {
        let dep = Deployment {
            id: "test-id".into(),
            deployment_type: "FULL".into(),
            status: "RUNNING".into(),
            name: None,
            description: None,
            created_at: "2024-01-01".into(),
            started_at: None,
            completed_at: None,
            initiated_by: "user".into(),
            configuration: None,
            result: None,
            error_message: None,
            error_details: None,
            total_steps: 10,
            completed_steps: 5,
            current_step: None,
        };
        let progress = dep.progress_percent();
        assert!((progress - 50.0).abs() < f64::EPSILON);
    }

    #[test]
    fn test_deployment_progress_percent_zero_total() {
        let dep = Deployment {
            id: "test-id".into(),
            deployment_type: "FULL".into(),
            status: "PENDING".into(),
            name: None,
            description: None,
            created_at: "2024-01-01".into(),
            started_at: None,
            completed_at: None,
            initiated_by: "user".into(),
            configuration: None,
            result: None,
            error_message: None,
            error_details: None,
            total_steps: 0,
            completed_steps: 0,
            current_step: None,
        };
        assert!((dep.progress_percent() - 0.0).abs() < f64::EPSILON);
    }

    #[test]
    fn test_deployment_progress_percent_complete() {
        let dep = Deployment {
            id: "test-id".into(),
            deployment_type: "FULL".into(),
            status: "COMPLETED".into(),
            name: None,
            description: None,
            created_at: "2024-01-01".into(),
            started_at: None,
            completed_at: None,
            initiated_by: "user".into(),
            configuration: None,
            result: None,
            error_message: None,
            error_details: None,
            total_steps: 8,
            completed_steps: 8,
            current_step: None,
        };
        assert!((dep.progress_percent() - 100.0).abs() < f64::EPSILON);
    }

    #[test]
    fn test_create_node_struct() {
        let node = CreateNode {
            hostname: "alfred-test".into(),
            ip_address: "192.168.8.99".into(),
            mac_address: Some("aa:bb:cc:dd:ee:ff".into()),
            role: "WORKER".into(),
            hardware_type: "PI5_8GB".into(),
            has_hailo: true,
            has_audio_hw: false,
            has_nvme: true,
            ssh_user: default_ssh_user(),
            ssh_port: default_ssh_port(),
        };
        assert_eq!(node.hostname, "alfred-test");
        assert_eq!(node.ssh_user, "alfred");
        assert_eq!(node.ssh_port, 22);
        assert!(node.has_hailo);
        assert!(node.has_nvme);
        assert!(!node.has_audio_hw);
    }

    #[test]
    fn test_phase_execution_struct() {
        let pe = PhaseExecution {
            id: "pe-1".into(),
            deployment_id: "dep-1".into(),
            phase_number: 3,
            phase_name: "Join Swarm".into(),
            node_hostname: "alfred-speech".into(),
            status: "COMPLETED".into(),
            created_at: "2024-01-01".into(),
            started_at: Some("2024-01-01T00:01:00".into()),
            completed_at: Some("2024-01-01T00:02:00".into()),
            output_log: Some("ok".into()),
            error_log: None,
            exit_code: Some(0),
            progress_percent: 100,
            current_step: None,
        };
        assert_eq!(pe.phase_number, 3);
        assert_eq!(pe.status, "COMPLETED");
        assert_eq!(pe.progress_percent, 100);
    }

    #[test]
    fn test_backup_struct() {
        let backup = Backup {
            id: "bk-1".into(),
            name: "pre-deploy".into(),
            description: Some("Before deployment".into()),
            backup_type: "full".into(),
            status: "completed".into(),
            file_path: None,
            file_size_bytes: None,
            includes_configs: true,
            includes_database: true,
            includes_volumes: false,
            includes_secrets: false,
            backup_metadata: None,
            source_nodes: None,
            source_stacks: None,
            started_at: None,
            completed_at: None,
            error_message: None,
            restored_at: None,
            restored_by: None,
            created_at: "2024-01-01".into(),
        };
        assert_eq!(backup.name, "pre-deploy");
        assert!(backup.includes_configs);
        assert!(backup.includes_database);
    }
}
