/// Wake word model deployment to cluster nodes.
///
/// Ported from `alfred-wake-word/backend/app/core/deployer.py`.
use alfred_common::cluster_topology;
use alfred_common::ssh::SshManager;
use serde::Serialize;
use tracing::{info, warn};

/// Deployment target information.
#[derive(Debug, Clone, Serialize)]
pub struct DeployTarget {
    pub node_name: String,
    pub node_ip: String,
    pub service_type: String,
    pub service_name: String,
}

/// Get all deployment targets for wake word models.
pub fn get_deploy_targets() -> Vec<DeployTarget> {
    vec![
        DeployTarget {
            node_name: "alfred-ai-functions".into(),
            node_ip: cluster_topology::get_node_ip("alfred-ai-functions")
                .map(|ip| ip.to_string())
                .unwrap_or_default(),
            service_type: "docker".into(),
            service_name: "ai-functions-stack_wyoming-openwakeword".into(),
        },
        DeployTarget {
            node_name: "alfred-kitchen".into(),
            node_ip: cluster_topology::get_node_ip("alfred-kitchen")
                .map(|ip| ip.to_string())
                .unwrap_or_default(),
            service_type: "systemd".into(),
            service_name: "wyoming-openwakeword".into(),
        },
        DeployTarget {
            node_name: "alfred-bedroom".into(),
            node_ip: cluster_topology::get_node_ip("alfred-bedroom")
                .map(|ip| ip.to_string())
                .unwrap_or_default(),
            service_type: "systemd".into(),
            service_name: "wyoming-openwakeword".into(),
        },
    ]
}

/// Deploy a model to a target node.
pub async fn deploy_model(
    ssh: &SshManager,
    target: &DeployTarget,
    local_model_path: &str,
    remote_model_dir: &str,
) -> Result<String, anyhow::Error> {
    let remote_path = format!("{remote_model_dir}/{}", std::path::Path::new(local_model_path)
        .file_name()
        .unwrap_or_default()
        .to_string_lossy());

    // Upload model via SCP
    ssh.scp_to(
        local_model_path,
        &target.node_name,
        &target.node_ip,
        &format!("/tmp/{}", std::path::Path::new(local_model_path)
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()),
    )
    .await?;

    // Move to final location
    let tmp_path = format!("/tmp/{}", std::path::Path::new(local_model_path)
        .file_name()
        .unwrap_or_default()
        .to_string_lossy());

    ssh.run_command(
        &target.node_name,
        &target.node_ip,
        &format!("sudo mv {tmp_path} {remote_path} && sudo chmod 644 {remote_path}"),
    )
    .await?;

    // Restart service
    match target.service_type.as_str() {
        "systemd" => {
            ssh.restart_service(&target.node_name, &target.node_ip, &target.service_name)
                .await?;
        }
        "docker" => {
            ssh.run_command(
                &target.node_name,
                &target.node_ip,
                &format!(
                    "sudo docker service update --force {}",
                    target.service_name
                ),
            )
            .await?;
        }
        _ => {
            warn!(service_type = %target.service_type, "Unknown service type");
        }
    }

    info!(
        node = %target.node_name,
        path = %remote_path,
        "Model deployed successfully"
    );

    Ok(remote_path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_get_deploy_targets_count() {
        let targets = get_deploy_targets();
        assert_eq!(
            targets.len(),
            3,
            "Expected 3 deploy targets (ai-functions, kitchen, bedroom)"
        );
    }

    #[test]
    fn test_deploy_target_fields() {
        let targets = get_deploy_targets();
        for target in &targets {
            assert!(
                !target.node_name.is_empty(),
                "Target node_name should not be empty"
            );
            assert!(
                !target.node_ip.is_empty(),
                "Target node_ip should not be empty for {}",
                target.node_name
            );
            assert!(
                !target.service_type.is_empty(),
                "Target service_type should not be empty for {}",
                target.node_name
            );
            assert!(
                !target.service_name.is_empty(),
                "Target service_name should not be empty for {}",
                target.node_name
            );
        }
    }

    #[test]
    fn test_deploy_targets_contain_expected_nodes() {
        let targets = get_deploy_targets();
        let names: Vec<&str> = targets.iter().map(|t| t.node_name.as_str()).collect();
        assert!(names.contains(&"alfred-ai-functions"));
        assert!(names.contains(&"alfred-kitchen"));
        assert!(names.contains(&"alfred-bedroom"));
    }
}
