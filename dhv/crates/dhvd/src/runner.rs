use anyhow::Result;
use chrono::Utc;
use dhv_common::config::Config;
use dhv_common::protocol::{RunMetadata, RunOutcome, ServerMessage, Stream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;
use tokio::sync::{Notify, mpsc};
use tracing::{info, warn};

use crate::queue::PendingJob;

// ---------------------------------------------------------------------------
// Job directory helpers
// ---------------------------------------------------------------------------

/// Returns the per-job directory under `/tmp/dhvd/`.
pub fn job_dir(test_id: &str) -> String {
    format!("/tmp/dhvd/{}", test_id)
}

/// Path to the JSON metadata file for a job.
pub fn meta_path(test_id: &str) -> String {
    format!("{}/meta.json", job_dir(test_id))
}

// ---------------------------------------------------------------------------
// JobRunner
// ---------------------------------------------------------------------------

pub struct JobRunner<'a> {
    config: &'a Config,
    job: &'a PendingJob,
}

impl<'a> JobRunner<'a> {
    pub fn new(config: &'a Config, job: &'a PendingJob) -> Self {
        Self { config, job }
    }

    pub async fn build_only(&self, response_tx: &mpsc::Sender<ServerMessage>) -> i32 {
        let workspace_path = format!("{}/{}", self.config.server.base_path, self.job.workspace);

        match self.build(&workspace_path, response_tx).await {
            Ok(()) => 0,
            Err((e, build_output)) => {
                warn!("build-only {}: build failed: {}", self.job.workspace, e);
                for (stream, line) in build_output {
                    let _ = response_tx
                        .send(ServerMessage::Output { stream, data: line })
                        .await;
                }
                let _ = response_tx
                    .send(ServerMessage::Output {
                        stream: Stream::Stderr,
                        data: format!("BUILD FAILED: {}\n", e),
                    })
                    .await;
                1
            }
        }
    }

    /// Execute the job: cleanup sweep → build → run tests.
    /// Streams output back over `response_tx`.
    /// `running_pid` is set to the child PID once the test process starts so
    /// the daemon can kill it on cancel.
    /// `cancel_notify` is fired by the daemon when the job is cancelled.
    /// Returns the exit code (or 1 on internal failure).
    pub async fn run(
        &self,
        response_tx: &mpsc::Sender<ServerMessage>,
        running_pid: &Arc<Mutex<Option<u32>>>,
        cancel_notify: &Arc<Notify>,
    ) -> (i32, RunOutcome) {
        let job_dir = job_dir(&self.job.test_id);

        if let Err(e) = std::fs::create_dir_all(&job_dir) {
            warn!(
                "job {}: failed to create job dir {}: {}",
                self.job.test_id, job_dir, e
            );
        }

        // Write initial metadata (outcome = Running).
        let mut meta = RunMetadata {
            test_id: self.job.test_id.clone(),
            workspace: self.job.workspace.clone(),
            runs: self.job.runs,
            max_branches: self.job.max_branches.clone(),
            seed: self.job.seed.clone(),
            completed_runs: 0,
            fail_fast_on_divergence: self.job.fail_fast_on_divergence,
            stopped_early: false,
            stop_reason: None,
            started_at: Utc::now(),
            finished_at: None,
            exit_code: None,
            module_sha256: None,
            module_path: None,
            outcome: RunOutcome::Running,
        };
        write_metadata(&self.job.test_id, &meta);

        let (_workspace_path, _build_path, _module_path) =
            match self.prepare_runtime(response_tx).await {
                (Ok(workspace_path), Ok(build_path), Ok(module_path)) => {
                    if let Ok(sha) = crate::cleanup::sha256_file(Path::new(&module_path)) {
                        meta.module_sha256 = Some(sha);
                        meta.module_path = Some(module_path.clone());
                        write_metadata(&self.job.test_id, &meta);
                    }
                    (workspace_path, build_path, module_path)
                }
                _ => {
                    meta.finished_at = Some(Utc::now());
                    meta.exit_code = Some(1);
                    meta.outcome = RunOutcome::BuildFailed;
                    write_metadata(&self.job.test_id, &meta);
                    return (1, RunOutcome::BuildFailed);
                }
            };

        // --- Run tests ---
        let (exit_code, outcome) = crate::test_runner::run(
            self.config,
            self.job,
            response_tx,
            running_pid,
            cancel_notify,
        )
        .await;

        let mut final_meta = std::fs::read_to_string(meta_path(&self.job.test_id))
            .ok()
            .and_then(|data| serde_json::from_str::<RunMetadata>(&data).ok())
            .unwrap_or(meta);
        final_meta.finished_at = Some(Utc::now());
        final_meta.exit_code = Some(exit_code);
        final_meta.outcome = outcome.clone();
        write_metadata(&self.job.test_id, &final_meta);

        (exit_code, outcome)
    }

    pub async fn prepare_runtime(
        &self,
        response_tx: &mpsc::Sender<ServerMessage>,
    ) -> (Result<String>, Result<String>, Result<String>) {
        let workspace_path = format!("{}/{}", self.config.server.base_path, self.job.workspace);
        let build_path = format!("{}/build", workspace_path);
        let module_path = format!("{}/{}", build_path, self.config.build.module);

        info!("job {}: running cleanup sweep", self.job.test_id);
        if let Err(e) = crate::cleanup::full_sweep(Some(Path::new(&module_path))) {
            let _ = response_tx
                .send(ServerMessage::Output {
                    stream: Stream::Stderr,
                    data: format!("RUNTIME PREP FAILED: {}\n", e),
                })
                .await;
            return (
                Err(anyhow::anyhow!("runtime preparation failed: {}", e)),
                Err(anyhow::anyhow!("runtime preparation failed: {}", e)),
                Err(anyhow::anyhow!("runtime preparation failed: {}", e)),
            );
        }

        match crate::cleanup::sha256_file(Path::new(&module_path)) {
            Ok(sha) => info!("job {}: vmm.ko sha256 = {}", self.job.test_id, sha),
            Err(e) => warn!("job {}: could not checksum vmm.ko: {}", self.job.test_id, e),
        }

        if let Err((e, build_output)) = self.build(&workspace_path, response_tx).await {
            warn!("job {}: build failed: {}", self.job.test_id, e);
            for (stream, line) in build_output {
                let _ = response_tx
                    .send(ServerMessage::Output { stream, data: line })
                    .await;
            }
            let _ = response_tx
                .send(ServerMessage::Output {
                    stream: Stream::Stderr,
                    data: format!("BUILD FAILED: {}\n", e),
                })
                .await;
            return (
                Err(anyhow::anyhow!("build failed")),
                Err(anyhow::anyhow!("build failed")),
                Err(anyhow::anyhow!("build failed")),
            );
        }

        info!(
            "job {}: reloading vmm.ko after build for runtime use",
            self.job.test_id
        );
        if let Err(e) = crate::cleanup::full_sweep(Some(Path::new(&module_path))) {
            let _ = response_tx
                .send(ServerMessage::Output {
                    stream: Stream::Stderr,
                    data: format!("RUNTIME PREP FAILED: {}\n", e),
                })
                .await;
            return (
                Err(anyhow::anyhow!("runtime preparation failed: {}", e)),
                Err(anyhow::anyhow!("runtime preparation failed: {}", e)),
                Err(anyhow::anyhow!("runtime preparation failed: {}", e)),
            );
        }

        if let Ok(sha) = crate::cleanup::sha256_file(Path::new(&module_path)) {
            info!(
                "job {}: vmm.ko sha256 (post-build) = {}",
                self.job.test_id, sha
            );
        }

        (Ok(workspace_path), Ok(build_path), Ok(module_path))
    }

    async fn build(
        &self,
        workspace_path: &str,
        response_tx: &mpsc::Sender<ServerMessage>,
    ) -> Result<(), (anyhow::Error, Vec<(Stream, String)>)> {
        let src_path = format!("{}/src", workspace_path);
        let build_path = format!("{}/build", workspace_path);

        // Simple heuristic: if all key build artifacts are newer than the source
        // stamp file, skip the incremental build.
        let module_path = format!("{}/{}", build_path, self.config.build.module);
        let bhyve_path = format!("{}/{}", build_path, self.config.build.binary);
        let libvmmapi_path = format!("{}/libvmmapi.so", build_path);
        let stamp_path = format!("{}/src/.dhv-built", workspace_path);
        // let snapshot_clean_stamp = format!("{}/src/.dhv-built-snapshot-clean-v1", workspace_path);
        if Path::new(&module_path).exists()
            && Path::new(&bhyve_path).exists()
            && Path::new(&libvmmapi_path).exists()
            && Path::new(&stamp_path).exists()
            && std::fs::symlink_metadata(&libvmmapi_path)
                .map(|m| m.file_type().is_symlink())
                .unwrap_or(false)
        {
            let libvmmapi_target =
                std::fs::read_link(&libvmmapi_path).map_err(|e| (e.into(), vec![]))?;
            let libvmmapi_soname_path = if libvmmapi_target.is_absolute() {
                libvmmapi_target
            } else {
                Path::new(&build_path).join(libvmmapi_target)
            };

            if libvmmapi_soname_path.exists() {
                let module_mtime = std::fs::metadata(&module_path)
                    .and_then(|m| m.modified())
                    .map_err(|e| (e.into(), vec![]))?;
                let bhyve_mtime = std::fs::metadata(&bhyve_path)
                    .and_then(|m| m.modified())
                    .map_err(|e| (e.into(), vec![]))?;
                let libvmmapi_mtime = std::fs::metadata(&libvmmapi_path)
                    .and_then(|m| m.modified())
                    .map_err(|e| (e.into(), vec![]))?;
                let libvmmapi_soname_mtime = std::fs::metadata(&libvmmapi_soname_path)
                    .and_then(|m| m.modified())
                    .map_err(|e| (e.into(), vec![]))?;
                let stamp_mtime = std::fs::metadata(&stamp_path)
                    .and_then(|m| m.modified())
                    .map_err(|e| (e.into(), vec![]))?;
                if module_mtime >= stamp_mtime
                    && bhyve_mtime >= stamp_mtime
                    && libvmmapi_mtime >= stamp_mtime
                    && libvmmapi_soname_mtime >= stamp_mtime
                {
                    info!(
                        "job {}: build artifacts up to date, skipping build",
                        self.job.test_id
                    );
                    let _ = response_tx
                        .send(ServerMessage::Output {
                            stream: Stream::Stderr,
                            data: "build: artifacts up to date, skipping\n".to_string(),
                        })
                        .await;
                    return Ok(());
                }
            }
        }

        info!(
            "job {}: building libvmmapi, vmm.ko and bhyve",
            self.job.test_id
        );
        let _ = response_tx
            .send(ServerMessage::Output {
                stream: Stream::Stderr,
                data: "build: sources changed, building libvmmapi, vmm.ko and bhyve\n".to_string(),
            })
            .await;

        let mut output: Vec<(Stream, String)> = Vec::new();

        // if !Path::new(&snapshot_clean_stamp).exists() {
        //     // One-time cleanup after enabling MK_BHYVE_SNAPSHOT so we don't
        //     // link snapshot objects against stale non-snapshot objects.
        //     self.run_build_step(
        //         "make",
        //         &[
        //             "-C",
        //             &format!("{}/lib/libvmmapi", src_path),
        //             &format!("SRCTOP={}", src_path),
        //             "MK_BHYVE_SNAPSHOT=yes",
        //             "clean",
        //         ],
        //         &mut output,
        //     )
        //     .await
        //     .map_err(|e| (e, std::mem::take(&mut output)))?;
        //     self.run_build_step(
        //         "make",
        //         &[
        //             "-C",
        //             &format!("{}/sys/modules/vmm", src_path),
        //             &format!("SRCTOP={}", src_path),
        //             "MK_BHYVE_SNAPSHOT=yes",
        //             "clean",
        //         ],
        //         &mut output,
        //     )
        //     .await
        //     .map_err(|e| (e, std::mem::take(&mut output)))?;
        //     self.run_build_step(
        //         "make",
        //         &[
        //             "-C",
        //             &format!("{}/usr.sbin/bhyve", src_path),
        //             &format!("SRCTOP={}", src_path),
        //             "MK_BHYVE_SNAPSHOT=yes",
        //             "clean",
        //         ],
        //         &mut output,
        //     )
        //     .await
        //     .map_err(|e| (e, std::mem::take(&mut output)))?;
        //     std::fs::write(&snapshot_clean_stamp, "")
        //         .map_err(|e| (e.into(), std::mem::take(&mut output)))?;
        // }

        // Build libvmmapi first so bhyve can link and run against the matching
        // workspace copy rather than the host's /usr/lib version.
        self.run_build_step(
            "make",
            &[
                "-C",
                &format!("{}/lib/libvmmapi", src_path),
                &format!("SRCTOP={}", src_path),
                "MK_BHYVE_SNAPSHOT=yes",
            ],
            &mut output,
        )
        .await
        .map_err(|e| (e, std::mem::take(&mut output)))?;

        // Build vmm.ko
        self.run_build_step(
            "make",
            &[
                "-C",
                &format!("{}/sys/modules/vmm", src_path),
                &format!("SRCTOP={}", src_path),
                "MK_BHYVE_SNAPSHOT=yes",
            ],
            &mut output,
        )
        .await
        .map_err(|e| (e, std::mem::take(&mut output)))?;

        // Derive the FreeBSD obj tree root for this workspace.
        // make(1) places objects under /usr/obj/{SRCTOP}/amd64.amd64/ when
        // SRCTOP is an absolute path outside /usr/src.
        let obj_root = format!("/usr/obj/{}/amd64.amd64", src_path);

        // Copy vmm.ko to workspace build/
        std::fs::create_dir_all(&build_path)
            .map_err(|e| (e.into(), std::mem::take(&mut output)))?;
        replace_file(
            &PathBuf::from(format!("{}/sys/modules/vmm/vmm.ko", obj_root)),
            Path::new(&module_path),
        )
        .map_err(|e| (e.into(), std::mem::take(&mut output)))?;

        // Copy libvmmapi to workspace build/ in standard layout:
        // - libvmmapi.so.<N> (real file)
        // - libvmmapi.so -> libvmmapi.so.<N> (symlink)
        let obj_libvmmapi_link = format!("{}/lib/libvmmapi/libvmmapi.so", obj_root);
        let soname_name = std::fs::read_link(&obj_libvmmapi_link)
            .map_err(|e| (e.into(), std::mem::take(&mut output)))?;
        let soname_path = Path::new(&build_path).join(&soname_name);
        replace_file(
            &PathBuf::from(format!(
                "{}/lib/libvmmapi/{}",
                obj_root,
                soname_name.display()
            )),
            &soname_path,
        )
        .map_err(|e| (e.into(), std::mem::take(&mut output)))?;
        replace_symlink(&soname_name, Path::new(&libvmmapi_path))
            .map_err(|e| (e.into(), std::mem::take(&mut output)))?;

        // Build bhyve
        self.run_build_step(
            "make",
            &[
                "-C",
                &format!("{}/usr.sbin/bhyve", src_path),
                &format!("SRCTOP={}", src_path),
                "MK_BHYVE_SNAPSHOT=yes",
            ],
            &mut output,
        )
        .await
        .map_err(|e| (e, std::mem::take(&mut output)))?;

        // Copy bhyve to workspace build/
        replace_file(
            &PathBuf::from(format!("{}/usr.sbin/bhyve/bhyve", obj_root)),
            &PathBuf::from(format!("{}/{}", build_path, self.config.build.binary)),
        )
        .map_err(|e| (e.into(), std::mem::take(&mut output)))?;

        // Write stamp file.
        std::fs::write(&stamp_path, "").map_err(|e| (e.into(), std::mem::take(&mut output)))?;
        let _ = response_tx
            .send(ServerMessage::Output {
                stream: Stream::Stderr,
                data: "build: done\n".to_string(),
            })
            .await;
        Ok(())
    }

    async fn run_build_step(
        &self,
        cmd: &str,
        args: &[&str],
        output: &mut Vec<(Stream, String)>,
    ) -> Result<()> {
        let mut child = Command::new(cmd)
            .args(args)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()?;

        let stdout = child.stdout.take().unwrap();
        let stderr = child.stderr.take().unwrap();

        let mut stdout_lines = BufReader::new(stdout).lines();
        let mut stderr_lines = BufReader::new(stderr).lines();

        // Collect stdout and stderr into the shared buffer, interleaved in
        // arrival order.  We drive both streams in a select loop to avoid
        // deadlocking if one fills its pipe while we're blocked on the other.
        let mut stdout_done = false;
        let mut stderr_done = false;
        loop {
            tokio::select! {
                line = stdout_lines.next_line(), if !stdout_done => {
                    match line? {
                        Some(l) => output.push((Stream::Stdout, format!("{}\n", l))),
                        None => stdout_done = true,
                    }
                }
                line = stderr_lines.next_line(), if !stderr_done => {
                    match line? {
                        Some(l) => output.push((Stream::Stderr, format!("{}\n", l))),
                        None => stderr_done = true,
                    }
                }
            }
            if stdout_done && stderr_done {
                break;
            }
        }

        let status = child.wait().await?;
        if !status.success() {
            anyhow::bail!("{} failed with exit code {:?}", cmd, status.code());
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

pub fn write_metadata(test_id: &str, meta: &RunMetadata) {
    let path = meta_path(test_id);
    if let Ok(json) = serde_json::to_string_pretty(meta) {
        let _ = std::fs::write(&path, json);
    }
}

fn replace_file(src: &Path, dest: &Path) -> std::io::Result<()> {
    let tmp = temp_dest_path(dest);

    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let _ = std::fs::remove_file(&tmp);
    std::fs::copy(src, &tmp)?;
    std::fs::rename(&tmp, dest)
}

fn replace_symlink(target: &Path, dest: &Path) -> std::io::Result<()> {
    let tmp = temp_dest_path(dest);

    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let _ = std::fs::remove_file(&tmp);
    std::os::unix::fs::symlink(target, &tmp)?;
    std::fs::rename(&tmp, dest)
}

fn temp_dest_path(dest: &Path) -> PathBuf {
    let file_name = dest
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "artifact".to_string());
    dest.with_file_name(format!(".{}.tmp", file_name))
}
