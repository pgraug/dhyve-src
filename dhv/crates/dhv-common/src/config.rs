use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Guest boot mode — controls which devices bhyve attaches and which image
/// files are required.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum GuestMode {
    /// Alpine Linux diskless boot (default): requires `base_image`; exposes
    /// the base image (and optionally a test image) as read-only pmem-backed
    /// regions and attaches a virtio-rng device.
    #[default]
    Alpine,
    /// Bare kernel mode: only a kernel image and an optional initramfs cpio.
    /// No block devices or virtio-rng are attached.  Used with the minimal
    /// `dhyve-guest-kernel` initramfs that runs entirely from memory.
    Bare,
}

/// Top-level `.dhv.toml` configuration.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Config {
    pub server: ServerConfig,
    #[serde(default)]
    pub workspace: WorkspaceConfig,
    pub build: BuildConfig,
    pub test: TestConfig,
    #[serde(default)]
    pub artifacts: Option<ArtifactsConfig>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServerConfig {
    pub host: String,
    pub user: String,
    pub base_path: String,
    pub socket: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct WorkspaceConfig {
    /// Defaults to `$USER` at runtime if `None`.
    pub name: Option<String>,
}

impl WorkspaceConfig {
    /// Returns the workspace name, falling back to `$USER`.
    pub fn effective_name(&self) -> String {
        self.name
            .clone()
            .or_else(|| std::env::var("USER").ok())
            .unwrap_or_else(|| "default".to_string())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BuildConfig {
    pub module: String,
    pub binary: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TestConfig {
    pub runs: u32,
    pub max_branches: String,
    pub timeout: u64,
    /// Kernel command line passed to the Linux guest.
    /// Falls back to a hardcoded determinism-focused default when absent.
    pub cmdline: Option<String>,
    /// Guest boot mode.  Defaults to `alpine` when not set.
    #[serde(default)]
    pub mode: GuestMode,
}

/// Optional guest image artifacts that are rsynced to the server alongside
/// source on `dhv push`.  All fields are optional; missing local files are
/// skipped with a warning rather than aborting the push.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ArtifactsConfig {
    /// Path to `vmlinuz-dhyve` (relative to repo root or absolute).
    pub vmlinuz: Option<PathBuf>,
    /// Path to `System.map-dhyve` for RIP translation.
    pub system_map: Option<PathBuf>,
    /// Path to `initramfs-dhyve`.
    pub initramfs: Option<PathBuf>,
    /// Path to `alpine-base.xfs.img`.
    pub base_image: Option<PathBuf>,
    /// Path to `test-layer.xfs.img` or another test-layer image (optional).
    pub test_image: Option<PathBuf>,
    /// Sub-directory inside `<workspace>/build/` on the server.
    /// Defaults to `"images"`.
    pub remote_dir: Option<String>,
}

impl ArtifactsConfig {
    pub fn effective_remote_dir(&self) -> &str {
        self.remote_dir.as_deref().unwrap_or("images")
    }
}

impl Config {
    /// Load config from the given path.
    pub fn load(path: &Path) -> Result<Self> {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("reading config file {}", path.display()))?;
        toml::from_str(&text).with_context(|| format!("parsing config file {}", path.display()))
    }

    /// Walk up from `start` looking for `.dhv.toml`.
    pub fn find_and_load(start: &Path) -> Result<(Self, PathBuf)> {
        let mut dir = start.to_path_buf();
        loop {
            let candidate = dir.join(".dhv.toml");
            if candidate.exists() {
                let cfg = Self::load(&candidate)?;
                return Ok((cfg, dir));
            }
            if !dir.pop() {
                anyhow::bail!("No .dhv.toml found (searched from {})", start.display());
            }
        }
    }
}
