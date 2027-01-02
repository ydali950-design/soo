use axum::{
    Json, Router,
    extract::{Query, State},
    http::StatusCode,
    response::IntoResponse,
    routing::{get, post},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha224};
use soo::{
    config::Config,
    model::{Endpoint, Host},
    protocol,
};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    process::Stdio,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
    process::{Child, Command},
    sync::Notify,
    task::JoinHandle,
    time::timeout,
};
use tokio_rustls::{TlsConnector, client::TlsStream};
use tokio_util::sync::CancellationToken;
use tracing_subscriber::{filter::Targets, prelude::*};

const KEY: &str = "synthetic-network-panel-key";
const UUID: &str = "00000000-0000-4000-8000-000000000007";
fn credential() -> String {
    hex::encode(Sha224::digest(UUID.as_bytes()))
}

pub async fn helper() {
    let Some(path) = std::env::var_os("SOO_NETWORK_TEST_CONFIG") else {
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
    let mut control = TcpStream::connect(std::env::var("SOO_NETWORK_TEST_CONTROL").unwrap())
        .await
        .unwrap();
    let shutdown = CancellationToken::new();
    let signal = shutdown.clone();
    let task = tokio::spawn(async move {
        let _ = control.read_u8().await;
        signal.cancel();
    });
    let result = soo::daemon::run(Config::load(Path::new(&path)).unwrap(), shutdown).await;
    task.abort();
    let _ = task.await;
    result.unwrap();
}

#[derive(Default)]
struct Events {
    values: Mutex<Vec<String>>,
    changed: Notify,
}
impl Events {
    async fn wait(&self, event: &str, count: usize) {
        timeout(Duration::from_secs(10), async {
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
        .unwrap_or_else(|_| panic!("missing daemon event {event}"));
    }
}
pub struct Process {
    child: Child,
    control: TcpStream,
    events: Arc<Events>,
    reader: JoinHandle<()>,
}
impl Process {
    async fn start(path: &Path) -> Self {
        let control = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "network_daemon_process_helper",
                "--nocapture",
                "--format=terse",
                "--test-threads=1",
            ])
            .env("SOO_NETWORK_TEST_CONFIG", path)
            .env(
                "SOO_NETWORK_TEST_CONTROL",
                control.local_addr().unwrap().to_string(),
            )
            .env("SOO_NETWORK_TEST_KEY", KEY)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let events = Arc::new(Events::default());
        let captured = events.clone();
        let output = child.stdout.take().unwrap();
        let reader = tokio::spawn(async move {
            let mut lines = BufReader::new(output).lines();
            while let Some(line) = lines.next_line().await.unwrap() {
                if let Ok(value) = serde_json::from_str::<Value>(&line)
                    && let Some(event) = value["fields"]["event"].as_str()
                {
                    captured.values.lock().unwrap().push(event.into());
                    captured.changed.notify_waiters();
                }
            }
        });
        let (control, _) = timeout(Duration::from_secs(10), control.accept())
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
    pub async fn reloaded(&self) {
        self.events.wait("network_rules_reloaded", 1).await;
    }
    pub async fn rejected(&self) {
        self.events.wait("route_reload_rejected", 1).await;
    }
    pub async fn stop(mut self) {
        self.control.write_u8(1).await.unwrap();
        self.control.flush().await.unwrap();
        assert!(
            timeout(Duration::from_secs(8), self.child.wait())
                .await
                .expect("slow network resource blocked daemon shutdown")
                .unwrap()
                .success()
        );
        timeout(Duration::from_secs(2), &mut self.reader)
            .await
            .unwrap()
            .unwrap();
    }
}
impl Drop for Process {
    fn drop(&mut self) {
        self.reader.abort();
    }
}

pub struct StateData {
    pub route: String,
}
pub struct PanelState {
    pub data: Mutex<StateData>,
    pub route_calls: AtomicUsize,
    pub user_calls: AtomicUsize,
    pub hold_after: AtomicUsize,
    changed: Notify,
    stop: CancellationToken,
}
impl PanelState {
    pub async fn wait_routes(&self, count: usize) {
        timeout(Duration::from_secs(75), async {
            loop {
                let notified = self.changed.notified();
                if self.route_calls.load(Ordering::SeqCst) >= count {
                    return;
                }
                notified.await;
            }
        })
        .await
        .expect("remote resource refresh did not reach its real 60 second tick");
    }
    pub async fn wait_users(&self, count: usize) {
        timeout(Duration::from_secs(5), async {
            loop {
                let notified = self.changed.notified();
                if self.user_calls.load(Ordering::SeqCst) >= count {
                    return;
                }
                notified.await;
            }
        })
        .await
        .expect("remote resource request blocked panel synchronization");
    }
}

pub struct Fixture {
    pub panel: Arc<PanelState>,
    address: std::net::SocketAddr,
    client: Arc<rustls::ClientConfig>,
    config: PathBuf,
    http: JoinHandle<()>,
    _files: tempfile::TempDir,
}
impl Fixture {
    pub async fn with_local_routes(route: String) -> (Self, PathBuf) {
        let fixture = Self::new(route.clone()).await;
        let routes = fixture._files.path().join("routes.toml");
        std::fs::write(&routes, route).unwrap();
        let mut config: toml::Table =
            toml::from_str(&std::fs::read_to_string(&fixture.config).unwrap()).unwrap();
        assert!(config.remove("routes_url").is_some());
        config.insert("routes".into(), toml::Value::String("routes.toml".into()));
        std::fs::write(&fixture.config, toml::to_string(&config).unwrap()).unwrap();
        (fixture, routes)
    }
    pub async fn new(route: String) -> Self {
        async fn node(Query(query): Query<HashMap<String, String>>) -> Json<Value> {
            assert_eq!(query.get("key").unwrap(), KEY);
            assert_eq!(query.get("node_id").unwrap(), "42");
            Json(
                json!({"ret":1,"data":{"sort":14,"type":"ss-panel-v3-mod_Uim","node_speedlimit":0,"server":"localhost;port=443"}}),
            )
        }
        async fn users(
            State(state): State<Arc<PanelState>>,
            Query(query): Query<HashMap<String, String>>,
        ) -> Json<Value> {
            assert_eq!(query.get("key").unwrap(), KEY);
            state.user_calls.fetch_add(1, Ordering::SeqCst);
            state.changed.notify_waiters();
            Json(
                json!({"ret":1,"data":[{"id":7,"is_multi_user":0,"uuid":UUID,"sha224uuid":credential(),"node_speedlimit":0,"node_connector":0,"forbidden_ip":"","forbidden_port":"","disconnect_ip":""}]}),
            )
        }
        async fn ack() -> Json<Value> {
            Json(json!({"ret":1,"data":"ok"}))
        }
        async fn resource(State(state): State<Arc<PanelState>>) -> impl IntoResponse {
            let count = state.route_calls.fetch_add(1, Ordering::SeqCst) + 1;
            state.changed.notify_waiters();
            if count >= state.hold_after.load(Ordering::SeqCst) {
                state.stop.cancelled().await;
                return (StatusCode::SERVICE_UNAVAILABLE, String::new());
            }
            (StatusCode::OK, state.data.lock().unwrap().route.clone())
        }
        let stop = CancellationToken::new();
        let panel = Arc::new(PanelState {
            data: Mutex::new(StateData { route }),
            route_calls: AtomicUsize::new(0),
            user_calls: AtomicUsize::new(0),
            hold_after: AtomicUsize::new(usize::MAX),
            changed: Notify::new(),
            stop: stop.clone(),
        });
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let app = Router::new()
            .route("/mod_mu/nodes/42/info", get(node).post(ack))
            .route("/mod_mu/users", get(users))
            .route("/mod_mu/users/traffic", post(ack))
            .route("/mod_mu/users/aliveip", post(ack))
            .route("/routes", get(resource))
            .with_state(panel.clone());
        let http = tokio::spawn(async move {
            axum::serve(listener, app)
                .with_graceful_shutdown(stop.cancelled_owned())
                .await
                .unwrap();
        });
        let files = tempfile::tempdir().unwrap();
        let cert = rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
        std::fs::write(files.path().join("certificate.pem"), cert.cert.pem()).unwrap();
        std::fs::write(
            files.path().join("private-key.pem"),
            cert.signing_key.serialize_pem(),
        )
        .unwrap();
        let mut roots = rustls::RootCertStore::empty();
        roots.add(cert.cert.der().clone()).unwrap();
        let client = rustls::ClientConfig::builder_with_provider(Arc::new(
            rustls::crypto::aws_lc_rs::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();
        let reservation = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = reservation.local_addr().unwrap();
        let config = files.path().join("soo.toml");
        std::fs::write(&config,format!("routes_url='{origin}/routes'\n[panel]\nbase_url='{origin}'\nkey_env='SOO_NETWORK_TEST_KEY'\nnode_id=42\nrequest_timeout_secs=1\nsync_secs=1\nreport_secs=2\nstale_secs=4\nallow_http_loopback=true\n[server]\nlisten='{address}'\ncertificate='certificate.pem'\nprivate_key='private-key.pem'\nblock_private_addresses=false\nidle_timeout_secs=15\n[state]\ndatabase='traffic.sqlite3'\n")).unwrap();
        drop(reservation);
        Self {
            panel,
            address,
            client: Arc::new(client),
            config,
            http,
            _files: files,
        }
    }
    pub async fn start(&self) -> Process {
        Process::start(&self.config).await
    }
    pub async fn connect(&self) -> TlsStream<TcpStream> {
        timeout(Duration::from_secs(5), async {
            let mut stream = TlsConnector::from(self.client.clone())
                .connect(
                    "localhost".try_into().unwrap(),
                    TcpStream::connect(self.address).await.unwrap(),
                )
                .await
                .unwrap();
            stream.write_all(credential().as_bytes()).await.unwrap();
            stream.write_all(b"\r\n\x01").await.unwrap();
            protocol::write_endpoint(
                &mut stream,
                &Endpoint {
                    host: Host::Name("original.invalid".into()),
                    port: 443,
                },
            )
            .await
            .unwrap();
            stream.write_all(b"\r\n").await.unwrap();
            stream.flush().await.unwrap();
            stream
        })
        .await
        .unwrap()
    }
    pub async fn finish(mut self) {
        self.panel.stop.cancel();
        timeout(Duration::from_secs(5), &mut self.http)
            .await
            .unwrap()
            .unwrap();
        assert!(
            TcpListener::bind(self.address).await.is_ok(),
            "daemon retained inbound listener"
        );
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        self.panel.stop.cancel();
        self.http.abort();
    }
}
