pub mod cluster_topology;
pub mod config;
pub mod database;
pub mod error;
pub mod metrics;
pub mod ollama;
pub mod shell;
pub mod ssh;
pub mod zenoh_ipc;

#[cfg(test)]
mod tests {
    #[test]
    fn test_reexports_accessible() {
        // Verify key types are importable from submodules
        crate::cluster_topology::init_topology_for_tests();
        let _node = crate::cluster_topology::get_node("alfred-mgmt");
        let _ssh_config = crate::config::SshConfig::default();
        let _ollama_config = crate::config::OllamaConfig::default();
    }
}
