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
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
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

struct PanelState {
    keys: Mutex<Vec<String>>,
    node_protocol: AtomicU8,
    listen_port: AtomicU16,
    // 0 = authorized, 1 = disabled node, 2 = failed refresh, 3 = empty user list.
    users: AtomicU8,
    unknown_traffic_response: AtomicBool,
    hold_traffic_response: AtomicBool,
    traffic: Mutex<Vec<Value>>,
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
            .route("/mod_mu/users/aliveip", post(ack))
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
