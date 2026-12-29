//! Independent SSR TCP/UDP interoperability, using only loopback listeners.
//! Does not set system proxy, start TUN, or contact any panel/node.
use soo::{
    model::{Endpoint, Host},
    protocol,
    ssr::{self, Authenticator, Carrier, Identity},
    wire::Channel,
};
use std::{net::SocketAddr, process::Stdio, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream, UdpSocket},
    process::Command,
    task::JoinSet,
    time::timeout,
};

fn authentication() -> Authenticator {
    Authenticator::new(
        Carrier {
            password: "local-carrier-fixture".into(),
        },
        vec![
            Identity {
                user_id: 101,
                password: "local-user-fixture".into(),
            },
            Identity {
                user_id: 202,
                password: "another-user-fixture".into(),
            },
        ],
    )
    .unwrap()
}

async fn connect_socks(mixed: SocketAddr, destination: SocketAddr) -> TcpStream {
    let mut client = TcpStream::connect(mixed).await.unwrap();
    client.write_all(&[5, 1, 0]).await.unwrap();
    let mut method = [0; 2];
    client.read_exact(&mut method).await.unwrap();
    assert_eq!(method, [5, 0]);
    let mut request = vec![5, 1, 0];
    protocol::write_endpoint(
        &mut request,
        &Endpoint {
            host: Host::Ip(destination.ip()),
            port: destination.port(),
        },
    )
    .await
    .unwrap();
    client.write_all(&request).await.unwrap();
    let mut reply = [0; 3];
    client.read_exact(&mut reply).await.unwrap();
    assert_eq!(reply, [5, 0, 0]);
    protocol::read_endpoint(&mut client).await.unwrap();
    client
}

#[tokio::test]
#[ignore = "requires SOO_TEST_MIHOMO pointing to an independently installed mihomo binary"]
async fn independent_ssr_carrier_tcp_and_udp() {
    let binary = std::env::var_os("SOO_TEST_MIHOMO").expect("SOO_TEST_MIHOMO is required");
    let auth = Arc::new(authentication());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let udp_listener = UdpSocket::bind(address).await.unwrap();
    let task_auth = auth.clone();
    let tcp = tokio::spawn(async move {
        let mut jobs = JoinSet::new();
        loop {
            tokio::select! {
                accepted=listener.accept()=>{
                    let (stream,_)=accepted.unwrap(); let auth=task_auth.clone();
                    jobs.spawn(async move {
                        let session=timeout(Duration::from_secs(5),ssr::accept(Box::new(stream),&auth)).await.unwrap().unwrap();
                        assert_eq!(session.user_id,101); let Host::Ip(ip)=session.destination.host else {panic!("literal loopback target required")};
                        let Channel::Tcp(mut stream)=session.channel else {panic!("TCP channel required")};
                        let mut outbound=TcpStream::connect(SocketAddr::new(ip,session.destination.port)).await.unwrap();
                        tokio::io::copy_bidirectional(&mut stream,&mut outbound).await.unwrap();
                    });
                }
                result=jobs.join_next(),if !jobs.is_empty()=>{result.unwrap().unwrap();}
            }
        }
    });
    let task_auth = auth.clone();
    let udp = tokio::spawn(async move {
        let mut buffer = vec![0; 65507];
        loop {
            let (size, client) = udp_listener.recv_from(&mut buffer).await.unwrap();
            let packet = ssr::decode_udp(&task_auth, &buffer[..size]).unwrap();
            assert_eq!(packet.user_id, 101);
            let Host::Ip(ip) = packet.destination.host else {
                panic!("literal loopback target required")
            };
            let outbound = UdpSocket::bind("127.0.0.1:0").await.unwrap();
            outbound
                .connect(SocketAddr::new(ip, packet.destination.port))
                .await
                .unwrap();
            outbound.send(&packet.payload).await.unwrap();
            let size = timeout(Duration::from_secs(5), outbound.recv(&mut buffer))
                .await
                .unwrap()
                .unwrap();
            let reply = ssr::encode_udp(&task_auth, &packet.destination, &buffer[..size]).unwrap();
            udp_listener.send_to(&reply, client).await.unwrap();
        }
    });
    let reservation = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mixed = reservation.local_addr().unwrap();
    drop(reservation);
    let files = tempfile::tempdir().unwrap();
    let config = files.path().join("mihomo.yaml");
    std::fs::write(&config,format!("mixed-port: {}\nallow-lan: false\nbind-address: 127.0.0.1\nmode: rule\nlog-level: warning\nipv6: false\nproxies:\n  - name: soo-test\n    type: ssr\n    server: 127.0.0.1\n    port: {}\n    cipher: chacha20-ietf\n    password: local-carrier-fixture\n    protocol: auth_aes128_sha1\n    protocol-param: '101:local-user-fixture'\n    obfs: tls1.2_ticket_auth\n    udp: true\nrules:\n  - MATCH,soo-test\n",mixed.port(),address.port())).unwrap();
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
                "Mihomo exited during startup"
            );
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
    })
    .await
    .unwrap();
    let echo = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let echo_address = echo.local_addr().unwrap();
    let backend = tokio::spawn(async move {
        let (mut stream, _) = echo.accept().await.unwrap();
        let (mut read, mut write) = stream.split();
        tokio::io::copy(&mut read, &mut write).await.unwrap();
    });
    let mut client = connect_socks(mixed, echo_address).await;
    let payload: Vec<u8> = (0..524_288).map(|n| (n % 251) as u8).collect();
    let (mut read, mut write) = client.split();
    let mut returned = vec![0; payload.len()];
    timeout(Duration::from_secs(15), async {
        tokio::try_join!(
            async {
                write.write_all(&payload).await?;
                write.flush().await
            },
            async { read.read_exact(&mut returned).await.map(|_| ()) }
        )
        .unwrap();
    })
    .await
    .unwrap();
    assert_eq!(returned, payload);
    client.shutdown().await.unwrap();
    drop(client);
    timeout(Duration::from_secs(5), backend)
        .await
        .unwrap()
        .unwrap();

    let echo = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let target = echo.local_addr().unwrap();
    let backend = tokio::spawn(async move {
        let mut bytes = [0; 4096];
        for _ in 0..3 {
            let (n, from) = echo.recv_from(&mut bytes).await.unwrap();
            echo.send_to(&bytes[..n], from).await.unwrap();
        }
    });
    let mut control = TcpStream::connect(mixed).await.unwrap();
    control.write_all(&[5, 1, 0]).await.unwrap();
    let mut reply = [0; 2];
    control.read_exact(&mut reply).await.unwrap();
    assert_eq!(reply, [5, 0]);
    control
        .write_all(&[5, 3, 0, 1, 127, 0, 0, 1, 0, 0])
        .await
        .unwrap();
    let mut reply = [0; 3];
    control.read_exact(&mut reply).await.unwrap();
    assert_eq!(reply, [5, 0, 0]);
    let relay = protocol::read_endpoint(&mut control).await.unwrap();
    let Host::Ip(mut ip) = relay.host else {
        panic!("literal relay required")
    };
    if ip.is_unspecified() {
        ip = mixed.ip();
    }
    let client = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    client
        .connect(SocketAddr::new(ip, relay.port))
        .await
        .unwrap();
    for data in [b"one".to_vec(), vec![37; 1234], b"three".to_vec()] {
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
        packet.extend_from_slice(&data);
        client.send(&packet).await.unwrap();
        let mut response = [0; 4096];
        let n = timeout(Duration::from_secs(5), client.recv(&mut response))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(&response[..3], &[0, 0, 0]);
        let mut remainder = &response[3..n];
        let endpoint = protocol::read_endpoint(&mut remainder).await.unwrap();
        assert_eq!(endpoint.port, target.port());
        assert_eq!(remainder, data);
    }
    backend.await.unwrap();
    drop(control);
    child.kill().await.unwrap();
    child.wait().await.unwrap();
    tcp.abort();
    udp.abort();
    let _ = tcp.await;
    let _ = udp.await;
}
