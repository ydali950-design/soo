//! Native, multi-user `chacha20-ietf/auth_aes128_sha1/tls1.2_ticket_auth`.
//! Wire-format attribution and limitations are documented in NOTICE.md.
mod crypto;
mod replay;
mod stream;
mod tls;

use crate::{
    Error,
    model::{Endpoint, Host, Transport},
    protocol,
    wire::{BoxIo, Channel, Session},
};
use chacha20::{
    ChaCha20,
    cipher::{KeyIvInit, StreamCipher},
};
use rand::RngCore;
pub use replay::ReplayCache;
use std::{
    collections::HashMap,
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};
use tokio::io::AsyncReadExt;

/// Carrier settings. Intentionally has no Debug implementation.
#[derive(Clone)]
pub struct Carrier {
    pub password: String,
}

/// An ordinary panel user, never the carrier's accounting identity.
#[derive(Clone)]
pub struct Identity {
    pub user_id: u64,
    pub password: String,
}

#[derive(Clone)]
pub struct Authenticator {
    key: [u8; 32],
    users: Arc<HashMap<u32, [u8; 20]>>,
    replay: Arc<ReplayCache>,
}

/// UDP responses retain only the carrier key, never an old user snapshot.
pub struct UdpResponder {
    key: [u8; 32],
}

impl Authenticator {
    pub fn new(carrier: Carrier, identities: Vec<Identity>) -> Result<Self, Error> {
        Self::with_replay_cache(carrier, identities, Arc::new(ReplayCache::default_shared()))
    }

    pub fn with_replay_cache(
        carrier: Carrier,
        identities: Vec<Identity>,
        replay: Arc<ReplayCache>,
    ) -> Result<Self, Error> {
        if carrier.password.is_empty() || carrier.password.len() > 4096 {
            return Err(Error::Config);
        }
        let mut users = HashMap::new();
        for identity in identities {
            let id = u32::try_from(identity.user_id).map_err(|_| Error::Config)?;
            if id == 0
                || identity.password.is_empty()
                || identity.password.len() > 4096
                || users
                    .insert(id, crypto::user_key(identity.password.as_bytes()))
                    .is_some()
            {
                return Err(Error::Config);
            }
        }
        // An empty table is permitted, but authenticates nobody. In particular,
        // it must not enable the legacy carrier-password fallback.
        Ok(Self {
            key: crypto::stream_key(carrier.password.as_bytes()),
            users: Arc::new(users),
            replay,
        })
    }

    pub fn replay_cache(&self) -> Arc<ReplayCache> {
        self.replay.clone()
    }

    pub fn udp_responder(&self) -> UdpResponder {
        UdpResponder { key: self.key }
    }
}

fn now() -> u32 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as u32
}
fn check_timestamp(timestamp: u32) -> Result<(), Error> {
    if (now().wrapping_sub(timestamp) as i32).unsigned_abs() > replay::TIME_WINDOW {
        return Err(Error::Auth);
    }
    Ok(())
}

/// Authenticate a TCP connection and expose only its real user and plaintext.
/// The caller owns the handshake deadline and authorization/relay policy.
pub async fn accept(io: BoxIo, auth: &Authenticator) -> Result<Session, Error> {
    let mut tls = tls::accept(io, auth).await?;
    let mut iv = [0; 12];
    tls.read_exact(&mut iv).await?;
    let mut encrypted = stream::CipherStream::new(Box::new(tls), &auth.key, &iv);
    let mut header = [0; 31];
    encrypted.read_exact(&mut header).await?;
    let mut mac_key = iv.to_vec();
    mac_key.extend_from_slice(&auth.key);
    if !crypto::equal(&crypto::mac(&mac_key, &header[..1])[..6], &header[1..7])
        || !crypto::equal(&crypto::mac(&mac_key, &header[7..27])[..4], &header[27..31])
    {
        return Err(Error::Auth);
    }
    let user = u32::from_le_bytes(header[7..11].try_into().map_err(|_| Error::Protocol)?);
    let key = auth.users.get(&user).ok_or(Error::Auth)?;
    let clear =
        crypto::decrypt_header(key, header[11..27].try_into().map_err(|_| Error::Protocol)?);
    let length = u16::from_le_bytes([clear[12], clear[13]]) as usize;
    let padding = u16::from_le_bytes([clear[14], clear[15]]) as usize;
    if length < 35 || padding > length - 35 {
        return Err(Error::Protocol);
    }
    let mut packet = header.to_vec();
    packet.resize(length, 0);
    encrypted.read_exact(&mut packet[31..]).await?;
    if !crypto::equal(
        &crypto::mac(key, &packet[..length - 4])[..4],
        &packet[length - 4..],
    ) {
        return Err(Error::Auth);
    }
    check_timestamp(u32::from_le_bytes(
        clear[..4].try_into().map_err(|_| Error::Protocol)?,
    ))?;
    auth.replay.auth(
        user,
        u32::from_le_bytes(clear[4..8].try_into().map_err(|_| Error::Protocol)?),
        u32::from_le_bytes(clear[8..12].try_into().map_err(|_| Error::Protocol)?),
    )?;
    let mut stream = stream::AuthStream::new(
        Box::new(encrypted),
        *key,
        packet[31 + padding..length - 4].to_vec(),
    );
    stream.send_ack().await?;
    let destination = protocol::read_endpoint(&mut stream).await?;
    if destination.port == 0 {
        return Err(Error::Protocol);
    }
    Ok(Session {
        user_id: user as u64,
        destination,
        transport: Transport::Tcp,
        channel: Channel::Tcp(Box::new(stream)),
    })
}

/// The real post-authentication writer stack for relay accounting tests.
/// Handshake authentication remains covered by the independent codec tests.
#[cfg(test)]
pub(crate) async fn test_writer(io: BoxIo) -> Result<BoxIo, Error> {
    let records = tls::test_stream(Box::new(tokio::io::BufReader::with_capacity(16 * 1024, io)));
    let cipher = stream::CipherStream::new(Box::new(records), &[0; 32], &[0; 12]);
    let mut writer = stream::AuthStream::new(Box::new(cipher), [0; 20], vec![]);
    writer.send_ack().await?;
    Ok(Box::new(writer))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedDatagram {
    pub user_id: u64,
    pub destination: Endpoint,
    pub payload: Vec<u8>,
}

fn endpoint(bytes: &[u8]) -> Result<(Endpoint, usize), Error> {
    let (host, position) = match bytes.first() {
        Some(1) if bytes.len() >= 7 => (
            Host::Ip(std::net::Ipv4Addr::new(bytes[1], bytes[2], bytes[3], bytes[4]).into()),
            5,
        ),
        Some(4) if bytes.len() >= 19 => {
            let ip = std::net::Ipv6Addr::from(
                <[u8; 16]>::try_from(&bytes[1..17]).map_err(|_| Error::Protocol)?,
            );
            (Host::Ip(ip.into()), 17)
        }
        Some(3) if bytes.len() >= 2 => {
            let size = bytes[1] as usize;
            if size == 0 || bytes.len() < 4 + size {
                return Err(Error::Protocol);
            }
            let name = std::str::from_utf8(&bytes[2..2 + size]).map_err(|_| Error::Protocol)?;
            let host = if let Ok(ip) = name.parse() {
                Host::Ip(ip)
            } else if protocol::valid_domain(name) {
                Host::Name(name.into())
            } else {
                return Err(Error::Protocol);
            };
            (host, 2 + size)
        }
        _ => return Err(Error::Protocol),
    };
    let port = u16::from_be_bytes([bytes[position], bytes[position + 1]]);
    if port == 0 {
        return Err(Error::Protocol);
    }
    Ok((Endpoint { host, port }, position + 2))
}

fn serialize_endpoint(endpoint: &Endpoint) -> Result<Vec<u8>, Error> {
    if endpoint.port == 0 {
        return Err(Error::Protocol);
    }
    let mut output = Vec::with_capacity(259);
    match &endpoint.host {
        Host::Ip(std::net::IpAddr::V4(ip)) => {
            output.push(1);
            output.extend_from_slice(&ip.octets());
        }
        Host::Ip(std::net::IpAddr::V6(ip)) => {
            output.push(4);
            output.extend_from_slice(&ip.octets());
        }
        Host::Name(name) => {
            if !protocol::valid_domain(name) || name.len() > 255 {
                return Err(Error::Protocol);
            }
            output.extend_from_slice(&[3, name.len() as u8]);
            output.extend_from_slice(name.as_bytes());
        }
    }
    output.extend_from_slice(&endpoint.port.to_be_bytes());
    Ok(output)
}

/// Decrypt and authenticate a carrier UDP packet. Empty payloads are valid.
pub fn decode_udp(auth: &Authenticator, packet: &[u8]) -> Result<DecodedDatagram, Error> {
    // A one-character domain endpoint takes five bytes; empty UDP payloads
    // remain valid. Do not assume the seven-byte IPv4 form is the shortest.
    if !(25..=protocol::MAX_UDP_PAYLOAD).contains(&packet.len()) {
        return Err(Error::Protocol);
    }
    let mut body = packet[12..].to_vec();
    let mut cipher =
        ChaCha20::new_from_slices(&auth.key, &packet[..12]).map_err(|_| Error::Protocol)?;
    cipher
        .try_apply_keystream(&mut body)
        .map_err(|_| Error::Protocol)?;
    let user_at = body.len() - 8;
    let user = u32::from_le_bytes(
        body[user_at..user_at + 4]
            .try_into()
            .map_err(|_| Error::Protocol)?,
    );
    let key = auth.users.get(&user).ok_or(Error::Auth)?;
    if !crypto::equal(
        &crypto::mac(key, &body[..body.len() - 4])[..4],
        &body[body.len() - 4..],
    ) {
        return Err(Error::Auth);
    }
    let (destination, consumed) = endpoint(&body[..user_at])?;
    Ok(DecodedDatagram {
        user_id: user as u64,
        destination,
        payload: body[consumed..user_at].to_vec(),
    })
}

/// SSR server UDP responses use the carrier key (not the ordinary user's key)
/// for the four-byte HMAC. The caller retains the authenticated association.
pub fn encode_udp(
    auth: &Authenticator,
    destination: &Endpoint,
    payload: &[u8],
) -> Result<Vec<u8>, Error> {
    auth.udp_responder().encode(destination, payload)
}

impl UdpResponder {
    pub fn encode(&self, destination: &Endpoint, payload: &[u8]) -> Result<Vec<u8>, Error> {
        let mut body = serialize_endpoint(destination)?;
        if 12 + body.len() + payload.len() + 4 > protocol::MAX_UDP_PAYLOAD {
            return Err(Error::Protocol);
        }
        body.extend_from_slice(payload);
        body.extend_from_slice(&crypto::mac(&self.key, &body)[..4]);
        let mut iv = [0; 12];
        rand::rng().fill_bytes(&mut iv);
        let mut cipher = ChaCha20::new((&self.key).into(), (&iv).into());
        cipher
            .try_apply_keystream(&mut body)
            .map_err(|_| Error::Protocol)?;
        let mut output = iv.to_vec();
        output.extend_from_slice(&body);
        Ok(output)
    }
}
