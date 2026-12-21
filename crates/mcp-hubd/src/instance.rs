use std::fs::OpenOptions;
use std::io::{Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use fs2::FileExt;

const ERROR_LOCK_VIOLATION: i32 = 33;

/// A process-lifetime lock for one daemon data root.
///
/// Windows releases the byte-range lock automatically when the process exits,
/// including after a crash, so a stale `daemon.lock` file is harmless.
pub struct InstanceGuard {
    _file: std::fs::File,
    path: PathBuf,
}

impl InstanceGuard {
    pub fn acquire(data_root: &Path) -> Result<Self> {
        std::fs::create_dir_all(data_root)
            .with_context(|| format!("creating data root {}", data_root.display()))?;
        let path = lock_path(data_root);
        let mut file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(&path)
            .with_context(|| format!("opening daemon lock {}", path.display()))?;
        match file.try_lock_exclusive() {
            Ok(()) => {}
            Err(error)
                if error.kind() == std::io::ErrorKind::WouldBlock
                    || error.raw_os_error() == Some(ERROR_LOCK_VIOLATION) =>
            {
                bail!(
                    "another mcp-hubd instance is already running for {}",
                    data_root.display()
                );
            }
            Err(error) => {
                return Err(error)
                    .with_context(|| format!("locking daemon lock {}", path.display()));
            }
        }

        file.set_len(0)
            .with_context(|| format!("truncating daemon lock {}", path.display()))?;
        file.seek(SeekFrom::Start(0))?;
        writeln!(file, "pid={}", std::process::id())?;
        file.flush()?;

        Ok(Self { _file: file, path })
    }
}

impl Drop for InstanceGuard {
    fn drop(&mut self) {
        // Remove the path while this process still owns the exclusive lock.
        // Windows may refuse deletion of an open file; in that case the stale
        // path remains harmless because the lock is released automatically
        // when the file handle closes.
        let _ = std::fs::remove_file(&self.path);
    }
}

fn lock_path(data_root: &Path) -> PathBuf {
    data_root.join("daemon.lock")
}
