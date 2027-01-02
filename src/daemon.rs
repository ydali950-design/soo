use crate::{
    Error,
    config::{Config, ServerConfig},
    inbound::{Inbound, ReplayCaches},
    journal::Journal,
    model::{Node, PanelSnapshot, UserSnapshot},
    panel::{PanelClient, PanelError},
    resources::NetworkResources,
    server::{self, ServerState},
    users::{Meter, Registry},
};
use sha2::{Digest, Sha256};
use std::{
    sync::{Arc, Mutex, RwLock},
    time::Duration,
};
use tokio::{
    sync::watch,
    time::{Instant, MissedTickBehavior},
};
use tokio_util::sync::CancellationToken;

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
    tls: [u8; 32],
    network: NetworkResources,
}
impl Revisions {
    fn load(
        config: &Config,
        state: &ServerState,
        network: NetworkResources,
    ) -> Result<Self, Error> {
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
        let new_tls = if config.server.protocol == crate::model::InboundProtocol::Trojan {
            Some(server::tls_from_bytes(&cert, &key)?)
        } else {
            None
        };
        if let Some(new_tls) = new_tls {
            *state.tls.write().unwrap() = Some(new_tls);
        }
        Ok(Self { tls, network })
    }
    async fn refresh_network(
        &mut self,
        config: &Config,
        state: &ServerState,
        remote: bool,
    ) -> Result<(), Error> {
        if let Some(network) = self.network.refresh(config, remote).await? {
            *state.network.write().unwrap() = network;
            tracing::info!(event = "network_rules_reloaded");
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
    config.scope()
}
fn check_base(config: &Config) -> Result<(), String> {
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
    Ok(())
}
pub async fn check(config: &Config) -> Result<(), String> {
    check_base(config)?;
    NetworkResources::load(config)
        .await
        .map_err(|e| e.to_string())?;
    Ok(())
}
pub async fn run(config: Config, shutdown: CancellationToken) -> Result<(), String> {
    check_base(&config)?;
    let (resources, network) = tokio::select! { biased;
        _ = shutdown.cancelled() => return Ok(()),
        result = NetworkResources::load(&config) => result.map_err(|e| e.to_string())?,
    };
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
    let meter = Arc::new(Meter::with_alive_threshold(
        config.panel.submit_alive_ip_min_traffic * 1024,
    ));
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
    let mut server_config = config.server.clone();
    if server_config.port_from_panel {
        server_config.listen.set_port(panel_port(&node, &snapshot)?);
    }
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
    let tcp_distributed = if let Some(configured) = config
        .tcp_distributed
        .as_ref()
        .filter(|_| config.server.user_tcp_limit != 0)
    {
        let url = match &configured.url {
            Some(url) => url.clone(),
            None => std::env::var(&configured.url_env)
                .map_err(|_| "tcp_distributed_url_missing".to_string())?,
        };
        Some(
            crate::distributed::Coordinator::new_tcp(
                &url,
                &configured.namespace,
                Duration::from_secs(configured.lease_secs),
                Duration::from_secs(configured.timeout_secs),
            )
            .map_err(|e| e.to_string())?,
        )
    } else {
        None
    };
    let state = Arc::new(ServerState {
        users: users.clone(),
        meter: meter.clone(),
        network: RwLock::new(network),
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
        tcp_distributed,
    });
    let revisions = Revisions::load(&config, &state, resources).map_err(|e| e.to_string())?;
    let listeners = server::Listeners::bind(server_config.listen, server_config.protocol)
        .map_err(|_| "listener_bind_failed".to_string())?;
    let stop = CancellationToken::new();
    let _stop_guard = stop.clone().drop_guard();
    let (listen_updates, listen_receiver) = watch::channel(server_config.listen.port());
    let mut server_task = tokio::spawn(listener_loop(
        listeners,
        server_config,
        state.clone(),
        listen_receiver,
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
            result=&mut server_task=>(result.map_err(|_|"listener_task_failed".to_string()).and_then(|v|v),true),
            result=sync_loop(&config,&panel,&state,&last_sync,revisions,&listen_updates)=>(result,false),
            result=report_loop(&config,&panel,&state,&mut journal,started)=>(result,false),
            _=&mut stale_task=>(Err("stale_monitor_stopped".into()),false),
            _=alive_loop(&config,&panel,&state)=>(Err("alive_monitor_stopped".into()),false),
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

fn panel_port(node: &Node, snapshot: &PanelSnapshot) -> Result<u16, String> {
    node.listen_port
        .or(snapshot.listen_port)
        .filter(|port| *port != 0)
        .ok_or_else(|| "panel_listen_port_missing".to_string())
}

async fn listener_loop(
    mut listeners: server::Listeners,
    mut config: ServerConfig,
    state: Arc<ServerState>,
    mut updates: watch::Receiver<u16>,
    shutdown: CancellationToken,
) -> Result<(), String> {
    loop {
        let generation_stop = shutdown.child_token();
        let serving = server::serve_bound(
            listeners,
            config.clone(),
            state.clone(),
            generation_stop.clone(),
        );
        tokio::pin!(serving);
        let (next, port) = loop {
            tokio::select! { biased;
                _=shutdown.cancelled()=>{
                    generation_stop.cancel();
                    return serving.await.map_err(|e|e.to_string());
                },
                result=&mut serving=>return result.map_err(|e|e.to_string()),
                changed=updates.changed()=>{
                    if changed.is_err() {
                        generation_stop.cancel();
                        let _ = serving.await;
                        return Err("listener_updates_stopped".into());
                    }
                    let port = *updates.borrow_and_update();
                    if port == config.listen.port() { continue; }
                    let mut address = config.listen;
                    address.set_port(port);
                    match server::Listeners::bind(address, config.protocol) {
                        Ok(next)=>break (next, port),
                        Err(_)=>tracing::warn!(event="listener_reload_failed",reason="listener_bind_failed"),
                    }
                }
            }
        };
        generation_stop.cancel();
        serving.await.map_err(|e| e.to_string())?;
        if shutdown.is_cancelled() {
            return Ok(());
        }
        listeners = next;
        config.listen.set_port(port);
        tracing::info!(event = "listener_reloaded");
    }
}

async fn sync_loop(
    config: &Config,
    panel: &PanelClient,
    state: &ServerState,
    last_sync: &Mutex<Option<Instant>>,
    mut revisions: Revisions,
    listen_updates: &watch::Sender<u16>,
) -> Result<(), String> {
    let mut timer = tokio::time::interval(Duration::from_secs(config.panel.sync_secs));
    timer.set_missed_tick_behavior(MissedTickBehavior::Skip);
    timer.tick().await;
    let mut remote_timer = tokio::time::interval(Duration::from_secs(60));
    remote_timer.set_missed_tick_behavior(MissedTickBehavior::Skip);
    remote_timer.tick().await;
    loop {
        tokio::select! { biased;
            _ = timer.tick() => {},
            _ = remote_timer.tick() => {
                if revisions.refresh_network(config, state, true).await.is_err() {
                    tracing::warn!(event = "network_rules_reload_rejected");
                }
                continue;
            }
        }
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
            let next_port = if config.server.port_from_panel {
                // Disabled/empty snapshots must still revoke users even when an
                // SSR carrier record (and thus its port) is no longer present.
                match panel_port(&node, &snapshot) {
                    Ok(port) => Some(port),
                    Err(_)
                        if match &snapshot.users {
                            UserSnapshot::Disabled => true,
                            UserSnapshot::Active(users) => users.is_empty(),
                        } =>
                    {
                        None
                    }
                    Err(reason) => {
                        state.users.revoke_all();
                        *last_sync.lock().unwrap() = None;
                        return Err(reason);
                    }
                }
            } else {
                None
            };
            let mut synced = last_sync.lock().unwrap();
            state
                .users
                .apply(snapshot.users, node.speed_mbps)
                .map_err(|e| e.to_string())?;
            *state.inbound.write().unwrap() = Arc::new(inbound);
            *synced = Some(Instant::now());
            if let Some(port) = next_port {
                // Publish every successful refresh so a failed bind is retried.
                let _ = listen_updates.send(port);
            }
            Ok::<(), String>(())
        };
        match update.await {
            Ok(()) => {
                tracing::info!(event = "panel_sync_ok", node_id = config.panel.node_id);
            }
            Err(reason) => tracing::warn!(event = "panel_sync_failed", reason),
        }
        if revisions
            .refresh_network(config, state, false)
            .await
            .is_err()
        {
            tracing::warn!(event = "network_rules_reload_rejected");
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
async fn alive_loop(config: &Config, panel: &PanelClient, state: &ServerState) {
    let seconds = if config.panel.submit_alive_ip_min_traffic == 0 {
        30
    } else {
        config.panel.report_secs
    };
    let mut timer = tokio::time::interval(Duration::from_secs(seconds));
    timer.set_missed_tick_behavior(MissedTickBehavior::Skip);
    timer.tick().await;
    let (updates, mut receiver) = watch::channel(Arc::new(Vec::new()));
    let windows = async {
        loop {
            timer.tick().await;
            // Slow or failed HTTP must not extend the accounting window. Empty
            // windows also replace queued snapshots, so stale IPs are not replayed.
            let alive = state.meter.take_alive(state.users.alive());
            updates.send_replace(Arc::new(alive));
        }
    };
    let reports = async {
        while receiver.changed().await.is_ok() {
            // Drop the watch read guard before awaiting the network request.
            let alive = receiver.borrow_and_update().clone();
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
    };
    // Both futures belong to the daemon lifetime; no reporting task survives shutdown.
    tokio::select! { _ = windows => {}, _ = reports => {} }
}
