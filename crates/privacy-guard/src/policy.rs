use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SiteOverride {
    pub adblock_disabled: bool,
    pub anti_fingerprint_disabled: bool,
    pub allow_http_once: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PrivacyPolicy {
    pub anti_fingerprint_enabled: bool,
    pub strict_webrtc_guard: bool,
    pub send_dnt_header: bool,
    pub strip_cross_site_referrer: bool,
    pub overrides: HashMap<String, SiteOverride>,
}

impl Default for PrivacyPolicy {
    fn default() -> Self {
        Self {
            anti_fingerprint_enabled: true,
            strict_webrtc_guard: true,
            send_dnt_header: true,
            strip_cross_site_referrer: true,
            overrides: HashMap::new(),
        }
    }
}

impl PrivacyPolicy {
    pub fn allow_http_temporarily(&mut self, host: &str) {
        self.overrides
            .entry(host.to_ascii_lowercase())
            .or_default()
            .allow_http_once = true;
    }

    pub fn is_http_allowed_temporarily(&self, host: &str) -> bool {
        self.overrides
            .get(&host.to_ascii_lowercase())
            .is_some_and(|o| o.allow_http_once)
    }

    pub fn toggle_site_adblock(&mut self, host: &str) -> bool {
        let entry = self.overrides.entry(host.to_ascii_lowercase()).or_default();
        entry.adblock_disabled = !entry.adblock_disabled;
        !entry.adblock_disabled
    }
}
