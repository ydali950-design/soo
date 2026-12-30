use super::*;

async fn tcp_pair(f: &Fixture) -> (TlsStream<TcpStream>, TcpStream) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut client = f.connect().await;
    request(
        &mut client,
        &f.credential,
        1,
        listener.local_addr().unwrap(),
    )
    .await;
    let (upstream, _) = timeout(Duration::from_secs(2), listener.accept())
        .await
        .unwrap()
        .unwrap();
    (client, upstream)
}

async fn echo_byte(client: &mut TlsStream<TcpStream>, upstream: &mut TcpStream) {
    client.write_all(b"a").await.unwrap();
    client.flush().await.unwrap();
    let mut value = [0];
    timeout(Duration::from_secs(2), upstream.read_exact(&mut value))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(value, *b"a");
    upstream.write_all(&value).await.unwrap();
    timeout(Duration::from_secs(2), client.read_exact(&mut value))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(value, *b"a");
}

#[tokio::test]
async fn unlimited_tcp_idle_does_not_disable_udp_idle_deadline() {
    let f = Fixture::with_server_config(false, 0, 8, 16, None, Default::default(), |config| {
        config.udp_idle_timeout_secs = Some(1);
    })
    .await;
    let (mut tcp, mut upstream) = tcp_pair(&f).await;
    echo_byte(&mut tcp, &mut upstream).await;
    let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let mut udp = udp_association(&f).await;
    udp_echo(&mut udp, &socket).await;
    closed(&mut udp).await;
    echo_byte(&mut tcp, &mut upstream).await;
    assert_eq!(f.state.users.alive().len(), 1);
    f.finish().await;
}

#[tokio::test]
async fn udp_over_tcp_uses_udp_idle_deadline_instead_of_tcp_deadline() {
    let f = Fixture::with_server_config(false, 1, 8, 16, None, Default::default(), |config| {
        config.udp_idle_timeout_secs = Some(4);
    })
    .await;
    let (mut tcp, mut upstream) = tcp_pair(&f).await;
    echo_byte(&mut tcp, &mut upstream).await;
    let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let mut udp = udp_association(&f).await;
    udp_echo(&mut udp, &socket).await;
    closed(&mut tcp).await;
    udp_echo(&mut udp, &socket).await;
    f.finish().await;
}
