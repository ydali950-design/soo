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
        let dest = target.listener.local_addr().unwrap();
        let (mut client, _) = timeout(Duration::from_secs(15), socks(mixed, 1, dest))
            .await
            .unwrap_or_else(|_| panic!("SOCKS deadline for exchange {tag}"));
        let mut backend = None;
        // Mihomo can defer the upstream handshake until it sees application data.
        let accept = async {
            let (socket, _) = target.listener.accept().await.unwrap();
            target.accepted += 1;
            backend.insert(socket)
        };
        Self::echo(&mut client, accept, tag).await;
        Self {
            client,
            backend: backend.unwrap(),
        }
    }

    async fn echo<'a>(
        client: &mut TcpStream,
        backend: impl Future<Output = &'a mut TcpStream>,
        tag: u8,
    ) {
        let bytes: Vec<_> = (0..PAYLOAD).map(|i| (i % 251) as u8 + tag).collect();
        let (mut rx, mut tx) = client.split();
        let (mut uploaded, mut connected) = (false, false);
        let (mut received, mut echoed, mut downloaded) = (0, 0, 0);
        // One application write. Verify and echo each available prefix without
        // waiting for a whole message before either side can make progress.
        timeout(Duration::from_secs(30), async {
            let send = async {
                tx.write_all(&bytes).await.unwrap();
                uploaded = true;
            };
            let relay = async {
                let stream = backend.await;
                connected = true;
                let mut buf = vec![0; PAYLOAD];
                while received < PAYLOAD {
                    let n = stream.read(&mut buf[received..]).await.unwrap();
                    assert_ne!(n, 0, "target EOF on exchange {tag} at {received}");
                    received += n;
                    assert!(
                        buf[echoed..received] == bytes[echoed..received],
                        "target payload mismatch on exchange {tag}"
                    );
                    stream.write_all(&buf[echoed..received]).await.unwrap();
                    echoed = received;
                }
            };
            let receive = async {
                let mut reply = vec![0; PAYLOAD];
                while downloaded < PAYLOAD {
                    let n = rx.read(&mut reply[downloaded..]).await.unwrap();
                    assert_ne!(n, 0, "client EOF on exchange {tag} at {downloaded}");
                    downloaded += n;
                }
                assert!(reply == bytes, "client payload mismatch on exchange {tag}");
            };
            tokio::join!(send, relay, receive);
        })
        .await
        .unwrap_or_else(|_| {
            panic!(
                "exchange {tag} deadline: upload_complete={uploaded} target_connected={connected} \
                 target_received={received} target_echoed={echoed} client_received={downloaded}"
            )
        });
    }

    async fn exchange(&mut self, tag: u8) {
        Self::echo(&mut self.client, std::future::ready(&mut self.backend), tag).await;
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

fn journal_identity(fixture: &Fixture) -> Value {
    let file = std::fs::metadata(&fixture.config.state.database).unwrap();
    assert!(file.is_file());
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        json!({"dev": file.dev(), "ino": file.ino()})
    }
    #[cfg(not(unix))]
    Value::Null
}

async fn observe_restart(fixture: &Fixture, process: &mut Process) -> Value {
    // Start the window after "listening". Only periodic report_once(true)
    // emits data=[]; startup recovery and shutdown both use false.
    let baseline = fixture.panel.traffic().len();
    let started = Instant::now();
    let pid = process.child.id().unwrap();
    let period = Duration::from_secs(fixture.config.panel.report_secs);
    let grace = Duration::from_secs(fixture.config.panel.request_timeout_secs);
    let heartbeats = timeout(period + grace, async {
        loop {
            assert!(
                process.child.try_wait().unwrap().is_none(),
                "restarted daemon exited"
            );
            assert_eq!(process.child.id(), Some(pid));
            let requests = fixture.panel.traffic();
            let new = &requests[baseline..];
            assert!(
                new.iter()
                    .all(|body| body["data"].as_array().unwrap().is_empty()),
                "unexpected user records on idle restart"
            );
            if started.elapsed() >= period && !new.is_empty() {
                break new.len();
            }
            sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("missing periodic empty traffic heartbeat after restart");
    json!({
        "daemon_pid": pid, "report_secs": period.as_secs(),
        "observed_ms": started.elapsed().as_millis(), "empty_heartbeats": heartbeats,
        "journal_identity": journal_identity(fixture)
    })
}

pub async fn run(case: Case, binary: &Path, url: &str, stage: &mut &'static str) -> Value {
    let started = Instant::now();
    let mut enter = |name: &'static str| {
        *stage = name;
        eprintln!(
            "redis_recovery_stage protocol={} elapsed_ms={} operation={name}",
            case.name(),
            started.elapsed().as_millis()
        );
    };
    enter("connect_observer");
    let port = url
        .strip_prefix("redis://127.0.0.1:")
        .and_then(|s| s.strip_suffix('/'))
        .and_then(|s| s.parse::<u16>().ok());
    assert!(
        port.is_some_and(|p| p != 0),
        "disposable loopback Redis required"
    );
    let settings = redis::AsyncConnectionConfig::new()
        .set_connection_timeout(Some(Duration::from_secs(10)))
        .set_response_timeout(Some(Duration::from_secs(10)));
    let mut redis = redis::Client::open(url)
        .unwrap()
        .get_multiplexed_async_connection_with_config(&settings)
        .await
        .unwrap();
    enter("start_transport");
    let transport = Transport::start(Some(url), Mode::Forward).await;
    let namespace = format!("runtime-recovery-{:032x}", rand::random::<u128>());
    let key = format!("soo:{{{namespace}:u:{USER_ID}}}");
    enter("create_fixture");
    let mut fixture = Fixture::new_sustained(case, binary).await;
    fixture.enable_redis_in_namespace(transport.url.clone(), &namespace);
    let ttl = Duration::from_secs(fixture.config.distributed.as_ref().unwrap().lease_secs);
    enter("start_daemon");
    let mut process = fixture.start().await;
    enter("start_mihomo");
    let mut peer = fixture.peer().await;
    let events = process.events.clone();
    let daemon_pid = process.child.id().unwrap();
    let client_pid = peer.child.id().unwrap();
    enter("bind_target");
    let mut target = Target {
        listener: TcpListener::bind("127.0.0.1:0").await.unwrap(),
        accepted: 0,
    };
    enter("healthy_open_and_echo_1");
    let mut original = Flow::open(peer.address, &mut target, 1).await;
    enter("observe_initial_lease");
    let initial = observe(&mut redis, &key, 1).await;
    assert!(transitions(&events).is_empty());

    enter("hold_transport");
    transport.set_mode(Mode::Hold).await;
    enter("wait_degraded");
    process.wait_event("distributed_degraded", 1).await;
    assert_eq!(transitions(&events), ["redis_unavailable"]);
    enter("degraded_original_echo_2");
    original.exchange(2).await;
    enter("degraded_open_and_echo_3");
    let mut added = Flow::open(peer.address, &mut target, 3).await;
    enter("wait_degraded_billing");
    wait_billed(&fixture, &process, 3 * PAYLOAD as u64).await;
    let outage_totals = fixture.panel.totals();
    // Metadata expires one TTL after the latest lease deadline. Stale keys
    // must not satisfy the recovery assertion.
    enter("wait_stale_lease_expiry");
    wait_empty(&mut redis, &key, ttl * 2 + Duration::from_secs(5)).await;
    enter("resume_transport");
    transport.set_mode(Mode::Forward).await;
    enter("wait_recovered");
    process.wait_event("distributed_recovered", 1).await;
    enter("observe_restored_leases");
    let restored = observe(&mut redis, &key, 2).await;
    assert!(advanced(&initial, &restored));
    enter("wait_both_renewals");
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
    enter("recovered_original_echo_4");
    original.exchange(4).await;
    enter("recovered_added_echo_5");
    added.exchange(5).await;
    assert!(process.child.try_wait().unwrap().is_none());
    assert!(peer.child.try_wait().unwrap().is_none());
    assert_eq!(process.child.id(), Some(daemon_pid));
    assert_eq!(peer.child.id(), Some(client_pid));

    let expected = 5 * PAYLOAD as u64;
    enter("wait_final_billing");
    wait_billed(&fixture, &process, expected).await;
    drop((original, added));
    enter("wait_lease_release");
    wait_empty(&mut redis, &key, ttl).await;
    enter("stop_mihomo");
    peer.stop().await;
    enter("check_no_redial");
    assert_eq!(target.accepted, 2);
    assert!(
        timeout(Duration::from_millis(150), target.listener.accept())
            .await
            .is_err(),
        "unexpected upstream redial"
    );
    enter("stop_daemon");
    let journal = journal_identity(&fixture);
    process.stop().await;
    let events = transitions(&events);
    assert_eq!(events, ["redis_unavailable", "redis_available"]);
    assert_eq!(journal_identity(&fixture), journal);
    fixture.assert_empty_journal();
    let totals = fixture.panel.totals();
    assert_eq!(totals, (expected, expected));
    let reports = batches(&fixture.panel);
    enter("restart_daemon");
    let mut restarted = fixture.start().await;
    enter("wait_restart_heartbeat");
    let observation = observe_restart(&fixture, &mut restarted).await;
    assert_eq!(observation["journal_identity"], journal);
    enter("stop_restarted_daemon");
    restarted.stop().await;
    enter("check_restart_after_stop");
    assert_eq!(journal_identity(&fixture), journal);
    fixture.assert_empty_journal();
    assert_eq!(fixture.panel.totals(), totals);
    assert_eq!(
        batches(&fixture.panel),
        reports,
        "traffic replayed on restart"
    );
    enter("finish_transport");
    transport.finish().await;
    json!({
        "protocol": case.name(), "tcp": true, "daemon_pid": daemon_pid, "mihomo_pid": client_pid,
        "target_accepts": target.accepted, "transitions": events, "original_lease_restored": true,
        "initial_leases": initial.len(), "restored_leases": restored.len(),
        "renewed_leases": renewed.len(), "released": true, "payload_bytes_per_echo": PAYLOAD,
        "outage_cumulative_upload": outage_totals.0, "outage_cumulative_download": outage_totals.1,
        "upload_bytes": totals.0, "download_bytes": totals.1, "nonempty_posts": reports,
        "journal_identity": journal, "journal_empty": true,
        "restart_replayed_traffic": false, "restart_observation": observation
    })
}
