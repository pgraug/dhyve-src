mod cli;
mod commands;
mod config;
mod push;
mod remote;

use anyhow::Result;
use clap::Parser;
use cli::{Cli, Command};
use dhv_common::log_analysis::is_test_id;

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "dhv=info".into()),
        )
        .with_writer(std::io::stderr)
        .init();

    let raw_args: Vec<String> = std::env::args().collect();

    if matches!(
        raw_args.get(1).map(|arg| arg.as_str()),
        Some("version") | Some("-v")
    ) {
        let daemon = raw_args.iter().any(|arg| arg == "--daemon");
        return commands::version::run(daemon).await;
    }

    if raw_args.get(1).map(|arg| arg.as_str()) == Some("rip") {
        let rest = raw_args.into_iter().skip(2).collect();
        if std::env::var_os("DHV_CONFIG_JSON").is_some() && is_on_server_for_rip() {
            return commands::rip::run_remote(rest).await;
        }
        return commands::rip::run(rest).await;
    }

    if let Some(first) = raw_args.get(1)
        && is_test_id(first)
        && !is_builtin_command(first)
    {
        let test_id = first.clone();
        let rest = raw_args.into_iter().skip(2).collect();
        return commands::analysis::run(test_id, rest).await;
    }

    if matches!(raw_args.get(1).map(|arg| arg.as_str()), Some("help"))
        && raw_args.get(2).map(|arg| is_test_id(arg)).unwrap_or(false)
    {
        let test_id = raw_args[2].clone();
        let mut rest: Vec<String> = raw_args.into_iter().skip(3).collect();
        rest.push("--help".to_string());
        return commands::analysis::run(test_id, rest).await;
    }

    let cli = Cli::parse();

    match cli.command {
        Command::Push { check_only } => commands::push::run(check_only).await,
        Command::Test(args) => commands::test::run(args).await,
        Command::Queue => commands::queue::run().await,
        Command::Cancel { test_id } => commands::cancel::run(test_id).await,
        Command::Status => commands::status::run().await,
        Command::Build => commands::build::run().await,
        Command::Debug(args) => commands::debug::run(args).await,
        Command::Director(args) => commands::director::run(args).await,
        Command::Rip { args } => commands::rip::run(args).await,
        Command::Clean { yes } => commands::clean::run(yes).await,
        Command::Version(args) => commands::version::run(args.daemon).await,
    }
}

fn is_on_server_for_rip() -> bool {
    std::env::var("DHV_SERVER").is_ok() || std::env::consts::OS == "freebsd"
}

fn is_builtin_command(value: &str) -> bool {
    matches!(
        value,
        "push"
            | "test"
            | "queue"
            | "cancel"
            | "status"
            | "build"
            | "debug"
            | "director"
            | "rip"
            | "clean"
            | "help"
            | "-h"
            | "--help"
            | "-v"
            | "version"
            | "-V"
            | "--version"
    )
}
