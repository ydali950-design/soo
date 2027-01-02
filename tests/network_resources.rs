use axum::{
    Router,
    body::Body,
    extract::State,
    http::{HeaderMap, StatusCode, Uri},
    response::Response,
};
use soo::{
    config::Config,
    dns::DnsStrategy,
    model::{Endpoint, Host, Transport},
    resources::{NetworkPolicy, NetworkResources},
};
use std::{
    collections::HashMap,
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    task::JoinHandle,
    time::timeout,
};

#[path = "support_network_runtime/dns.rs"]
mod dns;
use dns::DnsFixture;

const DEADLINE: Duration = Duration::from_secs(10);
const SITE: &[u8] = b"\x0a\x15\x0a\x02XY\x12\x0f\x08\x02\x12\x0bgeo.ab.test";
const IP: &[u8] = b"\x0a\x0e\x0a\x02XY\x12\x08\x0a\x04\xc0\x00\x02\x00\x10\x18";

#[derive(Clone)]
struct Reply {
    status: StatusCode,
    headers: HeaderMap,
    body: Vec<u8>,
}
impl Reply {
    fn ok(body: impl Into<Vec<u8>>) -> Self {
        Self {
            status: StatusCode::OK,
            headers: HeaderMap::new(),
            body: body.into(),
        }
    }
}

#[derive(Default)]
struct HttpState {
    replies: HashMap<String, Reply>,
    requests: Vec<(String, HeaderMap)>,
}
struct HttpFixture {
    origin: String,
    state: Arc<Mutex<HttpState>>,
    task: JoinHandle<()>,
}
impl HttpFixture {
    async fn new() -> Self {
        async fn serve(
            State(state): State<Arc<Mutex<HttpState>>>,
            uri: Uri,
            headers: HeaderMap,
        ) -> Response {
            let mut state = state.lock().unwrap();
            state.requests.push((uri.to_string(), headers));
            let reply = state
                .replies
                .get(uri.path())
                .expect("unexpected fixture URL")
                .clone();
            let mut response = Response::new(Body::from(reply.body));
            *response.status_mut() = reply.status;
            *response.headers_mut() = reply.headers;
            response
        }
        let state = Arc::new(Mutex::new(HttpState::default()));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let app = Router::new().fallback(serve).with_state(state.clone());
        let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Self {
            origin,
            state,
            task,
        }
    }
    fn set(&self, path: &str, reply: Reply) {
        self.state
            .lock()
            .unwrap()
            .replies
            .insert(path.into(), reply);
    }
    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.origin)
    }
    async fn finish(mut self) {
        self.task.abort();
        assert!(matches!((&mut self.task).await, Err(error) if error.is_cancelled()));
    }
}
impl Drop for HttpFixture {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn config(directory: &Path) -> Config {
    config_mode(directory, false)
}
fn config_mode(directory: &Path, strict: bool) -> Config {
    let prefix = if strict {
        "soga_route_compatibility=true\n"
    } else {
        ""
    };
    let mut config: Config = toml::from_str(
        &format!("{prefix}[panel]\nbase_url='http://127.0.0.1:9'\nkey_env='SOO_SYNTHETIC_NETWORK_KEY'\nnode_id=42\nallow_http_loopback=true\n[server]\nlisten='127.0.0.1:0'\ncertificate='unused.pem'\nprivate_key='unused.key'\n[state]\ndatabase='unused.db'\n"),
    ).unwrap();
    config.routes = Some(directory.join("routes.toml"));
    config.dns_rules = Some(directory.join("dns.yml"));
    config.geo.geosite = Some(directory.join("geosite.dat"));
    config.geo.geoip = Some(directory.join("geoip.dat"));
    config.dns.strategy = DnsStrategy::Ipv4Only;
    config.dns.cache_time_minutes = 0;
    config
}

fn routes(code: &str, last: u8) -> String {
    format!(
        "enable=true\n[[routes]]\nrules=['geosite:{code}','geoip:{code}']\n[[routes.Outs]]\ntype='redirect'\nserver='192.0.2.{last}'\nport=444\n"
    )
}
fn dns_rules(address: std::net::SocketAddr, code: &str) -> String {
    format!("'{address}':\n  rules: ['geosite:{code}']\n  strategy: ipv4_only\n")
}
fn write_generation(config: &Config, code: &str, last: u8, address: std::net::SocketAddr) {
    assert_eq!(code.len(), 2);
    let mut sites = SITE.to_vec();
    let mut ips = IP.to_vec();
    sites[4..6].copy_from_slice(code.as_bytes());
    ips[4..6].copy_from_slice(code.as_bytes());
    std::fs::write(config.routes.as_ref().unwrap(), routes(code, last)).unwrap();
    std::fs::write(config.dns_rules.as_ref().unwrap(), dns_rules(address, code)).unwrap();
    std::fs::write(config.geo.geosite.as_ref().unwrap(), sites).unwrap();
    std::fs::write(config.geo.geoip.as_ref().unwrap(), ips).unwrap();
}
async fn verify(policy: &NetworkPolicy, last: u8) {
    for host in [
        Host::Name("geo.ab.test".into()),
        Host::Ip("192.0.2.42".parse().unwrap()),
    ] {
        let out = policy
            .routes
            .choose(
                &Endpoint { host, port: 443 },
                Transport::Tcp,
                7,
                "127.0.0.1".parse().unwrap(),
            )
            .unwrap();
        assert_eq!(
            out.target,
            Endpoint {
                host: Host::Ip(Ipv4Addr::new(192, 0, 2, last).into()),
                port: 444
            }
        );
    }
    assert_eq!(
        timeout(DEADLINE, policy.dns.lookup("geo.ab.test"))
            .await
            .unwrap()
            .unwrap(),
        vec![IpAddr::V4(Ipv4Addr::new(192, 0, 2, last))]
    );
}

#[tokio::test]
async fn local_generation_commits_routes_dns_and_geo_together_and_rejects_partial_updates() {
    let directory = tempfile::tempdir().unwrap();
    let first = DnsFixture::new(Ipv4Addr::new(192, 0, 2, 11), Ipv6Addr::LOCALHOST).await;
    let second = DnsFixture::new(Ipv4Addr::new(192, 0, 2, 22), Ipv6Addr::LOCALHOST).await;
    let config = config(directory.path());
    write_generation(&config, "XY", 11, first.address);
    let (mut resources, old) = NetworkResources::load(&config).await.unwrap();
    verify(&old, 11).await;
    write_generation(&config, "AB", 22, second.address);
    // A remote-only tick before the geo deadline must not read any local file.
    assert!(resources.refresh(&config, true).await.unwrap().is_none());
    verify(&old, 11).await;
    std::fs::write(config.dns_rules.as_ref().unwrap(), "not: [valid, mapping").unwrap();
    assert!(resources.refresh(&config, false).await.is_err());
    verify(&old, 11).await;
    std::fs::write(
        config.dns_rules.as_ref().unwrap(),
        dns_rules(second.address, "AB"),
    )
    .unwrap();
    let new = resources.refresh(&config, false).await.unwrap().unwrap();
    verify(&new, 22).await;
    verify(&old, 11).await;
    assert!(!Arc::ptr_eq(&old, &new));
    assert!(resources.refresh(&config, false).await.unwrap().is_none());
    std::fs::write(config.geo.geoip.as_ref().unwrap(), b"invalid protobuf").unwrap();
    assert!(resources.refresh(&config, false).await.is_err());
    verify(&new, 22).await;
    write_generation(&config, "AB", 22, second.address);
    assert!(resources.refresh(&config, false).await.unwrap().is_none());
    assert!(!first.queries.lock().unwrap().is_empty());
    assert!(!second.queries.lock().unwrap().is_empty());
    first.finish().await;
    second.finish().await;
}

#[tokio::test]
async fn remote_sources_override_local_files_and_failed_refresh_keeps_last_generation() {
    let directory = tempfile::tempdir().unwrap();
    let dns = DnsFixture::new(Ipv4Addr::new(192, 0, 2, 11), Ipv6Addr::LOCALHOST).await;
    let http = HttpFixture::new().await;
    let mut config = config(directory.path());
    for path in [
        &config.routes,
        &config.dns_rules,
        &config.geo.geosite,
        &config.geo.geoip,
    ] {
        std::fs::write(path.as_ref().unwrap(), b"invalid local input").unwrap();
    }
    http.set("/routes", Reply::ok(routes("XY", 11)));
    http.set("/dns", Reply::ok(dns_rules(dns.address, "XY")));
    http.set("/site", Reply::ok(SITE));
    http.set("/ip", Reply::ok(IP));
    config.routes_url = Some(http.url("/routes"));
    config.dns_config_url = Some(http.url("/dns"));
    config.geo.update_enable = true;
    config.geo.site_url = http.url("/site");
    config.geo.ip_url = http.url("/ip");
    let (mut resources, old) = NetworkResources::load(&config).await.unwrap();
    verify(&old, 11).await;
    assert_eq!(http.state.lock().unwrap().requests.len(), 4);
    assert!(resources.refresh(&config, false).await.unwrap().is_none());
    assert_eq!(http.state.lock().unwrap().requests.len(), 4);
    http.set("/routes", Reply::ok(routes("XY", 22)));
    http.set("/dns", Reply::ok("bad: [yaml"));
    assert!(resources.refresh(&config, true).await.is_err());
    verify(&old, 11).await;
    http.set("/routes", Reply::ok(routes("XY", 11)));
    http.set("/dns", Reply::ok(dns_rules(dns.address, "XY")));
    assert!(resources.refresh(&config, true).await.unwrap().is_none());
    {
        let state = http.state.lock().unwrap();
        assert_eq!(
            state
                .requests
                .iter()
                .filter(|(path, _)| path == "/site" || path == "/ip")
                .count(),
            2
        );
    }
    http.finish().await;
    dns.finish().await;
}

#[tokio::test]
async fn remote_route_rejects_partial_empty_oversized_and_invalid_responses_without_fallback() {
    let directory = tempfile::tempdir().unwrap();
    let http = HttpFixture::new().await;
    let mut config = config(directory.path());
    config.dns_rules = None;
    config.geo.geosite = None;
    config.geo.geoip = None;
    std::fs::write(config.routes.as_ref().unwrap(), "enable=false").unwrap();
    config.routes_url = Some(http.url("/routes"));
    let mut range = Reply::ok("enable=false");
    range
        .headers
        .insert("content-range", "bytes 0-11/12".parse().unwrap());
    for reply in [
        Reply {
            status: StatusCode::NO_CONTENT,
            ..Reply::ok("")
        },
        Reply {
            status: StatusCode::PARTIAL_CONTENT,
            ..Reply::ok("enable=false")
        },
        range,
        Reply::ok(vec![b' '; 256 * 1024 + 1]),
        Reply::ok(""),
        Reply::ok("enable=true"),
        Reply::ok([0xff]),
    ] {
        http.set("/routes", reply);
        assert!(NetworkResources::load(&config).await.is_err());
    }
    http.set("/routes", Reply::ok("enable=false"));
    let (mut resources, old) = NetworkResources::load(&config).await.unwrap();
    http.set("/routes", Reply::ok(""));
    assert!(resources.refresh(&config, true).await.is_err());
    let endpoint = Endpoint {
        host: Host::Name("fixture.invalid".into()),
        port: 443,
    };
    assert_eq!(
        old.routes
            .choose(&endpoint, Transport::Tcp, 7, "127.0.0.1".parse().unwrap())
            .unwrap()
            .target,
        endpoint
    );
    http.set("/routes", Reply::ok("enable=false"));
    assert!(resources.refresh(&config, true).await.unwrap().is_none());
    http.finish().await;
}

#[tokio::test]
async fn chunked_route_is_bounded_without_content_length() {
    let directory = tempfile::tempdir().unwrap();
    let mut config = config(directory.path());
    config.routes = None;
    config.dns_rules = None;
    config.geo.geosite = None;
    config.geo.geoip = None;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    config.routes_url = Some(format!("http://{}/routes", listener.local_addr().unwrap()));
    let task = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut request = Vec::new();
        while !request.ends_with(b"\r\n\r\n") {
            request.push(stream.read_u8().await.unwrap());
            assert!(request.len() < 8192);
        }
        stream
            .write_all(
                b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n",
            )
            .await
            .unwrap();
        // Each chunk fits, but their cumulative body exceeds the limit by one.
        for data in [vec![b' '; 256 * 1024], vec![b' ']] {
            stream
                .write_all(format!("{:x}\r\n", data.len()).as_bytes())
                .await
                .unwrap();
            stream.write_all(&data).await.unwrap();
            stream.write_all(b"\r\n").await.unwrap();
        }
        // The receiver may close immediately once the limit is exceeded.
        let _ = stream.write_all(b"0\r\n\r\n").await;
    });
    assert!(matches!(
        timeout(DEADLINE, NetworkResources::load(&config))
            .await
            .unwrap(),
        Err(soo::Error::Config)
    ));
    timeout(DEADLINE, task).await.unwrap().unwrap();
}

#[tokio::test]
async fn redirect_does_not_forward_query_credentials_as_referer() {
    let directory = tempfile::tempdir().unwrap();
    let origin = HttpFixture::new().await;
    let destination = HttpFixture::new().await;
    destination.set("/rules", Reply::ok("enable=false"));
    let mut redirect = Reply {
        status: StatusCode::FOUND,
        ..Reply::ok("")
    };
    redirect
        .headers
        .insert("location", destination.url("/rules").parse().unwrap());
    origin.set("/redirect", redirect);
    let mut config = config(directory.path());
    config.routes = None;
    config.dns_rules = None;
    config.geo.geosite = None;
    config.geo.geoip = None;
    config.routes_url = Some(origin.url("/redirect?token=synthetic-resource-token"));
    NetworkResources::load(&config).await.unwrap();
    {
        let requests = destination.state.lock().unwrap();
        assert_eq!(requests.requests.len(), 1);
        assert_eq!(requests.requests[0].0, "/rules");
        assert!(!requests.requests[0].1.contains_key("referer"));
    }
    assert_eq!(
        origin.state.lock().unwrap().requests[0].0,
        "/redirect?token=synthetic-resource-token"
    );
    origin.finish().await;
    destination.finish().await;
}

#[tokio::test]
async fn soga_compatibility_requires_explicit_disabled_health_checks_on_load_and_refresh() {
    let directory = tempfile::tempdir().unwrap();
    let http = HttpFixture::new().await;
    let mut config = config_mode(directory.path(), true);
    config.routes = None;
    config.dns_rules = None;
    config.geo.geosite = None;
    config.geo.geoip = None;
    config.routes_url = Some(http.url("/routes"));
    let route = |setting: &str| {
        format!("enable=true\n[[routes]]\nrules=['*']\n{setting}[[routes.Outs]]\ntype='direct'\n")
    };
    for setting in ["", "health_check=true\n"] {
        http.set("/routes", Reply::ok(route(setting)));
        assert!(NetworkResources::load(&config).await.is_err());
    }
    http.set("/routes", Reply::ok(route("health_check=false\n")));
    let (mut resources, old) = NetworkResources::load(&config).await.unwrap();
    let endpoint = Endpoint {
        host: Host::Name("fixture.invalid".into()),
        port: 443,
    };
    for setting in ["", "health_check=true\n"] {
        http.set("/routes", Reply::ok(route(setting)));
        assert!(resources.refresh(&config, true).await.is_err());
        assert_eq!(
            old.routes
                .choose(&endpoint, Transport::Tcp, 7, "127.0.0.1".parse().unwrap())
                .unwrap()
                .target,
            endpoint
        );
        http.set("/routes", Reply::ok(route("health_check=false\n")));
        assert!(resources.refresh(&config, true).await.unwrap().is_none());
    }
    http.finish().await;
}
