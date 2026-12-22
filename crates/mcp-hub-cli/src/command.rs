use std::path::PathBuf;

use clap::{Args, Parser, Subcommand, ValueEnum};

#[derive(Debug, Parser)]
#[command(name = "mcp-hub", version)]
pub struct Cli {
    #[arg(long, global = true)]
    pub data_root: Option<PathBuf>,
    #[arg(long, global = true)]
    pub workspace: Option<PathBuf>,
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    Server {
        #[command(subcommand)]
        command: ServerCommand,
    },
    Search {
        query: String,
        #[arg(long)]
        tools: bool,
        #[arg(long)]
        resources: bool,
        #[arg(long)]
        skills: bool,
        #[arg(long, default_value_t = 20)]
        limit: usize,
    },
    Inspect {
        reference: String,
    },
    Call {
        reference: String,
        #[arg(long)]
        arguments: Option<String>,
        #[arg(long)]
        approved: bool,
        #[arg(long)]
        max_bytes: Option<usize>,
        #[arg(long)]
        max_items: Option<usize>,
        #[arg(last = true)]
        json: Vec<String>,
    },
    Read {
        reference: String,
        #[arg(long, default_value_t = 65_536)]
        max_bytes: usize,
    },
    Policy {
        #[command(subcommand)]
        command: PolicyCommand,
    },
    Workspace {
        #[command(subcommand)]
        command: WorkspaceCommand,
    },
    Approval {
        #[command(subcommand)]
        command: ApprovalCommand,
    },
    Skills {
        #[command(subcommand)]
        command: SkillsCommand,
    },
    Stats,
    Doctor,
    Daemon {
        #[command(subcommand)]
        command: DaemonCommand,
    },
    Schedule {
        #[command(subcommand)]
        command: ScheduleCommand,
    },
    Storage {
        #[command(subcommand)]
        command: StorageCommand,
    },
    Maintenance {
        #[command(subcommand)]
        command: MaintenanceCommand,
    },
    Auth {
        #[command(subcommand)]
        command: AuthCommand,
    },
    Client {
        #[command(subcommand)]
        command: ClientCommand,
    },
}

#[derive(Debug, Subcommand)]
pub enum ServerCommand {
    Add(ServerAddArgs),
    List,
    Update(ServerUpdateArgs),
    Enable { server_id: String },
    Disable { server_id: String },
    Remove { server_id: String },
    Refresh { server_id: String },
    Status { server_id: Option<String> },
}

#[derive(Debug, Args)]
pub struct ServerAddArgs {
    pub server_id: String,
    #[arg(long)]
    pub url: Option<String>,
    #[arg(long)]
    pub credential_ref: Option<String>,
    #[arg(long)]
    pub stdio: bool,
    #[arg(long, default_value_t = 10_000)]
    pub timeout_ms: u64,
    #[arg(last = true, required_unless_present = "url")]
    pub command: Vec<String>,
}

#[derive(Debug, Args)]
pub struct ServerUpdateArgs {
    pub server_id: String,
    #[arg(long, allow_hyphen_values = true)]
    pub enabled: Option<bool>,
    #[arg(long)]
    pub timeout_ms: Option<u64>,
    #[arg(long)]
    pub url: Option<String>,
    #[arg(long)]
    pub credential_ref: Option<String>,
    #[arg(long)]
    pub stdio: bool,
    #[arg(last = true)]
    pub command: Vec<String>,
}

#[derive(Debug, Subcommand)]
pub enum PolicyCommand {
    Set {
        pattern: String,
        #[arg(value_enum)]
        decision: DecisionArg,
    },
    Profile {
        #[command(subcommand)]
        command: PolicyProfileCommand,
    },
    Rule {
        #[command(subcommand)]
        command: PolicyRuleCommand,
    },
}

#[derive(Debug, Subcommand)]
pub enum PolicyProfileCommand {
    List,
    Set {
        name: String,
        #[arg(long, value_enum)]
        default: DecisionArg,
    },
    Delete {
        name: String,
    },
}

#[derive(Debug, Subcommand)]
pub enum PolicyRuleCommand {
    Set {
        profile: String,
        pattern: String,
        #[arg(value_enum)]
        decision: DecisionArg,
    },
    Remove {
        profile: String,
        pattern: String,
    },
}

#[derive(Debug, Subcommand)]
pub enum WorkspaceCommand {
    Bind {
        profile: String,
        #[arg(long)]
        path: PathBuf,
    },
    Unbind {
        #[arg(long)]
        path: PathBuf,
    },
    List,
    Resolve {
        #[arg(long)]
        path: PathBuf,
    },
}

#[derive(Debug, Subcommand)]
pub enum ApprovalCommand {
    Pending,
    Approve {
        request_id: String,
    },
    Deny {
        request_id: String,
    },
    List {
        #[arg(long, default_value_t = 50)]
        limit: usize,
    },
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum DecisionArg {
    Allow,
    Confirm,
    Deny,
}

#[derive(Debug, Subcommand)]
pub enum SkillsCommand {
    Profiles,
    Enable {
        profile: String,
        skill: String,
        #[arg(long)]
        server: Option<String>,
        #[arg(long)]
        pin: Option<String>,
    },
    Disable {
        profile: String,
        skill: String,
        #[arg(long)]
        server: Option<String>,
        #[arg(long)]
        pin: Option<String>,
    },
    Inspect {
        skill: String,
        #[arg(long)]
        server: Option<String>,
    },
    Export {
        #[arg(long)]
        profile: String,
        #[arg(long)]
        destination: PathBuf,
    },
}

#[derive(Debug, Subcommand)]
pub enum DaemonCommand {
    Stop,
}

#[derive(Debug, Subcommand)]
pub enum ScheduleCommand {
    Get,
    Set {
        #[arg(long, allow_hyphen_values = true)]
        enabled: Option<bool>,
        #[arg(long)]
        interval_ms: Option<u64>,
        #[arg(long)]
        retry_initial_ms: Option<u64>,
        #[arg(long)]
        retry_max_ms: Option<u64>,
    },
}

#[derive(Debug, Subcommand)]
pub enum StorageCommand {
    Get,
    Set {
        #[arg(long)]
        cache_max_bytes: Option<u64>,
        #[arg(long)]
        cache_max_age_ms: Option<u64>,
        #[arg(long)]
        log_max_bytes: Option<u64>,
        #[arg(long)]
        log_backups: Option<usize>,
    },
}

#[derive(Debug, Subcommand)]
pub enum MaintenanceCommand {
    Run,
}

#[derive(Debug, Subcommand)]
pub enum AuthCommand {
    Set { reference: String },
    Delete { reference: String },
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum ClientKind {
    Codex,
    DeepseekHarness,
}

#[derive(Debug, Subcommand)]
pub enum ClientCommand {
    Inspect {
        #[arg(value_enum)]
        client: ClientKind,
        #[arg(long, default_value = "web")]
        profile: String,
        #[arg(long)]
        project: Option<PathBuf>,
    },
    Configure {
        #[arg(value_enum)]
        client: ClientKind,
        #[arg(long, default_value = "web")]
        profile: String,
        #[arg(long)]
        project: Option<PathBuf>,
        #[arg(long, conflicts_with = "dry_run")]
        apply: bool,
        #[arg(long, conflicts_with = "apply")]
        dry_run: bool,
    },
    Undo {
        backup_id: String,
        #[arg(long)]
        force: bool,
        #[arg(long)]
        dry_run: bool,
    },
}
