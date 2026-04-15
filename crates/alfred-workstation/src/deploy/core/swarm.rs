/// Docker Swarm management via the bollard Docker API client.
///
/// Ported from `alfred-deploy-manager/backend/app/core/swarm_manager.py`.
use bollard::Docker;
use tracing::{info, warn};

use alfred_web::error::AppError;

/// Docker Swarm manager. Docker is optional — when absent, all operations
/// return `AppError::unavailable` so the server can still start without Docker.
pub struct SwarmManager {
    docker: Option<Docker>,
}

impl SwarmManager {
    /// Connect to the local Docker daemon. Fails if Docker is unreachable.
    pub fn new() -> Result<Self, bollard::errors::Error> {
        let docker = Docker::connect_with_local_defaults()?;
        info!("Connected to Docker daemon");
        Ok(Self { docker: Some(docker) })
    }

    /// Try to connect to Docker; if unavailable, log a warning and continue.
    pub fn new_optional() -> Self {
        match Docker::connect_with_local_defaults() {
            Ok(docker) => {
                info!("Connected to Docker daemon");
                Self { docker: Some(docker) }
            }
            Err(e) => {
                warn!("Docker not available: {e}. Swarm features disabled.");
                Self { docker: None }
            }
        }
    }

    /// Get Docker Swarm info.
    pub async fn get_swarm_info(&self) -> Result<bollard::models::SystemInfo, AppError> {
        let docker = self.docker.as_ref().ok_or_else(|| {
            AppError::unavailable("Docker not available")
        })?;
        docker.info().await.map_err(AppError::from_internal)
    }

    /// List all Docker services.
    pub async fn list_services(&self) -> Result<Vec<bollard::models::Service>, AppError> {
        let docker = self.docker.as_ref().ok_or_else(|| {
            AppError::unavailable("Docker not available")
        })?;
        use bollard::service::ListServicesOptions;
        let options: ListServicesOptions<String> = Default::default();
        docker
            .list_services(Some(options))
            .await
            .map_err(AppError::from_internal)
    }

    /// Get the inner Docker client for advanced operations.
    pub fn docker(&self) -> Result<&Docker, AppError> {
        self.docker.as_ref().ok_or_else(|| {
            AppError::unavailable("Docker not available")
        })
    }

    /// Returns true if Docker is connected.
    pub fn is_available(&self) -> bool {
        self.docker.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_swarm_manager_struct() {
        // Verify the SwarmManager type exists and has expected methods.
        let _: fn() -> Result<SwarmManager, bollard::errors::Error> = SwarmManager::new;
    }

    #[test]
    fn test_new_optional_without_docker() {
        // In test/CI environments Docker is typically not available.
        // new_optional should succeed regardless.
        let sm = SwarmManager::new_optional();
        // We can't assert is_available because it depends on the environment,
        // but the constructor must not panic.
        let _ = sm.is_available();
    }

    #[test]
    fn test_docker_accessor_returns_error_when_none() {
        let sm = SwarmManager { docker: None };
        let result = sm.docker();
        assert!(result.is_err());
    }
}
