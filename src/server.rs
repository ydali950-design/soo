use crate::{
    Error,
    config::ServerConfig,
    inbound::{Inbound, Kind, ReplayCaches},
    model::{Endpoint, Host, InboundProtocol, IpStrategy, Outbound, Transport},
    protocol::{self, Datagram},
    routing::RouteTable,
    users::{Lease, Meter, Registry, canonical_ip},
    wire::{BoxIo, Channel, PacketReader, PacketWriter},
};
use rustls::ServerConfig as TlsConfig;
use std::{
    collections::HashMap,
    io::BufReader,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    path::Path,
    sync::{Arc, Mutex, RwLock},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::{TcpListener, TcpSocket, TcpStream, UdpSocket},
    sync::{OwnedSemaphorePermit, Semaphore, mpsc},
    task::{JoinHandle, JoinSet},
    time::{Instant, timeout},
};
use tokio_rustls::TlsAcceptor;
use tokio_util::sync::CancellationToken;

pub struct ServerState {
    pub users: Arc<Registry>,
    pub meter: Arc<Meter>,
    pub routes: RwLock<Arc<RouteTable>>,
    pub tls: RwLock<Option<Arc<TlsConfig>>>,
    pub inbound: RwLock<Arc<Inbound>>,
    pub replays: ReplayCaches,
    pub distributed: Option<SharedLimits>,
}
pub struct SharedLimits {
    pub coordinator: crate::distributed::Coordinator,
    pub max_connections: u32,
}

enum Relay {
    Tcp(BoxIo, Endpoint),
    TrojanUdp(BoxIo),
    PacketUdp {
        reader: Box<dyn PacketReader>,
        writer: Box<dyn PacketWriter>,
        destination: Endpoint,
    },
}
pub fn tls_config(cert: &Path, key: &Path) -> Result<Arc<TlsConfig>, Error> {
    let cert = crate::config::read_limited(cert, 512 * 1024).map_err(|_| Error::TlsConfig)?;
    let key = crate::config::read_limited(key, 64 * 1024).map_err(|_| Error::TlsConfig)?;
    tls_from_bytes(&cert, &key)
}
pub fn tls_from_bytes(cert: &[u8], key: &[u8]) -> Result<Arc<TlsConfig>, Error> {
    if cert.len() > 512 * 1024 || key.len() > 64 * 1024 {
        return Err(Error::TlsConfig);
    }
    let certs = rustls_pemfile::certs(&mut BufReader::new(cert))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| Error::TlsConfig)?;
    let key = rustls_pemfile::private_key(&mut BufReader::new(key))
        .map_err(|_| Error::TlsConfig)?
        .ok_or(Error::TlsConfig)?;
    let config =
        TlsConfig::builder_with_provider(Arc::new(rustls::crypto::aws_lc_rs::default_provider()))
            .with_safe_default_protocol_versions()
            .map_err(|_| Error::TlsConfig)?
            .with_no_client_auth()
            .with_single_cert(certs, key)
            .map_err(|_| Error::TlsConfig)?;
    Ok(Arc::new(config))
}
struct Activity(Mutex<Instant>);
impl Activity {
    fn new() -> Self {
        Self(Mutex::new(Instant::now()))
    }
    fn touch(&self) {
        *self.0.lock().unwrap() = Instant::now();
    }
    async fn expired(&self, idle: Duration) {
        loop {
            let due = *self.0.lock().unwrap() + idle;
            tokio::time::sleep_until(due).await;
            if self.0.lock().unwrap().elapsed() >= idle {
                return;
            }
        }
    }
}

pub async fn serve(
    listener: TcpListener,
    config: ServerConfig,
    state: Arc<ServerState>,
    shutdown: CancellationToken,
) -> Result<(), Error> {
    let limit = Arc::new(Semaphore::new(config.max_connections));
    let udp_budget = Arc::new(Semaphore::new(config.max_udp_sockets));
    let mut tasks = JoinSet::new();
    let result = loop {
        tokio::select! { biased;
            _=shutdown.cancelled()=>break Ok(()),
            completed=tasks.join_next(),if !tasks.is_empty()=>{
                if let Some(Err(_))=completed {tracing::warn!(event="session_task_failed");}
            },
            accepted=listener.accept()=>{
                let (socket,source)=match accepted{Ok(v)=>v,Err(e)=>{
                    if matches!(e.kind(),std::io::ErrorKind::ConnectionAborted|std::io::ErrorKind::ConnectionReset|std::io::ErrorKind::Interrupted|std::io::ErrorKind::WouldBlock){
                        tokio::select!{_=shutdown.cancelled()=>break Ok(()),_=tokio::time::sleep(Duration::from_millis(50))=>{}}
                        continue;
                    }
                    break Err(Error::Io)
                }};
                let Ok(permit)=limit.clone().try_acquire_owned() else{drop(socket);continue};
                let config=config.clone();let state=state.clone();let shutdown=shutdown.clone();let udp_budget=udp_budget.clone();
                tasks.spawn(async move {let _permit=permit;
                    let result=tokio::select!{biased;_=shutdown.cancelled()=>Ok(()),v=connection(socket,source,config,state,udp_budget)=>v};
                    if let Err(e)=result {tracing::debug!(event="session_closed",reason=%e);}
                });
            }
        }
    };
    // Dropping a JoinSet aborts every owned task, including in-progress handshakes.
    tasks.abort_all();
    while tasks.join_next().await.is_some() {}
    result
}
async fn connection(
    mut socket: TcpStream,
    source: SocketAddr,
    config: ServerConfig,
    state: Arc<ServerState>,
    udp_budget: Arc<Semaphore>,
) -> Result<(), Error> {
    socket.set_nodelay(true)?;
    let tls = state.tls.read().unwrap().clone();
    let handshake = async {
        let source = crate::proxy::read_source(&mut socket, source, &config.proxy_protocol).await?;
        let mut tls = TlsAcceptor::from(tls)
            .accept(socket)
            .await
            .map_err(|_| Error::Protocol)?;
        let request = protocol::read_request(&mut tls).await?;
        Ok::<_, Error>((tls, request, source))
    };
    let (mut tls, request, source) = timeout(
        Duration::from_secs(config.handshake_timeout_secs),
        handshake,
    )
    .await
    .map_err(|_| Error::Timeout)??;
    let lease = state.users.acquire(&request.credential, source.ip())?;
    let activity = Activity::new();
    let transfer = async {
        match request.transport {
            Transport::Tcp => {
                let outbound = select(&state, &request.destination, Transport::Tcp, &lease)?;
                let mut upstream = timeout(
                    Duration::from_secs(config.connect_timeout_secs),
                    connect_tcp(
                        &outbound,
                        &request.destination,
                        &lease,
                        config.block_private_addresses,
                    ),
                )
                .await
                .map_err(|_| Error::Timeout)??;
                let (mut cr, mut cw) = tokio::io::split(&mut tls);
                let (mut sr, mut sw) = upstream.split();
                tokio::try_join!(
                    pump(&mut cr, &mut sw, true, &lease, &state.meter, &activity),
                    pump(&mut sr, &mut cw, false, &lease, &state.meter, &activity)
                )?;
                Ok(())
            }
            Transport::Udp => udp(&mut tls, &config, &state, &lease, &activity, udp_budget).await,
        }
    };
    tokio::select! { biased;
        _=lease.user.cancel.cancelled()=>Err(Error::Revoked),
        _=activity.expired(Duration::from_secs(config.idle_timeout_secs))=>Err(Error::Timeout),
        result=transfer=>result,
    }
}
fn select(
    state: &ServerState,
    endpoint: &Endpoint,
    transport: Transport,
    lease: &Lease,
) -> Result<Outbound, Error> {
    if lease.user.policy.forbidden_ports.contains(&endpoint.port) {
        return Err(Error::Policy);
    }
    if let Host::Ip(ip) = endpoint.host
        && forbidden(ip, lease)
    {
        return Err(Error::Policy);
    }
    state
        .routes
        .read()
        .unwrap()
        .choose(endpoint, transport, lease.user.policy.id, lease.source)
        .map_err(|_| Error::Policy)
}
fn forbidden(ip: IpAddr, lease: &Lease) -> bool {
    let canonical = canonical_ip(ip);
    lease
        .user
        .policy
        .forbidden_ips
        .iter()
        .any(|net| net.contains(&ip) || net.contains(&canonical))
}
pub fn is_private(ip: IpAddr) -> bool {
    match canonical_ip(ip) {
        IpAddr::V4(ip) => {
            let o = ip.octets();
            ip.is_private()
                || ip.is_loopback()
                || ip.is_link_local()
                || ip.is_unspecified()
                || ip.is_multicast()
                || ip.is_broadcast()
                || o[0] == 0
                || o[0] >= 240
                || (o[0] == 100 && (64..=127).contains(&o[1]))
                || (o[0] == 198 && (o[1] == 18 || o[1] == 19))
        }
        IpAddr::V6(ip) => {
            ip.is_loopback()
                || ip.is_unspecified()
                || ip.is_unicast_link_local()
                || ip.is_unique_local()
                || ip.is_multicast()
        }
    }
}
async fn resolve(
    out: &Outbound,
    original: &Endpoint,
    lease: &Lease,
    private: bool,
) -> Result<Vec<SocketAddr>, Error> {
    if out.target.port == 0 || lease.user.policy.forbidden_ports.contains(&out.target.port) {
        return Err(Error::Policy);
    }
    if let Host::Ip(ip) = original.host
        && (forbidden(ip, lease) || (private && is_private(ip)))
    {
        return Err(Error::Policy);
    }
    let addresses = match &out.target.host {
        Host::Ip(ip) => vec![SocketAddr::new(*ip, out.target.port)],
        Host::Name(name) => {
            if !protocol::valid_domain(name) {
                return Err(Error::Protocol);
            }
            tokio::net::lookup_host((name.as_str(), out.target.port))
                .await
                .map_err(|_| Error::Destination)?
                .take(128)
                .collect::<Vec<_>>()
        }
    };
    let single_v4 = out.bind_v4.is_some() && out.bind_v6.is_none();
    let single_v6 = out.bind_v6.is_some() && out.bind_v4.is_none();
    let mut addresses: Vec<_> = addresses
        .into_iter()
        .filter(|a| {
            !forbidden(a.ip(), lease)
                && (!private || !is_private(a.ip()))
                && (!single_v4 || a.is_ipv4())
                && (!single_v6 || a.is_ipv6())
        })
        .collect();
    addresses.sort_by_key(|a| match out.strategy {
        IpStrategy::V4First => a.is_ipv6(),
        IpStrategy::V6First => a.is_ipv4(),
    });
    addresses.dedup();
    if addresses.is_empty() {
        return Err(Error::Policy);
    }
    Ok(addresses)
}
fn bind_address(out: &Outbound, remote: SocketAddr) -> SocketAddr {
    if remote.is_ipv4() {
        SocketAddr::new(IpAddr::V4(out.bind_v4.unwrap_or(Ipv4Addr::UNSPECIFIED)), 0)
    } else {
        SocketAddr::new(IpAddr::V6(out.bind_v6.unwrap_or(Ipv6Addr::UNSPECIFIED)), 0)
    }
}
async fn connect_tcp(
    out: &Outbound,
    original: &Endpoint,
    lease: &Lease,
    private: bool,
) -> Result<TcpStream, Error> {
    for remote in resolve(out, original, lease, private).await? {
        let attempt = async {
            let socket = if remote.is_ipv4() {
                TcpSocket::new_v4()?
            } else {
                TcpSocket::new_v6()?
            };
            socket.bind(bind_address(out, remote))?;
            socket.set_nodelay(true)?;
            socket.connect(remote).await
        };
        // Keep time for another resolved address; the outer deadline still bounds the whole attempt.
        if let Ok(Ok(stream)) = timeout(Duration::from_secs(3), attempt).await {
            return Ok(stream);
        }
    }
    Err(Error::Destination)
}
async fn write_counted<W: AsyncWrite + Unpin>(
    w: &mut W,
    bytes: &[u8],
    upload: bool,
    lease: &Lease,
    meter: &Meter,
    activity: &Activity,
) -> Result<(), Error> {
    for chunk in bytes.chunks(
        lease
            .user
            .limiter
            .chunk_size()
            .min(lease.node_limiter.chunk_size()),
    ) {
        wait_rate(lease, chunk.len(), activity).await;
        let mut sent = 0;
        while sent < chunk.len() {
            let n = w.write(&chunk[sent..]).await?;
            if n == 0 {
                return Err(Error::Io);
            }
            sent += n;
            meter.add(lease.user.policy.id, upload, n)?;
            activity.touch();
        }
    }
    w.flush().await?;
    Ok(())
}
async fn wait_rate(lease: &Lease, bytes: usize, activity: &Activity) {
    let size = lease
        .user
        .limiter
        .chunk_size()
        .min(lease.node_limiter.chunk_size());
    let mut remaining = bytes;
    while remaining > 0 {
        let n = remaining.min(size);
        let wait = lease.user.limiter.wait(&lease.node_limiter, n);
        tokio::pin!(wait);
        let mut ticks = tokio::time::interval(Duration::from_millis(250));
        loop {
            tokio::select! {biased;_= &mut wait=>break,_=ticks.tick()=>activity.touch()}
        }
        remaining -= n;
    }
}
async fn pump<R: AsyncRead + Unpin, W: AsyncWrite + Unpin>(
    r: &mut R,
    w: &mut W,
    upload: bool,
    lease: &Lease,
    meter: &Meter,
    activity: &Activity,
) -> Result<(), Error> {
    let mut buf = vec![0; 16 * 1024];
    loop {
        let n = r.read(&mut buf).await?;
        if n == 0 {
            w.shutdown().await?;
            return Ok(());
        }
        activity.touch();
        write_counted(w, &buf[..n], upload, lease, meter, activity).await?;
    }
}
struct UdpTarget {
    socket: Arc<UdpSocket>,
    last: Arc<Mutex<Instant>>,
    task: JoinHandle<()>,
}
impl Drop for UdpTarget {
    fn drop(&mut self) {
        self.task.abort();
    }
}
async fn udp<S: AsyncRead + AsyncWrite + Unpin>(
    stream: &mut S,
    config: &ServerConfig,
    state: &ServerState,
    lease: &Lease,
    activity: &Activity,
    budget: Arc<Semaphore>,
) -> Result<(), Error> {
    let (mut reader, mut writer) = tokio::io::split(stream);
    let (send, mut receive) = mpsc::channel::<Datagram>(4);
    let (failed, mut failures) = mpsc::channel::<()>(1);
    let upload = async {
        let mut sockets: HashMap<(SocketAddr, SocketAddr), UdpTarget> = HashMap::new();
        loop {
            let frame = protocol::read_datagram(&mut reader).await?;
            activity.touch();
            let stale: Vec<_> = sockets
                .iter()
                .filter(|(_, target)| {
                    target.last.lock().unwrap().elapsed() >= Duration::from_secs(60)
                })
                .map(|(key, _)| *key)
                .collect();
            for key in stale {
                if let Some(mut target) = sockets.remove(&key) {
                    target.task.abort();
                    let _ = (&mut target.task).await;
                }
            }
            let out = select(state, &frame.destination, Transport::Udp, lease)?;
            let remotes = timeout(
                Duration::from_secs(config.connect_timeout_secs),
                resolve(
                    &out,
                    &frame.destination,
                    lease,
                    config.block_private_addresses,
                ),
            )
            .await
            .map_err(|_| Error::Timeout)??;
            let remote = remotes[0];
            let local = bind_address(&out, remote);
            let key = (remote, local);
            if !sockets.contains_key(&key) {
                if sockets.len() >= config.max_udp_targets {
                    return Err(Error::Policy);
                }
                let permit = budget
                    .clone()
                    .try_acquire_owned()
                    .map_err(|_| Error::Policy)?;
                let socket = Arc::new(UdpSocket::bind(local).await?);
                socket.connect(remote).await?;
                let last = Arc::new(Mutex::new(Instant::now()));
                let task = tokio::spawn(udp_receive(
                    socket.clone(),
                    remote,
                    last.clone(),
                    send.clone(),
                    failed.clone(),
                    permit,
                ));
                sockets.insert(key, UdpTarget { socket, last, task });
            }
            let target = sockets.get(&key).ok_or(Error::Io)?;
            wait_rate(lease, frame.payload.len(), activity).await;
            let n = target.socket.send(&frame.payload).await?;
            state.meter.add(lease.user.policy.id, true, n)?;
            *target.last.lock().unwrap() = Instant::now();
            activity.touch();
            if n != frame.payload.len() {
                return Err(Error::Io);
            }
        }
        #[allow(unreachable_code)]
        Ok::<(), Error>(())
    };
    let download = async {
        while let Some(frame) = receive.recv().await {
            protocol::write_endpoint(&mut writer, &frame.destination).await?;
            writer.write_u16(frame.payload.len() as u16).await?;
            writer.write_all(b"\r\n").await?;
            write_counted(
                &mut writer,
                &frame.payload,
                false,
                lease,
                &state.meter,
                activity,
            )
            .await?;
        }
        Ok::<(), Error>(())
    };
    // Failure cancels DNS, throttling and both relay halves, including any partial frame.
    tokio::select! {biased;_=failures.recv()=>Err(Error::Io),result=async{tokio::try_join!(upload,download)?;Ok::<(),Error>(())}=>result}
}
async fn udp_receive(
    socket: Arc<UdpSocket>,
    remote: SocketAddr,
    last: Arc<Mutex<Instant>>,
    send: mpsc::Sender<Datagram>,
    failed: mpsc::Sender<()>,
    _permit: OwnedSemaphorePermit,
) {
    let mut buffer = vec![0u8; 65536];
    loop {
        let n = match socket.recv(&mut buffer).await {
            Ok(n) => n,
            Err(_) => break,
        };
        if n > protocol::MAX_UDP_PAYLOAD {
            continue;
        }
        *last.lock().unwrap() = Instant::now();
        if send
            .send(Datagram {
                destination: Endpoint {
                    host: Host::Ip(remote.ip()),
                    port: remote.port(),
                },
                payload: buffer[..n].to_vec(),
            })
            .await
            .is_err()
        {
            break;
        }
    }
    let _ = failed.try_send(());
}
