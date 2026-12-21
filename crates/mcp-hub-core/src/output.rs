use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::error::{HubError, HubErrorCode, HubResult};
use crate::model::{EffectDecision, OutputBudget, RAW_RESULT_LIMIT_BYTES, ResultEnvelope};
use crate::policy::PolicyEngine;
use crate::server::ConnectedServer;

pub fn bound_json(
    value: Value,
    budget: OutputBudget,
    cache_dir: &Path,
) -> HubResult<ResultEnvelope<Value>> {
    let budget = budget.validate()?;
    let complete_bytes = serde_json::to_vec(&value)?;
    if complete_bytes.len() > RAW_RESULT_LIMIT_BYTES {
        return Err(HubError::new(
            HubErrorCode::ResultTooLarge,
            format!(
                "complete result is {} bytes; maximum is {RAW_RESULT_LIMIT_BYTES}",
                complete_bytes.len()
            ),
        ));
    }

    if let Ok(envelope) = finish_envelope(value.clone(), false, None, budget.max_bytes) {
        return Ok(envelope);
    }

    fs::create_dir_all(cache_dir)?;
    let digest = Sha256::digest(&complete_bytes);
    let path = cache_dir.join(format!("{digest:x}.json"));
    if !path.exists() {
        let temporary = cache_dir.join(format!("{digest:x}.json.tmp"));
        fs::write(&temporary, &complete_bytes)?;
        if path.exists() {
            fs::remove_file(&temporary)?;
        } else {
            fs::rename(&temporary, &path)?;
        }
    }

    let preview = prune_json(value, budget.max_items);
    if let Ok(envelope) =
        finish_envelope(preview.clone(), true, Some(path.clone()), budget.max_bytes)
    {
        return Ok(envelope);
    }

    let compact = String::from_utf8_lossy(&complete_bytes).into_owned();
    let mut low = 0usize;
    let mut high = compact.chars().count();
    let mut best = None;
    while low <= high {
        let middle = low + (high - low) / 2;
        let mut candidate: String = compact.chars().take(middle).collect();
        if middle < compact.chars().count() {
            candidate.push_str("\n[truncated]");
        }
        if let Ok(envelope) = finish_envelope(
            Value::String(candidate),
            true,
            Some(path.clone()),
            budget.max_bytes,
        ) {
            best = Some(envelope);
            low = middle.saturating_add(1);
        } else if middle == 0 {
            break;
        } else {
            high = middle - 1;
        }
    }
    best.ok_or_else(|| {
        HubError::new(
            HubErrorCode::ResultTooLarge,
            format!(
                "max_bytes {} is too small to encode truncation metadata",
                budget.max_bytes
            ),
        )
    })
}

fn prune_json(value: Value, max_items: usize) -> Value {
    match value {
        Value::Array(items) => Value::Array(
            items
                .into_iter()
                .take(max_items)
                .map(|item| prune_json(item, max_items))
                .collect(),
        ),
        Value::Object(object) => Value::Object(
            object
                .into_iter()
                .map(|(key, value)| (key, prune_json(value, max_items)))
                .collect(),
        ),
        other => other,
    }
}

fn finish_envelope(
    preview: Value,
    truncated: bool,
    full_result_path: Option<PathBuf>,
    max_bytes: usize,
) -> HubResult<ResultEnvelope<Value>> {
    let mut envelope = ResultEnvelope {
        preview,
        truncated,
        full_result_path,
        model_visible_bytes: 0,
    };
    for _ in 0..4 {
        let bytes = serde_json::to_vec(&envelope)?.len();
        if bytes == envelope.model_visible_bytes {
            break;
        }
        envelope.model_visible_bytes = bytes;
    }
    let bytes = serde_json::to_vec(&envelope)?.len();
    envelope.model_visible_bytes = bytes;
    if bytes > max_bytes {
        return Err(HubError::new(
            HubErrorCode::ResultTooLarge,
            format!("encoded envelope is {bytes} bytes; limit is {max_bytes}"),
        ));
    }
    Ok(envelope)
}

pub struct InvocationService {
    policy: PolicyEngine,
    budget: OutputBudget,
    cache_dir: PathBuf,
}

pub struct ToolInvocation<'a> {
    pub server: &'a ConnectedServer,
    pub tool_name: &'a str,
    pub read_only_hint: bool,
    pub arguments: Value,
    pub approved: bool,
    pub budget: Option<OutputBudget>,
    pub timeout: Duration,
}

impl InvocationService {
    pub fn new(policy: PolicyEngine, budget: OutputBudget, cache_dir: PathBuf) -> Self {
        Self {
            policy,
            budget,
            cache_dir,
        }
    }

    pub fn authorize(
        &self,
        server_id: &str,
        tool_name: &str,
        read_only_hint: bool,
        approved: bool,
    ) -> HubResult<EffectDecision> {
        let decision = self.policy.decide(server_id, tool_name, read_only_hint);
        match decision {
            EffectDecision::Allow => Ok(decision),
            EffectDecision::Deny => Err(HubError::new(
                HubErrorCode::PolicyDenied,
                format!("policy denies {server_id}/{tool_name}"),
            )),
            EffectDecision::Confirm if approved => Ok(decision),
            EffectDecision::Confirm => Err(HubError::new(
                HubErrorCode::ApprovalRequired,
                format!("tool {server_id}/{tool_name} requires confirmation"),
            )
            .with_details(serde_json::json!({
                "kind": "approval_required",
                "reference": format!("{server_id}/{tool_name}"),
                "policy": "confirm"
            }))),
        }
    }

    pub async fn call(&self, invocation: ToolInvocation<'_>) -> HubResult<ResultEnvelope<Value>> {
        let budget = invocation.budget.unwrap_or(self.budget);
        self.authorize(
            invocation.server.server_id(),
            invocation.tool_name,
            invocation.read_only_hint,
            invocation.approved,
        )?;
        let object = invocation.arguments.as_object().cloned().ok_or_else(|| {
            HubError::new(
                HubErrorCode::InvalidArguments,
                "tool arguments must be a JSON object",
            )
        })?;
        let result = invocation
            .server
            .call_tool(invocation.tool_name, object, invocation.timeout)
            .await?;
        if result.is_error == Some(true) {
            return Err(HubError::new(
                HubErrorCode::ToolFailed,
                serde_json::to_string(&result.content)?,
            ));
        }
        let value = result
            .structured_content
            .unwrap_or_else(|| serde_json::to_value(&result.content).unwrap_or(Value::Null));
        bound_json(value, budget, &self.cache_dir)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{DEFAULT_OUTPUT_BYTES, EffectDecision};
    use crate::policy::Rule;
    use serde_json::json;

    #[test]
    fn large_arrays_are_bounded_and_complete_result_is_saved() {
        let temporary = tempfile::tempdir().unwrap();
        let value = json!({
            "items": (0..10_000)
                .map(|id| json!({"id": id, "label": "a long deterministic label"}))
                .collect::<Vec<_>>()
        });
        let envelope = bound_json(value, OutputBudget::default(), temporary.path()).unwrap();
        assert!(envelope.truncated);
        assert!(envelope.model_visible_bytes <= DEFAULT_OUTPUT_BYTES);
        assert!(envelope.full_result_path.unwrap().is_file());
    }

    #[test]
    fn authorization_precedes_upstream_execution() {
        let temporary = tempfile::tempdir().unwrap();
        let service = InvocationService::new(
            PolicyEngine::from_rules([
                Rule::deny("alpha/fixture_write"),
                Rule::allow("alpha/fixture_search"),
            ]),
            OutputBudget::default(),
            temporary.path().to_path_buf(),
        );
        let error = service
            .authorize("alpha", "fixture_write", true, true)
            .unwrap_err();
        assert_eq!(error.code(), HubErrorCode::PolicyDenied);
        assert_eq!(
            service
                .authorize("alpha", "fixture_search", false, false)
                .unwrap(),
            EffectDecision::Allow
        );
    }
}
