use anyhow::Result;
use dhv_common::protocol::{ClientMessage, ServerMessage, Stream, read_message, write_message};
use tokio::net::UnixStream;

use crate::cli::DebugArgs;
use crate::config;
use crate::remote::is_on_server;

pub async fn run(args: DebugArgs) -> Result<()> {
    let (cfg, _repo_root) = config::load()?;
    let mut relay_args: Vec<String> = vec!["debug".to_string()];

    if args.stop {
        relay_args.push("--stop".to_string());
    }
    if !args.command.is_empty() {
        relay_args.push("--".to_string());
        relay_args.extend(args.command.iter().cloned());
    }

    if !is_on_server() {
        let relay_refs: Vec<&str> = relay_args.iter().map(String::as_str).collect();
        return crate::remote::relay(&cfg, &relay_refs).await;
    }

    let workspace = cfg.workspace.effective_name();
    let command = if args.command.is_empty() {
        None
    } else {
        Some(args.command.join(" "))
    };
    let mut stream = UnixStream::connect(&cfg.server.socket).await?;
    write_message(
        &mut stream,
        &ClientMessage::Debug {
            workspace,
            command,
            stop: args.stop,
        },
    )
    .await?;

    loop {
        let msg: ServerMessage = read_message(&mut stream).await?;
        match msg {
            ServerMessage::Output { stream: s, data } => match s {
                Stream::Stdout => {
                    print!("{}", data);
                    let _ = std::io::Write::flush(&mut std::io::stdout());
                }
                Stream::Stderr => {
                    eprint!("{}", data);
                    let _ = std::io::Write::flush(&mut std::io::stderr());
                }
            },
            ServerMessage::DebugReady => return Ok(()),
            ServerMessage::DebugCommandDone { exit_code } => {
                std::process::exit(exit_code);
            }
            ServerMessage::DebugStopped => return Ok(()),
            ServerMessage::Error { message } => anyhow::bail!("dhvd error: {}", message),
            other => eprintln!("unexpected message: {:?}", other),
        }
    }
}
