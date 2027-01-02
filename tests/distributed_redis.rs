//! Real Redis acceptance tests. Run only against a disposable Redis process:
//! SOO_TEST_REDIS_URL=redis://127.0.0.1:PORT/ cargo test --test distributed_redis -- --ignored
use redis::{AsyncCommands, Script};
use soo::distributed::{Coordinator, DistributedLease, LimitError};
use std::{net::IpAddr, time::Duration};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::time::{Instant, sleep, timeout};

fn redis_url() -> String {
    std::env::var("SOO_TEST_REDIS_URL")
        .expect("set SOO_TEST_REDIS_URL to a disposable Redis process")
}

fn namespace() -> String {
    format!("acceptance-{:032x}", rand::random::<u128>())
}

fn lua(body: &str) -> Script {
    Script::new(&[include_str!("../src/distributed/common.lua"), body].concat())
}

fn request_timeout() -> Duration {
    let millis = std::env::var("SOO_TEST_REDIS_TIMEOUT_MS")
        .map(|value| {
            value
                .parse::<u64>()
                .expect("SOO_TEST_REDIS_TIMEOUT_MS must be milliseconds")
        })
        .unwrap_or(500);
    Duration::from_millis(millis)
}

fn lease_ttl() -> Duration {
    Duration::from_secs(3).max(request_timeout() * 4)
}

async fn redis_connection() -> redis::aio::MultiplexedConnection {
    let settings = redis::AsyncConnectionConfig::new()
        .set_connection_timeout(Some(request_timeout()))
        .set_response_timeout(Some(request_timeout()));
    redis::Client::open(redis_url())
        .unwrap()
        .get_multiplexed_async_connection_with_config(&settings)
        .await
        .unwrap()
}

fn coordinator(namespace: &str) -> Coordinator {
    Coordinator::new(&redis_url(), namespace, lease_ttl(), request_timeout()).unwrap()
}

fn tcp_coordinator(namespace: &str) -> Coordinator {
    Coordinator::new_tcp(&redis_url(), namespace, lease_ttl(), request_timeout()).unwrap()
}

fn source(last: u8) -> IpAddr {
    IpAddr::from([192, 0, 2, last])
}

#[tokio::test]
#[ignore = "requires disposable Redis via SOO_TEST_REDIS_URL"]
async fn tcp_keyspace_shares_only_tcp_ownership_across_nodes() {
    let ns = namespace();
    let total = coordinator(&ns);
    let first_node = tcp_coordinator(&ns);
    let second_node = tcp_coordinator(&ns);
    // Total-session accounting remains independent, including its IP quota.
    let total_lease = total.acquire(1, source(1), 1, 1, 0.0).await.unwrap();
    let first = first_node
        .acquire_with_ip_tracking(1, source(2), 0, 2, 0.0, false)
        .await
        .unwrap();
    let second = second_node
        .acquire_with_ip_tracking(1, source(3), 0, 2, 0.0, false)
        .await
        .unwrap();
    assert!(matches!(
        first_node
            .acquire_with_ip_tracking(1, source(4), 0, 2, 0.0, false)
            .await,
        Err(LimitError::ConnectionLimit)
    ));
    assert!(matches!(
        total.acquire(1, source(1), 1, 1, 0.0).await,
        Err(LimitError::ConnectionLimit)
    ));
    let different_user = first_node
        .acquire_with_ip_tracking(2, source(2), 0, 2, 0.0, false)
        .await
        .unwrap();
    let mut redis = redis_connection().await;
    let tcp_state = format!("soo:tcp:{{{ns}:u:1}}:state");
    let total_state = format!("soo:{{{ns}:u:1}}:state");
    let tcp_counts: (usize, usize, usize) = redis
        .hmget(&tcp_state, ("__conn", "__ip_count", "__untracked_ip"))
        .await
        .unwrap();
    assert_eq!(tcp_counts, (2, 0, 2));
    sleep(lease_ttl() + Duration::from_millis(100)).await;
    let renewed: (usize, usize, usize) = redis
        .hmget(&tcp_state, ("__conn", "__ip_count", "__untracked_ip"))
        .await
        .unwrap();
    assert_eq!(renewed, tcp_counts);
    assert!(!first.is_degraded());
    first.close().await.unwrap();
    assert!(!second.cancel_token().is_cancelled());
    let replacement = first_node
        .acquire_with_ip_tracking(1, source(4), 0, 2, 0.0, false)
        .await
        .unwrap();
    second.close().await.unwrap();
    replacement.close().await.unwrap();
    different_user.close().await.unwrap();
    let unchanged: (usize, usize) = redis
        .hmget(&total_state, ("__conn", "__ip_count"))
        .await
        .unwrap();
    assert_eq!(unchanged, (1, 1));
    let tcp_exists: bool = redis.exists(&tcp_state).await.unwrap();
    assert!(!tcp_exists);
    total_lease.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires disposable Redis via SOO_TEST_REDIS_URL"]
async fn concurrent_tcp_admission_does_not_consume_total_keyspace() {
    let ns = namespace();
    let first_node = tcp_coordinator(&ns);
    let second_node = tcp_coordinator(&ns);
    let total = coordinator(&ns);
    let total_lease = total.acquire(1, source(1), 1, 1, 0.0).await.unwrap();
    let mut attempts = tokio::task::JoinSet::new();
    for index in 0..32 {
        let node = if index % 2 == 0 {
            first_node.clone()
        } else {
            second_node.clone()
        };
        attempts.spawn(async move {
            node.acquire_with_ip_tracking(1, source(1), 0, 4, 0.0, false)
                .await
        });
    }
    let mut leases = Vec::new();
    while let Some(attempt) = attempts.join_next().await {
        match attempt.unwrap() {
            Ok(lease) => leases.push(lease),
            Err(error) => assert_eq!(error, LimitError::ConnectionLimit),
        }
    }
    assert_eq!(leases.len(), 4);
    let mut redis = redis_connection().await;
    let count: usize = redis
        .hget(format!("soo:{{{ns}:u:1}}:state"), "__conn")
        .await
        .unwrap();
    assert_eq!(count, 1);
    for lease in leases {
        lease.close().await.unwrap();
    }
    total_lease.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires disposable plaintext Redis via SOO_TEST_REDIS_URL"]
async fn tcp_recovery_keeps_identity_and_does_not_restore_closed_sessions() {
    let proxy = RedisProxy::start().await;
    let ns = namespace();
    let node = Coordinator::new_tcp(&proxy.url, &ns, lease_ttl(), request_timeout()).unwrap();
    let total = coordinator(&ns);
    let total_lease = total.acquire(1, source(1), 1, 1, 0.0).await.unwrap();
    let first = node
        .acquire_with_ip_tracking(1, source(1), 0, 1, 0.0, false)
        .await
        .unwrap();
    let mut redis = redis_connection().await;
    let tcp_key = format!("soo:tcp:{{{ns}:u:1}}:leases");
    let before: Vec<String> = redis.zrange(&tcp_key, 0, -1).await.unwrap();
    assert_eq!(before.len(), 1);
    proxy.disconnect();
    // A pure connection quota must renew/recover without calling rate wait().
    timeout(
        lease_ttl() + request_timeout() * 4 + Duration::from_secs(6),
        async {
            while !first.is_degraded() {
                sleep(Duration::from_millis(20)).await;
            }
        },
    )
    .await
    .unwrap();
    assert!(!first.cancel_token().is_cancelled());
    let second = node
        .acquire_with_ip_tracking(1, source(2), 0, 1, 0.0, false)
        .await
        .unwrap();
    let closed = node
        .acquire_with_ip_tracking(1, source(3), 0, 1, 0.0, false)
        .await
        .unwrap();
    drop(closed);
    proxy.reconnect();
    recovered(&first).await;
    recovered(&second).await;
    assert!(!first.cancel_token().is_cancelled());
    let after: Vec<String> = redis.zrange(&tcp_key, 0, -1).await.unwrap();
    assert_eq!(after.len(), 2);
    assert!(after.contains(&before[0]));
    assert!(matches!(
        node.acquire_with_ip_tracking(1, source(4), 0, 1, 0.0, false)
            .await,
        Err(LimitError::ConnectionLimit)
    ));
    let count: usize = redis
        .hget(format!("soo:{{{ns}:u:1}}:state"), "__conn")
        .await
        .unwrap();
    assert_eq!(count, 1);
    first.close().await.unwrap();
    second.close().await.unwrap();
    let next = node
        .acquire_with_ip_tracking(1, source(4), 0, 1, 0.0, false)
        .await
        .unwrap();
    next.close().await.unwrap();
    total_lease.close().await.unwrap();
    proxy.close().await;
}

#[tokio::test]
#[ignore = "requires disposable Redis via SOO_TEST_REDIS_URL"]
async fn untracked_ip_leases_preserve_connection_caps_and_tracked_ip_quota() {
    let ns = namespace();
    let untracked_node = coordinator(&ns);
    let tracked_node = coordinator(&ns);
    let untracked = untracked_node
        .acquire_with_ip_tracking(1, source(1), 1, 3, 0.008, false)
        .await
        .unwrap();
    let tracked = tracked_node.acquire(1, source(2), 1, 3, 0.0).await.unwrap();
    assert!(matches!(
        tracked_node.acquire(1, source(3), 1, 3, 0.0).await,
        Err(LimitError::IpLimit)
    ));
    let another = untracked_node
        .acquire_with_ip_tracking(1, source(4), 1, 3, 0.008, false)
        .await
        .unwrap();
    assert!(matches!(
        untracked_node
            .acquire_with_ip_tracking(1, source(5), 0, 3, 0.0, false)
            .await,
        Err(LimitError::ConnectionLimit)
    ));
    let mut redis = redis_connection().await;
    let state = format!("soo:{{{ns}:u:1}}:state");
    let counts: (usize, usize, usize) = redis
        .hmget(&state, ("__ip_count", "__conn", "__untracked_ip"))
        .await
        .unwrap();
    assert_eq!(counts, (1, 3, 2));
    // Renewal must retain the same registration identity and counts.
    sleep(lease_ttl() + Duration::from_millis(100)).await;
    let renewed: (usize, usize, usize) = redis
        .hmget(&state, ("__ip_count", "__conn", "__untracked_ip"))
        .await
        .unwrap();
    assert_eq!(renewed, counts);
    assert!(!untracked.is_degraded());
    assert!(!tracked.is_degraded());
    untracked.close().await.unwrap();
    another.close().await.unwrap();
    let after: (usize, usize) = redis.hmget(&state, ("__ip_count", "__conn")).await.unwrap();
    assert_eq!(after, (1, 1));
    let marker: bool = redis.hexists(&state, "__untracked_ip").await.unwrap();
    assert!(!marker);
    tracked.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires disposable Redis via SOO_TEST_REDIS_URL"]
async fn untracked_ip_expiry_and_owner_checks_do_not_decrement_tracked_count() {
    let ns = namespace();
    let mut redis = redis_connection().await;
    let base = format!("soo:{{{ns}:u:1}}");
    let keys =
        ["leases", "lease_ips", "state", "rate", "speeds"].map(|suffix| format!("{base}:{suffix}"));
    let acquire = lua(include_str!("../src/distributed/acquire.lua"));
    let release = lua(include_str!("../src/distributed/release.lua"));
    for script in [&acquire, &release] {
        script.load_async(&mut redis).await.unwrap();
    }
    let mut commands = redis::pipe();
    commands.atomic();
    for (source, session) in [("__untracked_ip", "untracked"), ("192.0.2.1", "tracked")] {
        commands
            .cmd("EVALSHA")
            .arg(acquire.get_hash())
            .arg(keys.len())
            .arg(&keys)
            .arg(30_000)
            .arg(1)
            .arg(4)
            .arg(source)
            .arg(session)
            .arg("owner")
            .arg(0);
    }
    commands
        .cmd("EVALSHA")
        .arg(release.get_hash())
        .arg(keys.len())
        .arg(&keys)
        .arg("untracked")
        .arg("wrong-owner")
        .arg("__untracked_ip");
    commands.cmd("ZADD").arg(&keys[0]).arg(0).arg("untracked");
    commands
        .cmd("EVALSHA")
        .arg(acquire.get_hash())
        .arg(keys.len())
        .arg(&keys)
        .arg(30_000)
        .arg(1)
        .arg(4)
        .arg("192.0.2.1")
        .arg("tracked2")
        .arg("owner")
        .arg(0);
    let results: (i64, i64, i64, i64, i64) = commands.query_async(&mut redis).await.unwrap();
    assert_eq!(results, (1, 1, 0, 0, 1));
    let counts: (usize, usize) = redis
        .hmget(&keys[2], ("__ip_count", "__conn"))
        .await
        .unwrap();
    assert_eq!(counts, (1, 2));
    let marker: bool = redis.hexists(&keys[2], "__untracked_ip").await.unwrap();
    assert!(!marker);
    for session in ["tracked", "tracked2"] {
        let removed: i64 = release
            .prepare_invoke()
            .key(&keys[0])
            .key(&keys[1])
            .key(&keys[2])
            .key(&keys[3])
            .key(&keys[4])
            .arg(session)
            .arg("owner")
            .arg("192.0.2.1")
            .invoke_async(&mut redis)
            .await
            .unwrap();
        assert_eq!(removed, 1);
    }
    let remaining: usize = redis.exists(&keys).await.unwrap();
    assert_eq!(remaining, 0);
}

async fn recovered(lease: &DistributedLease) {
    timeout(
        lease_ttl() + request_timeout() * 4 + Duration::from_secs(6),
        async {
            while lease.is_degraded() {
                sleep(Duration::from_millis(50)).await;
            }
        },
    )
    .await
    .expect("coordination should recover");
}

async fn degraded(lease: &DistributedLease) {
    timeout(request_timeout() * 2 + Duration::from_secs(2), async {
        loop {
            lease.wait(1).await.unwrap();
            if lease.is_degraded() {
                break;
            }
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("failed Redis should trigger local fallback");
}

struct RedisProxy {
    url: String,
    enabled: tokio::sync::watch::Sender<bool>,
    stop: tokio_util::sync::CancellationToken,
    task: tokio::task::JoinHandle<()>,
    gate: std::sync::Arc<ResponseGate>,
}

#[derive(Default)]
struct ResponseGate {
    armed: std::sync::atomic::AtomicBool,
    held: tokio::sync::Notify,
    release: tokio::sync::Notify,
}

impl RedisProxy {
    async fn start() -> Self {
        let upstream = redis::Client::open(redis_url()).unwrap();
        let address = match upstream.get_connection_info().addr() {
            redis::ConnectionAddr::Tcp(host, port) => (host.clone(), *port),
            _ => panic!("outage test requires disposable plaintext Redis"),
        };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!(
            "redis://127.0.0.1:{}/",
            listener.local_addr().unwrap().port()
        );
        let (enabled, state) = tokio::sync::watch::channel(true);
        let stop = tokio_util::sync::CancellationToken::new();
        let stopped = stop.clone();
        let gate = std::sync::Arc::new(ResponseGate::default());
        let response_gate = gate.clone();
        let task = tokio::spawn(async move {
            let mut connections = tokio::task::JoinSet::new();
            loop {
                tokio::select! {
                    _ = stopped.cancelled() => break,
                    accepted = listener.accept() => {
                        let (mut client, _) = accepted.unwrap();
                        let address = address.clone();
                        let mut state = state.clone();
                        if !*state.borrow_and_update() { continue; }
                        let gate = response_gate.clone();
                        connections.spawn(async move {
                            let Ok(mut upstream) = tokio::net::TcpStream::connect(address).await else { return; };
                            let (mut client_read, mut client_write) = client.split();
                            let (mut upstream_read, mut upstream_write) = upstream.split();
                            let responses = async {
                                let mut buffer = [0u8; 65_536];
                                loop {
                                    let count = upstream_read.read(&mut buffer).await?;
                                    if count == 0 { return Ok::<(), std::io::Error>(()); }
                                    if gate.armed.swap(false, std::sync::atomic::Ordering::AcqRel) {
                                        gate.held.notify_one();
                                        gate.release.notified().await;
                                    }
                                    client_write.write_all(&buffer[..count]).await?;
                                }
                            };
                            tokio::select! {
                                _ = state.changed() => {},
                                _ = tokio::io::copy(&mut client_read, &mut upstream_write) => {},
                                _ = responses => {},
                            }
                        });
                    },
                    _ = connections.join_next(), if !connections.is_empty() => {},
                }
            }
            connections.abort_all();
            while connections.join_next().await.is_some() {}
        });
        Self {
            url,
            enabled,
            stop,
            task,
            gate,
        }
    }
    fn disconnect(&self) {
        self.enabled.send(false).unwrap();
    }
    fn reconnect(&self) {
        self.enabled.send(true).unwrap();
    }
    async fn close(self) {
        self.stop.cancel();
        self.task.await.unwrap();
    }
}

#[tokio::test]
#[ignore = "requires disposable Redis via SOO_TEST_REDIS_URL"]
async fn cross_instance_ip_connection_and_independent_release() {
    let ns = namespace();
    let first_node = coordinator(&ns);
    let second_node = coordinator(&ns);
    let first = first_node.acquire(1, source(1), 1, 2, 0.0).await.unwrap();
    let second = second_node.acquire(1, source(1), 1, 2, 0.0).await.unwrap();
    assert!(matches!(
        second_node.acquire(1, source(2), 1, 2, 0.0).await,
        Err(LimitError::IpLimit)
    ));
    assert!(matches!(
        second_node.acquire(1, source(1), 1, 2, 0.0).await,
        Err(LimitError::ConnectionLimit)
    ));
    first.close().await.unwrap();
    assert!(!second.cancel_token().is_cancelled());
    assert!(matches!(
        first_node.acquire(1, source(2), 1, 2, 0.0).await,
        Err(LimitError::IpLimit)
    ));
    let third = first_node.acquire(1, source(1), 1, 2, 0.0).await.unwrap();
    third.close().await.unwrap();
    second.close().await.unwrap();
    let other_ip = second_node.acquire(1, source(2), 1, 2, 0.0).await.unwrap();
    other_ip.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires disposable Redis via SOO_TEST_REDIS_URL"]
async fn idle_sessions_renew_and_expired_sessions_recover_with_same_identity() {
    let ns = namespace();
    let first_node = coordinator(&ns);
    let second_node = coordinator(&ns);
    let first = first_node.acquire(1, source(1), 1, 1, 0.0).await.unwrap();
    assert!(
        !first.is_degraded(),
        "idle renewal test requires a healthy initial admission"
    );
    sleep(lease_ttl() + Duration::from_millis(1200)).await;
    let mut redis = redis_connection().await;
    let leases = format!("soo:{{{ns}:u:1}}:leases");
    let outcome = second_node.acquire(1, source(2), 1, 1, 0.0).await;
    if first.is_degraded() || !matches!(outcome, Err(LimitError::IpLimit)) {
        // Failure evidence contains only counters and relative timing, never
        // session identities, addresses or connection credentials.
        let snapshot: (i64, i64, i64) = Script::new(
            "local t=redis.call('TIME'); local n=tonumber(t[1])*1000+math.floor(tonumber(t[2])/1000); \
             local s=redis.call('ZRANGE',KEYS[1],0,0,'WITHSCORES'); \
             return {redis.call('ZCARD',KEYS[1]),redis.call('PTTL',KEYS[1]),tonumber(s[2] or n)-n}")
            .key(&leases).invoke_async(&mut redis).await.unwrap();
        let result = match outcome {
            Ok(lease) => {
                if lease.is_degraded() {
                    "accepted_local"
                } else {
                    "accepted_shared"
                }
            }
            Err(error) => match error {
                LimitError::IpLimit => "ip_limit",
                LimitError::ConnectionLimit => "connection_limit",
                _ => "other_error",
            },
        };
        panic!(
            "idle quota mismatch: first_degraded={} second_degraded={} result={result} count={} key_ttl_ms={} earliest_lease_remaining_ms={}",
            first.is_degraded(),
            second_node.is_degraded(),
            snapshot.0,
            snapshot.1,
            snapshot.2
        );
    }
    let ids: Vec<String> = redis.zrange(&leases, 0, -1).await.unwrap();
    assert_eq!(ids.len(), 1);
    let _: usize = redis.zadd(&leases, &ids[0], 0).await.unwrap();
    first.wait(1).await.unwrap();
    assert!(!first.cancel_token().is_cancelled());
    recovered(&first).await;
    let recovered_ids: Vec<String> = redis.zrange(&leases, 0, -1).await.unwrap();
    assert_eq!(ids, recovered_ids);
    assert!(matches!(
        second_node.acquire(1, source(2), 1, 1, 0.0).await,
        Err(LimitError::IpLimit)
    ));
    first.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires disposable Redis via SOO_TEST_REDIS_URL"]
async fn aggregate_rate_and_cancellation_are_shared_only_by_user() {
    let ns = namespace();
    let first_node = coordinator(&ns);
    let second_node = coordinator(&ns);
    // 8 kbit/s = 1000 bytes/s, with one shared 250-byte initial burst.
    let first = first_node.acquire(1, source(1), 0, 0, 0.008).await.unwrap();
    let second = second_node
        .acquire(1, source(2), 0, 0, 0.008)
        .await
        .unwrap();
    let start = Instant::now();
    let (a, b) = tokio::join!(first.wait(1000), second.wait(1000));
    a.unwrap();
    b.unwrap();
    assert!(start.elapsed() >= Duration::from_millis(1650));
    assert!(start.elapsed() < Duration::from_secs(5).max(request_timeout() * 8));
    let wait = first.wait(100_000);
    tokio::pin!(wait);
    tokio::select! {
        result = &mut wait => panic!("unexpected completed wait: {result:?}"),
        _ = sleep(Duration::from_millis(20)) => {},
    }
    first.cancel_token().cancel();
    assert_eq!(
        timeout(Duration::from_millis(250), wait).await.unwrap(),
        Err(LimitError::Cancelled)
    );
    assert!(!second.cancel_token().is_cancelled());
    second.wait(1).await.unwrap();
    first.close().await.unwrap();
    second.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires disposable Redis via SOO_TEST_REDIS_URL"]
async fn wrong_owner_cannot_release_or_renew_and_abandoned_admission_expires() {
    let ns = namespace();
    let mut redis = redis_connection().await;
    let base = format!("soo:{{{ns}:u:1}}");
    let keys = [
        format!("{base}:leases"),
        format!("{base}:lease_ips"),
        format!("{base}:state"),
        format!("{base}:rate"),
        format!("{base}:speeds"),
    ];
    let acquire = lua(include_str!("../src/distributed/acquire.lua"));
    let admitted: i64 = acquire
        .key(&keys[0])
        .key(&keys[1])
        .key(&keys[2])
        .key(&keys[3])
        .key(&keys[4])
        .arg(2000)
        .arg(1)
        .arg(1)
        .arg("192.0.2.1")
        .arg("test-session")
        .arg("owner")
        .arg(0)
        .invoke_async(&mut redis)
        .await
        .unwrap();
    assert_eq!(admitted, 1);
    let release = lua(include_str!("../src/distributed/release.lua"));
    let denied: i64 = release
        .key(&keys[0])
        .key(&keys[1])
        .key(&keys[2])
        .key(&keys[3])
        .key(&keys[4])
        .arg("test-session")
        .arg("wrong-owner")
        .arg("192.0.2.1")
        .invoke_async(&mut redis)
        .await
        .unwrap();
    assert_eq!(denied, 0);
    let renew = lua(include_str!("../src/distributed/renew.lua"));
    let denied: i64 = renew
        .key(&keys[0])
        .key(&keys[1])
        .key(&keys[2])
        .key(&keys[3])
        .key(&keys[4])
        .arg(2000)
        .arg("test-session")
        .arg("wrong-owner")
        .arg("192.0.2.1")
        .invoke_async(&mut redis)
        .await
        .unwrap();
    assert_eq!(denied, 0);
    sleep(Duration::from_millis(2100)).await;
    let expired: i64 = renew
        .key(&keys[0])
        .key(&keys[1])
        .key(&keys[2])
        .key(&keys[3])
        .key(&keys[4])
        .arg(2000)
        .arg("test-session")
        .arg("owner")
        .arg("192.0.2.1")
        .invoke_async(&mut redis)
        .await
        .unwrap();
    assert_eq!(expired, 0);
    let next = coordinator(&ns)
        .acquire(1, source(2), 1, 1, 0.0)
        .await
        .unwrap();
    next.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires disposable Redis via SOO_TEST_REDIS_URL"]
async fn concurrent_admission_cannot_oversubscribe_global_connections() {
    let ns = namespace();
    let first_node = coordinator(&ns);
    let second_node = coordinator(&ns);
    let mut attempts = tokio::task::JoinSet::new();
    for index in 0..32 {
        let node = if index % 2 == 0 {
            first_node.clone()
        } else {
            second_node.clone()
        };
        attempts.spawn(async move { node.acquire(1, source(1), 1, 4, 0.0).await });
    }
    let mut leases = Vec::new();
    while let Some(attempt) = attempts.join_next().await {
        match attempt.unwrap() {
            Ok(lease) => leases.push(lease),
            Err(error) => assert_eq!(error, LimitError::ConnectionLimit),
        }
    }
    assert_eq!(leases.len(), 4);
    for lease in leases {
        lease.close().await.unwrap();
    }
}

#[tokio::test]
#[ignore = "requires disposable Redis via SOO_TEST_REDIS_URL"]
async fn dropped_wait_degrades_only_its_coordination_without_cancelling_session() {
    let ns = namespace();
    let node = coordinator(&ns);
    let first = node.acquire(1, source(1), 0, 0, 0.008).await.unwrap();
    let second = node.acquire(1, source(1), 0, 0, 0.008).await.unwrap();
    assert!(
        timeout(Duration::from_millis(20), first.wait(100_000))
            .await
            .is_err()
    );
    assert!(!first.cancel_token().is_cancelled());
    assert!(first.is_degraded());
    assert!(!second.cancel_token().is_cancelled());
    second.wait(1).await.unwrap();
    first.close().await.unwrap();
    second.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires disposable Redis via SOO_TEST_REDIS_URL"]
async fn short_ttl_node_does_not_expire_long_ttl_node_state() {
    let ns = namespace();
    let short_ttl = Duration::from_secs(2).max(request_timeout() * 3);
    let long = Coordinator::new(&redis_url(), &ns, short_ttl * 9, request_timeout()).unwrap();
    let short = Coordinator::new(&redis_url(), &ns, short_ttl, request_timeout()).unwrap();
    let first = long.acquire(1, source(1), 1, 2, 0.0).await.unwrap();
    let second = short.acquire(1, source(1), 1, 2, 0.0).await.unwrap();
    second.close().await.unwrap();
    // 2*short-TTL expiry must not delete shared keys before the long node's
    // first heartbeat (3*short-TTL). Scaling supports SSH-forwarded Redis.
    sleep(short_ttl * 2 + Duration::from_millis(300)).await;
    first.wait(1).await.unwrap();
    assert!(matches!(
        short.acquire(1, source(2), 1, 2, 0.0).await,
        Err(LimitError::IpLimit)
    ));
    first.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires disposable Redis via SOO_TEST_REDIS_URL"]
async fn lowest_active_nonzero_rate_applies_even_to_unlimited_node() {
    let ns = namespace();
    let first_node = coordinator(&ns);
    let second_node = coordinator(&ns);
    let first = first_node.acquire(1, source(1), 0, 0, 0.0).await.unwrap();
    let second = second_node
        .acquire(1, source(2), 0, 0, 0.008)
        .await
        .unwrap();
    let start = Instant::now();
    first.wait(1000).await.unwrap();
    assert!(start.elapsed() >= Duration::from_millis(700));
    second.close().await.unwrap();
    timeout(
        request_timeout() + Duration::from_millis(500),
        first.wait(50_000),
    )
    .await
    .unwrap()
    .unwrap();
    first.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires disposable plaintext Redis via SOO_TEST_REDIS_URL"]
async fn redis_disconnect_preserves_sessions_and_recovers_all_existing_counts() {
    let proxy = RedisProxy::start().await;
    let ns = namespace();
    let node = Coordinator::new(&proxy.url, &ns, lease_ttl(), request_timeout()).unwrap();
    let lease = node.acquire(1, source(1), 1, 1, 0.0).await.unwrap();
    let untracked = node
        .acquire_with_ip_tracking(2, source(1), 1, 2, 0.0, false)
        .await
        .unwrap();
    proxy.disconnect();
    degraded(&lease).await;
    degraded(&untracked).await;
    assert!(lease.is_degraded());
    assert!(!lease.cancel_token().is_cancelled());
    let started = Instant::now();
    for _ in 0..100 {
        lease.wait(1000).await.unwrap();
    }
    assert!(started.elapsed() < Duration::from_millis(100));
    let second = timeout(
        Duration::from_millis(100),
        node.acquire(1, source(2), 1, 1, 0.0),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(second.is_degraded());
    proxy.reconnect();
    recovered(&lease).await;
    recovered(&second).await;
    recovered(&untracked).await;
    assert!(!lease.cancel_token().is_cancelled());
    assert!(!second.cancel_token().is_cancelled());
    assert!(matches!(
        node.acquire(1, source(3), 1, 1, 0.0).await,
        Err(LimitError::IpLimit)
    ));
    assert!(matches!(
        node.acquire(1, source(1), 1, 1, 0.0).await,
        Err(LimitError::ConnectionLimit)
    ));
    let mut connection = redis_connection().await;
    let count: usize = connection
        .zcard(format!("soo:{{{ns}:u:1}}:leases"))
        .await
        .unwrap();
    assert_eq!(count, 2);
    let state = format!("soo:{{{ns}:u:2}}:state");
    let untracked_counts: (usize, usize, usize) = connection
        .hmget(&state, ("__ip_count", "__conn", "__untracked_ip"))
        .await
        .unwrap();
    assert_eq!(untracked_counts, (0, 1, 1));
    let tracked_after_recovery = node.acquire(2, source(2), 1, 2, 0.0).await.unwrap();
    let mixed_counts: (usize, usize, usize) = connection
        .hmget(&state, ("__ip_count", "__conn", "__untracked_ip"))
        .await
        .unwrap();
    assert_eq!(mixed_counts, (1, 2, 1));
    lease.close().await.unwrap();
    second.close().await.unwrap();
    untracked.close().await.unwrap();
    tracked_after_recovery.close().await.unwrap();
    proxy.close().await;
}

#[tokio::test]
#[ignore = "requires disposable Redis via SOO_TEST_REDIS_URL"]
async fn reconnecting_cannot_mint_a_fresh_bandwidth_burst() {
    let ns = namespace();
    let mut connection = redis_connection().await;
    let base = format!("soo:{{{ns}:u:1}}");
    let keys = [
        format!("{base}:leases"),
        format!("{base}:lease_ips"),
        format!("{base}:state"),
        format!("{base}:rate"),
        format!("{base}:speeds"),
    ];
    let acquire = lua(include_str!("../src/distributed/acquire.lua"));
    let release = lua(include_str!("../src/distributed/release.lua"));
    let rate = lua(include_str!("../src/distributed/rate.lua"));
    for script in [&acquire, &release, &rate] {
        script.load_async(&mut connection).await.unwrap();
    }
    // Execute all transitions in one Redis transaction so network latency
    // cannot refill the bucket between consume, release and fresh admission.
    let mut commands = redis::pipe();
    commands
        .atomic()
        .cmd("EVALSHA")
        .arg(acquire.get_hash())
        .arg(keys.len())
        .arg(&keys)
        .arg(30_000)
        .arg(0)
        .arg(0)
        .arg("192.0.2.1")
        .arg("first")
        .arg("owner")
        .arg(1000)
        .cmd("EVALSHA")
        .arg(rate.get_hash())
        .arg(keys.len())
        .arg(&keys)
        .arg("first")
        .arg("owner")
        .arg("192.0.2.1")
        .arg(250)
        .cmd("EVALSHA")
        .arg(release.get_hash())
        .arg(keys.len())
        .arg(&keys)
        .arg("first")
        .arg("owner")
        .arg("192.0.2.1")
        .cmd("EVALSHA")
        .arg(acquire.get_hash())
        .arg(keys.len())
        .arg(&keys)
        .arg(30_000)
        .arg(0)
        .arg(0)
        .arg("192.0.2.1")
        .arg("second")
        .arg("owner")
        .arg(1000)
        .cmd("EVALSHA")
        .arg(rate.get_hash())
        .arg(keys.len())
        .arg(&keys)
        .arg("second")
        .arg("owner")
        .arg("192.0.2.1")
        .arg(250);
    let result: (i64, (i64, usize), i64, i64, (i64, usize)) =
        commands.query_async(&mut connection).await.unwrap();
    assert_eq!(result.0, 1);
    assert_eq!(result.1, (0, 250));
    assert_eq!(result.2, 1);
    assert_eq!(result.3, 1);
    assert!(result.4.0 > 0);
    assert_eq!(result.4.1, 0);
    let _: i64 = release
        .key(&keys[0])
        .key(&keys[1])
        .key(&keys[2])
        .key(&keys[3])
        .key(&keys[4])
        .arg("second")
        .arg("owner")
        .arg("192.0.2.1")
        .invoke_async(&mut connection)
        .await
        .unwrap();
}

#[tokio::test]
#[ignore = "requires disposable Redis via SOO_TEST_REDIS_URL"]
async fn missing_metadata_degrades_only_affected_user_and_recovers() {
    let mut connection = redis_connection().await;
    for missing in ["leases", "lease_ips", "state", "speeds"] {
        let ns = namespace();
        let node = coordinator(&ns);
        let lease = node.acquire(1, source(1), 1, 1, 0.008).await.unwrap();
        let base = format!("soo:{{{ns}:u:1}}");
        let _: usize = connection.del(format!("{base}:{missing}")).await.unwrap();
        let second = node.acquire(1, source(2), 1, 1, 0.008).await.unwrap();
        assert!(second.is_degraded(), "missing {missing}");
        lease.wait(1).await.unwrap();
        assert!(!lease.cancel_token().is_cancelled());
        let unaffected = node.acquire(2, source(1), 1, 1, 0.0).await.unwrap();
        assert!(!unaffected.is_degraded());
        assert!(matches!(
            node.acquire(2, source(1), 1, 1, 0.0).await,
            Err(LimitError::ConnectionLimit)
        ));
        // Repair only this test's exact keys; active local sessions re-register.
        let keys =
            ["leases", "lease_ips", "state", "speeds", "rate"].map(|name| format!("{base}:{name}"));
        let _: usize = connection.del(&keys).await.unwrap();
        recovered(&lease).await;
        recovered(&second).await;
        lease.close().await.unwrap();
        second.close().await.unwrap();
        unaffected.close().await.unwrap();
    }
}

#[tokio::test]
#[ignore = "requires disposable plaintext Redis via SOO_TEST_REDIS_URL"]
async fn configured_deadline_applies_to_library_response_timeout() {
    let upstream = redis::Client::open(redis_url()).unwrap();
    let address = match upstream.get_connection_info().addr() {
        redis::ConnectionAddr::Tcp(host, port) => (host.clone(), *port),
        _ => panic!("delay test requires disposable plaintext Redis"),
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let disconnected = tokio_util::sync::CancellationToken::new();
    let shutdown = disconnected.clone();
    let forwarder = tokio::spawn(async move {
        let (mut inbound, _) = listener.accept().await.unwrap();
        drop(listener);
        let mut outbound = tokio::net::TcpStream::connect(address).await.unwrap();
        let (mut client_read, mut client_write) = inbound.split();
        let (mut server_read, mut server_write) = outbound.split();
        let delayed_responses = async {
            let mut buffer = [0u8; 65_536];
            loop {
                let size = server_read.read(&mut buffer).await?;
                if size == 0 {
                    return Ok::<(), std::io::Error>(());
                }
                // Redis-rs defaults to 500ms; this makes that hidden default
                // deterministically fail unless Coordinator configures it.
                sleep(Duration::from_millis(650)).await;
                client_write.write_all(&buffer[..size]).await?;
            }
        };
        tokio::select! {
            _ = shutdown.cancelled() => {},
            _ = tokio::io::copy(&mut client_read, &mut server_write) => {},
            _ = delayed_responses => {},
        }
    });
    let url = format!("redis://127.0.0.1:{port}/");
    let configured_timeout = request_timeout().max(Duration::from_secs(3));
    let node = Coordinator::new(
        &url,
        namespace(),
        configured_timeout * 4,
        configured_timeout,
    )
    .unwrap();
    let lease = node.acquire(1, source(1), 1, 1, 0.0).await.unwrap();
    lease.wait(1).await.unwrap();
    assert!(
        !lease.is_degraded(),
        "a 650ms response is within the configured deadline"
    );
    lease.close().await.unwrap();
    disconnected.cancel();
    forwarder.await.unwrap();
}

#[tokio::test]
#[ignore = "requires disposable plaintext Redis via SOO_TEST_REDIS_URL"]
async fn closed_sessions_are_not_re_registered_after_redis_recovery() {
    let proxy = RedisProxy::start().await;
    let ns = namespace();
    let node = Coordinator::new(&proxy.url, &ns, lease_ttl(), request_timeout()).unwrap();
    let first = node.acquire(1, source(1), 0, 0, 0.0).await.unwrap();
    let mut connection = redis_connection().await;
    let key = format!("soo:{{{ns}:u:1}}:leases");
    let old_ids: Vec<String> = connection.zrange(&key, 0, -1).await.unwrap();
    proxy.disconnect();
    degraded(&first).await;
    let second = node.acquire(1, source(2), 0, 0, 0.0).await.unwrap();
    drop(first);
    second.close().await.unwrap();
    proxy.reconnect();
    let survivor = node.acquire(1, source(3), 0, 0, 0.0).await.unwrap();
    recovered(&survivor).await;
    // An unreleased remote record from the outage may live until its original
    // TTL, but the closed lease must never be extended or re-registered.
    sleep(lease_ttl() + Duration::from_millis(200)).await;
    survivor.wait(1).await.unwrap();
    let ids: Vec<String> = connection.zrange(&key, 0, -1).await.unwrap();
    assert_eq!(ids.len(), 1);
    assert!(!old_ids.contains(&ids[0]));
    survivor.close().await.unwrap();
    let remaining: usize = connection.zcard(&key).await.unwrap();
    assert_eq!(remaining, 0);
    proxy.close().await;
}

#[tokio::test]
#[ignore = "requires disposable Redis via SOO_TEST_REDIS_URL"]
async fn recovery_registration_is_idempotent_before_quota_checks() {
    let ns = namespace();
    let mut connection = redis_connection().await;
    let base = format!("soo:{{{ns}:u:1}}");
    let keys =
        ["leases", "lease_ips", "state", "rate", "speeds"].map(|name| format!("{base}:{name}"));
    let acquire = lua(include_str!("../src/distributed/acquire.lua"));
    for restoring in [0, 0, 1, 1] {
        let result: i64 = acquire
            .key(&keys[0])
            .key(&keys[1])
            .key(&keys[2])
            .key(&keys[3])
            .key(&keys[4])
            .arg(30_000)
            .arg(1)
            .arg(1)
            .arg("192.0.2.1")
            .arg("same-session")
            .arg("same-owner")
            .arg(1000)
            .arg(restoring)
            .invoke_async(&mut connection)
            .await
            .unwrap();
        assert_eq!(result, 1);
    }
    let count: usize = connection.zcard(&keys[0]).await.unwrap();
    let connections: usize = connection.hget(&keys[2], "__conn").await.unwrap();
    assert_eq!(count, 1);
    assert_eq!(connections, 1);
    let restored: i64 = acquire
        .key(&keys[0])
        .key(&keys[1])
        .key(&keys[2])
        .key(&keys[3])
        .key(&keys[4])
        .arg(30_000)
        .arg(1)
        .arg(1)
        .arg("192.0.2.2")
        .arg("already-local")
        .arg("other-owner")
        .arg(1000)
        .arg(1)
        .invoke_async(&mut connection)
        .await
        .unwrap();
    assert_eq!(restored, 1);
    let denied: i64 = acquire
        .key(&keys[0])
        .key(&keys[1])
        .key(&keys[2])
        .key(&keys[3])
        .key(&keys[4])
        .arg(30_000)
        .arg(1)
        .arg(1)
        .arg("192.0.2.3")
        .arg("new-session")
        .arg("new-owner")
        .arg(1000)
        .arg(0)
        .invoke_async(&mut connection)
        .await
        .unwrap();
    assert_eq!(denied, 2);
    let _: usize = connection.del(&keys).await.unwrap();
}

#[tokio::test]
#[ignore = "requires disposable plaintext Redis via SOO_TEST_REDIS_URL"]
async fn healthy_renewal_and_full_queue_preserve_strict_new_admission_limits() {
    let proxy = RedisProxy::start().await;
    let ns = namespace();
    let node = Coordinator::new(&proxy.url, &ns, lease_ttl(), request_timeout()).unwrap();
    let occupied = coordinator(&ns)
        .acquire(9999, source(1), 1, 1, 0.0)
        .await
        .unwrap();
    let heartbeat = node.acquire(1, source(1), 1, 1, 0.0).await.unwrap();
    assert!(!heartbeat.is_degraded());
    proxy
        .gate
        .armed
        .store(true, std::sync::atomic::Ordering::Release);
    timeout(lease_ttl(), proxy.gate.held.notified())
        .await
        .unwrap();
    // The heartbeat response is now in flight, with a completely healthy Redis.
    // More than the queue capacity are scheduled before its response is released.
    let started = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mut tasks = tokio::task::JoinSet::new();
    for user in 10..610 {
        let node = node.clone();
        let started = started.clone();
        tasks.spawn(async move {
            started.fetch_add(1, std::sync::atomic::Ordering::Release);
            node.acquire(user, source(1), 1, 1, 0.0).await
        });
    }
    while started.load(std::sync::atomic::Ordering::Acquire) != 600 {
        tokio::task::yield_now().await;
    }
    let extra_node = node.clone();
    let denied = tokio::spawn(async move { extra_node.acquire(9999, source(1), 1, 1, 0.0).await });
    sleep(Duration::from_millis(30)).await;
    proxy.gate.release.notify_one();
    assert!(matches!(
        denied.await.unwrap(),
        Err(LimitError::ConnectionLimit)
    ));
    let mut leases = Vec::new();
    while let Some(result) = tasks.join_next().await {
        let lease = result.unwrap().unwrap();
        assert!(
            !lease.is_degraded(),
            "healthy queue burst must not bypass registration"
        );
        leases.push(lease);
    }
    assert!(!heartbeat.is_degraded());
    drop(leases);
    heartbeat.close().await.unwrap();
    occupied.close().await.unwrap();
    proxy.close().await;
}

#[tokio::test]
#[ignore = "requires disposable plaintext Redis via SOO_TEST_REDIS_URL"]
async fn offline_coordinator_recovers_without_any_live_sessions() {
    let proxy = RedisProxy::start().await;
    let ns = namespace();
    let node = Coordinator::new(&proxy.url, &ns, lease_ttl(), request_timeout()).unwrap();
    let initial = node.acquire(1, source(1), 1, 1, 0.0).await.unwrap();
    proxy.disconnect();
    degraded(&initial).await;
    initial.close().await.unwrap();
    let other_node = coordinator(&ns);
    let occupied = other_node.acquire(2, source(1), 1, 1, 0.0).await.unwrap();
    proxy.reconnect();
    timeout(lease_ttl() + request_timeout() * 4, async {
        while node.is_degraded() {
            sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("idle coordinator must keep probing Redis");
    assert!(matches!(
        node.acquire(2, source(1), 1, 1, 0.0).await,
        Err(LimitError::ConnectionLimit)
    ));
    occupied.close().await.unwrap();
    proxy.close().await;
}
