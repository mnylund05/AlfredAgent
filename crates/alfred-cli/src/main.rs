/// Alfred CLI: unified management tool replacing all shell scripts.
///
/// Usage:
///   alfred deploy {control,workstation,agent,configs,all}
///   alfred phase run <N>
///   alfred check {health,validate,deployment}
///   alfred security {generate-ca,generate-certs,...}
///   alfred backup {create,restore,list,test}
///   alfred node {wipe,create-user,validate,reboot} <hostname>
///   alfred audio {detect-usb,test-quality,set-volumes}
///   alfred distribute [--nodes <list>]
///   alfred mesh {status,test}
use clap::{Parser, Subcommand};
use tracing_subscriber::EnvFilter;

use alfred_common::config::BaseConfig;
use alfred_common::ssh::SshManager;

mod cmd;

#[derive(Parser)]
#[command(
    name = "alfred",
    about = "Alfred cluster management CLI",
    version
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,

    /// Enable verbose output
    #[arg(long, global = true)]
    verbose: bool,
}

#[derive(Subcommand)]
enum Commands {
    /// Deploy binaries and configs to cluster nodes
    Deploy {
        /// Target: control, workstation, agent, configs, all
        target: String,
        /// Dry-run mode (show what would be done)
        #[arg(long)]
        dry_run: bool,
    },
    /// Run or rollback deployment phases
    Phase {
        /// Action: run, rollback, run-level
        action: String,
        /// Phase number (or level number for run-level)
        number: u32,
    },
    /// Check cluster health, validate nodes, verify deployments
    Check {
        /// Check type: health, validate, deployment
        check_type: String,
    },
    /// Security operations: certificates, secrets
    Security {
        /// Action: generate-ca, generate-certs, distribute-certs, create-secrets, rotate-secrets
        action: String,
        /// Dry-run mode (show what would be done)
        #[arg(long)]
        dry_run: bool,
    },
    /// Backup and restore operations
    Backup {
        /// Action: create, restore, list, test
        action: String,
        /// Dry-run mode (show what would be done)
        #[arg(long)]
        dry_run: bool,
    },
    /// Node management operations
    Node {
        /// Action: wipe, create-user, validate, reboot
        action: String,
        /// Target hostname
        hostname: String,
        /// Dry-run mode (show what would be done)
        #[arg(long)]
        dry_run: bool,
    },
    /// Audio hardware utilities
    Audio {
        /// Action: detect-usb, test-quality, set-volumes, verify-satellite
        action: String,
        /// Dry-run mode (show what would be done)
        #[arg(long)]
        dry_run: bool,
    },
    /// Distribute binaries to cluster nodes
    Distribute {
        /// Specific nodes (comma-separated), or all
        #[arg(long, default_value = "all")]
        nodes: String,
        /// Dry-run mode (show what would be done)
        #[arg(long)]
        dry_run: bool,
    },
    /// Zenoh mesh operations
    Mesh {
        /// Action: status, test
        action: String,
    },
}

fn main() -> anyhow::Result<()> {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?
        .block_on(async_main())
}

async fn async_main() -> anyhow::Result<()> {
    let cli = Cli::parse();

    let log_level = if cli.verbose { "alfred=debug" } else { "alfred=info" };
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::from_default_env().add_directive(log_level.parse().expect("valid log directive")))
        .init();

    // Load configuration (common.toml + cli.toml + .env + env vars)
    let config: BaseConfig =
        alfred_common::config::load_config_layered(Some("config/common"), Some("config/cli"))
            .unwrap_or_default();

    // Initialize cluster topology from config
    alfred_common::cluster_topology::init_topology(config.nodes.clone())?;

    // Shared SSH manager for commands that need remote access
    let ssh = SshManager::new(&config.ssh);

    match cli.command {
        Commands::Deploy { target, dry_run } => {
            cmd::deploy::run(&target, dry_run, &ssh).await?;
        }
        Commands::Phase { action, number } => {
            cmd::phase::run(&action, number, &ssh).await?;
        }
        Commands::Check { check_type } => {
            cmd::check::run(&check_type, &ssh).await?;
        }
        Commands::Security { action, dry_run } => {
            cmd::security::run(&action, &ssh, dry_run).await?;
        }
        Commands::Backup { action, dry_run } => {
            cmd::backup::run(&action, &ssh, dry_run).await?;
        }
        Commands::Node { action, hostname, dry_run } => {
            cmd::node::run(&action, &hostname, &ssh, dry_run).await?;
        }
        Commands::Audio { action, dry_run } => {
            cmd::audio::run(&action, &ssh, dry_run).await?;
        }
        Commands::Distribute { nodes, dry_run } => {
            cmd::distribute::run(&nodes, &ssh, dry_run).await?;
        }
        Commands::Mesh { action } => {
            cmd::mesh::run(&action).await?;
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[test]
    fn test_cli_parses_check() {
        let cli = Cli::try_parse_from(["alfred", "check", "health"]);
        assert!(cli.is_ok(), "Failed to parse 'alfred check health': {:?}", cli.err());
    }

    #[test]
    fn test_cli_parses_deploy() {
        let cli = Cli::try_parse_from(["alfred", "deploy", "all"]);
        assert!(cli.is_ok(), "Failed to parse 'alfred deploy all': {:?}", cli.err());
    }

    #[test]
    fn test_cli_parses_phase() {
        let cli = Cli::try_parse_from(["alfred", "phase", "run", "1"]);
        assert!(cli.is_ok(), "Failed to parse 'alfred phase run 1': {:?}", cli.err());
    }

    #[test]
    fn test_cli_parses_security() {
        let cli = Cli::try_parse_from(["alfred", "security", "generate-ca"]);
        assert!(cli.is_ok(), "Failed to parse 'alfred security generate-ca': {:?}", cli.err());
    }

    #[test]
    fn test_cli_parses_backup() {
        let cli = Cli::try_parse_from(["alfred", "backup", "list"]);
        assert!(cli.is_ok(), "Failed to parse 'alfred backup list': {:?}", cli.err());
    }

    #[test]
    fn test_cli_parses_node() {
        let cli = Cli::try_parse_from(["alfred", "node", "validate", "alfred-mgmt"]);
        assert!(cli.is_ok(), "Failed to parse 'alfred node validate alfred-mgmt': {:?}", cli.err());
    }

    #[test]
    fn test_cli_parses_audio() {
        let cli = Cli::try_parse_from(["alfred", "audio", "detect-usb"]);
        assert!(cli.is_ok(), "Failed to parse 'alfred audio detect-usb': {:?}", cli.err());
    }

    #[test]
    fn test_cli_parses_distribute() {
        let cli = Cli::try_parse_from(["alfred", "distribute"]);
        assert!(cli.is_ok(), "Failed to parse 'alfred distribute': {:?}", cli.err());
    }

    #[test]
    fn test_cli_parses_mesh() {
        let cli = Cli::try_parse_from(["alfred", "mesh", "status"]);
        assert!(cli.is_ok(), "Failed to parse 'alfred mesh status': {:?}", cli.err());
    }

    #[test]
    fn test_cli_verbose_flag() {
        let cli = Cli::try_parse_from(["alfred", "--verbose", "check", "health"]).unwrap();
        assert!(cli.verbose);
    }

    #[test]
    fn test_cli_default_not_verbose() {
        let cli = Cli::try_parse_from(["alfred", "check", "health"]).unwrap();
        assert!(!cli.verbose);
    }

    #[test]
    fn test_cli_deploy_dry_run() {
        let cli = Cli::try_parse_from(["alfred", "deploy", "all", "--dry-run"]).unwrap();
        match cli.command {
            Commands::Deploy { dry_run, target } => {
                assert!(dry_run);
                assert_eq!(target, "all");
            }
            _ => panic!("Expected Deploy command"),
        }
    }

    #[test]
    fn test_cli_distribute_default_nodes() {
        let cli = Cli::try_parse_from(["alfred", "distribute"]).unwrap();
        match cli.command {
            Commands::Distribute { nodes, dry_run } => {
                assert_eq!(nodes, "all");
                assert!(!dry_run);
            }
            _ => panic!("Expected Distribute command"),
        }
    }

    #[test]
    fn test_cli_distribute_specific_nodes() {
        let cli = Cli::try_parse_from(["alfred", "distribute", "--nodes", "alfred-mgmt,alfred-db"]).unwrap();
        match cli.command {
            Commands::Distribute { nodes, dry_run } => {
                assert_eq!(nodes, "alfred-mgmt,alfred-db");
                assert!(!dry_run);
            }
            _ => panic!("Expected Distribute command"),
        }
    }

    #[test]
    fn test_log_directive_parses() {
        let _: tracing_subscriber::filter::Directive = "alfred=info"
            .parse()
            .expect("valid log directive");
        let _: tracing_subscriber::filter::Directive = "alfred=debug"
            .parse()
            .expect("valid log directive");
    }

    #[test]
    fn test_cli_no_subcommand_fails() {
        let result = Cli::try_parse_from(["alfred"]);
        assert!(result.is_err(), "CLI with no subcommand should fail");
    }
}
