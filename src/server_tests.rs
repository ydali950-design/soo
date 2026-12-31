use super::*;
use std::{
    collections::VecDeque,
    future::Future,
    pin::Pin,
    sync::atomic::{AtomicUsize, Ordering},
    task::{Context, Poll},
};

#[tokio::test]
async fn wildcard_listener_accepts_ipv4_and_ipv6_for_tcp_and_ssr_udp() {
    let sockets = Listeners::bind("[::]:0".parse().unwrap(), InboundProtocol::Ssr).unwrap();
    let port = sockets.listener.local_addr().unwrap().port();
    let datagrams = sockets.datagrams.as_ref().unwrap();
    for ip in ["127.0.0.1", "::1"] {
        let target = SocketAddr::new(ip.parse().unwrap(), port);
        let _tcp = TcpStream::connect(target).await.unwrap();
        timeout(Duration::from_secs(2), sockets.listener.accept())
            .await
            .unwrap()
            .unwrap();
        let udp = UdpSocket::bind(SocketAddr::new(ip.parse().unwrap(), 0))
            .await
            .unwrap();
        udp.send_to(b"dual-stack", target).await.unwrap();
        let mut payload = [0; 16];
        let (size, source) = timeout(Duration::from_secs(2), datagrams.recv_from(&mut payload))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(&payload[..size], b"dual-stack");
        datagrams.send_to(&payload[..size], source).await.unwrap();
        let (size, _) = timeout(Duration::from_secs(2), udp.recv_from(&mut payload))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(&payload[..size], b"dual-stack");
    }
}

#[tokio::test]
async fn ssr_udp_bind_conflict_releases_partial_tcp_bind() {
    let occupied = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let address = occupied.local_addr().unwrap();
    assert!(Listeners::bind(address, InboundProtocol::Ssr).is_err());
    let tcp = TcpListener::bind(address).await.unwrap();
    drop((tcp, occupied));
    assert!(Listeners::bind(address, InboundProtocol::Ssr).is_ok());
}

#[tokio::test]
async fn udp_target_reaping_honors_the_selected_idle_timeout_and_releases_capacity() {
    let socket = Arc::new(UdpSocket::bind("127.0.0.1:0").await.unwrap());
    let address = socket.local_addr().unwrap();
    let budget = Arc::new(Semaphore::new(1));
    let permit = budget.clone().acquire_owned().await.unwrap();
    let task = tokio::spawn(async move {
        let _permit = permit;
        std::future::pending::<()>().await;
    });
    let mut sockets = HashMap::from([(
        (address, address),
        UdpTarget {
            socket,
            last: Arc::new(Mutex::new(Instant::now() - Duration::from_secs(70))),
            task,
        },
    )]);
    reap_udp_targets(&mut sockets, Duration::from_secs(120)).await;
    assert_eq!(sockets.len(), 1);
    assert_eq!(budget.available_permits(), 0);
    reap_udp_targets(&mut sockets, Duration::from_secs(60)).await;
    assert!(sockets.is_empty());
    assert_eq!(budget.available_permits(), 1);
}

// Like a framed protocol writer: write accepts into memory; flush reaches the socket.
struct BufferedFailure {
    accepted: usize,
    fail_at: usize,
}
impl AsyncWrite for BufferedFailure {
    fn poll_write(
        mut self: Pin<&mut Self>,
        _: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        let size = data.len().min(3);
        self.accepted += size;
        Poll::Ready(Ok(size))
    }
    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Poll::Ready(if self.accepted >= self.fail_at {
            Err(std::io::ErrorKind::BrokenPipe.into())
        } else {
            Ok(())
        })
    }
    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        self.poll_flush(cx)
    }
}

#[tokio::test]
async fn buffered_bytes_are_billed_only_after_each_successful_flush() {
    let users = Registry::default();
    let credential = "a".repeat(56);
    users
        .apply(
            crate::model::UserSnapshot::Active(vec![crate::model::User {
                id: 7,
                credential: credential.clone(),
                speed_mbps: 0.0,
                max_ips: 0,
                forbidden_ips: vec![],
                forbidden_ports: vec![],
                disconnect_ips: Default::default(),
            }]),
            0.0,
        )
        .unwrap();
    let lease = users
        .acquire(&credential, "127.0.0.1".parse().unwrap())
        .unwrap();
    for (fail_at, expected) in [(3, 0), (6, 3)] {
        let mut writer = BufferedFailure {
            accepted: 0,
            fail_at,
        };
        let meter = Meter::default();
        assert!(
            write_counted(
                &mut writer,
                b"abcdef",
                false,
                &lease,
                &meter,
                &Activity::new()
            )
            .await
            .is_err()
        );
        assert_eq!(meter.take(&[]).iter().map(|v| v.d).sum::<u64>(), expected);
    }
    let mut writer = BufferedFailure {
        accepted: 0,
        fail_at: 0,
    };
    assert!(
        write_counted(
            &mut writer,
            &[],
            false,
            &lease,
            &Meter::default(),
            &Activity::new()
        )
        .await
        .is_err()
    );
}

#[derive(Default)]
struct SsrFlushState {
    wire: Vec<u8>,
    fail_on: Option<usize>,
    data_flushes: usize,
    blocked: bool,
    release_failure: bool,
    failures: usize,
}
struct SsrFlushProbe(Arc<Mutex<SsrFlushState>>);
impl AsyncRead for SsrFlushProbe {
    fn poll_read(
        self: Pin<&mut Self>,
        _: &mut Context<'_>,
        _: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        panic!("writer accounting test must not read the transport")
    }
}
impl AsyncWrite for SsrFlushProbe {
    fn poll_write(
        self: Pin<&mut Self>,
        _: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        self.0.lock().unwrap().wire.extend_from_slice(bytes);
        Poll::Ready(Ok(bytes.len()))
    }
    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        let mut state = self.0.lock().unwrap();
        let Some(fail_on) = state.fail_on else {
            return Poll::Ready(Ok(()));
        };
        if !state.blocked {
            state.data_flushes += 1;
            if state.data_flushes != fail_on {
                return Poll::Ready(Ok(()));
            }
            state.blocked = true;
        }
        if !state.release_failure {
            cx.waker().wake_by_ref();
            return Poll::Pending;
        }
        state.blocked = false;
        state.fail_on = None;
        state.failures += 1;
        Poll::Ready(Err(std::io::ErrorKind::Interrupted.into()))
    }
    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        self.poll_flush(cx)
    }
}

#[tokio::test]
async fn ssr_writer_counts_only_segments_with_a_confirmed_raw_flush() {
    timeout(Duration::from_secs(3), async {
        for (fail_on, expected) in [(1, 0), (2, 8100)] {
            let state = Arc::new(Mutex::new(SsrFlushState::default()));
            let mut writer = crate::ssr::test_writer(Box::new(SsrFlushProbe(state.clone())))
                .await
                .unwrap();
            assert_eq!(state.lock().unwrap().wire.len(), 26);
            // The initial ACK is already flushed. Arm only subsequent data flushes.
            state.lock().unwrap().fail_on = Some(fail_on);
            let lease = relay_lease(0.0, 0.0);
            let meter = Meter::default();
            let activity = Activity::new();
            let payload = vec![37; 8101];
            let check_meter = || {
                let batch = meter.take(&[]);
                assert_eq!(
                    batch
                        .iter()
                        .map(|v| (v.user_id, v.u, v.d))
                        .collect::<Vec<_>>(),
                    if expected == 0 {
                        vec![]
                    } else {
                        vec![(8, 0, expected)]
                    }
                );
                meter.restore(&batch).unwrap();
            };
            {
                let mut transfer = std::pin::pin!(write_counted(
                    &mut writer,
                    &payload,
                    false,
                    &lease,
                    &meter,
                    &activity
                ));
                poll_fn(|cx| {
                    assert!(transfer.as_mut().poll(cx).is_pending());
                    // A cooperative-budget Pending is not evidence that the
                    // selected raw flush has reached its accounting boundary.
                    if state.lock().unwrap().blocked {
                        Poll::Ready(())
                    } else {
                        Poll::Pending
                    }
                })
                .await;
                check_meter();
                {
                    let mut probe = state.lock().unwrap();
                    assert_eq!(probe.data_flushes, fail_on);
                    assert_eq!(probe.failures, 0);
                    probe.release_failure = true;
                }
                assert!(matches!(transfer.await, Err(Error::Io)));
            }
            check_meter();
            let wire = {
                let probe = state.lock().unwrap();
                assert_eq!(probe.failures, 1);
                assert_eq!(probe.data_flushes, fail_on);
                probe.wire.clone()
            };
            let lengths = if fail_on == 1 {
                vec![21, 8109]
            } else {
                vec![21, 8109, 10]
            };
            let mut position = 0;
            for length in lengths {
                assert_eq!(&wire[position..position + 3], &[0x17, 3, 3]);
                assert_eq!(
                    u16::from_be_bytes(wire[position + 3..position + 5].try_into().unwrap()),
                    length
                );
                position += 5 + usize::from(length);
            }
            assert_eq!(wire.len(), position);
            assert_eq!(wire.len(), 26 + 8114 + if fail_on == 2 { 15 } else { 0 });
            // Recovery may complete the raw flush, but must neither replay
            // already-written records nor account for the failed operation.
            writer.flush().await.unwrap();
            writer.shutdown().await.unwrap();
            assert_eq!(state.lock().unwrap().wire, wire);
            check_meter();
        }
    })
    .await
    .unwrap();
}

enum ReadStep {
    Data(Vec<u8>),
    Pending,
    Eof,
    Error(std::io::Error),
}
struct ScriptedReader {
    steps: VecDeque<ReadStep>,
    polls: Arc<AtomicUsize>,
    terminated: bool,
}
impl ScriptedReader {
    fn new(steps: impl IntoIterator<Item = ReadStep>) -> Self {
        Self {
            steps: steps.into_iter().collect(),
            polls: Arc::new(AtomicUsize::new(0)),
            terminated: false,
        }
    }
}
impl AsyncRead for ScriptedReader {
    fn poll_read(
        mut self: Pin<&mut Self>,
        _: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        assert!(!self.terminated, "read again after EOF/error");
        self.polls.fetch_add(1, Ordering::Relaxed);
        match self.steps.pop_front().expect("unexpected extra read") {
            ReadStep::Data(mut bytes) => {
                let n = bytes.len().min(buf.remaining());
                buf.put_slice(&bytes[..n]);
                if n < bytes.len() {
                    bytes.drain(..n);
                    self.steps.push_front(ReadStep::Data(bytes));
                }
                Poll::Ready(Ok(()))
            }
            ReadStep::Pending => Poll::Pending,
            ReadStep::Eof => {
                self.terminated = true;
                Poll::Ready(Ok(()))
            }
            ReadStep::Error(error) => {
                self.terminated = true;
                Poll::Ready(Err(error))
            }
        }
    }
}
#[derive(Default)]
struct RecordingWriter {
    writes: Vec<Vec<u8>>,
    shutdowns: usize,
}
impl AsyncWrite for RecordingWriter {
    fn poll_write(
        mut self: Pin<&mut Self>,
        _: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        self.writes.push(bytes.to_vec());
        Poll::Ready(Ok(bytes.len()))
    }
    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Poll::Ready(Ok(()))
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        self.shutdowns += 1;
        Poll::Ready(Ok(()))
    }
}
fn relay_lease(user_speed: f64, node_speed: f64) -> Lease {
    let users = Registry::default();
    let credential = "b".repeat(56);
    users
        .apply(
            crate::model::UserSnapshot::Active(vec![crate::model::User {
                id: 8,
                credential: credential.clone(),
                speed_mbps: user_speed,
                max_ips: 0,
                forbidden_ips: vec![],
                forbidden_ports: vec![],
                disconnect_ips: Default::default(),
            }]),
            node_speed,
        )
        .unwrap();
    users
        .acquire(&credential, "127.0.0.1".parse().unwrap())
        .unwrap()
}
fn poll_once<F: Future>(future: Pin<&mut F>) -> Poll<F::Output> {
    future.poll(&mut Context::from_waker(std::task::Waker::noop()))
}

#[tokio::test]
async fn upload_ready_prefix_does_not_wait_for_more_data() {
    for chunks in [vec![b"a".to_vec()], vec![b"ab".to_vec(), b"cd".to_vec()]] {
        let expected = chunks.concat();
        let count = chunks.len();
        let mut reader = ScriptedReader::new(
            chunks
                .into_iter()
                .map(ReadStep::Data)
                .chain([ReadStep::Pending]),
        );
        let mut buf = [0; 16_200];
        let (n, end) = {
            let mut read = std::pin::pin!(read_upload_batch(&mut reader, &mut buf));
            match poll_once(read.as_mut()) {
                Poll::Ready(result) => result,
                Poll::Pending => panic!("buffered request waited for more data"),
            }
        };
        assert_eq!(&buf[..n], expected);
        assert!(end.is_none());
        assert_eq!(reader.polls.load(Ordering::Relaxed), count + 1);
    }
}

#[tokio::test]
async fn upload_read_batch_preserves_original_error_and_prior_data() {
    for prefix in [vec![], b"valid".to_vec()] {
        let mut steps = Vec::new();
        if !prefix.is_empty() {
            steps.push(ReadStep::Data(prefix.clone()));
        }
        steps.push(ReadStep::Error(std::io::Error::new(
            std::io::ErrorKind::ConnectionReset,
            "upload-read-failed",
        )));
        let mut reader = ScriptedReader::new(steps);
        let mut buf = [0; 16_200];
        let (n, end) = read_upload_batch(&mut reader, &mut buf).await;
        assert_eq!(&buf[..n], prefix);
        let error = end.unwrap().unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::ConnectionReset);
        assert_eq!(error.to_string(), "upload-read-failed");
    }
}

#[tokio::test]
async fn upload_terminal_state_is_handled_after_forwarding_the_prefix() {
    for has_prefix in [false, true] {
        for failed in [false, true] {
            let mut steps = Vec::new();
            if has_prefix {
                steps.extend([
                    ReadStep::Data(b"abc".to_vec()),
                    ReadStep::Data(b"def".to_vec()),
                ]);
            }
            steps.push(if failed {
                ReadStep::Error(std::io::ErrorKind::ConnectionReset.into())
            } else {
                ReadStep::Eof
            });
            let mut reader = ScriptedReader::new(steps);
            let mut writer = RecordingWriter::default();
            let meter = Meter::default();
            let result = pump(
                &mut reader,
                &mut writer,
                true,
                &relay_lease(0.0, 0.0),
                &meter,
                &Activity::new(),
            )
            .await;
            assert_eq!(result.is_err(), failed);
            let expected = if has_prefix {
                b"abcdef".as_slice()
            } else {
                b"".as_slice()
            };
            assert_eq!(writer.writes.concat(), expected);
            assert_eq!(writer.writes.len(), usize::from(has_prefix));
            assert_eq!(writer.shutdowns, usize::from(!failed));
            assert_eq!(
                meter.take(&[]).iter().map(|v| v.u).sum::<u64>(),
                expected.len() as u64
            );
        }
    }
}

#[tokio::test]
async fn upload_read_batch_bounds_poll_count_and_capacity() {
    let mut reader = ScriptedReader::new(
        (0..5)
            .map(|_| ReadStep::Data(vec![7]))
            .chain([ReadStep::Eof]),
    );
    let mut buf = [0; 16_200];
    let (n, end) = read_upload_batch(&mut reader, &mut buf).await;
    assert_eq!(n, 4);
    assert!(end.is_none());
    assert_eq!(reader.polls.load(Ordering::Relaxed), 4);
    let (n, end) = read_upload_batch(&mut reader, &mut buf).await;
    assert_eq!(n, 1);
    end.unwrap().unwrap();
    assert_eq!(reader.polls.load(Ordering::Relaxed), 6);

    let mut reader = ScriptedReader::new([ReadStep::Data(vec![9; 20_000]), ReadStep::Eof]);
    let (n, end) = read_upload_batch(&mut reader, &mut buf).await;
    assert_eq!(n, 16_200);
    assert!(end.is_none());
    assert_eq!(reader.polls.load(Ordering::Relaxed), 1);
    assert!(buf.iter().all(|byte| *byte == 9));
    let (n, end) = read_upload_batch(&mut reader, &mut buf).await;
    assert_eq!(n, 3800);
    end.unwrap().unwrap();
}

#[tokio::test]
async fn upload_backpressure_stops_reads_and_cancellation_keeps_confirmed_count() {
    let mut reader = ScriptedReader::new((0..5).map(|_| ReadStep::Data(vec![1])));
    let polls = reader.polls.clone();
    let (mut writer, mut receiving) = tokio::io::duplex(1);
    let lease = relay_lease(0.0, 0.0);
    let meter = Meter::default();
    let activity = Activity::new();
    {
        let mut transfer = std::pin::pin!(pump(
            &mut reader,
            &mut writer,
            true,
            &lease,
            &meter,
            &activity
        ));
        assert!(poll_once(transfer.as_mut()).is_pending());
        assert_eq!(polls.load(Ordering::Relaxed), 4);
    }
    assert_eq!(meter.take(&[]).iter().map(|v| v.u).sum::<u64>(), 1);
    assert_eq!(receiving.read_u8().await.unwrap(), 1);
    assert_eq!(polls.load(Ordering::Relaxed), 4);
}

#[tokio::test]
async fn upload_batch_flush_failure_bills_only_successful_prefix() {
    for (fail_at, expected) in [(3, 0), (6, 3)] {
        let mut reader = ScriptedReader::new([
            ReadStep::Data(b"ab".to_vec()),
            ReadStep::Data(b"cd".to_vec()),
            ReadStep::Data(b"ef".to_vec()),
            ReadStep::Eof,
        ]);
        let mut writer = BufferedFailure {
            accepted: 0,
            fail_at,
        };
        let meter = Meter::default();
        assert!(
            pump(
                &mut reader,
                &mut writer,
                true,
                &relay_lease(0.0, 0.0),
                &meter,
                &Activity::new(),
            )
            .await
            .is_err()
        );
        assert_eq!(meter.take(&[]).iter().map(|v| v.u).sum::<u64>(), expected);
    }
}

#[tokio::test]
async fn limited_upload_preserves_user_and_node_read_boundaries() {
    for (user_speed, node_speed) in [(0.1, 0.0), (0.0, 0.1)] {
        let mut reader = ScriptedReader::new(
            (0..4)
                .map(|_| ReadStep::Data(vec![3; 1000]))
                .chain([ReadStep::Eof]),
        );
        let mut writer = RecordingWriter::default();
        let meter = Meter::default();
        pump(
            &mut reader,
            &mut writer,
            true,
            &relay_lease(user_speed, node_speed),
            &meter,
            &Activity::new(),
        )
        .await
        .unwrap();
        assert_eq!(
            writer.writes.iter().map(Vec::len).collect::<Vec<_>>(),
            [1000; 4]
        );
        assert_eq!(meter.take(&[]).iter().map(|v| v.u).sum::<u64>(), 4000);
    }
}

#[tokio::test]
async fn limited_upload_does_not_extend_the_first_frame_rate_wait() {
    for (user_speed, node_speed, sizes) in [
        (0.0, 0.0, vec![16_200, 226]),
        (1.0, 0.0, vec![12_500, 2500, 1426]),
        (0.0, 1.0, vec![12_500, 2500, 1426]),
        (1000.0, 0.0, vec![15_000, 1426]),
        (0.0, 1000.0, vec![15_000, 1426]),
    ] {
        let first = vec![1; 15_000];
        let second = vec![2; 1426];
        let expected = [first.clone(), second.clone()].concat();
        let mut reader =
            ScriptedReader::new([ReadStep::Data(first), ReadStep::Data(second), ReadStep::Eof]);
        let mut writer = RecordingWriter::default();
        let meter = Meter::default();
        pump(
            &mut reader,
            &mut writer,
            true,
            &relay_lease(user_speed, node_speed),
            &meter,
            &Activity::new(),
        )
        .await
        .unwrap();
        assert_eq!(
            writer.writes.iter().map(Vec::len).collect::<Vec<_>>(),
            sizes
        );
        assert_eq!(writer.writes.concat(), expected);
        assert_eq!(writer.shutdowns, 1);
        assert_eq!(meter.take(&[]).iter().map(|v| v.u).sum::<u64>(), 16_426);
    }
}

#[tokio::test]
async fn shared_rate_setting_preserves_read_boundaries_during_redis_fallback() {
    // Retain our own unanswered listener so this test cannot contact a service.
    let socket = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let coordinator = crate::distributed::Coordinator::new(
        &format!("redis://{}/", socket.local_addr().unwrap()),
        "upload_read_boundaries",
        Duration::from_secs(3),
        Duration::from_millis(50),
    )
    .unwrap();
    let mut lease = relay_lease(0.0, 0.0);
    let shared = coordinator
        .acquire(lease.user.policy.id, lease.source, 0, 0, 0.0)
        .await
        .unwrap();
    assert!(shared.is_degraded());
    lease.distributed = Some(shared);
    for (enabled, sizes) in [(true, vec![15_000, 1426]), (false, vec![16_200, 226])] {
        lease.distributed_speed_limit = enabled;
        let mut reader = ScriptedReader::new([
            ReadStep::Data(vec![1; 15_000]),
            ReadStep::Data(vec![2; 1426]),
            ReadStep::Eof,
        ]);
        let mut writer = RecordingWriter::default();
        let meter = Meter::default();
        pump(
            &mut reader,
            &mut writer,
            true,
            &lease,
            &meter,
            &Activity::new(),
        )
        .await
        .unwrap();
        assert_eq!(
            writer.writes.iter().map(Vec::len).collect::<Vec<_>>(),
            sizes
        );
        assert_eq!(writer.shutdowns, 1);
        assert_eq!(meter.take(&[]).iter().map(|v| v.u).sum::<u64>(), 16_426);
    }
    lease.distributed.as_ref().unwrap().close().await.unwrap();
}

#[tokio::test]
async fn continuously_ready_upload_cooperates_with_revocation() {
    let mut reader = ScriptedReader::new(
        (0..4096)
            .map(|_| ReadStep::Data(vec![1]))
            .chain([ReadStep::Eof]),
    );
    let mut writer = RecordingWriter::default();
    let lease = relay_lease(0.0, 0.0);
    let meter = Meter::default();
    let activity = Activity::new();
    let revoke = async {
        tokio::task::yield_now().await;
        lease.user.cancel.cancel();
    };
    let transfer = async {
        tokio::select! {biased;
            _ = lease.user.cancel.cancelled() => Err(Error::Revoked),
            result = pump(&mut reader, &mut writer, true, &lease, &meter, &activity) => result,
        }
    };
    let (_, result) = tokio::join!(biased; revoke, transfer);
    assert!(matches!(result, Err(Error::Revoked)));
    let uploaded = meter.take(&[]).iter().map(|v| v.u).sum::<u64>();
    assert!(uploaded > 0 && uploaded < 4096);
    assert_eq!(uploaded as usize, writer.writes.concat().len());
}

#[tokio::test]
async fn download_still_forwards_each_read_without_coalescing() {
    let mut reader = ScriptedReader::new([
        ReadStep::Data(b"ab".to_vec()),
        ReadStep::Data(b"cd".to_vec()),
        ReadStep::Eof,
    ]);
    let mut writer = RecordingWriter::default();
    let meter = Meter::default();
    pump(
        &mut reader,
        &mut writer,
        false,
        &relay_lease(0.0, 0.0),
        &meter,
        &Activity::new(),
    )
    .await
    .unwrap();
    assert_eq!(writer.writes, [b"ab".to_vec(), b"cd".to_vec()]);
    assert_eq!(writer.shutdowns, 1);
    assert_eq!(meter.take(&[]).iter().map(|v| v.d).sum::<u64>(), 4);
}
