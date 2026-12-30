use crate::{
    Error,
    config::{ProxyProtocolConfig, ProxyProtocolMode},
    wire::BoxIo,
};
use std::{
    io,
    net::{IpAddr, SocketAddr},
    pin::Pin,
    task::{Context, Poll},
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, ReadBuf},
    net::TcpStream,
};

const V1_SIGNATURE: &[u8] = b"PROXY ";
const V2_SIGNATURE: [u8; 12] = *b"\r\n\r\n\0\r\nQUIT\n";
const V1_LIMIT: usize = 108;
const V2_LIMIT: usize = 4096;

/// Recognize at most one inbound header. The caller's handshake deadline also
/// covers the optional signature probe and the remaining header read.
pub async fn accept_stream(
    mut stream: TcpStream,
    peer: SocketAddr,
    config: &ProxyProtocolConfig,
) -> Result<(SocketAddr, BoxIo), Error> {
    if config.mode != ProxyProtocolMode::Optional {
        let source = read_source(&mut stream, peer, config).await?;
        return Ok((source, Box::new(stream)));
    }

    // Read only while bytes can still form one of the two complete signatures.
    // A mismatch (including EOF) is direct traffic, with every byte replayed.
    let mut prefix = Vec::with_capacity(V2_SIGNATURE.len());
    let is_header = loop {
        let mut byte = [0];
        if stream.read(&mut byte).await? == 0 {
            break false;
        }
        prefix.push(byte[0]);
        if prefix == V1_SIGNATURE || prefix == V2_SIGNATURE {
            break true;
        }
        if !V1_SIGNATURE.starts_with(&prefix) && !V2_SIGNATURE.starts_with(&prefix) {
            break false;
        }
    };
    if !is_header {
        return Ok((
            peer,
            Box::new(PrefixedStream {
                stream,
                prefix,
                position: 0,
            }),
        ));
    }
    // Once a full signature is present, source-list rejection or a malformed
    // header must never be reinterpreted as application traffic.
    if !source_allowed(peer.ip(), config) {
        return Err(Error::ProxyProtocolUntrusted);
    }
    let source = if prefix == V1_SIGNATURE {
        parse_v1(&read_v1(&mut stream, &prefix).await?, peer)
    } else {
        parse_v2(&read_v2(&mut stream, &prefix).await?, peer, false)
    }
    .ok_or(Error::ProxyProtocol)?;
    Ok((source, Box::new(stream)))
}

/// Disabled/required entry point for callers retaining ownership of a socket.
/// Optional mode needs `accept_stream` so consumed direct bytes can be replayed.
pub async fn read_source(
    stream: &mut TcpStream,
    peer: SocketAddr,
    config: &ProxyProtocolConfig,
) -> Result<SocketAddr, Error> {
    if config.mode == ProxyProtocolMode::Disabled {
        return Ok(peer);
    }
    if config.mode == ProxyProtocolMode::Optional {
        return Err(Error::Config);
    }
    if !source_allowed(peer.ip(), config) {
        return Err(Error::ProxyProtocolUntrusted);
    }
    match stream.read_u8().await? {
        b'P' => {
            let line = read_v1(stream, b"P").await?;
            parse_v1(&line, peer).ok_or(Error::ProxyProtocol)
        }
        b'\r' => {
            let bytes = read_v2(stream, b"\r").await?;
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
    if config.mode == ProxyProtocolMode::Disabled
        || (config.mode == ProxyProtocolMode::Optional && !bytes.starts_with(&V2_SIGNATURE))
    {
        return Ok((peer, bytes));
    }
    if !source_allowed(peer.ip(), config) {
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

struct PrefixedStream {
    stream: TcpStream,
    prefix: Vec<u8>,
    position: usize,
}

impl AsyncRead for PrefixedStream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        if buf.remaining() == 0 {
            return Poll::Ready(Ok(()));
        }
        let this = self.get_mut();
        if this.position < this.prefix.len() {
            let length = (this.prefix.len() - this.position).min(buf.remaining());
            buf.put_slice(&this.prefix[this.position..this.position + length]);
            this.position += length;
            return Poll::Ready(Ok(()));
        }
        Pin::new(&mut this.stream).poll_read(cx, buf)
    }
}

impl AsyncWrite for PrefixedStream {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.get_mut().stream).poll_write(cx, buf)
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().stream).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().stream).poll_shutdown(cx)
    }

    fn is_write_vectored(&self) -> bool {
        self.stream.is_write_vectored()
    }

    fn poll_write_vectored(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.get_mut().stream).poll_write_vectored(cx, bufs)
    }
}

async fn read_v1(stream: &mut TcpStream, prefix: &[u8]) -> Result<Vec<u8>, Error> {
    let mut out = Vec::with_capacity(V1_LIMIT);
    out.extend_from_slice(prefix);
    for _ in prefix.len()..V1_LIMIT {
        let byte = stream.read_u8().await?;
        out.push(byte);
        if out.ends_with(b"\r\n") {
            return Ok(out);
        }
    }
    Err(Error::ProxyProtocol)
}

async fn read_v2(stream: &mut TcpStream, consumed: &[u8]) -> Result<Vec<u8>, Error> {
    let mut prefix = [0u8; 16];
    prefix[..consumed.len()].copy_from_slice(consumed);
    stream.read_exact(&mut prefix[consumed.len()..]).await?;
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

fn source_allowed(ip: IpAddr, config: &ProxyProtocolConfig) -> bool {
    // An omitted/empty list intentionally accepts headers from any source.
    // Configured lists preserve the previous restriction for all transports.
    config.trusted_cidrs.is_empty()
        || config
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
    use std::time::Duration;
    use tokio::io::AsyncWriteExt;
    use tokio::net::TcpListener;
    use tokio::time::{sleep, timeout};

    fn cfg(mode: ProxyProtocolMode) -> ProxyProtocolConfig {
        ProxyProtocolConfig {
            mode,
            trusted_cidrs: vec!["127.0.0.0/8".parse().unwrap()],
        }
    }

    async fn sockets() -> (TcpStream, TcpStream, SocketAddr) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let client = TcpStream::connect(listener.local_addr().unwrap())
            .await
            .unwrap();
        let (server, peer) = listener.accept().await.unwrap();
        (client, server, peer)
    }

    fn v2_ipv4(datagram: bool) -> Vec<u8> {
        let mut header = V2_SIGNATURE.to_vec();
        header.extend_from_slice(&[
            0x21,
            if datagram { 0x12 } else { 0x11 },
            0,
            12,
            192,
            0,
            2,
            7,
            198,
            51,
            100,
            1,
            4,
            210,
            1,
            187,
        ]);
        header
    }

    #[tokio::test]
    async fn empty_source_list_accepts_tcp_headers_from_any_family() {
        for mode in [ProxyProtocolMode::Optional, ProxyProtocolMode::Required] {
            let config = ProxyProtocolConfig {
                mode,
                trusted_cidrs: Vec::new(),
            };
            for peer in [
                "203.0.113.8:4567",
                "[2001:db8::8]:4567",
                "[::ffff:203.0.113.8]:4567",
            ] {
                for mut bytes in [
                    b"PROXY TCP4 192.0.2.7 198.51.100.1 1234 443\r\n".to_vec(),
                    v2_ipv4(false),
                ] {
                    let (mut client, server, _) = sockets().await;
                    bytes.extend_from_slice(b"body");
                    client.write_all(&bytes).await.unwrap();
                    client.shutdown().await.unwrap();
                    let (source, mut accepted) =
                        accept_stream(server, peer.parse().unwrap(), &config)
                            .await
                            .unwrap();
                    assert_eq!(source, "192.0.2.7:1234".parse().unwrap());
                    let mut body = Vec::new();
                    accepted.read_to_end(&mut body).await.unwrap();
                    assert_eq!(body, b"body");
                }
            }
            for bytes in [b"PROXY INVALID\r\n".to_vec(), v2_ipv4(true)] {
                let (mut client, server, peer) = sockets().await;
                client.write_all(&bytes).await.unwrap();
                client.shutdown().await.unwrap();
                assert!(matches!(
                    accept_stream(server, peer, &config).await.err().unwrap(),
                    Error::ProxyProtocol
                ));
            }
        }
    }

    #[test]
    fn empty_source_list_preserves_udp_header_validation_and_direct_mode() {
        let peer = "[2001:db8::8]:4567".parse().unwrap();
        let mut packet = v2_ipv4(true);
        packet.extend_from_slice(b"body");
        for mode in [ProxyProtocolMode::Optional, ProxyProtocolMode::Required] {
            let config = ProxyProtocolConfig {
                mode,
                trusted_cidrs: Vec::new(),
            };
            assert_eq!(
                datagram_source(&packet, peer, &config).unwrap(),
                ("192.0.2.7:1234".parse().unwrap(), b"body".as_slice())
            );
            for invalid in [V2_SIGNATURE.to_vec(), v2_ipv4(false), packet[..20].to_vec()] {
                assert!(matches!(
                    datagram_source(&invalid, peer, &config),
                    Err(Error::ProxyProtocol)
                ));
            }
            if mode == ProxyProtocolMode::Optional {
                assert_eq!(
                    datagram_source(b"direct", peer, &config).unwrap(),
                    (peer, b"direct".as_slice())
                );
            } else {
                assert!(matches!(
                    datagram_source(b"direct", peer, &config),
                    Err(Error::ProxyProtocol)
                ));
            }
        }
    }

    #[tokio::test]
    async fn optional_direct_prefixes_are_replayed_and_writes_are_forwarded() {
        let config = ProxyProtocolConfig {
            mode: ProxyProtocolMode::Optional,
            // Direct clients do not have to be trusted intermediaries.
            trusted_cidrs: vec!["192.0.2.0/24".parse().unwrap()],
        };
        let mut inputs = Vec::new();
        for signature in [V1_SIGNATURE, V2_SIGNATURE.as_slice()] {
            for length in 0..signature.len() {
                inputs.push(signature[..length].to_vec());
                let mut mismatch = signature[..=length].to_vec();
                mismatch[length] ^= 0x80;
                mismatch.extend_from_slice(b"application bytes");
                inputs.push(mismatch);
            }
        }
        for input in inputs {
            let (mut client, server, peer) = sockets().await;
            client.write_all(&input).await.unwrap();
            client.shutdown().await.unwrap();
            let (source, mut accepted) = accept_stream(server, peer, &config).await.unwrap();
            assert_eq!(source, peer);
            // Small reads exercise partial consumption of the replay buffer.
            let mut received = Vec::new();
            let mut buffer = [0; 2];
            loop {
                let size = accepted.read(&mut buffer).await.unwrap();
                if size == 0 {
                    break;
                }
                received.extend_from_slice(&buffer[..size]);
            }
            assert_eq!(received, input);
            accepted.write_all(b"reply").await.unwrap();
            accepted.flush().await.unwrap();
            accepted.shutdown().await.unwrap();
            let mut response = Vec::new();
            client.read_to_end(&mut response).await.unwrap();
            assert_eq!(response, b"reply");
        }
    }

    #[tokio::test]
    async fn optional_prefix_mismatch_does_not_wait_for_more_bytes_or_eof() {
        for payload in [
            b"PROXY!".as_slice(),
            b"\r\n\r\n\0\r\nQUIT!",
            b"\x16\x03\x03",
        ] {
            let (mut client, server, peer) = sockets().await;
            client.write_all(payload).await.unwrap();
            let (source, mut accepted) = timeout(
                Duration::from_secs(2),
                accept_stream(server, peer, &cfg(ProxyProtocolMode::Optional)),
            )
            .await
            .unwrap()
            .unwrap();
            assert_eq!(source, peer);
            let mut received = vec![0; payload.len()];
            timeout(Duration::from_secs(2), accepted.read_exact(&mut received))
                .await
                .unwrap()
                .unwrap();
            assert_eq!(received, payload);
            assert_eq!(
                timeout(Duration::from_secs(2), accepted.read(&mut []))
                    .await
                    .unwrap()
                    .unwrap(),
                0
            );
        }
    }

    #[tokio::test]
    async fn optional_and_required_headers_strip_once_preserving_source_and_payload() {
        let peer: SocketAddr = "[::ffff:127.0.0.1]:4567".parse().unwrap();
        let source: SocketAddr = "192.0.2.7:1234".parse().unwrap();
        let ipv6_source: SocketAddr = "[2001:db8::7]:1234".parse().unwrap();
        let mut ipv6 = V2_SIGNATURE.to_vec();
        ipv6.extend_from_slice(&[0x21, 0x21, 0, 36]);
        ipv6.extend_from_slice(
            &"2001:db8::7"
                .parse::<std::net::Ipv6Addr>()
                .unwrap()
                .octets(),
        );
        ipv6.extend_from_slice(
            &"2001:db8::1"
                .parse::<std::net::Ipv6Addr>()
                .unwrap()
                .octets(),
        );
        ipv6.extend_from_slice(&[4, 210, 1, 187]);
        let mut local = V2_SIGNATURE.to_vec();
        local.extend_from_slice(&[0x20, 0, 0, 3, 1, 2, 3]);
        let cases = [
            (
                b"PROXY TCP4 192.0.2.7 198.51.100.1 1234 443\r\n".to_vec(),
                source,
            ),
            (
                b"PROXY TCP6 2001:db8::7 2001:db8::1 1234 443\r\n".to_vec(),
                ipv6_source,
            ),
            (b"PROXY UNKNOWN ignored\r\n".to_vec(), peer),
            (v2_ipv4(false), source),
            (ipv6, ipv6_source),
            (local, peer),
        ];
        let payload = b"PROXY TCP4 203.0.113.7 198.51.100.1 4321 443\r\napplication bytes";
        for mode in [ProxyProtocolMode::Optional, ProxyProtocolMode::Required] {
            for (header, expected_source) in &cases {
                let (mut client, server, _) = sockets().await;
                let mut wire = header.clone();
                wire.extend_from_slice(payload);
                client.write_all(&wire).await.unwrap();
                client.shutdown().await.unwrap();
                let (source, mut accepted) = accept_stream(server, peer, &cfg(mode)).await.unwrap();
                assert_eq!(source, *expected_source);
                let mut received = Vec::new();
                accepted.read_to_end(&mut received).await.unwrap();
                assert_eq!(received, payload);
            }
        }
    }

    #[tokio::test]
    async fn optional_headers_can_be_fragmented_without_changing_the_payload() {
        for header in [
            b"PROXY TCP4 192.0.2.7 198.51.100.1 1234 443\r\n".to_vec(),
            v2_ipv4(false),
        ] {
            let (mut client, server, peer) = sockets().await;
            let writer = tokio::spawn(async move {
                for byte in header {
                    client.write_u8(byte).await.unwrap();
                    sleep(Duration::from_millis(1)).await;
                }
                client.write_all(b"payload").await.unwrap();
            });
            let (source, mut accepted) = timeout(
                Duration::from_secs(5),
                accept_stream(server, peer, &cfg(ProxyProtocolMode::Optional)),
            )
            .await
            .unwrap()
            .unwrap();
            assert_eq!(source, "192.0.2.7:1234".parse().unwrap());
            let mut received = Vec::new();
            accepted.read_to_end(&mut received).await.unwrap();
            assert_eq!(received, b"payload");
            writer.await.unwrap();
        }
    }

    #[tokio::test]
    async fn optional_complete_signatures_require_trust_before_reading_the_header() {
        let config = ProxyProtocolConfig {
            mode: ProxyProtocolMode::Optional,
            trusted_cidrs: vec!["192.0.2.0/24".parse().unwrap()],
        };
        for signature in [V1_SIGNATURE, V2_SIGNATURE.as_slice()] {
            let (mut client, server, peer) = sockets().await;
            client.write_all(signature).await.unwrap();
            // The sender stays open without sending the rest of the header.
            let error = timeout(Duration::from_secs(2), accept_stream(server, peer, &config))
                .await
                .unwrap()
                .err()
                .unwrap();
            assert!(matches!(error, Error::ProxyProtocolUntrusted));
        }
    }

    #[tokio::test]
    async fn optional_invalid_complete_headers_never_fall_back_to_direct() {
        let mut long_v1 = V1_SIGNATURE.to_vec();
        long_v1.resize(V1_LIMIT + 1, b'x');
        long_v1.extend_from_slice(b"\r\n");
        let mut wrong_version = v2_ipv4(false);
        wrong_version[12] = 0x11;
        let mut oversized_v2 = V2_SIGNATURE.to_vec();
        oversized_v2.extend_from_slice(&[0x21, 0x11, 0xff, 0xff]);
        let mut short_address = V2_SIGNATURE.to_vec();
        short_address.extend_from_slice(&[0x21, 0x11, 0, 0]);
        for header in [
            V1_SIGNATURE.to_vec(),
            b"PROXY INVALID\r\n".to_vec(),
            b"PROXY TCP4 ::1 198.51.100.1 1234 443\r\n".to_vec(),
            b"PROXY TCP4 192.0.2.7 198.51.100.1 -1 443\r\n".to_vec(),
            long_v1,
            V2_SIGNATURE.to_vec(),
            wrong_version,
            v2_ipv4(true),
            oversized_v2,
            short_address,
        ] {
            let (mut client, server, peer) = sockets().await;
            client.write_all(&header).await.unwrap();
            client.shutdown().await.unwrap();
            let error = accept_stream(server, peer, &cfg(ProxyProtocolMode::Optional))
                .await
                .err()
                .unwrap();
            assert!(matches!(error, Error::ProxyProtocol | Error::Io));
        }
    }

    #[tokio::test]
    async fn optional_probe_obeys_the_callers_deadline() {
        for prefix in [b"P".as_slice(), V1_SIGNATURE, V2_SIGNATURE.as_slice()] {
            let (mut client, server, peer) = sockets().await;
            client.write_all(prefix).await.unwrap();
            assert!(
                timeout(
                    Duration::from_millis(30),
                    accept_stream(server, peer, &cfg(ProxyProtocolMode::Optional)),
                )
                .await
                .is_err()
            );
        }
    }

    #[tokio::test]
    async fn old_optional_entry_rejects_without_consuming_and_disabled_passes_headers() {
        let payload = b"PROXY TCP4 192.0.2.7 198.51.100.1 1234 443\r\nbody";
        let (mut client, mut server, peer) = sockets().await;
        client.write_all(payload).await.unwrap();
        client.shutdown().await.unwrap();
        assert!(matches!(
            read_source(&mut server, peer, &cfg(ProxyProtocolMode::Optional)).await,
            Err(Error::Config)
        ));
        let (source, mut accepted) = accept_stream(server, peer, &cfg(ProxyProtocolMode::Disabled))
            .await
            .unwrap();
        assert_eq!(source, peer);
        let mut received = Vec::new();
        accepted.read_to_end(&mut received).await.unwrap();
        assert_eq!(received, payload);

        let (mut client, server, peer) = sockets().await;
        client.write_all(b"plain").await.unwrap();
        assert!(matches!(
            accept_stream(server, peer, &cfg(ProxyProtocolMode::Required))
                .await
                .err()
                .unwrap(),
            Error::ProxyProtocol
        ));
    }

    #[test]
    fn optional_datagrams_are_classified_per_packet_and_preserve_direct_bytes() {
        let peer = "127.0.0.1:4567".parse().unwrap();
        let config = cfg(ProxyProtocolMode::Optional);
        let mut packet = v2_ipv4(true);
        packet.extend_from_slice(b"payload");
        let mut local = V2_SIGNATURE.to_vec();
        local.extend_from_slice(&[0x20, 0, 0, 0]);
        local.extend_from_slice(b"local");
        for _ in 0..2 {
            assert_eq!(
                datagram_source(&packet, peer, &config).unwrap(),
                ("192.0.2.7:1234".parse().unwrap(), b"payload".as_slice())
            );
            assert_eq!(
                datagram_source(b"direct", peer, &config).unwrap(),
                (peer, b"direct".as_slice())
            );
            assert_eq!(
                datagram_source(&local, peer, &config).unwrap(),
                (peer, b"local".as_slice())
            );
        }
        let untrusted_peer = "203.0.113.8:6789".parse().unwrap();
        for length in 0..V2_SIGNATURE.len() {
            let bytes = &V2_SIGNATURE[..length];
            assert_eq!(
                datagram_source(bytes, untrusted_peer, &config).unwrap(),
                (untrusted_peer, bytes)
            );
        }
        assert_eq!(
            datagram_source(V1_SIGNATURE, untrusted_peer, &config).unwrap(),
            (untrusted_peer, V1_SIGNATURE)
        );
        assert!(matches!(
            datagram_source(&packet, untrusted_peer, &config),
            Err(Error::ProxyProtocolUntrusted)
        ));
        for invalid in [V2_SIGNATURE.to_vec(), v2_ipv4(false), packet[..20].to_vec()] {
            assert!(matches!(
                datagram_source(&invalid, peer, &config),
                Err(Error::ProxyProtocol)
            ));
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
