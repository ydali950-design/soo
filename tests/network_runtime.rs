use soo::{
    dns::{DnsConfig, DnsResolver, DnsStrategy},
    geo::GeoData,
    model::{Endpoint, Host},
    protocol,
    resources::NetworkPolicy,
    routing::RouteTable,
};
use std::{
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
    sync::Arc,
    time::Duration,
};
use tokio::{
    io::AsyncWriteExt,
    net::{TcpListener, UdpSocket},
    time::timeout,
};

#[path = "support_network_runtime/daemon.rs"]
mod daemon;
#[path = "support_network_runtime/dns.rs"]
mod dns;
#[path = "support_network_runtime/server.rs"]
mod server;
use dns::DnsFixture;
use server::{Client, DEADLINE, Fixture, PAYLOAD, closed, exchange};

fn name(name: &str, port: u16) -> Endpoint {
    Endpoint {
        host: Host::Name(name.into()),
        port,
    }
}
fn policy(routes: &str, dns: &DnsFixture, strategy: DnsStrategy) -> Arc<NetworkPolicy> {
    let yaml = format!("'{}': ['*']\n", dns.address);
    Arc::new(NetworkPolicy {
        routes: Arc::new(RouteTable::parse(routes).unwrap()),
        dns: Arc::new(
            DnsResolver::new(
                DnsConfig {
                    strategy,
                    cache_time_minutes: 0,
                    default_dns: vec![],
                },
                Some(&yaml),
                Arc::new(GeoData::default()),
            )
            .unwrap(),
        ),
    })
}
fn redirect(tcp: u16, udp: u16, host: &str) -> String {
    format!(
        "enable=true\n[[routes]]\nrules=['*']\nprotocol='tcp'\n[[routes.Outs]]\ntype='redirect'\nserver='{host}'\nport={tcp}\n[[routes]]\nrules=['*']\nprotocol='udp'\n[[routes.Outs]]\ntype='redirect'\nserver='{host}'\nport={udp}\n"
    )
}
async fn udp_exchange(client: &mut Client, target: &UdpSocket) {
    timeout(DEADLINE, async {
        protocol::write_endpoint(client, &name("original.invalid", 443))
            .await
            .unwrap();
        client.write_u16(PAYLOAD.len() as u16).await.unwrap();
        client.write_all(b"\r\n").await.unwrap();
        client.write_all(PAYLOAD).await.unwrap();
        client.flush().await.unwrap();
        let mut bytes = [0; 256];
        let (length, source) = target.recv_from(&mut bytes).await.unwrap();
        assert_eq!(&bytes[..length], PAYLOAD);
        target.send_to(&bytes[..length], source).await.unwrap();
        let reply = protocol::read_datagram(client).await.unwrap();
        assert_eq!(reply.payload, PAYLOAD);
        // The response address is the actual remote, not the original domain.
        assert_eq!(
            reply.destination,
            Endpoint {
                host: Host::Ip(target.local_addr().unwrap().ip()),
                port: target.local_addr().unwrap().port()
            }
        );
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tcp_and_udp_use_custom_dns_and_complete_policy_generations() {
    let first_dns = DnsFixture::new(Ipv4Addr::LOCALHOST, Ipv6Addr::LOCALHOST).await;
    let second_dns = DnsFixture::new(Ipv4Addr::new(127, 0, 0, 2), Ipv6Addr::LOCALHOST).await;
    let tcp_a = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let udp_a = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let tcp_b = TcpListener::bind("127.0.0.2:0").await.unwrap();
    let udp_b = UdpSocket::bind("127.0.0.2:0").await.unwrap();
    let initial = policy(
        &redirect(
            tcp_a.local_addr().unwrap().port(),
            udp_a.local_addr().unwrap().port(),
            "generation-a.example.test",
        ),
        &first_dns,
        DnsStrategy::Ipv4Only,
    );
    let fixture = Fixture::new(initial, false, vec![]).await;
    let mut tcp_old = fixture.request(1, &name("original.invalid", 443)).await;
    let (mut upstream_old, _) = timeout(DEADLINE, tcp_a.accept()).await.unwrap().unwrap();
    exchange(&mut tcp_old, &mut upstream_old).await;
    let mut udp = fixture
        .request(
            3,
            &Endpoint {
                host: Host::Ip(Ipv4Addr::UNSPECIFIED.into()),
                port: 0,
            },
        )
        .await;
    udp_exchange(&mut udp, &udp_a).await;
    let updated = policy(
        &redirect(
            tcp_b.local_addr().unwrap().port(),
            udp_b.local_addr().unwrap().port(),
            "generation-b.example.test",
        ),
        &second_dns,
        DnsStrategy::Ipv4Only,
    );
    *fixture.state.network.write().unwrap() = updated;
    let mut tcp_new = fixture.request(1, &name("original.invalid", 443)).await;
    let (mut upstream_new, _) = timeout(DEADLINE, tcp_b.accept()).await.unwrap().unwrap();
    exchange(&mut tcp_new, &mut upstream_new).await;
    // Existing TCP remains on its original destination; each UDP message gets
    // the new complete route+DNS generation without reconnecting its carrier.
    exchange(&mut tcp_old, &mut upstream_old).await;
    udp_exchange(&mut udp, &udp_b).await;
    assert!(
        first_dns
            .queries
            .lock()
            .unwrap()
            .iter()
            .all(|(name, _)| name == "generation-a.example.test.")
    );
    assert!(
        second_dns
            .queries
            .lock()
            .unwrap()
            .iter()
            .all(|(name, _)| name == "generation-b.example.test.")
    );
    assert!(!first_dns.queries.lock().unwrap().is_empty());
    assert!(!second_dns.queries.lock().unwrap().is_empty());
    drop((tcp_old, tcp_new, udp, upstream_old, upstream_new));
    fixture.finish((PAYLOAD.len() * 5) as u64).await;
    first_dns.finish().await;
    second_dns.finish().await;
}

#[tokio::test]
async fn dns_family_preference_and_single_family_bind_reach_the_expected_listener() {
    let dns = DnsFixture::new(Ipv4Addr::LOCALHOST, Ipv6Addr::LOCALHOST).await;
    for (strategy, bind, ipv6) in [
        (DnsStrategy::Ipv6First, "", true),
        (DnsStrategy::Ipv4First, "", false),
        (DnsStrategy::Ipv6First, "listen_ipv4='127.0.0.1'\n", false),
        (DnsStrategy::Ipv4First, "listen_ipv6='::1'\n", true),
        (DnsStrategy::Ipv6Only, "", true),
        (DnsStrategy::Ipv4Only, "", false),
    ] {
        let v6 = TcpListener::bind("[::1]:0")
            .await
            .expect("isolated Linux loopback must support IPv6");
        let port = v6.local_addr().unwrap().port();
        let v4 = TcpListener::bind((Ipv4Addr::LOCALHOST, port))
            .await
            .unwrap();
        let routes =
            format!("enable=true\n[[routes]]\nrules=['*']\n[[routes.Outs]]\ntype='direct'\n{bind}");
        let fixture = Fixture::new(policy(&routes, &dns, strategy), false, vec![]).await;
        let mut client = fixture
            .request(1, &name("dual-stack.example.test", port))
            .await;
        let (mut upstream, selected) = timeout(DEADLINE, async {
            tokio::select! {
                v=v4.accept()=> (v.unwrap().0,false),
                v=v6.accept()=> (v.unwrap().0,true),
            }
        })
        .await
        .unwrap();
        assert_eq!(selected, ipv6);
        assert_eq!(
            upstream.peer_addr().unwrap().ip(),
            if ipv6 {
                IpAddr::V6(Ipv6Addr::LOCALHOST)
            } else {
                IpAddr::V4(Ipv4Addr::LOCALHOST)
            }
        );
        exchange(&mut client, &mut upstream).await;
        let unused = if ipv6 { &v4 } else { &v6 };
        assert!(
            timeout(Duration::from_millis(100), unused.accept())
                .await
                .is_err()
        );
        drop((client, upstream));
        fixture.finish(PAYLOAD.len() as u64).await;
    }
    assert!(!dns.queries.lock().unwrap().is_empty());
    dns.finish().await;
}

#[tokio::test]
async fn resolved_private_and_user_forbidden_addresses_are_rejected_before_billing() {
    let dns = DnsFixture::new(Ipv4Addr::LOCALHOST, Ipv6Addr::LOCALHOST).await;
    for (private, forbidden) in [
        (true, vec![]),
        (false, vec!["127.0.0.0/8".parse().unwrap()]),
    ] {
        let backend = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let fixture = Fixture::new(
            policy("enable=false", &dns, DnsStrategy::Ipv4Only),
            private,
            forbidden,
        )
        .await;
        let queries_before = dns.queries.lock().unwrap().len();
        let mut client = fixture
            .request(
                1,
                &name(
                    "private-destination.example.test",
                    backend.local_addr().unwrap().port(),
                ),
            )
            .await;
        closed(&mut client).await;
        {
            let queries = dns.queries.lock().unwrap();
            assert!(queries.len() > queries_before);
            assert!(
                queries[queries_before..]
                    .iter()
                    .all(|(name, _)| name == "private-destination.example.test.")
            );
        }
        assert!(
            timeout(Duration::from_millis(100), backend.accept())
                .await
                .is_err()
        );
        drop(client);
        fixture.finish(0).await;
    }
    assert!(!dns.queries.lock().unwrap().is_empty());
    dns.finish().await;
}

#[tokio::test]
async fn network_daemon_process_helper() {
    daemon::helper().await;
}

#[tokio::test]
async fn daemon_rejects_fifo_reload_and_preserves_routes_panel_sync_and_shutdown() {
    if !cfg!(target_os = "linux") {
        return;
    }
    use std::{process::Stdio, sync::atomic::Ordering};

    let backend = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let route = format!(
        "enable=true\n[[routes]]\nrules=['*']\nhealth_check=false\n[[routes.Outs]]\ntype='redirect'\nserver='127.0.0.1'\nport={}\n",
        backend.local_addr().unwrap().port()
    );
    let (fixture, routes) = daemon::Fixture::with_local_routes(route).await;
    let process = fixture.start().await;
    let mut initial = fixture.connect().await;
    let (mut initial_remote, _) = timeout(DEADLINE, backend.accept()).await.unwrap().unwrap();
    exchange(&mut initial, &mut initial_remote).await;

    let fifo = routes.with_extension("fifo");
    assert!(
        timeout(
            Duration::from_secs(5),
            tokio::process::Command::new("mkfifo")
                .arg(&fifo)
                .stdin(Stdio::null())
                .kill_on_drop(true)
                .status(),
        )
        .await
        .expect("FIFO fixture creation exceeded its deadline")
        .unwrap()
        .success()
    );
    // Atomic replacement ensures the observed rejection is for the FIFO,
    // rather than an intermediate missing-path window.
    std::fs::rename(&fifo, &routes).unwrap();
    process.rejected().await;
    let panel_before = fixture.panel.user_calls.load(Ordering::SeqCst);
    fixture.panel.wait_users(panel_before + 2).await;
    exchange(&mut initial, &mut initial_remote).await;
    let mut after = fixture.connect().await;
    let (mut after_remote, _) = timeout(DEADLINE, backend.accept()).await.unwrap().unwrap();
    exchange(&mut after, &mut after_remote).await;
    assert_eq!(fixture.panel.route_calls.load(Ordering::SeqCst), 0);
    drop((initial, initial_remote, after, after_remote));
    // Process::stop bounds the actual child exit to eight seconds. Its child
    // is kill_on_drop, so a regression cannot strand the parent test process.
    process.stop().await;
    fixture.finish().await;
}

#[tokio::test]
#[ignore = "real daemon: two 60-second remote-refresh periods; isolated Linux only"]
async fn daemon_refreshes_remote_routes_and_slow_next_refresh_does_not_block_panel_or_shutdown() {
    use std::sync::atomic::Ordering;
    let first = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let second = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let route = |port| {
        format!(
            "enable=true\n[[routes]]\nrules=['*']\n[[routes.Outs]]\ntype='redirect'\nserver='127.0.0.1'\nport={port}\n"
        )
    };
    let fixture = daemon::Fixture::new(route(first.local_addr().unwrap().port())).await;
    let process = fixture.start().await;
    let initial = fixture.connect().await;
    let (initial_remote, _) = timeout(DEADLINE, first.accept()).await.unwrap().unwrap();
    drop((initial, initial_remote));
    fixture.panel.data.lock().unwrap().route = route(second.local_addr().unwrap().port());
    fixture.panel.wait_routes(2).await;
    process.reloaded().await;
    let updated = fixture.connect().await;
    let (updated_remote, _) = timeout(DEADLINE, second.accept()).await.unwrap().unwrap();
    drop((updated, updated_remote));
    fixture.panel.hold_after.store(3, Ordering::SeqCst);
    fixture.panel.wait_routes(3).await;
    let panel_before = fixture.panel.user_calls.load(Ordering::SeqCst);
    fixture.panel.wait_users(panel_before + 2).await;
    // The HTTP resource is still held; the consumer cannot complete until the
    // fixture is released below, after daemon shutdown has already succeeded.
    assert_eq!(fixture.panel.route_calls.load(Ordering::SeqCst), 3);
    process.stop().await;
    fixture.finish().await;
}
