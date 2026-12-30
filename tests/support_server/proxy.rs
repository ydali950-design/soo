use super::*;
use soo::config::{ProxyProtocolConfig, ProxyProtocolMode};

fn proxy_config(mode: ProxyProtocolMode, trusted: &str) -> ProxyProtocolConfig {
    ProxyProtocolConfig {
        mode,
        trusted_cidrs: vec![trusted.parse().unwrap()],
    }
}

fn header(version: u8, last_octet: u8) -> Vec<u8> {
    match version {
        0 => Vec::new(),
        1 => format!("PROXY TCP4 192.0.2.{last_octet} 198.51.100.1 1234 443\r\n").into_bytes(),
        2 => {
            let mut bytes = b"\r\n\r\n\0\r\nQUIT\n".to_vec();
            bytes.extend_from_slice(&[
                0x21, 0x11, 0, 12, 192, 0, 2, last_octet, 198, 51, 100, 1, 4, 210, 1, 187,
            ]);
            bytes
        }
        _ => unreachable!(),
    }
}

async fn connect_header(f: &Fixture, header: &[u8]) -> TlsStream<TcpStream> {
    let mut tcp = TcpStream::connect(f.address).await.unwrap();
    tcp.write_all(header).await.unwrap();
    timeout(
        Duration::from_secs(3),
        TlsConnector::from(f.client.clone()).connect("localhost".try_into().unwrap(), tcp),
    )
    .await
    .expect("TLS handshake timed out")
    .unwrap()
}

async fn open_upstream(f: &Fixture, client: &mut TlsStream<TcpStream>) -> TcpStream {
    let backend = TcpListener::bind("127.0.0.1:0").await.unwrap();
    request(client, &f.credential, 1, backend.local_addr().unwrap()).await;
    timeout(Duration::from_secs(3), backend.accept())
        .await
        .expect("authorized connection did not reach upstream")
        .unwrap()
        .0
}

async fn rejected_request(f: &Fixture, client: &mut TlsStream<TcpStream>) {
    let backend = TcpListener::bind("127.0.0.1:0").await.unwrap();
    request(client, &f.credential, 1, backend.local_addr().unwrap()).await;
    closed(client).await;
    assert!(
        timeout(Duration::from_millis(100), backend.accept())
            .await
            .is_err(),
        "denied source reached upstream"
    );
}

async fn rejected_header(f: &Fixture, header: &[u8]) {
    let mut tcp = TcpStream::connect(f.address).await.unwrap();
    tcp.write_all(header).await.unwrap();
    let result = timeout(
        Duration::from_secs(3),
        TlsConnector::from(f.client.clone()).connect("localhost".try_into().unwrap(), tcp),
    )
    .await
    .expect("invalid PROXY connection did not terminate");
    assert!(result.is_err(), "invalid PROXY connection reached TLS");
    assert!(f.state.users.alive().is_empty());
    assert!(f.state.meter.take(&[]).is_empty());
}

async fn assert_sources_and_payload(
    config: ProxyProtocolConfig,
    versions: &[u8],
    expected_sources: &[&str],
) {
    let f = Fixture::with_network_limits(false, 10, 8, 16, None, config).await;
    let mut sessions = Vec::new();
    for &version in versions {
        let mut client = connect_header(&f, &header(version, 6 + version)).await;
        let mut upstream = open_upstream(&f, &mut client).await;
        client.write_all(b"payload").await.unwrap();
        client.flush().await.unwrap();
        let mut upload = [0; 7];
        timeout(Duration::from_secs(2), upstream.read_exact(&mut upload))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(&upload, b"payload");
        upstream.write_all(b"response").await.unwrap();
        let mut download = [0; 8];
        timeout(Duration::from_secs(2), client.read_exact(&mut download))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(&download, b"response");
        sessions.push((client, upstream));
    }
    let actual = f
        .state
        .users
        .alive()
        .into_iter()
        .map(|row| {
            assert_eq!(row.user_id, 7);
            row.ip
        })
        .collect::<std::collections::BTreeSet<_>>();
    let expected = expected_sources
        .iter()
        .map(|ip| ip.parse::<std::net::IpAddr>().unwrap())
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(actual, expected);
    let state = f.state.clone();
    f.finish().await;
    let traffic = state.meter.take(&[]);
    assert_eq!(traffic.len(), 1);
    assert_eq!(traffic[0].user_id, 7);
    assert_eq!(
        (traffic[0].u, traffic[0].d),
        (7 * versions.len() as u64, 8 * versions.len() as u64)
    );
    drop(sessions);
}

#[tokio::test]
async fn optional_direct_and_both_proxy_versions_share_listener_and_bill_only_payload() {
    assert_sources_and_payload(
        proxy_config(ProxyProtocolMode::Optional, "127.0.0.1/32"),
        &[0, 1, 2],
        &["127.0.0.1", "192.0.2.7", "192.0.2.8"],
    )
    .await;
}

#[tokio::test]
async fn empty_source_allowlist_accepts_proxy_versions_and_preserves_mode_and_billing() {
    for (mode, versions, expected) in [
        (
            ProxyProtocolMode::Optional,
            &[0, 1, 2][..],
            &["127.0.0.1", "192.0.2.7", "192.0.2.8"][..],
        ),
        (
            ProxyProtocolMode::Required,
            &[1, 2][..],
            &["192.0.2.7", "192.0.2.8"][..],
        ),
    ] {
        assert_sources_and_payload(
            ProxyProtocolConfig {
                mode,
                trusted_cidrs: vec![],
            },
            versions,
            expected,
        )
        .await;
    }
}

#[tokio::test]
async fn empty_source_allowlist_keeps_required_proxy_header_mandatory() {
    let f = Fixture::with_network_limits(
        false,
        10,
        8,
        16,
        None,
        ProxyProtocolConfig {
            mode: ProxyProtocolMode::Required,
            trusted_cidrs: vec![],
        },
    )
    .await;
    rejected_header(&f, &[]).await;
    f.finish().await;
}

#[tokio::test]
async fn empty_source_allowlist_still_rejects_malformed_complete_headers() {
    for mode in [ProxyProtocolMode::Optional, ProxyProtocolMode::Required] {
        let f = Fixture::with_network_limits(
            false,
            10,
            8,
            16,
            None,
            ProxyProtocolConfig {
                mode,
                trusted_cidrs: vec![],
            },
        )
        .await;
        rejected_header(&f, b"PROXY TCP4 invalid 198.51.100.1 1234 443\r\n").await;
        let mut wrong_transport = header(2, 7);
        wrong_transport[13] = 0x12;
        rejected_header(&f, &wrong_transport).await;
        let mut oversized = header(2, 7);
        oversized[14..16].copy_from_slice(&4096_u16.to_be_bytes());
        rejected_header(&f, &oversized).await;
        f.finish().await;
    }
}

#[tokio::test]
async fn empty_source_allowlist_and_valid_proxy_headers_do_not_bypass_user_authentication() {
    for (mode, versions) in [
        (ProxyProtocolMode::Optional, &[0, 1, 2][..]),
        (ProxyProtocolMode::Required, &[1, 2][..]),
    ] {
        let f = Fixture::with_network_limits(
            false,
            10,
            8,
            16,
            None,
            ProxyProtocolConfig {
                mode,
                trusted_cidrs: vec![],
            },
        )
        .await;
        let invalid_credential = "f".repeat(56);
        assert_ne!(invalid_credential, f.credential);
        for &version in versions {
            let backend = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let mut client = connect_header(&f, &header(version, 7)).await;
            request(
                &mut client,
                &invalid_credential,
                1,
                backend.local_addr().unwrap(),
            )
            .await;
            closed(&mut client).await;
            assert!(
                timeout(Duration::from_millis(100), backend.accept())
                    .await
                    .is_err(),
                "unauthenticated PROXY connection reached upstream"
            );
            assert!(f.state.users.alive().is_empty());
            assert!(f.state.meter.take(&[]).is_empty());
        }
        f.finish().await;
    }
}

#[tokio::test]
async fn optional_disconnect_policy_uses_direct_peer_or_declared_proxy_source() {
    for blocked in ["127.0.0.1", "192.0.2.7"] {
        let f = Fixture::with_network_limits(
            false,
            10,
            8,
            16,
            None,
            proxy_config(ProxyProtocolMode::Optional, "127.0.0.1/32"),
        )
        .await;
        let mut user = fixture_user(&f.credential);
        user.disconnect_ips.insert(blocked.parse().unwrap());
        f.state
            .users
            .apply(UserSnapshot::Active(vec![user]), 0.0)
            .unwrap();
        for version in [0, 1, 2] {
            let source = if version == 0 {
                "127.0.0.1"
            } else {
                "192.0.2.7"
            };
            let mut client = connect_header(&f, &header(version, 7)).await;
            if source == blocked {
                rejected_request(&f, &mut client).await;
                assert!(f.state.users.alive().is_empty());
            } else {
                let upstream = open_upstream(&f, &mut client).await;
                let online = f.state.users.alive();
                assert_eq!(online.len(), 1);
                assert_eq!(online[0].ip, source.parse::<std::net::IpAddr>().unwrap());
                drop((client, upstream));
                wait_no_leases(&f).await;
            }
            assert!(f.state.meter.take(&[]).is_empty());
        }
        f.finish().await;
    }
}

#[tokio::test]
async fn optional_direct_and_proxy_sessions_share_ip_limit() {
    let f = Fixture::with_network_limits(
        false,
        10,
        8,
        16,
        None,
        proxy_config(ProxyProtocolMode::Optional, "127.0.0.1/32"),
    )
    .await;
    let mut user = fixture_user(&f.credential);
    user.max_ips = 1;
    f.state
        .users
        .apply(UserSnapshot::Active(vec![user]), 0.0)
        .unwrap();
    for holder_version in [0, 1, 2] {
        let mut holder = connect_header(&f, &header(holder_version, 7)).await;
        let upstream = open_upstream(&f, &mut holder).await;
        for denied_version in [0, 1, 2] {
            if holder_version == 0 && denied_version == 0 {
                continue;
            }
            let mut denied = connect_header(&f, &header(denied_version, 8)).await;
            rejected_request(&f, &mut denied).await;
        }
        let online = f.state.users.alive();
        assert_eq!(online.len(), 1);
        assert_eq!(
            online[0].ip,
            if holder_version == 0 {
                "127.0.0.1"
            } else {
                "192.0.2.7"
            }
            .parse::<std::net::IpAddr>()
            .unwrap()
        );
        drop((holder, upstream));
        wait_no_leases(&f).await;
        assert!(f.state.meter.take(&[]).is_empty());
    }
    f.finish().await;
}

#[tokio::test]
async fn optional_untrusted_peer_can_connect_directly_but_cannot_supply_proxy_headers() {
    let f = Fixture::with_network_limits(
        false,
        10,
        8,
        16,
        None,
        proxy_config(ProxyProtocolMode::Optional, "192.0.2.0/24"),
    )
    .await;
    let mut direct = connect_header(&f, &[]).await;
    let upstream = open_upstream(&f, &mut direct).await;
    assert_eq!(f.state.users.alive()[0].ip, f.address.ip());
    drop((direct, upstream));
    wait_no_leases(&f).await;
    for version in [1, 2] {
        rejected_header(&f, &header(version, 7)).await;
    }
    f.finish().await;
}

#[tokio::test]
async fn optional_malformed_complete_signatures_are_not_treated_as_direct_connections() {
    let f = Fixture::with_network_limits(
        false,
        10,
        8,
        16,
        None,
        proxy_config(ProxyProtocolMode::Optional, "127.0.0.1/32"),
    )
    .await;
    rejected_header(&f, b"PROXY TCP4 invalid 198.51.100.1 1234 443\r\n").await;
    let mut wrong_transport = header(2, 7);
    wrong_transport[13] = 0x12;
    rejected_header(&f, &wrong_transport).await;
    let mut oversized = header(2, 7);
    oversized[14..16].copy_from_slice(&4096_u16.to_be_bytes());
    rejected_header(&f, &oversized).await;
    f.finish().await;
}

#[tokio::test]
async fn required_proxy_mode_still_rejects_direct_tls() {
    let f = Fixture::with_network_limits(
        false,
        10,
        8,
        16,
        None,
        proxy_config(ProxyProtocolMode::Required, "127.0.0.1/32"),
    )
    .await;
    rejected_header(&f, &[]).await;
    f.finish().await;
}

#[tokio::test]
async fn optional_fragmented_headers_reach_tls_with_declared_source() {
    let f = Fixture::with_network_limits(
        false,
        10,
        8,
        16,
        None,
        proxy_config(ProxyProtocolMode::Optional, "127.0.0.1/32"),
    )
    .await;
    for version in [1, 2] {
        let mut tcp = TcpStream::connect(f.address).await.unwrap();
        tcp.set_nodelay(true).unwrap();
        for chunk in header(version, 7).chunks(3) {
            tcp.write_all(chunk).await.unwrap();
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
        let mut client = TlsConnector::from(f.client.clone())
            .connect("localhost".try_into().unwrap(), tcp)
            .await
            .unwrap();
        let upstream = open_upstream(&f, &mut client).await;
        assert_eq!(
            f.state.users.alive()[0].ip,
            "192.0.2.7".parse::<std::net::IpAddr>().unwrap()
        );
        drop((client, upstream));
        wait_no_leases(&f).await;
    }
    f.finish().await;
}

#[tokio::test]
async fn optional_header_and_tls_share_one_handshake_deadline() {
    let f = Fixture::with_network_limits(
        false,
        10,
        8,
        16,
        None,
        proxy_config(ProxyProtocolMode::Optional, "127.0.0.1/32"),
    )
    .await;
    for version in [1, 2] {
        let bytes = header(version, 7);
        let mut tcp = TcpStream::connect(f.address).await.unwrap();
        tcp.set_nodelay(true).unwrap();
        tcp.write_all(&bytes[..1]).await.unwrap();
        tokio::time::sleep(Duration::from_millis(600)).await;
        tcp.write_all(&bytes[1..]).await.unwrap();
        // The 1-second server handshake budget started before the PROXY header.
        // Giving TLS a fresh budget would keep this connection open past 1.3s.
        let result = timeout(Duration::from_millis(700), tcp.read(&mut [0]))
            .await
            .expect("PROXY parsing reset the TLS handshake deadline");
        assert!(result.is_err() || result.unwrap() == 0);
        assert!(f.state.users.alive().is_empty());
        assert!(f.state.meter.take(&[]).is_empty());
    }
    f.finish().await;
}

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
