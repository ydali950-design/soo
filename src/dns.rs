//! Ordered DNS rules and upstreams. Reload by replacing the complete resolver.
//! Cache lifetimes are fixed minutes; upstream DNS TTLs do not extend them.

use crate::geo::{GeoData, GeoSite};
use hickory_resolver::{
    ConnectionProvider, Hosts, PoolContext, Resolver,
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
        op::{DnsRequest, DnsRequestOptions, DnsResponse, Query},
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
    sync::{Mutex as AsyncMutex, OnceCell},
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
const DEFAULT_CACHE_MINUTES: u64 = 10;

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
    /// Zero and an omitted value both select the ten-minute default.
    pub cache_time_minutes: u64,
    pub default_dns: Vec<String>,
}

impl Default for DnsConfig {
    fn default() -> Self {
        Self {
            strategy: DnsStrategy::Ipv4First,
            cache_time_minutes: DEFAULT_CACHE_MINUTES,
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
    system: SystemResolver,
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
        let minutes = match config.cache_time_minutes {
            0 => DEFAULT_CACHE_MINUTES,
            value => value,
        };
        let cache_time =
            Duration::from_secs(minutes.checked_mul(60).ok_or(DnsError::InvalidConfig)?);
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
            system: SystemResolver::default(),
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
        if let Some(addresses) = self.cached_addresses(&name, Instant::now()) {
            return Ok(addresses);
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
                .lookup(&name, self.cache_time, deadline, false, &self.system)
                .await?
        } else {
            self.default
                .lookup(&name, self.cache_time, deadline, true, &self.system)
                .await?
        };
        let now = Instant::now();
        if let Some(expires) = now.checked_add(self.cache_time) {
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
            cache.insert(
                name,
                CachedAnswer {
                    addresses: addresses.clone(),
                    expires,
                },
            );
        }
        Ok(addresses)
    }

    fn cached_addresses(&self, name: &str, now: Instant) -> Option<Vec<IpAddr>> {
        let mut cache = self.cache.lock().unwrap();
        let answer = cache.get(name)?;
        if now < answer.expires {
            return Some(answer.addresses.clone());
        }
        cache.remove(name);
        None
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
        system: &SystemResolver,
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
                .lookup(name, self.strategy, cache_time, now + slice, system)
                .await
            {
                return Ok(addresses);
            }
        }
        if fallback && deadline > Deadline::now() {
            return system.lookup(name, self.strategy, deadline).await;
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

    async fn prepare(
        &self,
        cache_time: Duration,
        deadline: Deadline,
        system: &SystemResolver,
    ) -> Result<Resolver<DnsProvider>, DnsError> {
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
            None => {
                // Leave time for the actual upstream request if one family
                // of the bootstrap lookup does not reply.
                let now = Deadline::now();
                let bootstrap = now + deadline.saturating_duration_since(now) / 2;
                system
                    .lookup(&self.host, DnsStrategy::Ipv4First, bootstrap)
                    .await?
            }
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
        system: &SystemResolver,
    ) -> Result<Vec<IpAddr>, DnsError> {
        let resolver = timeout_at(deadline, self.prepare(cache_time, deadline, system))
            .await
            .map_err(|_| DnsError::ResolutionFailed)??;
        let name = Name::from_ascii(format!("{name}.")).map_err(|_| DnsError::InvalidName)?;
        lookup_families(&resolver, name, strategy, deadline).await
    }
}

/// Snapshot hosts and resolver configuration lazily per generation on the
/// blocking pool. Network lookups use async DNS, without invoking libc NSS.
#[derive(Default)]
struct SystemResolver {
    snapshot: OnceCell<SystemSnapshot>,
}

struct SystemSnapshot {
    hosts: Hosts,
    resolver: Option<Resolver<DnsProvider>>,
}

impl SystemSnapshot {
    fn load() -> Self {
        // Never substitute public resolvers if the system has no nameservers.
        // Keep hosts usable even without a valid resolv.conf.
        let hosts = Hosts::from_system().unwrap_or_default();
        let resolver = Resolver::builder(DnsProvider::default())
            .ok()
            .and_then(|mut builder| {
                let options = builder.options_mut();
                options.use_hosts_file = ResolveHosts::Never;
                options.cache_size = 0;
                options.preserve_intermediates = true;
                builder.build().ok()
            });
        Self { hosts, resolver }
    }
}

impl SystemResolver {
    async fn lookup(
        &self,
        name: &str,
        strategy: DnsStrategy,
        deadline: Deadline,
    ) -> Result<Vec<IpAddr>, DnsError> {
        let now = Deadline::now();
        if now >= deadline {
            return Err(DnsError::ResolutionFailed);
        }
        let deadline = deadline.min(now + QUERY_TIMEOUT);
        let snapshot = timeout_at(
            deadline,
            self.snapshot
                .get_or_try_init(|| tokio::task::spawn_blocking(SystemSnapshot::load)),
        )
        .await
        .map_err(|_| DnsError::ResolutionFailed)?
        .map_err(|_| DnsError::ResolutionFailed)?;
        let name = Name::from_ascii(name).map_err(|_| DnsError::InvalidName)?;
        // An exact hosts entry is authoritative, even if it only has one
        // address family. Do not leak the missing family to a DNS server.
        let types = match strategy {
            DnsStrategy::Ipv6First | DnsStrategy::Ipv6Only => [RecordType::AAAA, RecordType::A],
            _ => [RecordType::A, RecordType::AAAA],
        };
        let entries = types.map(|ty| {
            snapshot
                .hosts
                .lookup_static_host(&Query::query(name.clone(), ty))
        });
        if entries.iter().any(Option::is_some) {
            return ordered_addresses(
                entries
                    .iter()
                    .flatten()
                    .flat_map(|answer| answer.answers())
                    .filter_map(|record| record.data.ip_addr()),
                strategy,
            );
        }
        let resolver = snapshot
            .resolver
            .as_ref()
            .ok_or(DnsError::ResolutionFailed)?;
        lookup_families(resolver, name, strategy, deadline).await
    }
}

async fn lookup_families(
    resolver: &Resolver<DnsProvider>,
    name: Name,
    strategy: DnsStrategy,
    deadline: Deadline,
) -> Result<Vec<IpAddr>, DnsError> {
    if Deadline::now() >= deadline {
        return Err(DnsError::ResolutionFailed);
    }
    // Time each family independently. Timing out the entire join loses an
    // already completed lookup when its sibling never replies.
    let family = async |ty| {
        let answer = timeout_at(deadline, resolver.lookup(name.clone(), ty))
            .await
            .ok()?
            .ok()?;
        // Configured upstreams take an absolute name. For relative
        // system lookups Hickory may apply a resolv.conf search suffix.
        let owner = if name.is_fqdn() {
            name.clone()
        } else {
            answer.message().queries.first()?.name().clone()
        };
        Some((ty, owner, answer))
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
            .flat_map(|(ty, owner, answer)| matching_addresses(owner, *ty, answer.answers())),
        strategy,
    )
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
            op::Message,
            rr::rdata::{A, AAAA, CNAME},
        },
    };
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::{TcpListener, UdpSocket},
    };

    #[test]
    fn zero_and_default_cache_expire_at_ten_minutes_without_sliding_on_hits() {
        let name = "boundary.example.test";
        for config in [
            DnsConfig::default(),
            DnsConfig {
                cache_time_minutes: 0,
                ..DnsConfig::default()
            },
        ] {
            let resolver = DnsResolver::new(config, None, Arc::new(GeoData::default())).unwrap();
            let start = Instant::now();
            let addresses = vec![IpAddr::from([192, 0, 2, 47])];
            resolver.cache.lock().unwrap().insert(
                name.to_owned(),
                CachedAnswer {
                    expires: start + resolver.cache_time,
                    addresses: addresses.clone(),
                },
            );
            assert_eq!(
                resolver.cached_addresses(name, start + Duration::from_millis(599_999)),
                Some(addresses)
            );
            assert_eq!(
                resolver.cached_addresses(name, start + Duration::from_secs(600)),
                None
            );
            assert!(resolver.cache.lock().unwrap().is_empty());
        }
    }

    #[tokio::test]
    async fn system_hosts_work_without_nameservers_and_keep_the_requested_family() {
        let mut hosts = Hosts::default();
        hosts
            .read_hosts_conf(
                &b"192.0.2.31 local.example.test v4.example.test\n2001:db8::1 local.example.test\n"
                    [..],
            )
            .unwrap();
        let system = SystemResolver {
            snapshot: OnceCell::new_with(Some(SystemSnapshot {
                hosts,
                resolver: None,
            })),
        };
        let deadline = Deadline::now() + QUERY_TIMEOUT;
        assert_eq!(
            system
                .lookup("local.example.test", DnsStrategy::Ipv6First, deadline)
                .await
                .unwrap(),
            vec![
                "2001:db8::1".parse::<IpAddr>().unwrap(),
                IpAddr::from([192, 0, 2, 31])
            ]
        );
        for name in ["v4.example.test", "absent.example.test"] {
            assert_eq!(
                system.lookup(name, DnsStrategy::Ipv6Only, deadline).await,
                Err(DnsError::ResolutionFailed)
            );
        }
    }

    fn inject_system_dns(resolver: &DnsResolver, socket: &UdpSocket) {
        let addr = socket.local_addr().unwrap();
        let mut udp = ConnectionConfig::udp();
        udp.port = addr.port();
        let config = ResolverConfig::from_parts(
            None,
            vec![Name::from_ascii("example.test.").unwrap()],
            vec![NameServerConfig::new(addr.ip(), true, vec![udp])],
        );
        let mut builder = Resolver::builder_with_config(config, DnsProvider::default());
        let opts = builder.options_mut();
        opts.attempts = 1;
        opts.ndots = 1;
        opts.use_hosts_file = ResolveHosts::Never;
        assert!(
            resolver
                .system
                .snapshot
                .set(SystemSnapshot {
                    hosts: Hosts::default(),
                    resolver: Some(builder.build().unwrap()),
                })
                .is_ok()
        );
    }

    async fn answer_v4_only(socket: &UdpSocket, expected: &str, ip: A, dual: bool) {
        let mut buffer = [0; 4096];
        let mut types = vec![RecordType::A];
        if dual {
            types.push(RecordType::AAAA);
        }
        while !types.is_empty() {
            let (len, peer) = socket.recv_from(&mut buffer).await.unwrap();
            let request = Message::from_vec(&buffer[..len]).unwrap();
            let question = &request.queries[0];
            assert_eq!(question.name().to_string(), expected);
            let ty = question.query_type();
            types.remove(types.iter().position(|&t| t == ty).unwrap());
            if ty == RecordType::AAAA {
                continue;
            }
            let mut reply = Message::response(request.metadata.id, request.metadata.op_code);
            reply.metadata.recursion_available = true;
            reply.add_query(question.clone());
            reply.add_answer(Record::from_rdata(question.name().clone(), 1, RData::A(ip)));
            socket
                .send_to(&reply.to_vec().unwrap(), peer)
                .await
                .unwrap();
        }
    }

    #[tokio::test]
    async fn async_system_fallback_keeps_ipv4_after_search_and_silent_aaaa() {
        let silent = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let system = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let config = DnsConfig {
            default_dns: vec![silent.local_addr().unwrap().to_string()],
            ..DnsConfig::default()
        };
        let resolver = DnsResolver::new(config, None, Arc::new(GeoData::default())).unwrap();
        inject_system_dns(&resolver, &system);
        let lookup = resolver.lookup_with_budget("host", Duration::from_secs(1));
        let serve = answer_v4_only(&system, "host.example.test.", A::new(192, 0, 2, 45), true);
        let (result, ()) = timeout(Duration::from_secs(2), async {
            tokio::join!(lookup, serve)
        })
        .await
        .unwrap();
        assert_eq!(result.unwrap(), vec![IpAddr::from([192, 0, 2, 45])]);
        timeout(Duration::from_secs(1), silent.recv_from(&mut [0; 512]))
            .await
            .unwrap()
            .unwrap();
    }

    #[tokio::test]
    async fn system_bootstrap_leaves_time_for_the_actual_upstream_after_silent_aaaa() {
        let system = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let upstream = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let yaml = format!(
            "'resolver.example.test:{}': ['*']",
            upstream.local_addr().unwrap().port()
        );
        let config = DnsConfig {
            strategy: DnsStrategy::Ipv4Only,
            ..DnsConfig::default()
        };
        let resolver = DnsResolver::new(config, Some(&yaml), Arc::new(GeoData::default())).unwrap();
        inject_system_dns(&resolver, &system);
        let lookup = resolver.lookup_with_budget("host.example.test", Duration::from_secs(1));
        let bootstrap = answer_v4_only(
            &system,
            "resolver.example.test.",
            A::new(127, 0, 0, 1),
            true,
        );
        let serve = answer_v4_only(
            &upstream,
            "host.example.test.",
            A::new(192, 0, 2, 46),
            false,
        );
        let (result, (), ()) = timeout(Duration::from_secs(2), async {
            tokio::join!(lookup, bootstrap, serve)
        })
        .await
        .unwrap();
        assert_eq!(result.unwrap(), vec![IpAddr::from([192, 0, 2, 46])]);
    }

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
            let case = format!(
                "{scheme} ipv6={} wrong_question={wrong_question}",
                addr.is_ipv6()
            );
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
                let mut stream = acceptor
                    .accept(stream)
                    .await
                    .unwrap_or_else(|e| panic!("{case} TLS accept: {:?}", e.kind()));
                // DNS hosts send SNI. A literal IP uses its certificate IP SAN
                // without sending an invalid bracketed host or port as SNI.
                assert_eq!(
                    stream.get_ref().1.server_name(),
                    addr.is_ipv4().then_some(HOST),
                    "{case} SNI"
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
                assert_eq!(request.queries.len(), 1, "{case} question count");
                assert_eq!(request.queries[0].query_type(), RecordType::A, "{case}");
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
                // As in the resolver pool, retain the provider for the full
                // exchange. Dropping its last handle aborts the DoT I/O task.
                let provider = DnsProvider::default();
                let connection = provider
                    .new_connection(addr.ip(), &upstream.connections[0], &cx)
                    .unwrap_or_else(|e| panic!("{case} setup: {}", e.as_metrics_label()))
                    .await
                    .unwrap_or_else(|e| panic!("{case} connect: {}", e.as_metrics_label()));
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
                    let Err(error) = result else {
                        panic!("{case} mismatched DNS question accepted");
                    };
                    assert!(
                        matches!(error, NetError::Message(reason) if reason == expected),
                        "{case} expected {expected}, got {}",
                        error.as_metrics_label()
                    );
                } else {
                    let answer =
                        result.unwrap_or_else(|e| panic!("{case} reply: {}", e.as_metrics_label()));
                    assert_eq!(answer.answers.len(), 1, "{case} answer count");
                    assert_eq!(
                        answer.answers[0].data.ip_addr(),
                        Some(IpAddr::from([192, 0, 2, 53])),
                        "{case}"
                    );
                }
            };
            timeout(QUERY_TIMEOUT, async { tokio::join!(serve, query) })
                .await
                .unwrap_or_else(|_| panic!("{case} exchange timed out"));
        }
    }
}
