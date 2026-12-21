use std::io::Write;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::{Context, Result, bail};
use clap::Parser;
use mcp_hub_fixture::{Fixture, HttpAuthMode, spawn_http};
use rmcp::ServiceExt;

#[derive(Debug, Parser)]
#[command(name = "mcp-hub-fixture", version)]
struct Args {
    #[arg(long, default_value = "fixture")]
    server_id: String,
    #[arg(long, default_value_t = 3)]
    tool_count: usize,
    #[arg(long)]
    stall: bool,
    #[arg(long)]
    request_log: Option<PathBuf>,
    #[arg(long)]
    http: bool,
    #[arg(long, default_value = "127.0.0.1:0")]
    bind: SocketAddr,
    #[arg(long, default_value = "MCP_HUB_FIXTURE_BEARER_TOKEN")]
    bearer_token_env: String,
    #[arg(long, value_enum, default_value = "validate")]
    auth_mode: HttpAuthMode,
    #[arg(long)]
    expire_before_tool_call: bool,
    #[arg(long)]
    skill_conflict: bool,
}

#[tokio::main]
async fn main() -> ExitCode {
    match run().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("mcp-hub-fixture: {error:#}");
            ExitCode::FAILURE
        }
    }
}

async fn run() -> Result<()> {
    let args = Args::parse();
    let mut fixture = Fixture::new(args.server_id, args.tool_count)
        .with_stall(args.stall)
        .with_skill_conflict(args.skill_conflict);
    if let Some(path) = args.request_log {
        fixture = fixture.with_request_log(path);
    }

    if args.http {
        let token = std::env::var(&args.bearer_token_env)
            .with_context(|| format!("reading bearer token from {}", args.bearer_token_env))?;
        if token.is_empty() {
            bail!("bearer token environment variable is empty");
        }
        let server = spawn_http(
            fixture,
            &token,
            args.bind,
            args.auth_mode,
            args.expire_before_tool_call,
        )
        .await?;
        println!("MCP_HUB_FIXTURE_HTTP={}", server.endpoint());
        std::io::stdout().flush()?;
        return server.wait().await;
    }

    let service = fixture.serve(rmcp::transport::stdio()).await?;
    service.waiting().await?;
    Ok(())
}
