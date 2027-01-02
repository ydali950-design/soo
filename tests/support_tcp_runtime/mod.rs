use redis::AsyncCommands;
use sha2::{Digest, Sha224};
use soo::{
    config::{ProxyProtocolConfig, ProxyProtocolMode, ServerConfig},
    distributed::Coordinator,
    inbound::{Inbound, ReplayCaches},
    model::{
        Authentication, Endpoint, Host, InboundProtocol, PanelSnapshot, Traffic, User, UserSnapshot,
    },
    protocol,
    routing::RouteTable,
    server::{self, ServerState, SharedLimits},
    users::{Meter, Registry},
};
use std::{
    net::SocketAddr,
    sync::{Arc, RwLock},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::{TcpListener, TcpStream, UdpSocket},
    task::JoinHandle,
    time::timeout,
};
use tokio_rustls::{TlsConnector, client::TlsStream};
use tokio_util::sync::CancellationToken;

pub mod mihomo;

pub const DEADLINE: Duration = Duration::from_secs(15);
pub const PAYLOAD: &[u8] = b"tcp-quota-exact-payload";
pub type Client = TlsStream<TcpStream>;

pub fn request_timeout() -> Duration {
    Duration::from_millis(
        std::env::var("SOO_TEST_REDIS_TIMEOUT_MS")
            .map(|v| v.parse().unwrap())
            .unwrap_or(500),
    )
}

pub fn lease_ttl() -> Duration {
    Duration::from_secs(3).max(request_timeout() * 6)
}

pub fn namespace() -> String {
    format!("tcp-runtime-{:032x}", rand::random::<u128>())
}

pub fn tcp_coordinator(url: &str, ns: &str) -> Coordinator {
    Coordinator::new_tcp(url, ns, lease_ttl(), request_timeout()).unwrap()
}

pub fn shared_limits(url: &str, ns: &str, total: u32) -> SharedLimits {
    SharedLimits {
        coordinator: Coordinator::new(url, ns, lease_ttl(), request_timeout()).unwrap(),
        max_connections: total,
        ip_limit: true,
        speed_limit: false,
    }
}

pub struct Fixture {
    pub address: SocketAddr,
    pub state: Arc<ServerState>,
    client: Arc<rustls::ClientConfig>,
    credential: String,
    stop: CancellationToken,
    task: JoinHandle<Result<(), soo::Error>>,
    _files: tempfile::TempDir,
}

impl Fixture {
    pub async fn new(
        protocol: InboundProtocol,
        tcp_limit: u32,
        max_ips: u32,
        shared: Option<SharedLimits>,
        tcp: Option<Coordinator>,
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
        let credential = hex::encode(Sha224::digest(b"tcp-quota-fixture"));
        let user = User {
            id: 7,
            credential: credential.clone(),
            speed_mbps: 0.0,
            max_ips,
            forbidden_ips: vec![],
            forbidden_ports: vec![],
            disconnect_ips: Default::default(),
        };
        let replays = ReplayCaches::default();
        let inbound = match protocol {
            InboundProtocol::Trojan => Inbound::trojan(),
            InboundProtocol::Ssr => Inbound::build(
                &PanelSnapshot {
                    users: UserSnapshot::Active(vec![user.clone()]),
                    authentication: Authentication::Ssr {
                        carrier_password: "local-carrier-fixture".into(),
                        users: vec![(7, "local-user-fixture".into())],
                    },
                    listen_port: None,
                },
                &replays,
            )
            .unwrap(),
            InboundProtocol::Vmess => panic!("fixture supports Trojan and SSR only"),
        };
        let users = Arc::new(Registry::default());
        users.apply(UserSnapshot::Active(vec![user]), 0.0).unwrap();
        let state = Arc::new(ServerState {
            users,
            meter: Arc::new(Meter::default()),
            routes: RwLock::new(Arc::new(RouteTable::direct())),
            tls: RwLock::new(Some(server::tls_config(&cert, &key).unwrap())),
            inbound: RwLock::new(Arc::new(inbound)),
            replays,
            distributed: shared,
            tcp_distributed: tcp,
        });
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let stop = CancellationToken::new();
        let config = ServerConfig {
            listen: address,
            port_from_panel: false,
            protocol,
            certificate: cert,
            private_key: key,
            max_connections: 32,
            user_tcp_limit: tcp_limit,
            handshake_timeout_secs: 15,
            connect_timeout_secs: 15,
            idle_timeout_secs: 120,
            udp_idle_timeout_secs: None,
            max_udp_targets: 8,
            max_udp_sockets: 16,
            block_private_addresses: false,
            proxy_protocol: ProxyProtocolConfig {
                mode: ProxyProtocolMode::Optional,
                trusted_cidrs: vec!["127.0.0.0/8".parse().unwrap()],
            },
            udp_proxy_protocol: None,
        };
        let task = tokio::spawn(server::serve(listener, config, state.clone(), stop.clone()));
        Self {
            address,
            state,
            client: Arc::new(client),
            credential,
            stop,
            task,
            _files: files,
        }
    }

    async fn connect(&self, source: Option<&str>) -> Client {
        timeout(DEADLINE, async {
            let mut socket = TcpStream::connect(self.address).await.unwrap();
            if let Some(source) = source {
                socket
                    .write_all(format!("PROXY TCP4 {source} 198.51.100.1 1234 443\r\n").as_bytes())
                    .await
                    .unwrap();
            }
            TlsConnector::from(self.client.clone())
                .connect("localhost".try_into().unwrap(), socket)
                .await
                .unwrap()
        })
        .await
        .unwrap()
    }

    async fn request(&self, stream: &mut Client, command: u8, target: SocketAddr) {
        timeout(DEADLINE, async {
            stream.write_all(self.credential.as_bytes()).await.unwrap();
            stream.write_all(b"\r\n").await.unwrap();
            stream.write_u8(command).await.unwrap();
            protocol::write_endpoint(stream, &endpoint(target))
                .await
                .unwrap();
            stream.write_all(b"\r\n").await.unwrap();
            stream.flush().await.unwrap();
        })
        .await
        .unwrap();
    }

    pub async fn tcp_pair(&self, source: Option<&str>) -> (Client, TcpStream) {
        let backend = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut stream = self.connect(source).await;
        self.request(&mut stream, 1, backend.local_addr().unwrap())
            .await;
        let (upstream, _) = timeout(DEADLINE, backend.accept()).await.unwrap().unwrap();
        (stream, upstream)
    }

    pub async fn udp(&self, source: Option<&str>) -> Client {
        let mut stream = self.connect(source).await;
        self.request(&mut stream, 3, "0.0.0.0:0".parse().unwrap())
            .await;
        stream
    }

    pub async fn rejected(&self, source: Option<&str>, command: u8) {
        let backend = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut stream = self.connect(source).await;
        self.request(&mut stream, command, backend.local_addr().unwrap())
            .await;
        closed(&mut stream).await;
        assert!(
            timeout(Duration::from_millis(150), backend.accept())
                .await
                .is_err()
        );
    }

    pub async fn wait_source_gone(&self, source: &str) {
        let source: std::net::IpAddr = source.parse().unwrap();
        timeout(DEADLINE, async {
            while self.state.users.alive().iter().any(|v| v.ip == source) {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("local source reservation was not released");
    }

    pub async fn finish(mut self, expected_bytes: u64) {
        // Receipt can race the relay's post-flush accounting continuation. Wait
        // for that continuation, preserving its totals, before cancellation.
        timeout(DEADLINE, async {
            loop {
                let snapshot = self.state.meter.take(&[]);
                self.state.meter.restore(&snapshot).unwrap();
                let (up, down) = snapshot.iter().fold((0, 0), |(u, d), item| {
                    assert_eq!(item.user_id, 7);
                    (u + item.u, d + item.d)
                });
                assert!(up <= expected_bytes && down <= expected_bytes);
                if (up, down) == (expected_bytes, expected_bytes) {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("confirmed echo bytes were not accounted");
        self.stop.cancel();
        timeout(DEADLINE, &mut self.task)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert!(self.state.users.alive().is_empty());
        let actual = self.state.meter.take(&[]);
        if expected_bytes == 0 {
            assert!(actual.is_empty());
        } else {
            assert_eq!(
                actual,
                vec![Traffic {
                    user_id: 7,
                    u: expected_bytes,
                    d: expected_bytes
                }]
            );
        }
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.stop.cancel();
    }
}

pub fn endpoint(address: SocketAddr) -> Endpoint {
    Endpoint {
        host: Host::Ip(address.ip()),
        port: address.port(),
    }
}

pub async fn exchange<S: AsyncRead + AsyncWrite + Unpin>(stream: &mut S, upstream: &mut TcpStream) {
    timeout(DEADLINE, async {
        stream.write_all(PAYLOAD).await.unwrap();
        stream.flush().await.unwrap();
        let mut bytes = vec![0; PAYLOAD.len()];
        upstream.read_exact(&mut bytes).await.unwrap();
        assert_eq!(bytes, PAYLOAD);
        upstream.write_all(&bytes).await.unwrap();
        stream.read_exact(&mut bytes).await.unwrap();
        assert_eq!(bytes, PAYLOAD);
    })
    .await
    .unwrap();
}

pub async fn udp_echo(stream: &mut Client, target: &UdpSocket) {
    timeout(DEADLINE, async {
        protocol::write_endpoint(stream, &endpoint(target.local_addr().unwrap()))
            .await
            .unwrap();
        stream.write_u16(PAYLOAD.len() as u16).await.unwrap();
        stream.write_all(b"\r\n").await.unwrap();
        stream.write_all(PAYLOAD).await.unwrap();
        stream.flush().await.unwrap();
        let mut bytes = [0; 256];
        let (n, source) = target.recv_from(&mut bytes).await.unwrap();
        assert_eq!(&bytes[..n], PAYLOAD);
        target.send_to(&bytes[..n], source).await.unwrap();
        let reply = protocol::read_datagram(stream).await.unwrap();
        assert_eq!(reply.payload, PAYLOAD);
        assert_eq!(reply.destination, endpoint(target.local_addr().unwrap()));
    })
    .await
    .unwrap();
}

pub async fn closed<S: AsyncRead + Unpin>(stream: &mut S) {
    let result = timeout(DEADLINE, stream.read(&mut [0]))
        .await
        .expect("denied connection remained open");
    assert!(result.is_err() || result.unwrap() == 0);
}

pub async fn redis_connection(url: &str) -> redis::aio::MultiplexedConnection {
    redis::Client::open(url)
        .unwrap()
        .get_multiplexed_async_connection_with_config(
            &redis::AsyncConnectionConfig::new()
                .set_connection_timeout(Some(DEADLINE))
                .set_response_timeout(Some(DEADLINE)),
        )
        .await
        .unwrap()
}

pub async fn wait_counts(
    redis: &mut redis::aio::MultiplexedConnection,
    ns: &str,
    total: usize,
    tcp: usize,
) {
    timeout(lease_ttl() * 2 + DEADLINE, async {
        loop {
            let actual_total: usize = redis
                .zcard(format!("soo:{{{ns}:u:7}}:leases"))
                .await
                .unwrap();
            let actual_tcp: usize = redis
                .zcard(format!("soo:tcp:{{{ns}:u:7}}:leases"))
                .await
                .unwrap();
            if (actual_total, actual_tcp) == (total, tcp) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("total/TCP Redis ownership did not converge");
}
