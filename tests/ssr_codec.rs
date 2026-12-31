//! Protocol boundary tests. UDP golden bytes were produced independently with
//! Python hashlib/hmac and cryptography's ChaCha20 implementation.
use aes::{
    Aes128,
    cipher::{BlockEncrypt, KeyInit},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use chacha20::{
    ChaCha20,
    cipher::{KeyIvInit, StreamCipher, StreamCipherSeek},
};
use hmac::{Hmac, Mac};
use md5::{Digest, Md5};
use sha1::Sha1;
use soo::{
    Error,
    model::{Endpoint, Host},
    ssr::{self, Authenticator, Carrier, Identity, ReplayCache},
    wire::{BoxIo, Channel, Session},
};
use std::{
    io,
    pin::Pin,
    sync::{Arc, Mutex},
    task::{Context, Poll},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, DuplexStream, ReadBuf},
    task::JoinHandle,
    time::timeout,
};

const CARRIER: &str = "fixture-carrier";
const PASSWORD: &str = "fixture-user";
const GOLDEN: &str = "000102030405060708090a0b6eaed80c5b5f80f18cc199bbc98d6265008b05e3ca255577e3a4caeaf9e05ce0d627a1";
fn carrier_key() -> [u8; 32] {
    hex::decode("383f6fa3932b32e8a05d87873f5ebe7b0e54606c2c4bf810bf29b46bdf2c8749")
        .unwrap()
        .try_into()
        .unwrap()
}
fn user_key() -> [u8; 20] {
    Sha1::digest(PASSWORD.as_bytes()).into()
}
fn mac(key: &[u8], bytes: &[u8]) -> [u8; 20] {
    let mut m = <Hmac<Sha1> as Mac>::new_from_slice(key).unwrap();
    m.update(bytes);
    m.finalize().into_bytes().into()
}
fn auth() -> Authenticator {
    Authenticator::new(
        Carrier {
            password: CARRIER.into(),
        },
        vec![Identity {
            user_id: 77,
            password: PASSWORD.into(),
        }],
    )
    .unwrap()
}
fn destination() -> Endpoint {
    Endpoint {
        host: Host::Name("example.test".into()),
        port: 443,
    }
}

#[test]
fn independent_udp_golden_and_real_identity() {
    let packet = hex::decode(GOLDEN).unwrap();
    let decoded = ssr::decode_udp(&auth(), &packet).unwrap();
    assert_eq!(decoded.user_id, 77);
    assert_eq!(decoded.destination, destination());
    assert_eq!(decoded.payload, b"udp-fixture");
}

#[test]
fn udp_empty_payload_and_one_character_domain_are_valid() {
    let mut body = vec![3, 1, b'a', 0, 53];
    body.extend_from_slice(&77u32.to_le_bytes());
    body.extend_from_slice(&mac(&user_key(), &body)[..4]);
    let iv = [6; 12];
    ChaCha20::new((&carrier_key()).into(), (&iv).into()).apply_keystream(&mut body);
    let mut packet = iv.to_vec();
    packet.extend_from_slice(&body);
    assert_eq!(packet.len(), 25);
    let decoded = ssr::decode_udp(&auth(), &packet).unwrap();
    assert_eq!(
        decoded.destination,
        Endpoint {
            host: Host::Name("a".into()),
            port: 53
        }
    );
    assert!(decoded.payload.is_empty());
}

#[test]
fn udp_tampering_unknown_identity_and_truncation_fail() {
    let packet = hex::decode(GOLDEN).unwrap();
    for length in 0..packet.len() {
        assert!(ssr::decode_udp(&auth(), &packet[..length]).is_err());
    }
    for offset in 0..packet.len() {
        let mut changed = packet.clone();
        changed[offset] ^= 1;
        assert!(ssr::decode_udp(&auth(), &changed).is_err());
    }
    let empty = Authenticator::new(
        Carrier {
            password: CARRIER.into(),
        },
        vec![],
    )
    .unwrap();
    assert!(matches!(ssr::decode_udp(&empty, &packet), Err(Error::Auth)));
    let wrong = Authenticator::new(
        Carrier {
            password: CARRIER.into(),
        },
        vec![Identity {
            user_id: 77,
            password: "different".into(),
        }],
    )
    .unwrap();
    assert!(matches!(ssr::decode_udp(&wrong, &packet), Err(Error::Auth)));
    assert!(ssr::decode_udp(&auth(), &vec![0; 65508]).is_err());
}

#[test]
fn udp_response_uses_carrier_mac_and_fresh_iv() {
    let first = ssr::encode_udp(&auth(), &destination(), b"response").unwrap();
    let second = ssr::encode_udp(&auth(), &destination(), b"response").unwrap();
    assert_ne!(&first[..12], &second[..12]);
    let mut plain = first[12..].to_vec();
    ChaCha20::new_from_slices(&carrier_key(), &first[..12])
        .unwrap()
        .apply_keystream(&mut plain);
    let n = plain.len();
    assert_eq!(&plain[n - 4..], &mac(&carrier_key(), &plain[..n - 4])[..4]);
    assert_ne!(&plain[n - 4..], &mac(&user_key(), &plain[..n - 4])[..4]);
    assert!(plain[..n - 4].ends_with(b"response"));
    assert!(ssr::encode_udp(&auth(), &destination(), &vec![0; 65507]).is_err());
    assert!(
        ssr::encode_udp(
            &auth(),
            &Endpoint {
                host: Host::Name("bad name".into()),
                port: 443
            },
            b""
        )
        .is_err()
    );
    assert!(
        ssr::encode_udp(
            &auth(),
            &Endpoint {
                host: Host::Ip("127.0.0.1".parse().unwrap()),
                port: 0
            },
            b""
        )
        .is_err()
    );
}

#[test]
fn identity_validation_has_no_uid_truncation_or_carrier_fallback() {
    for id in [0, u32::MAX as u64 + 1] {
        assert!(
            Authenticator::new(
                Carrier {
                    password: CARRIER.into()
                },
                vec![Identity {
                    user_id: id,
                    password: PASSWORD.into()
                }]
            )
            .is_err()
        );
    }
    let identity = Identity {
        user_id: 77,
        password: PASSWORD.into(),
    };
    assert!(
        Authenticator::new(
            Carrier {
                password: CARRIER.into()
            },
            vec![identity.clone(), identity]
        )
        .is_err()
    );
    assert!(ReplayCache::new(0).is_err());
}

fn record(kind: u8, body: &[u8]) -> Vec<u8> {
    let mut out = vec![kind, 3, 3];
    out.extend_from_slice(&(body.len() as u16).to_be_bytes());
    out.extend_from_slice(body);
    out
}
async fn read_record(client: &mut DuplexStream) -> (u8, Vec<u8>) {
    let mut header = [0; 5];
    client.read_exact(&mut header).await.unwrap();
    let mut body = vec![0; u16::from_be_bytes([header[3], header[4]]) as usize];
    client.read_exact(&mut body).await.unwrap();
    (header[0], body)
}

#[derive(Default)]
struct ReadTrace {
    requests: Vec<(usize, usize)>,
    dropped: bool,
    zero_write_once: bool,
    flush_pending_once: bool,
    flush_error_once: bool,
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
        this.trace
            .lock()
            .unwrap()
            .requests
            .push((requested, out.filled().len() - before));
        result
    }
}
impl AsyncWrite for TracedIo {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        if std::mem::take(&mut this.trace.lock().unwrap().zero_write_once) {
            return Poll::Ready(Ok(0));
        }
        Pin::new(&mut this.inner).poll_write(cx, bytes)
    }
    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        {
            let mut trace = this.trace.lock().unwrap();
            if std::mem::take(&mut trace.flush_pending_once) {
                cx.waker().wake_by_ref();
                return Poll::Pending;
            }
            if std::mem::take(&mut trace.flush_error_once) {
                return Poll::Ready(Err(io::ErrorKind::Interrupted.into()));
            }
        }
        Pin::new(&mut this.inner).poll_flush(cx)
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

struct Fixture {
    timestamp: u32,
    connection: u32,
    user: u32,
    inner_mac_bad: bool,
    padding_bad: bool,
    finish_bad: bool,
    hello_nonce: u32,
    coalesced: bool,
    capacity: usize,
    trace: Arc<Mutex<ReadTrace>>,
}
impl Fixture {
    fn valid(n: u32) -> Self {
        Self {
            timestamp: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_secs() as u32,
            connection: n,
            user: 77,
            inner_mac_bad: false,
            padding_bad: false,
            finish_bad: false,
            hello_nonce: n,
            coalesced: false,
            capacity: 65536,
            trace: Arc::default(),
        }
    }
}

async fn start(
    auth: Authenticator,
    fixture: &Fixture,
    initial: &[u8],
    followup: &[u8],
) -> (JoinHandle<Result<Session, Error>>, DuplexStream) {
    let (server, mut client) = tokio::io::duplex(fixture.capacity);
    let server = TracedIo {
        inner: server,
        trace: fixture.trace.clone(),
    };
    let task = tokio::spawn(async move { ssr::accept(Box::new(server), &auth).await });
    let mut key = carrier_key().to_vec();
    key.extend_from_slice(&[9; 32]);
    let mut random = vec![17; 22];
    random[..4].copy_from_slice(&Fixture::valid(0).timestamp.to_be_bytes());
    random[4..8].copy_from_slice(&fixture.hello_nonce.to_le_bytes());
    random.extend_from_slice(&mac(&key, &random)[..10]);
    let mut hello = vec![3, 3];
    hello.extend_from_slice(&random);
    hello.push(32);
    hello.extend_from_slice(&[9; 32]);
    hello.extend_from_slice(&[0, 2, 0xc0, 0x2f, 1, 0, 0, 0]);
    let mut handshake = vec![1, 0];
    handshake.extend_from_slice(&(hello.len() as u16).to_be_bytes());
    handshake.extend_from_slice(&hello);
    let mut encoded = record(0x16, &handshake);
    encoded[2] = 1;
    for byte in encoded {
        client.write_u8(byte).await.unwrap();
    }
    // Verify server authentication independently, including the complete
    // ServerHello + ChangeCipherSpec + Finished transcript MAC.
    let (kind, hello) = read_record(&mut client).await;
    assert_eq!(kind, 0x16);
    assert_eq!(&hello[28..38], &mac(&key, &hello[6..28])[..10]);
    let mut server_transcript = record(kind, &hello);
    let (kind, ccs) = read_record(&mut client).await;
    server_transcript.extend_from_slice(&record(kind, &ccs));
    assert_eq!((kind, ccs), (0x14, vec![1]));
    let (kind, finished) = read_record(&mut client).await;
    assert_eq!(kind, 0x16);
    server_transcript.extend_from_slice(&record(kind, &finished));
    let n = server_transcript.len();
    assert_eq!(
        &server_transcript[n - 10..],
        &mac(&key, &server_transcript[..n - 10])[..10]
    );
    let mut finished = vec![0x14, 3, 3, 0, 1, 1, 0x16, 3, 3, 0, 32];
    finished.extend_from_slice(&[3; 22]);
    finished.extend_from_slice(&mac(&key, &finished)[..10]);
    if fixture.finish_bad {
        let n = finished.len();
        finished[n - 1] ^= 1;
    }
    if fixture.finish_bad {
        client.write_all(&finished).await.unwrap();
        return (task, client);
    }
    let iv = [5; 12];
    let mut mac_key = iv.to_vec();
    mac_key.extend_from_slice(&carrier_key());
    let mut header = fixture.timestamp.to_le_bytes().to_vec();
    header.extend_from_slice(&11u32.to_le_bytes());
    header.extend_from_slice(&fixture.connection.to_le_bytes());
    header.extend_from_slice(&((35 + initial.len()) as u16).to_le_bytes());
    header.extend_from_slice(&(if fixture.padding_bad { 65535u16 } else { 0 }).to_le_bytes());
    let aes_key = Md5::digest((STANDARD.encode(user_key()) + "auth_aes128_sha1").as_bytes());
    let aes = Aes128::new(&aes_key);
    let mut block = <[u8; 16]>::try_from(header.as_slice()).unwrap().into();
    aes.encrypt_block(&mut block);
    let mut plaintext = vec![0x55];
    plaintext.extend_from_slice(&mac(&mac_key, &plaintext)[..6]);
    let mut user_header = fixture.user.to_le_bytes().to_vec();
    user_header.extend_from_slice(&block);
    user_header.extend_from_slice(&mac(&mac_key, &user_header)[..4]);
    plaintext.extend_from_slice(&user_header);
    plaintext.extend_from_slice(initial);
    plaintext.extend_from_slice(&mac(&user_key(), &plaintext)[..4]);
    if fixture.inner_mac_bad {
        let n = plaintext.len();
        plaintext[n - 1] ^= 1;
    }
    plaintext.extend_from_slice(followup);
    let mut cipher = ChaCha20::new((&carrier_key()).into(), (&iv).into());
    cipher.apply_keystream(&mut plaintext);
    let mut encrypted = iv.to_vec();
    encrypted.extend_from_slice(&plaintext);
    if fixture.coalesced {
        // One write joins the authenticated Finished and several application records.
        for slice in encrypted.chunks(17) {
            finished.extend_from_slice(&record(0x17, slice));
        }
        let _ = client.write_all(&finished).await;
    } else {
        client.write_all(&finished).await.unwrap();
        // Every IV/header can be fragmented across application records and bytes.
        for slice in encrypted.chunks(3) {
            for byte in record(0x17, slice) {
                if client.write_u8(byte).await.is_err() {
                    return (task, client);
                }
            }
        }
    }
    (task, client)
}

fn frame(sequence: u32, payload: &[u8], long_padding: bool) -> Vec<u8> {
    let mut key = user_key().to_vec();
    key.extend_from_slice(&sequence.to_le_bytes());
    let padding = if long_padding { 300 } else { 1 };
    let mut output = ((payload.len() + 8 + padding) as u16)
        .to_le_bytes()
        .to_vec();
    output.extend_from_slice(&mac(&key, &output)[..2]);
    if long_padding {
        output.push(255);
        output.extend_from_slice(&(padding as u16).to_le_bytes());
        output.extend(std::iter::repeat_n(91, padding - 3));
    } else {
        output.push(1);
    }
    output.extend_from_slice(payload);
    output.extend_from_slice(&mac(&key, &output)[..4]);
    output
}

#[tokio::test]
async fn fragmented_iv_endpoint_and_long_padding_preserve_payload() {
    let raw = [
        vec![3, 12],
        b"example.test".to_vec(),
        443u16.to_be_bytes().to_vec(),
        b"first".to_vec(),
    ]
    .concat();
    let followup = [frame(1, &raw[2..], true), frame(2, b"second", false)].concat();
    let (task, _client) = start(auth(), &Fixture::valid(1), &raw[..2], &followup).await;
    let session = timeout(Duration::from_secs(3), task)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(session.user_id, 77);
    assert_eq!(session.destination, destination());
    let Channel::Tcp(mut channel) = session.channel else {
        panic!("tcp expected")
    };
    let mut payload = [0; 11];
    timeout(Duration::from_secs(3), channel.read_exact(&mut payload))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(&payload, b"firstsecond");
}

#[tokio::test]
async fn invalid_authentication_is_rejected() {
    let initial = [1, 127, 0, 0, 1, 0, 80];
    for mode in 0..5 {
        let mut fixture = Fixture::valid(30 + mode);
        match mode {
            0 => fixture.timestamp = fixture.timestamp.wrapping_sub(90000),
            1 => fixture.user = 78,
            2 => fixture.inner_mac_bad = true,
            3 => fixture.padding_bad = true,
            4 => fixture.finish_bad = true,
            _ => unreachable!(),
        };
        let (task, _client) = start(auth(), &fixture, &initial, &[]).await;
        assert!(
            timeout(Duration::from_secs(3), task)
                .await
                .unwrap()
                .unwrap()
                .is_err()
        );
    }
}

#[tokio::test]
async fn shared_replay_cache_survives_authenticator_refresh() {
    let shared = Arc::new(ReplayCache::default_shared());
    let make = || {
        Authenticator::with_replay_cache(
            Carrier {
                password: CARRIER.into(),
            },
            vec![Identity {
                user_id: 77,
                password: PASSWORD.into(),
            }],
            shared.clone(),
        )
        .unwrap()
    };
    let first = Fixture::valid(110);
    let (task, _client) = start(make(), &first, &[1, 127, 0, 0, 1, 0, 80], &[]).await;
    assert!(task.await.unwrap().is_ok());
    // A fresh outer TLS hello cannot make an already accepted inner session new.
    let mut again = Fixture::valid(110);
    again.hello_nonce = 111;
    let (task, _client) = start(make(), &again, &[1, 127, 0, 0, 1, 0, 80], &[]).await;
    assert!(matches!(task.await.unwrap(), Err(Error::Auth)));
}

#[tokio::test]
async fn truncated_record_and_authenticated_frame_corruption_fail() {
    let (server, mut client) = tokio::io::duplex(64);
    let task = tokio::spawn(async move { ssr::accept(Box::new(server), &auth()).await });
    client.write_all(&[0x16, 3, 1, 0, 80, 1, 0]).await.unwrap();
    client.shutdown().await.unwrap();
    assert!(task.await.unwrap().is_err());
    let mut invalid = frame(1, b"bad-data", false);
    let n = invalid.len();
    invalid[n - 1] ^= 1;
    let (task, _client) = start(
        auth(),
        &Fixture::valid(100),
        &[1, 127, 0, 0, 1, 0, 80],
        &invalid,
    )
    .await;
    let session = task.await.unwrap().unwrap();
    let Channel::Tcp(mut channel) = session.channel else {
        panic!("TCP expected")
    };
    assert!(channel.read_u8().await.is_err());
}

#[tokio::test]
async fn cancelled_reads_keep_partial_record_and_auth_frame_state() {
    let initial = [1, 127, 0, 0, 1, 0, 80];
    let (task, mut client) = start(auth(), &Fixture::valid(120), &initial, &[]).await;
    let session = task.await.unwrap().unwrap();
    let Channel::Tcp(mut channel) = session.channel else {
        panic!("TCP expected")
    };
    let iv = [5; 12];
    let mut cipher = ChaCha20::new((&carrier_key()).into(), (&iv).into());
    cipher.seek((35 + initial.len()) as u64);
    let mut first = frame(1, b"one", false);
    cipher.apply_keystream(&mut first);
    let record = record(0x17, &first);
    client.write_all(&record[..3]).await.unwrap();
    assert!(
        timeout(Duration::from_millis(10), channel.read_u8())
            .await
            .is_err()
    );
    client.write_all(&record[3..7]).await.unwrap();
    assert!(
        timeout(Duration::from_millis(10), channel.read_u8())
            .await
            .is_err()
    );
    client.write_all(&record[7..]).await.unwrap();
    let mut bytes = [0; 3];
    channel.read_exact(&mut bytes).await.unwrap();
    assert_eq!(&bytes, b"one");
    let mut second = frame(2, b"two", false);
    cipher.apply_keystream(&mut second);
    client.write_all(&record_bytes(&second[..2])).await.unwrap();
    assert!(
        timeout(Duration::from_millis(10), channel.read_u8())
            .await
            .is_err()
    );
    client.write_all(&record_bytes(&second[2..])).await.unwrap();
    channel.read_exact(&mut bytes).await.unwrap();
    assert_eq!(&bytes, b"two");
}

fn record_bytes(payload: &[u8]) -> Vec<u8> {
    record(0x17, payload)
}

#[tokio::test]
async fn coalesced_finished_and_records_retain_small_payload_and_release_session() {
    let mut fixture = Fixture::valid(130);
    fixture.coalesced = true;
    let initial = [&[1, 127, 0, 0, 1, 0, 80][..], b"one"].concat();
    let (task, mut client) = start(auth(), &fixture, &initial, &frame(1, b"two", false)).await;
    let session = timeout(Duration::from_secs(3), task)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let Channel::Tcp(mut channel) = session.channel else {
        panic!("TCP expected")
    };
    let before = fixture.trace.lock().unwrap().requests.len();
    let mut payload = [0; 6];
    timeout(Duration::from_secs(3), channel.read_exact(&mut payload))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(&payload, b"onetwo");
    // Followup records were already prefetched while accepting the inner user header.
    assert_eq!(fixture.trace.lock().unwrap().requests.len(), before);
    {
        let trace = fixture.trace.lock().unwrap();
        let at = trace
            .requests
            .iter()
            .position(|&(requested, _)| requested == 16 * 1024)
            .unwrap();
        // Fixture ClientHello is 84 bytes and Finished is 43 bytes, read without prefetch.
        assert_eq!(
            trace.requests[..at]
                .iter()
                .map(|(_, read)| read)
                .sum::<usize>(),
            127
        );
        assert_eq!(
            trace.requests[at..]
                .iter()
                .filter(|(_, read)| *read > 0)
                .count(),
            1
        );
        assert!(!trace.dropped);
    }
    client.shutdown().await.unwrap();
    assert_eq!(channel.read(&mut [0; 1]).await.unwrap(), 0);
    channel.write_all(b"reply after peer EOF").await.unwrap();
    channel.shutdown().await.unwrap();
    let (kind, ack) = read_record(&mut client).await;
    assert_eq!(kind, 0x17);
    let mut cipher = ChaCha20::new_from_slices(&carrier_key(), &ack[..12]).unwrap();
    let mut ack = ack[12..].to_vec();
    cipher.apply_keystream(&mut ack);
    assert_eq!(ack, frame(1, b"", false));
    let (kind, mut reply) = read_record(&mut client).await;
    assert_eq!(kind, 0x17);
    cipher.apply_keystream(&mut reply);
    assert_eq!(reply, frame(2, b"reply after peer EOF", false));
    assert_eq!(client.read(&mut [0; 1]).await.unwrap(), 0);
    drop(channel);
    assert!(fixture.trace.lock().unwrap().dropped);
}

#[tokio::test]
async fn prefetch_is_absent_on_outer_failure_and_released_on_inner_failure() {
    for outer_failure in [true, false] {
        let mut fixture = Fixture::valid(140);
        fixture.coalesced = true;
        fixture.finish_bad = outer_failure;
        fixture.inner_mac_bad = !outer_failure;
        let (task, _client) = start(auth(), &fixture, &[1, 127, 0, 0, 1, 0, 80], &[]).await;
        assert!(
            timeout(Duration::from_secs(3), task)
                .await
                .unwrap()
                .unwrap()
                .is_err()
        );
        let trace = fixture.trace.lock().unwrap();
        assert_eq!(
            trace
                .requests
                .iter()
                .any(|&(requested, _)| requested == 16 * 1024),
            !outer_failure
        );
        assert!(trace.dropped);
    }
}

#[tokio::test]
async fn buffered_control_ack_resumes_backpressure_before_small_request() {
    let mut fixture = Fixture::valid(150);
    fixture.capacity = 7;
    let initial = [1, 127, 0, 0, 1, 0, 80];
    let (task, mut client) = timeout(
        Duration::from_secs(3),
        start(auth(), &fixture, &initial, &[]),
    )
    .await
    .unwrap();
    // The authentication ACK exceeds the raw capacity and must be drained before accept completes.
    let (kind, ack) = timeout(Duration::from_secs(3), read_record(&mut client))
        .await
        .unwrap();
    assert_eq!((kind, ack.len()), (0x17, 21));
    let session = timeout(Duration::from_secs(3), task)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let Channel::Tcp(mut channel) = session.channel else {
        panic!("TCP expected")
    };
    let mut cipher = ChaCha20::new((&carrier_key()).into(), (&[5; 12]).into());
    cipher.seek((35 + initial.len()) as u64);
    let mut frames = [frame(1, b"", false), frame(2, b"one", false)].concat();
    cipher.apply_keystream(&mut frames);
    let encoded = record(0x17, &frames);
    let (sent, pending) = tokio::join!(
        client.write_all(&encoded),
        timeout(Duration::from_millis(10), channel.read_u8())
    );
    sent.unwrap();
    assert!(pending.is_err());
    let mut payload = [0; 3];
    let (ack, read) = timeout(Duration::from_secs(3), async {
        tokio::join!(read_record(&mut client), channel.read_exact(&mut payload))
    })
    .await
    .unwrap();
    assert_eq!((ack.0, ack.1.len()), (0x17, 9));
    read.unwrap();
    assert_eq!(&payload, b"one");
}

async fn downlink(fixture: &Fixture) -> (BoxIo, DuplexStream, ChaCha20) {
    let (task, mut client) = start(auth(), fixture, &[1, 127, 0, 0, 1, 0, 80], &[]).await;
    let (kind, mut ack) = read_record(&mut client).await;
    assert_eq!((kind, ack.len()), (0x17, 21));
    let mut cipher = ChaCha20::new_from_slices(&carrier_key(), &ack[..12]).unwrap();
    cipher.apply_keystream(&mut ack[12..]);
    assert_eq!(&ack[12..], frame(1, &[], false));
    let Channel::Tcp(channel) = task.await.unwrap().unwrap().channel else {
        panic!("TCP expected")
    };
    (channel, client, cipher)
}

#[tokio::test]
async fn cancelled_partial_flush_preserves_full_and_short_downlink_records() {
    timeout(Duration::from_secs(5), async {
        let mut fixture = Fixture::valid(160);
        fixture.capacity = 7;
        let (mut channel, mut client, mut cipher) = downlink(&fixture).await;
        let data: Vec<_> = (0..16_200).map(|n| (n % 251) as u8).collect();
        assert_eq!(channel.write(&data).await.unwrap(), 8100);
        let mut wire = vec![0; 7];
        tokio::select! {
            result = channel.flush() => panic!("flush completed before the peer drained: {result:?}"),
            result = client.read_exact(&mut wire) => { result.unwrap(); }
        }
        // Drop the in-flight flush, then resume it while the peer reads the rest.
        tokio::join!(
            async {
                channel.flush().await.unwrap();
                channel.write_all(&data[8100..]).await.unwrap();
                channel.write_all(b"s").await.unwrap();
                channel.write_all(&data[..8101]).await.unwrap();
                channel.shutdown().await.unwrap();
            },
            async { client.read_to_end(&mut wire).await.unwrap() }
        );
        let mut expected = Vec::new();
        for (i, part) in [&data[..8100], &data[8100..], b"s", &data[..8100], &data[8100..8101]]
            .into_iter()
            .enumerate()
        {
            let mut body = frame(i as u32 + 2, part, false);
            cipher.apply_keystream(&mut body);
            expected.extend(record(0x17, &body));
        }
        assert_eq!(wire.len(), expected.len());
        assert!(wire == expected);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn cancelled_write_preserves_three_unflushed_downlink_frames() {
    timeout(Duration::from_secs(5), async {
        let mut fixture = Fixture::valid(162);
        fixture.capacity = 7;
        let (mut channel, mut client, mut cipher) = downlink(&fixture).await;
        let parts: [&[u8]; 4] = [b"one", b"two", b"three", b"replacement"];
        // Fill all three pending buffers without flushing or reading from the peer.
        for part in &parts[..3] {
            assert_eq!(channel.write(part).await.unwrap(), part.len());
        }
        let mut wire = vec![0; fixture.capacity];
        tokio::select! {
            biased;
            result = channel.write(b"cancelled") => panic!("write bypassed backpressure: {result:?}"),
            result = client.read_exact(&mut wire) => { result.unwrap(); }
        }
        // Cancel the blocked write after a partial record reaches the peer.
        tokio::join!(
            async {
                channel.write_all(parts[3]).await.unwrap();
                channel.shutdown().await.unwrap();
            },
            async { client.read_to_end(&mut wire).await.unwrap() }
        );
        let mut expected = Vec::new();
        for (i, part) in parts.into_iter().enumerate() {
            let mut body = frame(i as u32 + 2, part, false);
            cipher.apply_keystream(&mut body);
            expected.extend(record(0x17, &body));
        }
        assert_eq!(wire, expected);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn read_control_ack_follows_three_queued_data_frames_after_cancellation() {
    timeout(Duration::from_secs(5), async {
        let mut fixture = Fixture::valid(163);
        fixture.capacity = 7;
        let (mut channel, mut client, mut cipher) = downlink(&fixture).await;
        let parts: [&[u8]; 3] = [b"first", b"second", b"third"];
        for part in parts {
            assert_eq!(channel.write(part).await.unwrap(), part.len());
        }
        let mut incoming_cipher = ChaCha20::new((&carrier_key()).into(), (&[5; 12]).into());
        incoming_cipher.seek((35 + 7) as u64);
        let mut incoming = [frame(1, &[], false), frame(2, b"one", false)].concat();
        incoming_cipher.apply_keystream(&mut incoming);
        // One record lets the read side reach the control ACK before blocking
        // on the opposite direction, even with a seven-byte raw capacity.
        let encoded = record(0x17, &incoming);
        let mut expected = Vec::new();
        for (index, part) in parts.into_iter().chain([&[][..]]).enumerate() {
            let mut body = frame(index as u32 + 2, part, false);
            cipher.apply_keystream(&mut body);
            expected.extend(record(0x17, &body));
        }
        let mut wire = vec![0; expected.len()];
        // Cancel only after the control read has emitted an observed raw
        // prefix; do not infer progress from a wall-clock timeout.
        tokio::select! {
            biased;
            result = channel.read_u8() => panic!("read bypassed ACK backpressure: {result:?}"),
            _ = async {
                client.write_all(&encoded).await.unwrap();
                client.read_exact(&mut wire[..fixture.capacity]).await.unwrap();
            } => {}
        }
        let mut payload = [0; 3];
        let (read, received) = tokio::join!(
            channel.read_exact(&mut payload),
            client.read_exact(&mut wire[fixture.capacity..])
        );
        read.unwrap();
        received.unwrap();
        assert_eq!(&payload, b"one");
        assert_eq!(wire, expected);
        tokio::join!(
            async {
                channel.write_all(b"reply").await.unwrap();
                channel.shutdown().await.unwrap();
            },
            async {
                let (kind, mut body) = read_record(&mut client).await;
                assert_eq!(kind, 0x17);
                cipher.apply_keystream(&mut body);
                assert_eq!(body, frame(6, b"reply", false));
                assert_eq!(client.read(&mut [0; 1]).await.unwrap(), 0);
            }
        );
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn raw_flush_pending_and_error_are_propagated_without_replaying_wire() {
    timeout(Duration::from_secs(3), async {
        let fixture = Fixture::valid(164);
        let (mut channel, mut client, mut cipher) = downlink(&fixture).await;
        channel.write_all(b"one").await.unwrap();
        {
            let mut trace = fixture.trace.lock().unwrap();
            trace.flush_pending_once = true;
            trace.flush_error_once = true;
        }
        std::future::poll_fn(|cx| {
            assert!(Pin::new(&mut channel).poll_flush(cx).is_pending());
            Poll::Ready(())
        })
        .await;
        assert_eq!(
            channel.flush().await.unwrap_err().kind(),
            io::ErrorKind::Interrupted
        );
        channel.flush().await.unwrap();
        channel.write_all(b"two").await.unwrap();
        channel.shutdown().await.unwrap();
        let mut wire = Vec::new();
        client.read_to_end(&mut wire).await.unwrap();
        let mut expected = Vec::new();
        for (sequence, payload) in [(2, b"one"), (3, b"two")] {
            let mut body = frame(sequence, payload, false);
            cipher.apply_keystream(&mut body);
            expected.extend(record(0x17, &body));
        }
        assert_eq!(wire, expected);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn cancelled_flush_at_record_header_frame_body_and_tag_boundaries_resumes() {
    timeout(Duration::from_secs(5), async {
        for (index, capacity) in [1, 4, 5, 6, 10, 77].into_iter().enumerate() {
            let mut fixture = Fixture::valid(180 + index as u32);
            fixture.capacity = capacity;
            let (mut channel, mut client, mut cipher) = downlink(&fixture).await;
            let payload = [37; 64];
            channel.write_all(&payload).await.unwrap();
            let mut wire = vec![0; capacity];
            tokio::select! {
                result = channel.flush() => panic!("flush bypassed partial write: {result:?}"),
                result = client.read_exact(&mut wire) => { result.unwrap(); }
            }
            tokio::join!(
                async {
                    channel.flush().await.unwrap();
                    channel.shutdown().await.unwrap();
                },
                async { client.read_to_end(&mut wire).await.unwrap() }
            );
            let mut body = frame(2, &payload, false);
            cipher.apply_keystream(&mut body);
            assert_eq!(wire, record(0x17, &body));
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn downlink_propagates_zero_write_and_peer_loss() {
    timeout(Duration::from_secs(3), async {
        let fixture = Fixture::valid(161);
        let (mut channel, mut client, mut cipher) = downlink(&fixture).await;
        fixture.trace.lock().unwrap().zero_write_once = true;
        channel.write_all(b"one").await.unwrap();
        assert_eq!(
            channel.flush().await.unwrap_err().kind(),
            io::ErrorKind::WriteZero
        );
        channel.flush().await.unwrap();
        let (kind, mut body) = read_record(&mut client).await;
        assert_eq!(kind, 0x17);
        cipher.apply_keystream(&mut body);
        assert_eq!(body, frame(2, b"one", false));
        channel.write_all(b"two").await.unwrap();
        drop(client);
        assert_eq!(
            channel.flush().await.unwrap_err().kind(),
            io::ErrorKind::BrokenPipe
        );
    })
    .await
    .unwrap();
}
