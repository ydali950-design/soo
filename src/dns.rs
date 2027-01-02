//! Ordered DNS rules and upstreams. Reload by replacing the complete resolver.
//! Cache lifetimes are fixed minutes; upstream DNS TTLs do not extend them.

use crate::geo::{GeoData, GeoSite};
use hickory_resolver::{
    TokioResolver,
    config::{
        ConnectionConfig, LookupIpStrategy, NameServerConfig, ResolveHosts, ResolverConfig,
        ServerOrderingStrategy,
    },
    net::runtime::TokioRuntimeProvider,
};
use regex::{Regex, RegexBuilder};
use serde::Deserialize;
use serde_yaml_ng::Value;
use std::{
    collections::HashMap,
    net::IpAddr,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::{sync::Mutex as AsyncMutex, time::timeout};

const MAX_CONFIG_BYTES: usize = 256 * 1024;
const MAX_GROUPS: usize = 256;
const MAX_UPSTREAMS: usize = 1024;
const MAX_GROUP_UPSTREAMS: usize = 32;
const MAX_RULES: usize = 4096;
const MAX_REGEXES: usize = 128;
const MAX_RULE_BYTES: usize = 2048;
const MAX_CACHE_ENTRIES: usize = 4096;
const MAX_ADDRESSES: usize = 128;
const QUERY_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq)]
pub enum DnsStrategy {
    #[default]
    #[serde(rename = "ipv4_first")]
    Ipv4First,
    #[serde(rename = "ipv6_first")]
    Ipv6First,
    #[serde(rename = "ipv4_only")]
    Ipv4Only,
    #[serde(rename = "ipv6_only")]
    Ipv6Only,
}

#[derive(Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DnsConfig {
    pub strategy: DnsStrategy,
    pub cache_time_minutes: u64,
    pub default_dns: Vec<String>,
}

impl Default for DnsConfig {
    fn default() -> Self {
        Self {
            strategy: DnsStrategy::Ipv4First,
            cache_time_minutes: 10,
            default_dns: Vec::new(),
        }
    }
}

/// Errors never include domain names, upstream addresses, or configuration text.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum DnsError {
    #[error("dns_invalid_config")]
    InvalidConfig,
    #[error("dns_capacity_exceeded")]
    CapacityExceeded,
    #[error("dns_invalid_address")]
    InvalidAddress,
    #[error("dns_invalid_rule")]
    InvalidRule,
    #[error("dns_invalid_strategy")]
    InvalidStrategy,
    #[error("dns_geosite_invalid")]
    GeositeInvalid,
    #[error("dns_invalid_name")]
    InvalidName,
    #[error("dns_resolution_failed")]
    ResolutionFailed,
}

pub struct DnsResolver {
    default: Group,
    rules: Vec<RuleGroup>,
    cache_time: Duration,
    cache: Mutex<HashMap<String, CachedAnswer>>,
}

struct CachedAnswer {
    addresses: Vec<IpAddr>,
    expires: Instant,
}

struct RuleGroup {
    rules: Vec<Rule>,
    group: Group,
}

struct Group {
    strategy: DnsStrategy,
    upstreams: Vec<Upstream>,
}

enum Rule {
    Any,
    Substring(String),
    Full(String),
    Domain(String),
    Regex(Regex),
    Geosite(Arc<GeoSite>),
}

struct Upstream {
    host: String,
    connections: Vec<ConnectionConfig>,
    resolver: AsyncMutex<Option<CachedResolver>>,
}

struct CachedResolver {
    resolver: TokioResolver,
    expires: Option<Instant>,
}

impl DnsResolver {
    /// Compile only: no file access, DNS queries, downloads, or background tasks.
    pub fn new(config: DnsConfig, yaml: Option<&str>, geo: Arc<GeoData>) -> Result<Self, DnsError> {
        let cache_time = Duration::from_secs(
            config
                .cache_time_minutes
                .checked_mul(60)
                .ok_or(DnsError::InvalidConfig)?,
        );
        if Instant::now().checked_add(cache_time).is_none() {
            return Err(DnsError::InvalidConfig);
        }
        let mut upstream_count = 0;
        let default = Group::new(config.strategy, &config.default_dns, &mut upstream_count)?;
        let mut rules = Vec::new();
        if let Some(yaml) = yaml {
            if yaml.len() > MAX_CONFIG_BYTES {
                return Err(DnsError::CapacityExceeded);
            }
            let value: Value =
                serde_yaml_ng::from_str(yaml).map_err(|_| DnsError::InvalidConfig)?;
            let mapping = match value {
                Value::Null => None,
                Value::Mapping(mapping) => Some(mapping),
                _ => return Err(DnsError::InvalidConfig),
            };
            let mut rule_count = 0;
            let mut regex_count = 0;
            if let Some(mapping) = mapping {
                if mapping.len() > MAX_GROUPS {
                    return Err(DnsError::CapacityExceeded);
                }
                for (key, value) in mapping {
                    let key = key.as_str().ok_or(DnsError::InvalidConfig)?;
                    let addresses = key.split(',').map(str::to_owned).collect::<Vec<_>>();
                    let (strategy, values) = rule_values(value, config.strategy)?;
                    let group = Group::new(strategy, &addresses, &mut upstream_count)?;
                    let mut compiled = Vec::new();
                    for value in values {
                        rule_count += 1;
                        if rule_count > MAX_RULES {
                            return Err(DnsError::CapacityExceeded);
                        }
                        let value = value.as_str().ok_or(DnsError::InvalidRule)?;
                        compiled.push(Rule::parse(value, &geo, &mut regex_count)?);
                    }
                    rules.push(RuleGroup {
                        rules: compiled,
                        group,
                    });
                }
            }
        }
        Ok(Self {
            default,
            rules,
            cache_time,
            cache: Mutex::new(HashMap::new()),
        })
    }

    /// Return DNS-family-filtered addresses, retaining DNS preference order.
    /// The caller remains responsible for user policy and private-IP filtering.
    pub async fn lookup(&self, name: &str) -> Result<Vec<IpAddr>, DnsError> {
        if let Ok(ip) = name.parse::<IpAddr>() {
            return Ok(vec![ip]);
        }
        let name = dns_name(name).map_err(|_| DnsError::InvalidName)?;
        if !self.cache_time.is_zero() {
            let mut cache = self.cache.lock().unwrap();
            if let Some(answer) = cache.get(&name)
                && answer.expires > Instant::now()
            {
                return Ok(answer.addresses.clone());
            }
            cache.remove(&name);
        }
        let addresses = if let Some(rule) = self
            .rules
            .iter()
            .find(|rule| rule.rules.iter().any(|r| r.matches(&name)))
        {
            // A matching rule is authoritative; failure never changes its resolver policy.
            rule.group.lookup(&name, self.cache_time).await?
        } else {
            match self.default.lookup(&name, self.cache_time).await {
                Ok(addresses) => addresses,
                Err(_) => system_lookup(&name, self.default.strategy).await?,
            }
        };
        if !self.cache_time.is_zero() {
            let now = Instant::now();
            let mut cache = self.cache.lock().unwrap();
            if cache.len() >= MAX_CACHE_ENTRIES {
                cache.retain(|_, value| value.expires > now);
                if cache.len() >= MAX_CACHE_ENTRIES
                    && let Some(oldest) = cache
                        .iter()
                        .min_by_key(|(_, value)| value.expires)
                        .map(|(key, _)| key.clone())
                {
                    cache.remove(&oldest);
                }
            }
            if let Some(expires) = now.checked_add(self.cache_time) {
                cache.insert(
                    name,
                    CachedAnswer {
                        addresses: addresses.clone(),
                        expires,
                    },
                );
            }
        }
        Ok(addresses)
    }
}

impl Group {
    fn new(
        strategy: DnsStrategy,
        addresses: &[String],
        upstream_count: &mut usize,
    ) -> Result<Self, DnsError> {
        *upstream_count += addresses.len();
        if addresses.len() > MAX_GROUP_UPSTREAMS || *upstream_count > MAX_UPSTREAMS {
            return Err(DnsError::CapacityExceeded);
        }
        Ok(Self {
            strategy,
            upstreams: addresses
                .iter()
                .map(|address| Upstream::parse(address))
                .collect::<Result<_, _>>()?,
        })
    }

    async fn lookup(&self, name: &str, cache_time: Duration) -> Result<Vec<IpAddr>, DnsError> {
        for upstream in &self.upstreams {
            if let Ok(Ok(addresses)) = timeout(
                QUERY_TIMEOUT,
                upstream.lookup(name, self.strategy, cache_time),
            )
            .await
            {
                return Ok(addresses);
            }
        }
        Err(DnsError::ResolutionFailed)
    }
}

impl Upstream {
    fn parse(address: &str) -> Result<Self, DnsError> {
        let address = address.trim();
        if address.is_empty()
            || address.len() > MAX_RULE_BYTES
            || address.chars().any(char::is_control)
        {
            return Err(DnsError::InvalidAddress);
        }
        let (scheme, rest) = address.split_once("://").unwrap_or(("", address));
        if !matches!(scheme, "" | "tcp" | "tcp-tls" | "https") {
            return Err(DnsError::InvalidAddress);
        }
        if scheme != "https" && rest.contains(['/', '?', '#']) {
            return Err(DnsError::InvalidAddress);
        }
        let uri = if scheme.is_empty() {
            // Bare IPv6 literals have no port; brackets are required with a port.
            if let Ok(ip) = rest.parse::<IpAddr>() {
                match ip {
                    IpAddr::V4(_) => format!("udp://{ip}"),
                    IpAddr::V6(_) => format!("udp://[{ip}]"),
                }
            } else {
                format!("udp://{rest}")
            }
        } else {
            address.to_owned()
        };
        let url = reqwest::Url::parse(&uri).map_err(|_| DnsError::InvalidAddress)?;
        if !url.username().is_empty() || url.password().is_some() || url.fragment().is_some() {
            return Err(DnsError::InvalidAddress);
        }
        let host = url.host_str().ok_or(DnsError::InvalidAddress)?;
        let host = host
            .strip_prefix('[')
            .and_then(|value| value.strip_suffix(']'))
            .unwrap_or(host);
        let host = match host.parse::<IpAddr>() {
            Ok(ip) => ip.to_string(),
            Err(_) => dns_name(host).map_err(|_| DnsError::InvalidAddress)?,
        };
        let mut connection = match scheme {
            "" => ConnectionConfig::udp(),
            "tcp" => ConnectionConfig::tcp(),
            "tcp-tls" => ConnectionConfig::tls(Arc::from(host.as_str())),
            "https" => {
                let path = match url.query() {
                    Some(query) => format!("{}?{query}", url.path()),
                    None => url.path().to_owned(),
                };
                ConnectionConfig::https(Arc::from(host.as_str()), Some(Arc::from(path)))
            }
            _ => return Err(DnsError::InvalidAddress),
        };
        if let Some(port) = url.port() {
            connection.port = port;
        }
        if connection.port == 0 {
            return Err(DnsError::InvalidAddress);
        }
        let mut connections = vec![connection];
        if scheme.is_empty() {
            // DNS truncation retries TCP on the same server and configured port.
            let mut tcp = ConnectionConfig::tcp();
            tcp.port = connections[0].port;
            connections.push(tcp);
        }
        Ok(Self {
            host,
            connections,
            resolver: AsyncMutex::new(None),
        })
    }

    async fn lookup(
        &self,
        name: &str,
        strategy: DnsStrategy,
        cache_time: Duration,
    ) -> Result<Vec<IpAddr>, DnsError> {
        let resolver = {
            let mut slot = self.resolver.lock().await;
            if let Some(cached) = slot.as_ref()
                && cached
                    .expires
                    .is_none_or(|expires| expires > Instant::now())
            {
                cached.resolver.clone()
            } else {
                let literal = self.host.parse::<IpAddr>().ok();
                let addresses = match literal {
                    Some(ip) => vec![ip],
                    None => system_lookup(&self.host, DnsStrategy::Ipv4First).await?,
                };
                let config = ResolverConfig::from_name_servers(
                    addresses
                        .into_iter()
                        .map(|ip| NameServerConfig::new(ip, true, self.connections.clone()))
                        .collect(),
                );
                let mut builder =
                    TokioResolver::builder_with_config(config, TokioRuntimeProvider::default());
                let options = builder.options_mut();
                options.cache_size = 0;
                options.timeout = QUERY_TIMEOUT;
                options.attempts = 1;
                options.num_concurrent_reqs = 1;
                options.server_ordering_strategy = ServerOrderingStrategy::UserProvidedOrder;
                options.use_hosts_file = ResolveHosts::Never;
                options.ip_strategy = match strategy {
                    DnsStrategy::Ipv4First => LookupIpStrategy::Ipv4AndIpv6,
                    DnsStrategy::Ipv6First => LookupIpStrategy::Ipv6AndIpv4,
                    DnsStrategy::Ipv4Only => LookupIpStrategy::Ipv4Only,
                    DnsStrategy::Ipv6Only => LookupIpStrategy::Ipv6Only,
                };
                let resolver = builder.build().map_err(|_| DnsError::ResolutionFailed)?;
                *slot = Some(CachedResolver {
                    resolver: resolver.clone(),
                    expires: literal.is_none().then(|| {
                        let now = Instant::now();
                        now.checked_add(cache_time).unwrap_or(now)
                    }),
                });
                resolver
            }
        };
        let answer = resolver
            .lookup_ip(format!("{name}."))
            .await
            .map_err(|_| DnsError::ResolutionFailed)?;
        ordered_addresses(answer.iter(), strategy)
    }
}

async fn system_lookup(name: &str, strategy: DnsStrategy) -> Result<Vec<IpAddr>, DnsError> {
    let addresses = timeout(QUERY_TIMEOUT, tokio::net::lookup_host((name, 0)))
        .await
        .map_err(|_| DnsError::ResolutionFailed)?
        .map_err(|_| DnsError::ResolutionFailed)?;
    ordered_addresses(addresses.map(|address| address.ip()), strategy)
}

fn ordered_addresses(
    addresses: impl IntoIterator<Item = IpAddr>,
    strategy: DnsStrategy,
) -> Result<Vec<IpAddr>, DnsError> {
    let mut ordered = Vec::new();
    for address in addresses {
        if (strategy == DnsStrategy::Ipv4Only && address.is_ipv6())
            || (strategy == DnsStrategy::Ipv6Only && address.is_ipv4())
        {
            continue;
        }
        if !ordered.contains(&address) {
            ordered.push(address);
            if ordered.len() == MAX_ADDRESSES {
                break;
            }
        }
    }
    ordered.sort_by_key(|ip| match strategy {
        DnsStrategy::Ipv6First => ip.is_ipv4(),
        _ => ip.is_ipv6(),
    });
    if ordered.is_empty() {
        Err(DnsError::ResolutionFailed)
    } else {
        Ok(ordered)
    }
}

fn rule_values(
    value: Value,
    legacy_strategy: DnsStrategy,
) -> Result<(DnsStrategy, Vec<Value>), DnsError> {
    match value {
        Value::Null => Ok((legacy_strategy, Vec::new())),
        Value::Sequence(rules) => Ok((legacy_strategy, rules)),
        Value::Mapping(mapping) => {
            let mut strategy = DnsStrategy::Ipv4First;
            let mut rules = None;
            for (key, value) in mapping {
                match key.as_str() {
                    Some("strategy") => {
                        strategy = match value.as_str() {
                            Some("ipv4_first") => DnsStrategy::Ipv4First,
                            Some("ipv6_first") => DnsStrategy::Ipv6First,
                            Some("ipv4_only") => DnsStrategy::Ipv4Only,
                            Some("ipv6_only") => DnsStrategy::Ipv6Only,
                            _ => return Err(DnsError::InvalidStrategy),
                        };
                    }
                    Some("rules") => {
                        rules = Some(match value {
                            Value::Sequence(rules) => rules,
                            _ => return Err(DnsError::InvalidConfig),
                        });
                    }
                    _ => return Err(DnsError::InvalidConfig),
                }
            }
            Ok((strategy, rules.ok_or(DnsError::InvalidConfig)?))
        }
        _ => Err(DnsError::InvalidConfig),
    }
}

impl Rule {
    fn parse(value: &str, geo: &GeoData, regex_count: &mut usize) -> Result<Self, DnsError> {
        if value.is_empty()
            || value.len() > MAX_RULE_BYTES
            || !value.is_ascii()
            || value.chars().any(char::is_control)
        {
            return Err(DnsError::InvalidRule);
        }
        if value == "*" {
            return Ok(Self::Any);
        }
        let Some((kind, payload)) = value.split_once(':') else {
            if value.chars().any(char::is_whitespace) {
                return Err(DnsError::InvalidRule);
            }
            return Ok(Self::Substring(value.to_ascii_lowercase()));
        };
        match kind {
            "full" => Ok(Self::Full(dns_name(payload)?)),
            "domain" => Ok(Self::Domain(dns_name(payload)?)),
            "regexp" => {
                *regex_count += 1;
                if *regex_count > MAX_REGEXES {
                    return Err(DnsError::CapacityExceeded);
                }
                if payload.is_empty() {
                    return Err(DnsError::InvalidRule);
                }
                Ok(Self::Regex(
                    RegexBuilder::new(payload)
                        .case_insensitive(true)
                        .size_limit(256 * 1024)
                        .dfa_size_limit(64 * 1024)
                        .nest_limit(32)
                        .build()
                        .map_err(|_| DnsError::InvalidRule)?,
                ))
            }
            "geosite" => Ok(Self::Geosite(
                geo.geosite(payload).map_err(|_| DnsError::GeositeInvalid)?,
            )),
            _ => Err(DnsError::InvalidRule),
        }
    }

    fn matches(&self, name: &str) -> bool {
        match self {
            Self::Any => true,
            Self::Substring(value) => name.contains(value),
            Self::Full(value) => name == value,
            Self::Domain(value) => {
                name == value
                    || name
                        .strip_suffix(value.as_str())
                        .is_some_and(|prefix| prefix.ends_with('.'))
            }
            Self::Regex(regex) => regex.is_match(name),
            Self::Geosite(site) => site.matches(name),
        }
    }
}

fn dns_name(value: &str) -> Result<String, DnsError> {
    if !crate::protocol::valid_domain(value) {
        return Err(DnsError::InvalidRule);
    }
    Ok(value
        .strip_suffix('.')
        .unwrap_or(value)
        .to_ascii_lowercase())
}
