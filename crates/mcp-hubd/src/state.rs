use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use mcp_hub_core::{
    CatalogStore, ConfigStore, EffectDecision, HubError, HubErrorCode, HubResult,
    InvocationService, ItemKind, OutputBudget, PolicyEngine, RpcReply, RpcRequest, Rule,
    SecretStore, ServerConfig, ServerSupervisor, SkillExportFile, SkillExportItem, SkillExporter,
    SkillProfileStore, ToolInvocation, WindowsCredentialStore, bound_json,
};
use rmcp::model::ResourceContents;
use serde_json::{Value, json};
use tokio::sync::{Mutex, RwLock};

pub struct AppState {
    pub root: std::path::PathBuf,
    pub config_store: ConfigStore,
    pub catalog: CatalogStore,
    secrets: Arc<dyn SecretStore>,
    sessions: RwLock<HashMap<String, Arc<mcp_hub_core::ConnectedServer>>>,
    refresh_gates: RwLock<HashMap<String, Arc<Mutex<()>>>>,
    refresh_in_flight: RwLock<HashSet<String>>,
    config_updates: Mutex<()>,
    profile_store: SkillProfileStore,
    cache_dir: std::path::PathBuf,
}

impl AppState {
    pub fn open(root: impl Into<std::path::PathBuf>) -> HubResult<Arc<Self>> {
        Self::open_with_secrets(root, Arc::new(WindowsCredentialStore::new("mcp-hub")))
    }

    pub fn open_with_secrets(
        root: impl Into<std::path::PathBuf>,
        secrets: Arc<dyn SecretStore>,
    ) -> HubResult<Arc<Self>> {
        let root = root.into();
        std::fs::create_dir_all(root.join("cache").join("results"))?;
        std::fs::create_dir_all(root.join("exports"))?;
        std::fs::create_dir_all(root.join("logs"))?;
        let catalog = CatalogStore::open(root.join("state.sqlite3"))?;
        Ok(Arc::new(Self {
            config_store: ConfigStore::new(root.join("config.toml")),
            profile_store: SkillProfileStore::new(root.join("profiles.json")),
            cache_dir: root.join("cache").join("results"),
            catalog,
            secrets,
            sessions: RwLock::new(HashMap::new()),
            refresh_gates: RwLock::new(HashMap::new()),
            refresh_in_flight: RwLock::new(HashSet::new()),
            config_updates: Mutex::new(()),
            root,
        }))
    }

    pub async fn handle(self: &Arc<Self>, request: RpcRequest) -> (RpcReply, bool) {
        match request {
            RpcRequest::Ping => (RpcReply::ok(json!({"pong": true})), false),
            RpcRequest::Shutdown => (RpcReply::ok(json!({"stopping": true})), true),
            RpcRequest::ServerAdd { config } => (self.server_add(config).await, false),
            RpcRequest::ServerList => (self.server_list(), false),
            RpcRequest::ServerUpdate { update } => (self.server_update(update).await, false),
            RpcRequest::ServerRemove { server_id } => (self.server_remove(&server_id).await, false),
            RpcRequest::ServerRefresh { server_id } => {
                (self.server_refresh(&server_id).await, false)
            }
            RpcRequest::ServerStatus { server_id } => {
                (reply(self.server_status(server_id.as_deref())), false)
            }
            RpcRequest::RefreshScheduleGet => (
                reply(self.config_store.load().map(|config| config.refresh)),
                false,
            ),
            RpcRequest::RefreshScheduleSet { schedule } => {
                let _update = self.config_updates.lock().await;
                let result = (|| {
                    let mut config = self.config_store.load()?;
                    config.refresh = schedule.clone();
                    config.validate()?;
                    self.config_store.save(&config)?;
                    Ok(schedule)
                })();
                (reply(result), false)
            }
            RpcRequest::StoragePolicyGet => (
                reply(self.config_store.load().map(|config| config.storage)),
                false,
            ),
            RpcRequest::StoragePolicySet { policy } => {
                let _update = self.config_updates.lock().await;
                let result = (|| {
                    let mut config = self.config_store.load()?;
                    config.storage = policy.clone();
                    config.validate()?;
                    self.config_store.save(&config)?;
                    Ok(policy)
                })();
                (reply(result), false)
            }
            RpcRequest::MaintenanceRun => (reply(self.run_maintenance()), false),
            RpcRequest::CatalogSearch(request) => {
                let result = self.catalog.search(&request);
                if result.is_ok() {
                    let _ = self.catalog.increment_stat("local_searches", 1);
                }
                (reply(result), false)
            }
            RpcRequest::ToolInspect { reference } => {
                let result = self.tool_inspect(&reference);
                if result.is_ok() {
                    let _ = self.catalog.increment_stat("tool_inspects", 1);
                }
                (reply(result), false)
            }
            RpcRequest::ToolCall {
                reference,
                arguments,
                approved,
                budget,
            } => {
                let reply = self
                    .tool_call(&reference, arguments, approved, budget)
                    .await;
                (reply, false)
            }
            RpcRequest::ItemRead {
                reference,
                max_bytes,
            } => (self.item_read(&reference, max_bytes).await, false),
            RpcRequest::PolicySet { pattern, decision } => {
                let result = self
                    .catalog
                    .set_policy(&pattern, decision)
                    .map(|_| json!({"pattern": pattern, "decision": decision}));
                (reply(result), false)
            }
            RpcRequest::SkillProfileEnable { profile, skill } => {
                let result = skill
                    .parse()
                    .and_then(|selection| self.profile_store.enable(&profile, &selection));
                (reply(result), false)
            }
            RpcRequest::SkillProfileDisable { profile, skill } => {
                let result = skill
                    .parse()
                    .and_then(|selection| self.profile_store.disable(&profile, &selection));
                (reply(result), false)
            }
            RpcRequest::SkillInspect { skill } => {
                let result = skill
                    .parse()
                    .and_then(|selection| self.catalog.skill_by_selection(&selection));
                (reply(result), false)
            }
            RpcRequest::SkillProfileList => (reply(self.profile_store.load()), false),
            RpcRequest::SkillExport {
                profile,
                destination,
            } => (self.skill_export(&profile, &destination).await, false),
            RpcRequest::StatsGet => (reply(self.stats()), false),
            RpcRequest::Doctor => (reply(self.doctor()), false),
        }
    }

    async fn server_add(&self, server: ServerConfig) -> RpcReply {
        let _update = self.config_updates.lock().await;
        let result = (|| {
            let mut config = self.config_store.load()?;
            config.upsert_server(server)?;
            self.config_store.save(&config)?;
            Ok(json!({"server_count": config.servers.len()}))
        })();
        reply(result)
    }

    fn server_list(&self) -> RpcReply {
        reply(
            self.config_store
                .load()
                .map(|config| json!({"servers": config.servers})),
        )
    }

    async fn server_update(&self, update: mcp_hub_core::ServerUpdate) -> RpcReply {
        let result = {
            let _update = self.config_updates.lock().await;
            (|| {
                let mut config = self.config_store.load()?;
                let server = config.update_server(&update)?;
                self.config_store.save(&config)?;
                Ok(server)
            })()
        };
        let server = match result {
            Ok(server) => server,
            Err(error) => return RpcReply::err(error),
        };
        let session_cleared = !server.is_enabled() || update.transport.is_some();
        if session_cleared {
            self.clear_session(server.id()).await;
        }
        reply(Ok(json!({
            "server": server,
            "session_cleared": session_cleared
        })))
    }

    async fn server_remove(&self, server_id: &str) -> RpcReply {
        let result = {
            let _update = self.config_updates.lock().await;
            (|| {
                let mut config = self.config_store.load()?;
                let removed = config.remove_server(server_id);
                self.config_store.save(&config)?;
                self.catalog.remove_server(server_id)?;
                Ok(json!({"removed": removed}))
            })()
        };
        self.clear_session(server_id).await;
        reply(result)
    }

    async fn clear_session(&self, server_id: &str) {
        let previous = self.sessions.write().await.remove(server_id);
        if let Some(previous) = previous
            && let Ok(previous) = Arc::try_unwrap(previous)
        {
            let _ = tokio::time::timeout(Duration::from_secs(2), previous.cancel()).await;
        }
    }

    async fn refresh_gate(&self, server_id: &str) -> Arc<Mutex<()>> {
        if let Some(gate) = self.refresh_gates.read().await.get(server_id) {
            return gate.clone();
        }
        self.refresh_gates
            .write()
            .await
            .entry(server_id.to_owned())
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone()
    }

    pub async fn refresh_due_servers(self: &Arc<Self>) -> HubResult<()> {
        let config = self.config_store.load()?;
        if !config.refresh.enabled {
            return Ok(());
        }
        let now_ms = crate::scheduler::current_unix_ms();
        let mut due = Vec::new();
        for server in config.servers.iter().filter(|server| server.is_enabled()) {
            let status = self.catalog.server_status(server.id())?;
            if crate::scheduler::next_attempt_ms(&config.refresh, status.as_ref()) <= now_ms {
                due.push(server.id().to_owned());
            }
        }

        let mut in_flight = self.refresh_in_flight.write().await;
        for server_id in due {
            if !in_flight.insert(server_id.clone()) {
                continue;
            }
            let state = self.clone();
            tokio::spawn(async move {
                let gate = state.refresh_gate(&server_id).await;
                if let Ok(_refresh) = gate.try_lock() {
                    let _ = state.refresh_inner_locked(&server_id).await;
                }
                state.refresh_in_flight.write().await.remove(&server_id);
            });
        }
        Ok(())
    }

    fn server_status(&self, server_id: Option<&str>) -> HubResult<Value> {
        let config = self.config_store.load()?;
        let servers = if let Some(server_id) = server_id {
            vec![
                config
                    .server(server_id)
                    .cloned()
                    .ok_or_else(|| unknown_server(server_id))?,
            ]
        } else {
            config.servers.clone()
        };
        let now_ms = crate::scheduler::current_unix_ms();
        let mut values = Vec::with_capacity(servers.len());
        for server in servers {
            let status = self.catalog.server_status(server.id())?;
            let next_attempt_ms = (config.refresh.enabled && server.is_enabled()).then(|| {
                crate::scheduler::next_attempt_ms(&config.refresh, status.as_ref()).max(now_ms)
            });
            values.push(json!({
                "server_id": server.id(),
                "enabled": server.is_enabled(),
                "timeout_ms": server.timeout_ms(),
                "refresh": status.map(|status| json!({
                    "catalog_present": true,
                    "stale": status.stale,
                    "last_attempt_at": status.refreshed_at,
                    "last_error": status.last_error,
                    "consecutive_failures": status.consecutive_failures,
                    "next_attempt_unix_ms": next_attempt_ms
                })).unwrap_or_else(|| json!({
                    "catalog_present": false,
                    "stale": false,
                    "last_attempt_at": null,
                    "last_error": null,
                    "consecutive_failures": 0,
                    "next_attempt_unix_ms": next_attempt_ms
                }))
            }));
        }
        Ok(json!({
            "servers": values,
            "schedule": config.refresh
        }))
    }

    pub fn run_maintenance(&self) -> HubResult<Value> {
        let config = self.config_store.load()?;
        let now = std::time::SystemTime::now();
        let removed_temporary_files =
            mcp_hub_core::maintenance::cleanup_stale_root_temporaries(&self.root, now);
        let report = mcp_hub_core::maintenance::prune_cache(&self.cache_dir, &config.storage, now)?;
        Ok(json!({
            "removed_temporary_files": removed_temporary_files,
            "cache": report,
            "storage": config.storage
        }))
    }

    fn log_event(&self, event: Value) {
        let policy = self
            .config_store
            .load()
            .map(|config| config.storage)
            .unwrap_or_default();
        let _ = crate::logging::append(&self.root, event, &policy);
    }

    async fn server_refresh(&self, server_id: &str) -> RpcReply {
        let result = self.refresh_inner(server_id).await;
        reply(result)
    }

    async fn refresh_inner(&self, server_id: &str) -> HubResult<Value> {
        let gate = self.refresh_gate(server_id).await;
        let _refresh = gate.lock().await;
        self.refresh_inner_locked(server_id).await
    }

    async fn refresh_inner_locked(&self, server_id: &str) -> HubResult<Value> {
        let config = self.config_store.load()?;
        let server_config = config
            .server(server_id)
            .cloned()
            .ok_or_else(|| unknown_server(server_id))?;
        if !server_config.is_enabled() {
            return Err(HubError::new(
                HubErrorCode::InvalidArguments,
                format!("server {server_id} is disabled"),
            ));
        }

        let credential = match &server_config {
            ServerConfig::Http {
                credential_ref: Some(reference),
                ..
            } => Some(self.secrets.get(reference)?),
            _ => None,
        };
        let supervisor = ServerSupervisor::new();
        let connected = supervisor
            .connect_and_discover_authenticated(
                &server_config,
                credential.as_deref().map(String::as_str),
                Default::default(),
            )
            .await;
        let (session, snapshot) = match connected {
            Ok(value) => value,
            Err(error) => {
                let current_config = self.config_store.load()?;
                if current_config.server(server_config.id()) != Some(&server_config) {
                    self.log_event(json!({
                        "timestamp_unix_ms": crate::scheduler::current_unix_ms(),
                        "event": "refresh_discarded",
                        "server_id": server_config.id(),
                        "reason": "configuration_changed_during_refresh"
                    }));
                    return Err(HubError::new(
                        HubErrorCode::ServerUnavailable,
                        format!(
                            "server {} configuration changed while refresh was running",
                            server_config.id()
                        ),
                    ));
                }
                let _ = self
                    .catalog
                    .mark_server_failed(server_config.id(), error.message());
                self.log_event(json!({
                    "timestamp_unix_ms": crate::scheduler::current_unix_ms(),
                    "event": "refresh_failed",
                    "server_id": server_config.id(),
                    "error_code": error.code(),
                    "error": error.message()
                }));
                return Err(error);
            }
        };
        let current_config = self.config_store.load()?;
        if current_config.server(server_config.id()) != Some(&server_config) {
            let _ = tokio::time::timeout(Duration::from_secs(2), session.cancel()).await;
            self.log_event(json!({
                "timestamp_unix_ms": crate::scheduler::current_unix_ms(),
                "event": "refresh_discarded",
                "server_id": server_config.id(),
                "reason": "configuration_changed_during_refresh"
            }));
            return Err(HubError::new(
                HubErrorCode::ServerUnavailable,
                format!(
                    "server {} configuration changed while refresh was running",
                    server_config.id()
                ),
            ));
        }
        self.catalog
            .replace_server_snapshot(server_config.id(), &snapshot)?;
        let previous = self
            .sessions
            .write()
            .await
            .insert(server_config.id().to_owned(), Arc::new(session));
        if let Some(previous) = previous
            && let Ok(previous) = Arc::try_unwrap(previous)
        {
            let _ = tokio::time::timeout(Duration::from_secs(2), previous.cancel()).await;
        }
        self.log_event(json!({
            "timestamp_unix_ms": crate::scheduler::current_unix_ms(),
            "event": "refresh_succeeded",
            "server_id": server_config.id(),
            "tools": snapshot.tools.len(),
            "resources": snapshot.resources.len(),
            "skills": snapshot.skills.len()
        }));
        Ok(json!({
            "server_id": server_config.id(),
            "tools": snapshot.tools.len(),
            "resources": snapshot.resources.len(),
            "skills": snapshot.skills.len()
        }))
    }

    fn tool_inspect(&self, reference: &str) -> HubResult<Value> {
        let (server_id, name) = reference.split_once('/').ok_or_else(|| {
            HubError::new(
                HubErrorCode::InvalidArguments,
                "tool reference must be server/tool",
            )
        })?;
        let tool = self.catalog.inspect_tool(server_id, name)?;
        Ok(json!({
            "reference": reference,
            "name": tool.name,
            "description": tool.description,
            "input_schema": tool.input_schema,
            "output_schema": tool.output_schema,
            "read_only_hint": tool.read_only_hint,
            "policy": self.policy().decide(server_id, name, tool.read_only_hint.unwrap_or(false)),
            "usage": {
                "cli": format!("mcp-hub call {reference} --arguments '{{\"key\":\"value\"}}'")
            }
        }))
    }

    async fn tool_call(
        &self,
        reference: &str,
        arguments: Value,
        approved: bool,
        budget: Option<OutputBudget>,
    ) -> RpcReply {
        let result = async {
            let (server_id, tool_name) = split_reference(reference)?;
            let tool = self.catalog.inspect_tool(server_id, tool_name)?;
            let config = self.config_store.load()?;
            let server_config = config
                .server(server_id)
                .ok_or_else(|| unknown_server(server_id))?;
            if !server_config.is_enabled() {
                return Err(HubError::new(
                    HubErrorCode::ServerUnavailable,
                    format!("server {server_id} is disabled"),
                ));
            }
            let session = self
                .sessions
                .read()
                .await
                .get(server_id)
                .cloned()
                .ok_or_else(|| {
                    HubError::new(
                        HubErrorCode::ServerUnavailable,
                        format!("server {server_id} has no active session; refresh it first"),
                    )
                })?;
            let invocation = InvocationService::new(
                self.policy(),
                budget.unwrap_or_default(),
                self.cache_dir.clone(),
            );
            let envelope = invocation
                .call(ToolInvocation {
                    server: &session,
                    tool_name,
                    read_only_hint: tool.read_only_hint.unwrap_or(false),
                    arguments,
                    approved,
                    budget,
                    timeout: Duration::from_millis(server_config.timeout_ms()),
                })
                .await?;
            self.catalog.increment_stat("upstream_tool_calls", 1)?;
            self.catalog.increment_stat(
                "preview_bytes_returned",
                envelope.model_visible_bytes as u64,
            )?;
            if envelope.truncated {
                self.catalog.increment_stat("truncated_results", 1)?;
            }
            serde_json::to_value(envelope).map_err(Into::into)
        }
        .await;
        reply(result)
    }

    async fn item_read(&self, reference: &str, max_bytes: usize) -> RpcReply {
        let result = async {
            let (server_id, uri) = split_reference(reference)?;
            let config = self.config_store.load()?;
            let server_config = config
                .server(server_id)
                .ok_or_else(|| unknown_server(server_id))?;
            if !server_config.is_enabled() {
                return Err(HubError::new(
                    HubErrorCode::ServerUnavailable,
                    format!("server {server_id} is disabled"),
                ));
            }
            let session = self
                .sessions
                .read()
                .await
                .get(server_id)
                .cloned()
                .ok_or_else(|| {
                    HubError::new(
                        HubErrorCode::ServerUnavailable,
                        format!("server {server_id} is not connected"),
                    )
                })?;
            let timeout = Duration::from_millis(server_config.timeout_ms());
            let resource = session.read_resource(uri, timeout).await?;
            let contents = resource
                .contents
                .into_iter()
                .map(resource_content_value)
                .collect::<HubResult<Vec<_>>>()?;
            let value = json!({"reference": reference, "contents": contents});
            let budget = OutputBudget {
                max_bytes,
                max_items: 100,
            };
            bound_json(value, budget, &self.cache_dir)
        }
        .await;
        reply(result)
    }

    async fn skill_export(&self, profile_name: &str, destination: &str) -> RpcReply {
        let result = async {
            let profile = self
                .profile_store
                .load()?
                .into_iter()
                .find(|profile| profile.name == profile_name)
                .ok_or_else(|| {
                    HubError::new(
                        HubErrorCode::InvalidArguments,
                        format!("unknown skill profile {profile_name}"),
                    )
                })?;
            let mut items = Vec::new();
            for selection in &profile.enabled_skills {
                let skill = self.catalog.skill_by_selection(selection)?;
                let session = self
                    .sessions
                    .read()
                    .await
                    .get(&skill.server_id)
                    .cloned()
                    .ok_or_else(|| {
                        HubError::new(
                            HubErrorCode::ServerUnavailable,
                            format!("server {} is not connected", skill.server_id),
                        )
                    })?;
                let config = self.config_store.load()?;
                let timeout = Duration::from_millis(
                    config
                        .server(&skill.server_id)
                        .ok_or_else(|| unknown_server(&skill.server_id))?
                        .timeout_ms(),
                );
                let mut files = Vec::new();
                for file in &skill.files {
                    let response = session.read_resource(&file.uri, timeout).await?;
                    let bytes = single_resource_bytes(&response.contents)?;
                    files.push(SkillExportFile {
                        relative_path: file.relative_path.clone(),
                        bytes,
                        expected_sha256: file.sha256.clone(),
                        expected_size: file.size,
                    });
                }
                items.push(SkillExportItem {
                    name: skill.name,
                    files,
                });
            }
            SkillExporter::new(destination).apply(&profile, &items)?;
            Ok(json!({
                "profile": profile.name,
                "destination": destination,
                "skills": profile.enabled_skills
            }))
        }
        .await;
        reply(result)
    }

    fn stats(&self) -> HubResult<Value> {
        let counters = self.catalog.stats()?;
        Ok(json!({
            "upstream_servers": self.catalog.server_count()?,
            "upstream_tools": self.catalog.item_count(ItemKind::Tool)?,
            "upstream_resources": self.catalog.item_count(ItemKind::Resource)?,
            "upstream_skills": self.catalog.item_count(ItemKind::Skill)?,
            "catalog_bytes": self.catalog.catalog_bytes()?,
            "counters": counters
        }))
    }

    fn doctor(&self) -> HubResult<Value> {
        let config = self.config_store.load()?;
        let servers = self.server_status(None)?;
        let degraded = servers["servers"].as_array().is_some_and(|servers| {
            servers
                .iter()
                .any(|server| server["refresh"]["stale"] == true)
        });
        Ok(json!({
            "ok": true,
            "degraded": degraded,
            "data_root": self.root,
            "config_version": config.version,
            "configured_servers": config.servers.len(),
            "catalog_servers": self.catalog.server_count()?,
            "catalog_bytes": self.catalog.catalog_bytes()?,
            "cache_writable": self.root.join("cache").join("results").is_dir(),
            "refresh_schedule": config.refresh,
            "storage_policy": config.storage,
            "servers": servers["servers"],
            "protocol_version": mcp_hub_core::PROTOCOL_VERSION
        }))
    }

    fn policy(&self) -> PolicyEngine {
        let rules = self
            .catalog
            .policy_rules()
            .unwrap_or_default()
            .into_iter()
            .filter_map(|(pattern, decision)| match decision {
                EffectDecision::Allow => Some(Rule::allow(pattern)),
                EffectDecision::Deny => Some(Rule::deny(pattern)),
                EffectDecision::Confirm => None,
            });
        PolicyEngine::from_rules(rules)
    }
}

fn reply<T: serde::Serialize>(result: HubResult<T>) -> RpcReply {
    match result.and_then(|value| serde_json::to_value(value).map_err(Into::into)) {
        Ok(value) => RpcReply::ok(value),
        Err(error) => RpcReply::err(error),
    }
}

fn split_reference(reference: &str) -> HubResult<(&str, &str)> {
    reference.split_once('/').ok_or_else(|| {
        HubError::new(
            HubErrorCode::InvalidArguments,
            "reference must have the form server/item",
        )
    })
}

fn unknown_server(server_id: &str) -> HubError {
    HubError::new(
        HubErrorCode::InvalidArguments,
        format!("unknown server {server_id}"),
    )
}

fn resource_content_value(content: ResourceContents) -> HubResult<Value> {
    match content {
        ResourceContents::TextResourceContents {
            uri,
            mime_type,
            text,
            ..
        } => Ok(json!({
            "uri": uri,
            "mime_type": mime_type,
            "text": text
        })),
        ResourceContents::BlobResourceContents {
            uri,
            mime_type,
            blob,
            ..
        } => {
            let decoded = base64::engine::general_purpose::STANDARD
                .decode(&blob)
                .map_err(|error| {
                    HubError::new(
                        HubErrorCode::IntegrityMismatch,
                        format!("invalid base64 resource {uri}: {error}"),
                    )
                })?;
            Ok(json!({
                "uri": uri,
                "mime_type": mime_type,
                "base64": blob,
                "bytes": decoded.len()
            }))
        }
        _ => Err(HubError::new(
            HubErrorCode::NotSupported,
            "unsupported MCP resource content variant",
        )),
    }
}

fn single_resource_bytes(contents: &[ResourceContents]) -> HubResult<Vec<u8>> {
    if contents.len() != 1 {
        return Err(HubError::new(
            HubErrorCode::ResourceFailed,
            "skill export requires one content block per resource",
        ));
    }
    match &contents[0] {
        ResourceContents::TextResourceContents { text, .. } => Ok(text.as_bytes().to_vec()),
        ResourceContents::BlobResourceContents { blob, .. } => {
            base64::engine::general_purpose::STANDARD
                .decode(blob)
                .map_err(|error| {
                    HubError::new(
                        HubErrorCode::IntegrityMismatch,
                        format!("invalid base64 skill resource: {error}"),
                    )
                })
        }
        _ => Err(HubError::new(
            HubErrorCode::NotSupported,
            "unsupported MCP resource content variant",
        )),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use mcp_hub_core::{Config, MemorySecretStore, RpcRequest, SecretStore, SkillSelection};

    use super::*;

    const SENTINEL: &str = "mcp-hub-sentinel-leak-check-7f6c";

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn concurrent_configuration_changes_are_not_lost() {
        let daemon_root = tempfile::tempdir().unwrap();
        let state = AppState::open(daemon_root.path()).unwrap();
        let (added, _) = state
            .handle(RpcRequest::ServerAdd {
                config: ServerConfig::Http {
                    id: "docs".into(),
                    url: "https://example.invalid/mcp".into(),
                    credential_ref: None,
                    enabled: true,
                    timeout_ms: 5_000,
                    allow_insecure_localhost: false,
                },
            })
            .await;
        assert!(added.error.is_none());

        let (timeout, schedule) = tokio::join!(
            state.handle(RpcRequest::ServerUpdate {
                update: mcp_hub_core::ServerUpdate {
                    server_id: "docs".into(),
                    enabled: None,
                    timeout_ms: Some(7_000),
                    transport: None,
                },
            }),
            state.handle(RpcRequest::RefreshScheduleSet {
                schedule: mcp_hub_core::RefreshSchedule {
                    enabled: true,
                    interval_ms: 1_000,
                    retry_initial_ms: 500,
                    retry_max_ms: 2_000,
                },
            })
        );
        assert!(timeout.0.error.is_none(), "{:?}", timeout.0.error);
        assert!(schedule.0.error.is_none(), "{:?}", schedule.0.error);

        let config = state.config_store.load().unwrap();
        assert_eq!(config.server("docs").unwrap().timeout_ms(), 7_000);
        assert_eq!(config.refresh.interval_ms, 1_000);
    }

    #[tokio::test]
    async fn scheduler_skips_a_server_whose_manual_refresh_holds_the_gate() {
        let daemon_root = tempfile::tempdir().unwrap();
        let state = AppState::open(daemon_root.path()).unwrap();
        let mut config = Config::default();
        config
            .upsert_server(ServerConfig::Http {
                id: "busy".into(),
                url: "https://example.invalid/mcp".into(),
                credential_ref: None,
                enabled: true,
                timeout_ms: 500,
                allow_insecure_localhost: false,
            })
            .unwrap();
        state.config_store.save(&config).unwrap();
        let gate = state.refresh_gate("busy").await;
        let _held = gate.lock().await;

        state.refresh_due_servers().await.unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while !state.refresh_in_flight.read().await.is_empty() {
            assert!(std::time::Instant::now() < deadline);
            tokio::time::sleep(Duration::from_millis(10)).await;
        }

        assert!(state.catalog.server_status("busy").unwrap().is_none());
    }

    #[tokio::test]
    async fn removing_a_server_during_a_failed_refresh_does_not_resurrect_status() {
        let daemon_root = tempfile::tempdir().unwrap();
        let fixture = mcp_hub_fixture::spawn_http(
            mcp_hub_fixture::Fixture::new("slow", 3).with_stall(true),
            "fixture-token",
            "127.0.0.1:0".parse().unwrap(),
            mcp_hub_fixture::HttpAuthMode::Validate,
            false,
        )
        .await
        .unwrap();
        let secrets = Arc::new(MemorySecretStore::default());
        secrets.set("mcp-hub/slow", "fixture-token").unwrap();
        let state = AppState::open_with_secrets(daemon_root.path(), secrets).unwrap();
        let mut config = Config::default();
        config
            .upsert_server(ServerConfig::Http {
                id: "slow".into(),
                url: fixture.endpoint().into(),
                credential_ref: Some("mcp-hub/slow".into()),
                enabled: true,
                timeout_ms: 200,
                allow_insecure_localhost: true,
            })
            .unwrap();
        state.config_store.save(&config).unwrap();

        let refresh_state = state.clone();
        let refresh = tokio::spawn(async move { refresh_state.refresh_inner("slow").await });
        tokio::time::sleep(Duration::from_millis(50)).await;
        let (removed, _) = state
            .handle(RpcRequest::ServerRemove {
                server_id: "slow".into(),
            })
            .await;
        assert!(removed.error.is_none(), "{:?}", removed.error);
        let _ = refresh.await.unwrap();

        assert!(state.catalog.server_status("slow").unwrap().is_none());
        drop(state);
        fixture.stop().await.unwrap();
    }

    #[tokio::test]
    async fn scheduled_refresh_records_failures_without_removing_the_last_catalog() {
        let daemon_root = tempfile::tempdir().unwrap();
        let fixture = mcp_hub_fixture::spawn_http(
            mcp_hub_fixture::Fixture::new("scheduled", 3),
            "fixture-token",
            "127.0.0.1:0".parse().unwrap(),
            mcp_hub_fixture::HttpAuthMode::Validate,
            false,
        )
        .await
        .unwrap();
        let secrets = Arc::new(MemorySecretStore::default());
        secrets.set("mcp-hub/scheduled", "fixture-token").unwrap();
        let state = AppState::open_with_secrets(daemon_root.path(), secrets).unwrap();
        let mut config = Config {
            refresh: mcp_hub_core::RefreshSchedule {
                enabled: true,
                interval_ms: 250,
                retry_initial_ms: 100,
                retry_max_ms: 500,
            },
            ..Config::default()
        };
        config
            .upsert_server(ServerConfig::Http {
                id: "scheduled".into(),
                url: fixture.endpoint().into(),
                credential_ref: Some("mcp-hub/scheduled".into()),
                enabled: true,
                timeout_ms: 500,
                allow_insecure_localhost: true,
            })
            .unwrap();
        state.config_store.save(&config).unwrap();

        state.refresh_due_servers().await.unwrap();
        let refreshed =
            wait_for_status(&state, "scheduled", |status| status.last_error.is_none()).await;
        assert!(!refreshed.stale);
        assert_eq!(state.catalog.item_count(ItemKind::Tool).unwrap(), 3);

        state.clear_session("scheduled").await;
        fixture.stop().await.unwrap();
        tokio::time::sleep(Duration::from_millis(300)).await;
        state.refresh_due_servers().await.unwrap();
        let failed = wait_for_status(&state, "scheduled", |status| {
            status.consecutive_failures > 0
        })
        .await;
        assert!(failed.stale);
        assert!(failed.last_error.is_some());
        assert_eq!(state.catalog.item_count(ItemKind::Tool).unwrap(), 3);
    }

    async fn wait_for_status(
        state: &Arc<AppState>,
        server_id: &str,
        predicate: impl Fn(&mcp_hub_core::ServerRefreshStatus) -> bool,
    ) -> mcp_hub_core::ServerRefreshStatus {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(status) = state.catalog.server_status(server_id).unwrap()
                && predicate(&status)
            {
                return status;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "status did not settle"
            );
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }

    #[tokio::test]
    async fn disabling_a_server_clears_its_session_and_blocks_refresh_and_calls() {
        let daemon_root = tempfile::tempdir().unwrap();
        let fixture = mcp_hub_fixture::spawn_http(
            mcp_hub_fixture::Fixture::new("http-fixture", 3),
            "fixture-token",
            "127.0.0.1:0".parse().unwrap(),
            mcp_hub_fixture::HttpAuthMode::Validate,
            false,
        )
        .await
        .unwrap();
        let secrets = Arc::new(MemorySecretStore::default());
        secrets.set("mcp-hub/test-http", "fixture-token").unwrap();
        let state = AppState::open_with_secrets(daemon_root.path(), secrets).unwrap();
        let mut config = Config::default();
        config
            .upsert_server(ServerConfig::Http {
                id: "http-fixture".into(),
                url: fixture.endpoint().into(),
                credential_ref: Some("mcp-hub/test-http".into()),
                enabled: true,
                timeout_ms: 5_000,
                allow_insecure_localhost: true,
            })
            .unwrap();
        state.config_store.save(&config).unwrap();

        let (refresh, _) = state
            .handle(RpcRequest::ServerRefresh {
                server_id: "http-fixture".into(),
            })
            .await;
        assert!(refresh.error.is_none(), "{:?}", refresh.error);

        let (disabled, _) = state
            .handle(RpcRequest::ServerUpdate {
                update: mcp_hub_core::ServerUpdate {
                    server_id: "http-fixture".into(),
                    enabled: Some(false),
                    timeout_ms: None,
                    transport: None,
                },
            })
            .await;
        assert!(disabled.error.is_none(), "{:?}", disabled.error);
        assert_eq!(disabled.result.unwrap()["session_cleared"], true);

        let (call, _) = state
            .handle(RpcRequest::ToolCall {
                reference: "http-fixture/fixture_search".into(),
                arguments: json!({"query": "guide"}),
                approved: true,
                budget: None,
            })
            .await;
        assert_eq!(
            call.error.as_ref().map(HubError::code),
            Some(HubErrorCode::ServerUnavailable)
        );
        assert!(call.error.unwrap().message().contains("disabled"));

        let (refresh, _) = state
            .handle(RpcRequest::ServerRefresh {
                server_id: "http-fixture".into(),
            })
            .await;
        assert_eq!(
            refresh.error.as_ref().map(HubError::code),
            Some(HubErrorCode::InvalidArguments)
        );
        assert!(refresh.error.unwrap().message().contains("disabled"));

        fixture.stop().await.unwrap();
    }

    #[tokio::test]
    async fn credential_injection_does_not_leak_to_daemon_files() {
        let daemon_root = tempfile::tempdir().unwrap();
        let fixture_root = tempfile::tempdir().unwrap();
        let request_log = fixture_root.path().join("requests.log");
        let fixture = mcp_hub_fixture::spawn_http(
            mcp_hub_fixture::Fixture::new("http-fixture", 3).with_request_log(&request_log),
            SENTINEL,
            "127.0.0.1:0".parse().unwrap(),
            mcp_hub_fixture::HttpAuthMode::Validate,
            false,
        )
        .await
        .unwrap();

        let secrets = Arc::new(MemorySecretStore::default());
        secrets.set("mcp-hub/test-http", SENTINEL).unwrap();
        let state = AppState::open_with_secrets(daemon_root.path(), secrets).unwrap();
        let config = ServerConfig::Http {
            id: "http-fixture".into(),
            url: fixture.endpoint().into(),
            credential_ref: Some("mcp-hub/test-http".into()),
            enabled: true,
            timeout_ms: 5_000,
            allow_insecure_localhost: true,
        };
        let mut config_file = Config::default();
        config_file.upsert_server(config).unwrap();
        state.config_store.save(&config_file).unwrap();

        let (refresh_reply, _) = state
            .handle(RpcRequest::ServerRefresh {
                server_id: "http-fixture".into(),
            })
            .await;
        assert!(refresh_reply.error.is_none(), "{:?}", refresh_reply.error);
        assert_eq!(refresh_reply.result.unwrap()["tools"], 3);

        let (search_reply, _) = state
            .handle(RpcRequest::ToolCall {
                reference: "http-fixture/fixture_search".into(),
                arguments: json!({"query": "guide"}),
                approved: true,
                budget: None,
            })
            .await;
        assert!(search_reply.error.is_none(), "{:?}", search_reply.error);
        assert_eq!(
            search_reply.result.unwrap()["preview"]["matches"][0],
            "fixture://guide/start"
        );

        let (large_reply, _) = state
            .handle(RpcRequest::ToolCall {
                reference: "http-fixture/fixture_large".into(),
                arguments: json!({"items": 20_000}),
                approved: true,
                budget: Some(OutputBudget {
                    max_bytes: 1_024,
                    max_items: 2,
                }),
            })
            .await;
        assert!(large_reply.error.is_none(), "{:?}", large_reply.error);
        assert_eq!(large_reply.result.unwrap()["truncated"], true);
        assert!(
            daemon_root
                .path()
                .join("cache")
                .join("results")
                .read_dir()
                .unwrap()
                .next()
                .is_some()
        );

        let demo = state
            .catalog
            .skill_by_selection(&SkillSelection::qualified("http-fixture", "fixture-demo"))
            .unwrap();
        let entry_digest = demo
            .files
            .iter()
            .find(|file| file.uri == demo.entry_uri)
            .and_then(|file| file.sha256.as_deref())
            .unwrap();
        let demo_selector =
            SkillSelection::qualified("http-fixture", "fixture-demo").with_pin(entry_digest);
        let (enable_demo, _) = state
            .handle(RpcRequest::SkillProfileEnable {
                profile: "work".into(),
                skill: demo_selector.to_string(),
            })
            .await;
        assert!(enable_demo.error.is_none());
        let (enable_live, _) = state
            .handle(RpcRequest::SkillProfileEnable {
                profile: "work".into(),
                skill: "http-fixture:fixture-live".into(),
            })
            .await;
        assert!(enable_live.error.is_none());
        let export = fixture_root.path().join("exported");
        let (export_reply, _) = state
            .handle(RpcRequest::SkillExport {
                profile: "work".into(),
                destination: export.to_string_lossy().into_owned(),
            })
            .await;
        assert!(export_reply.error.is_none(), "{:?}", export_reply.error);
        assert!(
            export
                .join("fixture-demo")
                .join("references")
                .join("guide.txt")
                .is_file()
        );
        assert!(
            export
                .join("fixture-live")
                .join("references")
                .join("today.txt")
                .is_file()
        );

        drop(state);
        fixture.stop().await.unwrap();

        let log = std::fs::read_to_string(&request_log).unwrap();
        assert!(log.contains("http:authorized"));
        assert!(log.contains("tools/list"));
        assert!(log.contains("tools/call:fixture_search"));
        assert!(!log.contains(SENTINEL));

        for file in files_under(daemon_root.path()) {
            let bytes = std::fs::read(&file).unwrap();
            assert!(
                !bytes
                    .windows(SENTINEL.len())
                    .any(|window| window == SENTINEL.as_bytes()),
                "sentinel leaked into {}",
                file.display()
            );
        }
    }

    fn files_under(root: &std::path::Path) -> Vec<std::path::PathBuf> {
        let mut files = Vec::new();
        let mut pending = vec![root.to_path_buf()];
        while let Some(directory) = pending.pop() {
            for entry in std::fs::read_dir(directory).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    pending.push(path);
                } else {
                    files.push(path);
                }
            }
        }
        files
    }
}
