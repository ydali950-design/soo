use crate::{Error, model::InboundProtocol};
use ipnet::IpNet;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::io::Read;
use std::{
    net::SocketAddr,
    path::{Path, PathBuf},
};

mod flat;

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub panel: PanelConfig,
    pub server: ServerConfig,
    pub state: StateConfig,
    pub routes: Option<PathBuf>,
    pub routes_url: Option<String>,
    #[serde(default)]
    pub soga_route_compatibility: bool,
    pub dns_rules: Option<PathBuf>,
    pub dns_config_url: Option<String>,
    #[serde(default)]
    pub dns: crate::dns::DnsConfig,
    #[serde(default)]
    pub geo: crate::resources::GeoConfig,
    pub distributed: Option<DistributedConfig>,
    pub tcp_distributed: Option<TcpDistributedConfig>,
}
#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PanelConfig {
    pub base_url: String,
    pub key_env: String,
    #[serde(skip)]
    pub key: Option<String>,
    pub node_id: u64,
    #[serde(default = "ten")]
    pub request_timeout_secs: u64,
    #[serde(default = "sixty")]
    pub sync_secs: u64,
    #[serde(default = "sixty")]
    pub report_secs: u64,
    /// Combined delivered upload/download per reporting window, in 1024-byte KB.
    #[serde(default)]
    pub submit_alive_ip_min_traffic: u64,
    #[serde(default = "stale")]
    pub stale_secs: u64,
    #[serde(default)]
    pub allow_http_loopback: bool,
}
#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServerConfig {
    pub listen: SocketAddr,
    #[serde(default)]
    pub port_from_panel: bool,
    #[serde(default)]
    pub protocol: InboundProtocol,
    #[serde(default)]
    pub certificate: PathBuf,
    #[serde(default)]
    pub private_key: PathBuf,
    #[serde(default = "connections")]
    pub max_connections: usize,
    #[serde(default)]
    pub user_tcp_limit: u32,
    #[serde(default = "ten")]
    pub handshake_timeout_secs: u64,
    #[serde(default = "ten")]
    pub connect_timeout_secs: u64,
    #[serde(default = "idle")]
    pub idle_timeout_secs: u64,
    #[serde(default)]
    pub udp_idle_timeout_secs: Option<u64>,
    #[serde(default = "udp_targets")]
    pub max_udp_targets: usize,
    #[serde(default = "udp_sockets")]
    pub max_udp_sockets: usize,
    #[serde(default = "yes")]
    pub block_private_addresses: bool,
    #[serde(default)]
    pub proxy_protocol: ProxyProtocolConfig,
    // None retains the legacy shared TCP/UDP setting.
    #[serde(default)]
    pub udp_proxy_protocol: Option<ProxyProtocolConfig>,
}
#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DistributedConfig {
    pub url_env: String,
    #[serde(skip)]
    pub url: Option<String>,
    pub namespace: String,
    #[serde(default = "lease_seconds")]
    pub lease_secs: u64,
    #[serde(default = "redis_timeout")]
    pub timeout_secs: u64,
    #[serde(default)]
    pub max_connections_per_user: u32,
    #[serde(default = "yes")]
    pub ip_limit: bool,
    #[serde(default = "yes")]
    pub speed_limit: bool,
}
#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TcpDistributedConfig {
    #[serde(default)]
    pub url_env: String,
    #[serde(skip)]
    pub url: Option<String>,
    // Soga groups TCP limits by Redis database, independent of panel URL/node.
    #[serde(default = "tcp_namespace")]
    pub namespace: String,
    #[serde(default = "lease_seconds")]
    pub lease_secs: u64,
    #[serde(default = "redis_timeout")]
    pub timeout_secs: u64,
}
fn tcp_namespace() -> String {
    "shared".into()
}
fn lease_seconds() -> u64 {
    30
}
fn redis_timeout() -> u64 {
    3
}
#[derive(Clone, Copy, Deserialize, PartialEq, Eq, Debug, Default)]
#[serde(rename_all = "snake_case")]
pub enum ProxyProtocolMode {
    #[default]
    Disabled,
    Optional,
    Required,
}
#[derive(Clone, Deserialize, PartialEq, Eq, Debug)]
#[serde(deny_unknown_fields)]
pub struct ProxyProtocolConfig {
    #[serde(default)]
    pub mode: ProxyProtocolMode,
    // Omitted/empty allows headers from any peer; nonempty restricts source IPs.
    #[serde(default)]
    pub trusted_cidrs: Vec<IpNet>,
}
impl Default for ProxyProtocolConfig {
    fn default() -> Self {
        Self {
            mode: ProxyProtocolMode::Disabled,
            trusted_cidrs: Vec::new(),
        }
    }
}
#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StateConfig {
    pub database: PathBuf,
}
fn ten() -> u64 {
    10
}
fn sixty() -> u64 {
    60
}
fn stale() -> u64 {
    180
}
fn idle() -> u64 {
    120
}
fn connections() -> usize {
    4096
}
fn udp_targets() -> usize {
    32
}
fn udp_sockets() -> usize {
    256
}
fn yes() -> bool {
    true
}

impl Config {
    pub fn scope(&self) -> String {
        hex::encode(Sha256::digest(format!(
            "{}\n{}",
            self.panel.base_url.trim_end_matches('/'),
            self.panel.node_id
        )))
    }

    pub fn load(path: &Path) -> Result<Self, Error> {
        let raw = read_limited(path, 256 * 1024)?;
        let text = std::str::from_utf8(&raw).map_err(|_| Error::Config)?;
        let mut config: Self = if path.extension() == Some(std::ffi::OsStr::new("conf")) {
            flat::parse(text)?
        } else {
            toml::from_str(text).map_err(|_| Error::Config)?
        };
        config.validate()?;
        let parent = path.parent().unwrap_or(Path::new("."));
        for file in [
            &mut config.server.certificate,
            &mut config.server.private_key,
            &mut config.state.database,
        ] {
            if !file.as_os_str().is_empty() && file.is_relative() {
                *file = parent.join(&*file);
            }
        }
        for file in [
            &mut config.routes,
            &mut config.dns_rules,
            &mut config.geo.geosite,
            &mut config.geo.geoip,
        ] {
            if let Some(file) = file
                && file.is_relative()
            {
                *file = parent.join(&*file);
            }
        }
        if path.extension() == Some(std::ffi::OsStr::new("conf")) {
            for (file, name, remote) in [
                (
                    &mut config.routes,
                    "routes.toml",
                    config.routes_url.is_some(),
                ),
                (
                    &mut config.dns_rules,
                    "dns.yml",
                    config.dns_config_url.is_some(),
                ),
                (
                    &mut config.geo.geosite,
                    "geosite.dat",
                    config.geo.update_enable,
                ),
                (&mut config.geo.geoip, "geoip.dat", config.geo.update_enable),
            ] {
                let implicit = parent.join(name);
                if file.is_none() && !remote {
                    match std::fs::metadata(&implicit) {
                        Ok(metadata) if metadata.is_file() => {
                            // An unused soga template is not an enabled route.
                            // Explicit paths and remote empty responses remain invalid.
                            if name == "routes.toml" {
                                let raw = read_limited(&implicit, 256 * 1024)?;
                                let text = std::str::from_utf8(&raw).map_err(|_| Error::Config)?;
                                if text.lines().all(|line| {
                                    line.trim().is_empty() || line.trim_start().starts_with('#')
                                }) {
                                    continue;
                                }
                            }
                            *file = Some(implicit);
                        }
                        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                        _ => return Err(Error::ConfigRead),
                    }
                }
            }
        }
        Ok(config)
    }
    pub fn validate(&self) -> Result<(), Error> {
        crate::resources::validate_settings(self)?;
        let p = &self.panel;
        let s = &self.server;
        if p.node_id == 0
            || p.node_id > i64::MAX as u64
            || !valid_secret_source(&p.key, &p.key_env)
            || !(1..=60).contains(&p.request_timeout_secs)
            || !(1..=120).contains(&p.sync_secs)
            || !(1..=120).contains(&p.report_secs)
            || p.submit_alive_ip_min_traffic > u64::MAX / 1024
            || p.stale_secs < p.sync_secs + 2 * p.request_timeout_secs + 1
            || p.stale_secs > 3600
            || (s.port_from_panel && s.listen.port() != 0)
            || !(1..=65536).contains(&s.max_connections)
            || !(1..=60).contains(&s.handshake_timeout_secs)
            || !(1..=60).contains(&s.connect_timeout_secs)
            || s.idle_timeout_secs > 604800
            || (s.idle_timeout_secs == 0 && s.udp_idle_timeout_secs.is_none())
            || s.udp_idle_timeout_secs
                .is_some_and(|v| !(1..=604800).contains(&v))
            || !(1..=256).contains(&s.max_udp_targets)
            || !(1..=4096).contains(&s.max_udp_sockets)
            || (s.protocol == InboundProtocol::Trojan
                && (s.certificate.as_os_str().is_empty() || s.private_key.as_os_str().is_empty()))
            || self.state.database.as_os_str().is_empty()
        {
            return Err(Error::Config);
        }
        if let Some(d) = &self.distributed
            && (!valid_secret_source(&d.url, &d.url_env)
                || d.namespace.is_empty()
                || d.namespace.len() > 64
                || !d
                    .namespace
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
                || !(10..=120).contains(&d.lease_secs)
                || !(1..=10).contains(&d.timeout_secs)
                || d.timeout_secs * 3 >= d.lease_secs)
        {
            return Err(Error::Config);
        }
        if let Some(d) = &self.tcp_distributed
            && (!valid_secret_source(&d.url, &d.url_env)
                || d.namespace.is_empty()
                || d.namespace.len() > 64
                || !d
                    .namespace
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
                || !(10..=120).contains(&d.lease_secs)
                || !(1..=10).contains(&d.timeout_secs)
                || d.timeout_secs * 3 >= d.lease_secs)
        {
            return Err(Error::Config);
        }
        Ok(())
    }
}

fn valid_secret_source(value: &Option<String>, env: &str) -> bool {
    match value {
        Some(value) => !value.is_empty() && env.is_empty(),
        None => !env.is_empty() && env.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_'),
    }
}

pub fn read_limited(path: &Path, limit: usize) -> Result<Vec<u8>, Error> {
    let mut bytes = Vec::new();
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    // Opening a FIFO must not strand a blocking worker during reload/shutdown.
    // Check the opened handle, not only the path, to avoid a replacement race.
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK);
    }
    let file = options.open(path).map_err(|_| Error::ConfigRead)?;
    let metadata = file.metadata().map_err(|_| Error::ConfigRead)?;
    if !metadata.is_file() {
        return Err(Error::ConfigRead);
    }
    if metadata.len() > limit as u64 {
        return Err(Error::Config);
    }
    file.take(limit as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| Error::ConfigRead)?;
    if bytes.len() > limit {
        return Err(Error::Config);
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alive_threshold_toml_defaults_and_byte_conversion_bound() {
        let base = include_str!("../examples/config-vmess.toml");
        let default: Config = toml::from_str(base).unwrap();
        assert_eq!(default.panel.submit_alive_ip_min_traffic, 0);
        for threshold in [0, 1, 30, u64::MAX / 1024] {
            let text = base.replace(
                "[panel]",
                &format!("[panel]\nsubmit_alive_ip_min_traffic={threshold}"),
            );
            let config: Config = toml::from_str(&text).unwrap();
            config.validate().unwrap();
            assert_eq!(config.panel.submit_alive_ip_min_traffic, threshold);
            assert_eq!(config.scope(), default.scope());
        }
        let mut invalid = default;
        invalid.panel.submit_alive_ip_min_traffic = u64::MAX / 1024 + 1;
        assert!(invalid.validate().is_err());
        for value in ["-1", "1.5", "'30'"] {
            assert!(
                toml::from_str::<Config>(&base.replace(
                    "[panel]",
                    &format!("[panel]\nsubmit_alive_ip_min_traffic={value}"),
                ))
                .is_err()
            );
        }
    }

    #[test]
    fn proxy_modes_allow_omitted_empty_or_explicit_source_lists() {
        let base = include_str!("../examples/config-vmess.toml");
        let default: Config = toml::from_str(base).unwrap();
        assert_eq!(
            default.server.proxy_protocol.mode,
            ProxyProtocolMode::Disabled
        );
        default.validate().unwrap();
        for (mode, expected) in [
            ("disabled", ProxyProtocolMode::Disabled),
            ("optional", ProxyProtocolMode::Optional),
            ("required", ProxyProtocolMode::Required),
        ] {
            let text = format!("{base}\n[server.proxy_protocol]\nmode='{mode}'\n");
            let config: Config = toml::from_str(&text).unwrap();
            assert_eq!(config.server.proxy_protocol.mode, expected);
            assert!(config.server.proxy_protocol.trusted_cidrs.is_empty());
            config.validate().unwrap();
            let empty: Config = toml::from_str(&(text.clone() + "trusted_cidrs=[]\n")).unwrap();
            assert!(empty.server.proxy_protocol.trusted_cidrs.is_empty());
            empty.validate().unwrap();
            let trusted: Config =
                toml::from_str(&(text.clone() + "trusted_cidrs=['192.0.2.10/32']\n")).unwrap();
            trusted.validate().unwrap();
            assert_eq!(trusted.server.proxy_protocol.trusted_cidrs.len(), 1);
            assert!(toml::from_str::<Config>(&(text + "trusted_cidrs=['invalid']\n")).is_err());
        }
    }
}
