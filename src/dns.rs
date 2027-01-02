//! Ordered DNS rules and upstreams. Reload by replacing the complete resolver.
//! Cache lifetimes are fixed minutes; upstream DNS TTLs do not extend them.

use crate::geo::{GeoData, GeoSite};
use hickory_resolver::{
    ConnectionProvider, PoolContext, Resolver,
    config::{
        ConnectionConfig, NameServerConfig, ProtocolConfig, ResolveHosts, ResolverConfig,
        ServerOrderingStrategy,
    },
    net::{
        NetError,
        runtime::{RuntimeProvider, Spawn, TokioRuntimeProvider},
        tls::tls_client_connect_with_bind_addr,
        xfer::{DnsExchange, DnsHandle, DnsMultiplexer, DnsResponseStream, FirstAnswer},
    },
    proto::{
        op::{DnsRequest, DnsRequestOptions, DnsResponse},
        rr::{DNSClass, Name, RData, Record, RecordType},
    },
};
use regex::{Regex, RegexBuilder};
use reqwest::{
    Client, Url,
    header::{ACCEPT, CONTENT_TYPE},
};
use serde::Deserialize;
use serde_yaml_ng::Value;
use std::{
    collections::HashMap,
    net::{IpAddr, SocketAddr},
    pin::Pin,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::{
    sync::Mutex as AsyncMutex,
    time::{Instant as Deadline, timeout, timeout_at},
};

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
    resolver: Resolver<DnsProvider>,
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
        self.lookup_with_budget(name, Duration::from_secs(10)).await
    }

    /// The budget includes dialing. Reserve a quarter (at most three seconds)
    /// for the caller to connect or send after a usable answer arrives.
    pub async fn lookup_with_budget(
        &self,
        name: &str,
        total: Duration,
    ) -> Result<Vec<IpAddr>, DnsError> {
        let started = Deadline::now();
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
        let budget = total - (total / 4).min(Duration::from_secs(3));
        let deadline = started + budget.min(QUERY_TIMEOUT * (MAX_GROUP_UPSTREAMS as u32 + 1));
        let addresses = if let Some(rule) = self
            .rules
            .iter()
            .find(|rule| rule.rules.iter().any(|r| r.matches(&name)))
        {
            // A matching rule is authoritative; failure never changes its resolver policy.
            rule.group
                .lookup(&name, self.cache_time, deadline, false)
                .await?
        } else {
            self.default
                .lookup(&name, self.cache_time, deadline, true)
                .await?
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

    async fn lookup(
        &self,
        name: &str,
        cache_time: Duration,
        deadline: Deadline,
        fallback: bool,
    ) -> Result<Vec<IpAddr>, DnsError> {
        // Keep time for every configured backup, including the system resolver
        // for the default group. Fast failures leave their unused time available.
        for (index, upstream) in self.upstreams.iter().enumerate() {
            let now = Deadline::now();
            let count = self.upstreams.len() - index + usize::from(fallback);
            let slice = (deadline.saturating_duration_since(now) / count as u32).min(QUERY_TIMEOUT);
            if slice.is_zero() {
                break;
            }
            if let Ok(addresses) = upstream
                .lookup(name, self.strategy, cache_time, now + slice)
                .await
            {
                return Ok(addresses);
            }
        }
        if fallback && deadline > Deadline::now() {
            return timeout_at(deadline, system_lookup(name, self.strategy))
                .await
                .map_err(|_| DnsError::ResolutionFailed)?;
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

    async fn prepare(&self, cache_time: Duration) -> Result<Resolver<DnsProvider>, DnsError> {
        let mut slot = self.resolver.lock().await;
        if let Some(cached) = slot.as_ref()
            && cached
                .expires
                .is_none_or(|expires| expires > Instant::now())
        {
            return Ok(cached.resolver.clone());
        }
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
        let mut builder = Resolver::builder_with_config(config, DnsProvider::default());
        let options = builder.options_mut();
        options.cache_size = 0;
        options.timeout = QUERY_TIMEOUT;
        options.attempts = 1;
        options.num_concurrent_reqs = 1;
        options.server_ordering_strategy = ServerOrderingStrategy::UserProvidedOrder;
        options.use_hosts_file = ResolveHosts::Never;
        options.preserve_intermediates = true;
        let resolver = builder.build().map_err(|_| DnsError::ResolutionFailed)?;
        *slot = Some(CachedResolver {
            resolver: resolver.clone(),
            expires: literal.is_none().then(|| {
                let now = Instant::now();
                now.checked_add(cache_time).unwrap_or(now)
            }),
        });
        Ok(resolver)
    }

    async fn lookup(
        &self,
        name: &str,
        strategy: DnsStrategy,
        cache_time: Duration,
        deadline: Deadline,
    ) -> Result<Vec<IpAddr>, DnsError> {
        let resolver = timeout_at(deadline, self.prepare(cache_time))
            .await
            .map_err(|_| DnsError::ResolutionFailed)??;
        if Deadline::now() >= deadline {
            return Err(DnsError::ResolutionFailed);
        }
        let name = Name::from_ascii(format!("{name}.")).map_err(|_| DnsError::InvalidName)?;
        // Time each family independently. Timing out the entire join loses an
        // already completed lookup when its sibling never replies.
        let family = async |ty| {
            let answer = timeout_at(deadline, resolver.lookup(name.clone(), ty))
                .await
                .ok()?
                .ok()?;
            Some((ty, answer))
        };
        let (first, second) = match strategy {
            DnsStrategy::Ipv4Only => (family(RecordType::A).await, None),
            DnsStrategy::Ipv6Only => (family(RecordType::AAAA).await, None),
            DnsStrategy::Ipv4First => tokio::join!(family(RecordType::A), family(RecordType::AAAA)),
            DnsStrategy::Ipv6First => tokio::join!(family(RecordType::AAAA), family(RecordType::A)),
        };
        ordered_addresses(
            first
                .iter()
                .chain(&second)
                .flat_map(|(ty, answer)| matching_addresses(&name, *ty, answer.answers())),
            strategy,
        )
    }
}

/// Hickory can return the entire ANSWER section once any record matches.
/// Only deliver addresses of the requested class and family at the end of
/// the chain rooted at this question, including chains spanning messages.
fn matching_addresses<'a>(
    name: &'a Name,
    ty: RecordType,
    records: &'a [Record],
) -> impl Iterator<Item = IpAddr> + 'a {
    let owner = canonical_owner(name, records);
    records.iter().filter_map(move |record| {
        if record.dns_class == DNSClass::IN
            && record.record_type() == ty
            && Some(&record.name) == owner
        {
            record.data.ip_addr()
        } else {
            None
        }
    })
}

fn canonical_owner<'a>(mut name: &'a Name, records: &'a [Record]) -> Option<&'a Name> {
    for _ in 0..=DnsRequestOptions::default().max_request_depth {
        let mut aliases = records.iter().filter_map(|record| match &record.data {
            RData::CNAME(alias) if record.dns_class == DNSClass::IN && &record.name == name => {
                Some(&alias.0)
            }
            _ => None,
        });
        let Some(target) = aliases.next() else {
            return Some(name);
        };
        if aliases.any(|alias| alias != target) {
            return None;
        }
        name = target;
    }
    // A loop or an excessively long chain must not yield an address.
    None
}

/// Keep Hickory's DNS lookups, name-server selection and response processing.
/// Override only the encrypted transports: its stock DoT exchange disables SNI
/// and its DoH connector uses the same string for TLS name and HTTP authority.
#[derive(Clone, Default)]
struct DnsProvider(TokioRuntimeProvider);

#[derive(Clone)]
enum Connection {
    Exchange(DnsExchange<TokioRuntimeProvider>),
    Https(Client, Url),
}

impl ConnectionProvider for DnsProvider {
    type Conn = Connection;
    type FutureConn = Pin<Box<dyn Future<Output = Result<Connection, NetError>> + Send>>;
    type RuntimeProvider = TokioRuntimeProvider;

    fn runtime_provider(&self) -> &Self::RuntimeProvider {
        &self.0
    }

    fn new_connection(
        &self,
        ip: IpAddr,
        config: &ConnectionConfig,
        cx: &PoolContext,
    ) -> Result<Self::FutureConn, NetError> {
        let address = SocketAddr::new(ip, config.port);
        match &config.protocol {
            ProtocolConfig::Tls { server_name } => {
                let name = rustls::pki_types::ServerName::try_from(server_name.to_string())
                    .map_err(|_| NetError::Message("dns_invalid_tls_name"))?;
                let mut tls = cx.tls.clone();
                tls.enable_sni = true;
                let (connect, sender) = tls_client_connect_with_bind_addr(
                    address,
                    config.bind_addr,
                    name,
                    Arc::new(tls),
                    self.0.clone(),
                );
                let mut handle = self.0.create_handle();
                let duration = cx.options.timeout;
                let max_requests = cx.options.max_active_requests;
                Ok(Box::pin(async move {
                    let stream = timeout(duration, connect)
                        .await
                        .map_err(|_| NetError::Timeout)??;
                    let mux = DnsMultiplexer::new(stream, sender)
                        .with_timeout(duration)
                        .with_max_active_requests(max_requests);
                    let (exchange, background) = DnsExchange::from_stream(mux);
                    handle.spawn_bg(background);
                    Ok(Connection::Exchange(exchange))
                }))
            }
            ProtocolConfig::Https { server_name, path } => {
                let authority = match server_name.parse::<IpAddr>() {
                    Ok(IpAddr::V6(ip)) => format!("[{ip}]"),
                    _ => server_name.to_string(),
                };
                let url = Url::parse(&format!("https://{authority}:{}{path}", config.port))
                    .map_err(|_| NetError::Message("dns_invalid_doh_url"))?;
                // Pin this connection to the address selected during bootstrap.
                // The URL retains the original TLS identity, port and query.
                let mut tls = cx.tls.clone();
                tls.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
                let client = Client::builder()
                    .use_preconfigured_tls(tls)
                    .no_proxy()
                    .redirect(reqwest::redirect::Policy::none())
                    .resolve(server_name, address)
                    .timeout(cx.options.timeout)
                    .build()
                    .map_err(|_| NetError::Message("dns_doh_client_failed"))?;
                Ok(Box::pin(async move { Ok(Connection::Https(client, url)) }))
            }
            _ => {
                let connect = self.0.new_connection(ip, config, cx)?;
                Ok(Box::pin(
                    async move { connect.await.map(Connection::Exchange) },
                ))
            }
        }
    }
}

impl DnsHandle for Connection {
    type Runtime = TokioRuntimeProvider;
    type Response = DnsResponseStream;

    fn send(&self, request: DnsRequest) -> Self::Response {
        match self {
            Self::Exchange(exchange) => {
                let op = request.metadata.op_code;
                let questions = request.queries.clone();
                let response = exchange.send(request).first_answer();
                Box::pin(async move {
                    let answer = response.await?;
                    if answer.metadata.op_code != op || answer.queries != questions {
                        return Err(NetError::Message("dns_response_mismatch"));
                    }
                    Ok(answer)
                })
                .into()
            }
            Self::Https(client, url) => {
                Box::pin(doh_query(client.clone(), url.clone(), request)).into()
            }
        }
    }
}

async fn doh_query(
    client: Client,
    url: Url,
    mut request: DnsRequest,
) -> Result<DnsResponse, NetError> {
    const MIME: &str = "application/dns-message";
    const INVALID: NetError = NetError::Message("dns_doh_invalid_response");
    request.metadata.id = 0;
    let mut response = client
        .post(url)
        .header(ACCEPT, MIME)
        .header(CONTENT_TYPE, MIME)
        .body(request.to_vec()?)
        .send()
        .await
        .map_err(|_| NetError::Message("dns_doh_request_failed"))?;
    let content_type = response
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next());
    if response.status() != reqwest::StatusCode::OK
        || !content_type.is_some_and(|ty| ty.trim().eq_ignore_ascii_case(MIME))
        || response
            .content_length()
            .is_some_and(|size| size > u64::from(u16::MAX))
    {
        return Err(INVALID);
    }
    let mut payload = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| INVALID)? {
        if chunk.len() > usize::from(u16::MAX) - payload.len() {
            return Err(INVALID);
        }
        payload.extend_from_slice(&chunk);
    }
    let answer = DnsResponse::from_buffer(payload)?;
    if answer.metadata.id != request.metadata.id
        || answer.metadata.op_code != request.metadata.op_code
        || answer.metadata.truncation
        || answer.queries != request.queries
    {
        return Err(INVALID);
    }
    Ok(answer)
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

#[cfg(test)]
mod tests {
    use super::*;
    use hickory_resolver::{
        TlsConfig,
        proto::{
            op::{Message, Query},
            rr::rdata::{A, AAAA, CNAME},
        },
    };
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
    };

    #[test]
    fn delivery_rejects_wrong_class_family_and_ambiguous_aliases() {
        let name = Name::from_ascii("query.example.test.").unwrap();
        let mid = Name::from_ascii("mid.example.test.").unwrap();
        let target = Name::from_ascii("owner.example.test.").unwrap();
        let alias = |from: &Name, to: &Name| {
            Record::from_rdata(from.clone(), 1, RData::CNAME(CNAME(to.clone())))
        };
        let addr = |owner: &Name, last| {
            Record::from_rdata(owner.clone(), 1, RData::A(A::new(192, 0, 2, last)))
        };
        let mut other_class = addr(&target, 1);
        other_class.dns_class = DNSClass::CH;
        let mut other_alias = alias(&name, &target);
        other_alias.dns_class = DNSClass::CH;
        let mut records = vec![
            other_class,
            other_alias,
            addr(&name, 2),
            addr(&mid, 3),
            Record::from_rdata(
                target.clone(),
                1,
                RData::AAAA(AAAA(std::net::Ipv6Addr::LOCALHOST)),
            ),
            addr(&target, 4),
            alias(&mid, &target),
            alias(&name, &mid),
        ];
        let addresses = |records: &[Record]| {
            matching_addresses(&name, RecordType::A, records).collect::<Vec<_>>()
        };
        assert_eq!(addresses(&records), vec![IpAddr::from([192, 0, 2, 4])]);
        records.push(alias(&name, &target));
        assert!(addresses(&records).is_empty());
        records.pop();
        records.push(alias(&target, &name));
        assert!(addresses(&records).is_empty());
    }

    #[tokio::test]
    async fn upstream_initialization_lock_consumes_the_same_lookup_budget() {
        let resolver = DnsResolver::new(
            DnsConfig::default(),
            Some("'localhost': ['*']"),
            Arc::new(GeoData::default()),
        )
        .unwrap();
        let _guard = resolver.rules[0].group.upstreams[0].resolver.lock().await;
        let result = timeout(
            Duration::from_millis(950),
            resolver.lookup_with_budget("blocked.example.test", Duration::from_secs(1)),
        )
        .await
        .unwrap();
        assert_eq!(result, Err(DnsError::ResolutionFailed));
    }

    #[tokio::test]
    async fn doh_ipv6_authority_is_bracketed_and_retains_port_path_and_query() {
        let uri = "https://[2001:db8::53]:4443/custom-query?test=1";
        let upstream = Upstream::parse(uri).unwrap();
        let cx = PoolContext::new(Default::default(), TlsConfig::new().unwrap());
        let connection = DnsProvider::default()
            .new_connection(
                upstream.host.parse().unwrap(),
                &upstream.connections[0],
                &cx,
            )
            .unwrap()
            .await
            .unwrap();
        let Connection::Https(client, url) = connection else {
            panic!("expected HTTPS")
        };
        let request = client.post(url).build().unwrap();
        assert_eq!(request.url().as_str(), uri);
    }

    #[tokio::test]
    async fn encrypted_transports_verify_the_host_and_use_it_for_sni() {
        const HOST: &str = "resolver.example.test";
        let cert =
            rcgen::generate_simple_self_signed(vec![HOST.to_owned(), "::1".to_owned()]).unwrap();
        let key = rustls::pki_types::PrivatePkcs8KeyDer::from(cert.signing_key.serialize_der());
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let server = rustls::ServerConfig::builder_with_provider(provider.clone())
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![cert.cert.der().clone()], key.into())
            .unwrap();
        let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(server));
        let mut roots = rustls::RootCertStore::empty();
        roots.add(cert.cert.der().clone()).unwrap();
        let mut cx = PoolContext::new(Default::default(), TlsConfig::new().unwrap());
        cx.tls = rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_root_certificates(roots)
            .with_no_client_auth();
        for (scheme, bind, wrong_question) in [
            ("tcp-tls", "127.0.0.1:0", false),
            ("tcp-tls", "127.0.0.1:0", true),
            ("https", "127.0.0.1:0", false),
            ("https", "[::1]:0", false),
            ("https", "127.0.0.1:0", true),
        ] {
            let https = scheme == "https";
            let listener = TcpListener::bind(bind).await.unwrap();
            let addr = listener.local_addr().unwrap();
            let authority = if addr.is_ipv6() {
                addr.to_string()
            } else {
                format!("{HOST}:{}", addr.port())
            };
            let path = if https { "/custom-path?test=1" } else { "" };
            let uri = format!("{scheme}://{authority}{path}");
            let upstream = Upstream::parse(&uri).unwrap();
            let serve = async {
                let (stream, _) = listener.accept().await.unwrap();
                let mut stream = acceptor.accept(stream).await.unwrap();
                // DNS hosts send SNI. A literal IP uses its certificate IP SAN
                // without sending an invalid bracketed host or port as SNI.
                assert_eq!(
                    stream.get_ref().1.server_name(),
                    addr.is_ipv4().then_some(HOST)
                );
                let size = if https {
                    let mut headers = Vec::new();
                    while !headers.ends_with(b"\r\n\r\n") {
                        assert!(headers.len() < 8192);
                        headers.push(stream.read_u8().await.unwrap());
                    }
                    let headers = String::from_utf8(headers).unwrap().to_ascii_lowercase();
                    assert!(headers.starts_with("post /custom-path?test=1 http/1.1\r\n"));
                    assert!(headers.contains(&format!("\r\nhost: {authority}\r\n")));
                    assert!(headers.contains("\r\ncontent-type: application/dns-message\r\n"));
                    headers
                        .lines()
                        .find_map(|line| line.strip_prefix("content-length: "))
                        .unwrap()
                        .parse::<u16>()
                        .unwrap()
                } else {
                    stream.read_u16().await.unwrap()
                };
                let mut body = vec![0; usize::from(size)];
                stream.read_exact(&mut body).await.unwrap();
                let request = Message::from_vec(&body).unwrap();
                let mut reply = Message::response(request.metadata.id, request.metadata.op_code);
                let owner = request.queries[0].name().clone();
                reply.add_query(if wrong_question {
                    Query::query(owner.clone(), RecordType::AAAA)
                } else {
                    request.queries[0].clone()
                });
                reply.add_answer(Record::from_rdata(
                    owner,
                    1,
                    RData::A(A::new(192, 0, 2, 53)),
                ));
                let bytes = reply.to_vec().unwrap();
                if https {
                    assert_eq!(request.metadata.id, 0);
                    let head = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/dns-message\r\nContent-Length: {}\r\n\r\n",
                        bytes.len()
                    );
                    stream.write_all(head.as_bytes()).await.unwrap();
                } else {
                    stream.write_u16(bytes.len() as u16).await.unwrap();
                }
                stream.write_all(&bytes).await.unwrap();
                stream.flush().await.unwrap();
            };
            let query = async {
                let connection = DnsProvider::default()
                    .new_connection(addr.ip(), &upstream.connections[0], &cx)
                    .unwrap()
                    .await
                    .unwrap();
                let query = Query::query(
                    Name::from_ascii("host.example.test.").unwrap(),
                    RecordType::A,
                );
                let result = connection
                    .lookup(query, Default::default())
                    .first_answer()
                    .await;
                if wrong_question {
                    let expected = if https {
                        "dns_doh_invalid_response"
                    } else {
                        "dns_response_mismatch"
                    };
                    assert!(matches!(result, Err(NetError::Message(reason)) if reason == expected));
                } else {
                    assert_eq!(
                        result.unwrap().answers[0].data.ip_addr(),
                        Some(IpAddr::from([192, 0, 2, 53]))
                    );
                }
            };
            timeout(QUERY_TIMEOUT, async { tokio::join!(serve, query) })
                .await
                .unwrap();
        }
    }
}
