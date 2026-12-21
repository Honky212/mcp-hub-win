use std::collections::BTreeMap;
use std::fs;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::{HubError, HubErrorCode, HubResult};
use crate::model::SkillSelection;

const MANIFEST_NAME: &str = ".mcp-hub-manifest.json";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillProfile {
    pub name: String,
    #[serde(default)]
    pub enabled_skills: Vec<SkillSelection>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillExportFile {
    pub relative_path: String,
    pub bytes: Vec<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_size: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillExportItem {
    pub name: String,
    pub files: Vec<SkillExportFile>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct ManifestFile {
    path: String,
    sha256: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct ExportManifest {
    version: u32,
    profile: String,
    files: Vec<ManifestFile>,
}

pub struct SkillExporter {
    destination: PathBuf,
}

impl SkillExporter {
    pub fn new(destination: impl Into<PathBuf>) -> Self {
        Self {
            destination: destination.into(),
        }
    }

    pub fn apply(&self, profile: &SkillProfile, available: &[SkillExportItem]) -> HubResult<()> {
        validate_component(&profile.name)?;
        fs::create_dir_all(&self.destination)?;

        let old_manifest = self.load_manifest()?;
        let by_name = available
            .iter()
            .map(|item| (item.name.as_str(), item))
            .collect::<BTreeMap<_, _>>();
        let mut next_manifest = ExportManifest {
            version: 1,
            profile: profile.name.clone(),
            files: Vec::new(),
        };
        let mut exported_names = std::collections::HashSet::new();

        for selection in &profile.enabled_skills {
            let skill_name = &selection.name;
            validate_component(skill_name)?;
            if !exported_names.insert(skill_name.to_ascii_lowercase()) {
                return Err(HubError::new(
                    HubErrorCode::SkillConflict,
                    format!(
                        "profile {} exports duplicate skill name {skill_name}",
                        profile.name
                    ),
                ));
            }
            let item = by_name.get(skill_name.as_str()).ok_or_else(|| {
                HubError::new(
                    HubErrorCode::InvalidArguments,
                    format!(
                        "profile {} selects unavailable skill {skill_name}",
                        profile.name
                    ),
                )
            })?;
            let mut seen = std::collections::HashSet::new();
            for file in &item.files {
                let relative = validate_relative_path(&file.relative_path)?;
                let normalized = format!(
                    "{skill_name}/{}",
                    relative.to_string_lossy().replace('\\', "/")
                );
                if !seen.insert(normalized.to_ascii_lowercase()) {
                    return Err(HubError::new(
                        HubErrorCode::InvalidSkillPath,
                        format!("case-insensitive duplicate export path {normalized}"),
                    ));
                }
                let digest = format!("{:x}", Sha256::digest(&file.bytes));
                if let Some(expected) = &file.expected_sha256 {
                    let expected = expected.strip_prefix("sha256:").unwrap_or(expected);
                    if !digest.eq_ignore_ascii_case(expected) {
                        return Err(HubError::new(
                            HubErrorCode::IntegrityMismatch,
                            format!("sha256 mismatch for {normalized}"),
                        ));
                    }
                }
                if let Some(expected_size) = file.expected_size
                    && expected_size != file.bytes.len() as u64
                {
                    return Err(HubError::new(
                        HubErrorCode::IntegrityMismatch,
                        format!("size mismatch for {normalized}"),
                    ));
                }

                let output = self.destination.join(skill_name).join(relative);
                if let Some(parent) = output.parent() {
                    fs::create_dir_all(parent)?;
                }
                let temporary = output.with_extension("mcp-hub-tmp");
                fs::write(&temporary, &file.bytes)?;
                if output.exists() {
                    fs::remove_file(&output)?;
                }
                fs::rename(&temporary, &output)?;
                next_manifest.files.push(ManifestFile {
                    path: normalized,
                    sha256: digest,
                });
            }
        }

        next_manifest
            .files
            .sort_by(|left, right| left.path.cmp(&right.path));
        let next_paths = next_manifest
            .files
            .iter()
            .map(|file| file.path.to_ascii_lowercase())
            .collect::<std::collections::HashSet<_>>();
        for old in &old_manifest.files {
            if !next_paths.contains(&old.path.to_ascii_lowercase()) {
                let relative = validate_relative_path(&old.path)?;
                let stale = self.destination.join(relative);
                if stale.is_file() {
                    fs::remove_file(stale)?;
                }
            }
        }
        remove_empty_managed_directories(
            &self.destination,
            &old_manifest
                .files
                .iter()
                .map(|file| file.path.clone())
                .collect::<Vec<_>>(),
        );

        let manifest_path = self.destination.join(MANIFEST_NAME);
        let temporary = self.destination.join(".mcp-hub-manifest.tmp");
        fs::write(&temporary, serde_json::to_vec_pretty(&next_manifest)?)?;
        if manifest_path.exists() {
            fs::remove_file(&manifest_path)?;
        }
        fs::rename(temporary, manifest_path)?;
        Ok(())
    }

    fn load_manifest(&self) -> HubResult<ExportManifest> {
        let path = self.destination.join(MANIFEST_NAME);
        if !path.exists() {
            return Ok(ExportManifest::default());
        }
        let bytes = fs::read(path)?;
        Ok(serde_json::from_slice(&bytes)?)
    }
}

fn remove_empty_managed_directories(root: &Path, old_paths: &[String]) {
    let mut directories = old_paths
        .iter()
        .filter_map(|path| Path::new(path).parent().map(Path::to_path_buf))
        .collect::<Vec<_>>();
    directories.sort_by_key(|path| std::cmp::Reverse(path.components().count()));
    directories.dedup();
    for relative in directories {
        if let Ok(valid) = validate_relative_path(&relative.to_string_lossy())
            && let Ok(relative) = valid.strip_prefix(root)
        {
            let _ = fs::remove_dir(root.join(relative));
        }
    }
}

fn validate_component(component: &str) -> HubResult<()> {
    let path = Path::new(component);
    if component.is_empty()
        || component == "."
        || component == ".."
        || path.components().count() != 1
        || component.ends_with([' ', '.'])
        || component.contains(['/', '\\', ':', '*', '?', '"', '<', '>', '|'])
        || is_reserved_windows_name(component)
    {
        return Err(HubError::new(
            HubErrorCode::InvalidSkillPath,
            format!("unsafe skill name {component:?}"),
        ));
    }
    Ok(())
}

fn validate_relative_path(input: &str) -> HubResult<PathBuf> {
    if input.is_empty() || input.starts_with(['/', '\\']) {
        return Err(HubError::new(
            HubErrorCode::InvalidSkillPath,
            format!("unsafe skill path {input:?}"),
        ));
    }
    for segment in input.split(['/', '\\']) {
        validate_component(segment)?;
    }
    let path = PathBuf::from(input);
    if path
        .components()
        .any(|component| !matches!(component, Component::Normal(_)))
    {
        return Err(HubError::new(
            HubErrorCode::InvalidSkillPath,
            format!("unsafe skill path {input:?}"),
        ));
    }
    Ok(path)
}

fn is_reserved_windows_name(component: &str) -> bool {
    let stem = component
        .split('.')
        .next()
        .unwrap_or(component)
        .to_ascii_uppercase();
    matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (stem.len() == 4
            && (stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.as_bytes()[3].is_ascii_digit())
}

#[derive(Debug, Clone)]
pub struct SkillProfileStore {
    path: PathBuf,
}

impl SkillProfileStore {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    pub fn load(&self) -> HubResult<Vec<SkillProfile>> {
        if !self.path.exists() {
            return Ok(Vec::new());
        }
        Ok(serde_json::from_slice(&fs::read(&self.path)?)?)
    }

    pub fn save(&self, profiles: &[SkillProfile]) -> HubResult<()> {
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(&self.path, serde_json::to_vec_pretty(profiles)?)?;
        Ok(())
    }

    pub fn enable(&self, profile: &str, selection: &SkillSelection) -> HubResult<SkillProfile> {
        validate_component(profile)?;
        validate_component(&selection.name)?;
        let mut profiles = self.load()?;
        let selected = if let Some(existing) = profiles.iter_mut().find(|item| item.name == profile)
        {
            existing
        } else {
            profiles.push(SkillProfile {
                name: profile.to_owned(),
                enabled_skills: Vec::new(),
            });
            profiles.last_mut().expect("just pushed profile")
        };
        if !selected.enabled_skills.iter().any(|item| item == selection) {
            selected.enabled_skills.push(selection.clone());
            selected.enabled_skills.sort();
        }
        let result = selected.clone();
        self.save(&profiles)?;
        Ok(result)
    }

    pub fn disable(&self, profile: &str, selection: &SkillSelection) -> HubResult<SkillProfile> {
        validate_component(profile)?;
        let mut profiles = self.load()?;
        let selected = profiles
            .iter_mut()
            .find(|item| item.name == profile)
            .ok_or_else(|| {
                HubError::new(
                    HubErrorCode::InvalidArguments,
                    format!("unknown skill profile {profile}"),
                )
            })?;
        selected.enabled_skills.retain(|item| item != selection);
        let result = selected.clone();
        self.save(&profiles)?;
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(name: &str) -> SkillExportItem {
        SkillExportItem {
            name: name.into(),
            files: vec![SkillExportFile {
                relative_path: "SKILL.md".into(),
                bytes: format!("# {name}\n").into_bytes(),
                expected_sha256: None,
                expected_size: None,
            }],
        }
    }

    #[test]
    fn export_removes_stale_managed_files_and_keeps_unknown_files() {
        let destination = tempfile::tempdir().unwrap();
        let exporter = SkillExporter::new(destination.path());
        let available = vec![item("alpha"), item("beta")];
        exporter
            .apply(
                &SkillProfile {
                    name: "work".into(),
                    enabled_skills: vec![SkillSelection::new("alpha"), SkillSelection::new("beta")],
                },
                &available,
            )
            .unwrap();
        fs::write(destination.path().join("user-note.txt"), "keep me").unwrap();

        exporter
            .apply(
                &SkillProfile {
                    name: "work".into(),
                    enabled_skills: vec![SkillSelection::new("beta")],
                },
                &available,
            )
            .unwrap();

        assert!(!destination.path().join("alpha/SKILL.md").exists());
        assert!(destination.path().join("beta/SKILL.md").is_file());
        assert_eq!(
            fs::read_to_string(destination.path().join("user-note.txt")).unwrap(),
            "keep me"
        );
    }

    #[test]
    fn rejects_parent_and_reserved_device_paths() {
        assert!(validate_relative_path("../escape.txt").is_err());
        assert!(validate_relative_path("CON.txt").is_err());
        assert!(validate_relative_path("references/guide.txt").is_ok());
    }

    #[test]
    fn profile_round_trips_qualified_pinned_selection() {
        let directory = tempfile::tempdir().unwrap();
        let store = SkillProfileStore::new(directory.path().join("profiles.json"));
        let selection: SkillSelection =
            "docs:fixture-demo@sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
                .parse()
                .unwrap();
        let profile = store.enable("work", &selection).unwrap();
        assert_eq!(profile.enabled_skills, vec![selection.clone()]);
        let loaded = store.load().unwrap();
        assert_eq!(loaded[0].enabled_skills[0], selection);
        let disabled = store.disable("work", &selection).unwrap();
        assert!(disabled.enabled_skills.is_empty());
    }

    #[test]
    fn loads_v01_plain_string_profile() {
        let profile: SkillProfile =
            serde_json::from_str(r#"{"name":"work","enabled_skills":["fixture-demo"]}"#).unwrap();
        assert_eq!(profile.enabled_skills[0].name, "fixture-demo");
        assert_eq!(profile.enabled_skills[0].server, None);
    }

    #[test]
    fn export_rejects_integrity_mismatch_before_writing_skill() {
        let destination = tempfile::tempdir().unwrap();
        let exporter = SkillExporter::new(destination.path());
        let item = SkillExportItem {
            name: "beta".into(),
            files: vec![SkillExportFile {
                relative_path: "SKILL.md".into(),
                bytes: b"# beta\n".to_vec(),
                expected_sha256: Some("0".repeat(64)),
                expected_size: Some(7),
            }],
        };
        let error = exporter
            .apply(
                &SkillProfile {
                    name: "work".into(),
                    enabled_skills: vec![SkillSelection::new("beta")],
                },
                &[item],
            )
            .unwrap_err();
        assert_eq!(error.code(), HubErrorCode::IntegrityMismatch);
        assert!(!destination.path().join("beta/SKILL.md").exists());
    }
}
