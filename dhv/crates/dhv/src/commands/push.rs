use anyhow::Result;

use crate::config;
use crate::remote::is_on_server;

pub async fn run(check_only: bool) -> Result<()> {
    let (cfg, repo_root) = config::load()?;

    if is_on_server() || check_only {
        // On the server (or when invoked with --check-only from the relay):
        // hit dhvd directly over the Unix socket.
        return crate::push::check_push_allowed(&cfg).await;
    }

    // Off-server: relay the lock check to the server first, then rsync locally.
    //
    // We can't open the server's Unix socket directly from macOS, so we run
    // `dhv push --check-only` on the server over SSH.  If it exits non-zero
    // (push is blocked), we abort before touching rsync.
    crate::remote::relay(&cfg, &["push", "--check-only"]).await?;

    // Lock check passed — rsync source and artifacts locally.
    crate::push::rsync_all(&cfg, &repo_root).await?;

    // Always follow a successful push with an incremental remote build so the
    // workspace bhyve/vmm.ko match the pushed source tree.
    crate::commands::build::run().await
}
