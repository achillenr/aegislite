use hickory_resolver::TokioResolver;
use hickory_resolver::config::{NameServerConfig, ResolverConfig, ResolverOpts};
use hickory_resolver::net::runtime::TokioRuntimeProvider;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::{Arc, RwLock};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum DohError {
    #[error("Invalid DoH endpoint configuration: {0}")]
    InvalidConfig(String),
    #[error("DNS-over-HTTPS resolution failed for {host}: {reason}")]
    LookupFailed { host: String, reason: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DohEndpoint {
    Quad9,
    Cloudflare,
    Mullvad,
    Custom {
        ips: Vec<IpAddr>,
        tls_dns_name: String,
    },
}

impl DohEndpoint {
    /// Parses a custom DoH specification into an IP-pinned `DohEndpoint::Custom`.
    /// Accepted formats:
    /// - `"<ip>@<tls_sni>"` (e.g. `"94.140.14.14@dns.adguard-dns.com"` or `"[2606:4700:4700::1111]@cloudflare-dns.com"`)
    /// - `"<ip>"` or `"https://<ip>/dns-query"` (uses the IP literal as SNI)
    /// - Known provider hostnames/URLs (`dns.quad9.net`, `cloudflare-dns.com`, `dns.mullvad.net`)
    pub fn parse_custom(spec: &str) -> Result<Self, DohError> {
        let trimmed = spec.trim();
        if trimmed.is_empty() {
            return Err(DohError::InvalidConfig(
                "Custom DoH endpoint cannot be empty".to_string(),
            ));
        }

        // Format: "<ip>@<sni>" (multiple comma-separated IPs allowed before '@')
        if let Some((ips_part, sni_part)) = trimmed.split_once('@') {
            let sni = sni_part
                .trim()
                .strip_prefix("https://")
                .unwrap_or(sni_part.trim())
                .split('/')
                .next()
                .unwrap_or("")
                .trim()
                .to_string();
            let mut ips = Vec::new();
            for raw_ip in ips_part.split(',') {
                let clean = raw_ip.trim().trim_matches(|c| c == '[' || c == ']');
                let ip = clean.parse::<IpAddr>().map_err(|_| {
                    DohError::InvalidConfig(format!(
                        "Invalid bootstrap IP '{raw_ip}' in custom DoH endpoint '{trimmed}'"
                    ))
                })?;
                ips.push(ip);
            }
            let ep = Self::Custom {
                ips,
                tls_dns_name: sni,
            };
            let _ = ep.ips_and_sni()?;
            return Ok(ep);
        }

        // Extract host from URL or bare value
        let host = if let Ok(u) = url::Url::parse(trimmed) {
            u.host_str().unwrap_or("").to_string()
        } else {
            trimmed.split('/').next().unwrap_or("").to_string()
        };
        let clean_host = host.trim().trim_matches(|c| c == '[' || c == ']');

        if let Ok(ip) = clean_host.parse::<IpAddr>() {
            return Ok(Self::Custom {
                ips: vec![ip],
                tls_dns_name: clean_host.to_string(),
            });
        }

        match clean_host.to_ascii_lowercase().as_str() {
            "dns.quad9.net" | "quad9.net" => Ok(Self::Quad9),
            "cloudflare-dns.com" | "one.one.one.one" => Ok(Self::Cloudflare),
            "dns.mullvad.net" | "mullvad.net" => Ok(Self::Mullvad),
            _ => Err(DohError::InvalidConfig(format!(
                "Custom DoH '{trimmed}' requires a bootstrap IP in '<ip>@<sni>' format (zero plaintext DNS bootstrap)"
            ))),
        }
    }

    /// Secondary IP-pinned encrypted DoH upstreams used only when a built-in primary
    /// provider refuses queries (e.g. regional `REFUSED`) or is unreachable.
    /// `Custom` endpoints never fall back to third-party providers.
    pub fn fallback_endpoints(&self) -> Vec<Self> {
        match self {
            Self::Quad9 => vec![Self::Cloudflare, Self::Mullvad],
            Self::Mullvad => vec![Self::Cloudflare, Self::Quad9],
            Self::Cloudflare => vec![Self::Mullvad, Self::Quad9],
            Self::Custom { .. } => Vec::new(),
        }
    }

    pub fn ips_and_sni(&self) -> Result<(Vec<IpAddr>, String), DohError> {
        match self {
            Self::Quad9 => Ok((
                vec![
                    IpAddr::V4(Ipv4Addr::new(9, 9, 9, 9)),
                    IpAddr::V4(Ipv4Addr::new(149, 112, 112, 112)),
                ],
                "dns.quad9.net".to_string(),
            )),
            Self::Cloudflare => Ok((
                vec![
                    IpAddr::V4(Ipv4Addr::new(1, 1, 1, 1)),
                    IpAddr::V4(Ipv4Addr::new(1, 0, 0, 1)),
                ],
                "cloudflare-dns.com".to_string(),
            )),
            Self::Mullvad => Ok((
                vec![IpAddr::V4(Ipv4Addr::new(194, 242, 2, 2))],
                "dns.mullvad.net".to_string(),
            )),
            Self::Custom { ips, tls_dns_name } => {
                if ips.is_empty() || tls_dns_name.is_empty() {
                    return Err(DohError::InvalidConfig(
                        "Custom DoH requires at least one bootstrap IP and TLS DNS name"
                            .to_string(),
                    ));
                }
                Ok((ips.clone(), tls_dns_name.clone()))
            }
        }
    }
}

/// DNS-over-HTTPS resolver built on `hickory-resolver` (`https-ring`) using IP-pinned
/// upstream endpoints so zero plaintext bootstrap DNS queries leave the device.
/// Initialized lazily on first external lookup to keep idle boot RAM minimal.
pub struct DohResolver {
    endpoint: RwLock<DohEndpoint>,
    inner: RwLock<Option<TokioResolver>>,
    fallback: RwLock<Option<(DohEndpoint, TokioResolver)>>,
}

impl DohResolver {
    pub fn new(endpoint: &DohEndpoint) -> Result<Self, DohError> {
        let _ = endpoint.ips_and_sni()?;
        Ok(Self {
            endpoint: RwLock::new(endpoint.clone()),
            inner: RwLock::new(None),
            fallback: RwLock::new(None),
        })
    }

    pub fn reconfigure(&self, endpoint: &DohEndpoint) -> Result<(), DohError> {
        let _ = endpoint.ips_and_sni()?;
        if let Ok(mut ep) = self.endpoint.write() {
            *ep = endpoint.clone();
        }
        if let Ok(mut guard) = self.inner.write() {
            *guard = None;
        }
        if let Ok(mut fb) = self.fallback.write() {
            *fb = None;
        }
        Ok(())
    }

    fn current_endpoint(&self) -> Result<DohEndpoint, DohError> {
        self.endpoint
            .read()
            .map(|g| g.clone())
            .map_err(|_| DohError::InvalidConfig("endpoint lock poisoned".to_string()))
    }

    fn get_or_build_resolver(&self) -> Result<TokioResolver, DohError> {
        if let Ok(guard) = self.inner.read()
            && let Some(r) = guard.as_ref()
        {
            return Ok(r.clone());
        }
        let ep = self.current_endpoint()?;
        let built = build_resolver(&ep)?;
        if let Ok(mut guard) = self.inner.write() {
            *guard = Some(built.clone());
        }
        Ok(built)
    }

    /// Resolves `host` via encrypted DoH (short-circuiting IP literals and loopback directly).
    /// If a built-in primary DoH provider fails with a transport error or server refusal
    /// (e.g. regional `REFUSED`), transparently retries over secondary IP-pinned encrypted DoH
    /// providers without ever leaking plaintext DNS.
    pub async fn resolve_host(&self, host: &str) -> Result<Vec<IpAddr>, DohError> {
        let trimmed = host.trim().trim_matches(|c| c == '[' || c == ']');
        if let Ok(ip) = trimmed.parse::<IpAddr>() {
            return Ok(vec![ip]);
        }
        if trimmed.eq_ignore_ascii_case("localhost") {
            return Ok(vec![
                IpAddr::V4(Ipv4Addr::LOCALHOST),
                IpAddr::V6(Ipv6Addr::LOCALHOST),
            ]);
        }

        let resolver = self.get_or_build_resolver()?;

        let primary_err = match resolver.lookup_ip(trimmed).await {
            Ok(lookup) => {
                let ips: Vec<IpAddr> = lookup.iter().collect();
                if !ips.is_empty() {
                    return Ok(ips);
                }
                return Err(DohError::LookupFailed {
                    host: trimmed.to_string(),
                    reason: "empty DNS answer".to_string(),
                });
            }
            Err(e) => e,
        };

        // Do not fall back on authoritative negative answers (domain genuinely doesn't exist).
        if primary_err.is_nx_domain() || primary_err.is_no_records_found() {
            return Err(DohError::LookupFailed {
                host: trimmed.to_string(),
                reason: primary_err.to_string(),
            });
        }

        // Try cached healthy fallback first (if any), then remaining built-in encrypted DoH providers.
        let primary_ep = self.current_endpoint()?;
        let fallbacks = primary_ep.fallback_endpoints();
        if fallbacks.is_empty() {
            return Err(DohError::LookupFailed {
                host: trimmed.to_string(),
                reason: primary_err.to_string(),
            });
        }

        let cached_fb = self
            .fallback
            .read()
            .ok()
            .and_then(|g| g.as_ref().map(|(_, r)| r.clone()));
        if let Some(fb_resolver) = cached_fb
            && let Ok(lookup) = fb_resolver.lookup_ip(trimmed).await
        {
            let ips: Vec<IpAddr> = lookup.iter().collect();
            if !ips.is_empty() {
                return Ok(ips);
            }
        }

        for fb_ep in fallbacks {
            let Ok(fb_resolver) = build_resolver(&fb_ep) else {
                continue;
            };
            match fb_resolver.lookup_ip(trimmed).await {
                Ok(lookup) => {
                    let ips: Vec<IpAddr> = lookup.iter().collect();
                    if !ips.is_empty() {
                        tracing::warn!(
                            "Primary DoH ({primary_ep:?}) failed for {trimmed} ({primary_err}); resolved via encrypted fallback {fb_ep:?}"
                        );
                        if let Ok(mut fb_guard) = self.fallback.write() {
                            *fb_guard = Some((fb_ep, fb_resolver));
                        }
                        return Ok(ips);
                    }
                }
                Err(fb_err) => {
                    tracing::debug!("Fallback DoH ({fb_ep:?}) also failed for {trimmed}: {fb_err}");
                }
            }
        }

        Err(DohError::LookupFailed {
            host: trimmed.to_string(),
            reason: primary_err.to_string(),
        })
    }
}

fn build_resolver(endpoint: &DohEndpoint) -> Result<TokioResolver, DohError> {
    let (ips, sni) = endpoint.ips_and_sni()?;
    let server_name: Arc<str> = Arc::from(sni.as_str());
    let name_servers: Vec<NameServerConfig> = ips
        .into_iter()
        .map(|ip| NameServerConfig::https(ip, server_name.clone(), None))
        .collect();
    let config = ResolverConfig::from_parts(None, vec![], name_servers);
    let mut opts = ResolverOpts::default();
    opts.cache_size = 512;
    opts.timeout = std::time::Duration::from_secs(3);
    opts.attempts = 1;
    opts.use_hosts_file = hickory_resolver::config::ResolveHosts::Never;

    TokioResolver::builder_with_config(config, TokioRuntimeProvider::default())
        .with_options(opts)
        .build()
        .map_err(|e| DohError::InvalidConfig(e.to_string()))
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn loopback_and_ip_literals_resolve_offline() {
        let resolver = DohResolver::new(&DohEndpoint::Quad9).expect("create DohResolver");
        let local = resolver.resolve_host("localhost").await.expect("localhost");
        assert!(local.contains(&IpAddr::V4(Ipv4Addr::LOCALHOST)));

        let ip = resolver.resolve_host("127.0.0.1").await.expect("ip");
        assert_eq!(ip, vec![IpAddr::V4(Ipv4Addr::LOCALHOST)]);
    }

    #[test]
    fn parses_custom_doh_endpoints_without_mismatching_ip() {
        let ep =
            DohEndpoint::parse_custom("94.140.14.14@dns.adguard-dns.com").expect("parse ip@sni");
        assert_eq!(
            ep,
            DohEndpoint::Custom {
                ips: vec![IpAddr::V4(Ipv4Addr::new(94, 140, 14, 14))],
                tls_dns_name: "dns.adguard-dns.com".to_string(),
            }
        );

        let v6 = DohEndpoint::parse_custom("[2606:4700:4700::1111]@cloudflare-dns.com")
            .expect("parse ipv6@sni");
        let (ips, sni) = v6.ips_and_sni().expect("ips_and_sni");
        assert_eq!(ips.len(), 1);
        assert_eq!(sni, "cloudflare-dns.com");

        let bare_ip = DohEndpoint::parse_custom("https://1.1.1.1/dns-query").expect("ip url");
        assert_eq!(
            bare_ip,
            DohEndpoint::Custom {
                ips: vec![IpAddr::V4(Ipv4Addr::new(1, 1, 1, 1))],
                tls_dns_name: "1.1.1.1".to_string(),
            }
        );

        assert_eq!(
            DohEndpoint::parse_custom("https://dns.mullvad.net/dns-query").expect("known"),
            DohEndpoint::Mullvad
        );
        assert!(DohEndpoint::parse_custom("https://dns.adguard-dns.com/dns-query").is_err());

        // Built-in providers fall back to encrypted DoH peers; Custom never leaks to third parties
        assert_eq!(
            DohEndpoint::Quad9.fallback_endpoints(),
            vec![DohEndpoint::Cloudflare, DohEndpoint::Mullvad]
        );
        assert!(ep.fallback_endpoints().is_empty());
    }
}
