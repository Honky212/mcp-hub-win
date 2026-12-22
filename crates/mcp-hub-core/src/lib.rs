pub mod approval;
pub mod catalog;
mod catalog_requests;
pub mod config;
pub mod error;
pub mod ipc;
pub mod maintenance;
pub mod model;
pub mod output;
pub mod policy;
pub mod policy_profile;
mod raw_http;
mod raw_stdio;
pub mod rpc;
pub mod secrets;
pub mod server;
mod skill_manifest;
pub mod skills;
pub mod workspace;

pub const PROTOCOL_VERSION: u32 = 4;

pub use approval::{
    ApprovalAuditEntry, ApprovalCaller, ApprovalDecisionResult, ApprovalGrant, ApprovalMethod,
    ApprovalOperation, ApprovalQueueItem, ApprovalStatus, ApprovalTicket, ApprovalVerdict,
    DEFAULT_APPROVAL_TTL_MS, approval_arguments_digest, approval_token_digest,
    generate_approval_token,
};
pub use catalog::{CatalogStore, ServerRefreshStatus};
pub use config::{Config, ConfigStore, RefreshSchedule, StoragePolicy};
pub use error::{HubError, HubErrorCode, HubResult};
pub use ipc::{
    default_data_root, ensure_daemon_running, ensure_daemon_running_with_binary, pipe_name,
    send_rpc,
};
pub use model::*;
pub use output::{InvocationService, ToolInvocation, bound_json};
pub use policy::{PolicyEngine, Rule, validate_policy_pattern};
pub use policy_profile::{
    DEFAULT_PROFILE, PolicyProfile, PolicyRule, WorkspaceBinding, normalize_profile_name,
};
pub use rpc::{
    RPC_MAX_MESSAGE_BYTES, RpcReply, RpcRequest, RpcRequestEnvelope, RpcResponseEnvelope,
};
pub use secrets::{MemorySecretStore, Redactor, SecretStore, WindowsCredentialStore};
pub use server::{ConnectedServer, ServerSupervisor};
pub use skills::{
    SkillExportFile, SkillExportItem, SkillExporter, SkillProfile, SkillProfileStore,
};
pub use workspace::{normalize_workspace_path, resolve_workspace_profile, workspace_key};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protocol_version_covers_desktop_approval_rpc_methods() {
        assert_eq!(PROTOCOL_VERSION, 4);
    }
}
