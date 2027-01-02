//! Real loopback services for the independent physical-TCP quota. These are
//! correctness tests, not performance or final panel-billing acceptance.
//! Optional Redis/Mihomo tests run only on the authorized Linux test host.
#[path = "support_server/redis_transport.rs"]
mod redis_transport;
mod support_tcp_runtime;

use redis::AsyncCommands;
use redis_transport::{Mode, Transport as RedisTransport};
use soo::model::InboundProtocol::{Ssr, Trojan};
use support_tcp_runtime::*;
use tokio::{net::UdpSocket, time::timeout};

#[tokio::test]
async fn trojan_tcp_and_udp_over_tcp_share_local_physical_slots() {
    let f = Fixture::new(Trojan, 2, 0, None, None).await;
    let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let (mut first, mut upstream) = f.tcp_pair(Some("192.0.2.1")).await;
    exchange(&mut first, &mut upstream).await;
    let mut udp = f.udp(Some("192.0.2.2")).await;
    udp_echo(&mut udp, &socket).await;
    f.rejected(Some("192.0.2.3"), 1).await;
    f.rejected(Some("192.0.2.3"), 3).await;
    drop(first);
    drop(upstream);
    f.wait_source_gone("192.0.2.1").await;
    let (mut replacement, mut upstream) = f.tcp_pair(Some("192.0.2.3")).await;
    exchange(&mut replacement, &mut upstream).await;
    udp_echo(&mut udp, &socket).await;
    f.finish(4 * PAYLOAD.len() as u64).await;
}

#[tokio::test]
#[ignore = "requires disposable Redis via SOO_TEST_REDIS_URL"]
async fn two_nodes_share_tcp_quota_and_release_allows_replacement() {
    let url = std::env::var("SOO_TEST_REDIS_URL").unwrap();
    let ns = namespace();
    let mut redis = redis_connection(&url).await;
    let a = Fixture::new(
        Trojan,
        2,
        0,
        Some(shared_limits(&url, &ns, 8)),
        Some(tcp_coordinator(&url, &ns)),
    )
    .await;
    let b = Fixture::new(
        Trojan,
        2,
        0,
        Some(shared_limits(&url, &ns, 8)),
        Some(tcp_coordinator(&url, &ns)),
    )
    .await;
    let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let (mut first, mut upstream) = a.tcp_pair(None).await;
    exchange(&mut first, &mut upstream).await;
    let mut udp = b.udp(None).await;
    udp_echo(&mut udp, &socket).await;
    wait_counts(&mut redis, &ns, 2, 2).await;
    // Both servers still have a free local TCP slot; this refusal is shared.
    a.rejected(None, 1).await;
    b.rejected(None, 3).await;
    wait_counts(&mut redis, &ns, 2, 2).await;
    drop(first);
    drop(upstream);
    wait_counts(&mut redis, &ns, 1, 1).await;
    let (mut replacement, mut upstream) = b.tcp_pair(None).await;
    exchange(&mut replacement, &mut upstream).await;
    udp_echo(&mut udp, &socket).await;
    wait_counts(&mut redis, &ns, 2, 2).await;
    a.finish(PAYLOAD.len() as u64).await;
    b.finish(3 * PAYLOAD.len() as u64).await;
    wait_counts(&mut redis, &ns, 0, 0).await;
}

#[tokio::test]
#[ignore = "requires disposable Redis via SOO_TEST_REDIS_URL"]
async fn total_ip_or_tcp_refusal_releases_the_other_remote_reservation() {
    let url = std::env::var("SOO_TEST_REDIS_URL").unwrap();
    let mut redis = redis_connection(&url).await;
    for refusal in ["total", "ip", "tcp"] {
        let ns = namespace();
        let total_limit = if refusal == "total" { 1 } else { 8 };
        let tcp_limit = if refusal == "tcp" { 1 } else { 2 };
        let max_ips = u32::from(refusal == "ip");
        let ordinary = shared_limits(&url, &ns, total_limit);
        let tcp = tcp_coordinator(&url, &ns);
        // Only the deliberately competing lease uses a direct coordinator;
        // the rejected and replacement sessions traverse the actual service.
        let holder = if refusal == "tcp" {
            tcp.acquire_with_ip_tracking(7, "192.0.2.1".parse().unwrap(), 0, tcp_limit, 0.0, false)
                .await
                .unwrap()
        } else {
            ordinary
                .coordinator
                .acquire(7, "192.0.2.1".parse().unwrap(), max_ips, total_limit, 0.0)
                .await
                .unwrap()
        };
        assert!(!holder.is_degraded());
        let f = Fixture::new(Trojan, tcp_limit, max_ips, Some(ordinary), Some(tcp)).await;
        let held = if refusal == "tcp" { (0, 1) } else { (1, 0) };
        wait_counts(&mut redis, &ns, held.0, held.1).await;
        f.rejected(Some("192.0.2.2"), 1).await;
        wait_counts(&mut redis, &ns, held.0, held.1).await;
        assert!(f.state.users.alive().is_empty());
        assert!(f.state.meter.take(&[]).is_empty());
        drop(holder);
        wait_counts(&mut redis, &ns, 0, 0).await;
        let (mut replacement, mut upstream) = f.tcp_pair(Some("192.0.2.2")).await;
        exchange(&mut replacement, &mut upstream).await;
        wait_counts(&mut redis, &ns, 1, 1).await;
        f.finish(PAYLOAD.len() as u64).await;
        wait_counts(&mut redis, &ns, 0, 0).await;
    }
}

#[tokio::test]
#[ignore = "requires disposable plaintext Redis via SOO_TEST_REDIS_URL"]
async fn tcp_redis_faults_keep_local_caps_and_recovery_preserves_existing_sessions() {
    let url = std::env::var("SOO_TEST_REDIS_URL").unwrap();
    let mut redis = redis_connection(&url).await;
    for mode in [Mode::Reject, Mode::Blackhole, Mode::Hold] {
        let ns = namespace();
        let transport = RedisTransport::start(Some(&url), Mode::Forward).await;
        // Ordinary Redis remains connected, so only the new TCP coordinator is
        // faulted. Its fallback cannot bypass the independent total quota.
        let a = Fixture::new(
            Trojan,
            2,
            0,
            Some(shared_limits(&url, &ns, 8)),
            Some(tcp_coordinator(&transport.url, &ns)),
        )
        .await;
        let b = Fixture::new(
            Trojan,
            2,
            0,
            Some(shared_limits(&url, &ns, 8)),
            Some(tcp_coordinator(&transport.url, &ns)),
        )
        .await;
        let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let (mut first, mut upstream) = a.tcp_pair(None).await;
        exchange(&mut first, &mut upstream).await;
        let mut udp = a.udp(None).await;
        udp_echo(&mut udp, &socket).await;
        wait_counts(&mut redis, &ns, 2, 2).await;
        transport.set_mode(mode).await;
        a.rejected(None, 1).await;
        exchange(&mut first, &mut upstream).await;
        udp_echo(&mut udp, &socket).await;
        let (mut extra, mut extra_upstream) = b.tcp_pair(None).await;
        exchange(&mut extra, &mut extra_upstream).await;
        let mut extra_udp = b.udp(None).await;
        udp_echo(&mut extra_udp, &socket).await;
        b.rejected(None, 3).await;
        wait_counts(&mut redis, &ns, 4, 0).await;
        transport.set_mode(Mode::Forward).await;
        // Four previously admitted TCP connections exceed the shared cap of
        // two. Recovery must register all four without terminating any of them.
        wait_counts(&mut redis, &ns, 4, 4).await;
        exchange(&mut first, &mut upstream).await;
        udp_echo(&mut udp, &socket).await;
        exchange(&mut extra, &mut extra_upstream).await;
        udp_echo(&mut extra_udp, &socket).await;
        drop(extra);
        drop(extra_upstream);
        wait_counts(&mut redis, &ns, 3, 3).await;
        // b now has a free local slot but shared ownership still exceeds two.
        b.rejected(None, 1).await;
        wait_counts(&mut redis, &ns, 3, 3).await;
        a.finish(6 * PAYLOAD.len() as u64).await;
        b.finish(4 * PAYLOAD.len() as u64).await;
        wait_counts(&mut redis, &ns, 0, 0).await;
        transport.finish().await;
    }
}

#[tokio::test]
#[ignore = "requires disposable Redis via SOO_TEST_REDIS_URL"]
async fn disabled_tcp_limit_never_creates_tcp_keys_even_with_coordinator_present() {
    let url = std::env::var("SOO_TEST_REDIS_URL").unwrap();
    let ns = namespace();
    let mut redis = redis_connection(&url).await;
    let f = Fixture::new(
        Trojan,
        0,
        0,
        Some(shared_limits(&url, &ns, 8)),
        Some(tcp_coordinator(&url, &ns)),
    )
    .await;
    let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let (mut first, mut upstream) = f.tcp_pair(None).await;
    exchange(&mut first, &mut upstream).await;
    let mut udp = f.udp(None).await;
    udp_echo(&mut udp, &socket).await;
    wait_counts(&mut redis, &ns, 2, 0).await;
    let pattern = format!("soo:tcp:{{{ns}:u:7}}:*");
    let keys: Vec<String> = redis.keys(&pattern).await.unwrap();
    assert!(keys.is_empty(), "disabled TCP quota created Redis keys");
    f.finish(2 * PAYLOAD.len() as u64).await;
    wait_counts(&mut redis, &ns, 0, 0).await;
    let keys: Vec<String> = redis.keys(&pattern).await.unwrap();
    assert!(keys.is_empty());
}

#[tokio::test]
#[ignore = "requires Linux, SOO_TEST_REDIS_URL and SOO_TEST_MIHOMO"]
async fn native_ssr_udp_uses_total_quota_but_not_physical_tcp_quota() {
    let url = std::env::var("SOO_TEST_REDIS_URL").unwrap();
    let ns = namespace();
    let mut redis = redis_connection(&url).await;
    let f = Fixture::new(
        Ssr,
        1,
        0,
        Some(shared_limits(&url, &ns, 2)),
        Some(tcp_coordinator(&url, &ns)),
    )
    .await;
    let mut peer = mihomo::Mihomo::start(f.address).await;
    let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let (mut first, mut upstream) = peer.tcp_pair().await;
    wait_counts(&mut redis, &ns, 1, 1).await;
    peer.rejected_tcp().await;
    let udp = peer.udp().await;
    udp.echo(&socket).await;
    wait_counts(&mut redis, &ns, 2, 1).await;
    let rejected_udp = peer.udp().await;
    rejected_udp.rejected(&socket).await;
    wait_counts(&mut redis, &ns, 2, 1).await;
    exchange(&mut first, &mut upstream).await;
    udp.echo(&socket).await;
    drop(first);
    drop(upstream);
    wait_counts(&mut redis, &ns, 1, 0).await;
    let (mut replacement, mut upstream) = peer.tcp_pair().await;
    exchange(&mut replacement, &mut upstream).await;
    udp.echo(&socket).await;
    wait_counts(&mut redis, &ns, 2, 1).await;
    drop(replacement);
    drop(upstream);
    wait_counts(&mut redis, &ns, 1, 0).await;
    // The very same previously refused UDP association must work after total
    // capacity is released, ruling out an invalid-client false positive.
    rejected_udp.echo(&socket).await;
    wait_counts(&mut redis, &ns, 2, 0).await;
    drop(udp);
    drop(rejected_udp);
    timeout(DEADLINE, peer.finish()).await.unwrap();
    f.finish(8 * PAYLOAD.len() as u64).await;
    wait_counts(&mut redis, &ns, 0, 0).await;
}
