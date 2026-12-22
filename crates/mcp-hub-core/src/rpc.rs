use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::approval::{ApprovalCaller, ApprovalMethod, ApprovalVerdict};
use crate::config::{RefreshSchedule, StoragePolicy};
use crate::error::HubError;
use crate::model::{
    EffectDecision, ItemKind, OutputBudget, SearchRequest, ServerConfig, ServerUpdate,
};

pub const RPC_MAX_MESSAGE_BYTES: usize = 8 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RpcRequestEnvelope {
    pub version: u32,
    pub id: String,
    #[serde(flatten)]
    pub request: RpcRequest,
}

impl RpcRequestEnvelope {
    pub fn new(id: impl Into<String>, request: RpcRequest) -> Self {
        Self {
            version: crate::PROTOCOL_VERSION,
            id: id.into(),
            request,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "method", rename_all = "snake_case")]
pub enum RpcRequest {
    Ping,
    Shutdown,
    ServerAdd {
        config: ServerConfig,
    },
    ServerList,
    ServerUpdate {
        update: ServerUpdate,
    },
    ServerRemove {
        server_id: String,
    },
    ServerRefresh {
        server_id: String,
    },
    ServerStatus {
        #[serde(default)]
        server_id: Option<String>,
    },
    RefreshScheduleGet,
    RefreshScheduleSet {
        schedule: RefreshSchedule,
    },
    StoragePolicyGet,
    StoragePolicySet {
        policy: StoragePolicy,
    },
    MaintenanceRun,
    CatalogSearch(SearchRequest),
    ToolInspect {
        reference: String,
        #[serde(default)]
        workspace: Option<String>,
    },
    ToolCall {
        reference: String,
        arguments: Value,
        #[serde(default)]
        approval_token: Option<String>,
        #[serde(default)]
        approval_request_id: Option<String>,
        #[serde(default)]
        budget: Option<OutputBudget>,
        #[serde(default)]
        workspace: Option<String>,
        caller: ApprovalCaller,
    },
    ItemRead {
        reference: String,
        max_bytes: usize,
    },
    PolicySet {
        pattern: String,
        decision: crate::model::EffectDecision,
    },
    PolicyProfileList,
    PolicyProfileSet {
        name: String,
        default_decision: EffectDecision,
    },
    PolicyProfileDelete {
        name: String,
    },
    PolicyRuleSet {
        profile: String,
        pattern: String,
        decision: EffectDecision,
    },
    PolicyRuleRemove {
        profile: String,
        pattern: String,
    },
    WorkspaceBind {
        profile: String,
        path: String,
    },
    WorkspaceUnbind {
        path: String,
    },
    WorkspaceList,
    WorkspaceResolve {
        path: String,
    },
    ApprovalDecide {
        request_id: String,
        verdict: ApprovalVerdict,
        approver: ApprovalCaller,
        approval_method: ApprovalMethod,
    },
    ApprovalQueueList,
    ApprovalList {
        limit: usize,
    },
    SkillProfileEnable {
        profile: String,
        skill: String,
    },
    SkillProfileDisable {
        profile: String,
        skill: String,
    },
    SkillInspect {
        skill: String,
    },
    SkillProfileList,
    SkillExport {
        profile: String,
        destination: String,
    },
    StatsGet,
    Doctor,
}

impl RpcRequest {
    pub fn method_name(&self) -> &'static str {
        match self {
            Self::Ping => "ping",
            Self::Shutdown => "shutdown",
            Self::ServerAdd { .. } => "server_add",
            Self::ServerList => "server_list",
            Self::ServerUpdate { .. } => "server_update",
            Self::ServerRemove { .. } => "server_remove",
            Self::ServerRefresh { .. } => "server_refresh",
            Self::ServerStatus { .. } => "server_status",
            Self::RefreshScheduleGet => "refresh_schedule_get",
            Self::RefreshScheduleSet { .. } => "refresh_schedule_set",
            Self::StoragePolicyGet => "storage_policy_get",
            Self::StoragePolicySet { .. } => "storage_policy_set",
            Self::MaintenanceRun => "maintenance_run",
            Self::CatalogSearch(_) => "catalog_search",
            Self::ToolInspect { .. } => "tool_inspect",
            Self::ToolCall { .. } => "tool_call",
            Self::ItemRead { .. } => "item_read",
            Self::PolicySet { .. } => "policy_set",
            Self::PolicyProfileList => "policy_profile_list",
            Self::PolicyProfileSet { .. } => "policy_profile_set",
            Self::PolicyProfileDelete { .. } => "policy_profile_delete",
            Self::PolicyRuleSet { .. } => "policy_rule_set",
            Self::PolicyRuleRemove { .. } => "policy_rule_remove",
            Self::WorkspaceBind { .. } => "workspace_bind",
            Self::WorkspaceUnbind { .. } => "workspace_unbind",
            Self::WorkspaceList => "workspace_list",
            Self::WorkspaceResolve { .. } => "workspace_resolve",
            Self::ApprovalDecide { .. } => "approval_decide",
            Self::ApprovalQueueList => "approval_queue_list",
            Self::ApprovalList { .. } => "approval_list",
            Self::SkillProfileEnable { .. } => "skill_profile_enable",
            Self::SkillProfileDisable { .. } => "skill_profile_disable",
            Self::SkillInspect { .. } => "skill_inspect",
            Self::SkillProfileList => "skill_profile_list",
            Self::SkillExport { .. } => "skill_export",
            Self::StatsGet => "stats_get",
            Self::Doctor => "doctor",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RpcReply {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<HubError>,
}

impl RpcReply {
    pub fn ok(result: impl Into<Value>) -> Self {
        Self {
            result: Some(result.into()),
            error: None,
        }
    }

    pub fn err(error: HubError) -> Self {
        Self {
            result: None,
            error: Some(error),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RpcResponseEnvelope {
    pub version: u32,
    pub id: String,
    #[serde(flatten)]
    pub reply: RpcReply,
}

impl RpcResponseEnvelope {
    pub fn new(id: impl Into<String>, reply: RpcReply) -> Self {
        Self {
            version: crate::PROTOCOL_VERSION,
            id: id.into(),
            reply,
        }
    }
}

pub fn search_kinds(kinds: &[ItemKind]) -> Value {
    Value::Array(
        kinds
            .iter()
            .map(|kind| Value::String(format!("{kind:?}").to_ascii_lowercase()))
            .collect(),
    )
}
