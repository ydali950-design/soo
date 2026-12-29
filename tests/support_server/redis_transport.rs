//! Faults only the test-owned TCP path; never changes or pauses the Redis server.
use std::time::Duration;
use tokio::{
    net::{TcpListener, TcpStream},
    sync::{mpsc, oneshot},
    task::{JoinHandle, JoinSet},
    time::timeout,
};
use tokio_util::sync::CancellationToken;

#[derive(Clone, Copy)]
pub enum Mode {
    Forward,
    Blackhole,
    Reject,
}

pub struct Transport {
    pub url: String,
    commands: mpsc::Sender<(Mode, oneshot::Sender<()>)>,
    stop: CancellationToken,
    task: JoinHandle<()>,
}

impl Transport {
    pub async fn start(upstream: Option<&str>, initial: Mode) -> Self {
        let mut url = reqwest::Url::parse(upstream.unwrap_or("redis://127.0.0.1/")).unwrap();
        assert_eq!(
            url.scheme(),
            "redis",
            "test transport requires plaintext Redis"
        );
        let remote = upstream.map(|_| {
            (
                url.host_str().unwrap().to_owned(),
                url.port().unwrap_or(6379),
            )
        });
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        url.set_host(Some("127.0.0.1")).unwrap();
        url.set_port(Some(listener.local_addr().unwrap().port()))
            .unwrap();
        let (commands, mut receiver) = mpsc::channel::<(Mode, oneshot::Sender<()>)>(1);
        let stop = CancellationToken::new();
        let stopped = stop.clone();
        let task = tokio::spawn(async move {
            let mut mode = initial;
            let mut jobs = JoinSet::new();
            loop {
                tokio::select! { biased;
                    _ = stopped.cancelled() => break,
                    command = receiver.recv() => {
                        let Some((next, acknowledged)) = command else { break };
                        jobs.abort_all();
                        while jobs.join_next().await.is_some() {}
                        mode = next;
                        let _ = acknowledged.send(());
                    },
                    accepted = listener.accept() => {
                        let (mut incoming, _) = accepted.unwrap();
                        match mode {
                            Mode::Reject => drop(incoming),
                            Mode::Blackhole => { jobs.spawn(async move {
                                let _socket = incoming;
                                std::future::pending::<()>().await;
                            }); },
                            Mode::Forward => {
                                let (host, port) = remote.clone().expect("forward needs an upstream");
                                jobs.spawn(async move {
                                    if let Ok(Ok(mut outgoing)) = timeout(
                                        Duration::from_secs(10), TcpStream::connect((host.as_str(), port))
                                    ).await {
                                        let _ = tokio::io::copy_bidirectional(&mut incoming, &mut outgoing).await;
                                    }
                                });
                            }
                        }
                    },
                    _ = jobs.join_next(), if !jobs.is_empty() => {}
                }
            }
            jobs.abort_all();
            while jobs.join_next().await.is_some() {}
        });
        Self {
            url: url.to_string(),
            commands,
            stop,
            task,
        }
    }

    pub async fn set_mode(&self, mode: Mode) {
        let (done, waiting) = oneshot::channel();
        self.commands.send((mode, done)).await.unwrap();
        timeout(Duration::from_secs(3), waiting)
            .await
            .unwrap()
            .unwrap();
    }

    pub async fn finish(mut self) {
        self.stop.cancel();
        timeout(Duration::from_secs(3), &mut self.task)
            .await
            .unwrap()
            .unwrap();
    }
}

// Cancellation also covers early assertion failures without touching Redis itself.
impl Drop for Transport {
    fn drop(&mut self) {
        self.stop.cancel();
    }
}
