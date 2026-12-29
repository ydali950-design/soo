use soo::distributed::{Coordinator, LimitError};
use std::time::Duration;

#[test]
fn configuration_rejects_unsafe_namespaces_and_invalid_deadlines() {
    let ttl = Duration::from_secs(3);
    let deadline = Duration::from_millis(500);
    for namespace in ["", "with space", "with/slash", "hash{tag}", "non-ascii-中"] {
        assert!(matches!(
            Coordinator::new("redis://127.0.0.1/", namespace, ttl, deadline),
            Err(LimitError::Invalid)
        ));
    }
    assert!(Coordinator::new("redis://127.0.0.1/", "soo.test-1:limits", ttl, deadline).is_ok());
    assert!(Coordinator::new("rediss://127.0.0.1/", "tls", ttl, deadline).is_ok());
    assert!(Coordinator::new("rediss://127.0.0.1/#insecure", "tls", ttl, deadline).is_err());
    assert!(Coordinator::new("http://127.0.0.1/", "test", ttl, deadline).is_err());
    assert!(
        Coordinator::new(
            "redis://127.0.0.1/",
            "test",
            Duration::from_secs(1),
            deadline
        )
        .is_err()
    );
    assert!(Coordinator::new("redis://127.0.0.1/", "test", ttl, Duration::from_secs(2)).is_err());
}

#[tokio::test]
async fn invalid_user_and_rate_are_rejected_before_network_access() {
    let coordinator = Coordinator::new(
        "redis://127.0.0.1:1/",
        "invalid",
        Duration::from_secs(3),
        Duration::from_millis(100),
    )
    .unwrap();
    let ip = "192.0.2.1".parse().unwrap();
    assert!(matches!(
        coordinator.acquire(0, ip, 1, 1, 0.0).await,
        Err(LimitError::Invalid)
    ));
    for rate in [f64::NAN, f64::INFINITY, -1.0] {
        assert!(matches!(
            coordinator.acquire(1, ip, 1, 1, rate).await,
            Err(LimitError::Invalid)
        ));
    }
}

#[tokio::test]
async fn unavailable_redis_degrades_once_without_cancelling_proxy_sessions() {
    // Own the TCP listener but never answer, so no other service is contacted.
    let socket = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = socket.local_addr().unwrap().port();
    let url = format!("redis://username:secret@127.0.0.1:{port}/");
    let coordinator = Coordinator::new(
        &url,
        "unavailable",
        Duration::from_secs(3),
        Duration::from_millis(50),
    )
    .unwrap();
    let lease = coordinator
        .acquire(1, "192.0.2.1".parse().unwrap(), 1, 1, 0.0)
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_millis(100), async {
        while !coordinator.is_degraded() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert!(lease.is_degraded());
    assert!(!lease.cancel_token().is_cancelled());
    let started = tokio::time::Instant::now();
    for _ in 0..100 {
        lease.wait(65_536).await.unwrap();
    }
    assert!(started.elapsed() < Duration::from_millis(30));
    let second = tokio::time::timeout(
        Duration::from_millis(30),
        coordinator.acquire(1, "192.0.2.2".parse().unwrap(), 1, 1, 0.0),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(second.is_degraded());
    lease.close().await.unwrap();
    assert_eq!(lease.wait(1).await, Err(LimitError::Cancelled));
    assert!(!second.cancel_token().is_cancelled());
    second.close().await.unwrap();
}
