use sha2::{Digest, Sha224};
use soo::{
    config::ServerConfig,
    inbound::{Inbound, ReplayCaches},
    model::{Endpoint, Traffic, User, UserSnapshot},
    protocol,
    resources::NetworkPolicy,
    server::{self, ServerState},
    users::{Meter, Registry},
};
use std::{
    sync::{Arc, RwLock},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    task::JoinHandle,
    time::timeout,
};
use tokio_rustls::{TlsConnector, client::TlsStream};
use tokio_util::sync::CancellationToken;

pub const DEADLINE: Duration = Duration::from_secs(10);
pub const PAYLOAD: &[u8] = b"network-generation-exact-payload";
pub type Client = TlsStream<TcpStream>;

pub struct Fixture {
    pub state: Arc<ServerState>,
    address: std::net::SocketAddr,
    client: Arc<rustls::ClientConfig>,
    credential: String,
    stop: CancellationToken,
    task: JoinHandle<Result<(), soo::Error>>,
    _files: tempfile::TempDir,
}
impl Fixture {
    pub async fn new(
        policy: Arc<NetworkPolicy>,
        private: bool,
        forbidden: Vec<ipnet::IpNet>,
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
        let credential = hex::encode(Sha224::digest(b"synthetic-network-fixture"));
        let users = Arc::new(Registry::default());
        users
            .apply(
                UserSnapshot::Active(vec![User {
                    id: 7,
                    credential: credential.clone(),
                    speed_mbps: 0.0,
                    max_ips: 0,
                    forbidden_ips: forbidden,
                    forbidden_ports: vec![],
                    disconnect_ips: Default::default(),
                }]),
                0.0,
            )
            .unwrap();
        let state = Arc::new(ServerState {
            users,
            meter: Arc::new(Meter::default()),
            network: RwLock::new(policy),
            tls: RwLock::new(Some(server::tls_config(&cert, &key).unwrap())),
            inbound: RwLock::new(Arc::new(Inbound::trojan())),
            replays: ReplayCaches::default(),
            distributed: None,
            tcp_distributed: None,
        });
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let mut config: ServerConfig =
            toml::from_str("listen='127.0.0.1:0'\nidle_timeout_secs=60\n").unwrap();
        config.listen = address;
        config.certificate = cert;
        config.private_key = key;
        config.block_private_addresses = private;
        let stop = CancellationToken::new();
        let task = tokio::spawn(server::serve(listener, config, state.clone(), stop.clone()));
        Self {
            state,
            address,
            client: Arc::new(client),
            credential,
            stop,
            task,
            _files: files,
        }
    }

    pub async fn request(&self, command: u8, target: &Endpoint) -> Client {
        timeout(DEADLINE, async {
            let socket = TcpStream::connect(self.address).await.unwrap();
            let mut stream = TlsConnector::from(self.client.clone())
                .connect("localhost".try_into().unwrap(), socket)
                .await
                .unwrap();
            stream.write_all(self.credential.as_bytes()).await.unwrap();
            stream.write_all(b"\r\n").await.unwrap();
            stream.write_u8(command).await.unwrap();
            protocol::write_endpoint(&mut stream, target).await.unwrap();
            stream.write_all(b"\r\n").await.unwrap();
            stream.flush().await.unwrap();
            stream
        })
        .await
        .unwrap()
    }

    pub async fn finish(mut self, expected: u64) {
        timeout(DEADLINE, async {
            loop {
                let values = self.state.meter.take(&[]);
                self.state.meter.restore(&values).unwrap();
                let (up, down) = values.iter().fold((0, 0), |(u, d), v| {
                    assert_eq!(v.user_id, 7);
                    (u + v.u, d + v.d)
                });
                assert!(up <= expected && down <= expected);
                if (up, down) == (expected, expected) {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("confirmed bytes did not reach the meter");
        self.stop.cancel();
        timeout(DEADLINE, &mut self.task)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert!(self.state.users.alive().is_empty());
        let actual = self.state.meter.take(&[]);
        if expected == 0 {
            assert!(actual.is_empty());
        } else {
            assert_eq!(
                actual,
                vec![Traffic {
                    user_id: 7,
                    u: expected,
                    d: expected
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

pub async fn exchange(client: &mut Client, upstream: &mut TcpStream) {
    timeout(DEADLINE, async {
        client.write_all(PAYLOAD).await.unwrap();
        client.flush().await.unwrap();
        let mut data = vec![0; PAYLOAD.len()];
        upstream.read_exact(&mut data).await.unwrap();
        assert_eq!(data, PAYLOAD);
        upstream.write_all(&data).await.unwrap();
        client.read_exact(&mut data).await.unwrap();
        assert_eq!(data, PAYLOAD);
    })
    .await
    .unwrap();
}

pub async fn closed(client: &mut Client) {
    let result = timeout(DEADLINE, client.read(&mut [0]))
        .await
        .expect("rejected stream remained open");
    assert!(result.is_err() || result.unwrap() == 0);
}
