#![forbid(unsafe_code)]

use std::process::ExitCode;

use anyhow::Result;
use bitefoundry_runtime::{
    cli::{
        needs_multi_thread_runtime, run_with_adaptive_runtime, JsonErrorEnvelope,
        DEFAULT_MULTI_THREAD_CMDS,
    },
    sanitize_terminal_inline,
};
use bitefoundry_skeleton::{
    demo::DemoStore,
    server::{run_mcp, serve_http},
    tui::run_tui,
};
use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(name = "bitefoundry-skeleton", version)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// List demo items
    List {
        #[arg(long)]
        json: bool,
    },
    /// Get one demo item by id
    Get {
        id: i64,
        #[arg(long)]
        json: bool,
    },
    /// Run hardened loopback HTTP server (REST API and read-only POST /mcp)
    Serve,
    /// Run stdio MCP server
    Mcp {
        #[arg(long)]
        read_only: bool,
    },
    /// Launch single-screen TUI
    Tui,
}

fn main() -> ExitCode {
    let multi = needs_multi_thread_runtime(std::env::args_os(), &[], DEFAULT_MULTI_THREAD_CMDS);
    let cli = Cli::parse();
    let json_err = matches!(
        cli.command,
        Command::List { json: true } | Command::Get { json: true, .. }
    );
    match run_with_adaptive_runtime(multi, move || run(cli)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            if json_err {
                println!(
                    "{}",
                    JsonErrorEnvelope::from_anyhow("command_error", &err).to_json_string()
                );
            } else {
                eprintln!("error: {err:#}");
            }
            ExitCode::FAILURE
        }
    }
}

async fn run(cli: Cli) -> Result<()> {
    let store = DemoStore::in_memory()?;
    match cli.command {
        Command::List { json } => {
            let items = store.list()?;
            if json {
                println!("{}", serde_json::to_string(&items)?);
            } else {
                for i in items {
                    println!(
                        "#{} {} — {}",
                        i.id,
                        sanitize_terminal_inline(&i.title),
                        sanitize_terminal_inline(&i.body)
                    );
                }
            }
        }
        Command::Get { id, json } => {
            let i = store
                .get(id)?
                .ok_or_else(|| anyhow::anyhow!("item {id} not found"))?;
            if json {
                println!("{}", serde_json::to_string(&i)?);
            } else {
                println!(
                    "#{} {}\n{}",
                    i.id,
                    sanitize_terminal_inline(&i.title),
                    sanitize_terminal_inline(&i.body)
                );
            }
        }
        Command::Serve => serve_http(store).await?,
        Command::Mcp { read_only } => run_mcp(store, read_only).await?,
        Command::Tui => run_tui(store)?,
    }
    Ok(())
}
