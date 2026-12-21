use std::collections::BTreeMap;
use std::fmt;
use std::sync::Mutex;

use zeroize::Zeroizing;

use crate::error::{HubError, HubErrorCode, HubResult};

pub trait SecretStore: Send + Sync {
    fn set(&self, reference: &str, value: &str) -> HubResult<()>;
    fn get(&self, reference: &str) -> HubResult<Zeroizing<String>>;
    fn delete(&self, reference: &str) -> HubResult<()>;
}

pub struct WindowsCredentialStore {
    service: String,
}

impl WindowsCredentialStore {
    pub fn new(service: impl Into<String>) -> Self {
        Self {
            service: service.into(),
        }
    }

    fn entry(&self, reference: &str) -> HubResult<keyring::Entry> {
        keyring::Entry::new(&self.service, reference).map_err(secret_store_error)
    }
}

impl SecretStore for WindowsCredentialStore {
    fn set(&self, reference: &str, value: &str) -> HubResult<()> {
        self.entry(reference)?
            .set_password(value)
            .map_err(secret_store_error)
    }

    fn get(&self, reference: &str) -> HubResult<Zeroizing<String>> {
        self.entry(reference)?
            .get_password()
            .map(Zeroizing::new)
            .map_err(|error| {
                let code = if matches!(error, keyring::Error::NoEntry) {
                    HubErrorCode::SecretMissing
                } else {
                    HubErrorCode::SecretStore
                };
                HubError::new(code, format!("reading secret {reference}: {error}"))
            })
    }

    fn delete(&self, reference: &str) -> HubResult<()> {
        self.entry(reference)?.delete_credential().map_err(|error| {
            let code = if matches!(error, keyring::Error::NoEntry) {
                HubErrorCode::SecretMissing
            } else {
                HubErrorCode::SecretStore
            };
            HubError::new(code, format!("deleting secret {reference}: {error}"))
        })
    }
}

fn secret_store_error(error: keyring::Error) -> HubError {
    HubError::new(HubErrorCode::SecretStore, error.to_string())
}

#[derive(Default)]
pub struct MemorySecretStore {
    values: Mutex<BTreeMap<String, Zeroizing<String>>>,
}

impl MemorySecretStore {
    pub fn with_values(
        values: impl IntoIterator<Item = (impl Into<String>, impl Into<String>)>,
    ) -> Self {
        let store = Self::default();
        {
            let mut current = store.values.lock().expect("secret mutex poisoned");
            for (reference, value) in values {
                current.insert(reference.into(), Zeroizing::new(value.into()));
            }
        }
        store
    }
}

impl fmt::Debug for MemorySecretStore {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let count = self.values.lock().map_or(0, |values| values.len());
        formatter
            .debug_struct("MemorySecretStore")
            .field("count", &count)
            .finish()
    }
}

impl SecretStore for MemorySecretStore {
    fn set(&self, reference: &str, value: &str) -> HubResult<()> {
        self.values
            .lock()
            .expect("secret mutex poisoned")
            .insert(reference.to_owned(), Zeroizing::new(value.to_owned()));
        Ok(())
    }

    fn get(&self, reference: &str) -> HubResult<Zeroizing<String>> {
        self.values
            .lock()
            .expect("secret mutex poisoned")
            .get(reference)
            .cloned()
            .ok_or_else(|| {
                HubError::new(
                    HubErrorCode::SecretMissing,
                    format!("secret {reference} is not present"),
                )
            })
    }

    fn delete(&self, reference: &str) -> HubResult<()> {
        let removed = self
            .values
            .lock()
            .expect("secret mutex poisoned")
            .remove(reference);
        if removed.is_some() {
            Ok(())
        } else {
            Err(HubError::new(
                HubErrorCode::SecretMissing,
                format!("secret {reference} is not present"),
            ))
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct Redactor {
    values: Vec<Zeroizing<String>>,
}

impl Redactor {
    pub fn with_secrets(values: impl IntoIterator<Item = impl Into<String>>) -> Self {
        let mut values = values
            .into_iter()
            .map(|value| Zeroizing::new(value.into()))
            .filter(|value| !value.is_empty())
            .collect::<Vec<_>>();
        values.sort_by_key(|value| std::cmp::Reverse(value.len()));
        Self { values }
    }

    pub fn redact_text(&self, input: &str) -> String {
        let mut output = input.to_owned();
        for value in &self.values {
            output = output.replace(value.as_str(), "[REDACTED]");
        }
        output
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_store_does_not_debug_print_values() {
        let store = MemorySecretStore::default();
        store.set("mcp-hub/docs", "sk-test-secret-value").unwrap();
        let debug = format!("{store:?}");
        assert!(!debug.contains("sk-test-secret-value"));
        assert_eq!(
            store.get("mcp-hub/docs").unwrap().as_str(),
            "sk-test-secret-value"
        );
    }

    #[test]
    fn redactor_replaces_longest_secret_first() {
        let redactor = Redactor::with_secrets(["token", "token-long"]);
        assert_eq!(
            redactor.redact_text("Bearer token-long and token"),
            "Bearer [REDACTED] and [REDACTED]"
        );
    }

    #[cfg(windows)]
    #[test]
    fn windows_credential_store_round_trips_and_deletes() {
        let reference = format!("mcp-hub-test-{}", uuid::Uuid::new_v4());
        let store = WindowsCredentialStore::new("mcp-hub-test");
        store.set(&reference, "temporary-test-secret").unwrap();
        let value = store.get(&reference).unwrap();
        store.delete(&reference).unwrap();
        assert_eq!(value.as_str(), "temporary-test-secret");
    }
}
