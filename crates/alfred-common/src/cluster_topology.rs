/// Cluster node definitions for the Alfred platform.
///
/// Topology is loaded at startup from config files. The compiled-in
/// `default_nodes()` provides a fallback when no config file exists.
///
/// All binaries call `init_topology()` once in `main()` after loading
/// configuration; subsequent calls to `get_node_ip()`, `get_nodes_by_role()`,
/// etc. read from the initialized `OnceLock`.
use std::collections::HashMap;
use std::sync::OnceLock;

use serde::{Deserialize, Serialize};

/// Global cluster topology, initialized once at startup.
static CLUSTER_NODES: OnceLock<HashMap<String, NodeInfo>> = OnceLock::new();

/// Service name used to identify satellite nodes in the cluster topology.
pub const SATELLITE_SERVICE: &str = "wyoming-satellite";

/// The role a node plays in the cluster.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NodeRole {
    Manager,
    Worker,
    Satellite,
}

impl std::fmt::Display for NodeRole {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            NodeRole::Manager => write!(f, "manager"),
            NodeRole::Worker => write!(f, "worker"),
            NodeRole::Satellite => write!(f, "satellite"),
        }
    }
}

impl std::str::FromStr for NodeRole {
    type Err = crate::error::AlfredError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.to_lowercase().as_str() {
            "manager" => Ok(NodeRole::Manager),
            "worker" => Ok(NodeRole::Worker),
            "satellite" => Ok(NodeRole::Satellite),
            _ => Err(crate::error::AlfredError::UnknownRole {
                role: s.to_string(),
            }),
        }
    }
}

/// Information about a cluster node.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NodeInfo {
    pub hostname: String,
    pub ip: String,
    pub role: NodeRole,
    pub hardware: String,
    pub services: Vec<String>,
}

/// Return the compiled-in 8-node cluster topology.
///
/// Used as the `#[serde(default)]` fallback for `BaseConfig.nodes`,
/// so binaries work without any config file.
pub fn default_nodes() -> Vec<NodeInfo> {
    vec![
        NodeInfo {
            hostname: "alfred-mgmt".into(),
            ip: "192.168.8.30".into(),
            role: NodeRole::Manager,
            hardware: "Pi 5".into(),
            services: vec![
                "prometheus".into(),
                "grafana".into(),
                "loki".into(),
                "alertmanager".into(),
                "jaeger".into(),
                "otel-collector".into(),
                "nginx".into(),
            ],
        },
        NodeInfo {
            hostname: "alfred-jetson".into(),
            ip: "192.168.8.20".into(),
            role: NodeRole::Worker,
            hardware: "Jetson Orin Nano".into(),
            services: vec!["ollama".into()],
        },
        NodeInfo {
            hostname: "alfred-speech".into(),
            ip: "192.168.8.31".into(),
            role: NodeRole::Worker,
            hardware: "Pi 5 + Hailo-10H".into(),
            services: vec![
                "wyoming-whisper".into(),
                "wyoming-piper".into(),
                "wyoming-satellite-server".into(),
            ],
        },
        NodeInfo {
            hostname: "alfred-db".into(),
            ip: "192.168.8.32".into(),
            role: NodeRole::Worker,
            hardware: "Pi 5".into(),
            services: vec!["postgres".into(), "chromadb".into(), "pgadmin".into()],
        },
        NodeInfo {
            hostname: "alfred-gateway".into(),
            ip: "192.168.8.33".into(),
            role: NodeRole::Worker,
            hardware: "Pi 5".into(),
            services: vec!["searxng".into()],
        },
        NodeInfo {
            hostname: "alfred-ai-functions".into(),
            ip: "192.168.8.34".into(),
            role: NodeRole::Worker,
            hardware: "Pi 5 + Hailo-10H + USB Audio".into(),
            services: vec![
                "hailo-scheduler".into(),
                "ollama-bridge".into(),
                "ai-functions-api".into(),
                "alfred-memory".into(),
                "wyoming-satellite".into(),
            ],
        },
        NodeInfo {
            hostname: "alfred-kitchen".into(),
            ip: "192.168.8.40".into(),
            role: NodeRole::Satellite,
            hardware: "Pi Zero 2W + USB Audio".into(),
            services: vec!["wyoming-satellite".into()],
        },
        NodeInfo {
            hostname: "alfred-bedroom".into(),
            ip: "192.168.8.41".into(),
            role: NodeRole::Satellite,
            hardware: "Pi Zero 2W + USB Audio".into(),
            services: vec!["wyoming-satellite".into()],
        },
    ]
}

/// Validate that a hostname contains only safe characters.
///
/// Allows `[a-zA-Z0-9.-]`, must be non-empty, and must not start with a hyphen.
pub fn validate_hostname(hostname: &str) -> crate::error::Result<()> {
    if hostname.is_empty() {
        return Err(crate::error::AlfredError::Config {
            message: "Hostname must not be empty".into(),
        });
    }
    if hostname.starts_with('-') {
        return Err(crate::error::AlfredError::Config {
            message: format!("Hostname must not start with a hyphen: {hostname}"),
        });
    }
    if !hostname.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-') {
        return Err(crate::error::AlfredError::Config {
            message: format!("Hostname contains invalid characters: {hostname}"),
        });
    }
    Ok(())
}

/// Build a hostname-keyed map from a list of nodes.
fn build_node_map(nodes: Vec<NodeInfo>) -> HashMap<String, NodeInfo> {
    nodes.into_iter().map(|n| (n.hostname.clone(), n)).collect()
}

/// Initialize the cluster topology from a list of nodes.
///
/// Call once in each binary's `main()` after loading config.
/// Returns an error if called more than once (use `init_topology_for_tests()` in tests).
pub fn init_topology(nodes: Vec<NodeInfo>) -> crate::error::Result<()> {
    for node in &nodes {
        validate_hostname(&node.hostname)?;
    }
    let map = build_node_map(nodes);
    CLUSTER_NODES.set(map).map_err(|_| crate::error::AlfredError::Config {
        message: "init_topology() called more than once; topology is already initialized".into(),
    })
}

/// Initialize the topology for unit tests.
///
/// Uses the default 8-node list. Safe to call multiple times (silently
/// ignores the second call if already initialized).
pub fn init_topology_for_tests() {
    let map = build_node_map(default_nodes());
    let _ = CLUSTER_NODES.set(map); // Ignore AlreadyInitialized
}

/// Get the initialized topology map, initializing with defaults if needed.
fn nodes() -> &'static HashMap<String, NodeInfo> {
    CLUSTER_NODES.get_or_init(|| build_node_map(default_nodes()))
}

/// Get IP address for a node by hostname.
pub fn get_node_ip(hostname: &str) -> crate::error::Result<&'static str> {
    nodes()
        .get(hostname)
        .map(|n| n.ip.as_str())
        .ok_or_else(|| crate::error::AlfredError::UnknownNode {
            hostname: hostname.to_string(),
        })
}

/// Get hostname → IP mapping for all nodes.
pub fn get_node_ips() -> HashMap<String, String> {
    nodes()
        .iter()
        .map(|(name, info)| (name.clone(), info.ip.clone()))
        .collect()
}

/// Get all nodes with a specific role.
pub fn get_nodes_by_role(role: NodeRole) -> Vec<&'static NodeInfo> {
    nodes()
        .values()
        .filter(|n| n.role == role)
        .collect()
}

/// Get a node by hostname.
pub fn get_node(hostname: &str) -> crate::error::Result<&'static NodeInfo> {
    nodes()
        .get(hostname)
        .ok_or_else(|| crate::error::AlfredError::UnknownNode {
            hostname: hostname.to_string(),
        })
}

/// Get all node hostnames in sorted order.
pub fn all_hostnames() -> Vec<&'static str> {
    let mut names: Vec<&str> = nodes().keys().map(|s| s.as_str()).collect();
    names.sort();
    names
}

/// Return the Cargo feature flags for each node that runs `alfred-agent`.
///
/// Derives from the node's services list and role. Nodes without agent roles
/// (e.g., alfred-mgmt, alfred-gateway) are excluded.
pub fn agent_feature_flags() -> Vec<(&'static str, &'static str)> {
    nodes()
        .values()
        .filter_map(|n| {
            let has = |svc: &str| n.services.iter().any(|s| s == svc);
            let features = if has("wyoming-whisper") || has("wyoming-piper") {
                "speech"
            } else if has("ollama-bridge") && has("wyoming-satellite") {
                "ai,satellite"
            } else if has("postgres") || has("chromadb") {
                "db"
            } else if has("ollama") && n.hardware.to_lowercase().contains("jetson") {
                "jetson"
            } else if has("wyoming-satellite") {
                "satellite"
            } else {
                return None;
            };
            Some((n.hostname.as_str(), features))
        })
        .collect()
}

/// Validate that an IP address falls within the cluster CIDR (192.168.8.0/24).
pub fn is_ip_in_cluster_network(ip: &str) -> bool {
    use std::net::IpAddr;
    match ip.parse::<IpAddr>() {
        Ok(IpAddr::V4(addr)) => {
            let octets = addr.octets();
            octets[0] == 192 && octets[1] == 168 && octets[2] == 8
        }
        _ => false,
    }
}

/// Resolve a node address based on address mode.
pub fn resolve_address(hostname: &str, use_ip: bool) -> crate::error::Result<String> {
    if use_ip {
        get_node_ip(hostname).map(|ip| ip.to_string())
    } else {
        // Verify node exists, then return hostname
        get_node(hostname)?;
        Ok(hostname.to_string())
    }
}

/// Get the hostname of the current node.
///
/// Checks `HOSTNAME` then `NODE_NAME` environment variables, falling back to "unknown".
pub fn local_hostname() -> String {
    std::env::var("HOSTNAME")
        .or_else(|_| std::env::var("NODE_NAME"))
        .unwrap_or_else(|_| "unknown".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_default_nodes_has_8() {
        assert_eq!(default_nodes().len(), 8);
    }

    #[test]
    fn test_cluster_has_8_nodes() {
        init_topology_for_tests();
        assert_eq!(nodes().len(), 8);
    }

    #[test]
    fn test_get_node_ip() {
        init_topology_for_tests();
        assert_eq!(get_node_ip("alfred-mgmt").unwrap(), "192.168.8.30");
        assert_eq!(get_node_ip("alfred-jetson").unwrap(), "192.168.8.20");
        assert_eq!(get_node_ip("alfred-kitchen").unwrap(), "192.168.8.40");
    }

    #[test]
    fn test_get_node_ip_unknown() {
        init_topology_for_tests();
        assert!(get_node_ip("nonexistent").is_err());
    }

    #[test]
    fn test_get_nodes_by_role() {
        init_topology_for_tests();
        let satellites = get_nodes_by_role(NodeRole::Satellite);
        assert_eq!(satellites.len(), 2);

        let managers = get_nodes_by_role(NodeRole::Manager);
        assert_eq!(managers.len(), 1);
        assert_eq!(managers[0].hostname, "alfred-mgmt");
    }

    #[test]
    fn test_resolve_address_hostname_mode() {
        init_topology_for_tests();
        let addr = resolve_address("alfred-db", false).unwrap();
        assert_eq!(addr, "alfred-db");
    }

    #[test]
    fn test_resolve_address_ip_mode() {
        init_topology_for_tests();
        let addr = resolve_address("alfred-db", true).unwrap();
        assert_eq!(addr, "192.168.8.32");
    }

    #[test]
    fn test_node_role_display() {
        assert_eq!(NodeRole::Manager.to_string(), "manager");
        assert_eq!(NodeRole::Worker.to_string(), "worker");
        assert_eq!(NodeRole::Satellite.to_string(), "satellite");
    }

    #[test]
    fn test_node_role_parse() {
        assert_eq!("manager".parse::<NodeRole>().unwrap(), NodeRole::Manager);
        assert_eq!("Worker".parse::<NodeRole>().unwrap(), NodeRole::Worker);
        assert_eq!("SATELLITE".parse::<NodeRole>().unwrap(), NodeRole::Satellite);
        assert!("invalid".parse::<NodeRole>().is_err());
    }

    #[test]
    fn test_get_node() {
        init_topology_for_tests();
        let node = get_node("alfred-mgmt").unwrap();
        assert_eq!(node.hostname, "alfred-mgmt");
        assert_eq!(node.role, NodeRole::Manager);
    }

    #[test]
    fn test_get_node_unknown() {
        init_topology_for_tests();
        assert!(get_node("nonexistent").is_err());
    }

    #[test]
    fn test_all_hostnames_sorted() {
        init_topology_for_tests();
        let names = all_hostnames();
        assert_eq!(names.len(), 8);
        // Verify sorted order
        for window in names.windows(2) {
            assert!(window[0] <= window[1], "Not sorted: {} > {}", window[0], window[1]);
        }
    }

    #[test]
    fn test_get_node_ips() {
        init_topology_for_tests();
        let ips = get_node_ips();
        assert_eq!(ips.len(), 8);
        assert_eq!(ips.get("alfred-mgmt").unwrap(), "192.168.8.30");
        assert_eq!(ips.get("alfred-jetson").unwrap(), "192.168.8.20");
    }

    #[test]
    fn test_all_nodes_have_unique_ips() {
        init_topology_for_tests();
        let ips = get_node_ips();
        let mut unique_ips: Vec<_> = ips.values().collect();
        unique_ips.sort();
        unique_ips.dedup();
        assert_eq!(unique_ips.len(), ips.len(), "Duplicate IPs found in cluster topology");
    }

    #[test]
    fn test_all_nodes_in_cluster_network() {
        init_topology_for_tests();
        for node in nodes().values() {
            assert!(
                node.ip.starts_with("192.168.8."),
                "Node {} has IP {} outside cluster network",
                node.hostname,
                node.ip,
            );
        }
    }

    #[test]
    fn test_workers_count() {
        init_topology_for_tests();
        let workers = get_nodes_by_role(NodeRole::Worker);
        assert!(workers.len() >= 4, "Expected at least 4 workers, got {}", workers.len());
    }

    #[test]
    fn test_resolve_address_unknown_node() {
        init_topology_for_tests();
        assert!(resolve_address("nonexistent", true).is_err());
        assert!(resolve_address("nonexistent", false).is_err());
    }

    #[test]
    fn test_node_info_has_services() {
        init_topology_for_tests();
        let mgmt = get_node("alfred-mgmt").unwrap();
        assert!(!mgmt.services.is_empty(), "alfred-mgmt should have services");
        assert!(mgmt.services.contains(&"prometheus".to_string()));
    }

    #[test]
    fn test_is_ip_in_cluster_network_valid() {
        assert!(is_ip_in_cluster_network("192.168.8.30"));
        assert!(is_ip_in_cluster_network("192.168.8.0"));
        assert!(is_ip_in_cluster_network("192.168.8.255"));
        assert!(is_ip_in_cluster_network("192.168.8.1"));
    }

    #[test]
    fn test_is_ip_in_cluster_network_outside() {
        assert!(!is_ip_in_cluster_network("192.168.9.30"));
        assert!(!is_ip_in_cluster_network("10.0.0.1"));
        assert!(!is_ip_in_cluster_network("192.168.7.30"));
        assert!(!is_ip_in_cluster_network("172.16.0.1"));
        assert!(!is_ip_in_cluster_network("not-an-ip"));
        assert!(!is_ip_in_cluster_network(""));
        assert!(!is_ip_in_cluster_network("192.168.8"));
    }

    #[test]
    fn test_validate_hostname_valid() {
        assert!(validate_hostname("alfred-mgmt").is_ok());
        assert!(validate_hostname("node1.local").is_ok());
        assert!(validate_hostname("my-host-123").is_ok());
        assert!(validate_hostname("a").is_ok());
    }

    #[test]
    fn test_validate_hostname_special_chars_rejected() {
        assert!(validate_hostname("").is_err(), "empty hostname");
        assert!(validate_hostname("-leading").is_err(), "leading hyphen");
        assert!(validate_hostname("host name").is_err(), "space");
        assert!(validate_hostname("host@name").is_err(), "at sign");
        assert!(validate_hostname("host/name").is_err(), "slash");
        assert!(validate_hostname("host_name").is_err(), "underscore");
    }

    #[test]
    fn test_all_nodes_pass_cidr_check() {
        init_topology_for_tests();
        for node in nodes().values() {
            assert!(
                is_ip_in_cluster_network(&node.ip),
                "Node {} with IP {} is not in cluster network",
                node.hostname,
                node.ip,
            );
        }
    }

    #[test]
    fn test_agent_feature_flags_returns_6_entries() {
        init_topology_for_tests();
        let flags = agent_feature_flags();
        // 8 nodes minus mgmt and gateway = 6 agent nodes
        assert_eq!(flags.len(), 6, "Expected 6 agent feature flag entries, got {}: {:?}", flags.len(), flags);
    }

    #[test]
    fn test_agent_feature_flags_excludes_mgmt_and_gateway() {
        init_topology_for_tests();
        let flags = agent_feature_flags();
        let hostnames: Vec<&str> = flags.iter().map(|(h, _)| *h).collect();
        assert!(!hostnames.contains(&"alfred-mgmt"), "mgmt should be excluded");
        assert!(!hostnames.contains(&"alfred-gateway"), "gateway should be excluded");
    }

    #[test]
    fn test_agent_feature_flags_speech_node_gets_speech() {
        init_topology_for_tests();
        let flags = agent_feature_flags();
        let speech = flags.iter().find(|(h, _)| *h == "alfred-speech");
        assert_eq!(speech, Some(&("alfred-speech", "speech")));
    }

    #[test]
    fn test_agent_feature_flags_ai_functions_gets_ai_satellite() {
        init_topology_for_tests();
        let flags = agent_feature_flags();
        let ai = flags.iter().find(|(h, _)| *h == "alfred-ai-functions");
        assert_eq!(ai, Some(&("alfred-ai-functions", "ai,satellite")));
    }

    #[test]
    fn test_agent_feature_flags_satellites_get_satellite() {
        init_topology_for_tests();
        let flags = agent_feature_flags();
        let kitchen = flags.iter().find(|(h, _)| *h == "alfred-kitchen");
        let bedroom = flags.iter().find(|(h, _)| *h == "alfred-bedroom");
        assert_eq!(kitchen, Some(&("alfred-kitchen", "satellite")));
        assert_eq!(bedroom, Some(&("alfred-bedroom", "satellite")));
    }

    #[test]
    fn test_local_hostname_returns_string() {
        // local_hostname() should never panic, always returns a string
        let hostname = local_hostname();
        assert!(!hostname.is_empty());
    }
}
