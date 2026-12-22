use globset::{GlobBuilder, GlobMatcher};

use crate::error::{HubError, HubErrorCode, HubResult};
use crate::model::EffectDecision;

#[derive(Debug, Clone)]
pub struct Rule {
    pattern: String,
    decision: EffectDecision,
    exact: bool,
    matcher: GlobMatcher,
}

impl Rule {
    pub fn allow(pattern: impl Into<String>) -> Self {
        Self::new(pattern.into(), EffectDecision::Allow)
    }

    pub fn deny(pattern: impl Into<String>) -> Self {
        Self::new(pattern.into(), EffectDecision::Deny)
    }

    pub fn confirm(pattern: impl Into<String>) -> Self {
        Self::new(pattern.into(), EffectDecision::Confirm)
    }

    fn new(pattern: String, decision: EffectDecision) -> Self {
        let exact = !pattern.contains(['*', '?', '[', '{']);
        let glob = GlobBuilder::new(&pattern)
            .case_insensitive(true)
            .literal_separator(false)
            .build()
            .expect("policy glob must be valid");
        Self {
            matcher: glob.compile_matcher(),
            pattern,
            decision,
            exact,
        }
    }

    fn rank(&self, target: &str) -> Option<(u8, u8)> {
        self.matcher.is_match(target).then(|| {
            let specificity = if self.exact { 0 } else { 1 };
            let effect = match self.decision {
                EffectDecision::Deny => 0,
                EffectDecision::Allow => 1,
                EffectDecision::Confirm => 2,
            };
            (specificity, effect)
        })
    }
}

#[derive(Debug, Clone, Default)]
pub struct PolicyEngine {
    rules: Vec<Rule>,
    default_decision: Option<EffectDecision>,
}

impl PolicyEngine {
    pub fn from_rules(rules: impl IntoIterator<Item = Rule>) -> Self {
        Self {
            rules: rules.into_iter().collect(),
            default_decision: None,
        }
    }

    pub fn with_rule(mut self, rule: Rule) -> Self {
        self.rules.push(rule);
        self
    }

    pub fn with_default(mut self, decision: EffectDecision) -> Self {
        self.default_decision = Some(decision);
        self
    }

    pub fn decide(
        &self,
        server_id: &str,
        tool_name: &str,
        _untrusted_read_only_hint: bool,
    ) -> EffectDecision {
        let target = format!("{server_id}/{tool_name}");
        self.rules
            .iter()
            .filter_map(|rule| rule.rank(&target).map(|rank| (rank, rule.decision)))
            .min_by_key(|(rank, _)| *rank)
            .map(|(_, decision)| decision)
            .unwrap_or_else(|| self.default_decision.unwrap_or(EffectDecision::Confirm))
    }

    pub fn rules(&self) -> impl Iterator<Item = &Rule> {
        self.rules.iter()
    }
}

pub fn validate_policy_pattern(pattern: &str) -> HubResult<()> {
    if pattern.trim().is_empty() || pattern.len() > 512 {
        return Err(HubError::new(
            HubErrorCode::InvalidArguments,
            "policy pattern must contain 1 to 512 characters",
        ));
    }
    GlobBuilder::new(pattern)
        .case_insensitive(true)
        .literal_separator(false)
        .build()
        .map(|_| ())
        .map_err(|error| {
            HubError::new(
                HubErrorCode::InvalidArguments,
                format!("invalid policy pattern {pattern:?}: {error}"),
            )
        })
}

impl Rule {
    pub fn pattern(&self) -> &str {
        &self.pattern
    }

    pub fn decision(&self) -> EffectDecision {
        self.decision
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deny_overrides_allow_and_annotations_never_allow() {
        let policy =
            PolicyEngine::from_rules([Rule::allow("docs/*"), Rule::deny("docs/delete_everything")]);
        assert_eq!(
            policy.decide("docs", "delete_everything", true),
            EffectDecision::Deny
        );
        assert_eq!(
            policy.decide("docs", "read_page", true),
            EffectDecision::Allow
        );
        assert_eq!(
            policy.decide("new", "read_page", true),
            EffectDecision::Confirm
        );
    }

    #[test]
    fn profile_default_is_used_only_when_no_rule_matches() {
        let policy =
            PolicyEngine::from_rules([Rule::confirm("docs/*")]).with_default(EffectDecision::Deny);
        assert_eq!(
            policy.decide("docs", "read", false),
            EffectDecision::Confirm
        );
        assert_eq!(policy.decide("other", "write", false), EffectDecision::Deny);
    }

    #[test]
    fn exact_allow_beats_broad_wildcard_deny() {
        let policy = PolicyEngine::from_rules([Rule::deny("docs/*"), Rule::allow("docs/publish")]);
        assert_eq!(
            policy.decide("docs", "publish", false),
            EffectDecision::Allow
        );
    }
}
