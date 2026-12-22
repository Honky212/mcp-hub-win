mod client;
mod command;

use std::path::Path;
use std::process::ExitCode;

use clap::Parser;
use command::{
    ApprovalCommand, AuthCommand, Cli, ClientCommand, Command, DaemonCommand, DecisionArg,
    MaintenanceCommand, PolicyCommand, PolicyProfileCommand, PolicyRuleCommand, ScheduleCommand,
    ServerAddArgs, ServerCommand, ServerUpdateArgs, SkillsCommand, StorageCommand,
    WorkspaceCommand,
};
use mcp_hub_core::{
    ApprovalCaller, ApprovalMethod, ApprovalVerdict, EffectDecision, HubError, HubErrorCode,
    ItemKind, OutputBudget, RefreshSchedule, RpcRequest, SearchRequest, SecretStore, ServerConfig,
    ServerTransportUpdate, ServerUpdate, SkillSelection, StoragePolicy, WindowsCredentialStore,
    default_data_root, ensure_daemon_running, send_rpc,
};
use serde_json::{Value, json};

#[tokio::main]
async fn main() -> ExitCode {
    // `run` contains the full command dispatcher. Keep its future out of the
    // Windows main-thread stack; debug builds can otherwise exceed the
    // default 1 MiB stack before even `--version` reaches Clap.
    match Box::pin(run()).await {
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
    let workspace = cli
        .workspace
        .map(|path| cli_absolute_path(&path))
        .or_else(|| {
            std::env::current_dir()
                .ok()
                .map(|path| path.to_string_lossy().into_owned())
        });
    match cli.command {
        Command::Auth { command } => run_auth(command),
        Command::Server { command } => {
            let request = match command {
                ServerCommand::Add(args) => RpcRequest::ServerAdd {
                    config: server_config(args)?,
                },
                ServerCommand::List => RpcRequest::ServerList,
                ServerCommand::Update(args) => RpcRequest::ServerUpdate {
                    update: server_update(args)?,
                },
                ServerCommand::Enable { server_id } => RpcRequest::ServerUpdate {
                    update: ServerUpdate {
                        server_id,
                        enabled: Some(true),
                        timeout_ms: None,
                        transport: None,
                    },
                },
                ServerCommand::Disable { server_id } => RpcRequest::ServerUpdate {
                    update: ServerUpdate {
                        server_id,
                        enabled: Some(false),
                        timeout_ms: None,
                        transport: None,
                    },
                },
                ServerCommand::Remove { server_id } => RpcRequest::ServerRemove { server_id },
                ServerCommand::Refresh { server_id } => RpcRequest::ServerRefresh { server_id },
                ServerCommand::Status { server_id } => RpcRequest::ServerStatus { server_id },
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
        Command::Inspect { reference } => print_value(
            auto_rpc(
                &data_root,
                RpcRequest::ToolInspect {
                    reference,
                    workspace: workspace.clone(),
                },
            )
            .await?,
        ),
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
                workspace,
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
                let decision = effect_decision(decision);
                print_value(
                    auto_rpc(&data_root, RpcRequest::PolicySet { pattern, decision }).await?,
                )
            }
            PolicyCommand::Profile { command } => match command {
                PolicyProfileCommand::List => {
                    print_value(auto_rpc(&data_root, RpcRequest::PolicyProfileList).await?)
                }
                PolicyProfileCommand::Set { name, default } => print_value(
                    auto_rpc(
                        &data_root,
                        RpcRequest::PolicyProfileSet {
                            name,
                            default_decision: effect_decision(default),
                        },
                    )
                    .await?,
                ),
                PolicyProfileCommand::Delete { name } => print_value(
                    auto_rpc(&data_root, RpcRequest::PolicyProfileDelete { name }).await?,
                ),
            },
            PolicyCommand::Rule { command } => match command {
                PolicyRuleCommand::Set {
                    profile,
                    pattern,
                    decision,
                } => print_value(
                    auto_rpc(
                        &data_root,
                        RpcRequest::PolicyRuleSet {
                            profile,
                            pattern,
                            decision: effect_decision(decision),
                        },
                    )
                    .await?,
                ),
                PolicyRuleCommand::Remove { profile, pattern } => print_value(
                    auto_rpc(
                        &data_root,
                        RpcRequest::PolicyRuleRemove { profile, pattern },
                    )
                    .await?,
                ),
            },
        },
        Command::Workspace { command } => match command {
            WorkspaceCommand::Bind { profile, path } => print_value(
                auto_rpc(
                    &data_root,
                    RpcRequest::WorkspaceBind {
                        profile,
                        path: cli_absolute_path(&path),
                    },
                )
                .await?,
            ),
            WorkspaceCommand::Unbind { path } => print_value(
                auto_rpc(
                    &data_root,
                    RpcRequest::WorkspaceUnbind {
                        path: cli_absolute_path(&path),
                    },
                )
                .await?,
            ),
            WorkspaceCommand::List => {
                print_value(auto_rpc(&data_root, RpcRequest::WorkspaceList).await?)
            }
            WorkspaceCommand::Resolve { path } => print_value(
                auto_rpc(
                    &data_root,
                    RpcRequest::WorkspaceResolve {
                        path: cli_absolute_path(&path),
                    },
                )
                .await?,
            ),
        },
        Command::Approval { command } => match command {
            ApprovalCommand::Pending => {
                print_value(auto_rpc(&data_root, RpcRequest::ApprovalQueueList).await?)
            }
            ApprovalCommand::Approve { request_id } => print_value(
                auto_rpc(
                    &data_root,
                    RpcRequest::ApprovalDecide {
                        request_id,
                        verdict: ApprovalVerdict::Approve,
                        approver: ApprovalCaller::Desktop,
                        approval_method: ApprovalMethod::DesktopInteractive,
                    },
                )
                .await?,
            ),
            ApprovalCommand::Deny { request_id } => print_value(
                auto_rpc(
                    &data_root,
                    RpcRequest::ApprovalDecide {
                        request_id,
                        verdict: ApprovalVerdict::Deny,
                        approver: ApprovalCaller::Desktop,
                        approval_method: ApprovalMethod::DesktopInteractive,
                    },
                )
                .await?,
            ),
            ApprovalCommand::List { limit } => {
                print_value(auto_rpc(&data_root, RpcRequest::ApprovalList { limit }).await?)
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
        Command::Schedule { command } => run_schedule(&data_root, command).await,
        Command::Storage { command } => run_storage(&data_root, command).await,
        Command::Maintenance {
            command: MaintenanceCommand::Run,
        } => print_value(auto_rpc(&data_root, RpcRequest::MaintenanceRun).await?),
        Command::Client { command } => match command {
            ClientCommand::Inspect {
                client,
                profile,
                project,
            } => print_value(client::inspect(client, &profile, project.as_deref())?),
            ClientCommand::Configure {
                client,
                profile,
                project,
                apply,
                dry_run,
            } => print_value(client::configure(
                &data_root,
                client,
                &profile,
                project.as_deref(),
                apply,
                dry_run,
            )?),
            ClientCommand::Undo {
                backup_id,
                force,
                dry_run,
            } => print_value(client::undo(&data_root, &backup_id, force, dry_run)?),
        },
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

fn server_update(args: ServerUpdateArgs) -> Result<ServerUpdate, HubError> {
    let has_command = !args.command.is_empty();
    let has_transport =
        args.url.is_some() || args.credential_ref.is_some() || args.stdio || has_command;
    if args.enabled.is_none() && args.timeout_ms.is_none() && !has_transport {
        return Err(HubError::new(
            HubErrorCode::InvalidArguments,
            "server update requires at least one changed setting",
        ));
    }

    let transport = if args.stdio {
        if args.url.is_some() || args.credential_ref.is_some() {
            return Err(HubError::new(
                HubErrorCode::InvalidArguments,
                "--stdio cannot be combined with --url or --credential-ref",
            ));
        }
        let (command, command_args) = args.command.split_first().ok_or_else(|| {
            HubError::new(
                HubErrorCode::InvalidArguments,
                "stdio server update requires a command after --",
            )
        })?;
        Some(ServerTransportUpdate::Stdio {
            command: command.clone(),
            args: command_args.to_vec(),
        })
    } else if let Some(url) = args.url {
        if has_command {
            return Err(HubError::new(
                HubErrorCode::InvalidArguments,
                "stdio command requires --stdio",
            ));
        }
        Some(ServerTransportUpdate::Http {
            url,
            credential_ref: args.credential_ref,
        })
    } else if args.credential_ref.is_some() || has_command {
        return Err(HubError::new(
            HubErrorCode::InvalidArguments,
            "transport changes require --url or --stdio",
        ));
    } else {
        None
    };

    Ok(ServerUpdate {
        server_id: args.server_id,
        enabled: args.enabled,
        timeout_ms: args.timeout_ms,
        transport,
    })
}

async fn run_schedule(data_root: &Path, command: ScheduleCommand) -> Result<(), HubError> {
    match command {
        ScheduleCommand::Get => {
            print_value(auto_rpc(data_root, RpcRequest::RefreshScheduleGet).await?)
        }
        ScheduleCommand::Set {
            enabled,
            interval_ms,
            retry_initial_ms,
            retry_max_ms,
        } => {
            if enabled.is_none()
                && interval_ms.is_none()
                && retry_initial_ms.is_none()
                && retry_max_ms.is_none()
            {
                return Err(HubError::new(
                    HubErrorCode::InvalidArguments,
                    "schedule set requires at least one changed setting",
                ));
            }
            let current = auto_rpc(data_root, RpcRequest::RefreshScheduleGet).await?;
            let mut schedule: RefreshSchedule = serde_json::from_value(current)?;
            if let Some(value) = enabled {
                schedule.enabled = value;
            }
            if let Some(value) = interval_ms {
                schedule.interval_ms = value;
            }
            if let Some(value) = retry_initial_ms {
                schedule.retry_initial_ms = value;
            }
            if let Some(value) = retry_max_ms {
                schedule.retry_max_ms = value;
            }
            print_value(auto_rpc(data_root, RpcRequest::RefreshScheduleSet { schedule }).await?)
        }
    }
}

async fn run_storage(data_root: &Path, command: StorageCommand) -> Result<(), HubError> {
    match command {
        StorageCommand::Get => {
            print_value(auto_rpc(data_root, RpcRequest::StoragePolicyGet).await?)
        }
        StorageCommand::Set {
            cache_max_bytes,
            cache_max_age_ms,
            log_max_bytes,
            log_backups,
        } => {
            if cache_max_bytes.is_none()
                && cache_max_age_ms.is_none()
                && log_max_bytes.is_none()
                && log_backups.is_none()
            {
                return Err(HubError::new(
                    HubErrorCode::InvalidArguments,
                    "storage set requires at least one changed setting",
                ));
            }
            let current = auto_rpc(data_root, RpcRequest::StoragePolicyGet).await?;
            let mut policy: StoragePolicy = serde_json::from_value(current)?;
            if let Some(value) = cache_max_bytes {
                policy.cache_max_bytes = value;
            }
            if let Some(value) = cache_max_age_ms {
                policy.cache_max_age_ms = value;
            }
            if let Some(value) = log_max_bytes {
                policy.log_max_bytes = value;
            }
            if let Some(value) = log_backups {
                policy.log_backups = value;
            }
            print_value(auto_rpc(data_root, RpcRequest::StoragePolicySet { policy }).await?)
        }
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
    approved: bool,
    max_bytes: Option<usize>,
    max_items: Option<usize>,
    workspace: Option<String>,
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
    let mut approval_token = None;
    loop {
        let request = RpcRequest::ToolCall {
            reference: reference.clone(),
            arguments: arguments.clone(),
            approval_token: approval_token.clone(),
            approval_request_id: None,
            budget,
            workspace: workspace.clone(),
            caller: ApprovalCaller::Cli,
        };
        match auto_rpc(data_root, request).await {
            Ok(value) => return print_value(value),
            Err(error) if error.code() == HubErrorCode::ApprovalRequired => {
                let request_id = approval_id(&error)?;
                let (verdict, method) = if approved {
                    (ApprovalVerdict::Approve, ApprovalMethod::CliApprovedFlag)
                } else if std::io::IsTerminal::is_terminal(&std::io::stdin()) {
                    let details = error.details();
                    let profile = details
                        .and_then(|value| value.get("profile"))
                        .and_then(Value::as_str)
                        .unwrap_or("default");
                    let digest = details
                        .and_then(|value| value.get("arguments_digest"))
                        .and_then(Value::as_str)
                        .map(|digest| format!("sha256:{}…", &digest[..digest.len().min(12)]))
                        .unwrap_or_else(|| "unknown arguments digest".into());
                    eprint!(
                        "Allow {} with profile {} and {} to run? [y/N] ",
                        reference, profile, digest
                    );
                    let mut answer = String::new();
                    std::io::stdin()
                        .read_line(&mut answer)
                        .map_err(HubError::from)?;
                    let approve = answer.trim().eq_ignore_ascii_case("y");
                    (
                        if approve {
                            ApprovalVerdict::Approve
                        } else {
                            ApprovalVerdict::Deny
                        },
                        ApprovalMethod::CliInteractive,
                    )
                } else {
                    return Err(error);
                };
                let decision = auto_rpc(
                    data_root,
                    RpcRequest::ApprovalDecide {
                        request_id,
                        verdict,
                        approver: ApprovalCaller::Cli,
                        approval_method: method,
                    },
                )
                .await?;
                if verdict == ApprovalVerdict::Deny {
                    return Err(error);
                }
                approval_token = Some(
                    decision
                        .get("token")
                        .and_then(Value::as_str)
                        .ok_or_else(|| {
                            HubError::new(
                                HubErrorCode::ApprovalInvalid,
                                "daemon did not return an approval token",
                            )
                        })?
                        .to_owned(),
                );
            }
            Err(error) => return Err(error),
        }
    }
}

fn approval_id(error: &HubError) -> Result<String, HubError> {
    error
        .details()
        .and_then(|details| details.get("approval_id"))
        .and_then(Value::as_str)
        .map(ToOwned::to_owned)
        .ok_or_else(|| {
            HubError::new(
                HubErrorCode::ApprovalInvalid,
                "approval_required error did not include an approval_id",
            )
        })
}

fn effect_decision(decision: DecisionArg) -> EffectDecision {
    match decision {
        DecisionArg::Allow => EffectDecision::Allow,
        DecisionArg::Confirm => EffectDecision::Confirm,
        DecisionArg::Deny => EffectDecision::Deny,
    }
}

fn cli_absolute_path(path: &Path) -> String {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|directory| directory.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    };
    absolute.to_string_lossy().into_owned()
}

fn print_value(value: Value) -> Result<(), HubError> {
    println!("{}", serde_json::to_string_pretty(&value)?);
    Ok(())
}

async fn auto_rpc(data_root: &Path, request: RpcRequest) -> Result<Value, HubError> {
    match send_rpc(data_root, request.clone()).await {
        Ok(value) => Ok(value),
        Err(error) if error.code() == HubErrorCode::DaemonUnavailable => {
            ensure_daemon_running(data_root).await?;
            send_rpc(data_root, request).await
        }
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relative_cli_workspace_is_resolved_before_rpc() {
        let path = cli_absolute_path(Path::new("."));
        assert!(Path::new(&path).is_absolute());
    }

    #[test]
    fn desktop_approval_queue_commands_parse() {
        let pending = Cli::try_parse_from(["mcp-hub", "approval", "pending"]).unwrap();
        assert!(matches!(
            pending.command,
            Command::Approval {
                command: ApprovalCommand::Pending
            }
        ));
        let approve =
            Cli::try_parse_from(["mcp-hub", "approval", "approve", "request-123"]).unwrap();
        assert!(matches!(
            approve.command,
            Command::Approval {
                command: ApprovalCommand::Approve { request_id }
            } if request_id == "request-123"
        ));
        assert!(
            Cli::try_parse_from(["mcp-hub", "approval", "deny"]).is_err(),
            "denial must identify an exact pending request"
        );
    }

    #[test]
    fn client_configure_defaults_to_planning_without_apply() {
        let cli = Cli::try_parse_from(["mcp-hub", "client", "configure", "codex"]).unwrap();
        assert!(matches!(
            cli.command,
            Command::Client {
                command: ClientCommand::Configure {
                    apply: false,
                    dry_run: false,
                    ..
                }
            }
        ));
    }

    #[test]
    fn client_configure_rejects_apply_and_explicit_dry_run_together() {
        assert!(
            Cli::try_parse_from([
                "mcp-hub",
                "client",
                "configure",
                "codex",
                "--apply",
                "--dry-run"
            ])
            .is_err()
        );
    }
}
