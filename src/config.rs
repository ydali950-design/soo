use crate::Error;
use serde::Deserialize;
use std::io::Read;
use std::{
    net::SocketAddr,
    path::{Path, PathBuf},
};

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub panel: PanelConfig,
    pub server: ServerConfig,
    pub state: StateConfig,
    pub routes: Option<PathBuf>,
}
#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PanelConfig {
    pub base_url: String,
    pub key_env: String,
    pub node_id: u64,
    #[serde(default = "ten")]
    pub request_timeout_secs: u64,
    #[serde(default = "sixty")]
    pub sync_secs: u64,
    #[serde(default = "sixty")]
    pub report_secs: u64,
    #[serde(default = "stale")]
    pub stale_secs: u64,
    #[serde(default)]
    pub allow_http_loopback: bool,
}
#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServerConfig {
    pub listen: SocketAddr,
    pub certificate: PathBuf,
    pub private_key: PathBuf,
    #[serde(default = "connections")]
    pub max_connections: usize,
    #[serde(default = "ten")]
    pub handshake_timeout_secs: u64,
    #[serde(default = "ten")]
    pub connect_timeout_secs: u64,
    #[serde(default = "idle")]
    pub idle_timeout_secs: u64,
    #[serde(default = "udp_targets")]
    pub max_udp_targets: usize,
    #[serde(default = "udp_sockets")]
    pub max_udp_sockets: usize,
    #[serde(default = "yes")]
    pub block_private_addresses: bool,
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
    pub fn load(path: &Path) -> Result<Self, Error> {
        let raw = read_limited(path, 256 * 1024)?;
        let mut config: Self =
            toml::from_str(std::str::from_utf8(&raw).map_err(|_| Error::Config)?)
                .map_err(|_| Error::Config)?;
        config.validate()?;
        let parent = path.parent().unwrap_or(Path::new("."));
        for file in [
            &mut config.server.certificate,
            &mut config.server.private_key,
            &mut config.state.database,
        ] {
            if file.is_relative() {
                *file = parent.join(&*file);
            }
        }
        if let Some(file) = &mut config.routes
            && file.is_relative()
        {
            *file = parent.join(&*file);
        }
        Ok(config)
    }
    pub fn validate(&self) -> Result<(), Error> {
        let p = &self.panel;
        let s = &self.server;
        if p.node_id == 0
            || p.node_id > i64::MAX as u64
            || p.key_env.is_empty()
            || !p
                .key_env
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'_')
            || !(1..=60).contains(&p.request_timeout_secs)
            || !(1..=120).contains(&p.sync_secs)
            || !(1..=120).contains(&p.report_secs)
            || p.stale_secs < p.sync_secs + 2 * p.request_timeout_secs + 1
            || p.stale_secs > 3600
            || !(1..=65536).contains(&s.max_connections)
            || !(1..=60).contains(&s.handshake_timeout_secs)
            || !(1..=60).contains(&s.connect_timeout_secs)
            || !(1..=3600).contains(&s.idle_timeout_secs)
            || !(1..=256).contains(&s.max_udp_targets)
            || !(1..=4096).contains(&s.max_udp_sockets)
            || s.certificate.as_os_str().is_empty()
            || s.private_key.as_os_str().is_empty()
            || self.state.database.as_os_str().is_empty()
        {
            return Err(Error::Config);
        }
        Ok(())
    }
}

pub fn read_limited(path: &Path, limit: usize) -> Result<Vec<u8>, Error> {
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .map_err(|_| Error::ConfigRead)?
        .take(limit as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| Error::ConfigRead)?;
    if bytes.len() > limit {
        return Err(Error::Config);
    }
    Ok(bytes)
}
