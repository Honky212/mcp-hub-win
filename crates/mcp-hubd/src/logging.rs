use std::io::{self, Write};
use std::path::Path;

use mcp_hub_core::StoragePolicy;

static LOG_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

pub fn append(root: &Path, value: serde_json::Value, policy: &StoragePolicy) -> io::Result<()> {
    let _guard = LOG_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let directory = root.join("logs");
    std::fs::create_dir_all(&directory)?;
    let path = directory.join("daemon.jsonl");
    let mut encoded = serde_json::to_vec(&value)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    encoded.push(b'\n');
    let max_bytes = policy.log_max_bytes as usize;
    if encoded.len() > max_bytes {
        encoded = serde_json::to_vec(&serde_json::json!({
            "event": "log_entry_omitted",
            "encoded_bytes": encoded.len()
        }))
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        encoded.push(b'\n');
    }

    let current_bytes = std::fs::metadata(&path)
        .map(|value| value.len())
        .unwrap_or(0);
    if current_bytes > 0
        && current_bytes.saturating_add(encoded.len() as u64) > policy.log_max_bytes
    {
        rotate(&directory, &path, policy.log_backups)?;
    }
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?;
    file.write_all(&encoded)?;
    file.flush()
}

fn rotate(directory: &Path, current: &Path, backups: usize) -> io::Result<()> {
    if backups == 0 {
        return match std::fs::remove_file(current) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error),
        };
    }
    let backup_path = |index: usize| directory.join(format!("daemon.{index}.jsonl"));
    let highest = backup_path(backups);
    remove_if_exists(&highest)?;
    for index in (1..backups).rev() {
        let source = backup_path(index);
        let destination = backup_path(index + 1);
        if source.exists() {
            remove_if_exists(&destination)?;
            std::fs::rename(source, destination)?;
        }
    }
    let first = backup_path(1);
    remove_if_exists(&first)?;
    std::fs::rename(current, first)
}

fn remove_if_exists(path: &Path) -> io::Result<()> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn append_rotates_logs_and_bounds_the_number_of_backups() {
        let root = tempfile::tempdir().unwrap();
        let policy = StoragePolicy {
            log_max_bytes: 64,
            log_backups: 2,
            ..StoragePolicy::default()
        };
        for index in 0..5 {
            append(
                root.path(),
                serde_json::json!({"event": "test", "index": index}),
                &policy,
            )
            .unwrap();
        }

        let logs = root.path().join("logs");
        assert!(logs.join("daemon.jsonl").is_file());
        assert!(logs.join("daemon.1.jsonl").is_file());
        assert!(logs.join("daemon.2.jsonl").is_file());
        assert!(!logs.join("daemon.3.jsonl").exists());
        let total = std::fs::read_dir(logs)
            .unwrap()
            .map(|entry| entry.unwrap().metadata().unwrap().len())
            .sum::<u64>();
        assert!(total <= 64 * 3);
    }

    #[test]
    fn concurrent_append_never_writes_a_file_above_the_configured_limit() {
        let root = tempfile::tempdir().unwrap();
        let policy = StoragePolicy {
            log_max_bytes: 128,
            log_backups: 4,
            ..StoragePolicy::default()
        };
        let mut threads = Vec::new();
        for index in 0..8 {
            let root = root.path().to_path_buf();
            let policy = policy.clone();
            threads.push(std::thread::spawn(move || {
                for sequence in 0..20 {
                    append(
                        &root,
                        serde_json::json!({
                            "event": "concurrent_test",
                            "writer": index,
                            "sequence": sequence
                        }),
                        &policy,
                    )
                    .unwrap();
                }
            }));
        }
        for thread in threads {
            thread.join().unwrap();
        }

        let logs = root.path().join("logs");
        for entry in std::fs::read_dir(logs).unwrap() {
            let entry = entry.unwrap();
            assert!(
                entry.metadata().unwrap().len() <= policy.log_max_bytes,
                "{} exceeded the log limit",
                entry.path().display()
            );
        }
    }
}
