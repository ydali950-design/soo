// Copyright 2015-2015 breakwa11. Rust adaptation: soo contributors.
// Licensed under Apache-2.0; see LICENSE.
use crate::Error;
use std::{
    collections::{BTreeSet, HashMap, HashSet, VecDeque},
    sync::Mutex,
    time::{Duration, Instant},
};

pub(crate) const TIME_WINDOW: u32 = 86_400;
const RETENTION: Duration = Duration::from_secs(TIME_WINDOW as u64 * 2 + 1);
const TLS_RETENTION: Duration = Duration::from_secs(300);
const WINDOW: u32 = 4096;

struct Client {
    highest: u32,
    seen: [u64; 64],
    expires: Instant,
}

impl Client {
    fn new(connection: u32, now: Instant) -> Self {
        let mut result = Self {
            highest: connection,
            seen: [0; 64],
            expires: now + RETENTION,
        };
        result.mark(connection);
        result
    }
    fn mark(&mut self, connection: u32) {
        let bit = (connection % WINDOW) as usize;
        self.seen[bit / 64] |= 1 << (bit % 64);
    }
    fn accept(&mut self, connection: u32) -> bool {
        if connection < self.highest.saturating_sub(WINDOW - 1) {
            return false;
        }
        if connection > self.highest {
            let advance = connection - self.highest;
            if advance >= WINDOW {
                self.seen.fill(0);
            } else {
                for offset in 1..=advance {
                    let bit = ((self.highest + offset) % WINDOW) as usize;
                    self.seen[bit / 64] &= !(1 << (bit % 64));
                }
            }
            self.highest = connection;
        }
        let bit = (connection % WINDOW) as usize;
        if self.seen[bit / 64] & (1 << (bit % 64)) != 0 {
            return false;
        }
        self.mark(connection);
        true
    }
}

#[derive(Default)]
struct Entries {
    clients: HashMap<(u32, u32), Client>,
    client_expiration: BTreeSet<(Instant, u32, u32)>,
    tls: HashSet<[u8; 22]>,
    tls_expiration: VecDeque<(Instant, [u8; 22])>,
}

/// Process-local replay cache shared across listener/authenticator refreshes.
/// Auth records use a per-user, per-client sequence window rather than one
/// retained record per connection. Live client records are never evicted.
pub struct ReplayCache {
    entries: Mutex<Entries>,
    capacity: usize,
}

impl Default for ReplayCache {
    fn default() -> Self {
        Self::default_shared()
    }
}

impl ReplayCache {
    pub fn default_shared() -> Self {
        Self {
            entries: Mutex::new(Entries::default()),
            capacity: 262_144,
        }
    }
    /// Maximum client windows and maximum recent TLS hellos (separate bounds).
    pub fn new(capacity: usize) -> Result<Self, Error> {
        if capacity == 0 {
            return Err(Error::Config);
        }
        Ok(Self {
            entries: Mutex::new(Entries::default()),
            capacity,
        })
    }
    pub(crate) fn tls(&self, verify: [u8; 22]) -> Result<(), Error> {
        let now = Instant::now();
        let mut entries = self.entries.lock().map_err(|_| Error::Auth)?;
        while entries
            .tls_expiration
            .front()
            .is_some_and(|(expiry, _)| *expiry <= now)
        {
            if let Some((_, key)) = entries.tls_expiration.pop_front() {
                entries.tls.remove(&key);
            }
        }
        if entries.tls.len() >= self.capacity || !entries.tls.insert(verify) {
            return Err(Error::Auth);
        }
        entries
            .tls_expiration
            .push_back((now + TLS_RETENTION, verify));
        Ok(())
    }
    pub(crate) fn auth(&self, user: u32, client: u32, connection: u32) -> Result<(), Error> {
        let now = Instant::now();
        let mut entries = self.entries.lock().map_err(|_| Error::Auth)?;
        while entries
            .client_expiration
            .first()
            .is_some_and(|(expiry, _, _)| *expiry <= now)
        {
            if let Some((_, uid, id)) = entries.client_expiration.pop_first() {
                entries.clients.remove(&(uid, id));
            }
        }
        let old_expiry = if let Some(window) = entries.clients.get_mut(&(user, client)) {
            if !window.accept(connection) {
                return Err(Error::Auth);
            }
            let old = window.expires;
            window.expires = now + RETENTION;
            Some(old)
        } else {
            if entries.clients.len() >= self.capacity {
                return Err(Error::Auth);
            }
            entries
                .clients
                .insert((user, client), Client::new(connection, now));
            None
        };
        if let Some(old) = old_expiry {
            entries.client_expiration.remove(&(old, user, client));
        }
        entries
            .client_expiration
            .insert((now + RETENTION, user, client));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sequence_window_accepts_reordering_and_rejects_reuse() {
        let cache = ReplayCache::new(4).unwrap();
        for id in [100, 102, 101, 103] {
            cache.auth(7, 11, id).unwrap();
        }
        for id in [100, 102, 101, 103] {
            assert!(cache.auth(7, 11, id).is_err());
        }
        cache.auth(7, 11, 8192).unwrap();
        assert!(cache.auth(7, 11, 100).is_err());
        cache.auth(7, 11, 8191).unwrap();
        assert!(cache.auth(7, 11, 8191).is_err());
        cache.auth(8, 11, 100).unwrap();
        cache.auth(7, 12, 100).unwrap();
    }
    #[test]
    fn many_connections_use_one_window_and_bounded_expiration_index() {
        let cache = ReplayCache::new(1).unwrap();
        for id in 0..100_000 {
            cache.auth(7, 11, id).unwrap();
        }
        let entries = cache.entries.lock().unwrap();
        assert_eq!(entries.clients.len(), 1);
        assert_eq!(entries.client_expiration.len(), 1);
        drop(entries);
        assert!(cache.auth(8, 11, 1).is_err());
        assert!(cache.auth(7, 11, 99_999).is_err());
    }
    #[test]
    fn tls_duplicate_and_capacity_are_rejected() {
        let cache = ReplayCache::new(1).unwrap();
        cache.tls([1; 22]).unwrap();
        assert!(cache.tls([1; 22]).is_err());
        assert!(cache.tls([2; 22]).is_err());
        cache.auth(7, 11, 1).unwrap();
    }
}
