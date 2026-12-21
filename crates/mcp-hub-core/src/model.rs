use std::collections::BTreeMap;
use std::fmt;
use std::path::PathBuf;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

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

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct SkillSelection {
    pub server: Option<String>,
    pub name: String,
    pub sha256: Option<String>,
}

impl SkillSelection {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            server: None,
            name: name.into(),
            sha256: None,
        }
    }

    pub fn qualified(server: impl Into<String>, name: impl Into<String>) -> Self {
        Self {
            server: Some(server.into()),
            name: name.into(),
            sha256: None,
        }
    }

    pub fn with_pin(mut self, sha256: impl Into<String>) -> Self {
        let sha256 = sha256.into();
        self.sha256 = Some(sha256.strip_prefix("sha256:").unwrap_or(&sha256).to_owned());
        self
    }
}

impl fmt::Display for SkillSelection {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(server) = &self.server {
            write!(formatter, "{server}:")?;
        }
        write!(formatter, "{}", self.name)?;
        if let Some(digest) = &self.sha256 {
            write!(formatter, "@sha256:{digest}")?;
        }
        Ok(())
    }
}

impl FromStr for SkillSelection {
    type Err = HubError;

    fn from_str(input: &str) -> Result<Self, Self::Err> {
        if input.is_empty() || input.chars().any(char::is_whitespace) {
            return Err(invalid_selection(input));
        }
        let (identity, digest) = match input.split_once('@') {
            Some((identity, pin)) => {
                if pin.contains('@') {
                    return Err(invalid_selection(input));
                }
                let digest = pin
                    .strip_prefix("sha256:")
                    .ok_or_else(|| invalid_selection(input))?;
                if digest.len() != 64
                    || !digest
                        .bytes()
                        .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
                {
                    return Err(invalid_selection(input));
                }
                (identity, Some(digest.to_owned()))
            }
            None => (input, None),
        };
        let (server, name) = match identity.split_once(':') {
            Some((server, name)) => {
                if name.contains(':') || !valid_server_id(server) {
                    return Err(invalid_selection(input));
                }
                (Some(server.to_owned()), name)
            }
            None => (None, identity),
        };
        if !valid_skill_name(name) {
            return Err(invalid_selection(input));
        }
        Ok(Self {
            server,
            name: name.to_owned(),
            sha256: digest,
        })
    }
}

impl Serialize for SkillSelection {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_string())
    }
}

impl<'de> Deserialize<'de> for SkillSelection {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = String::deserialize(deserializer)?;
        value.parse().map_err(serde::de::Error::custom)
    }
}

fn invalid_selection(input: &str) -> HubError {
    HubError::new(
        HubErrorCode::InvalidArguments,
        format!("invalid skill selection {input:?}"),
    )
}

fn valid_server_id(server: &str) -> bool {
    !server.is_empty()
        && server.len() <= 64
        && server.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-' || byte == b'_'
        })
}

fn valid_skill_name(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && !name.ends_with([' ', '.'])
        && !name
            .chars()
            .any(|character| character.is_control() || "/\\:*?\"<>|".contains(character))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillFileRecord {
    pub uri: String,
    pub relative_path: String,
    pub sha256: Option<String>,
    pub size: Option<u64>,
    pub name: Option<String>,
    pub description: Option<String>,
    pub mime_type: Option<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkillStatus {
    #[default]
    Available,
    Conflict,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SkillRecord {
    pub server_id: String,
    pub name: String,
    pub entry_uri: String,
    pub description: Option<String>,
    #[serde(default)]
    pub frontmatter: serde_json::Value,
    #[serde(default)]
    pub files: Vec<SkillFileRecord>,
    #[serde(default)]
    pub status: SkillStatus,
    #[serde(default)]
    pub diagnostics: Vec<String>,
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerUpdate {
    pub server_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transport: Option<ServerTransportUpdate>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "transport", rename_all = "snake_case")]
pub enum ServerTransportUpdate {
    Http {
        url: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        credential_ref: Option<String>,
    },
    Stdio {
        command: String,
        #[serde(default)]
        args: Vec<String>,
    },
}

fn default_true() -> bool {
    true
}

fn default_timeout() -> u64 {
    10_000
}
