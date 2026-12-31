use axum::{
    Json, Router,
    extract::{Query, State},
    routing::{get, post},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha224, Sha256};
use soo::{
    config::{Config, ProxyProtocolMode},
    daemon,
    journal::Journal,
    model::{Endpoint, Host},
    protocol,
};
use std::{
    collections::HashMap,
    net::SocketAddr,
    path::{Path, PathBuf},
    process::Stdio,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU16, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream, UdpSocket},
    process::{Child, Command},
    sync::Notify,
    task::{JoinHandle, JoinSet},
    time::timeout,
};

pub mod redis_recovery;

pub const BYTES_PER_CONNECTION: usize = 8 * 1024 * 1024;
const UUID: &str = "00112233-4455-4677-8899-aabbccddeeff";
const USER_ID: u64 = 7;
const CARRIER_ID: u64 = 900_001;
const KEY: &str = "synthetic-runtime-key";

#[derive(Clone, Copy)]
pub enum Case {
    VmessAes,
    VmessChacha,
    Ssr,
    Trojan,
}
impl Case {
    pub fn name(self) -> &'static str {
        match self {
            Self::VmessAes => "vmess-aes-128-gcm",
            Self::VmessChacha => "vmess-chacha20-poly1305",
            Self::Ssr => "ssr-chacha20-ietf-auth_aes128_sha1-tls1.2_ticket_auth",
            Self::Trojan => "trojan-tls",
        }
    }
    fn protocol(self) -> &'static str {
        match self {
            Self::VmessAes | Self::VmessChacha => "vmess",
            Self::Ssr => "ssr",
            Self::Trojan => "trojan",
        }
    }
    fn node(self) -> Value {
        let (sort, server) = match self {
            Self::VmessAes | Self::VmessChacha => (11, "localhost;443;0;tcp"),
            Self::Ssr => (0, "localhost"),
            Self::Trojan => (14, "localhost;port=443"),
        };
        json!({"ret":1,"data":{"sort":sort,"mu_only":1,"type":"ss-panel-v3-mod_Uim","node_speedlimit":0,"server":server}})
    }
    fn users(self) -> Value {
        let mut users = vec![json!({"id":USER_ID,"is_multi_user":0,"uuid":UUID,
            "sha224uuid":hex::encode(Sha224::digest(UUID.as_bytes())),"passwd":"local-user-fixture",
            "node_speedlimit":0,"node_connector":0,"forbidden_ip":"","forbidden_port":"","disconnect_ip":""})];
        if matches!(self, Self::Ssr) {
            users.push(json!({"id":CARRIER_ID,"is_multi_user":2,"passwd":"local-carrier-fixture",
                "method":"chacha20-ietf","protocol":"auth_aes128_sha1","obfs":"tls1.2_ticket_auth","protocol_param":"","obfs_param":""}));
        }
        json!({"ret":1,"data":users})
    }
    fn proxy(self, port: u16, fingerprint: &str) -> String {
        let common = format!(
            "  - name: soo-runtime\n    type: {}\n    server: 127.0.0.1\n    port: {port}\n    udp: true\n",
            self.protocol()
        );
        let options = match self {
            Self::VmessAes | Self::VmessChacha => format!(
                "    uuid: {UUID}\n    alterId: 0\n    cipher: {}\n    network: tcp\n    packet-encoding: \"\"\n    global-padding: false\n    authenticated-length: false\n",
                if matches!(self, Self::VmessAes) {
                    "aes-128-gcm"
                } else {
                    "chacha20-poly1305"
                }
            ),
            Self::Ssr => format!(
                "    cipher: chacha20-ietf\n    password: local-carrier-fixture\n    protocol: auth_aes128_sha1\n    protocol-param: '{USER_ID}:local-user-fixture'\n    obfs: tls1.2_ticket_auth\n"
            ),
            Self::Trojan => format!(
                "    password: {UUID}\n    sni: localhost\n    fingerprint: '{fingerprint}'\n    skip-cert-verify: false\n"
            ),
        };
        common + &options
    }
}

struct PanelState {
    case: Case,
    listen_port: AtomicU16,
    traffic: Mutex<Vec<Value>>,
}
pub struct Panel {
    pub url: String,
    state: Arc<PanelState>,
    task: JoinHandle<()>,
}
fn authorize(query: &HashMap<String, String>) {
    assert_eq!(query.get("key").map(String::as_str), Some(KEY));
    assert_eq!(query.get("node_id").map(String::as_str), Some("42"));
}
async fn node(
    State(state): State<Arc<PanelState>>,
    Query(query): Query<HashMap<String, String>>,
) -> Json<Value> {
    authorize(&query);
    let mut response = state.case.node();
    let port = state.listen_port.load(Ordering::SeqCst);
    response["data"]["server"] = json!(match state.case {
        Case::VmessAes | Case::VmessChacha => format!("localhost;{port};0;tcp"),
        Case::Ssr => "localhost".to_string(),
        Case::Trojan => format!("localhost;port={port}"),
    });
    Json(response)
}
async fn users(
    State(state): State<Arc<PanelState>>,
    Query(query): Query<HashMap<String, String>>,
) -> Json<Value> {
    authorize(&query);
    let mut response = state.case.users();
    for row in response["data"].as_array_mut().unwrap() {
        if row["is_multi_user"] == 2 {
            row["port"] = json!(state.listen_port.load(Ordering::SeqCst));
        }
    }
    Json(response)
}
async fn ack(Query(query): Query<HashMap<String, String>>) -> Json<Value> {
    authorize(&query);
    Json(json!({"ret":1,"data":"ok"}))
}
async fn traffic(
    State(state): State<Arc<PanelState>>,
    Query(query): Query<HashMap<String, String>>,
    Json(body): Json<Value>,
) -> Json<Value> {
    authorize(&query);
    let rows = body["data"].as_array().unwrap();
    for row in rows {
        assert_eq!(row.as_object().unwrap().len(), 3);
        assert_eq!(
            row["user_id"].as_u64(),
            Some(USER_ID),
            "carrier or unknown identity billed"
        );
        assert!(row["u"].as_u64().is_some() && row["d"].as_u64().is_some());
    }
    state.traffic.lock().unwrap().push(body);
    Json(json!({"ret":1,"data":"ok"}))
}
impl Panel {
    async fn new(case: Case) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let state = Arc::new(PanelState {
            case,
            listen_port: AtomicU16::new(443),
            traffic: Mutex::new(Vec::new()),
        });
        let app = Router::new()
            .route("/mod_mu/nodes/42/info", get(node).post(ack))
            .route("/mod_mu/users", get(users))
            .route("/mod_mu/users/traffic", post(traffic))
            .route("/mod_mu/users/aliveip", post(ack))
            .with_state(state.clone());
        let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Self { url, state, task }
    }
    pub fn traffic(&self) -> Vec<Value> {
        self.state.traffic.lock().unwrap().clone()
    }
    pub fn totals(&self) -> (u64, u64) {
        self.traffic()
            .iter()
            .flat_map(|v| v["data"].as_array().unwrap())
            .fold((0, 0), |(u, d), v| {
                assert_eq!(v["user_id"].as_u64(), Some(USER_ID));
                (u + v["u"].as_u64().unwrap(), d + v["d"].as_u64().unwrap())
            })
    }
}
impl Drop for Panel {
    fn drop(&mut self) {
        self.task.abort();
    }
}

#[derive(Default)]
struct Events {
    lines: Mutex<Vec<String>>,
    changed: Notify,
}
pub struct Process {
    child: Child,
    control: TcpStream,
    reader: JoinHandle<()>,
    events: Arc<Events>,
}
impl Process {
    pub async fn wait_event(&self, event: &str, count: usize) {
        timeout(Duration::from_secs(15), async {
            loop {
                let notified = self.events.changed.notified();
                let seen = self
                    .events
                    .lines
                    .lock()
                    .unwrap()
                    .iter()
                    .filter(|line| {
                        serde_json::from_str::<Value>(line)
                            .ok()
                            .is_some_and(|v| v["fields"]["event"] == event)
                    })
                    .count();
                if seen >= count {
                    return;
                }
                notified.await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("missing event {event}"));
    }
    async fn start(config: &Path, log_path: Option<&Path>, redis_url: Option<&str>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut log = log_path.map(|path| {
            std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)
                .unwrap()
        });
        let stderr = log.as_ref().map_or_else(Stdio::inherit, |file| {
            Stdio::from(file.try_clone().unwrap())
        });
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "runtime_daemon_process_helper",
                "--nocapture",
                "--format=terse",
                "--test-threads=1",
            ])
            .env("SOO_RUNTIME_CONFIG", config)
            .env(
                "SOO_RUNTIME_CONTROL",
                listener.local_addr().unwrap().to_string(),
            )
            .env("SOO_RUNTIME_KEY", KEY)
            .env("SOO_RUNTIME_REDIS_URL", redis_url.unwrap_or(""))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(stderr)
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let events = Arc::new(Events::default());
        let captured = events.clone();
        let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
        let reader = tokio::spawn(async move {
            while let Ok(Some(line)) = lines.next_line().await {
                if let Some(file) = &mut log {
                    use std::io::Write;
                    writeln!(file, "{line}").unwrap();
                    file.flush().unwrap();
                }
                captured.lines.lock().unwrap().push(line);
                captured.changed.notify_waiters();
            }
        });
        let (control, _) = timeout(Duration::from_secs(15), listener.accept())
            .await
            .unwrap()
            .unwrap();
        let process = Self {
            child,
            control,
            reader,
            events,
        };
        timeout(Duration::from_secs(15), async {
            loop {
                let notified = process.events.changed.notified();
                if process.events.lines.lock().unwrap().iter().any(|line| {
                    serde_json::from_str::<Value>(line)
                        .ok()
                        .is_some_and(|v| v["fields"]["event"] == "listening")
                }) {
                    break;
                }
                notified.await;
            }
        })
        .await
        .unwrap_or_else(|_| {
            panic!(
                "daemon startup failed: {:?}",
                process.events.lines.lock().unwrap()
            )
        });
        process
    }
    pub async fn stop(mut self) {
        self.control.write_u8(1).await.unwrap();
        let status = timeout(Duration::from_secs(30), self.child.wait())
            .await
            .expect("daemon shutdown deadline")
            .unwrap();
        self.reader.await.unwrap();
        assert!(
            status.success(),
            "daemon failed: {:?}",
            self.events.lines.lock().unwrap()
        );
    }
}

pub struct Fixture {
    files: tempfile::TempDir,
    config_path: PathBuf,
    config: Config,
    case: Case,
    binary: PathBuf,
    fingerprint: String,
    log_directory: Option<PathBuf>,
    redis_url: Option<String>,
    pub panel: Panel,
}
impl Fixture {
    pub fn use_panel_port(&mut self) {
        self.use_flat_config(false, false, false);
        self.panel
            .state
            .listen_port
            .store(self.config.server.listen.port(), Ordering::SeqCst);
        let text = std::fs::read_to_string(&self.config_path).unwrap();
        let text = text
            .replace(
                &format!("soo_listen_port={}\n", self.config.server.listen.port()),
                "",
            )
            .replace("check_interval=60\n", "check_interval=1\n");
        std::fs::write(&self.config_path, text).unwrap();
        let resolved = Config::load(&self.config_path).unwrap();
        assert!(resolved.server.port_from_panel);
        assert_eq!(resolved.server.listen, "127.0.0.1:0".parse().unwrap());
    }
    pub fn change_panel_port(&self, port: u16) {
        self.panel.state.listen_port.store(port, Ordering::SeqCst);
    }
    pub async fn new(case: Case, binary: &Path) -> Self {
        Self::with_proxy(case, binary, ProxyProtocolMode::Disabled, 120).await
    }
    pub async fn new_ssr_proxy(binary: &Path) -> Self {
        Self::with_proxy(Case::Ssr, binary, ProxyProtocolMode::Required, 120).await
    }
    pub async fn new_optional_proxy(case: Case, binary: &Path) -> Self {
        Self::with_proxy(case, binary, ProxyProtocolMode::Optional, 120).await
    }
    pub async fn new_sustained(case: Case, binary: &Path) -> Self {
        Self::with_proxy(case, binary, ProxyProtocolMode::Disabled, 5).await
    }
    async fn with_proxy(
        case: Case,
        binary: &Path,
        mode: ProxyProtocolMode,
        report_secs: u64,
    ) -> Self {
        let files = tempfile::tempdir().unwrap();
        let panel = Panel::new(case).await;
        let cert = rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
        std::fs::write(files.path().join("server.pem"), cert.cert.pem()).unwrap();
        std::fs::write(
            files.path().join("server.key"),
            cert.signing_key.serialize_pem(),
        )
        .unwrap();
        let fingerprint = hex::encode(Sha256::digest(cert.cert.der()));
        let reservation = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = reservation.local_addr().unwrap();
        // SSR binds UDP at the same address. Verify both are available while reserved.
        let udp_reservation = UdpSocket::bind(address).await.unwrap();
        let config_path = files.path().join("soo.toml");
        let proxy_config = match mode {
            ProxyProtocolMode::Disabled => "",
            ProxyProtocolMode::Required => {
                "[server.proxy_protocol]\nmode='required'\ntrusted_cidrs=['127.0.0.1/32']\n"
            }
            ProxyProtocolMode::Optional => "[server.proxy_protocol]\nmode='optional'\n",
        };
        std::fs::write(
            &config_path,
            format!(
                r#"
[panel]
base_url='{}'
key_env='SOO_RUNTIME_KEY'
node_id=42
request_timeout_secs=5
sync_secs=60
report_secs={report_secs}
stale_secs=180
allow_http_loopback=true
[server]
listen='{address}'
protocol='{}'
certificate='server.pem'
private_key='server.key'
max_connections=64
handshake_timeout_secs=15
connect_timeout_secs=15
idle_timeout_secs=60
max_udp_targets=8
max_udp_sockets=16
block_private_addresses=false
{proxy_config}
[state]
database='traffic.sqlite3'
"#,
                panel.url,
                case.protocol()
            ),
        )
        .unwrap();
        let config = Config::load(&config_path).unwrap();
        drop((reservation, udp_reservation));
        Self {
            files,
            config_path,
            config,
            case,
            binary: binary.to_owned(),
            fingerprint,
            log_directory: None,
            redis_url: None,
            panel,
        }
    }
    pub async fn start(&self) -> Process {
        let log = self
            .log_directory
            .as_ref()
            .map(|dir| dir.join("daemon.log"));
        Process::start(&self.config_path, log.as_deref(), self.redis_url.as_deref()).await
    }
    pub fn use_flat_config(&mut self, tcp: bool, udp: bool, force: bool) {
        let server_type = match self.case {
            Case::VmessAes | Case::VmessChacha => "v2ray",
            Case::Ssr => "ssr",
            Case::Trojan => "trojan",
        };
        self.config_path = self.files.path().join("soo.conf");
        std::fs::write(&self.config_path, format!(
            "type=sspanel-uim\napi=webapi\nserver_type={server_type}\nnode_id=42\nwebapi_url={}\nwebapi_key={KEY}\nlisten=127.0.0.1\nsoo_listen_port={}\nsoo_state_database=traffic.sqlite3\ncert_file=server.pem\nkey_file=server.key\nssr_cid_limit=false\nproxy_protocol={tcp}\nudp_proxy_protocol={udp}\nforce_proxy_protocol={force}\ncheck_interval=60\nsubmit_interval={}\nsoo_request_timeout_secs=5\nsoo_stale_secs=180\nsoo_allow_http_loopback=true\nban_private_ip=false\ntcp_timeout=1\nudp_timeout=1\nsoo_max_connections=64\nsoo_handshake_timeout_secs=15\nsoo_connect_timeout_secs=15\nsoo_max_udp_targets=8\nsoo_max_udp_sockets=16\n", self.panel.url, self.config.server.listen.port(), self.config.panel.report_secs
        )).unwrap();
        self.config = Config::load(&self.config_path).unwrap();
    }
    pub fn enable_redis(&mut self, url: String) {
        self.enable_redis_in_namespace(url, "runtime-redis-fallback");
    }
    fn enable_redis_in_namespace(&mut self, url: String, namespace: &str) {
        use std::io::Write;
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(&self.config_path)
            .unwrap();
        writeln!(file, "\n[distributed]\nurl_env='SOO_RUNTIME_REDIS_URL'\nnamespace='{namespace}'\nlease_secs=10\ntimeout_secs=2\nmax_connections_per_user=16").unwrap();
        self.config = Config::load(&self.config_path).unwrap();
        self.redis_url = Some(url);
    }
    pub fn capture_logs(&mut self, directory: &Path) {
        std::fs::create_dir_all(directory).unwrap();
        self.log_directory = Some(directory.to_owned());
    }
    pub fn address(&self) -> SocketAddr {
        self.config.server.listen
    }
    pub fn assert_empty_journal(&self) {
        let journal =
            Journal::open(&self.config.state.database, &daemon::scope(&self.config)).unwrap();
        let summary = journal.summary().unwrap();
        assert_eq!((summary.pending, summary.quarantined), (0, 0));
    }
    pub async fn peer(&self) -> Peer {
        self.peer_via_port(self.config.server.listen.port()).await
    }
    pub async fn peer_via_port(&self, proxy_port: u16) -> Peer {
        let reservation = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = reservation.local_addr().unwrap();
        let dir = self.files.path().join(format!("mihomo-{}", address.port()));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("mihomo.yaml");
        std::fs::write(&path,format!("mixed-port: {}\nallow-lan: false\nbind-address: 127.0.0.1\nmode: rule\nlog-level: warning\nipv6: false\nproxies:\n{}rules:\n  - MATCH,soo-runtime\n",address.port(),self.case.proxy(proxy_port,&self.fingerprint))).unwrap();
        drop(reservation);
        let log = std::fs::File::create(
            self.log_directory
                .as_ref()
                .unwrap_or(&dir)
                .join(format!("client-{}.log", address.port())),
        )
        .unwrap();
        let mut child = Command::new(&self.binary)
            .arg("-d")
            .arg(dir)
            .arg("-f")
            .arg(path)
            .stdin(Stdio::null())
            .stdout(log.try_clone().unwrap())
            .stderr(log)
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        timeout(Duration::from_secs(15), async {
            loop {
                if TcpStream::connect(address).await.is_ok() {
                    break;
                }
                assert!(
                    child.try_wait().unwrap().is_none(),
                    "independent client exited during startup"
                );
                tokio::time::sleep(Duration::from_millis(40)).await;
            }
        })
        .await
        .expect("independent client startup deadline");
        Peer { child, address }
    }
}
pub struct Peer {
    child: Child,
    pub address: SocketAddr,
}
impl Peer {
    pub async fn stop(&mut self) {
        self.child.kill().await.unwrap();
        self.child.wait().await.unwrap();
    }
}

/// Local TCP relay prepending one header before the independent client's
/// untouched protocol handshake. Cancellation also drops all owned relays.
pub struct ProxyStreamRelay {
    pub address: SocketAddr,
    task: JoinHandle<()>,
}
impl ProxyStreamRelay {
    pub async fn start(server: SocketAddr, version: u8) -> Self {
        assert!(server.ip().is_loopback());
        let SocketAddr::V4(destination) = server else {
            panic!("this fixture requires IPv4 loopback")
        };
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let task = tokio::spawn(async move {
            let mut jobs = JoinSet::new();
            loop {
                tokio::select! {
                    accepted = listener.accept() => {
                        let (mut client, peer) = accepted.unwrap();
                        jobs.spawn(async move {
                            let mut backend = TcpStream::connect(server).await.unwrap();
                            backend.set_nodelay(true).unwrap();
                            let header = match version {
                                1 => format!("PROXY TCP4 192.0.2.7 {} {} {}\r\n", destination.ip(), peer.port(), destination.port()).into_bytes(),
                                2 => {
                                    let mut header = b"\r\n\r\n\0\r\nQUIT\n".to_vec();
                                    header.extend_from_slice(&[0x21, 0x11, 0, 12]);
                                    header.extend_from_slice(&[192, 0, 2, 7]);
                                    header.extend_from_slice(&destination.ip().octets());
                                    header.extend_from_slice(&peer.port().to_be_bytes());
                                    header.extend_from_slice(&destination.port().to_be_bytes());
                                    header
                                }
                                _ => panic!("unsupported test header version"),
                            };
                            backend.write_all(&header).await.unwrap();
                            // Clients may close without TLS close_notify after all payloads
                            // have been verified. The payload/accounting assertions own success.
                            let _ = tokio::io::copy_bidirectional(&mut client, &mut backend).await;
                        });
                    }
                    done = jobs.join_next(), if !jobs.is_empty() => { done.unwrap().unwrap(); }
                }
            }
        });
        Self { address, task }
    }
    pub async fn stop(mut self) {
        self.task.abort();
        if let Err(error) = (&mut self.task).await {
            assert!(error.is_cancelled(), "TCP test relay panicked: {error}");
        }
    }
}
impl Drop for ProxyStreamRelay {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// One sequential test flow. Adds v2 IPv4/DGRAM headers to every packet, or
/// alternates direct/v2/direct on one backend socket; replies use the real peer.
pub struct ProxyDatagramRelay {
    pub address: SocketAddr,
    task: JoinHandle<(usize, usize, usize)>,
}
impl ProxyDatagramRelay {
    pub async fn start(server: SocketAddr, packets: usize) -> Self {
        Self::with_mixed_packets(server, packets, false).await
    }
    pub async fn start_mixed(server: SocketAddr, packets: usize) -> Self {
        Self::with_mixed_packets(server, packets, true).await
    }
    async fn with_mixed_packets(server: SocketAddr, packets: usize, mixed: bool) -> Self {
        assert!(server.ip().is_loopback());
        let SocketAddr::V4(destination) = server else {
            panic!("this fixture requires an IPv4 loopback server")
        };
        let frontend = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let address = frontend.local_addr().unwrap();
        let backend = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        backend.connect(server).await.unwrap();
        let task = tokio::spawn(async move {
            let mut input = [0; 65536];
            let mut response = [0; 65536];
            let mut received = 0;
            let mut returned = 0;
            let mut header_bytes = 0;
            for _ in 0..packets {
                let (size, peer) = frontend.recv_from(&mut input).await.unwrap();
                assert!(peer.ip().is_loopback());
                let mut packet = b"\r\n\r\n\0\r\nQUIT\n".to_vec();
                packet.extend_from_slice(&[0x21, 0x12, 0, 12]);
                // A documentation-only address proves the response must use the
                // actual relay peer instead of trying to reach the asserted IP.
                packet.extend_from_slice(&[192, 0, 2, 7]);
                packet.extend_from_slice(&destination.ip().octets());
                packet.extend_from_slice(&peer.port().to_be_bytes());
                packet.extend_from_slice(&destination.port().to_be_bytes());
                assert_eq!(packet.len(), 28);
                if mixed && received % 2 == 0 {
                    packet.clear();
                }
                header_bytes += packet.len();
                packet.extend_from_slice(&input[..size]);
                assert_eq!(backend.send(&packet).await.unwrap(), packet.len());
                received += 1;
                let size = backend.recv(&mut response).await.unwrap();
                assert_eq!(
                    frontend.send_to(&response[..size], peer).await.unwrap(),
                    size
                );
                returned += 1;
            }
            (received, returned, header_bytes)
        });
        Self { address, task }
    }
    pub async fn finish(mut self) -> (usize, usize, usize) {
        timeout(Duration::from_secs(5), &mut self.task)
            .await
            .expect("PROXY v2 relay completion deadline")
            .unwrap()
    }
}
impl Drop for ProxyDatagramRelay {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn socks(mixed: SocketAddr, command: u8, dest: SocketAddr) -> (TcpStream, SocketAddr) {
    let mut stream = TcpStream::connect(mixed).await.unwrap();
    stream.set_nodelay(true).unwrap();
    stream.write_all(&[5, 1, 0]).await.unwrap();
    let mut method = [0; 2];
    stream.read_exact(&mut method).await.unwrap();
    assert_eq!(method, [5, 0]);
    stream.write_all(&[5, command, 0]).await.unwrap();
    protocol::write_endpoint(
        &mut stream,
        &Endpoint {
            host: Host::Ip(dest.ip()),
            port: dest.port(),
        },
    )
    .await
    .unwrap();
    let mut reply = [0; 3];
    stream.read_exact(&mut reply).await.unwrap();
    assert_eq!(reply, [5, 0, 0]);
    let endpoint = protocol::read_endpoint(&mut stream).await.unwrap();
    let Host::Ip(mut ip) = endpoint.host else {
        panic!("expected literal SOCKS reply")
    };
    if ip.is_unspecified() {
        ip = mixed.ip();
    }
    (stream, SocketAddr::new(ip, endpoint.port))
}

pub async fn performance(mixed: SocketAddr, concurrency: usize) -> Value {
    let echo = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let target = echo.local_addr().unwrap();
    let backend = tokio::spawn(async move {
        let mut jobs = JoinSet::new();
        for _ in 0..concurrency {
            let (mut stream, _) = echo.accept().await.unwrap();
            stream.set_nodelay(true).unwrap();
            jobs.spawn(async move {
                let (mut r, mut w) = stream.split();
                tokio::io::copy(&mut r, &mut w).await.unwrap()
            });
        }
        let mut totals = Vec::new();
        while let Some(done) = jobs.join_next().await {
            totals.push(done.unwrap());
        }
        totals
    });
    let abort = backend.abort_handle();
    struct Abort(tokio::task::AbortHandle);
    impl Drop for Abort {
        fn drop(&mut self) {
            self.0.abort();
        }
    }
    let _guard = Abort(abort);
    let payload = Arc::new(
        (0..BYTES_PER_CONNECTION)
            .map(|i| (i % 251) as u8)
            .collect::<Vec<_>>(),
    );
    let mut clients = Vec::new();
    for _ in 0..concurrency {
        clients.push(socks(mixed, 1, target).await.0);
    }
    let started = Instant::now();
    let mut jobs = JoinSet::new();
    for mut client in clients {
        let payload = payload.clone();
        jobs.spawn(async move {
            let (mut read, mut write) = client.split();
            let upload = async {
                write.write_all(&payload).await.unwrap();
                write.flush().await.unwrap();
            };
            let download = async {
                let mut received = 0;
                let mut buffer = [0; 16384];
                while received < payload.len() {
                    let length = (payload.len() - received).min(buffer.len());
                    read.read_exact(&mut buffer[..length]).await.unwrap();
                    assert_eq!(
                        &buffer[..length],
                        &payload[received..received + length],
                        "echo payload corrupted"
                    );
                    received += length;
                }
            };
            tokio::join!(upload, download);
        });
    }
    while let Some(done) = jobs.join_next().await {
        done.unwrap();
    }
    let elapsed = started.elapsed();
    let bytes = concurrency as u64 * BYTES_PER_CONNECTION as u64;
    let echoed = timeout(Duration::from_secs(15), backend)
        .await
        .expect("echo close deadline")
        .unwrap();
    assert_eq!(echoed.len(), concurrency);
    assert!(echoed.iter().all(|n| *n == BYTES_PER_CONNECTION as u64));
    json!({"connections":concurrency,"bytes_per_connection_each_direction":BYTES_PER_CONNECTION,
        "upload_bytes":bytes,"download_bytes":bytes,"elapsed_seconds":elapsed.as_secs_f64(),
        "effective_upload_plus_download_mbps":bytes as f64*2.0*8.0/elapsed.as_secs_f64()/1_000_000.0})
}

pub async fn udp_echo(mixed: SocketAddr) -> u64 {
    let echo = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let target = echo.local_addr().unwrap();
    let payloads = [b"one".to_vec(), vec![0x5a; 1234], b"three".to_vec()];
    let backend = tokio::spawn(async move {
        let mut buf = [0; 4096];
        for _ in 0..3 {
            let (n, from) = echo.recv_from(&mut buf).await.unwrap();
            echo.send_to(&buf[..n], from).await.unwrap();
        }
    });
    struct Abort(tokio::task::AbortHandle);
    impl Drop for Abort {
        fn drop(&mut self) {
            self.0.abort();
        }
    }
    let _guard = Abort(backend.abort_handle());
    let (control, relay) = socks(mixed, 3, "127.0.0.1:0".parse().unwrap()).await;
    let udp = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    udp.connect(relay).await.unwrap();
    let mut total = 0;
    for payload in payloads {
        let mut packet = vec![0, 0, 0];
        protocol::write_endpoint(
            &mut packet,
            &Endpoint {
                host: Host::Ip(target.ip()),
                port: target.port(),
            },
        )
        .await
        .unwrap();
        packet.extend_from_slice(&payload);
        assert_eq!(udp.send(&packet).await.unwrap(), packet.len());
        let mut buf = [0; 4096];
        let n = udp.recv(&mut buf).await.unwrap();
        assert_eq!(&buf[..3], &[0, 0, 0]);
        let mut received = &buf[3..n];
        let address = protocol::read_endpoint(&mut received).await.unwrap();
        assert_eq!(
            address,
            Endpoint {
                host: Host::Ip(target.ip()),
                port: target.port()
            }
        );
        assert_eq!(received, payload);
        total += payload.len() as u64;
    }
    drop(control);
    backend.await.unwrap();
    total
}

pub struct SustainedSample {
    pub bytes_each_direction: u64,
    pub evidence: Value,
}

/// An explicitly bounded TCP load sample. Rotate every 8 MiB so every VMess
/// connection stays well below its 16-bit frame sequence limit.
pub async fn sustained_load(
    mixed: SocketAddr,
    concurrency: usize,
    duration: Duration,
) -> SustainedSample {
    let echo = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let target = echo.local_addr().unwrap();
    let stop = tokio_util::sync::CancellationToken::new();
    let stopped = stop.clone();
    let backend = tokio::spawn(async move {
        let mut jobs = JoinSet::new();
        let mut completed = 0u64;
        let mut bytes = 0u64;
        loop {
            tokio::select! {
                biased;
                _=stopped.cancelled()=>break,
                done=jobs.join_next(),if !jobs.is_empty()=>{
                    bytes+=done.unwrap().unwrap(); completed+=1;
                },
                accepted=echo.accept()=>{
                    let(mut stream,_)=accepted.unwrap();
                    stream.set_nodelay(true).unwrap();
                    jobs.spawn(async move{
                        let(mut read,mut write)=stream.split();
                        tokio::io::copy(&mut read,&mut write).await.unwrap()
                    });
                },
            }
        }
        while let Some(done) = jobs.join_next().await {
            bytes += done.unwrap();
            completed += 1;
        }
        (completed, bytes)
    });
    struct Abort(tokio::task::AbortHandle);
    impl Drop for Abort {
        fn drop(&mut self) {
            self.0.abort();
        }
    }
    let _guard = Abort(backend.abort_handle());
    let payload = Arc::new(
        (0..BYTES_PER_CONNECTION)
            .map(|i| (i % 251) as u8)
            .collect::<Vec<_>>(),
    );
    let mut clients = Vec::new();
    for _ in 0..concurrency {
        clients.push(socks(mixed, 1, target).await.0);
    }
    let started = Instant::now();
    let deadline = started + duration;
    let mut workers = JoinSet::new();
    for first in clients {
        let payload = payload.clone();
        workers.spawn(async move {
            let mut next = Some(first);
            let mut completed = 0u64;
            loop {
                let mut client = if let Some(first) = next.take() {
                    first
                } else {
                    socks(mixed, 1, target).await.0
                };
                let (mut read, mut write) = client.split();
                let upload = async {
                    write.write_all(&payload).await.unwrap();
                    write.flush().await.unwrap();
                };
                let download = async {
                    let mut received = 0;
                    let mut buffer = [0; 16384];
                    while received < payload.len() {
                        let length = (payload.len() - received).min(buffer.len());
                        read.read_exact(&mut buffer[..length]).await.unwrap();
                        assert_eq!(
                            &buffer[..length],
                            &payload[received..received + length],
                            "sustained echo payload corrupted"
                        );
                        received += length;
                    }
                };
                tokio::join!(upload, download);
                drop(client);
                completed += 1;
                if Instant::now() >= deadline {
                    break;
                }
            }
            completed
        });
    }
    let mut completed = 0u64;
    while let Some(worker) = workers.join_next().await {
        completed += worker.unwrap();
    }
    let elapsed = started.elapsed();
    assert!(elapsed >= duration);
    let bytes = completed * BYTES_PER_CONNECTION as u64;
    stop.cancel();
    let echoed = timeout(Duration::from_secs(15), backend)
        .await
        .expect("sustained echo shutdown deadline")
        .unwrap();
    assert_eq!(echoed, (completed, bytes));
    SustainedSample {
        bytes_each_direction: bytes,
        evidence: json!({
            "target_duration_seconds":duration.as_secs_f64(),
            "elapsed_seconds":elapsed.as_secs_f64(), "concurrent_workers":concurrency,
            "completed_connections":completed,"bytes_per_connection_each_direction":BYTES_PER_CONNECTION,
            "upload_bytes":bytes,"download_bytes":bytes,
            "effective_upload_plus_download_mbps":bytes as f64*16.0/elapsed.as_secs_f64()/1_000_000.0,
            "measurement":"initial connections and process startup excluded; connection rotation, verified application payload and completion of in-flight transfers included"
        }),
    }
}

pub fn metadata(binary: &Path) -> Value {
    fn output(mut command: std::process::Command) -> String {
        let result = command.output().unwrap();
        assert!(result.status.success());
        String::from_utf8(result.stdout).unwrap().trim().to_owned()
    }
    let mut rustc = std::process::Command::new("rustc");
    rustc.arg("-vV");
    let mut client = std::process::Command::new(binary);
    client.arg("-v");
    let mut git = std::process::Command::new("git");
    git.args(["rev-parse", "HEAD"]);
    #[cfg(windows)]
    let cpu = {
        let mut cmd = std::process::Command::new("powershell.exe");
        cmd.args(["-NoProfile","-Command","Get-CimInstance Win32_Processor | Select-Object Name,NumberOfCores,NumberOfLogicalProcessors | ConvertTo-Json -Compress"]);
        output(cmd)
    };
    #[cfg(not(windows))]
    let cpu = std::fs::read_to_string("/proc/cpuinfo")
        .unwrap_or_else(|_| "CPU description unavailable".into());
    json!({"rustc":output(rustc),"git_head":output(git),"debug_assertions":cfg!(debug_assertions),
        "os":std::env::consts::OS,"architecture":std::env::consts::ARCH,
        "available_parallelism":std::thread::available_parallelism().unwrap().get(),"cpu":cpu,
        "client_version":output(client),"client_sha256":hex::encode(Sha256::digest(std::fs::read(binary).unwrap()))})
}
