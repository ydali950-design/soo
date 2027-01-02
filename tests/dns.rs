use hickory_resolver::proto::{
    op::{Message, ResponseCode},
    rr::{
        Name, RData, Record, RecordType,
        rdata::{A, AAAA, CNAME},
    },
};
use soo::{
    dns::{DnsConfig, DnsError, DnsResolver, DnsStrategy},
    geo::GeoData,
};
use std::{
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, UdpSocket},
    task::JoinHandle,
};

struct DnsFixture {
    address: SocketAddr,
    queries: Arc<Mutex<Vec<(String, RecordType)>>>,
    fail: Arc<AtomicBool>,
    task: JoinHandle<()>,
}

impl Drop for DnsFixture {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl DnsFixture {
    async fn udp(last: u8) -> Self {
        Self::selective_udp(last, &[]).await
    }

    async fn selective_udp(last: u8, silent: &[RecordType]) -> Self {
        let silent = silent.to_vec();
        let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let address = socket.local_addr().unwrap();
        let queries = Arc::new(Mutex::new(Vec::new()));
        let fail = Arc::new(AtomicBool::new(false));
        let (recorded, failure) = (queries.clone(), fail.clone());
        let task = tokio::spawn(async move {
            let mut buffer = [0; 4096];
            loop {
                let (size, peer) = socket.recv_from(&mut buffer).await.unwrap();
                let answer = response(&buffer[..size], last, &recorded, &failure);
                let ty = Message::from_vec(&buffer[..size]).unwrap().queries[0].query_type();
                if silent.contains(&ty) {
                    continue;
                }
                socket.send_to(&answer, peer).await.unwrap();
            }
        });
        Self {
            address,
            queries,
            fail,
            task,
        }
    }

    async fn tcp(last: u8) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let queries = Arc::new(Mutex::new(Vec::new()));
        let fail = Arc::new(AtomicBool::new(false));
        let (recorded, failure) = (queries.clone(), fail.clone());
        let task = tokio::spawn(async move {
            loop {
                let (mut stream, _) = listener.accept().await.unwrap();
                let (recorded, failure) = (recorded.clone(), failure.clone());
                tokio::spawn(async move {
                    while let Ok(size) = stream.read_u16().await {
                        let mut request = vec![0; usize::from(size)];
                        if stream.read_exact(&mut request).await.is_err() {
                            break;
                        }
                        let answer = response(&request, last, &recorded, &failure);
                        if stream.write_u16(answer.len() as u16).await.is_err()
                            || stream.write_all(&answer).await.is_err()
                        {
                            break;
                        }
                    }
                });
            }
        });
        Self {
            address,
            queries,
            fail,
            task,
        }
    }

    fn count(&self) -> usize {
        self.queries.lock().unwrap().len()
    }
}

fn response(
    bytes: &[u8],
    last: u8,
    queries: &Mutex<Vec<(String, RecordType)>>,
    fail: &AtomicBool,
) -> Vec<u8> {
    let request = Message::from_vec(bytes).unwrap();
    let mut answer = Message::response(request.metadata.id, request.metadata.op_code);
    answer.metadata.recursion_desired = request.metadata.recursion_desired;
    answer.metadata.recursion_available = true;
    answer.edns = request.edns.clone();
    if fail.load(Ordering::SeqCst) {
        answer.metadata.response_code = ResponseCode::ServFail;
    }
    for query in request.queries {
        queries
            .lock()
            .unwrap()
            .push((query.name().to_string(), query.query_type()));
        if !fail.load(Ordering::SeqCst) {
            let data = match query.query_type() {
                RecordType::A => Some(RData::A(A(Ipv4Addr::new(192, 0, 2, last)))),
                RecordType::AAAA => Some(RData::AAAA(AAAA(Ipv6Addr::new(
                    0x2001,
                    0xdb8,
                    0,
                    0,
                    0,
                    0,
                    0,
                    u16::from(last),
                )))),
                _ => None,
            };
            if let Some(data) = data {
                answer.add_answer(Record::from_rdata(query.name().clone(), 1, data));
            }
        }
        answer.add_query(query);
    }
    answer.to_vec().unwrap()
}

fn config(addresses: Vec<String>) -> DnsConfig {
    DnsConfig {
        default_dns: addresses,
        strategy: DnsStrategy::Ipv4Only,
        cache_time_minutes: 0,
    }
}

fn resolver(config: DnsConfig, yaml: Option<&str>) -> DnsResolver {
    DnsResolver::new(config, yaml, Arc::new(GeoData::default())).unwrap()
}

fn rejected(config: DnsConfig, yaml: Option<&str>) -> DnsError {
    match DnsResolver::new(config, yaml, Arc::new(GeoData::default())) {
        Ok(_) => panic!("invalid DNS configuration accepted"),
        Err(error) => error,
    }
}

#[test]
fn defaults_and_exact_configuration_keys() {
    let parsed: DnsConfig = serde_json::from_str("{}").unwrap();
    assert_eq!(parsed.strategy, DnsStrategy::Ipv4First);
    assert_eq!(parsed.cache_time_minutes, 10);
    assert!(parsed.default_dns.is_empty());
    assert!(serde_json::from_str::<DnsConfig>(r#"{"strategy":"IPv4First"}"#).is_err());
    assert!(serde_json::from_str::<DnsConfig>(r#"{"default_dns":"127.0.0.1"}"#).is_err());
    assert!(serde_json::from_str::<DnsConfig>(r#"{"unknown":1}"#).is_err());
    let overflow = DnsConfig {
        cache_time_minutes: u64::MAX,
        ..DnsConfig::default()
    };
    assert_eq!(rejected(overflow, None), DnsError::InvalidConfig);
}

#[test]
fn address_formats_are_compiled_without_network_io() {
    for address in [
        "192.0.2.53",
        "resolver.example.test",
        "resolver.example.test:5353",
        "[2001:db8::53]:5353",
        "2001:db8::53",
        "tcp://resolver.example.test:5353",
        "tcp-tls://resolver.example.test:8853",
        "tcp-tls://[2001:db8::53]:8853",
        "https://resolver.example.test:4443/custom-query",
        "https://[2001:db8::53]:4443/custom-query?name=test",
    ] {
        resolver(config(vec![address.to_owned()]), None);
    }
    for address in [
        "",
        "udp://192.0.2.53",
        "tls://192.0.2.53",
        "http://resolver.example.test/dns-query",
        "tcp://192.0.2.53:0",
        "tcp://192.0.2.53/path",
        "tcp://192.0.2.53?query=value",
        "https://user:secret@resolver.example.test/dns-query",
        "https://resolver.example.test/dns-query#fragment",
        "tcp://bad name",
    ] {
        let error = rejected(config(vec![address.to_owned()]), None);
        assert_eq!(error, DnsError::InvalidAddress);
        assert_eq!(error.to_string(), "dns_invalid_address");
    }
}

#[test]
fn yaml_rejects_ambiguity_and_unsupported_rules() {
    for text in [
        "[]",
        "1: []",
        "'192.0.2.53': []\n'192.0.2.53': []",
        "'192.0.2.53': {rules: ['*'], unknown: true}",
        "'192.0.2.53': {strategy: ipv4_first}",
        "'192.0.2.53': {rules: '*'}",
        "'192.0.2.53': !tag ['*']",
    ] {
        assert_eq!(
            rejected(DnsConfig::default(), Some(text)),
            DnsError::InvalidConfig
        );
    }
    assert_eq!(
        rejected(
            DnsConfig::default(),
            Some("'192.0.2.53': {rules: ['*'], strategy: auto}")
        ),
        DnsError::InvalidStrategy
    );
    for rule in [
        "geoip:cn",
        "node_id:1",
        "port:443",
        "regexp:[",
        "domain:bad..name",
    ] {
        assert_eq!(
            rejected(
                DnsConfig::default(),
                Some(&format!("'192.0.2.53': ['{rule}']"))
            ),
            DnsError::InvalidRule
        );
    }
    assert_eq!(
        rejected(
            DnsConfig::default(),
            Some("'192.0.2.53': ['geosite:missing']")
        ),
        DnsError::GeositeInvalid
    );
    resolver(DnsConfig::default(), Some("# empty input\n"));
    resolver(DnsConfig::default(), Some("'192.0.2.53':\n"));
}

#[test]
fn input_and_upstream_counts_are_bounded() {
    assert_eq!(
        rejected(DnsConfig::default(), Some(&" ".repeat(256 * 1024 + 1))),
        DnsError::CapacityExceeded
    );
    assert_eq!(
        rejected(config(vec!["192.0.2.53".into(); 33]), None),
        DnsError::CapacityExceeded
    );
    let oversized = format!("'192.0.2.53': [{}]", vec!["'*'"; 4097].join(","));
    assert_eq!(
        rejected(DnsConfig::default(), Some(&oversized)),
        DnsError::CapacityExceeded
    );
}

#[tokio::test]
async fn udp_family_strategies_preserve_order_and_only_filters() {
    let fixture = DnsFixture::udp(21).await;
    for (strategy, expected) in [
        (DnsStrategy::Ipv4First, vec!["192.0.2.21", "2001:db8::15"]),
        (DnsStrategy::Ipv6First, vec!["2001:db8::15", "192.0.2.21"]),
        (DnsStrategy::Ipv4Only, vec!["192.0.2.21"]),
        (DnsStrategy::Ipv6Only, vec!["2001:db8::15"]),
    ] {
        let resolver = resolver(
            DnsConfig {
                strategy,
                ..config(vec![fixture.address.to_string()])
            },
            None,
        );
        let actual = resolver.lookup("HOST.Example.Test.").await.unwrap();
        assert_eq!(
            actual,
            expected
                .iter()
                .map(|s| s.parse::<IpAddr>().unwrap())
                .collect::<Vec<_>>()
        );
    }
    let yaml = format!("'{}': {{rules: ['*']}}", fixture.address);
    let modern = resolver(
        DnsConfig {
            strategy: DnsStrategy::Ipv6Only,
            ..config(Vec::new())
        },
        Some(&yaml),
    );
    assert_eq!(
        modern.lookup("host.example.test").await.unwrap(),
        vec![
            "192.0.2.21".parse::<IpAddr>().unwrap(),
            "2001:db8::15".parse::<IpAddr>().unwrap()
        ],
        "modern rule mappings default to ipv4_first"
    );
    assert!(
        fixture
            .queries
            .lock()
            .unwrap()
            .iter()
            .all(|(name, _)| name == "host.example.test.")
    );
}

#[tokio::test]
async fn udp_only_delivers_the_requested_owner_in_direct_and_aliased_answers() {
    let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let yaml = format!("'{}': ['*']", socket.local_addr().unwrap());
    let resolver = resolver(config(Vec::new()), Some(&yaml));
    let serve = async {
        let target = Name::from_ascii("target.example.test.").unwrap();
        let unrelated = Name::from_ascii("other.example.test.").unwrap();
        let mut buffer = [0; 4096];
        for expected in ["direct", "inline", "recursive", "target"] {
            let (size, peer) = socket.recv_from(&mut buffer).await.unwrap();
            let request = Message::from_vec(&buffer[..size]).unwrap();
            let mut reply = Message::response(request.metadata.id, request.metadata.op_code);
            reply.metadata.recursion_available = true;
            reply.edns = request.edns;
            reply.add_queries(request.queries);
            let query = &reply.queries[0];
            assert_eq!(query.query_type(), RecordType::A);
            let mut owner = query.name().clone();
            assert_eq!(owner.to_string(), format!("{expected}.example.test."));
            reply.add_answer(Record::from_rdata(
                unrelated.clone(),
                1,
                RData::A(A::new(192, 0, 2, 99)),
            ));
            if matches!(expected, "inline" | "recursive") {
                reply.add_answer(Record::from_rdata(
                    owner,
                    1,
                    RData::CNAME(CNAME(target.clone())),
                ));
                owner = target.clone();
            }
            if expected != "recursive" {
                reply.add_answer(Record::from_rdata(
                    owner,
                    1,
                    RData::A(A::new(192, 0, 2, 34)),
                ));
            }
            socket
                .send_to(&reply.to_vec().unwrap(), peer)
                .await
                .unwrap();
        }
    };
    let query = async {
        for label in ["direct", "inline", "recursive"] {
            let addresses = resolver
                .lookup(&format!("{label}.example.test"))
                .await
                .unwrap();
            assert_eq!(addresses, vec![IpAddr::from([192, 0, 2, 34])]);
        }
    };
    tokio::time::timeout(Duration::from_secs(5), async { tokio::join!(serve, query) })
        .await
        .unwrap();
}

#[tokio::test]
async fn dual_stack_keeps_the_answer_when_the_other_family_is_silent() {
    for (silent, strategy, expected) in [
        (RecordType::AAAA, DnsStrategy::Ipv6First, "192.0.2.24"),
        (RecordType::A, DnsStrategy::Ipv4First, "2001:db8::18"),
    ] {
        let fixture = DnsFixture::selective_udp(24, &[silent]).await;
        let backup = DnsFixture::udp(25).await;
        let yaml = format!("'{},{}': ['*']", fixture.address, backup.address);
        let resolver = resolver(
            DnsConfig {
                strategy,
                ..config(Vec::new())
            },
            Some(&yaml),
        );
        let addresses = tokio::time::timeout(
            Duration::from_millis(900),
            resolver.lookup_with_budget("one-family.example.test", Duration::from_secs(1)),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(addresses, vec![expected.parse::<IpAddr>().unwrap()]);
        let queries = fixture.queries.lock().unwrap();
        for ty in [RecordType::A, RecordType::AAAA] {
            assert!(queries.iter().any(|(_, question)| *question == ty));
        }
        assert_eq!(backup.count(), 0);
    }
}

#[tokio::test]
async fn silent_upstreams_leave_time_for_backup_and_dial() {
    let first = DnsFixture::selective_udp(26, &[RecordType::A]).await;
    let second = DnsFixture::selective_udp(27, &[RecordType::A]).await;
    let last = DnsFixture::udp(28).await;
    let resolver = resolver(
        config(
            [&first, &second, &last]
                .iter()
                .map(|f| f.address.to_string())
                .collect(),
        ),
        None,
    );
    let budget = Duration::from_secs(1);
    let addresses = tokio::time::timeout(
        Duration::from_millis(900),
        resolver.lookup_with_budget("backup.example.test", budget),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(addresses, vec!["192.0.2.28".parse::<IpAddr>().unwrap()]);
    assert!(first.count() > 0 && second.count() > 0 && last.count() > 0);
}

#[tokio::test]
async fn matched_rule_exhaustion_does_not_use_default_or_take_the_dial_reserve() {
    let silent = DnsFixture::selective_udp(29, &[RecordType::A]).await;
    let default = DnsFixture::udp(30).await;
    let yaml = format!("'{}': ['*']", silent.address);
    let resolver = resolver(config(vec![default.address.to_string()]), Some(&yaml));
    let result = tokio::time::timeout(
        Duration::from_millis(950),
        resolver.lookup_with_budget("exhausted.example.test", Duration::from_secs(1)),
    )
    .await
    .unwrap();
    assert_eq!(result, Err(DnsError::ResolutionFailed));
    assert!(silent.count() > 0);
    assert_eq!(default.count(), 0);
}

#[tokio::test]
async fn tcp_uses_custom_port_and_system_bootstrap_for_resolver_hostname() {
    let fixture = DnsFixture::tcp(22).await;
    let resolver = resolver(
        config(vec![format!("tcp://localhost:{}", fixture.address.port())]),
        None,
    );
    assert_eq!(
        resolver.lookup("tcp.example.test").await.unwrap(),
        vec!["192.0.2.22".parse::<IpAddr>().unwrap()]
    );
    assert_eq!(fixture.count(), 1);
}

#[tokio::test]
async fn truncated_udp_response_retries_tcp_at_the_same_custom_port() {
    let fixture = DnsFixture::tcp(23).await;
    let socket = UdpSocket::bind(fixture.address).await.unwrap();
    let received = Arc::new(AtomicBool::new(false));
    let observed = received.clone();
    let udp = tokio::spawn(async move {
        let mut buffer = [0; 4096];
        let (size, peer) = socket.recv_from(&mut buffer).await.unwrap();
        observed.store(true, Ordering::SeqCst);
        let request = Message::from_vec(&buffer[..size]).unwrap();
        let mut answer = Message::response(request.metadata.id, request.metadata.op_code);
        answer.metadata.truncation = true;
        answer.metadata.recursion_desired = request.metadata.recursion_desired;
        answer.metadata.recursion_available = true;
        answer.edns = request.edns;
        answer.add_queries(request.queries);
        socket
            .send_to(&answer.to_vec().unwrap(), peer)
            .await
            .unwrap();
    });
    let resolver = resolver(config(vec![fixture.address.to_string()]), None);
    assert_eq!(
        resolver.lookup("truncated.example.test").await.unwrap(),
        vec!["192.0.2.23".parse::<IpAddr>().unwrap()]
    );
    assert!(received.load(Ordering::SeqCst));
    assert_eq!(fixture.count(), 1);
    udp.await.unwrap();
}

#[tokio::test]
async fn first_matching_group_wins_and_domain_suffix_has_label_boundary() {
    let first = DnsFixture::udp(31).await;
    let second = DnsFixture::udp(32).await;
    let default = DnsFixture::udp(33).await;
    let yaml = format!(
        "'{}':\n  strategy: ipv6_only\n  rules: ['domain:example.test']\n'{}':\n  rules: ['full:host.example.test']\n",
        first.address, second.address
    );
    let resolver = resolver(config(vec![default.address.to_string()]), Some(&yaml));
    assert_eq!(
        resolver.lookup("host.example.test").await.unwrap(),
        vec!["2001:db8::1f".parse::<IpAddr>().unwrap()]
    );
    assert_eq!(second.count(), 0);
    assert_eq!(default.count(), 0);
    assert_eq!(
        resolver.lookup("not-example.test").await.unwrap(),
        vec!["192.0.2.33".parse::<IpAddr>().unwrap()]
    );
}

#[tokio::test]
async fn legacy_rules_and_new_mapping_support_all_domain_rule_forms() {
    let selected = DnsFixture::udp(41).await;
    let default = DnsFixture::udp(42).await;
    for (rule, name) in [
        ("substring", "a.substring.test"),
        ("full:exact.example.test", "exact.example.test"),
        ("domain:domain.example.test", "a.domain.example.test"),
        ("regexp:^regexp\\.example\\.test$", "regexp.example.test"),
        ("*", "wildcard.example.test"),
    ] {
        let yaml = format!("'192.0.2.250':\n'{}': ['{rule}']\n", selected.address);
        let resolver = resolver(config(vec![default.address.to_string()]), Some(&yaml));
        assert_eq!(
            resolver.lookup(name).await.unwrap(),
            vec!["192.0.2.41".parse::<IpAddr>().unwrap()]
        );
    }
    assert_eq!(default.count(), 0);
}

#[tokio::test]
async fn sequential_backup_resolvers_and_matching_failure_do_not_change_policy() {
    let bad = DnsFixture::udp(51).await;
    bad.fail.store(true, Ordering::SeqCst);
    let good = DnsFixture::udp(52).await;
    let primary = resolver(
        config(vec![good.address.to_string(), bad.address.to_string()]),
        None,
    );
    primary.lookup("primary.example.test").await.unwrap();
    assert_eq!(good.count(), 1);
    assert_eq!(
        bad.count(),
        0,
        "a successful first upstream ends the search"
    );
    let yaml = format!("'{},{}': ['*']", bad.address, good.address);
    let backup = resolver(config(Vec::new()), Some(&yaml));
    assert_eq!(
        backup.lookup("backup.example.test").await.unwrap(),
        vec!["192.0.2.52".parse::<IpAddr>().unwrap()]
    );
    assert!(bad.count() > 0);
    assert_eq!(good.count(), 2);
    let before = good.count();
    let yaml = format!("'{}': ['*']", bad.address);
    let matched = resolver(config(vec![good.address.to_string()]), Some(&yaml));
    assert_eq!(
        matched.lookup("blocked.example.test").await,
        Err(DnsError::ResolutionFailed)
    );
    assert_eq!(good.count(), before);
}

#[tokio::test]
async fn empty_default_resolver_uses_system() {
    let resolver = resolver(config(Vec::new()), None);
    let addresses = resolver.lookup("localhost").await.unwrap();
    assert!(addresses.iter().all(IpAddr::is_loopback));
}

#[tokio::test]
async fn zero_uses_the_default_cache_and_a_reload_discards_prior_answers() {
    let fixture = DnsFixture::udp(71).await;
    let enabled = resolver(
        DnsConfig {
            cache_time_minutes: 1,
            ..config(vec![fixture.address.to_string()])
        },
        None,
    );
    enabled.lookup("cached.example.test").await.unwrap();
    tokio::time::sleep(Duration::from_secs(2)).await;
    enabled.lookup("CACHED.EXAMPLE.TEST.").await.unwrap();
    assert_eq!(
        fixture.count(),
        1,
        "configured minute outlives upstream one-second TTL"
    );
    let zero = resolver(config(vec![fixture.address.to_string()]), None);
    zero.lookup("cached.example.test").await.unwrap();
    tokio::time::sleep(Duration::from_secs(2)).await;
    zero.lookup("cached.example.test").await.unwrap();
    assert_eq!(
        fixture.count(),
        2,
        "zero selects the default cache and survives the one-second upstream TTL"
    );
    let reloaded = resolver(
        DnsConfig {
            cache_time_minutes: 1,
            ..config(vec![fixture.address.to_string()])
        },
        None,
    );
    reloaded.lookup("cached.example.test").await.unwrap();
    assert_eq!(
        fixture.count(),
        3,
        "a new rules instance has no old answers"
    );
}

#[tokio::test]
async fn failure_is_not_cached_and_subsequent_success_is_retried() {
    let fixture = DnsFixture::udp(72).await;
    fixture.fail.store(true, Ordering::SeqCst);
    let yaml = format!("'{}': ['*']", fixture.address);
    let resolver = resolver(
        DnsConfig {
            cache_time_minutes: 1,
            ..config(Vec::new())
        },
        Some(&yaml),
    );
    assert_eq!(
        resolver.lookup("retry.example.test").await,
        Err(DnsError::ResolutionFailed)
    );
    let failed_count = fixture.count();
    fixture.fail.store(false, Ordering::SeqCst);
    assert_eq!(
        resolver.lookup("retry.example.test").await.unwrap(),
        vec!["192.0.2.72".parse::<IpAddr>().unwrap()]
    );
    assert!(fixture.count() > failed_count);
}

#[tokio::test]
async fn answer_cache_evicts_when_capacity_is_reached() {
    let fixture = DnsFixture::udp(73).await;
    let resolver = resolver(
        DnsConfig {
            cache_time_minutes: 10,
            ..config(vec![fixture.address.to_string()])
        },
        None,
    );
    for index in 0..4097 {
        resolver
            .lookup(&format!("entry-{index}.example.test"))
            .await
            .unwrap();
    }
    let before = fixture.count();
    resolver.lookup("entry-0.example.test").await.unwrap();
    assert_eq!(fixture.count(), before + 1);
    resolver.lookup("entry-4096.example.test").await.unwrap();
    assert_eq!(fixture.count(), before + 1);
}

fn message_field(tag: u8, bytes: &[u8]) -> Vec<u8> {
    assert!(bytes.len() < 128);
    [vec![tag, bytes.len() as u8], bytes.to_vec()].concat()
}

#[tokio::test]
async fn geosite_rule_is_resolved_at_configuration_time() {
    let domain = [vec![8, 2], message_field(18, b"geo.example.test")].concat();
    let site = [message_field(10, b"test"), message_field(18, &domain)].concat();
    let data = message_field(10, &site);
    let geo = Arc::new(GeoData::from_bytes(Some(&data), None).unwrap());
    let fixture = DnsFixture::udp(81).await;
    let yaml = format!("'{}': ['geosite:test']", fixture.address);
    let resolver = DnsResolver::new(config(Vec::new()), Some(&yaml), geo).unwrap();
    assert_eq!(
        resolver.lookup("sub.geo.example.test").await.unwrap(),
        vec!["192.0.2.81".parse::<IpAddr>().unwrap()]
    );
}

#[tokio::test]
async fn encrypted_resolvers_reject_untrusted_certificates() {
    let certificate = rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
    let key = rustls::pki_types::PrivatePkcs8KeyDer::from(certificate.signing_key.serialize_der());
    let mut tls = rustls::ServerConfig::builder_with_provider(Arc::new(
        rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .unwrap()
    .with_no_client_auth()
    .with_single_cert(vec![certificate.cert.der().clone()], key.into())
    .unwrap();
    tls.alpn_protocols = vec![b"h2".to_vec()];
    let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(tls));
    for scheme in ["tcp-tls", "https"] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let acceptor = acceptor.clone();
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            assert!(acceptor.accept(stream).await.is_err());
        });
        let path = if scheme == "https" { "/dns-query" } else { "" };
        let yaml = format!("'{scheme}://localhost:{}{path}': ['*']", address.port());
        let resolver = resolver(config(Vec::new()), Some(&yaml));
        assert_eq!(
            resolver.lookup("tls.example.test").await,
            Err(DnsError::ResolutionFailed)
        );
        tokio::time::timeout(Duration::from_secs(6), server)
            .await
            .unwrap()
            .unwrap();
    }
}
