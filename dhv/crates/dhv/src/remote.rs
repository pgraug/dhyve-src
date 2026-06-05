use anyhow::{Context, Result};
use tokio::io::AsyncBufReadExt;

use dhv_common::config::Config;

/// Returns `true` when this process is already running on the FreeBSD test
/// server (either via the explicit env var set by dhvd, or by OS detection).
pub fn is_on_server() -> bool {
    std::env::var("DHV_SERVER").is_ok() || std::env::consts::OS == "freebsd"
}

/// Relay a `dhv` sub-command over SSH and stream stdout/stderr back to the
/// terminal.  `args` is the full argument list after the binary name, e.g.
/// `["queue"]` or `["cancel", "some-test-id"]`.
///
/// The local config is serialised as JSON and passed via `DHV_CONFIG_JSON` so
/// the remote `dhv` process doesn't need to find a `.dhv.toml` on the server.
///
/// Uses a plain `ssh` subprocess (no ControlMaster) so the connection is fully
/// torn down before any subsequent rsync can start.  The remote command is
/// passed as a single shell-quoted string to avoid word-splitting on the JSON.
pub async fn relay(config: &Config, args: &[&str]) -> Result<()> {
    // Resolve the workspace name on the client before serialising so that the
    // remote process sees an explicit name and never falls back to $USER on the
    // server (which may differ from the local user).
    let mut config = config.clone();
    config.workspace.name = Some(config.workspace.effective_name());

    let config_json = serde_json::to_string(&config)?;

    // Shell-escape the JSON for single-quoting: replace each ' with '\''.
    // serde_json compact output never emits bare single-quote characters in
    // field names or number/bool/null values; they can only appear inside
    // string values.  The escaping handles that case correctly too.
    let escaped_json = config_json.replace('\'', r"'\''");

    // Build the remote command as a single string executed by sh -c so the
    // JSON value is treated as one token regardless of spaces or special chars.
    let mut remote_parts = vec![
        format!("DHV_CONFIG_JSON='{}'", escaped_json),
        "dhv".to_string(),
    ];
    for arg in args {
        remote_parts.push(shell_quote(arg));
    }
    let remote_cmd = remote_parts.join(" ");

    let mut cmd = tokio::process::Command::new("ssh");
    cmd.arg(format!("{}@{}", config.server.user, config.server.host));
    cmd.arg(remote_cmd);

    cmd.stdout(std::process::Stdio::piped());
    cmd.stderr(std::process::Stdio::piped());

    let mut child = cmd.spawn().context("spawning ssh")?;

    let stdout = child.stdout.take().expect("stdout piped");
    let stderr = child.stderr.take().expect("stderr piped");

    let mut stdout_lines = tokio::io::BufReader::new(stdout).lines();
    let mut stderr_lines = tokio::io::BufReader::new(stderr).lines();

    let mut stdout_done = false;
    let mut stderr_done = false;
    loop {
        if stdout_done && stderr_done {
            break;
        }
        tokio::select! {
            line = stdout_lines.next_line(), if !stdout_done => {
                match line? {
                    Some(l) => println!("{}", l),
                    None => stdout_done = true,
                }
            }
            line = stderr_lines.next_line(), if !stderr_done => {
                match line? {
                    Some(l) => eprintln!("{}", l),
                    None => stderr_done = true,
                }
            }
        }
    }

    let status = child.wait().await.context("waiting for ssh")?;
    if !status.success() {
        std::process::exit(status.code().unwrap_or(1));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// Wrap a string in single quotes, escaping any embedded single quotes.
/// Safe for passing untrusted-ish values as arguments to a remote sh invocation.
fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}
