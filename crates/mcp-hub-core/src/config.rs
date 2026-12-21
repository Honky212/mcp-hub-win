use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use url::Url;

use crate::error::{HubError, HubErrorCode, HubResult};
use crate::model::ServerConfig;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Config {
    pub version: u32,
    #[serde(default)]
    pub servers: Vec<ServerConfig>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            version: 1,
            servers: Vec::new(),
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

#[derive(Debug, Clone)]
pub struct ConfigStore {
    path: PathBuf,
}

impl ConfigStore {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn load(&self) -> HubResult<Config> {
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
        if self.path.exists() {
            fs::remove_file(&self.path)?;
        }
        fs::rename(&temporary, &self.path)?;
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
}
