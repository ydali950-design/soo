//! Optional independent-client interoperability. No system proxy, TUN, or production endpoint.
//! TLS fingerprint syntax: https://wiki.metacubex.one/en/config/proxies/tls/
use sha2::{Digest, Sha224, Sha256};
use soo::{
    config::ServerConfig,
    model::{Endpoint, Host, User, UserSnapshot},
    protocol,
    routing::RouteTable,
    server::{self, ServerState},
    users::{Meter, Registry},
};
use std::{
    process::Stdio,
    sync::{Arc, RwLock},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream, UdpSocket},
    process::Command,
    time::timeout,
};
use tokio_util::sync::CancellationToken;

#[tokio::test]
#[ignore = "requires SOO_TEST_MIHOMO pointing to an independently installed mihomo binary"]
async fn independent_client_tcp_and_udp_with_pinned_test_certificate() {
    let binary = std::env::var_os("SOO_TEST_MIHOMO").expect("SOO_TEST_MIHOMO is required");
    let files = tempfile::tempdir().unwrap();
    let cert = rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
    let cert_path = files.path().join("server.pem");
    let key_path = files.path().join("server.key");
    std::fs::write(&cert_path, cert.cert.pem()).unwrap();
    std::fs::write(&key_path, cert.signing_key.serialize_pem()).unwrap();
    let users = Arc::new(Registry::default());
    users
        .apply(
            UserSnapshot::Active(vec![User {
                id: 7,
                credential: hex::encode(Sha224::digest(b"local-interop-fixture")),
                speed_mbps: 0.0,
                max_ips: 0,
                forbidden_ips: vec![],
                forbidden_ports: vec![],
                disconnect_ips: Default::default(),
            }]),
            0.0,
        )
        .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let state = Arc::new(ServerState {
        users,
        meter: Arc::new(Meter::default()),
        routes: RwLock::new(Arc::new(RouteTable::direct())),
        tls: RwLock::new(Some(server::tls_config(&cert_path, &key_path).unwrap())),
        inbound: RwLock::new(Arc::new(soo::inbound::Inbound::trojan())),
        replays: Default::default(),
        distributed: None,
        tcp_distributed: None,
    });
    let config = ServerConfig {
        listen: address,
        port_from_panel: false,
        protocol: Default::default(),
        certificate: cert_path,
        private_key: key_path,
        max_connections: 16,
        user_tcp_limit: 0,
        handshake_timeout_secs: 5,
        connect_timeout_secs: 5,
        idle_timeout_secs: 10,
        max_udp_targets: 8,
        max_udp_sockets: 16,
        block_private_addresses: false,
        proxy_protocol: Default::default(),
        udp_proxy_protocol: None,
        udp_idle_timeout_secs: None,
    };
    let stop = CancellationToken::new();
    let _stop_guard = stop.clone().drop_guard();
    let server = tokio::spawn(server::serve(listener, config, state, stop.clone()));
    let reservation = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mixed = reservation.local_addr().unwrap();
    drop(reservation);
    let yaml = format!(
        "mixed-port: {}\nallow-lan: false\nbind-address: 127.0.0.1\nmode: rule\nlog-level: warning\nipv6: false\nproxies:\n  - name: soo-test\n    type: trojan\n    server: 127.0.0.1\n    port: {}\n    password: local-interop-fixture\n    sni: localhost\n    fingerprint: '{}'\n    skip-cert-verify: false\n    udp: true\nrules:\n  - MATCH,soo-test\n",
        mixed.port(),
        address.port(),
        hex::encode(Sha256::digest(cert.cert.der()))
    );
    let config_path = files.path().join("mihomo.yaml");
    std::fs::write(&config_path, yaml).unwrap();
    let mut child = Command::new(binary)
        .arg("-d")
        .arg(files.path())
        .arg("-f")
        .arg(config_path)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    timeout(Duration::from_secs(5), async {
        loop {
            if TcpStream::connect(mixed).await.is_ok() {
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
    .unwrap();

    let http = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let http_address = http.local_addr().unwrap();
    let backend = tokio::spawn(async move {
        let (mut c, _) = http.accept().await.unwrap();
        let mut raw = [0u8; 4096];
        let n = c.read(&mut raw).await.unwrap();
        assert!(String::from_utf8_lossy(&raw[..n]).starts_with("GET /interop HTTP/1.1"));
        c.write_all(
            b"HTTP/1.1 200 OK\r\nContent-Length: 11\r\nConnection: close\r\n\r\nsoo-interop",
        )
        .await
        .unwrap();
    });
    let mut proxy = TcpStream::connect(mixed).await.unwrap();
    proxy.write_all(format!("GET http://{http_address}/interop HTTP/1.1\r\nHost: {http_address}\r\nConnection: close\r\n\r\n").as_bytes()).await.unwrap();
    let mut response = Vec::new();
    timeout(Duration::from_secs(5), proxy.read_to_end(&mut response))
        .await
        .unwrap()
        .unwrap();
    assert!(response.ends_with(b"soo-interop"));
    backend.await.unwrap();

    let echo = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let destination = echo.local_addr().unwrap();
    let backend = tokio::spawn(async move {
        let mut b = [0u8; 32];
        let (n, source) = echo.recv_from(&mut b).await.unwrap();
        echo.send_to(&b[..n], source).await.unwrap();
    });
    let mut control = TcpStream::connect(mixed).await.unwrap();
    control.write_all(&[5, 1, 0]).await.unwrap();
    let mut method = [0u8; 2];
    control.read_exact(&mut method).await.unwrap();
    assert_eq!(method, [5, 0]);
    control
        .write_all(&[5, 3, 0, 1, 127, 0, 0, 1, 0, 0])
        .await
        .unwrap();
    let mut reply = [0u8; 3];
    control.read_exact(&mut reply).await.unwrap();
    assert_eq!(reply, [5, 0, 0]);
    let relay = protocol::read_endpoint(&mut control).await.unwrap();
    let Host::Ip(mut ip) = relay.host else {
        panic!("SOCKS relay must be a literal address")
    };
    if ip.is_unspecified() {
        ip = mixed.ip();
    }
    let udp = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    udp.connect(std::net::SocketAddr::new(ip, relay.port))
        .await
        .unwrap();
    let mut packet = vec![0, 0, 0];
    protocol::write_endpoint(
        &mut packet,
        &Endpoint {
            host: Host::Ip(destination.ip()),
            port: destination.port(),
        },
    )
    .await
    .unwrap();
    packet.extend_from_slice(b"UDP-interop");
    udp.send(&packet).await.unwrap();
    let mut raw = [0u8; 1024];
    let n = timeout(Duration::from_secs(5), udp.recv(&mut raw))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(&raw[..3], &[0, 0, 0]);
    let mut payload = &raw[3..n];
    let returned = protocol::read_endpoint(&mut payload).await.unwrap();
    assert_eq!(returned.port, destination.port());
    assert_eq!(payload, b"UDP-interop");
    backend.await.unwrap();
    child.kill().await.unwrap();
    child.wait().await.unwrap();
    stop.cancel();
    server.await.unwrap().unwrap();
}
