use super::*;
use redis::AsyncCommands;
use soo::config::{ProxyProtocolConfig, ProxyProtocolMode};
use soo::distributed::Coordinator;

#[path = "redis_transport.rs"]
mod redis_transport;
use redis_transport::{Mode, Transport as RedisTransport};

fn settings(url: &str, ns: &str) -> server::SharedLimits {
    settings_with_timeout(url, ns, request_timeout())
}

fn request_timeout() -> Duration {
    let millis = std::env::var("SOO_TEST_REDIS_TIMEOUT_MS")
        .map(|v| v.parse().unwrap())
        .unwrap_or(500);
    Duration::from_millis(millis)
}

fn lease_ttl(deadline: Duration) -> Duration {
    Duration::from_secs(3).max(deadline * 6)
}

fn settings_with_timeout(url: &str, ns: &str, deadline: Duration) -> server::SharedLimits {
    server::SharedLimits {
        coordinator: Coordinator::new(url, ns, lease_ttl(deadline), deadline).unwrap(),
        max_connections: 8,
        ip_limit: true,
        speed_limit: true,
    }
}

async fn fixture(shared: server::SharedLimits, node_speed: f64, user_speed: f64) -> Fixture {
    let f = Fixture::with_network_limits(false, 60, 8, 16, Some(shared), Default::default()).await;
    let mut user = fixture_user(&f.credential);
    user.speed_mbps = user_speed;
    f.state
        .users
        .apply(UserSnapshot::Active(vec![user]), node_speed)
        .unwrap();
    f
}

async fn measured_echo(f: &Fixture, size: usize) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut client = f.connect().await;
    request(
        &mut client,
        &f.credential,
        1,
        listener.local_addr().unwrap(),
    )
    .await;
    let (mut upstream, _) = timeout(Duration::from_secs(30), listener.accept())
        .await
        .unwrap()
        .unwrap();
    let echo = tokio::spawn(async move {
        let mut bytes = vec![0; size];
        upstream.read_exact(&mut bytes).await.unwrap();
        upstream.write_all(&bytes).await.unwrap();
        upstream.shutdown().await.unwrap();
    });
    let payload = vec![49; size];
    client.write_all(&payload).await.unwrap();
    client.flush().await.unwrap();
    let mut response = vec![0; size];
    timeout(Duration::from_secs(120), client.read_exact(&mut response))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(response, payload);
    echo.await.unwrap();
    assert_eq!(
        f.state.meter.take(&[]),
        vec![soo::model::Traffic {
            user_id: 7,
            u: size as u64,
            d: size as u64
        }]
    );
}

#[tokio::test]
#[ignore = "requires disposable Redis via SOO_TEST_REDIS_URL"]
async fn redis_and_node_limits_apply_to_real_payload_in_both_directions() {
    let url = std::env::var("SOO_TEST_REDIS_URL").unwrap();
    let ns = format!("runtime-rate-{:032x}", rand::random::<u128>());
    let f = fixture(settings(&url, &ns), 0.008, 0.08).await;
    let start = tokio::time::Instant::now();
    measured_echo(&f, 1000).await;
    assert!(
        start.elapsed() >= Duration::from_millis(1800),
        "node cap bypassed by distributed mode"
    );
    f.finish().await;
    let ns = format!("runtime-shared-{:032x}", rand::random::<u128>());
    let first = fixture(settings(&url, &ns), 0.0, 0.008).await;
    let second = fixture(settings(&url, &ns), 0.0, 0.008).await;
    let start = tokio::time::Instant::now();
    tokio::join!(measured_echo(&first, 1000), measured_echo(&second, 1000));
    assert!(
        start.elapsed() >= Duration::from_millis(3600),
        "two node instances exceeded shared cap"
    );
    first.finish().await;
    second.finish().await;
}

async fn local_fixture(
    shared: server::SharedLimits,
    node_speed: f64,
    user_speed: f64,
    max_ips: u32,
    connection_limit: usize,
    proxy_protocol: ProxyProtocolConfig,
) -> Fixture {
    let f =
        Fixture::with_server_config(false, 120, 8, 16, Some(shared), proxy_protocol, |config| {
            config.handshake_timeout_secs = 1;
            config.max_connections = connection_limit;
        })
        .await;
    let mut user = fixture_user(&f.credential);
    user.speed_mbps = user_speed;
    user.max_ips = max_ips;
    f.state
        .users
        .apply(UserSnapshot::Active(vec![user]), node_speed)
        .unwrap();
    f
}

async fn tcp_pair(f: &Fixture) -> (TlsStream<TcpStream>, TcpStream) {
    let backend = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut client = f.connect().await;
    request(&mut client, &f.credential, 1, backend.local_addr().unwrap()).await;
    let (upstream, _) = timeout(Duration::from_secs(15), backend.accept())
        .await
        .expect("authorized TCP did not reach the backend")
        .unwrap();
    (client, upstream)
}

async fn exchange(client: &mut TlsStream<TcpStream>, upstream: &mut TcpStream, bytes: &[u8]) {
    client.write_all(bytes).await.unwrap();
    client.flush().await.unwrap();
    let mut actual = vec![0; bytes.len()];
    timeout(Duration::from_secs(15), upstream.read_exact(&mut actual))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(actual, bytes);
    upstream.write_all(bytes).await.unwrap();
    timeout(Duration::from_secs(15), client.read_exact(&mut actual))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(actual, bytes);
}

fn assert_meter(f: &Fixture, upload: u64, download: u64) {
    assert_eq!(
        f.state.meter.take(&[]),
        vec![soo::model::Traffic {
            user_id: 7,
            u: upload,
            d: download,
        }]
    );
}

async fn redis_udp_echo(stream: &mut TlsStream<TcpStream>, socket: &UdpSocket) {
    udp_send(stream, socket.local_addr().unwrap()).await;
    let mut bytes = [0; 16];
    let (n, source) = timeout(Duration::from_secs(15), socket.recv_from(&mut bytes))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(&bytes[..n], b"ping");
    socket.send_to(&bytes[..n], source).await.unwrap();
    let frame = timeout(Duration::from_secs(15), protocol::read_datagram(stream))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(frame.payload, b"ping");
    assert_eq!(frame.destination.port, socket.local_addr().unwrap().port());
}

async fn rejected_admission(f: &Fixture) {
    let backend = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut client = f.connect().await;
    request(&mut client, &f.credential, 1, backend.local_addr().unwrap()).await;
    let result = timeout(Duration::from_secs(10), client.read(&mut [0]))
        .await
        .unwrap();
    assert!(
        result.is_err() || result.unwrap() == 0,
        "excess connection was admitted"
    );
    assert!(
        timeout(Duration::from_millis(150), backend.accept())
            .await
            .is_err()
    );
}

#[tokio::test]
async fn redis_blackhole_longer_than_handshake_keeps_tcp_udp_and_exact_meter() {
    let transport = RedisTransport::start(None, Mode::Blackhole).await;
    let shared = settings_with_timeout(
        &transport.url,
        "runtime-blackhole",
        Duration::from_millis(1500),
    );
    let f = local_fixture(shared, 0.0, 0.0, 0, 32, Default::default()).await;
    // The Redis deadline exceeds the independent one-second TLS/protocol budget.
    let (mut first, mut first_upstream) = tcp_pair(&f).await;
    exchange(&mut first, &mut first_upstream, b"before").await;
    let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let mut datagrams = udp_association(&f).await;
    redis_udp_echo(&mut datagrams, &socket).await;
    tokio::time::sleep(Duration::from_millis(1700)).await;
    exchange(&mut first, &mut first_upstream, b"idle-alive").await;
    let (mut second, mut second_upstream) = tcp_pair(&f).await;
    exchange(&mut second, &mut second_upstream, b"new").await;
    redis_udp_echo(&mut datagrams, &socket).await;
    let mut new_datagrams = udp_association(&f).await;
    redis_udp_echo(&mut new_datagrams, &socket).await;
    assert_meter(&f, 31, 31);
    f.finish().await;
    transport.finish().await;
}

#[tokio::test]
async fn redis_refusal_keeps_local_user_and_node_bandwidth_caps() {
    let transport = RedisTransport::start(None, Mode::Reject).await;
    for (node_speed, user_speed) in [(0.008, 0.0), (0.0, 0.008)] {
        let shared = settings_with_timeout(
            &transport.url,
            "runtime-local-rate",
            Duration::from_millis(100),
        );
        let f = local_fixture(shared, node_speed, user_speed, 0, 32, Default::default()).await;
        // Admission is outside the timed payload assertion: Redis waiting must not fake throttling.
        let (mut client, mut upstream) = tcp_pair(&f).await;
        let start = tokio::time::Instant::now();
        exchange(&mut client, &mut upstream, &[9; 1000]).await;
        assert!(
            start.elapsed() >= Duration::from_millis(1700),
            "local rate limit was bypassed"
        );
        assert!(
            start.elapsed() < Duration::from_secs(8),
            "local fallback repeatedly waited for Redis"
        );
        assert_meter(&f, 1000, 1000);
        f.finish().await;
    }
    transport.finish().await;
}

#[tokio::test]
async fn redis_blackhole_keeps_local_connection_cap_and_releases_slots_without_redis_wait() {
    let transport = RedisTransport::start(None, Mode::Blackhole).await;
    let mut shared = settings_with_timeout(
        &transport.url,
        "runtime-local-connections",
        Duration::from_millis(1500),
    );
    shared.max_connections = 2;
    let f = local_fixture(shared, 0.0, 0.0, 0, 32, Default::default()).await;
    let (mut first, mut first_upstream) = tcp_pair(&f).await;
    let (mut second, mut second_upstream) = tcp_pair(&f).await;
    rejected_admission(&f).await;
    exchange(&mut first, &mut first_upstream, b"first").await;
    exchange(&mut second, &mut second_upstream, b"second").await;
    assert_meter(&f, 11, 11);
    drop(first);
    let ended = timeout(Duration::from_millis(900), first_upstream.read(&mut [0]))
        .await
        .expect("closing the client did not close its upstream");
    assert!(ended.is_err() || ended.unwrap() == 0);
    drop(first_upstream);
    // Returning the local slot must not wait for the 1.5-second Redis release deadline.
    let (mut replacement, mut replacement_upstream) =
        timeout(Duration::from_millis(900), tcp_pair(&f))
            .await
            .expect("local connection slot remained held by Redis release");
    exchange(&mut replacement, &mut replacement_upstream, b"replacement").await;
    assert_meter(&f, 11, 11);
    f.finish().await;
    transport.finish().await;
}

#[tokio::test]
async fn redis_refusal_keeps_node_connection_capacity() {
    let transport = RedisTransport::start(None, Mode::Reject).await;
    let shared = settings_with_timeout(
        &transport.url,
        "runtime-node-connections",
        Duration::from_millis(100),
    );
    let f = local_fixture(shared, 0.0, 0.0, 0, 2, Default::default()).await;
    let (mut first, mut first_upstream) = tcp_pair(&f).await;
    let (mut second, mut second_upstream) = tcp_pair(&f).await;
    let extra = timeout(
        Duration::from_secs(3),
        TlsConnector::from(f.client.clone()).connect(
            "localhost".try_into().unwrap(),
            TcpStream::connect(f.address).await.unwrap(),
        ),
    )
    .await
    .unwrap();
    assert!(
        extra.is_err(),
        "node capacity was bypassed during Redis loss"
    );
    exchange(&mut first, &mut first_upstream, b"first").await;
    exchange(&mut second, &mut second_upstream, b"second").await;
    assert_meter(&f, 11, 11);
    f.finish().await;
    transport.finish().await;
}

async fn proxy_client(f: &Fixture, source: &str) -> TlsStream<TcpStream> {
    let mut tcp = TcpStream::connect(f.address).await.unwrap();
    tcp.write_all(format!("PROXY TCP4 {source} 198.51.100.1 1234 443\r\n").as_bytes())
        .await
        .unwrap();
    TlsConnector::from(f.client.clone())
        .connect("localhost".try_into().unwrap(), tcp)
        .await
        .unwrap()
}

#[tokio::test]
async fn redis_refusal_keeps_local_source_ip_cap() {
    let transport = RedisTransport::start(None, Mode::Reject).await;
    let shared = settings_with_timeout(
        &transport.url,
        "runtime-local-ips",
        Duration::from_millis(100),
    );
    let f = local_fixture(
        shared,
        0.0,
        0.0,
        1,
        32,
        ProxyProtocolConfig {
            mode: ProxyProtocolMode::Required,
            trusted_cidrs: vec!["127.0.0.0/8".parse().unwrap()],
        },
    )
    .await;
    let backend = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut holder = proxy_client(&f, "192.0.2.1").await;
    request(&mut holder, &f.credential, 1, backend.local_addr().unwrap()).await;
    let (mut upstream, _) = timeout(Duration::from_secs(10), backend.accept())
        .await
        .unwrap()
        .unwrap();
    let mut other = proxy_client(&f, "192.0.2.2").await;
    request(&mut other, &f.credential, 1, backend.local_addr().unwrap()).await;
    closed(&mut other).await;
    assert!(
        timeout(Duration::from_millis(150), backend.accept())
            .await
            .is_err()
    );
    let mut same = proxy_client(&f, "192.0.2.1").await;
    request(&mut same, &f.credential, 1, backend.local_addr().unwrap()).await;
    let (mut same_upstream, _) = timeout(Duration::from_secs(10), backend.accept())
        .await
        .unwrap()
        .unwrap();
    exchange(&mut holder, &mut upstream, b"holder").await;
    exchange(&mut same, &mut same_upstream, b"same-ip").await;
    assert_meter(&f, 13, 13);
    assert_eq!(f.state.users.alive().len(), 1);
    f.finish().await;
    transport.finish().await;
}

async fn redis_connection(url: &str) -> redis::aio::MultiplexedConnection {
    let config = redis::AsyncConnectionConfig::new()
        .set_connection_timeout(Some(Duration::from_secs(10)))
        .set_response_timeout(Some(Duration::from_secs(10)));
    redis::Client::open(url)
        .unwrap()
        .get_multiplexed_async_connection_with_config(&config)
        .await
        .unwrap()
}

#[tokio::test]
#[ignore = "requires disposable Redis via SOO_TEST_REDIS_URL"]
async fn disabled_shared_ip_and_speed_do_not_consume_other_node_limits_but_keep_local_caps() {
    let url = std::env::var("SOO_TEST_REDIS_URL").unwrap();
    let ns = format!("runtime-independent-flags-{:032x}", rand::random::<u128>());
    let coordinator =
        Coordinator::new(&url, &ns, lease_ttl(request_timeout()), request_timeout()).unwrap();
    let tracked = coordinator
        .acquire(7, "198.51.100.1".parse().unwrap(), 1, 8, 0.001)
        .await
        .unwrap();
    let mut shared = settings(&url, &ns);
    shared.ip_limit = false;
    shared.speed_limit = false;
    let f = local_fixture(
        shared,
        0.0,
        0.008,
        1,
        32,
        ProxyProtocolConfig {
            mode: ProxyProtocolMode::Required,
            trusted_cidrs: vec![],
        },
    )
    .await;
    let backend = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut client = proxy_client(&f, "192.0.2.1").await;
    request(&mut client, &f.credential, 1, backend.local_addr().unwrap()).await;
    let (mut upstream, _) = timeout(Duration::from_secs(10), backend.accept())
        .await
        .unwrap()
        .unwrap();
    let started = tokio::time::Instant::now();
    exchange(&mut client, &mut upstream, &[b'x'; 1000]).await;
    assert!(
        started.elapsed() >= Duration::from_millis(1800),
        "local speed cap bypassed"
    );
    let mut redis = redis_connection(&url).await;
    let state = format!("soo:{{{ns}:u:7}}:state");
    let rate = format!("soo:{{{ns}:u:7}}:rate");
    let count: usize = redis.hget(&state, "__ip_count").await.unwrap();
    assert_eq!(count, 1, "IP-disabled session used another node's IP quota");
    let rate_exists: bool = redis.exists(&rate).await.unwrap();
    assert!(
        !rate_exists,
        "speed-disabled relay called the shared rate script"
    );
    assert!(matches!(
        coordinator
            .acquire(7, "198.51.100.2".parse().unwrap(), 1, 8, 0.001)
            .await,
        Err(soo::distributed::LimitError::IpLimit)
    ));
    let mut rejected = proxy_client(&f, "192.0.2.2").await;
    request(
        &mut rejected,
        &f.credential,
        1,
        backend.local_addr().unwrap(),
    )
    .await;
    closed(&mut rejected).await;
    assert!(
        timeout(Duration::from_millis(150), backend.accept())
            .await
            .is_err()
    );
    assert_meter(&f, 1000, 1000);
    f.finish().await;
    tracked.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires disposable Redis via SOO_TEST_REDIS_URL"]
async fn ip_only_and_speed_only_nodes_do_not_apply_each_others_disabled_limits() {
    let url = std::env::var("SOO_TEST_REDIS_URL").unwrap();
    let ns = format!("runtime-mixed-flags-{:032x}", rand::random::<u128>());
    let mut speed_only = settings(&url, &ns);
    speed_only.ip_limit = false;
    let speed_node = local_fixture(
        speed_only,
        0.0,
        0.008,
        1,
        32,
        ProxyProtocolConfig {
            mode: ProxyProtocolMode::Required,
            trusted_cidrs: vec![],
        },
    )
    .await;
    let mut ip_only = settings(&url, &ns);
    ip_only.speed_limit = false;
    let ip_node = local_fixture(
        ip_only,
        0.0,
        0.0,
        1,
        32,
        ProxyProtocolConfig {
            mode: ProxyProtocolMode::Required,
            trusted_cidrs: vec![],
        },
    )
    .await;
    let backend = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let destination = backend.local_addr().unwrap();
    let mut speed_client = proxy_client(&speed_node, "192.0.2.1").await;
    request(&mut speed_client, &speed_node.credential, 1, destination).await;
    let (mut speed_upstream, _) = timeout(Duration::from_secs(10), backend.accept())
        .await
        .unwrap()
        .unwrap();
    let mut ip_client = proxy_client(&ip_node, "192.0.2.2").await;
    request(&mut ip_client, &ip_node.credential, 1, destination).await;
    let (mut ip_upstream, _) = timeout(Duration::from_secs(10), backend.accept())
        .await
        .unwrap()
        .unwrap();
    let mut redis = redis_connection(&url).await;
    let state = format!("soo:{{{ns}:u:7}}:state");
    let rate = format!("soo:{{{ns}:u:7}}:rate");
    let counts: (usize, usize, usize) = redis
        .hmget(&state, ("__ip_count", "__conn", "__untracked_ip"))
        .await
        .unwrap();
    assert_eq!(counts, (1, 2, 1));
    exchange(&mut ip_client, &mut ip_upstream, &[b'i'; 1000]).await;
    let exists: bool = redis.exists(&rate).await.unwrap();
    assert!(!exists, "IP-only node executed the shared rate script");
    exchange(&mut speed_client, &mut speed_upstream, &[b's'; 1000]).await;
    let exists: bool = redis.exists(&rate).await.unwrap();
    assert!(exists, "speed-only node skipped the shared rate script");
    assert_meter(&ip_node, 1000, 1000);
    assert_meter(&speed_node, 1000, 1000);
    ip_node.finish().await;
    speed_node.finish().await;
}

async fn wait_lease_count(
    redis: &mut redis::aio::MultiplexedConnection,
    ns: &str,
    expected: usize,
    deadline: Duration,
) {
    let key = format!("soo:{{{ns}:u:7}}:leases");
    timeout(deadline, async {
        loop {
            let count: usize = redis.zcard(&key).await.unwrap();
            if count == expected {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("remote lease count did not converge");
}

// Break only the private TCP forwarder. Redis and every other namespace remain untouched.
#[tokio::test]
#[ignore = "requires disposable plaintext Redis via SOO_TEST_REDIS_URL"]
async fn redis_outage_preserves_sessions_and_recovers_remote_leases_without_reconnect() {
    let url = std::env::var("SOO_TEST_REDIS_URL").unwrap();
    let mut redis = redis_connection(&url).await;
    for mode in [Mode::Blackhole, Mode::Reject] {
        let transport = RedisTransport::start(Some(&url), Mode::Forward).await;
        let ns = format!("runtime-outage-{:032x}", rand::random::<u128>());
        let ttl = lease_ttl(request_timeout());
        let f = local_fixture(
            settings(&transport.url, &ns),
            0.0,
            0.0,
            0,
            32,
            Default::default(),
        )
        .await;
        let (mut idle, mut idle_upstream) = tcp_pair(&f).await;
        let (mut download, mut download_upstream) = tcp_pair(&f).await;
        let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let mut datagrams = udp_association(&f).await;
        redis_udp_echo(&mut datagrams, &socket).await;
        wait_lease_count(&mut redis, &ns, 3, Duration::from_secs(15)).await;
        transport.set_mode(mode).await;
        download_upstream.write_all(&[17; 8192]).await.unwrap();
        let mut output = [0; 8192];
        timeout(Duration::from_secs(15), download.read_exact(&mut output))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(output, [17; 8192]);
        exchange(&mut idle, &mut idle_upstream, b"outage").await;
        redis_udp_echo(&mut datagrams, &socket).await;
        let (mut new_tcp, mut new_upstream) = tcp_pair(&f).await;
        exchange(&mut new_tcp, &mut new_upstream, b"new-tcp").await;
        let mut new_udp = udp_association(&f).await;
        redis_udp_echo(&mut new_udp, &socket).await;
        // Wait for old Redis records to expire naturally; retained records cannot fake recovery.
        wait_lease_count(
            &mut redis,
            &ns,
            0,
            ttl * 2 + request_timeout() + Duration::from_secs(5),
        )
        .await;
        exchange(&mut idle, &mut idle_upstream, b"still-idle").await;
        transport.set_mode(Mode::Forward).await;
        wait_lease_count(
            &mut redis,
            &ns,
            5,
            ttl + request_timeout() + Duration::from_secs(15),
        )
        .await;
        // These are the same five client streams, with no new client-side handshakes.
        exchange(&mut idle, &mut idle_upstream, b"restored-idle").await;
        exchange(&mut download, &mut download_upstream, b"restored-download").await;
        exchange(&mut new_tcp, &mut new_upstream, b"restored-new").await;
        redis_udp_echo(&mut datagrams, &socket).await;
        redis_udp_echo(&mut new_udp, &socket).await;
        assert_meter(&f, 85, 8277);
        f.finish().await;
        wait_lease_count(&mut redis, &ns, 0, ttl * 2 + Duration::from_secs(5)).await;
        transport.finish().await;
    }
}

#[tokio::test]
#[ignore = "requires disposable Redis via SOO_TEST_REDIS_URL"]
async fn three_runtime_nodes_share_connection_limit_and_accept_after_release() {
    let url = std::env::var("SOO_TEST_REDIS_URL").unwrap();
    let ns = format!("runtime-three-nodes-{:032x}", rand::random::<u128>());
    let mut redis = redis_connection(&url).await;
    let mut fixtures = Vec::new();
    for _ in 0..3 {
        let mut shared = settings(&url, &ns);
        shared.max_connections = 2;
        fixtures.push(local_fixture(shared, 0.0, 0.0, 0, 32, Default::default()).await);
    }
    let (mut first, mut first_upstream) = tcp_pair(&fixtures[0]).await;
    let (mut second, mut second_upstream) = tcp_pair(&fixtures[1]).await;
    wait_lease_count(&mut redis, &ns, 2, Duration::from_secs(15)).await;
    rejected_admission(&fixtures[2]).await;
    exchange(&mut first, &mut first_upstream, b"one").await;
    exchange(&mut second, &mut second_upstream, b"two").await;
    assert_meter(&fixtures[0], 3, 3);
    assert_meter(&fixtures[1], 3, 3);
    assert!(fixtures[2].state.meter.take(&[]).is_empty());
    drop(first);
    drop(first_upstream);
    wait_lease_count(
        &mut redis,
        &ns,
        1,
        lease_ttl(request_timeout()) + Duration::from_secs(10),
    )
    .await;
    let (mut third, mut third_upstream) = tcp_pair(&fixtures[2]).await;
    exchange(&mut third, &mut third_upstream, b"three").await;
    wait_lease_count(&mut redis, &ns, 2, Duration::from_secs(15)).await;
    assert_meter(&fixtures[2], 5, 5);
    for fixture in fixtures {
        fixture.finish().await;
    }
}

#[tokio::test]
#[ignore = "requires disposable plaintext Redis via SOO_TEST_REDIS_URL"]
async fn established_redis_socket_timeout_preserves_payload_and_recovers_without_client_reconnect()
{
    let url = std::env::var("SOO_TEST_REDIS_URL").unwrap();
    let mut redis = redis_connection(&url).await;
    let transport = RedisTransport::start(Some(&url), Mode::Forward).await;
    let ns = format!("runtime-held-socket-{:032x}", rand::random::<u128>());
    let f = local_fixture(
        settings(&transport.url, &ns),
        0.0,
        8.0,
        0,
        32,
        Default::default(),
    )
    .await;
    let (mut original, mut upstream) = tcp_pair(&f).await;
    exchange(&mut original, &mut upstream, b"healthy").await;
    let key = format!("soo:{{{ns}:u:7}}:leases");
    let initial: Vec<(String, f64)> = redis.zrange_withscores(&key, 0, -1).await.unwrap();
    assert_eq!(
        initial.len(),
        1,
        "initial healthy admission was not registered"
    );
    let previous_deadline = initial[0].1;

    // No socket is closed here. The existing Redis copy future is retained but unpolled.
    transport.set_mode(Mode::Hold).await;
    upstream.write_all(b"held-download").await.unwrap();
    let mut first_byte = [0];
    assert!(
        timeout(request_timeout() / 2, original.read(&mut first_byte))
            .await
            .is_err(),
        "the held Redis command did not remain pending before its deadline"
    );
    let mut payload = [0; 13];
    timeout(
        request_timeout() * 3 + Duration::from_secs(5),
        original.read_exact(&mut payload),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(&payload, b"held-download");
    let (mut new_client, mut new_upstream) = tcp_pair(&f).await;
    exchange(&mut new_client, &mut new_upstream, b"new").await;
    assert_meter(&f, 10, 23);

    // Reset only the forwarding transport; neither proxy client reconnects.
    transport.set_mode(Mode::Forward).await;
    timeout(
        lease_ttl(request_timeout()) + request_timeout() + Duration::from_secs(15),
        async {
            loop {
                let restored: Vec<(String, f64)> =
                    redis.zrange_withscores(&key, 0, -1).await.unwrap();
                if restored.len() == 2
                    && restored
                        .iter()
                        .all(|(_, expiry)| *expiry > previous_deadline)
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        },
    )
    .await
    .expect("both original and new sessions did not regain refreshed remote leases");
    exchange(&mut original, &mut upstream, b"restored").await;
    exchange(&mut new_client, &mut new_upstream, b"ready").await;
    assert_meter(&f, 13, 13);
    f.finish().await;
    transport.finish().await;
}
