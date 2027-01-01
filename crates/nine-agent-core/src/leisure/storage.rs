//! Exclusive access to a leisure checkpoint, including the gap between reads
//! and writes. Keep the lock file in place: replacing it would split the lock
//! across different files when a checkpoint is atomically replaced.

use super::LeisureState;
use anyhow::{ensure, Context, Result};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use uuid::Uuid;

const MAX_BYTES: usize = 8 * 1024 * 1024;

#[derive(Debug)]
pub(super) struct StateFile {
    path: PathBuf,
    _lock: File,
}

impl StateFile {
    pub(super) fn lock(path: &Path) -> Result<Self> {
        let path = std::path::absolute(path)?;
        let parent = path.parent().context("missing leisure state directory")?;
        let mut name = path
            .file_name()
            .context("missing leisure state name")?
            .to_owned();
        name.push(".lock");
        fs::create_dir_all(parent).context("create leisure state directory")?;
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(parent.join(name))
            .context("open leisure state lock")?;
        lock.try_lock()
            .map_err(io::Error::from)
            .context("leisure state lock unavailable")?;
        Ok(Self { path, _lock: lock })
    }

    pub(super) fn read(&self) -> Result<LeisureState> {
        let file = File::open(&self.path).context("open leisure state")?;
        let mut bytes = Vec::new();
        file.take(MAX_BYTES as u64 + 1)
            .read_to_end(&mut bytes)
            .context("read leisure state")?;
        ensure!(
            bytes.len() <= MAX_BYTES,
            "leisure state exceeds {MAX_BYTES} bytes"
        );
        serde_json::from_slice(&bytes).context("invalid leisure state JSON")
    }

    pub(super) fn path(&self) -> &Path {
        &self.path
    }

    pub(super) fn save(&self, state: &LeisureState) -> Result<()> {
        Self::save_to(&self.path, state)
    }

    /// Save without taking the lock. Callers must already hold the
    /// exclusive lock for `path` (the supervisor does, for the whole run);
    /// this exists so the synchronous I/O can run on a blocking thread
    /// while the lock handle stays with the supervisor.
    pub(super) fn save_to(path: &Path, state: &LeisureState) -> Result<()> {
        let bytes = serde_json::to_vec(state).context("serialize leisure state")?;
        ensure!(
            bytes.len() <= MAX_BYTES,
            "leisure state exceeds {MAX_BYTES} bytes"
        );
        let parent = path
            .parent()
            .context("missing leisure state directory")?;
        let tmp = parent.join(format!(".leisure-{}.tmp", Uuid::new_v4()));
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let file = options.open(&tmp).context("create leisure checkpoint")?;
        if let Err(error) = replace(file, &bytes, &tmp, path) {
            if let Err(cleanup) = fs::remove_file(&tmp) {
                return Err(error).context(format!(
                    "save leisure state (temp cleanup failed: {cleanup})"
                ));
            }
            return Err(error).context("save leisure state");
        }
        // A failure here means the rename happened but its durability is uncertain.
        #[cfg(unix)]
        File::open(parent)?
            .sync_all()
            .context("sync leisure state directory")?;
        Ok(())
    }
}

fn replace(mut file: File, bytes: &[u8], tmp: &Path, path: &Path) -> io::Result<()> {
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);
    fs::rename(tmp, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn path() -> PathBuf {
        std::env::temp_dir()
            .join(format!("nine-leisure-{}", Uuid::new_v4()))
            .join("state.json")
    }

    fn assert_busy(path: &Path) {
        let error = StateFile::lock(path).expect_err("acquired a second lock");
        assert_eq!(
            error.downcast_ref::<io::Error>().unwrap().kind(),
            io::ErrorKind::WouldBlock
        );
    }

    #[test]
    fn exclusive_across_replacements_and_processes() -> Result<()> {
        const PROBE: &str = "NINE_TEST_LEISURE_LOCK_PROBE";
        if std::env::var_os(PROBE).is_some() {
            let path = Path::new("state.json");
            assert!(path.is_file());
            assert_busy(path);
            return Ok(());
        }

        let path = path();
        let state = StateFile::lock(&path)?;
        state.save(&LeisureState::default())?;
        state.save(&LeisureState::default())?;
        assert_busy(&path);
        let module = module_path!().split_once("::").unwrap().1;
        let output = std::process::Command::new(std::env::current_exe()?)
            .arg("--exact")
            .arg(format!(
                "{module}::exclusive_across_replacements_and_processes"
            ))
            .current_dir(path.parent().unwrap())
            .env(PROBE, "1")
            .output()?;
        assert!(
            output.status.success() && String::from_utf8_lossy(&output.stdout).contains("1 passed"),
            "{output:?}"
        );
        drop(state);
        StateFile::lock(&path)?.read()?;
        fs::remove_dir_all(path.parent().unwrap())?;
        Ok(())
    }

    #[test]
    fn missing_corrupt_and_oversize_are_not_reset() -> Result<()> {
        let path = path();
        let state = StateFile::lock(&path)?;
        assert_eq!(
            state
                .read()
                .unwrap_err()
                .downcast_ref::<io::Error>()
                .unwrap()
                .kind(),
            io::ErrorKind::NotFound
        );
        fs::write(&path, b"{")?;
        assert!(state.read().is_err());
        assert_eq!(fs::read(&path)?, b"{");
        File::create(&path)?.set_len(MAX_BYTES as u64 + 1)?;
        assert!(state.read().unwrap_err().to_string().contains("exceeds"));
        drop(state);
        fs::remove_dir_all(path.parent().unwrap())?;
        Ok(())
    }

    #[test]
    fn failed_replace_preserves_target_and_removes_temp() -> Result<()> {
        let path = path();
        let state = StateFile::lock(&path)?;
        fs::create_dir(&path)?;
        assert!(state.save(&LeisureState::default()).is_err());
        assert!(path.is_dir());
        let parent = path.parent().unwrap();
        assert_eq!(fs::read_dir(parent)?.count(), 2); // target directory and lock
        drop(state);
        fs::remove_dir_all(parent)?;
        Ok(())
    }
}
