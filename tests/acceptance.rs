//! Full daemon acceptance in isolated child processes; every endpoint and key is synthetic.
use axum::{
    Json, Router,
    extract::{Query, State},
    routing::{get, post},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha224};
use soo::{
    config::Config,
    daemon,
    journal::{Journal, JournalError},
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
        atomic::{AtomicBool, AtomicU8, AtomicU16, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream, UdpSocket},
    process::{Child, Command},
    sync::{Notify, Semaphore},
    task::JoinHandle,
    time::timeout,
};
use tokio_rustls::{TlsConnector, client::TlsStream};
use tokio_util::sync::CancellationToken;
use tracing_subscriber::{filter::Targets, prelude::*};

const UUID: &str = "00000000-0000-4000-8000-000000000007";

fn credential() -> String {
    hex::encode(Sha224::digest(UUID.as_bytes()))
}

// A real process receives its key only through Command::env. The local control
// socket drives the same CancellationToken shutdown path used by the CLI.
#[tokio::test]
async fn daemon_process_helper() {
    let Some(path) = std::env::var_os("SOO_ACCEPTANCE_CONFIG") else {
        return;
    };
    tracing_subscriber::registry()
        .with(
            tracing_subscriber::fmt::layer()
                .json()
                .with_target(false)
                .with_filter(Targets::new().with_target("soo", tracing::Level::INFO)),
        )
        .init();
    let mut control = TcpStream::connect(std::env::var("SOO_ACCEPTANCE_CONTROL").unwrap())
        .await
        .unwrap();
    let shutdown = CancellationToken::new();
    if std::env::var("SOO_ACCEPTANCE_ABORT").as_deref() == Ok("1") {
        let config = Config::load(Path::new(&path)).unwrap();
        let address = config.server.listen;
        {
            let running = daemon::run(config, shutdown);
            tokio::pin!(running);
            tokio::select! {_=control.read_u8()=>{},result=&mut running=>panic!("daemon unexpectedly returned: {result:?}")}
        }
        // Verify the listener is released before this process exits, not by OS teardown.
        timeout(Duration::from_secs(2), async {
            loop {
                if TcpListener::bind(address).await.is_ok() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("dropped daemon retained listener");
        return;
    }
    let signal = shutdown.clone();
    let control_task = tokio::spawn(async move {
        let _ = control.read_u8().await;
        signal.cancel();
    });
    let result = daemon::run(Config::load(Path::new(&path)).unwrap(), shutdown).await;
    control_task.abort();
    result.unwrap();
}

#[derive(Default)]
struct Events {
    values: Mutex<Vec<String>>,
    changed: Notify,
}
impl Events {
    async fn wait(&self, event: &str, count: usize) {
        timeout(Duration::from_secs(8), async {
            loop {
                let notified = self.changed.notified();
                if self
                    .values
                    .lock()
                    .unwrap()
                    .iter()
                    .filter(|v| *v == event)
                    .count()
                    >= count
                {
                    return;
                }
                notified.await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("missing daemon event: {event}"));
    }
}

struct Process {
    child: Child,
    control: TcpStream,
    events: Arc<Events>,
    reader: JoinHandle<()>,
}
impl Process {
    async fn start(config: &Path) -> Self {
        Self::start_mode(config, false).await
    }
    async fn start_mode(config: &Path, abort: bool) -> Self {
        let control = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "daemon_process_helper",
                "--nocapture",
                "--format=terse",
                "--test-threads=1",
            ])
            .env("SOO_ACCEPTANCE_CONFIG", config)
            .env("SOO_ACCEPTANCE_ABORT", if abort { "1" } else { "0" })
            .env(
                "SOO_ACCEPTANCE_CONTROL",
                control.local_addr().unwrap().to_string(),
            )
            .env("SOO_ACCEPTANCE_KEY", "synthetic-acceptance-key")
            .env(
                "LOCALAPPDATA",
                config.parent().unwrap().join("automatic-state"),
            )
            .env_remove("SOO_DISABLED_REDIS_ACCEPTANCE_URL")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let events = Arc::new(Events::default());
        let output = child.stdout.take().unwrap();
        let captured = events.clone();
        let reader = tokio::spawn(async move {
            let mut lines = BufReader::new(output).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if let Ok(value) = serde_json::from_str::<Value>(&line)
                    && let Some(event) = value["fields"]["event"].as_str()
                {
                    captured.values.lock().unwrap().push(event.into());
                    captured.changed.notify_waiters();
                }
            }
        });
        let (control, _) = timeout(Duration::from_secs(8), control.accept())
            .await
            .unwrap()
            .unwrap();
        let process = Self {
            child,
            control,
            events,
            reader,
        };
        process.events.wait("listening", 1).await;
        process
    }
    async fn signal_stop(&mut self) {
        self.control.write_u8(1).await.unwrap();
        self.control.flush().await.unwrap();
    }
    async fn wait(mut self) {
        let status = timeout(Duration::from_secs(8), self.child.wait())
            .await
            .unwrap()
            .unwrap();
        assert!(status.success(), "daemon child failed");
        self.reader.await.unwrap();
    }
    async fn stop(mut self) {
        self.signal_stop().await;
        self.wait().await;
    }
}

#[derive(Clone)]
struct AliveReport {
    received: Instant,
    body: Value,
}

struct PanelState {
    keys: Mutex<Vec<String>>,
    node_protocol: AtomicU8,
    listen_port: AtomicU16,
    // 0 = authorized, 1 = disabled node, 2 = failed refresh, 3 = empty user list.
    users: AtomicU8,
    unknown_traffic_response: AtomicBool,
    hold_traffic_response: AtomicBool,
    traffic: Mutex<Vec<Value>>,
    alive: Mutex<Vec<AliveReport>>,
    unknown_alive_response: AtomicBool,
    hold_alive_response: AtomicBool,
    alive_release: Semaphore,
    changed: Notify,
    release: Semaphore,
}
impl Default for PanelState {
    fn default() -> Self {
        Self {
            keys: Mutex::new(Vec::new()),
            node_protocol: AtomicU8::new(14),
            listen_port: AtomicU16::new(443),
            users: AtomicU8::new(0),
            unknown_traffic_response: AtomicBool::new(false),
            hold_traffic_response: AtomicBool::new(false),
            traffic: Mutex::new(Vec::new()),
            alive: Mutex::new(Vec::new()),
            unknown_alive_response: AtomicBool::new(false),
            hold_alive_response: AtomicBool::new(false),
            alive_release: Semaphore::new(0),
            changed: Notify::new(),
            release: Semaphore::new(0),
        }
    }
}
impl PanelState {
    async fn wait_billable(&self) {
        timeout(Duration::from_secs(8), async {
            loop {
                let notified = self.changed.notified();
                if self
                    .traffic
                    .lock()
                    .unwrap()
                    .iter()
                    .any(|body| !body["data"].as_array().unwrap().is_empty())
                {
                    return;
                }
                notified.await;
            }
        })
        .await
        .expect("billable traffic did not arrive");
    }
    fn traffic(&self) -> Vec<Value> {
        self.traffic.lock().unwrap().clone()
    }
    fn alive(&self) -> Vec<Value> {
        self.alive
            .lock()
            .unwrap()
            .iter()
            .map(|report| report.body.clone())
            .collect()
    }
    async fn wait_alive(&self, count: usize) -> Instant {
        timeout(Duration::from_secs(8), async {
            loop {
                let notified = self.changed.notified();
                if let Some(report) = self.alive.lock().unwrap().get(count - 1) {
                    return report.received;
                }
                notified.await;
            }
        })
        .await
        .expect("alive request did not arrive")
    }
    async fn wait_traffic(&self, count: usize) {
        timeout(Duration::from_secs(8), async {
            loop {
                let notified = self.changed.notified();
                if self.traffic.lock().unwrap().len() >= count {
                    return;
                }
                notified.await;
            }
        })
        .await
        .expect("traffic request did not arrive");
    }
}
struct Panel {
    url: String,
    state: Arc<PanelState>,
    task: JoinHandle<()>,
}
impl Panel {
    async fn new() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let state = Arc::new(PanelState::default());
        let app = Router::new()
            .route("/mod_mu/nodes/42/info", get(node).post(ack))
            .route("/mod_mu/users", get(users))
            .route("/mod_mu/users/traffic", post(traffic))
            .route("/mod_mu/users/aliveip", post(alive))
            .with_state(state.clone());
        let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Self { url, state, task }
    }
}
impl Drop for Panel {
    fn drop(&mut self) {
        self.task.abort();
    }
}
async fn node(
    State(state): State<Arc<PanelState>>,
    Query(query): Query<HashMap<String, String>>,
) -> Json<Value> {
    state
        .keys
        .lock()
        .unwrap()
        .push(query.get("key").unwrap().clone());
    let sort = state.node_protocol.load(Ordering::SeqCst);
    let port = state.listen_port.load(Ordering::SeqCst);
    let server = if sort == 11 {
        format!("localhost;{port};0;tcp;;")
    } else {
        format!("localhost;port={port}")
    };
    Json(
        json!({"ret":1,"data":{"sort":sort,"type":"ss-panel-v3-mod_Uim","node_speedlimit":0,"server":server}}),
    )
}
async fn users(
    State(state): State<Arc<PanelState>>,
    Query(query): Query<HashMap<String, String>>,
) -> Json<Value> {
    state
        .keys
        .lock()
        .unwrap()
        .push(query.get("key").unwrap().clone());
    Json(match state.users.load(Ordering::SeqCst) {
        0 => {
            json!({"ret":1,"data":[{"id":7,"is_multi_user":0,"uuid":UUID,"sha224uuid":credential(),"node_speedlimit":0,"node_connector":0,"forbidden_ip":"","forbidden_port":"","disconnect_ip":""}]})
        }
        1 => json!({"ret":1,"data":null}),
        2 => json!({"ret":0}),
        3 => json!({"ret":1,"data":[]}),
        _ => unreachable!(),
    })
}
async fn ack() -> Json<Value> {
    Json(json!({"ret":1,"data":"ok"}))
}
async fn traffic(State(state): State<Arc<PanelState>>, Json(body): Json<Value>) -> Json<Value> {
    let billable = !body["data"].as_array().unwrap().is_empty();
    state.traffic.lock().unwrap().push(body);
    state.changed.notify_waiters();
    if billable && state.hold_traffic_response.load(Ordering::SeqCst) {
        state.release.acquire().await.unwrap().forget();
    }
    if billable && state.unknown_traffic_response.swap(false, Ordering::SeqCst) {
        Json(json!({"unexpected":"response-after-billing"}))
    } else {
        ack().await
    }
}
async fn alive(State(state): State<Arc<PanelState>>, Json(body): Json<Value>) -> Json<Value> {
    state.alive.lock().unwrap().push(AliveReport {
        received: Instant::now(),
        body,
    });
    state.changed.notify_waiters();
    if state.hold_alive_response.load(Ordering::SeqCst) {
        state.alive_release.acquire().await.unwrap().forget();
    }
    if state.unknown_alive_response.swap(false, Ordering::SeqCst) {
        Json(json!({"unexpected":"alive-response"}))
    } else {
        ack().await
    }
}

struct Fixture {
    files: tempfile::TempDir,
    config_path: PathBuf,
    config: Config,
    client: Arc<rustls::ClientConfig>,
    panel: Panel,
}
impl Fixture {
    fn use_panel_port(&mut self) {
        self.panel
            .state
            .listen_port
            .store(self.config.server.listen.port(), Ordering::SeqCst);
        let text = std::fs::read_to_string(&self.config_path).unwrap();
        let text = text.replace(
            &format!("listen='{}'", self.config.server.listen),
            "listen='127.0.0.1:0'\nport_from_panel=true",
        );
        std::fs::write(&self.config_path, text).unwrap();
        assert!(
            Config::load(&self.config_path)
                .unwrap()
                .server
                .port_from_panel
        );
        // Keep the actual panel endpoint for clients; never probe the zero placeholder.
    }
    async fn new(report_secs: u64, routes: Option<&str>) -> Self {
        let files = tempfile::tempdir().unwrap();
        let panel = Panel::new().await;
        let generated = rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
        std::fs::write(files.path().join("certificate.pem"), generated.cert.pem()).unwrap();
        std::fs::write(
            files.path().join("private-key.pem"),
            generated.signing_key.serialize_pem(),
        )
        .unwrap();
        let mut roots = rustls::RootCertStore::empty();
        roots.add(generated.cert.der().clone()).unwrap();
        let client = rustls::ClientConfig::builder_with_provider(Arc::new(
            rustls::crypto::aws_lc_rs::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();
        let reservation = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = reservation.local_addr().unwrap();
        let routes_line = if let Some(routes) = routes {
            std::fs::write(files.path().join("routes.toml"), routes).unwrap();
            "routes='routes.toml'\n"
        } else {
            ""
        };
        let config_path = files.path().join("soo.toml");
        std::fs::write(
            &config_path,
            format!(
                r#"{routes_line}
[panel]
base_url='{}'
key_env='SOO_ACCEPTANCE_KEY'
node_id=42
request_timeout_secs=1
sync_secs=1
report_secs={report_secs}
stale_secs=4
allow_http_loopback=true
[server]
listen='{address}'
certificate='certificate.pem'
private_key='private-key.pem'
max_connections=16
handshake_timeout_secs=1
connect_timeout_secs=1
idle_timeout_secs=15
max_udp_targets=4
max_udp_sockets=8
block_private_addresses=false
[state]
database='traffic.sqlite3'
"#,
                panel.url
            ),
        )
        .unwrap();
        let config = Config::load(&config_path).unwrap();
        drop(reservation);
        Self {
            files,
            config_path,
            config,
            client: Arc::new(client),
            panel,
        }
    }
    async fn start(&self) -> Process {
        Process::start(&self.config_path).await
    }
    async fn connect(&self, target: Endpoint) -> TlsStream<TcpStream> {
        let mut stream = timeout(
            Duration::from_secs(3),
            TlsConnector::from(self.client.clone()).connect(
                "localhost".try_into().unwrap(),
                TcpStream::connect(self.config.server.listen).await.unwrap(),
            ),
        )
        .await
        .unwrap()
        .unwrap();
        stream.write_all(credential().as_bytes()).await.unwrap();
        stream.write_all(b"\r\n\x01").await.unwrap();
        protocol::write_endpoint(&mut stream, &target)
            .await
            .unwrap();
        stream.write_all(b"\r\n").await.unwrap();
        stream.flush().await.unwrap();
        stream
    }
    fn journal(&self) -> Result<Journal, JournalError> {
        Journal::open(&self.config.state.database, &daemon::scope(&self.config))
    }
}
fn endpoint(address: SocketAddr) -> Endpoint {
    Endpoint {
        host: Host::Ip(address.ip()),
        port: address.port(),
    }
}
async fn assert_closed(stream: &mut TlsStream<TcpStream>) {
    let result = timeout(Duration::from_secs(6), stream.read(&mut [0]))
        .await
        .expect("authorization was not revoked");
    assert!(result.is_err() || result.unwrap() == 0);
}
async fn transfer(f: &Fixture) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut client = f.connect(endpoint(listener.local_addr().unwrap())).await;
    let (mut upstream, _) = timeout(Duration::from_secs(2), listener.accept())
        .await
        .unwrap()
        .unwrap();
    client.write_all(b"upload").await.unwrap();
    client.shutdown().await.unwrap();
    let mut bytes = Vec::new();
    timeout(Duration::from_secs(2), upstream.read_to_end(&mut bytes))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(bytes, b"upload");
    upstream.write_all(b"download").await.unwrap();
    upstream.shutdown().await.unwrap();
    bytes.clear();
    timeout(Duration::from_secs(2), client.read_to_end(&mut bytes))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(bytes, b"download");
}

mod alive_acceptance {
    use super::*;

    const PERIOD: Duration = Duration::from_secs(2);
    const KIB: usize = 1024;

    async fn fixture(threshold: u64, request_timeout: u64) -> Fixture {
        let mut f = Fixture::new(PERIOD.as_secs(), None).await;
        let text = std::fs::read_to_string(&f.config_path)
            .unwrap()
            .replace(
                "report_secs=2",
                &format!("report_secs=2\nsubmit_alive_ip_min_traffic={threshold}"),
            )
            .replace(
                "request_timeout_secs=1",
                &format!("request_timeout_secs={request_timeout}"),
            )
            .replace(
                "stale_secs=4",
                &format!("stale_secs={}", 2 * request_timeout + 2),
            )
            .replace("idle_timeout_secs=15", "idle_timeout_secs=60");
        std::fs::write(&f.config_path, text).unwrap();
        f.config = Config::load(&f.config_path).unwrap();
        f
    }

    async fn tcp(f: &Fixture) -> (TlsStream<TcpStream>, TcpStream) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let client = f.connect(endpoint(listener.local_addr().unwrap())).await;
        let (upstream, _) = timeout(Duration::from_secs(2), listener.accept())
            .await
            .unwrap()
            .unwrap();
        (client, upstream)
    }

    async fn udp(f: &Fixture) -> (TlsStream<TcpStream>, UdpSocket) {
        let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let mut stream = timeout(Duration::from_secs(3), async {
            TlsConnector::from(f.client.clone())
                .connect(
                    "localhost".try_into().unwrap(),
                    TcpStream::connect(f.config.server.listen).await.unwrap(),
                )
                .await
                .unwrap()
        })
        .await
        .unwrap();
        stream.write_all(credential().as_bytes()).await.unwrap();
        stream.write_all(b"\r\n\x03").await.unwrap();
        protocol::write_endpoint(&mut stream, &endpoint("0.0.0.0:0".parse().unwrap()))
            .await
            .unwrap();
        stream.write_all(b"\r\n").await.unwrap();
        stream.flush().await.unwrap();
        (stream, socket)
    }

    fn payload(length: usize, sequence: u8) -> Vec<u8> {
        (0..length)
            .map(|index| (index as u8).wrapping_mul(31).wrapping_add(sequence))
            .collect()
    }

    async fn tcp_payload(
        client: &mut TlsStream<TcpStream>,
        upstream: &mut TcpStream,
        upload: usize,
        download: usize,
        sequence: u8,
    ) {
        timeout(Duration::from_secs(2), async {
            let sent = payload(upload, sequence);
            client.write_all(&sent).await.unwrap();
            client.flush().await.unwrap();
            let mut received = vec![0; upload];
            upstream.read_exact(&mut received).await.unwrap();
            assert_eq!(received, sent);
            let sent = payload(download, sequence.wrapping_add(1));
            upstream.write_all(&sent).await.unwrap();
            upstream.flush().await.unwrap();
            let mut received = vec![0; download];
            client.read_exact(&mut received).await.unwrap();
            assert_eq!(received, sent);
        })
        .await
        .expect("TCP payload did not complete");
    }

    async fn udp_payload(
        client: &mut TlsStream<TcpStream>,
        socket: &UdpSocket,
        upload: usize,
        download: usize,
        sequence: u8,
    ) {
        timeout(Duration::from_secs(2), async {
            let target = endpoint(socket.local_addr().unwrap());
            protocol::write_endpoint(client, &target).await.unwrap();
            client.write_u16(upload.try_into().unwrap()).await.unwrap();
            client.write_all(b"\r\n").await.unwrap();
            let sent = payload(upload, sequence);
            client.write_all(&sent).await.unwrap();
            client.flush().await.unwrap();
            let mut received = vec![0; upload + 1];
            let (length, source) = socket.recv_from(&mut received).await.unwrap();
            assert_eq!(length, upload);
            assert_eq!(&received[..length], sent);
            let sent = payload(download, sequence.wrapping_add(1));
            assert_eq!(socket.send_to(&sent, source).await.unwrap(), download);
            let frame = protocol::read_datagram(client).await.unwrap();
            assert_eq!(frame.destination, target);
            assert_eq!(frame.payload, sent);
        })
        .await
        .expect("UDP payload did not complete");
    }

    fn assert_fresh_window(received: Instant) {
        // A real alive request proves that the preceding producer window was
        // consumed. Do not use an unrelated billing request as this barrier.
        assert!(
            received.elapsed() < PERIOD / 2,
            "payload missed the first half of the observed alive window"
        );
    }

    async fn assert_no_new_alive(state: &PanelState, count: usize) {
        // Keep connections open across two complete producer periods. This also
        // detects stale snapshots retried after a failed HTTP response.
        tokio::time::sleep(PERIOD * 2 + Duration::from_millis(200)).await;
        assert_eq!(state.alive().len(), count);
    }

    fn assert_alive(state: &PanelState, count: usize) {
        let reports = state.alive();
        assert_eq!(reports.len(), count);
        for body in reports {
            assert_eq!(body, json!({"data":[{"user_id":7,"ip":"127.0.0.1"}]}));
        }
    }

    fn assert_billing(f: &Fixture, upload: u64, download: u64) {
        let mut totals = (0, 0);
        for body in f.panel.state.traffic() {
            for row in body["data"].as_array().unwrap() {
                assert_eq!(row["user_id"], 7);
                totals.0 += row["u"].as_u64().unwrap();
                totals.1 += row["d"].as_u64().unwrap();
            }
        }
        assert_eq!(totals, (upload, download));
        let journal = f.journal().unwrap();
        assert!(journal.pending().unwrap().is_empty());
        assert_eq!(journal.summary().unwrap().quarantined, 0);
    }

    async fn finish(
        f: &Fixture,
        process: Process,
        upload: u64,
        download: u64,
        alive_reports: usize,
    ) {
        let before = f.panel.state.traffic().len();
        // Call only after dropping every session. An empty heartbeat proves
        // that the serialized billing loop has acknowledged the earlier batch,
        // drained its meter and observed no admitted IPs. Stopping while an
        // unrelated billable HTTP request is in flight would quarantine it.
        timeout(Duration::from_secs(8), async {
            loop {
                let notified = f.panel.state.changed.notified();
                if f.panel.state.traffic()[before..]
                    .iter()
                    .any(|body| body["data"].as_array().unwrap().is_empty())
                {
                    break;
                }
                notified.await;
            }
        })
        .await
        .expect("closed sessions did not reach an empty billing heartbeat");
        process.stop().await;
        assert_billing(f, upload, download);
        assert_alive(&f.panel.state, alive_reports);
    }

    #[tokio::test]
    async fn payload_threshold_combines_tcp_udp_and_resets_each_window() {
        let f = fixture(1, 1).await;
        let process = f.start().await;
        let (mut client, mut upstream) = tcp(&f).await;
        let (mut datagrams, socket) = udp(&f).await;

        tcp_payload(&mut client, &mut upstream, KIB, 0, 1).await;
        let window = f.panel.state.wait_alive(1).await;
        assert_fresh_window(window);
        tcp_payload(&mut client, &mut upstream, 255, 256, 2).await;
        udp_payload(&mut datagrams, &socket, 256, 256, 3).await;
        assert_fresh_window(window);
        assert_no_new_alive(&f.panel.state, 1).await;

        // The previous 1023 bytes must not combine with this later 1 byte.
        tcp_payload(&mut client, &mut upstream, 1, 0, 4).await;
        assert_no_new_alive(&f.panel.state, 1).await;

        // Re-establish an observed window before testing equality. Both TCP
        // and UDP remain open; their four payload directions total 1024.
        tcp_payload(&mut client, &mut upstream, KIB, 0, 5).await;
        let window = f.panel.state.wait_alive(2).await;
        assert_fresh_window(window);
        tcp_payload(&mut client, &mut upstream, 256, 256, 6).await;
        udp_payload(&mut datagrams, &socket, 256, 256, 7).await;
        assert_fresh_window(window);
        let window = f.panel.state.wait_alive(3).await;
        assert_fresh_window(window);
        tcp_payload(&mut client, &mut upstream, 256, 256, 8).await;
        udp_payload(&mut datagrams, &socket, 256, 257, 9).await;
        assert_fresh_window(window);
        f.panel.state.wait_alive(4).await;
        assert_alive(&f.panel.state, 4);

        drop((client, upstream, datagrams, socket));
        finish(&f, process, 3584, 1537, 4).await;
    }

    #[tokio::test]
    async fn failed_alive_response_does_not_replay_or_change_payload_billing() {
        let f = fixture(1, 1).await;
        f.panel
            .state
            .unknown_alive_response
            .store(true, Ordering::SeqCst);
        let process = f.start().await;
        let (mut client, mut upstream) = tcp(&f).await;
        let (mut datagrams, socket) = udp(&f).await;
        tcp_payload(&mut client, &mut upstream, 2 * KIB, 0, 10).await;
        f.panel.state.wait_alive(1).await;
        process.events.wait("alive_report_failed", 1).await;
        assert_no_new_alive(&f.panel.state, 1).await;

        tcp_payload(&mut client, &mut upstream, 17, 19, 11).await;
        udp_payload(&mut datagrams, &socket, 23, 29, 12).await;
        assert_no_new_alive(&f.panel.state, 1).await;
        tcp_payload(&mut client, &mut upstream, KIB, 0, 13).await;
        f.panel.state.wait_alive(2).await;
        assert_alive(&f.panel.state, 2);

        drop((client, upstream, datagrams, socket));
        finish(&f, process, 3112, 48, 2).await;
    }

    #[tokio::test]
    async fn slow_alive_response_keeps_latest_window_instead_of_replaying_old_ips() {
        let f = fixture(1, 10).await;
        f.panel
            .state
            .hold_alive_response
            .store(true, Ordering::SeqCst);
        let process = f.start().await;
        let (mut client, mut upstream) = tcp(&f).await;

        tcp_payload(&mut client, &mut upstream, KIB, 0, 14).await;
        let window = f.panel.state.wait_alive(1).await;
        assert_fresh_window(window);
        tcp_payload(&mut client, &mut upstream, KIB, 0, 15).await;
        assert_fresh_window(window);
        // B becomes eligible while request A is held; the next empty window C
        // must replace B before the consumer is released.
        tokio::time::sleep(PERIOD * 2 + Duration::from_millis(200)).await;
        assert_eq!(f.panel.state.alive().len(), 1);
        f.panel
            .state
            .hold_alive_response
            .store(false, Ordering::SeqCst);
        f.panel.state.alive_release.add_permits(1);
        assert_no_new_alive(&f.panel.state, 1).await;

        tcp_payload(&mut client, &mut upstream, KIB, 0, 16).await;
        f.panel.state.wait_alive(2).await;
        assert_alive(&f.panel.state, 2);
        assert!(
            !process
                .events
                .values
                .lock()
                .unwrap()
                .iter()
                .any(|event| event == "alive_report_failed"),
            "the deliberately held request must finish successfully"
        );
        drop((client, upstream));
        finish(&f, process, 3 * KIB as u64, 0, 2).await;
    }

    #[tokio::test]
    #[ignore = "real daemon compatibility check waits for the unchanged 30-second alive interval"]
    async fn zero_threshold_keeps_unfiltered_thirty_second_interval() {
        let f = fixture(0, 1).await;
        let started = Instant::now();
        let process = f.start().await;
        let (mut client, mut upstream) = tcp(&f).await;
        tcp_payload(&mut client, &mut upstream, 1, 0, 17).await;
        let received = timeout(Duration::from_secs(36), async {
            loop {
                let notified = f.panel.state.changed.notified();
                if let Some(report) = f.panel.state.alive.lock().unwrap().first() {
                    return report.received;
                }
                notified.await;
            }
        })
        .await
        .expect("zero threshold did not preserve the 30-second alive report");
        assert!(received.duration_since(started) >= Duration::from_secs(30));
        assert_alive(&f.panel.state, 1);
        drop((client, upstream));
        finish(&f, process, 1, 0, 1).await;
    }
}

#[tokio::test]
async fn panel_port_reload_preserves_accounting_and_retries_after_conflict() {
    let mut f = Fixture::new(60, None).await;
    f.use_panel_port();
    let original = f.config.server.listen;
    let process = f.start().await;
    transfer(&f).await;
    let occupied = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let next = occupied.local_addr().unwrap();
    f.panel
        .state
        .listen_port
        .store(next.port(), Ordering::SeqCst);
    process.events.wait("listener_reload_failed", 1).await;
    transfer(&f).await;
    assert!(matches!(f.journal(), Err(JournalError::Locked)));
    drop(occupied);
    process.events.wait("listener_reloaded", 1).await;
    let old_reservation = TcpListener::bind(original).await.unwrap();
    f.config.server.listen = next;
    transfer(&f).await;
    drop(old_reservation);
    f.panel
        .state
        .listen_port
        .store(original.port(), Ordering::SeqCst);
    process.events.wait("listener_reloaded", 2).await;
    f.config.server.listen = original;
    transfer(&f).await;
    process.stop().await;
    let reports = f.panel.state.traffic();
    assert_eq!(reports, [json!({"data":[{"user_id":7,"u":24,"d":32}]})]);
    assert_eq!(f.journal().unwrap().summary().unwrap().pending, 0);
    let restarted = f.start().await;
    restarted.stop().await;
    assert_eq!(f.panel.state.traffic(), reports);
}

#[tokio::test]
async fn automatic_port_missing_from_panel_fails_without_random_listener() {
    let f = Fixture::new(60, None).await;
    f.panel.state.node_protocol.store(11, Ordering::SeqCst);
    f.panel.state.listen_port.store(0, Ordering::SeqCst);
    let mut config = f.config.clone();
    config.panel.key = Some("synthetic-acceptance-key".into());
    config.panel.key_env.clear();
    config.server.protocol = soo::model::InboundProtocol::Vmess;
    config.server.port_from_panel = true;
    config.server.listen.set_port(0);
    let result = timeout(
        Duration::from_secs(3),
        daemon::run(config, CancellationToken::new()),
    )
    .await
    .expect("missing port must not start a listener");
    assert_eq!(result, Err("panel_listen_port_missing".into()));
}

#[tokio::test]
async fn port_conflict_does_not_prevent_user_revocation() {
    let mut f = Fixture::new(60, None).await;
    f.use_panel_port();
    let process = f.start().await;
    let upstream_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut client = f
        .connect(endpoint(upstream_listener.local_addr().unwrap()))
        .await;
    let (_upstream, _) = timeout(Duration::from_secs(2), upstream_listener.accept())
        .await
        .unwrap()
        .unwrap();
    let occupied = TcpListener::bind("127.0.0.1:0").await.unwrap();
    f.panel
        .state
        .listen_port
        .store(occupied.local_addr().unwrap().port(), Ordering::SeqCst);
    f.panel.state.users.store(1, Ordering::SeqCst);
    process.events.wait("listener_reload_failed", 1).await;
    assert_closed(&mut client).await;
    let mut denied = f
        .connect(endpoint(upstream_listener.local_addr().unwrap()))
        .await;
    assert_closed(&mut denied).await;
    process.stop().await;
}

#[tokio::test]
async fn listener_reload_does_not_cancel_an_inflight_traffic_report() {
    let mut f = Fixture::new(1, None).await;
    f.use_panel_port();
    let text = std::fs::read_to_string(&f.config_path)
        .unwrap()
        .replace("request_timeout_secs=1", "request_timeout_secs=5")
        .replace("stale_secs=4", "stale_secs=12");
    std::fs::write(&f.config_path, text).unwrap();
    f.panel
        .state
        .hold_traffic_response
        .store(true, Ordering::SeqCst);
    let process = f.start().await;
    transfer(&f).await;
    f.panel.state.wait_billable().await;
    let held: Vec<_> = f
        .panel
        .state
        .traffic()
        .into_iter()
        .filter(|body| !body["data"].as_array().unwrap().is_empty())
        .collect();
    assert_eq!(held, [json!({"data":[{"user_id":7,"u":6,"d":8}]})]);
    let reserved = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = reserved.local_addr().unwrap();
    drop(reserved);
    f.panel
        .state
        .listen_port
        .store(address.port(), Ordering::SeqCst);
    process.events.wait("listener_reloaded", 1).await;
    f.config.server.listen = address;
    transfer(&f).await;
    f.panel
        .state
        .hold_traffic_response
        .store(false, Ordering::SeqCst);
    f.panel.state.release.add_permits(1);
    process.events.wait("traffic_acknowledged", 2).await;
    process.stop().await;
    let reports: Vec<_> = f
        .panel
        .state
        .traffic()
        .into_iter()
        .filter(|body| !body["data"].as_array().unwrap().is_empty())
        .collect();
    assert_eq!(
        reports,
        vec![
            json!({"data":[{"user_id":7,"u":6,"d":8}]}),
            json!({"data":[{"user_id":7,"u":6,"d":8}]})
        ]
    );
    let summary = f.journal().unwrap().summary().unwrap();
    assert_eq!((summary.pending, summary.quarantined), (0, 0));
}

#[cfg(windows)]
#[tokio::test]
async fn automatic_journal_path_runs_accounts_and_reopens_on_restart() {
    let mut f = Fixture::new(60, None).await;
    f.panel
        .state
        .listen_port
        .store(f.config.server.listen.port(), Ordering::SeqCst);
    f.config_path = f.files.path().join("soo.conf");
    std::fs::write(&f.config_path, format!(
        "type=sspanel-uim\napi=webapi\nserver_type=trojan\nnode_id=42\nwebapi_url={}\nsoo_webapi_key_env=SOO_ACCEPTANCE_KEY\nlisten=127.0.0.1\ncert_file=certificate.pem\nkey_file=private-key.pem\nsoo_allow_http_loopback=true\nban_private_ip=false\n",
        f.panel.url
    )).unwrap();
    f.config.state.database = f
        .files
        .path()
        .join("automatic-state/soo")
        .join(format!("traffic-{}.db", f.config.scope()));
    assert!(!f.config.state.database.exists());
    let process = f.start().await;
    assert!(matches!(f.journal(), Err(JournalError::Locked)));
    transfer(&f).await;
    process.stop().await;
    assert!(f.config.state.database.is_file());
    let summary = f.journal().unwrap().summary().unwrap();
    assert_eq!((summary.pending, summary.quarantined), (0, 0));
    let reports = f.panel.state.traffic();
    assert_eq!(reports, [json!({"data":[{"user_id":7,"u":6,"d":8}]})]);
    let restarted = f.start().await;
    assert!(matches!(f.journal(), Err(JournalError::Locked)));
    restarted.stop().await;
    assert_eq!(f.panel.state.traffic(), reports);
}

#[tokio::test]
async fn flat_configuration_authenticates_relays_and_accounts_with_both_secret_sources() {
    for (entry, expected_key) in [
        (
            "webapi_key=inline-synthetic#=+&credential",
            "inline-synthetic#=+&credential",
        ),
        (
            "soo_webapi_key_env=SOO_ACCEPTANCE_KEY",
            "synthetic-acceptance-key",
        ),
    ] {
        let mut f = Fixture::new(60, None).await;
        f.config_path = f.files.path().join("soo.conf");
        std::fs::write(&f.config_path, format!(
            "type=sspanel-uim\napi=webapi\nserver_type=trojan\nnode_id=42\nwebapi_url={}\n{entry}\nlisten=127.0.0.1\nsoo_listen_port={}\nsoo_state_database=traffic.sqlite3\ncert_file=certificate.pem\nkey_file=private-key.pem\nsoo_request_timeout_secs=1\ncheck_interval=1\nsubmit_interval=60\nsoo_stale_secs=4\nsoo_allow_http_loopback=true\nban_private_ip=false\ntcp_timeout=1\nudp_timeout=1\n",
            f.panel.url, f.config.server.listen.port(),
        )).unwrap();
        f.config = Config::load(&f.config_path).unwrap();
        let process = f.start().await;
        transfer(&f).await;
        process.stop().await;
        let keys = f.panel.state.keys.lock().unwrap();
        assert!(!keys.is_empty());
        assert!(keys.iter().all(|key| key == expected_key));
        let traffic = f.panel.state.traffic();
        let (upload, download) = traffic
            .iter()
            .flat_map(|request| request["data"].as_array().unwrap())
            .fold((0, 0), |(u, d), row| {
                (
                    u + row["u"].as_u64().unwrap(),
                    d + row["d"].as_u64().unwrap(),
                )
            });
        assert_eq!((upload, download), (6, 8));
        let summary = f.journal().unwrap().summary().unwrap();
        assert_eq!((summary.pending, summary.quarantined), (0, 0));
    }
}

#[tokio::test]
async fn explicitly_disabled_toml_redis_does_not_require_a_connection_url() {
    use std::io::Write;
    let f = Fixture::new(60, None).await;
    let mut file = std::fs::OpenOptions::new()
        .append(true)
        .open(&f.config_path)
        .unwrap();
    writeln!(file, "\n[distributed]\nurl_env='SOO_DISABLED_REDIS_ACCEPTANCE_URL'\nnamespace='disabled-acceptance'\nip_limit=false\nspeed_limit=false\nmax_connections_per_user=0").unwrap();
    drop(file);
    let process = f.start().await;
    transfer(&f).await;
    process.stop().await;
}

#[tokio::test]
async fn idle_startup_and_shutdown_do_not_send_empty_traffic() {
    let f = Fixture::new(60, None).await;
    let process = f.start().await;
    assert!(f.panel.state.traffic().is_empty());
    process.stop().await;
    assert!(f.panel.state.traffic().is_empty());
    let journal = f.journal().unwrap();
    assert_eq!(journal.summary().unwrap().pending, 0);
    assert_eq!(journal.summary().unwrap().quarantined, 0);
}

#[tokio::test]
async fn protocol_changes_revoke_immediately_instead_of_waiting_for_stale_ttl() {
    for sort in [11, 99] {
        let f = Fixture::new(60, None).await;
        let process = f.start().await;
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut client = f.connect(endpoint(listener.local_addr().unwrap())).await;
        let (_upstream, _) = timeout(Duration::from_secs(2), listener.accept())
            .await
            .unwrap()
            .unwrap();
        f.panel.state.node_protocol.store(sort, Ordering::SeqCst);
        process.events.wait("panel_sync_failed", 1).await;
        assert_closed(&mut client).await;
        assert!(
            !process
                .events
                .values
                .lock()
                .unwrap()
                .iter()
                .any(|v| v == "authorization_snapshot_expired")
        );
        process.stop().await;
    }
}

#[tokio::test]
async fn dropped_daemon_future_releases_listener_before_process_exit() {
    let f = Fixture::new(60, None).await;
    let process = Process::start_mode(&f.config_path, true).await;
    process.stop().await;
    assert!(f.journal().is_ok());
}

#[tokio::test]
async fn graceful_shutdown_holds_journal_lock_until_final_ack() {
    let f = Fixture::new(60, None).await;
    let mut process = f.start().await;
    transfer(&f).await;
    assert!(f.panel.state.traffic().is_empty());
    f.panel
        .state
        .hold_traffic_response
        .store(true, Ordering::SeqCst);
    process.signal_stop().await;
    f.panel.state.wait_traffic(1).await;
    assert!(matches!(f.journal(), Err(JournalError::Locked)));
    assert_eq!(
        f.panel.state.traffic(),
        [json!({"data":[{"user_id":7,"u":6,"d":8}]})]
    );
    f.panel.state.release.add_permits(1);
    process.wait().await;
    assert_eq!(f.panel.state.traffic().len(), 1);
    let journal = f.journal().unwrap();
    assert!(journal.pending().unwrap().is_empty());
    assert_eq!(journal.summary().unwrap().quarantined, 0);
}

#[tokio::test]
async fn unknown_billing_response_is_never_replayed_after_tick_or_restart() {
    let f = Fixture::new(1, None).await;
    f.panel
        .state
        .unknown_traffic_response
        .store(true, Ordering::SeqCst);
    let process = f.start().await;
    transfer(&f).await;
    process
        .events
        .wait("traffic_requires_reconciliation", 1)
        .await;
    let after_unknown = f.panel.state.traffic().len();
    f.panel.state.wait_traffic(after_unknown + 1).await;
    process.stop().await;
    {
        let journal = f.journal().unwrap();
        assert!(journal.pending().unwrap().is_empty());
        assert_eq!(journal.summary().unwrap().quarantined, 1);
    }
    let before_restart = f.panel.state.traffic().len();
    let restarted = f.start().await;
    f.panel.state.wait_traffic(before_restart + 1).await;
    restarted.stop().await;
    let reports = f.panel.state.traffic();
    let nonempty: Vec<_> = reports
        .iter()
        .filter(|v| !v["data"].as_array().unwrap().is_empty())
        .collect();
    assert_eq!(nonempty, [&json!({"data":[{"user_id":7,"u":6,"d":8}]})]);
    assert_eq!(f.journal().unwrap().summary().unwrap().quarantined, 1);
}

#[tokio::test]
async fn disabled_and_empty_user_snapshots_revoke_live_and_new_connections() {
    for mode in [1, 3] {
        let f = Fixture::new(60, None).await;
        let process = f.start().await;
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let target = listener.local_addr().unwrap();
        let mut stream = f.connect(endpoint(target)).await;
        let (_upstream, _) = timeout(Duration::from_secs(2), listener.accept())
            .await
            .unwrap()
            .unwrap();
        f.panel.state.users.store(mode, Ordering::SeqCst);
        assert_closed(&mut stream).await;
        let mut denied = f.connect(endpoint(target)).await;
        assert_closed(&mut denied).await;
        assert!(
            timeout(Duration::from_millis(100), listener.accept())
                .await
                .is_err()
        );
        process.stop().await;
    }
}

#[tokio::test]
async fn failed_refresh_retains_session_until_ttl_then_revokes() {
    let f = Fixture::new(60, None).await;
    let process = f.start().await;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let target = listener.local_addr().unwrap();
    let mut stream = f.connect(endpoint(target)).await;
    let (mut upstream, _) = timeout(Duration::from_secs(2), listener.accept())
        .await
        .unwrap()
        .unwrap();
    f.panel.state.users.store(2, Ordering::SeqCst);
    process.events.wait("panel_sync_failed", 1).await;
    upstream.write_all(b"still-authorized").await.unwrap();
    let mut bytes = [0; 16];
    timeout(Duration::from_secs(1), stream.read_exact(&mut bytes))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(&bytes, b"still-authorized");
    process
        .events
        .wait("authorization_snapshot_expired", 1)
        .await;
    assert_closed(&mut stream).await;
    let mut denied = f.connect(endpoint(target)).await;
    assert_closed(&mut denied).await;
    assert!(
        timeout(Duration::from_millis(100), listener.accept())
            .await
            .is_err()
    );
    process.stop().await;
}

async fn routed_byte(f: &Fixture, a: &TcpListener, b: &TcpListener) -> u8 {
    let mut stream = f
        .connect(Endpoint {
            host: Host::Name("routing.example.invalid".into()),
            port: 443,
        })
        .await;
    let (mut upstream, expected) = timeout(Duration::from_secs(2), async {
        tokio::select! {
            connection = a.accept() => (connection.unwrap().0, b'A'),
            connection = b.accept() => (connection.unwrap().0, b'B'),
        }
    })
    .await
    .unwrap();
    upstream.write_u8(expected).await.unwrap();
    let actual = timeout(Duration::from_secs(2), stream.read_u8())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(actual, expected);
    actual
}

#[tokio::test]
async fn reload_preserves_round_robin_and_rejects_invalid_routes_and_tls() {
    let a = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let b = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let routes = format!(
        "enable=true\n[[routes]]\nrules=['*']\nbalance='round_robin'\n[[routes.Outs]]\ntype='redirect'\nserver='127.0.0.1'\nport={}\n[[routes.Outs]]\ntype='redirect'\nserver='127.0.0.1'\nport={}\n",
        a.local_addr().unwrap().port(),
        b.local_addr().unwrap().port()
    );
    let f = Fixture::new(60, Some(&routes)).await;
    let process = f.start().await;
    assert_eq!(routed_byte(&f, &a, &b).await, b'A');
    // The second refresh starts only after the first completed all reload checks.
    process.events.wait("panel_sync_ok", 2).await;
    assert_eq!(routed_byte(&f, &a, &b).await, b'B');
    assert_eq!(routed_byte(&f, &a, &b).await, b'A');
    std::fs::write(
        f.files.path().join("routes.toml"),
        "enable=true\nunknown=true\n",
    )
    .unwrap();
    std::fs::write(
        f.files.path().join("certificate.pem"),
        "invalid test certificate",
    )
    .unwrap();
    process.events.wait("route_reload_rejected", 1).await;
    process.events.wait("tls_reload_rejected", 1).await;
    assert_eq!(routed_byte(&f, &a, &b).await, b'B');
    process.stop().await;
}
