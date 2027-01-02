use crate::{
    Error,
    config::ServerConfig,
    inbound::{Inbound, Kind, ReplayCaches},
    model::{Endpoint, Host, InboundProtocol, IpStrategy, Outbound, Transport},
    protocol::{self, Datagram},
    resources::NetworkPolicy,
    users::{Lease, Meter, Registry, canonical_ip},
    wire::{BoxIo, Channel, PacketReader, PacketWriter},
};
use rustls::ServerConfig as TlsConfig;
use std::{
    collections::HashMap,
    future::poll_fn,
    io::BufReader,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    path::Path,
    pin::Pin,
    sync::{Arc, Mutex, RwLock},
    task::Poll,
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf},
    net::{TcpListener, TcpSocket, TcpStream, UdpSocket},
    sync::{OwnedSemaphorePermit, Semaphore, mpsc},
    task::{JoinHandle, JoinSet},
    time::{Instant, timeout, timeout_at},
};
use tokio_rustls::TlsAcceptor;
use tokio_util::sync::CancellationToken;

#[cfg(test)]
#[path = "server_tests.rs"]
mod tests;

pub struct ServerState {
    pub users: Arc<Registry>,
    pub meter: Arc<Meter>,
    pub network: RwLock<Arc<NetworkPolicy>>,
    pub tls: RwLock<Option<Arc<TlsConfig>>>,
    pub inbound: RwLock<Arc<Inbound>>,
    pub replays: ReplayCaches,
    pub distributed: Option<SharedLimits>,
    pub tcp_distributed: Option<crate::distributed::Coordinator>,
}
#[derive(Clone)]
pub struct SharedLimits {
    pub coordinator: crate::distributed::Coordinator,
    pub max_connections: u32,
    pub ip_limit: bool,
    pub speed_limit: bool,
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
        if idle.is_zero() {
            std::future::pending::<()>().await;
        }
        loop {
            let due = *self.0.lock().unwrap() + idle;
            tokio::time::sleep_until(due).await;
            if self.0.lock().unwrap().elapsed() >= idle {
                return;
            }
        }
    }
}

fn session_idle_timeout(config: &ServerConfig, transport: Transport) -> Duration {
    Duration::from_secs(match transport {
        Transport::Tcp => config.idle_timeout_secs,
        Transport::Udp => config
            .udp_idle_timeout_secs
            .unwrap_or(config.idle_timeout_secs),
    })
}

pub async fn serve(
    listener: TcpListener,
    config: ServerConfig,
    state: Arc<ServerState>,
    shutdown: CancellationToken,
) -> Result<(), Error> {
    let datagrams = if config.protocol == InboundProtocol::Ssr {
        Some(bind_datagrams(listener.local_addr()?)?)
    } else {
        None
    };
    serve_bound(
        Listeners {
            listener,
            datagrams,
        },
        config,
        state,
        shutdown,
    )
    .await
}

pub(crate) struct Listeners {
    listener: TcpListener,
    datagrams: Option<UdpSocket>,
}

fn inbound_socket(address: SocketAddr, datagram: bool) -> Result<socket2::Socket, Error> {
    let socket = socket2::Socket::new(
        socket2::Domain::for_address(address),
        if datagram {
            socket2::Type::DGRAM
        } else {
            socket2::Type::STREAM
        },
        Some(if datagram {
            socket2::Protocol::UDP
        } else {
            socket2::Protocol::TCP
        }),
    )?;
    if address.ip() == IpAddr::V6(Ipv6Addr::UNSPECIFIED) {
        socket.set_only_v6(false)?;
    }
    #[cfg(unix)]
    if !datagram {
        socket.set_reuse_address(true)?;
    }
    socket.set_nonblocking(true)?;
    socket.bind(&address.into())?;
    Ok(socket)
}

fn bind_datagrams(address: SocketAddr) -> Result<UdpSocket, Error> {
    UdpSocket::from_std(inbound_socket(address, true)?.into()).map_err(Into::into)
}

impl Listeners {
    pub(crate) fn bind(address: SocketAddr, protocol: InboundProtocol) -> Result<Self, Error> {
        let socket = inbound_socket(address, false)?;
        // Keep both sockets owned together: a UDP conflict drops the TCP bind too.
        let datagrams = if protocol == InboundProtocol::Ssr {
            Some(bind_datagrams(
                socket.local_addr()?.as_socket().ok_or(Error::Io)?,
            )?)
        } else {
            None
        };
        socket.listen(1024)?;
        let listener = TcpListener::from_std(socket.into())?;
        Ok(Self {
            listener,
            datagrams,
        })
    }
}

pub(crate) async fn serve_bound(
    listeners: Listeners,
    config: ServerConfig,
    state: Arc<ServerState>,
    shutdown: CancellationToken,
) -> Result<(), Error> {
    let Listeners {
        listener,
        datagrams,
    } = listeners;
    let limit = Arc::new(Semaphore::new(config.max_connections));
    let udp_budget = Arc::new(Semaphore::new(config.max_udp_sockets));
    let datagrams = datagrams.map(Arc::new);
    let datagram_stop = CancellationToken::new();
    let datagram_task = async {
        if let Some(socket) = datagrams {
            ssr_datagrams(
                socket,
                &config,
                &state,
                limit.clone(),
                udp_budget.clone(),
                &datagram_stop,
            )
            .await
        } else {
            datagram_stop.cancelled().await;
            Ok(())
        }
    };
    tokio::pin!(datagram_task);
    let mut tasks = JoinSet::new();
    let (result, datagram_finished) = loop {
        tokio::select! { biased;
            _=shutdown.cancelled()=>break (Ok(()), false),
            result=&mut datagram_task=>break (result, true),
            completed=tasks.join_next(),if !tasks.is_empty()=>{
                if let Some(Err(_))=completed {tracing::warn!(event="session_task_failed");}
            },
            accepted=listener.accept()=>{
                let (socket,source)=match accepted{Ok(v)=>v,Err(e)=>{
                    if matches!(e.kind(),std::io::ErrorKind::ConnectionAborted|std::io::ErrorKind::ConnectionReset|std::io::ErrorKind::Interrupted|std::io::ErrorKind::WouldBlock){
                        tokio::select!{_=shutdown.cancelled()=>break (Ok(()), false),_=tokio::time::sleep(Duration::from_millis(50))=>{}}
                        continue;
                    }
                    break (Err(Error::Io), false)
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
    datagram_stop.cancel();
    if !datagram_finished {
        let _ = datagram_task.await;
    }
    result
}
async fn connection(
    socket: TcpStream,
    source: SocketAddr,
    config: ServerConfig,
    state: Arc<ServerState>,
    udp_budget: Arc<Semaphore>,
) -> Result<(), Error> {
    socket.set_nodelay(true)?;
    let handshake = async {
        let (source, socket) =
            crate::proxy::accept_stream(socket, source, &config.proxy_protocol).await?;
        let inbound = state.inbound.read().unwrap().clone();
        if !inbound.matches(config.protocol) {
            return Err(Error::Config);
        }
        match (&inbound.kind, config.protocol) {
            (Kind::Disabled, InboundProtocol::Trojan) | (Kind::Trojan, InboundProtocol::Trojan) => {
                let tls_config = state.tls.read().unwrap().clone().ok_or(Error::TlsConfig)?;
                let tls = TlsAcceptor::from(tls_config)
                    .accept(socket)
                    .await
                    .map_err(|_| Error::Protocol)?;
                let mut tls = tls;
                let request = protocol::read_request(&mut tls).await?;
                let lease = reserve_tcp(
                    &state,
                    &request.credential,
                    source.ip(),
                    config.user_tcp_limit,
                )?;
                Ok::<_, Error>((
                    Channel::Tcp(Box::new(tls)),
                    request.destination,
                    request.transport,
                    lease,
                    true,
                ))
            }
            (Kind::Vmess(auth), InboundProtocol::Vmess) => {
                let session = crate::vmess::accept(socket, auth).await?;
                let credential = inbound.credential(session.user_id)?;
                let lease = reserve_tcp(&state, credential, source.ip(), config.user_tcp_limit)?;
                Ok((
                    session.channel,
                    session.destination,
                    session.transport,
                    lease,
                    false,
                ))
            }
            (Kind::Ssr(auth), InboundProtocol::Ssr) => {
                let session = crate::ssr::accept(socket, auth).await?;
                let credential = inbound.credential(session.user_id)?;
                let lease = reserve_tcp(&state, credential, source.ip(), config.user_tcp_limit)?;
                Ok((
                    session.channel,
                    session.destination,
                    session.transport,
                    lease,
                    false,
                ))
            }
            _ => Err(Error::Config),
        }
    };
    let (channel, destination, transport, mut lease, trojan) = timeout(
        Duration::from_secs(config.handshake_timeout_secs),
        handshake,
    )
    .await
    .map_err(|_| Error::Timeout)??;
    // Redis has its own bounded admission deadline. A slow coordinator must not
    // consume the client's protocol handshake budget or prevent local fallback.
    // Independent quotas run concurrently so the combined admission has one
    // coordinator deadline, rather than stacking two network waits. If either
    // rejects, dropping both futures/leases releases the other reservation.
    let (shared, tcp) = tokio::try_join!(
        distributed_lease(&state, &lease),
        tcp_distributed_lease(&state, &lease, config.user_tcp_limit),
    )?;
    lease.distributed = shared;
    lease.tcp_distributed = tcp;
    lease.distributed_speed_limit = state.distributed.as_ref().is_some_and(|v| v.speed_limit);
    lease.admit()?;
    let activity = Activity::new();
    let transfer = async {
        match (channel, transport) {
            (Channel::Tcp(mut stream), Transport::Tcp) => {
                let (outbound, dns) = select(&state, &destination, Transport::Tcp, &lease)?;
                let deadline = Instant::now() + Duration::from_secs(config.connect_timeout_secs);
                let mut upstream = timeout_at(
                    deadline,
                    connect_tcp(
                        &outbound,
                        &destination,
                        &lease,
                        config.block_private_addresses,
                        &dns,
                        deadline,
                    ),
                )
                .await
                .map_err(|_| Error::Timeout)??;
                let (mut cr, mut cw) = tokio::io::split(&mut stream);
                let (mut sr, mut sw) = upstream.split();
                tokio::try_join!(
                    pump(&mut cr, &mut sw, true, &lease, &state.meter, &activity),
                    pump(&mut sr, &mut cw, false, &lease, &state.meter, &activity)
                )?;
                Ok(())
            }
            (Channel::Tcp(stream), Transport::Udp) if trojan => {
                let (reader, writer) = tokio::io::split(stream);
                udp(
                    DatagramInput::Trojan(reader),
                    DatagramOutput::Trojan(writer),
                    &config,
                    &state,
                    &lease,
                    &activity,
                    udp_budget,
                )
                .await
            }
            (Channel::Udp { reader, writer }, Transport::Udp) => {
                udp(
                    DatagramInput::Fixed(reader, destination),
                    DatagramOutput::Fixed(writer),
                    &config,
                    &state,
                    &lease,
                    &activity,
                    udp_budget,
                )
                .await
            }
            _ => Err(Error::Protocol),
        }
    };
    let shared_cancel = shared_cancel(&lease);
    let result = tokio::select! { biased;
        _=lease.user.cancel.cancelled()=>Err(Error::Revoked),
        _=shared_cancel=>Err(Error::Revoked),
        _=activity.expired(session_idle_timeout(&config, transport))=>Err(Error::Timeout),
        result=transfer=>result,
    };
    // Drop returns local admission slots immediately; the distributed lease
    // releases its remote ownership in the background without blocking reuse.
    result
}

async fn shared_cancel(lease: &Lease) {
    async fn cancelled(lease: Option<&crate::distributed::DistributedLease>) {
        match lease {
            Some(lease) => lease.cancel_token().cancelled().await,
            None => std::future::pending::<()>().await,
        }
    }
    tokio::select! {
        _ = cancelled(lease.distributed.as_ref()) => {},
        _ = cancelled(lease.tcp_distributed.as_ref()) => {},
    }
}

fn reserve_tcp(
    state: &ServerState,
    credential: &str,
    source: IpAddr,
    max_tcp: u32,
) -> Result<Lease, Error> {
    let max_connections = state.distributed.as_ref().map_or(0, |v| v.max_connections);
    state
        .users
        .reserve_tcp_limited(credential, source, max_connections, max_tcp)
}

async fn tcp_distributed_lease(
    state: &ServerState,
    lease: &Lease,
    max_tcp: u32,
) -> Result<Option<crate::distributed::DistributedLease>, Error> {
    let Some(coordinator) = state.tcp_distributed.as_ref().filter(|_| max_tcp != 0) else {
        return Ok(None);
    };
    tokio::select! { biased;
        _ = lease.user.cancel.cancelled() => Err(Error::Revoked),
        result = coordinator.acquire_with_ip_tracking(lease.user.policy.id, lease.source, 0, max_tcp, 0.0, false)
            => result.map(Some).map_err(Error::from),
    }
}

fn reserve(state: &ServerState, credential: &str, source: IpAddr) -> Result<Lease, Error> {
    let max_connections = state
        .distributed
        .as_ref()
        .map_or(0, |limits| limits.max_connections);
    state
        .users
        .reserve_limited(credential, source, max_connections)
}

async fn distributed_lease(
    state: &ServerState,
    lease: &Lease,
) -> Result<Option<crate::distributed::DistributedLease>, Error> {
    let Some(shared) = &state.distributed else {
        return Ok(None);
    };
    tokio::select! {
        biased;
        _ = lease.user.cancel.cancelled() => Err(Error::Revoked),
        result = shared
        .coordinator
        .acquire_with_ip_tracking(
            lease.user.policy.id,
            lease.source,
            if shared.ip_limit { lease.user.policy.max_ips } else { 0 },
            shared.max_connections,
            if shared.speed_limit { lease.user.policy.speed_mbps } else { 0.0 },
            shared.ip_limit,
        ) => result.map(Some).map_err(Error::from),
    }
}
fn select(
    state: &ServerState,
    endpoint: &Endpoint,
    transport: Transport,
    lease: &Lease,
) -> Result<(Outbound, Arc<crate::dns::DnsResolver>), Error> {
    if lease.user.policy.forbidden_ports.contains(&endpoint.port) {
        return Err(Error::Policy);
    }
    if let Host::Ip(ip) = endpoint.host
        && forbidden(ip, lease)
    {
        return Err(Error::Policy);
    }
    let network = state.network.read().unwrap().clone();
    network
        .routes
        .choose(endpoint, transport, lease.user.policy.id, lease.source)
        .map(|out| (out, network.dns.clone()))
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
    dns: &crate::dns::DnsResolver,
    deadline: Instant,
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
            dns.lookup_with_budget(name, deadline.saturating_duration_since(Instant::now()))
                .await
                .map_err(|_| Error::Destination)?
                .into_iter()
                .take(128)
                .map(|ip| SocketAddr::new(ip, out.target.port))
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
    if out.bind_v4.is_some() && out.bind_v6.is_some() {
        addresses.sort_by_key(|a| match out.strategy {
            IpStrategy::V4First => a.is_ipv6(),
            IpStrategy::V6First => a.is_ipv4(),
        });
    }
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
    dns: &crate::dns::DnsResolver,
    deadline: Instant,
) -> Result<TcpStream, Error> {
    for remote in resolve(out, original, lease, private, dns, deadline).await? {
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
        wait_rate(lease, chunk.len(), activity).await?;
        let mut sent = 0;
        while sent < chunk.len() {
            let n = w.write(&chunk[sent..]).await?;
            if n == 0 {
                return Err(Error::Io);
            }
            // Protocol writers may accept plaintext into an encrypted frame
            // buffer. Only a completed flush has forwarded that payload.
            w.flush().await?;
            sent += n;
            meter.add(lease.user.policy.id, upload, n)?;
            activity.touch();
        }
    }
    // Empty UDP payloads still have an already-buffered protocol header.
    if bytes.is_empty() {
        w.flush().await?;
    }
    Ok(())
}
async fn wait_rate(lease: &Lease, bytes: usize, activity: &Activity) -> Result<(), Error> {
    let size = lease
        .user
        .limiter
        .chunk_size()
        .min(lease.node_limiter.chunk_size());
    let mut remaining = bytes;
    while remaining > 0 {
        let n = remaining.min(size);
        let wait = async {
            // Keep the same local buckets active across Redis failure/recovery.
            // Shared permissions add the aggregate cap when coordination works.
            lease.user.limiter.wait(&lease.node_limiter, n).await;
            if let Some(shared) = &lease.distributed
                && lease.distributed_speed_limit
            {
                shared.wait(n).await?;
            }
            Ok::<(), Error>(())
        };
        tokio::pin!(wait);
        let mut ticks = tokio::time::interval(Duration::from_millis(250));
        loop {
            tokio::select! {biased;result= &mut wait=>{result?;break},_=ticks.tick()=>activity.touch()}
        }
        remaining -= n;
    }
    Ok(())
}
// Some(Ok(())) is EOF; Some(Err(_)) retains the original read error until the
// caller has forwarded the already-read prefix. None means the batch can continue.
async fn read_upload_batch<R: AsyncRead + Unpin>(
    r: &mut R,
    buf: &mut [u8],
) -> (usize, Option<std::io::Result<()>>) {
    poll_fn(|cx| {
        let mut used = 0;
        for _ in 0..4 {
            let mut next = ReadBuf::new(&mut buf[used..]);
            match Pin::new(&mut *r).poll_read(cx, &mut next) {
                Poll::Ready(Ok(())) => {
                    let n = next.filled().len();
                    if n == 0 {
                        return Poll::Ready((used, Some(Ok(()))));
                    }
                    used += n;
                    if used == buf.len() {
                        break;
                    }
                }
                Poll::Ready(Err(error)) => return Poll::Ready((used, Some(Err(error)))),
                Poll::Pending if used == 0 => return Poll::Pending,
                Poll::Pending => break,
            }
        }
        Poll::Ready((used, None))
    })
    .await
}
async fn pump<R: AsyncRead + Unpin, W: AsyncWrite + Unpin>(
    r: &mut R,
    w: &mut W,
    upload: bool,
    lease: &Lease,
    meter: &Meter,
    activity: &Activity,
) -> Result<(), Error> {
    // Two 8100-byte SSR payloads avoid a third short frame after a full read.
    // This also fits VMess's 16384-byte wire body with its 16-byte tag and
    // at most 63 padding bytes. write_counted still confirms each flush.
    let mut buf = vec![0; 16_200];
    // Both directions share rate queues. Larger combined reads can delay a
    // small reply behind the upload's next reservation, so retain the original
    // read boundaries whenever local or shared rate limiting may apply.
    let coalesce_upload = upload
        && lease.user.limiter.is_unlimited()
        && lease.node_limiter.is_unlimited()
        && !(lease.distributed.is_some() && lease.distributed_speed_limit);
    loop {
        let (n, end) = if coalesce_upload {
            read_upload_batch(r, &mut buf).await
        } else {
            (r.read(&mut buf).await?, None)
        };
        if n != 0 {
            activity.touch();
            write_counted(w, &buf[..n], upload, lease, meter, activity).await?;
        }
        let finished = n == 0 || end.is_some();
        if let Some(end) = end {
            end?;
        }
        if finished {
            w.shutdown().await?;
            return Ok(());
        }
        if upload {
            // Bounded reads must also cooperate when both streams stay ready.
            tokio::task::coop::consume_budget().await;
        }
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
enum DatagramInput {
    Trojan(tokio::io::ReadHalf<BoxIo>),
    Fixed(Box<dyn PacketReader>, Endpoint),
    Queued(mpsc::Receiver<Datagram>),
}
impl DatagramInput {
    async fn read(&mut self) -> Result<Option<Datagram>, Error> {
        match self {
            Self::Trojan(reader) => protocol::read_datagram(reader).await.map(Some),
            Self::Fixed(reader, destination) => {
                Ok(reader.read_packet().await?.map(|payload| Datagram {
                    destination: destination.clone(),
                    payload,
                }))
            }
            Self::Queued(reader) => Ok(reader.recv().await),
        }
    }
}
enum DatagramOutput {
    Trojan(tokio::io::WriteHalf<BoxIo>),
    Fixed(Box<dyn PacketWriter>),
    Ssr(Arc<UdpSocket>, SocketAddr, crate::ssr::UdpResponder),
}
impl DatagramOutput {
    async fn shutdown(&mut self) -> Result<(), Error> {
        match self {
            Self::Trojan(writer) => writer.shutdown().await.map_err(Error::from),
            Self::Fixed(writer) => writer.shutdown().await,
            Self::Ssr(..) => Ok(()),
        }
    }
    async fn write(
        &mut self,
        frame: Datagram,
        lease: &Lease,
        meter: &Meter,
        activity: &Activity,
    ) -> Result<(), Error> {
        match self {
            Self::Trojan(writer) => {
                protocol::write_endpoint(writer, &frame.destination).await?;
                writer.write_u16(frame.payload.len() as u16).await?;
                writer.write_all(b"\r\n").await?;
                write_counted(writer, &frame.payload, false, lease, meter, activity).await?;
            }
            Self::Fixed(writer) => {
                wait_rate(lease, frame.payload.len(), activity).await?;
                writer.write_packet(&frame.payload).await?;
                meter.add(lease.user.policy.id, false, frame.payload.len())?;
                activity.touch();
            }
            Self::Ssr(socket, peer, auth) => {
                let packet = auth.encode(&frame.destination, &frame.payload)?;
                wait_rate(lease, frame.payload.len(), activity).await?;
                if socket.send_to(&packet, *peer).await? != packet.len() {
                    return Err(Error::Io);
                }
                meter.add(lease.user.policy.id, false, frame.payload.len())?;
                activity.touch();
            }
        }
        Ok(())
    }
}

async fn udp(
    mut reader: DatagramInput,
    mut writer: DatagramOutput,
    config: &ServerConfig,
    state: &ServerState,
    lease: &Lease,
    activity: &Activity,
    budget: Arc<Semaphore>,
) -> Result<(), Error> {
    let (send, mut receive) = mpsc::channel::<Datagram>(4);
    let (failed, mut failures) = mpsc::channel::<()>(1);
    let writing = std::sync::atomic::AtomicBool::new(false);
    let target_idle = Duration::from_secs(config.udp_idle_timeout_secs.unwrap_or(60));
    let upload = async {
        let mut sockets: HashMap<(SocketAddr, SocketAddr), UdpTarget> = HashMap::new();
        let mut cleanup = tokio::time::interval_at(
            Instant::now() + Duration::from_secs(1),
            Duration::from_secs(1),
        );
        cleanup.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            // Keep a partially read Trojan/VMess packet alive across cleanup
            // ticks; canceling and restarting it would corrupt framing.
            let next = reader.read();
            tokio::pin!(next);
            let frame = loop {
                tokio::select! {
                    result = &mut next => break result?,
                    _ = cleanup.tick(), if !sockets.is_empty() => reap_udp_targets(&mut sockets, target_idle).await,
                }
            };
            let Some(frame) = frame else {
                return Ok(());
            };
            activity.touch();
            reap_udp_targets(&mut sockets, target_idle).await;
            let (out, dns) = select(state, &frame.destination, Transport::Udp, lease)?;
            let deadline = Instant::now() + Duration::from_secs(config.connect_timeout_secs);
            let remotes = timeout_at(
                deadline,
                resolve(
                    &out,
                    &frame.destination,
                    lease,
                    config.block_private_addresses,
                    &dns,
                    deadline,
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
            wait_rate(lease, frame.payload.len(), activity).await?;
            let n = target.socket.send(&frame.payload).await?;
            state.meter.add(lease.user.policy.id, true, n)?;
            *target.last.lock().unwrap() = Instant::now();
            activity.touch();
            if n != frame.payload.len() {
                return Err(Error::Io);
            }
        }
    };
    let download = async {
        while let Some(frame) = receive.recv().await {
            writing.store(true, std::sync::atomic::Ordering::Relaxed);
            writer.write(frame, lease, &state.meter, activity).await?;
            writing.store(false, std::sync::atomic::Ordering::Relaxed);
        }
        Ok::<(), Error>(())
    };
    // Failure cancels DNS, throttling and both relay halves, including any partial frame.
    let result = tokio::select! {biased;_=failures.recv()=>Err(Error::Io),result=upload=>result,result=download=>result};
    // If EOF canceled an in-flight response, dropping the channel is an abort.
    // Do not let shutdown flush a buffered, now-unaccounted response afterward.
    if result.is_ok() && !writing.load(std::sync::atomic::Ordering::Relaxed) {
        timeout(
            Duration::from_secs(config.connect_timeout_secs),
            writer.shutdown(),
        )
        .await
        .map_err(|_| Error::Timeout)??;
    }
    result
}

async fn reap_udp_targets(
    sockets: &mut HashMap<(SocketAddr, SocketAddr), UdpTarget>,
    idle: Duration,
) {
    let stale: Vec<_> = sockets
        .iter()
        .filter(|(_, target)| target.last.lock().unwrap().elapsed() >= idle)
        .map(|(key, _)| *key)
        .collect();
    for key in stale {
        if let Some(mut target) = sockets.remove(&key) {
            target.task.abort();
            let _ = (&mut target.task).await;
        }
    }
}

/// Each authenticated SSR UDP association shares the same policy, meter and
/// resource budgets as TCP. Unauthenticated datagrams never create a task.
async fn ssr_datagrams(
    socket: Arc<UdpSocket>,
    config: &ServerConfig,
    state: &Arc<ServerState>,
    limit: Arc<Semaphore>,
    budget: Arc<Semaphore>,
    stop: &CancellationToken,
) -> Result<(), Error> {
    type Key = (SocketAddr, SocketAddr, u64, String);
    let mut associations: HashMap<Key, mpsc::Sender<Datagram>> = HashMap::new();
    let mut tasks = JoinSet::new();
    let mut bytes = vec![0u8; 65536];
    let proxy_protocol = config
        .udp_proxy_protocol
        .as_ref()
        .unwrap_or(&config.proxy_protocol);
    let result = loop {
        tokio::select! { biased;
            _=stop.cancelled()=>break Ok(()),
            done=tasks.join_next(),if !tasks.is_empty()=>{
                match done {
                    Some(Ok(key)) => { associations.remove(&key); }
                    Some(Err(_)) => break Err(Error::Io),
                    None => {}
                }
            }
            received=socket.recv_from(&mut bytes)=>{
                let (size, peer) = match received { Ok(value) => value, Err(_) => break Err(Error::Io) };
                let (source, packet) = match crate::proxy::datagram_source(&bytes[..size], peer, proxy_protocol) {
                    Ok(v) => v, Err(_) => continue,
                };
                let inbound = state.inbound.read().unwrap().clone();
                let Kind::Ssr(auth) = &inbound.kind else { continue; };
                let decoded = match crate::ssr::decode_udp(auth, packet) { Ok(v) => v, Err(_) => continue };
                let credential = match inbound.credential(decoded.user_id) { Ok(v) => v, Err(_) => continue };
                let key = (peer, source, decoded.user_id, credential.to_string());
                let frame = Datagram { destination: decoded.destination, payload: decoded.payload };
                if let Some(send) = associations.get(&key) {
                    let _ = send.try_send(frame);
                    continue;
                }
                let Ok(permit) = limit.clone().try_acquire_owned() else { continue; };
                let Ok(mut lease) = reserve(state, credential, source.ip()) else { continue; };
                let (send, receive) = mpsc::channel(4);
                if send.try_send(frame).is_err() { continue; }
                associations.insert(key.clone(), send);
                let config = config.clone(); let state = state.clone(); let budget = budget.clone();
                let socket = socket.clone(); let auth = auth.udp_responder();
                tasks.spawn(async move {
                    let _permit = permit;
                    let session = async {
                        lease.distributed = distributed_lease(&state, &lease).await?;
                        lease.distributed_speed_limit = state.distributed.as_ref().is_some_and(|v| v.speed_limit);
                        lease.admit()?;
                        let activity = Activity::new();
                        let shared_cancel = shared_cancel(&lease);
                        let result = tokio::select! { biased;
                            _=lease.user.cancel.cancelled()=>Err(Error::Revoked),
                            _=shared_cancel=>Err(Error::Revoked),
                            _=activity.expired(session_idle_timeout(&config, Transport::Udp))=>Err(Error::Timeout),
                            result=udp(DatagramInput::Queued(receive), DatagramOutput::Ssr(socket, peer, auth),
                                &config, &state, &lease, &activity, budget)=>result,
                        };
                        result
                    };
                    if let Err(error) = session.await { tracing::debug!(event="udp_association_closed",reason=%error); }
                    key
                });
            }
        }
    };
    tasks.abort_all();
    while tasks.join_next().await.is_some() {}
    result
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
