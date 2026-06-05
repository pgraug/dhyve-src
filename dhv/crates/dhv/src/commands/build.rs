use anyhow::Result;
use dhv_common::protocol::{ClientMessage, ServerMessage, Stream, read_message, write_message};
use tokio::net::UnixStream;

use crate::config;
use crate::remote::is_on_server;

pub async fn run() -> Result<()> {
    let (cfg, _repo_root) = config::load()?;

    if !is_on_server() {
        return crate::remote::relay(&cfg, &["build"]).await;
    }

    let workspace = cfg.workspace.effective_name();
    let mut stream = UnixStream::connect(&cfg.server.socket).await?;
    write_message(&mut stream, &ClientMessage::Build { workspace }).await?;

    loop {
        let msg: ServerMessage = read_message(&mut stream).await?;
        match msg {
            ServerMessage::Output { stream: s, data } => match s {
                Stream::Stdout => print!("{}", data),
                Stream::Stderr => eprint!("{}", data),
            },
            ServerMessage::BuildDone => return Ok(()),
            ServerMessage::Error { message } => anyhow::bail!("dhvd error: {}", message),
            other => eprintln!("unexpected message: {:?}", other),
        }
    }
}
