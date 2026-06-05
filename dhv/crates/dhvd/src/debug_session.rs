use anyhow::{Context, Result};
use dhv_common::config::{Config, GuestMode};
use dhv_common::protocol::{ServerMessage, Stream};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command};
use tokio::sync::mpsc;
use tokio::time::{Duration, timeout};

const DEBUG_VM_MEM: &str = "4096M";
const DEBUG_VM_CPUS: &str = "1";
const DEBUG_CMDLINE: &str = concat!(
    "random.trust_cpu=off ",
    "random.trust_bootloader=off ",
    "tsc=reliable ",
    "nokaslr ",
    "lpj=8000000 ",
    "noapictimer",
);
const DEBUG_GUEST_UUID: &str = "9a1983b1-8f4e-5c2a-9c43-8f7e12d4b6a1";
const DEBUG_LOG_MASK: u32 = 0;
const DEBUG_STARTUP_TIMEOUT: Duration = Duration::from_secs(10);
const DEBUG_STDERR_LINE_LIMIT: usize = 64;

pub struct DebugSession {
    workspace: String,
    vm_name: String,
    child: Child,
    agent_stdin: ChildStdin,
    agent_stdout: BufReader<ChildStdout>,
}

impl DebugSession {
    pub async fn start(
        config: &Config,
        workspace: &str,
        build_path: &str,
        workspace_path: &str,
        response_tx: &mpsc::Sender<ServerMessage>,
    ) -> Result<Self> {
        let images_path = format!("{}/build/images", workspace_path);
        let workspace_cfg_path = PathBuf::from(format!("{}/src/.dhv.toml", workspace_path));
        let workspace_cfg = Config::load(&workspace_cfg_path).ok();
        let test_cfg = workspace_cfg
            .as_ref()
            .map(|c| &c.test)
            .unwrap_or(&config.test);
        let mode = &test_cfg.mode;
        let vmlinuz = format!("{}/vmlinuz-dhyve", images_path);
        let initramfs = format!("{}/initramfs-dhyve", images_path);
        let base_image = format!("{}/alpine-base.xfs.img", images_path);
        let test_image_path = format!("{}/test-layer.xfs.img", images_path);
        let has_initramfs = Path::new(&initramfs).exists();
        let has_test_image = *mode == GuestMode::Alpine && Path::new(&test_image_path).exists();
        let bhyve_bin = {
            let workspace_bin = format!("{}/{}", build_path, config.build.binary);
            if Path::new(&workspace_bin).exists() {
                workspace_bin
            } else {
                config.build.binary.clone()
            }
        };
        let mut bhyve_args: Vec<String> = vec![
            "-A".into(),
            "-H".into(),
            "-c".into(),
            DEBUG_VM_CPUS.into(),
            "-m".into(),
            DEBUG_VM_MEM.into(),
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
            GuestMode::Bare => {}
        }

        let cmdline_base = test_cfg.cmdline.as_deref().unwrap_or(DEBUG_CMDLINE);
        let cmdline = format!("{} dhyve.debug_agent=1", sanitize_cmdline(cmdline_base));
        let vm_name = format!("dhv-debug-{}", workspace);

        bhyve_args.extend([
            "-s".into(),
            "31,lpc".into(),
            "-l".into(),
            "com1,stdio".into(),
            "-o".into(),
            format!("dhyve.log_mask={}", DEBUG_LOG_MASK),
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
            format!("uuid={}", DEBUG_GUEST_UUID),
            vm_name.clone(),
        ]);

        let _ = Command::new("bhyvectl")
            .args(["--destroy", &format!("--vm={}", vm_name)])
            .output()
            .await;

        let _ = response_tx
            .send(ServerMessage::Output {
                stream: Stream::Stdout,
                data: format!("debug: launching {} {}\n", bhyve_bin, bhyve_args.join(" ")),
            })
            .await;
        let mut child = Command::new(&bhyve_bin)
            .args(&bhyve_args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .env_clear()
            .env("LD_LIBRARY_PATH", build_path)
            .env(
                "PATH",
                format!("{}:/usr/local/bin:/usr/bin:/bin", build_path),
            )
            .spawn()
            .with_context(|| format!("spawning {}", bhyve_bin))?;

        let agent_stdin = child
            .stdin
            .take()
            .ok_or_else(|| anyhow::anyhow!("failed to capture bhyve stdin"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| anyhow::anyhow!("failed to capture bhyve stdout"))?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| anyhow::anyhow!("failed to capture bhyve stderr"))?;
        let mut agent_stdout = BufReader::new(stdout);
        let stderr_task = tokio::spawn(read_debug_stderr(stderr));
        let ready_result = timeout(DEBUG_STARTUP_TIMEOUT, async {
            loop {
                let mut line = String::new();
                agent_stdout
                    .read_line(&mut line)
                    .await
                    .context("waiting for debug agent ready")?;
                if line.is_empty() {
                    return Err(anyhow::anyhow!("debug agent exited before READY"));
                }
                if normalize_line(&line) == "READY" {
                    break;
                }
                let _ = response_tx
                    .send(ServerMessage::Output {
                        stream: Stream::Stdout,
                        data: line,
                    })
                    .await;
            }
            Ok::<(), anyhow::Error>(())
        })
        .await;

        match ready_result {
            Ok(Ok(())) => {}
            Ok(Err(e)) => {
                terminate_child(&mut child, &vm_name).await;
                let stderr = join_debug_stderr(stderr_task).await;
                return Err(format_startup_error(e, &stderr));
            }
            Err(_) => {
                terminate_child(&mut child, &vm_name).await;
                let stderr = join_debug_stderr(stderr_task).await;
                return Err(format_startup_timeout(&stderr));
            }
        }

        Ok(Self {
            workspace: workspace.to_string(),
            vm_name,
            child,
            agent_stdin,
            agent_stdout,
        })
    }

    pub fn workspace(&self) -> &str {
        &self.workspace
    }

    pub async fn is_alive(&mut self) -> Result<bool> {
        Ok(self.child.try_wait()?.is_none())
    }

    pub async fn run_command(&mut self, command: &str) -> Result<(i32, String)> {
        let request = format!("RUN {}\n", command.len());
        self.agent_stdin.write_all(request.as_bytes()).await?;
        self.agent_stdin.write_all(command.as_bytes()).await?;
        self.agent_stdin.flush().await?;

        let mut header = String::new();
        self.agent_stdout.read_line(&mut header).await?;
        let mut exit_code = 1;
        let mut output_len = 0usize;
        if sscanf_result(&header, &mut exit_code, &mut output_len).is_err() {
            return Err(anyhow::anyhow!(
                "unexpected debug agent response: {:?}",
                header
            ));
        }

        let mut output = vec![0u8; output_len];
        if output_len > 0 {
            self.agent_stdout.read_exact(&mut output).await?;
        }

        Ok((exit_code, String::from_utf8_lossy(&output).into_owned()))
    }

    pub async fn stop(&mut self) -> Result<()> {
        let _ = self.agent_stdin.write_all(b"STOP\n").await;
        let _ = self.agent_stdin.flush().await;
        terminate_child(&mut self.child, &self.vm_name).await;
        Ok(())
    }
}

async fn read_debug_stderr(stderr: ChildStderr) -> Vec<String> {
    let mut lines = BufReader::new(stderr).lines();
    let mut collected = Vec::new();

    while let Ok(Some(line)) = lines.next_line().await {
        if collected.len() == DEBUG_STDERR_LINE_LIMIT {
            collected.remove(0);
        }
        collected.push(line);
    }

    collected
}

async fn join_debug_stderr(stderr_task: tokio::task::JoinHandle<Vec<String>>) -> Vec<String> {
    match stderr_task.await {
        Ok(lines) => lines,
        Err(_) => Vec::new(),
    }
}

async fn terminate_child(child: &mut Child, vm_name: &str) {
    let _ = child.kill().await;
    let _ = child.wait().await;
    destroy_vm(vm_name).await;
}

async fn destroy_vm(vm_name: &str) {
    let _ = Command::new("bhyvectl")
        .args(["--destroy", &format!("--vm={}", vm_name)])
        .output()
        .await;
}

fn format_startup_error(error: anyhow::Error, stderr: &[String]) -> anyhow::Error {
    if stderr.is_empty() {
        error
    } else {
        anyhow::anyhow!("{}\nbhyve stderr:\n{}", error, stderr.join("\n"))
    }
}

fn format_startup_timeout(stderr: &[String]) -> anyhow::Error {
    if stderr.is_empty() {
        anyhow::anyhow!("timed out waiting for debug agent READY")
    } else {
        anyhow::anyhow!(
            "timed out waiting for debug agent READY\nbhyve stderr:\n{}",
            stderr.join("\n")
        )
    }
}

fn sanitize_cmdline(cmdline: &str) -> String {
    cmdline
        .split_whitespace()
        .filter(|arg| {
            !arg.starts_with("console=")
                && !arg.starts_with("earlyprintk=")
                && *arg != "earlyprintk"
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn normalize_line(line: &str) -> &str {
    line.trim_end_matches(['\r', '\n'])
}

fn sscanf_result(header: &str, exit_code: &mut i32, output_len: &mut usize) -> Result<()> {
    let parts: Vec<&str> = normalize_line(header).split_whitespace().collect();
    if parts.len() != 3 || parts[0] != "RESULT" {
        anyhow::bail!("invalid result header");
    }
    *exit_code = parts[1].parse()?;
    *output_len = parts[2].parse()?;
    Ok(())
}
