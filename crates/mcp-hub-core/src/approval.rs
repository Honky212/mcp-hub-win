use std::fmt::Write as _;
use std::io;

use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::catalog::CatalogStore;
use crate::error::{HubError, HubErrorCode, HubResult};

pub const DEFAULT_APPROVAL_TTL_MS: i64 = 120_000;
const MAX_APPROVAL_TTL_MS: i64 = 10 * 60_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalCaller {
    Cli,
    Gateway,
    Desktop,
}

impl ApprovalCaller {
    fn as_str(self) -> &'static str {
        match self {
            Self::Cli => "cli",
            Self::Gateway => "gateway",
            Self::Desktop => "desktop",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalMethod {
    CliInteractive,
    CliApprovedFlag,
    DesktopInteractive,
}

impl ApprovalMethod {
    fn as_str(self) -> &'static str {
        match self {
            Self::CliInteractive => "cli_interactive",
            Self::CliApprovedFlag => "cli_approved_flag",
            Self::DesktopInteractive => "desktop_interactive",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalVerdict {
    Approve,
    Deny,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalStatus {
    Pending,
    Issued,
    Admitted,
    Denied,
    Consumed,
    Expired,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalOperation {
    pub requester: ApprovalCaller,
    pub server_id: String,
    pub tool_name: String,
    pub arguments_digest: String,
    pub workspace: Option<String>,
    pub profile: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalTicket {
    pub request_id: String,
    pub expires_at_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalGrant {
    pub request_id: String,
    pub token: String,
    pub expires_at_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalDecisionResult {
    pub request_id: String,
    pub status: ApprovalStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires_at_ms: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalAuditEntry {
    pub id: i64,
    pub request_id: String,
    pub at_ms: i64,
    pub event: String,
    pub actor: String,
    pub approval_method: Option<ApprovalMethod>,
    pub server_id: String,
    pub tool_name: String,
    pub arguments_digest: String,
    pub workspace: Option<String>,
    pub profile: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalQueueItem {
    pub request_id: String,
    pub requester: ApprovalCaller,
    pub server_id: String,
    pub tool_name: String,
    pub arguments_digest: String,
    pub workspace: Option<String>,
    pub profile: String,
    pub created_at_ms: i64,
    pub expires_at_ms: i64,
}

pub fn approval_arguments_digest(arguments: &Value) -> String {
    let mut canonical = Vec::new();
    write_canonical_json(arguments, &mut canonical)
        .expect("writing canonical JSON to a byte vector cannot fail");
    hex(&Sha256::digest(canonical))
}

pub fn generate_approval_token() -> String {
    format!(
        "mh_ap1_{}{}",
        Uuid::new_v4().simple(),
        Uuid::new_v4().simple()
    )
}

pub fn approval_token_digest(token: &str) -> String {
    hex(&Sha256::digest(token.as_bytes()))
}

impl CatalogStore {
    pub fn create_approval(
        &self,
        operation: &ApprovalOperation,
        now_ms: i64,
        ttl_ms: i64,
    ) -> HubResult<ApprovalTicket> {
        if !(1..=MAX_APPROVAL_TTL_MS).contains(&ttl_ms) {
            return Err(HubError::new(
                HubErrorCode::InvalidArguments,
                format!("approval lifetime must be between 1 and {MAX_APPROVAL_TTL_MS} ms"),
            ));
        }
        validate_operation(operation)?;
        let request_id = Uuid::new_v4().to_string();
        let expires_at_ms = now_ms.saturating_add(ttl_ms);
        let connection = self.connection().lock().expect("catalog mutex poisoned");
        let transaction = connection.unchecked_transaction()?;
        transaction.execute(
            r#"
            INSERT INTO approval_requests(
                request_id, requester, approval_method, server_id, tool_name,
                arguments_digest, workspace, profile_name, status,
                token_digest, created_at_ms, expires_at_ms
            )
            VALUES (?1, ?2, NULL, ?3, ?4, ?5, ?6, ?7, 'pending', NULL, ?8, ?9)
            "#,
            params![
                request_id,
                operation.requester.as_str(),
                operation.server_id,
                operation.tool_name,
                operation.arguments_digest,
                operation.workspace,
                operation.profile,
                now_ms,
                expires_at_ms
            ],
        )?;
        append_audit(
            &transaction,
            &request_id,
            now_ms,
            "created",
            operation.requester.as_str(),
            None,
            operation,
        )?;
        transaction.commit()?;
        Ok(ApprovalTicket {
            request_id,
            expires_at_ms,
        })
    }

    pub fn decide_approval(
        &self,
        request_id: &str,
        verdict: ApprovalVerdict,
        approver: ApprovalCaller,
        method: ApprovalMethod,
        now_ms: i64,
    ) -> HubResult<ApprovalDecisionResult> {
        validate_approver_method(approver, method)?;
        let connection = self.connection().lock().expect("catalog mutex poisoned");
        let transaction = connection.unchecked_transaction()?;
        let row = load_request(&transaction, request_id)?.ok_or_else(|| {
            HubError::new(
                HubErrorCode::ApprovalInvalid,
                format!("approval request {request_id} does not exist"),
            )
        })?;
        if row.status != "pending" {
            return Err(HubError::new(
                HubErrorCode::ApprovalInvalid,
                format!("approval request {request_id} is already {}", row.status),
            ));
        }
        if now_ms >= row.expires_at_ms {
            expire_request(&transaction, &row, now_ms)?;
            transaction.commit()?;
            return Err(HubError::new(
                HubErrorCode::ApprovalExpired,
                format!("approval request {request_id} has expired"),
            ));
        }
        match verdict {
            ApprovalVerdict::Approve => {
                if approver == ApprovalCaller::Desktop {
                    transaction.execute(
                        r#"
                        UPDATE approval_requests
                        SET status = 'admitted', approval_method = ?2, token_digest = NULL,
                            decided_at_ms = ?3
                        WHERE request_id = ?1 AND status = 'pending'
                        "#,
                        params![request_id, method.as_str(), now_ms],
                    )?;
                    append_audit_with_method(
                        &transaction,
                        request_id,
                        now_ms,
                        "admitted",
                        approver.as_str(),
                        Some(method),
                        &row.operation,
                    )?;
                    transaction.commit()?;
                    Ok(ApprovalDecisionResult {
                        request_id: request_id.into(),
                        status: ApprovalStatus::Admitted,
                        token: None,
                        expires_at_ms: Some(row.expires_at_ms),
                    })
                } else {
                    let token = generate_approval_token();
                    let digest = approval_token_digest(&token);
                    transaction.execute(
                        r#"
                        UPDATE approval_requests
                        SET status = 'issued', approval_method = ?2, token_digest = ?3,
                            decided_at_ms = ?4
                        WHERE request_id = ?1 AND status = 'pending'
                        "#,
                        params![request_id, method.as_str(), digest, now_ms],
                    )?;
                    append_audit_with_method(
                        &transaction,
                        request_id,
                        now_ms,
                        "issued",
                        approver.as_str(),
                        Some(method),
                        &row.operation,
                    )?;
                    transaction.commit()?;
                    Ok(ApprovalDecisionResult {
                        request_id: request_id.into(),
                        status: ApprovalStatus::Issued,
                        token: Some(token),
                        expires_at_ms: Some(row.expires_at_ms),
                    })
                }
            }
            ApprovalVerdict::Deny => {
                transaction.execute(
                    r#"
                    UPDATE approval_requests
                    SET status = 'denied', approval_method = ?2, decided_at_ms = ?3
                    WHERE request_id = ?1 AND status = 'pending'
                    "#,
                    params![request_id, method.as_str(), now_ms],
                )?;
                append_audit_with_method(
                    &transaction,
                    request_id,
                    now_ms,
                    "denied",
                    approver.as_str(),
                    Some(method),
                    &row.operation,
                )?;
                transaction.commit()?;
                Ok(ApprovalDecisionResult {
                    request_id: request_id.into(),
                    status: ApprovalStatus::Denied,
                    token: None,
                    expires_at_ms: None,
                })
            }
        }
    }

    pub fn consume_approval(
        &self,
        token: &str,
        operation: &ApprovalOperation,
        now_ms: i64,
    ) -> HubResult<String> {
        validate_operation(operation)?;
        let digest = approval_token_digest(token);
        let connection = self.connection().lock().expect("catalog mutex poisoned");
        let transaction = connection.unchecked_transaction()?;
        let row = load_request_by_token(&transaction, &digest)?.ok_or_else(|| {
            HubError::new(HubErrorCode::ApprovalInvalid, "approval token is invalid")
        })?;
        if matches!(row.status.as_str(), "pending" | "issued") && now_ms >= row.expires_at_ms {
            expire_request(&transaction, &row, now_ms)?;
            transaction.commit()?;
            return Err(HubError::new(
                HubErrorCode::ApprovalExpired,
                "approval token has expired",
            ));
        }
        if row.status == "consumed" {
            append_rejection(
                &transaction,
                &row,
                now_ms,
                "rejected_reused",
                operation.requester,
            )?;
            transaction.commit()?;
            return Err(HubError::new(
                HubErrorCode::ApprovalInvalid,
                "approval token has already been consumed",
            ));
        }
        if row.status != "issued" {
            return Err(HubError::new(
                HubErrorCode::ApprovalInvalid,
                format!("approval token is {}", row.status),
            ));
        }
        if row.operation != *operation {
            append_rejection(
                &transaction,
                &row,
                now_ms,
                "rejected_mismatch",
                operation.requester,
            )?;
            transaction.commit()?;
            return Err(HubError::new(
                HubErrorCode::ApprovalInvalid,
                "approval token does not match this operation",
            ));
        }
        let changed = transaction.execute(
            r#"
            UPDATE approval_requests
            SET status = 'consumed', consumed_at_ms = ?2
            WHERE request_id = ?1 AND status = 'issued'
            "#,
            params![row.request_id, now_ms],
        )?;
        if changed != 1 {
            return Err(HubError::new(
                HubErrorCode::ApprovalInvalid,
                "approval token could not be consumed",
            ));
        }
        append_audit(
            &transaction,
            &row.request_id,
            now_ms,
            "consumed",
            operation.requester.as_str(),
            Some(method_for_row(&row)),
            operation,
        )?;
        transaction.commit()?;
        Ok(row.request_id)
    }

    pub fn consume_admitted_approval(
        &self,
        request_id: &str,
        operation: &ApprovalOperation,
        now_ms: i64,
    ) -> HubResult<String> {
        validate_operation(operation)?;
        if operation.requester != ApprovalCaller::Gateway {
            return Err(HubError::new(
                HubErrorCode::InvalidArguments,
                "desktop approval admission can only continue a Gateway request",
            ));
        }
        let connection = self.connection().lock().expect("catalog mutex poisoned");
        let transaction = connection.unchecked_transaction()?;
        let row = load_request(&transaction, request_id)?.ok_or_else(|| {
            HubError::new(
                HubErrorCode::ApprovalInvalid,
                "approval request does not exist",
            )
        })?;
        if matches!(row.status.as_str(), "pending" | "issued" | "admitted")
            && now_ms >= row.expires_at_ms
        {
            expire_request(&transaction, &row, now_ms)?;
            transaction.commit()?;
            return Err(HubError::new(
                HubErrorCode::ApprovalExpired,
                "approval request has expired",
            ));
        }
        match row.status.as_str() {
            "pending" => {
                return Err(HubError::new(
                    HubErrorCode::ApprovalPending,
                    "approval request is still pending",
                ));
            }
            "denied" => {
                return Err(HubError::new(
                    HubErrorCode::ApprovalDenied,
                    "approval request was denied",
                ));
            }
            "expired" => {
                return Err(HubError::new(
                    HubErrorCode::ApprovalExpired,
                    "approval request has expired",
                ));
            }
            "consumed" => {
                append_rejection(
                    &transaction,
                    &row,
                    now_ms,
                    "rejected_reused",
                    operation.requester,
                )?;
                transaction.commit()?;
                return Err(HubError::new(
                    HubErrorCode::ApprovalInvalid,
                    "approval request has already been consumed",
                ));
            }
            "issued" => {
                return Err(HubError::new(
                    HubErrorCode::ApprovalInvalid,
                    "approval request issued a CLI token and cannot use desktop admission",
                ));
            }
            "admitted" => {}
            _ => {
                return Err(HubError::new(
                    HubErrorCode::ApprovalInvalid,
                    "approval request has an invalid state",
                ));
            }
        }
        if row.operation != *operation {
            append_rejection(
                &transaction,
                &row,
                now_ms,
                "rejected_mismatch",
                operation.requester,
            )?;
            transaction.commit()?;
            return Err(HubError::new(
                HubErrorCode::ApprovalInvalid,
                "approval admission does not match this operation",
            ));
        }
        let changed = transaction.execute(
            r#"
            UPDATE approval_requests
            SET status = 'consumed', consumed_at_ms = ?2
            WHERE request_id = ?1 AND status = 'admitted'
            "#,
            params![row.request_id, now_ms],
        )?;
        if changed != 1 {
            return Err(HubError::new(
                HubErrorCode::ApprovalInvalid,
                "approval admission could not be consumed",
            ));
        }
        append_audit(
            &transaction,
            &row.request_id,
            now_ms,
            "consumed",
            operation.requester.as_str(),
            Some(method_for_row(&row)),
            operation,
        )?;
        transaction.commit()?;
        Ok(row.request_id)
    }

    pub fn list_pending_approvals(&self, now_ms: i64) -> HubResult<Vec<ApprovalQueueItem>> {
        let connection = self.connection().lock().expect("catalog mutex poisoned");
        let transaction = connection.unchecked_transaction()?;
        expire_overdue_requests(&transaction, now_ms)?;
        let mut statement = transaction.prepare(
            r#"
            SELECT request_id, requester, server_id, tool_name, arguments_digest,
                   workspace, profile_name, created_at_ms, expires_at_ms
            FROM approval_requests
            WHERE status = 'pending'
            ORDER BY created_at_ms ASC, request_id ASC
            "#,
        )?;
        let rows = statement
            .query_map([], |row| {
                let requester = row.get::<_, String>(1)?;
                Ok(ApprovalQueueItem {
                    request_id: row.get(0)?,
                    requester: parse_caller(&requester).ok_or_else(|| {
                        rusqlite::Error::InvalidColumnType(
                            1,
                            "requester".into(),
                            rusqlite::types::Type::Text,
                        )
                    })?,
                    server_id: row.get(2)?,
                    tool_name: row.get(3)?,
                    arguments_digest: row.get(4)?,
                    workspace: row.get(5)?,
                    profile: row.get(6)?,
                    created_at_ms: row.get(7)?,
                    expires_at_ms: row.get(8)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        drop(statement);
        transaction.commit()?;
        Ok(rows)
    }

    pub fn list_approval_audit(&self, limit: usize) -> HubResult<Vec<ApprovalAuditEntry>> {
        if limit == 0 || limit > 500 {
            return Err(HubError::new(
                HubErrorCode::InvalidArguments,
                "approval audit limit must be between 1 and 500",
            ));
        }
        let connection = self.connection().lock().expect("catalog mutex poisoned");
        let mut statement = connection.prepare(
            r#"
            SELECT id, request_id, at_ms, event, actor, approval_method,
                   server_id, tool_name, arguments_digest, workspace, profile_name
            FROM approval_audit
            ORDER BY id DESC
            LIMIT ?1
            "#,
        )?;
        let rows = statement
            .query_map([limit as i64], |row| {
                let method = row.get::<_, Option<String>>(5)?;
                Ok(ApprovalAuditEntry {
                    id: row.get(0)?,
                    request_id: row.get(1)?,
                    at_ms: row.get(2)?,
                    event: row.get(3)?,
                    actor: row.get(4)?,
                    approval_method: method.as_deref().and_then(parse_method),
                    server_id: row.get(6)?,
                    tool_name: row.get(7)?,
                    arguments_digest: row.get(8)?,
                    workspace: row.get(9)?,
                    profile: row.get(10)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }
}

struct StoredRequest {
    request_id: String,
    status: String,
    approval_method: Option<String>,
    expires_at_ms: i64,
    operation: ApprovalOperation,
}

fn load_request(
    transaction: &rusqlite::Transaction<'_>,
    request_id: &str,
) -> HubResult<Option<StoredRequest>> {
    transaction
        .query_row(
            r#"
            SELECT request_id, status, approval_method, expires_at_ms, requester,
                   server_id, tool_name, arguments_digest, workspace, profile_name
            FROM approval_requests
            WHERE request_id = ?1
            "#,
            [request_id],
            stored_request_from_row,
        )
        .optional()
        .map_err(Into::into)
}

fn load_request_by_token(
    transaction: &rusqlite::Transaction<'_>,
    token_digest: &str,
) -> HubResult<Option<StoredRequest>> {
    transaction
        .query_row(
            r#"
            SELECT request_id, status, approval_method, expires_at_ms, requester,
                   server_id, tool_name, arguments_digest, workspace, profile_name
            FROM approval_requests
            WHERE token_digest = ?1
            "#,
            [token_digest],
            stored_request_from_row,
        )
        .optional()
        .map_err(Into::into)
}

fn stored_request_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<StoredRequest> {
    let requester = row.get::<_, String>(4)?;
    Ok(StoredRequest {
        request_id: row.get(0)?,
        status: row.get(1)?,
        approval_method: row.get(2)?,
        expires_at_ms: row.get(3)?,
        operation: ApprovalOperation {
            requester: parse_caller(&requester).ok_or_else(|| {
                rusqlite::Error::InvalidColumnType(
                    4,
                    "requester".into(),
                    rusqlite::types::Type::Text,
                )
            })?,
            server_id: row.get(5)?,
            tool_name: row.get(6)?,
            arguments_digest: row.get(7)?,
            workspace: row.get(8)?,
            profile: row.get(9)?,
        },
    })
}

fn expire_overdue_requests(transaction: &rusqlite::Transaction<'_>, now_ms: i64) -> HubResult<()> {
    let rows = {
        let mut statement = transaction.prepare(
            r#"
            SELECT request_id, status, approval_method, expires_at_ms, requester,
                   server_id, tool_name, arguments_digest, workspace, profile_name
            FROM approval_requests
            WHERE status IN ('pending', 'issued') AND expires_at_ms <= ?1
            ORDER BY request_id
            "#,
        )?;
        statement
            .query_map([now_ms], stored_request_from_row)?
            .collect::<Result<Vec<_>, _>>()?
    };
    for row in rows {
        expire_request(transaction, &row, now_ms)?;
    }
    Ok(())
}

fn expire_request(
    transaction: &rusqlite::Transaction<'_>,
    row: &StoredRequest,
    now_ms: i64,
) -> HubResult<()> {
    transaction.execute(
        "UPDATE approval_requests SET status = 'expired' WHERE request_id = ?1",
        [row.request_id.as_str()],
    )?;
    append_audit_with_method(
        transaction,
        &row.request_id,
        now_ms,
        "expired",
        "daemon",
        row.approval_method.as_deref().and_then(parse_method),
        &row.operation,
    )?;
    Ok(())
}

fn append_rejection(
    transaction: &rusqlite::Transaction<'_>,
    row: &StoredRequest,
    now_ms: i64,
    event: &str,
    actor: ApprovalCaller,
) -> HubResult<()> {
    append_audit(
        transaction,
        &row.request_id,
        now_ms,
        event,
        actor.as_str(),
        row.approval_method.as_deref().and_then(parse_method),
        &row.operation,
    )
}

fn append_audit(
    transaction: &rusqlite::Transaction<'_>,
    request_id: &str,
    at_ms: i64,
    event: &str,
    actor: &str,
    method: Option<ApprovalMethod>,
    operation: &ApprovalOperation,
) -> HubResult<()> {
    transaction.execute(
        r#"
        INSERT INTO approval_audit(
            request_id, at_ms, event, actor, approval_method, server_id,
            tool_name, arguments_digest, workspace, profile_name
        )
        VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
        "#,
        params![
            request_id,
            at_ms,
            event,
            actor,
            method.map(ApprovalMethod::as_str),
            operation.server_id,
            operation.tool_name,
            operation.arguments_digest,
            operation.workspace,
            operation.profile
        ],
    )?;
    Ok(())
}

fn append_audit_with_method(
    transaction: &rusqlite::Transaction<'_>,
    request_id: &str,
    at_ms: i64,
    event: &str,
    actor: &str,
    method: Option<ApprovalMethod>,
    operation: &ApprovalOperation,
) -> HubResult<()> {
    append_audit(
        transaction,
        request_id,
        at_ms,
        event,
        actor,
        method,
        operation,
    )
}

fn validate_operation(operation: &ApprovalOperation) -> HubResult<()> {
    if operation.arguments_digest.len() != 64
        || !operation
            .arguments_digest
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit())
    {
        return Err(HubError::new(
            HubErrorCode::InvalidArguments,
            "approval arguments digest must be a 64-character SHA-256 digest",
        ));
    }
    if operation.server_id.is_empty() || operation.tool_name.is_empty() {
        return Err(HubError::new(
            HubErrorCode::InvalidArguments,
            "approval operation must identify a server and tool",
        ));
    }
    Ok(())
}

fn validate_approver_method(approver: ApprovalCaller, method: ApprovalMethod) -> HubResult<()> {
    let valid = matches!(
        (approver, method),
        (
            ApprovalCaller::Cli,
            ApprovalMethod::CliInteractive | ApprovalMethod::CliApprovedFlag
        ) | (ApprovalCaller::Desktop, ApprovalMethod::DesktopInteractive)
    );
    if !valid {
        return Err(HubError::new(
            HubErrorCode::InvalidArguments,
            "approval method does not match the approving caller",
        ));
    }
    Ok(())
}

fn method_for_row(row: &StoredRequest) -> ApprovalMethod {
    row.approval_method
        .as_deref()
        .and_then(parse_method)
        .unwrap_or(ApprovalMethod::CliInteractive)
}

fn parse_caller(value: &str) -> Option<ApprovalCaller> {
    match value {
        "cli" => Some(ApprovalCaller::Cli),
        "gateway" => Some(ApprovalCaller::Gateway),
        "desktop" => Some(ApprovalCaller::Desktop),
        _ => None,
    }
}

fn parse_method(value: &str) -> Option<ApprovalMethod> {
    match value {
        "cli_interactive" => Some(ApprovalMethod::CliInteractive),
        "cli_approved_flag" => Some(ApprovalMethod::CliApprovedFlag),
        "desktop_interactive" => Some(ApprovalMethod::DesktopInteractive),
        _ => None,
    }
}

fn write_canonical_json(value: &Value, output: &mut Vec<u8>) -> io::Result<()> {
    match value {
        Value::Object(object) => {
            output.push(b'{');
            let mut entries = object.iter().collect::<Vec<_>>();
            entries.sort_by(|left, right| left.0.cmp(right.0));
            for (index, (key, value)) in entries.into_iter().enumerate() {
                if index != 0 {
                    output.push(b',');
                }
                serde_json::to_writer(&mut *output, key).map_err(io::Error::other)?;
                output.push(b':');
                write_canonical_json(value, output)?;
            }
            output.push(b'}');
        }
        Value::Array(values) => {
            output.push(b'[');
            for (index, value) in values.iter().enumerate() {
                if index != 0 {
                    output.push(b',');
                }
                write_canonical_json(value, output)?;
            }
            output.push(b']');
        }
        scalar => serde_json::to_writer(output, scalar).map_err(io::Error::other)?,
    }
    Ok(())
}

fn hex(bytes: &[u8]) -> String {
    let mut encoded = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        write!(&mut encoded, "{byte:02x}").expect("writing hexadecimal to a string cannot fail");
    }
    encoded
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn operation(arguments_digest: &str) -> ApprovalOperation {
        ApprovalOperation {
            requester: ApprovalCaller::Cli,
            server_id: "fixture".into(),
            tool_name: "fixture_write".into(),
            arguments_digest: arguments_digest.into(),
            workspace: Some(r"d:\work".into()),
            profile: "developer".into(),
        }
    }

    fn gateway_operation(arguments_digest: &str) -> ApprovalOperation {
        ApprovalOperation {
            requester: ApprovalCaller::Gateway,
            ..operation(arguments_digest)
        }
    }

    fn grant(store: &CatalogStore, operation: &ApprovalOperation, now_ms: i64) -> String {
        let ticket = store
            .create_approval(operation, now_ms, DEFAULT_APPROVAL_TTL_MS)
            .unwrap();
        store
            .decide_approval(
                &ticket.request_id,
                ApprovalVerdict::Approve,
                ApprovalCaller::Cli,
                ApprovalMethod::CliInteractive,
                now_ms + 1,
            )
            .unwrap()
            .token
            .unwrap()
    }

    #[test]
    fn canonical_arguments_digest_ignores_object_key_order() {
        let left = json!({"z": 1, "a": {"y": 2, "x": 3}});
        let right = json!({"a": {"x": 3, "y": 2}, "z": 1});
        assert_eq!(
            approval_arguments_digest(&left),
            approval_arguments_digest(&right)
        );
    }

    #[test]
    fn approval_is_single_use() {
        let store = CatalogStore::open_in_memory().unwrap();
        let operation = operation(&approval_arguments_digest(&json!({"value": "a"})));
        let token = grant(&store, &operation, 1_000);
        store.consume_approval(&token, &operation, 2_000).unwrap();
        assert_eq!(
            store
                .consume_approval(&token, &operation, 2_001)
                .unwrap_err()
                .code(),
            HubErrorCode::ApprovalInvalid
        );
    }

    #[test]
    fn mismatched_operation_is_rejected_without_consuming_original_token() {
        let store = CatalogStore::open_in_memory().unwrap();
        let operation = operation(&approval_arguments_digest(&json!({"value": "a"})));
        let token = grant(&store, &operation, 1_000);
        let mut changed = operation.clone();
        changed.arguments_digest = approval_arguments_digest(&json!({"value": "b"}));
        assert_eq!(
            store
                .consume_approval(&token, &changed, 2_000)
                .unwrap_err()
                .code(),
            HubErrorCode::ApprovalInvalid
        );
        store.consume_approval(&token, &operation, 2_001).unwrap();
    }

    #[test]
    fn expired_token_is_rejected() {
        let store = CatalogStore::open_in_memory().unwrap();
        let operation = operation(&approval_arguments_digest(&json!({"value": "a"})));
        let token = grant(&store, &operation, 1_000);
        assert_eq!(
            store
                .consume_approval(&token, &operation, 1_000 + DEFAULT_APPROVAL_TTL_MS)
                .unwrap_err()
                .code(),
            HubErrorCode::ApprovalExpired
        );
    }

    #[test]
    fn desktop_approval_admits_without_a_token_and_consumes_once() {
        let store = CatalogStore::open_in_memory().unwrap();
        let operation = gateway_operation(&approval_arguments_digest(&json!({"value": "desktop"})));
        let ticket = store
            .create_approval(&operation, 1_000, DEFAULT_APPROVAL_TTL_MS)
            .unwrap();
        let queue = store.list_pending_approvals(1_500).unwrap();
        assert_eq!(queue.len(), 1);
        assert_eq!(queue[0].request_id, ticket.request_id);

        let decision = store
            .decide_approval(
                &ticket.request_id,
                ApprovalVerdict::Approve,
                ApprovalCaller::Desktop,
                ApprovalMethod::DesktopInteractive,
                2_000,
            )
            .unwrap();
        assert_eq!(decision.status, ApprovalStatus::Admitted);
        assert!(decision.token.is_none());
        store
            .consume_admitted_approval(&ticket.request_id, &operation, 3_000)
            .unwrap();
        assert_eq!(
            store
                .consume_admitted_approval(&ticket.request_id, &operation, 3_001)
                .unwrap_err()
                .code(),
            HubErrorCode::ApprovalInvalid
        );
    }

    #[test]
    fn desktop_continuation_reports_pending_denied_and_mismatch() {
        let store = CatalogStore::open_in_memory().unwrap();
        let operation = gateway_operation(&approval_arguments_digest(&json!({"value": "desktop"})));
        let pending = store
            .create_approval(&operation, 1_000, DEFAULT_APPROVAL_TTL_MS)
            .unwrap();
        assert_eq!(
            store
                .consume_admitted_approval(&pending.request_id, &operation, 2_000)
                .unwrap_err()
                .code(),
            HubErrorCode::ApprovalPending
        );

        store
            .decide_approval(
                &pending.request_id,
                ApprovalVerdict::Approve,
                ApprovalCaller::Desktop,
                ApprovalMethod::DesktopInteractive,
                2_100,
            )
            .unwrap();
        let mut changed = operation.clone();
        changed.arguments_digest = approval_arguments_digest(&json!({"value": "other"}));
        assert_eq!(
            store
                .consume_admitted_approval(&pending.request_id, &changed, 2_200)
                .unwrap_err()
                .code(),
            HubErrorCode::ApprovalInvalid
        );
        store
            .consume_admitted_approval(&pending.request_id, &operation, 2_300)
            .unwrap();

        let denied = store
            .create_approval(&operation, 3_000, DEFAULT_APPROVAL_TTL_MS)
            .unwrap();
        store
            .decide_approval(
                &denied.request_id,
                ApprovalVerdict::Deny,
                ApprovalCaller::Desktop,
                ApprovalMethod::DesktopInteractive,
                3_100,
            )
            .unwrap();
        assert_eq!(
            store
                .consume_admitted_approval(&denied.request_id, &operation, 3_200)
                .unwrap_err()
                .code(),
            HubErrorCode::ApprovalDenied
        );
    }

    #[test]
    fn raw_token_and_arguments_never_enter_the_database() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("state.sqlite3");
        let store = CatalogStore::open(&path).unwrap();
        let secret_argument = "sensitive-argument-sentinel";
        let operation = operation(&approval_arguments_digest(
            &json!({"secret": secret_argument}),
        ));
        let token = grant(&store, &operation, 1_000);
        store.consume_approval(&token, &operation, 2_000).unwrap();
        drop(store);
        let bytes = std::fs::read(path).unwrap();
        assert!(
            !bytes
                .windows(token.len())
                .any(|window| window == token.as_bytes())
        );
        assert!(
            !bytes
                .windows(secret_argument.len())
                .any(|window| window == secret_argument.as_bytes())
        );
    }
}
