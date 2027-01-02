//! Strict, ordered routing for direct and redirected destinations.
//!
//! This is a supported subset of the reference configuration, not full soga
//! compatibility. `health_check` is off when omitted; enabling it is rejected.
//! DNS names are ASCII, case-insensitive, and may have one final root dot.
//! Address rules inspect literal addresses; this module performs no DNS I/O.

use crate::{
    geo::{GeoData, GeoIp, GeoSite},
    model::{Endpoint, Host, IpStrategy, Outbound, Transport},
};
use ipnet::IpNet;
use regex::{Regex, RegexBuilder};
use serde::Deserialize;
use std::{
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
    ops::RangeInclusive,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

const MAX_CONFIG_BYTES: usize = 256 * 1024;
const MAX_ROUTES: usize = 256;
const MAX_RULES: usize = 4096;
const MAX_OUTBOUNDS: usize = 1024;
const MAX_REGEXES: usize = 128;
const MAX_RULE_BYTES: usize = 2048;

/// Errors contain no configuration text, destination, or credentials.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum RouteError {
    #[error("routing_invalid_config")]
    InvalidConfig,
    #[error("routing_capacity_exceeded")]
    CapacityExceeded,
    #[error("routing_empty_routes")]
    EmptyRoutes,
    #[error("routing_invalid_rule")]
    InvalidRule,
    #[error("routing_geo_invalid")]
    InvalidGeo,
    #[error("routing_unsupported_rule")]
    UnsupportedRule,
    #[error("routing_invalid_protocol")]
    InvalidProtocol,
    #[error("routing_invalid_balance")]
    InvalidBalance,
    #[error("routing_empty_outbounds")]
    EmptyOutbounds,
    #[error("routing_unsupported_outbound")]
    UnsupportedOutbound,
    #[error("routing_invalid_outbound")]
    InvalidOutbound,
    #[error("routing_invalid_address")]
    InvalidAddress,
    #[error("routing_invalid_port")]
    InvalidPort,
    #[error("routing_invalid_regex")]
    InvalidRegex,
    #[error("routing_health_check_unsupported")]
    HealthCheckUnsupported,
    #[error("routing_proxy_protocol_unsupported")]
    ProxyProtocolUnsupported,
    #[error("routing_no_match")]
    NoMatch,
    #[error("routing_address_family_mismatch")]
    AddressFamilyMismatch,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    enable: bool,
    #[serde(default)]
    routes: Vec<RouteConfig>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RouteConfig {
    rules: Option<Vec<String>>,
    protocol: Option<String>,
    balance: Option<String>,
    health_check: Option<bool>,
    #[serde(default, rename = "Outs")]
    outs: Vec<OutboundConfig>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OutboundConfig {
    #[serde(rename = "type")]
    kind: String,
    listen: Option<String>,
    listen_ipv4: Option<String>,
    listen_ipv6: Option<String>,
    listen_strategy: Option<String>,
    server: Option<String>,
    port: Option<u16>,
    #[serde(default)]
    send_tcp_proxy_protocol: bool,
    #[serde(default)]
    send_udp_proxy_protocol: bool,
}

enum Rule {
    Any,
    Substring(String),
    Full(String),
    Domain(String),
    Regex(Regex),
    Ip(IpNet),
    GeoSite(Arc<GeoSite>),
    GeoIp(Arc<GeoIp>),
    Node(bool),
    Ports(Vec<RangeInclusive<u16>>),
}

#[derive(Clone, Copy)]
enum Protocol {
    Both,
    Tcp,
    Udp,
}

#[derive(Clone, Copy)]
enum Balance {
    Random,
    RoundRobin,
    IpHash,
    UserIdHash,
}

struct Route {
    rules: Vec<Rule>,
    protocol: Protocol,
    balance: Balance,
    outs: Vec<Exit>,
    next: AtomicUsize,
}

struct Exit {
    redirect: Option<Endpoint>,
    bind_v4: Option<Ipv4Addr>,
    bind_v6: Option<Ipv6Addr>,
    strategy: IpStrategy,
}

/// Immutable rules with a thread-safe per-route round-robin counter.
/// Build a replacement table completely before installing it during reload.
pub struct RouteTable {
    enabled: bool,
    routes: Vec<Route>,
}

impl RouteTable {
    /// A deliberately disabled route table: all valid destinations are direct.
    pub fn direct() -> Self {
        Self {
            enabled: false,
            routes: Vec::new(),
        }
    }

    /// Parse and validate every configured route, including disabled tables.
    /// Unknown keys and unsupported features are errors; they are not ignored.
    pub fn parse(input: &str) -> Result<Self, RouteError> {
        Self::compile(input, None, false)
    }

    /// Bind node rules to this instance and resolve Geo categories during
    /// configuration loading. No per-request user id is used as a node id.
    pub fn parse_with_context(
        input: &str,
        node_id: u64,
        geo: Arc<GeoData>,
    ) -> Result<Self, RouteError> {
        if node_id == 0 || node_id > i64::MAX as u64 {
            return Err(RouteError::InvalidConfig);
        }
        Self::compile(input, Some((node_id, &geo)), false)
    }

    /// Soga enables health checking when the route omits that field. Until
    /// active probes are supported, migration must preserve an explicit opt-out.
    pub fn parse_migration(
        input: &str,
        node_id: u64,
        geo: Arc<GeoData>,
    ) -> Result<Self, RouteError> {
        if node_id == 0 || node_id > i64::MAX as u64 {
            return Err(RouteError::InvalidConfig);
        }
        Self::compile(input, Some((node_id, &geo)), true)
    }

    fn compile(
        input: &str,
        context: Option<(u64, &GeoData)>,
        migration: bool,
    ) -> Result<Self, RouteError> {
        if input.len() > MAX_CONFIG_BYTES {
            return Err(RouteError::CapacityExceeded);
        }
        let config: Config = toml::from_str(input).map_err(|_| RouteError::InvalidConfig)?;
        if config.routes.len() > MAX_ROUTES {
            return Err(RouteError::CapacityExceeded);
        }
        if config.enable && config.routes.is_empty() {
            return Err(RouteError::EmptyRoutes);
        }
        let mut rule_count = 0;
        let mut outbound_count = 0;
        let mut regex_count = 0;
        let mut routes = Vec::with_capacity(config.routes.len());
        for raw in config.routes {
            if raw.health_check == Some(true)
                || (migration && config.enable && raw.health_check != Some(false))
            {
                return Err(RouteError::HealthCheckUnsupported);
            }
            let protocol = match raw.protocol.as_deref().unwrap_or("") {
                "" | "tcp,udp" => Protocol::Both,
                "tcp" => Protocol::Tcp,
                "udp" => Protocol::Udp,
                _ => return Err(RouteError::InvalidProtocol),
            };
            let balance = match raw.balance.as_deref().unwrap_or("random") {
                "random" => Balance::Random,
                "round_robin" => Balance::RoundRobin,
                "ip_hash" => Balance::IpHash,
                "user_id_hash" => Balance::UserIdHash,
                _ => return Err(RouteError::InvalidBalance),
            };
            let rules = match raw.rules {
                None if raw.protocol.as_deref().is_some_and(|p| !p.is_empty()) => {
                    vec![Rule::Any]
                }
                None => return Err(RouteError::InvalidRule),
                Some(rules) => {
                    if rules.is_empty() || rules.len() > 512 {
                        return Err(RouteError::InvalidRule);
                    }
                    rule_count += rules.len();
                    if rule_count > MAX_RULES {
                        return Err(RouteError::CapacityExceeded);
                    }
                    let mut compiled = Vec::with_capacity(rules.len());
                    for rule in rules {
                        compiled.push(Rule::parse(&rule, &mut regex_count, context)?);
                    }
                    compiled
                }
            };
            if raw.outs.is_empty() {
                return Err(RouteError::EmptyOutbounds);
            }
            outbound_count += raw.outs.len();
            if raw.outs.len() > 64 || outbound_count > MAX_OUTBOUNDS {
                return Err(RouteError::CapacityExceeded);
            }
            let outs = raw
                .outs
                .into_iter()
                .map(Exit::parse)
                .collect::<Result<Vec<_>, _>>()?;
            routes.push(Route {
                rules,
                protocol,
                balance,
                outs,
                next: AtomicUsize::new(0),
            });
        }
        Ok(Self {
            enabled: config.enable,
            routes,
        })
    }

    /// Select the first matching route. There is no implicit fallback route.
    /// A single configured bind family restricts the caller's DNS/dial to that
    /// family; it must not fall back to an unbound socket of the other family.
    pub fn choose(
        &self,
        endpoint: &Endpoint,
        protocol: Transport,
        user_id: u64,
        source_ip: IpAddr,
    ) -> Result<Outbound, RouteError> {
        if endpoint.port == 0 {
            return Err(RouteError::InvalidPort);
        }
        let endpoint = Endpoint {
            host: match &endpoint.host {
                Host::Ip(ip) => Host::Ip(*ip),
                Host::Name(name) => Host::Name(dns_name(name)?),
            },
            port: endpoint.port,
        };
        if !self.enabled {
            return Ok(Outbound {
                target: endpoint,
                bind_v4: None,
                bind_v6: None,
                strategy: IpStrategy::V4First,
            });
        }
        for route in &self.routes {
            if !route.protocol.matches(protocol)
                || !route.rules.iter().any(|r| r.matches(&endpoint))
            {
                continue;
            }
            let index = match route.balance {
                Balance::Random => rand::random_range(0..route.outs.len()),
                Balance::RoundRobin => {
                    route.next.fetch_add(1, Ordering::Relaxed) % route.outs.len()
                }
                Balance::IpHash => {
                    let hash = match source_ip {
                        IpAddr::V4(ip) => stable_hash(&ip.octets()),
                        IpAddr::V6(ip) => match ip.to_ipv4_mapped() {
                            Some(ip) => stable_hash(&ip.octets()),
                            None => stable_hash(&ip.octets()),
                        },
                    };
                    (hash % route.outs.len() as u64) as usize
                }
                Balance::UserIdHash => {
                    (stable_hash(&user_id.to_be_bytes()) % route.outs.len() as u64) as usize
                }
            };
            return route.outs[index].materialize(endpoint);
        }
        Err(RouteError::NoMatch)
    }
}

impl Protocol {
    fn matches(self, protocol: Transport) -> bool {
        matches!(
            (self, protocol),
            (Self::Both, _) | (Self::Tcp, Transport::Tcp) | (Self::Udp, Transport::Udp)
        )
    }
}

impl Rule {
    fn parse(
        value: &str,
        regex_count: &mut usize,
        context: Option<(u64, &GeoData)>,
    ) -> Result<Self, RouteError> {
        if value.is_empty()
            || value.len() > MAX_RULE_BYTES
            || !value.is_ascii()
            || value.chars().any(char::is_control)
        {
            return Err(RouteError::InvalidRule);
        }
        if value == "*" {
            return Ok(Self::Any);
        }
        let Some((kind, payload)) = value.split_once(':') else {
            if value.chars().any(char::is_whitespace) {
                return Err(RouteError::InvalidRule);
            }
            return Ok(Self::Substring(value.to_ascii_lowercase()));
        };
        match kind {
            "full" => Ok(Self::Full(dns_name(payload)?)),
            "domain" => Ok(Self::Domain(dns_name(payload)?)),
            "geosite" => {
                let (_, geo) = context.ok_or(RouteError::UnsupportedRule)?;
                Ok(Self::GeoSite(
                    geo.geosite(payload).map_err(|_| RouteError::InvalidGeo)?,
                ))
            }
            "geoip" => {
                let (_, geo) = context.ok_or(RouteError::UnsupportedRule)?;
                Ok(Self::GeoIp(
                    geo.geoip(payload).map_err(|_| RouteError::InvalidGeo)?,
                ))
            }
            "node_id" => {
                let (node_id, _) = context.ok_or(RouteError::UnsupportedRule)?;
                let mut matched = false;
                // Validate the entire list even after finding the current node.
                for item in payload.split(',') {
                    if !item.bytes().all(|b| b.is_ascii_digit()) {
                        return Err(RouteError::InvalidRule);
                    }
                    let id = item.parse::<u64>().map_err(|_| RouteError::InvalidRule)?;
                    if id == 0 || id > i64::MAX as u64 {
                        return Err(RouteError::InvalidRule);
                    }
                    matched |= id == node_id;
                }
                Ok(Self::Node(matched))
            }
            "regexp" => {
                if payload.is_empty() {
                    return Err(RouteError::InvalidRegex);
                }
                *regex_count += 1;
                if *regex_count > MAX_REGEXES {
                    return Err(RouteError::CapacityExceeded);
                }
                let regex = RegexBuilder::new(payload)
                    .case_insensitive(true)
                    .size_limit(256 * 1024)
                    .dfa_size_limit(64 * 1024)
                    .nest_limit(32)
                    .build()
                    .map_err(|_| RouteError::InvalidRegex)?;
                Ok(Self::Regex(regex))
            }
            "ip" => {
                let net = if payload.contains('/') {
                    payload
                        .parse::<IpNet>()
                        .map_err(|_| RouteError::InvalidRule)?
                } else {
                    IpNet::from(
                        payload
                            .parse::<IpAddr>()
                            .map_err(|_| RouteError::InvalidRule)?,
                    )
                };
                Ok(Self::Ip(net))
            }
            "port" => {
                let mut ports = Vec::new();
                for value in payload.split(',') {
                    let range = match value.split_once('-') {
                        Some((start, end)) => {
                            let (start, end) = (parse_port(start)?, parse_port(end)?);
                            if start > end {
                                return Err(RouteError::InvalidPort);
                            }
                            start..=end
                        }
                        None => {
                            let port = parse_port(value)?;
                            port..=port
                        }
                    };
                    ports.push(range);
                }
                Ok(Self::Ports(ports))
            }
            _ => Err(RouteError::UnsupportedRule),
        }
    }

    fn matches(&self, endpoint: &Endpoint) -> bool {
        match (self, &endpoint.host) {
            (Self::Any, _) => true,
            (Self::Substring(part), Host::Name(name)) => name.contains(part),
            (Self::Full(full), Host::Name(name)) => name == full,
            (Self::Domain(domain), Host::Name(name)) => {
                name == domain
                    || name
                        .strip_suffix(domain)
                        .is_some_and(|prefix| prefix.ends_with('.'))
            }
            (Self::Regex(regex), Host::Name(name)) => regex.is_match(name),
            (Self::Ip(net), Host::Ip(ip)) => net.contains(ip),
            (Self::GeoSite(site), Host::Name(name)) => site.matches(name),
            (Self::GeoIp(ranges), Host::Ip(ip)) => ranges.matches(*ip),
            (Self::Node(matched), _) => *matched,
            (Self::Ports(ports), _) => ports.iter().any(|range| range.contains(&endpoint.port)),
            _ => false,
        }
    }
}

impl Exit {
    fn parse(raw: OutboundConfig) -> Result<Self, RouteError> {
        if raw.send_tcp_proxy_protocol || raw.send_udp_proxy_protocol {
            return Err(RouteError::ProxyProtocolUnsupported);
        }
        let redirect = match raw.kind.as_str() {
            "direct" => {
                if raw.server.is_some() || raw.port.is_some() {
                    return Err(RouteError::InvalidOutbound);
                }
                None
            }
            "redirect" => {
                let server = raw.server.ok_or(RouteError::InvalidOutbound)?;
                let port = raw.port.ok_or(RouteError::InvalidOutbound)?;
                let host = match server.parse::<IpAddr>() {
                    Ok(ip) => Host::Ip(ip),
                    Err(_) => Host::Name(dns_name(&server)?),
                };
                Some(Endpoint { host, port })
            }
            _ => return Err(RouteError::UnsupportedOutbound),
        };
        let mut bind_v4 = parse_bind::<Ipv4Addr>(raw.listen_ipv4.as_deref())?;
        let mut bind_v6 = parse_bind::<Ipv6Addr>(raw.listen_ipv6.as_deref())?;
        if let Some(ip) = parse_bind::<IpAddr>(raw.listen.as_deref())? {
            match ip {
                IpAddr::V4(ip) => {
                    bind_v4.get_or_insert(ip);
                }
                IpAddr::V6(ip) => {
                    bind_v6.get_or_insert(ip);
                }
            }
        }
        let strategy = match raw.listen_strategy.as_deref().unwrap_or("ipv4_first") {
            "ipv4_first" => IpStrategy::V4First,
            "ipv6_first" => IpStrategy::V6First,
            _ => return Err(RouteError::InvalidOutbound),
        };
        // With a single explicit source family there is no cross-family fallback.
        let strategy = match (bind_v4, bind_v6) {
            (Some(_), None) => IpStrategy::V4First,
            (None, Some(_)) => IpStrategy::V6First,
            _ => strategy,
        };
        Ok(Self {
            redirect,
            bind_v4,
            bind_v6,
            strategy,
        })
    }

    fn materialize(&self, original: Endpoint) -> Result<Outbound, RouteError> {
        let target = match &self.redirect {
            None => original,
            Some(target) => Endpoint {
                host: target.host.clone(),
                port: if target.port == 0 {
                    original.port
                } else {
                    target.port
                },
            },
        };
        let incompatible = matches!(
            (&target.host, self.bind_v4, self.bind_v6),
            (Host::Ip(IpAddr::V4(_)), None, Some(_)) | (Host::Ip(IpAddr::V6(_)), Some(_), None)
        );
        if incompatible {
            return Err(RouteError::AddressFamilyMismatch);
        }
        Ok(Outbound {
            target,
            bind_v4: self.bind_v4,
            bind_v6: self.bind_v6,
            strategy: self.strategy,
        })
    }
}

fn parse_bind<T: std::str::FromStr>(value: Option<&str>) -> Result<Option<T>, RouteError> {
    match value {
        None | Some("") => Ok(None),
        Some(value) => value
            .parse()
            .map(Some)
            .map_err(|_| RouteError::InvalidAddress),
    }
}

fn parse_port(value: &str) -> Result<u16, RouteError> {
    if value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit()) {
        return Err(RouteError::InvalidPort);
    }
    match value.parse::<u16>() {
        Ok(port) if port != 0 => Ok(port),
        _ => Err(RouteError::InvalidPort),
    }
}

fn dns_name(value: &str) -> Result<String, RouteError> {
    let value = value.strip_suffix('.').unwrap_or(value);
    if value.is_empty() || value.len() > 253 || !value.is_ascii() {
        return Err(RouteError::InvalidAddress);
    }
    for label in value.split('.') {
        if label.is_empty()
            || label.len() > 63
            || label.starts_with('-')
            || label.ends_with('-')
            || !label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        {
            return Err(RouteError::InvalidAddress);
        }
    }
    Ok(value.to_ascii_lowercase())
}

// FNV-1a over the canonical IP octets or big-endian user id. This is a routing
// affinity function, not a security hash or a claim of identical soga hashing.
fn stable_hash(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf29ce484222325, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x100000001b3)
    })
}
