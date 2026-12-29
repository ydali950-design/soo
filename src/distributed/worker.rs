use super::*;
use tokio::time::timeout_at;

const BATCH_SIZE: usize = 128;

pub(super) enum Command {
    Acquire {
        state: Arc<LeaseState>,
        reply: Option<oneshot::Sender<Result<(), LimitError>>>,
        deadline: Instant,
    },
    Close {
        state: Arc<LeaseState>,
        reply: Option<oneshot::Sender<()>>,
    },
}

struct Worker {
    remote: Option<Remote>,
    next_check: Instant,
    retry_delay: Duration,
}

fn active(core: &Core) -> Vec<Arc<LeaseState>> {
    core.live
        .lock()
        .unwrap()
        .values()
        .filter_map(Weak::upgrade)
        .filter(|state| state.admitted.load(Ordering::Acquire) && !state.cancelled.is_cancelled())
        .collect()
}

fn acquire_command(
    pipeline: &mut redis::Pipeline,
    core: &Core,
    state: &LeaseState,
    restoring: bool,
) {
    pipeline
        .cmd("EVALSHA")
        .arg(ACQUIRE.get_hash())
        .arg(state.keys.len())
        .arg(&state.keys)
        .arg(core.ttl.as_millis() as u64)
        .arg(state.max_ips)
        .arg(state.max_connections)
        .arg(&state.source)
        .arg(&state.session)
        .arg(&state.owner)
        .arg(state.speed)
        .arg(u8::from(restoring));
}

impl Worker {
    fn failed(&mut self, core: &Core) {
        let mut view = core.view.lock().unwrap();
        if !view.offline {
            tracing::warn!(event = "distributed_degraded", reason = "redis_unavailable");
        }
        view.offline = true;
        view.revision = view.revision.wrapping_add(1);
        if let Some(remote) = view.remote.take() {
            remote.interrupted.cancel();
        }
        if let Some(remote) = self.remote.take() {
            remote.interrupted.cancel();
        }
        self.next_check = Instant::now() + self.retry_delay;
        self.retry_delay = (self.retry_delay * 2).min(Duration::from_secs(5));
    }

    async fn connect(&mut self, core: &Core, deadline: Instant) -> Result<(), Fault> {
        let settings = redis::AsyncConnectionConfig::new()
            .set_connection_timeout(Some(core.timeout))
            .set_response_timeout(Some(core.timeout));
        let connection = timeout_at(
            deadline,
            core.client
                .get_multiplexed_async_connection_with_config(&settings),
        )
        .await
        .map_err(|_| Fault::Transport)??;
        let mut pipeline = redis::pipe();
        for body in [
            include_str!("acquire.lua"),
            include_str!("release.lua"),
            include_str!("rate.lua"),
        ] {
            pipeline
                .cmd("SCRIPT")
                .arg("LOAD")
                .arg([include_str!("common.lua"), body].concat());
        }
        let mut target = connection.clone();
        let hashes: Vec<String> = timeout_at(deadline, pipeline.query_async(&mut target))
            .await
            .map_err(|_| Fault::Transport)??;
        if hashes != [ACQUIRE.get_hash(), RELEASE.get_hash(), RATE.get_hash()] {
            return Err(Fault::Transport);
        }
        self.remote = Some(Remote {
            connection,
            epoch: core.epoch.fetch_add(1, Ordering::AcqRel) + 1,
            interrupted: CancellationToken::new(),
        });
        Ok(())
    }

    fn publish(&mut self, core: &Core) -> bool {
        let mut view = core.view.lock().unwrap();
        let Some(remote) = &self.remote else {
            return false;
        };
        // Fault and publication use the same view lock. A transport fault can
        // never be overwritten by an in-flight heartbeat from the old epoch.
        if remote.interrupted.is_cancelled() {
            return false;
        }
        if view.offline {
            tracing::info!(event = "distributed_recovered", reason = "redis_available");
        }
        view.offline = false;
        view.remote = Some(remote.clone());
        self.retry_delay = Duration::from_millis(250);
        self.next_check = Instant::now() + core.ttl / 3;
        let epoch = remote.epoch;
        drop(view);
        core.admission_recovered(epoch);
        true
    }

    fn finish(command: Command, outcome: Result<(), LimitError>, epoch: Option<u64>) {
        match command {
            Command::Acquire { state, reply, .. } => {
                let outcome = if state.cancelled.is_cancelled() {
                    Err(LimitError::Cancelled)
                } else if state.admitted.load(Ordering::Acquire) {
                    Ok(())
                } else {
                    outcome
                };
                if outcome.is_ok() {
                    state.admitted.store(true, Ordering::Release);
                    if let Some(epoch) = epoch {
                        state.registered_epoch.store(epoch, Ordering::Release);
                    }
                }
                if let Some(reply) = reply {
                    let _ = reply.send(outcome);
                }
            }
            Command::Close { state, reply } => {
                state.registered_epoch.store(0, Ordering::Release);
                if let Some(reply) = reply {
                    let _ = reply.send(());
                }
            }
        }
    }

    async fn handle(
        &mut self,
        core: &Core,
        command: Command,
        receiver: &mut mpsc::Receiver<Command>,
    ) {
        let mut commands = vec![command];
        while commands.len() < BATCH_SIZE {
            let Ok(command) = receiver.try_recv() else {
                break;
            };
            commands.push(command);
        }
        for command in &commands {
            if let Command::Acquire {
                state, deadline, ..
            } = command
                && *deadline <= Instant::now()
            {
                state.admitted.store(true, Ordering::Release);
            }
        }
        // Caller deadlines are per admission. One old queued caller must not
        // shorten the actual Redis request budget for the rest of this batch.
        let deadline = Instant::now() + core.timeout;
        if self.remote.is_none() && !core.view.lock().unwrap().offline {
            if self.connect(core, deadline).await.is_err() {
                self.failed(core);
            } else {
                self.publish(core);
            }
        }
        let remote = self
            .remote
            .clone()
            .filter(|remote| !remote.interrupted.is_cancelled());
        if remote.is_none() || core.view.lock().unwrap().offline {
            for command in commands {
                Self::finish(command, Ok(()), None);
            }
            return;
        }
        let remote = remote.unwrap();
        let mut pipeline = redis::pipe();
        // Locally admitted sessions are in this weak inventory even when the
        // bounded command queue was full. Register them ahead of new strict
        // admissions; ordinary healthy renewals never mark new requests local.
        let repairs: Vec<_> = active(core)
            .into_iter()
            .filter(|state| {
                state.registered_epoch.load(Ordering::Acquire) != remote.epoch
                    && !core
                        .view
                        .lock()
                        .unwrap()
                        .blocked_users
                        .contains(&state.user)
            })
            .collect();
        for state in &repairs {
            acquire_command(&mut pipeline, core, state, true);
        }
        let mut submitted = Vec::new();
        for command in commands {
            match &command {
                Command::Acquire { state, .. } => {
                    if state.cancelled.is_cancelled()
                        || core
                            .view
                            .lock()
                            .unwrap()
                            .blocked_users
                            .contains(&state.user)
                    {
                        Self::finish(command, Ok(()), None);
                        continue;
                    }
                    acquire_command(
                        &mut pipeline,
                        core,
                        state,
                        state.admitted.load(Ordering::Acquire),
                    );
                }
                Command::Close { state, .. } => {
                    pipeline
                        .cmd("EVALSHA")
                        .arg(RELEASE.get_hash())
                        .arg(state.keys.len())
                        .arg(&state.keys)
                        .arg(&state.session)
                        .arg(&state.owner)
                        .arg(&state.source);
                }
            }
            submitted.push(command);
        }
        if submitted.is_empty() && repairs.is_empty() {
            return;
        }
        let mut connection = remote.connection.clone();
        let results: Result<Result<Vec<i64>, RedisError>, _> =
            timeout_at(deadline, pipeline.query_async(&mut connection)).await;
        let results = match results {
            Ok(Ok(results)) if results.len() == repairs.len() + submitted.len() => results,
            _ => {
                self.failed(core);
                for command in submitted {
                    Self::finish(command, Ok(()), None);
                }
                return;
            }
        };
        let mut results = results.into_iter();
        for state in repairs {
            match results.next().unwrap() {
                1 => {
                    if !state.cancelled.is_cancelled() {
                        state
                            .registered_epoch
                            .store(remote.epoch, Ordering::Release);
                    }
                }
                -2 | 4 => core.fault(&remote, state.user, Fault::Metadata),
                _ => self.failed(core),
            }
        }
        for (command, result) in submitted.into_iter().zip(results) {
            let user = match &command {
                Command::Acquire { state, .. } | Command::Close { state, .. } => state.user,
            };
            let closing = matches!(command, Command::Close { .. });
            match result {
                1 => Self::finish(command, Ok(()), Some(remote.epoch)),
                0 if closing => Self::finish(command, Ok(()), None),
                2 if !closing => Self::finish(command, Err(LimitError::IpLimit), None),
                3 if !closing => Self::finish(command, Err(LimitError::ConnectionLimit), None),
                -2 | 4 => {
                    core.fault(&remote, user, Fault::Metadata);
                    Self::finish(command, Ok(()), None);
                }
                _ => {
                    self.failed(core);
                    Self::finish(command, Ok(()), None);
                }
            }
        }
        core.admission_recovered(remote.epoch);
    }

    async fn register_existing(&mut self, core: &Core) -> Result<(), Fault> {
        let remote = self.remote.clone().ok_or(Fault::Transport)?;
        let revision = core.view.lock().unwrap().revision;
        let active = active(core);
        if active.is_empty() {
            return Ok(());
        }
        let mut pipeline = redis::pipe();
        for state in &active {
            acquire_command(&mut pipeline, core, state, true);
        }
        let mut connection = remote.connection.clone();
        let results: Vec<i64> = timeout(core.timeout, pipeline.query_async(&mut connection))
            .await
            .map_err(|_| Fault::Transport)??;
        if results.len() != active.len() {
            return Err(Fault::Transport);
        }
        let mut failed_users = HashSet::new();
        let mut restored_users = HashSet::new();
        let mut view = core.view.lock().unwrap();
        if remote.interrupted.is_cancelled() {
            return Err(Fault::Transport);
        }
        for (state, result) in active.iter().zip(results) {
            if state.cancelled.is_cancelled() {
                continue;
            }
            match result {
                1 => {
                    state
                        .registered_epoch
                        .store(remote.epoch, Ordering::Release);
                    restored_users.insert(state.user);
                }
                -2 | 4 => {
                    state.registered_epoch.store(0, Ordering::Release);
                    failed_users.insert(state.user);
                }
                _ => return Err(Fault::Transport),
            }
        }
        for user in &failed_users {
            if view.blocked_users.insert(*user) {
                tracing::warn!(event = "distributed_degraded", reason = "lease_metadata");
            }
        }
        // A concurrent metadata fault must not be cleared by an older snapshot.
        if view.revision == revision {
            for user in restored_users.difference(&failed_users) {
                if view.blocked_users.remove(user) {
                    tracing::info!(event = "distributed_recovered", reason = "lease_metadata");
                }
            }
        }
        Ok(())
    }
}

pub(super) async fn run(core: Weak<Core>, mut receiver: mpsc::Receiver<Command>) {
    let mut worker = Worker {
        remote: None,
        next_check: Instant::now(),
        retry_delay: Duration::from_millis(250),
    };
    loop {
        let Some(shared) = core.upgrade() else {
            break;
        };
        if worker
            .remote
            .as_ref()
            .is_some_and(|remote| remote.interrupted.is_cancelled())
        {
            worker.failed(&shared);
        }
        let timed = shared.view.lock().unwrap().offline || !active(&shared).is_empty();
        let wake = shared.wake.clone();
        // No strong Core/lease is retained while idle. An offline coordinator
        // still probes on schedule after its last session has closed.
        drop(shared);
        let command = tokio::select! {
            biased;
            _ = sleep_until(worker.next_check), if timed => None,
            command = receiver.recv() => Some(command),
            _ = wake.notified() => None,
        };
        let Some(shared) = core.upgrade() else {
            break;
        };
        match command {
            Some(None) => break,
            Some(Some(command)) => worker.handle(&shared, command, &mut receiver).await,
            None => {
                let offline = shared.view.lock().unwrap().offline;
                if offline && Instant::now() < worker.next_check {
                    continue;
                }
                if worker
                    .remote
                    .as_ref()
                    .is_some_and(|remote| remote.interrupted.is_cancelled())
                {
                    worker.failed(&shared);
                    continue;
                }
                if worker.remote.is_none()
                    && worker
                        .connect(&shared, Instant::now() + shared.timeout)
                        .await
                        .is_err()
                {
                    worker.failed(&shared);
                    continue;
                }
                // Commit a single completed snapshot. Queued commands are
                // handled in bounded FIFO batches, never drained until quiet.
                if worker.register_existing(&shared).await.is_err() || !worker.publish(&shared) {
                    worker.failed(&shared);
                }
            }
        }
    }
}
