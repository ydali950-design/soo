use super::*;
use soo::config::{ProxyProtocolConfig, ProxyProtocolMode};

#[tokio::test]
async fn trusted_proxy_headers_drive_real_authorization_and_online_ip() {
    for version in [1, 2] {
        let f = Fixture::with_network_limits(
            false,
            10,
            8,
            16,
            None,
            ProxyProtocolConfig {
                mode: ProxyProtocolMode::Required,
                trusted_cidrs: vec!["127.0.0.0/8".parse().unwrap()],
            },
        )
        .await;
        let backend = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut tcp = TcpStream::connect(f.address).await.unwrap();
        if version == 1 {
            tcp.write_all(b"PROXY TCP4 192.0.2.7 198.51.100.1 1234 443\r\n")
                .await
                .unwrap();
        } else {
            let mut header = b"\r\n\r\n\0\r\nQUIT\n".to_vec();
            header.extend_from_slice(&[
                0x21, 0x11, 0, 12, 192, 0, 2, 7, 198, 51, 100, 1, 4, 210, 1, 187,
            ]);
            tcp.write_all(&header).await.unwrap();
        }
        let mut client = TlsConnector::from(f.client.clone())
            .connect("localhost".try_into().unwrap(), tcp)
            .await
            .unwrap();
        request(&mut client, &f.credential, 1, backend.local_addr().unwrap()).await;
        let (mut upstream, _) = timeout(Duration::from_secs(3), backend.accept())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            f.state.users.alive()[0].ip,
            "192.0.2.7".parse::<std::net::IpAddr>().unwrap()
        );
        client.write_all(b"payload").await.unwrap();
        client.flush().await.unwrap();
        let mut data = [0; 7];
        upstream.read_exact(&mut data).await.unwrap();
        assert_eq!(&data, b"payload");
        assert_eq!(f.state.meter.take(&[])[0].u, 7);
        f.finish().await;
    }
}
