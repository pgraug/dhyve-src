use dhv_common::protocol::LoadedModule;
use digest::Digest;
use sha2::Sha256;
use std::path::Path;
use tracing::{info, warn};

/// Full cleanup sweep.  Called before every test run and on `dhv clean`.
/// `module_path` is the path to the workspace's `vmm.ko` to load after the
/// sweep.  Pass `None` to skip the load step (e.g. for `dhv clean`).
pub fn full_sweep(module_path: Option<&Path>) -> anyhow::Result<()> {
    kill_bhyve_procs();
    destroy_vmm_devices();
    teardown_tap_interfaces();
    unload_vmm()?;
    if let Some(path) = module_path {
        load_vmm(path)?;
    }

    Ok(())
}

fn kill_bhyve_procs() {
    info!("cleanup: killing stray bhyve processes");
    let _ = std::process::Command::new("pkill")
        .args(["-9", "bhyve"])
        .status();
    let _ = std::process::Command::new("pkill")
        .args(["-9", "-f", "^bhyve: "])
        .status();
}

fn destroy_vmm_devices() {
    info!("cleanup: destroying /dev/vmm/* devices");
    if let Ok(rd) = std::fs::read_dir("/dev/vmm") {
        for entry in rd.flatten() {
            let vm_name = entry.file_name().to_string_lossy().into_owned();
            let _ = std::process::Command::new("bhyvectl")
                .args(["--destroy", &format!("--vm={}", vm_name)])
                .status();
        }
    }
}

fn teardown_tap_interfaces() {
    info!("cleanup: tearing down tap interfaces");
    if let Ok(out) = std::process::Command::new("ifconfig").arg("-l").output() {
        let ifaces = String::from_utf8_lossy(&out.stdout);
        for iface in ifaces.split_whitespace() {
            if iface.starts_with("tap") {
                let _ = std::process::Command::new("ifconfig")
                    .args([iface, "destroy"])
                    .status();
            }
        }
    }
}

fn unload_vmm() -> anyhow::Result<()> {
    info!("cleanup: unloading vmm kernel module");
    let status = std::process::Command::new("kldunload").arg("vmm").status();
    match status {
        Ok(s) if s.success() => {}
        Ok(_) => {
            let out = std::process::Command::new("kldstat").output()?;
            let loaded = String::from_utf8_lossy(&out.stdout);
            if loaded.contains("vmm.ko") {
                anyhow::bail!("cleanup: failed to unload busy vmm.ko module");
            }
        }
        Err(e) => return Err(e.into()),
    }

    // Verify it's gone.
    let out = std::process::Command::new("kldstat").output()?;
    let loaded = String::from_utf8_lossy(&out.stdout);
    if loaded.contains("vmm.ko") {
        warn!("cleanup: vmm.ko still listed in kldstat after unload");
        anyhow::bail!("cleanup: vmm.ko still loaded after unload attempt");
    }

    Ok(())
}

fn load_vmm(path: &Path) -> anyhow::Result<()> {
    info!("cleanup: loading vmm.ko from {}", path.display());
    let status = std::process::Command::new("kldload").arg(path).status();
    match status {
        Ok(s) if s.success() => info!("cleanup: vmm.ko loaded successfully"),
        Ok(s) => anyhow::bail!("cleanup: kldload failed with status {:?}", s.code()),
        Err(e) => return Err(e.into()),
    }

    let loaded = loaded_vmm_module()
        .ok_or_else(|| anyhow::anyhow!("cleanup: vmm.ko not present after kldload"))?;
    if loaded.path != path.display().to_string() {
        anyhow::bail!(
            "cleanup: wrong vmm.ko loaded: expected {}, got {}",
            path.display(),
            loaded.path
        );
    }

    Ok(())
}

/// Checksum a file with SHA-256 and return the hex string.
pub fn sha256_file(path: &Path) -> anyhow::Result<String> {
    let data = std::fs::read(path)?;
    let hash = Sha256::digest(&data);
    Ok(format!("{:x}", hash))
}

/// Return info about the currently loaded vmm.ko module (if any), including
/// its SHA-256 checksum.  Best-effort; returns `None` if vmm is not loaded
/// or the module file cannot be found.
pub fn loaded_vmm_module() -> Option<LoadedModule> {
    let out = std::process::Command::new("kldstat")
        .args(["-v"])
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout);

    // kldstat output looks like:
    //   Id Refs Address            Size     Name
    //    1  ... ...                ...      kernel
    //    4    1 0xffffffff...      ...      vmm.ko
    for line in text.lines() {
        if line.contains("vmm.ko") {
            // Try to find the path via kldstat -n vmm
            let path_out = std::process::Command::new("kldstat")
                .args(["-v", "-n", "vmm"])
                .output()
                .ok()?;
            let path_text = String::from_utf8_lossy(&path_out.stdout);
            let path_str = line
                .split('(')
                .nth(1)
                .and_then(|s| s.split(')').next())
                .map(|s| s.to_string())
                .or_else(|| {
                    path_text
                        .lines()
                        .find_map(|detail| detail.split('(').nth(1))
                        .and_then(|s| s.split(')').next())
                        .map(|s| s.to_string())
                })?;
            let sha = sha256_file(Path::new(&path_str)).unwrap_or_default();
            return Some(LoadedModule {
                path: path_str,
                sha256: sha,
                workspace: None, // TODO: track which workspace loaded the module
            });
        }
    }
    None
}
