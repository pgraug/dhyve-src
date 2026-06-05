use anyhow::{Context, Result};
use dhv_common::config::Config;
use std::path::PathBuf;

/// Load config, checking in order:
///   1. `DHV_CONFIG_JSON` env var (set by the relay so the remote process
///      doesn't need a `.dhv.toml` on the server filesystem)
///   2. Walk up from cwd looking for `.dhv.toml`
///
/// Returns `(Config, repo_root)`. When loaded from the env var the repo_root
/// is the current directory (it's not used on the server side anyway).
pub fn load() -> Result<(Config, PathBuf)> {
    if let Ok(json) = std::env::var("DHV_CONFIG_JSON") {
        let config: Config = serde_json::from_str(&json).context("parsing DHV_CONFIG_JSON")?;
        return Ok((config, std::env::current_dir()?));
    }
    let cwd = std::env::current_dir()?;
    Config::find_and_load(&cwd)
}
