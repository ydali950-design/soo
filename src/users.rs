use crate::{
    Error,
    model::{AliveIp, Traffic, User, UserSnapshot},
};
use std::{
    collections::{BTreeMap, HashMap},
    net::IpAddr,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

/// Aggregate upload+download rate with at most 100 ms / 16 KiB of idle credit.
pub struct Limiter {
    rate: f64,
    next: tokio::sync::Mutex<Instant>,
}
impl Limiter {
    pub fn new(mbps: f64) -> Self {
        Self {
            rate: mbps * 1_000_000.0 / 8.0,
            next: tokio::sync::Mutex::new(Instant::now()),
        }
    }
    pub(crate) async fn wait_one(&self, n: usize) {
        if self.rate == 0.0 {
            return;
        }
        let mut next = self.next.lock().await;
        let now = Instant::now();
        let burst = Duration::from_secs_f64((16_384.0 / self.rate).min(0.1));
        let earliest = now.checked_sub(burst).unwrap_or(now);
        let due = (*next).max(earliest) + Duration::from_secs_f64(n as f64 / self.rate);
        if due > now {
            tokio::time::sleep_until(due).await;
        }
        *next = due;
    }
    pub async fn wait(&self, other: &Self, n: usize) {
        self.wait_one(n).await;
        other.wait_one(n).await;
    }
    pub(crate) fn is_unlimited(&self) -> bool {
        self.rate == 0.0
    }
    pub fn chunk_size(&self) -> usize {
        if self.rate == 0.0 {
            16 * 1024
        } else {
            (self.rate * 0.1).clamp(1.0, 16_384.0) as usize
        }
    }
}
#[derive(Default)]
struct Reservations {
    ips: HashMap<IpAddr, usize>,
    tcp: usize,
}

pub struct AuthorizedUser {
    pub policy: User,
    pub cancel: CancellationToken,
    pub limiter: Limiter,
    reservations: Mutex<Reservations>,
    admitted_ips: Mutex<HashMap<IpAddr, usize>>,
}
pub struct Lease {
    pub user: Arc<AuthorizedUser>,
    pub node_limiter: Arc<Limiter>,
    pub source: IpAddr,
    pub distributed: Option<crate::distributed::DistributedLease>,
    pub tcp_distributed: Option<crate::distributed::DistributedLease>,
    pub distributed_speed_limit: bool,
    admitted: bool,
    counts_tcp: bool,
}
impl Lease {
    pub(crate) fn admit(&mut self) -> Result<(), Error> {
        if self.user.cancel.is_cancelled() {
            return Err(Error::Revoked);
        }
        if !self.admitted {
            *self
                .user
                .admitted_ips
                .lock()
                .unwrap()
                .entry(self.source)
                .or_default() += 1;
            self.admitted = true;
        }
        Ok(())
    }
}
impl Drop for Lease {
    fn drop(&mut self) {
        let mut reservations = self.user.reservations.lock().unwrap();
        if let Some(n) = reservations.ips.get_mut(&self.source) {
            *n -= 1;
            if *n == 0 {
                reservations.ips.remove(&self.source);
            }
        }
        if self.counts_tcp {
            reservations.tcp -= 1;
        }
        if self.admitted {
            let mut active = self.user.admitted_ips.lock().unwrap();
            if let Some(n) = active.get_mut(&self.source) {
                *n -= 1;
                if *n == 0 {
                    active.remove(&self.source);
                }
            }
        }
    }
}
struct RegistryState {
    users: HashMap<String, Arc<AuthorizedUser>>,
    speed: f64,
    node_limiter: Arc<Limiter>,
}
pub struct Registry {
    state: Mutex<RegistryState>,
}
impl Default for Registry {
    fn default() -> Self {
        Self {
            state: Mutex::new(RegistryState {
                users: HashMap::new(),
                speed: 0.0,
                node_limiter: Arc::new(Limiter::new(0.0)),
            }),
        }
    }
}
impl Registry {
    pub fn apply(&self, snapshot: UserSnapshot, node_speed: f64) -> Result<(), Error> {
        let list = match snapshot {
            UserSnapshot::Disabled => Vec::new(),
            UserSnapshot::Active(v) => v,
        };
        if list.is_empty() {
            self.revoke_all();
            return Ok(());
        }
        if !node_speed.is_finite()
            || !(0.0..=1_000_000.0).contains(&node_speed)
            || (node_speed > 0.0 && node_speed < 0.001)
        {
            return Err(Error::Policy);
        }
        let mut credentials = std::collections::HashSet::new();
        let mut ids = std::collections::HashSet::new();
        if list.len() > 100_000 {
            return Err(Error::Policy);
        }
        for u in &list {
            if u.id == 0
                || !ids.insert(u.id)
                || !credentials.insert(&u.credential)
                || u.credential.len() != 56
                || !u
                    .credential
                    .bytes()
                    .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
                || !u.speed_mbps.is_finite()
                || u.speed_mbps < 0.0
                || u.speed_mbps > 1_000_000.0
                || (u.speed_mbps > 0.0 && u.speed_mbps < 0.001)
            {
                return Err(Error::Policy);
            }
        }
        let mut state = self.state.lock().unwrap();
        let changed = state.speed != node_speed;
        let mut next = HashMap::new();
        for policy in list {
            let existing = state
                .users
                .get(&policy.credential)
                .filter(|u| !changed && u.policy == policy);
            let user = existing.cloned().unwrap_or_else(|| {
                Arc::new(AuthorizedUser {
                    limiter: Limiter::new(policy.speed_mbps),
                    policy,
                    cancel: CancellationToken::new(),
                    reservations: Mutex::new(Reservations::default()),
                    admitted_ips: Mutex::new(HashMap::new()),
                })
            });
            next.insert(user.policy.credential.clone(), user);
        }
        for (key, old) in &state.users {
            if !next.get(key).is_some_and(|new| Arc::ptr_eq(new, old)) {
                old.cancel.cancel();
            }
        }
        state.users = next;
        if changed {
            state.speed = node_speed;
            state.node_limiter = Arc::new(Limiter::new(node_speed));
        }
        Ok(())
    }
    pub fn revoke_all(&self) {
        let mut s = self.state.lock().unwrap();
        for u in s.users.values() {
            u.cancel.cancel();
        }
        s.users.clear();
    }
    pub fn acquire(&self, credential: &str, source: IpAddr) -> Result<Lease, Error> {
        let mut lease = self.reserve(credential, source)?;
        lease.admit()?;
        Ok(lease)
    }
    pub(crate) fn reserve(&self, credential: &str, source: IpAddr) -> Result<Lease, Error> {
        self.reserve_limited(credential, source, 0)
    }
    pub(crate) fn reserve_limited(
        &self,
        credential: &str,
        source: IpAddr,
        max_connections: u32,
    ) -> Result<Lease, Error> {
        self.reserve_tcp_limited(credential, source, max_connections, 0)
    }

    /// Reserve one physical TCP ingress connection. A zero TCP cap leaves its
    /// counter disabled; the existing total-session and IP caps still apply.
    pub(crate) fn reserve_tcp_limited(
        &self,
        credential: &str,
        source: IpAddr,
        max_connections: u32,
        max_tcp_connections: u32,
    ) -> Result<Lease, Error> {
        let source = canonical_ip(source);
        let s = self.state.lock().unwrap();
        let user = s.users.get(credential).ok_or(Error::Auth)?;
        if user.cancel.is_cancelled()
            || user
                .policy
                .disconnect_ips
                .iter()
                .any(|ip| canonical_ip(*ip) == source)
        {
            return Err(Error::Policy);
        }
        let mut reservations = user.reservations.lock().unwrap();
        // Count reservations as well as admitted sessions under the same lock.
        // Redis outages must not turn a configured connection cap into unlimited.
        if max_connections != 0
            && reservations.ips.values().sum::<usize>() >= max_connections as usize
        {
            return Err(Error::Policy);
        }
        if max_tcp_connections != 0 && reservations.tcp >= max_tcp_connections as usize {
            return Err(Error::Policy);
        }
        if !reservations.ips.contains_key(&source)
            && user.policy.max_ips != 0
            && reservations.ips.len() >= user.policy.max_ips as usize
        {
            return Err(Error::Policy);
        }
        *reservations.ips.entry(source).or_default() += 1;
        let counts_tcp = max_tcp_connections != 0;
        if counts_tcp {
            reservations.tcp += 1;
        }
        Ok(Lease {
            user: user.clone(),
            node_limiter: s.node_limiter.clone(),
            source,
            distributed: None,
            tcp_distributed: None,
            distributed_speed_limit: true,
            admitted: false,
            counts_tcp,
        })
    }
    pub fn alive(&self) -> Vec<AliveIp> {
        let s = self.state.lock().unwrap();
        let mut result = Vec::new();
        for user in s.users.values() {
            for ip in user.admitted_ips.lock().unwrap().keys() {
                result.push(AliveIp {
                    user_id: user.policy.id,
                    ip: *ip,
                });
            }
        }
        result
    }
}
pub fn canonical_ip(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v) => v.to_ipv4_mapped().map(IpAddr::V4).unwrap_or(ip),
        _ => ip,
    }
}

#[derive(Default)]
pub struct Meter {
    values: Mutex<MeterValues>,
    alive_min_bytes: u64,
}
#[derive(Default)]
struct MeterValues {
    traffic: BTreeMap<u64, Traffic>,
    alive: BTreeMap<u64, u64>,
}
impl Meter {
    pub fn with_alive_threshold(alive_min_bytes: u64) -> Self {
        Self {
            alive_min_bytes,
            ..Self::default()
        }
    }
    pub fn add(&self, user: u64, upload: bool, bytes: usize) -> Result<(), Error> {
        let mut m = self.values.lock().unwrap();
        let v = m.traffic.entry(user).or_insert(Traffic {
            user_id: user,
            u: 0,
            d: 0,
        });
        let counter = if upload { &mut v.u } else { &mut v.d };
        *counter = counter
            .checked_add(bytes as u64)
            .filter(|v| *v <= i64::MAX as u64)
            .ok_or(Error::Accounting)?;
        // Only confirmed delivery reaches add(). Billing retries must not feed
        // this independent, bounded-per-user online-report window.
        if self.alive_min_bytes != 0 && bytes != 0 {
            let count = m.alive.entry(user).or_default();
            *count = count.saturating_add(bytes as u64).min(self.alive_min_bytes);
        }
        Ok(())
    }
    pub fn take_alive(&self, alive: Vec<AliveIp>) -> Vec<AliveIp> {
        if self.alive_min_bytes == 0 {
            return alive;
        }
        let counts = std::mem::take(&mut self.values.lock().unwrap().alive);
        alive
            .into_iter()
            .filter(|entry| {
                counts.get(&entry.user_id).copied().unwrap_or(0) >= self.alive_min_bytes
            })
            .collect()
    }
    pub fn take(&self, alive: &[AliveIp]) -> Vec<Traffic> {
        let mut map = std::mem::take(&mut self.values.lock().unwrap().traffic);
        for a in alive {
            map.entry(a.user_id).or_insert(Traffic {
                user_id: a.user_id,
                u: 0,
                d: 0,
            });
        }
        map.into_values().collect()
    }
    pub fn restore(&self, batch: &[Traffic]) -> Result<(), Error> {
        let mut current = self.values.lock().unwrap();
        let mut next = current.traffic.clone();
        for v in batch {
            let entry = next.entry(v.user_id).or_insert(Traffic {
                user_id: v.user_id,
                u: 0,
                d: 0,
            });
            entry.u = entry
                .u
                .checked_add(v.u)
                .filter(|v| *v <= i64::MAX as u64)
                .ok_or(Error::Accounting)?;
            entry.d = entry
                .d
                .checked_add(v.d)
                .filter(|v| *v <= i64::MAX as u64)
                .ok_or(Error::Accounting)?;
        }
        current.traffic = next;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tcp_reservations_keep_native_udp_and_total_limits_separate() {
        let registry = Registry::default();
        let policy = user();
        registry
            .apply(UserSnapshot::Active(vec![policy.clone()]), 0.0)
            .unwrap();
        let source = "192.0.2.1".parse().unwrap();
        let udp = registry
            .reserve_limited(&policy.credential, source, 3)
            .unwrap();
        let mut tcp = registry
            .reserve_tcp_limited(&policy.credential, source, 3, 1)
            .unwrap();
        assert!(registry.alive().is_empty());
        assert!(
            registry
                .reserve_tcp_limited(&policy.credential, source, 3, 1)
                .is_err()
        );
        // Exhausting the TCP cap does not reject another native UDP association.
        let another_udp = registry
            .reserve_limited(&policy.credential, source, 3)
            .unwrap();
        assert!(
            registry
                .reserve_limited(&policy.credential, source, 3)
                .is_err()
        );
        tcp.admit().unwrap();
        assert_online(registry.alive(), &[online(policy.id, "192.0.2.1")]);
        drop(tcp);
        assert!(registry.alive().is_empty());
        let replacement = registry
            .reserve_tcp_limited(&policy.credential, source, 3, 1)
            .unwrap();
        drop(udp);
        drop(another_udp);
        assert_eq!(replacement.user.reservations.lock().unwrap().tcp, 1);
        drop(replacement);
        assert!(
            registry
                .reserve_tcp_limited(&policy.credential, source, 1, 1)
                .is_ok()
        );
    }

    #[test]
    fn tcp_rejection_and_disabled_cap_do_not_consume_tcp_slots() {
        let registry = Registry::default();
        let policy = user();
        registry
            .apply(UserSnapshot::Active(vec![policy.clone()]), 0.0)
            .unwrap();
        let source = "192.0.2.1".parse().unwrap();
        let unlimited = registry
            .reserve_tcp_limited(&policy.credential, source, 0, 0)
            .unwrap();
        assert!(!unlimited.counts_tcp);
        assert_eq!(unlimited.user.reservations.lock().unwrap().tcp, 0);
        // A failed IP reservation must not consume a TCP slot.
        assert!(
            registry
                .reserve_tcp_limited(&policy.credential, "192.0.2.2".parse().unwrap(), 0, 1)
                .is_err()
        );
        assert_eq!(unlimited.user.reservations.lock().unwrap().tcp, 0);
        let tcp = registry
            .reserve_tcp_limited(
                &policy.credential,
                "::ffff:192.0.2.1".parse().unwrap(),
                0,
                1,
            )
            .unwrap();
        assert_eq!(tcp.source, source);
        drop(unlimited);
        assert_eq!(tcp.user.reservations.lock().unwrap().tcp, 1);
    }

    #[test]
    fn tcp_limits_are_atomic_with_total_reservations() {
        let registry = Arc::new(Registry::default());
        let policy = user();
        registry
            .apply(UserSnapshot::Active(vec![policy.clone()]), 0.0)
            .unwrap();
        let source = "192.0.2.1".parse().unwrap();
        let udp = registry
            .reserve_limited(&policy.credential, source, 6)
            .unwrap();
        let second_udp = registry
            .reserve_limited(&policy.credential, source, 6)
            .unwrap();
        let start = std::sync::Barrier::new(16);
        let leases = std::thread::scope(|scope| {
            let attempts: Vec<_> = (0..16)
                .map(|_| {
                    scope.spawn(|| {
                        start.wait();
                        registry.reserve_tcp_limited(&policy.credential, source, 6, 4)
                    })
                })
                .collect();
            attempts
                .into_iter()
                .filter_map(|attempt| match attempt.join().unwrap() {
                    Ok(lease) => Some(lease),
                    Err(error) => {
                        assert!(matches!(error, Error::Policy));
                        None
                    }
                })
                .collect::<Vec<_>>()
        });
        assert_eq!(leases.len(), 4);
        {
            let reservations = udp.user.reservations.lock().unwrap();
            assert_eq!(reservations.tcp, 4);
            assert_eq!(reservations.ips.values().sum::<usize>(), 6);
        }
        drop(leases);
        assert_eq!(udp.user.reservations.lock().unwrap().tcp, 0);
        drop(second_udp);
        drop(udp);
    }

    #[test]
    fn tcp_slots_follow_user_and_revocation_generation() {
        let registry = Registry::default();
        let first = user();
        let mut second = first.clone();
        second.id += 1;
        second.credential = "b".repeat(56);
        let snapshot = || UserSnapshot::Active(vec![first.clone(), second.clone()]);
        registry.apply(snapshot(), 0.0).unwrap();
        let source = "192.0.2.1".parse().unwrap();
        let mut old = registry
            .reserve_tcp_limited(&first.credential, source, 0, 1)
            .unwrap();
        let other_user = registry
            .reserve_tcp_limited(&second.credential, source, 0, 1)
            .unwrap();
        registry.apply(snapshot(), 0.0).unwrap();
        assert!(
            registry
                .reserve_tcp_limited(&first.credential, source, 0, 1)
                .is_err()
        );
        registry.revoke_all();
        assert!(old.admit().is_err());
        registry.apply(snapshot(), 0.0).unwrap();
        let current = registry
            .reserve_tcp_limited(&first.credential, source, 0, 1)
            .unwrap();
        drop(old);
        drop(other_user);
        assert_eq!(current.user.reservations.lock().unwrap().tcp, 1);
        assert!(
            registry
                .reserve_tcp_limited(&first.credential, source, 0, 1)
                .is_err()
        );
    }

    #[test]
    fn local_connection_cap_includes_pending_and_ipv4_mapped_reservations() {
        let registry = Registry::default();
        let policy = user();
        registry
            .apply(UserSnapshot::Active(vec![policy.clone()]), 0.0)
            .unwrap();
        let first = registry
            .reserve_limited(&policy.credential, "192.0.2.1".parse().unwrap(), 2)
            .unwrap();
        let mut second = registry
            .reserve_limited(&policy.credential, "::ffff:192.0.2.1".parse().unwrap(), 2)
            .unwrap();
        assert!(registry.alive().is_empty());
        assert!(
            registry
                .reserve_limited(&policy.credential, first.source, 2)
                .is_err()
        );
        second.admit().unwrap();
        drop(first);
        let third = registry
            .reserve_limited(&policy.credential, second.source, 2)
            .unwrap();
        assert!(
            registry
                .reserve_limited(&policy.credential, "192.0.2.2".parse().unwrap(), 2)
                .is_err()
        );
        drop(second);
        drop(third);
        assert!(registry.alive().is_empty());
        assert!(
            registry
                .reserve_limited(&policy.credential, "192.0.2.2".parse().unwrap(), 2)
                .is_ok()
        );
    }

    #[test]
    fn reserved_sessions_are_not_online_until_admitted() {
        let registry = Registry::default();
        let policy = user();
        registry
            .apply(UserSnapshot::Active(vec![policy.clone()]), 0.0)
            .unwrap();
        let mut lease = registry
            .reserve(&policy.credential, "192.0.2.1".parse().unwrap())
            .unwrap();
        assert!(registry.alive().is_empty());
        assert!(
            registry
                .reserve(&policy.credential, "192.0.2.2".parse().unwrap())
                .is_err()
        );
        lease.admit().unwrap();
        assert_eq!(registry.alive().len(), 1);
        drop(lease);
        assert!(registry.alive().is_empty());
        let mut revoked = registry
            .reserve(&policy.credential, "192.0.2.2".parse().unwrap())
            .unwrap();
        registry.revoke_all();
        assert!(revoked.admit().is_err());
    }
    #[test]
    fn explicit_disabled_snapshot_revokes_even_with_invalid_speed() {
        for snapshot in [UserSnapshot::Disabled, UserSnapshot::Active(vec![])] {
            let registry = Registry::default();
            let user = user();
            registry
                .apply(UserSnapshot::Active(vec![user.clone()]), 0.0)
                .unwrap();
            let old = registry
                .acquire(&user.credential, "192.0.2.1".parse().unwrap())
                .unwrap();
            registry.apply(snapshot, f64::MAX).unwrap();
            assert!(old.user.cancel.is_cancelled());
            assert!(
                registry
                    .acquire(&user.credential, "192.0.2.1".parse().unwrap())
                    .is_err()
            );
        }
    }
    #[tokio::test]
    async fn limiter_paces_combined_bytes_without_per_packet_timer_drift() {
        let one = Arc::new(Limiter::new(0.08));
        let other = Arc::new(Limiter::new(0.0));
        let begin = Instant::now();
        let mut tasks = tokio::task::JoinSet::new();
        for _ in 0..2 {
            let one = one.clone();
            let other = other.clone();
            tasks.spawn(async move {
                for _ in 0..25 {
                    one.wait(&other, 100).await;
                }
            });
        }
        while let Some(result) = tasks.join_next().await {
            result.unwrap();
        }
        assert!(begin.elapsed() >= Duration::from_millis(450));
        assert!(begin.elapsed() < Duration::from_secs(3));
    }
    fn user() -> User {
        User {
            id: 7,
            credential: "a".repeat(56),
            speed_mbps: 0.0,
            max_ips: 1,
            forbidden_ips: vec![],
            forbidden_ports: vec![],
            disconnect_ips: Default::default(),
        }
    }
    #[test]
    fn refresh_preserves_sessions_but_delete_readd_revokes_old_generation() {
        let r = Registry::default();
        let u = user();
        r.apply(UserSnapshot::Active(vec![u.clone()]), 0.0).unwrap();
        let old = r
            .acquire(&u.credential, "192.0.2.1".parse().unwrap())
            .unwrap();
        r.apply(UserSnapshot::Active(vec![u.clone()]), 0.0).unwrap();
        assert!(!old.user.cancel.is_cancelled());
        r.apply(UserSnapshot::Active(vec![]), 0.0).unwrap();
        r.apply(UserSnapshot::Active(vec![u.clone()]), 0.0).unwrap();
        assert!(old.user.cancel.is_cancelled());
        let new = r
            .acquire(&u.credential, "192.0.2.1".parse().unwrap())
            .unwrap();
        assert!(!new.user.cancel.is_cancelled());
    }
    #[test]
    fn device_limit_counts_ips_not_connections_and_releases_on_drop() {
        let r = Registry::default();
        let u = user();
        r.apply(UserSnapshot::Active(vec![u.clone()]), 0.0).unwrap();
        let one = r
            .acquire(&u.credential, "192.0.2.1".parse().unwrap())
            .unwrap();
        let two = r
            .acquire(&u.credential, "::ffff:192.0.2.1".parse().unwrap())
            .unwrap();
        assert!(
            r.acquire(&u.credential, "192.0.2.2".parse().unwrap())
                .is_err()
        );
        drop(one);
        drop(two);
        assert!(
            r.acquire(&u.credential, "192.0.2.2".parse().unwrap())
                .is_ok()
        );
    }
    #[test]
    fn counters_survive_snapshot_and_partial_activity() {
        let m = Meter::default();
        m.add(1, true, 10).unwrap();
        let batch = m.take(&[]);
        m.add(1, false, 4).unwrap();
        m.restore(&batch).unwrap();
        assert_eq!(
            m.take(&[]),
            [Traffic {
                user_id: 1,
                u: 10,
                d: 4
            }]
        );
        assert!(m.take(&[]).is_empty());
    }

    fn online(user_id: u64, ip: &str) -> AliveIp {
        AliveIp {
            user_id,
            ip: ip.parse().unwrap(),
        }
    }

    fn assert_online(actual: Vec<AliveIp>, expected: &[AliveIp]) {
        let pairs = |rows: &[AliveIp]| rows.iter().map(|a| (a.user_id, a.ip)).collect::<Vec<_>>();
        assert_eq!(pairs(&actual), pairs(expected));
    }

    #[test]
    fn alive_threshold_combines_directions_per_user_and_resets_each_window() {
        let m = Meter::with_alive_threshold(1024);
        let ips = vec![
            online(1, "192.0.2.1"),
            online(1, "192.0.2.2"),
            online(2, "192.0.2.3"),
        ];
        m.add(1, true, 511).unwrap();
        m.add(1, false, 513).unwrap();
        m.add(2, true, 1023).unwrap();
        assert_online(m.take_alive(ips.clone()), &ips[..2]);
        assert!(m.take_alive(ips.clone()).is_empty());
        m.add(2, false, 1).unwrap();
        assert!(m.take_alive(ips.clone()).is_empty());
        m.add(2, false, 1025).unwrap();
        assert_online(m.take_alive(ips.clone()), &ips[2..]);
        m.add(1, true, 1024).unwrap();
        assert!(m.take_alive(vec![]).is_empty());
        assert!(m.take_alive(ips).is_empty());
        assert_eq!(
            m.take(&[]),
            vec![
                Traffic {
                    user_id: 1,
                    u: 1535,
                    d: 513
                },
                Traffic {
                    user_id: 2,
                    u: 1023,
                    d: 1026
                },
            ]
        );
    }

    #[test]
    fn billing_snapshots_and_restoration_do_not_replay_online_qualification() {
        let m = Meter::with_alive_threshold(1024);
        let ips = vec![online(1, "192.0.2.1")];
        m.add(1, true, 600).unwrap();
        let batch = m.take(&ips);
        m.restore(&batch).unwrap();
        assert!(m.take_alive(ips.clone()).is_empty());
        m.add(1, false, 424).unwrap();
        assert!(m.take_alive(ips.clone()).is_empty());
        assert_eq!(
            m.take(&[]),
            [Traffic {
                user_id: 1,
                u: 600,
                d: 424
            }]
        );
        m.add(1, true, 600).unwrap();
        let batch = m.take(&ips);
        m.add(1, false, 424).unwrap();
        assert_online(m.take_alive(ips.clone()), &ips);
        m.restore(&batch).unwrap();
        assert!(m.take_alive(ips).is_empty());
        assert_eq!(
            m.take(&[]),
            [Traffic {
                user_id: 1,
                u: 600,
                d: 424
            }]
        );
    }

    #[test]
    fn failed_accounting_does_not_count_and_zero_payload_does_not_allocate_online_entry() {
        let m = Meter::with_alive_threshold(1);
        let ips = vec![online(1, "192.0.2.1")];
        m.add(1, true, 0).unwrap();
        assert!(m.values.lock().unwrap().alive.is_empty());
        m.restore(&[Traffic {
            user_id: 1,
            u: i64::MAX as u64,
            d: 0,
        }])
        .unwrap();
        assert!(m.add(1, true, 1).is_err());
        assert!(m.take_alive(ips.clone()).is_empty());
        m.add(1, false, 3).unwrap();
        assert_eq!(m.values.lock().unwrap().alive.get(&1), Some(&1));
        assert_online(m.take_alive(ips.clone()), &ips);
        assert_eq!(
            m.take(&[]),
            [Traffic {
                user_id: 1,
                u: i64::MAX as u64,
                d: 3
            }]
        );
    }

    #[test]
    fn disabled_threshold_keeps_idle_ips_without_online_counters() {
        let m = Meter::default();
        let ips = vec![online(1, "192.0.2.1"), online(2, "192.0.2.2")];
        m.add(1, true, 10).unwrap();
        assert!(m.values.lock().unwrap().alive.is_empty());
        assert_online(m.take_alive(ips.clone()), &ips);
        assert_online(m.take_alive(ips.clone()), &ips);
        assert_eq!(
            m.take(&ips),
            [
                Traffic {
                    user_id: 1,
                    u: 10,
                    d: 0
                },
                Traffic {
                    user_id: 2,
                    u: 0,
                    d: 0
                }
            ]
        );
    }

    #[test]
    fn closed_or_revoked_sessions_are_excluded_without_carrying_window_credit() {
        let registry = Registry::default();
        let policy = user();
        let m = Meter::with_alive_threshold(1024);
        registry
            .apply(UserSnapshot::Active(vec![policy.clone()]), 0.0)
            .unwrap();
        let lease = registry
            .acquire(&policy.credential, "192.0.2.1".parse().unwrap())
            .unwrap();
        m.add(policy.id, true, 1024).unwrap();
        drop(lease);
        assert!(m.take_alive(registry.alive()).is_empty());
        let _lease = registry
            .acquire(&policy.credential, "192.0.2.2".parse().unwrap())
            .unwrap();
        assert!(m.take_alive(registry.alive()).is_empty());
        m.add(policy.id, false, 1024).unwrap();
        registry.revoke_all();
        assert!(m.take_alive(registry.alive()).is_empty());
        assert_eq!(
            m.take(&[]),
            [Traffic {
                user_id: policy.id,
                u: 1024,
                d: 1024
            }]
        );
    }
}
