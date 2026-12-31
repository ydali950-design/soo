//! Full native runtime acceptance with a separately built client and synthetic loopback panel.
//! Run release mode with SOO_TEST_MIHOMO; SOO_TEST_RUNTIME_REPORT optionally preserves results.
mod support_runtime;

use serde_json::json;
use soo::{config::Config, daemon};
use std::{
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use support_runtime::{
    Case, Fixture, ProxyDatagramRelay, ProxyStreamRelay, performance, sustained_load, udp_echo,
};
use tokio::{
    io::AsyncReadExt,
    net::{TcpListener, TcpStream, UdpSocket},
    time::timeout,
};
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

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires independent SOO_TEST_MIHOMO; real protocols with an unresponsive Redis listener"]
async fn independent_runtime_redis_blackhole_preserves_all_protocols_and_billing() {
    let binary = std::env::var_os("SOO_TEST_MIHOMO").expect("SOO_TEST_MIHOMO is required");
    // Reserve a real local port but never answer Redis requests. No external
    // instance is contacted and no global process environment is modified.
    let blackhole = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("redis://{}/", blackhole.local_addr().unwrap());
    for case in [Case::VmessAes, Case::VmessChacha, Case::Ssr, Case::Trojan] {
        let mut fixture = Fixture::new(case, Path::new(&binary)).await;
        fixture.enable_redis(url.clone());
        let process = fixture.start().await;
        let mut peer = fixture.peer().await;
        timeout(Duration::from_secs(30), performance(peer.address, 1))
            .await
            .expect("TCP failed while Redis was unavailable");
        let udp_bytes = timeout(Duration::from_secs(20), udp_echo(peer.address))
            .await
            .expect("UDP failed while Redis was unavailable");
        peer.stop().await;
        process.stop().await;
        fixture.assert_empty_journal();
        let expected = support_runtime::BYTES_PER_CONNECTION as u64 + udp_bytes;
        assert_eq!(
            fixture.panel.totals(),
            (expected, expected),
            "{} degraded billing mismatch",
            case.name()
        );
        println!(
            "runtime_redis_fallback {}",
            json!({"protocol":case.name(), "tcp":true, "udp":true, "upload_bytes":expected, "download_bytes":expected, "journal_empty":true})
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires SOO_TEST_MIHOMO and disposable loopback Redis via SOO_TEST_REDIS_URL"]
async fn independent_runtime_redis_recovery_preserves_live_tcp_and_billing() {
    let binary = std::env::var_os("SOO_TEST_MIHOMO").expect("SOO_TEST_MIHOMO is required");
    let url = std::env::var("SOO_TEST_REDIS_URL").expect("SOO_TEST_REDIS_URL is required");
    for case in [Case::VmessAes, Case::VmessChacha, Case::Ssr, Case::Trojan] {
        let mut stage = "starting";
        let result = timeout(
            Duration::from_secs(120),
            support_runtime::redis_recovery::run(case, Path::new(&binary), &url, &mut stage),
        )
        .await
        .unwrap_or_else(|_| panic!("{} Redis recovery deadline at {stage}", case.name()));
        println!("runtime_redis_recovery {result}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires independent SOO_TEST_MIHOMO; direct and PROXY clients share one listener"]
async fn independent_runtime_optional_proxy_mixed_connections_and_datagrams() {
    let binary = std::env::var_os("SOO_TEST_MIHOMO").expect("SOO_TEST_MIHOMO is required");
    let mut results = Vec::new();
    for case in [Case::VmessAes, Case::VmessChacha, Case::Ssr, Case::Trojan] {
        let mut fixture = Fixture::new_optional_proxy(case, Path::new(&binary)).await;
        fixture.use_flat_config(true, true, false);
        let process = fixture.start().await;
        let relay_v1 = ProxyStreamRelay::start(fixture.address(), 1).await;
        let relay_v2 = ProxyStreamRelay::start(fixture.address(), 2).await;
        let mut direct = fixture.peer().await;
        let mut via_v1 = fixture.peer_via_port(relay_v1.address.port()).await;
        let mut via_v2 = fixture.peer_via_port(relay_v2.address.port()).await;
        timeout(Duration::from_secs(60), async {
            tokio::join!(
                performance(direct.address, 1),
                performance(via_v1.address, 1),
                performance(via_v2.address, 1)
            );
        })
        .await
        .expect("mixed direct/PROXY TCP payload deadline");
        let mut udp_bytes = timeout(Duration::from_secs(20), udp_echo(direct.address))
            .await
            .expect("optional mode direct UDP deadline");
        let mut mixed_datagrams = None;
        if matches!(case, Case::Ssr) {
            let relay = ProxyDatagramRelay::start_mixed(fixture.address(), 3).await;
            let mut datagram_peer = fixture.peer_via_port(relay.address.port()).await;
            udp_bytes += timeout(Duration::from_secs(20), udp_echo(datagram_peer.address))
                .await
                .expect("optional SSR direct/v2/direct datagrams deadline");
            let stats = relay.finish().await;
            assert_eq!(stats, (3, 3, 28));
            mixed_datagrams =
                Some(json!({"requests":stats.0,"replies":stats.1,"proxy_header_bytes":stats.2}));
            datagram_peer.stop().await;
        } else {
            udp_bytes += timeout(Duration::from_secs(20), udp_echo(via_v1.address))
                .await
                .expect("optional UDP over v1 TCP deadline");
            udp_bytes += timeout(Duration::from_secs(20), udp_echo(via_v2.address))
                .await
                .expect("optional UDP over v2 TCP deadline");
        }
        direct.stop().await;
        via_v1.stop().await;
        via_v2.stop().await;
        relay_v1.stop().await;
        relay_v2.stop().await;
        process.stop().await;
        fixture.assert_empty_journal();
        let expected = 3 * support_runtime::BYTES_PER_CONNECTION as u64 + udp_bytes;
        assert_eq!(
            fixture.panel.totals(),
            (expected, expected),
            "{} mixed payload billing mismatch",
            case.name()
        );
        results.push(json!({"protocol":case.name(),"configuration_format":"soga-conf","proxy_mode":"optional","trusted_cidrs":[],"tcp_paths":["direct","v1","v2"],"udp_payload_bytes_each_direction":udp_bytes,
            "mixed_datagrams":mixed_datagrams,"expected_bytes_each_direction":expected,"reported_bytes":fixture.panel.totals(),
            "traffic_requests":fixture.panel.traffic(),"journal_empty":true}));
    }
    let report = json!({"kind":"optional-proxy-mixed-runtime-acceptance","metadata":support_runtime::metadata(Path::new(&binary)),
        "scope":"synthetic loopback panel and independent client; TCP source authorization covered by server integration tests; SSR UDP test verifies per-packet parsing, reply peer and billing","results":results});
    if let Some(path) = std::env::var_os("SOO_TEST_RUNTIME_OPTIONAL_PROXY_REPORT") {
        std::fs::write(path, serde_json::to_vec_pretty(&report).unwrap()).unwrap();
    }
    println!("runtime_optional_proxy_acceptance {report}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires independent SOO_TEST_MIHOMO; four 30-second 8-worker sustained TCP samples, use --release"]
async fn independent_runtime_sustained_30_seconds_eight_connections() {
    let binary = std::env::var_os("SOO_TEST_MIHOMO").expect("SOO_TEST_MIHOMO is required");
    let root = std::env::var_os("SOO_TEST_SUSTAINED_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(".local/runtime-sustained"));
    let run = root.join(format!(
        "{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&run).unwrap();
    println!("runtime_sustained_logs {}", run.display());
    let mut report = json!({
        "kind":"runtime-30-second-sustained-load", "status":"started",
        "metadata":support_runtime::metadata(Path::new(&binary)), "results":[],
        "scope":"four separate 30-second loopback samples; not a long-duration soak test or public-network throughput",
        "load_deadline_seconds":90,"overall_deadline_seconds":420,
        "panel_report_interval_seconds":5
    });
    let report_path = run.join("results.json");
    std::fs::write(&report_path, serde_json::to_vec_pretty(&report).unwrap()).unwrap();
    timeout(Duration::from_secs(420), async {
        for case in [Case::VmessAes, Case::VmessChacha, Case::Ssr, Case::Trojan] {
            let case_logs = run.join(case.name());
            let mut fixture = Fixture::new_sustained(case, Path::new(&binary)).await;
            fixture.capture_logs(&case_logs);
            report["active_protocol"] = json!(case.name());
            std::fs::write(&report_path, serde_json::to_vec_pretty(&report).unwrap()).unwrap();
            let process = fixture.start().await;
            let mut peer = fixture.peer().await;
            let sample = timeout(
                Duration::from_secs(90),
                sustained_load(peer.address, 8, Duration::from_secs(30)),
            )
            .await
            .unwrap_or_else(|_| {
                panic!(
                    "{} sustained load timed out; logs: {}",
                    case.name(),
                    case_logs.display()
                )
            });
            let udp_bytes = timeout(Duration::from_secs(20), udp_echo(peer.address))
                .await
                .expect("post-load UDP verification timed out");
            peer.stop().await;
            // Require actual periodic payload reports before shutdown, so a
            // final flush alone cannot satisfy this acceptance test.
            let periodic_nonzero_reports =
                fixture
                    .panel
                    .traffic()
                    .iter()
                    .filter(|body| {
                        body["data"].as_array().unwrap().iter().any(|row| {
                            row["u"].as_u64().unwrap() > 0 || row["d"].as_u64().unwrap() > 0
                        })
                    })
                    .count();
            assert!(periodic_nonzero_reports >= 2);
            process.stop().await;
            fixture.assert_empty_journal();
            let expected = sample.bytes_each_direction + udp_bytes;
            assert_eq!(fixture.panel.totals(), (expected, expected));
            let before_restart = fixture.panel.traffic();
            let restarted = fixture.start().await;
            tokio::time::sleep(Duration::from_millis(1200)).await;
            restarted.stop().await;
            fixture.assert_empty_journal();
            assert_eq!(
                fixture.panel.traffic(),
                before_restart,
                "sustained-load traffic replayed on restart"
            );
            let result = json!({
                "protocol":case.name(),"sample":sample.evidence,
                "periodic_nonzero_reports_before_shutdown":periodic_nonzero_reports,
                "udp_verification_bytes_each_direction":udp_bytes,
                "expected_upload_bytes":expected,"expected_download_bytes":expected,
                "reported_upload_bytes":fixture.panel.totals().0,
                "reported_download_bytes":fixture.panel.totals().1,
                "traffic_requests":before_restart,"shutdown_journal_pending":0,
                "shutdown_journal_quarantined":0,"restart_replayed_traffic":false
            });
            println!("runtime_sustained_case {result}");
            report["results"].as_array_mut().unwrap().push(result);
            std::fs::write(&report_path, serde_json::to_vec_pretty(&report).unwrap()).unwrap();
        }
    })
    .await
    .unwrap_or_else(|_| {
        panic!(
            "sustained acceptance exceeded total deadline; logs: {}",
            run.display()
        )
    });
    report["status"] = json!("passed");
    report.as_object_mut().unwrap().remove("active_protocol");
    std::fs::write(&report_path, serde_json::to_vec_pretty(&report).unwrap()).unwrap();
    println!("runtime_sustained_report {}", report_path.display());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires independent SOO_TEST_MIHOMO; flat config SSR TCP/UDP switches"]
async fn independent_runtime_flat_config_separates_tcp_and_udp_proxy_switches() {
    let binary = std::env::var_os("SOO_TEST_MIHOMO").expect("SOO_TEST_MIHOMO is required");
    let mut results = Vec::new();
    for tcp_enabled in [true, false] {
        let mut fixture = Fixture::new(Case::Ssr, Path::new(&binary)).await;
        fixture.use_flat_config(tcp_enabled, !tcp_enabled, true);
        let process = fixture.start().await;
        let tcp_relay = if tcp_enabled {
            Some(ProxyStreamRelay::start(fixture.address(), 2).await)
        } else {
            None
        };
        let mut tcp_peer = fixture
            .peer_via_port(
                tcp_relay
                    .as_ref()
                    .map_or(fixture.address().port(), |relay| relay.address.port()),
            )
            .await;
        timeout(Duration::from_secs(30), performance(tcp_peer.address, 1))
            .await
            .expect("flat configuration TCP deadline");
        let udp_relay = if tcp_enabled {
            None
        } else {
            Some(ProxyDatagramRelay::start(fixture.address(), 3).await)
        };
        let mut udp_peer = fixture
            .peer_via_port(
                udp_relay
                    .as_ref()
                    .map_or(fixture.address().port(), |relay| relay.address.port()),
            )
            .await;
        let udp_bytes = timeout(Duration::from_secs(20), udp_echo(udp_peer.address))
            .await
            .expect("flat configuration UDP deadline");
        assert_eq!(udp_bytes, 1242);
        let headers = if let Some(relay) = udp_relay {
            let stats = relay.finish().await;
            assert_eq!(stats, (3, 3, 84));
            stats.2
        } else {
            0
        };
        tcp_peer.stop().await;
        udp_peer.stop().await;
        if let Some(relay) = tcp_relay {
            relay.stop().await;
        }
        process.stop().await;
        fixture.assert_empty_journal();
        let expected = support_runtime::BYTES_PER_CONNECTION as u64 + udp_bytes;
        assert_eq!(fixture.panel.totals(), (expected, expected));
        results.push(json!({"proxy_protocol":tcp_enabled,"udp_proxy_protocol":!tcp_enabled,"force_proxy_protocol":true,"udp_proxy_header_bytes_not_billed":headers,"expected_bytes_each_direction":expected,"reported_bytes":fixture.panel.totals(),"journal_empty":true}));
    }
    let report = json!({"kind":"flat-config-independent-proxy-directions","metadata":support_runtime::metadata(Path::new(&binary)),"results":results});
    if let Some(path) = std::env::var_os("SOO_TEST_RUNTIME_FLAT_REPORT") {
        std::fs::write(path, serde_json::to_vec_pretty(&report).unwrap()).unwrap();
    }
    println!("runtime_flat_config_acceptance {report}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires independent SOO_TEST_MIHOMO; live panel listen-port reload and billing"]
async fn independent_runtime_panel_port_reload_preserves_tcp_udp_billing() {
    let binary = std::env::var_os("SOO_TEST_MIHOMO").expect("SOO_TEST_MIHOMO is required");
    for case in [Case::VmessAes, Case::Ssr, Case::Trojan] {
        let mut fixture = Fixture::new(case, Path::new(&binary)).await;
        fixture.use_panel_port();
        let original = fixture.address();
        let process = fixture.start().await;
        let mut first = fixture.peer().await;
        timeout(Duration::from_secs(30), performance(first.address, 1))
            .await
            .unwrap();
        let first_udp = timeout(Duration::from_secs(20), udp_echo(first.address))
            .await
            .unwrap();
        let tcp_reservation = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let new_address = tcp_reservation.local_addr().unwrap();
        let udp_reservation = UdpSocket::bind(new_address).await.unwrap();
        drop(tcp_reservation);
        fixture.change_panel_port(new_address.port());
        if matches!(case, Case::Ssr) {
            process.wait_event("listener_reload_failed", 1).await;
            // A UDP conflict must not leave a TCP listener at the new port.
            let partial = TcpListener::bind(new_address).await.unwrap();
            drop(partial);
            timeout(Duration::from_secs(30), performance(first.address, 1))
                .await
                .unwrap();
        }
        drop(udp_reservation);
        process.wait_event("listener_reloaded", 1).await;
        let released_tcp = TcpListener::bind(original).await.unwrap();
        let released_udp = UdpSocket::bind(original).await.unwrap();
        first.stop().await;
        let mut second = fixture.peer_via_port(new_address.port()).await;
        timeout(Duration::from_secs(30), performance(second.address, 1))
            .await
            .unwrap();
        let second_udp = timeout(Duration::from_secs(20), udp_echo(second.address))
            .await
            .unwrap();
        second.stop().await;
        process.stop().await;
        fixture.assert_empty_journal();
        let connections = if matches!(case, Case::Ssr) { 3 } else { 2 };
        let expected =
            connections * support_runtime::BYTES_PER_CONNECTION as u64 + first_udp + second_udp;
        assert_eq!(
            fixture.panel.totals(),
            (expected, expected),
            "{}",
            case.name()
        );
        let reports = fixture.panel.traffic();
        let restarted = fixture.start().await;
        restarted.stop().await;
        assert_eq!(
            fixture.panel.traffic(),
            reports,
            "replayed traffic after port reload"
        );
        drop((released_tcp, released_udp));
        println!(
            "panel_port_reload {}",
            json!({"protocol":case.name(),"expected_bytes_each_direction":expected,"actual":fixture.panel.totals(),"restart_replayed_traffic":false})
        );
    }
}
