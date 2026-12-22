use std::collections::BTreeMap;

use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};

use crate::catalog::CatalogStore;
use crate::error::{HubError, HubErrorCode, HubResult};
use crate::model::EffectDecision;
use crate::policy::validate_policy_pattern;
use crate::workspace::resolve_workspace_profile;

pub const DEFAULT_PROFILE: &str = "default";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PolicyRule {
    pub pattern: String,
    pub decision: EffectDecision,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PolicyProfile {
    pub name: String,
    pub default_decision: EffectDecision,
    pub built_in: bool,
    pub rules: Vec<PolicyRule>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceBinding {
    pub path_key: String,
    pub path: String,
    pub profile: String,
}

pub fn normalize_profile_name(input: &str) -> HubResult<String> {
    let name = input.trim().to_ascii_lowercase();
    let mut bytes = name.bytes();
    let valid_first = bytes.next().is_some_and(|byte| byte.is_ascii_lowercase());
    let valid_rest = bytes.all(|byte| {
        byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'_' | b'-')
    });
    if !valid_first || !valid_rest || name.len() > 64 {
        return Err(HubError::new(
            HubErrorCode::InvalidArguments,
            "profile name must match [a-z][a-z0-9_-]{0,63}",
        ));
    }
    Ok(name)
}

impl CatalogStore {
    pub fn list_policy_profiles(&self) -> HubResult<Vec<PolicyProfile>> {
        let connection = self.connection().lock().expect("catalog mutex poisoned");
        let mut profiles = {
            let mut statement = connection.prepare(
                r#"
                SELECT name, default_decision, built_in
                FROM policy_profiles
                ORDER BY name COLLATE NOCASE
                "#,
            )?;
            statement
                .query_map([], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, i64>(2)? != 0,
                    ))
                })?
                .collect::<Result<Vec<_>, _>>()?
        };
        let mut rules = BTreeMap::<String, Vec<PolicyRule>>::new();
        {
            let mut statement = connection.prepare(
                r#"
                SELECT profile_name, pattern, decision
                FROM policy_profile_rules
                ORDER BY profile_name COLLATE NOCASE, pattern COLLATE NOCASE
                "#,
            )?;
            let rows = statement
                .query_map([], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                    ))
                })?
                .collect::<Result<Vec<_>, _>>()?;
            for (profile, pattern, decision) in rows {
                if let Some(decision) = parse_decision(&decision) {
                    rules
                        .entry(profile)
                        .or_default()
                        .push(PolicyRule { pattern, decision });
                }
            }
        }
        profiles
            .drain(..)
            .map(|(name, default, built_in)| {
                let default_decision = parse_decision(&default).ok_or_else(|| {
                    HubError::new(
                        HubErrorCode::Internal,
                        format!("profile {name} has an invalid default decision"),
                    )
                })?;
                Ok(PolicyProfile {
                    rules: rules.remove(&name).unwrap_or_default(),
                    name,
                    default_decision,
                    built_in,
                })
            })
            .collect()
    }

    pub fn policy_profile(&self, name: &str) -> HubResult<PolicyProfile> {
        let name = normalize_profile_name(name)?;
        let connection = self.connection().lock().expect("catalog mutex poisoned");
        let profile = connection
            .query_row(
                r#"
                SELECT default_decision, built_in
                FROM policy_profiles
                WHERE name = ?1 COLLATE NOCASE
                "#,
                [name.as_str()],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)? != 0)),
            )
            .optional()?
            .ok_or_else(|| {
                HubError::new(
                    HubErrorCode::PolicyNotFound,
                    format!("policy profile {name} does not exist"),
                )
            })?;
        let default_decision = parse_decision(&profile.0).ok_or_else(|| {
            HubError::new(
                HubErrorCode::Internal,
                format!("profile {name} has an invalid default decision"),
            )
        })?;
        let mut statement = connection.prepare(
            r#"
            SELECT pattern, decision
            FROM policy_profile_rules
            WHERE profile_name = ?1 COLLATE NOCASE
            ORDER BY pattern COLLATE NOCASE
            "#,
        )?;
        let rules = statement
            .query_map([name.as_str()], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })?
            .collect::<Result<Vec<_>, _>>()?
            .into_iter()
            .filter_map(|(pattern, decision)| {
                parse_decision(&decision).map(|decision| PolicyRule { pattern, decision })
            })
            .collect();
        Ok(PolicyProfile {
            name,
            default_decision,
            built_in: profile.1,
            rules,
        })
    }

    pub fn set_policy_profile(
        &self,
        name: &str,
        default_decision: EffectDecision,
    ) -> HubResult<PolicyProfile> {
        let name = normalize_profile_name(name)?;
        let connection = self.connection().lock().expect("catalog mutex poisoned");
        connection.execute(
            r#"
            INSERT INTO policy_profiles(name, default_decision, built_in)
            VALUES (?1, ?2, 0)
            ON CONFLICT(name) DO UPDATE SET default_decision = excluded.default_decision
            "#,
            params![name, decision_as_str(default_decision)],
        )?;
        drop(connection);
        self.policy_profile(&name)
    }

    pub fn delete_policy_profile(&self, name: &str) -> HubResult<()> {
        let name = normalize_profile_name(name)?;
        let connection = self.connection().lock().expect("catalog mutex poisoned");
        let (built_in, bindings): (i64, i64) = connection
            .query_row(
                r#"
                SELECT p.built_in, COUNT(w.path_key)
                FROM policy_profiles p
                LEFT JOIN workspace_bindings w ON w.profile_name = p.name COLLATE NOCASE
                WHERE p.name = ?1 COLLATE NOCASE
                GROUP BY p.name, p.built_in
                "#,
                [name.as_str()],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?
            .ok_or_else(|| {
                HubError::new(
                    HubErrorCode::PolicyNotFound,
                    format!("policy profile {name} does not exist"),
                )
            })?;
        if built_in != 0 {
            return Err(HubError::new(
                HubErrorCode::InvalidArguments,
                format!("built-in policy profile {name} cannot be deleted"),
            ));
        }
        if bindings != 0 {
            return Err(HubError::new(
                HubErrorCode::InvalidArguments,
                format!("policy profile {name} is still bound to {bindings} workspace(s)"),
            ));
        }
        connection.execute(
            "DELETE FROM policy_profiles WHERE name = ?1 COLLATE NOCASE",
            [name.as_str()],
        )?;
        Ok(())
    }

    pub fn set_profile_rule(
        &self,
        profile: &str,
        pattern: &str,
        decision: EffectDecision,
    ) -> HubResult<()> {
        let profile = normalize_profile_name(profile)?;
        validate_policy_pattern(pattern)?;
        let connection = self.connection().lock().expect("catalog mutex poisoned");
        ensure_profile_exists(&connection, &profile)?;
        let transaction = connection.unchecked_transaction()?;
        transaction.execute(
            r#"
            INSERT INTO policy_profile_rules(profile_name, pattern, decision)
            VALUES (?1, ?2, ?3)
            ON CONFLICT(profile_name, pattern) DO UPDATE SET decision = excluded.decision
            "#,
            params![profile, pattern, decision_as_str(decision)],
        )?;
        if profile == DEFAULT_PROFILE {
            transaction.execute(
                r#"
                INSERT INTO policy_rules(pattern, decision) VALUES (?1, ?2)
                ON CONFLICT(pattern) DO UPDATE SET decision = excluded.decision
                "#,
                params![pattern, decision_as_str(decision)],
            )?;
        }
        transaction.commit()?;
        Ok(())
    }

    pub fn remove_profile_rule(&self, profile: &str, pattern: &str) -> HubResult<()> {
        let profile = normalize_profile_name(profile)?;
        let connection = self.connection().lock().expect("catalog mutex poisoned");
        ensure_profile_exists(&connection, &profile)?;
        let transaction = connection.unchecked_transaction()?;
        let changed = transaction.execute(
            r#"
            DELETE FROM policy_profile_rules
            WHERE profile_name = ?1 COLLATE NOCASE AND pattern = ?2
            "#,
            params![profile, pattern],
        )?;
        if changed == 0 {
            return Err(HubError::new(
                HubErrorCode::PolicyNotFound,
                format!("policy profile {profile} has no rule for {pattern}"),
            ));
        }
        if profile == DEFAULT_PROFILE {
            transaction.execute("DELETE FROM policy_rules WHERE pattern = ?1", [pattern])?;
        }
        transaction.commit()?;
        Ok(())
    }

    pub fn list_workspace_bindings(&self) -> HubResult<Vec<WorkspaceBinding>> {
        let connection = self.connection().lock().expect("catalog mutex poisoned");
        let mut statement = connection.prepare(
            r#"
            SELECT path_key, path_display, profile_name
            FROM workspace_bindings
            ORDER BY path_key COLLATE NOCASE
            "#,
        )?;
        let rows = statement
            .query_map([], |row| {
                Ok(WorkspaceBinding {
                    path_key: row.get(0)?,
                    path: row.get(1)?,
                    profile: row.get(2)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn bind_workspace(
        &self,
        path_key: &str,
        path_display: &str,
        profile: &str,
    ) -> HubResult<WorkspaceBinding> {
        let profile = normalize_profile_name(profile)?;
        let connection = self.connection().lock().expect("catalog mutex poisoned");
        ensure_profile_exists(&connection, &profile)?;
        connection.execute(
            r#"
            INSERT INTO workspace_bindings(path_key, path_display, profile_name)
            VALUES (?1, ?2, ?3)
            ON CONFLICT(path_key) DO UPDATE SET
                path_display = excluded.path_display,
                profile_name = excluded.profile_name
            "#,
            params![path_key, path_display, profile],
        )?;
        Ok(WorkspaceBinding {
            path_key: path_key.into(),
            path: path_display.into(),
            profile,
        })
    }

    pub fn unbind_workspace(&self, path_key: &str) -> HubResult<bool> {
        let connection = self.connection().lock().expect("catalog mutex poisoned");
        let changed = connection.execute(
            "DELETE FROM workspace_bindings WHERE path_key = ?1",
            [path_key],
        )?;
        Ok(changed != 0)
    }

    pub fn resolve_profile_for_workspace(&self, path_key: &str) -> HubResult<String> {
        let bindings = self.list_workspace_bindings()?;
        Ok(
            resolve_workspace_profile(path_key, &bindings)
                .unwrap_or_else(|| DEFAULT_PROFILE.into()),
        )
    }
}

fn ensure_profile_exists(connection: &rusqlite::Connection, profile: &str) -> HubResult<()> {
    let exists = connection
        .query_row(
            "SELECT 1 FROM policy_profiles WHERE name = ?1 COLLATE NOCASE",
            [profile],
            |_| Ok(()),
        )
        .optional()?
        .is_some();
    if !exists {
        return Err(HubError::new(
            HubErrorCode::PolicyNotFound,
            format!("policy profile {profile} does not exist"),
        ));
    }
    Ok(())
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

    #[test]
    fn default_profile_preserves_legacy_policy_rules() {
        let store = CatalogStore::open_in_memory().unwrap();
        store.set_policy("docs/*", EffectDecision::Allow).unwrap();
        let profile = store.policy_profile("default").unwrap();
        assert_eq!(
            profile.rules,
            vec![PolicyRule {
                pattern: "docs/*".into(),
                decision: EffectDecision::Allow,
            }]
        );
    }

    #[test]
    fn migration_copies_preexisting_legacy_rules_into_default_profile() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("state.sqlite3");
        let connection = rusqlite::Connection::open(&path).unwrap();
        connection
            .execute_batch(
                r#"
                CREATE TABLE policy_rules (
                    pattern TEXT PRIMARY KEY,
                    decision TEXT NOT NULL
                );
                INSERT INTO policy_rules(pattern, decision)
                VALUES ('docs/*', 'allow');
                "#,
            )
            .unwrap();
        drop(connection);
        let store = CatalogStore::open(&path).unwrap();
        let profile = store.policy_profile("default").unwrap();
        assert!(
            profile
                .rules
                .iter()
                .any(|rule| { rule.pattern == "docs/*" && rule.decision == EffectDecision::Allow })
        );
    }

    #[test]
    fn bound_profile_cannot_be_deleted_until_unbound() {
        let store = CatalogStore::open_in_memory().unwrap();
        store
            .set_policy_profile("custom", EffectDecision::Confirm)
            .unwrap();
        let binding = store
            .bind_workspace(r"d:\work", r"D:\work", "custom")
            .unwrap();
        assert_eq!(
            store.delete_policy_profile("custom").unwrap_err().code(),
            HubErrorCode::InvalidArguments
        );
        assert!(store.unbind_workspace(&binding.path_key).unwrap());
        store.delete_policy_profile("custom").unwrap();
    }

    #[test]
    fn longest_bound_workspace_selects_its_profile() {
        let store = CatalogStore::open_in_memory().unwrap();
        store
            .set_policy_profile("one", EffectDecision::Confirm)
            .unwrap();
        store
            .set_policy_profile("two", EffectDecision::Deny)
            .unwrap();
        store.bind_workspace(r"d:\work", r"D:\work", "one").unwrap();
        store
            .bind_workspace(r"d:\work\project", r"D:\work\project", "two")
            .unwrap();
        assert_eq!(
            store
                .resolve_profile_for_workspace(r"d:\work\project\src")
                .unwrap(),
            "two"
        );
    }
}
