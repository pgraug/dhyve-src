use crate::config;
use crate::remote::is_on_server;
use anyhow::Result;
use dhv_common::protocol::{ClientMessage, ServerMessage, read_message, write_message};
use tokio::net::UnixStream;

pub async fn run(test_id: Option<String>) -> Result<()> {
    let (cfg, _) = config::load()?;

    if !is_on_server() {
        let mut relay_args = vec!["cancel"];
        let id_str;
        if let Some(ref id) = test_id {
            id_str = id.clone();
            relay_args.push(&id_str);
        }
        return crate::remote::relay(&cfg, &relay_args).await;
    }

    let mut stream = UnixStream::connect(&cfg.server.socket).await?;

    // Leg 1: ask dhvd to identify the target job.
    write_message(&mut stream, &ClientMessage::Cancel { test_id }).await?;

    let msg: ServerMessage = read_message(&mut stream).await?;
    let target_id = match msg {
        ServerMessage::CancelConfirm { test_id: ref tid } => tid.clone(),
        ServerMessage::Error { message } => anyhow::bail!("dhvd error: {}", message),
        other => anyhow::bail!("unexpected response: {:?}", other),
    };

    // Leg 2: confirm — opens a fresh connection because the first
    // connection's handler exits after sending CancelConfirm.
    let mut stream2 = UnixStream::connect(&cfg.server.socket).await?;
    write_message(
        &mut stream2,
        &ClientMessage::CancelConfirmed {
            test_id: target_id.clone(),
        },
    )
    .await?;

    let msg2: ServerMessage = read_message(&mut stream2).await?;
    match msg2 {
        ServerMessage::CancelDone { test_id: ref tid } => {
            println!("Cancelled {}", tid);
        }
        ServerMessage::Error { message } => anyhow::bail!("dhvd error: {}", message),
        other => anyhow::bail!("unexpected response: {:?}", other),
    }
    Ok(())
}
