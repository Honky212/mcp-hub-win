use std::path::Path;
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};

use crate::config::StoragePolicy;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MaintenanceReport {
    pub removed_cache_files: usize,
    pub removed_bytes: u64,
    pub failed_removals: usize,
    pub remaining_cache_files: usize,
    pub remaining_cache_bytes: u64,
}

pub fn prune_cache(
    cache_dir: &Path,
    policy: &StoragePolicy,
    now: SystemTime,
) -> std::io::Result<MaintenanceReport> {
    let mut report = MaintenanceReport::default();
    let entries = match std::fs::read_dir(cache_dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(report),
        Err(error) => return Err(error),
    };

    let temporary_ttl = Duration::from_millis(policy.cache_max_age_ms.min(60 * 60 * 1000));
    let mut retained = Vec::new();
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(_) => {
                report.failed_removals += 1;
                continue;
            }
        };
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let extension = path.extension().and_then(|value| value.to_str());
        let metadata = match entry.metadata() {
            Ok(metadata) => metadata,
            Err(_) => {
                report.failed_removals += 1;
                continue;
            }
        };
        let modified = metadata.modified().unwrap_or(now);
        let age = now.duration_since(modified).unwrap_or_default();
        if extension == Some("tmp") {
            if age >= temporary_ttl {
                remove_file(&path, metadata.len(), &mut report);
            }
            continue;
        }
        if extension != Some("json") {
            continue;
        }
        if age >= Duration::from_millis(policy.cache_max_age_ms) {
            remove_file(&path, metadata.len(), &mut report);
        } else {
            retained.push((modified, metadata.len(), path));
        }
    }

    retained.sort_by(|left, right| right.0.cmp(&left.0).then_with(|| left.2.cmp(&right.2)));
    let mut kept_bytes = 0u64;
    for (_, bytes, path) in retained {
        if kept_bytes.saturating_add(bytes) > policy.cache_max_bytes {
            remove_file(&path, bytes, &mut report);
        } else {
            kept_bytes += bytes;
            report.remaining_cache_files += 1;
        }
    }
    report.remaining_cache_bytes = kept_bytes;
    Ok(report)
}

fn remove_file(path: &Path, bytes: u64, report: &mut MaintenanceReport) {
    match std::fs::remove_file(path) {
        Ok(()) => {
            report.removed_cache_files += 1;
            report.removed_bytes = report.removed_bytes.saturating_add(bytes);
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => report.failed_removals += 1,
    }
}

pub fn cleanup_stale_root_temporaries(root: &Path, now: SystemTime) -> usize {
    let candidates = [root.join("config.toml.tmp"), root.join("profiles.json.tmp")];
    let max_age = Duration::from_secs(60 * 60);
    let mut removed = 0;
    for path in candidates {
        let Ok(metadata) = std::fs::metadata(&path) else {
            continue;
        };
        let modified = metadata.modified().unwrap_or(SystemTime::UNIX_EPOCH);
        if now.duration_since(modified).unwrap_or_default() >= max_age
            && std::fs::remove_file(&path).is_ok()
        {
            removed += 1;
        }
    }
    removed
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    fn set_age(path: &Path, now: SystemTime, age: Duration) {
        let file = fs::OpenOptions::new().write(true).open(path).unwrap();
        file.set_times(std::fs::FileTimes::new().set_modified(now - age))
            .unwrap();
    }

    #[test]
    fn cache_pruning_enforces_age_and_total_size_limits() {
        let directory = tempfile::tempdir().unwrap();
        let now = SystemTime::now();
        let expired = directory.path().join("expired.json");
        let newest = directory.path().join("newest.json");
        let older = directory.path().join("older.json");
        fs::write(&expired, vec![b'e'; 100]).unwrap();
        fs::write(&newest, vec![b'n'; 100]).unwrap();
        fs::write(&older, vec![b'o'; 100]).unwrap();
        set_age(&expired, now, Duration::from_secs(120));
        set_age(&newest, now, Duration::from_secs(1));
        set_age(&older, now, Duration::from_secs(2));
        let policy = StoragePolicy {
            cache_max_bytes: 150,
            cache_max_age_ms: 60_000,
            ..StoragePolicy::default()
        };

        let report = prune_cache(directory.path(), &policy, now).unwrap();

        assert_eq!(report.removed_cache_files, 2);
        assert_eq!(report.remaining_cache_files, 1);
        assert_eq!(report.remaining_cache_bytes, 100);
        assert!(newest.exists());
        assert!(!older.exists());
        assert!(!expired.exists());
    }
}
