mod pipe;
mod state;

use std::process::ExitCode;

use clap::Parser;
use mcp_hub_core::{default_data_root, pipe_name};

#[derive(Debug, Parser)]
#[command(name = "mcp-hubd", version)]
struct Args {
    #[arg(long)]
    data_root: Option<std::path::PathBuf>,
    #[arg(long, hide = true)]
    pipe_name: Option<String>,
}

#[tokio::main]
async fn main() -> ExitCode {
    match run().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("mcp-hubd: {error:#}");
            ExitCode::FAILURE
        }
    }
}

async fn run() -> anyhow::Result<()> {
    let args = Args::parse();
    let data_root = args.data_root.unwrap_or_else(default_data_root);
    let pipe = args.pipe_name.unwrap_or_else(|| pipe_name(&data_root));
    let state = state::AppState::open(&data_root)?;
    pipe::serve(&pipe, state).await
}
