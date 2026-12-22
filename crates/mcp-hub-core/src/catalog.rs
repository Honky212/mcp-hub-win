use std::collections::HashSet;
use std::path::Path;
use std::sync::{Arc, Mutex};

use rmcp::model::{Resource, Tool};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::Value;

use crate::error::{HubError, HubErrorCode, HubResult};
use crate::model::{
    CatalogLimits, CatalogSnapshot, EffectDecision, ItemKind, ResourceRecord, SearchHit,
    SearchRequest, SkillRecord, SkillSelection, SkillStatus, ToolRecord,
};

impl CatalogSnapshot {
    pub fn from_mcp(
        server_id: &str,
        tools: Vec<Tool>,
        resources: Vec<Resource>,
        limits: CatalogLimits,
    ) -> HubResult<Self> {
        let total_items = tools.len().saturating_add(resources.len());
        if total_items > limits.max_items {
            return Err(HubError::new(
                HubErrorCode::UpstreamProtocol,
                format!(
                    "server {server_id} catalog has {total_items} entries; limit is {}",
                    limits.max_items
                ),
            ));
        }

        let tool_records = tools
            .into_iter()
            .map(|tool| ToolRecord {
                server_id: server_id.to_owned(),
                name: tool.name.into_owned(),
                description: tool.description.map(|text| text.into_owned()),
                input_schema: serde_json::Value::Object((*tool.input_schema).clone()),
                output_schema: tool
                    .output_schema
                    .map(|schema| serde_json::Value::Object((*schema).clone())),
                read_only_hint: tool
                    .annotations
                    .and_then(|annotations| annotations.read_only_hint),
            })
            .collect::<Vec<_>>();

        let mut seen_uris = HashSet::new();
        let mut resource_records = Vec::new();
        let mut skill_records = Vec::new();
        for resource in resources {
            if !seen_uris.insert(resource.uri.clone()) {
                return Err(HubError::new(
                    HubErrorCode::UpstreamProtocol,
                    format!(
                        "server {server_id} returned duplicate resource {}",
                        resource.uri
                    ),
                ));
            }

            if let Some(name) = skill_name_from_uri(&resource.uri) {
                skill_records.push(SkillRecord {
                    server_id: server_id.to_owned(),
                    name,
                    entry_uri: resource.uri.clone(),
                    description: resource.description.clone(),
                    frontmatter: Value::Null,
                    files: vec![crate::model::SkillFileRecord {
                        uri: resource.uri.clone(),
                        relative_path: "SKILL.md".into(),
                        sha256: None,
                        size: None,
                        name: Some(resource.name.clone()),
                        description: resource.description.clone(),
                        mime_type: resource.mime_type.clone(),
                    }],
                    status: crate::model::SkillStatus::Available,
                    diagnostics: Vec::new(),
                });
            }

            resource_records.push(ResourceRecord {
                server_id: server_id.to_owned(),
                uri: resource.uri,
                name: resource.name,
                description: resource.description,
                mime_type: resource.mime_type,
            });
        }

        let snapshot = Self {
            server_id: server_id.to_owned(),
            tools: tool_records,
            resources: resource_records,
            skills: skill_records,
        };
        let encoded_bytes = serde_json::to_vec(&snapshot)
            .map_err(|error| HubError::new(HubErrorCode::UpstreamProtocol, error.to_string()))?
            .len();
        if encoded_bytes > limits.max_bytes {
            return Err(HubError::new(
                HubErrorCode::UpstreamProtocol,
                format!(
                    "server {server_id} catalog is {encoded_bytes} bytes; limit is {}",
                    limits.max_bytes
                ),
            ));
        }
        Ok(snapshot)
    }

    pub fn merge_extension_skills(
        &mut self,
        mut skills: Vec<SkillRecord>,
        limits: CatalogLimits,
    ) -> HubResult<()> {
        let extension_entries = skills
            .iter()
            .map(|skill| skill.entry_uri.clone())
            .collect::<HashSet<_>>();
        self.skills
            .retain(|skill| !extension_entries.contains(&skill.entry_uri));
        skills.append(&mut self.skills);
        self.skills = skills;
        if self
            .tools
            .len()
            .saturating_add(self.resources.len())
            .saturating_add(self.skills.len())
            > limits.max_items
        {
            return Err(HubError::new(
                HubErrorCode::UpstreamProtocol,
                format!(
                    "server {} catalog exceeds item limit {}",
                    self.server_id, limits.max_items
                ),
            ));
        }
        let bytes = serde_json::to_vec(self)
            .map_err(|error| HubError::new(HubErrorCode::UpstreamProtocol, error.to_string()))?
            .len();
        if bytes > limits.max_bytes {
            return Err(HubError::new(
                HubErrorCode::UpstreamProtocol,
                format!(
                    "server {} catalog exceeds byte limit {}",
                    self.server_id, limits.max_bytes
                ),
            ));
        }
        Ok(())
    }
}

fn skill_name_from_uri(uri: &str) -> Option<String> {
    let path = uri.strip_prefix("skill://")?;
    let name = path.strip_suffix("/SKILL.md")?;
    let name = name.rsplit('/').next()?;
    (!name.is_empty()).then(|| name.to_owned())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerRefreshStatus {
    pub server_id: String,
    pub refreshed_at: String,
    pub stale: bool,
    pub last_error: Option<String>,
    pub last_attempt_ms: Option<i64>,
    pub consecutive_failures: u64,
}

#[derive(Clone)]
pub struct CatalogStore {
    connection: Arc<Mutex<Connection>>,
}

impl CatalogStore {
    pub fn open(path: impl AsRef<Path>) -> HubResult<Self> {
        let path = path.as_ref();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let connection = Connection::open(path)?;
        let store = Self {
            connection: Arc::new(Mutex::new(connection)),
        };
        store.migrate()?;
        Ok(store)
    }

    pub fn open_in_memory() -> HubResult<Self> {
        let connection = Connection::open_in_memory()?;
        let store = Self {
            connection: Arc::new(Mutex::new(connection)),
        };
        store.migrate()?;
        Ok(store)
    }

    fn migrate(&self) -> HubResult<()> {
        let connection = self.connection.lock().expect("catalog mutex poisoned");
        connection.execute_batch(
            r#"
            PRAGMA foreign_keys = ON;
            CREATE TABLE IF NOT EXISTS servers (
                server_id TEXT PRIMARY KEY,
                refreshed_at TEXT NOT NULL,
                stale INTEGER NOT NULL DEFAULT 0,
                last_error TEXT,
                last_attempt_ms INTEGER,
                consecutive_failures INTEGER NOT NULL DEFAULT 0
            );
            CREATE TABLE IF NOT EXISTS catalog_items (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                server_id TEXT NOT NULL,
                kind TEXT NOT NULL,
                stable_key TEXT NOT NULL,
                name TEXT NOT NULL,
                description TEXT,
                payload TEXT NOT NULL,
                UNIQUE(server_id, kind, stable_key)
            );
            CREATE VIRTUAL TABLE IF NOT EXISTS catalog_fts USING fts5(
                name,
                description,
                tokenize = 'unicode61 remove_diacritics 2'
            );
            CREATE TABLE IF NOT EXISTS policy_rules (
                pattern TEXT PRIMARY KEY,
                decision TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS policy_profiles (
                name TEXT PRIMARY KEY COLLATE NOCASE,
                default_decision TEXT NOT NULL,
                built_in INTEGER NOT NULL DEFAULT 0
            );
            CREATE TABLE IF NOT EXISTS policy_profile_rules (
                profile_name TEXT NOT NULL,
                pattern TEXT NOT NULL,
                decision TEXT NOT NULL,
                PRIMARY KEY(profile_name, pattern),
                FOREIGN KEY(profile_name) REFERENCES policy_profiles(name) ON DELETE CASCADE
            );
            CREATE TABLE IF NOT EXISTS workspace_bindings (
                path_key TEXT PRIMARY KEY,
                path_display TEXT NOT NULL,
                profile_name TEXT NOT NULL,
                FOREIGN KEY(profile_name) REFERENCES policy_profiles(name) ON DELETE RESTRICT
            );
            CREATE TABLE IF NOT EXISTS approval_requests (
                request_id TEXT PRIMARY KEY,
                requester TEXT NOT NULL,
                approval_method TEXT,
                server_id TEXT NOT NULL,
                tool_name TEXT NOT NULL,
                arguments_digest TEXT NOT NULL,
                workspace TEXT,
                profile_name TEXT NOT NULL,
                status TEXT NOT NULL,
                token_digest TEXT,
                created_at_ms INTEGER NOT NULL,
                expires_at_ms INTEGER NOT NULL,
                decided_at_ms INTEGER,
                consumed_at_ms INTEGER
            );
            CREATE TABLE IF NOT EXISTS approval_audit (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                request_id TEXT NOT NULL,
                at_ms INTEGER NOT NULL,
                event TEXT NOT NULL,
                actor TEXT NOT NULL,
                approval_method TEXT,
                server_id TEXT NOT NULL,
                tool_name TEXT NOT NULL,
                arguments_digest TEXT NOT NULL,
                workspace TEXT,
                profile_name TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS stats (
                key TEXT PRIMARY KEY,
                value INTEGER NOT NULL DEFAULT 0
            );
            "#,
        )?;
        ensure_column(
            &connection,
            "servers",
            "last_attempt_ms",
            "ALTER TABLE servers ADD COLUMN last_attempt_ms INTEGER",
        )?;
        ensure_column(
            &connection,
            "servers",
            "consecutive_failures",
            "ALTER TABLE servers ADD COLUMN consecutive_failures INTEGER NOT NULL DEFAULT 0",
        )?;
        connection.execute_batch(
            r#"
            INSERT OR IGNORE INTO policy_profiles(name, default_decision, built_in)
            VALUES
                ('default', 'confirm', 1),
                ('readonly', 'deny', 1),
                ('developer', 'confirm', 1),
                ('deploy', 'deny', 1);
            INSERT OR IGNORE INTO policy_profile_rules(profile_name, pattern, decision)
            SELECT 'default', pattern, decision FROM policy_rules;
            "#,
        )?;
        Ok(())
    }

    pub(crate) fn connection(&self) -> &Mutex<Connection> {
        &self.connection
    }

    pub fn replace_server_snapshot(
        &self,
        server_id: &str,
        snapshot: &CatalogSnapshot,
    ) -> HubResult<()> {
        if server_id != snapshot.server_id {
            return Err(HubError::new(
                HubErrorCode::InvalidArguments,
                "snapshot server id does not match replacement target",
            ));
        }
        let mut connection = self.connection.lock().expect("catalog mutex poisoned");
        let transaction = connection.transaction()?;
        let existing_ids = {
            let mut statement =
                transaction.prepare("SELECT id FROM catalog_items WHERE server_id = ?1")?;
            statement
                .query_map([server_id], |row| row.get::<_, i64>(0))?
                .collect::<Result<Vec<_>, _>>()?
        };
        for id in existing_ids {
            transaction.execute("DELETE FROM catalog_fts WHERE rowid = ?1", [id])?;
        }
        transaction.execute(
            "DELETE FROM catalog_items WHERE server_id = ?1",
            [server_id],
        )?;

        for tool in &snapshot.tools {
            insert_item(
                &transaction,
                server_id,
                ItemKind::Tool,
                &tool.name,
                &tool.name,
                tool.description.as_deref(),
                tool,
            )?;
        }
        for resource in &snapshot.resources {
            insert_item(
                &transaction,
                server_id,
                ItemKind::Resource,
                &resource.uri,
                &resource.name,
                resource.description.as_deref(),
                resource,
            )?;
        }
        for skill in &snapshot.skills {
            insert_item(
                &transaction,
                server_id,
                ItemKind::Skill,
                &skill.entry_uri,
                &skill.name,
                skill.description.as_deref(),
                skill,
            )?;
        }
        transaction.execute(
            r#"
            INSERT INTO servers(
                server_id,
                refreshed_at,
                stale,
                last_error,
                last_attempt_ms,
                consecutive_failures
            )
            VALUES (?1, ?2, 0, NULL, ?3, 0)
            ON CONFLICT(server_id) DO UPDATE SET
                refreshed_at = excluded.refreshed_at,
                stale = 0,
                last_error = NULL,
                last_attempt_ms = excluded.last_attempt_ms,
                consecutive_failures = 0
            "#,
            params![
                server_id,
                chrono::Utc::now().to_rfc3339(),
                chrono::Utc::now().timestamp_millis()
            ],
        )?;
        transaction.commit()?;
        Ok(())
    }

    pub fn mark_server_failed(&self, server_id: &str, message: &str) -> HubResult<()> {
        let connection = self.connection.lock().expect("catalog mutex poisoned");
        let message = message.chars().take(2_048).collect::<String>();
        connection.execute(
            r#"
            INSERT INTO servers(
                server_id,
                refreshed_at,
                stale,
                last_error,
                last_attempt_ms,
                consecutive_failures
            )
            VALUES (?1, ?2, 1, ?3, ?4, 1)
            ON CONFLICT(server_id) DO UPDATE SET
                refreshed_at = excluded.refreshed_at,
                stale = 1,
                last_error = excluded.last_error,
                last_attempt_ms = excluded.last_attempt_ms,
                consecutive_failures = servers.consecutive_failures + 1
            "#,
            params![
                server_id,
                chrono::Utc::now().to_rfc3339(),
                message,
                chrono::Utc::now().timestamp_millis()
            ],
        )?;
        Ok(())
    }

    pub fn remove_server(&self, server_id: &str) -> HubResult<()> {
        let mut connection = self.connection.lock().expect("catalog mutex poisoned");
        let transaction = connection.transaction()?;
        let existing_ids = {
            let mut statement =
                transaction.prepare("SELECT id FROM catalog_items WHERE server_id = ?1")?;
            statement
                .query_map([server_id], |row| row.get::<_, i64>(0))?
                .collect::<Result<Vec<_>, _>>()?
        };
        for id in existing_ids {
            transaction.execute("DELETE FROM catalog_fts WHERE rowid = ?1", [id])?;
        }
        transaction.execute(
            "DELETE FROM catalog_items WHERE server_id = ?1",
            [server_id],
        )?;
        transaction.execute("DELETE FROM servers WHERE server_id = ?1", [server_id])?;
        transaction.commit()?;
        Ok(())
    }

    pub fn search(&self, request: &SearchRequest) -> HubResult<Vec<SearchHit>> {
        if request.query.trim().is_empty() {
            return Err(HubError::new(
                HubErrorCode::InvalidArguments,
                "search query must not be empty",
            ));
        }
        if request.limit == 0 || request.limit > 100 {
            return Err(HubError::new(
                HubErrorCode::InvalidArguments,
                "search limit must be between 1 and 100",
            ));
        }

        let kind_filter = if request.kinds.is_empty() {
            None
        } else {
            Some(serde_json::to_string(&request.kinds)?)
        };
        let fts_query = format!("\"{}\"", request.query.replace('"', "\"\""));
        let connection = self.connection.lock().expect("catalog mutex poisoned");
        let sql = match kind_filter {
            Some(_) => {
                r#"
                SELECT c.kind, c.server_id, c.stable_key, c.name, c.description
                FROM catalog_fts
                JOIN catalog_items c ON c.id = catalog_fts.rowid
                WHERE catalog_fts MATCH ?1
                  AND c.kind IN (SELECT value FROM json_each(?3))
                ORDER BY bm25(catalog_fts), c.name COLLATE NOCASE
                LIMIT ?2
                "#
            }
            None => {
                r#"
                SELECT c.kind, c.server_id, c.stable_key, c.name, c.description
                FROM catalog_fts
                JOIN catalog_items c ON c.id = catalog_fts.rowid
                WHERE catalog_fts MATCH ?1
                ORDER BY bm25(catalog_fts), c.name COLLATE NOCASE
                LIMIT ?2
                "#
            }
        };
        let mut statement = connection.prepare(sql)?;
        let map_row = |row: &rusqlite::Row<'_>| -> rusqlite::Result<SearchHit> {
            let kind: String = row.get(0)?;
            Ok(SearchHit {
                kind: parse_kind(&kind).unwrap_or(ItemKind::Tool),
                reference: format!("{}/{}", row.get::<_, String>(1)?, row.get::<_, String>(2)?),
                server_id: row.get(1)?,
                name: row.get(3)?,
                description: row.get(4)?,
            })
        };
        let rows = if let Some(kinds) = kind_filter {
            statement
                .query_map(params![fts_query, request.limit as i64, kinds], map_row)?
                .collect::<Result<Vec<_>, _>>()?
        } else {
            statement
                .query_map(params![fts_query, request.limit as i64], map_row)?
                .collect::<Result<Vec<_>, _>>()?
        };
        Ok(rows)
    }

    pub fn inspect_tool(&self, server_id: &str, name: &str) -> HubResult<ToolRecord> {
        let connection = self.connection.lock().expect("catalog mutex poisoned");
        let payload: Option<String> = connection
            .query_row(
                r#"
                SELECT payload FROM catalog_items
                WHERE server_id = ?1 AND kind = 'tool' AND stable_key = ?2
                "#,
                params![server_id, name],
                |row| row.get(0),
            )
            .optional()?;
        let payload = payload.ok_or_else(|| {
            HubError::new(
                HubErrorCode::InvalidArguments,
                format!("unknown tool {server_id}/{name}"),
            )
        })?;
        serde_json::from_str(&payload).map_err(Into::into)
    }

    pub fn inspect_reference(&self, reference: &str) -> HubResult<Value> {
        let (server_id, key) = reference.split_once('/').ok_or_else(|| {
            HubError::new(
                HubErrorCode::InvalidArguments,
                "reference must have the form server/item",
            )
        })?;
        let connection = self.connection.lock().expect("catalog mutex poisoned");
        let payload: Option<String> = connection
            .query_row(
                r#"
                SELECT payload FROM catalog_items
                WHERE server_id = ?1 AND stable_key = ?2
                ORDER BY CASE kind WHEN 'tool' THEN 0 WHEN 'resource' THEN 1 ELSE 2 END
                LIMIT 1
                "#,
                params![server_id, key],
                |row| row.get(0),
            )
            .optional()?;
        let payload = payload.ok_or_else(|| {
            HubError::new(
                HubErrorCode::InvalidArguments,
                format!("unknown reference {reference}"),
            )
        })?;
        serde_json::from_str(&payload).map_err(Into::into)
    }

    pub fn resources_for_server(&self, server_id: &str) -> HubResult<Vec<ResourceRecord>> {
        let connection = self.connection.lock().expect("catalog mutex poisoned");
        let mut statement = connection.prepare(
            r#"
            SELECT payload FROM catalog_items
            WHERE server_id = ?1 AND kind = 'resource'
            ORDER BY stable_key COLLATE NOCASE
            "#,
        )?;
        let payloads = statement
            .query_map([server_id], |row| row.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?;
        payloads
            .into_iter()
            .map(|payload| serde_json::from_str(&payload).map_err(Into::into))
            .collect()
    }

    pub fn skill_by_selection(&self, selection: &SkillSelection) -> HubResult<SkillRecord> {
        let connection = self.connection.lock().expect("catalog mutex poisoned");
        let payloads = if let Some(server_id) = &selection.server {
            let mut statement = connection.prepare(
                r#"
                SELECT payload FROM catalog_items
                WHERE kind = 'skill' AND server_id = ?1
                  AND name = ?2 COLLATE NOCASE
                ORDER BY server_id COLLATE NOCASE
                "#,
            )?;
            statement
                .query_map(params![server_id, selection.name], |row| {
                    row.get::<_, String>(0)
                })?
                .collect::<Result<Vec<_>, _>>()?
        } else {
            let mut statement = connection.prepare(
                r#"
                SELECT payload FROM catalog_items
                WHERE kind = 'skill' AND name = ?1 COLLATE NOCASE
                ORDER BY server_id COLLATE NOCASE
                "#,
            )?;
            statement
                .query_map([selection.name.as_str()], |row| row.get::<_, String>(0))?
                .collect::<Result<Vec<_>, _>>()?
        };
        if payloads.is_empty() {
            return Err(HubError::new(
                HubErrorCode::InvalidArguments,
                format!("unknown skill {}", selection.name),
            ));
        }
        if payloads.len() > 1 {
            return Err(HubError::new(
                HubErrorCode::SkillConflict,
                format!(
                    "skill {} exists on multiple servers; qualify it as server:skill",
                    selection.name
                ),
            ));
        }
        let skill: SkillRecord = serde_json::from_str(&payloads[0])?;
        if skill.status == SkillStatus::Conflict {
            return Err(HubError::new(
                HubErrorCode::SkillConflict,
                format!(
                    "skill {}/{} has conflicting manifests: {}",
                    skill.server_id,
                    skill.name,
                    skill.diagnostics.join("; ")
                ),
            ));
        }
        if let Some(pin) = &selection.sha256 {
            let entry = skill
                .files
                .iter()
                .find(|file| file.uri == skill.entry_uri)
                .ok_or_else(|| {
                    HubError::new(
                        HubErrorCode::SkillConflict,
                        format!(
                            "skill {}/{} does not declare an entry digest",
                            skill.server_id, skill.name
                        ),
                    )
                })?;
            let actual = entry.sha256.as_deref().ok_or_else(|| {
                HubError::new(
                    HubErrorCode::SkillConflict,
                    format!(
                        "skill {}/{} does not declare an entry digest",
                        skill.server_id, skill.name
                    ),
                )
            })?;
            if !actual.eq_ignore_ascii_case(pin) {
                return Err(HubError::new(
                    HubErrorCode::SkillConflict,
                    format!(
                        "skill {}/{} entry digest does not match pin",
                        skill.server_id, skill.name
                    ),
                ));
            }
        }
        Ok(skill)
    }

    pub fn skill_by_name(&self, name: &str) -> HubResult<Option<SkillRecord>> {
        match self.skill_by_selection(&SkillSelection::new(name)) {
            Ok(skill) => Ok(Some(skill)),
            Err(error)
                if error.code() == HubErrorCode::InvalidArguments
                    && error.message().starts_with("unknown skill ") =>
            {
                Ok(None)
            }
            Err(error) => Err(error),
        }
    }

    pub fn set_policy(&self, pattern: &str, decision: EffectDecision) -> HubResult<()> {
        crate::policy::validate_policy_pattern(pattern)?;
        let connection = self.connection.lock().expect("catalog mutex poisoned");
        let transaction = connection.unchecked_transaction()?;
        transaction.execute(
            r#"
            INSERT INTO policy_profile_rules(profile_name, pattern, decision)
            VALUES ('default', ?1, ?2)
            ON CONFLICT(profile_name, pattern) DO UPDATE SET decision = excluded.decision
            "#,
            params![pattern, decision_as_str(decision)],
        )?;
        transaction.execute(
            r#"
            INSERT INTO policy_rules(pattern, decision) VALUES (?1, ?2)
            ON CONFLICT(pattern) DO UPDATE SET decision = excluded.decision
            "#,
            params![pattern, decision_as_str(decision)],
        )?;
        transaction.commit()?;
        Ok(())
    }

    pub fn policy_rules(&self) -> HubResult<Vec<(String, EffectDecision)>> {
        let connection = self.connection.lock().expect("catalog mutex poisoned");
        let mut statement = connection.prepare(
            r#"
            SELECT pattern, decision
            FROM policy_profile_rules
            WHERE profile_name = 'default'
            ORDER BY pattern COLLATE NOCASE
            "#,
        )?;
        let rows = statement
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows
            .into_iter()
            .filter_map(|(pattern, decision)| {
                parse_decision(&decision).map(|decision| (pattern, decision))
            })
            .collect())
    }

    pub fn increment_stat(&self, key: &str, amount: u64) -> HubResult<()> {
        let connection = self.connection.lock().expect("catalog mutex poisoned");
        connection.execute(
            r#"
            INSERT INTO stats(key, value) VALUES (?1, ?2)
            ON CONFLICT(key) DO UPDATE SET value = value + excluded.value
            "#,
            params![key, amount as i64],
        )?;
        Ok(())
    }

    pub fn stats(&self) -> HubResult<std::collections::BTreeMap<String, u64>> {
        let connection = self.connection.lock().expect("catalog mutex poisoned");
        let mut statement = connection.prepare("SELECT key, value FROM stats ORDER BY key")?;
        let rows = statement
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)?.max(0) as u64,
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows.into_iter().collect())
    }

    pub fn catalog_bytes(&self) -> HubResult<u64> {
        let connection = self.connection.lock().expect("catalog mutex poisoned");
        let bytes: i64 = connection.query_row(
            "SELECT COALESCE(SUM(octet_length(payload)), 0) FROM catalog_items",
            [],
            |row| row.get(0),
        )?;
        Ok(bytes.max(0) as u64)
    }

    pub fn server_count(&self) -> HubResult<usize> {
        let connection = self.connection.lock().expect("catalog mutex poisoned");
        let count: i64 =
            connection.query_row("SELECT COUNT(*) FROM servers", [], |row| row.get(0))?;
        Ok(count.max(0) as usize)
    }

    pub fn server_status(&self, server_id: &str) -> HubResult<Option<ServerRefreshStatus>> {
        let connection = self.connection.lock().expect("catalog mutex poisoned");
        connection
            .query_row(
                r#"
                SELECT
                    server_id,
                    refreshed_at,
                    stale,
                    last_error,
                    last_attempt_ms,
                    consecutive_failures
                FROM servers
                WHERE server_id = ?1
                "#,
                [server_id],
                |row| {
                    Ok(ServerRefreshStatus {
                        server_id: row.get(0)?,
                        refreshed_at: row.get(1)?,
                        stale: row.get::<_, i64>(2)? != 0,
                        last_error: row.get(3)?,
                        last_attempt_ms: row.get(4)?,
                        consecutive_failures: row.get::<_, i64>(5)?.max(0) as u64,
                    })
                },
            )
            .optional()
            .map_err(Into::into)
    }

    pub fn item_count(&self, kind: ItemKind) -> HubResult<u64> {
        let connection = self.connection.lock().expect("catalog mutex poisoned");
        let count: i64 = connection.query_row(
            "SELECT COUNT(*) FROM catalog_items WHERE kind = ?1",
            [kind_as_str(kind)],
            |row| row.get(0),
        )?;
        Ok(count.max(0) as u64)
    }
}

fn insert_item<T: serde::Serialize>(
    transaction: &rusqlite::Transaction<'_>,
    server_id: &str,
    kind: ItemKind,
    stable_key: &str,
    name: &str,
    description: Option<&str>,
    payload: &T,
) -> HubResult<()> {
    let encoded = serde_json::to_string(payload)?;
    transaction.execute(
        r#"
        INSERT INTO catalog_items(server_id, kind, stable_key, name, description, payload)
        VALUES (?1, ?2, ?3, ?4, ?5, ?6)
        "#,
        params![
            server_id,
            kind_as_str(kind),
            stable_key,
            name,
            description,
            encoded
        ],
    )?;
    let id = transaction.last_insert_rowid();
    transaction.execute(
        "INSERT INTO catalog_fts(rowid, name, description) VALUES (?1, ?2, ?3)",
        params![id, name, description],
    )?;
    Ok(())
}

fn ensure_column(
    connection: &Connection,
    table: &str,
    column: &str,
    migration: &str,
) -> HubResult<()> {
    let mut statement = connection.prepare(&format!("PRAGMA table_info({table})"))?;
    let columns = statement
        .query_map([], |row| row.get::<_, String>(1))?
        .collect::<Result<HashSet<_>, _>>()?;
    if !columns.contains(column) {
        connection.execute_batch(migration)?;
    }
    Ok(())
}

fn kind_as_str(kind: ItemKind) -> &'static str {
    match kind {
        ItemKind::Tool => "tool",
        ItemKind::Resource => "resource",
        ItemKind::Skill => "skill",
    }
}

fn parse_kind(kind: &str) -> Option<ItemKind> {
    match kind {
        "tool" => Some(ItemKind::Tool),
        "resource" => Some(ItemKind::Resource),
        "skill" => Some(ItemKind::Skill),
        _ => None,
    }
}

fn decision_as_str(decision: EffectDecision) -> &'static str {
    match decision {
        EffectDecision::Allow => "allow",
        EffectDecision::Confirm => "confirm",
        EffectDecision::Deny => "deny",
    }
}

fn parse_decision(decision: &str) -> Option<EffectDecision> {
    match decision {
        "allow" => Some(EffectDecision::Allow),
        "confirm" => Some(EffectDecision::Confirm),
        "deny" => Some(EffectDecision::Deny),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::SearchRequest;

    #[test]
    fn extracts_skill_names_from_skill_resources() {
        assert_eq!(
            skill_name_from_uri("skill://fixture-demo/SKILL.md").as_deref(),
            Some("fixture-demo")
        );
        assert_eq!(skill_name_from_uri("file:///tmp/SKILL.md"), None);
    }

    fn snapshot() -> CatalogSnapshot {
        CatalogSnapshot {
            server_id: "docs".into(),
            tools: vec![ToolRecord {
                server_id: "docs".into(),
                name: "search_openapi".into(),
                description: Some("Search the OpenAI documentation".into()),
                input_schema: serde_json::json!({"type": "object"}),
                output_schema: None,
                read_only_hint: Some(true),
            }],
            resources: Vec::new(),
            skills: Vec::new(),
        }
    }

    #[test]
    fn refresh_failures_are_counted_and_success_resets_backoff_state() {
        let store = CatalogStore::open_in_memory().unwrap();
        store.replace_server_snapshot("docs", &snapshot()).unwrap();
        store
            .mark_server_failed("docs", "remote unavailable")
            .unwrap();
        store
            .mark_server_failed("docs", "still unavailable")
            .unwrap();

        let failed = store.server_status("docs").unwrap().unwrap();
        assert!(failed.stale);
        assert_eq!(failed.consecutive_failures, 2);
        assert_eq!(failed.last_error.as_deref(), Some("still unavailable"));
        assert!(failed.last_attempt_ms.is_some());

        store.replace_server_snapshot("docs", &snapshot()).unwrap();
        let recovered = store.server_status("docs").unwrap().unwrap();
        assert!(!recovered.stale);
        assert_eq!(recovered.consecutive_failures, 0);
        assert_eq!(recovered.last_error, None);
    }

    #[test]
    fn search_is_case_insensitive_and_kind_filtered() {
        let store = CatalogStore::open_in_memory().unwrap();
        store.replace_server_snapshot("docs", &snapshot()).unwrap();
        let hits = store.search(&SearchRequest::tools("OPENAPI", 20)).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].reference, "docs/search_openapi");
        assert!(
            store
                .search(&SearchRequest {
                    query: "OPENAPI".into(),
                    kinds: vec![ItemKind::Skill],
                    limit: 20
                })
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn inspect_returns_only_requested_tool() {
        let store = CatalogStore::open_in_memory().unwrap();
        store.replace_server_snapshot("docs", &snapshot()).unwrap();
        let tool = store.inspect_tool("docs", "search_openapi").unwrap();
        assert_eq!(tool.name, "search_openapi");
    }

    fn skill_snapshot(server_id: &str, digest: char) -> CatalogSnapshot {
        let entry_uri = "skill://shared/SKILL.md".to_owned();
        CatalogSnapshot {
            server_id: server_id.into(),
            tools: Vec::new(),
            resources: Vec::new(),
            skills: vec![SkillRecord {
                server_id: server_id.into(),
                name: "shared".into(),
                entry_uri: entry_uri.clone(),
                description: Some("shared skill".into()),
                frontmatter: serde_json::json!({"name": "shared"}),
                files: vec![crate::model::SkillFileRecord {
                    uri: entry_uri,
                    relative_path: "SKILL.md".into(),
                    sha256: Some(digest.to_string().repeat(64)),
                    size: Some(10),
                    name: Some("SKILL.md".into()),
                    description: None,
                    mime_type: Some("text/markdown".into()),
                }],
                status: SkillStatus::Available,
                diagnostics: Vec::new(),
            }],
        }
    }

    #[test]
    fn skill_selection_rejects_ambiguous_names_and_enforces_pins() {
        let store = CatalogStore::open_in_memory().unwrap();
        store
            .replace_server_snapshot("alpha", &skill_snapshot("alpha", 'a'))
            .unwrap();
        store
            .replace_server_snapshot("beta", &skill_snapshot("beta", 'b'))
            .unwrap();

        let ambiguous = store
            .skill_by_selection(&SkillSelection::new("shared"))
            .unwrap_err();
        assert_eq!(ambiguous.code(), HubErrorCode::SkillConflict);

        let qualified = SkillSelection::qualified("alpha", "shared");
        assert_eq!(
            store.skill_by_selection(&qualified).unwrap().server_id,
            "alpha"
        );

        let pinned = SkillSelection::qualified("alpha", "shared").with_pin("a".repeat(64));
        assert_eq!(
            store.skill_by_selection(&pinned).unwrap().server_id,
            "alpha"
        );
        let mismatch = SkillSelection::qualified("alpha", "shared").with_pin("b".repeat(64));
        assert_eq!(
            store.skill_by_selection(&mismatch).unwrap_err().code(),
            HubErrorCode::SkillConflict
        );
    }
}
