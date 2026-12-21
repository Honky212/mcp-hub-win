use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::error::{HubError, HubErrorCode};

pub const DEFAULT_OUTPUT_BYTES: usize = 16 * 1024;
pub const HARD_OUTPUT_BYTES: usize = 1024 * 1024;
pub const DEFAULT_OUTPUT_ITEMS: usize = 20;
pub const RAW_RESULT_LIMIT_BYTES: usize = 32 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemKind {
    Tool,
    Resource,
    Skill,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ItemRef {
    pub kind: ItemKind,
    pub server_id: String,
    pub name_or_uri: String,
}

impl ItemRef {
    pub fn new(
        kind: ItemKind,
        server_id: impl Into<String>,
        name_or_uri: impl Into<String>,
    ) -> Self {
        Self {
            kind,
            server_id: server_id.into(),
            name_or_uri: name_or_uri.into(),
        }
    }

    pub fn reference(&self) -> String {
        match self.kind {
            ItemKind::Tool => format!("{}/{}", self.server_id, self.name_or_uri),
            ItemKind::Resource => format!("{}/{}", self.server_id, self.name_or_uri),
            ItemKind::Skill => format!("{}/{}", self.server_id, self.name_or_uri),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchRequest {
    pub query: String,
    pub kinds: Vec<ItemKind>,
    pub limit: usize,
}

impl SearchRequest {
    pub fn tools(query: impl Into<String>, limit: usize) -> Self {
        Self {
            query: query.into(),
            kinds: vec![ItemKind::Tool],
            limit,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchHit {
    pub kind: ItemKind,
    #[serde(rename = "ref")]
    pub reference: String,
    pub server_id: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EffectDecision {
    Allow,
    Confirm,
    Deny,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutputBudget {
    pub max_bytes: usize,
    pub max_items: usize,
}

impl Default for OutputBudget {
    fn default() -> Self {
        Self {
            max_bytes: DEFAULT_OUTPUT_BYTES,
            max_items: DEFAULT_OUTPUT_ITEMS,
        }
    }
}

impl OutputBudget {
    pub fn validate(self) -> Result<Self, HubError> {
        if self.max_bytes == 0 || self.max_bytes > HARD_OUTPUT_BYTES {
            return Err(HubError::new(
                HubErrorCode::InvalidArguments,
                format!("max_bytes must be between 1 and {HARD_OUTPUT_BYTES}"),
            ));
        }
        if self.max_items == 0 {
            return Err(HubError::new(
                HubErrorCode::InvalidArguments,
                "max_items must be greater than zero",
            ));
        }
        Ok(self)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResultEnvelope<T> {
    pub preview: T,
    pub truncated: bool,
    pub full_result_path: Option<PathBuf>,
    pub model_visible_bytes: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolRecord {
    pub server_id: String,
    pub name: String,
    pub description: Option<String>,
    pub input_schema: serde_json::Value,
    pub output_schema: Option<serde_json::Value>,
    pub read_only_hint: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResourceRecord {
    pub server_id: String,
    pub uri: String,
    pub name: String,
    pub description: Option<String>,
    pub mime_type: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillRecord {
    pub server_id: String,
    pub name: String,
    pub entry_uri: String,
    pub description: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CatalogSnapshot {
    pub server_id: String,
    pub tools: Vec<ToolRecord>,
    pub resources: Vec<ResourceRecord>,
    pub skills: Vec<SkillRecord>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CatalogLimits {
    pub max_items: usize,
    pub max_bytes: usize,
}

impl Default for CatalogLimits {
    fn default() -> Self {
        Self {
            max_items: 65_536,
            max_bytes: 64 * 1024 * 1024,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "transport", rename_all = "snake_case")]
pub enum ServerConfig {
    Http {
        id: String,
        url: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        credential_ref: Option<String>,
        #[serde(default = "default_true")]
        enabled: bool,
        #[serde(default = "default_timeout")]
        timeout_ms: u64,
        #[serde(default)]
        allow_insecure_localhost: bool,
    },
    Stdio {
        id: String,
        command: String,
        #[serde(default)]
        args: Vec<String>,
        #[serde(default)]
        environment: BTreeMap<String, String>,
        #[serde(default = "default_true")]
        enabled: bool,
        #[serde(default = "default_timeout")]
        timeout_ms: u64,
    },
}

impl ServerConfig {
    pub fn id(&self) -> &str {
        match self {
            Self::Http { id, .. } | Self::Stdio { id, .. } => id,
        }
    }

    pub fn is_enabled(&self) -> bool {
        match self {
            Self::Http { enabled, .. } | Self::Stdio { enabled, .. } => *enabled,
        }
    }

    pub fn timeout_ms(&self) -> u64 {
        match self {
            Self::Http { timeout_ms, .. } | Self::Stdio { timeout_ms, .. } => *timeout_ms,
        }
    }
}

fn default_true() -> bool {
    true
}

fn default_timeout() -> u64 {
    10_000
}
