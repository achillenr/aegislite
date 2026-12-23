use rand::RngCore;
use rand::rngs::OsRng;
use std::path::{Path, PathBuf};
use thiserror::Error;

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
        let mut rnd = [0u8; 8];
        OsRng.fill_bytes(&mut rnd);
        let suffix = rnd.iter().map(|b| format!("{b:02x}")).collect::<String>();
        let path = std::env::temp_dir().join(format!("aegislite-ephemeral-{suffix}"));
        std::fs::create_dir_all(&path)?;
        Ok(Self {
            path,
            ephemeral: true,
        })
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
}
