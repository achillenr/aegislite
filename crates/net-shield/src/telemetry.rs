/// Known browser/OS telemetry endpoints blocked before DNS resolution or network connection.
const TELEMETRY_DOMAINS: &[&str] = &[
    "telemetry.microsoft.com",
    "vortex.data.microsoft.com",
    "v10.events.data.microsoft.com",
    "v20.events.data.microsoft.com",
    "events.data.microsoft.com",
    "settings-win.data.microsoft.com",
    "watson.telemetry.microsoft.com",
    "oca.telemetry.microsoft.com",
    "ceuswatcab01.blob.core.windows.net",
    "ceuswatcab02.blob.core.windows.net",
    "eaus2watcab01.blob.core.windows.net",
    "eaus2watcab02.blob.core.windows.net",
    "weus2watcab01.blob.core.windows.net",
    "weus2watcab02.blob.core.windows.net",
    "edge.microsoft.com",
    "msedge.api.cdp.microsoft.com",
    "nav-edge.smartscreen.microsoft.com",
    "smartscreen.microsoft.com",
    "config.edge.skype.com",
    "edgeassetservice.azureedge.net",
    "ntp.msn.com",
    "assets.msn.com",
    "browser.events.data.msn.com",
    "pipe.aria.microsoft.com",
    "mobile.pipe.aria.microsoft.com",
    "clientservices.googleapis.com",
    "update.googleapis.com",
    "safebrowsing.googleapis.com",
    "optimizationguide-pa.googleapis.com",
    "sb-ssl.google.com",
    "crashreports.opera.com",
    "incoming.telemetry.mozilla.org",
    "telemetry.mozilla.org",
];

/// Returns `true` if `host` (with or without `:port`) matches any known telemetry endpoint.
pub fn is_telemetry_domain(host_or_authority: &str) -> bool {
    let host = host_or_authority
        .split(':')
        .next()
        .unwrap_or(host_or_authority)
        .trim()
        .trim_end_matches('.')
        .to_ascii_lowercase();

    if host.is_empty() {
        return false;
    }

    TELEMETRY_DOMAINS.iter().any(|&blocked| {
        host == blocked
            || (host.len() > blocked.len()
                && host.ends_with(blocked)
                && host.as_bytes()[host.len() - blocked.len() - 1] == b'.')
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn telemetry_domains_and_subdomains_are_blocked() {
        assert!(is_telemetry_domain("vortex.data.microsoft.com"));
        assert!(is_telemetry_domain("sub.events.data.microsoft.com:443"));
        assert!(is_telemetry_domain("msedge.api.cdp.microsoft.com"));
        assert!(is_telemetry_domain("clientservices.googleapis.com"));
        assert!(!is_telemetry_domain("learn.microsoft.com"));
        assert!(!is_telemetry_domain("example.org"));
    }
}
