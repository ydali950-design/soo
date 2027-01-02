use soo::config::Config;
use std::{path::Path, process::Command};

const BASE: &str = "type=sspanel-uim\napi=webapi\nserver_type=v2ray\nnode_id=1\nwebapi_url=https://panel.example.invalid/\nsoo_listen_port=20111\nsoo_state_database=state/traffic.db\n";
const AUTOMATIC: &str = "type=sspanel-uim\napi=webapi\nserver_type=v2ray\nnode_id=1\nwebapi_url=https://panel.example.invalid/\n";

#[tokio::test]
async fn cli_check_rejects_nonregular_configuration_without_hanging() {
    if !cfg!(target_os = "linux") {
        return;
    }
    use std::{process::Stdio, time::Duration};
    use tokio::{process::Command as AsyncCommand, time::timeout};

    async fn check(path: &Path) -> std::process::Output {
        timeout(
            Duration::from_secs(5),
            AsyncCommand::new(env!("CARGO_BIN_EXE_soo"))
                .args(["check", "--config"])
                .arg(path)
                .env_remove("SOO_PANEL_KEY")
                .stdin(Stdio::null())
                .kill_on_drop(true)
                .output(),
        )
        .await
        .expect("configuration check blocked on a nonregular input")
        .unwrap()
    }

    let directory = tempfile::tempdir().unwrap();
    let fifo = directory.path().join("fifo.conf");
    assert!(
        timeout(
            Duration::from_secs(5),
            AsyncCommand::new("mkfifo")
                .arg(&fifo)
                .stdin(Stdio::null())
                .kill_on_drop(true)
                .status(),
        )
        .await
        .expect("FIFO fixture creation exceeded its deadline")
        .unwrap()
        .success()
    );
    let nonfile = directory.path().join("directory.conf");
    std::fs::create_dir(&nonfile).unwrap();
    for path in [fifo.as_path(), nonfile.as_path(), Path::new("/dev/null")] {
        let output = check(path).await;
        assert_eq!(output.status.code(), Some(1));
        let logs = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(logs.contains("configuration_read_failed"));
        assert!(!logs.contains("configuration_valid"));
    }
    let regular = directory.path().join("regular.conf");
    std::fs::write(&regular, BASE).unwrap();
    let output = check(&regular).await;
    assert!(output.status.success());
    assert_eq!(
        String::from_utf8(output.stdout).unwrap().trim(),
        "configuration_valid"
    );
    assert!(!directory.path().join("state").exists());
}

#[test]
fn remote_resources_do_not_probe_shadowed_implicit_local_paths() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("soo.conf");
    for name in ["routes.toml", "dns.yml", "geosite.dat", "geoip.dat"] {
        std::fs::create_dir(directory.path().join(name)).unwrap();
    }
    std::fs::write(&path, format!("{BASE}routes_url=https://rules.example.invalid/routes\ndns_config_url=https://rules.example.invalid/dns\ngeo_update_enable=true\n")).unwrap();
    let config = Config::load(&path).unwrap();
    assert!(config.routes.is_none());
    assert!(config.dns_rules.is_none());
    assert!(config.geo.geosite.is_none());
    assert!(config.geo.geoip.is_none());
    std::fs::write(&path, BASE).unwrap();
    assert!(Config::load(&path).is_err());
}

#[test]
fn migration_check_preserves_explicit_route_health_semantics() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("soo.conf");
    let routes = directory.path().join("routes.toml");
    let route = "enable=true\n[[routes]]\nrules=['*']\n[[routes.Outs]]\ntype='direct'\n";
    std::fs::write(&path, BASE).unwrap();
    std::fs::write(&routes, route).unwrap();
    let run = |strict: bool| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_soo"));
        cmd.args(["check", "--config"]).arg(&path);
        if strict {
            cmd.arg("--migration-compat");
        }
        cmd.env_remove("SOO_PANEL_KEY").output().unwrap()
    };
    assert!(run(false).status.success());
    assert!(!run(true).status.success());
    std::fs::write(&path, format!("{BASE}soo_soga_route_compatibility=true\n")).unwrap();
    assert!(!run(false).status.success());
    std::fs::write(
        &routes,
        route.replace("rules=['*']", "rules=['*']\nhealth_check=false"),
    )
    .unwrap();
    assert!(run(false).status.success());
    assert!(run(true).status.success());
    assert!(!directory.path().join("state").exists());
}

#[test]
fn omitted_internal_settings_use_panel_port_and_stable_journal_identity() {
    let first_directory = tempfile::tempdir().unwrap();
    let second_directory = tempfile::tempdir().unwrap();
    let first_path = first_directory.path().join("soo.conf");
    let second_path = second_directory.path().join("renamed.conf");
    std::fs::write(&first_path, AUTOMATIC).unwrap();
    std::fs::write(&second_path, AUTOMATIC).unwrap();
    let config = Config::load(&first_path).unwrap();
    let moved = Config::load(&second_path).unwrap();
    assert!(config.server.port_from_panel);
    assert_eq!(config.server.listen, "[::]:0".parse().unwrap());
    assert_eq!(config.state.database, moved.state.database);
    assert_eq!(config.scope(), soo::daemon::scope(&config));
    #[cfg(windows)]
    let directory = std::path::PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap()).join("soo");
    #[cfg(not(windows))]
    let directory = std::path::PathBuf::from("/var/lib/soo");
    assert_eq!(
        config.state.database,
        directory.join(format!("traffic-{}.db", config.scope()))
    );
    for text in [
        AUTOMATIC.replace("panel.example.invalid/", "panel.example.invalid"),
        format!("{AUTOMATIC}webapi_key=synthetic-new-key\n"),
        format!("{AUTOMATIC}soo_listen_port=30111\nlisten=127.0.0.1\n"),
    ] {
        std::fs::write(&second_path, text).unwrap();
        let changed = Config::load(&second_path).unwrap();
        assert_eq!(config.scope(), changed.scope());
        assert_eq!(config.state.database, changed.state.database);
    }
    for text in [
        AUTOMATIC.replace("node_id=1", "node_id=2"),
        AUTOMATIC.replace("panel.example.invalid", "other.example.invalid"),
    ] {
        std::fs::write(&second_path, text).unwrap();
        let changed = Config::load(&second_path).unwrap();
        assert_ne!(config.scope(), changed.scope());
        assert_ne!(config.state.database, changed.state.database);
    }
    assert_eq!(
        std::fs::read_dir(first_directory.path()).unwrap().count(),
        1
    );
    assert_eq!(
        std::fs::read_dir(second_directory.path()).unwrap().count(),
        1
    );
}

#[test]
fn explicit_internal_settings_stay_authoritative_and_must_be_valid() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("soo.conf");
    std::fs::write(&path, BASE).unwrap();
    let explicit = Config::load(&path).unwrap();
    assert!(!explicit.server.port_from_panel);
    assert_eq!(explicit.server.listen.port(), 20111);
    assert_eq!(
        explicit.state.database,
        directory.path().join("state/traffic.db")
    );
    assert!(!directory.path().join("state").exists());
    for replacement in [
        "soo_listen_port=",
        "soo_listen_port=0",
        "soo_listen_port=65536",
    ] {
        std::fs::write(&path, BASE.replace("soo_listen_port=20111", replacement)).unwrap();
        assert!(Config::load(&path).is_err());
    }
    std::fs::write(
        &path,
        BASE.replace("soo_state_database=state/traffic.db", "soo_state_database="),
    )
    .unwrap();
    assert!(Config::load(&path).is_err());
    let mut legacy: Config = toml::from_str(include_str!("../examples/config-vmess.toml")).unwrap();
    assert!(!legacy.server.port_from_panel);
    legacy.validate().unwrap();
    legacy.server.port_from_panel = true;
    assert!(legacy.validate().is_err());
    legacy.server.listen.set_port(0);
    legacy.validate().unwrap();
}

#[cfg(windows)]
#[test]
fn automatic_state_directory_is_required_but_check_does_not_create_it() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("soo.conf");
    let state_directory = directory.path().join("app data");
    std::fs::write(&path, AUTOMATIC).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_soo"))
        .args(["check", "--config"])
        .arg(&path)
        .env("LOCALAPPDATA", &state_directory)
        .env_remove("SOO_PANEL_KEY")
        .output()
        .unwrap();
    assert!(output.status.success());
    assert!(!state_directory.exists());
    for value in [None, Some(""), Some("relative/app-data")] {
        let mut command = Command::new(env!("CARGO_BIN_EXE_soo"));
        command.args(["check", "--config"]).arg(&path);
        match value {
            None => {
                command.env_remove("LOCALAPPDATA");
            }
            Some(value) => {
                command.env("LOCALAPPDATA", value);
            }
        }
        let output = command.output().unwrap();
        assert!(!output.status.success());
        let logs = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(logs.contains("automatic_state_directory_unavailable"));
    }
    std::fs::write(&path, BASE).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_soo"))
        .args(["check", "--config"])
        .arg(&path)
        .env_remove("LOCALAPPDATA")
        .output()
        .unwrap();
    assert!(output.status.success());
    assert!(!directory.path().join("state").exists());
}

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
