use crate::config;
use crate::remote::is_on_server;
use anyhow::Result;
use dhv_common::protocol::{ClientMessage, ServerMessage, read_message, write_message};
use tokio::net::UnixStream;

pub async fn run() -> Result<()> {
    let (cfg, _) = config::load()?;

    if !is_on_server() {
        return crate::remote::relay(&cfg, &["status"]).await;
    }

    let mut stream = UnixStream::connect(&cfg.server.socket).await?;
    write_message(&mut stream, &ClientMessage::Status).await?;

    let msg: ServerMessage = read_message(&mut stream).await?;
    match msg {
        ServerMessage::StatusReport(info) => {
            println!("=== bhyve processes ===");
            if info.bhyve_procs.is_empty() {
                println!("  (none)");
            } else {
                for p in &info.bhyve_procs {
                    println!("  {}", p);
                }
            }
            println!("=== /dev/vmm devices ===");
            if info.vmm_devices.is_empty() {
                println!("  (none)");
            } else {
                for d in &info.vmm_devices {
                    println!("  {}", d);
                }
            }
            println!("=== tap interfaces ===");
            if info.tap_interfaces.is_empty() {
                println!("  (none)");
            } else {
                for t in &info.tap_interfaces {
                    println!("  {}", t);
                }
            }
            println!("=== loaded vmm.ko ===");
            match &info.loaded_module {
                None => println!("  (not loaded)"),
                Some(m) => {
                    println!("  path:      {}", m.path);
                    println!("  sha256:    {}", m.sha256);
                    if let Some(ws) = &m.workspace {
                        println!("  workspace: {}", ws);
                    }
                }
            }
        }
        ServerMessage::Error { message } => anyhow::bail!("dhvd error: {}", message),
        other => anyhow::bail!("unexpected response: {:?}", other),
    }
    Ok(())
}
