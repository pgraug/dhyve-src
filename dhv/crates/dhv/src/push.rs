use anyhow::{Context, Result};
use dhv_common::config::Config;
use dhv_common::protocol::{ClientMessage, ServerMessage, read_message, write_message};
use indicatif::{ProgressBar, ProgressStyle};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use tokio::net::UnixStream;
use tracing::{info, warn};

/// Check with dhvd that a push is allowed (connects to the local Unix socket).
///
/// Called either directly on-server, or via `--check-only` relay from the
/// off-server client.
pub async fn check_push_allowed(config: &Config) -> Result<()> {
    let workspace = config.workspace.effective_name();
    let socket_path = &config.server.socket;

    let mut stream = UnixStream::connect(socket_path)
        .await
        .with_context(|| format!("connecting to dhvd socket {}", socket_path))?;

    write_message(&mut stream, &ClientMessage::Push { workspace }).await?;

    let response: ServerMessage = read_message(&mut stream).await?;
    match response {
        ServerMessage::PushAllowed => Ok(()),
        ServerMessage::PushBlocked { reason } => {
            anyhow::bail!("push blocked: {}", reason);
        }
        ServerMessage::Error { message } => anyhow::bail!("dhvd error: {}", message),
        other => anyhow::bail!("unexpected response from dhvd: {:?}", other),
    }
}

/// Rsync source tree and artifacts to the server.  Called by the off-server
/// client after the lock check has already passed via SSH relay.
pub async fn rsync_all(config: &Config, repo_root: &Path) -> Result<()> {
    let workspace = config.workspace.effective_name();

    rsync_source(config, &workspace, repo_root).await?;

    if let Some(artifacts) = &config.artifacts {
        let remote_dir = artifacts.effective_remote_dir().to_string();
        let remote_dir = format!(
            "{}@{}:{}/{}/build/{}/",
            config.server.user, config.server.host, config.server.base_path, workspace, remote_dir
        );

        let pairs: Vec<(Option<&PathBuf>, &str)> = vec![
            (artifacts.vmlinuz.as_ref(), "vmlinuz-dhyve"),
            (artifacts.system_map.as_ref(), "System.map-dhyve"),
            (artifacts.initramfs.as_ref(), "initramfs-dhyve"),
            (artifacts.base_image.as_ref(), "alpine-base.xfs.img"),
            (artifacts.test_image.as_ref(), "test-layer.xfs.img"),
        ];

        for (cfg_path, label) in pairs {
            let resolved = match cfg_path {
                None => continue,
                Some(p) => {
                    if p.is_absolute() {
                        p.clone()
                    } else {
                        repo_root.join(p)
                    }
                }
            };
            if !resolved.exists() {
                warn!(
                    "artifact {} not found at {} — skipping",
                    label,
                    resolved.display()
                );
                continue;
            }
            let remote_dest = format!("{}{}", remote_dir, label);
            rsync_file(label, &resolved, &remote_dest)?;
        }
    }

    println!("Push complete.");
    Ok(())
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn rsync_source(
    config: &Config,
    workspace: &str,
    repo_root: &Path,
) -> impl std::future::Future<Output = Result<()>> {
    let dest = format!(
        "{}@{}:{}/{}/src/",
        config.server.user, config.server.host, config.server.base_path, workspace
    );
    let src = repo_root.to_path_buf();
    async move {
        let pb = spinner("Syncing source...");
        let status = tokio::process::Command::new("rsync")
            .args([
                "-avz",
                "--delete",
                "--exclude=.git",
                "--exclude=/target/",
                "--exclude=.dhv-built",
                "--filter=:- .gitignore",
            ])
            .arg(format!("{}/", src.display()))
            .arg(&dest)
            .stdout(Stdio::inherit())
            .stderr(Stdio::inherit())
            .status()
            .await
            .context("running rsync")?;
        pb.finish_and_clear();
        if !status.success() {
            anyhow::bail!("rsync source failed with exit code {:?}", status.code());
        }
        Ok(())
    }
}

fn rsync_file(label: &str, local: &Path, remote_dest: &str) -> Result<()> {
    info!("Syncing {}...", label);
    let status = std::process::Command::new("rsync")
        .args(["-az"])
        .arg(local)
        .arg(remote_dest)
        .status()
        .context("running rsync for artifact")?;
    if !status.success() {
        anyhow::bail!("rsync {} failed with exit code {:?}", label, status.code());
    }
    Ok(())
}

fn spinner(msg: &str) -> ProgressBar {
    let pb = ProgressBar::new_spinner();
    pb.set_style(
        ProgressStyle::default_spinner()
            .template("{spinner:.cyan} {msg}")
            .unwrap(),
    );
    pb.set_message(msg.to_string());
    pb.enable_steady_tick(std::time::Duration::from_millis(80));
    pb
}
