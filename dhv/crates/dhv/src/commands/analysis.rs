use std::collections::{HashMap, HashSet};
use std::fs;
use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};
use dhv_common::log_analysis::{
    CountDelta, LogView, PairShapeSummary, PairwiseComparison, ParsedLog, RunStats,
    ShapeDifferenceKind, compare_logs, compare_shapes, diff_counts, parse_log_file,
    resync_skip_counts, sorted_counts, summarize_shape_group,
};
use dhv_common::protocol::{RunMetadata, RunOutcome, TestStopReason};
use serde::Deserialize;
use tempfile::NamedTempFile;

use crate::commands::rip::Translator;
use crate::config;
use crate::remote::is_on_server;

const CONTEXT_RADIUS: usize = 3;
const LOG_GREP_DEFAULT_MAX_COUNT: usize = 100;
const UART_DEFAULT_MAX_COUNT: usize = 1000;
const LOG_DEFAULT_TAIL_LINES: usize = 10;
const LOG_DEFAULT_DIFF_RADIUS: usize = 3;
const TOP_COUNT_ROWS: usize = 20;
const STATE_CHUNK_SIZE: usize = 1 << 20;
const STATE_PAGE_SIZE: u64 = 4096;
const MEMORY_CONTEXT_RADIUS: usize = 16;
const MEMORY_DIFF_PAGE_PREVIEW: usize = 8;
const MEMORY_SLICE_LINE_WIDTH: usize = 16;
const MEMORY_SLICE_LINES_BEFORE: u64 = 2;
const MEMORY_SLICE_LINES_AFTER: u64 = 2;

const SMBIOS_BASE: u64 = 0x000f1000;
const SMBIOS_END: u64 = 0x000f2400;

const DET_STATE_DEVICE_VERSION: u32 = 1;

const DET_STATE_DEVICE_KIND_KERNEL: u32 = 1;
const DET_STATE_DEVICE_KIND_USER: u32 = 2;

const CR0_PG: u64 = 1 << 31;
const CR4_PAE: u64 = 1 << 5;
const EFER_LMA: u64 = 1 << 10;
const PG_PRESENT: u64 = 1 << 0;
const PG_PS: u64 = 1 << 7;

const STATE_SCALAR_REG_NAMES: [&str; 38] = [
    "rax",
    "rbx",
    "rcx",
    "rdx",
    "rsi",
    "rdi",
    "rbp",
    "rsp",
    "r8",
    "r9",
    "r10",
    "r11",
    "r12",
    "r13",
    "r14",
    "r15",
    "cr0",
    "cr2",
    "cr3",
    "cr4",
    "dr0",
    "dr1",
    "dr2",
    "dr3",
    "dr6",
    "dr7",
    "rip",
    "rflags",
    "efer",
    "pdpte0",
    "pdpte1",
    "pdpte2",
    "pdpte3",
    "intr_shadow",
    "fs_base",
    "gs_base",
    "kgs_base",
    "tpr",
];

const STATE_SEGMENT_NAMES: [&str; 8] = ["es", "cs", "ss", "ds", "fs", "gs", "ldtr", "tr"];
const STATE_TABLE_NAMES: [&str; 2] = ["idtr", "gdtr"];

pub async fn run(test_id: String, args: Vec<String>) -> Result<()> {
    let command = TestInspectCommand::parse(&args)?;
    let job_dir = PathBuf::from(format!("/tmp/dhvd/{}", test_id));
    if matches!(command, TestInspectCommand::Help(_)) {
        return run_local(&test_id, &job_dir, command);
    }
    if job_dir.exists() {
        return run_local(&test_id, &job_dir, command);
    }

    let (cfg, _) = config::load()?;

    if !is_on_server() {
        let mut relay_args = vec![test_id.as_str()];
        for arg in &args {
            relay_args.push(arg.as_str());
        }
        return crate::remote::relay(&cfg, &relay_args).await;
    }

    run_local(&test_id, &job_dir, command)
}

fn run_local(test_id: &str, job_dir: &Path, command: TestInspectCommand) -> Result<()> {
    if !matches!(command, TestInspectCommand::Help(_)) && !job_dir.exists() {
        bail!("test id {} not found", test_id);
    }

    match command {
        TestInspectCommand::Help(subcommand) => {
            print_help(test_id, subcommand);
            Ok(())
        }
        TestInspectCommand::Report => show_report(test_id, job_dir),
        TestInspectCommand::Logs {
            run_a,
            run_b,
            raw,
            range,
            tail,
            grep,
        } => show_logs(job_dir, run_a, run_b, raw, range, tail, grep),
        TestInspectCommand::Uart {
            run,
            max_count,
            tail,
        } => show_uart(job_dir, run, max_count, tail),
        TestInspectCommand::Types { run_a, run_b, raw } => show_types(job_dir, run_a, run_b, raw),
        TestInspectCommand::Mem { run_a, run_b } => show_mem(job_dir, run_a, run_b),
        TestInspectCommand::Groups => show_groups(job_dir),
    }
}

#[derive(Debug, Deserialize)]
struct StateManifest {
    version: u32,
    branch_count: u64,
    vtime_ns: u64,
    regs_hash: u64,
    mem_hash: u64,
    devices_hash: Option<u64>,
    registers_path: String,
    registers_size: u64,
    memory_path: String,
    memory_size: u64,
    devices_path: Option<String>,
    devices_size: Option<u64>,
    lowmem_size: u64,
    highmem_base: u64,
    highmem_size: u64,
}

#[derive(Debug)]
struct StateRegisters {
    version: u32,
    scalar_count: u32,
    segment_count: u32,
    table_count: u32,
    scalars: Vec<u64>,
    segments: Vec<SegmentSnapshot>,
    tables: Vec<TableSnapshot>,
}

#[derive(Clone, Debug)]
struct StateDeviceEntry {
    kind: u32,
    name: String,
    hash: u64,
    size: u64,
}

#[derive(Clone, Debug)]
struct SegmentSnapshot {
    selector: u64,
    base: u64,
    limit: u32,
    access: u32,
}

#[derive(Clone, Debug)]
struct TableSnapshot {
    base: u64,
    limit: u32,
    access: u32,
}

#[derive(Debug)]
struct StateRun {
    manifest: StateManifest,
    registers: StateRegisters,
    devices: Vec<StateDeviceEntry>,
    state_path: PathBuf,
    regs_path: PathBuf,
    mem_path: PathBuf,
}

#[derive(Debug)]
struct MemoryDiffSummary {
    first_diff_offset: u64,
    first_diff_gpa: u64,
    first_page_index: u64,
    first_page_gpa: u64,
    first_page_offset: u64,
    left_byte: u8,
    right_byte: u8,
    window: MemoryContextWindow,
    differing_pages: Vec<u64>,
    differing_page_offsets: Vec<u64>,
    differing_page_count: u64,
}

#[derive(Debug)]
struct MemoryWordDiff {
    width: usize,
    gpa: u64,
    left: u64,
    right: u64,
}

#[derive(Debug)]
enum GuestPagingMode {
    None,
    Legacy32,
    Pae,
    Long,
}

#[derive(Debug)]
struct GpaAnnotation {
    mode: GuestPagingMode,
    cr3: u64,
    page_base: u64,
    matches_cr3_root: bool,
    matching_pdpte_bases: Vec<(usize, u64)>,
    mapping: Option<GpaVirtualMapping>,
}

#[derive(Debug)]
struct GpaVirtualMapping {
    va_base: u64,
    entry_value: u64,
    page_size: u64,
    level: &'static str,
    walk: Vec<PageWalkStep>,
}

#[derive(Clone, Debug)]
struct PageWalkStep {
    level: &'static str,
    index: u16,
    entry_addr: u64,
    entry_value: u64,
}

#[derive(Debug)]
enum TestInspectCommand {
    Help(Option<TestInspectSubcommand>),
    Report,
    Logs {
        run_a: u32,
        run_b: Option<u32>,
        raw: bool,
        range: Option<LineRange>,
        tail: Option<usize>,
        grep: Option<GrepOptions>,
    },
    Uart {
        run: u32,
        max_count: usize,
        tail: Option<usize>,
    },
    Types {
        run_a: u32,
        run_b: Option<u32>,
        raw: bool,
    },
    Mem {
        run_a: u32,
        run_b: Option<u32>,
    },
    Groups,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TestInspectSubcommand {
    Report,
    Logs,
    Uart,
    Types,
    Mem,
    Groups,
}

#[derive(Clone, Copy, Debug)]
struct LineRange {
    start: usize,
    end: usize,
}

#[derive(Clone, Debug)]
struct GrepOptions {
    pattern: String,
    max_count: usize,
    extra_args: Vec<String>,
}

impl TestInspectCommand {
    fn parse(args: &[String]) -> Result<Self> {
        if args.is_empty() {
            return Ok(Self::Report);
        }

        if is_help_request(args) {
            let subcommand = args
                .iter()
                .find_map(|arg| TestInspectSubcommand::from_str(arg));
            return Ok(Self::Help(subcommand));
        }

        match args[0].as_str() {
            "report" => {
                if args.len() != 1 {
                    bail!("`report` does not take extra arguments");
                }
                Ok(Self::Report)
            }
            "logs" => parse_run_command(args, true),
            "uart" => parse_uart_command(args),
            "types" => parse_run_command(args, false),
            "mem" => parse_mem_command(args),
            "groups" => {
                if args.len() != 1 {
                    bail!("`groups` does not take extra arguments");
                }
                Ok(Self::Groups)
            }
            other => bail!(
                "unknown test analysis subcommand `{}`; expected `report`, `logs`, `uart`, `types`, `mem`, or `groups`",
                other
            ),
        }
    }
}

impl TestInspectSubcommand {
    fn from_str(value: &str) -> Option<Self> {
        match value {
            "report" => Some(Self::Report),
            "logs" => Some(Self::Logs),
            "uart" => Some(Self::Uart),
            "types" => Some(Self::Types),
            "mem" => Some(Self::Mem),
            "groups" => Some(Self::Groups),
            _ => None,
        }
    }
}

fn parse_uart_command(args: &[String]) -> Result<TestInspectCommand> {
    let mut run = None;
    let mut max_count = UART_DEFAULT_MAX_COUNT;
    let mut tail = None;
    let mut idx = 1usize;

    while idx < args.len() {
        match args[idx].as_str() {
            "-m" | "--max-count" => {
                idx += 1;
                let value = args
                    .get(idx)
                    .with_context(|| format!("missing value for {}", args[idx - 1]))?;
                max_count = parse_line_number(value, args[idx - 1].as_str())?;
            }
            arg if arg.starts_with("--max-count=") => {
                let value = arg.trim_start_matches("--max-count=");
                max_count = parse_line_number(value, "--max-count")?;
            }
            "--tail" => {
                idx += 1;
                let value = args.get(idx).context("missing value for --tail")?;
                tail = Some(parse_line_number(value, "--tail")?);
            }
            arg if arg.starts_with('-') => bail!("unknown `uart` option `{}`", arg),
            arg => {
                let parsed_run = parse_run_number(arg)?;
                if run.replace(parsed_run).is_some() {
                    bail!("`uart` expects exactly one run number");
                }
            }
        }
        idx += 1;
    }

    if tail.is_some() && max_count != UART_DEFAULT_MAX_COUNT {
        bail!("`--tail` cannot be used with `-m` or `--max-count`");
    }

    let run = run.context("`uart` expects exactly one run number")?;
    Ok(TestInspectCommand::Uart {
        run,
        max_count,
        tail,
    })
}

fn parse_mem_command(args: &[String]) -> Result<TestInspectCommand> {
    let runs: Vec<u32> = args[1..]
        .iter()
        .map(|arg| parse_run_number(arg))
        .collect::<Result<_>>()?;

    if runs.is_empty() || runs.len() > 2 {
        bail!("`mem` expects one or two run numbers");
    }

    Ok(TestInspectCommand::Mem {
        run_a: runs[0],
        run_b: runs.get(1).copied(),
    })
}

fn parse_run_command(args: &[String], logs: bool) -> Result<TestInspectCommand> {
    let mut raw = false;
    let mut start = None;
    let mut end = None;
    let mut tail = None;
    let mut grep_pattern = None;
    let mut max_count = None;
    let mut extra_args = Vec::new();
    let mut runs = Vec::new();
    let mut idx = 1usize;
    let mut passthrough = false;

    while idx < args.len() {
        if passthrough {
            extra_args.push(args[idx].clone());
            idx += 1;
            continue;
        }

        match args[idx].as_str() {
            "--" => passthrough = true,
            "--raw" => raw = true,
            "--start" => {
                idx += 1;
                let value = args.get(idx).context("missing value for --start")?;
                start = Some(parse_line_number(value, "--start")?);
            }
            "--end" => {
                idx += 1;
                let value = args.get(idx).context("missing value for --end")?;
                end = Some(parse_line_number(value, "--end")?);
            }
            "--tail" => {
                idx += 1;
                let value = args.get(idx).context("missing value for --tail")?;
                tail = Some(parse_line_number(value, "--tail")?);
            }
            "--grep" => {
                idx += 1;
                let value = args.get(idx).context("missing value for --grep")?;
                grep_pattern = Some(value.clone());
            }
            "-m" | "--max-count" => {
                idx += 1;
                let value = args
                    .get(idx)
                    .with_context(|| format!("missing value for {}", args[idx - 1]))?;
                max_count = Some(parse_line_number(value, args[idx - 1].as_str())?);
            }
            arg if arg.starts_with("--max-count=") => {
                let value = arg.trim_start_matches("--max-count=");
                max_count = Some(parse_line_number(value, "--max-count")?);
            }
            arg => runs.push(parse_run_number(arg)?),
        }
        idx += 1;
    }

    if runs.is_empty() || runs.len() > 2 {
        let name = if logs { "logs" } else { "types" };
        bail!("`{}` expects one or two run numbers", name);
    }

    if tail.is_some() && (start.is_some() || end.is_some()) {
        bail!("`--tail` cannot be used with `--start` or `--end`");
    }

    if !logs && (start.is_some() || end.is_some() || tail.is_some()) {
        bail!("`types` does not support `--start`, `--end`, or `--tail`");
    }

    if !logs && (grep_pattern.is_some() || max_count.is_some() || !extra_args.is_empty()) {
        bail!("`types` does not support grep options");
    }

    let range = match (start, end) {
        (None, None) => None,
        (Some(start), Some(end)) if start <= end => Some(LineRange { start, end }),
        (Some(start), Some(end)) => {
            bail!(
                "`--start` ({}) must be less than or equal to `--end` ({})",
                start,
                end
            )
        }
        (Some(start), None) => Some(LineRange {
            start,
            end: usize::MAX,
        }),
        (None, Some(end)) => Some(LineRange { start: 1, end }),
    };

    let grep = match grep_pattern {
        Some(pattern) if logs => Some(GrepOptions {
            pattern,
            max_count: max_count.unwrap_or(LOG_GREP_DEFAULT_MAX_COUNT),
            extra_args,
        }),
        Some(_) => unreachable!(),
        None => {
            if max_count.is_some() || !extra_args.is_empty() {
                bail!(
                    "`--grep` is required when using `-m`, `--max-count`, or grep passthrough args"
                );
            }
            None
        }
    };

    if logs {
        Ok(TestInspectCommand::Logs {
            run_a: runs[0],
            run_b: runs.get(1).copied(),
            raw,
            range,
            tail,
            grep,
        })
    } else {
        Ok(TestInspectCommand::Types {
            run_a: runs[0],
            run_b: runs.get(1).copied(),
            raw,
        })
    }
}

fn parse_run_number(value: &str) -> Result<u32> {
    value
        .parse::<u32>()
        .with_context(|| format!("parsing run number `{}`", value))
        .and_then(|run| {
            if run == 0 {
                bail!("run numbers start at 1");
            }
            Ok(run)
        })
}

fn parse_line_number(value: &str, flag: &str) -> Result<usize> {
    value
        .parse::<usize>()
        .with_context(|| format!("parsing value `{}` for {}", value, flag))
        .and_then(|line| {
            if line == 0 {
                bail!("{} values start at 1", flag);
            }
            Ok(line)
        })
}

fn is_help_request(args: &[String]) -> bool {
    args.iter().any(|arg| arg == "-h" || arg == "--help")
}

fn print_help(test_id: &str, subcommand: Option<TestInspectSubcommand>) {
    match subcommand {
        None => print_test_help(test_id),
        Some(TestInspectSubcommand::Report) => print_report_help(test_id),
        Some(TestInspectSubcommand::Logs) => print_logs_help(test_id),
        Some(TestInspectSubcommand::Uart) => print_uart_help(test_id),
        Some(TestInspectSubcommand::Types) => print_types_help(test_id),
        Some(TestInspectSubcommand::Mem) => print_mem_help(test_id),
        Some(TestInspectSubcommand::Groups) => print_groups_help(test_id),
    }
}

fn print_test_help(test_id: &str) {
    println!("Inspect a finished dhv test result");
    println!();
    println!("Usage:");
    println!("  dhv {}", test_id);
    println!("  dhv {} <subcommand> [options]", test_id);
    println!();
    println!("Subcommands:");
    println!("  report      summary report for all runs");
    println!("  logs        inspect one run or diff two runs");
    println!("  uart        print deterministic UART TX lines for one run");
    println!("  types       compare event family, vmexit, and type counts");
    println!("  mem         inspect final-state hashes, registers, and RAM");
    println!("  groups      show exact and shape-equivalent groupings");
    println!();
    println!("Examples:");
    println!("  dhv {}", test_id);
    println!("  dhv {} logs 1 --start 200 --end 240", test_id);
    println!("  dhv {} logs 1 2", test_id);
    println!("  dhv {} mem 1 2", test_id);
}

fn print_report_help(test_id: &str) {
    println!("Show the summary report for a finished dhv test");
    println!();
    println!("Usage:");
    println!("  dhv {} report", test_id);
    println!();
    println!("The report shows run summaries, exact and shape groups, pairwise drift,");
    println!("and representative divergences when available.");
}

fn print_logs_help(test_id: &str) {
    println!("Inspect log lines for one run or diff two runs");
    println!();
    println!("Usage:");
    println!(
        "  dhv {} logs <run> [--raw] [--start N] [--end N] [--tail N] [--grep PATTERN] [-m N] [-- GREP_ARGS...]",
        test_id
    );
    println!(
        "  dhv {} logs <run-a> <run-b> [--raw] [--start N] [--end N] [--tail N] [--grep PATTERN] [-m N] [-- GREP_ARGS...]",
        test_id
    );
    println!();
    println!("Options:");
    println!("  --raw       use raw log lines instead of normalized deterministic lines");
    println!("  --start N   first displayed line number (1-based)");
    println!("  --end N     last displayed line number (1-based)");
    println!("  --tail N    show the last N lines (cannot be used with --start or --end)");
    println!("  --grep PATTERN");
    println!("              run grep against the selected log view");
    println!("  -m N, --max-count N");
    println!(
        "              stop after N matches (default {} with --grep)",
        LOG_GREP_DEFAULT_MAX_COUNT
    );
    println!("  -h, --help  show this help");
    println!();
    println!("Passthrough:");
    println!("  put extra grep flags after `--`, for example `-- -i -A2 -B2`");
    println!();
    println!("Defaults:");
    println!("  single run: last 10 displayed lines");
    println!("  two runs:   3 lines before through 3 lines after first divergence");
    println!();
    println!("Examples:");
    println!("  dhv {} logs 1", test_id);
    println!("  dhv {} logs 1 --raw --start 120 --end 160", test_id);
    println!("  dhv {} logs 1 --tail 25", test_id);
    println!("  dhv {} logs 1 2", test_id);
    println!("  dhv {} logs 1 --grep 'VMEXIT'", test_id);
    println!("  dhv {} logs 1 2 --grep 'rip=' -- -i -A2", test_id);
}

fn print_uart_help(test_id: &str) {
    println!("Print deterministic UART TX lines for one run");
    println!();
    println!("Usage:");
    println!("  dhv {} uart <run> [-m N] [--tail N]", test_id);
    println!();
    println!("Options:");
    println!(
        "  -m N, --max-count N  stop after N UART lines (default {})",
        UART_DEFAULT_MAX_COUNT
    );
    println!(
        "  --tail N             show the last N UART lines (cannot be used with -m or --max-count)"
    );
    println!("  -h, --help           show this help");
    println!();
    println!("Examples:");
    println!("  dhv {} uart 1", test_id);
    println!("  dhv {} uart 1 -m 50", test_id);
    println!("  dhv {} uart 1 --tail 20", test_id);
}

fn print_types_help(test_id: &str) {
    println!("Compare normalized or raw event counts for one run or two runs");
    println!();
    println!("Usage:");
    println!("  dhv {} types <run> [--raw]", test_id);
    println!("  dhv {} types <run-a> <run-b> [--raw]", test_id);
    println!();
    println!("Options:");
    println!("  --raw       use raw log lines instead of normalized deterministic lines");
    println!("  -h, --help  show this help");
}

fn print_mem_help(test_id: &str) {
    println!("Inspect final-state hashes, registers, RAM, and device snapshots");
    println!();
    println!("Usage:");
    println!("  dhv {} mem <run>", test_id);
    println!("  dhv {} mem <run-a> <run-b>", test_id);
    println!();
    println!("Examples:");
    println!("  dhv {} mem 1", test_id);
    println!("  dhv {} mem 1 2", test_id);
}

fn print_groups_help(test_id: &str) {
    println!("Show exact and shape-equivalent run groupings");
    println!();
    println!("Usage:");
    println!("  dhv {} groups", test_id);
    println!();
    println!("This groups runs by exact normalized match and by broader shape equivalence.");
}

fn show_report(test_id: &str, job_dir: &Path) -> Result<()> {
    let meta = read_metadata(job_dir)?;
    let run_logs = read_run_logs(job_dir)?;
    let translator = load_translator().ok();
    let parsed_runs: Vec<_> = run_logs
        .iter()
        .map(|(run_idx, path)| parse_run(*run_idx, path, LogView::Normalized))
        .collect::<Result<_>>()?;

    print_metadata(&meta);
    println!();

    if parsed_runs.is_empty() {
        println!("No run logs found in {}", job_dir.display());
        return Ok(());
    }

    println!("Runs");
    if meta.runs != parsed_runs.len() as u32 {
        println!(
            "  requested {} runs, completed {} runs",
            meta.runs,
            parsed_runs.len()
        );
    }
    for run in &parsed_runs {
        println!("  {}", format_run_summary(run.run_idx, &run.log.stats));
    }

    let exact_groups = identical_groups(&parsed_runs);
    let shape_groups = shape_groups(&parsed_runs);
    let exact_match = exact_groups.len() == 1;
    let shape_equivalent = shape_groups.len() == 1;
    let mut state_hashes = HashMap::new();
    for run in &parsed_runs {
        state_hashes.insert(run.run_idx, load_state_hashes(job_dir, run.run_idx)?);
    }
    println!();
    println!("Exact");
    for (idx, group) in exact_groups.iter().enumerate() {
        println!("  g{}: {}", idx + 1, format_run_list(group));
    }
    println!();
    println!("Shape");
    for (idx, group) in shape_groups.iter().enumerate() {
        println!("  g{}: {}", idx + 1, format_run_list(group));
        if group.len() > 1 {
            print_shape_group_note(group, &parsed_runs);
        }
    }

    let pair_report = pair_summaries(&parsed_runs, &state_hashes);
    println!();
    println!("Pairwise");
    for summary in &pair_report.summaries {
        println!("  {}", summary);
    }
    if pair_report.any_mem_hash_diff {
        println!(
            "  memory hashes differ in some pairs; use `dhv {} mem [runA] [runB]` to inspect final-state divergences",
            test_id
        );
    }

    println!();
    println!("Verdict");
    if exact_match {
        println!("  exact normalized lines match across all runs: PASS");
    } else if shape_equivalent {
        println!("  runs remain shape-equivalent but exact normalized lines drift: FAIL");
    } else {
        println!("  runs diverge in both exact lines and overall shape: FAIL");
    }

    if shape_groups.len() > 1 {
        println!();
        println!("Representative Divergences");
        let anchor = shape_groups[0][0];
        for group in shape_groups.iter().skip(1) {
            let other = group[0];
            let left = &parsed_runs[(anchor - 1) as usize];
            let right = &parsed_runs[(other - 1) as usize];
            let comparison = compare_logs(&left.log, &right.log);
            print_detailed_diff(
                left.run_idx,
                right.run_idx,
                left,
                right,
                &comparison,
                translator.as_ref(),
            );
        }
    } else if !exact_match && translator.is_some() {
        println!();
        println!("Representative Drift");
        let left = &parsed_runs[0];
        let right = &parsed_runs[1];
        let comparison = compare_logs(&left.log, &right.log);
        print_detailed_diff(
            left.run_idx,
            right.run_idx,
            left,
            right,
            &comparison,
            translator.as_ref(),
        );
    }

    if meta.outcome == RunOutcome::Fail && exact_match {
        println!();
        println!(
            "Outcome says FAIL but the normalized runs match; inspect raw logs with `dhv {} logs 1 2 --raw`.",
            test_id
        );
    }

    if meta.stopped_early {
        println!();
        println!(
            "Collection stopped early: {}",
            format_stop_reason(meta.stop_reason.as_ref())
        );
    }

    Ok(())
}

fn show_logs(
    job_dir: &Path,
    run_a: u32,
    run_b: Option<u32>,
    raw: bool,
    range: Option<LineRange>,
    tail: Option<usize>,
    grep: Option<GrepOptions>,
) -> Result<()> {
    let view = if raw {
        LogView::Raw
    } else {
        LogView::Normalized
    };
    let left = parse_run(run_a, &run_log_path(job_dir, run_a), view)?;

    match run_b {
        None => {
            println!("{}", format_run_summary(left.run_idx, &left.log.stats));
            if let Some(grep) = grep.as_ref() {
                let range = range.unwrap_or_else(|| {
                    tail.map(|n| tail_range(&left.log, n))
                        .unwrap_or_else(|| LineRange {
                            start: 1,
                            end: left.log.lines.len(),
                        })
                });
                run_grep("run", &left.log, range, grep)?;
                return Ok(());
            }
            let range = range.unwrap_or_else(|| {
                if let Some(n) = tail {
                    println!(
                        "Showing the last {} lines. Use --start <num> and --end <num> to show other lines.",
                        n
                    );
                    return tail_range(&left.log, n);
                }
                println!(
                    "Showing the last {} lines. Use --start <num> and --end <num> to show other lines.",
                    LOG_DEFAULT_TAIL_LINES
                );
                default_single_log_range(&left.log)
            });
            print_log_window("run", &left.log, range);
        }
        Some(run_b) => {
            let right = parse_run(run_b, &run_log_path(job_dir, run_b), view)?;
            let comparison = compare_logs(&left.log, &right.log);
            let hash_status = pair_hash_status(
                load_state_hashes(job_dir, left.run_idx)?,
                load_state_hashes(job_dir, right.run_idx)?,
            );
            println!("{}", format_run_summary(left.run_idx, &left.log.stats));
            println!("{}", format_run_summary(right.run_idx, &right.log.stats));
            println!();
            println!(
                "{}",
                format_pair_summary(left.run_idx, right.run_idx, &comparison, hash_status)
            );
            if let Some(grep) = grep.as_ref() {
                let left_range = range.unwrap_or_else(|| {
                    tail.map(|n| tail_range(&left.log, n))
                        .unwrap_or_else(|| LineRange {
                            start: 1,
                            end: left.log.lines.len().max(right.log.lines.len()),
                        })
                });
                let right_range = range.unwrap_or_else(|| {
                    tail.map(|n| tail_range(&right.log, n))
                        .unwrap_or_else(|| LineRange {
                            start: 1,
                            end: left.log.lines.len().max(right.log.lines.len()),
                        })
                });
                run_grep("left", &left.log, left_range, grep)?;
                run_grep("right", &right.log, right_range, grep)?;
                return Ok(());
            }
            let left_range = range.unwrap_or_else(|| {
                if let Some(n) = tail {
                    println!(
                        "Showing the last {} lines of each run. Use --start <num> and --end <num> to show other lines.",
                        n
                    );
                    return tail_range(&left.log, n);
                }
                println!(
                    "Showing 3 lines before and after the first divergence. Use --start <num> and --end <num> to show other lines."
                );
                default_diff_log_range(&left.log, &right.log, &comparison)
            });
            let right_range = range.unwrap_or_else(|| {
                tail.map(|n| tail_range(&right.log, n))
                    .unwrap_or_else(|| default_diff_log_range(&left.log, &right.log, &comparison))
            });
            print_log_window("left", &left.log, left_range);
            print_log_window("right", &right.log, right_range);
            println!();
            println!("Type Deltas");
            print_delta_section(
                "families",
                &diff_counts(&left.log.family_counts, &right.log.family_counts),
            );
            print_delta_section(
                "vmexit reasons",
                &diff_counts(&left.log.vmexit_counts, &right.log.vmexit_counts),
            );
            print_delta_section(
                "top types",
                &diff_counts(&left.log.type_counts, &right.log.type_counts),
            );
        }
    }

    Ok(())
}

fn show_types(job_dir: &Path, run_a: u32, run_b: Option<u32>, raw: bool) -> Result<()> {
    let view = if raw {
        LogView::Raw
    } else {
        LogView::Normalized
    };
    let left = parse_run(run_a, &run_log_path(job_dir, run_a), view)?;

    match run_b {
        None => {
            println!("{}", format_run_summary(left.run_idx, &left.log.stats));
            println!();
            println!("Families");
            print_count_rows(&sorted_counts(&left.log.family_counts));
            println!();
            println!("VMEXIT Reasons");
            print_count_rows(&sorted_counts(&left.log.vmexit_counts));
            println!();
            println!("Top Types");
            print_count_rows(&sorted_counts(&left.log.type_counts));
        }
        Some(run_b) => {
            let right = parse_run(run_b, &run_log_path(job_dir, run_b), view)?;
            println!("{}", format_run_summary(left.run_idx, &left.log.stats));
            println!("{}", format_run_summary(right.run_idx, &right.log.stats));
            println!();
            println!("Family Deltas");
            print_delta_section(
                "families",
                &diff_counts(&left.log.family_counts, &right.log.family_counts),
            );
            println!();
            println!("VMEXIT Deltas");
            print_delta_section(
                "vmexit reasons",
                &diff_counts(&left.log.vmexit_counts, &right.log.vmexit_counts),
            );
            println!();
            println!("Type Deltas");
            print_delta_section(
                "top types",
                &diff_counts(&left.log.type_counts, &right.log.type_counts),
            );
        }
    }

    Ok(())
}

fn show_uart(job_dir: &Path, run: u32, max_count: usize, tail: Option<usize>) -> Result<()> {
    let parsed = parse_run(run, &run_log_path(job_dir, run), LogView::Normalized)?;
    let mut payloads: Vec<String> = Vec::new();

    for line in &parsed.log.lines {
        if let Some(payload) = extract_uart_payload(&line.text) {
            payloads.push(payload.to_string());
        }
    }

    let to_print: Vec<&str> = if let Some(n) = tail {
        payloads
            .iter()
            .rev()
            .take(n)
            .rev()
            .map(|s| s.as_str())
            .collect()
    } else {
        payloads
            .iter()
            .take(max_count)
            .map(|s| s.as_str())
            .collect()
    };

    if to_print.is_empty() {
        println!("(no UART lines found)");
    } else {
        for payload in to_print {
            println!("{}", payload);
        }
    }

    Ok(())
}

fn default_single_log_range(log: &ParsedLog) -> LineRange {
    let end = log.lines.len().max(1);
    let start = end.saturating_sub(LOG_DEFAULT_TAIL_LINES - 1).max(1);
    LineRange { start, end }
}

fn tail_range(log: &ParsedLog, tail: usize) -> LineRange {
    let end = log.lines.len().max(1);
    let start = end.saturating_sub(tail.saturating_sub(1)).max(1);
    LineRange { start, end }
}

fn default_diff_log_range(
    left: &ParsedLog,
    right: &ParsedLog,
    comparison: &PairwiseComparison,
) -> LineRange {
    if let Some(divergence) = &comparison.divergence {
        let start = divergence
            .line_no
            .saturating_sub(LOG_DEFAULT_DIFF_RADIUS)
            .max(1);
        let end = divergence.line_no + LOG_DEFAULT_DIFF_RADIUS;
        return LineRange { start, end };
    }

    let shared_end = left.lines.len().min(right.lines.len()).max(1);
    let start = shared_end
        .saturating_sub((LOG_DEFAULT_DIFF_RADIUS * 2) as usize)
        .max(1);
    LineRange {
        start,
        end: shared_end,
    }
}

fn print_log_window(label: &str, log: &ParsedLog, range: LineRange) {
    let start = range.start.max(1);
    let end = range.end.min(log.lines.len());

    println!("{} lines {}..{}", label, start, end.max(start));
    if log.lines.is_empty() || start > log.lines.len() || start > end {
        println!("  (no displayed lines in range)");
        return;
    }

    for line in &log.lines[start - 1..end] {
        println!("{:>6}: {}", line.line_no, line.text);
    }
}

fn run_grep(label: &str, log: &ParsedLog, range: LineRange, grep: &GrepOptions) -> Result<()> {
    let start = range.start.max(1);
    let end = range.end.min(log.lines.len());

    println!("{} grep", label);
    if log.lines.is_empty() || start > log.lines.len() || start > end {
        println!("  (no displayed lines in range)");
        return Ok(());
    }

    let mut temp = NamedTempFile::new().context("creating temporary file for grep")?;
    for line in &log.lines[start - 1..end] {
        writeln!(temp, "{:>6}: {}", line.line_no, line.text)
            .context("writing temporary grep input")?;
    }

    let mut command = Command::new("grep");
    command.arg("-n");
    command.arg("-E");
    command.arg("-m");
    command.arg(grep.max_count.to_string());
    for arg in &grep.extra_args {
        command.arg(arg);
    }
    command.arg(&grep.pattern);
    command.arg(temp.path());

    let output = command.output().context("running grep")?;
    match output.status.code() {
        Some(0) => {
            print!("{}", String::from_utf8_lossy(&output.stdout));
        }
        Some(1) => println!("  (no matches)"),
        _ => {
            let stderr = String::from_utf8_lossy(&output.stderr);
            bail!("grep failed: {}", stderr.trim());
        }
    }
    Ok(())
}

fn extract_uart_payload(line: &str) -> Option<&str> {
    let remainder = line.strip_prefix("det_uart: TX ")?;
    let start = remainder.find('"')?;
    let payload = &remainder[start + 1..];
    payload.strip_suffix('"')
}

#[cfg(test)]
mod tests {
    use super::{
        StateManifest, TestInspectCommand, UART_DEFAULT_MAX_COUNT, extract_uart_payload,
        gpa_to_memory_offset, parse_run_command, parse_uart_command, read_bytes,
    };
    use std::fs;
    use tempfile::tempdir;

    fn test_manifest() -> StateManifest {
        StateManifest {
            version: 1,
            branch_count: 0,
            vtime_ns: 0,
            regs_hash: 0,
            mem_hash: 0,
            devices_hash: None,
            registers_path: String::new(),
            registers_size: 0,
            memory_path: String::new(),
            memory_size: 0x3000,
            devices_path: None,
            devices_size: None,
            lowmem_size: 0x2000,
            highmem_base: 0x1_0000_0000,
            highmem_size: 0x1000,
        }
    }

    #[test]
    fn parse_uart_uses_default_max_count() {
        let args = vec!["uart".to_string(), "3".to_string()];
        let command = parse_uart_command(&args).expect("parse uart command");
        match command {
            TestInspectCommand::Uart {
                run,
                max_count,
                tail,
            } => {
                assert_eq!(run, 3);
                assert_eq!(max_count, UART_DEFAULT_MAX_COUNT);
                assert_eq!(tail, None);
            }
            other => panic!("expected uart command, got {other:?}"),
        }
    }

    #[test]
    fn parse_uart_accepts_max_count_override() {
        let args = vec![
            "uart".to_string(),
            "7".to_string(),
            "--max-count=25".to_string(),
        ];
        let command = parse_uart_command(&args).expect("parse uart command");
        match command {
            TestInspectCommand::Uart {
                run,
                max_count,
                tail,
            } => {
                assert_eq!(run, 7);
                assert_eq!(max_count, 25);
                assert_eq!(tail, None);
            }
            other => panic!("expected uart command, got {other:?}"),
        }
    }

    #[test]
    fn parse_uart_accepts_tail() {
        let args = vec![
            "uart".to_string(),
            "5".to_string(),
            "--tail".to_string(),
            "20".to_string(),
        ];
        let command = parse_uart_command(&args).expect("parse uart command");
        match command {
            TestInspectCommand::Uart {
                run,
                max_count,
                tail,
            } => {
                assert_eq!(run, 5);
                assert_eq!(max_count, UART_DEFAULT_MAX_COUNT);
                assert_eq!(tail, Some(20));
            }
            other => panic!("expected uart command, got {other:?}"),
        }
    }

    #[test]
    fn parse_uart_rejects_tail_with_max_count() {
        let args = vec![
            "uart".to_string(),
            "1".to_string(),
            "--tail".to_string(),
            "10".to_string(),
            "-m".to_string(),
            "5".to_string(),
        ];
        let result = parse_uart_command(&args);
        assert!(result.is_err());
        let err = result.unwrap_err().to_string();
        assert!(
            err.contains("cannot be used with"),
            "error should mention mutual exclusion: {}",
            err
        );
    }

    #[test]
    fn parse_logs_accepts_tail() {
        let args = vec![
            "logs".to_string(),
            "1".to_string(),
            "--tail".to_string(),
            "25".to_string(),
        ];
        let command = parse_run_command(&args, true).expect("parse logs command");
        match command {
            TestInspectCommand::Logs { run_a, tail, .. } => {
                assert_eq!(run_a, 1);
                assert_eq!(tail, Some(25));
            }
            other => panic!("expected logs command, got {other:?}"),
        }
    }

    #[test]
    fn parse_logs_rejects_tail_with_start() {
        let args = vec![
            "logs".to_string(),
            "1".to_string(),
            "--tail".to_string(),
            "25".to_string(),
            "--start".to_string(),
            "10".to_string(),
        ];
        let result = parse_run_command(&args, true);
        assert!(result.is_err());
        let err = result.unwrap_err().to_string();
        assert!(
            err.contains("cannot be used with"),
            "error should mention mutual exclusion: {}",
            err
        );
    }

    #[test]
    fn parse_logs_rejects_tail_with_end() {
        let args = vec![
            "logs".to_string(),
            "1".to_string(),
            "--end".to_string(),
            "50".to_string(),
            "--tail".to_string(),
            "25".to_string(),
        ];
        let result = parse_run_command(&args, true);
        assert!(result.is_err());
        let err = result.unwrap_err().to_string();
        assert!(
            err.contains("cannot be used with"),
            "error should mention mutual exclusion: {}",
            err
        );
    }

    #[test]
    fn extract_uart_payload_preserves_inner_quotes() {
        let line = r#"det_uart: TX "time="2025-01-01T00:00:01.088009960Z" level=info msg="starting containerd"""#;
        let payload = extract_uart_payload(line).expect("uart payload");
        assert_eq!(
            payload,
            r#"time="2025-01-01T00:00:01.088009960Z" level=info msg="starting containerd""#
        );
    }

    #[test]
    fn extract_uart_payload_rejects_malformed_line() {
        assert!(extract_uart_payload("det_uart: TX no-quotes").is_none());
    }

    #[test]
    fn gpa_to_memory_offset_maps_lowmem_and_highmem() {
        let manifest = test_manifest();

        assert_eq!(gpa_to_memory_offset(&manifest, 0x1234), Some(0x1234));
        assert_eq!(
            gpa_to_memory_offset(&manifest, manifest.highmem_base),
            Some(manifest.lowmem_size)
        );
        assert_eq!(
            gpa_to_memory_offset(&manifest, manifest.highmem_base + 0x456),
            Some(manifest.lowmem_size + 0x456)
        );
    }

    #[test]
    fn gpa_to_memory_offset_rejects_mmio_hole() {
        let manifest = test_manifest();

        assert_eq!(gpa_to_memory_offset(&manifest, manifest.lowmem_size), None);
        assert_eq!(
            gpa_to_memory_offset(&manifest, manifest.highmem_base - 1),
            None
        );
        assert_eq!(
            gpa_to_memory_offset(&manifest, manifest.highmem_base + manifest.highmem_size),
            None
        );
    }

    #[test]
    fn read_bytes_reads_highmem_from_compact_snapshot() {
        let manifest = test_manifest();
        let dir = tempdir().expect("tempdir");
        let path = dir.path().join("run.mem.bin");

        let mut snapshot = vec![0u8; manifest.memory_size as usize];
        snapshot[manifest.lowmem_size as usize..manifest.lowmem_size as usize + 4]
            .copy_from_slice(&[0xde, 0xad, 0xbe, 0xef]);
        fs::write(&path, snapshot).expect("write snapshot");

        let bytes = read_bytes(&manifest, &path, manifest.highmem_base, 4)
            .expect("read bytes")
            .expect("highmem bytes present");

        assert_eq!(bytes, vec![0xde, 0xad, 0xbe, 0xef]);
    }
}

fn show_groups(job_dir: &Path) -> Result<()> {
    let run_logs = read_run_logs(job_dir)?;
    let parsed_runs: Vec<_> = run_logs
        .iter()
        .map(|(run_idx, path)| parse_run(*run_idx, path, LogView::Normalized))
        .collect::<Result<_>>()?;

    if parsed_runs.is_empty() {
        println!("No run logs found in {}", job_dir.display());
        return Ok(());
    }

    let exact_groups = identical_groups(&parsed_runs);
    let shape_groups = shape_groups(&parsed_runs);

    println!("Exact Groups");
    for (idx, group) in exact_groups.iter().enumerate() {
        println!("  group {}: {}", idx + 1, format_run_list(group));
    }
    println!();
    println!("Shape Groups");
    for (idx, group) in shape_groups.iter().enumerate() {
        println!("  group {}: {}", idx + 1, format_run_list(group));
        print_shape_group_note(group, &parsed_runs);
    }

    Ok(())
}

fn show_mem(job_dir: &Path, run_a: u32, run_b: Option<u32>) -> Result<()> {
    let left = read_state_run(job_dir, run_a)?;

    match run_b {
        None => {
            print_state_manifest(run_a, &left.manifest);
            println!();
            print_register_summary(&left.registers);
        }
        Some(run_b) => {
            let right = read_state_run(job_dir, run_b)?;
            let translator = load_translator().ok();
            print_state_manifest(run_a, &left.manifest);
            println!();
            print_state_manifest(run_b, &right.manifest);
            println!();
            print_state_comparison(run_a, &left.manifest, run_b, &right.manifest);
            println!();
            print_register_differences(run_a, &left.registers, run_b, &right.registers);
            println!();
            print_memory_difference(run_a, &left, run_b, &right, translator.as_ref())?;
            println!();
            print_device_differences(run_a, &left.devices, run_b, &right.devices);
        }
    }

    Ok(())
}

struct ParsedRun {
    run_idx: u32,
    path: PathBuf,
    log: ParsedLog,
}

#[derive(Clone, Copy, Debug)]
struct StateHashSummary {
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

#[derive(Debug)]
struct PairSummaryReport {
    summaries: Vec<String>,
    any_mem_hash_diff: bool,
}

fn parse_run(run_idx: u32, path: &Path, view: LogView) -> Result<ParsedRun> {
    let log = parse_log_file(path, view)?;
    Ok(ParsedRun {
        run_idx,
        path: path.to_path_buf(),
        log,
    })
}

fn load_state_hashes(job_dir: &Path, run_idx: u32) -> Result<StateHashSummary> {
    let manifest = read_state_manifest(job_dir, run_idx)?;
    Ok(StateHashSummary {
        regs_hash: manifest.regs_hash,
        mem_hash: manifest.mem_hash,
        devices_hash: manifest.devices_hash,
    })
}

fn pair_hash_status(left: StateHashSummary, right: StateHashSummary) -> PairHashStatus {
    PairHashStatus {
        regs_match: left.regs_hash == right.regs_hash,
        mem_match: left.mem_hash == right.mem_hash,
        dev_match: left.devices_hash == right.devices_hash,
    }
}

fn read_metadata(job_dir: &Path) -> Result<RunMetadata> {
    let meta_path = job_dir.join("meta.json");
    let text = fs::read_to_string(&meta_path)
        .with_context(|| format!("reading metadata file {}", meta_path.display()))?;
    serde_json::from_str(&text)
        .with_context(|| format!("parsing metadata file {}", meta_path.display()))
}

fn read_state_manifest(job_dir: &Path, run_idx: u32) -> Result<StateManifest> {
    let path = run_state_path(job_dir, run_idx);
    let text = fs::read_to_string(&path)
        .with_context(|| format!("reading state manifest {}", path.display()))?;
    serde_json::from_str(&text)
        .with_context(|| format!("parsing state manifest {}", path.display()))
}

fn read_state_run(job_dir: &Path, run_idx: u32) -> Result<StateRun> {
    let manifest = read_state_manifest(job_dir, run_idx)?;
    let state_path = run_state_path(job_dir, run_idx);
    let regs_path = job_dir.join(&manifest.registers_path);
    let mem_path = job_dir.join(&manifest.memory_path);
    let registers = read_state_registers(&regs_path)?;
    let devices = if let Some(path) = &manifest.devices_path {
        read_state_devices(&job_dir.join(path))?
    } else {
        Vec::new()
    };

    Ok(StateRun {
        manifest,
        registers,
        devices,
        state_path,
        regs_path,
        mem_path,
    })
}

fn read_state_registers(path: &Path) -> Result<StateRegisters> {
    let bytes =
        fs::read(path).with_context(|| format!("reading register snapshot {}", path.display()))?;
    parse_state_registers(&bytes)
        .with_context(|| format!("parsing register snapshot {}", path.display()))
}

fn read_state_devices(path: &Path) -> Result<Vec<StateDeviceEntry>> {
    let bytes =
        fs::read(path).with_context(|| format!("reading device snapshot {}", path.display()))?;
    parse_state_devices(&bytes)
        .with_context(|| format!("parsing device snapshot {}", path.display()))
}

fn parse_state_devices(bytes: &[u8]) -> Result<Vec<StateDeviceEntry>> {
    let mut cur = 0usize;
    let version = read_u32_le(bytes, &mut cur)?;
    let count = read_u32_le(bytes, &mut cur)?;

    if version != DET_STATE_DEVICE_VERSION {
        bail!(
            "unsupported device snapshot version {} (expected {})",
            version,
            DET_STATE_DEVICE_VERSION
        );
    }

    let mut entries = Vec::with_capacity(count as usize);
    for _ in 0..count {
        let kind = read_u32_le(bytes, &mut cur)?;
        let name_len = read_u32_le(bytes, &mut cur)? as usize;
        let hash = read_u64_le(bytes, &mut cur)?;
        let size = read_u64_le(bytes, &mut cur)?;
        let end = cur.saturating_add(name_len);
        let slice = bytes
            .get(cur..end)
            .with_context(|| format!("unexpected end of device name at byte {}", cur))?;
        let name = String::from_utf8(slice.to_vec()).context("device name is not valid UTF-8")?;
        cur = end;
        entries.push(StateDeviceEntry {
            kind,
            name,
            hash,
            size,
        });
    }

    if cur != bytes.len() {
        bail!(
            "unexpected trailing data in device snapshot: parsed {} bytes from {}",
            cur,
            bytes.len()
        );
    }

    Ok(entries)
}

fn parse_state_registers(bytes: &[u8]) -> Result<StateRegisters> {
    let mut cur = 0usize;
    let version = read_u32_le(bytes, &mut cur)?;
    let scalar_count = read_u32_le(bytes, &mut cur)?;
    let segment_count = read_u32_le(bytes, &mut cur)?;
    let table_count = read_u32_le(bytes, &mut cur)?;

    let mut scalars = Vec::with_capacity(scalar_count as usize);
    for _ in 0..scalar_count {
        scalars.push(read_u64_le(bytes, &mut cur)?);
    }

    let mut segments = Vec::with_capacity(segment_count as usize);
    for _ in 0..segment_count {
        segments.push(SegmentSnapshot {
            selector: read_u64_le(bytes, &mut cur)?,
            base: read_u64_le(bytes, &mut cur)?,
            limit: read_u32_le(bytes, &mut cur)?,
            access: read_u32_le(bytes, &mut cur)?,
        });
    }

    let mut tables = Vec::with_capacity(table_count as usize);
    for _ in 0..table_count {
        tables.push(TableSnapshot {
            base: read_u64_le(bytes, &mut cur)?,
            limit: read_u32_le(bytes, &mut cur)?,
            access: read_u32_le(bytes, &mut cur)?,
        });
    }

    if cur != bytes.len() {
        bail!(
            "unexpected trailing data in register snapshot: parsed {} bytes from {}",
            cur,
            bytes.len()
        );
    }

    Ok(StateRegisters {
        version,
        scalar_count,
        segment_count,
        table_count,
        scalars,
        segments,
        tables,
    })
}

fn read_u32_le(bytes: &[u8], cur: &mut usize) -> Result<u32> {
    let end = cur.saturating_add(4);
    let slice = bytes
        .get(*cur..end)
        .with_context(|| format!("unexpected end of buffer at byte {}", *cur))?;
    *cur = end;
    Ok(u32::from_le_bytes(
        slice.try_into().expect("slice length checked"),
    ))
}

fn read_u64_le(bytes: &[u8], cur: &mut usize) -> Result<u64> {
    let end = cur.saturating_add(8);
    let slice = bytes
        .get(*cur..end)
        .with_context(|| format!("unexpected end of buffer at byte {}", *cur))?;
    *cur = end;
    Ok(u64::from_le_bytes(
        slice.try_into().expect("slice length checked"),
    ))
}

fn read_run_logs(job_dir: &Path) -> Result<Vec<(u32, PathBuf)>> {
    let mut run_logs = Vec::new();
    for entry in fs::read_dir(job_dir).with_context(|| format!("reading {}", job_dir.display()))? {
        let entry = entry?;
        let file_name = entry.file_name();
        let name = file_name.to_string_lossy();
        if let Some(run_idx) = parse_run_filename(&name) {
            run_logs.push((run_idx, entry.path()));
        }
    }
    run_logs.sort_by_key(|(run_idx, _)| *run_idx);
    Ok(run_logs)
}

fn parse_run_filename(name: &str) -> Option<u32> {
    let rest = name.strip_prefix("run_")?;
    let digits = rest.strip_suffix(".log")?;
    digits.parse().ok()
}

fn run_log_path(job_dir: &Path, run_idx: u32) -> PathBuf {
    job_dir.join(format!("run_{}.log", run_idx))
}

fn run_state_path(job_dir: &Path, run_idx: u32) -> PathBuf {
    job_dir.join(format!("run_{}.state.json", run_idx))
}

fn print_state_manifest(run_idx: u32, manifest: &StateManifest) {
    println!("run {} final state", run_idx);
    println!("  version:        {}", manifest.version);
    println!("  branch_count:   {}", manifest.branch_count);
    println!("  vtime_ns:       {}", manifest.vtime_ns);
    println!("  regs_hash:      0x{:016x}", manifest.regs_hash);
    println!("  mem_hash:       0x{:016x}", manifest.mem_hash);
    if let Some(hash) = manifest.devices_hash {
        println!("  devices_hash:   0x{:016x}", hash);
    }
    println!(
        "  regs_file:      {} ({} bytes)",
        manifest.registers_path, manifest.registers_size
    );
    println!(
        "  mem_file:       {} ({} bytes)",
        manifest.memory_path, manifest.memory_size
    );
    if let (Some(path), Some(size)) = (&manifest.devices_path, manifest.devices_size) {
        println!("  devices_file:   {} ({} bytes)", path, size);
    }
    println!("  lowmem_size:    {}", manifest.lowmem_size);
    println!("  highmem_base:   0x{:x}", manifest.highmem_base);
    println!("  highmem_size:   {}", manifest.highmem_size);
}

fn print_register_summary(registers: &StateRegisters) {
    println!("Register Snapshot");
    println!("  version:        {}", registers.version);
    println!("  scalar_count:   {}", registers.scalar_count);
    println!("  segment_count:  {}", registers.segment_count);
    println!("  table_count:    {}", registers.table_count);
}

fn print_state_comparison(
    left_run: u32,
    left: &StateManifest,
    right_run: u32,
    right: &StateManifest,
) {
    println!("Comparison");
    println!(
        "  branch_count: {} vs {}{}",
        left.branch_count,
        right.branch_count,
        diff_suffix_u64(left.branch_count, right.branch_count)
    );
    println!(
        "  vtime_ns:     {} vs {}{}",
        left.vtime_ns,
        right.vtime_ns,
        diff_suffix_u64(left.vtime_ns, right.vtime_ns)
    );
    println!(
        "  regs_hash:    0x{:016x} vs 0x{:016x}{}",
        left.regs_hash,
        right.regs_hash,
        diff_suffix_bool(left.regs_hash == right.regs_hash)
    );
    println!(
        "  mem_hash:     0x{:016x} vs 0x{:016x}{}",
        left.mem_hash,
        right.mem_hash,
        diff_suffix_bool(left.mem_hash == right.mem_hash)
    );
    if let (Some(left_hash), Some(right_hash)) = (left.devices_hash, right.devices_hash) {
        println!(
            "  devices_hash: 0x{:016x} vs 0x{:016x}{}",
            left_hash,
            right_hash,
            diff_suffix_bool(left_hash == right_hash)
        );
    }
    println!(
        "  memory_size:  {} vs {}{}",
        left.memory_size,
        right.memory_size,
        diff_suffix_u64(left.memory_size, right.memory_size)
    );
    if left.regs_hash == right.regs_hash && left.mem_hash == right.mem_hash {
        println!("  verdict:      final RAM and register hashes match");
    } else if left.regs_hash != right.regs_hash && left.mem_hash != right.mem_hash {
        println!(
            "  verdict:      both register and RAM snapshots differ between run {} and run {}",
            left_run, right_run
        );
    } else if left.regs_hash != right.regs_hash {
        println!(
            "  verdict:      register snapshot differs between run {} and run {}",
            left_run, right_run
        );
    } else {
        println!(
            "  verdict:      RAM snapshot differs between run {} and run {}",
            left_run, right_run
        );
    }
}

fn print_register_differences(
    left_run: u32,
    left: &StateRegisters,
    right_run: u32,
    right: &StateRegisters,
) {
    println!("Register Differences");

    if left.version != right.version {
        println!(
            "  snapshot version differs: {} vs {}",
            left.version, right.version
        );
    }
    if left.scalar_count != right.scalar_count {
        println!(
            "  scalar count differs: {} vs {}",
            left.scalar_count, right.scalar_count
        );
        return;
    }
    if left.segment_count != right.segment_count {
        println!(
            "  segment count differs: {} vs {}",
            left.segment_count, right.segment_count
        );
        return;
    }
    if left.table_count != right.table_count {
        println!(
            "  table count differs: {} vs {}",
            left.table_count, right.table_count
        );
        return;
    }

    let mut diffs = 0usize;
    for (idx, (lhs, rhs)) in left.scalars.iter().zip(&right.scalars).enumerate() {
        if lhs != rhs {
            let name = STATE_SCALAR_REG_NAMES.get(idx).copied().unwrap_or("scalar");
            println!("  {}: 0x{:016x} vs 0x{:016x}", name, lhs, rhs);
            diffs += 1;
        }
    }

    for (idx, (lhs, rhs)) in left.segments.iter().zip(&right.segments).enumerate() {
        let name = STATE_SEGMENT_NAMES.get(idx).copied().unwrap_or("segment");
        if lhs.selector != rhs.selector {
            println!(
                "  {}.selector: 0x{:016x} vs 0x{:016x}",
                name, lhs.selector, rhs.selector
            );
            diffs += 1;
        }
        if lhs.base != rhs.base {
            println!(
                "  {}.base: 0x{:016x} vs 0x{:016x}",
                name, lhs.base, rhs.base
            );
            diffs += 1;
        }
        if lhs.limit != rhs.limit {
            println!(
                "  {}.limit: 0x{:08x} vs 0x{:08x}",
                name, lhs.limit, rhs.limit
            );
            diffs += 1;
        }
        if lhs.access != rhs.access {
            println!(
                "  {}.access: 0x{:08x} vs 0x{:08x}",
                name, lhs.access, rhs.access
            );
            diffs += 1;
        }
    }

    for (idx, (lhs, rhs)) in left.tables.iter().zip(&right.tables).enumerate() {
        let name = STATE_TABLE_NAMES.get(idx).copied().unwrap_or("table");
        if lhs.base != rhs.base {
            println!(
                "  {}.base: 0x{:016x} vs 0x{:016x}",
                name, lhs.base, rhs.base
            );
            diffs += 1;
        }
        if lhs.limit != rhs.limit {
            println!(
                "  {}.limit: 0x{:08x} vs 0x{:08x}",
                name, lhs.limit, rhs.limit
            );
            diffs += 1;
        }
        if lhs.access != rhs.access {
            println!(
                "  {}.access: 0x{:08x} vs 0x{:08x}",
                name, lhs.access, rhs.access
            );
            diffs += 1;
        }
    }

    if diffs == 0 {
        println!(
            "  no register-field differences decoded even though hashes differed between run {} and run {}",
            left_run, right_run
        );
    }
}

fn print_memory_difference(
    left_run: u32,
    left: &StateRun,
    right_run: u32,
    right: &StateRun,
    translator: Option<&Translator>,
) -> Result<()> {
    println!("Memory Difference");

    if left.manifest.memory_size != right.manifest.memory_size {
        println!(
            "  memory size differs: {} vs {}",
            left.manifest.memory_size, right.manifest.memory_size
        );
        println!("  left file:  {}", left.mem_path.display());
        println!("  right file: {}", right.mem_path.display());
        return Ok(());
    }

    if left.manifest.mem_hash == right.manifest.mem_hash {
        println!("  final RAM hashes match");
        return Ok(());
    }

    let summary = scan_memory_difference(left, right)?;

    println!(
        "  first byte diff: offset 0x{:x} (gpa 0x{:x})",
        summary.first_diff_offset, summary.first_diff_gpa
    );
    println!(
        "  first page diff: page {} (gpa base 0x{:x})",
        summary.first_page_index, summary.first_page_gpa
    );
    println!("  page offset:     0x{:x}", summary.first_page_offset);
    println!(
        "  bytes:          0x{:02x} vs 0x{:02x}",
        summary.left_byte, summary.right_byte
    );
    println!(
        "  context range:   0x{:x}..0x{:x}",
        summary.window.start_abs, summary.window.end_abs
    );
    println!(
        "  left bytes:      {}",
        format_hex_bytes(&summary.window.left)
    );
    println!(
        "  right bytes:     {}",
        format_hex_bytes(&summary.window.right)
    );
    println!(
        "  marker:          {}",
        format_diff_marker(summary.window.diff_index, summary.window.left.len())
    );
    println!(
        "  differing pages: {}{}",
        summary.differing_page_count,
        format_page_preview(
            &left.manifest,
            &summary.differing_pages,
            &summary.differing_page_offsets,
        )
    );
    if let Some(region) = physical_region_label(summary.first_diff_gpa) {
        println!("  gpa region:      {}", region);
        if region == "SMBIOS table" {
            if let Some(field) =
                annotate_smbios_field(&left.manifest, &left.mem_path, summary.first_diff_gpa)?
            {
                println!("  smbios field:    {}", field);
            }
        }
    }
    for word in read_word_diffs(
        &left.manifest,
        &left.mem_path,
        &right.manifest,
        &right.mem_path,
        summary.first_diff_gpa,
    )? {
        println!(
            "  u{}@0x{:x}:      0x{:0width$x} vs 0x{:0width$x}",
            word.width * 8,
            word.gpa,
            word.left,
            word.right,
            width = word.width * 2
        );
        if word.width == 8 {
            if let Some(translator) = translator {
                if let Some(left_desc) = describe_word_value(translator, word.left) {
                    println!("    left meaning:  {}", left_desc);
                }
                if let Some(right_desc) = describe_word_value(translator, word.right) {
                    println!("    right meaning: {}", right_desc);
                }
            }
        }
    }
    print_memory_slice(
        &left.manifest,
        &left.mem_path,
        &right.manifest,
        &right.mem_path,
        summary.first_diff_gpa,
    )?;
    if let Some(annotation) = annotate_gpa(
        &left.registers,
        &left.manifest,
        &left.mem_path,
        summary.first_diff_gpa,
    )? {
        print_gpa_annotation(&annotation, translator);
    }
    println!("  left file:      {}", left.mem_path.display());
    println!("  right file:     {}", right.mem_path.display());
    println!("  left state:     {}", left.state_path.display());
    println!("  right state:    {}", right.state_path.display());
    println!("  left regs:      {}", left.regs_path.display());
    println!("  right regs:     {}", right.regs_path.display());
    println!("  compared runs:  {} vs {}", left_run, right_run);
    Ok(())
}

fn scan_memory_difference(left: &StateRun, right: &StateRun) -> Result<MemoryDiffSummary> {
    let mut left_reader = BufReader::new(
        File::open(&left.mem_path)
            .with_context(|| format!("opening memory snapshot {}", left.mem_path.display()))?,
    );
    let mut right_reader = BufReader::new(
        File::open(&right.mem_path)
            .with_context(|| format!("opening memory snapshot {}", right.mem_path.display()))?,
    );

    let mut left_buf = vec![0u8; STATE_CHUNK_SIZE];
    let mut right_buf = vec![0u8; STATE_CHUNK_SIZE];
    let mut offset = 0u64;
    let mut first_summary: Option<MemoryDiffSummary> = None;
    let mut differing_pages = Vec::new();
    let mut differing_page_offsets = Vec::new();
    let mut last_recorded_page = None;
    let mut differing_page_count = 0u64;

    loop {
        let left_n = left_reader
            .read(&mut left_buf)
            .with_context(|| format!("reading memory snapshot {}", left.mem_path.display()))?;
        let right_n = right_reader
            .read(&mut right_buf)
            .with_context(|| format!("reading memory snapshot {}", right.mem_path.display()))?;

        if left_n != right_n {
            bail!(
                "read length differs at offset 0x{:x}: {} vs {} bytes",
                offset,
                left_n,
                right_n
            );
        }
        if left_n == 0 {
            break;
        }

        for chunk_offset in 0..left_n {
            if left_buf[chunk_offset] == right_buf[chunk_offset] {
                continue;
            }

            let absolute = offset + chunk_offset as u64;
            let page_index = absolute / STATE_PAGE_SIZE;
            if last_recorded_page != Some(page_index) {
                differing_page_count += 1;
                last_recorded_page = Some(page_index);
                if differing_pages.len() < MEMORY_DIFF_PAGE_PREVIEW {
                    differing_pages.push(page_index);
                    differing_page_offsets.push(absolute & (STATE_PAGE_SIZE - 1));
                }
            }

            if first_summary.is_none() {
                let page_base = page_index * STATE_PAGE_SIZE;
                first_summary = Some(MemoryDiffSummary {
                    first_diff_offset: absolute,
                    first_diff_gpa: memory_offset_to_gpa(&left.manifest, absolute),
                    first_page_index: page_index,
                    first_page_gpa: memory_offset_to_gpa(&left.manifest, page_base),
                    first_page_offset: absolute - page_base,
                    left_byte: left_buf[chunk_offset],
                    right_byte: right_buf[chunk_offset],
                    window: memory_context_window(
                        offset,
                        &left_buf[..left_n],
                        &right_buf[..right_n],
                        chunk_offset,
                    ),
                    differing_pages: Vec::new(),
                    differing_page_offsets: Vec::new(),
                    differing_page_count: 0,
                });
            }
        }

        offset += left_n as u64;
    }

    let mut summary = first_summary.with_context(|| {
        format!(
            "hashes differ but no byte difference was found between {} and {}",
            left.mem_path.display(),
            right.mem_path.display()
        )
    })?;
    summary.differing_pages = differing_pages;
    summary.differing_page_offsets = differing_page_offsets;
    summary.differing_page_count = differing_page_count;
    Ok(summary)
}

fn memory_offset_to_gpa(manifest: &StateManifest, offset: u64) -> u64 {
    if offset < manifest.lowmem_size {
        offset
    } else {
        manifest.highmem_base + (offset - manifest.lowmem_size)
    }
}

fn gpa_to_memory_offset(manifest: &StateManifest, gpa: u64) -> Option<u64> {
    if gpa < manifest.lowmem_size {
        return Some(gpa);
    }

    let highmem_end = manifest.highmem_base.checked_add(manifest.highmem_size)?;
    if (manifest.highmem_base..highmem_end).contains(&gpa) {
        return Some(manifest.lowmem_size + (gpa - manifest.highmem_base));
    }

    None
}

#[derive(Debug)]
struct MemoryContextWindow {
    start_abs: u64,
    end_abs: u64,
    diff_index: usize,
    left: Vec<u8>,
    right: Vec<u8>,
}

fn memory_context_window(
    chunk_base: u64,
    left: &[u8],
    right: &[u8],
    diff_index: usize,
) -> MemoryContextWindow {
    let start = diff_index.saturating_sub(MEMORY_CONTEXT_RADIUS);
    let end = left.len().min(diff_index + MEMORY_CONTEXT_RADIUS + 1);

    MemoryContextWindow {
        start_abs: chunk_base + start as u64,
        end_abs: chunk_base + end as u64,
        diff_index: diff_index - start,
        left: left[start..end].to_vec(),
        right: right[start..end].to_vec(),
    }
}

fn format_hex_bytes(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|byte| format!("{:02x}", byte))
        .collect::<Vec<_>>()
        .join(" ")
}

fn format_diff_marker(diff_index: usize, len: usize) -> String {
    let mut out = String::new();
    for idx in 0..len {
        if idx > 0 {
            out.push(' ');
        }
        if idx == diff_index {
            out.push_str("^^");
        } else {
            out.push_str("..");
        }
    }
    out
}

fn format_page_preview(manifest: &StateManifest, pages: &[u64], offsets: &[u64]) -> String {
    if pages.is_empty() {
        return String::new();
    }

    let preview = pages
        .iter()
        .zip(offsets.iter().copied().chain(std::iter::repeat(0)))
        .map(|(page, first_offset)| {
            let offset = *page * STATE_PAGE_SIZE;
            format!(
                "{}@0x{:x}+0x{:x}",
                page,
                memory_offset_to_gpa(manifest, offset),
                first_offset
            )
        })
        .collect::<Vec<_>>()
        .join(", ");

    format!(" (first pages: {})", preview)
}

fn read_word_diffs(
    left_manifest: &StateManifest,
    left_path: &Path,
    right_manifest: &StateManifest,
    right_path: &Path,
    gpa: u64,
) -> Result<Vec<MemoryWordDiff>> {
    let mut out = Vec::new();

    for width in [8usize, 4, 2] {
        let aligned = gpa & !((width as u64) - 1);
        let Some(left) = read_le_value(left_manifest, left_path, aligned, width)? else {
            continue;
        };
        let Some(right) = read_le_value(right_manifest, right_path, aligned, width)? else {
            continue;
        };
        out.push(MemoryWordDiff {
            width,
            gpa: aligned,
            left,
            right,
        });
    }

    Ok(out)
}

fn print_memory_slice(
    left_manifest: &StateManifest,
    left_path: &Path,
    right_manifest: &StateManifest,
    right_path: &Path,
    gpa: u64,
) -> Result<()> {
    let line_width = MEMORY_SLICE_LINE_WIDTH as u64;
    let diff_line = gpa / line_width;
    let start_line = diff_line.saturating_sub(MEMORY_SLICE_LINES_BEFORE);
    let end_line = diff_line + MEMORY_SLICE_LINES_AFTER;

    println!("  page slice:");
    for line in start_line..=end_line {
        let line_gpa = line * line_width;
        let line_label = format!("0x{:08x}", line_gpa);
        let continuation_indent = " ".repeat(4 + line_label.len() + 2);
        let left = match read_bytes(left_manifest, left_path, line_gpa, MEMORY_SLICE_LINE_WIDTH)? {
            Some(bytes) => bytes,
            None => continue,
        };
        let right = match read_bytes(
            right_manifest,
            right_path,
            line_gpa,
            MEMORY_SLICE_LINE_WIDTH,
        )? {
            Some(bytes) => bytes,
            None => continue,
        };
        let marker = format_slice_marker(gpa, line_gpa, MEMORY_SLICE_LINE_WIDTH);
        println!(
            "    {}  L {}  {}",
            line_label,
            format_hex_bytes(&left),
            format_ascii_bytes(&left)
        );
        println!(
            "{}R {}  {}",
            continuation_indent,
            format_hex_bytes(&right),
            format_ascii_bytes(&right)
        );
        if marker.contains('^') {
            println!("{}M {}", continuation_indent, marker);
        }
    }

    Ok(())
}

fn read_bytes(
    manifest: &StateManifest,
    path: &Path,
    gpa: u64,
    len: usize,
) -> Result<Option<Vec<u8>>> {
    let Some(offset) = gpa_to_memory_offset(manifest, gpa) else {
        return Ok(None);
    };
    let mut file = File::open(path).with_context(|| format!("opening {}", path.display()))?;
    file.seek(SeekFrom::Start(offset)).with_context(|| {
        format!(
            "seeking to gpa 0x{:x} (snapshot offset 0x{:x}) in {}",
            gpa,
            offset,
            path.display()
        )
    })?;
    let mut buf = vec![0u8; len];
    match file.read_exact(&mut buf) {
        Ok(()) => Ok(Some(buf)),
        Err(err) if err.kind() == std::io::ErrorKind::UnexpectedEof => Ok(None),
        Err(err) => Err(err)
            .with_context(|| format!("reading {} bytes at 0x{:x} in {}", len, gpa, path.display())),
    }
}

fn format_ascii_bytes(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|byte| {
            if byte.is_ascii_graphic() || *byte == b' ' {
                char::from(*byte)
            } else {
                '.'
            }
        })
        .collect()
}

fn format_slice_marker(diff_gpa: u64, line_gpa: u64, line_len: usize) -> String {
    let mut out = String::new();
    for idx in 0..line_len {
        if idx > 0 {
            out.push(' ');
        }
        let cur = line_gpa + idx as u64;
        if cur == diff_gpa {
            out.push_str("^^");
        } else {
            out.push_str("..");
        }
    }
    out
}

fn read_le_value(
    manifest: &StateManifest,
    path: &Path,
    gpa: u64,
    width: usize,
) -> Result<Option<u64>> {
    let Some(offset) = gpa_to_memory_offset(manifest, gpa) else {
        return Ok(None);
    };
    let mut file = File::open(path).with_context(|| format!("opening {}", path.display()))?;
    file.seek(SeekFrom::Start(offset)).with_context(|| {
        format!(
            "seeking to gpa 0x{:x} (snapshot offset 0x{:x}) in {}",
            gpa,
            offset,
            path.display()
        )
    })?;
    let mut buf = [0u8; 8];
    match file.read_exact(&mut buf[..width]) {
        Ok(()) => {}
        Err(err) if err.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(err) => {
            return Err(err).with_context(|| {
                format!(
                    "reading {} bytes at 0x{:x} in {}",
                    width,
                    gpa,
                    path.display()
                )
            });
        }
    }

    Ok(Some(u64::from_le_bytes(buf)))
}

fn print_device_differences(
    left_run: u32,
    left: &[StateDeviceEntry],
    right_run: u32,
    right: &[StateDeviceEntry],
) {
    println!("Device Differences");

    if left.is_empty() && right.is_empty() {
        println!(
            "  no device snapshot data captured (snapshot support disabled or no device snapshots registered)"
        );
        return;
    }

    let mut left_map: HashMap<(u32, String), &StateDeviceEntry> = HashMap::new();
    for entry in left {
        left_map.insert((entry.kind, entry.name.clone()), entry);
    }

    let mut right_map: HashMap<(u32, String), &StateDeviceEntry> = HashMap::new();
    for entry in right {
        right_map.insert((entry.kind, entry.name.clone()), entry);
    }

    let mut keys: HashSet<(u32, String)> = HashSet::new();
    keys.extend(left_map.keys().cloned());
    keys.extend(right_map.keys().cloned());

    let mut keys: Vec<_> = keys.into_iter().collect();
    keys.sort();

    let mut diffs = 0usize;
    for key in keys {
        match (left_map.get(&key), right_map.get(&key)) {
            (Some(lhs), Some(rhs)) => {
                if lhs.hash != rhs.hash || lhs.size != rhs.size {
                    println!(
                        "  {} {}: hash 0x{:016x} vs 0x{:016x}, size {} vs {}",
                        device_kind_name(lhs.kind),
                        lhs.name,
                        lhs.hash,
                        rhs.hash,
                        lhs.size,
                        rhs.size
                    );
                    diffs += 1;
                }
            }
            (Some(lhs), None) => {
                println!(
                    "  {} {} only present in run {}",
                    device_kind_name(lhs.kind),
                    lhs.name,
                    left_run
                );
                diffs += 1;
            }
            (None, Some(rhs)) => {
                println!(
                    "  {} {} only present in run {}",
                    device_kind_name(rhs.kind),
                    rhs.name,
                    right_run
                );
                diffs += 1;
            }
            (None, None) => {}
        }
    }

    if diffs == 0 {
        println!("  all captured device snapshots match");
    }
}

fn device_kind_name(kind: u32) -> &'static str {
    match kind {
        DET_STATE_DEVICE_KIND_KERNEL => "kernel",
        DET_STATE_DEVICE_KIND_USER => "user",
        _ => "unknown",
    }
}

fn annotate_gpa(
    registers: &StateRegisters,
    manifest: &StateManifest,
    mem_path: &Path,
    gpa: u64,
) -> Result<Option<GpaAnnotation>> {
    let cr0 = register_value(registers, "cr0").context("missing cr0 in register snapshot")?;
    let cr3 = register_value(registers, "cr3").context("missing cr3 in register snapshot")?;
    let cr4 = register_value(registers, "cr4").context("missing cr4 in register snapshot")?;
    let efer = register_value(registers, "efer").context("missing efer in register snapshot")?;

    if (cr0 & CR0_PG) == 0 {
        return Ok(Some(GpaAnnotation {
            mode: GuestPagingMode::None,
            cr3,
            page_base: gpa & !(STATE_PAGE_SIZE - 1),
            matches_cr3_root: false,
            matching_pdpte_bases: Vec::new(),
            mapping: None,
        }));
    }

    let mode = if (efer & EFER_LMA) != 0 {
        GuestPagingMode::Long
    } else if (cr4 & CR4_PAE) != 0 {
        GuestPagingMode::Pae
    } else {
        GuestPagingMode::Legacy32
    };

    let page_base = gpa & !(STATE_PAGE_SIZE - 1);
    let mut annotation = GpaAnnotation {
        mode,
        cr3,
        page_base,
        matches_cr3_root: (cr3 & !0xfff) == page_base,
        matching_pdpte_bases: Vec::new(),
        mapping: None,
    };

    if !matches!(annotation.mode, GuestPagingMode::Long) {
        return Ok(Some(annotation));
    }

    let pdpte_regs = ["pdpte0", "pdpte1", "pdpte2", "pdpte3"];
    for (idx, reg) in pdpte_regs.iter().enumerate() {
        if let Some(value) = register_value(registers, reg) {
            let base = value & 0x000f_ffff_ffff_f000;
            if (value & PG_PRESENT) != 0 && base == page_base {
                annotation.matching_pdpte_bases.push((idx, value));
            }
        }
    }

    if let Some(mapping) = find_virtual_mapping_long(manifest, mem_path, cr3, page_base)? {
        annotation.mapping = Some(mapping);
    }

    Ok(Some(annotation))
}

fn find_virtual_mapping_long(
    manifest: &StateManifest,
    mem_path: &Path,
    cr3: u64,
    target_page: u64,
) -> Result<Option<GpaVirtualMapping>> {
    let root = cr3 & !0xfff;
    let mut file = File::open(mem_path)
        .with_context(|| format!("opening memory snapshot {}", mem_path.display()))?;
    let mut visited = HashSet::new();
    let mut walk = Vec::new();
    find_virtual_mapping_long_table(
        manifest,
        &mut file,
        root,
        target_page,
        4,
        0,
        &mut visited,
        &mut walk,
    )
}

fn find_virtual_mapping_long_table(
    manifest: &StateManifest,
    file: &mut File,
    table_base: u64,
    target_page: u64,
    level: u8,
    va_prefix: u64,
    visited: &mut HashSet<(u8, u64)>,
    walk: &mut Vec<PageWalkStep>,
) -> Result<Option<GpaVirtualMapping>> {
    if !visited.insert((level, table_base)) {
        return Ok(None);
    }

    let shift = match level {
        4 => 39,
        3 => 30,
        2 => 21,
        1 => 12,
        _ => bail!("invalid page table level {}", level),
    };

    for idx in 0..512u16 {
        let entry_addr = table_base + u64::from(idx) * 8;
        let Some(entry) = read_phys_u64_from_file(manifest, file, entry_addr)? else {
            continue;
        };
        if (entry & PG_PRESENT) == 0 {
            continue;
        }

        walk.push(PageWalkStep {
            level: page_walk_level_name(level),
            index: idx,
            entry_addr,
            entry_value: entry,
        });

        let base = entry & 0x000f_ffff_ffff_f000;
        let va = va_prefix | (u64::from(idx) << shift);

        if level == 1 {
            if base == target_page {
                return Ok(Some(GpaVirtualMapping {
                    va_base: canonicalize_guest_va(va),
                    entry_value: entry,
                    page_size: 1u64 << 12,
                    level: "pte",
                    walk: walk.clone(),
                }));
            }
            walk.pop();
            continue;
        }

        if (entry & PG_PS) != 0 {
            let page_size = if level == 3 { 1u64 << 30 } else { 1u64 << 21 };
            if target_page >= base && target_page < base + page_size {
                let offset = target_page - base;
                return Ok(Some(GpaVirtualMapping {
                    va_base: canonicalize_guest_va(va + offset),
                    entry_value: entry,
                    page_size,
                    level: if level == 3 { "pdpte" } else { "pde" },
                    walk: walk.clone(),
                }));
            }
            walk.pop();
            continue;
        }

        if let Some(found) = find_virtual_mapping_long_table(
            manifest,
            file,
            base,
            target_page,
            level - 1,
            va_prefix | (u64::from(idx) << shift),
            visited,
            walk,
        )? {
            return Ok(Some(found));
        }

        walk.pop();
    }

    Ok(None)
}

fn page_walk_level_name(level: u8) -> &'static str {
    match level {
        4 => "pml4e",
        3 => "pdpte",
        2 => "pde",
        1 => "pte",
        _ => "unknown",
    }
}

fn read_phys_u64_from_file(
    manifest: &StateManifest,
    file: &mut File,
    gpa: u64,
) -> Result<Option<u64>> {
    let Some(offset) = gpa_to_memory_offset(manifest, gpa) else {
        return Ok(None);
    };
    file.seek(SeekFrom::Start(offset)).with_context(|| {
        format!(
            "seeking to gpa 0x{:x} (snapshot offset 0x{:x})",
            gpa, offset
        )
    })?;
    let mut buf = [0u8; 8];
    file.read_exact(&mut buf)
        .with_context(|| format!("reading u64 at gpa 0x{:x}", gpa))?;
    Ok(Some(u64::from_le_bytes(buf)))
}

fn print_gpa_annotation(annotation: &GpaAnnotation, translator: Option<&Translator>) {
    println!("  paging mode:     {}", paging_mode_name(&annotation.mode));
    println!("  guest cr3:       0x{:016x}", annotation.cr3);
    println!("  diff page base:  0x{:016x}", annotation.page_base);
    if annotation.matches_cr3_root {
        println!("  page meaning:    current CR3 root page");
    }
    for (idx, value) in &annotation.matching_pdpte_bases {
        println!(
            "  page meaning:    pdpte{} base (value 0x{:016x})",
            idx, value
        );
    }
    if let Some(mapping) = &annotation.mapping {
        println!(
            "  page mapping:    guest va 0x{:016x} via {} entry 0x{:016x} (page_size=0x{:x})",
            mapping.va_base, mapping.level, mapping.entry_value, mapping.page_size
        );
        if let Some(translator) = translator {
            if let Some(region) = translator.region_label(mapping.va_base) {
                println!("  va region:       {}", region);
            }
            if let Some(symbol) =
                translator.symbol_for_addr_near(mapping.va_base, mapping.page_size)
            {
                println!("  va symbol:       {}", symbol);
            }
        }
        for step in &mapping.walk {
            println!(
                "  walk {}[{}]: gpa 0x{:x} -> 0x{:016x}",
                step.level, step.index, step.entry_addr, step.entry_value
            );
        }
    }
}

fn canonicalize_guest_va(va: u64) -> u64 {
    if (va & (1u64 << 47)) != 0 {
        va | 0xffff_0000_0000_0000
    } else {
        va
    }
}

fn paging_mode_name(mode: &GuestPagingMode) -> &'static str {
    match mode {
        GuestPagingMode::None => "paging disabled",
        GuestPagingMode::Legacy32 => "32-bit paging",
        GuestPagingMode::Pae => "PAE paging",
        GuestPagingMode::Long => "x86_64 long mode",
    }
}

fn register_value(registers: &StateRegisters, name: &str) -> Option<u64> {
    STATE_SCALAR_REG_NAMES
        .iter()
        .position(|candidate| *candidate == name)
        .and_then(|idx| registers.scalars.get(idx).copied())
}

fn describe_word_value(translator: &Translator, value: u64) -> Option<String> {
    if value == 0 {
        return None;
    }

    let pointer_aligned = (value & 0x7) == 0;
    let canonical_kernel = value >= 0xffff_0000_0000_0000;

    if canonical_kernel {
        if let Some(symbol) = translator.symbol_for_addr_near(value, 0x1000) {
            return Some(symbol);
        }
    }

    if pointer_aligned {
        if let Some(region) = translator.region_label(value) {
            return Some(region.to_string());
        }
    }

    if pointer_aligned {
        if let Some(symbol) = translator.symbol_for_addr_near(value, 0x1000) {
            return Some(symbol);
        }
    }

    None
}

fn physical_region_label(gpa: u64) -> Option<&'static str> {
    if (SMBIOS_BASE..SMBIOS_END).contains(&gpa) {
        return Some("SMBIOS table");
    }

    None
}

fn annotate_smbios_field(
    manifest: &StateManifest,
    mem_path: &Path,
    gpa: u64,
) -> Result<Option<String>> {
    let Some(entry) = read_bytes(manifest, mem_path, SMBIOS_BASE, 31)? else {
        return Ok(None);
    };
    if &entry[0..4] != b"_SM_" {
        return Ok(None);
    }

    let stlen = u16::from_le_bytes([entry[22], entry[23]]) as u64;
    let staddr = u32::from_le_bytes([entry[24], entry[25], entry[26], entry[27]]) as u64;
    let mut cursor = staddr;
    let end = staddr + stlen;

    while cursor + 4 <= end {
        let Some(header) = read_bytes(manifest, mem_path, cursor, 4)? else {
            break;
        };
        let ty = header[0];
        let len = header[1] as u64;
        if len < 4 {
            break;
        }

        let formatted_end = cursor + len;
        let strings_end = match find_smbios_strings_end(manifest, mem_path, formatted_end, end)? {
            Some(pos) => pos,
            None => break,
        };

        if gpa >= cursor && gpa < strings_end {
            return Ok(Some(describe_smbios_field(
                ty,
                cursor,
                len,
                formatted_end,
                gpa,
            )));
        }

        if ty == 127 {
            break;
        }
        cursor = strings_end;
    }

    Ok(None)
}

fn find_smbios_strings_end(
    manifest: &StateManifest,
    mem_path: &Path,
    start: u64,
    max_end: u64,
) -> Result<Option<u64>> {
    let mut cur = start;
    let mut prev_zero = false;

    while cur < max_end {
        let Some(byte) = read_bytes(manifest, mem_path, cur, 1)? else {
            return Ok(None);
        };
        let zero = byte[0] == 0;
        cur += 1;
        if zero && prev_zero {
            return Ok(Some(cur));
        }
        prev_zero = zero;
    }

    Ok(None)
}

fn describe_smbios_field(ty: u8, base: u64, len: u64, formatted_end: u64, gpa: u64) -> String {
    if gpa >= formatted_end {
        return format!("SMBIOS Type {} string area", ty);
    }

    let offset = gpa - base;
    match ty {
        0 => format!("SMBIOS Type 0 (BIOS Information) offset 0x{:x}", offset),
        1 => {
            let field = if (8..24).contains(&offset) {
                "UUID"
            } else if offset == 4 {
                "manufacturer string index"
            } else if offset == 5 {
                "product string index"
            } else if offset == 6 {
                "version string index"
            } else if offset == 7 {
                "serial string index"
            } else if offset == 24 {
                "wake-up type"
            } else if offset == 25 {
                "SKU string index"
            } else if offset == 26 {
                "family string index"
            } else {
                return format!("SMBIOS Type 1 (System Information) offset 0x{:x}", offset);
            };
            format!("SMBIOS Type 1 (System Information) {}", field)
        }
        _ => format!("SMBIOS Type {} offset 0x{:x} (len 0x{:x})", ty, offset, len),
    }
}

fn diff_suffix_u64(left: u64, right: u64) -> &'static str {
    if left == right { "" } else { " [DIFF]" }
}

fn diff_suffix_bool(equal: bool) -> &'static str {
    if equal { "" } else { " [DIFF]" }
}

fn print_metadata(meta: &RunMetadata) {
    println!("test_id:      {}", meta.test_id);
    println!("workspace:    {}", meta.workspace);
    println!("runs:         {}", meta.runs);
    if meta.completed_runs > 0 || meta.stopped_early || meta.fail_fast_on_divergence {
        println!("completed_runs: {}", meta.completed_runs);
    }
    println!("max_branches: {}", meta.max_branches);
    println!("seed:         {}", meta.seed);
    if meta.fail_fast_on_divergence {
        println!("fail_fast:    enabled");
    }
    if meta.stopped_early {
        println!(
            "stopped_early: yes ({})",
            format_stop_reason(meta.stop_reason.as_ref())
        );
    }
    println!("outcome:      {}", format_outcome(&meta.outcome));
    println!(
        "started_at:   {}",
        meta.started_at.format("%Y-%m-%d %H:%M:%S UTC")
    );
    if let Some(finished_at) = meta.finished_at {
        let elapsed = (finished_at - meta.started_at).num_seconds();
        println!(
            "finished_at:  {} ({}s)",
            finished_at.format("%Y-%m-%d %H:%M:%S UTC"),
            elapsed
        );
    }
    if let Some(exit_code) = meta.exit_code {
        println!("exit_code:    {}", exit_code);
    }
    if let Some(path) = &meta.module_path {
        println!("module_path:  {}", path);
    }
    if let Some(sha) = &meta.module_sha256 {
        println!("module_sha256:{}", sha);
    }
}

fn format_outcome(outcome: &RunOutcome) -> &'static str {
    match outcome {
        RunOutcome::Pass => "PASS",
        RunOutcome::Fail => "FAIL",
        RunOutcome::Timeout => "TIMEOUT",
        RunOutcome::BuildFailed => "BUILD_FAILED",
        RunOutcome::Cancelled => "CANCELLED",
        RunOutcome::Running => "RUNNING",
    }
}

fn format_stop_reason(reason: Option<&TestStopReason>) -> &'static str {
    match reason {
        Some(TestStopReason::DivergenceDetected) => "divergence detected during run collection",
        Some(TestStopReason::Cancelled) => "cancelled",
        None => "unknown",
    }
}

fn format_run_summary(run_idx: u32, stats: &RunStats) -> String {
    let branches = stats
        .max_branch
        .map(|value| value.to_string())
        .unwrap_or_else(|| "unknown".to_string());
    let outcome = if stats.timed_out {
        "TIMEOUT"
    } else {
        "clean exit"
    };
    format!(
        "run {}: {} raw lines, {} shown lines, {} max branch, {}",
        run_idx, stats.raw_line_count, stats.displayed_line_count, branches, outcome
    )
}

fn identical_groups(runs: &[ParsedRun]) -> Vec<Vec<u32>> {
    let mut groups: Vec<Vec<u32>> = Vec::new();
    'outer: for run in runs {
        for group in &mut groups {
            let representative = runs[(group[0] - 1) as usize].run_idx;
            let rep = &runs[(representative - 1) as usize].log;
            if compare_logs(&run.log, rep).identical {
                group.push(run.run_idx);
                continue 'outer;
            }
        }
        groups.push(vec![run.run_idx]);
    }

    groups.sort_by(|left, right| {
        right
            .len()
            .cmp(&left.len())
            .then_with(|| left[0].cmp(&right[0]))
    });
    groups
}

fn shape_groups(runs: &[ParsedRun]) -> Vec<Vec<u32>> {
    let mut groups: Vec<Vec<u32>> = Vec::new();
    'outer: for run in runs {
        for group in &mut groups {
            let representative = &runs[(group[0] - 1) as usize].log;
            if compare_shapes(&run.log, representative).equivalent {
                group.push(run.run_idx);
                continue 'outer;
            }
        }
        groups.push(vec![run.run_idx]);
    }

    groups.sort_by(|left, right| {
        right
            .len()
            .cmp(&left.len())
            .then_with(|| left[0].cmp(&right[0]))
    });
    groups
}

fn print_shape_group_note(group: &[u32], runs: &[ParsedRun]) {
    let logs: Vec<_> = runs.iter().map(|run| run.log.clone()).collect();
    let summary = summarize_shape_group(group, &logs);
    println!("    {}", format_shape_group_summary(&summary));
    if let Some(pair) = &summary.earliest_non_exact {
        println!("    earliest drift: {}", format_pair_shape_summary(pair));
    }
    if let Some(pair) = &summary.largest_resync {
        println!("    largest resync: {}", format_pair_shape_summary(pair));
    }
}

fn format_shape_group_summary(summary: &dhv_common::log_analysis::ShapeGroupSummary) -> String {
    if summary.pair_count == 0 {
        return "single run".to_string();
    }

    let mut parts = Vec::new();
    if summary.exact_pairs > 0 {
        parts.push(format!("exact {}", summary.exact_pairs));
    }
    if summary.numeric_only_pairs > 0 {
        parts.push(format!("drift {}", summary.numeric_only_pairs));
    }
    if summary.local_resync_pairs > 0 {
        parts.push(format!("local {}", summary.local_resync_pairs));
    }
    if summary.offset_resync_pairs > 0 {
        parts.push(format!("offset {}", summary.offset_resync_pairs));
    }
    if summary.divergent_pairs > 0 {
        parts.push(format!("divergent {}", summary.divergent_pairs));
    }

    format!("rep {}, {}", summary.representative_run, parts.join(", "))
}

fn format_pair_shape_summary(summary: &PairShapeSummary) -> String {
    match summary.kind {
        ShapeDifferenceKind::Exact => format!(
            "run {} vs run {} is an exact match",
            summary.left_run, summary.right_run
        ),
        ShapeDifferenceKind::NumericOnly => format!(
            "run {} vs run {} diverges at line {} with numeric-only drift{}",
            summary.left_run,
            summary.right_run,
            summary.divergence_line.unwrap_or(0),
            summary
                .branch_delta
                .map(|delta| format!(", branch delta {}", format_signed(delta)))
                .unwrap_or_default()
        ),
        ShapeDifferenceKind::LocalResync => format!(
            "run {} vs run {} diverges at line {} and resyncs after skipping {} / {} lines at {} / {}",
            summary.left_run,
            summary.right_run,
            summary.divergence_line.unwrap_or(0),
            summary.left_skip,
            summary.right_skip,
            summary.resync_line_left.unwrap_or(0),
            summary.resync_line_right.unwrap_or(0)
        ),
        ShapeDifferenceKind::OffsetResync => format!(
            "run {} vs run {} diverges at line {} and keeps an offset of {} / {} lines until resync at {} / {}",
            summary.left_run,
            summary.right_run,
            summary.divergence_line.unwrap_or(0),
            summary.left_skip,
            summary.right_skip,
            summary.resync_line_left.unwrap_or(0),
            summary.resync_line_right.unwrap_or(0)
        ),
        ShapeDifferenceKind::Divergent => format!(
            "run {} vs run {} diverges at line {} with no shape-equivalent resync",
            summary.left_run,
            summary.right_run,
            summary.divergence_line.unwrap_or(0)
        ),
    }
}

fn format_run_list(runs: &[u32]) -> String {
    runs.iter()
        .map(|run| format!("run {}", run))
        .collect::<Vec<_>>()
        .join(", ")
}

fn pair_summaries(
    runs: &[ParsedRun],
    state_hashes: &HashMap<u32, StateHashSummary>,
) -> PairSummaryReport {
    let mut summaries = Vec::new();
    let mut any_mem_hash_diff = false;
    for left_idx in 0..runs.len() {
        for right_idx in left_idx + 1..runs.len() {
            let left = &runs[left_idx];
            let right = &runs[right_idx];
            let hash_status = pair_hash_status(
                *state_hashes
                    .get(&left.run_idx)
                    .expect("state hash present for left run"),
                *state_hashes
                    .get(&right.run_idx)
                    .expect("state hash present for right run"),
            );
            any_mem_hash_diff |= !hash_status.mem_match;
            summaries.push(format_pair_summary(
                left.run_idx,
                right.run_idx,
                &compare_logs(&left.log, &right.log),
                hash_status,
            ));
        }
    }
    PairSummaryReport {
        summaries,
        any_mem_hash_diff,
    }
}

fn format_pair_summary(
    left_run: u32,
    right_run: u32,
    comparison: &PairwiseComparison,
    hash_status: PairHashStatus,
) -> String {
    if comparison.identical {
        return format!(
            "run {} vs run {}: MATCH ({} lines), regs {}, mem {}, dev {}",
            left_run,
            right_run,
            comparison.left_len,
            match_word(hash_status.regs_match),
            match_word(hash_status.mem_match),
            match_word(hash_status.dev_match)
        );
    }

    let divergence = comparison.divergence.as_ref().expect("divergence present");
    let mut parts = vec![format!(
        "run {} vs run {}: DIVERGE at {}",
        left_run, right_run, divergence.line_no
    )];

    if divergence.same_masked {
        parts.push(format!("same shape for {} lines", divergence.masked_streak));
    } else if divergence.same_type {
        parts.push("same type, different payload".to_string());
    } else if divergence.same_family {
        parts.push("same family, different type".to_string());
    } else {
        parts.push("different event families".to_string());
    }

    if let Some(delta) = divergence.branch_delta {
        parts.push(format!("branch delta {}", format_signed(delta)));
    }

    parts.push(format!("regs {}", match_word(hash_status.regs_match)));
    parts.push(format!("mem {}", match_word(hash_status.mem_match)));
    parts.push(format!("dev {}", match_word(hash_status.dev_match)));

    if let Some(resync) = &comparison.exact_resync {
        parts.push(format!(
            "exact resync {} / {} skip {} / {}",
            resync.left_line_no, resync.right_line_no, resync.left_skipped, resync.right_skipped
        ));
    } else if let Some(resync) = &comparison.masked_resync {
        parts.push(format!(
            "masked resync {} / {} skip {} / {}",
            resync.left_line_no, resync.right_line_no, resync.left_skipped, resync.right_skipped
        ));
    }

    parts.join(", ")
}

fn match_word(matched: bool) -> &'static str {
    if matched { "match" } else { "differ" }
}

fn print_detailed_diff(
    left_run: u32,
    right_run: u32,
    left: &ParsedRun,
    right: &ParsedRun,
    comparison: &PairwiseComparison,
    translator: Option<&Translator>,
) {
    if comparison.identical {
        return;
    }

    let divergence = comparison.divergence.as_ref().expect("divergence present");
    println!("  run {} vs run {}", left_run, right_run);
    println!("    left:  {}", left.path.display());
    println!("    right: {}", right.path.display());
    println!("    first mismatch: line {}", divergence.line_no);
    println!(
        "    classification: {}",
        divergence_classification(divergence, comparison)
    );
    println!("    left : {}", divergence.left.text);
    if let Some(translator) = translator {
        for note in translator.summarize_line(&divergence.left.text) {
            println!("           {}", note);
        }
    }
    println!("    right: {}", divergence.right.text);
    if let Some(translator) = translator {
        for note in translator.summarize_line(&divergence.right.text) {
            println!("           {}", note);
        }
    }

    if let Some(exact) = &comparison.exact_resync {
        let (left_skip, right_skip) = resync_skip_counts(divergence.line_no, exact);
        println!(
            "    exact resync: left {} / right {} (skip {} / {}, streak {})",
            exact.left_line_no, exact.right_line_no, left_skip, right_skip, exact.streak
        );
    } else if let Some(masked) = &comparison.masked_resync {
        let (left_skip, right_skip) = resync_skip_counts(divergence.line_no, masked);
        println!(
            "    masked resync: left {} / right {} (skip {} / {}, streak {})",
            masked.left_line_no, masked.right_line_no, left_skip, right_skip, masked.streak
        );
    } else {
        println!("    resync: none found in the first 200 lines after divergence");
    }

    println!("    context:");
    print_context("left", &left.log, divergence.left.line_no);
    print_context("right", &right.log, divergence.right.line_no);
    println!();
}

fn load_translator() -> Result<Translator> {
    let (cfg, repo_root) = config::load()?;
    Translator::from_config(&cfg, &repo_root)
}

fn divergence_classification(
    divergence: &dhv_common::log_analysis::DivergenceDetail,
    comparison: &PairwiseComparison,
) -> String {
    let mut parts = Vec::new();
    if divergence.same_masked {
        parts.push(format!(
            "numeric drift only for {} lines",
            divergence.masked_streak
        ));
    } else if divergence.same_type {
        parts.push("same type, different payload".to_string());
    } else if divergence.same_family {
        parts.push("same family, different subtype".to_string());
    } else {
        parts.push("different event families".to_string());
    }
    if let Some(delta) = divergence.branch_delta {
        parts.push(format!("branch delta {}", format_signed(delta)));
    }
    if comparison.exact_resync.is_some() {
        parts.push("later exact resync".to_string());
    } else if comparison.masked_resync.is_some() {
        parts.push("later masked resync".to_string());
    }
    parts.join(", ")
}

fn print_context(label: &str, log: &ParsedLog, line_no: usize) {
    let start = line_no.saturating_sub(CONTEXT_RADIUS + 1);
    let end = (line_no + CONTEXT_RADIUS).min(log.lines.len());
    println!("      {}:", label);
    for line in &log.lines[start..end] {
        println!("        {:>6}: {}", line.line_no, line.text);
    }
}

fn print_count_rows(rows: &[(String, usize)]) {
    if rows.is_empty() {
        println!("  (none)");
        return;
    }
    for (key, value) in rows.iter().take(TOP_COUNT_ROWS) {
        println!("  {:>8}  {}", value, key);
    }
}

fn print_delta_section(label: &str, deltas: &[CountDelta]) {
    if deltas.is_empty() {
        println!("  {}: no differences", label);
        return;
    }
    println!("  {}:", label);
    for delta in deltas.iter().take(TOP_COUNT_ROWS) {
        println!(
            "    {:>6} -> {:<6} ({:>+6})  {}",
            delta.left, delta.right, delta.delta, delta.key
        );
    }
}

fn format_signed(value: i64) -> String {
    if value >= 0 {
        format!("+{}", value)
    } else {
        value.to_string()
    }
}
