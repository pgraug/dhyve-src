use std::collections::HashMap;
use std::fs;
use std::io::{BufRead, BufReader, Cursor, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context, Result, bail};
#[cfg(not(target_os = "freebsd"))]
use bzip2::read::BzDecoder;
use flate2::read::GzDecoder;
use sha2::{Digest, Sha256};
#[cfg(not(target_os = "freebsd"))]
use xz2::read::XzDecoder;
#[cfg(not(target_os = "freebsd"))]
use xz2::stream::Stream;
#[cfg(not(target_os = "freebsd"))]
use zstd::stream::read::Decoder as ZstdDecoder;

use dhv_common::config::Config;
use dhv_common::log_analysis::is_test_id;

use crate::config;
use crate::remote::is_on_server;

const DEFAULT_CONTEXT: usize = 8;
const CACHE_DIR: &str = "/tmp/dhv-rip-cache";

pub async fn run(args: Vec<String>) -> Result<()> {
    if args.is_empty() || is_help_request(&args) {
        print_help();
        return Ok(());
    }

    let command = RipCommand::parse(&args)?;
    let (cfg, repo_root) = config::load()?;

    let assets = TranslationAssets::from_config(&cfg, &repo_root)?;

    if is_on_server() || command.should_run_locally() {
        let translator = Translator::from_assets(assets)?;
        return command.execute(&translator);
    }

    let mut relay_args = vec!["rip"];
    for arg in &args {
        relay_args.push(arg.as_str());
    }
    crate::remote::relay(&cfg, &relay_args).await
}

pub async fn run_remote(args: Vec<String>) -> Result<()> {
    if args.is_empty() || is_help_request(&args) {
        print_help();
        return Ok(());
    }

    let command = RipCommand::parse(&args)?;
    let (cfg, repo_root) = config::load()?;
    let assets = TranslationAssets::from_config(&cfg, &repo_root)?;
    let translator = Translator::from_assets(assets)?;
    command.execute(&translator)
}

#[derive(Debug)]
enum RipCommand {
    Address {
        addrs: Vec<String>,
        no_disasm: bool,
        context: usize,
    },
    TestRun {
        test_id: String,
        run: Option<u32>,
        full_log: bool,
        no_disasm: bool,
        context: usize,
    },
}

impl RipCommand {
    fn parse(args: &[String]) -> Result<Self> {
        let mut no_disasm = false;
        let mut full_log = false;
        let mut context = DEFAULT_CONTEXT;
        let mut rest = Vec::new();
        let mut idx = 0usize;

        while idx < args.len() {
            match args[idx].as_str() {
                "--no-disasm" => no_disasm = true,
                "--full-log" => full_log = true,
                "--context" => {
                    idx += 1;
                    let value = args.get(idx).context("missing value for --context")?;
                    context = value
                        .parse::<usize>()
                        .with_context(|| format!("parsing context `{}`", value))?;
                }
                "-h" | "--help" => {
                    print_help();
                    std::process::exit(0);
                }
                other if other.starts_with('-') && other != "-" => rest.push(other.to_string()),
                other => rest.push(other.to_string()),
            }
            idx += 1;
        }

        if rest.is_empty() {
            bail!(
                "usage: dhv rip <rip-hex...> | dhv rip <test-id> [run] [--context N] [--no-disasm]"
            );
        }

        if rest.iter().all(|value| is_hex_address(value)) {
            return Ok(Self::Address {
                addrs: rest,
                no_disasm,
                context,
            });
        }

        if is_test_id(&rest[0]) {
            let run = if rest.len() == 1 {
                None
            } else if rest.len() == 2 {
                Some(
                    rest[1]
                        .parse::<u32>()
                        .with_context(|| format!("parsing run number `{}`", rest[1]))?,
                )
            } else {
                bail!("`dhv rip <test-id>` accepts at most one run number")
            };

            return Ok(Self::TestRun {
                test_id: rest[0].clone(),
                run,
                full_log,
                no_disasm,
                context,
            });
        }

        bail!("expected RIP addresses or `dhv rip <test-id> [run]`")
    }

    fn should_run_locally(&self) -> bool {
        match self {
            Self::Address { .. } => false,
            Self::TestRun { test_id, .. } => Path::new(&format!("/tmp/dhvd/{}", test_id)).exists(),
        }
    }

    fn execute(&self, translator: &Translator) -> Result<()> {
        match self {
            Self::Address {
                addrs,
                no_disasm,
                context,
            } => {
                for addr in addrs {
                    let rip = parse_hex_address(addr)?;
                    println!("rip={}", addr);
                    for line in translator.annotate_rip(rip, !no_disasm, *context, "    ")? {
                        println!("{}", line);
                    }
                    println!();
                }
            }
            Self::TestRun {
                test_id,
                run,
                full_log,
                no_disasm,
                context,
            } => {
                let mut logs = if let Some(run) = run {
                    vec![PathBuf::from(format!(
                        "/tmp/dhvd/{}/run_{}.log",
                        test_id, run
                    ))]
                } else {
                    collect_run_logs(Path::new(&format!("/tmp/dhvd/{}", test_id)))?
                };

                if logs.is_empty() {
                    bail!("no run logs found for test {}", test_id);
                }

                logs.sort();
                let show_header = logs.len() > 1;
                for path in logs {
                    if show_header {
                        println!("=== {} ===", path.display());
                    }
                    let reader: Box<dyn BufRead> = Box::new(BufReader::new(
                        fs::File::open(&path)
                            .with_context(|| format!("opening log file {}", path.display()))?,
                    ));
                    let matches =
                        translator.annotate_reader(reader, !no_disasm, *context, *full_log)?;
                    if matches == 0 {
                        println!("No RIP-bearing lines found in {}.", path.display());
                    }
                }
            }
        }

        Ok(())
    }
}

#[derive(Debug)]
pub struct Translator {
    pub vmlinux: PathBuf,
    symbols: SymbolTable,
}

impl Translator {
    pub fn from_config(cfg: &Config, repo_root: &Path) -> Result<Self> {
        let assets = TranslationAssets::from_config(cfg, repo_root)?;
        Self::from_assets(assets)
    }

    pub fn from_assets(assets: TranslationAssets) -> Result<Self> {
        let TranslationAssets {
            system_map,
            vmlinux,
        } = assets;
        let symbols = SymbolTable::load(&system_map)?;
        Ok(Self { vmlinux, symbols })
    }
}

#[derive(Debug)]
pub struct TranslationAssets {
    pub system_map: PathBuf,
    pub vmlinux: PathBuf,
}

impl TranslationAssets {
    pub fn from_config(cfg: &Config, repo_root: &Path) -> Result<Self> {
        let artifacts = cfg
            .artifacts
            .as_ref()
            .context("`[artifacts]` config is required for RIP translation")?;
        let remote_dir = artifacts.effective_remote_dir();
        let workspace = cfg.workspace.effective_name();

        let resolve = |path: Option<&PathBuf>, fallback: &str| -> Option<PathBuf> {
            let mut candidates = Vec::new();
            if let Some(path) = path {
                if path.is_absolute() {
                    candidates.push(path.clone());
                } else {
                    candidates.push(repo_root.join(path));
                }
            }
            candidates.push(PathBuf::from(format!(
                "{}/{}/build/{}/{}",
                cfg.server.base_path, workspace, remote_dir, fallback
            )));
            candidates.into_iter().find(|candidate| candidate.exists())
        };

        let system_map = resolve(artifacts.system_map.as_ref(), "System.map-dhyve").context(
            "could not find System.map-dhyve; add it to `[artifacts]` and run `dhv push`",
        )?;
        let vmlinuz = resolve(artifacts.vmlinuz.as_ref(), "vmlinuz-dhyve")
            .context("could not find vmlinuz-dhyve; add it to `[artifacts]` and run `dhv push`")?;

        let cache_dir = PathBuf::from(CACHE_DIR);
        fs::create_dir_all(&cache_dir)
            .with_context(|| format!("creating cache dir {}", cache_dir.display()))?;

        let kernel_bytes = fs::read(&vmlinuz)
            .with_context(|| format!("reading kernel image {}", vmlinuz.display()))?;
        let cache_key = short_hash(&kernel_bytes);
        let vmlinux = cache_dir.join(format!("{}.vmlinux", cache_key));
        if !vmlinux.exists() {
            let extracted = extract_vmlinux(&kernel_bytes)?;
            fs::write(&vmlinux, extracted)
                .with_context(|| format!("writing extracted ELF {}", vmlinux.display()))?;
        }

        Ok(Self {
            system_map,
            vmlinux,
        })
    }
}

impl Translator {
    pub fn symbol_for_rip(&self, rip: u64) -> String {
        match self.symbols.lookup(rip) {
            Some((name, 0)) => name.to_string(),
            Some((name, offset)) => format!("{}+0x{:x}", name, offset),
            None => "(unknown)".to_string(),
        }
    }

    pub fn symbol_for_addr_near(&self, addr: u64, max_offset: u64) -> Option<String> {
        match self.symbols.lookup(addr) {
            Some((name, offset)) if offset <= max_offset => {
                if offset == 0 {
                    Some(name.to_string())
                } else {
                    Some(format!("{}+0x{:x}", name, offset))
                }
            }
            _ => None,
        }
    }

    pub fn region_label(&self, addr: u64) -> Option<&'static str> {
        let in_range = |start: &str, end: &str| -> bool {
            match (self.symbols.exact(start), self.symbols.exact(end)) {
                (Some(lo), Some(hi)) => addr >= lo && addr < hi,
                _ => false,
            }
        };

        if in_range("__per_cpu_start", "__per_cpu_end") {
            return Some("__per_cpu");
        }
        if in_range("_stext", "_etext") {
            return Some(".text");
        }
        if in_range("__start_rodata", "__end_rodata") {
            return Some(".rodata");
        }
        if in_range("_sdata", "_edata") {
            return Some(".data");
        }
        if in_range("__bss_start", "__bss_stop") {
            return Some(".bss");
        }

        match self.symbols.exact("text_size") {
            Some(text_size) if addr < text_size => Some("low image / boot mapping"),
            _ => None,
        }
    }

    pub fn summarize_line(&self, line: &str) -> Vec<String> {
        extract_rips(line)
            .into_iter()
            .map(|rip| format!("rip={:#x} => {}", rip, self.symbol_for_rip(rip)))
            .collect()
    }

    pub fn annotate_rip(
        &self,
        rip: u64,
        do_disasm: bool,
        context: usize,
        indent: &str,
    ) -> Result<Vec<String>> {
        let mut lines = vec![format!("{}=> {}", indent, self.symbol_for_rip(rip))];
        if do_disasm {
            match disassemble(&self.vmlinux, rip, context)? {
                Some((insns, rip_idx)) => {
                    lines.push(format!("{}Disassembly:", indent));
                    for (idx, (addr, asm)) in insns.iter().enumerate() {
                        let arrow = if idx == rip_idx { ">" } else { " " };
                        let marker = if idx == rip_idx { "  <-- RIP" } else { "" };
                        lines.push(format!(
                            "{}  {} {:#018x}:  {}{}",
                            indent, arrow, addr, asm, marker
                        ));
                    }
                }
                None => lines.push(format!("{}(disassembly unavailable)", indent)),
            }
        }
        Ok(lines)
    }

    pub fn annotate_reader(
        &self,
        mut reader: Box<dyn BufRead>,
        do_disasm: bool,
        context: usize,
        full_log: bool,
    ) -> Result<usize> {
        let mut line = String::new();
        let mut matches = 0usize;
        while reader.read_line(&mut line)? != 0 {
            let trimmed = line.trim_end_matches('\n');
            let rips = extract_rips(trimmed);
            if full_log || !rips.is_empty() {
                println!("{}", trimmed);
            }
            for rip in rips {
                matches += 1;
                for annotation in self.annotate_rip(rip, do_disasm, context, "    ")? {
                    println!("{}", annotation);
                }
            }
            line.clear();
        }
        Ok(matches)
    }
}

fn is_help_request(args: &[String]) -> bool {
    args.iter().any(|arg| arg == "-h" || arg == "--help")
}

fn print_help() {
    println!("Translate guest RIP addresses to symbols and disassembly");
    println!();
    println!("Usage:");
    println!("  dhv rip <rip-hex...> [--no-disasm] [--context N]");
    println!("  dhv rip <test-id> [run] [--no-disasm] [--context N] [--full-log]");
    println!();
    println!("Options:");
    println!("  --no-disasm  show symbols only");
    println!("  --context N  disassembly instructions of context each side (default 8)");
    println!("  --full-log   print all log lines, not just RIP-bearing lines");
    println!("  -h, --help   show this help");
    println!();
    println!("Examples:");
    println!("  dhv rip 0xffffffff81000010");
    println!("  dhv rip bd1259a8");
    println!("  dhv rip bd1259a8 1 --no-disasm");
}

#[derive(Debug)]
pub struct SymbolTable {
    addrs: Vec<u64>,
    names: Vec<String>,
    by_name: HashMap<String, u64>,
}

impl SymbolTable {
    fn load(path: &Path) -> Result<Self> {
        let text = fs::read_to_string(path)
            .with_context(|| format!("reading System.map {}", path.display()))?;
        let mut symbols = Vec::new();

        for line in text.lines() {
            let parts: Vec<_> = line.split_whitespace().collect();
            if parts.len() < 3 {
                continue;
            }
            let Ok(addr) = u64::from_str_radix(parts[0], 16) else {
                continue;
            };
            let name = parts[2];
            if addr == 0 || name.starts_with('$') {
                continue;
            }
            symbols.push((addr, name.to_string()));
        }

        symbols.sort_by_key(|(addr, _)| *addr);
        let mut by_name = HashMap::new();
        for (addr, name) in &symbols {
            by_name.insert(name.clone(), *addr);
        }
        let (addrs, names): (Vec<_>, Vec<_>) = symbols.into_iter().unzip();
        if addrs.is_empty() {
            bail!("no usable symbols found in {}", path.display());
        }
        Ok(Self {
            addrs,
            names,
            by_name,
        })
    }

    fn lookup(&self, rip: u64) -> Option<(&str, u64)> {
        let idx = self.addrs.partition_point(|addr| *addr <= rip);
        if idx == 0 {
            return None;
        }
        let pos = idx - 1;
        Some((&self.names[pos], rip - self.addrs[pos]))
    }

    fn exact(&self, name: &str) -> Option<u64> {
        self.by_name.get(name).copied()
    }
}

fn disassemble(
    vmlinux: &Path,
    rip: u64,
    context: usize,
) -> Result<Option<(Vec<(u64, String)>, usize)>> {
    let byte_window = (context as u64) * 15;
    let start = rip.saturating_sub(byte_window);
    let stop = rip.saturating_add(byte_window);
    let output = Command::new("objdump")
        .args([
            "-d",
            "--no-show-raw-insn",
            &format!("--start-address={:#x}", start),
            &format!("--stop-address={:#x}", stop),
        ])
        .arg(vmlinux)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .with_context(|| format!("running objdump on {}", vmlinux.display()))?;
    if !output.status.success() {
        return Ok(None);
    }

    let text = String::from_utf8_lossy(&output.stdout);
    let mut insns = Vec::new();
    for line in text.lines() {
        let Some((addr, asm)) = parse_objdump_line(line) else {
            continue;
        };
        insns.push((addr, asm.to_string()));
    }
    if insns.is_empty() {
        return Ok(None);
    }

    let rip_idx = insns
        .iter()
        .position(|(addr, _)| *addr == rip)
        .or_else(|| insns.iter().rposition(|(addr, _)| *addr <= rip))
        .unwrap_or(0);
    let start_idx = rip_idx.saturating_sub(context);
    let end_idx = (rip_idx + context + 1).min(insns.len());

    Ok(Some((
        insns[start_idx..end_idx].to_vec(),
        rip_idx - start_idx,
    )))
}

fn parse_objdump_line(line: &str) -> Option<(u64, &str)> {
    let trimmed = line.trim_start();
    let (addr, rest) = trimmed.split_once(':')?;
    let addr = u64::from_str_radix(addr.trim(), 16).ok()?;
    let asm = rest.trim();
    if asm.is_empty() {
        return None;
    }
    Some((addr, asm))
}

pub fn extract_rips(line: &str) -> Vec<u64> {
    let mut out = Vec::new();
    let mut rest = line;

    while let Some(idx) = rest.find("rip=0x") {
        let candidate = &rest[idx + 6..];
        let hex = candidate
            .chars()
            .take_while(|ch| ch.is_ascii_hexdigit())
            .collect::<String>();
        if let Ok(value) = u64::from_str_radix(&hex, 16) {
            out.push(value);
        }
        rest = &candidate[hex.len()..];
    }

    out
}

fn parse_hex_address(value: &str) -> Result<u64> {
    if !is_hex_address(value) {
        bail!("invalid RIP address `{}`", value);
    }
    u64::from_str_radix(&value[2..], 16).with_context(|| format!("parsing RIP `{}`", value))
}

fn is_hex_address(value: &str) -> bool {
    value.starts_with("0x") && value[2..].chars().all(|ch| ch.is_ascii_hexdigit())
}

fn short_hash(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(&bytes[..bytes.len().min(65536)]);
    let digest = hasher.finalize();
    digest[..8]
        .iter()
        .map(|byte| format!("{:02x}", byte))
        .collect::<String>()
}

fn extract_vmlinux(bzimage: &[u8]) -> Result<Vec<u8>> {
    let mut candidates = Vec::new();
    for (magic, compression) in [
        (b"\x1f\x8b".as_slice(), Compression::Gzip),
        #[cfg(not(target_os = "freebsd"))]
        (b"\xfd7zXZ\x00".as_slice(), Compression::Xz),
        #[cfg(not(target_os = "freebsd"))]
        (b"\x5d\x00\x00".as_slice(), Compression::Lzma),
        #[cfg(not(target_os = "freebsd"))]
        (b"\x28\xb5\x2f\xfd".as_slice(), Compression::Zstd),
        #[cfg(not(target_os = "freebsd"))]
        (b"BZh".as_slice(), Compression::Bzip2),
    ] {
        let mut start = 0usize;
        while let Some(idx) = find_bytes(&bzimage[start..], magic) {
            let offset = start + idx;
            if offset > 512 {
                candidates.push((offset, compression));
            }
            start = offset + 1;
        }
    }

    candidates.sort_by(|left, right| right.0.cmp(&left.0));
    candidates.dedup_by_key(|entry| entry.0);
    let mut forward = candidates.clone();
    forward.reverse();
    candidates.extend(forward);

    for (offset, compression) in candidates {
        if let Ok(output) = decompress_candidate(&bzimage[offset..], compression) {
            if output.starts_with(b"\x7fELF") && output.len() > 1024 * 1024 {
                return Ok(output);
            }
        }
    }

    bail!("could not extract vmlinux ELF from bzImage")
}

#[derive(Clone, Copy)]
enum Compression {
    Gzip,
    #[cfg(not(target_os = "freebsd"))]
    Xz,
    #[cfg(not(target_os = "freebsd"))]
    Lzma,
    #[cfg(not(target_os = "freebsd"))]
    Zstd,
    #[cfg(not(target_os = "freebsd"))]
    Bzip2,
}

fn decompress_candidate(bytes: &[u8], compression: Compression) -> Result<Vec<u8>> {
    let mut output = Vec::new();
    match compression {
        Compression::Gzip => {
            GzDecoder::new(Cursor::new(bytes)).read_to_end(&mut output)?;
        }
        #[cfg(not(target_os = "freebsd"))]
        Compression::Xz => {
            XzDecoder::new(Cursor::new(bytes)).read_to_end(&mut output)?;
        }
        #[cfg(not(target_os = "freebsd"))]
        Compression::Lzma => {
            let stream = Stream::new_lzma_decoder(u64::MAX)?;
            XzDecoder::new_stream(Cursor::new(bytes), stream).read_to_end(&mut output)?;
        }
        #[cfg(not(target_os = "freebsd"))]
        Compression::Zstd => {
            ZstdDecoder::new(Cursor::new(bytes))?.read_to_end(&mut output)?;
        }
        #[cfg(not(target_os = "freebsd"))]
        Compression::Bzip2 => {
            BzDecoder::new(Cursor::new(bytes)).read_to_end(&mut output)?;
        }
    }
    Ok(output)
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

fn collect_run_logs(job_dir: &Path) -> Result<Vec<PathBuf>> {
    let mut logs = Vec::new();
    for entry in fs::read_dir(job_dir).with_context(|| format!("reading {}", job_dir.display()))? {
        let entry = entry?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with("run_") && name.ends_with(".log") {
            logs.push(entry.path());
        }
    }
    Ok(logs)
}

#[cfg(test)]
mod tests {
    use super::{extract_rips, is_hex_address, parse_objdump_line};

    #[test]
    fn extracts_multiple_rips() {
        let line = "VMEXIT reason=INOUT rip=0xffffffff81000010 foo rip=0xffffffff81000020";
        let rips = extract_rips(line);
        assert_eq!(rips, vec![0xffffffff81000010, 0xffffffff81000020]);
    }

    #[test]
    fn validates_hex_addresses() {
        assert!(is_hex_address("0xffffffff81000010"));
        assert!(!is_hex_address("ffffffff81000010"));
        assert!(!is_hex_address("0xnothex"));
    }

    #[test]
    fn parses_objdump_output_lines() {
        let parsed = parse_objdump_line("ffffffff81000010:  mov    %rax,%rbx").expect("line");
        assert_eq!(parsed.0, 0xffffffff81000010);
        assert_eq!(parsed.1, "mov    %rax,%rbx");
    }
}
