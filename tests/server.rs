use sha2::{Digest, Sha224};
use soo::{
    config::ServerConfig,
    model::{Endpoint, Host, User, UserSnapshot},
    protocol,
    routing::RouteTable,
    server::{self, ServerState},
    users::{Meter, Registry},
};
use std::{
    net::SocketAddr,
    sync::{Arc, RwLock},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream, UdpSocket},
    task::JoinHandle,
    time::timeout,
};
use tokio_rustls::{TlsConnector, client::TlsStream};
use tokio_util::sync::CancellationToken;

#[path = "support_server/config_switches.rs"]
mod config_switches;
#[path = "support_server/proxy.rs"]
mod proxy_acceptance;
#[path = "support_server/redis.rs"]
mod redis_acceptance;

struct Fixture {
    address: SocketAddr,
    state: Arc<ServerState>,
    client: Arc<rustls::ClientConfig>,
    stop: CancellationToken,
    task: JoinHandle<Result<(), soo::Error>>,
    credential: String,
    _files: tempfile::TempDir,
}
impl Fixture {
    async fn new(private: bool, idle: u64) -> Self {
        Self::with_udp_limits(private, idle, 8, 16).await
    }
    async fn with_udp_limits(private: bool, idle: u64, targets: usize, sockets: usize) -> Self {
        Self::with_network_limits(private, idle, targets, sockets, None, Default::default()).await
    }
    async fn with_network_limits(
        private: bool,
        idle: u64,
        targets: usize,
        sockets: usize,
        distributed: Option<server::SharedLimits>,
        proxy_protocol: soo::config::ProxyProtocolConfig,
    ) -> Self {
        Self::with_server_config(
            private,
            idle,
            targets,
            sockets,
            distributed,
            proxy_protocol,
            |_| {},
        )
        .await
    }
    async fn with_server_config(
        private: bool,
        idle: u64,
        targets: usize,
        sockets: usize,
        distributed: Option<server::SharedLimits>,
        proxy_protocol: soo::config::ProxyProtocolConfig,
        configure: impl FnOnce(&mut ServerConfig),
    ) -> Self {
        let files = tempfile::tempdir().unwrap();
        let generated = rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
        let cert = files.path().join("server.pem");
        let key = files.path().join("server.key");
        std::fs::write(&cert, generated.cert.pem()).unwrap();
        std::fs::write(&key, generated.signing_key.serialize_pem()).unwrap();
        let mut roots = rustls::RootCertStore::empty();
        roots.add(generated.cert.der().clone()).unwrap();
        let client = rustls::ClientConfig::builder_with_provider(Arc::new(
            rustls::crypto::aws_lc_rs::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();
        let credential = hex::encode(Sha224::digest(b"fixture-password"));
        let users = Arc::new(Registry::default());
        users
            .apply(UserSnapshot::Active(vec![fixture_user(&credential)]), 0.0)
            .unwrap();
        let state = Arc::new(ServerState {
            users,
            meter: Arc::new(Meter::default()),
            routes: RwLock::new(Arc::new(RouteTable::direct())),
            tls: RwLock::new(Some(server::tls_config(&cert, &key).unwrap())),
            inbound: RwLock::new(Arc::new(soo::inbound::Inbound::trojan())),
            replays: Default::default(),
            distributed,
            tcp_distributed: None,
        });
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let stop = CancellationToken::new();
        let mut config = ServerConfig {
            listen: address,
            port_from_panel: false,
            protocol: Default::default(),
            certificate: cert,
            private_key: key,
            max_connections: 32,
            user_tcp_limit: 0,
            handshake_timeout_secs: if state.distributed.is_some() { 30 } else { 1 },
            connect_timeout_secs: 1,
            idle_timeout_secs: idle,
            udp_idle_timeout_secs: None,
            max_udp_targets: targets,
            max_udp_sockets: sockets,
            block_private_addresses: private,
            proxy_protocol,
            udp_proxy_protocol: None,
        };
        configure(&mut config);
        let task = tokio::spawn(server::serve(listener, config, state.clone(), stop.clone()));
        Self {
            address,
            state,
            client: Arc::new(client),
            stop,
            task,
            credential,
            _files: files,
        }
    }
    async fn connect(&self) -> TlsStream<TcpStream> {
        TlsConnector::from(self.client.clone())
            .connect(
                "localhost".try_into().unwrap(),
                TcpStream::connect(self.address).await.unwrap(),
            )
            .await
            .unwrap()
    }
    async fn finish(self) {
        self.stop.cancel();
        self.task.await.unwrap().unwrap();
    }
}
fn fixture_user(credential: &str) -> User {
    User {
        id: 7,
        credential: credential.into(),
        speed_mbps: 0.0,
        max_ips: 0,
        forbidden_ips: vec![],
        forbidden_ports: vec![],
        disconnect_ips: Default::default(),
    }
}
async fn request(stream: &mut TlsStream<TcpStream>, auth: &str, command: u8, target: SocketAddr) {
    request_endpoint(
        stream,
        auth,
        command,
        Endpoint {
            host: Host::Ip(target.ip()),
            port: target.port(),
        },
    )
    .await;
}
async fn request_endpoint(
    stream: &mut TlsStream<TcpStream>,
    auth: &str,
    command: u8,
    target: Endpoint,
) {
    stream.write_all(auth.as_bytes()).await.unwrap();
    stream.write_all(b"\r\n").await.unwrap();
    stream.write_u8(command).await.unwrap();
    protocol::write_endpoint(stream, &target).await.unwrap();
    stream.write_all(b"\r\n").await.unwrap();
    stream.flush().await.unwrap();
}

async fn closed(stream: &mut TlsStream<TcpStream>) {
    let result = timeout(Duration::from_secs(2), stream.read(&mut [0]))
        .await
        .expect("connection did not close");
    assert!(result.is_err() || result.unwrap() == 0);
}

async fn udp_send(stream: &mut TlsStream<TcpStream>, target: SocketAddr) {
    protocol::write_endpoint(
        stream,
        &Endpoint {
            host: Host::Ip(target.ip()),
            port: target.port(),
        },
    )
    .await
    .unwrap();
    stream.write_u16(4).await.unwrap();
    stream.write_all(b"\r\nping").await.unwrap();
    stream.flush().await.unwrap();
}

async fn udp_echo(stream: &mut TlsStream<TcpStream>, socket: &UdpSocket) {
    udp_send(stream, socket.local_addr().unwrap()).await;
    let mut bytes = [0; 16];
    let (n, source) = timeout(Duration::from_secs(2), socket.recv_from(&mut bytes))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(&bytes[..n], b"ping");
    socket.send_to(&bytes[..n], source).await.unwrap();
    let frame = timeout(Duration::from_secs(2), protocol::read_datagram(stream))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(frame.payload, b"ping");
}

async fn udp_association(f: &Fixture) -> TlsStream<TcpStream> {
    let mut stream = f.connect().await;
    request(&mut stream, &f.credential, 3, "0.0.0.0:0".parse().unwrap()).await;
    stream
}

async fn wait_no_leases(f: &Fixture) {
    timeout(Duration::from_secs(2), async {
        while !f.state.users.alive().is_empty() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("association lease was not released");
}

#[tokio::test]
async fn domain_resolution_applies_private_and_user_ip_acl_before_connect() {
    for policy in 0..3 {
        let f = Fixture::new(policy == 1, 5).await;
        if policy == 2 {
            let mut user = fixture_user(&f.credential);
            user.forbidden_ips = vec!["127.0.0.0/8".parse().unwrap(), "::1/128".parse().unwrap()];
            f.state
                .users
                .apply(UserSnapshot::Active(vec![user]), 0.0)
                .unwrap();
        }
        let backend = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut stream = f.connect().await;
        request_endpoint(
            &mut stream,
            &f.credential,
            1,
            Endpoint {
                host: Host::Name("localhost".into()),
                port: backend.local_addr().unwrap().port(),
            },
        )
        .await;
        if policy == 0 {
            let (mut upstream, _) = timeout(Duration::from_secs(2), backend.accept())
                .await
                .unwrap()
                .unwrap();
            upstream.write_all(b"resolved").await.unwrap();
            let mut bytes = [0; 8];
            timeout(Duration::from_secs(2), stream.read_exact(&mut bytes))
                .await
                .unwrap()
                .unwrap();
            assert_eq!(&bytes, b"resolved");
        } else {
            closed(&mut stream).await;
            assert!(
                timeout(Duration::from_millis(100), backend.accept())
                    .await
                    .is_err()
            );
            assert!(f.state.meter.take(&[]).is_empty());
        }
        f.finish().await;
    }
}

#[tokio::test]
async fn udp_association_target_limit_closes_and_releases_global_capacity() {
    let f = Fixture::with_udp_limits(false, 5, 1, 1).await;
    let first = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let second = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let mut stream = udp_association(&f).await;
    udp_echo(&mut stream, &first).await;
    udp_send(&mut stream, second.local_addr().unwrap()).await;
    closed(&mut stream).await;
    wait_no_leases(&f).await;
    assert!(
        timeout(Duration::from_millis(100), second.recv_from(&mut [0; 16]))
            .await
            .is_err()
    );
    let mut replacement = udp_association(&f).await;
    udp_echo(&mut replacement, &second).await;
    f.finish().await;
}

#[tokio::test]
async fn udp_global_limit_preserves_holder_and_releases_after_disconnect() {
    let f = Fixture::with_udp_limits(false, 5, 2, 1).await;
    let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let mut holder = udp_association(&f).await;
    udp_echo(&mut holder, &socket).await;
    let mut denied = udp_association(&f).await;
    udp_send(&mut denied, socket.local_addr().unwrap()).await;
    closed(&mut denied).await;
    udp_echo(&mut holder, &socket).await;
    holder.shutdown().await.unwrap();
    closed(&mut holder).await;
    wait_no_leases(&f).await;
    let mut replacement = udp_association(&f).await;
    udp_echo(&mut replacement, &socket).await;
    f.finish().await;
}

#[tokio::test]
async fn trusted_tls_tcp_half_close_and_payload_accounting() {
    let f = Fixture::new(false, 5).await;
    let echo = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let target = echo.local_addr().unwrap();
    let backend = tokio::spawn(async move {
        let (mut c, _) = echo.accept().await.unwrap();
        let mut input = Vec::new();
        c.read_to_end(&mut input).await.unwrap();
        assert_eq!(input, b"half-close");
        c.write_all(b"after-eof").await.unwrap();
        c.shutdown().await.unwrap();
    });
    let mut client = f.connect().await;
    request(&mut client, &f.credential, 1, target).await;
    client.write_all(b"half-close").await.unwrap();
    client.shutdown().await.unwrap();
    let mut output = Vec::new();
    timeout(Duration::from_secs(3), client.read_to_end(&mut output))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(output, b"after-eof");
    backend.await.unwrap();
    let values = f.state.meter.take(&[]);
    assert_eq!(values.len(), 1);
    assert_eq!((values[0].u, values[0].d), (10, 9));
    f.finish().await;
}

#[tokio::test]
async fn active_download_outlives_the_idle_window_after_tls_half_close() {
    let f = Fixture::new(false, 1).await;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let target = listener.local_addr().unwrap();
    let backend = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut input = Vec::new();
        stream.read_to_end(&mut input).await.unwrap();
        assert_eq!(input, b"half-close");
        // Start only after upstream EOF. Each gap is shorter than the idle window.
        for &byte in b"reply" {
            tokio::time::sleep(Duration::from_millis(300)).await;
            stream.write_u8(byte).await.unwrap();
        }
        stream.shutdown().await.unwrap();
    });
    let mut client = f.connect().await;
    request(&mut client, &f.credential, 1, target).await;
    client.write_all(b"half-close").await.unwrap();
    client.shutdown().await.unwrap();
    let start = tokio::time::Instant::now();
    let mut output = Vec::new();
    timeout(Duration::from_secs(4), client.read_to_end(&mut output))
        .await
        .unwrap()
        .unwrap();
    assert!(start.elapsed() > Duration::from_secs(1));
    assert_eq!(output, b"reply");
    backend.await.unwrap();
    let values = f.state.meter.take(&[]);
    assert_eq!(values.len(), 1);
    assert_eq!((values[0].user_id, values[0].u, values[0].d), (7, 10, 5));
    f.finish().await;
}
#[tokio::test]
async fn udp_multiple_targets_preserve_source_and_count_only_payload() {
    let f = Fixture::new(false, 5).await;
    let mut endpoints = Vec::new();
    let mut echoes = Vec::new();
    for _ in 0..2 {
        let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        endpoints.push(socket.local_addr().unwrap());
        echoes.push(tokio::spawn(async move {
            let mut b = [0u8; 128];
            let (n, p) = socket.recv_from(&mut b).await.unwrap();
            socket.send_to(&b[..n], p).await.unwrap();
        }));
    }
    let mut client = f.connect().await;
    request(&mut client, &f.credential, 3, "0.0.0.0:0".parse().unwrap()).await;
    for (index, address) in endpoints.iter().enumerate() {
        protocol::write_endpoint(
            &mut client,
            &Endpoint {
                host: Host::Ip(address.ip()),
                port: address.port(),
            },
        )
        .await
        .unwrap();
        client.write_u16(3).await.unwrap();
        client.write_all(b"\r\n").await.unwrap();
        client.write_all(&[index as u8, 42, 43]).await.unwrap();
    }
    client.flush().await.unwrap();
    for _ in 0..2 {
        let frame = timeout(Duration::from_secs(3), protocol::read_datagram(&mut client))
            .await
            .unwrap()
            .unwrap();
        let index = frame.payload[0] as usize;
        assert_eq!(frame.destination.port, endpoints[index].port());
        assert_eq!(frame.payload, [index as u8, 42, 43]);
    }
    for echo in echoes {
        echo.await.unwrap();
    }
    let values = f.state.meter.take(&[]);
    assert_eq!((values[0].u, values[0].d), (6, 6));
    f.finish().await;
}
#[tokio::test]
async fn rejected_auth_and_private_destination_never_open_upstream() {
    for private in [false, true] {
        let f = Fixture::new(private, 5).await;
        let echo = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut client = f.connect().await;
        let auth = if private {
            f.credential.clone()
        } else {
            "f".repeat(56)
        };
        request(&mut client, &auth, 1, echo.local_addr().unwrap()).await;
        let mut b = [0u8; 1];
        let result = timeout(Duration::from_secs(2), client.read(&mut b))
            .await
            .unwrap();
        assert!(result.is_err() || result.unwrap() == 0);
        assert!(
            timeout(Duration::from_millis(100), echo.accept())
                .await
                .is_err()
        );
        assert!(f.state.meter.take(&[]).is_empty());
        f.finish().await;
    }
}
#[tokio::test]
async fn live_connection_revoked_even_after_immediate_user_readdition() {
    let f = Fixture::new(false, 5).await;
    let echo = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut client = f.connect().await;
    request(&mut client, &f.credential, 1, echo.local_addr().unwrap()).await;
    let (mut upstream, _) = timeout(Duration::from_secs(2), echo.accept())
        .await
        .unwrap()
        .unwrap();
    client.write_all(b"one").await.unwrap();
    client.flush().await.unwrap();
    let mut b = [0u8; 3];
    upstream.read_exact(&mut b).await.unwrap();
    f.state
        .users
        .apply(UserSnapshot::Active(vec![]), 0.0)
        .unwrap();
    f.state
        .users
        .apply(UserSnapshot::Active(vec![fixture_user(&f.credential)]), 0.0)
        .unwrap();
    let mut one = [0];
    let closed = timeout(Duration::from_secs(2), client.read(&mut one))
        .await
        .unwrap();
    assert!(closed.is_err() || closed.unwrap() == 0);
    assert_eq!(f.state.meter.take(&[])[0].u, 3);
    f.finish().await;
}
#[tokio::test]
async fn certificate_name_is_verified_and_handshake_is_bounded() {
    let f = Fixture::new(false, 5).await;
    let wrong = TlsConnector::from(f.client.clone())
        .connect(
            "wrong.invalid".try_into().unwrap(),
            TcpStream::connect(f.address).await.unwrap(),
        )
        .await;
    assert!(wrong.is_err());
    let mut plain = TcpStream::connect(f.address).await.unwrap();
    let mut b = [0u8; 1];
    let done = timeout(Duration::from_secs(3), plain.read(&mut b))
        .await
        .unwrap();
    assert!(done.is_err() || done.unwrap() == 0);
    f.finish().await;
}
#[tokio::test]
async fn one_way_download_keeps_shared_idle_deadline_alive() {
    let f = Fixture::new(false, 1).await;
    let echo = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let target = echo.local_addr().unwrap();
    let backend = tokio::spawn(async move {
        let (mut c, _) = echo.accept().await.unwrap();
        for _ in 0..5 {
            c.write_all(b"x").await.unwrap();
            tokio::time::sleep(Duration::from_millis(300)).await;
        }
        c.shutdown().await.unwrap();
    });
    let mut client = f.connect().await;
    request(&mut client, &f.credential, 1, target).await;
    let mut result = [0u8; 5];
    timeout(Duration::from_secs(4), client.read_exact(&mut result))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(&result, b"xxxxx");
    backend.await.unwrap();
    f.finish().await;
}

#[test]
fn private_ipv4_mapped_and_v6_ranges_are_checked() {
    for ip in [
        "127.0.0.1",
        "169.254.169.254",
        "10.0.0.1",
        "100.64.0.1",
        "::1",
        "fe80::1",
        "fc00::1",
        "::ffff:127.0.0.1",
    ] {
        assert!(server::is_private(ip.parse().unwrap()));
    }
    assert!(!server::is_private("8.8.8.8".parse().unwrap()));
}
