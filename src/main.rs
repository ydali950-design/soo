use clap::{Parser, Subcommand};
use soo::{config::Config, daemon, journal::Journal};
use std::{path::PathBuf, process::ExitCode};
use tokio_util::sync::CancellationToken;
use tracing_subscriber::{filter::Targets, prelude::*};

#[derive(Parser)]
#[command(name = "soo", version, about = "Native Rust SSPanel node server")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}
#[derive(Subcommand)]
enum Command {
    /// Validate configuration, routes and TLS files without contacting the panel.
    Check {
        #[arg(short, long)]
        config: PathBuf,
    },
    /// Run the native Trojan TLS node.
    Run {
        #[arg(short, long)]
        config: PathBuf,
    },
    /// Show pending and quarantined batch counts while the node is stopped.
    Batches {
        #[arg(short, long)]
        config: PathBuf,
    },
}
fn main() -> ExitCode {
    // Poll I/O and timers more often when busy relays keep the run queue populated.
    let Ok(runtime) = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .event_interval(8)
        .build()
    else {
        eprintln!("runtime_build_failed");
        return ExitCode::FAILURE;
    };
    runtime.block_on(run_cli())
}

async fn run_cli() -> ExitCode {
    tracing_subscriber::registry()
        .with(
            tracing_subscriber::fmt::layer()
                .json()
                .with_target(false)
                .with_filter(Targets::new().with_target("soo", tracing::Level::INFO)),
        )
        .init();
    match execute(Cli::parse()).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(reason) => {
            tracing::error!(event = "command_failed", reason);
            ExitCode::FAILURE
        }
    }
}
async fn execute(cli: Cli) -> Result<(), String> {
    match cli.command {
        Command::Check { config } => {
            let config = Config::load(&config).map_err(|e| e.to_string())?;
            daemon::check(&config)?;
            println!("configuration_valid");
            Ok(())
        }
        Command::Batches { config } => {
            let config = Config::load(&config).map_err(|e| e.to_string())?;
            if !config.state.database.is_file() {
                return Err("state_database_missing".into());
            }
            let journal = Journal::open(&config.state.database, &daemon::scope(&config))
                .map_err(|e| e.to_string())?;
            let s = journal.summary().map_err(|e| e.to_string())?;
            println!("pending={} quarantined={}", s.pending, s.quarantined);
            Ok(())
        }
        Command::Run { config } => {
            let config = Config::load(&config).map_err(|e| e.to_string())?;
            let stop = CancellationToken::new();
            let signal = stop.clone();
            tokio::spawn(async move {
                #[cfg(unix)]
                {
                    if let Ok(mut term) =
                        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
                    {
                        tokio::select! {_=tokio::signal::ctrl_c()=>{},_=term.recv()=>{}};
                    } else {
                        let _ = tokio::signal::ctrl_c().await;
                    }
                }
                #[cfg(not(unix))]
                {
                    let _ = tokio::signal::ctrl_c().await;
                }
                signal.cancel();
            });
            daemon::run(config, stop).await
        }
    }
}
