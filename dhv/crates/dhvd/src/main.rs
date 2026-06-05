mod cleanup;
mod debug_session;
mod director;
mod director_runner;
mod queue;
mod runner;
mod test_runner;
mod vmmapi;

use anyhow::Result;
use clap::Parser;
use dhv_common::config::Config;
use queue::Daemon;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::net::UnixListener;
use tracing::info;
extern crate libc;

#[derive(Parser)]
#[command(name = "dhvd", about = "dhyve queue daemon", version)]
struct Cli {
    /// Path to the .dhv.toml config file.
    /// Falls back to $DHV_CONFIG, then /etc/dhvd/dhv.toml.
    #[arg(long, short)]
    config: Option<PathBuf>,
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "dhvd=info".into()),
        )
        .init();

    let cli = Cli::parse();

    // Load config: --config flag > $DHV_CONFIG env > default path.
    let config_path = cli
        .config
        .or_else(|| std::env::var("DHV_CONFIG").ok().map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from("/etc/dhvd/dhv.toml"));

    let config = Config::load(&config_path)?;
    let socket_path = config.server.socket.clone();

    // Remove stale socket if present.
    let _ = std::fs::remove_file(&socket_path);

    // Set umask to 0o117 so the socket is created as srwxrwx--- (0o660 + x bits
    // from bind = 0o770), allowing any member of the owning group to connect.
    // We want wheel-group members (developers) to be able to reach dhvd.
    let old_umask = unsafe { libc::umask(0o117) };
    let listener = UnixListener::bind(&socket_path)?;
    unsafe { libc::umask(old_umask) };
    info!("dhvd listening on {}", socket_path);

    let daemon = Arc::new(Daemon::new(config));

    // Spawn the background job executor.
    let daemon_exec = Arc::clone(&daemon);
    tokio::spawn(async move {
        daemon_exec.run_executor().await;
    });

    loop {
        let (stream, _) = listener.accept().await?;
        let daemon_ref = Arc::clone(&daemon);
        tokio::spawn(async move {
            if let Err(e) = daemon_ref.handle_client(stream).await {
                tracing::warn!("client handler error: {}", e);
            }
        });
    }
}
