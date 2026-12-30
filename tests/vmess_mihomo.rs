//! Independent VMess client checks on loopback only; no system proxy/TUN changes.
use soo::{
    model::Host,
    protocol,
    vmess::{self, Authenticator, Identity, ReplayCache},
    wire::Channel,
};
use std::{
    net::{IpAddr, SocketAddr},
    process::Stdio,
    sync::Arc,
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream, UdpSocket},
    process::Command,
    task::JoinSet,
    time::timeout,
};
const UUID: &str = "00112233-4455-4677-8899-aabbccddeeff";
fn uuid() -> [u8; 16] {
    hex::decode(UUID.replace('-', ""))
        .unwrap()
        .try_into()
        .unwrap()
}
async fn socks(mixed: SocketAddr, command: u8, dest: SocketAddr) -> (TcpStream, SocketAddr) {
    let mut c = TcpStream::connect(mixed).await.unwrap();
    c.write_all(&[5, 1, 0]).await.unwrap();
    let mut method = [0; 2];
    c.read_exact(&mut method).await.unwrap();
    assert_eq!(method, [5, 0]);
    c.write_all(&[5, command, 0]).await.unwrap();
    protocol::write_endpoint(
        &mut c,
        &soo::model::Endpoint {
            host: Host::Ip(dest.ip()),
            port: dest.port(),
        },
    )
    .await
    .unwrap();
    let mut reply = [0; 3];
    c.read_exact(&mut reply).await.unwrap();
    assert_eq!(reply, [5, 0, 0]);
    let address = protocol::read_endpoint(&mut c).await.unwrap();
    let Host::Ip(mut ip) = address.host else {
        panic!("literal relay address required")
    };
    if ip.is_unspecified() {
        ip = mixed.ip();
    }
    (c, SocketAddr::new(ip, address.port))
}
async fn run(cipher: &str, padding: bool) {
    let binary = std::env::var_os("SOO_TEST_MIHOMO").expect("SOO_TEST_MIHOMO is required");
    let files = tempfile::tempdir().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let auth = Arc::new(
        Authenticator::new(
            vec![Identity::new(7, uuid()).unwrap()],
            Arc::new(ReplayCache::default()),
        )
        .unwrap(),
    );
    let server = tokio::spawn(async move {
        let mut sessions = JoinSet::new();
        loop {
            tokio::select! {
                accepted=listener.accept()=>{let(c,_)=accepted.unwrap();let auth=auth.clone();sessions.spawn(async move{
                    let session=timeout(Duration::from_secs(5),vmess::accept(Box::new(c),&auth)).await.unwrap().unwrap();
                    assert_eq!(session.user_id,7);
                    let Host::Ip(ip)=session.destination.host else{panic!("test destination must be literal")};assert!(ip.is_loopback());
                    let destination=SocketAddr::new(ip,session.destination.port);
                    match session.channel{
                        Channel::Tcp(mut stream)=>{let mut remote=TcpStream::connect(destination).await.unwrap();let _=tokio::io::copy_bidirectional_with_sizes(&mut stream,&mut remote,16_200,16_200).await;},
                        Channel::Udp{mut reader,mut writer}=>{let socket=UdpSocket::bind("127.0.0.1:0").await.unwrap();socket.connect(destination).await.unwrap();let mut response=vec![0;65535];loop{tokio::select!{
                            packet=reader.read_packet()=>match packet{Ok(Some(packet))=>{socket.send(&packet).await.unwrap();},Ok(None)|Err(_)=>break},
                            read=socket.recv(&mut response)=>{let size=read.unwrap();writer.write_packet(&response[..size]).await.unwrap();},
                        }}},
                    }
                });},
                finished=sessions.join_next(),if !sessions.is_empty()=>{finished.unwrap().unwrap();},
            }
        }
    });
    let guard = server.abort_handle();
    struct Abort(tokio::task::AbortHandle);
    impl Drop for Abort {
        fn drop(&mut self) {
            self.0.abort();
        }
    }
    let _guard = Abort(guard);
    let reservation = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mixed = reservation.local_addr().unwrap();
    drop(reservation);
    let yaml = format!(
        "mixed-port: {}\nallow-lan: false\nbind-address: 127.0.0.1\nmode: rule\nlog-level: warning\nipv6: false\nproxies:\n  - name: soo-vmess\n    type: vmess\n    server: 127.0.0.1\n    port: {}\n    uuid: {}\n    alterId: 0\n    cipher: {}\n    network: tcp\n    udp: true\n    packet-encoding: \"\"\n    global-padding: {}\n    authenticated-length: false\nrules:\n  - MATCH,soo-vmess\n",
        mixed.port(),
        address.port(),
        UUID,
        cipher,
        padding
    );
    let config = files.path().join("mihomo.yaml");
    std::fs::write(&config, yaml).unwrap();
    let mut child = Command::new(binary)
        .arg("-d")
        .arg(files.path())
        .arg("-f")
        .arg(&config)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    timeout(Duration::from_secs(10), async {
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
    let echo = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let destination = echo.local_addr().unwrap();
    let payload: Vec<u8> = (0..300_000).map(|i| (i % 251) as u8).collect();
    let expected = payload.clone();
    let backend = tokio::spawn(async move {
        let (mut c, _) = echo.accept().await.unwrap();
        let mut data = vec![0; expected.len()];
        c.read_exact(&mut data).await.unwrap();
        assert_eq!(data, expected);
        c.write_all(&data).await.unwrap();
        c.shutdown().await.unwrap();
    });
    let (mut proxy, _) = socks(mixed, 1, destination).await;
    proxy.write_all(&payload).await.unwrap();
    proxy.flush().await.unwrap();
    let mut reply = vec![0; payload.len()];
    timeout(Duration::from_secs(10), proxy.read_exact(&mut reply))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(reply, payload, "TCP {cipher} padding={padding}");
    drop(proxy);
    backend.await.unwrap();
    let echo = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let destination = echo.local_addr().unwrap();
    let backend = tokio::spawn(async move {
        let mut buffer = vec![0; 65535];
        for _ in 0..3 {
            let (n, source) = echo.recv_from(&mut buffer).await.unwrap();
            echo.send_to(&buffer[..n], source).await.unwrap();
        }
    });
    let (_control, relay) = socks(
        mixed,
        3,
        SocketAddr::new(IpAddr::V4(std::net::Ipv4Addr::LOCALHOST), 0),
    )
    .await;
    let udp = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    udp.connect(relay).await.unwrap();
    for size in [1, 1200, 8192] {
        eprintln!("testing UDP {cipher} padding={padding} size={size}");
        let payload: Vec<u8> = (0..size).map(|i| (i % 239) as u8).collect();
        let mut packet = vec![0, 0, 0];
        protocol::write_endpoint(
            &mut packet,
            &soo::model::Endpoint {
                host: Host::Ip(destination.ip()),
                port: destination.port(),
            },
        )
        .await
        .unwrap();
        packet.extend_from_slice(&payload);
        udp.send(&packet).await.unwrap();
        let mut response = vec![0; 65535];
        let n = timeout(Duration::from_secs(10), udp.recv(&mut response))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(&response[..3], &[0, 0, 0]);
        let mut remaining = &response[3..n];
        let target = protocol::read_endpoint(&mut remaining).await.unwrap();
        assert_eq!(target.port, destination.port());
        assert_eq!(
            remaining, payload,
            "UDP {cipher} padding={padding} size={size}"
        );
    }
    backend.await.unwrap();
    child.kill().await.unwrap();
    child.wait().await.unwrap();
    server.abort();
    let _ = server.await;
}
#[tokio::test]
#[ignore = "requires SOO_TEST_MIHOMO pointing to an independently installed mihomo binary"]
async fn independent_client_tcp_udp_both_ciphers_and_padding() {
    for cipher in ["aes-128-gcm", "chacha20-poly1305"] {
        for padding in [false, true] {
            timeout(Duration::from_secs(60), run(cipher, padding))
                .await
                .unwrap();
        }
    }
}
