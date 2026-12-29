use super::*;
use soo::distributed::Coordinator;
use tokio::task::JoinSet;

fn settings(url: &str, ns: &str) -> server::SharedLimits {
    let millis: u64 = std::env::var("SOO_TEST_REDIS_TIMEOUT_MS")
        .map(|v| v.parse().unwrap())
        .unwrap_or(500);
    server::SharedLimits {
        coordinator: Coordinator::new(
            url,
            ns,
            Duration::from_millis(millis * 6),
            Duration::from_millis(millis),
        )
        .unwrap(),
        max_connections: 8,
    }
}

async fn fixture(shared: server::SharedLimits, node_speed: f64, user_speed: f64) -> Fixture {
    let f = Fixture::with_network_limits(false, 60, 8, 16, Some(shared), Default::default()).await;
    let mut user = fixture_user(&f.credential);
    user.speed_mbps = user_speed;
    f.state
        .users
        .apply(UserSnapshot::Active(vec![user]), node_speed)
        .unwrap();
    f
}

async fn measured_echo(f: &Fixture, size: usize) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut client = f.connect().await;
    request(
        &mut client,
        &f.credential,
        1,
        listener.local_addr().unwrap(),
    )
    .await;
    let (mut upstream, _) = timeout(Duration::from_secs(30), listener.accept())
        .await
        .unwrap()
        .unwrap();
    let echo = tokio::spawn(async move {
        let mut bytes = vec![0; size];
        upstream.read_exact(&mut bytes).await.unwrap();
        upstream.write_all(&bytes).await.unwrap();
        upstream.shutdown().await.unwrap();
    });
    let payload = vec![49; size];
    client.write_all(&payload).await.unwrap();
    client.flush().await.unwrap();
    let mut response = vec![0; size];
    timeout(Duration::from_secs(120), client.read_exact(&mut response))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(response, payload);
    echo.await.unwrap();
    assert_eq!(
        f.state.meter.take(&[]),
        vec![soo::model::Traffic {
            user_id: 7,
            u: size as u64,
            d: size as u64
        }]
    );
}

#[tokio::test]
#[ignore = "requires disposable Redis via SOO_TEST_REDIS_URL"]
async fn redis_and_node_limits_apply_to_real_payload_in_both_directions() {
    let url = std::env::var("SOO_TEST_REDIS_URL").unwrap();
    let ns = format!("runtime-rate-{:032x}", rand::random::<u128>());
    let f = fixture(settings(&url, &ns), 0.008, 0.08).await;
    let start = tokio::time::Instant::now();
    measured_echo(&f, 1000).await;
    assert!(
        start.elapsed() >= Duration::from_millis(1800),
        "node cap bypassed by distributed mode"
    );
    f.finish().await;
    let ns = format!("runtime-shared-{:032x}", rand::random::<u128>());
    let first = fixture(settings(&url, &ns), 0.0, 0.008).await;
    let second = fixture(settings(&url, &ns), 0.0, 0.008).await;
    let start = tokio::time::Instant::now();
    tokio::join!(measured_echo(&first, 1000), measured_echo(&second, 1000));
    assert!(
        start.elapsed() >= Duration::from_millis(3600),
        "two node instances exceeded shared cap"
    );
    first.finish().await;
    second.finish().await;
}

// Break only this test's Redis transport. The disposable Redis itself remains running.
#[tokio::test]
#[ignore = "requires disposable Redis via SOO_TEST_REDIS_URL"]
async fn redis_outage_closes_idle_and_downloading_sessions_and_rejects_admission() {
    let url = reqwest::Url::parse(&std::env::var("SOO_TEST_REDIS_URL").unwrap()).unwrap();
    assert_eq!(url.scheme(), "redis");
    let host = url.host_str().unwrap().to_owned();
    let port = url.port().unwrap_or(6379);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut forwarded_url = url.clone();
    forwarded_url.set_host(Some("127.0.0.1")).unwrap();
    forwarded_url
        .set_port(Some(listener.local_addr().unwrap().port()))
        .unwrap();
    let broken = CancellationToken::new();
    let stop_proxy = broken.clone();
    let forwarding = tokio::spawn(async move {
        let mut jobs = JoinSet::new();
        loop {
            tokio::select! { biased;
                _=stop_proxy.cancelled()=>break,
                result=listener.accept()=>{
                    let(mut incoming, _)=result.unwrap(); let host=host.clone();
                    jobs.spawn(async move { if let Ok(mut remote)=TcpStream::connect((host.as_str(),port)).await {
                        let _=tokio::io::copy_bidirectional(&mut incoming,&mut remote).await;
                    }});
                }
                _=jobs.join_next(),if !jobs.is_empty()=>{}
            }
        }
        jobs.abort_all();
        while jobs.join_next().await.is_some() {}
    });
    let _stop = broken.clone().drop_guard();
    let ns = format!("runtime-outage-{:032x}", rand::random::<u128>());
    let f = fixture(settings(forwarded_url.as_str(), &ns), 0.0, 0.0).await;
    let backend = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut idle = f.connect().await;
    request(&mut idle, &f.credential, 1, backend.local_addr().unwrap()).await;
    let (_idle_upstream, _) = timeout(Duration::from_secs(30), backend.accept())
        .await
        .unwrap()
        .unwrap();
    let mut download = f.connect().await;
    request(
        &mut download,
        &f.credential,
        1,
        backend.local_addr().unwrap(),
    )
    .await;
    let (mut upstream, _) = timeout(Duration::from_secs(30), backend.accept())
        .await
        .unwrap()
        .unwrap();
    upstream.write_all(b"before-outage").await.unwrap();
    let mut data = [0; 13];
    timeout(Duration::from_secs(30), download.read_exact(&mut data))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(&data, b"before-outage");
    broken.cancel();
    forwarding.await.unwrap();
    let _ = upstream.write_all(&vec![8; 16_384]).await;
    for stream in [&mut idle, &mut download] {
        let mut drained = Vec::new();
        let result = timeout(Duration::from_secs(45), stream.read_to_end(&mut drained)).await;
        assert!(result.is_ok(), "Redis loss did not close the live session");
    }
    let mut rejected = f.connect().await;
    request(
        &mut rejected,
        &f.credential,
        1,
        backend.local_addr().unwrap(),
    )
    .await;
    let result = timeout(Duration::from_secs(30), rejected.read(&mut [0]))
        .await
        .unwrap();
    assert!(result.is_err() || result.unwrap() == 0);
    assert!(
        timeout(Duration::from_millis(200), backend.accept())
            .await
            .is_err()
    );
    wait_no_leases(&f).await;
    f.finish().await;
}
