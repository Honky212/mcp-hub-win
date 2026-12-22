use std::path::Path;

use crate::error::{HubError, HubErrorCode, HubResult};
use crate::policy_profile::WorkspaceBinding;

pub fn normalize_workspace_path(path: &Path) -> HubResult<String> {
    let canonical = std::fs::canonicalize(path).map_err(|error| {
        HubError::new(
            HubErrorCode::InvalidWorkspace,
            format!(
                "workspace path {} is not accessible: {error}",
                path.display()
            ),
        )
    })?;
    if !canonical.is_dir() {
        return Err(HubError::new(
            HubErrorCode::InvalidWorkspace,
            format!("workspace path {} is not a directory", path.display()),
        ));
    }
    let text = canonical.to_string_lossy();
    let display = if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else {
        text.strip_prefix(r"\\?\").unwrap_or(&text).to_owned()
    };
    Ok(display)
}

pub fn workspace_key(path: &str) -> String {
    let mut key = path.trim().replace('/', r"\").to_lowercase();
    while key.len() > 3 && key.ends_with('\\') {
        key.pop();
    }
    key
}

pub fn resolve_workspace_profile(
    workspace_key: &str,
    bindings: &[WorkspaceBinding],
) -> Option<String> {
    bindings
        .iter()
        .filter(|binding| is_component_prefix(&binding.path_key, workspace_key))
        .max_by_key(|binding| binding.path_key.len())
        .map(|binding| binding.profile.clone())
}

fn is_component_prefix(ancestor: &str, path: &str) -> bool {
    path == ancestor
        || path
            .strip_prefix(ancestor)
            .is_some_and(|suffix| suffix.starts_with('\\'))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn binding(path: &str, profile: &str) -> WorkspaceBinding {
        WorkspaceBinding {
            path_key: workspace_key(path),
            path: path.into(),
            profile: profile.into(),
        }
    }

    #[test]
    fn longest_workspace_prefix_wins() {
        let bindings = vec![
            binding(r"D:\work", "developer"),
            binding(r"D:\work\project", "deploy"),
        ];
        assert_eq!(
            resolve_workspace_profile(&workspace_key(r"d:/WORK/project/src"), &bindings),
            Some("deploy".into())
        );
    }

    #[test]
    fn component_boundary_is_required() {
        let bindings = vec![binding(r"D:\work", "developer")];
        assert_eq!(
            resolve_workspace_profile(&workspace_key(r"D:\workshop"), &bindings),
            None
        );
    }

    #[test]
    fn existing_directory_normalizes_to_an_absolute_display_path() {
        let directory = tempfile::tempdir().unwrap();
        let normalized = normalize_workspace_path(directory.path()).unwrap();
        assert!(Path::new(&normalized).is_absolute());
        assert!(!normalized.starts_with(r"\\?\"));
    }
}
