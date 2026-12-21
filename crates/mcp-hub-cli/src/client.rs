use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use mcp_hub_core::{HubError, HubErrorCode, HubResult};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::command::ClientKind;

#[derive(Debug, Deserialize)]
struct CodexConfig {
    #[serde(default)]
    mcp_servers: BTreeMap<String, CodexServer>,
}

#[derive(Debug, Deserialize)]
struct CodexServer {
    command: String,
    #[serde(default)]
    args: Vec<String>,
}

pub fn inspect(client: ClientKind, profile: &str, project: Option<&Path>) -> HubResult<Value> {
    let gateway = locate_gateway();
    match client {
        ClientKind::Codex => inspect_codex(project, gateway.as_deref()),
        ClientKind::DeepseekHarness => inspect_deepseek(profile, project, gateway.as_deref()),
    }
}

fn inspect_codex(project: Option<&Path>, gateway: Option<&Path>) -> HubResult<Value> {
    let path = match project {
        Some(project) => project.join(".codex").join("config.toml"),
        None => home_dir()?.join(".codex").join("config.toml"),
    };
    let mut compatible = false;
    let configured = if path.is_file() {
        let input = std::fs::read_to_string(&path)?;
        let config: CodexConfig = toml::from_str(&input).map_err(|error| {
            HubError::new(
                HubErrorCode::InvalidConfig,
                format!("parsing {}: {error}", path.display()),
            )
        })?;
        let matching = config
            .mcp_servers
            .iter()
            .find(|(_, server)| is_gateway_command(server, gateway))
            .map(|(name, server)| (name.as_str(), server));
        compatible = matching.is_some();
        matching
            .or_else(|| {
                config
                    .mcp_servers
                    .get("mcp_hub")
                    .map(|server| ("mcp_hub", server))
            })
            .map(|(name, server)| {
                json!({
                    "name": name,
                    "command": server.command,
                    "args_count": server.args.len()
                })
            })
    } else {
        None
    };
    Ok(json!({
        "operation": "gateway_config_import_plan",
        "mode": "read_only",
        "apply_supported": false,
        "action": if compatible { "none" } else { "merge_recommended_fragment_manually" },
        "client": "codex",
        "config_path": path,
        "exists": path.is_file(),
        "configured": configured.is_some(),
        "compatible": compatible,
        "existing": configured,
        "gateway": gateway,
        "mutates_config": false,
        "recommended": codex_snippet(gateway)
    }))
}

fn inspect_deepseek(
    profile: &str,
    project: Option<&Path>,
    gateway: Option<&Path>,
) -> HubResult<Value> {
    if project.is_some() {
        return Err(HubError::new(
            HubErrorCode::InvalidArguments,
            "--project is only valid for the codex client",
        ));
    }
    if !profile
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
    {
        return Err(HubError::new(
            HubErrorCode::InvalidArguments,
            "profile must contain only ASCII letters, digits, '-' or '_'",
        ));
    }
    let root = std::env::var_os("DSH_HOME")
        .map(PathBuf::from)
        .unwrap_or(home_dir()?.join(".dsh"));
    let path = root.join("profiles").join(profile).join("cordis.patch.yml");
    let dumped = dump_deepseek_config(profile);
    let (existing, parser) = if let Some(dumped) = dumped {
        (find_deepseek_hub(&dumped), "dsh-dump-config")
    } else if path.is_file() {
        (
            find_deepseek_hub(&std::fs::read_to_string(&path)?),
            "canonical-block-fallback",
        )
    } else {
        (None, "missing")
    };
    let matches_gateway = existing
        .as_ref()
        .and_then(|value| value["command"].as_str())
        .is_some_and(|command| same_path(command, gateway));
    Ok(json!({
        "operation": "gateway_config_import_plan",
        "mode": "read_only",
        "apply_supported": false,
        "action": if matches_gateway { "none" } else { "merge_recommended_fragment_manually" },
        "client": "deepseek-harness",
        "profile": profile,
        "config_path": path,
        "exists": path.is_file(),
        "configured": existing.is_some(),
        "compatible": matches_gateway,
        "existing": existing,
        "parser": parser,
        "gateway": gateway,
        "mutates_config": false,
        "recommended": deepseek_snippet(gateway)
    }))
}

fn dump_deepseek_config(profile: &str) -> Option<String> {
    #[cfg(windows)]
    let mut command = {
        let directory = std::env::var_os("PATH")
            .into_iter()
            .flat_map(|value| std::env::split_paths(&value).collect::<Vec<_>>())
            .find_map(|directory| {
                ["dsh.cmd", "dsh.bat", "dsh.exe"]
                    .into_iter()
                    .map(|name| directory.join(name))
                    .find(|candidate| candidate.is_file())
            })?;
        let extension = directory
            .extension()
            .and_then(|value| value.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        if extension == "cmd" || extension == "bat" {
            let mut command = std::process::Command::new(
                std::env::var_os("COMSPEC").unwrap_or_else(|| "cmd.exe".into()),
            );
            command.arg("/D").arg("/C").arg(directory);
            command
        } else {
            std::process::Command::new(directory)
        }
    };
    #[cfg(not(windows))]
    let mut command = std::process::Command::new("dsh");

    let output = command
        .args(["--profile", profile, "--dump-config"])
        .output()
        .ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8(output.stdout).ok())
        .flatten()
}

fn find_deepseek_hub(input: &str) -> Option<Value> {
    let mut in_manager = false;
    let mut in_servers = false;
    let mut in_hub = false;
    let mut command = None;
    for line in input.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("- ")
            && let Some((key, value)) = yaml_key_value(rest)
            && key == "id"
        {
            in_manager = yaml_scalar(value) == "mcp-manager";
            in_servers = false;
            in_hub = false;
            continue;
        }
        if !in_manager {
            continue;
        }
        let Some((key, value)) = yaml_key_value(trimmed) else {
            continue;
        };
        if key == "config" {
            continue;
        }
        if key == "servers" {
            in_servers = true;
            continue;
        }
        if in_servers && key == "hub" {
            in_hub = true;
            continue;
        }
        if in_hub && key == "command" {
            command = Some(yaml_scalar(value));
            break;
        }
    }
    command.map(|command| json!({"name": "hub", "command": command}))
}

fn yaml_key_value(line: &str) -> Option<(String, &str)> {
    let (key, value) = line.split_once(':')?;
    let key = key.trim().trim_matches(['\'', '"']);
    (!key.is_empty()).then(|| (key.to_owned(), value.trim()))
}

fn yaml_scalar(input: &str) -> String {
    let input = input.trim();
    if let Some(rest) = input.strip_prefix('\'') {
        let mut value = String::new();
        let mut characters = rest.chars().peekable();
        while let Some(character) = characters.next() {
            if character == '\'' {
                if characters.peek() == Some(&'\'') {
                    characters.next();
                    value.push('\'');
                } else {
                    return value;
                }
            } else {
                value.push(character);
            }
        }
        return value;
    }
    if let Some(rest) = input.strip_prefix('"') {
        let mut escaped = false;
        let mut value = String::new();
        for character in rest.chars() {
            if escaped {
                value.push(character);
                escaped = false;
            } else if character == '\\' {
                escaped = true;
            } else if character == '"' {
                break;
            } else {
                value.push(character);
            }
        }
        return value;
    }
    input.split(" #").next().unwrap_or(input).trim().to_owned()
}

fn is_gateway_command(server: &CodexServer, gateway: Option<&Path>) -> bool {
    same_path(&server.command, gateway)
        || server
            .args
            .iter()
            .any(|argument| same_path(argument, gateway))
}

fn same_path(command: &str, gateway: Option<&Path>) -> bool {
    let Some(gateway) = gateway else {
        return false;
    };
    normalize(command) == normalize(&gateway.to_string_lossy())
}

fn normalize(path: &str) -> String {
    path.trim()
        .trim_matches(['\'', '"'])
        .replace('/', "\\")
        .to_ascii_lowercase()
}

fn locate_gateway() -> Option<PathBuf> {
    std::env::var_os("MCP_HUB_GATEWAY_BIN")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::current_exe().ok().and_then(|path| {
                path.parent()
                    .map(|parent| parent.join("mcp-hub-gateway.exe"))
            })
        })
        .filter(|path| path.is_file())
}

fn home_dir() -> HubResult<PathBuf> {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
        .ok_or_else(|| {
            HubError::new(
                HubErrorCode::InvalidConfig,
                "could not determine the current user's home directory",
            )
        })
}

fn codex_snippet(gateway: Option<&Path>) -> String {
    let command = gateway
        .map(|path| path.to_string_lossy().into_owned())
        .unwrap_or_else(|| r"C:\Tools\mcp-hub\mcp-hub-gateway.exe".into());
    format!(
        "[mcp_servers.mcp_hub]\ncommand = '{}'\nargs = []\n",
        command
    )
}

fn deepseek_snippet(gateway: Option<&Path>) -> String {
    let command = gateway
        .map(|path| path.to_string_lossy().into_owned())
        .unwrap_or_else(|| r"C:\Tools\mcp-hub\mcp-hub-gateway.exe".into());
    format!(
        "- id: mcp-manager\n  config:\n    servers:\n      hub:\n        transport: stdio\n        command: '{}'\n        args: []\n        enabled: true\n        startupTimeoutMs: 30000\n        toolCallTimeoutMs: 120000\n",
        command.replace('\'', "''")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codex_inspector_reads_gateway_registration_without_modifying_file() {
        let directory = tempfile::tempdir().unwrap();
        let config_dir = directory.path().join(".codex");
        std::fs::create_dir_all(&config_dir).unwrap();
        let path = config_dir.join("config.toml");
        let gateway = Path::new(r"C:\Tools\mcp-hub\mcp-hub-gateway.exe");
        std::fs::write(
            &path,
            format!(
                "[mcp_servers.mcp_hub]\ncommand = '{}'\nargs = []\n",
                gateway.display()
            ),
        )
        .unwrap();
        let before = std::fs::read(&path).unwrap();

        let result = inspect_codex(Some(directory.path()), Some(gateway)).unwrap();

        assert_eq!(result["configured"], true);
        assert_eq!(result["compatible"], true);
        assert_eq!(result["existing"]["name"], "mcp_hub");
        assert_eq!(result["existing"]["args_count"], 0);
        assert_eq!(result["mode"], "read_only");
        assert_eq!(result["action"], "none");
        assert_eq!(result["mutates_config"], false);
        assert_eq!(std::fs::read(&path).unwrap(), before);
    }

    #[test]
    fn deepseek_inspector_finds_only_the_gateway_in_mcp_manager() {
        let input = r#"
- id: llm
  config:
    servers:
      hub:
        command: other.exe
- id: mcp-manager
  config:
    servers:
      hub:
        transport: stdio
        command: 'C:\Tools\mcp-hub\mcp-hub-gateway.exe'
        args: []
"#;

        let found = find_deepseek_hub(input).unwrap();

        assert_eq!(found["command"], r"C:\Tools\mcp-hub\mcp-hub-gateway.exe");
    }

    #[test]
    fn deepseek_inspector_accepts_quoted_keys_and_ignores_inline_comments() {
        let input = r#"
- "id": "mcp-manager"
  config:
    servers:
      "hub":
        "command": 'C:\Tools\mcp-hub\mcp-hub-gateway.exe' # local gateway
"#;

        let found = find_deepseek_hub(input).unwrap();

        assert_eq!(found["command"], r"C:\Tools\mcp-hub\mcp-hub-gateway.exe");
    }

    #[test]
    fn client_inspector_never_echoes_launcher_arguments() {
        let directory = tempfile::tempdir().unwrap();
        let config_dir = directory.path().join(".codex");
        std::fs::create_dir_all(&config_dir).unwrap();
        std::fs::write(
            config_dir.join("config.toml"),
            "[mcp_servers.mcp_hub]\ncommand = 'launcher.exe'\nargs = ['--token', 'sentinel-secret-value']\n",
        )
        .unwrap();

        let result = inspect_codex(Some(directory.path()), None).unwrap();

        assert_eq!(result["existing"]["args_count"], 2);
        assert!(!result.to_string().contains("sentinel-secret-value"));
    }

    #[test]
    fn snippets_are_valid_for_empty_client_configurations() {
        let gateway = Path::new(r"C:\Tools\mcp-hub\mcp-hub-gateway.exe");
        let codex: CodexConfig = toml::from_str(&codex_snippet(Some(gateway))).unwrap();
        assert_eq!(
            codex.mcp_servers["mcp_hub"].command,
            gateway.to_string_lossy()
        );
        let deepseek = deepseek_snippet(Some(gateway));
        assert!(deepseek.contains("id: mcp-manager"));
        assert!(deepseek.contains("command: 'C:\\Tools\\mcp-hub\\mcp-hub-gateway.exe'"));
    }
}
