use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bookmark {
    pub title: String,
    pub url: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct PersistedState {
    pub bookmarks: Vec<Bookmark>,
    pub whitelisted_domains: Vec<String>,
    pub last_session_urls: Vec<String>,
}

impl PersistedState {
    pub fn default_path() -> PathBuf {
        if let Ok(local_app_data) = std::env::var("LOCALAPPDATA") {
            PathBuf::from(local_app_data)
                .join("AegisLite")
                .join("state.toml")
        } else {
            PathBuf::from("state.toml")
        }
    }

    pub fn load_or_default(path: &Path) -> Self {
        if !path.exists() {
            return Self::default();
        }
        match std::fs::read_to_string(path) {
            Ok(raw) => toml::from_str(&raw).unwrap_or_else(|err| {
                tracing::warn!(
                    "Invalid state at {}, backing up and using defaults: {err}",
                    path.display()
                );
                backup_corrupt_file(path);
                Self::default()
            }),
            Err(err) => {
                tracing::warn!("Unable to read state at {}: {err}", path.display());
                Self::default()
            }
        }
    }

    /// Atomically writes `PersistedState` via a PID-unique sibling temp file to prevent
    /// corruption on crash and avoid races between concurrent instances.
    pub fn save_atomic(&self, path: &Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let encoded = toml::to_string_pretty(self)
            .map_err(|e| std::io::Error::other(format!("TOML serialize error: {e}")))?;
        let pid = std::process::id();
        let tmp = path.with_extension(format!("toml.tmp.{pid}"));
        std::fs::write(&tmp, &encoded)?;
        if std::fs::rename(&tmp, path).is_err() {
            // Windows `rename` fails if destination exists; remove destination then rename.
            let _ = std::fs::remove_file(path);
            if let Err(e) = std::fs::rename(&tmp, path) {
                let _ = std::fs::remove_file(&tmp);
                return Err(e);
            }
        }
        Ok(())
    }

    /// Toggles a bookmark by URL. Returns `true` if added, `false` if removed.
    pub fn toggle_bookmark(&mut self, title: String, url: String) -> bool {
        if let Some(pos) = self.bookmarks.iter().position(|b| b.url == url) {
            self.bookmarks.remove(pos);
            false
        } else {
            self.bookmarks.push(Bookmark { title, url });
            true
        }
    }

    pub fn is_bookmarked(&self, url: &str) -> bool {
        self.bookmarks.iter().any(|b| b.url == url)
    }

    pub fn set_whitelisted_domain(&mut self, host: &str, whitelisted: bool) {
        let key = host.to_ascii_lowercase();
        if whitelisted {
            if !self.whitelisted_domains.iter().any(|d| d == &key) {
                self.whitelisted_domains.push(key);
                self.whitelisted_domains.sort();
            }
        } else {
            self.whitelisted_domains.retain(|d| d != &key);
        }
    }
}

fn backup_corrupt_file(path: &Path) {
    let bak = path.with_extension("toml.corrupt.bak");
    let _ = std::fs::copy(path, bak);
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn persisted_state_round_trips_atomically_with_bookmarks_and_whitelist() {
        let dir = std::env::temp_dir().join("aegislite-storage-test");
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("state.toml");

        let mut st = PersistedState::default();
        assert!(st.toggle_bookmark("Example".to_string(), "https://example.org".to_string()));
        assert!(st.is_bookmarked("https://example.org"));
        st.set_whitelisted_domain("Example.ORG", true);
        st.last_session_urls
            .push("https://rust-lang.org".to_string());

        st.save_atomic(&path).expect("save first");
        // Overwrite existing file atomically
        st.save_atomic(&path).expect("save overwrite");

        let loaded = PersistedState::load_or_default(&path);
        assert_eq!(loaded.bookmarks.len(), 1);
        assert_eq!(loaded.whitelisted_domains, vec!["example.org".to_string()]);
        assert_eq!(
            loaded.last_session_urls,
            vec!["https://rust-lang.org".to_string()]
        );

        assert!(!st.toggle_bookmark("Example".to_string(), "https://example.org".to_string()));
        assert!(!st.is_bookmarked("https://example.org"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn corrupt_state_toml_is_backed_up_before_falling_back_to_defaults() {
        let dir =
            std::env::temp_dir().join(format!("aegislite-corrupt-state-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create dir");
        let path = dir.join("state.toml");
        std::fs::write(&path, "not = [valid toml").expect("write corrupt");

        let loaded = PersistedState::load_or_default(&path);
        assert!(loaded.bookmarks.is_empty());
        let bak = path.with_extension("toml.corrupt.bak");
        assert!(
            bak.exists(),
            "corrupt TOML must be backed up to {}",
            bak.display()
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
