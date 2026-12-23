use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("I/O error accessing config: {0}")]
    Io(#[from] std::io::Error),
    #[error("Invalid TOML config: {0}")]
    TomlDe(#[from] toml::de::Error),
    #[error("Failed serializing TOML config: {0}")]
    TomlSer(#[from] toml::ser::Error),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum DohProvider {
    Quad9,
    Cloudflare,
    Mullvad,
    Custom(String),
}

impl DohProvider {
    pub fn endpoint_url(&self) -> &str {
        match self {
            Self::Quad9 => "https://dns.quad9.net/dns-query",
            Self::Cloudflare => "https://cloudflare-dns.com/dns-query",
            Self::Mullvad => "https://dns.mullvad.net/dns-query",
            Self::Custom(u) => u.as_str(),
        }
    }

    pub fn display_name(&self) -> &str {
        match self {
            Self::Quad9 => "Quad9 (9.9.9.9)",
            Self::Cloudflare => "Cloudflare (1.1.1.1)",
            Self::Mullvad => "Mullvad (194.242.2.2)",
            Self::Custom(_) => "Custom DoH",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SearchEngine {
    DuckDuckGo,
    Startpage,
    Brave,
    Custom(String),
}

impl SearchEngine {
    pub fn display_name(&self) -> &str {
        match self {
            Self::DuckDuckGo => "DuckDuckGo",
            Self::Startpage => "Startpage",
            Self::Brave => "Brave Search",
            Self::Custom(_) => "Personnalisé",
        }
    }

    pub fn search_url(&self, query: &str) -> String {
        let encoded = url::form_urlencoded::byte_serialize(query.as_bytes()).collect::<String>();
        match self {
            Self::DuckDuckGo => format!("https://duckduckgo.com/?q={encoded}"),
            Self::Startpage => format!("https://www.startpage.com/sp/search?query={encoded}"),
            Self::Brave => format!("https://search.brave.com/search?q={encoded}"),
            Self::Custom(template) => template.replace("{query}", &encoded),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub home_page: String,
    pub doh_enabled: bool,
    pub doh_provider: DohProvider,
    pub https_only: bool,
    pub adblock_enabled: bool,
    pub anti_fingerprint_enabled: bool,
    pub strip_tracking_params: bool,
    pub block_telemetry: bool,
    pub strict_webrtc_guard: bool,
    pub ephemeral_default: bool,
    pub restore_session: bool,
    pub download_dir: Option<String>,
    pub hibernation_timeout_secs: u64,
    pub ram_pressure_threshold_mb: u64,
    pub search_engine: SearchEngine,
    pub video_hwdec: String,
    pub video_demuxer_max_mb: u32,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            // Strictly local start page: zero network traffic on cold boot.
            home_page: "aegis://home".to_string(),
            doh_enabled: true,
            doh_provider: DohProvider::Quad9,
            https_only: true,
            adblock_enabled: true,
            anti_fingerprint_enabled: true,
            strip_tracking_params: true,
            block_telemetry: true,
            strict_webrtc_guard: true,
            ephemeral_default: false,
            restore_session: false,
            download_dir: None,
            hibernation_timeout_secs: 180,
            ram_pressure_threshold_mb: 600,
            search_engine: SearchEngine::DuckDuckGo,
            video_hwdec: "d3d11va,d3d11va-copy,dxva2,auto".to_string(),
            video_demuxer_max_mb: 32,
        }
    }
}

impl AppConfig {
    pub fn load_or_default(path: &Path) -> Self {
        if !path.exists() {
            return Self::default();
        }
        match std::fs::read_to_string(path) {
            Ok(raw) => toml::from_str(&raw).unwrap_or_else(|err| {
                tracing::warn!(
                    "Invalid config at {}, backing up and using defaults: {err}",
                    path.display()
                );
                let _ = std::fs::copy(path, path.with_extension("toml.corrupt.bak"));
                Self::default()
            }),
            Err(err) => {
                tracing::warn!("Unable to read config at {}: {err}", path.display());
                Self::default()
            }
        }
    }

    pub fn save(&self, path: &Path) -> Result<(), ConfigError> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let encoded = toml::to_string_pretty(self)?;
        let pid = std::process::id();
        let tmp = path.with_extension(format!("toml.tmp.{pid}"));
        std::fs::write(&tmp, &encoded)?;
        if std::fs::rename(&tmp, path).is_err() {
            let _ = std::fs::remove_file(path);
            if let Err(e) = std::fs::rename(&tmp, path) {
                let _ = std::fs::remove_file(&tmp);
                return Err(ConfigError::Io(e));
            }
        }
        Ok(())
    }

    pub fn default_config_path() -> PathBuf {
        if let Ok(local_app_data) = std::env::var("LOCALAPPDATA") {
            PathBuf::from(local_app_data)
                .join("AegisLite")
                .join("config.toml")
        } else {
            PathBuf::from("config.toml")
        }
    }
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn config_round_trip_and_zero_telemetry_home() {
        let cfg = AppConfig::default();
        assert_eq!(cfg.home_page, "aegis://home");
        assert!(cfg.doh_enabled);
        assert!(cfg.https_only);
        assert!(cfg.block_telemetry);

        let serialized = toml::to_string_pretty(&cfg).expect("serialize");
        let parsed: AppConfig = toml::from_str(&serialized).expect("deserialize");
        assert_eq!(parsed.home_page, cfg.home_page);
        assert_eq!(parsed.doh_provider, cfg.doh_provider);
        assert_eq!(parsed.video_hwdec, "d3d11va,d3d11va-copy,dxva2,auto");
    }

    #[test]
    fn config_saves_atomically_and_backs_up_corrupt_toml() {
        let dir = std::env::temp_dir().join(format!("aegislite-cfg-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("config.toml");

        let cfg = AppConfig::default();
        cfg.save(&path).expect("save atomic first");
        cfg.save(&path).expect("save atomic overwrite");
        assert!(path.exists());

        std::fs::write(&path, "broken = [[[").expect("corrupt config");
        let recovered = AppConfig::load_or_default(&path);
        assert_eq!(recovered.home_page, "aegis://home");
        assert!(path.with_extension("toml.corrupt.bak").exists());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
