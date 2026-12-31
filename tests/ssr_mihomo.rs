//! Independent SSR TCP/UDP interoperability, using only loopback listeners.
//! Does not set system proxy, start TUN, or contact any panel/node.
//! Diagnostic counters/logging affect scheduling; their timings are not benchmarks.
use soo::{
    model::{Endpoint, Host},
    protocol,
    ssr::{self, Authenticator, Carrier, Identity},
    wire::Channel,
};
use std::{
    fmt, io,
    net::SocketAddr,
    path::Path,
    pin::Pin,
    process::Stdio,
    sync::Arc,
    task::{Context, Poll},
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf},
    net::{TcpListener, TcpStream, UdpSocket},
    process::{Child, Command},
    task::JoinSet,
    time::timeout,
};

#[derive(Clone, Copy)]
struct Trace {
    start: Instant,
    role: &'static str,
    connection: u64,
}

impl Trace {
    fn role(self, role: &'static str, connection: u64) -> Self {
        Self {
            role,
            connection,
            ..self
        }
    }

    fn event(self, stage: &str, detail: impl fmt::Display) {
        eprintln!(
            "ssr_interop elapsed_us={} role={} connection={} stage={} {}",
            self.start.elapsed().as_micros(),
            self.role,
            self.connection,
            stage,
            detail
        );
    }

    fn checked<T, E: fmt::Debug>(self, stage: &str, result: Result<T, E>) -> T {
        result
            .inspect_err(|error| self.event(stage, format_args!("error={error:?}")))
            .unwrap()
    }
}

const MIHOMO_READY_ENV: &str = "SOO_TEST_MIHOMO_READY_FILE";
const MIHOMO_READY_CONTENT: &[u8] = b"soo-test-mihomo-post-up-v1\n";
// This interoperability fixture runs on Linux. Mihomo executes this literal with
// sh -c after hub.Parse returns, including tunnel.OnRunning. The private path is
// supplied only through the child's environment, never interpolated as code.
const MIHOMO_POST_UP: &str =
    r#"umask 077; printf '%s\n' 'soo-test-mihomo-post-up-v1' > "$SOO_TEST_MIHOMO_READY_FILE""#;

#[derive(Debug)]
struct MihomoReadiness {
    post_up: bool,
    mixed_tcp: bool,
}

impl MihomoReadiness {
    fn ready(&self) -> bool {
        self.post_up && self.mixed_tcp
    }
}

fn require_mihomo_running(child: &mut Child) -> io::Result<()> {
    if let Some(status) = child.try_wait()? {
        return Err(io::Error::other(format!(
            "Mihomo exited during startup: {status}"
        )));
    }
    Ok(())
}

async fn mihomo_readiness(
    child: &mut Child,
    mixed: SocketAddr,
    marker: &Path,
) -> io::Result<MihomoReadiness> {
    require_mihomo_running(child)?;
    let post_up = match std::fs::read(marker) {
        // A shell redirection can expose an empty/partial file before printf
        // finishes. Neither a missing file nor incomplete content is readiness.
        Ok(contents) => contents == MIHOMO_READY_CONTENT,
        Err(error) if error.kind() == io::ErrorKind::NotFound => false,
        Err(error) => return Err(error),
    };
    let mixed_tcp = TcpStream::connect(mixed).await.is_ok();
    require_mihomo_running(child)?;
    Ok(MihomoReadiness { post_up, mixed_tcp })
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn peer_readiness_requires_post_up_tcp_and_live_process() {
    let files = tempfile::tempdir().unwrap();
    let marker = files.path().join("post up 'quoted' $literal.ready");
    assert!(!marker.try_exists().unwrap());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mixed = listener.local_addr().unwrap();
    let mut child = Command::new("sh")
        .args(["-c", "read -r line"])
        .stdin(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();

    // A real listening socket is insufficient while post-up has not completed.
    let state = mihomo_readiness(&mut child, mixed, &marker).await.unwrap();
    assert!(state.mixed_tcp && !state.post_up && !state.ready());
    drop(listener.accept().await.unwrap());
    for partial in [&b""[..], &MIHOMO_READY_CONTENT[..8], b"different\n"] {
        std::fs::write(&marker, partial).unwrap();
        let state = mihomo_readiness(&mut child, mixed, &marker).await.unwrap();
        assert!(state.mixed_tcp && !state.post_up && !state.ready());
        drop(listener.accept().await.unwrap());
    }

    // Execute the actual literal, including its environment-only quoted path.
    let result = Command::new("sh")
        .args(["-c", MIHOMO_POST_UP])
        .env(MIHOMO_READY_ENV, &marker)
        .output()
        .await
        .unwrap();
    assert!(result.status.success());
    assert_eq!(std::fs::read(&marker).unwrap(), MIHOMO_READY_CONTENT);
    let state = mihomo_readiness(&mut child, mixed, &marker).await.unwrap();
    assert!(state.ready());
    drop(listener.accept().await.unwrap());

    // Hold our own bound, non-listening loopback port: a complete marker alone
    // cannot pass, and no other process can take the selected destination.
    let bound = tokio::net::TcpSocket::new_v4().unwrap();
    bound.bind("127.0.0.1:0".parse().unwrap()).unwrap();
    let state = mihomo_readiness(&mut child, bound.local_addr().unwrap(), &marker)
        .await
        .unwrap();
    assert!(state.post_up && !state.mixed_tcp && !state.ready());

    // Preserve both valid readiness inputs, but let the peer process exit.
    drop(child.stdin.take());
    child.wait().await.unwrap();
    let error = mihomo_readiness(&mut child, mixed, &marker)
        .await
        .unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::Other);
    assert!(
        error
            .to_string()
            .starts_with("Mihomo exited during startup:")
    );
}

// Count only bytes actually accepted by the wrapped I/O. No payloads, keys, new
// buffering, retries, or per-poll logs are added. EOF/error/drop snapshots also
// retain partial progress when read_exact or copy_bidirectional returns an error.
struct ObservedIo<T> {
    inner: T,
    trace: Trace,
    read: u64,
    written: u64,
    flushes: u64,
    shutdowns: u64,
    eof: bool,
}

impl<T> ObservedIo<T> {
    fn new(inner: T, trace: Trace) -> Self {
        Self {
            inner,
            trace,
            read: 0,
            written: 0,
            flushes: 0,
            shutdowns: 0,
            eof: false,
        }
    }

    fn snapshot(&self, stage: &str) {
        self.trace.event(
            stage,
            format_args!(
                "read_bytes={} written_bytes={} flushes={} shutdowns={} read_eof={}",
                self.read, self.written, self.flushes, self.shutdowns, self.eof
            ),
        );
    }

    fn error(&self, stage: &str, error: &io::Error) {
        self.snapshot(stage);
        self.trace.event(
            stage,
            format_args!(
                "kind={:?} raw_os_error={:?} error={error:?}",
                error.kind(),
                error.raw_os_error()
            ),
        );
    }
}

impl<T> Drop for ObservedIo<T> {
    fn drop(&mut self) {
        self.snapshot("drop");
    }
}

impl<T: AsyncRead + Unpin> AsyncRead for ObservedIo<T> {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        out: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        let before = out.filled().len();
        let requested = out.remaining();
        let result = Pin::new(&mut this.inner).poll_read(cx, out);
        if let Poll::Ready(Ok(())) = &result {
            let size = out.filled().len() - before;
            this.read += size as u64;
            if requested != 0 && size == 0 && !this.eof {
                this.eof = true;
                this.snapshot("read_eof");
            }
        } else if let Poll::Ready(Err(error)) = &result {
            this.error("read_error", error);
        }
        result
    }
}

impl<T: AsyncWrite + Unpin> AsyncWrite for ObservedIo<T> {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        let result = Pin::new(&mut this.inner).poll_write(cx, bytes);
        if let Poll::Ready(Ok(size)) = &result {
            this.written += *size as u64;
            if !bytes.is_empty() && *size == 0 {
                this.snapshot("write_zero");
            }
        } else if let Poll::Ready(Err(error)) = &result {
            this.error("write_error", error);
        }
        result
    }

    fn is_write_vectored(&self) -> bool {
        self.inner.is_write_vectored()
    }

    fn poll_write_vectored(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bytes: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        let result = Pin::new(&mut this.inner).poll_write_vectored(cx, bytes);
        if let Poll::Ready(Ok(size)) = &result {
            this.written += *size as u64;
            if *size == 0 && bytes.iter().any(|part| !part.is_empty()) {
                this.snapshot("write_vectored_zero");
            }
        } else if let Poll::Ready(Err(error)) = &result {
            this.error("write_vectored_error", error);
        }
        result
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        let result = Pin::new(&mut this.inner).poll_flush(cx);
        match &result {
            Poll::Ready(Ok(())) => this.flushes += 1,
            Poll::Ready(Err(error)) => this.error("flush_error", error),
            Poll::Pending => {}
        }
        result
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        let result = Pin::new(&mut this.inner).poll_shutdown(cx);
        match &result {
            Poll::Ready(Ok(())) => {
                this.shutdowns += 1;
                this.snapshot("shutdown_complete");
            }
            Poll::Ready(Err(error)) => this.error("shutdown_error", error),
            Poll::Pending => {}
        }
        result
    }
}

fn authentication() -> Authenticator {
    Authenticator::new(
        Carrier {
            password: "local-carrier-fixture".into(),
        },
        vec![
            Identity {
                user_id: 101,
                password: "local-user-fixture".into(),
            },
            Identity {
                user_id: 202,
                password: "another-user-fixture".into(),
            },
        ],
    )
    .unwrap()
}

async fn connect_socks(mixed: SocketAddr, destination: SocketAddr, trace: Trace) -> TcpStream {
    trace.event(
        "connect",
        format_args!("mixed={mixed} destination={destination}"),
    );
    let mut client = trace.checked("connect", TcpStream::connect(mixed).await);
    trace.event(
        "connected",
        format_args!(
            "local={:?} peer={:?}",
            client.local_addr(),
            client.peer_addr()
        ),
    );
    client.write_all(&[5, 1, 0]).await.unwrap();
    let mut method = [0; 2];
    client.read_exact(&mut method).await.unwrap();
    assert_eq!(method, [5, 0]);
    let mut request = vec![5, 1, 0];
    protocol::write_endpoint(
        &mut request,
        &Endpoint {
            host: Host::Ip(destination.ip()),
            port: destination.port(),
        },
    )
    .await
    .unwrap();
    client.write_all(&request).await.unwrap();
    let mut reply = [0; 3];
    client.read_exact(&mut reply).await.unwrap();
    assert_eq!(reply, [5, 0, 0]);
    protocol::read_endpoint(&mut client).await.unwrap();
    trace.event("socks_connect_reply", "accepted=true");
    client
}

#[tokio::test]
#[ignore = "requires SOO_TEST_MIHOMO pointing to an independently installed mihomo binary"]
async fn independent_ssr_carrier_tcp_and_udp() {
    let trace = Trace {
        start: Instant::now(),
        role: "test",
        connection: 0,
    };
    trace.event("start", format_args!("pid={}", std::process::id()));
    let binary = std::env::var_os("SOO_TEST_MIHOMO").expect("SOO_TEST_MIHOMO is required");
    let auth = Arc::new(authentication());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let udp_listener = UdpSocket::bind(address).await.unwrap();
    trace.event(
        "ssr_listeners",
        format_args!("tcp={address} udp={:?}", udp_listener.local_addr()),
    );
    let task_auth = auth.clone();
    let mut tcp = tokio::spawn(async move {
        let mut jobs = JoinSet::new();
        let mut connection = 0;
        loop {
            tokio::select! {
                accepted=listener.accept()=>{
                    let (stream,peer)=trace.checked("tcp_accept", accepted);
                    connection += 1;
                    let connection_trace=trace.role("ssr",connection);
                    connection_trace.event("accepted",format_args!("local={:?} peer={peer}",stream.local_addr()));
                    let auth=task_auth.clone();
                    jobs.spawn(async move {
                        let stream=ObservedIo::new(stream,connection_trace.role("ssr-wire",connection));
                        connection_trace.event("authentication_start", "");
                        let result=connection_trace.checked("authentication_timeout",timeout(Duration::from_secs(5),ssr::accept(Box::new(stream),&auth)).await);
                        let session=connection_trace.checked("authentication", result);
                        assert_eq!(session.user_id,101); let Host::Ip(ip)=session.destination.host else {panic!("literal loopback target required")};
                        let destination=SocketAddr::new(ip,session.destination.port);
                        connection_trace.event("authenticated",format_args!("user_id={} destination={destination}",session.user_id));
                        let Channel::Tcp(stream)=session.channel else {panic!("TCP channel required")};
                        connection_trace.event("outbound_connect",format_args!("destination={destination}"));
                        let outbound=connection_trace.checked("outbound_connect",TcpStream::connect(destination).await);
                        connection_trace.event("outbound_connected",format_args!("local={:?} peer={:?}",outbound.local_addr(),outbound.peer_addr()));
                        let mut stream=ObservedIo::new(stream,connection_trace.role("ssr-plaintext",connection));
                        let mut outbound=ObservedIo::new(outbound,connection_trace.role("outbound",connection));
                        let result=tokio::io::copy_bidirectional(&mut stream,&mut outbound).await;
                        connection_trace.event("relay_result",format_args!("result={result:?}"));
                        connection_trace.checked("relay",result);
                    });
                }
                result=jobs.join_next(),if !jobs.is_empty()=>{trace.checked("tcp_connection_join",result.unwrap());}
            }
        }
    });
    let task_auth = auth.clone();
    let mut udp = tokio::spawn(async move {
        let mut buffer = vec![0; 65507];
        let mut received = 0u64;
        let mut sent = 0u64;
        let mut sequence = 0;
        loop {
            let (size, client) =
                trace.checked("udp_receive", udp_listener.recv_from(&mut buffer).await);
            sequence += 1;
            received += size as u64;
            let packet_trace = trace.role("ssr-udp", sequence);
            packet_trace.event(
                "received",
                format_args!("peer={client} bytes={size} received_bytes={received}"),
            );
            let packet =
                packet_trace.checked("decode", ssr::decode_udp(&task_auth, &buffer[..size]));
            assert_eq!(packet.user_id, 101);
            let Host::Ip(ip) = packet.destination.host else {
                panic!("literal loopback target required")
            };
            let outbound =
                packet_trace.checked("outbound_bind", UdpSocket::bind("127.0.0.1:0").await);
            packet_trace.checked(
                "outbound_connect",
                outbound
                    .connect(SocketAddr::new(ip, packet.destination.port))
                    .await,
            );
            packet_trace.event(
                "outbound_connected",
                format_args!(
                    "local={:?} peer={:?}",
                    outbound.local_addr(),
                    outbound.peer_addr()
                ),
            );
            let written =
                packet_trace.checked("outbound_send", outbound.send(&packet.payload).await);
            packet_trace.event("outbound_sent", format_args!("bytes={written}"));
            let result = packet_trace.checked(
                "outbound_receive_timeout",
                timeout(Duration::from_secs(5), outbound.recv(&mut buffer)).await,
            );
            let size = packet_trace.checked("outbound_receive", result);
            let reply = packet_trace.checked(
                "encode",
                ssr::encode_udp(&task_auth, &packet.destination, &buffer[..size]),
            );
            let written =
                packet_trace.checked("reply_send", udp_listener.send_to(&reply, client).await);
            sent += written as u64;
            packet_trace.event(
                "replied",
                format_args!("payload_bytes={size} wire_bytes={written} sent_bytes={sent}"),
            );
        }
    });
    // The service tasks must remain alive throughout both exercises. Keep their
    // results under observation instead of discarding them at the final abort.
    let exercise = async {
        let reservation = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mixed = reservation.local_addr().unwrap();
        drop(reservation);
        let files = tempfile::tempdir().unwrap();
        let post_up_marker = files.path().join("post-up.ready");
        assert!(!post_up_marker.try_exists().unwrap());
        let config = files.path().join("mihomo.yaml");
        std::fs::write(&config,format!("mixed-port: {}\nallow-lan: false\nbind-address: 127.0.0.1\nmode: rule\nlog-level: warning\nipv6: false\nproxies:\n  - name: soo-test\n    type: ssr\n    server: 127.0.0.1\n    port: {}\n    cipher: chacha20-ietf\n    password: local-carrier-fixture\n    protocol: auth_aes128_sha1\n    protocol-param: '101:local-user-fixture'\n    obfs: tls1.2_ticket_auth\n    udp: true\nrules:\n  - MATCH,soo-test\n",mixed.port(),address.port())).unwrap();
        let mut child = Command::new(binary)
            .arg("-d")
            .arg(files.path())
            .arg("-f")
            .arg(&config)
            .arg("-post-up")
            .arg(MIHOMO_POST_UP)
            .env(MIHOMO_READY_ENV, &post_up_marker)
            // The test-bundle runner already archives these streams separately.
            .stdout(Stdio::inherit())
            .stderr(Stdio::inherit())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        trace.event(
            "mihomo_started",
            format_args!("pid={:?} mixed={mixed} ssr={address}", child.id()),
        );
        timeout(Duration::from_secs(10), async {
            let mut post_up_logged = false;
            let mut mixed_tcp_logged = false;
            loop {
                let readiness = trace.checked(
                    "mihomo_readiness",
                    mihomo_readiness(&mut child, mixed, &post_up_marker).await,
                );
                if readiness.post_up && !post_up_logged {
                    trace.event("post_up_ready", "content_verified=true");
                    post_up_logged = true;
                }
                if readiness.mixed_tcp && !mixed_tcp_logged {
                    trace.event("mixed_tcp_ready", format_args!("mixed={mixed}"));
                    mixed_tcp_logged = true;
                }
                if readiness.ready() {
                    trace.event(
                        "mihomo_ready",
                        "post_up=true mixed_tcp=true process_alive=true",
                    );
                    break;
                }
                tokio::time::sleep(Duration::from_millis(40)).await;
            }
        })
        .await
        .unwrap();
        let echo = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let echo_address = echo.local_addr().unwrap();
        trace.event("echo_listener", format_args!("local={echo_address}"));
        let backend = tokio::spawn(async move {
            let (mut stream, peer) = trace.checked("echo_accept", echo.accept().await);
            trace.event(
                "echo_accepted",
                format_args!("local={:?} peer={peer}", stream.local_addr()),
            );
            let (read, write) = stream.split();
            let mut read = ObservedIo::new(read, trace.role("echo-read", 1));
            let mut write = ObservedIo::new(write, trace.role("echo-write", 1));
            let result = tokio::io::copy(&mut read, &mut write).await;
            trace.event("echo_result", format_args!("result={result:?}"));
            trace.checked("echo_copy", result);
        });
        trace.checked("mihomo_before_socks", require_mihomo_running(&mut child));
        let mut client = connect_socks(mixed, echo_address, trace.role("client", 1)).await;
        let payload: Vec<u8> = (0..524_288).map(|n| (n % 251) as u8).collect();
        let mut returned = vec![0; payload.len()];
        {
            let (read, write) = client.split();
            let mut read = ObservedIo::new(read, trace.role("client-read", 1));
            let mut write = ObservedIo::new(write, trace.role("client-write", 1));
            trace.event("payload_start", format_args!("bytes={}", payload.len()));
            timeout(Duration::from_secs(15), async {
                let result = tokio::try_join!(
                    async {
                        write.write_all(&payload).await.inspect_err(|error| {
                            trace.event("payload_write_all", format_args!("error={error:?}"))
                        })?;
                        write.flush().await.inspect_err(|error| {
                            trace.event("payload_flush", format_args!("error={error:?}"))
                        })
                    },
                    async {
                        read.read_exact(&mut returned)
                            .await
                            .map(|_| ())
                            .inspect_err(|error| {
                                trace.event("payload_read_exact", format_args!("error={error:?}"))
                            })
                    }
                );
                trace.checked("payload_transfer", result);
            })
            .await
            .unwrap();
        }
        assert!(returned == payload, "TCP echo payload mismatch");
        trace.event("payload_verified", format_args!("bytes={}", returned.len()));
        client.shutdown().await.unwrap();
        drop(client);
        timeout(Duration::from_secs(5), backend)
            .await
            .unwrap()
            .unwrap();

        let echo = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let target = echo.local_addr().unwrap();
        let backend = tokio::spawn(async move {
            let mut bytes = [0; 4096];
            for _ in 0..3 {
                let (n, from) = echo.recv_from(&mut bytes).await.unwrap();
                echo.send_to(&bytes[..n], from).await.unwrap();
            }
        });
        let mut control = TcpStream::connect(mixed).await.unwrap();
        control.write_all(&[5, 1, 0]).await.unwrap();
        let mut reply = [0; 2];
        control.read_exact(&mut reply).await.unwrap();
        assert_eq!(reply, [5, 0]);
        control
            .write_all(&[5, 3, 0, 1, 127, 0, 0, 1, 0, 0])
            .await
            .unwrap();
        let mut reply = [0; 3];
        control.read_exact(&mut reply).await.unwrap();
        assert_eq!(reply, [5, 0, 0]);
        let relay = protocol::read_endpoint(&mut control).await.unwrap();
        let Host::Ip(mut ip) = relay.host else {
            panic!("literal relay required")
        };
        if ip.is_unspecified() {
            ip = mixed.ip();
        }
        let client = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        client
            .connect(SocketAddr::new(ip, relay.port))
            .await
            .unwrap();
        for data in [b"one".to_vec(), vec![37; 1234], b"three".to_vec()] {
            let mut packet = vec![0, 0, 0];
            protocol::write_endpoint(
                &mut packet,
                &Endpoint {
                    host: Host::Ip(target.ip()),
                    port: target.port(),
                },
            )
            .await
            .unwrap();
            packet.extend_from_slice(&data);
            client.send(&packet).await.unwrap();
            let mut response = [0; 4096];
            let n = timeout(Duration::from_secs(5), client.recv(&mut response))
                .await
                .unwrap()
                .unwrap();
            assert_eq!(&response[..3], &[0, 0, 0]);
            let mut remainder = &response[3..n];
            let endpoint = protocol::read_endpoint(&mut remainder).await.unwrap();
            assert_eq!(endpoint.port, target.port());
            assert!(remainder == data, "UDP echo payload mismatch");
        }
        backend.await.unwrap();
        drop(control);
        child.kill().await.unwrap();
        child.wait().await.unwrap();
    };
    tokio::select! {
        result=&mut tcp=>{
            trace.event("tcp_service_ended",format_args!("result={result:?}"));
            panic!("SSR TCP service ended during the exercise: {result:?}");
        }
        result=&mut udp=>{
            trace.event("udp_service_ended",format_args!("result={result:?}"));
            panic!("SSR UDP service ended during the exercise: {result:?}");
        }
        ()=exercise=>{}
    }
    tcp.abort();
    udp.abort();
    for (role, result) in [("tcp", tcp.await), ("udp", udp.await)] {
        trace.event(
            "service_stopped",
            format_args!("service={role} result={result:?}"),
        );
        assert!(
            matches!(result,Err(error) if error.is_cancelled()),
            "service ended before requested cancellation"
        );
    }
}
