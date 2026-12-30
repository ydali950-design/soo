//! Native VMess AEAD, TCP and standard fixed-destination UDP.
//!
//! Supported body ciphers: AES-128-GCM and ChaCha20-Poly1305. Legacy alterId,
//! MUX/XUDP, authenticated-length, and unauthenticated ciphers are rejected.
//! The caller owns the handshake timeout and authorization policy. No background
//! task is spawned; dropping a session releases its underlying connection.
mod crypto;
mod stream;

use crate::{
    Error,
    model::{Endpoint, Host, Transport},
    wire::{self, Channel},
};
use aws_lc_rs::cipher::DecryptingKey;
use crypto::{Cipher, kdf};
use std::{
    cmp::Reverse,
    collections::{BinaryHeap, HashSet},
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
    sync::{Arc, Mutex},
    time::{SystemTime, UNIX_EPOCH},
};
use tokio::io::{AsyncReadExt, BufReader};

const WINDOW: u64 = 120;
// version/fixed fields 38 + port 2 + type 1 + name length 1 + name 255 +
// margin 15 + checksum 4. Bound before allocating the decrypted header.
const MAX_HEADER: usize = 316;

// No Debug: identities contain secret key material.
pub struct Identity {
    user_id: u64,
    command_key: [u8; 16],
    auth_key: DecryptingKey,
}
impl Identity {
    pub fn new(user_id: u64, uuid: [u8; 16]) -> Result<Self, Error> {
        let command_key = crypto::command_key(&uuid);
        let auth_key = crypto::auth_key(&command_key)?;
        Ok(Self {
            user_id,
            command_key,
            auth_key,
        })
    }
}

/// Share this cache across authorization snapshots and all VMess listeners.
/// Full cache rejects new handshakes instead of evicting live replay entries.
pub struct ReplayCache {
    state: Mutex<ReplayState>,
    capacity: usize,
}
#[derive(Default)]
struct ReplayState {
    ids: HashSet<[u8; 32]>,
    expires: BinaryHeap<Reverse<(u64, [u8; 32])>>,
    last_now: u64,
}
impl ReplayCache {
    pub fn new(capacity: usize) -> Result<Self, Error> {
        if !(1..=65536).contains(&capacity) {
            return Err(Error::Config);
        }
        Ok(Self {
            state: Mutex::new(ReplayState::default()),
            capacity,
        })
    }
    fn admit(
        &self,
        identity: &[u8; 16],
        auth: &[u8; 16],
        timestamp: u64,
        now: u64,
    ) -> Result<(), Error> {
        let mut state = self.state.lock().map_err(|_| Error::Auth)?;
        if now < state.last_now {
            return Err(Error::Auth);
        }
        state.last_now = now;
        while let Some(Reverse((expiry, id))) = state.expires.peek().copied() {
            if expiry >= now {
                break;
            }
            state.expires.pop();
            state.ids.remove(&id);
        }
        if timestamp.abs_diff(now) > WINDOW {
            return Err(Error::Auth);
        }
        let mut id = [0; 32];
        id[..16].copy_from_slice(identity);
        id[16..].copy_from_slice(auth);
        if state.ids.len() >= self.capacity || !state.ids.insert(id) {
            return Err(Error::Auth);
        }
        state
            .expires
            .push(Reverse((timestamp.saturating_add(WINDOW), id)));
        Ok(())
    }
}
impl Default for ReplayCache {
    fn default() -> Self {
        Self {
            state: Mutex::new(ReplayState::default()),
            capacity: 65536,
        }
    }
}

pub struct Authenticator {
    identities: Vec<Identity>,
    replay: Arc<ReplayCache>,
}
impl Authenticator {
    pub fn new(identities: Vec<Identity>, replay: Arc<ReplayCache>) -> Result<Self, Error> {
        if identities.len() > 100_000 {
            return Err(Error::Config);
        }
        let mut ids = HashSet::new();
        let mut keys = HashSet::new();
        for identity in &identities {
            if !ids.insert(identity.user_id) || !keys.insert(identity.command_key) {
                return Err(Error::Config);
            }
        }
        Ok(Self { identities, replay })
    }
}
fn now() -> Result<u64, Error> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|t| t.as_secs())
        .map_err(|_| Error::Auth)
}
pub async fn accept(io: wire::BoxIo, auth: &Authenticator) -> Result<wire::Session, Error> {
    accept_clock(io, auth, now).await
}
async fn accept_clock(
    mut io: wire::BoxIo,
    auth: &Authenticator,
    clock: impl Fn() -> Result<u64, Error>,
) -> Result<wire::Session, Error> {
    let mut auth_id = [0; 16];
    io.read_exact(&mut auth_id).await?;
    let now = clock()?;
    let mut found = None;
    for (index, identity) in auth.identities.iter().enumerate() {
        if let Some(timestamp) = crypto::auth_timestamp(&identity.auth_key, auth_id)
            && timestamp.abs_diff(now) <= WINDOW
        {
            found = Some((identity, timestamp));
            break;
        }
        if index % 128 == 127 {
            tokio::task::yield_now().await;
        }
    }
    let (identity, timestamp) = found.ok_or(Error::Auth)?;
    let mut encrypted_length = vec![0; 18];
    io.read_exact(&mut encrypted_length).await?;
    let mut connection_nonce = [0; 8];
    io.read_exact(&mut connection_nonce).await?;
    let key = kdf(
        &identity.command_key,
        &[b"VMess Header AEAD Key_Length", &auth_id, &connection_nonce],
    );
    let nonce = kdf(
        &identity.command_key,
        &[
            b"VMess Header AEAD Nonce_Length",
            &auth_id,
            &connection_nonce,
        ],
    );
    crypto::open(&key[..16], &nonce[..12], &auth_id, &mut encrypted_length)?;
    let length = u16::from_be_bytes(
        encrypted_length
            .as_slice()
            .try_into()
            .map_err(|_| Error::Protocol)?,
    ) as usize;
    if !(47..=MAX_HEADER).contains(&length) {
        return Err(Error::Protocol);
    }
    let mut encrypted_header = vec![0; length + 16];
    io.read_exact(&mut encrypted_header).await?;
    let key = kdf(
        &identity.command_key,
        &[b"VMess Header AEAD Key", &auth_id, &connection_nonce],
    );
    let nonce = kdf(
        &identity.command_key,
        &[b"VMess Header AEAD Nonce", &auth_id, &connection_nonce],
    );
    crypto::open(&key[..16], &nonce[..12], &auth_id, &mut encrypted_header)?;
    let header = Header::parse(&encrypted_header)?;
    auth.replay
        .admit(&identity.command_key, &auth_id, timestamp, clock()?)?;
    let response_key = crypto::sha256_16(&header.key);
    let response_iv = crypto::sha256_16(&header.iv);
    let incoming = stream::Direction::new(
        header.cipher,
        &header.key,
        &header.iv,
        header.mask,
        header.padding,
    )?;
    let outgoing = stream::Direction::new(
        header.cipher,
        &response_key,
        &response_iv,
        header.mask,
        header.padding,
    )?;
    let prefix = crypto::response(header.response_auth, &response_key, &response_iv)?;
    let (read, write) = tokio::io::split(io);
    let writer = stream::Writer::new(write, outgoing, prefix);
    let channel = match header.transport {
        Transport::Tcp => {
            // Allocate 16 KiB only after authentication; retain prefetch for the session.
            let reader = stream::Reader::new(BufReader::with_capacity(16 * 1024, read), incoming);
            Channel::Tcp(Box::new(stream::Stream { reader, writer }))
        }
        Transport::Udp => Channel::Udp {
            reader: Box::new(stream::Reader::new(read, incoming)),
            writer: Box::new(writer),
        },
    };
    Ok(wire::Session {
        user_id: identity.user_id,
        destination: header.destination,
        transport: header.transport,
        channel,
    })
}
struct Header {
    key: [u8; 16],
    iv: [u8; 16],
    response_auth: u8,
    cipher: Cipher,
    mask: bool,
    padding: bool,
    transport: Transport,
    destination: Endpoint,
}
impl Header {
    fn parse(data: &[u8]) -> Result<Self, Error> {
        if data.len() < 47 || data[0] != 1 || data[36] != 0 {
            return Err(Error::Protocol);
        }
        let option = data[34];
        if option & 1 == 0 || option & !0x0d != 0 || (option & 8 != 0 && option & 4 == 0) {
            return Err(Error::Protocol);
        }
        let cipher = match data[35] & 15 {
            3 => Cipher::Aes,
            4 => Cipher::ChaCha,
            _ => return Err(Error::Protocol),
        };
        let transport = match data[37] {
            1 => Transport::Tcp,
            2 => Transport::Udp,
            _ => return Err(Error::Protocol),
        };
        let port = u16::from_be_bytes([data[38], data[39]]);
        if port == 0 {
            return Err(Error::Protocol);
        }
        let (host, end) = match data[40] {
            1 => {
                let bytes: [u8; 4] = data
                    .get(41..45)
                    .ok_or(Error::Protocol)?
                    .try_into()
                    .map_err(|_| Error::Protocol)?;
                (Host::Ip(IpAddr::V4(Ipv4Addr::from(bytes))), 45)
            }
            2 => {
                let len = usize::from(*data.get(41).ok_or(Error::Protocol)?);
                let name = std::str::from_utf8(data.get(42..42 + len).ok_or(Error::Protocol)?)
                    .map_err(|_| Error::Protocol)?;
                let host = match name.parse::<IpAddr>() {
                    Ok(ip) => Host::Ip(ip),
                    Err(_) => {
                        if !crate::protocol::valid_domain(name) {
                            return Err(Error::Protocol);
                        }
                        Host::Name(name.to_owned())
                    }
                };
                (host, 42 + len)
            }
            3 => {
                let bytes: [u8; 16] = data
                    .get(41..57)
                    .ok_or(Error::Protocol)?
                    .try_into()
                    .map_err(|_| Error::Protocol)?;
                (Host::Ip(IpAddr::V6(Ipv6Addr::from(bytes))), 57)
            }
            _ => return Err(Error::Protocol),
        };
        let checksum_offset = end + usize::from(data[35] >> 4);
        if checksum_offset + 4 != data.len() {
            return Err(Error::Protocol);
        }
        let expected = u32::from_be_bytes(
            data[checksum_offset..]
                .try_into()
                .map_err(|_| Error::Protocol)?,
        );
        if expected != crypto::fnv(&data[..checksum_offset]) {
            return Err(Error::Protocol);
        }
        let mut key = [0; 16];
        key.copy_from_slice(&data[17..33]);
        let mut iv = [0; 16];
        iv.copy_from_slice(&data[1..17]);
        Ok(Self {
            key,
            iv,
            response_auth: data[33],
            cipher,
            mask: option & 4 != 0,
            padding: option & 8 != 0,
            transport,
            destination: Endpoint { host, port },
        })
    }
}
#[cfg(test)]
mod tests;
