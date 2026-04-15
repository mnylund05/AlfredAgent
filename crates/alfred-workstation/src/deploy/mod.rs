pub mod api;
pub mod core;

#[cfg(test)]
mod tests {
    #[test]
    fn test_core_and_api_modules_exist() {
        // Verify both submodules are accessible
        use super::core::orchestrator::DeploymentOrchestrator;
        use super::api::cluster;
        // If this compiles, both modules exist and are properly exported
        let _: fn() -> axum::Router<crate::AppState> = cluster::routes;
        let _ = std::mem::size_of::<DeploymentOrchestrator>();
    }
}
