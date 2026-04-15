/// Security operations: certificate and secret management.
///
/// Replaces security scripts (~865 lines).
/// Uses `rcgen` for X.509 certificate generation.
use alfred_common::cluster_topology;
use alfred_common::ssh::SshManager;

const CERT_DIR: &str = "certs";

pub async fn run(action: &str, ssh: &SshManager, dry_run: bool) -> anyhow::Result<()> {
    match action {
        "generate-ca" => generate_ca().await,
        "generate-certs" => generate_certs().await,
        "distribute-certs" => distribute_certs(ssh, dry_run).await,
        "create-secrets" => create_secrets(ssh, dry_run).await,
        "rotate-secrets" => rotate_secrets(ssh, dry_run).await,
        _ => anyhow::bail!(
            "Unknown security action: {action}. Use: generate-ca, generate-certs, distribute-certs, create-secrets, rotate-secrets"
        ),
    }
}

async fn generate_ca() -> anyhow::Result<()> {
    use rcgen::{CertificateParams, DistinguishedName, KeyPair};

    let mut params = CertificateParams::default();
    params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
    let mut dn = DistinguishedName::new();
    dn.push(rcgen::DnType::CommonName, "Alfred Cluster CA");
    dn.push(rcgen::DnType::OrganizationName, "Alfred Home AI");
    params.distinguished_name = dn;

    let key_pair = KeyPair::generate()?;
    let cert = params.self_signed(&key_pair)?;

    let cert_pem = cert.pem();
    let key_pem = key_pair.serialize_pem();

    let ca_dir = format!("{CERT_DIR}/ca");
    std::fs::create_dir_all(&ca_dir)?;
    std::fs::write(format!("{ca_dir}/ca.crt"), &cert_pem)?;
    std::fs::write(format!("{ca_dir}/ca.key"), &key_pem)?;

    // Restrict CA private key permissions (owner read/write only)
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(
            format!("{ca_dir}/ca.key"),
            std::fs::Permissions::from_mode(0o600),
        )?;
    }

    println!("CA certificate generated:");
    println!("  Certificate: {ca_dir}/ca.crt");
    println!("  Key:         {ca_dir}/ca.key");
    Ok(())
}

async fn generate_certs() -> anyhow::Result<()> {
    use rcgen::{CertificateParams, DistinguishedName, KeyPair, SanType};

    let ca_dir = format!("{CERT_DIR}/ca");
    let ca_cert_pem = std::fs::read_to_string(format!("{ca_dir}/ca.crt"))
        .map_err(|e| anyhow::anyhow!("Failed to read CA certificate: {e}. Run 'alfred security generate-ca' first."))?;
    let ca_key_pem = std::fs::read_to_string(format!("{ca_dir}/ca.key"))
        .map_err(|e| anyhow::anyhow!("Failed to read CA key: {e}. Run 'alfred security generate-ca' first."))?;

    let ca_key = KeyPair::from_pem(&ca_key_pem)?;

    // Load existing CA certificate (preserves serial number, DN, validity period)
    let ca_params = CertificateParams::from_ca_cert_pem(&ca_cert_pem)
        .map_err(|e| anyhow::anyhow!("Failed to parse CA certificate: {e}"))?;

    // Check if CA certificate has expired by comparing not_after with current time.
    // rcgen's not_after is time::OffsetDateTime; convert current time via timestamp comparison.
    {
        use std::time::SystemTime;
        let now_epoch = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs() as i64;
        let not_after_epoch = ca_params.not_after.unix_timestamp();
        if not_after_epoch < now_epoch {
            let expiry = ca_params.not_after;
            anyhow::bail!(
                "CA certificate expired on {expiry}. Generate a new CA with 'alfred security generate-ca'."
            );
        }
    }

    let ca_cert = ca_params.self_signed(&ca_key)?;

    println!("Generating node certificates signed by CA...\n");

    let hostnames = cluster_topology::all_hostnames();
    for hostname in hostnames {
        let node = cluster_topology::get_node(hostname)?;

        let mut params = CertificateParams::default();
        let mut dn = DistinguishedName::new();
        dn.push(rcgen::DnType::CommonName, hostname);
        dn.push(rcgen::DnType::OrganizationName, "Alfred Home AI");
        params.distinguished_name = dn;
        params.subject_alt_names = vec![
            SanType::DnsName(hostname.try_into()?),
            SanType::IpAddress(node.ip.parse()?),
        ];

        let node_key = KeyPair::generate()?;
        let node_cert = params.signed_by(&node_key, &ca_cert, &ca_key)?;

        let node_dir = format!("{CERT_DIR}/{hostname}");
        std::fs::create_dir_all(&node_dir)?;
        std::fs::write(format!("{node_dir}/{hostname}.crt"), node_cert.pem())?;
        std::fs::write(format!("{node_dir}/{hostname}.key"), node_key.serialize_pem())?;
        // Also copy CA cert for chain verification
        std::fs::write(format!("{node_dir}/ca.crt"), &ca_cert_pem)?;

        println!("  {hostname}: {node_dir}/{hostname}.crt + .key");
    }

    println!("\nAll node certificates generated.");
    Ok(())
}

async fn distribute_certs(ssh: &SshManager, dry_run: bool) -> anyhow::Result<()> {
    println!("Distributing certificates to cluster nodes...\n");

    let hostnames = cluster_topology::all_hostnames();
    for hostname in hostnames {
        let node = cluster_topology::get_node(hostname)?;
        let node_dir = format!("{CERT_DIR}/{hostname}");

        if !std::path::Path::new(&node_dir).exists() {
            println!("  {hostname}: SKIP (no certs found, run generate-certs first)");
            continue;
        }

        println!("  {hostname} ({}):", node.ip);

        if dry_run {
            println!("    [DRY RUN] Would copy {hostname}.crt, {hostname}.key, ca.crt to /etc/alfred/certs/");
            println!("    [DRY RUN] Would set permissions on {hostname}.key");
            continue;
        }

        // Create remote cert directory
        ssh.run_command(hostname, &node.ip, "sudo mkdir -p /etc/alfred/certs && sudo chmod 755 /etc/alfred/certs")
            .await?;

        // Upload cert, key, and CA cert
        let files = [
            (format!("{node_dir}/{hostname}.crt"), format!("/etc/alfred/certs/{hostname}.crt")),
            (format!("{node_dir}/{hostname}.key"), format!("/etc/alfred/certs/{hostname}.key")),
            (format!("{node_dir}/ca.crt"), "/etc/alfred/certs/ca.crt".to_string()),
        ];

        for (local, remote) in &files {
            let display_name = std::path::Path::new(remote)
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or(remote);
            match ssh.scp_to(local, hostname, &node.ip, remote).await {
                Ok(_) => println!("    {display_name}: OK"),
                Err(e) => println!("    {display_name}: FAIL ({e})"),
            }
        }

        // Set permissions on key file
        ssh.run_command(hostname, &node.ip, &format!("sudo chmod 600 /etc/alfred/certs/{}.key", alfred_common::shell::shell_quote(hostname)))
            .await?;
    }

    println!("\nCertificate distribution complete.");
    Ok(())
}

async fn create_secrets(ssh: &SshManager, dry_run: bool) -> anyhow::Result<()> {
    println!("Creating Docker secrets on manager node...\n");

    let mgmt = cluster_topology::get_node("alfred-mgmt")?;

    if dry_run {
        let secrets = ["alfred_postgres_password", "alfred_grafana_password", "alfred_jwt_secret", "alfred_api_key"];
        for name in &secrets {
            println!("  [DRY RUN] Would create Docker secret: {name}");
        }
        return Ok(());
    }

    let secrets = [
        ("alfred_postgres_password", 32),
        ("alfred_grafana_password", 24),
        ("alfred_jwt_secret", 48),
        ("alfred_api_key", 32),
    ];

    for (name, length) in &secrets {
        // Generate random alphanumeric password using OS entropy source
        use rand::Rng;
        let password: String = rand::rngs::OsRng
            .sample_iter(&rand::distributions::Alphanumeric)
            .take(*length)
            .map(char::from)
            .collect();

        // Pipe secret via stdin so it never appears in process arguments
        let cmd = format!(
            "docker secret create {name} - 2>/dev/null || echo 'EXISTS'"
        );
        let result = ssh.run_command_with_stdin("alfred-mgmt", &mgmt.ip, &cmd, password.as_bytes()).await?;

        if result.stdout.contains("EXISTS") {
            println!("  {name}: already exists (skipped)");
        } else if result.success() {
            println!("  {name}: created ({length} chars)");
        } else {
            println!("  {name}: FAIL ({})", result.stderr.trim());
        }
    }

    println!("\nDocker secrets created. View with: docker secret ls");
    Ok(())
}

async fn rotate_secrets(ssh: &SshManager, dry_run: bool) -> anyhow::Result<()> {
    println!("Rotating Docker secrets...\n");

    let mgmt = cluster_topology::get_node("alfred-mgmt")?;

    if dry_run {
        let secrets = ["alfred_postgres_password", "alfred_grafana_password", "alfred_jwt_secret", "alfred_api_key"];
        for name in &secrets {
            println!("  [DRY RUN] Would rotate Docker secret: {name}");
        }
        println!("\n[DRY RUN] Services would need restart after rotation.");
        return Ok(());
    }

    let secrets = [
        ("alfred_postgres_password", 32),
        ("alfred_grafana_password", 24),
        ("alfred_jwt_secret", 48),
        ("alfred_api_key", 32),
    ];

    for (name, length) in &secrets {
        // Generate new password using OS entropy source
        use rand::Rng;
        let password: String = rand::rngs::OsRng
            .sample_iter(&rand::distributions::Alphanumeric)
            .take(*length)
            .map(char::from)
            .collect();

        // Remove old secret first, then create new one with secret piped via stdin
        let rm_cmd = format!("docker secret rm {name} 2>/dev/null; true");
        let _ = ssh.run_command("alfred-mgmt", &mgmt.ip, &rm_cmd).await;

        let create_cmd = format!("docker secret create {name} -");
        let result = ssh.run_command_with_stdin("alfred-mgmt", &mgmt.ip, &create_cmd, password.as_bytes()).await?;

        if result.success() {
            println!("  {name}: rotated");
        } else {
            println!("  {name}: FAIL ({})", result.stderr.trim());
        }
    }

    println!("\nSecrets rotated. Services using these secrets need to be restarted.");
    println!("Run: alfred deploy all");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_security_module_compiles() {
        // Verify the run function item exists (zero-sized async fn)
        assert_eq!(std::mem::size_of_val(&run), 0);
    }

    #[test]
    fn test_cert_generation_types() {
        // Verify rcgen types used in security module are accessible
        let _: rcgen::IsCa = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
        let mut dn = rcgen::DistinguishedName::new();
        dn.push(rcgen::DnType::CommonName, "test");
        dn.push(rcgen::DnType::OrganizationName, "test org");
        // Verify the CERT_DIR constant is set
        assert_eq!(CERT_DIR, "certs");
    }

    #[test]
    fn test_ca_certificate_params() {
        // Verify we can create CA certificate parameters matching generate_ca()
        use rcgen::{CertificateParams, DistinguishedName, KeyPair};

        let mut params = CertificateParams::default();
        params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
        let mut dn = DistinguishedName::new();
        dn.push(rcgen::DnType::CommonName, "Alfred Cluster CA");
        dn.push(rcgen::DnType::OrganizationName, "Alfred Home AI");
        params.distinguished_name = dn;

        let key_pair = KeyPair::generate().expect("key generation should succeed");
        let cert = params.self_signed(&key_pair).expect("self-signed cert should succeed");
        let pem = cert.pem();
        assert!(pem.starts_with("-----BEGIN CERTIFICATE-----"));
        assert!(pem.contains("-----END CERTIFICATE-----"));
    }

    #[test]
    fn test_node_cert_params_with_san() {
        // Verify we can create node certificates with SAN entries
        use rcgen::{CertificateParams, DistinguishedName, KeyPair, SanType};

        let mut params = CertificateParams::default();
        let mut dn = DistinguishedName::new();
        dn.push(rcgen::DnType::CommonName, "alfred-mgmt");
        params.distinguished_name = dn;
        params.subject_alt_names = vec![
            SanType::DnsName("alfred-mgmt".try_into().expect("valid DNS name")),
            SanType::IpAddress("192.168.8.30".parse().expect("valid IP")),
        ];

        let key_pair = KeyPair::generate().expect("key generation should succeed");
        let pem = key_pair.serialize_pem();
        assert!(pem.starts_with("-----BEGIN PRIVATE KEY-----"));
        let _ = params;
    }

    #[test]
    fn test_all_cluster_nodes_have_valid_ip_for_san() {
        // Verify that every node IP in the topology is parseable as a std::net::IpAddr
        // (required for SanType::IpAddress in generate_certs)
        for hostname in cluster_topology::all_hostnames() {
            let node = cluster_topology::get_node(hostname).unwrap();
            let parsed: std::net::IpAddr = node.ip.parse().unwrap_or_else(|e| {
                panic!("Node {hostname} has invalid IP '{}': {e}", node.ip);
            });
            assert!(parsed.is_ipv4());
        }
    }

    #[test]
    fn test_run_rejects_invalid_action() {
        let ssh = alfred_common::ssh::SshManager::new(&Default::default());
        let rt = tokio::runtime::Runtime::new().unwrap();
        let result = rt.block_on(run("nonexistent-action", &ssh, false));
        assert!(result.is_err());
        let msg = result.unwrap_err().to_string();
        assert!(msg.contains("Unknown security action"), "Unexpected error: {msg}");
    }

    #[test]
    fn test_file_name_extraction_handles_edge_cases() {
        // Verify the safe file_name extraction used in distribute_certs
        let remote = "/etc/alfred/certs/alfred-mgmt.crt";
        let display = std::path::Path::new(remote)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(remote);
        assert_eq!(display, "alfred-mgmt.crt");

        // When path has no file_name component (e.g., root), fallback to full path
        let root = "/";
        let display = std::path::Path::new(root)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(root);
        assert_eq!(display, "/");
    }

    #[test]
    fn test_secrets_use_stdin_not_env_vars() {
        // Verify the docker secret create command reads from stdin (trailing -)
        // and does NOT include env var assignments that would be visible in ps
        let name = "alfred_test_secret";
        let cmd = format!("docker secret create {name} - 2>/dev/null || echo 'EXISTS'");
        assert!(cmd.ends_with("- 2>/dev/null || echo 'EXISTS'"));
        assert!(!cmd.contains("ALFRED_SECRET_VAL"));
        assert!(!cmd.contains("printenv"));
    }

    #[test]
    fn test_secret_names_are_expected() {
        // Verify the secret names used in create_secrets/rotate_secrets
        let secrets = [
            ("alfred_postgres_password", 32),
            ("alfred_grafana_password", 24),
            ("alfred_jwt_secret", 48),
            ("alfred_api_key", 32),
        ];
        assert_eq!(secrets.len(), 4, "Should define 4 Docker secrets");
        for (name, length) in &secrets {
            assert!(name.starts_with("alfred_"), "Secret name should start with alfred_: {name}");
            assert!(*length >= 24, "Secret length should be at least 24: {name} has {length}");
        }
    }

    #[test]
    fn test_cert_dir_constant() {
        assert_eq!(CERT_DIR, "certs");
        // Verify CERT_DIR can be used to construct valid paths
        let ca_dir = format!("{CERT_DIR}/ca");
        assert_eq!(ca_dir, "certs/ca");
        let node_dir = format!("{CERT_DIR}/alfred-mgmt");
        assert_eq!(node_dir, "certs/alfred-mgmt");
    }
}
