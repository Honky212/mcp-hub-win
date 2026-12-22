use std::fmt;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HubErrorCode {
    InvalidConfig,
    DuplicateServerId,
    InvalidServerId,
    InvalidTimeout,
    InsecureUrl,
    InvalidArguments,
    ApprovalRequired,
    PolicyDenied,
    PolicyNotFound,
    ApprovalInvalid,
    ApprovalPending,
    ApprovalDenied,
    ApprovalExpired,
    InvalidWorkspace,
    ToolFailed,
    ResourceFailed,
    ResultTooLarge,
    SecretMissing,
    SecretStore,
    AuthenticationRequired,
    InsufficientScope,
    RemoteSessionExpired,
    ServerUnavailable,
    DiscoveryTimedOut,
    InvalidUpstreamCursor,
    UpstreamProtocol,
    UnsupportedProtocolVersion,
    DaemonUnavailable,
    DaemonTimeout,
    NotSupported,
    SkillConflict,
    InvalidSkillPath,
    IntegrityMismatch,
    Io,
    Internal,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HubError {
    code: HubErrorCode,
    message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    details: Option<serde_json::Value>,
}

impl HubError {
    pub fn new(code: HubErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            details: None,
        }
    }

    pub fn with_details(mut self, details: impl Into<serde_json::Value>) -> Self {
        self.details = Some(details.into());
        self
    }

    pub fn code(&self) -> HubErrorCode {
        self.code
    }

    pub fn message(&self) -> &str {
        &self.message
    }

    pub fn details(&self) -> Option<&serde_json::Value> {
        self.details.as_ref()
    }
}

impl fmt::Display for HubError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}", self.message)
    }
}

impl std::error::Error for HubError {}

impl From<std::io::Error> for HubError {
    fn from(error: std::io::Error) -> Self {
        Self::new(HubErrorCode::Io, error.to_string())
    }
}

impl From<serde_json::Error> for HubError {
    fn from(error: serde_json::Error) -> Self {
        Self::new(HubErrorCode::InvalidArguments, error.to_string())
    }
}

impl From<toml::de::Error> for HubError {
    fn from(error: toml::de::Error) -> Self {
        Self::new(HubErrorCode::InvalidConfig, error.to_string())
    }
}

impl From<toml::ser::Error> for HubError {
    fn from(error: toml::ser::Error) -> Self {
        Self::new(HubErrorCode::InvalidConfig, error.to_string())
    }
}

impl From<rusqlite::Error> for HubError {
    fn from(error: rusqlite::Error) -> Self {
        Self::new(
            HubErrorCode::Internal,
            format!("catalog database error: {error}"),
        )
    }
}

pub type HubResult<T> = Result<T, HubError>;
