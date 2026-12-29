//! Fail-closed limits shared by explicitly configured soo instances.
//!
//! Every lease has an independent cancellation token. Admission and bandwidth
//! permissions are never retried after an ambiguous Redis error; abandoned
//! admissions converge through their TTL. Callers count successful plaintext
//! transfers separately from these bandwidth permissions.
//!
//! Deploy a dedicated Redis instance with `maxmemory-policy noeviction`.
//! Lease metadata loss is a service fault, never permission to drop limits.
use redis::{Client, RedisError, Script, aio::MultiplexedConnection};
use std::{
    net::IpAddr,
    sync::{
        Arc, LazyLock,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::time::{MissedTickBehavior, interval, sleep, timeout};
use tokio_util::sync::CancellationToken;

fn script(body: &str) -> Script {
    Script::new(&[include_str!("common.lua"), body].concat())
}
static ACQUIRE: LazyLock<Script> = LazyLock::new(|| script(include_str!("acquire.lua")));
static RELEASE: LazyLock<Script> = LazyLock::new(|| script(include_str!("release.lua")));
static RENEW: LazyLock<Script> = LazyLock::new(|| script(include_str!("renew.lua")));
static RATE: LazyLock<Script> = LazyLock::new(|| script(include_str!("rate.lua")));
const MAX_CHUNK: usize = 65_536;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum LimitError {
    #[error("distributed_unavailable")]
    Unavailable,
    #[error("distributed_ip_limit")]
    IpLimit,
    #[error("distributed_connection_limit")]
    ConnectionLimit,
    #[error("distributed_lease_expired")]
    Expired,
    #[error("distributed_invalid")]
    Invalid,
    #[error("distributed_cancelled")]
    Cancelled,
}
impl From<RedisError> for LimitError {
    fn from(_: RedisError) -> Self {
        Self::Unavailable
    }
}

#[derive(Clone)]
pub struct Coordinator {
    client: Client,
    namespace: Arc<str>,
    instance: Arc<str>,
    ttl: Duration,
    timeout: Duration,
}

impl Coordinator {
    /// The caller obtains `url` from its configured environment variable.
    /// Errors deliberately never include the address or credentials.
    pub fn new(
        url: &str,
        namespace: impl Into<String>,
        ttl: Duration,
        request_timeout: Duration,
    ) -> Result<Self, LimitError> {
        let namespace = namespace.into();
        if !(url.starts_with("redis://") || url.starts_with("rediss://"))
            || namespace.is_empty()
            || namespace.len() > 96
            || !namespace
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_-.:".contains(&b))
            || ttl < Duration::from_secs(2)
            || ttl > Duration::from_secs(3600)
            || request_timeout < Duration::from_millis(1)
            || request_timeout > ttl / 3
        {
            return Err(LimitError::Invalid);
        }
        let client = Client::open(url).map_err(|_| LimitError::Invalid)?;
        if matches!(
            client.get_connection_info().addr(),
            redis::ConnectionAddr::TcpTls { insecure: true, .. }
        ) {
            return Err(LimitError::Invalid);
        }
        Ok(Self {
            client,
            namespace: namespace.into(),
            instance: format!("{:032x}", rand::random::<u128>()).into(),
            ttl,
            timeout: request_timeout,
        })
    }

    fn keys(&self, user: u64) -> [String; 5] {
        // One user occupies one Redis cluster slot; node identity is absent.
        let base = format!("soo:{{{}:u:{}}}", self.namespace, user);
        [
            format!("{base}:leases"),
            format!("{base}:lease_ips"),
            format!("{base}:state"),
            format!("{base}:rate"),
            format!("{base}:speeds"),
        ]
    }

    pub async fn acquire(
        &self,
        user: u64,
        source: IpAddr,
        max_ips: u32,
        max_connections: u32,
        speed_mbps: f64,
    ) -> Result<DistributedLease, LimitError> {
        if user == 0 || !speed_mbps.is_finite() || !(0.0..=1_000_000.0).contains(&speed_mbps) {
            return Err(LimitError::Invalid);
        }
        // redis-rs has its own response deadline; keep it aligned with the
        // configured outer deadline instead of retaining its 500 ms default.
        let settings = redis::AsyncConnectionConfig::new()
            .set_connection_timeout(Some(self.timeout))
            .set_response_timeout(Some(self.timeout));
        let mut connection = timeout(
            self.timeout,
            self.client
                .get_multiplexed_async_connection_with_config(&settings),
        )
        .await
        .map_err(|_| LimitError::Unavailable)??;
        let keys = self.keys(user);
        let session = format!("{}:{:032x}", self.instance, rand::random::<u128>());
        let owner = format!("{:032x}", rand::random::<u128>());
        let source = source.to_string();
        let result: i64 = timeout(
            self.timeout,
            ACQUIRE
                .key(&keys[0])
                .key(&keys[1])
                .key(&keys[2])
                .key(&keys[3])
                .key(&keys[4])
                .arg(self.ttl.as_millis() as u64)
                .arg(max_ips)
                .arg(max_connections)
                .arg(&source)
                .arg(&session)
                .arg(&owner)
                .arg(speed_mbps * 1_000_000.0 / 8.0)
                .invoke_async(&mut connection),
        )
        .await
        .map_err(|_| LimitError::Unavailable)??;
        match result {
            1 => {}
            2 => return Err(LimitError::IpLimit),
            3 => return Err(LimitError::ConnectionLimit),
            _ => return Err(LimitError::Unavailable),
        }
        let state = Arc::new(LeaseState {
            coordinator: self.clone(),
            connection,
            session,
            owner,
            source,
            keys,
            cancelled: CancellationToken::new(),
            faulted: AtomicBool::new(false),
        });
        let heartbeat = state.clone();
        tokio::spawn(async move {
            heartbeat.heartbeat().await;
        });
        Ok(DistributedLease { state })
    }
}

struct LeaseState {
    coordinator: Coordinator,
    connection: MultiplexedConnection,
    session: String,
    owner: String,
    source: String,
    keys: [String; 5],
    cancelled: CancellationToken,
    faulted: AtomicBool,
}

impl LeaseState {
    fn cancellation_error(&self) -> LimitError {
        if self.faulted.load(Ordering::Acquire) {
            LimitError::Unavailable
        } else {
            LimitError::Cancelled
        }
    }

    fn fail(&self) {
        self.faulted.store(true, Ordering::Release);
        self.cancelled.cancel();
    }

    async fn renew(&self) -> Result<(), LimitError> {
        let mut connection = self.connection.clone();
        let value: i64 = timeout(
            self.coordinator.timeout,
            RENEW
                .key(&self.keys[0])
                .key(&self.keys[1])
                .key(&self.keys[2])
                .key(&self.keys[3])
                .key(&self.keys[4])
                .arg(self.coordinator.ttl.as_millis() as u64)
                .arg(&self.session)
                .arg(&self.owner)
                .arg(&self.source)
                .invoke_async(&mut connection),
        )
        .await
        .map_err(|_| LimitError::Unavailable)??;
        if value == -2 {
            Err(LimitError::Unavailable)
        } else if value == 1 {
            Ok(())
        } else {
            Err(LimitError::Expired)
        }
    }

    async fn release(&self) -> Result<(), LimitError> {
        let mut connection = self.connection.clone();
        let value: i64 = timeout(
            self.coordinator.timeout,
            RELEASE
                .key(&self.keys[0])
                .key(&self.keys[1])
                .key(&self.keys[2])
                .key(&self.keys[3])
                .key(&self.keys[4])
                .arg(&self.session)
                .arg(&self.owner)
                .arg(&self.source)
                .invoke_async(&mut connection),
        )
        .await
        .map_err(|_| LimitError::Unavailable)??;
        if value < 0 {
            Err(LimitError::Unavailable)
        } else {
            Ok(())
        }
    }

    async fn heartbeat(self: Arc<Self>) {
        let mut timer = interval(self.coordinator.ttl / 3);
        timer.set_missed_tick_behavior(MissedTickBehavior::Delay);
        timer.tick().await;
        loop {
            tokio::select! {
                biased;
                _ = self.cancelled.cancelled() => break,
                _ = timer.tick() => {
                    if self.renew().await.is_err() { self.fail(); break; }
                }
            }
        }
        // Explicit close also releases. The ownership check makes this safe.
        let _ = self.release().await;
    }

    async fn permit(&self, bytes: usize) -> Result<(i64, usize), LimitError> {
        let mut connection = self.connection.clone();
        let (wait, granted): (i64, usize) = timeout(
            self.coordinator.timeout,
            RATE.key(&self.keys[0])
                .key(&self.keys[1])
                .key(&self.keys[2])
                .key(&self.keys[3])
                .key(&self.keys[4])
                .arg(&self.session)
                .arg(&self.owner)
                .arg(&self.source)
                .arg(bytes)
                .invoke_async(&mut connection),
        )
        .await
        .map_err(|_| LimitError::Unavailable)??;
        if wait == -2 {
            Err(LimitError::Unavailable)
        } else if wait < 0 {
            Err(LimitError::Expired)
        } else if granted > bytes || (wait == 0 && granted == 0) || (wait > 0 && granted != 0) {
            Err(LimitError::Unavailable)
        } else {
            Ok((wait, granted))
        }
    }
}

pub struct DistributedLease {
    state: Arc<LeaseState>,
}

// A cancelled future may have consumed tokens before its reply was discarded.
// Invalidate this lease rather than allowing the caller to repeat that request.
struct WaitGuard<'a> {
    state: &'a LeaseState,
    completed: bool,
}

impl Drop for WaitGuard<'_> {
    fn drop(&mut self) {
        if !self.completed {
            self.state.cancelled.cancel();
        }
    }
}

impl DistributedLease {
    pub fn cancel_token(&self) -> CancellationToken {
        self.state.cancelled.clone()
    }

    /// One shared token bucket accounts for both directions and all nodes.
    /// Requests are split into at most 250 ms of credit, never future debt.
    /// After this returns, the caller still owns actual-transfer accounting.
    pub async fn wait(&self, bytes: usize) -> Result<(), LimitError> {
        if self.state.cancelled.is_cancelled() {
            return Err(self.state.cancellation_error());
        }
        if bytes == 0 {
            return Ok(());
        }
        let mut guard = WaitGuard {
            state: &self.state,
            completed: false,
        };
        let mut remaining = bytes;
        while remaining > 0 {
            let chunk = remaining.min(MAX_CHUNK);
            let result = tokio::select! {
                biased;
                _ = self.state.cancelled.cancelled() => return Err(self.state.cancellation_error()),
                result = self.state.permit(chunk) => result,
            };
            let (delay, granted) = match result {
                Ok(permission) => permission,
                Err(error) => {
                    self.state.fail();
                    return Err(error);
                }
            };
            if delay == 0 {
                remaining -= granted;
                continue;
            }
            tokio::select! {
                biased;
                _ = self.state.cancelled.cancelled() => return Err(self.state.cancellation_error()),
                _ = sleep(Duration::from_millis(delay as u64)) => {},
            }
        }
        guard.completed = true;
        Ok(())
    }

    pub async fn close(&self) -> Result<(), LimitError> {
        self.state.cancelled.cancel();
        self.state.release().await
    }
}

impl Drop for DistributedLease {
    fn drop(&mut self) {
        self.state.cancelled.cancel();
    }
}
