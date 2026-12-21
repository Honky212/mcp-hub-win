use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use url::Url;

use crate::error::{HubError, HubErrorCode, HubResult};
use crate::model::{ServerConfig, ServerTransportUpdate, ServerUpdate};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Config {
    pub version: u32,
    #[serde(default)]
    pub servers: Vec<ServerConfig>,
    #[serde(default)]
    pub refresh: RefreshSchedule,
    #[serde(default)]
    pub storage: StoragePolicy,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            version: 1,
            servers: Vec::new(),
            refresh: RefreshSchedule::default(),
            storage: StoragePolicy::default(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoragePolicy {
    #[serde(default = "default_cache_max_bytes")]
    pub cache_max_bytes: u64,
    #[serde(default = "default_cache_max_age_ms")]
    pub cache_max_age_ms: u64,
    #[serde(default = "default_log_max_bytes")]
    pub log_max_bytes: u64,
    #[serde(default = "default_log_backups")]
    pub log_backups: usize,
}

impl Default for StoragePolicy {
    fn default() -> Self {
        Self {
            cache_max_bytes: default_cache_max_bytes(),
            cache_max_age_ms: default_cache_max_age_ms(),
            log_max_bytes: default_log_max_bytes(),
            log_backups: default_log_backups(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RefreshSchedule {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_refresh_interval_ms")]
    pub interval_ms: u64,
    #[serde(default = "default_retry_initial_ms")]
    pub retry_initial_ms: u64,
    #[serde(default = "default_retry_max_ms")]
    pub retry_max_ms: u64,
}

impl Default for RefreshSchedule {
    fn default() -> Self {
        Self {
            enabled: true,
            interval_ms: default_refresh_interval_ms(),
            retry_initial_ms: default_retry_initial_ms(),
            retry_max_ms: default_retry_max_ms(),
        }
    }
}

impl Config {
    pub fn parse(input: &str) -> HubResult<Self> {
        let config: Self = toml::from_str(input)?;
        config.validate()?;
        Ok(config)
    }

    pub fn validate(&self) -> HubResult<()> {
        if self.version != 1 {
            return Err(HubError::new(
                HubErrorCode::InvalidConfig,
                format!("unsupported config version {}", self.version),
            ));
        }
        if !(250..=7 * 24 * 60 * 60 * 1000).contains(&self.refresh.interval_ms) {
            return Err(HubError::new(
                HubErrorCode::InvalidConfig,
                "refresh.interval_ms must be between 250 and 604800000",
            ));
        }
        if !(100..=24 * 60 * 60 * 1000).contains(&self.refresh.retry_initial_ms) {
            return Err(HubError::new(
                HubErrorCode::InvalidConfig,
                "refresh.retry_initial_ms must be between 100 and 86400000",
            ));
        }
        if !(self.refresh.retry_initial_ms..=7 * 24 * 60 * 60 * 1000)
            .contains(&self.refresh.retry_max_ms)
        {
            return Err(HubError::new(
                HubErrorCode::InvalidConfig,
                "refresh.retry_max_ms must be between retry_initial_ms and 604800000",
            ));
        }
        if self.storage.cache_max_bytes < 1_024 {
            return Err(HubError::new(
                HubErrorCode::InvalidConfig,
                "storage.cache_max_bytes must be at least 1024",
            ));
        }
        if !(60_000..=365 * 24 * 60 * 60 * 1000).contains(&self.storage.cache_max_age_ms) {
            return Err(HubError::new(
                HubErrorCode::InvalidConfig,
                "storage.cache_max_age_ms must be between 60000 and 31536000000",
            ));
        }
        if !(1_024..=1024 * 1024 * 1024).contains(&self.storage.log_max_bytes) {
            return Err(HubError::new(
                HubErrorCode::InvalidConfig,
                "storage.log_max_bytes must be between 1024 and 1073741824",
            ));
        }
        if self.storage.log_backups > 20 {
            return Err(HubError::new(
                HubErrorCode::InvalidConfig,
                "storage.log_backups must be at most 20",
            ));
        }

        let mut ids = HashSet::new();
        for server in &self.servers {
            validate_server_id(server.id())?;
            if !ids.insert(server.id().to_ascii_lowercase()) {
                return Err(HubError::new(
                    HubErrorCode::DuplicateServerId,
                    format!("duplicate server id {}", server.id()),
                ));
            }
            if !(100..=60_000).contains(&server.timeout_ms()) {
                return Err(HubError::new(
                    HubErrorCode::InvalidTimeout,
                    format!(
                        "server {} timeout_ms must be between 100 and 60000",
                        server.id()
                    ),
                ));
            }

            if let ServerConfig::Http {
                url,
                allow_insecure_localhost,
                ..
            } = server
            {
                let parsed = Url::parse(url).map_err(|error| {
                    HubError::new(
                        HubErrorCode::InvalidConfig,
                        format!("server {} has invalid URL: {error}", server.id()),
                    )
                })?;
                if !parsed.username().is_empty() || parsed.password().is_some() {
                    return Err(HubError::new(
                        HubErrorCode::InvalidConfig,
                        format!(
                            "server {} URL must not contain credentials; use credential_ref",
                            server.id()
                        ),
                    ));
                }
                let is_loopback = match parsed.host() {
                    Some(url::Host::Domain("localhost")) => true,
                    Some(url::Host::Ipv4(address)) => address.is_loopback(),
                    Some(url::Host::Ipv6(address)) => address.is_loopback(),
                    _ => false,
                };
                let accepted = parsed.scheme() == "https"
                    || (parsed.scheme() == "http" && is_loopback && *allow_insecure_localhost);
                if !accepted {
                    return Err(HubError::new(
                        HubErrorCode::InsecureUrl,
                        format!(
                            "server {} requires HTTPS unless it is explicitly allowed loopback HTTP",
                            server.id()
                        ),
                    ));
                }
            }

            if let ServerConfig::Stdio { command, .. } = server
                && command.trim().is_empty()
            {
                return Err(HubError::new(
                    HubErrorCode::InvalidConfig,
                    format!("server {} requires a stdio command", server.id()),
                ));
            }
        }
        Ok(())
    }

    pub fn server(&self, id: &str) -> Option<&ServerConfig> {
        self.servers
            .iter()
            .find(|server| server.id().eq_ignore_ascii_case(id))
    }

    pub fn upsert_server(&mut self, server: ServerConfig) -> HubResult<()> {
        validate_server_id(server.id())?;
        self.servers
            .retain(|current| !current.id().eq_ignore_ascii_case(server.id()));
        self.servers.push(server);
        self.validate()
    }

    pub fn update_server(&mut self, update: &ServerUpdate) -> HubResult<ServerConfig> {
        let index = self
            .servers
            .iter()
            .position(|server| server.id().eq_ignore_ascii_case(&update.server_id))
            .ok_or_else(|| {
                HubError::new(
                    HubErrorCode::InvalidArguments,
                    format!("unknown server {}", update.server_id),
                )
            })?;
        let original = self.servers[index].clone();
        let mut updated = original.clone();

        match &mut updated {
            ServerConfig::Http {
                enabled,
                timeout_ms,
                ..
            }
            | ServerConfig::Stdio {
                enabled,
                timeout_ms,
                ..
            } => {
                if let Some(value) = update.enabled {
                    *enabled = value;
                }
                if let Some(value) = update.timeout_ms {
                    *timeout_ms = value;
                }
            }
        }

        if let Some(transport) = &update.transport {
            updated = match transport {
                ServerTransportUpdate::Http {
                    url,
                    credential_ref,
                } => {
                    let allow_insecure_localhost = match &original {
                        ServerConfig::Http {
                            allow_insecure_localhost,
                            ..
                        } => *allow_insecure_localhost,
                        ServerConfig::Stdio { .. } => false,
                    };
                    ServerConfig::Http {
                        id: original.id().to_owned(),
                        url: url.clone(),
                        credential_ref: credential_ref.clone(),
                        enabled: update.enabled.unwrap_or_else(|| original.is_enabled()),
                        timeout_ms: update.timeout_ms.unwrap_or_else(|| original.timeout_ms()),
                        allow_insecure_localhost,
                    }
                }
                ServerTransportUpdate::Stdio { command, args } => {
                    let environment = match &original {
                        ServerConfig::Stdio { environment, .. } => environment.clone(),
                        ServerConfig::Http { .. } => Default::default(),
                    };
                    ServerConfig::Stdio {
                        id: original.id().to_owned(),
                        command: command.clone(),
                        args: args.clone(),
                        environment,
                        enabled: update.enabled.unwrap_or_else(|| original.is_enabled()),
                        timeout_ms: update.timeout_ms.unwrap_or_else(|| original.timeout_ms()),
                    }
                }
            };
        }

        self.servers[index] = updated.clone();
        if let Err(error) = self.validate() {
            self.servers[index] = original;
            return Err(error);
        }
        Ok(updated)
    }

    pub fn remove_server(&mut self, id: &str) -> bool {
        let old_len = self.servers.len();
        self.servers
            .retain(|server| !server.id().eq_ignore_ascii_case(id));
        old_len != self.servers.len()
    }
}

fn validate_server_id(id: &str) -> HubResult<()> {
    let valid = !id.is_empty()
        && id.len() <= 64
        && id.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-' || byte == b'_'
        });
    if valid {
        Ok(())
    } else {
        Err(HubError::new(
            HubErrorCode::InvalidServerId,
            format!("server id {id:?} must contain lowercase ASCII letters, digits, '-' or '_'"),
        ))
    }
}

fn default_true() -> bool {
    true
}

fn default_refresh_interval_ms() -> u64 {
    15 * 60 * 1000
}

fn default_retry_initial_ms() -> u64 {
    5 * 1000
}

fn default_retry_max_ms() -> u64 {
    5 * 60 * 1000
}

fn default_cache_max_bytes() -> u64 {
    256 * 1024 * 1024
}

fn default_cache_max_age_ms() -> u64 {
    24 * 60 * 60 * 1000
}

fn default_log_max_bytes() -> u64 {
    5 * 1024 * 1024
}

fn default_log_backups() -> usize {
    3
}

#[derive(Debug, Clone)]
pub struct ConfigStore {
    path: PathBuf,
    file_lock: Arc<Mutex<()>>,
}

impl ConfigStore {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            file_lock: Arc::new(Mutex::new(())),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn load(&self) -> HubResult<Config> {
        let _guard = self
            .file_lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if !self.path.exists() {
            return Ok(Config::default());
        }
        let input = fs::read_to_string(&self.path).map_err(|error| {
            HubError::new(
                HubErrorCode::InvalidConfig,
                format!("reading {}: {error}", self.path.display()),
            )
        })?;
        Config::parse(&input)
    }

    pub fn save(&self, config: &Config) -> HubResult<()> {
        let _guard = self
            .file_lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        config.validate()?;
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent).map_err(|error| {
                HubError::new(
                    HubErrorCode::Io,
                    format!("creating {}: {error}", parent.display()),
                )
            })?;
        }
        let encoded = toml::to_string_pretty(config)?;
        let temporary = self.path.with_extension("toml.tmp");
        fs::write(&temporary, encoded)?;
        replace_file(&temporary, &self.path)?;
        Ok(())
    }
}

#[cfg(not(windows))]
fn replace_file(source: &Path, destination: &Path) -> std::io::Result<()> {
    fs::rename(source, destination)
}

#[cfg(windows)]
fn replace_file(source: &Path, destination: &Path) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{
        MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
    };

    let source = source
        .as_os_str()
        .encode_wide()
        .chain(Some(0))
        .collect::<Vec<_>>();
    let destination = destination
        .as_os_str()
        .encode_wide()
        .chain(Some(0))
        .collect::<Vec<_>>();
    // SAFETY: both paths are valid NUL-terminated UTF-16 strings for the
    // duration of the API call.
    if unsafe {
        MoveFileExW(
            source.as_ptr(),
            destination.as_ptr(),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    } == 0
    {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_duplicate_server_ids_case_insensitively() {
        let result = Config::parse(
            r#"
version = 1
[[servers]]
id = "docs"
transport = "http"
url = "https://example.invalid/mcp"
[[servers]]
id = "docs"
transport = "http"
url = "https://example.invalid/other"
"#,
        );
        assert_eq!(result.unwrap_err().code(), HubErrorCode::DuplicateServerId);
    }

    #[test]
    fn permits_explicit_loopback_http_but_rejects_remote_http() {
        let loopback = Config::parse(
            r#"
version = 1
[[servers]]
id = "local"
transport = "http"
url = "http://127.0.0.1:8080/mcp"
allow_insecure_localhost = true
"#,
        );
        assert!(loopback.is_ok());

        let remote = Config::parse(
            r#"
version = 1
[[servers]]
id = "remote"
transport = "http"
url = "http://example.com/mcp"
allow_insecure_localhost = true
"#,
        );
        assert_eq!(remote.unwrap_err().code(), HubErrorCode::InsecureUrl);
    }

    #[test]
    fn rejects_credentials_embedded_in_server_urls() {
        let config = Config::parse(
            r#"
version = 1
[[servers]]
id = "docs"
transport = "http"
url = "https://user:secret@example.invalid/mcp"
"#,
        );

        assert_eq!(config.unwrap_err().code(), HubErrorCode::InvalidConfig);
    }

    #[test]
    fn partial_server_update_preserves_existing_transport_and_connection_state() {
        let mut config = Config::default();
        config
            .upsert_server(ServerConfig::Stdio {
                id: "local".into(),
                command: "fixture.exe".into(),
                args: vec!["--stdio".into()],
                environment: [("MODE".into(), "test".into())].into(),
                enabled: false,
                timeout_ms: 5_000,
            })
            .unwrap();

        let updated = config
            .update_server(&ServerUpdate {
                server_id: "LOCAL".into(),
                enabled: None,
                timeout_ms: Some(8_000),
                transport: None,
            })
            .unwrap();

        assert_eq!(
            updated,
            ServerConfig::Stdio {
                id: "local".into(),
                command: "fixture.exe".into(),
                args: vec!["--stdio".into()],
                environment: [("MODE".into(), "test".into())].into(),
                enabled: false,
                timeout_ms: 8_000,
            }
        );
    }

    #[test]
    fn server_update_changes_transport_while_preserving_common_settings() {
        let mut config = Config::default();
        config
            .upsert_server(ServerConfig::Stdio {
                id: "service".into(),
                command: "fixture.exe".into(),
                args: Vec::new(),
                environment: Default::default(),
                enabled: false,
                timeout_ms: 7_000,
            })
            .unwrap();

        let updated = config
            .update_server(&ServerUpdate {
                server_id: "service".into(),
                enabled: None,
                timeout_ms: None,
                transport: Some(ServerTransportUpdate::Http {
                    url: "https://example.invalid/mcp".into(),
                    credential_ref: Some("mcp-hub/service".into()),
                }),
            })
            .unwrap();

        assert_eq!(
            updated,
            ServerConfig::Http {
                id: "service".into(),
                url: "https://example.invalid/mcp".into(),
                credential_ref: Some("mcp-hub/service".into()),
                enabled: false,
                timeout_ms: 7_000,
                allow_insecure_localhost: false,
            }
        );
    }

    #[test]
    fn invalid_server_update_leaves_the_original_configuration_unchanged() {
        let original = ServerConfig::Http {
            id: "docs".into(),
            url: "https://example.invalid/mcp".into(),
            credential_ref: None,
            enabled: true,
            timeout_ms: 10_000,
            allow_insecure_localhost: false,
        };
        let mut config = Config::default();
        config.upsert_server(original.clone()).unwrap();

        let error = config
            .update_server(&ServerUpdate {
                server_id: "docs".into(),
                enabled: None,
                timeout_ms: Some(50),
                transport: None,
            })
            .unwrap_err();

        assert_eq!(error.code(), HubErrorCode::InvalidTimeout);
        assert_eq!(config.servers, [original]);
    }

    #[test]
    fn older_configs_receive_a_bounded_default_refresh_schedule() {
        let config = Config::parse("version = 1\n").unwrap();

        assert_eq!(config.refresh, RefreshSchedule::default());
        assert!(config.refresh.enabled);
        assert_eq!(config.refresh.interval_ms, 15 * 60 * 1000);
        assert_eq!(config.storage, StoragePolicy::default());
    }

    #[test]
    fn refresh_schedule_rejects_retry_ceiling_below_initial_delay() {
        let config = Config::parse(
            r#"
version = 1
[refresh]
retry_initial_ms = 5000
retry_max_ms = 1000
"#,
        );

        assert_eq!(config.unwrap_err().code(), HubErrorCode::InvalidConfig);
    }

    #[test]
    fn config_store_replaces_existing_file_atomically() {
        let directory = tempfile::tempdir().unwrap();
        let store = ConfigStore::new(directory.path().join("config.toml"));
        let first = Config {
            storage: StoragePolicy {
                cache_max_bytes: 2_048,
                ..StoragePolicy::default()
            },
            ..Config::default()
        };
        let second = Config {
            storage: StoragePolicy {
                cache_max_bytes: 4_096,
                ..StoragePolicy::default()
            },
            ..Config::default()
        };

        store.save(&first).unwrap();
        store.save(&second).unwrap();

        assert_eq!(store.load().unwrap(), second);
        assert!(!directory.path().join("config.toml.tmp").exists());
    }
}
