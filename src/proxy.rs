use crate::{
    Error,
    config::{ProxyProtocolConfig, ProxyProtocolMode},
};
use std::net::{IpAddr, SocketAddr};
use tokio::{io::AsyncReadExt, net::TcpStream};

const V2_SIGNATURE: [u8; 12] = *b"\r\n\r\n\0\r\nQUIT\n";
const V1_LIMIT: usize = 108;
const V2_LIMIT: usize = 4096;

pub async fn read_source(
    stream: &mut TcpStream,
    peer: SocketAddr,
    config: &ProxyProtocolConfig,
) -> Result<SocketAddr, Error> {
    if config.mode == ProxyProtocolMode::Disabled {
        return Ok(peer);
    }
    if !trusted(peer.ip(), config) {
        return Err(Error::ProxyProtocolUntrusted);
    }
    match stream.read_u8().await? {
        b'P' => {
            let line = read_v1(stream).await?;
            parse_v1(&line, peer).ok_or(Error::ProxyProtocol)
        }
        b'\r' => {
            let bytes = read_v2(stream).await?;
            parse_v2(&bytes, peer, false).ok_or(Error::ProxyProtocol)
        }
        _ => Err(Error::ProxyProtocol),
    }
}

/// PROXY v2 datagrams carry one complete header per packet. The reply is sent
/// to the real transport peer; the asserted source is used only for policy.
pub fn datagram_source<'a>(
    bytes: &'a [u8],
    peer: SocketAddr,
    config: &ProxyProtocolConfig,
) -> Result<(SocketAddr, &'a [u8]), Error> {
    if config.mode == ProxyProtocolMode::Disabled {
        return Ok((peer, bytes));
    }
    if !trusted(peer.ip(), config) {
        return Err(Error::ProxyProtocolUntrusted);
    }
    if bytes.len() < 16 {
        return Err(Error::ProxyProtocol);
    }
    let size = 16 + u16::from_be_bytes([bytes[14], bytes[15]]) as usize;
    if size > V2_LIMIT || size > bytes.len() {
        return Err(Error::ProxyProtocol);
    }
    let source = parse_v2(&bytes[..size], peer, true).ok_or(Error::ProxyProtocol)?;
    Ok((source, &bytes[size..]))
}

async fn read_v1(stream: &mut TcpStream) -> Result<Vec<u8>, Error> {
    let mut out = Vec::with_capacity(V1_LIMIT);
    out.push(b'P');
    for _ in 1..V1_LIMIT {
        let byte = stream.read_u8().await?;
        out.push(byte);
        if out.ends_with(b"\r\n") {
            return Ok(out);
        }
    }
    Err(Error::ProxyProtocol)
}

async fn read_v2(stream: &mut TcpStream) -> Result<Vec<u8>, Error> {
    let mut prefix = [0u8; 16];
    prefix[0] = b'\r';
    stream.read_exact(&mut prefix[1..]).await?;
    if prefix[..12] != V2_SIGNATURE {
        return Err(Error::ProxyProtocol);
    }
    let len = u16::from_be_bytes([prefix[14], prefix[15]]) as usize;
    if len > V2_LIMIT - 16 {
        return Err(Error::ProxyProtocol);
    }
    let mut out = prefix.to_vec();
    out.resize(16 + len, 0);
    stream.read_exact(&mut out[16..]).await?;
    Ok(out)
}

fn trusted(ip: IpAddr, config: &ProxyProtocolConfig) -> bool {
    config
        .trusted_cidrs
        .iter()
        .any(|cidr| cidr.contains(&ip) || cidr.contains(&crate::users::canonical_ip(ip)))
}

fn parse_v1(line: &[u8], peer: SocketAddr) -> Option<SocketAddr> {
    let line = std::str::from_utf8(line.strip_suffix(b"\r\n")?).ok()?;
    let mut parts = line.split(' ');
    if parts.next()? != "PROXY" {
        return None;
    }
    let family = parts.next()?;
    if family == "UNKNOWN" {
        return Some(peer);
    }
    if family != "TCP4" && family != "TCP6" {
        return None;
    }
    let source: IpAddr = parts.next()?.parse().ok()?;
    let destination: IpAddr = parts.next()?.parse().ok()?;
    let source_port = parse_port(parts.next()?)?;
    let _destination_port = parse_port(parts.next()?)?;
    if parts.next().is_some()
        || source.is_ipv4() != (family == "TCP4")
        || destination.is_ipv4() != source.is_ipv4()
    {
        return None;
    }
    Some(SocketAddr::new(source, source_port))
}

fn parse_port(raw: &str) -> Option<u16> {
    if raw.is_empty() || !raw.bytes().all(|v| v.is_ascii_digit()) {
        return None;
    }
    raw.parse().ok()
}

fn parse_v2(bytes: &[u8], peer: SocketAddr, datagram: bool) -> Option<SocketAddr> {
    if bytes.len() < 16 || bytes[..12] != V2_SIGNATURE {
        return None;
    }
    let family = bytes[13];
    let len = u16::from_be_bytes([bytes[14], bytes[15]]) as usize;
    if bytes.len() != 16 + len {
        return None;
    }
    if bytes[12] == 0x20 {
        return Some(peer);
    }
    if bytes[12] != 0x21 {
        return None;
    }
    if family & 0x0f != if datagram { 2 } else { 1 } {
        return None;
    }
    match family >> 4 {
        1 if len >= 12 => {
            let source = IpAddr::from([bytes[16], bytes[17], bytes[18], bytes[19]]);
            let port = u16::from_be_bytes([bytes[24], bytes[25]]);
            Some(SocketAddr::new(source, port))
        }
        2 if len >= 36 => {
            let mut ip = [0u8; 16];
            ip.copy_from_slice(&bytes[16..32]);
            let port = u16::from_be_bytes([bytes[48], bytes[49]]);
            Some(SocketAddr::new(IpAddr::from(ip), port))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::AsyncWriteExt;
    use tokio::net::TcpListener;

    fn cfg(mode: ProxyProtocolMode) -> ProxyProtocolConfig {
        ProxyProtocolConfig {
            mode,
            trusted_cidrs: vec!["127.0.0.0/8".parse().unwrap()],
        }
    }

    #[test]
    fn v2_transport_family_length_and_payload() {
        let peer = "127.0.0.1:4567".parse().unwrap();
        let mut packet = V2_SIGNATURE.to_vec();
        packet.extend_from_slice(&[
            0x21, 0x12, 0, 12, 192, 0, 2, 7, 198, 51, 100, 1, 4, 210, 1, 187,
        ]);
        let header = packet.clone();
        packet.extend_from_slice(b"payload");
        let (source, body) =
            datagram_source(&packet, peer, &cfg(ProxyProtocolMode::Required)).unwrap();
        assert_eq!(source, "192.0.2.7:1234".parse().unwrap());
        assert_eq!(body, b"payload");
        assert!(parse_v2(&header, peer, false).is_none());
        assert!(datagram_source(&packet[..20], peer, &cfg(ProxyProtocolMode::Required)).is_err());
        let mut tcp = header;
        tcp[13] = 0x11;
        assert_eq!(parse_v2(&tcp, peer, false), Some(source));
        assert!(datagram_source(&tcp, peer, &cfg(ProxyProtocolMode::Required)).is_err());
        assert_eq!(
            datagram_source(b"plain", peer, &cfg(ProxyProtocolMode::Disabled)).unwrap(),
            (peer, b"plain".as_slice())
        );
    }

    #[tokio::test]
    async fn parses_v1_and_preserves_payload() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let client = tokio::spawn(async move {
            let mut s = TcpStream::connect(addr).await.unwrap();
            s.write_all(b"PROXY TCP4 192.0.2.7 198.51.100.1 1234 443\r\nhello")
                .await
                .unwrap();
        });
        let (mut server, peer) = listener.accept().await.unwrap();
        let source = read_source(&mut server, peer, &cfg(ProxyProtocolMode::Required))
            .await
            .unwrap();
        assert_eq!(source, "192.0.2.7:1234".parse().unwrap());
        let mut body = [0u8; 5];
        server.read_exact(&mut body).await.unwrap();
        assert_eq!(&body, b"hello");
        client.await.unwrap();
    }

    #[tokio::test]
    async fn rejects_untrusted_header() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let client = tokio::spawn(async move {
            let mut s = TcpStream::connect(addr).await.unwrap();
            s.write_all(b"PROXY TCP4 192.0.2.7 198.51.100.1 1234 443\r\n")
                .await
                .unwrap();
        });
        let (mut server, peer) = listener.accept().await.unwrap();
        let error = read_source(
            &mut server,
            peer,
            &ProxyProtocolConfig {
                mode: ProxyProtocolMode::Required,
                trusted_cidrs: vec!["192.0.2.0/24".parse().unwrap()],
            },
        )
        .await
        .unwrap_err();
        assert!(matches!(error, Error::ProxyProtocolUntrusted));
        client.await.unwrap();
    }
}
