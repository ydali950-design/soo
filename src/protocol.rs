//! Trojan wire framing, following the published protocol. TLS is handled by rustls.
use crate::{
    Error,
    model::{Endpoint, Host, Transport},
};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

pub const MAX_UDP_PAYLOAD: usize = 65507;
pub struct Request {
    pub credential: String,
    pub transport: Transport,
    pub destination: Endpoint,
}
pub struct Datagram {
    pub destination: Endpoint,
    pub payload: Vec<u8>,
}

async fn crlf<R: AsyncRead + Unpin>(r: &mut R) -> Result<(), Error> {
    if r.read_u16().await? != 0x0d0a {
        return Err(Error::Protocol);
    }
    Ok(())
}
pub async fn read_request<R: AsyncRead + Unpin>(r: &mut R) -> Result<Request, Error> {
    let mut auth = [0u8; 56];
    r.read_exact(&mut auth).await?;
    if !auth
        .iter()
        .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(c))
    {
        return Err(Error::Protocol);
    }
    crlf(r).await?;
    let transport = match r.read_u8().await? {
        1 => Transport::Tcp,
        3 => Transport::Udp,
        _ => return Err(Error::Protocol),
    };
    let destination = read_endpoint(r).await?;
    crlf(r).await?;
    if transport == Transport::Tcp && destination.port == 0 {
        return Err(Error::Protocol);
    }
    Ok(Request {
        credential: String::from_utf8(auth.to_vec()).map_err(|_| Error::Protocol)?,
        transport,
        destination,
    })
}
pub async fn read_endpoint<R: AsyncRead + Unpin>(r: &mut R) -> Result<Endpoint, Error> {
    let host = match r.read_u8().await? {
        1 => Host::Ip(IpAddr::V4(Ipv4Addr::from(r.read_u32().await?))),
        4 => {
            let mut v = [0u8; 16];
            r.read_exact(&mut v).await?;
            Host::Ip(IpAddr::V6(Ipv6Addr::from(v)))
        }
        3 => {
            let n = r.read_u8().await? as usize;
            if n == 0 {
                return Err(Error::Protocol);
            }
            let mut v = vec![0; n];
            r.read_exact(&mut v).await?;
            let s = String::from_utf8(v).map_err(|_| Error::Protocol)?;
            match s.parse::<IpAddr>() {
                Ok(ip) => Host::Ip(ip),
                Err(_) => {
                    if !valid_domain(&s) {
                        return Err(Error::Protocol);
                    }
                    Host::Name(s)
                }
            }
        }
        _ => return Err(Error::Protocol),
    };
    Ok(Endpoint {
        host,
        port: r.read_u16().await?,
    })
}
pub fn valid_domain(s: &str) -> bool {
    if s.is_empty() || !s.is_ascii() {
        return false;
    }
    let name = s.strip_suffix('.').unwrap_or(s);
    name.len() <= 253
        && !name.is_empty()
        && name.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && label
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || c == b'-')
                && !label.starts_with('-')
                && !label.ends_with('-')
        })
}
pub async fn read_datagram<R: AsyncRead + Unpin>(r: &mut R) -> Result<Datagram, Error> {
    let destination = read_endpoint(r).await?;
    let n = r.read_u16().await? as usize;
    if destination.port == 0 || n > MAX_UDP_PAYLOAD {
        return Err(Error::Protocol);
    }
    crlf(r).await?;
    let mut payload = vec![0; n];
    r.read_exact(&mut payload).await?;
    Ok(Datagram {
        destination,
        payload,
    })
}
pub async fn write_endpoint<W: AsyncWrite + Unpin>(w: &mut W, e: &Endpoint) -> Result<(), Error> {
    match &e.host {
        Host::Ip(IpAddr::V4(ip)) => {
            w.write_u8(1).await?;
            w.write_all(&ip.octets()).await?;
        }
        Host::Ip(IpAddr::V6(ip)) => {
            w.write_u8(4).await?;
            w.write_all(&ip.octets()).await?;
        }
        Host::Name(name) => {
            if !valid_domain(name) {
                return Err(Error::Protocol);
            }
            w.write_u8(3).await?;
            w.write_u8(name.len() as u8).await?;
            w.write_all(name.as_bytes()).await?;
        }
    }
    w.write_u16(e.port).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn textual_ip_addresses_are_checked_as_ips() {
        for name in ["127.0.0.1", "::ffff:127.0.0.1", "2001:db8::1"] {
            let mut raw = vec![3, name.len() as u8];
            raw.extend_from_slice(name.as_bytes());
            raw.extend_from_slice(&443u16.to_be_bytes());
            assert_eq!(
                read_endpoint(&mut raw.as_slice()).await.unwrap().host,
                Host::Ip(name.parse().unwrap())
            );
        }
    }
    #[tokio::test]
    async fn fragmented_request_keeps_payload() {
        let (mut tx, mut rx) = tokio::io::duplex(8);
        let sender = tokio::spawn(async move {
            let raw = [
                b"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\r\n".as_slice(),
                &[1, 1, 127, 0, 0, 1, 1, 187],
                b"\r\nPAYLOAD",
            ]
            .concat();
            for b in raw {
                tx.write_u8(b).await.unwrap();
            }
        });
        let r = read_request(&mut rx).await.unwrap();
        assert_eq!(r.destination.port, 443);
        assert_eq!(r.transport, Transport::Tcp);
        let mut payload = Vec::new();
        rx.read_to_end(&mut payload).await.unwrap();
        assert_eq!(payload, b"PAYLOAD");
        sender.await.unwrap();
    }
    #[tokio::test]
    async fn udp_placeholder_and_multiple_frames() {
        let mut raw = [
            b"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\r\n".as_slice(),
            &[3, 1, 0, 0, 0, 0, 0, 0],
            b"\r\n",
        ]
        .concat();
        let frame = [1, 127, 0, 0, 1, 0, 53, 0, 2, 13, 10, 42, 43];
        raw.extend_from_slice(&frame);
        raw.extend_from_slice(&frame);
        let mut input = raw.as_slice();
        let r = read_request(&mut input).await.unwrap();
        assert_eq!(r.destination.port, 0);
        for _ in 0..2 {
            assert_eq!(read_datagram(&mut input).await.unwrap().payload, [42, 43]);
        }
        assert!(input.is_empty());
    }
    #[tokio::test]
    async fn invalid_headers_and_truncation_fail() {
        for tail in [
            vec![1, 8],
            vec![1, 3, 0],
            vec![1, 1, 127, 0, 0, 1, 0, 80, 10, 10],
        ] {
            let raw = [
                b"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\r\n".as_slice(),
                &tail,
            ]
            .concat();
            assert!(read_request(&mut raw.as_slice()).await.is_err());
        }
    }
    #[tokio::test]
    async fn endpoint_v6_and_domain_roundtrip() {
        for host in [
            Host::Ip("2001:db8::1".parse().unwrap()),
            Host::Name("example.test".into()),
        ] {
            let e = Endpoint { host, port: 443 };
            let mut bytes = Vec::new();
            write_endpoint(&mut bytes, &e).await.unwrap();
            assert_eq!(read_endpoint(&mut bytes.as_slice()).await.unwrap(), e);
        }
    }
}
