//! Only the daemon's private Redis transport is faulted. The observer stays connected.
use super::*;
use redis::{AsyncCommands, aio::MultiplexedConnection};
use tokio::time::sleep;

#[path = "../support_server/redis_transport.rs"]
#[allow(dead_code)] // The server suite also exercises the Blackhole and Reject modes.
mod redis_transport;
use redis_transport::{Mode, Transport};

const PAYLOAD: usize = 16_201;

struct Target {
    listener: TcpListener,
    accepted: usize,
}

struct Flow {
    client: TcpStream,
    backend: TcpStream,
}

impl Flow {
    async fn open(mixed: SocketAddr, target: &mut Target, tag: u8) -> Self {
        let (mut client, _) = socks(mixed, 1, target.listener.local_addr().unwrap()).await;
        // Mihomo can defer the upstream handshake until it sees application data.
        let sent = Self::send(&mut client, tag).await;
        let (backend, _) = target.listener.accept().await.unwrap();
        target.accepted += 1;
        let mut flow = Self { client, backend };
        flow.echo(&sent).await;
        flow
    }

    async fn send(client: &mut TcpStream, tag: u8) -> Vec<u8> {
        let bytes: Vec<_> = (0..PAYLOAD).map(|i| (i % 251) as u8 + tag).collect();
        client.write_all(&bytes).await.unwrap();
        bytes
    }

    async fn echo(&mut self, sent: &[u8]) {
        let mut received = vec![0; sent.len()];
        self.backend.read_exact(&mut received).await.unwrap();
        assert!(received == sent, "backend payload mismatch");
        self.backend.write_all(&received).await.unwrap();
        self.client.read_exact(&mut received).await.unwrap();
        assert!(received == sent, "client payload mismatch");
    }

    async fn exchange(&mut self, tag: u8) {
        let sent = Self::send(&mut self.client, tag).await;
        self.echo(&sent).await;
    }
}

// Session -> (owner and source, expiry). Never print lease credentials.
type Leases = HashMap<String, (String, f64)>;

async fn observe(redis: &mut MultiplexedConnection, key: &str, count: usize) -> Leases {
    // Read the four jointly expiring keys at one instant (distributed/common.lua).
    type Snapshot = (
        Vec<(String, f64)>,
        HashMap<String, String>,
        HashMap<String, usize>,
        Vec<String>,
    );
    let (leases, mut owners, state, speeds): Snapshot = redis::pipe()
        .atomic()
        .cmd("ZRANGE")
        .arg(format!("{key}:leases"))
        .arg(0)
        .arg(-1)
        .arg("WITHSCORES")
        .cmd("HGETALL")
        .arg(format!("{key}:lease_ips"))
        .cmd("HGETALL")
        .arg(format!("{key}:state"))
        .cmd("ZRANGE")
        .arg(format!("{key}:speeds"))
        .arg(0)
        .arg(-1)
        .query_async(redis)
        .await
        .unwrap();
    assert_eq!(leases.len(), count);
    assert_eq!(owners.len(), count);
    assert_eq!(speeds.len(), count);
    assert_eq!(state["__conn"], count);
    assert_eq!(state["__ip_count"], 1);
    assert_eq!(state["127.0.0.1"], count);
    leases
        .into_iter()
        .map(|(id, expiry)| {
            assert!(speeds.contains(&id));
            let owner = owners.remove(&id).unwrap();
            assert!(owner.ends_with("|127.0.0.1"));
            (id, (owner, expiry))
        })
        .collect()
}

fn advanced(before: &Leases, after: &Leases) -> bool {
    before.iter().all(|(id, (owner, expiry))| {
        let (current, next) = after.get(id).expect("live session identity changed");
        assert!(owner == current, "lease ownership changed");
        next > expiry
    })
}

async fn wait_empty(redis: &mut MultiplexedConnection, key: &str, deadline: Duration) {
    let keys = ["leases", "lease_ips", "state", "speeds"].map(|part| format!("{key}:{part}"));
    timeout(deadline, async {
        loop {
            let remaining: usize = redis.exists(&keys).await.unwrap();
            if remaining == 0 {
                break;
            }
            sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("Redis lease metadata did not clear");
}

fn transitions(events: &Events) -> Vec<&'static str> {
    events
        .lines
        .lock()
        .unwrap()
        .iter()
        .filter_map(|line| {
            let entry = serde_json::from_str::<Value>(line).ok()?;
            let fields = entry.get("fields")?;
            match (fields["event"].as_str()?, fields["reason"].as_str()?) {
                ("distributed_degraded", "redis_unavailable") => Some("redis_unavailable"),
                ("distributed_recovered", "redis_available") => Some("redis_available"),
                _ => None,
            }
        })
        .collect()
}

// The panel validates USER_ID. Keep every nonempty batch, including a zero
// sample for a live user, but do not mistake a data=[] heartbeat for a replay.
fn batches(panel: &Panel) -> Vec<Value> {
    panel
        .traffic()
        .into_iter()
        .filter_map(|body| {
            let rows = body["data"].as_array().unwrap();
            if rows.is_empty() {
                return None;
            }
            assert_eq!(rows.len(), 1);
            Some(json!({"u": rows[0]["u"], "d": rows[0]["d"]}))
        })
        .collect()
}

async fn wait_billed(fixture: &Fixture, process: &Process, expected: u64) {
    timeout(Duration::from_secs(15), async {
        while fixture.panel.totals() != (expected, expected) {
            sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("periodic traffic did not cover all echoes");
    process
        .wait_event("traffic_acknowledged", batches(&fixture.panel).len())
        .await;
}

pub async fn run(case: Case, binary: &Path, url: &str) -> Value {
    let port = url
        .strip_prefix("redis://127.0.0.1:")
        .and_then(|s| s.strip_suffix('/'))
        .and_then(|s| s.parse::<u16>().ok());
    assert!(
        port.is_some_and(|p| p != 0),
        "disposable loopback Redis required"
    );
    let mut redis = redis::Client::open(url)
        .unwrap()
        .get_multiplexed_async_connection()
        .await
        .unwrap();
    let transport = Transport::start(Some(url), Mode::Forward).await;
    let namespace = format!("runtime-recovery-{:032x}", rand::random::<u128>());
    let key = format!("soo:{{{namespace}:u:{USER_ID}}}");
    let mut fixture = Fixture::new_sustained(case, binary).await;
    fixture.enable_redis_in_namespace(transport.url.clone(), &namespace);
    let ttl = Duration::from_secs(fixture.config.distributed.as_ref().unwrap().lease_secs);
    let mut process = fixture.start().await;
    let mut peer = fixture.peer().await;
    let events = process.events.clone();
    let daemon_pid = process.child.id().unwrap();
    let client_pid = peer.child.id().unwrap();
    let mut target = Target {
        listener: TcpListener::bind("127.0.0.1:0").await.unwrap(),
        accepted: 0,
    };
    let mut original = Flow::open(peer.address, &mut target, 1).await;
    let initial = observe(&mut redis, &key, 1).await;
    assert!(transitions(&events).is_empty());

    transport.set_mode(Mode::Hold).await;
    process.wait_event("distributed_degraded", 1).await;
    assert_eq!(transitions(&events), ["redis_unavailable"]);
    original.exchange(2).await;
    let mut added = Flow::open(peer.address, &mut target, 3).await;
    wait_billed(&fixture, &process, 3 * PAYLOAD as u64).await;
    let outage_totals = fixture.panel.totals();
    // Metadata expires one TTL after the latest lease deadline. Stale keys
    // must not satisfy the recovery assertion.
    wait_empty(&mut redis, &key, ttl * 2 + Duration::from_secs(5)).await;
    transport.set_mode(Mode::Forward).await;
    process.wait_event("distributed_recovered", 1).await;
    let restored = observe(&mut redis, &key, 2).await;
    assert!(advanced(&initial, &restored));
    let renewed = timeout(ttl, async {
        loop {
            let next = observe(&mut redis, &key, 2).await;
            if advanced(&restored, &next) {
                break next;
            }
            sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("both restored sessions must renew");
    original.exchange(4).await;
    added.exchange(5).await;
    assert!(process.child.try_wait().unwrap().is_none());
    assert!(peer.child.try_wait().unwrap().is_none());
    assert_eq!(process.child.id(), Some(daemon_pid));
    assert_eq!(peer.child.id(), Some(client_pid));

    let expected = 5 * PAYLOAD as u64;
    wait_billed(&fixture, &process, expected).await;
    drop((original, added));
    wait_empty(&mut redis, &key, ttl).await;
    peer.stop().await;
    assert_eq!(target.accepted, 2);
    assert!(
        timeout(Duration::from_millis(150), target.listener.accept())
            .await
            .is_err(),
        "unexpected upstream redial"
    );
    process.stop().await;
    let events = transitions(&events);
    assert_eq!(events, ["redis_unavailable", "redis_available"]);
    fixture.assert_empty_journal();
    let totals = fixture.panel.totals();
    assert_eq!(totals, (expected, expected));
    let reports = batches(&fixture.panel);
    let restarted = fixture.start().await;
    restarted.stop().await;
    fixture.assert_empty_journal();
    assert_eq!(
        batches(&fixture.panel),
        reports,
        "traffic replayed on restart"
    );
    transport.finish().await;
    json!({
        "protocol": case.name(), "tcp": true, "daemon_pid": daemon_pid, "mihomo_pid": client_pid,
        "target_accepts": target.accepted, "transitions": events, "original_lease_restored": true,
        "initial_leases": initial.len(), "restored_leases": restored.len(),
        "renewed_leases": renewed.len(), "released": true, "payload_bytes_per_echo": PAYLOAD,
        "outage_cumulative_upload": outage_totals.0, "outage_cumulative_download": outage_totals.1,
        "upload_bytes": totals.0, "download_bytes": totals.1, "nonempty_posts": reports,
        "journal_empty": true, "restart_replayed_traffic": false
    })
}
