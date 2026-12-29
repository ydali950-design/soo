//! Full native runtime acceptance with a separately built client and synthetic loopback panel.
//! Run release mode with SOO_TEST_MIHOMO; SOO_TEST_RUNTIME_REPORT optionally preserves results.
mod support_runtime;

use serde_json::json;
use soo::{config::Config, daemon};
use std::{path::Path, time::Duration};
use support_runtime::{Case, Fixture, ProxyDatagramRelay, performance, udp_echo};
use tokio::{io::AsyncReadExt, net::TcpStream, time::timeout};
use tokio_util::sync::CancellationToken;
use tracing_subscriber::{filter::Targets, prelude::*};

// Invoked only in an isolated process: never mutate this process's environment.
#[tokio::test]
async fn runtime_daemon_process_helper() {
    let Some(path) = std::env::var_os("SOO_RUNTIME_CONFIG") else {
        return;
    };
    tracing_subscriber::registry()
        .with(
            tracing_subscriber::fmt::layer()
                .json()
                .with_target(false)
                .with_filter(Targets::new().with_target("soo", tracing::Level::INFO)),
        )
        .init();
    let mut control = TcpStream::connect(std::env::var("SOO_RUNTIME_CONTROL").unwrap())
        .await
        .unwrap();
    let stop = CancellationToken::new();
    let signal = stop.clone();
    let control_task = tokio::spawn(async move {
        let _ = control.read_u8().await;
        signal.cancel();
    });
    let result = daemon::run(Config::load(Path::new(&path)).unwrap(), stop).await;
    control_task.abort();
    result.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires independent SOO_TEST_MIHOMO; use --release for performance measurements"]
async fn independent_runtime_tcp_udp_accounting_and_performance() {
    let binary = std::env::var_os("SOO_TEST_MIHOMO").expect("SOO_TEST_MIHOMO is required");
    let mut results = Vec::new();
    for case in [Case::VmessAes, Case::VmessChacha, Case::Ssr, Case::Trojan] {
        let fixture = Fixture::new(case, Path::new(&binary)).await;
        let process = fixture.start().await;
        let mut peer = fixture.peer().await;
        let mut samples = Vec::new();
        for concurrency in [1, 8] {
            let sample = timeout(
                Duration::from_secs(90),
                performance(peer.address, concurrency),
            )
            .await
            .unwrap_or_else(|_| panic!("{} {concurrency} connections timed out", case.name()));
            println!(
                "runtime_performance {}",
                json!({"protocol":case.name(),"sample":sample})
            );
            samples.push(sample);
        }
        let udp_bytes = timeout(Duration::from_secs(20), udp_echo(peer.address))
            .await
            .expect("UDP echo timed out");
        peer.stop().await;
        // This fixture uses a 120-second report interval so this tests the final
        // durable shutdown flush, including remaining UDP association counters.
        assert!(
            fixture.panel.traffic().is_empty(),
            "unexpected periodic report before shutdown"
        );
        process.stop().await;
        fixture.assert_empty_journal();
        let expected = 9 * support_runtime::BYTES_PER_CONNECTION as u64 + udp_bytes;
        let totals = fixture.panel.totals();
        assert_eq!(
            totals,
            (expected, expected),
            "{} payload billing mismatch",
            case.name()
        );
        let before_restart = fixture.panel.traffic();
        let restarted = fixture.start().await;
        tokio::time::sleep(Duration::from_millis(1200)).await;
        restarted.stop().await;
        fixture.assert_empty_journal();
        assert_eq!(
            fixture.panel.traffic(),
            before_restart,
            "acknowledged traffic was replayed on restart"
        );
        let result = json!({
            "protocol":case.name(), "samples":samples,
            "udp_payload_bytes_each_direction":udp_bytes,
            "expected_upload_bytes":expected, "expected_download_bytes":expected,
            "reported_upload_bytes":totals.0, "reported_download_bytes":totals.1,
            "traffic_requests":before_restart, "shutdown_journal_pending":0,
            "shutdown_journal_quarantined":0, "restart_replayed_traffic":false
        });
        println!("runtime_accounting {result}");
        results.push(result);
    }
    let report = json!({
        "kind":"loopback-native-runtime-acceptance", "metadata":support_runtime::metadata(Path::new(&binary)),
        "measurement":"application payload upload plus download; processes started and SOCKS connections established before timer; exact payload checked",
        "scope":"local loopback only; not public-network throughput or remote production billing",
        "results":results
    });
    if let Some(path) = std::env::var_os("SOO_TEST_RUNTIME_REPORT") {
        std::fs::write(path, serde_json::to_vec_pretty(&report).unwrap()).unwrap();
    }
    println!("runtime_acceptance {report}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires independent SOO_TEST_MIHOMO; trusted PROXY v2 DGRAM loopback relay"]
async fn independent_runtime_ssr_udp_through_trusted_proxy_v2() {
    let binary = std::env::var_os("SOO_TEST_MIHOMO").expect("SOO_TEST_MIHOMO is required");
    let fixture = Fixture::new_ssr_proxy(Path::new(&binary)).await;
    let process = fixture.start().await;
    let relay = ProxyDatagramRelay::start(fixture.address(), 3).await;
    let mut peer = fixture.peer_via_port(relay.address.port()).await;
    let payload_bytes = timeout(Duration::from_secs(20), udp_echo(peer.address))
        .await
        .expect("SSR UDP through PROXY v2 timed out");
    assert_eq!(payload_bytes, 1242);
    let relay_stats = relay.finish().await;
    assert_eq!(relay_stats, (3, 3, 84));
    peer.stop().await;
    assert!(fixture.panel.traffic().is_empty());
    process.stop().await;
    fixture.assert_empty_journal();
    assert_eq!(fixture.panel.totals(), (payload_bytes, payload_bytes));
    let report = json!({
        "kind":"ssr-trusted-proxy-v2-datagram-runtime-acceptance",
        "metadata":support_runtime::metadata(Path::new(&binary)),
        "protocol":Case::Ssr.name(), "proxy_mode":"required",
        "trusted_cidrs":["127.0.0.1/32"], "asserted_source_ip":"192.0.2.7",
        "requests_relayed":relay_stats.0, "responses_returned_to_original_peer":relay_stats.1,
        "proxy_header_bytes_not_billed":relay_stats.2,
        "expected_upload_bytes":payload_bytes, "expected_download_bytes":payload_bytes,
        "traffic_requests":fixture.panel.traffic(),
        "shutdown_journal_pending":0, "shutdown_journal_quarantined":0,
        "scope":"synthetic loopback relay and panel only; no system proxy or TUN"
    });
    if let Some(path) = std::env::var_os("SOO_TEST_RUNTIME_PROXY_REPORT") {
        std::fs::write(path, serde_json::to_vec_pretty(&report).unwrap()).unwrap();
    }
    println!("runtime_proxy_acceptance {report}");
}
