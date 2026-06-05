use crate::config;
use crate::remote::is_on_server;
use anyhow::Result;
use dhv_common::protocol::{ClientMessage, JobState, ServerMessage, read_message, write_message};
use tokio::net::UnixStream;

pub async fn run() -> Result<()> {
    let (cfg, _) = config::load()?;

    if !is_on_server() {
        return crate::remote::relay(&cfg, &["queue"]).await;
    }

    let mut stream = UnixStream::connect(&cfg.server.socket).await?;
    write_message(&mut stream, &ClientMessage::QueryQueue).await?;

    let msg: ServerMessage = read_message(&mut stream).await?;
    match msg {
        ServerMessage::QueueStatus { jobs } => {
            if jobs.is_empty() {
                println!("Queue is empty.");
            } else {
                println!(
                    "{:<6}  {:<20}  {:<12}  TEST ID",
                    "POS", "WORKSPACE", "STATE"
                );
                for (i, job) in jobs.iter().enumerate() {
                    let state = match job.state {
                        JobState::Running => "running",
                        JobState::Queued => "queued",
                    };
                    println!(
                        "{:<6}  {:<20}  {:<12}  {}",
                        i + 1,
                        job.workspace,
                        state,
                        job.test_id
                    );
                }
            }
        }
        ServerMessage::Error { message } => anyhow::bail!("dhvd error: {}", message),
        other => anyhow::bail!("unexpected response: {:?}", other),
    }
    Ok(())
}
