use super::*;
use std::{
    io,
    pin::Pin,
    sync::Arc,
    task::{Context, Poll},
    time::Duration,
};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, DuplexStream, ReadBuf};
include!("vectors.rs");
const TIME: u64 = 1_700_000_000;
const UUID: [u8; 16] = [
    0, 0x11, 0x22, 0x33, 0x44, 0x55, 0x46, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff,
];
fn auth(cache: Arc<ReplayCache>) -> Authenticator {
    Authenticator::new(vec![Identity::new(7, UUID).unwrap()], cache).unwrap()
}
fn hex(s: &str) -> Vec<u8> {
    hex::decode(s).unwrap()
}
async fn fixture(case: &Case) -> Result<wire::Session, Error> {
    let (mut client, server) = tokio::io::duplex(65536);
    let mut bytes = hex(case.header);
    bytes.extend(hex(case.body));
    bytes.extend(hex(case.next));
    bytes.extend(hex(case.close));
    client.write_all(&bytes).await.unwrap();
    accept_clock(Box::new(server), &auth(Arc::default()), || Ok(TIME)).await
}

#[derive(Default)]
struct ReadTrace {
    requests: Vec<usize>,
    bytes: usize,
    dropped: bool,
}
struct TracedIo {
    inner: DuplexStream,
    trace: Arc<Mutex<ReadTrace>>,
}
impl AsyncRead for TracedIo {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        out: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        let requested = out.remaining();
        let before = out.filled().len();
        let result = Pin::new(&mut this.inner).poll_read(cx, out);
        let mut trace = this.trace.lock().unwrap();
        trace.requests.push(requested);
        trace.bytes += out.filled().len() - before;
        result
    }
}
impl AsyncWrite for TracedIo {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.get_mut().inner).poll_write(cx, bytes)
    }
    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().inner).poll_flush(cx)
    }
    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().inner).poll_shutdown(cx)
    }
}
impl Drop for TracedIo {
    fn drop(&mut self) {
        self.trace.lock().unwrap().dropped = true;
    }
}

#[tokio::test]
async fn authenticated_tcp_udp_reads_preserve_record_boundaries() {
    for name in ["aes_tcp_padded", "chacha_tcp_padded", "aes_udp_padded"] {
        let case = CASES.iter().find(|c| c.name == name).unwrap();
        let (mut client, server) = tokio::io::duplex(65536);
        let header = hex(case.header);
        let bytes = [
            header.clone(),
            hex(case.body),
            hex(case.next),
            hex(case.close),
        ]
        .concat();
        client.write_all(&bytes).await.unwrap();
        let trace = Arc::new(Mutex::new(ReadTrace::default()));
        let server = TracedIo {
            inner: server,
            trace: trace.clone(),
        };
        let session = accept_clock(Box::new(server), &auth(Arc::default()), || Ok(TIME))
            .await
            .unwrap();
        assert_eq!(trace.lock().unwrap().bytes, header.len());
        assert!(!trace.lock().unwrap().requests.contains(&(16 * 1024)));
        match session.channel {
            Channel::Tcp(mut stream) => {
                let mut first = [0; 11];
                stream.read_exact(&mut first).await.unwrap();
                assert_eq!(&first, b"wire-vector");
                assert_eq!(
                    trace.lock().unwrap().bytes,
                    header.len() + hex(case.body).len()
                );
                let mut rest = Vec::new();
                stream.read_to_end(&mut rest).await.unwrap();
                assert_eq!(rest, b"next");
                assert_eq!(trace.lock().unwrap().bytes, bytes.len());
                assert!(!trace.lock().unwrap().requests.contains(&(16 * 1024)));
                assert!(!trace.lock().unwrap().dropped);
                drop(stream);
            }
            Channel::Udp { mut reader, writer } => {
                assert_eq!(reader.read_packet().await.unwrap().unwrap(), b"wire-vector");
                assert_eq!(reader.read_packet().await.unwrap().unwrap(), b"next");
                assert!(reader.read_packet().await.unwrap().is_none());
                assert!(!trace.lock().unwrap().requests.contains(&(16 * 1024)));
                drop((reader, writer));
            }
        }
        assert!(trace.lock().unwrap().dropped);
    }
}
#[tokio::test]
async fn independent_vectors_tcp_udp_plain_masked_padded() {
    for case in CASES.iter().filter(|c| !c.name.starts_with("none_")) {
        let session = fixture(case)
            .await
            .unwrap_or_else(|_| panic!("{} handshake", case.name));
        assert_eq!(session.user_id, 7);
        let dest = match session.destination.host {
            Host::Name(name) => format!("{name}:{}", session.destination.port),
            Host::Ip(ip) => std::net::SocketAddr::new(ip, session.destination.port).to_string(),
        };
        assert_eq!(dest, case.target);
        assert_eq!(
            session.transport,
            if case.udp {
                Transport::Udp
            } else {
                Transport::Tcp
            }
        );
        match session.channel {
            Channel::Tcp(mut stream) => {
                let mut data = Vec::new();
                stream.read_to_end(&mut data).await.unwrap();
                assert_eq!(data, b"wire-vectornext", "{}", case.name);
            }
            Channel::Udp { mut reader, .. } => {
                let first = reader.read_packet().await.unwrap().unwrap();
                let second = reader.read_packet().await.unwrap().unwrap();
                assert!(reader.read_packet().await.unwrap().is_none());
                assert!(reader.read_packet().await.unwrap().is_none());
                assert_eq!(first, b"wire-vector");
                assert_eq!(second, b"next");
            }
        }
    }
}
#[tokio::test]
async fn unencrypted_ciphers_are_rejected() {
    for case in CASES.iter().filter(|c| c.name.starts_with("none_")) {
        assert!(matches!(fixture(case).await, Err(Error::Protocol)));
    }
}
#[test]
fn replay_window_capacity_clock_rollback_and_snapshot_refresh() {
    let cache = Arc::new(ReplayCache::new(2).unwrap());
    assert!(cache.admit(&[1; 16], &[2; 16], TIME + 120, TIME).is_ok());
    assert!(
        cache
            .admit(&[1; 16], &[2; 16], TIME + 120, TIME + 240)
            .is_err()
    );
    assert!(
        cache
            .admit(&[1; 16], &[2; 16], TIME + 120, TIME + 241)
            .is_err()
    );
    assert!(
        cache
            .admit(&[1; 16], &[3; 16], TIME + 240, TIME + 240)
            .is_err()
    );
    let cache = Arc::new(ReplayCache::new(2).unwrap());
    assert!(cache.admit(&[1; 16], &[2; 16], TIME - 120, TIME).is_ok());
    assert!(cache.admit(&[3; 16], &[2; 16], TIME + 120, TIME).is_ok());
    assert!(cache.admit(&[4; 16], &[2; 16], TIME, TIME).is_err());
    assert!(cache.admit(&[4; 16], &[2; 16], TIME + 1, TIME + 1).is_ok());
    let _updated = auth(cache.clone());
    assert!(
        cache
            .admit(&[3; 16], &[2; 16], TIME + 120, TIME + 1)
            .is_err()
    );
}
#[test]
fn concurrent_replay_is_admitted_once() {
    let cache = Arc::new(ReplayCache::default());
    let count = std::thread::scope(|scope| {
        let mut jobs = Vec::new();
        for _ in 0..8 {
            let cache = cache.clone();
            jobs.push(scope.spawn(move || cache.admit(&[1; 16], &[2; 16], TIME, TIME).is_ok()));
        }
        jobs.into_iter()
            .filter_map(|j| j.join().ok())
            .filter(|ok| *ok)
            .count()
    });
    assert_eq!(count, 1);
}
fn decoded_header(case: &Case) -> Vec<u8> {
    let wire = hex(case.header);
    let command = crypto::command_key(&UUID);
    let key = kdf(
        &command,
        &[b"VMess Header AEAD Key", &wire[..16], &wire[34..42]],
    );
    let nonce = kdf(
        &command,
        &[b"VMess Header AEAD Nonce", &wire[..16], &wire[34..42]],
    );
    let mut header = wire[42..].to_vec();
    crypto::open(&key[..16], &nonce[..12], &wire[..16], &mut header).unwrap();
    header
}
fn header_with_text_host(name: &str, command: u8) -> Vec<u8> {
    let case = CASES.iter().find(|c| c.name == "aes_tcp_plain").unwrap();
    let mut header = decoded_header(case)[..41].to_vec();
    header[35] &= 0x0f;
    header[37] = command;
    header[38..40].copy_from_slice(&443u16.to_be_bytes());
    header[40] = 2;
    header.push(u8::try_from(name.len()).unwrap());
    header.extend_from_slice(name.as_bytes());
    header.extend_from_slice(&crypto::fnv(&header).to_be_bytes());
    header
}
#[test]
fn textual_ip_headers_are_normalized_and_domains_remain_names() {
    for command in [1, 2] {
        for name in [
            "127.0.0.1",
            "192.0.2.44",
            "::ffff:192.0.2.44",
            "2001:db8::1",
        ] {
            let parsed = Header::parse(&header_with_text_host(name, command)).unwrap();
            assert_eq!(parsed.destination.host, Host::Ip(name.parse().unwrap()));
            assert_eq!(parsed.destination.port, 443);
        }
        for name in ["a", "example.invalid", "WWW.Example.Invalid."] {
            let parsed = Header::parse(&header_with_text_host(name, command)).unwrap();
            assert_eq!(parsed.destination.host, Host::Name(name.into()));
        }
        for name in [
            "",
            "bad/name",
            "[2001:db8::1]",
            "not:an:ip",
            "-invalid.test",
        ] {
            assert!(Header::parse(&header_with_text_host(name, command)).is_err());
        }
    }
}
#[test]
fn textual_ip_headers_match_ip_routes_for_tcp_and_udp() {
    for (name, rule) in [
        ("192.0.2.44", "ip:192.0.2.0/24"),
        ("2001:db8::1", "ip:2001:db8::/32"),
        ("::ffff:192.0.2.44", "ip:::ffff:192.0.2.0/120"),
    ] {
        let routes = crate::routing::RouteTable::parse(&format!(
            "enable=true\n[[routes]]\nrules=['{rule}']\n[[routes.Outs]]\ntype='redirect'\nserver='198.51.100.9'\nport=8443\n"
        )).unwrap();
        for command in [1, 2] {
            let header = Header::parse(&header_with_text_host(name, command)).unwrap();
            let outbound = routes
                .choose(
                    &header.destination,
                    header.transport,
                    7,
                    "192.0.2.8".parse().unwrap(),
                )
                .unwrap();
            assert_eq!(
                outbound.target,
                Endpoint {
                    host: Host::Ip("198.51.100.9".parse().unwrap()),
                    port: 8443,
                }
            );
        }
    }
}
#[test]
fn unsupported_options_addresses_commands_and_checksum_are_rejected() {
    let case = CASES.iter().find(|c| c.name == "aes_tcp_plain").unwrap();
    let original = decoded_header(case);
    for (offset, value) in [
        (0, 2),
        (34, 0),
        (34, 0x15),
        (34, 0x09),
        (34, 0x03),
        (34, 0x21),
        (35, 5),
        (36, 1),
        (37, 3),
        (40, 9),
    ] {
        let mut h = original.clone();
        h[offset] = value;
        let n = h.len();
        let checksum = crypto::fnv(&h[..n - 4]);
        h[n - 4..].copy_from_slice(&checksum.to_be_bytes());
        assert!(Header::parse(&h).is_err());
    }
    let mut invalid = original.clone();
    invalid[10] ^= 1;
    assert!(Header::parse(&invalid).is_err());
    for n in 0..original.len() {
        assert!(Header::parse(&original[..n]).is_err());
    }
}
#[tokio::test]
async fn authenticated_header_corruption_and_replay_fail() {
    let case = CASES.iter().find(|c| c.name == "aes_tcp_plain").unwrap();
    let auth = auth(Arc::default());
    for index in [0, 16, 34, 50] {
        let (mut client, server) = tokio::io::duplex(4096);
        let mut bytes = hex(case.header);
        bytes[index] ^= 1;
        client.write_all(&bytes).await.unwrap();
        drop(client);
        assert!(
            accept_clock(Box::new(server), &auth, || Ok(TIME))
                .await
                .is_err()
        );
    }
    for success in [true, false] {
        let (mut client, server) = tokio::io::duplex(4096);
        client.write_all(&hex(case.header)).await.unwrap();
        assert_eq!(
            accept_clock(Box::new(server), &auth, || Ok(TIME))
                .await
                .is_ok(),
            success
        );
    }
}
#[tokio::test]
async fn canceled_partial_frame_read_resumes_and_eof_retains_write_half() {
    let case = CASES.iter().find(|c| c.name == "aes_tcp_padded").unwrap();
    let (mut client, server) = tokio::io::duplex(4096);
    client.write_all(&hex(case.header)).await.unwrap();
    let session = accept_clock(Box::new(server), &auth(Arc::default()), || Ok(TIME))
        .await
        .unwrap();
    let Channel::Tcp(mut stream) = session.channel else {
        panic!()
    };
    let body = hex(case.body);
    client.write_all(&body[..1]).await.unwrap();
    let mut output = [0; 11];
    assert!(
        tokio::time::timeout(Duration::from_millis(10), stream.read_exact(&mut output))
            .await
            .is_err()
    );
    client.write_all(&body[1..8]).await.unwrap();
    assert!(
        tokio::time::timeout(Duration::from_millis(10), stream.read_exact(&mut output))
            .await
            .is_err()
    );
    client.write_all(&body[8..]).await.unwrap();
    stream.read_exact(&mut output).await.unwrap();
    assert_eq!(&output, b"wire-vector");
    client.write_all(&hex(case.next)).await.unwrap();
    client.write_all(&hex(case.close)).await.unwrap();
    let mut rest = Vec::new();
    stream.read_to_end(&mut rest).await.unwrap();
    assert_eq!(&rest, b"next");
    stream.write_all(b"response after peer EOF").await.unwrap();
    stream.flush().await.unwrap();
    stream.shutdown().await.unwrap();
    let mut response = Vec::new();
    client.read_to_end(&mut response).await.unwrap();
    assert!(response.len() > 38 + 16);
}
#[tokio::test]
async fn corrupted_body_is_error_and_remains_failed() {
    let case = CASES.iter().find(|c| c.name == "aes_tcp_plain").unwrap();
    let (mut client, server) = tokio::io::duplex(4096);
    client.write_all(&hex(case.header)).await.unwrap();
    let session = accept_clock(Box::new(server), &auth(Arc::default()), || Ok(TIME))
        .await
        .unwrap();
    let Channel::Tcp(mut stream) = session.channel else {
        panic!()
    };
    let mut body = hex(case.body);
    body[5] ^= 1;
    client.write_all(&body).await.unwrap();
    let mut output = [0; 64];
    assert!(stream.read(&mut output).await.is_err());
    assert!(stream.read(&mut output).await.is_err());
}
