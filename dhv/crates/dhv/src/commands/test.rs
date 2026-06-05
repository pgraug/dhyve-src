use crate::cli::TestArgs;
use crate::config;
use crate::remote::is_on_server;
use anyhow::Result;
use dhv_common::protocol::{ClientMessage, ServerMessage, Stream, read_message, write_message};
use dhv_common::units::{parse_branch_count, parse_seed};
use tokio::net::UnixStream;

pub async fn run(args: TestArgs) -> Result<()> {
    let (cfg, _repo_root) = config::load()?;

    // Validate max_branches early so the user gets an error immediately.
    if let Some(ref mb) = args.max_branches {
        parse_branch_count(mb)?;
    }
    let normalized_seed = args
        .seed
        .as_deref()
        .map(parse_seed)
        .transpose()?
        .map(|seed| seed.to_string());

    if !is_on_server() {
        if args.auto_push {
            crate::commands::push::run(false).await?;
        }

        // Build the remote argument list and relay over SSH.
        let mut relay_args = vec!["test"];
        let runs_str;
        let mb_str;
        let timeout_str;
        let seed_str;
        if let Some(r) = args.runs {
            runs_str = r.to_string();
            relay_args.extend_from_slice(&["--runs", &runs_str]);
        }
        if args.fail_fast_on_divergence {
            relay_args.extend_from_slice(&["--fail-fast-on-divergence"]);
        }
        if let Some(ref mb) = args.max_branches {
            mb_str = mb.clone();
            relay_args.extend_from_slice(&["--max-branches", &mb_str]);
        }
        if let Some(t) = args.timeout {
            timeout_str = t.to_string();
            relay_args.extend_from_slice(&["--timeout", &timeout_str]);
        }
        if let Some(ref seed) = normalized_seed {
            seed_str = seed.clone();
            relay_args.extend_from_slice(&["--seed", &seed_str]);
        }
        if args.verbose {
            relay_args.extend_from_slice(&["--verbose"]);
        }
        // Note: --auto-push is intentionally not relayed; the push already
        // happened above on the local side.
        return crate::remote::relay(&cfg, &relay_args).await;
    }

    // --- On-server path --------------------------------------------------------
    // auto_push is handled off-server only; ignore it here.

    let workspace = cfg.workspace.effective_name();
    let runs = args.runs.unwrap_or(cfg.test.runs);
    let max_branches = args
        .max_branches
        .unwrap_or_else(|| cfg.test.max_branches.clone());
    let timeout = Some(args.timeout.unwrap_or(cfg.test.timeout));
    let seed = Some(normalized_seed.unwrap_or_else(|| "0".to_string()));

    let verbose = args.verbose;

    let mut stream = UnixStream::connect(&cfg.server.socket).await?;
    write_message(
        &mut stream,
        &ClientMessage::Enqueue {
            workspace: workspace.clone(),
            runs: Some(runs),
            max_branches: Some(max_branches),
            timeout,
            seed,
            fail_fast_on_divergence: Some(args.fail_fast_on_divergence),
            verbose: Some(verbose),
        },
    )
    .await?;

    loop {
        let msg: ServerMessage = read_message(&mut stream).await?;
        match msg {
            ServerMessage::Queued { position, test_id } => {
                eprintln!("Queued at position {} (test_id: {})", position, test_id);
            }
            ServerMessage::Position { position } => {
                eprintln!("Queue position: {}", position);
            }
            ServerMessage::Running => {
                eprintln!("Tests running…");
            }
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
            ServerMessage::Done {
                exit_code,
                test_id,
                outcome,
            } => {
                if let Some(outcome) = outcome {
                    eprintln!(
                        "Done (test_id: {}, exit_code: {}, outcome: {:?})",
                        test_id, exit_code, outcome
                    );
                } else {
                    eprintln!("Done (test_id: {}, exit_code: {})", test_id, exit_code);
                }
                std::process::exit(exit_code);
            }
            ServerMessage::Error { message } => {
                anyhow::bail!("dhvd error: {}", message);
            }
            other => {
                eprintln!("unexpected message: {:?}", other);
            }
        }
    }
}
