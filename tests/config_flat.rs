use soo::config::Config;
use std::{path::Path, process::Command};

const BASE: &str = "type=sspanel-uim\napi=webapi\nserver_type=v2ray\nnode_id=1\nwebapi_url=https://panel.example.invalid/\nsoo_listen_port=20111\nsoo_state_database=state/traffic.db\n";

#[test]
fn cli_checks_flat_examples_and_preserves_toml() {
    for path in [
        "examples/soo.conf",
        "examples/soo-ssr.conf",
        "examples/config-vmess.toml",
        "examples/config-ssr.toml",
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_soo"))
            .args(["check", "--config", path])
            .env_remove("SOO_PANEL_KEY")
            .output()
            .unwrap();
        assert!(output.status.success(), "check failed for {path}");
        assert_eq!(
            String::from_utf8(output.stdout).unwrap().trim(),
            "configuration_valid"
        );
    }
    Config::load(Path::new("examples/soo-trojan.conf")).unwrap();
}

#[test]
fn flat_relative_files_resolve_from_configuration_directory() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("soo.conf");
    std::fs::write(
        &path,
        format!("{BASE}soo_routes=routes.toml\ncert_file=tls/cert.pem\nkey_file=tls/key.pem\n"),
    )
    .unwrap();
    let config = Config::load(&path).unwrap();
    assert_eq!(
        config.state.database,
        directory.path().join("state/traffic.db")
    );
    assert_eq!(config.routes.unwrap(), directory.path().join("routes.toml"));
    assert_eq!(
        config.server.certificate,
        directory.path().join("tls/cert.pem")
    );
    assert_eq!(
        config.server.private_key,
        directory.path().join("tls/key.pem")
    );
}

#[test]
fn cli_configuration_errors_never_echo_values_or_unknown_keys() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("soo.conf");
    let secret = "synthetic-private-value#with=delimiters";
    for extra in [
        format!("webapi_key={secret}\nsoo_webapi_key_env=TEST_KEY\n"),
        format!("proxy_protocol={secret}\n"),
        format!("{secret}=anything\n"),
        format!("webapi_key={secret}\nwebapi_key=duplicate\n"),
    ] {
        std::fs::write(&path, format!("{BASE}{extra}")).unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_soo"))
            .args(["check", "--config"])
            .arg(&path)
            .output()
            .unwrap();
        assert!(!output.status.success());
        let logs = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(logs.contains("configuration_invalid"));
        assert!(!logs.contains(secret));
        assert!(!logs.contains("panel.example.invalid"));
    }
}

#[test]
fn flat_loading_rejects_oversized_mixed_and_unsupported_configuration() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("soo.conf");
    for text in [
        format!("{BASE}[panel]\n"),
        format!("{BASE}forbidden_bit_torrent=true\n"),
        format!("{BASE}redis_tcp_limit_enable=true\n"),
        format!("{BASE}{}", "#".repeat(256 * 1024)),
    ] {
        std::fs::write(&path, text).unwrap();
        assert!(Config::load(&path).is_err());
    }
}

#[test]
fn unlimited_tcp_requires_a_bounded_udp_lifetime() {
    let mut config: Config = toml::from_str(include_str!("../examples/config-vmess.toml")).unwrap();
    config.server.idle_timeout_secs = 0;
    assert!(config.validate().is_err());
    config.server.udp_idle_timeout_secs = Some(120);
    config.validate().unwrap();
    config.server.udp_idle_timeout_secs = Some(0);
    assert!(config.validate().is_err());
}
