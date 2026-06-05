use crate::config;
use crate::remote::is_on_server;
use anyhow::Result;
use dhv_common::protocol::{ClientMessage, ServerMessage, read_message, write_message};
use tokio::net::UnixStream;

pub async fn run(yes: bool) -> Result<()> {
    let (cfg, _) = config::load()?;

    if !is_on_server() {
        if yes {
            return crate::remote::relay(&cfg, &["clean", "--yes"]).await;
        }
        return crate::remote::relay(&cfg, &["clean"]).await;
    }

    if !yes {
        // Ask for confirmation locally before hitting the daemon.
        eprint!(
            "This will kill all bhyve processes, destroy all VM devices, tear down tap \
			 interfaces, and unload vmm.ko on the server.  Continue? [y/N] "
        );
        let mut input = String::new();
        std::io::stdin().read_line(&mut input)?;
        if !input.trim().eq_ignore_ascii_case("y") {
            println!("Aborted.");
            return Ok(());
        }
    }

    let mut stream = UnixStream::connect(&cfg.server.socket).await?;
    write_message(&mut stream, &ClientMessage::Clean { confirmed: true }).await?;

    let msg: ServerMessage = read_message(&mut stream).await?;
    match msg {
        ServerMessage::CleanDone => println!("Cleanup sweep complete."),
        ServerMessage::Error { message } => anyhow::bail!("dhvd error: {}", message),
        other => anyhow::bail!("unexpected response: {:?}", other),
    }
    Ok(())
}
