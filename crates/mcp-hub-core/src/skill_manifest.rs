use std::collections::HashMap;

use serde_json::Value;

use crate::error::{HubError, HubErrorCode, HubResult};
use crate::model::{CatalogLimits, SkillFileRecord, SkillRecord, SkillStatus};

pub(crate) struct ParsedSkillManifests {
    pub skills: Vec<SkillRecord>,
    pub dynamic_roots: Vec<(usize, String)>,
}

#[derive(Debug, Clone)]
pub(crate) struct SkillDirectoryEntry {
    pub uri: String,
    pub mime_type: Option<String>,
    pub sha256: Option<String>,
    pub size: Option<u64>,
    pub name: Option<String>,
    pub description: Option<String>,
}

pub(crate) fn parse_skill_manifests(
    server_id: &str,
    manifests: &[Value],
    limits: CatalogLimits,
) -> HubResult<ParsedSkillManifests> {
    if manifests.len() > limits.max_items {
        return Err(HubError::new(
            HubErrorCode::UpstreamProtocol,
            format!("server {server_id} returned too many skills"),
        ));
    }

    let mut skills = Vec::with_capacity(manifests.len());
    let mut dynamic_roots = Vec::new();
    for manifest in manifests {
        let uri = manifest.get("uri").and_then(Value::as_str).ok_or_else(|| {
            HubError::new(
                HubErrorCode::UpstreamProtocol,
                format!("server {server_id} skill manifest omitted uri"),
            )
        })?;
        let root_uri = skill_root(uri).ok_or_else(|| {
            HubError::new(
                HubErrorCode::UpstreamProtocol,
                format!("server {server_id} skill entry must end in /SKILL.md: {uri}"),
            )
        })?;
        let name = root_uri
            .rsplit('/')
            .next()
            .filter(|name| !name.is_empty())
            .ok_or_else(|| {
                HubError::new(
                    HubErrorCode::UpstreamProtocol,
                    format!("server {server_id} skill entry has no name: {uri}"),
                )
            })?
            .to_owned();
        let frontmatter = manifest.get("frontmatter").cloned().unwrap_or(Value::Null);
        let description = frontmatter
            .get("description")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);
        let mut skill = SkillRecord {
            server_id: server_id.to_owned(),
            name,
            entry_uri: uri.to_owned(),
            description,
            frontmatter,
            files: Vec::new(),
            status: SkillStatus::Available,
            diagnostics: Vec::new(),
        };

        match manifest.get("resources") {
            Some(Value::Array(resources)) => {
                let mut by_uri: HashMap<String, SkillFileRecord> = HashMap::new();
                for resource in resources {
                    match parse_static_file(resource) {
                        Ok(mut file) => {
                            let prefix = format!("{root_uri}/");
                            let Some(relative) = file.uri.strip_prefix(&prefix) else {
                                mark_conflict(
                                    &mut skill,
                                    format!("skill file {} escapes root {root_uri}", file.uri),
                                );
                                continue;
                            };
                            file.relative_path = relative.to_owned();
                            if let Some(previous) = by_uri.get(&file.uri) {
                                if previous.sha256 != file.sha256 || previous.size != file.size {
                                    mark_conflict(
                                        &mut skill,
                                        format!("conflicting declarations for {}", file.uri),
                                    );
                                }
                            } else {
                                by_uri.insert(file.uri.clone(), file);
                            }
                        }
                        Err(error) => mark_conflict(&mut skill, error.message().to_owned()),
                    }
                }
                if !by_uri.contains_key(uri) {
                    mark_conflict(&mut skill, format!("manifest omits entry {uri}"));
                }
                skill.files = by_uri.into_values().collect();
                skill
                    .files
                    .sort_by(|left, right| left.relative_path.cmp(&right.relative_path));
            }
            Some(Value::String(mode)) if mode == "dynamic" => {
                dynamic_roots.push((skills.len(), root_uri.to_owned()));
            }
            _ => mark_conflict(&mut skill, "resources must be an array or dynamic".into()),
        }
        skills.push(skill);
    }
    Ok(ParsedSkillManifests {
        skills,
        dynamic_roots,
    })
}

pub(crate) fn apply_directory_entries(
    skills: &mut [SkillRecord],
    dynamic_roots: &[(usize, String)],
    directories: &HashMap<String, Vec<SkillDirectoryEntry>>,
) -> HubResult<()> {
    for (skill_index, root) in dynamic_roots {
        let skill = skills.get_mut(*skill_index).ok_or_else(|| {
            HubError::new(HubErrorCode::Internal, "skill owner index is out of range")
        })?;
        let prefix = format!("{root}/");
        let mut by_uri = skill
            .files
            .drain(..)
            .map(|file| (file.uri.clone(), file))
            .collect::<HashMap<_, _>>();
        for (directory, entries) in directories {
            if directory != root && !directory.starts_with(&format!("{prefix}")) {
                continue;
            }
            for entry in entries {
                if !entry.uri.starts_with(&prefix) {
                    mark_conflict(
                        skill,
                        format!("directory {directory} returned unrelated URI {}", entry.uri),
                    );
                    continue;
                }
                let relative_path = entry.uri[prefix.len()..].replace('\\', "/");
                let file = SkillFileRecord {
                    uri: entry.uri.clone(),
                    relative_path,
                    sha256: entry.sha256.clone(),
                    size: entry.size,
                    name: entry.name.clone(),
                    description: entry.description.clone(),
                    mime_type: entry.mime_type.clone(),
                };
                if let Some(previous) = by_uri.get(&entry.uri) {
                    if previous.sha256 != file.sha256 || previous.size != file.size {
                        mark_conflict(skill, format!("conflicting declarations for {}", entry.uri));
                    }
                } else {
                    by_uri.insert(entry.uri.clone(), file);
                }
            }
        }
        if let Some(entry) = by_uri.get(&skill.entry_uri) {
            skill.description = skill
                .description
                .take()
                .or_else(|| entry.description.clone());
        } else {
            mark_conflict(
                skill,
                format!("dynamic directory omits entry {}", skill.entry_uri),
            );
        }
        skill.files = by_uri.into_values().collect();
        skill
            .files
            .sort_by(|left, right| left.relative_path.cmp(&right.relative_path));
    }
    mark_global_conflicts(skills);
    Ok(())
}

pub(crate) fn mark_global_conflicts(skills: &mut [SkillRecord]) {
    let mut owners: HashMap<String, Vec<usize>> = HashMap::new();
    let mut integrity: HashMap<String, (Option<String>, Option<u64>)> = HashMap::new();
    let mut conflicts = Vec::new();
    for (skill_index, skill) in skills.iter().enumerate() {
        for file in &skill.files {
            owners
                .entry(file.uri.clone())
                .or_default()
                .push(skill_index);
            let current = (file.sha256.clone(), file.size);
            match integrity.get(&file.uri) {
                None => {
                    integrity.insert(file.uri.clone(), current);
                }
                Some(previous) if previous == &current => {}
                Some(_) => conflicts.push(file.uri.clone()),
            }
        }
    }
    conflicts.sort();
    conflicts.dedup();
    for uri in conflicts {
        if let Some(file_owners) = owners.get(&uri) {
            for owner in file_owners {
                if let Some(skill) = skills.get_mut(*owner) {
                    mark_conflict(skill, format!("conflicting declarations for {uri}"));
                }
            }
        }
    }
}

fn parse_static_file(value: &Value) -> HubResult<SkillFileRecord> {
    let uri = value
        .get("uri")
        .and_then(Value::as_str)
        .ok_or_else(|| HubError::new(HubErrorCode::UpstreamProtocol, "skill file omitted uri"))?
        .to_owned();
    let digest = value.get("digest").and_then(Value::as_str).ok_or_else(|| {
        HubError::new(
            HubErrorCode::UpstreamProtocol,
            format!("skill file {uri} omitted digest"),
        )
    })?;
    let sha256 = parse_digest(digest).ok_or_else(|| {
        HubError::new(
            HubErrorCode::UpstreamProtocol,
            format!("skill file {uri} has invalid digest"),
        )
    })?;
    let size = value.get("size").and_then(Value::as_u64).ok_or_else(|| {
        HubError::new(
            HubErrorCode::UpstreamProtocol,
            format!("skill file {uri} omitted size"),
        )
    })?;
    Ok(SkillFileRecord {
        relative_path: relative_skill_path(&uri)?,
        uri,
        sha256: Some(sha256),
        size: Some(size),
        name: string_field(value, "name"),
        description: string_field(value, "description"),
        mime_type: string_field(value, "mimeType"),
    })
}

pub(crate) fn parse_directory_entry(value: &Value) -> HubResult<SkillDirectoryEntry> {
    let uri = value
        .get("uri")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            HubError::new(
                HubErrorCode::UpstreamProtocol,
                "skill directory entry omitted uri",
            )
        })?
        .to_owned();
    let sha256 = match value.get("digest") {
        None | Some(Value::Null) => None,
        Some(Value::String(digest)) => Some(parse_digest(digest).ok_or_else(|| {
            HubError::new(
                HubErrorCode::UpstreamProtocol,
                format!("skill directory entry {uri} has invalid digest"),
            )
        })?),
        Some(_) => {
            return Err(HubError::new(
                HubErrorCode::UpstreamProtocol,
                format!("skill directory entry {uri} has invalid digest"),
            ));
        }
    };
    let size = match value.get("size") {
        None | Some(Value::Null) => None,
        Some(value) => Some(value.as_u64().ok_or_else(|| {
            HubError::new(
                HubErrorCode::UpstreamProtocol,
                format!("skill directory entry {uri} has invalid size"),
            )
        })?),
    };
    Ok(SkillDirectoryEntry {
        uri,
        mime_type: string_field(value, "mimeType"),
        sha256,
        size,
        name: string_field(value, "name"),
        description: string_field(value, "description"),
    })
}

pub(crate) fn skill_root(entry_uri: &str) -> Option<&str> {
    entry_uri.strip_suffix("/SKILL.md")
}

fn relative_skill_path(uri: &str) -> HubResult<String> {
    let root = skill_root(uri).or_else(|| uri.rsplit_once('/').map(|(root, _)| root));
    let root = root.ok_or_else(|| {
        HubError::new(
            HubErrorCode::UpstreamProtocol,
            format!("skill file has invalid URI {uri}"),
        )
    })?;
    let relative = uri.strip_prefix(&format!("{root}/")).ok_or_else(|| {
        HubError::new(
            HubErrorCode::UpstreamProtocol,
            format!("skill file {uri} has no relative path"),
        )
    })?;
    Ok(relative.to_owned())
}

fn parse_digest(input: &str) -> Option<String> {
    let digest = input.strip_prefix("sha256:")?;
    (digest.len() == 64
        && digest
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)))
    .then(|| digest.to_owned())
}

fn string_field(value: &Value, key: &str) -> Option<String> {
    value
        .get(key)
        .and_then(Value::as_str)
        .map(ToOwned::to_owned)
}

fn mark_conflict(skill: &mut SkillRecord, diagnostic: String) {
    skill.status = SkillStatus::Conflict;
    if !skill.diagnostics.contains(&diagnostic) {
        skill.diagnostics.push(diagnostic);
    }
}
