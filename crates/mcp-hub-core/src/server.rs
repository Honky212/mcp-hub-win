use std::collections::HashSet;
use std::time::Duration;

use rmcp::ServiceExt;
use rmcp::model::{
    CallToolRequestParams, CallToolResult, PaginatedRequestParams, ReadResourceRequestParams,
    ReadResourceResult,
};
use rmcp::service::{RoleClient, RunningService};
use rmcp::transport::TokioChildProcess;
use rmcp::transport::streamable_http_client::{
    StreamableHttpClientTransport, StreamableHttpClientTransportConfig,
};
use serde_json::Value;
use tokio::process::Command;
use url::Url;

use crate::error::{HubError, HubErrorCode, HubResult};
use crate::model::{CatalogLimits, CatalogSnapshot, ServerConfig};

const ALLOWED_CHILD_ENV: &[&str] = &[
    "APPDATA",
    "COMSPEC",
    "LOCALAPPDATA",
    "NUMBER_OF_PROCESSORS",
    "OS",
    "PATH",
    "PATHEXT",
    "PROCESSOR_ARCHITECTURE",
    "SystemDrive",
    "SystemRoot",
    "TEMP",
    "TMP",
    "USERPROFILE",
    "WINDIR",
];

pub struct ConnectedServer {
    server_id: String,
    service: RunningService<RoleClient, ()>,
}

impl ConnectedServer {
    pub fn server_id(&self) -> &str {
        &self.server_id
    }

    pub async fn discover(&self, limits: CatalogLimits) -> HubResult<CatalogSnapshot> {
        let timeout_ms = self.timeout_hint();
        let tools = paginated_tools(self, timeout_ms).await?;
        let resources = paginated_resources(self, timeout_ms).await?;
        CatalogSnapshot::from_mcp(&self.server_id, tools, resources, limits)
    }

    pub async fn call_tool(
        &self,
        name: &str,
        arguments: serde_json::Map<String, Value>,
        timeout: Duration,
    ) -> HubResult<CallToolResult> {
        let params = CallToolRequestParams::new(name.to_owned()).with_arguments(arguments);
        let result = tokio::time::timeout(timeout, self.service.call_tool(params))
            .await
            .map_err(|_| {
                HubError::new(
                    HubErrorCode::ServerUnavailable,
                    format!("tool {}/{name} timed out", self.server_id),
                )
            })?
            .map_err(|error| map_service_error(&self.server_id, error))?;
        Ok(result)
    }

    pub async fn read_resource(
        &self,
        uri: &str,
        timeout: Duration,
    ) -> HubResult<ReadResourceResult> {
        let params = ReadResourceRequestParams::new(uri.to_owned());
        tokio::time::timeout(timeout, self.service.read_resource(params))
            .await
            .map_err(|_| {
                HubError::new(
                    HubErrorCode::ServerUnavailable,
                    format!("resource {uri} on {} timed out", self.server_id),
                )
            })?
            .map_err(|error| map_service_error(&self.server_id, error))
    }

    pub async fn cancel(self) -> HubResult<()> {
        self.service
            .cancel()
            .await
            .map_err(|error| map_service_error(&self.server_id, error))?;
        Ok(())
    }

    fn timeout_hint(&self) -> u64 {
        // Requests are individually bounded by ServerSupervisor::connect_and_discover.
        60_000
    }
}

async fn paginated_tools(
    server: &ConnectedServer,
    timeout_ms: u64,
) -> HubResult<Vec<rmcp::model::Tool>> {
    let mut tools = Vec::new();
    let mut cursor = None;
    let mut seen = HashSet::new();
    loop {
        let params = PaginatedRequestParams::default().with_cursor(cursor.take());
        let page = tokio::time::timeout(
            Duration::from_millis(timeout_ms),
            server.service.peer().list_tools(Some(params)),
        )
        .await
        .map_err(|_| {
            HubError::new(
                HubErrorCode::DiscoveryTimedOut,
                format!("server {} timed out listing tools", server.server_id),
            )
        })?
        .map_err(|error| map_service_error(&server.server_id, error))?;
        tools.extend(page.tools);
        let Some(next) = page.next_cursor else {
            return Ok(tools);
        };
        if !seen.insert(next.clone()) || seen.len() > 4096 {
            return Err(HubError::new(
                HubErrorCode::InvalidUpstreamCursor,
                format!(
                    "server {} repeated or exceeded paging cursors",
                    server.server_id
                ),
            ));
        }
        cursor = Some(next);
    }
}

async fn paginated_resources(
    server: &ConnectedServer,
    timeout_ms: u64,
) -> HubResult<Vec<rmcp::model::Resource>> {
    let mut resources = Vec::new();
    let mut cursor = None;
    let mut seen = HashSet::new();
    loop {
        let params = PaginatedRequestParams::default().with_cursor(cursor.take());
        let page = tokio::time::timeout(
            Duration::from_millis(timeout_ms),
            server.service.peer().list_resources(Some(params)),
        )
        .await
        .map_err(|_| {
            HubError::new(
                HubErrorCode::DiscoveryTimedOut,
                format!("server {} timed out listing resources", server.server_id),
            )
        })?
        .map_err(|error| map_service_error(&server.server_id, error))?;
        resources.extend(page.resources);
        let Some(next) = page.next_cursor else {
            return Ok(resources);
        };
        if !seen.insert(next.clone()) || seen.len() > 4096 {
            return Err(HubError::new(
                HubErrorCode::InvalidUpstreamCursor,
                format!(
                    "server {} repeated or exceeded resource paging cursors",
                    server.server_id
                ),
            ));
        }
        cursor = Some(next);
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct ServerSupervisor;

impl ServerSupervisor {
    pub fn new() -> Self {
        Self
    }

    pub async fn connect_and_discover(
        &self,
        config: &ServerConfig,
        limits: CatalogLimits,
    ) -> HubResult<(ConnectedServer, CatalogSnapshot)> {
        self.connect_and_discover_authenticated(config, None, limits)
            .await
    }

    pub async fn connect_and_discover_authenticated(
        &self,
        config: &ServerConfig,
        bearer_token: Option<&str>,
        limits: CatalogLimits,
    ) -> HubResult<(ConnectedServer, CatalogSnapshot)> {
        let timeout = Duration::from_millis(config.timeout_ms());
        let server = tokio::time::timeout(timeout, connect(config, bearer_token))
            .await
            .map_err(|_| {
                HubError::new(
                    HubErrorCode::DiscoveryTimedOut,
                    format!("server {} timed out during initialize", config.id()),
                )
            })??;
        let snapshot = tokio::time::timeout(timeout, server.discover(limits))
            .await
            .map_err(|_| {
                HubError::new(
                    HubErrorCode::DiscoveryTimedOut,
                    format!("server {} timed out during discovery", config.id()),
                )
            })??;
        Ok((server, snapshot))
    }
}

async fn connect(config: &ServerConfig, bearer_token: Option<&str>) -> HubResult<ConnectedServer> {
    let server_id = config.id().to_owned();
    let service = match config {
        ServerConfig::Stdio {
            command,
            args,
            environment,
            ..
        } => {
            let mut child = Command::new(command);
            child.args(args);
            child.env_clear();
            for key in ALLOWED_CHILD_ENV {
                if let Some(value) = std::env::var_os(key) {
                    child.env(key, value);
                }
            }
            child.envs(environment);
            child.kill_on_drop(true);
            let transport = TokioChildProcess::new(child).map_err(|error| {
                HubError::new(
                    HubErrorCode::ServerUnavailable,
                    format!("starting server {server_id}: {error}"),
                )
            })?;
            ().serve(transport)
                .await
                .map_err(|error| map_service_error(&server_id, error))?
        }
        ServerConfig::Http {
            url,
            credential_ref,
            ..
        } => {
            let endpoint = Url::parse(url)
                .map_err(|error| HubError::new(HubErrorCode::InvalidConfig, error.to_string()))?;
            let mut transport_config =
                StreamableHttpClientTransportConfig::with_uri(endpoint.to_string());
            transport_config.reinit_on_expired_session = false;
            if let Some(token) = bearer_token {
                transport_config = transport_config.auth_header(token);
            } else if credential_ref.is_some() {
                return Err(HubError::new(
                    HubErrorCode::SecretMissing,
                    format!("server {server_id} requires its configured credential"),
                ));
            }
            let transport = StreamableHttpClientTransport::with_client(
                reqwest::Client::builder()
                    .user_agent(format!("mcp-hub/{}", env!("CARGO_PKG_VERSION")))
                    .build()
                    .map_err(|error| {
                        HubError::new(HubErrorCode::ServerUnavailable, error.to_string())
                    })?,
                transport_config,
            );
            ().serve(transport)
                .await
                .map_err(|error| map_service_error(&server_id, error))?
        }
    };
    Ok(ConnectedServer { server_id, service })
}

fn map_service_error(server_id: &str, error: impl std::fmt::Display) -> HubError {
    HubError::new(
        HubErrorCode::ServerUnavailable,
        format!("server {server_id}: {error}"),
    )
}
