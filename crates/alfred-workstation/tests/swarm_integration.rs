//! Integration tests for Docker Swarm operations against a real Docker daemon.
//!
//! These tests require Docker to be installed and running, and are marked
//! `#[ignore]` so they only run when explicitly invoked:
//!
//!     cargo test -p alfred-workstation --test swarm_integration -- --ignored

use alfred_workstation::deploy::core::swarm::SwarmManager;

#[tokio::test]
#[ignore] // requires Docker daemon to be running
async fn test_swarm_info_with_docker() {
    let sm = SwarmManager::new().expect("Docker should be reachable");
    assert!(sm.is_available(), "SwarmManager should report Docker available");

    let info = sm.get_swarm_info().await;
    assert!(
        info.is_ok(),
        "get_swarm_info should succeed with a running Docker: {:?}",
        info.err()
    );
    let info = info.unwrap();
    // SystemInfo should at least have an OS type
    assert!(
        info.os_type.is_some(),
        "Docker system info should include os_type"
    );
}

#[tokio::test]
#[ignore] // requires Docker daemon to be running
async fn test_list_services_with_docker() {
    let sm = SwarmManager::new().expect("Docker should be reachable");

    let services = sm.list_services().await;
    // If swarm is not initialized, this may return an error or empty list.
    // With Docker running but no swarm, bollard may return an error.
    // Either outcome is acceptable for this integration test.
    match services {
        Ok(list) => {
            // Services list may be empty if no swarm stack is deployed.
            // Just verify the call completes and returns a valid Vec.
            // An empty list is perfectly fine when no stacks are deployed.
            let _ = list.len();
        }
        Err(e) => {
            // Swarm not initialized is an acceptable error
            let msg = format!("{e:?}");
            assert!(
                msg.contains("swarm") || msg.contains("not a swarm") || msg.contains("503"),
                "Expected swarm-related error, got: {msg}"
            );
        }
    }
}

#[tokio::test]
#[ignore] // requires Docker daemon to be running with swarm initialized
async fn test_list_stacks_with_docker() {
    let sm = SwarmManager::new().expect("Docker should be reachable");

    // list_stacks works by listing services and extracting stack namespace labels.
    // This test verifies the SwarmManager.list_services() path used by the stacks API.
    let services = sm.list_services().await;
    match services {
        Ok(list) => {
            // Extract stack names the same way the API does
            let mut stacks = std::collections::HashSet::new();
            for svc in &list {
                if let Some(ref spec) = svc.spec {
                    if let Some(ref labels) = spec.labels {
                        if let Some(stack) = labels.get("com.docker.stack.namespace") {
                            stacks.insert(stack.clone());
                        }
                    }
                }
            }
            // Stacks set may be empty — just verify the extraction logic works
            let stacks_vec: Vec<String> = stacks.into_iter().collect();
            // If there are services, each stack name should be non-empty
            for stack in &stacks_vec {
                assert!(!stack.is_empty(), "Stack name should not be empty");
            }
        }
        Err(e) => {
            // Swarm not initialized is acceptable
            let msg = format!("{e:?}");
            assert!(
                msg.contains("swarm") || msg.contains("not a swarm") || msg.contains("503"),
                "Expected swarm-related error, got: {msg}"
            );
        }
    }
}

#[tokio::test]
#[ignore] // requires Docker daemon to be running
async fn test_swarm_manager_docker_accessor() {
    let sm = SwarmManager::new().expect("Docker should be reachable");
    let docker = sm.docker();
    assert!(
        docker.is_ok(),
        "docker() accessor should succeed when Docker is available"
    );
}

#[tokio::test]
#[ignore] // requires Docker daemon to be running
async fn test_docker_version_info() {
    let sm = SwarmManager::new().expect("Docker should be reachable");
    let docker = sm.docker().expect("docker() should succeed");

    let version = docker.version().await;
    assert!(
        version.is_ok(),
        "Docker version query should succeed: {:?}",
        version.err()
    );
    let version = version.unwrap();
    assert!(
        version.api_version.is_some(),
        "Docker version should include API version"
    );
}
