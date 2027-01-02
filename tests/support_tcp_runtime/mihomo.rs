//! An independent client for the real native SSR UDP path, not UDP-over-TCP.
use super::{DEADLINE, PAYLOAD, closed, endpoint};
use soo::{model::Host, protocol};
use std::{net::SocketAddr, process::Stdio, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream, UdpSocket},
    process::{Child, Command},
    time::timeout,
};

pub struct Mihomo {
    mixed: SocketAddr,
    child: Child,
    _files: tempfile::TempDir,
}

impl Mihomo {
    pub async fn start(server: SocketAddr) -> Self {
        let binary = std::env::var_os("SOO_TEST_MIHOMO").expect("SOO_TEST_MIHOMO is required");
        let reservation = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mixed = reservation.local_addr().unwrap();
        drop(reservation);
        let files = tempfile::tempdir().unwrap();
        let marker = files.path().join("post-up.ready");
        assert!(!marker.try_exists().unwrap());
        let config = files.path().join("mihomo.yaml");
        std::fs::write(&config, format!(
            "mixed-port: {}\nallow-lan: false\nbind-address: 127.0.0.1\nmode: rule\nlog-level: warning\nipv6: false\nproxies:\n  - name: soo-test\n    type: ssr\n    server: 127.0.0.1\n    port: {}\n    cipher: chacha20-ietf\n    password: local-carrier-fixture\n    protocol: auth_aes128_sha1\n    protocol-param: '7:local-user-fixture'\n    obfs: tls1.2_ticket_auth\n    udp: true\nrules:\n  - MATCH,soo-test\n",
            mixed.port(), server.port(),
        )).unwrap();
        let mut child = Command::new(binary)
            .arg("-d").arg(files.path()).arg("-f").arg(config)
            .arg("-post-up")
            .arg(r#"umask 077; printf '%s\n' 'soo-test-mihomo-post-up-v1' > "$SOO_TEST_MIHOMO_READY_FILE""#)
            .env("SOO_TEST_MIHOMO_READY_FILE", &marker)
            .stdout(Stdio::inherit()).stderr(Stdio::inherit())
            .kill_on_drop(true).spawn().unwrap();
        timeout(Duration::from_secs(10), async {
            loop {
                assert!(
                    child.try_wait().unwrap().is_none(),
                    "Mihomo exited before readiness"
                );
                let post_up = match std::fs::read(&marker) {
                    Ok(bytes) => bytes == b"soo-test-mihomo-post-up-v1\n",
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
                    Err(error) => panic!("post-up marker: {error}"),
                };
                let mixed_tcp = TcpStream::connect(mixed).await.is_ok();
                assert!(
                    child.try_wait().unwrap().is_none(),
                    "Mihomo exited during readiness"
                );
                if post_up && mixed_tcp {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(40)).await;
            }
        })
        .await
        .expect("Mihomo post-up/TCP readiness deadline");
        Self {
            mixed,
            child,
            _files: files,
        }
    }

    async fn socks(&mut self, command: u8, target: SocketAddr) -> (TcpStream, SocketAddr) {
        assert!(
            self.child.try_wait().unwrap().is_none(),
            "Mihomo exited before SOCKS"
        );
        timeout(DEADLINE, async {
            let mut stream = TcpStream::connect(self.mixed).await.unwrap();
            stream.write_all(&[5, 1, 0]).await.unwrap();
            let mut greeting = [0; 2];
            stream.read_exact(&mut greeting).await.unwrap();
            assert_eq!(greeting, [5, 0]);
            stream.write_all(&[5, command, 0]).await.unwrap();
            protocol::write_endpoint(&mut stream, &endpoint(target))
                .await
                .unwrap();
            let mut reply = [0; 3];
            stream.read_exact(&mut reply).await.unwrap();
            assert_eq!(reply, [5, 0, 0]);
            let relay = protocol::read_endpoint(&mut stream).await.unwrap();
            let Host::Ip(mut ip) = relay.host else {
                panic!("literal relay required")
            };
            if ip.is_unspecified() {
                ip = self.mixed.ip();
            }
            (stream, SocketAddr::new(ip, relay.port))
        })
        .await
        .unwrap()
    }

    /// SOCKS success alone is not an upstream admission. Verify one full echo.
    pub async fn tcp_pair(&mut self) -> (TcpStream, TcpStream) {
        let backend = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let (mut stream, _) = self.socks(1, backend.local_addr().unwrap()).await;
        timeout(DEADLINE, async {
            stream.write_all(PAYLOAD).await.unwrap();
            let (mut upstream, _) = backend.accept().await.unwrap();
            let mut bytes = vec![0; PAYLOAD.len()];
            upstream.read_exact(&mut bytes).await.unwrap();
            assert_eq!(bytes, PAYLOAD);
            upstream.write_all(&bytes).await.unwrap();
            stream.read_exact(&mut bytes).await.unwrap();
            assert_eq!(bytes, PAYLOAD);
            (stream, upstream)
        })
        .await
        .unwrap()
    }

    pub async fn rejected_tcp(&mut self) {
        let backend = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let (mut stream, _) = self.socks(1, backend.local_addr().unwrap()).await;
        stream.write_all(PAYLOAD).await.unwrap();
        closed(&mut stream).await;
        assert!(
            timeout(Duration::from_millis(150), backend.accept())
                .await
                .is_err()
        );
    }

    pub async fn udp(&mut self) -> NativeUdp {
        let (control, relay) = self.socks(3, "127.0.0.1:0".parse().unwrap()).await;
        let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        socket.connect(relay).await.unwrap();
        NativeUdp {
            socket,
            _control: control,
        }
    }

    pub async fn finish(mut self) {
        assert!(
            self.child.try_wait().unwrap().is_none(),
            "Mihomo exited unexpectedly"
        );
        timeout(DEADLINE, self.child.kill()).await.unwrap().unwrap();
        timeout(DEADLINE, self.child.wait()).await.unwrap().unwrap();
    }
}

pub struct NativeUdp {
    socket: UdpSocket,
    _control: TcpStream,
}

impl NativeUdp {
    async fn send(&self, target: SocketAddr) {
        let mut packet = vec![0, 0, 0];
        protocol::write_endpoint(&mut packet, &endpoint(target))
            .await
            .unwrap();
        packet.extend_from_slice(PAYLOAD);
        assert_eq!(self.socket.send(&packet).await.unwrap(), packet.len());
    }

    pub async fn echo(&self, target: &UdpSocket) {
        timeout(DEADLINE, async {
            self.send(target.local_addr().unwrap()).await;
            let mut bytes = [0; 512];
            let (n, source) = target.recv_from(&mut bytes).await.unwrap();
            assert_eq!(&bytes[..n], PAYLOAD);
            target.send_to(&bytes[..n], source).await.unwrap();
            let n = self.socket.recv(&mut bytes).await.unwrap();
            assert_eq!(&bytes[..3], &[0, 0, 0]);
            let mut rest = &bytes[3..n];
            assert_eq!(
                protocol::read_endpoint(&mut rest).await.unwrap(),
                endpoint(target.local_addr().unwrap())
            );
            assert_eq!(rest, PAYLOAD);
        })
        .await
        .unwrap();
    }

    pub async fn rejected(&self, target: &UdpSocket) {
        self.send(target.local_addr().unwrap()).await;
        assert!(
            timeout(Duration::from_secs(1), target.recv_from(&mut [0; 512]))
                .await
                .is_err()
        );
        assert!(
            timeout(Duration::from_millis(150), self.socket.recv(&mut [0; 512]))
                .await
                .is_err()
        );
    }
}
