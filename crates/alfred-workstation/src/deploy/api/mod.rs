pub mod cluster;
pub mod deployments;
pub mod swarm;
pub mod rollback;
pub mod assistant;
pub mod backups;
pub mod logs;
pub mod settings;
pub mod tests;
pub mod ws;

#[cfg(test)]
mod module_tests {
    #[test]
    fn test_api_modules_exist() {
        // Verify all API submodules are accessible by referencing their routes functions
        let _ = super::cluster::routes;
        let _ = super::deployments::routes;
        let _ = super::swarm::routes;
        let _ = super::rollback::routes;
        let _ = super::assistant::routes;
        let _ = super::backups::routes;
        let _ = super::logs::routes;
        let _ = super::settings::routes;
        let _ = super::tests::routes;
        let _ = super::ws::routes;
    }
}
