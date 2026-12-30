use crate::{
    Error,
    config::Config,
    inbound::{Inbound, ReplayCaches},
    journal::Journal,
    panel::{PanelClient, PanelError},
    routing::RouteTable,
    server::{self, ServerState},
    users::{Meter, Registry},
};
use sha2::{Digest, Sha256};
use std::{
    path::Path,
    sync::{Arc, Mutex, RwLock},
    time::Duration,
};
use tokio::{
    net::TcpListener,
    time::{Instant, MissedTickBehavior},
};
use tokio_util::sync::CancellationToken;

fn route_bytes(path: Option<&Path>) -> Result<Option<Vec<u8>>, Error> {
    path.map(|p| crate::config::read_limited(p, 256 * 1024))
        .transpose()
}
fn parse_routes(raw: Option<&[u8]>) -> Result<Arc<RouteTable>, Error> {
    Ok(Arc::new(match raw {
        None => RouteTable::direct(),
        Some(raw) => RouteTable::parse(std::str::from_utf8(raw).map_err(|_| Error::Config)?)
            .map_err(|_| Error::Config)?,
    }))
}
fn tls_bytes(config: &Config) -> Result<(Vec<u8>, Vec<u8>), Error> {
    Ok((
        crate::config::read_limited(&config.server.certificate, 512 * 1024)?,
        crate::config::read_limited(&config.server.private_key, 64 * 1024)?,
    ))
}
fn tls_revision(cert: &[u8], key: &[u8]) -> [u8; 32] {
    let mut hash = Sha256::new();
    hash.update((cert.len() as u64).to_le_bytes());
    hash.update(cert);
    hash.update(key);
    hash.finalize().into()
}
struct Revisions {
    routes: Option<[u8; 32]>,
    tls: [u8; 32],
}
impl Revisions {
    fn load(config: &Config, state: &ServerState) -> Result<Self, Error> {
        let raw = route_bytes(config.routes.as_deref())?;
        let routes = raw.as_ref().map(|v| Sha256::digest(v).into());
        let (cert, key) = if config.server.protocol == crate::model::InboundProtocol::Trojan {
            tls_bytes(config)?
        } else {
            (Vec::new(), Vec::new())
        };
        let tls = if config.server.protocol == crate::model::InboundProtocol::Trojan {
            tls_revision(&cert, &key)
        } else {
            [0; 32]
        };
        let new_routes = parse_routes(raw.as_deref())?;
        let new_tls = if config.server.protocol == crate::model::InboundProtocol::Trojan {
            Some(server::tls_from_bytes(&cert, &key)?)
        } else {
            None
        };
        *state.routes.write().unwrap() = new_routes;
        if let Some(new_tls) = new_tls {
            *state.tls.write().unwrap() = Some(new_tls);
        }
        Ok(Self { routes, tls })
    }
    fn refresh_routes(&mut self, config: &Config, state: &ServerState) -> Result<(), Error> {
        let raw = route_bytes(config.routes.as_deref())?;
        let revision = raw.as_ref().map(|v| Sha256::digest(v).into());
        if revision != self.routes {
            let new = parse_routes(raw.as_deref())?;
            *state.routes.write().unwrap() = new;
            self.routes = revision;
        }
        Ok(())
    }
    fn refresh_tls(&mut self, config: &Config, state: &ServerState) -> Result<(), Error> {
        if config.server.protocol != crate::model::InboundProtocol::Trojan {
            return Ok(());
        }
        let (cert, key) = tls_bytes(config)?;
        let revision = tls_revision(&cert, &key);
        if revision != self.tls {
            let new = server::tls_from_bytes(&cert, &key)?;
            *state.tls.write().unwrap() = Some(new);
            self.tls = revision;
        }
        Ok(())
    }
}
pub fn scope(config: &Config) -> String {
    hex::encode(Sha256::digest(format!(
        "{}\n{}",
        config.panel.base_url.trim_end_matches('/'),
        config.panel.node_id
    )))
}
pub fn check(config: &Config) -> Result<(), String> {
    config.validate().map_err(|e| e.to_string())?;
    PanelClient::new(
        &config.panel.base_url,
        "configuration-check".into(),
        config.panel.node_id,
        Duration::from_secs(config.panel.request_timeout_secs),
        config.panel.allow_http_loopback,
    )
    .map_err(|e| e.to_string())?;
    if config.server.protocol == crate::model::InboundProtocol::Trojan {
        server::tls_config(&config.server.certificate, &config.server.private_key)
            .map_err(|e| e.to_string())?;
    }
    parse_routes(
        route_bytes(config.routes.as_deref())
            .map_err(|e| e.to_string())?
            .as_deref(),
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}
pub async fn run(config: Config, shutdown: CancellationToken) -> Result<(), String> {
    check(&config)?;
    let key = match &config.panel.key {
        Some(key) => key.clone(),
        None => std::env::var(&config.panel.key_env)
            .map_err(|_| "panel_key_environment_missing".to_string())?,
    };
    if key.is_empty() {
        return Err("panel_key_environment_empty".into());
    }
    let panel = PanelClient::new(
        &config.panel.base_url,
        key,
        config.panel.node_id,
        Duration::from_secs(config.panel.request_timeout_secs),
        config.panel.allow_http_loopback,
    )
    .map_err(|e| e.to_string())?;
    if let Some(parent) = config
        .state
        .database
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        && !parent.exists()
    {
        std::fs::create_dir_all(parent).map_err(|_| "state_directory_failed".to_string())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700))
                .map_err(|_| "state_permissions_failed".to_string())?;
        }
    }
    let mut journal =
        Journal::open(&config.state.database, &scope(&config)).map_err(|e| e.to_string())?;
    let recovered = journal.summary().map_err(|e| e.to_string())?;
    if recovered.quarantined > 0 {
        tracing::warn!(
            event = "traffic_requires_reconciliation",
            batches = recovered.quarantined
        );
    }
    let users = Arc::new(Registry::default());
    let meter = Arc::new(Meter::default());
    let initial = async {
        let node = panel.node().await.map_err(|e| e.to_string())?;
        if node.protocol != config.server.protocol {
            return Err("panel_protocol_mismatch".to_string());
        }
        Ok::<_, String>((
            node,
            panel
                .users_for(config.server.protocol)
                .await
                .map_err(|e| e.to_string())?,
        ))
    };
    let (node, snapshot) =
        tokio::select! {biased;_=shutdown.cancelled()=>return Ok(()),result=initial=>result?};
    let replays = ReplayCaches::default();
    let inbound = Arc::new(Inbound::build(&snapshot, &replays).map_err(|e| e.to_string())?);
    users
        .apply(snapshot.users, node.speed_mbps)
        .map_err(|e| e.to_string())?;
    let distributed = if let Some(configured) = config.distributed.as_ref().filter(|configured| {
        configured.ip_limit || configured.speed_limit || configured.max_connections_per_user != 0
    }) {
        let url = match &configured.url {
            Some(url) => url.clone(),
            None => std::env::var(&configured.url_env)
                .map_err(|_| "distributed_url_missing".to_string())?,
        };
        Some(server::SharedLimits {
            coordinator: crate::distributed::Coordinator::new(
                &url,
                &configured.namespace,
                Duration::from_secs(configured.lease_secs),
                Duration::from_secs(configured.timeout_secs),
            )
            .map_err(|e| e.to_string())?,
            max_connections: configured.max_connections_per_user,
            ip_limit: configured.ip_limit,
            speed_limit: configured.speed_limit,
        })
    } else {
        None
    };
    let state = Arc::new(ServerState {
        users: users.clone(),
        meter: meter.clone(),
        routes: RwLock::new(Arc::new(RouteTable::direct())),
        tls: RwLock::new(
            if config.server.protocol == crate::model::InboundProtocol::Trojan {
                Some(
                    server::tls_config(&config.server.certificate, &config.server.private_key)
                        .map_err(|e| e.to_string())?,
                )
            } else {
                None
            },
        ),
        inbound: RwLock::new(inbound),
        replays,
        distributed,
    });
    let revisions = Revisions::load(&config, &state).map_err(|e| e.to_string())?;
    let listener = TcpListener::bind(config.server.listen)
        .await
        .map_err(|_| "listener_bind_failed".to_string())?;
    let stop = CancellationToken::new();
    let _stop_guard = stop.clone().drop_guard();
    let mut server_task = tokio::spawn(server::serve(
        listener,
        config.server.clone(),
        state.clone(),
        stop.clone(),
    ));
    let last_sync = Arc::new(Mutex::new(Some(Instant::now())));
    let mut stale_task = {
        let config = config.clone();
        let state = state.clone();
        let last_sync = last_sync.clone();
        let stop = stop.clone();
        tokio::spawn(async move {
            tokio::select! {biased;_=stop.cancelled()=>{},_=stale_loop(&config,&state,&last_sync)=>{}}
        })
    };
    let started = Instant::now();
    tracing::info!(
        event = "listening",
        node_id = config.panel.node_id,
        version = env!("CARGO_PKG_VERSION")
    );
    let (result, server_finished) = {
        tokio::select! { biased;
            _=shutdown.cancelled()=>(Ok(()),false),
            result=&mut server_task=>(result.map_err(|_|"listener_task_failed".to_string()).and_then(|v|v.map_err(|e|e.to_string())),true),
            result=sync_loop(&config,&panel,&state,&last_sync,revisions)=>(result,false),
            result=report_loop(&config,&panel,&state,&mut journal,started)=>(result,false),
            _=&mut stale_task=>(Err("stale_monitor_stopped".into()),false),
            _=alive_loop(&panel,&state)=>(Err("alive_monitor_stopped".into()),false),
        }
    };
    stop.cancel();
    users.revoke_all();
    if !server_finished {
        let _ = server_task.await;
    }
    // Keep the process lock through the last durable checkpoint and bounded send.
    if !stale_task.is_finished() {
        let _ = stale_task.await;
    }
    journal.quarantine_inflight().map_err(|e| e.to_string())?;
    let final_flush = match tokio::time::timeout(
        Duration::from_secs(20),
        report_once(&panel, &state, &mut journal, false),
    )
    .await
    {
        Ok(result) => result,
        Err(_) => {
            journal.quarantine_inflight().map_err(|e| e.to_string())?;
            Err("shutdown_traffic_deadline_exceeded".into())
        }
    };
    tracing::info!(event = "stopped", node_id = config.panel.node_id);
    result.and(final_flush)
}
async fn sync_loop(
    config: &Config,
    panel: &PanelClient,
    state: &ServerState,
    last_sync: &Mutex<Option<Instant>>,
    mut revisions: Revisions,
) -> Result<(), String> {
    let mut timer = tokio::time::interval(Duration::from_secs(config.panel.sync_secs));
    timer.set_missed_tick_behavior(MissedTickBehavior::Skip);
    timer.tick().await;
    loop {
        timer.tick().await;
        let update = async {
            let node = panel
                .node()
                .await
                .map_err(|e| sync_panel_error(e, state, last_sync))?;
            if node.protocol != config.server.protocol {
                state.users.revoke_all();
                *last_sync.lock().unwrap() = None;
                return Err("panel_protocol_mismatch".to_string());
            }
            let snapshot = panel
                .users_for(config.server.protocol)
                .await
                .map_err(|e| sync_panel_error(e, state, last_sync))?;
            let inbound = Inbound::build(&snapshot, &state.replays).map_err(|e| e.to_string())?;
            let mut synced = last_sync.lock().unwrap();
            state
                .users
                .apply(snapshot.users, node.speed_mbps)
                .map_err(|e| e.to_string())?;
            *state.inbound.write().unwrap() = Arc::new(inbound);
            *synced = Some(Instant::now());
            Ok::<(), String>(())
        };
        match update.await {
            Ok(()) => {
                tracing::info!(event = "panel_sync_ok", node_id = config.panel.node_id);
            }
            Err(reason) => tracing::warn!(event = "panel_sync_failed", reason),
        }
        if revisions.refresh_routes(config, state).is_err() {
            tracing::warn!(event = "route_reload_rejected");
        }
        if revisions.refresh_tls(config, state).is_err() {
            tracing::warn!(event = "tls_reload_rejected");
        }
    }
}
fn sync_panel_error(
    error: PanelError,
    state: &ServerState,
    last_sync: &Mutex<Option<Instant>>,
) -> String {
    if matches!(error, PanelError::Unsupported) {
        state.users.revoke_all();
        *last_sync.lock().unwrap() = None;
    }
    error.to_string()
}
async fn stale_loop(config: &Config, state: &ServerState, last_sync: &Mutex<Option<Instant>>) {
    let mut timer = tokio::time::interval(Duration::from_secs(1));
    timer.set_missed_tick_behavior(MissedTickBehavior::Skip);
    loop {
        timer.tick().await;
        let mut synced = last_sync.lock().unwrap();
        if synced.is_some_and(|t| t.elapsed() >= Duration::from_secs(config.panel.stale_secs)) {
            state.users.revoke_all();
            *synced = None;
            tracing::warn!(event = "authorization_snapshot_expired");
        }
    }
}
async fn report_loop(
    config: &Config,
    panel: &PanelClient,
    state: &ServerState,
    journal: &mut Journal,
    started: Instant,
) -> Result<(), String> {
    let mut timer = tokio::time::interval(Duration::from_secs(config.panel.report_secs));
    timer.set_missed_tick_behavior(MissedTickBehavior::Skip);
    if !journal.pending().map_err(|e| e.to_string())?.is_empty() {
        report_once(panel, state, journal, false).await?;
    }
    timer.tick().await;
    loop {
        timer.tick().await;
        report_once(panel, state, journal, true).await?;
        let load = std::fs::read_to_string("/proc/loadavg")
            .ok()
            .and_then(|v| v.split_whitespace().next().map(str::to_owned));
        if let Some(load) = load
            && let Err(e) = panel
                .report_status(&load, started.elapsed().as_secs())
                .await
        {
            tracing::warn!(event="node_status_failed",reason=%e);
        }
    }
}
async fn report_once(
    panel: &PanelClient,
    state: &ServerState,
    journal: &mut Journal,
    heartbeat: bool,
) -> Result<(), String> {
    let alive = state.users.alive();
    let traffic = state.meter.take(&alive);
    if traffic.is_empty() && heartbeat && journal.pending().map_err(|e| e.to_string())?.is_empty() {
        if let Err(e) = panel.report_traffic(&[]).await {
            tracing::warn!(event="empty_traffic_report_failed",reason=%e);
        }
    } else if !traffic.is_empty()
        && let Err(e) = journal.stage(&traffic)
    {
        state.meter.restore(&traffic).map_err(|e| e.to_string())?;
        return Err(e.to_string());
    }
    for batch in journal.pending().map_err(|e| e.to_string())? {
        journal.mark_sending(batch.id).map_err(|e| e.to_string())?;
        match panel.report_traffic(&batch.traffic).await {
            Ok(()) => {
                journal.acknowledge(batch.id).map_err(|e| e.to_string())?;
                tracing::info!(event = "traffic_acknowledged", batch_id = batch.id);
            }
            Err(e) => {
                journal.quarantine(batch.id).map_err(|e| e.to_string())?;
                tracing::warn!(event="traffic_requires_reconciliation",batch_id=batch.id,reason=%e);
            }
        }
    }
    Ok(())
}
async fn alive_loop(panel: &PanelClient, state: &ServerState) {
    let mut timer = tokio::time::interval(Duration::from_secs(30));
    timer.set_missed_tick_behavior(MissedTickBehavior::Skip);
    timer.tick().await;
    loop {
        timer.tick().await;
        let alive = state.users.alive();
        if alive.is_empty() {
            continue;
        }
        match tokio::time::timeout(Duration::from_secs(20), panel.report_alive(&alive)).await {
            Ok(Ok(())) => {}
            Ok(Err(e)) => tracing::warn!(event="alive_report_failed",reason=%e),
            Err(_) => tracing::warn!(
                event = "alive_report_failed",
                reason = "request_deadline_exceeded"
            ),
        }
    }
}
