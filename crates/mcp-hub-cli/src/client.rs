use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use mcp_hub_core::{HubError, HubErrorCode, HubResult};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use uuid::Uuid;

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

#[derive(Debug, Clone, Serialize, Deserialize)]
struct BackupRecord {
    version: u32,
    id: String,
    client: String,
    profile: String,
    config_path: PathBuf,
    had_original: bool,
    original_sha256: Option<String>,
    applied_sha256: String,
    created_at_unix_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    undone_at_unix_ms: Option<u64>,
}

pub fn configure(
    data_root: &Path,
    client: ClientKind,
    profile: &str,
    project: Option<&Path>,
    apply: bool,
    dry_run: bool,
) -> HubResult<Value> {
    if apply && dry_run {
        return Err(HubError::new(
            HubErrorCode::InvalidArguments,
            "--apply and --dry-run cannot be used together",
        ));
    }
    let gateway = locate_gateway().ok_or_else(|| {
        HubError::new(
            HubErrorCode::InvalidConfig,
            "mcp-hub-gateway.exe was not found beside mcp-hub.exe; set MCP_HUB_GATEWAY_BIN or install the release package together",
        )
    })?;
    configure_with_gateway(
        data_root, client, profile, project, &gateway, apply, dry_run,
    )
}

fn configure_with_gateway(
    data_root: &Path,
    client: ClientKind,
    profile: &str,
    project: Option<&Path>,
    gateway: &Path,
    apply: bool,
    dry_run: bool,
) -> HubResult<Value> {
    if apply && dry_run {
        return Err(HubError::new(
            HubErrorCode::InvalidArguments,
            "--apply and --dry-run cannot be used together",
        ));
    }
    let (path, effective_profile) = client_config_path(client, profile, project)?;
    let original = if path.exists() {
        Some(std::fs::read(&path)?)
    } else {
        None
    };
    let existing = match original.as_deref() {
        Some(bytes) => std::str::from_utf8(bytes).map_err(|error| {
            HubError::new(
                HubErrorCode::InvalidConfig,
                format!("{} is not valid UTF-8: {error}", path.display()),
            )
        })?,
        None => "",
    };
    let proposed = match client {
        ClientKind::Codex => merge_codex_config(existing, gateway)?,
        ClientKind::DeepseekHarness => merge_deepseek_config(existing, gateway)?,
    };
    let current_sha256 = original.as_deref().map(sha256_hex);
    let proposed_sha256 = sha256_hex(proposed.as_bytes());
    let changed = original.as_deref() != Some(proposed.as_bytes());
    let mut result = json!({
        "operation": "gateway_config_plan",
        "mode": if apply && changed { "apply" } else { "plan" },
        "client": client_name(client),
        "profile": effective_profile,
        "config_path": path,
        "exists": original.is_some(),
        "current_sha256": current_sha256,
        "proposed_sha256": proposed_sha256,
        "changed": changed,
        "mutates_config": apply && changed,
        "gateway": gateway,
        "already_configured": !changed,
    });
    if !apply || !changed {
        result["proposed_content"] = Value::String(proposed);
        result["dry_run"] = Value::Bool(!apply);
        return Ok(result);
    }

    let record = create_backup(
        data_root,
        client,
        &effective_profile,
        &path,
        original.as_deref(),
        proposed.as_bytes(),
    )?;
    atomic_write(&path, proposed.as_bytes())?;
    let backup_directory = backup_directory(data_root, &record.id);
    result["operation"] = Value::String("gateway_config_apply".into());
    result["mode"] = Value::String("applied".into());
    result["dry_run"] = Value::Bool(false);
    result["backup_id"] = Value::String(record.id.clone());
    result["backup_path"] = Value::String(
        if record.had_original {
            backup_directory.join("original.bin")
        } else {
            backup_directory.clone()
        }
        .to_string_lossy()
        .into_owned(),
    );
    result["metadata_path"] = Value::String(
        backup_directory
            .join("metadata.json")
            .to_string_lossy()
            .into_owned(),
    );
    result["had_original"] = Value::Bool(record.had_original);
    result["undo"] = Value::String(format!("mcp-hub client undo {}", record.id));
    Ok(result)
}

pub fn undo(data_root: &Path, backup_id: &str, force: bool, dry_run: bool) -> HubResult<Value> {
    undo_backup(data_root, backup_id, force, dry_run)
}

fn client_config_path(
    client: ClientKind,
    profile: &str,
    project: Option<&Path>,
) -> HubResult<(PathBuf, String)> {
    match client {
        ClientKind::Codex => {
            let path = match project {
                Some(project) => project.join(".codex").join("config.toml"),
                None => home_dir()?.join(".codex").join("config.toml"),
            };
            Ok((path, String::new()))
        }
        ClientKind::DeepseekHarness => {
            validate_deepseek_profile(profile)?;
            if project.is_some() {
                return Err(HubError::new(
                    HubErrorCode::InvalidArguments,
                    "--project is only valid for the codex client",
                ));
            }
            let root = std::env::var_os("DSH_HOME")
                .map(PathBuf::from)
                .unwrap_or(home_dir()?.join(".dsh"));
            Ok((
                root.join("profiles").join(profile).join("cordis.patch.yml"),
                profile.to_owned(),
            ))
        }
    }
}

fn validate_deepseek_profile(profile: &str) -> HubResult<()> {
    if profile
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
    {
        Ok(())
    } else {
        Err(HubError::new(
            HubErrorCode::InvalidArguments,
            "profile must contain only ASCII letters, digits, '-' or '_'",
        ))
    }
}

fn client_name(client: ClientKind) -> &'static str {
    match client {
        ClientKind::Codex => "codex",
        ClientKind::DeepseekHarness => "deepseek-harness",
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn current_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .try_into()
        .unwrap_or(u64::MAX)
}

fn backup_directory(data_root: &Path, id: &str) -> PathBuf {
    data_root.join("backups").join("client-config").join(id)
}

fn create_backup(
    data_root: &Path,
    client: ClientKind,
    profile: &str,
    target: &Path,
    original: Option<&[u8]>,
    applied: &[u8],
) -> HubResult<BackupRecord> {
    let id = Uuid::new_v4().to_string();
    let directory = backup_directory(data_root, &id);
    std::fs::create_dir_all(&directory)?;
    if let Some(original) = original {
        std::fs::write(directory.join("original.bin"), original)?;
    }
    let record = BackupRecord {
        version: 1,
        id,
        client: client_name(client).into(),
        profile: profile.into(),
        config_path: target.to_path_buf(),
        had_original: original.is_some(),
        original_sha256: original.map(sha256_hex),
        applied_sha256: sha256_hex(applied),
        created_at_unix_ms: current_unix_ms(),
        undone_at_unix_ms: None,
    };
    std::fs::write(
        directory.join("metadata.json"),
        serde_json::to_vec_pretty(&record)?,
    )?;
    Ok(record)
}

fn read_backup_record(data_root: &Path, id: &str) -> HubResult<BackupRecord> {
    if id.is_empty()
        || id.len() > 64
        || !id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
    {
        return Err(HubError::new(
            HubErrorCode::InvalidArguments,
            "backup id is invalid",
        ));
    }
    let path = backup_directory(data_root, id).join("metadata.json");
    let bytes = std::fs::read(&path).map_err(|error| {
        HubError::new(
            HubErrorCode::InvalidArguments,
            format!("reading backup record {}: {error}", path.display()),
        )
    })?;
    serde_json::from_slice(&bytes).map_err(|error| {
        HubError::new(
            HubErrorCode::InvalidConfig,
            format!("parsing backup record {}: {error}", path.display()),
        )
    })
}

fn undo_backup(data_root: &Path, backup_id: &str, force: bool, dry_run: bool) -> HubResult<Value> {
    let mut record = read_backup_record(data_root, backup_id)?;
    if record.undone_at_unix_ms.is_some() {
        return Err(HubError::new(
            HubErrorCode::InvalidConfig,
            "this client configuration backup has already been undone",
        ));
    }
    let current = if record.config_path.exists() {
        Some(std::fs::read(&record.config_path)?)
    } else {
        None
    };
    let current_sha256 = current.as_deref().map(sha256_hex);
    let matches_applied = current_sha256.as_deref() == Some(record.applied_sha256.as_str());
    if !matches_applied && !force {
        return Err(HubError::new(
            HubErrorCode::InvalidConfig,
            format!(
                "{} changed after mcp-hub applied the configuration; use --force to replace or remove it",
                record.config_path.display()
            ),
        )
        .with_details(json!({
            "config_path": record.config_path,
            "expected_sha256": record.applied_sha256,
            "current_sha256": current_sha256,
            "force_required": true
        })));
    }
    let action = if record.had_original {
        "restore_original"
    } else {
        "remove_created_config"
    };
    let mut result = json!({
        "operation": "gateway_config_undo_plan",
        "mode": if dry_run { "dry_run" } else { "undo" },
        "backup_id": record.id,
        "client": record.client,
        "profile": record.profile,
        "config_path": record.config_path,
        "action": action,
        "force": force,
        "matches_applied_sha256": matches_applied,
        "mutates_config": !dry_run,
        "dry_run": dry_run
    });
    if dry_run {
        return Ok(result);
    }

    if record.had_original {
        let original_path = backup_directory(data_root, &record.id).join("original.bin");
        let original = std::fs::read(&original_path)?;
        let digest = sha256_hex(&original);
        if record.original_sha256.as_deref() != Some(digest.as_str()) {
            return Err(HubError::new(
                HubErrorCode::IntegrityMismatch,
                format!(
                    "backup payload {} no longer matches its recorded SHA-256",
                    original_path.display()
                ),
            ));
        }
        atomic_write(&record.config_path, &original)?;
    } else if record.config_path.exists() {
        std::fs::remove_file(&record.config_path)?;
    }

    record.undone_at_unix_ms = Some(current_unix_ms());
    let metadata_path = backup_directory(data_root, &record.id).join("metadata.json");
    atomic_write(&metadata_path, &serde_json::to_vec_pretty(&record)?)?;
    result["operation"] = Value::String("gateway_config_undo".into());
    result["mode"] = Value::String("undone".into());
    result["undone_at_unix_ms"] = json!(record.undone_at_unix_ms);
    Ok(result)
}

fn atomic_write(path: &Path, bytes: &[u8]) -> HubResult<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let name = path
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or("config");
    let temporary = path.with_file_name(format!(".{name}.mcp-hub-{}.tmp", Uuid::new_v4()));
    std::fs::write(&temporary, bytes)?;
    if let Err(error) = replace_file_atomically(&temporary, path) {
        let _ = std::fs::remove_file(&temporary);
        return Err(HubError::new(
            HubErrorCode::Io,
            format!("replacing {}: {error}", path.display()),
        ));
    }
    Ok(())
}

#[cfg(not(windows))]
fn replace_file_atomically(source: &Path, destination: &Path) -> std::io::Result<()> {
    std::fs::rename(source, destination)
}

#[cfg(windows)]
fn replace_file_atomically(source: &Path, destination: &Path) -> std::io::Result<()> {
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
    // SAFETY: both paths are NUL-terminated UTF-16 buffers for this call.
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

fn merge_codex_config(existing: &str, gateway: &Path) -> HubResult<String> {
    let parsed: CodexConfig = toml::from_str(existing)?;
    if parsed
        .mcp_servers
        .get("mcp_hub")
        .is_some_and(|server| is_gateway_command(server, Some(gateway)))
    {
        return Ok(existing.to_owned());
    }

    let line_ending = if existing.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let normalized = existing.replace("\r\n", "\n");
    let trailing_newline = normalized.ends_with('\n');
    let mut lines = normalized
        .lines()
        .map(ToOwned::to_owned)
        .collect::<Vec<_>>();
    let replacement = codex_block(gateway)
        .lines()
        .map(ToOwned::to_owned)
        .collect::<Vec<_>>();
    let target = ["mcp_servers", "mcp_hub"];
    if let Some((start, end)) = find_toml_section(&lines, &target) {
        lines.splice(start..end, replacement);
    } else {
        if !lines.is_empty() && !lines.last().is_some_and(|line| line.trim().is_empty()) {
            lines.push(String::new());
        }
        lines.extend(replacement);
    }
    let mut merged = lines.join("\n");
    if trailing_newline || !merged.ends_with('\n') || !merged.is_empty() {
        merged.push('\n');
    }
    if line_ending == "\r\n" {
        merged = merged.replace('\n', "\r\n");
    }
    let parsed: CodexConfig = toml::from_str(&merged).map_err(|error| {
        HubError::new(
            HubErrorCode::InvalidConfig,
            format!("the merged Codex configuration is not valid TOML: {error}"),
        )
    })?;
    if !parsed
        .mcp_servers
        .get("mcp_hub")
        .is_some_and(|server| is_gateway_command(server, Some(gateway)))
    {
        return Err(HubError::new(
            HubErrorCode::InvalidConfig,
            "Codex configuration merge did not produce the expected mcp_servers.mcp_hub entry",
        ));
    }
    Ok(merged)
}

fn codex_block(gateway: &Path) -> String {
    format!(
        "[mcp_servers.mcp_hub]\ncommand = {}\nargs = []\n",
        toml_basic_string(&gateway.to_string_lossy())
    )
}

fn toml_basic_string(value: &str) -> String {
    let mut output = String::from("\"");
    for character in value.chars() {
        match character {
            '\\' => output.push_str("\\\\"),
            '"' => output.push_str("\\\""),
            '\n' => output.push_str("\\n"),
            '\r' => output.push_str("\\r"),
            '\t' => output.push_str("\\t"),
            character if character.is_control() => {
                output.push_str(&format!("\\u{:04x}", character as u32));
            }
            character => output.push(character),
        }
    }
    output.push('"');
    output
}

fn find_toml_section(lines: &[String], target: &[&str]) -> Option<(usize, usize)> {
    let start = lines
        .iter()
        .position(|line| toml_table_path(line).as_deref() == Some(target))?;
    let end = lines
        .iter()
        .enumerate()
        .skip(start + 1)
        .find_map(|(index, line)| toml_table_path(line).map(|_| index))
        .unwrap_or(lines.len());
    Some((start, end))
}

fn toml_table_path(line: &str) -> Option<Vec<&str>> {
    let trimmed = line.trim();
    if !trimmed.starts_with('[') || trimmed.starts_with("[[") {
        return None;
    }
    let mut quote = None;
    let mut escaped = false;
    let mut closing = None;
    for (index, character) in trimmed.char_indices().skip(1) {
        if let Some(active) = quote {
            if active == '"' && character == '\\' && !escaped {
                escaped = true;
                continue;
            }
            if character == active && !escaped {
                quote = None;
            }
            escaped = false;
        } else if character == '"' || character == '\'' {
            quote = Some(character);
        } else if character == ']' {
            closing = Some(index);
            break;
        }
    }
    let inside = &trimmed[1..closing?];
    split_toml_key(inside)
}

fn split_toml_key(input: &str) -> Option<Vec<&str>> {
    let mut parts = Vec::new();
    let mut start = 0;
    let mut quote = None;
    let mut escaped = false;
    for (index, character) in input.char_indices() {
        if let Some(active) = quote {
            if active == '"' && character == '\\' && !escaped {
                escaped = true;
                continue;
            }
            if character == active && !escaped {
                quote = None;
            }
            escaped = false;
        } else if character == '"' || character == '\'' {
            quote = Some(character);
        } else if character == '.' {
            parts.push(unquote_toml_key(input[start..index].trim())?);
            start = index + 1;
        }
    }
    if quote.is_some() {
        return None;
    }
    parts.push(unquote_toml_key(input[start..].trim())?);
    (!parts.is_empty() && parts.iter().all(|part| !part.is_empty())).then_some(parts)
}

fn unquote_toml_key(input: &str) -> Option<&str> {
    if input.is_empty() {
        return None;
    }
    if let Some(value) = input
        .strip_prefix('\'')
        .and_then(|value| value.strip_suffix('\''))
    {
        return Some(value);
    }
    if let Some(value) = input
        .strip_prefix('"')
        .and_then(|value| value.strip_suffix('"'))
    {
        return Some(value);
    }
    Some(input)
}

fn merge_deepseek_config(existing: &str, gateway: &Path) -> HubResult<String> {
    if find_deepseek_hub(existing)
        .and_then(|value| value["command"].as_str().map(ToOwned::to_owned))
        .is_some_and(|command| same_path(&command, Some(gateway)))
    {
        return Ok(existing.to_owned());
    }

    let line_ending = if existing.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let normalized = existing.replace("\r\n", "\n");
    let had_trailing_newline = normalized.ends_with('\n');
    let mut lines = normalized
        .lines()
        .map(ToOwned::to_owned)
        .collect::<Vec<_>>();
    reject_tabs_in_yaml_structure(&lines)?;
    let managers = lines
        .iter()
        .enumerate()
        .filter_map(|(index, line)| top_level_yaml_id(line).map(|id| (index, id)))
        .filter(|(_, id)| id == "mcp-manager")
        .map(|(index, _)| index)
        .collect::<Vec<_>>();
    if managers.len() > 1 {
        return Err(HubError::new(
            HubErrorCode::InvalidConfig,
            "DeepSeek Harness configuration contains duplicate top-level mcp-manager entries",
        ));
    }
    let hub_lines = deepseek_hub_lines(6, gateway);
    if let Some(&manager_start) = managers.first() {
        let manager_end = yaml_block_end(&lines, manager_start, lines.len(), 0);
        let config_index = find_yaml_child(&lines, manager_start + 1, manager_end, 2, "config");
        if let Some(config_index) = config_index {
            let config_end = yaml_block_end(&lines, config_index, manager_end, 2);
            let servers_index = find_yaml_child(&lines, config_index + 1, config_end, 4, "servers");
            if let Some(servers_index) = servers_index {
                let servers_end = yaml_block_end(&lines, servers_index, config_end, 4);
                if let Some(hub_index) =
                    find_yaml_child(&lines, servers_index + 1, servers_end, 6, "hub")
                {
                    let hub_end = yaml_block_end(&lines, hub_index, servers_end, 6);
                    lines.splice(hub_index..hub_end, hub_lines);
                } else {
                    let insertion = yaml_content_end(&lines, servers_index + 1, servers_end);
                    lines.splice(insertion..insertion, hub_lines);
                }
            } else {
                let insertion = yaml_content_end(&lines, config_index + 1, config_end);
                let mut block = vec!["    servers:".to_owned()];
                block.extend(hub_lines);
                lines.splice(insertion..insertion, block);
            }
        } else {
            let insertion = yaml_content_end(&lines, manager_start + 1, manager_end);
            let mut block = vec!["  config:".to_owned(), "    servers:".to_owned()];
            block.extend(hub_lines);
            lines.splice(insertion..insertion, block);
        }
    } else {
        if !lines.is_empty() && !lines.last().is_some_and(|line| line.trim().is_empty()) {
            lines.push(String::new());
        }
        lines.push("- id: mcp-manager".to_owned());
        lines.push("  config:".to_owned());
        lines.push("    servers:".to_owned());
        lines.extend(hub_lines);
    }

    let mut merged = lines.join("\n");
    if had_trailing_newline || !merged.ends_with('\n') || !merged.is_empty() {
        merged.push('\n');
    }
    if line_ending == "\r\n" {
        merged = merged.replace('\n', "\r\n");
    }
    let configured = find_deepseek_hub(&merged)
        .and_then(|value| value["command"].as_str().map(ToOwned::to_owned))
        .is_some();
    if !configured {
        return Err(HubError::new(
            HubErrorCode::InvalidConfig,
            "DeepSeek Harness configuration merge did not produce a readable hub command",
        ));
    }
    Ok(merged)
}

fn deepseek_hub_lines(indent: usize, gateway: &Path) -> Vec<String> {
    let prefix = " ".repeat(indent);
    let child = " ".repeat(indent + 2);
    let command = gateway.to_string_lossy().replace('\'', "''");
    vec![
        format!("{prefix}hub:"),
        format!("{child}transport: stdio"),
        format!("{child}command: '{command}'"),
        format!("{child}args: []"),
        format!("{child}enabled: true"),
        format!("{child}startupTimeoutMs: 30000"),
        format!("{child}toolCallTimeoutMs: 120000"),
    ]
}

fn top_level_yaml_id(line: &str) -> Option<String> {
    let rest = line.strip_prefix("- ")?;
    let (key, value) = yaml_key_value(rest)?;
    (key == "id").then(|| yaml_scalar(value))
}

fn reject_tabs_in_yaml_structure(lines: &[String]) -> HubResult<()> {
    if lines.iter().any(|line| {
        let leading = line
            .chars()
            .take_while(|character| *character == ' ' || *character == '\t')
            .collect::<String>();
        leading.contains('\t')
    }) {
        return Err(HubError::new(
            HubErrorCode::InvalidConfig,
            "DeepSeek Harness configuration uses tab indentation; mcp-hub refuses to merge an ambiguous YAML layout",
        ));
    }
    Ok(())
}

fn yaml_indent(line: &str) -> Option<usize> {
    let trimmed = line.trim();
    if trimmed.is_empty() || trimmed.starts_with('#') {
        return None;
    }
    Some(line.bytes().take_while(|byte| *byte == b' ').count())
}

fn yaml_block_end(lines: &[String], start: usize, limit: usize, indent: usize) -> usize {
    lines
        .iter()
        .enumerate()
        .take(limit)
        .skip(start + 1)
        .find_map(|(index, line)| {
            yaml_indent(line)
                .filter(|current| *current <= indent)
                .map(|_| index)
        })
        .unwrap_or(limit)
}

fn find_yaml_child(
    lines: &[String],
    start: usize,
    limit: usize,
    indent: usize,
    key: &str,
) -> Option<usize> {
    lines
        .iter()
        .enumerate()
        .take(limit)
        .skip(start)
        .find_map(|(index, line)| {
            (yaml_indent(line) == Some(indent)
                && yaml_key_value(line.trim()).is_some_and(|(candidate, _)| candidate == key))
            .then_some(index)
        })
}

fn yaml_content_end(lines: &[String], start: usize, limit: usize) -> usize {
    let mut index = limit;
    while index > start && lines[index - 1].trim().is_empty() {
        index -= 1;
    }
    index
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

    #[test]
    fn codex_merge_preserves_unrelated_tables_and_replaces_only_mcp_hub() {
        let existing = r#"
[model]
name = "keep-me"

[mcp_servers.mcp_hub]
command = "old.exe"
args = ["old"]

[other]
value = true
"#;
        let merged =
            merge_codex_config(existing, Path::new(r"C:\Tools\mcp-hub\mcp-hub-gateway.exe"))
                .unwrap();
        assert!(merged.contains("[model]"));
        assert!(merged.contains("[other]"));
        assert!(!merged.contains("old.exe"));
        assert!(merged.contains("mcp-hub-gateway.exe"));
    }

    #[test]
    fn deepseek_merge_adds_hub_without_removing_sibling_servers() {
        let existing = r#"
- id: mcp-manager
  config:
    servers:
      docs:
        transport: stdio
        command: 'docs.exe'
"#;
        let merged =
            merge_deepseek_config(existing, Path::new(r"C:\Tools\mcp-hub\mcp-hub-gateway.exe"))
                .unwrap();
        assert!(merged.contains("docs.exe"));
        assert!(merged.contains("      hub:"));
        assert!(merged.contains("mcp-hub-gateway.exe"));
    }

    #[test]
    fn backup_record_restores_original_and_rejects_external_changes() {
        let data_root = tempfile::tempdir().unwrap();
        let target = data_root.path().join("client.toml");
        std::fs::write(&target, "original").unwrap();
        let record = create_backup(
            data_root.path(),
            ClientKind::Codex,
            "",
            &target,
            Some(b"original"),
            b"applied",
        )
        .unwrap();
        std::fs::write(&target, "user edited").unwrap();
        assert_eq!(
            undo_backup(data_root.path(), &record.id, false, false)
                .unwrap_err()
                .code(),
            HubErrorCode::InvalidConfig
        );

        undo_backup(data_root.path(), &record.id, true, false).unwrap();
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "original");
    }

    #[test]
    fn configure_plan_does_not_write_and_apply_can_be_undone() {
        let data_root = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        let gateway = Path::new(r"C:\Tools\mcp-hub\mcp-hub-gateway.exe");
        let target = project.path().join(".codex").join("config.toml");

        let plan = configure_with_gateway(
            data_root.path(),
            ClientKind::Codex,
            "",
            Some(project.path()),
            gateway,
            false,
            false,
        )
        .unwrap();
        assert_eq!(plan["dry_run"], true);
        assert_eq!(plan["mutates_config"], false);
        assert!(!target.exists());

        let applied = configure_with_gateway(
            data_root.path(),
            ClientKind::Codex,
            "",
            Some(project.path()),
            gateway,
            true,
            false,
        )
        .unwrap();
        assert_eq!(applied["mutates_config"], true);
        assert!(target.is_file());
        let backup_id = applied["backup_id"].as_str().unwrap();

        let undo_plan = undo_backup(data_root.path(), backup_id, false, true).unwrap();
        assert_eq!(undo_plan["mutates_config"], false);
        assert!(target.is_file());

        undo_backup(data_root.path(), backup_id, false, false).unwrap();
        assert!(!target.exists());
    }

    #[test]
    fn configure_apply_is_idempotent_and_does_not_create_another_backup() {
        let data_root = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        let gateway = Path::new(r"C:\Tools\mcp-hub\mcp-hub-gateway.exe");
        configure_with_gateway(
            data_root.path(),
            ClientKind::Codex,
            "",
            Some(project.path()),
            gateway,
            true,
            false,
        )
        .unwrap();
        let second = configure_with_gateway(
            data_root.path(),
            ClientKind::Codex,
            "",
            Some(project.path()),
            gateway,
            true,
            false,
        )
        .unwrap();
        assert_eq!(second["already_configured"], true);
        assert_eq!(second["changed"], false);
        assert!(second.get("backup_id").is_none());
        assert_eq!(
            std::fs::read_dir(data_root.path().join("backups").join("client-config"))
                .unwrap()
                .count(),
            1
        );
    }

    #[test]
    fn deepseek_merge_handles_all_canonical_attachment_points() {
        let gateway = Path::new(r"C:\Tools\mcp-hub\mcp-hub-gateway.exe");

        let empty = merge_deepseek_config("", gateway).unwrap();
        assert!(empty.starts_with("- id: mcp-manager\n"));

        let manager_only = merge_deepseek_config("- id: mcp-manager\n", gateway).unwrap();
        assert!(manager_only.contains("  config:\n    servers:\n      hub:\n"));

        let no_servers =
            merge_deepseek_config("- id: mcp-manager\n  config:\n    mode: web\n", gateway)
                .unwrap();
        assert!(no_servers.contains("    mode: web\n    servers:\n      hub:\n"));

        let old_hub = r#"
- id: mcp-manager
  config:
    servers:
      docs:
        command: 'docs.exe'
      hub:
        command: 'old-hub.exe'
      keep:
        command: 'keep.exe'
"#;
        let replaced = merge_deepseek_config(old_hub, gateway).unwrap();
        assert!(!replaced.contains("old-hub.exe"));
        assert!(replaced.contains("docs.exe"));
        assert!(replaced.contains("keep.exe"));
        assert!(replaced.contains("mcp-hub-gateway.exe"));
    }
}
