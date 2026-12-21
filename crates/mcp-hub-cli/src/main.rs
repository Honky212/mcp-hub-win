mod command;

use std::path::Path;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use clap::Parser;
use command::{
    AuthCommand, Cli, Command, DaemonCommand, DecisionArg, PolicyCommand, ServerAddArgs,
    ServerCommand, SkillsCommand,
};
use mcp_hub_core::{
    EffectDecision, HubError, HubErrorCode, ItemKind, OutputBudget, RpcRequest, SearchRequest,
    SecretStore, ServerConfig, SkillSelection, WindowsCredentialStore, default_data_root, send_rpc,
};
use serde_json::{Value, json};

#[tokio::main]
async fn main() -> ExitCode {
    match run().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!(
                "{}",
                serde_json::to_string_pretty(&json!({
                    "error": {
                        "code": error.code(),
                        "message": error.message(),
                        "details": error.details()
                    }
                }))
                .unwrap_or_else(|_| format!("mcp-hub: {error}"))
            );
            ExitCode::FAILURE
        }
    }
}

async fn run() -> Result<(), HubError> {
    let cli = Cli::parse();
    let data_root = cli.data_root.unwrap_or_else(default_data_root);
    match cli.command {
        Command::Auth { command } => run_auth(command),
        Command::Server { command } => {
            let request = match command {
                ServerCommand::Add(args) => RpcRequest::ServerAdd {
                    config: server_config(args)?,
                },
                ServerCommand::List => RpcRequest::ServerList,
                ServerCommand::Remove { server_id } => RpcRequest::ServerRemove { server_id },
                ServerCommand::Refresh { server_id } => RpcRequest::ServerRefresh { server_id },
            };
            print_value(auto_rpc(&data_root, request).await?)
        }
        Command::Search {
            query,
            tools,
            resources,
            skills,
            limit,
        } => {
            let default_all = !tools && !resources && !skills;
            let mut kinds = Vec::new();
            if default_all || tools {
                kinds.push(ItemKind::Tool);
            }
            if default_all || resources {
                kinds.push(ItemKind::Resource);
            }
            if default_all || skills {
                kinds.push(ItemKind::Skill);
            }
            print_value(
                auto_rpc(
                    &data_root,
                    RpcRequest::CatalogSearch(SearchRequest {
                        query,
                        kinds,
                        limit,
                    }),
                )
                .await?,
            )
        }
        Command::Inspect { reference } => {
            print_value(auto_rpc(&data_root, RpcRequest::ToolInspect { reference }).await?)
        }
        Command::Call {
            reference,
            arguments,
            approved,
            max_bytes,
            max_items,
            json: positional,
        } => {
            run_call(
                &data_root,
                reference,
                arguments.or_else(|| positional.first().cloned()),
                approved,
                max_bytes,
                max_items,
            )
            .await
        }
        Command::Read {
            reference,
            max_bytes,
        } => print_value(
            auto_rpc(
                &data_root,
                RpcRequest::ItemRead {
                    reference,
                    max_bytes,
                },
            )
            .await?,
        ),
        Command::Policy { command } => match command {
            PolicyCommand::Set { pattern, decision } => {
                let decision = match decision {
                    DecisionArg::Allow => EffectDecision::Allow,
                    DecisionArg::Confirm => EffectDecision::Confirm,
                    DecisionArg::Deny => EffectDecision::Deny,
                };
                print_value(
                    auto_rpc(&data_root, RpcRequest::PolicySet { pattern, decision }).await?,
                )
            }
        },
        Command::Skills { command } => match command {
            SkillsCommand::Profiles => {
                print_value(auto_rpc(&data_root, RpcRequest::SkillProfileList).await?)
            }
            SkillsCommand::Enable {
                profile,
                skill,
                server,
                pin,
            } => {
                let skill = skill_selection_string(skill, server, pin)?;
                print_value(
                    auto_rpc(
                        &data_root,
                        RpcRequest::SkillProfileEnable { profile, skill },
                    )
                    .await?,
                )
            }
            SkillsCommand::Disable {
                profile,
                skill,
                server,
                pin,
            } => {
                let skill = skill_selection_string(skill, server, pin)?;
                print_value(
                    auto_rpc(
                        &data_root,
                        RpcRequest::SkillProfileDisable { profile, skill },
                    )
                    .await?,
                )
            }
            SkillsCommand::Inspect { skill, server } => {
                let skill = skill_selection_string(skill, server, None)?;
                print_value(auto_rpc(&data_root, RpcRequest::SkillInspect { skill }).await?)
            }
            SkillsCommand::Export {
                profile,
                destination,
            } => print_value(
                auto_rpc(
                    &data_root,
                    RpcRequest::SkillExport {
                        profile,
                        destination: destination.to_string_lossy().into_owned(),
                    },
                )
                .await?,
            ),
        },
        Command::Stats => print_value(auto_rpc(&data_root, RpcRequest::StatsGet).await?),
        Command::Doctor => print_value(auto_rpc(&data_root, RpcRequest::Doctor).await?),
        Command::Daemon {
            command: DaemonCommand::Stop,
        } => print_value(auto_rpc(&data_root, RpcRequest::Shutdown).await?),
    }
}

fn run_auth(command: AuthCommand) -> Result<(), HubError> {
    let store = WindowsCredentialStore::new("mcp-hub");
    match command {
        AuthCommand::Set { reference } => {
            let value = rpassword::prompt_password(format!(
                "Enter credential for {reference} (input hidden): "
            ))
            .map_err(|error| HubError::new(HubErrorCode::InvalidArguments, error.to_string()))?;
            if value.is_empty() {
                return Err(HubError::new(
                    HubErrorCode::InvalidArguments,
                    "credential must not be empty",
                ));
            }
            store.set(&reference, &value)?;
            print_value(json!({"stored": reference}))
        }
        AuthCommand::Delete { reference } => {
            store.delete(&reference)?;
            print_value(json!({"deleted": reference}))
        }
    }
}

fn server_config(args: ServerAddArgs) -> Result<ServerConfig, HubError> {
    if args.stdio {
        if args.url.is_some() || args.credential_ref.is_some() {
            return Err(HubError::new(
                HubErrorCode::InvalidArguments,
                "--stdio cannot be combined with --url or --credential-ref",
            ));
        }
        let (command, command_args) = args.command.split_first().ok_or_else(|| {
            HubError::new(
                HubErrorCode::InvalidArguments,
                "stdio server requires a command after --",
            )
        })?;
        Ok(ServerConfig::Stdio {
            id: args.server_id,
            command: command.clone(),
            args: command_args.to_vec(),
            environment: Default::default(),
            enabled: true,
            timeout_ms: args.timeout_ms,
        })
    } else {
        Ok(ServerConfig::Http {
            id: args.server_id,
            url: args.url.ok_or_else(|| {
                HubError::new(HubErrorCode::InvalidArguments, "HTTP server requires --url")
            })?,
            credential_ref: args.credential_ref,
            enabled: true,
            timeout_ms: args.timeout_ms,
            allow_insecure_localhost: false,
        })
    }
}

fn skill_selection_string(
    skill: String,
    server: Option<String>,
    pin: Option<String>,
) -> Result<String, HubError> {
    let mut selection: SkillSelection = skill.parse()?;
    if let Some(server) = server {
        if selection
            .server
            .as_ref()
            .is_some_and(|existing| existing != &server)
        {
            return Err(HubError::new(
                HubErrorCode::InvalidArguments,
                "skill already specifies a different server",
            ));
        }
        selection.server = Some(server);
    }
    if let Some(pin) = pin {
        if selection.sha256.is_some() {
            return Err(HubError::new(
                HubErrorCode::InvalidArguments,
                "skill already specifies a digest pin",
            ));
        }
        let digest = pin.strip_prefix("sha256:").unwrap_or(&pin);
        let validated: SkillSelection = format!("x@sha256:{digest}").parse()?;
        selection.sha256 = validated.sha256;
    }
    let canonical = selection.to_string();
    canonical.parse::<SkillSelection>()?;
    Ok(canonical)
}

async fn run_call(
    data_root: &Path,
    reference: String,
    arguments: Option<String>,
    mut approved: bool,
    max_bytes: Option<usize>,
    max_items: Option<usize>,
) -> Result<(), HubError> {
    let arguments: Value = match arguments {
        Some(text) => serde_json::from_str(&text)?,
        None => json!({}),
    };
    let budget = if max_bytes.is_some() || max_items.is_some() {
        let default = OutputBudget::default();
        Some(OutputBudget {
            max_bytes: max_bytes.unwrap_or(default.max_bytes),
            max_items: max_items.unwrap_or(default.max_items),
        })
    } else {
        None
    };
    loop {
        let request = RpcRequest::ToolCall {
            reference: reference.clone(),
            arguments: arguments.clone(),
            approved,
            budget,
        };
        match auto_rpc(data_root, request).await {
            Ok(value) => return print_value(value),
            Err(error)
                if error.code() == HubErrorCode::ApprovalRequired
                    && !approved
                    && std::io::IsTerminal::is_terminal(&std::io::stdin()) =>
            {
                eprint!("Allow {} to run with side effects? [y/N] ", reference);
                let mut answer = String::new();
                std::io::stdin()
                    .read_line(&mut answer)
                    .map_err(HubError::from)?;
                if !answer.trim().eq_ignore_ascii_case("y") {
                    return Err(error);
                }
                approved = true;
            }
            Err(error) => return Err(error),
        }
    }
}

fn print_value(value: Value) -> Result<(), HubError> {
    println!("{}", serde_json::to_string_pretty(&value)?);
    Ok(())
}

async fn auto_rpc(data_root: &Path, request: RpcRequest) -> Result<Value, HubError> {
    match send_rpc(data_root, request.clone()).await {
        Ok(value) => Ok(value),
        Err(error) if error.code() == HubErrorCode::DaemonUnavailable => {
            start_daemon(data_root)?;
            wait_ready(data_root).await?;
            send_rpc(data_root, request).await
        }
        Err(error) => Err(error),
    }
}

async fn wait_ready(data_root: &Path) -> Result<(), HubError> {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if send_rpc(data_root, RpcRequest::Ping).await.is_ok() {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(HubError::new(
                HubErrorCode::DaemonTimeout,
                "daemon did not become ready within 10 seconds",
            ));
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

fn start_daemon(data_root: &Path) -> Result<(), HubError> {
    use fs2::FileExt;

    std::fs::create_dir_all(data_root)?;
    let lock_path = data_root.join("daemon.start.lock");
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(lock_path)?;
    lock.lock_exclusive()?;

    let daemon = std::env::var_os("MCP_HUB_DAEMON_BIN")
        .map(std::path::PathBuf::from)
        .or_else(|| {
            std::env::current_exe()
                .ok()
                .and_then(|path| path.parent().map(|parent| parent.join("mcp-hubd.exe")))
        })
        .ok_or_else(|| {
            HubError::new(
                HubErrorCode::DaemonUnavailable,
                "could not locate mcp-hubd.exe",
            )
        })?;
    if !daemon.is_file() {
        return Err(HubError::new(
            HubErrorCode::DaemonUnavailable,
            format!(
                "daemon binary not found at {}; build the workspace or set MCP_HUB_DAEMON_BIN",
                daemon.display()
            ),
        ));
    }
    let mut command = std::process::Command::new(daemon);
    command
        .arg("--data-root")
        .arg(data_root)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command.spawn().map_err(|error| {
        HubError::new(
            HubErrorCode::DaemonUnavailable,
            format!("starting daemon: {error}"),
        )
    })?;
    drop(lock);
    Ok(())
}
