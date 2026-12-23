use rand::RngCore;
use rand::rngs::OsRng;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};
use thiserror::Error;

const EPHEMERAL_DIR_PREFIX: &str = "aegislite-ephemeral-";
const STALE_EPHEMERAL_AGE: Duration = Duration::from_secs(3600);

#[derive(Debug, Error)]
pub enum ProfileError {
    #[error("Failed managing profile directory: {0}")]
    Io(#[from] std::io::Error),
}

/// Manages the browser user data directory. Ephemeral sessions isolate everything
/// inside a randomized temp folder and wipe it on explicit purge or drop.
#[derive(Debug)]
pub struct ProfileDir {
    path: PathBuf,
    ephemeral: bool,
}

impl ProfileDir {
    pub fn persistent(custom_path: Option<PathBuf>) -> Result<Self, ProfileError> {
        let path = match custom_path {
            Some(p) => p,
            None => {
                let base = std::env::var("LOCALAPPDATA")
                    .map(PathBuf::from)
                    .unwrap_or_else(|_| std::env::temp_dir());
                base.join("AegisLite").join("profiles").join("default")
            }
        };
        std::fs::create_dir_all(&path)?;
        Ok(Self {
            path,
            ephemeral: false,
        })
    }

    pub fn ephemeral() -> Result<Self, ProfileError> {
        let _ = Self::cleanup_stale_ephemeral_dirs(&std::env::temp_dir(), STALE_EPHEMERAL_AGE);
        let mut rnd = [0u8; 8];
        OsRng.fill_bytes(&mut rnd);
        let suffix = rnd.iter().map(|b| format!("{b:02x}")).collect::<String>();
        let path = std::env::temp_dir().join(format!("{EPHEMERAL_DIR_PREFIX}{suffix}"));
        std::fs::create_dir_all(&path)?;
        Ok(Self {
            path,
            ephemeral: true,
        })
    }

    /// Best-effort sweep of orphaned `aegislite-ephemeral-*` directories left behind by hard crashes.
    pub fn cleanup_stale_ephemeral_dirs(base_dir: &Path, max_age: Duration) -> usize {
        let Ok(entries) = std::fs::read_dir(base_dir) else {
            return 0;
        };
        let now = SystemTime::now();
        let mut removed = 0usize;
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(name_str) = name.to_str() else {
                continue;
            };
            if !name_str.starts_with(EPHEMERAL_DIR_PREFIX) {
                continue;
            }
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            let is_stale = entry
                .metadata()
                .ok()
                .and_then(|m| m.modified().ok())
                .and_then(|t| now.duration_since(t).ok())
                .is_some_and(|age| age >= max_age);
            if is_stale && std::fs::remove_dir_all(&path).is_ok() {
                removed += 1;
            }
        }
        removed
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn is_ephemeral(&self) -> bool {
        self.ephemeral
    }

    /// Deletes cached session files inside the profile directory immediately.
    pub fn purge_contents(&self) -> Result<(), ProfileError> {
        if !self.path.exists() {
            return Ok(());
        }
        for entry in std::fs::read_dir(&self.path)? {
            let entry = entry?;
            let p = entry.path();
            if p.is_dir() {
                let _ = std::fs::remove_dir_all(&p);
            } else {
                let _ = std::fs::remove_file(&p);
            }
        }
        Ok(())
    }
}

impl Drop for ProfileDir {
    fn drop(&mut self) {
        if self.ephemeral && self.path.exists() {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn ephemeral_profile_is_wiped_on_purge_and_drop() {
        let dir = ProfileDir::ephemeral().expect("create ephemeral profile");
        let marker = dir.path().join("cookies.db");
        std::fs::write(&marker, b"test").expect("write marker");
        assert!(marker.exists());

        dir.purge_contents().expect("purge contents");
        assert!(!marker.exists());

        let path_copy = dir.path().to_path_buf();
        drop(dir);
        assert!(!path_copy.exists());
    }

    #[test]
    fn cleans_up_orphaned_ephemeral_directories() {
        let base =
            std::env::temp_dir().join(format!("aegislite-sweep-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let orphan = base.join("aegislite-ephemeral-deadbeef");
        let unrelated = base.join("keep-me");
        std::fs::create_dir_all(&orphan).expect("create orphan");
        std::fs::create_dir_all(&unrelated).expect("create unrelated");

        let removed = ProfileDir::cleanup_stale_ephemeral_dirs(&base, Duration::ZERO);
        assert_eq!(removed, 1);
        assert!(!orphan.exists());
        assert!(unrelated.exists());

        let _ = std::fs::remove_dir_all(&base);
    }
}
