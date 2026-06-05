use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result};
use dhv_common::config::{Config, GuestMode};
use dhv_common::log_analysis::{
    LogView, ParsedLog, compare_logs, compare_shapes, parse_log_file, summarize_shape_group,
};
use dhv_common::protocol::{RunMetadata, RunOutcome, ServerMessage, Stream, TestStopReason};
use dhv_common::units::parse_branch_count;
use serde::Deserialize;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;
use tokio::sync::{Notify, mpsc};
use tokio::time::timeout;
use tracing::warn;

use crate::queue::PendingJob;

// ---------------------------------------------------------------------------
// Constants
// ---------------------------------------------------------------------------

/// Default kernel command line used when `[test] cmdline` is not set in config.
/// Disables all sources of non-determinism in the Linux guest.
const DEFAULT_CMDLINE: &str = concat!(
    "console=ttyS0,115200n8 ",
    "earlyprintk=serial ",
    "random.trust_cpu=off ",
    "random.trust_bootloader=off ",
    "tsc=reliable ",
    "nokaslr ",
    "lpj=8000000 ",
    "noapictimer",
);

const VM_MEM: &str = "4096M";
const VM_CPUS: &str = "1";

#[derive(Clone, Debug, Deserialize)]
struct StateManifest {
    regs_hash: u64,
    mem_hash: u64,
    devices_hash: Option<u64>,
}

#[derive(Clone, Copy, Debug)]
struct PairHashStatus {
    regs_match: bool,
    mem_match: bool,
    dev_match: bool,
}

#[derive(Clone)]
struct CompletedRun {
    run_idx: u32,
    parsed_log: ParsedLog,
    state_hashes: StateManifest,
}

struct FailFastDivergence {
    left_run: u32,
    right_run: u32,
}

fn deterministic_guest_uuid() -> &'static str {
    "9a1983b1-8f4e-5c2a-9c43-8f7e12d4b6a1"
}

// ---------------------------------------------------------------------------
// Public entry point
// ---------------------------------------------------------------------------

/// Run the determinism test for `job`, streaming progress back via
/// `response_tx`.  Returns `(exit_code, outcome)`.
///
/// Job directory layout under `/tmp/dhvd/<test_id>/`:
///   `run_<N>.log`         — raw bhyve stderr for run N
///   `run_<N>.state.json`  — final-fence state manifest for run N
///   `run_<N>.regs.bin`    — final-fence register snapshot for run N
///   `run_<N>.mem.bin`     — final-fence guest RAM snapshot for run N
pub async fn run(
    config: &Config,
    job: &PendingJob,
    response_tx: &mpsc::Sender<ServerMessage>,
    running_pid: &Arc<Mutex<Option<u32>>>,
    cancel_notify: &Arc<Notify>,
) -> (i32, RunOutcome) {
    match run_inner(config, job, response_tx, running_pid, cancel_notify).await {
        Ok(result) => result,
        Err(e) => {
            let _ = response_tx
                .send(ServerMessage::Output {
                    stream: Stream::Stderr,
                    data: format!("test runner error: {}\n", e),
                })
                .await;
            (1, RunOutcome::Fail)
        }
    }
}

// ---------------------------------------------------------------------------
// Inner implementation
// ---------------------------------------------------------------------------

async fn run_inner(
    config: &Config,
    job: &PendingJob,
    response_tx: &mpsc::Sender<ServerMessage>,
    running_pid: &Arc<Mutex<Option<u32>>>,
    cancel_notify: &Arc<Notify>,
) -> Result<(i32, RunOutcome)> {
    let workspace_path = format!("{}/{}", config.server.base_path, job.workspace);
    let build_path = format!("{}/build", workspace_path);
    let images_path = format!("{}/build/images", workspace_path);
    let job_dir = format!("/tmp/dhvd/{}", job.test_id);

    std::fs::create_dir_all(&job_dir)
        .map_err(|e| anyhow::anyhow!("failed to create job dir {}: {}", job_dir, e))?;

    // Load per-workspace .dhv.toml to pick up test.mode and test.cmdline.
    // The workspace config is pushed alongside source by `dhv push`.
    // Fall back to the daemon's global config if not present.
    let workspace_cfg_path = std::path::PathBuf::from(format!("{}/src/.dhv.toml", workspace_path));
    let workspace_cfg = Config::load(&workspace_cfg_path).ok();
    let test_cfg = workspace_cfg
        .as_ref()
        .map(|c| &c.test)
        .unwrap_or(&config.test);

    std::fs::create_dir_all(&job_dir)
        .map_err(|e| anyhow::anyhow!("failed to create job dir {}: {}", job_dir, e))?;

    // --- Resolve paths ---
    let vmlinuz = format!("{}/vmlinuz-dhyve", images_path);
    let initramfs = format!("{}/initramfs-dhyve", images_path);
    let base_image = format!("{}/alpine-base.xfs.img", images_path);
    let test_image_path = format!("{}/test-layer.xfs.img", images_path);

    let mode = &test_cfg.mode;

    // initramfs is always optional.
    let has_initramfs = Path::new(&initramfs).exists();
    let has_test_image = *mode == GuestMode::Alpine && Path::new(&test_image_path).exists();

    // Validate required files.
    if !Path::new(&vmlinuz).exists() {
        anyhow::bail!("kernel image not found: {}", vmlinuz);
    }
    if *mode == GuestMode::Alpine && !Path::new(&base_image).exists() {
        anyhow::bail!(
            "base image not found: {} (required in alpine mode)",
            base_image
        );
    }

    // bhyve binary: prefer built copy in workspace, fall back to PATH
    let bhyve_bin = {
        let workspace_bin = format!("{}/{}", build_path, config.build.binary);
        if Path::new(&workspace_bin).exists() {
            workspace_bin
        } else {
            config.build.binary.clone()
        }
    };
    let workspace_lib_dir = build_path.clone();
    let seed = &job.seed;

    let cmdline_base = test_cfg.cmdline.as_deref().unwrap_or(DEFAULT_CMDLINE);
    let cmdline = format!("{} dhyve.test_seed={}", cmdline_base, seed);
    let guest_uuid = deterministic_guest_uuid();

    let max_branches_int = parse_branch_count(&job.max_branches)
        .map_err(|e| anyhow::anyhow!("invalid max_branches {:?}: {}", job.max_branches, e))?
        .to_string();

    let timeout_secs = job.timeout;
    let runs = job.runs;
    let seed = &job.seed;

    // --- Header ---
    emit(
        response_tx,
        Stream::Stdout,
        "=== dhv Determinism Test ===\n",
    )
    .await;
    emit(
        response_tx,
        Stream::Stdout,
        &format!(
            "Mode:         {}\n",
            match mode {
                GuestMode::Alpine => "alpine",
                GuestMode::Bare => "bare",
            }
        ),
    )
    .await;
    emit(
        response_tx,
        Stream::Stdout,
        &format!("Kernel:       {}\n", vmlinuz),
    )
    .await;
    if has_initramfs {
        emit(
            response_tx,
            Stream::Stdout,
            &format!("Initramfs:    {}\n", initramfs),
        )
        .await;
    }
    if *mode == GuestMode::Alpine {
        emit(
            response_tx,
            Stream::Stdout,
            &format!("Base image:   {}\n", base_image),
        )
        .await;
        if has_test_image {
            emit(
                response_tx,
                Stream::Stdout,
                &format!("Test image:   {}\n", test_image_path),
            )
            .await;
        }
    }
    emit(
        response_tx,
        Stream::Stdout,
        &format!("Runs:         {}\n", runs),
    )
    .await;
    emit(
        response_tx,
        Stream::Stdout,
        &format!("Timeout/run:  {}s\n", timeout_secs),
    )
    .await;
    emit(
        response_tx,
        Stream::Stdout,
        &format!("Seed:         {}\n", seed),
    )
    .await;
    emit(
        response_tx,
        Stream::Stdout,
        &format!("Max branches: {}\n", max_branches_int),
    )
    .await;
    emit(
        response_tx,
        Stream::Stdout,
        &format!("bhyve:        {}\n", bhyve_bin),
    )
    .await;
    emit(
        response_tx,
        Stream::Stdout,
        &format!("libvmmapi:    {}/libvmmapi.so\n", workspace_lib_dir),
    )
    .await;
    emit(
        response_tx,
        Stream::Stdout,
        &format!("Job dir:      {}\n\n", job_dir),
    )
    .await;

    let mut log_file: Option<tokio::fs::File> = None;
    let mut completed_runs = Vec::new();

    // --- Run loop ---
    emit(
        response_tx,
        Stream::Stdout,
        &format!("Starting {} VM runs...\n", runs),
    )
    .await;

    let mut timed_out_globally = false;
    let mut cancelled = false;
    let mut stopped_early = false;
    let mut stop_reason = None;
    let mut fail_fast_divergence = None;

    'runs: for i in 1..=runs {
        let vm_name = format!("dhv_{}_{}", job.test_id, i);
        let run_log = format!("{}/run_{}.log", job_dir, i);
        let state_manifest = format!("{}/run_{}.state.json", job_dir, i);
        let state_regs = format!("{}/run_{}.regs.bin", job_dir, i);
        let state_mem = format!("{}/run_{}.mem.bin", job_dir, i);
        let state_devices = format!("{}/run_{}.devices.bin", job_dir, i);

        // Destroy any stale VM from a previous attempt.
        let _ = Command::new("bhyvectl")
            .args(["--destroy", &format!("--vm={}", vm_name)])
            .output()
            .await;

        // Build bhyve arguments.
        let mut bhyve_args: Vec<String> = vec![
            "-Z".into(),
            "-c".into(),
            VM_CPUS.into(),
            "-m".into(),
            VM_MEM.into(),
        ];

        match mode {
            GuestMode::Alpine => {
                bhyve_args.extend(["-o".into(), format!("pmem.base_image={}", base_image)]);
                if has_test_image {
                    bhyve_args
                        .extend(["-o".into(), format!("pmem.test_image={}", test_image_path)]);
                }
                bhyve_args.extend(["-s".into(), "4,virtio-rnd".into()]);
            }
            GuestMode::Bare => {
                // No block devices or virtio-rng — the initramfs contains everything.
            }
        }

        bhyve_args.extend([
            "-s".into(),
            "31,lpc".into(),
            "-l".into(),
            "com1,det".into(),
            "-o".into(),
            format!("linux.kernel={}", vmlinuz),
        ]);

        if has_initramfs {
            bhyve_args.extend(["-o".into(), format!("linux.initrd={}", initramfs)]);
        }

        bhyve_args.extend([
            "-o".into(),
            format!("linux.cmdline={}", cmdline),
            "-o".into(),
            format!("deterministic.seed={}", seed),
            "-o".into(),
            format!("deterministic.max_branches={}", max_branches_int),
        ]);

        bhyve_args.extend([
            "-o".into(),
            format!("uuid={}", guest_uuid),
            "-o".into(),
            format!("deterministic.state_manifest={}", state_manifest),
            "-o".into(),
            format!("deterministic.state_regs={}", state_regs),
            "-o".into(),
            format!("deterministic.state_mem={}", state_mem),
            "-o".into(),
            format!("deterministic.state_devices={}", state_devices),
            vm_name.clone(),
        ]);

        if job.verbose {
            emit(
                response_tx,
                Stream::Stdout,
                &format!("  bhyve argv: {} {}\n", bhyve_bin, bhyve_args.join(" ")),
            )
            .await;
        }

        let run_log_file = std::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&run_log)
            .map_err(|e| anyhow::anyhow!("failed to open run log {}: {}", run_log, e))?;

        let mut child = Command::new(&bhyve_bin)
            .args(&bhyve_args)
            .stdout(std::process::Stdio::null())
            .stderr(run_log_file)
            .env_clear()
            .env("LD_LIBRARY_PATH", &workspace_lib_dir)
            .env(
                "PATH",
                format!("{}:/usr/local/bin:/usr/bin:/bin", build_path),
            )
            .spawn()
            .map_err(|e| anyhow::anyhow!("failed to spawn bhyve: {}", e))?;

        // Record the PID of the first run for cancellation; update for each run.
        if let Some(pid) = child.id() {
            let mut guard = running_pid.lock().unwrap();
            *guard = Some(pid);
        }

        emit(response_tx, Stream::Stdout, &format!("  Run {} ...\n", i)).await;

        let per_run_timeout = Duration::from_secs(timeout_secs);
        let notified = Arc::clone(cancel_notify);
        let wait_result = tokio::select! {
            res = timeout(per_run_timeout, child.wait()) => res.map(|r| r.map(|_| ())).map_err(|_| ()),
            _ = notified.notified() => {
                // Cancelled mid-run — SIGKILL the child immediately.
                let _ = child.kill().await;
                let _ = child.wait().await;
                cancelled = true;
                break 'runs;
            }
        };

        // Destroy the VM after the run regardless of outcome.
        let _ = Command::new("bhyvectl")
            .args(["--destroy", &format!("--vm={}", vm_name)])
            .output()
            .await;

        match wait_result {
            Ok(Ok(())) => {}
            Ok(Err(e)) => {
                warn!("job {}: run {}: wait error: {}", job.test_id, i, e);
            }
            Err(()) => {
                // Per-run timeout hit — kill and continue; the comparison will
                // still work on whatever output was captured.
                warn!("job {}: run {}: per-run timeout, killing", job.test_id, i);
                let _ = child.kill().await;
            }
        }

        // Report stats from this run's log.
        let run_stats = read_run_stats(&run_log).await;
        let stats_msg = format_run_stats(i, &run_stats);
        emit_tee(response_tx, &mut log_file, Stream::Stdout, &stats_msg).await;

        if run_stats.timed_out {
            timed_out_globally = true;
        }

        let parsed_log = parse_log_file(std::path::Path::new(&run_log), LogView::Normalized)
            .map_err(|e| anyhow::anyhow!("failed to parse {}: {}", run_log, e))?;
        let state_hashes = read_state_manifest(&job_dir, i)?;

        if job.fail_fast_on_divergence {
            if let Some(divergence) =
                find_fail_fast_divergence(&completed_runs, i, &parsed_log, &state_hashes)
            {
                let msg = format!(
                    "    fail-fast divergence detected after run {}; skipping remaining {} runs\n",
                    i,
                    runs.saturating_sub(i)
                );
                emit_tee(response_tx, &mut log_file, Stream::Stdout, &msg).await;
                fail_fast_divergence = Some(divergence);
                stopped_early = true;
                stop_reason = Some(TestStopReason::DivergenceDetected);
                completed_runs.push(CompletedRun {
                    run_idx: i,
                    parsed_log,
                    state_hashes,
                });
                write_progress_metadata(
                    &job.test_id,
                    completed_runs.len() as u32,
                    stopped_early,
                    stop_reason.clone(),
                );
                break 'runs;
            }
        }

        completed_runs.push(CompletedRun {
            run_idx: i,
            parsed_log,
            state_hashes,
        });
        write_progress_metadata(
            &job.test_id,
            completed_runs.len() as u32,
            stopped_early,
            stop_reason.clone(),
        );

        // Check for cancellation between runs (notify_one stores a permit so
        // this resolves immediately if cancel was signalled while we were busy).
        tokio::select! {
            _ = cancel_notify.notified() => {
                cancelled = true;
                break 'runs;
            }
            _ = tokio::task::yield_now() => {}
        }
    }

    // Clear PID — runs are done.
    {
        let mut guard = running_pid.lock().unwrap();
        *guard = None;
    }

    // If cancelled, report and return immediately without comparing.
    if cancelled {
        write_progress_metadata(
            &job.test_id,
            completed_runs.len() as u32,
            true,
            Some(TestStopReason::Cancelled),
        );
        let msg = "Cancelled.\n";
        emit_tee(response_tx, &mut log_file, Stream::Stderr, msg).await;
        return Ok((1, RunOutcome::Cancelled));
    }

    if completed_runs.is_empty() {
        let msg = "ERROR: no completed runs were captured\n";
        emit_tee(response_tx, &mut log_file, Stream::Stderr, msg).await;
        return Ok((1, RunOutcome::Fail));
    }

    // --- Compare ---
    emit_tee(
        response_tx,
        &mut log_file,
        Stream::Stdout,
        "\n=== LOG DIVERGENCES ===\n",
    )
    .await;

    let parsed_runs: Vec<_> = completed_runs
        .iter()
        .map(|run| run.parsed_log.clone())
        .collect();

    if parsed_runs
        .first()
        .map(|log| log.lines.is_empty())
        .unwrap_or(true)
    {
        let msg = "ERROR: first run produced no deterministic output\n";
        emit_tee(response_tx, &mut log_file, Stream::Stderr, msg).await;
        return Ok((1, RunOutcome::Fail));
    }

    let exact_groups = identical_groups(&parsed_runs);
    let shape_groups = shape_groups(&parsed_runs);
    let state_hashes: Vec<_> = completed_runs
        .iter()
        .map(|run| run.state_hashes.clone())
        .collect();
    emit_tee(
        response_tx,
        &mut log_file,
        Stream::Stdout,
        &format!("  Exact: {}\n", format_groups(&exact_groups)),
    )
    .await;
    emit_tee(
        response_tx,
        &mut log_file,
        Stream::Stdout,
        &format!("  Shape: {}\n", format_groups(&shape_groups)),
    )
    .await;
    emit_tee(
        response_tx,
        &mut log_file,
        Stream::Stdout,
        &format!(
            "  Shape notes: {}\n",
            format_shape_group_note(&shape_groups, &parsed_runs)
        ),
    )
    .await;

    let exact_match = exact_groups.len() == 1;
    let shape_equivalent = shape_groups.len() == 1;
    let mut any_mem_hash_diff = false;
    for left_idx in 0..parsed_runs.len() {
        for right_idx in left_idx + 1..parsed_runs.len() {
            let left_run = completed_runs[left_idx].run_idx;
            let right_run = completed_runs[right_idx].run_idx;
            let comparison = compare_logs(&parsed_runs[left_idx], &parsed_runs[right_idx]);
            let hash_status = pair_hash_status(
                state_hashes[left_idx].clone(),
                state_hashes[right_idx].clone(),
            );
            any_mem_hash_diff |= !hash_status.mem_match;
            let summary = format_pair_summary(left_run, right_run, &comparison, hash_status);
            emit_tee(response_tx, &mut log_file, Stream::Stdout, &summary).await;
        }
    }

    if any_mem_hash_diff {
        emit_tee(
            response_tx,
            &mut log_file,
            Stream::Stdout,
            &format!(
                "  Memory hashes differ in some pairs; use `dhv {} mem [runA] [runB]` to inspect final-state divergences.\n",
                job.test_id
            ),
        )
        .await;
    }

    emit_tee(response_tx, &mut log_file, Stream::Stdout, "\n").await;

    if exact_match {
        let representative = &parsed_runs[(shape_groups[0][0] - 1) as usize];
        let msg = format!(
            "=== SUCCESS: All {} completed runs exactly matched ({} normalized lines, max branch {}) ===\n",
            completed_runs.len(),
            representative.lines.len(),
            representative
                .stats
                .max_branch
                .map(|value| value.to_string())
                .unwrap_or_else(|| "unknown".to_string())
        );
        emit_tee(response_tx, &mut log_file, Stream::Stdout, &msg).await;

        emit_tee(
            response_tx,
            &mut log_file,
            Stream::Stdout,
            "\nLast 10 normalized lines:\n",
        )
        .await;
        let tail_start = representative.lines.len().saturating_sub(10);
        for line in &representative.lines[tail_start..] {
            emit_tee(
                response_tx,
                &mut log_file,
                Stream::Stdout,
                &format!("  {}\n", line.text),
            )
            .await;
        }
        emit_tee(response_tx, &mut log_file, Stream::Stdout, "\n").await;
        emit_tee(
            response_tx,
            &mut log_file,
            Stream::Stdout,
            &format!(
                "Inspect or diff logs with `dhv {} logs <run>` or `dhv {} logs <run-a> <run-b>`.\n\n",
                job.test_id, job.test_id
            ),
        )
        .await;

        let outcome = if timed_out_globally {
            RunOutcome::Timeout
        } else {
            RunOutcome::Pass
        };
        Ok((0, outcome))
    } else {
        if let Some(divergence) = &fail_fast_divergence {
            emit_tee(
                response_tx,
                &mut log_file,
                Stream::Stdout,
                &format!(
                    "Fail-fast stopped collection after run {} diverged from run {}.\n",
                    divergence.right_run, divergence.left_run
                ),
            )
            .await;
        }
        if shape_equivalent {
            emit_tee(
                response_tx,
                &mut log_file,
                Stream::Stdout,
                &format!(
                    "All completed runs stayed shape-equivalent, but exact normalized lines drifted. This still counts as a FAILURE. Inspect with `dhv {} logs <run-a> <run-b>`.\n",
                    job.test_id
                ),
            )
            .await;
        } else {
            let representative = shape_groups[0][0] as usize - 1;
            emit_tee(
                response_tx,
                &mut log_file,
                Stream::Stdout,
                "Representative divergences against the largest shape-equivalent group:\n",
            )
            .await;
            for group in shape_groups.iter().skip(1) {
                let run_idx = group[0] as usize - 1;
                let comparison = compare_logs(&parsed_runs[representative], &parsed_runs[run_idx]);
                let details = format_pair_details(
                    shape_groups[0][0],
                    group[0],
                    &parsed_runs[representative],
                    &parsed_runs[run_idx],
                    &comparison,
                );
                emit_tee(response_tx, &mut log_file, Stream::Stdout, &details).await;
            }
        }
        emit_tee(
            response_tx,
            &mut log_file,
            Stream::Stdout,
            &format!(
                "Inspect or diff logs with `dhv {} logs <run>` or `dhv {} logs <run-a> <run-b>`.\n\n",
                job.test_id, job.test_id
            ),
        )
        .await;

        let msg = "=== FAILURE: Runs diverged ===\n";
        emit_tee(response_tx, &mut log_file, Stream::Stderr, msg).await;
        Ok((1, RunOutcome::Fail))
    }
}

fn find_fail_fast_divergence(
    completed_runs: &[CompletedRun],
    run_idx: u32,
    parsed_log: &ParsedLog,
    state_hashes: &StateManifest,
) -> Option<FailFastDivergence> {
    for completed in completed_runs {
        let comparison = compare_logs(&completed.parsed_log, parsed_log);
        let hash_status = pair_hash_status(completed.state_hashes.clone(), state_hashes.clone());
        if !comparison.identical || !hash_status.regs_match || !hash_status.mem_match {
            return Some(FailFastDivergence {
                left_run: completed.run_idx,
                right_run: run_idx,
            });
        }
    }

    None
}

fn write_progress_metadata(
    test_id: &str,
    completed_runs: u32,
    stopped_early: bool,
    stop_reason: Option<TestStopReason>,
) {
    let path = crate::runner::meta_path(test_id);
    if let Ok(data) = std::fs::read_to_string(&path)
        && let Ok(mut meta) = serde_json::from_str::<RunMetadata>(&data)
    {
        meta.completed_runs = completed_runs;
        meta.stopped_early = stopped_early;
        meta.stop_reason = stop_reason;
        crate::runner::write_metadata(test_id, &meta);
    }
}

// ---------------------------------------------------------------------------
// Run statistics
// ---------------------------------------------------------------------------

struct RunStats {
    line_count: usize,
    det_line_count: usize,
    final_branches: Option<u64>,
    timed_out: bool,
}

async fn read_run_stats(log_path: &str) -> RunStats {
    let parsed = match parse_log_file(std::path::Path::new(log_path), LogView::Normalized) {
        Ok(parsed) => parsed,
        Err(_) => {
            return RunStats {
                line_count: 0,
                det_line_count: 0,
                final_branches: None,
                timed_out: false,
            };
        }
    };

    RunStats {
        line_count: parsed.stats.raw_line_count,
        det_line_count: parsed.stats.displayed_line_count,
        final_branches: parsed.stats.max_branch,
        timed_out: parsed.stats.timed_out,
    }
}

fn read_state_manifest(job_dir: &str, run_idx: u32) -> Result<StateManifest> {
    let path = format!("{}/run_{}.state.json", job_dir, run_idx);
    let text = std::fs::read_to_string(&path)
        .with_context(|| format!("reading state manifest {}", path))?;
    serde_json::from_str(&text).with_context(|| format!("parsing state manifest {}", path))
}

fn pair_hash_status(left: StateManifest, right: StateManifest) -> PairHashStatus {
    PairHashStatus {
        regs_match: left.regs_hash == right.regs_hash,
        mem_match: left.mem_hash == right.mem_hash,
        dev_match: left.devices_hash == right.devices_hash,
    }
}

fn format_run_stats(_run_idx: u32, stats: &RunStats) -> String {
    match (stats.final_branches, stats.timed_out) {
        (Some(b), true) => format!(
            "    {} lines captured ({} det lines, {} branches, TIMEOUT)\n",
            stats.line_count, stats.det_line_count, b
        ),
        (Some(b), false) => format!(
            "    {} lines captured ({} det lines, {} branches, clean exit)\n",
            stats.line_count, stats.det_line_count, b
        ),
        (None, _) => format!(
            "    {} lines captured ({} det lines)\n",
            stats.line_count, stats.det_line_count
        ),
    }
}

fn identical_groups(logs: &[dhv_common::log_analysis::ParsedLog]) -> Vec<Vec<u32>> {
    let mut groups: Vec<Vec<u32>> = Vec::new();
    'outer: for (idx, log) in logs.iter().enumerate() {
        let run_idx = idx as u32 + 1;
        for group in &mut groups {
            let representative = &logs[group[0] as usize - 1];
            if compare_logs(log, representative).identical {
                group.push(run_idx);
                continue 'outer;
            }
        }
        groups.push(vec![run_idx]);
    }
    groups.sort_by(|left, right| {
        right
            .len()
            .cmp(&left.len())
            .then_with(|| left[0].cmp(&right[0]))
    });
    groups
}

fn shape_groups(logs: &[dhv_common::log_analysis::ParsedLog]) -> Vec<Vec<u32>> {
    let mut groups: Vec<Vec<u32>> = Vec::new();
    'outer: for (idx, log) in logs.iter().enumerate() {
        let run_idx = idx as u32 + 1;
        for group in &mut groups {
            let representative = &logs[group[0] as usize - 1];
            if compare_shapes(log, representative).equivalent {
                group.push(run_idx);
                continue 'outer;
            }
        }
        groups.push(vec![run_idx]);
    }
    groups.sort_by(|left, right| {
        right
            .len()
            .cmp(&left.len())
            .then_with(|| left[0].cmp(&right[0]))
    });
    groups
}

fn format_groups(groups: &[Vec<u32>]) -> String {
    groups
        .iter()
        .map(|group| {
            group
                .iter()
                .map(|run| run.to_string())
                .collect::<Vec<_>>()
                .join(",")
        })
        .collect::<Vec<_>>()
        .join(" | ")
}

fn format_shape_group_note(
    groups: &[Vec<u32>],
    logs: &[dhv_common::log_analysis::ParsedLog],
) -> String {
    let mut notes = Vec::new();
    for group in groups {
        let summary = summarize_shape_group(group, logs);
        notes.push(format!(
            "{}: rep {}, exact {}, drift {}, local {}, offset {}",
            group
                .iter()
                .map(|run| run.to_string())
                .collect::<Vec<_>>()
                .join(","),
            summary.representative_run,
            summary.exact_pairs,
            summary.numeric_only_pairs,
            summary.local_resync_pairs,
            summary.offset_resync_pairs,
        ));
    }
    notes.join(" | ")
}

fn format_pair_summary(
    left_run: u32,
    right_run: u32,
    comparison: &dhv_common::log_analysis::PairwiseComparison,
    hash_status: PairHashStatus,
) -> String {
    if comparison.identical {
        return format!(
            "  run {} vs run {}: MATCH ({} lines), regs {}, mem {}, dev {}\n",
            left_run,
            right_run,
            comparison.left_len,
            match_word(hash_status.regs_match),
            match_word(hash_status.mem_match),
            match_word(hash_status.dev_match)
        );
    }

    let divergence = comparison.divergence.as_ref().expect("divergence present");
    let mut summary = format!(
        "  run {} vs run {}: DIVERGE at {}",
        left_run, right_run, divergence.line_no
    );

    if divergence.same_masked {
        summary.push_str(&format!(", same shape {}", divergence.masked_streak));
    } else if divergence.same_type {
        summary.push_str(", same type, different payload");
    } else if divergence.same_family {
        summary.push_str(", same family, different subtype");
    } else {
        summary.push_str(", different event families");
    }

    if let Some(delta) = divergence.branch_delta {
        summary.push_str(&format!(
            ", branch delta {}",
            if delta >= 0 {
                format!("+{}", delta)
            } else {
                delta.to_string()
            }
        ));
    }

    summary.push_str(&format!(
        ", regs {}, mem {}, dev {}",
        match_word(hash_status.regs_match),
        match_word(hash_status.mem_match),
        match_word(hash_status.dev_match)
    ));

    if let Some(resync) = &comparison.exact_resync {
        summary.push_str(&format!(
            ", exact resync {} / {} skip {} / {}",
            resync.left_line_no,
            resync.right_line_no,
            resync
                .left_match_index
                .saturating_sub(divergence.line_no.saturating_sub(1)),
            resync
                .right_match_index
                .saturating_sub(divergence.line_no.saturating_sub(1))
        ));
    } else if let Some(resync) = &comparison.masked_resync {
        summary.push_str(&format!(
            ", masked resync {} / {} skip {} / {}",
            resync.left_line_no,
            resync.right_line_no,
            resync
                .left_match_index
                .saturating_sub(divergence.line_no.saturating_sub(1)),
            resync
                .right_match_index
                .saturating_sub(divergence.line_no.saturating_sub(1))
        ));
    }

    summary.push('\n');
    summary
}

fn match_word(matched: bool) -> &'static str {
    if matched { "match" } else { "differ" }
}

fn resync_skip_counts(
    divergence_line: usize,
    resync: &dhv_common::log_analysis::ResyncPoint,
) -> (usize, usize) {
    (
        resync
            .left_match_index
            .saturating_sub(divergence_line.saturating_sub(1)),
        resync
            .right_match_index
            .saturating_sub(divergence_line.saturating_sub(1)),
    )
}

fn format_pair_details(
    left_run: u32,
    right_run: u32,
    left: &dhv_common::log_analysis::ParsedLog,
    right: &dhv_common::log_analysis::ParsedLog,
    comparison: &dhv_common::log_analysis::PairwiseComparison,
) -> String {
    let mut out = String::new();
    let divergence = match &comparison.divergence {
        Some(divergence) => divergence,
        None => return out,
    };

    out.push_str(&format!("  run {} vs run {}\n", left_run, right_run));
    out.push_str(&format!("    left : {}\n", divergence.left.text));
    out.push_str(&format!("    right: {}\n", divergence.right.text));

    if let Some(resync) = &comparison.exact_resync {
        let (left_skip, right_skip) = resync_skip_counts(divergence.line_no, resync);
        out.push_str(&format!(
            "    exact resync: left {} / right {} (skip {} / {}, streak {})\n",
            resync.left_line_no, resync.right_line_no, left_skip, right_skip, resync.streak
        ));
    } else if let Some(resync) = &comparison.masked_resync {
        let (left_skip, right_skip) = resync_skip_counts(divergence.line_no, resync);
        out.push_str(&format!(
            "    masked resync: left {} / right {} (skip {} / {}, streak {})\n",
            resync.left_line_no, resync.right_line_no, left_skip, right_skip, resync.streak
        ));
    } else {
        out.push_str("    resync: none found nearby\n");
    }

    out.push_str("    context:\n");
    append_context(&mut out, "left", left, divergence.left.line_no);
    append_context(&mut out, "right", right, divergence.right.line_no);
    out.push('\n');
    out
}

fn append_context(
    out: &mut String,
    label: &str,
    log: &dhv_common::log_analysis::ParsedLog,
    line_no: usize,
) {
    let start = line_no.saturating_sub(4);
    let end = (line_no + 3).min(log.lines.len());
    out.push_str(&format!("      {}:\n", label));
    for line in &log.lines[start..end] {
        out.push_str(&format!("        {:>6}: {}\n", line.line_no, line.text));
    }
}

// ---------------------------------------------------------------------------
// Output helpers
// ---------------------------------------------------------------------------

/// Send an Output message to the client.
async fn emit(tx: &mpsc::Sender<ServerMessage>, stream: Stream, data: &str) {
    let _ = tx
        .send(ServerMessage::Output {
            stream,
            data: data.to_string(),
        })
        .await;
}

/// Send an Output message to the client AND write it to the log file.
async fn emit_tee(
    tx: &mpsc::Sender<ServerMessage>,
    log_file: &mut Option<tokio::fs::File>,
    stream: Stream,
    data: &str,
) {
    emit(tx, stream, data).await;
    if let Some(f) = log_file {
        let _ = f.write_all(data.as_bytes()).await;
    }
}
