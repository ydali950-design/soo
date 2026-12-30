use super::*;
use std::{
    pin::Pin,
    task::{Context, Poll},
};

#[tokio::test]
async fn wildcard_listener_accepts_ipv4_and_ipv6_for_tcp_and_ssr_udp() {
    let sockets = Listeners::bind("[::]:0".parse().unwrap(), InboundProtocol::Ssr).unwrap();
    let port = sockets.listener.local_addr().unwrap().port();
    let datagrams = sockets.datagrams.as_ref().unwrap();
    for ip in ["127.0.0.1", "::1"] {
        let target = SocketAddr::new(ip.parse().unwrap(), port);
        let _tcp = TcpStream::connect(target).await.unwrap();
        timeout(Duration::from_secs(2), sockets.listener.accept())
            .await
            .unwrap()
            .unwrap();
        let udp = UdpSocket::bind(SocketAddr::new(ip.parse().unwrap(), 0))
            .await
            .unwrap();
        udp.send_to(b"dual-stack", target).await.unwrap();
        let mut payload = [0; 16];
        let (size, source) = timeout(Duration::from_secs(2), datagrams.recv_from(&mut payload))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(&payload[..size], b"dual-stack");
        datagrams.send_to(&payload[..size], source).await.unwrap();
        let (size, _) = timeout(Duration::from_secs(2), udp.recv_from(&mut payload))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(&payload[..size], b"dual-stack");
    }
}

#[tokio::test]
async fn ssr_udp_bind_conflict_releases_partial_tcp_bind() {
    let occupied = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let address = occupied.local_addr().unwrap();
    assert!(Listeners::bind(address, InboundProtocol::Ssr).is_err());
    let tcp = TcpListener::bind(address).await.unwrap();
    drop((tcp, occupied));
    assert!(Listeners::bind(address, InboundProtocol::Ssr).is_ok());
}

#[tokio::test]
async fn udp_target_reaping_honors_the_selected_idle_timeout_and_releases_capacity() {
    let socket = Arc::new(UdpSocket::bind("127.0.0.1:0").await.unwrap());
    let address = socket.local_addr().unwrap();
    let budget = Arc::new(Semaphore::new(1));
    let permit = budget.clone().acquire_owned().await.unwrap();
    let task = tokio::spawn(async move {
        let _permit = permit;
        std::future::pending::<()>().await;
    });
    let mut sockets = HashMap::from([(
        (address, address),
        UdpTarget {
            socket,
            last: Arc::new(Mutex::new(Instant::now() - Duration::from_secs(70))),
            task,
        },
    )]);
    reap_udp_targets(&mut sockets, Duration::from_secs(120)).await;
    assert_eq!(sockets.len(), 1);
    assert_eq!(budget.available_permits(), 0);
    reap_udp_targets(&mut sockets, Duration::from_secs(60)).await;
    assert!(sockets.is_empty());
    assert_eq!(budget.available_permits(), 1);
}

// Like a framed protocol writer: write accepts into memory; flush reaches the socket.
struct BufferedFailure {
    accepted: usize,
    fail_at: usize,
}
impl AsyncWrite for BufferedFailure {
    fn poll_write(
        mut self: Pin<&mut Self>,
        _: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        let size = data.len().min(3);
        self.accepted += size;
        Poll::Ready(Ok(size))
    }
    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Poll::Ready(if self.accepted >= self.fail_at {
            Err(std::io::ErrorKind::BrokenPipe.into())
        } else {
            Ok(())
        })
    }
    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        self.poll_flush(cx)
    }
}

#[tokio::test]
async fn buffered_bytes_are_billed_only_after_each_successful_flush() {
    let users = Registry::default();
    let credential = "a".repeat(56);
    users
        .apply(
            crate::model::UserSnapshot::Active(vec![crate::model::User {
                id: 7,
                credential: credential.clone(),
                speed_mbps: 0.0,
                max_ips: 0,
                forbidden_ips: vec![],
                forbidden_ports: vec![],
                disconnect_ips: Default::default(),
            }]),
            0.0,
        )
        .unwrap();
    let lease = users
        .acquire(&credential, "127.0.0.1".parse().unwrap())
        .unwrap();
    for (fail_at, expected) in [(3, 0), (6, 3)] {
        let mut writer = BufferedFailure {
            accepted: 0,
            fail_at,
        };
        let meter = Meter::default();
        assert!(
            write_counted(
                &mut writer,
                b"abcdef",
                false,
                &lease,
                &meter,
                &Activity::new()
            )
            .await
            .is_err()
        );
        assert_eq!(meter.take(&[]).iter().map(|v| v.d).sum::<u64>(), expected);
    }
    let mut writer = BufferedFailure {
        accepted: 0,
        fail_at: 0,
    };
    assert!(
        write_counted(
            &mut writer,
            &[],
            false,
            &lease,
            &Meter::default(),
            &Activity::new()
        )
        .await
        .is_err()
    );
}
