//! Optional cross-node coordination with local fallback during Redis faults.
//!
//! The relay must always enforce its persistent local user/node limits before
//! `wait`. Redis failure never cancels a proxy session; recovered registrations
//! use the original session identity and do not replay unconfirmed bandwidth.
//! Use a dedicated Redis instance with `maxmemory-policy noeviction`.
mod worker;

use redis::{Client, RedisError, Script, aio::MultiplexedConnection};
use std::{
    collections::{HashMap, HashSet},
    net::IpAddr,
    sync::{
        Arc, LazyLock, Mutex, OnceLock, Weak,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::{
    sync::{Notify, mpsc, oneshot},
    time::{Instant, sleep, sleep_until, timeout},
};
use tokio_util::sync::CancellationToken;

fn script(body: &str) -> Script {
    Script::new(&[include_str!("common.lua"), body].concat())
}
static ACQUIRE: LazyLock<Script> = LazyLock::new(|| script(include_str!("acquire.lua")));
static RELEASE: LazyLock<Script> = LazyLock::new(|| script(include_str!("release.lua")));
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

#[derive(Clone, Copy)]
enum Fault {
    Transport,
    Metadata,
}
impl From<RedisError> for Fault {
    fn from(_: RedisError) -> Self {
        Self::Transport
    }
}

#[derive(Clone)]
struct Remote {
    connection: MultiplexedConnection,
    epoch: u64,
    interrupted: CancellationToken,
}

#[derive(Default)]
struct View {
    remote: Option<Remote>,
    offline: bool,
    admission_degraded: bool,
    blocked_users: HashSet<u64>,
    revision: u64,
}

struct Core {
    client: Client,
    namespace: String,
    key_prefix: &'static str,
    instance: String,
    ttl: Duration,
    timeout: Duration,
    view: Mutex<View>,
    epoch: AtomicU64,
    sender: OnceLock<mpsc::Sender<worker::Command>>,
    live: Mutex<HashMap<String, Weak<LeaseState>>>,
    wake: Arc<Notify>,
}

impl Core {
    fn keys(&self, user: u64) -> [String; 5] {
        let base = format!("{}:{{{}:u:{}}}", self.key_prefix, self.namespace, user);
        [
            format!("{base}:leases"),
            format!("{base}:lease_ips"),
            format!("{base}:state"),
            format!("{base}:rate"),
            format!("{base}:speeds"),
        ]
    }

    fn sender(self: &Arc<Self>) -> &mpsc::Sender<worker::Command> {
        self.sender.get_or_init(|| {
            let (sender, receiver) = mpsc::channel(512);
            tokio::spawn(worker::run(Arc::downgrade(self), receiver));
            sender
        })
    }

    fn remote(&self, user: u64) -> Option<Remote> {
        let view = self.view.lock().unwrap();
        if view.offline || view.blocked_users.contains(&user) {
            None
        } else {
            view.remote
                .clone()
                .filter(|remote| !remote.interrupted.is_cancelled())
        }
    }

    fn admission_fault(&self, reason: &'static str) {
        let mut view = self.view.lock().unwrap();
        if !view.admission_degraded {
            view.admission_degraded = true;
            tracing::warn!(event = "distributed_degraded", reason);
        }
        drop(view);
        self.wake.notify_one();
    }

    fn admission_recovered(&self, epoch: u64) {
        let mut view = self.view.lock().unwrap();
        if view.admission_degraded
            && !view.offline
            && self
                .live
                .lock()
                .unwrap()
                .values()
                .filter_map(Weak::upgrade)
                .all(|state| {
                    state.cancelled.is_cancelled()
                        || !state.admitted.load(Ordering::Acquire)
                        || state.registered_epoch.load(Ordering::Acquire) == epoch
                })
        {
            view.admission_degraded = false;
            tracing::info!(
                event = "distributed_recovered",
                reason = "admission_backlog"
            );
        }
    }

    fn fault(&self, remote: &Remote, user: u64, fault: Fault) {
        let mut view = self.view.lock().unwrap();
        if view
            .remote
            .as_ref()
            .is_none_or(|current| current.epoch != remote.epoch)
        {
            return;
        }
        match fault {
            Fault::Transport => {
                if !view.offline {
                    tracing::warn!(event = "distributed_degraded", reason = "redis_unavailable");
                }
                view.offline = true;
                if let Some(current) = view.remote.take() {
                    current.interrupted.cancel();
                }
            }
            Fault::Metadata => {
                if !self
                    .live
                    .lock()
                    .unwrap()
                    .values()
                    .filter_map(Weak::upgrade)
                    .any(|state| state.user == user && !state.cancelled.is_cancelled())
                {
                    return;
                }
                if view.blocked_users.insert(user) {
                    tracing::warn!(event = "distributed_degraded", reason = "lease_metadata");
                }
            }
        }
        view.revision = view.revision.wrapping_add(1);
        drop(view);
        self.wake.notify_one();
    }
}

#[derive(Clone)]
pub struct Coordinator {
    core: Arc<Core>,
}

impl Coordinator {
    pub fn new(
        url: &str,
        namespace: impl Into<String>,
        ttl: Duration,
        request_timeout: Duration,
    ) -> Result<Self, LimitError> {
        Self::with_key_prefix(url, namespace, ttl, request_timeout, "soo")
    }

    /// Independent TCP ingress ownership, without altering the existing
    /// total-session/IP/rate keyspace or its lease metadata.
    pub fn new_tcp(
        url: &str,
        namespace: impl Into<String>,
        ttl: Duration,
        request_timeout: Duration,
    ) -> Result<Self, LimitError> {
        Self::with_key_prefix(url, namespace, ttl, request_timeout, "soo:tcp")
    }

    fn with_key_prefix(
        url: &str,
        namespace: impl Into<String>,
        ttl: Duration,
        request_timeout: Duration,
        key_prefix: &'static str,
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
            core: Arc::new(Core {
                client,
                namespace,
                key_prefix,
                instance: format!("{:032x}", rand::random::<u128>()),
                ttl,
                timeout: request_timeout,
                view: Mutex::new(View::default()),
                epoch: AtomicU64::new(0),
                sender: OnceLock::new(),
                live: Mutex::new(HashMap::new()),
                wake: Arc::new(Notify::new()),
            }),
        })
    }

    pub fn is_degraded(&self) -> bool {
        let view = self.core.view.lock().unwrap();
        view.offline || view.admission_degraded || !view.blocked_users.is_empty()
    }

    pub async fn acquire(
        &self,
        user: u64,
        source: IpAddr,
        max_ips: u32,
        max_connections: u32,
        speed_mbps: f64,
    ) -> Result<DistributedLease, LimitError> {
        self.acquire_with_ip_tracking(user, source, max_ips, max_connections, speed_mbps, true)
            .await
    }

    /// Disabling shared IP tracking does not consume another node's IP quota.
    /// Connection and rate ownership still use this same lease lifecycle.
    pub async fn acquire_with_ip_tracking(
        &self,
        user: u64,
        source: IpAddr,
        max_ips: u32,
        max_connections: u32,
        speed_mbps: f64,
        count_ip: bool,
    ) -> Result<DistributedLease, LimitError> {
        if user == 0 || !speed_mbps.is_finite() || !(0.0..=1_000_000.0).contains(&speed_mbps) {
            return Err(LimitError::Invalid);
        }
        // Identity exists before any request, including ambiguous admissions.
        let state = Arc::new(LeaseState {
            core: self.core.clone(),
            user,
            // Must match the reserved non-IP marker in common.lua.
            source: if count_ip {
                source.to_string()
            } else {
                "__untracked_ip".into()
            },
            max_ips: if count_ip { max_ips } else { 0 },
            max_connections,
            speed: speed_mbps * 1_000_000.0 / 8.0,
            session: format!("{}:{:032x}", self.core.instance, rand::random::<u128>()),
            owner: format!("{:032x}", rand::random::<u128>()),
            keys: self.core.keys(user),
            cancelled: CancellationToken::new(),
            registered_epoch: AtomicU64::new(0),
            admitted: AtomicBool::new(false),
        });
        self.core
            .live
            .lock()
            .unwrap()
            .insert(state.session.clone(), Arc::downgrade(&state));
        let lease = DistributedLease {
            state: state.clone(),
        };
        let sender = self.core.sender();
        let (reply, mut response) = oneshot::channel();
        let deadline = Instant::now() + self.core.timeout;
        let pending = {
            let view = self.core.view.lock().unwrap();
            let local = view.offline || view.blocked_users.contains(&user);
            state.admitted.store(local, Ordering::Release);
            let queued = sender.try_send(worker::Command::Acquire {
                state: state.clone(),
                reply: Some(reply),
                deadline,
            });
            if local {
                self.core.wake.notify_one();
                return Ok(lease);
            }
            queued.err().map(|error| error.into_inner())
        };
        if let Some(command) = pending {
            // A healthy queue burst is not a Redis failure. Wait for capacity
            // within this request's original budget without holding any lock.
            match timeout(
                deadline.saturating_duration_since(Instant::now()),
                sender.reserve(),
            )
            .await
            {
                Ok(Ok(permit)) => permit.send(command),
                _ => {
                    state.admitted.store(true, Ordering::Release);
                    self.core.admission_fault("queue_capacity");
                    return Ok(lease);
                }
            }
        }
        // The worker shares one connection/probe, and bounds connect + script
        // with one deadline. Queued requests degrade together after a fault.
        tokio::select! {
            biased;
            result = &mut response => match result {
                Ok(Ok(())) => Ok(lease),
                Err(_) => { state.admitted.store(true, Ordering::Release); self.core.admission_fault("admission_deadline"); Ok(lease) },
                Ok(Err(error)) => Err(error),
            },
            _ = sleep_until(deadline) => {
                // Only this admission timed out. A later connection epoch must
                // not be cancelled by an older queued request's deadline.
                state.admitted.store(true, Ordering::Release);
                self.core.admission_fault("admission_deadline");
                Ok(lease)
            }
        }
    }
}

struct LeaseState {
    core: Arc<Core>,
    user: u64,
    source: String,
    max_ips: u32,
    max_connections: u32,
    speed: f64,
    session: String,
    owner: String,
    keys: [String; 5],
    cancelled: CancellationToken,
    registered_epoch: AtomicU64,
    admitted: AtomicBool,
}

impl LeaseState {
    fn remote(&self) -> Option<Remote> {
        self.core
            .remote(self.user)
            .filter(|remote| self.registered_epoch.load(Ordering::Acquire) == remote.epoch)
    }

    async fn permit(&self, remote: &Remote, bytes: usize) -> Result<(i64, usize), Fault> {
        let mut connection = remote.connection.clone();
        let (wait, granted): (i64, usize) = timeout(
            self.core.timeout,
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
        .map_err(|_| Fault::Transport)??;
        if wait < 0 {
            return Err(Fault::Metadata);
        }
        if wait > 1000
            || granted > bytes
            || (wait == 0 && granted == 0)
            || (wait > 0 && granted != 0)
        {
            return Err(Fault::Transport);
        }
        Ok((wait, granted))
    }

    fn request_close(self: &Arc<Self>, reply: Option<oneshot::Sender<()>>) {
        self.cancelled.cancel();
        let last_for_user = {
            let mut live = self.core.live.lock().unwrap();
            live.remove(&self.session);
            !live
                .values()
                .filter_map(Weak::upgrade)
                .any(|state| state.user == self.user && !state.cancelled.is_cancelled())
        };
        if last_for_user {
            self.core
                .view
                .lock()
                .unwrap()
                .blocked_users
                .remove(&self.user);
        }
        if let Some(sender) = self.core.sender.get() {
            // A full queue may leave an unconfirmed release until TTL, but the
            // weak live inventory can no longer renew or restore this session.
            let _ = sender.try_send(worker::Command::Close {
                state: self.clone(),
                reply,
            });
        }
    }
}

pub struct DistributedLease {
    state: Arc<LeaseState>,
}

// An externally abandoned wait must not retry an unknown consume. This only
// downgrades coordination; explicit session cancellation is a separate token.
struct WaitGuard<'a> {
    state: &'a LeaseState,
    epoch: u64,
    completed: bool,
}
impl Drop for WaitGuard<'_> {
    fn drop(&mut self) {
        if !self.completed {
            let _ = self.state.registered_epoch.compare_exchange(
                self.epoch,
                0,
                Ordering::AcqRel,
                Ordering::Acquire,
            );
            self.state.core.wake.notify_one();
        }
    }
}

impl DistributedLease {
    pub fn cancel_token(&self) -> CancellationToken {
        self.state.cancelled.clone()
    }

    pub fn is_degraded(&self) -> bool {
        self.state.remote().is_none()
    }

    /// Local user and node limiters remain active in the caller in all states.
    pub async fn wait(&self, bytes: usize) -> Result<(), LimitError> {
        if self.state.cancelled.is_cancelled() {
            return Err(LimitError::Cancelled);
        }
        if bytes == 0 {
            return Ok(());
        }
        let Some(remote) = self.state.remote() else {
            return Ok(());
        };
        let mut guard = WaitGuard {
            state: &self.state,
            epoch: remote.epoch,
            completed: false,
        };
        let mut remaining = bytes;
        while remaining > 0 {
            if self.state.remote().is_none() {
                guard.completed = true;
                return Ok(());
            }
            let result = tokio::select! {
                biased;
                _ = self.state.cancelled.cancelled() => { guard.completed = true; return Err(LimitError::Cancelled); },
                _ = remote.interrupted.cancelled() => { guard.completed = true; return Ok(()); },
                result = self.state.permit(&remote, remaining.min(MAX_CHUNK)) => result,
            };
            let (delay, granted) = match result {
                Ok(permission) => permission,
                Err(fault) => {
                    self.state.core.fault(&remote, self.state.user, fault);
                    guard.completed = true;
                    return Ok(());
                }
            };
            if delay == 0 {
                remaining -= granted;
                continue;
            }
            tokio::select! {
                biased;
                _ = self.state.cancelled.cancelled() => { guard.completed = true; return Err(LimitError::Cancelled); },
                _ = remote.interrupted.cancelled() => { guard.completed = true; return Ok(()); },
                _ = sleep(Duration::from_millis(delay as u64)) => {},
            }
        }
        guard.completed = true;
        Ok(())
    }

    pub async fn close(&self) -> Result<(), LimitError> {
        let (reply, response) = oneshot::channel();
        self.state.request_close(Some(reply));
        // Cleanup is serialized behind any registration, but a broken Redis
        // cannot hold proxy shutdown. Expiry covers unconfirmed releases.
        let _ = timeout(self.state.core.timeout, response).await;
        Ok(())
    }
}

impl Drop for DistributedLease {
    fn drop(&mut self) {
        self.state.request_close(None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tcp_keyspace_is_not_a_namespace_alias_and_starts_no_worker() {
        let url = "redis://127.0.0.1:1/";
        let ttl = Duration::from_secs(3);
        let deadline = Duration::from_millis(20);
        let ordinary = Coordinator::new(url, "panel", ttl, deadline).unwrap();
        let alias = Coordinator::new(url, "tcp:panel", ttl, deadline).unwrap();
        let tcp = Coordinator::new_tcp(url, "panel", ttl, deadline).unwrap();
        let suffixes = ["leases", "lease_ips", "state", "rate", "speeds"];
        assert_eq!(
            ordinary.core.keys(7),
            suffixes.map(|key| format!("soo:{{panel:u:7}}:{key}"))
        );
        assert_eq!(
            tcp.core.keys(7),
            suffixes.map(|key| format!("soo:tcp:{{panel:u:7}}:{key}"))
        );
        let unique: HashSet<_> = [ordinary.core.keys(7), alias.core.keys(7), tcp.core.keys(7)]
            .into_iter()
            .flatten()
            .collect();
        assert_eq!(unique.len(), 15);
        assert!(tcp.core.sender.get().is_none());
        assert!(tcp.core.live.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn bounded_control_queue_does_not_retain_closed_sessions() {
        let node = Coordinator::new(
            "redis://127.0.0.1:1/",
            "bounded",
            Duration::from_secs(3),
            Duration::from_millis(20),
        )
        .unwrap();
        node.core.view.lock().unwrap().offline = true;
        let mut leases = Vec::new();
        for _ in 0..2000 {
            leases.push(
                node.acquire(1, IpAddr::from([192, 0, 2, 1]), 0, 0, 0.0)
                    .await
                    .unwrap(),
            );
        }
        assert_eq!(node.core.sender.get().unwrap().capacity(), 0);
        assert_eq!(node.core.live.lock().unwrap().len(), 2000);
        drop(leases);
        assert!(node.core.live.lock().unwrap().is_empty());
        let weak = Arc::downgrade(&node.core);
        drop(node);
        timeout(Duration::from_secs(1), async {
            while weak.strong_count() != 0 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("worker and queued closes must release their Core");
    }

    #[tokio::test]
    async fn old_wait_guard_does_not_clear_a_new_registration_epoch() {
        let node = Coordinator::new(
            "redis://127.0.0.1:1/",
            "epoch",
            Duration::from_secs(3),
            Duration::from_millis(20),
        )
        .unwrap();
        node.core.view.lock().unwrap().offline = true;
        let lease = node
            .acquire(1, IpAddr::from([192, 0, 2, 1]), 0, 0, 0.0)
            .await
            .unwrap();
        lease.state.registered_epoch.store(2, Ordering::Release);
        drop(WaitGuard {
            state: &lease.state,
            epoch: 1,
            completed: false,
        });
        assert_eq!(lease.state.registered_epoch.load(Ordering::Acquire), 2);
    }

    #[tokio::test]
    async fn last_closed_session_clears_user_metadata_degradation() {
        let node = Coordinator::new(
            "redis://127.0.0.1:1/",
            "metadata",
            Duration::from_secs(3),
            Duration::from_millis(20),
        )
        .unwrap();
        node.core.view.lock().unwrap().offline = true;
        let lease = node
            .acquire(1, IpAddr::from([192, 0, 2, 1]), 0, 0, 0.0)
            .await
            .unwrap();
        node.core.view.lock().unwrap().blocked_users.insert(1);
        drop(lease);
        assert!(!node.core.view.lock().unwrap().blocked_users.contains(&1));
    }
}
