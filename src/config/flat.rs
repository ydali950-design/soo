use super::{
    Config, DistributedConfig, PanelConfig, ProxyProtocolConfig, ProxyProtocolMode, ServerConfig,
    StateConfig, TcpDistributedConfig,
};
use crate::{Error, model::InboundProtocol};
use std::{collections::BTreeMap, net::SocketAddr, path::PathBuf};

const KEYS: &[&str] = &[
    "type",
    "api",
    "server_type",
    "node_id",
    "webapi_url",
    "webapi_key",
    "soo_webapi_key_env",
    "listen",
    "soo_listen_port",
    "soo_state_database",
    "soo_routes",
    "soo_soga_route_compatibility",
    "routes_url",
    "soo_dns_rules",
    "dns_config_url",
    "default_dns",
    "dns_cache_time",
    "dns_strategy",
    "soo_geosite",
    "soo_geoip",
    "geo_update_enable",
    "geo_update_interval",
    "geo_site_url",
    "geo_ip_url",
    "cert_file",
    "key_file",
    "check_interval",
    "submit_interval",
    "submit_alive_ip_min_traffic",
    "soo_request_timeout_secs",
    "soo_stale_secs",
    "proxy_protocol",
    "udp_proxy_protocol",
    "force_proxy_protocol",
    "soo_proxy_trusted_cidrs",
    "tcp_timeout",
    "udp_timeout",
    "ban_private_ip",
    "ssr_cid_limit",
    "soo_max_connections",
    "soo_handshake_timeout_secs",
    "soo_connect_timeout_secs",
    "soo_max_udp_targets",
    "soo_max_udp_sockets",
    "soo_allow_http_loopback",
    "redis_ip_limit_enable",
    "redis_ip_limit_addr",
    "redis_ip_limit_password",
    "redis_ip_limit_db",
    "redis_ip_limit_tls",
    "redis_ip_limit_expiry",
    "redis_speed_limit_enable",
    "redis_speed_limit_addr",
    "redis_speed_limit_password",
    "redis_speed_limit_db",
    "redis_speed_limit_tls",
    "redis_enable",
    "redis_addr",
    "redis_password",
    "redis_db",
    "redis_tls",
    "conn_limit_expiry",
    "redis_tcp_limit_enable",
    "redis_tcp_limit_addr",
    "redis_tcp_limit_password",
    "redis_tcp_limit_db",
    "redis_tcp_limit_tls",
    "user_tcp_limit",
    "soo_redis_url_env",
    "soo_redis_namespace",
    "soo_redis_timeout_secs",
    "soo_redis_max_connections_per_user",
];
const UNSUPPORTED: &[&str] = &[
    "tunnel_proxy_protocol",
    "nodes",
    "forbidden_bit_torrent",
    "submit_traffic_min_traffic",
    "redis_speed_limit_sync_interval",
    "user_conn_limit",
    "user_speed_limit",
    "node_speed_limit",
    "soga_key",
];

#[derive(Clone, Copy)]
struct Entry<'a> {
    line: usize,
    value: &'a str,
}
struct Fields<'a>(BTreeMap<&'static str, Entry<'a>>);

impl<'a> Fields<'a> {
    fn read(text: &'a str) -> Result<Self, Error> {
        let mut entries = BTreeMap::new();
        let text = text.strip_prefix('\u{feff}').unwrap_or(text);
        for (index, raw) in text.lines().enumerate() {
            let line = index + 1;
            let raw = raw.trim();
            if raw.is_empty() || raw.starts_with('#') {
                continue;
            }
            let (name, value) = raw.split_once('=').ok_or(Error::ConfigEntry {
                line,
                field: "unknown",
                reason: "expected_key_value",
            })?;
            let name = name.trim();
            if let Some(&field) = UNSUPPORTED.iter().find(|&&key| key == name) {
                return Err(Error::ConfigEntry {
                    line,
                    field,
                    reason: "unsupported",
                });
            }
            let field = *KEYS
                .iter()
                .find(|&&key| key == name)
                .ok_or(Error::ConfigEntry {
                    line,
                    field: "unknown",
                    reason: "unknown_field",
                })?;
            let value = value.trim();
            if value.chars().any(char::is_control) {
                return Err(Error::ConfigEntry {
                    line,
                    field,
                    reason: "invalid_text",
                });
            }
            if entries.insert(field, Entry { line, value }).is_some() {
                return Err(Error::ConfigEntry {
                    line,
                    field,
                    reason: "duplicate_field",
                });
            }
        }
        Ok(Self(entries))
    }

    fn error(&self, field: &'static str, reason: &'static str) -> Error {
        Error::ConfigEntry {
            line: self.0.get(field).map_or(0, |e| e.line),
            field,
            reason,
        }
    }
    fn has(&self, field: &str) -> bool {
        self.0.contains_key(field)
    }
    fn get(&self, field: &str) -> Option<&'a str> {
        self.0.get(field).map(|e| e.value)
    }
    fn value(&self, field: &str, default: &'a str) -> &'a str {
        self.get(field).unwrap_or(default)
    }
    fn required(&self, field: &'static str) -> Result<&'a str, Error> {
        self.get(field)
            .filter(|v| !v.is_empty())
            .ok_or_else(|| self.error(field, "required"))
    }
    fn boolean(&self, field: &'static str, default: bool) -> Result<bool, Error> {
        match self.get(field) {
            None => Ok(default),
            Some("true") => Ok(true),
            Some("false") => Ok(false),
            Some(_) => Err(self.error(field, "expected_boolean")),
        }
    }
    fn number(&self, field: &'static str, default: u64, min: u64, max: u64) -> Result<u64, Error> {
        let number = match self.get(field) {
            None => default,
            Some(value) if !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit()) => value
                .parse::<u64>()
                .map_err(|_| self.error(field, "invalid_integer"))?,
            Some(_) => return Err(self.error(field, "invalid_integer")),
        };
        if !(min..=max).contains(&number) {
            return Err(self.error(field, "out_of_range"));
        }
        Ok(number)
    }
    fn env(&self, field: &'static str) -> Result<Option<String>, Error> {
        self.get(field)
            .map(|value| {
                if value.is_empty()
                    || !value
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'_')
                {
                    Err(self.error(field, "invalid_environment_name"))
                } else {
                    Ok(value.to_owned())
                }
            })
            .transpose()
    }
}

pub(super) fn parse(text: &str) -> Result<Config, Error> {
    let f = Fields::read(text)?;
    for (field, expected) in [("type", "sspanel-uim"), ("api", "webapi")] {
        if f.value(field, expected) != expected {
            return Err(f.error(field, "unsupported"));
        }
    }
    let protocol = match f.value("server_type", "v2ray") {
        "v2ray" => InboundProtocol::Vmess,
        "trojan" => InboundProtocol::Trojan,
        "ssr" => InboundProtocol::Ssr,
        _ => return Err(f.error("server_type", "unsupported")),
    };
    let cid_limit = f.boolean("ssr_cid_limit", false)?;
    if cid_limit {
        return Err(f.error("ssr_cid_limit", "unsupported"));
    }
    if protocol == InboundProtocol::Ssr && !f.has("ssr_cid_limit") {
        return Err(f.error("ssr_cid_limit", "explicit_false_required"));
    }
    let key_env = f.env("soo_webapi_key_env")?;
    if f.has("webapi_key") && key_env.is_some() {
        return Err(f.error("soo_webapi_key_env", "conflicting_credentials"));
    }
    let key = if f.has("webapi_key") {
        Some(f.required("webapi_key")?.to_owned())
    } else {
        None
    };
    let key_env = if key.is_some() {
        String::new()
    } else {
        key_env.unwrap_or_else(|| "SOO_PANEL_KEY".into())
    };
    let node_id = f.number("node_id", 0, 1, i64::MAX as u64)?;
    let listen = f
        .value("listen", "::")
        .parse()
        .map_err(|_| f.error("listen", "expected_single_ip"))?;
    let port_from_panel = !f.has("soo_listen_port");
    let port = if port_from_panel {
        0
    } else {
        f.number("soo_listen_port", 0, 1, u16::MAX as u64)? as u16
    };
    let certificate = PathBuf::from(f.value("cert_file", ""));
    let private_key = PathBuf::from(f.value("key_file", ""));
    if protocol == InboundProtocol::Trojan {
        f.required("cert_file")?;
        f.required("key_file")?;
    }
    let timeout = f.number("soo_request_timeout_secs", 10, 1, 60)?;
    let sync = f.number("check_interval", 60, 1, 120)?;
    let stale = f.number("soo_stale_secs", 180, 1, 3600)?;
    if stale < sync + 2 * timeout + 1 {
        return Err(f.error("soo_stale_secs", "below_sync_and_request_budget"));
    }
    let force = f.boolean("force_proxy_protocol", false)?;
    let mode = |enabled: bool| {
        if !enabled {
            ProxyProtocolMode::Disabled
        } else if force {
            ProxyProtocolMode::Required
        } else {
            ProxyProtocolMode::Optional
        }
    };
    let mut trusted_cidrs = Vec::new();
    if let Some(value) = f.get("soo_proxy_trusted_cidrs").filter(|v| !v.is_empty()) {
        for part in value.split(',') {
            trusted_cidrs.push(
                part.trim()
                    .parse()
                    .map_err(|_| f.error("soo_proxy_trusted_cidrs", "invalid_cidr"))?,
            );
        }
    }
    let tcp_proxy = ProxyProtocolConfig {
        mode: mode(f.boolean("proxy_protocol", false)?),
        trusted_cidrs: trusted_cidrs.clone(),
    };
    let udp_proxy = ProxyProtocolConfig {
        mode: mode(f.boolean("udp_proxy_protocol", false)?),
        trusted_cidrs,
    };
    let mut config = Config {
        panel: PanelConfig {
            base_url: f.required("webapi_url")?.into(),
            key_env,
            key,
            node_id,
            request_timeout_secs: timeout,
            sync_secs: sync,
            report_secs: f.number("submit_interval", 60, 1, 120)?,
            submit_alive_ip_min_traffic: f.number(
                "submit_alive_ip_min_traffic",
                0,
                0,
                u64::MAX / 1024,
            )?,
            stale_secs: stale,
            allow_http_loopback: f.boolean("soo_allow_http_loopback", false)?,
        },
        server: ServerConfig {
            listen: SocketAddr::new(listen, port),
            port_from_panel,
            protocol,
            certificate,
            private_key,
            max_connections: f.number("soo_max_connections", 4096, 1, 65536)? as usize,
            user_tcp_limit: f.number("user_tcp_limit", 0, 0, u32::MAX as u64)? as u32,
            handshake_timeout_secs: f.number("soo_handshake_timeout_secs", 10, 1, 60)?,
            connect_timeout_secs: f.number("soo_connect_timeout_secs", 10, 1, 60)?,
            idle_timeout_secs: f.number("tcp_timeout", 120, 0, 10080)? * 60,
            udp_idle_timeout_secs: Some(f.number("udp_timeout", 2, 1, 10080)? * 60),
            max_udp_targets: f.number("soo_max_udp_targets", 32, 1, 256)? as usize,
            max_udp_sockets: f.number("soo_max_udp_sockets", 256, 1, 4096)? as usize,
            block_private_addresses: f.boolean("ban_private_ip", true)?,
            proxy_protocol: tcp_proxy,
            udp_proxy_protocol: Some(udp_proxy),
        },
        state: StateConfig {
            database: if f.has("soo_state_database") {
                f.required("soo_state_database")?.into()
            } else {
                PathBuf::new()
            },
        },
        routes: f
            .get("soo_routes")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from),
        routes_url: f
            .get("routes_url")
            .filter(|v| !v.is_empty())
            .map(str::to_owned),
        soga_route_compatibility: f.boolean("soo_soga_route_compatibility", false)?,
        dns_rules: f
            .get("soo_dns_rules")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from),
        dns_config_url: f
            .get("dns_config_url")
            .filter(|v| !v.is_empty())
            .map(str::to_owned),
        dns: crate::dns::DnsConfig {
            strategy: match f.value("dns_strategy", "ipv4_first") {
                "ipv4_first" => crate::dns::DnsStrategy::Ipv4First,
                "ipv6_first" => crate::dns::DnsStrategy::Ipv6First,
                "ipv4_only" => crate::dns::DnsStrategy::Ipv4Only,
                "ipv6_only" => crate::dns::DnsStrategy::Ipv6Only,
                _ => return Err(f.error("dns_strategy", "unsupported")),
            },
            cache_time_minutes: f.number("dns_cache_time", 10, 0, 525600)?,
            default_dns: f
                .get("default_dns")
                .filter(|v| !v.is_empty())
                .map(|v| v.split(',').map(|v| v.trim().to_owned()).collect())
                .unwrap_or_default(),
        },
        geo: crate::resources::GeoConfig {
            geosite: f
                .get("soo_geosite")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from),
            geoip: f
                .get("soo_geoip")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from),
            update_enable: f.boolean("geo_update_enable", false)?,
            update_interval_hours: f.number("geo_update_interval", 24, 1, 8760)?,
            site_url: f
                .value("geo_site_url", crate::resources::DEFAULT_SITE_URL)
                .to_owned(),
            ip_url: f
                .value("geo_ip_url", crate::resources::DEFAULT_IP_URL)
                .to_owned(),
        },
        distributed: redis(&f)?,
        tcp_distributed: tcp_redis(&f)?,
    };
    if !f.has("soo_state_database") {
        config.state.database = automatic_database(&config.scope())
            .map_err(|reason| f.error("soo_state_database", reason))?;
    }
    config.validate()?;
    Ok(config)
}

fn automatic_database(scope: &str) -> Result<PathBuf, &'static str> {
    #[cfg(windows)]
    let directory = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .ok_or("automatic_state_directory_unavailable")?
        .join("soo");
    #[cfg(not(windows))]
    let directory = PathBuf::from("/var/lib/soo");
    Ok(directory.join(format!("traffic-{scope}.db")))
}

struct RedisKeys {
    enable: &'static str,
    addr: &'static str,
    password: &'static str,
    db: &'static str,
    tls: &'static str,
}
const OLD_IP: RedisKeys = RedisKeys {
    enable: "redis_enable",
    addr: "redis_addr",
    password: "redis_password",
    db: "redis_db",
    tls: "redis_tls",
};
const NEW_IP: RedisKeys = RedisKeys {
    enable: "redis_ip_limit_enable",
    addr: "redis_ip_limit_addr",
    password: "redis_ip_limit_password",
    db: "redis_ip_limit_db",
    tls: "redis_ip_limit_tls",
};
const SPEED: RedisKeys = RedisKeys {
    enable: "redis_speed_limit_enable",
    addr: "redis_speed_limit_addr",
    password: "redis_speed_limit_password",
    db: "redis_speed_limit_db",
    tls: "redis_speed_limit_tls",
};
const TCP: RedisKeys = RedisKeys {
    enable: "redis_tcp_limit_enable",
    addr: "redis_tcp_limit_addr",
    password: "redis_tcp_limit_password",
    db: "redis_tcp_limit_db",
    tls: "redis_tcp_limit_tls",
};
struct RedisGroup {
    enabled: bool,
    url: Option<String>,
}
impl RedisKeys {
    fn connection_fields(&self) -> [&'static str; 4] {
        [self.addr, self.password, self.db, self.tls]
    }
    fn present(&self, f: &Fields<'_>) -> bool {
        f.has(self.enable) || self.connection_fields().iter().any(|key| f.has(key))
    }
    fn read(&self, f: &Fields<'_>) -> Result<RedisGroup, Error> {
        let enabled = f.boolean(self.enable, false)?;
        let tls = f.boolean(self.tls, false)?;
        let db = f.number(self.db, 0, 0, i64::MAX as u64)?;
        let url = f
            .get(self.addr)
            .filter(|addr| !addr.is_empty())
            .map(|addr| {
                if addr.chars().any(char::is_whitespace)
                    || addr.contains(['@', '/', '?', '#', '\\'])
                {
                    return Err(f.error(self.addr, "expected_host_port"));
                }
                let scheme = if tls { "rediss" } else { "redis" };
                let mut url = reqwest::Url::parse(&format!("{scheme}://{addr}"))
                    .map_err(|_| f.error(self.addr, "expected_host_port"))?;
                if url.host_str().is_none()
                    || !url.username().is_empty()
                    || url.password().is_some()
                    || url.port().is_none_or(|port| port == 0)
                    || !url.path().is_empty()
                    || url.query().is_some()
                    || url.fragment().is_some()
                {
                    return Err(f.error(self.addr, "expected_host_port"));
                }
                url.set_path(&format!("/{db}"));
                // Url preserves existing percent escapes, while Redis decodes
                // them. Inline passwords are literal, so escape percent first.
                let password = f
                    .get(self.password)
                    .filter(|value| !value.is_empty())
                    .map(|value| value.replace('%', "%25"));
                url.set_password(password.as_deref())
                    .map_err(|_| f.error(self.password, "invalid_password"))?;
                Ok(url.into())
            })
            .transpose()?;
        Ok(RedisGroup { enabled, url })
    }
}

fn redis(f: &Fields<'_>) -> Result<Option<DistributedConfig>, Error> {
    // All supplied fields are validated, including disabled and superseded groups.
    let old = OLD_IP.read(f)?;
    let new = NEW_IP.read(f)?;
    let speed = SPEED.read(f)?;
    let old_expiry = f.number("conn_limit_expiry", 60, 10, 120)?;
    let new_expiry = f.number("redis_ip_limit_expiry", 60, 10, 120)?;
    let use_new = NEW_IP.present(f) || f.has("redis_ip_limit_expiry");
    let (ip, keys, expiry) = if use_new {
        (&new, &NEW_IP, new_expiry)
    } else {
        (&old, &OLD_IP, old_expiry)
    };
    let env = f.env("soo_redis_url_env")?;
    if env.is_some()
        && [&OLD_IP, &NEW_IP, &SPEED]
            .iter()
            .any(|keys| keys.connection_fields().iter().any(|key| f.has(key)))
    {
        return Err(f.error("soo_redis_url_env", "conflicting_connection_settings"));
    }
    let namespace = f.get("soo_redis_namespace").unwrap_or("");
    if f.has("soo_redis_namespace")
        && (namespace.is_empty()
            || namespace.len() > 64
            || !namespace
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-'))
    {
        return Err(f.error("soo_redis_namespace", "invalid_namespace"));
    }
    let timeout = f.number("soo_redis_timeout_secs", 3, 1, 10)?;
    let max_connections =
        f.number("soo_redis_max_connections_per_user", 0, 0, u32::MAX as u64)? as u32;
    if !ip.enabled && !speed.enabled && max_connections == 0 {
        return Ok(None);
    }
    if namespace.is_empty() {
        return Err(f.error("soo_redis_namespace", "required"));
    }
    if timeout * 3 >= expiry {
        return Err(f.error("soo_redis_timeout_secs", "exceeds_lease_budget"));
    }
    let mut selected = None;
    if env.is_none() {
        for (group, group_keys) in [(ip, keys), (&speed, &SPEED)] {
            if group.enabled {
                let url = group
                    .url
                    .as_ref()
                    .ok_or_else(|| f.error(group_keys.addr, "required"))?;
                if selected.is_some_and(|previous| previous != url) {
                    return Err(f.error(group_keys.addr, "different_redis_services_unsupported"));
                }
                selected = Some(url);
            }
        }
        if selected.is_none() {
            return Err(f.error("soo_redis_url_env", "required_for_connection_limit_only"));
        }
    }
    Ok(Some(DistributedConfig {
        url_env: env.unwrap_or_default(),
        url: selected.cloned(),
        namespace: namespace.into(),
        lease_secs: expiry,
        timeout_secs: timeout,
        max_connections_per_user: max_connections,
        ip_limit: ip.enabled,
        speed_limit: speed.enabled,
    }))
}

fn tcp_redis(f: &Fields<'_>) -> Result<Option<TcpDistributedConfig>, Error> {
    let group = TCP.read(f)?;
    if !group.enabled {
        return Ok(None);
    }
    let url = group.url.ok_or_else(|| f.error(TCP.addr, "required"))?;
    Ok(Some(TcpDistributedConfig {
        url: Some(url),
        url_env: String::new(),
        namespace: super::tcp_namespace(),
        lease_secs: super::lease_seconds(),
        timeout_secs: super::redis_timeout(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASE: &str = "type=sspanel-uim\napi=webapi\nserver_type=v2ray\nnode_id=7\nwebapi_url=https://panel.example.invalid/\nsoo_listen_port=23456\nsoo_state_database=state/traffic.db\n";

    fn config(extra: &str) -> Config {
        parse(&format!("{BASE}{extra}")).unwrap()
    }
    fn rejected(extra: &str, field: &str, reason: &str) {
        let error = match parse(&format!("{BASE}{extra}")) {
            Ok(_) => panic!("configuration accepted"),
            Err(error) => error,
        };
        let rendered = error.to_string();
        assert!(rendered.contains(&format!("field={field}")), "{rendered}");
        assert!(rendered.contains(&format!("reason={reason}")), "{rendered}");
    }

    #[test]
    fn tcp_limit_has_independent_redis_service_and_database_group() {
        let local = config("user_tcp_limit=9\n");
        assert_eq!(local.server.user_tcp_limit, 9);
        assert!(local.tcp_distributed.is_none());
        let first = config(
            "user_tcp_limit=9\nredis_tcp_limit_enable=true\nredis_tcp_limit_addr=localhost:6381\nredis_tcp_limit_password=x%25y@z\nredis_tcp_limit_db=3\nredis_tcp_limit_tls=true\nredis_ip_limit_enable=true\nredis_ip_limit_addr=localhost:6380\nsoo_redis_namespace=panel-one\n",
        );
        let tcp = first.tcp_distributed.unwrap();
        let url = redis::Client::open(tcp.url.unwrap()).unwrap();
        assert_eq!(url.get_connection_info().redis_settings().db(), 3);
        assert_eq!(tcp.namespace, "shared");
        assert_ne!(first.distributed.unwrap().namespace, tcp.namespace);
        let second = config("redis_tcp_limit_enable=true\nredis_tcp_limit_addr=localhost:6381\n");
        assert_eq!(second.tcp_distributed.unwrap().namespace, tcp.namespace);
        for value in ["-1", "", "1.5", "4294967296"] {
            assert!(parse(&format!("{BASE}user_tcp_limit={value}\n")).is_err());
        }
        rejected(
            "redis_tcp_limit_enable=false\nredis_tcp_limit_tls=yes\n",
            "redis_tcp_limit_tls",
            "expected_boolean",
        );
        rejected(
            "redis_tcp_limit_enable=true\nredis_tcp_limit_addr=localhost\n",
            "redis_tcp_limit_addr",
            "expected_host_port",
        );
    }

    #[test]
    fn alive_threshold_flat_preserves_units_and_rejects_invalid_values() {
        let field = "submit_alive_ip_min_traffic";
        let default = config("");
        assert_eq!(default.panel.submit_alive_ip_min_traffic, 0);
        for (text, expected) in [
            ("0".to_owned(), 0),
            ("00030".to_owned(), 30),
            ("0".repeat(6000), 0),
            ((u64::MAX / 1024).to_string(), u64::MAX / 1024),
        ] {
            let parsed = config(&format!("{field}={text}\n"));
            assert_eq!(parsed.panel.submit_alive_ip_min_traffic, expected);
            assert_eq!(parsed.scope(), default.scope());
        }
        rejected(
            &format!("{field}={}\n", u64::MAX / 1024 + 1),
            field,
            "out_of_range",
        );
        for text in ["", "-1", "+1", "1.0", "１", "18446744073709551616"] {
            rejected(&format!("{field}={text}\n"), field, "invalid_integer");
        }
        rejected(
            &format!("{field}={}\n", "9".repeat(6000)),
            field,
            "invalid_integer",
        );
    }

    #[test]
    fn three_protocols_and_explicit_ssr_capability() {
        let vmess = config("");
        assert_eq!(vmess.server.protocol, InboundProtocol::Vmess);
        assert_eq!(vmess.panel.node_id, 7);
        assert_eq!(vmess.panel.key_env, "SOO_PANEL_KEY");
        assert!(vmess.panel.key.is_none());
        assert_eq!(vmess.server.listen, "[::]:23456".parse().unwrap());
        assert_eq!(vmess.state.database, PathBuf::from("state/traffic.db"));
        let trojan = parse(&BASE.replace(
            "server_type=v2ray",
            "server_type=trojan\ncert_file=tls/cert.pem\nkey_file=tls/key.pem",
        ))
        .unwrap();
        assert_eq!(trojan.server.protocol, InboundProtocol::Trojan);
        assert_eq!(trojan.server.private_key, PathBuf::from("tls/key.pem"));
        let ssr_text = BASE.replace("server_type=v2ray", "server_type=ssr");
        assert!(parse(&ssr_text).is_err());
        let ssr = parse(&format!("{ssr_text}ssr_cid_limit=false\n")).unwrap();
        assert_eq!(ssr.server.protocol, InboundProtocol::Ssr);
        rejected("ssr_cid_limit=true\n", "ssr_cid_limit", "unsupported");
    }

    #[test]
    fn bom_crlf_comments_and_literal_secrets() {
        let text = format!("\u{feff}# test configuration\r\n\r\n{BASE}\n  webapi_key = demo#has=equals@$value  \nsoo_routes=routes file.toml\n").replace('\n', "\r\n");
        let parsed = parse(&text).unwrap();
        assert_eq!(parsed.panel.key.as_deref(), Some("demo#has=equals@$value"));
        assert_eq!(parsed.panel.key_env, "");
        assert_eq!(parsed.routes, Some(PathBuf::from("routes file.toml")));
    }

    #[test]
    fn inline_and_environment_credentials_are_exclusive() {
        let parsed = config("soo_webapi_key_env=SOO_FLAT_TEST_KEY\n");
        assert_eq!(parsed.panel.key_env, "SOO_FLAT_TEST_KEY");
        assert!(parsed.panel.key.is_none());
        let parsed = config("webapi_key=literal-test-key\n");
        assert_eq!(parsed.panel.key.as_deref(), Some("literal-test-key"));
        rejected(
            "webapi_key=value\nsoo_webapi_key_env=SOO_FLAT_TEST_KEY\n",
            "soo_webapi_key_env",
            "conflicting_credentials",
        );
        rejected("webapi_key=\n", "webapi_key", "required");
        rejected(
            "soo_webapi_key_env=bad-name\n",
            "soo_webapi_key_env",
            "invalid_environment_name",
        );
    }

    #[test]
    fn directions_are_independent_and_force_only_applies_to_enabled_directions() {
        use ProxyProtocolMode::{Disabled, Optional, Required};
        for (tcp, udp, force, tcp_mode, udp_mode) in [
            (false, false, false, Disabled, Disabled),
            (false, false, true, Disabled, Disabled),
            (true, false, false, Optional, Disabled),
            (true, false, true, Required, Disabled),
            (false, true, false, Disabled, Optional),
            (false, true, true, Disabled, Required),
            (true, true, false, Optional, Optional),
            (true, true, true, Required, Required),
        ] {
            let parsed = config(&format!(
                "proxy_protocol={tcp}\nudp_proxy_protocol={udp}\nforce_proxy_protocol={force}\n"
            ));
            assert_eq!(parsed.server.proxy_protocol.mode, tcp_mode);
            assert_eq!(parsed.server.udp_proxy_protocol.unwrap().mode, udp_mode);
        }
        let parsed =
            config("proxy_protocol=true\nsoo_proxy_trusted_cidrs=192.0.2.0/24, 2001:db8::/32\n");
        assert_eq!(parsed.server.proxy_protocol.trusted_cidrs.len(), 2);
        assert_eq!(
            parsed.server.proxy_protocol.trusted_cidrs,
            parsed.server.udp_proxy_protocol.unwrap().trusted_cidrs
        );
        assert!(
            config("soo_proxy_trusted_cidrs=\n")
                .server
                .proxy_protocol
                .trusted_cidrs
                .is_empty()
        );
        rejected(
            "soo_proxy_trusted_cidrs=192.0.2.0/24,\n",
            "soo_proxy_trusted_cidrs",
            "invalid_cidr",
        );
    }

    #[test]
    fn timeouts_use_minutes_and_keep_zero_tcp() {
        let defaults = config("");
        assert_eq!(defaults.server.idle_timeout_secs, 7200);
        assert_eq!(defaults.server.udp_idle_timeout_secs, Some(120));
        let parsed = config("tcp_timeout=0\nudp_timeout=3\n");
        assert_eq!(parsed.server.idle_timeout_secs, 0);
        assert_eq!(parsed.server.udp_idle_timeout_secs, Some(180));
        let parsed = config("tcp_timeout=10080\nudp_timeout=10080\n");
        assert_eq!(parsed.server.idle_timeout_secs, 604800);
        rejected("udp_timeout=0\n", "udp_timeout", "out_of_range");
        rejected("tcp_timeout=10081\n", "tcp_timeout", "out_of_range");
        rejected(
            "tcp_timeout=18446744073709551616\n",
            "tcp_timeout",
            "invalid_integer",
        );
    }

    #[test]
    fn resource_and_panel_fields_keep_existing_ranges() {
        let parsed = config(
            "listen=127.0.0.1\ncheck_interval=30\nsubmit_interval=40\nsoo_request_timeout_secs=5\nsoo_stale_secs=60\nsoo_max_connections=16\nsoo_handshake_timeout_secs=6\nsoo_connect_timeout_secs=7\nsoo_max_udp_targets=3\nsoo_max_udp_sockets=4\nban_private_ip=false\nsoo_allow_http_loopback=true\n",
        );
        assert_eq!(parsed.server.listen, "127.0.0.1:23456".parse().unwrap());
        assert_eq!((parsed.panel.sync_secs, parsed.panel.report_secs), (30, 40));
        assert_eq!(
            (
                parsed.server.max_connections,
                parsed.server.max_udp_targets,
                parsed.server.max_udp_sockets
            ),
            (16, 3, 4)
        );
        assert!(parsed.panel.allow_http_loopback);
        assert!(!parsed.server.block_private_addresses);
        rejected("check_interval=121\n", "check_interval", "out_of_range");
        rejected(
            "soo_stale_secs=70\n",
            "soo_stale_secs",
            "below_sync_and_request_budget",
        );
        rejected(
            "soo_max_connections=0\n",
            "soo_max_connections",
            "out_of_range",
        );
        rejected("listen=all\n", "listen", "expected_single_ip");
        rejected("listen=127.0.0.1,::1\n", "listen", "expected_single_ip");
    }

    #[test]
    fn unknown_duplicate_mixed_and_case_changed_keys_fail_without_secrets() {
        for extra in [
            "unknown-secret-key=secret-value\n",
            "Proxy_Protocol=true\n",
            "[panel]\n",
            "[server.proxy_protocol]\nmode='optional'\n",
        ] {
            let error = match parse(&format!("{BASE}{extra}")) {
                Err(error) => error,
                Ok(_) => panic!("unexpected success"),
            };
            let output = format!("{error:?} {error}");
            assert!(!output.contains("secret-key"));
            assert!(!output.contains("secret-value"));
        }
        rejected("node_id=9\n", "node_id", "duplicate_field");
        rejected(
            "proxy_protocol=TRUE\n",
            "proxy_protocol",
            "expected_boolean",
        );
        rejected("proxy_protocol=1\n", "proxy_protocol", "expected_boolean");
        rejected(
            "soo_max_connections=+20\n",
            "soo_max_connections",
            "invalid_integer",
        );
        rejected("webapi_key=bad\0secret\n", "webapi_key", "invalid_text");
    }

    #[test]
    fn required_and_unsupported_configuration_is_explicit() {
        for line in ["node_id=7\n", "webapi_url=https://panel.example.invalid/\n"] {
            assert!(parse(&BASE.replace(line, "")).is_err());
        }
        assert!(parse(&BASE.replace("node_id=7", "node_id=7,8")).is_err());
        assert!(parse(&BASE.replace("api=webapi", "api=db")).is_err());
        assert!(parse(&BASE.replace("type=sspanel-uim", "type=v2board")).is_err());
        assert!(parse(&BASE.replace("server_type=v2ray", "server_type=vmess")).is_err());
        for field in UNSUPPORTED {
            rejected(&format!("{field}=true\n"), field, "unsupported");
        }
    }

    #[test]
    fn redis_off_has_no_coordinator_and_still_validates_supplied_types() {
        assert!(config("").distributed.is_none());
        assert!(config("redis_enable=false\nredis_ip_limit_enable=false\nredis_speed_limit_enable=false\nredis_tcp_limit_enable=false\nsoo_redis_url_env=SOO_TEST_REDIS_URL\n").distributed.is_none());
        rejected("redis_enable=invalid\n", "redis_enable", "expected_boolean");
        rejected("redis_db=-1\n", "redis_db", "invalid_integer");
        rejected(
            "redis_addr=bad@host:6379\n",
            "redis_addr",
            "expected_host_port",
        );
        rejected(
            "redis_tcp_limit_enable=true\n",
            "redis_tcp_limit_addr",
            "required",
        );
    }

    #[test]
    fn redis_new_ip_overrides_all_old_ip_fields_without_fallback() {
        let suffix = "redis_enable=true\nredis_addr=127.0.0.1:6379\nconn_limit_expiry=30\nsoo_redis_namespace=flat-test\n";
        let old = config(suffix).distributed.unwrap();
        assert!(old.ip_limit);
        assert!(!old.speed_limit);
        assert_eq!(old.lease_secs, 30);
        assert!(
            config(&format!("{suffix}redis_ip_limit_enable=false\n"))
                .distributed
                .is_none()
        );
        assert!(
            config(&format!("{suffix}redis_ip_limit_expiry=50\n"))
                .distributed
                .is_none()
        );
        rejected(
            &format!("{suffix}redis_ip_limit_enable=true\n"),
            "redis_ip_limit_addr",
            "required",
        );
        let new = config(&format!(
            "{suffix}redis_ip_limit_enable=true\nredis_ip_limit_addr=127.0.0.2:6380\n"
        ))
        .distributed
        .unwrap();
        assert_eq!(new.lease_secs, 60);
        assert_eq!(new.url.as_deref(), Some("redis://127.0.0.2:6380/0"));
        rejected(
            "redis_enable=invalid\nredis_ip_limit_enable=false\n",
            "redis_enable",
            "expected_boolean",
        );
    }

    #[test]
    fn redis_speed_and_ip_flags_are_independent() {
        let speed = config("redis_speed_limit_enable=true\nredis_speed_limit_addr=127.0.0.1:6379\nsoo_redis_namespace=flat-test\n").distributed.unwrap();
        assert!(!speed.ip_limit);
        assert!(speed.speed_limit);
        let ip = config("redis_ip_limit_enable=true\nredis_ip_limit_addr=127.0.0.1:6379\nsoo_redis_namespace=flat-test\n").distributed.unwrap();
        assert!(ip.ip_limit);
        assert!(!ip.speed_limit);
    }

    #[test]
    fn redis_url_uses_encoded_password_without_resolving_or_connecting() {
        let parsed = config("redis_enable=true\nredis_addr=[2001:db8::1]:6380\nredis_tls=true\nredis_db=3\nredis_password=demo@:/?#%=value\nsoo_redis_namespace=flat-test\n").distributed.unwrap();
        let url = reqwest::Url::parse(parsed.url.as_deref().unwrap()).unwrap();
        assert_eq!(url.scheme(), "rediss");
        assert_eq!(url.port(), Some(6380));
        assert_eq!(url.path(), "/3");
        assert!(url.query().is_none());
        assert!(url.fragment().is_none());
        let info = redis::IntoConnectionInfo::into_connection_info(parsed.url.as_deref().unwrap())
            .unwrap();
        assert_eq!(info.redis_settings().password(), Some("demo@:/?#%=value"));
        assert_eq!(info.redis_settings().db(), 3);
    }

    #[test]
    fn redis_inline_percent_sequences_remain_literal_credentials() {
        for password in ["%2F%25%FF", "%2f", "%00", "%", "a%2Fb", "/"] {
            let parsed = config(&format!("redis_enable=true\nredis_addr=127.0.0.1:6379\nredis_password={password}\nsoo_redis_namespace=flat-test\n")).distributed.unwrap();
            let info =
                redis::IntoConnectionInfo::into_connection_info(parsed.url.as_deref().unwrap())
                    .unwrap();
            assert_eq!(info.redis_settings().password(), Some(password));
        }
    }

    #[test]
    fn redis_services_compare_literal_passwords() {
        rejected(
            "redis_ip_limit_enable=true\nredis_ip_limit_addr=127.0.0.1:6379\nredis_ip_limit_password=%2F\nredis_speed_limit_enable=true\nredis_speed_limit_addr=127.0.0.1:6379\nredis_speed_limit_password=/\nsoo_redis_namespace=flat-test\n",
            "redis_speed_limit_addr",
            "different_redis_services_unsupported",
        );
    }

    #[test]
    fn redis_services_must_agree_and_env_cannot_be_mixed() {
        let both = "redis_ip_limit_enable=true\nredis_ip_limit_addr=127.0.0.1:6379\nredis_speed_limit_enable=true\nredis_speed_limit_addr=127.0.0.1:6379\nsoo_redis_namespace=flat-test\n";
        let parsed = config(both).distributed.unwrap();
        assert!(parsed.ip_limit && parsed.speed_limit);
        rejected(
            &both.replace(
                "redis_speed_limit_addr=127.0.0.1:6379",
                "redis_speed_limit_addr=127.0.0.1:6380",
            ),
            "redis_speed_limit_addr",
            "different_redis_services_unsupported",
        );
        rejected(
            &format!("{both}redis_speed_limit_db=2\n"),
            "redis_speed_limit_addr",
            "different_redis_services_unsupported",
        );
        rejected(
            &format!("{both}soo_redis_url_env=SOO_REDIS_URL\n"),
            "soo_redis_url_env",
            "conflicting_connection_settings",
        );
        let env = config("redis_ip_limit_enable=true\nredis_speed_limit_enable=true\nsoo_redis_url_env=SOO_REDIS_URL\nsoo_redis_namespace=flat-test\n").distributed.unwrap();
        assert_eq!(env.url_env, "SOO_REDIS_URL");
        assert!(env.url.is_none());
    }

    #[test]
    fn redis_connection_only_extension_requires_env_and_namespace() {
        rejected(
            "soo_redis_max_connections_per_user=5\nsoo_redis_namespace=flat-test\n",
            "soo_redis_url_env",
            "required_for_connection_limit_only",
        );
        rejected(
            "redis_enable=true\nsoo_redis_url_env=SOO_REDIS_URL\n",
            "soo_redis_namespace",
            "required",
        );
        let parsed = config("soo_redis_max_connections_per_user=5\nsoo_redis_namespace=flat-test\nsoo_redis_url_env=SOO_REDIS_URL\n").distributed.unwrap();
        assert_eq!(parsed.max_connections_per_user, 5);
        assert!(!parsed.ip_limit && !parsed.speed_limit);
        rejected(
            "redis_enable=true\nsoo_redis_url_env=SOO_REDIS_URL\nsoo_redis_namespace=flat-test\nconn_limit_expiry=10\nsoo_redis_timeout_secs=4\n",
            "soo_redis_timeout_secs",
            "exceeds_lease_budget",
        );
    }

    #[test]
    fn redis_address_errors_do_not_expose_passwords() {
        for addr in [
            "host",
            "host:0",
            "host:6379/path",
            "name:secret@host:6379",
            "host:6379?secret",
            "host:6379#secret",
        ] {
            let error = match parse(&format!(
                "{BASE}redis_addr={addr}\nredis_password=secret-value\n"
            )) {
                Err(error) => error,
                Ok(_) => panic!("accepted invalid Redis address"),
            };
            let rendered = format!("{error:?} {error}");
            assert!(!rendered.contains("secret"));
            assert!(
                rendered.contains("field=redis_addr") || rendered.contains("field: \"redis_addr\"")
            );
        }
    }
}
