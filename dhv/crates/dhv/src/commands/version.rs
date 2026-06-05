use anyhow::{Context, Result};

use crate::config;
use crate::remote;

pub async fn run(daemon: bool) -> Result<()> {
    print_client_version();

    if daemon {
        print_daemon_version().await?;
    }

    Ok(())
}

pub fn print_client_version() {
    println!("dhv {}", env!("CARGO_PKG_VERSION"));
}

pub fn print_daemon_version_local() {
    println!("dhvd {}", env!("CARGO_PKG_VERSION"));
}

async fn print_daemon_version() -> Result<()> {
    let (cfg, _) = config::load()?;

    if remote::is_on_server() {
        print_daemon_version_local();
        return Ok(());
    }

    let output = tokio::process::Command::new("ssh")
        .arg(format!("{}@{}", cfg.server.user, cfg.server.host))
        .arg("dhvd --version")
        .output()
        .await
        .context("running dhvd --version over ssh")?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        if stderr.is_empty() {
            anyhow::bail!(
                "failed to query daemon version (exit code {:?})",
                output.status.code()
            );
        }
        anyhow::bail!("failed to query daemon version: {}", stderr);
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    let line = stdout.lines().find(|line| !line.trim().is_empty());
    match line {
        Some(version) => println!("{}", version.trim()),
        None => anyhow::bail!("failed to parse daemon version output"),
    }

    Ok(())
}
