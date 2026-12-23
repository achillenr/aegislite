use crate::adblock_engine::AdblockShield;
use crate::doh::{DohEndpoint, DohResolver};
use crate::telemetry::is_telemetry_domain;
use bytes::Bytes;
use http_body_util::combinators::BoxBody;
use http_body_util::{BodyExt, Empty, Full};
use hyper::body::Incoming;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::upgrade::Upgraded;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use serde::{Deserialize, Serialize};
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, RwLock};
use thiserror::Error;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;

#[derive(Debug, Error)]
pub enum ProxyError {
    #[error("Failed binding local shield proxy: {0}")]
    Bind(#[from] std::io::Error),
    #[error("DoH initialization failed: {0}")]
    Doh(#[from] crate::doh::DohError),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RequestVerdict {
    Allow,
    BlockTelemetry,
    BlockAdblock(Option<String>),
    UpgradeToHttps(String),
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShieldConfig {
    pub adblock_enabled: bool,
    pub block_telemetry: bool,
    pub doh_enabled: bool,
    pub https_only: bool,
    #[serde(default = "default_true")]
    pub strip_tracking_params: bool,
}

impl Default for ShieldConfig {
    fn default() -> Self {
        Self {
            adblock_enabled: true,
            block_telemetry: true,
            doh_enabled: true,
            https_only: true,
            strip_tracking_params: true,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ShieldStatsSnapshot {
    pub total_requests: u64,
    pub blocked_ads: u64,
    pub blocked_telemetry: u64,
    pub doh_queries: u64,
    pub https_upgrades: u64,
    pub external_connections_opened: u64,
}

#[derive(Default)]
struct AtomicStats {
    total_requests: AtomicU64,
    blocked_ads: AtomicU64,
    blocked_telemetry: AtomicU64,
    doh_queries: AtomicU64,
    https_upgrades: AtomicU64,
    external_connections_opened: AtomicU64,
}

pub struct ShieldState {
    pub adblock: AdblockShield,
    pub doh: DohResolver,
    pub config: RwLock<ShieldConfig>,
    stats: AtomicStats,
    http_exceptions: RwLock<std::collections::HashSet<String>>,
    paused: AtomicBool,
}

impl ShieldState {
    pub fn new(config: ShieldConfig, endpoint: &DohEndpoint) -> Result<Self, ProxyError> {
        Ok(Self {
            adblock: AdblockShield::new(),
            doh: DohResolver::new(endpoint)?,
            config: RwLock::new(config),
            stats: AtomicStats::default(),
            http_exceptions: RwLock::new(std::collections::HashSet::new()),
            paused: AtomicBool::new(false),
        })
    }

    pub fn stats_snapshot(&self) -> ShieldStatsSnapshot {
        ShieldStatsSnapshot {
            total_requests: self.stats.total_requests.load(Ordering::Relaxed),
            blocked_ads: self.stats.blocked_ads.load(Ordering::Relaxed),
            blocked_telemetry: self.stats.blocked_telemetry.load(Ordering::Relaxed),
            doh_queries: self.stats.doh_queries.load(Ordering::Relaxed),
            https_upgrades: self.stats.https_upgrades.load(Ordering::Relaxed),
            external_connections_opened: self
                .stats
                .external_connections_opened
                .load(Ordering::Relaxed),
        }
    }

    pub fn set_config(&self, cfg: ShieldConfig) {
        if let Ok(mut g) = self.config.write() {
            *g = cfg;
        }
    }

    pub fn current_config(&self) -> ShieldConfig {
        self.config.read().map(|g| g.clone()).unwrap_or_default()
    }

    pub fn allow_http_exception(&self, host: &str) {
        if let Ok(mut g) = self.http_exceptions.write() {
            g.insert(host.to_ascii_lowercase());
        }
    }

    pub fn is_http_exempt(&self, host: &str) -> bool {
        let lower = host.to_ascii_lowercase();
        if lower == "localhost" || lower == "127.0.0.1" || lower == "::1" {
            return true;
        }
        self.http_exceptions
            .read()
            .is_ok_and(|g| g.contains(&lower))
    }

    pub fn record_https_upgrade(&self) {
        self.stats.https_upgrades.fetch_add(1, Ordering::Relaxed);
    }

    pub fn set_paused(&self, paused: bool) {
        self.paused.store(paused, Ordering::Relaxed);
    }

    pub fn is_paused(&self) -> bool {
        self.paused.load(Ordering::Relaxed)
    }

    /// Synchronous evaluation used by WebView2 hooks (`WebResourceRequested`) and proxy pre-flight.
    pub fn evaluate_request(&self, url: &str, source_url: &str, resource_type: &str) -> RequestVerdict {
        self.evaluate_request_ex(url, source_url, resource_type, false)
    }

    /// Synchronous evaluation with optional per-site adblock bypass (telemetry & HTTPS-Only remain active).
    pub fn evaluate_request_ex(
        &self,
        url: &str,
        source_url: &str,
        resource_type: &str,
        skip_adblock: bool,
    ) -> RequestVerdict {
        self.stats.total_requests.fetch_add(1, Ordering::Relaxed);
        if self.paused.load(Ordering::Relaxed) {
            return RequestVerdict::Allow;
        }

        let cfg = self.current_config();
        let parsed = url::Url::parse(url).ok();
        let host = parsed.as_ref().and_then(|u| u.host_str()).unwrap_or("");

        if cfg.block_telemetry && is_telemetry_domain(host) {
            self.stats.blocked_telemetry.fetch_add(1, Ordering::Relaxed);
            return RequestVerdict::BlockTelemetry;
        }

        if cfg.adblock_enabled && !skip_adblock {
            let check = self.adblock.check_request(url, source_url, resource_type);
            if check.blocked {
                self.stats.blocked_ads.fetch_add(1, Ordering::Relaxed);
                return RequestVerdict::BlockAdblock(check.matched_rule);
            }
        }

        if cfg.https_only
            && let Some(u) = parsed.as_ref()
            && u.scheme().eq_ignore_ascii_case("http")
            && !self.is_http_exempt(host)
        {
            let mut upgraded = u.clone();
            if upgraded.set_scheme("https").is_ok() {
                self.stats.https_upgrades.fetch_add(1, Ordering::Relaxed);
                return RequestVerdict::UpgradeToHttps(upgraded.into());
            }
        }

        RequestVerdict::Allow
    }

    /// Host-level pre-flight check for `CONNECT` tunnels before DNS/TCP connection.
    pub fn evaluate_connect_host(&self, host: &str) -> RequestVerdict {
        self.stats.total_requests.fetch_add(1, Ordering::Relaxed);
        if self.paused.load(Ordering::Relaxed) {
            return RequestVerdict::Allow;
        }
        let cfg = self.current_config();
        if cfg.block_telemetry && is_telemetry_domain(host) {
            self.stats.blocked_telemetry.fetch_add(1, Ordering::Relaxed);
            return RequestVerdict::BlockTelemetry;
        }
        if cfg.adblock_enabled {
            let url_host = if host.contains(':') && !host.starts_with('[') {
                format!("[{host}]")
            } else {
                host.to_string()
            };
            let synthetic = format!("https://{url_host}/");
            let check = self.adblock.check_request(&synthetic, &synthetic, "other");
            if check.blocked {
                self.stats.blocked_ads.fetch_add(1, Ordering::Relaxed);
                return RequestVerdict::BlockAdblock(check.matched_rule);
            }
        }
        RequestVerdict::Allow
    }
}

/// Manages the background Tokio runtime and local `127.0.0.1` proxy server.
pub struct ShieldRuntime {
    pub state: Arc<ShieldState>,
    pub addr: SocketAddr,
    runtime: Option<tokio::runtime::Runtime>,
    shutdown_tx: Option<oneshot::Sender<()>>,
}

impl ShieldRuntime {
    pub fn start(config: ShieldConfig, endpoint: &DohEndpoint) -> Result<Self, ProxyError> {
        let state = Arc::new(ShieldState::new(config, endpoint)?);
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("aegis-net-shield")
            .enable_all()
            .build()?;

        let (addr_tx, addr_rx) = std::sync::mpsc::channel();
        let (shutdown_tx, mut shutdown_rx) = oneshot::channel::<()>();
        let state_bg = Arc::clone(&state);

        runtime.spawn(async move {
            let bind_res = TcpListener::bind("127.0.0.1:0").await;
            let listener = match bind_res {
                Ok(l) => l,
                Err(e) => {
                    let _ = addr_tx.send(Err(e));
                    return;
                }
            };
            let Ok(local_addr) = listener.local_addr() else {
                return;
            };
            let proxy_port = local_addr.port();
            let _ = addr_tx.send(Ok(local_addr));

            loop {
                tokio::select! {
                    _ = &mut shutdown_rx => {
                        break;
                    }
                    accepted = listener.accept() => {
                        let Ok((stream, _peer)) = accepted else {
                            continue;
                        };
                        let st = Arc::clone(&state_bg);
                        tokio::spawn(async move {
                            let io = TokioIo::new(stream);
                            let svc = service_fn(move |req| {
                                handle_proxy_request(req, Arc::clone(&st), proxy_port)
                            });
                            let _ = http1::Builder::new()
                                .preserve_header_case(true)
                                .title_case_headers(true)
                                .serve_connection(io, svc)
                                .with_upgrades()
                                .await;
                        });
                    }
                }
            }
        });

        let addr = addr_rx
            .recv()
            .map_err(|_| std::io::Error::other("proxy startup channel closed"))??;

        Ok(Self {
            state,
            addr,
            runtime: Some(runtime),
            shutdown_tx: Some(shutdown_tx),
        })
    }

    pub fn proxy_url(&self) -> String {
        format!("http://{}", self.addr)
    }

    pub fn port(&self) -> u16 {
        self.addr.port()
    }
}

impl Drop for ShieldRuntime {
    fn drop(&mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
        if let Some(rt) = self.runtime.take() {
            rt.shutdown_timeout(std::time::Duration::from_millis(250));
        }
    }
}

type ProxyBody = BoxBody<Bytes, hyper::Error>;

fn empty_body() -> ProxyBody {
    Empty::<Bytes>::new()
        .map_err(|never| match never {})
        .boxed()
}

fn full_body(msg: &'static str) -> ProxyBody {
    Full::new(Bytes::from_static(msg.as_bytes()))
        .map_err(|never| match never {})
        .boxed()
}

fn blocked_response(msg: &'static str) -> Response<ProxyBody> {
    let mut res = Response::new(full_body(msg));
    *res.status_mut() = StatusCode::FORBIDDEN;
    res
}

fn is_loopback_ip(ip: IpAddr) -> bool {
    ip.is_loopback()
}

const UPSTREAM_CONNECT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(6);
const UPSTREAM_HTTP_RESPONSE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);
const TUNNEL_MAX_DURATION: std::time::Duration = std::time::Duration::from_secs(60 * 30);

fn is_self_loop(ips: &[IpAddr], port: u16, proxy_port: u16) -> bool {
    port == proxy_port && ips.iter().any(|ip| is_loopback_ip(*ip))
}

async fn resolve_target(
    state: &ShieldState,
    host: &str,
) -> Result<Vec<IpAddr>, std::io::Error> {
    let clean = host.trim().trim_matches(|c| c == '[' || c == ']');
    if clean.is_empty() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "empty target host",
        ));
    }
    if let Ok(ip) = clean.parse::<IpAddr>() {
        return Ok(vec![ip]);
    }
    if clean.eq_ignore_ascii_case("localhost") {
        return Ok(vec![
            IpAddr::V4(std::net::Ipv4Addr::LOCALHOST),
            IpAddr::V6(std::net::Ipv6Addr::LOCALHOST),
        ]);
    }

    let cfg = state.current_config();
    if cfg.doh_enabled {
        state.stats.doh_queries.fetch_add(1, Ordering::Relaxed);
        let ips = state
            .doh
            .resolve_host(clean)
            .await
            .map_err(|e| std::io::Error::other(e.to_string()))?;
        if ips.is_empty() {
            return Err(std::io::Error::other("no DoH answer"));
        }
        Ok(ips)
    } else {
        let ips: Vec<IpAddr> = tokio::net::lookup_host((clean, 443))
            .await?
            .map(|a| a.ip())
            .collect();
        if ips.is_empty() {
            return Err(std::io::Error::other("empty DNS lookup"));
        }
        Ok(ips)
    }
}

/// Connects to the first reachable resolved IP (handles dual-stack / IPv6-unreachable networks).
async fn connect_any(ips: &[IpAddr], port: u16) -> Result<(TcpStream, IpAddr), std::io::Error> {
    let mut last_err = None;
    for &ip in ips {
        match tokio::time::timeout(
            UPSTREAM_CONNECT_TIMEOUT,
            TcpStream::connect(SocketAddr::new(ip, port)),
        )
        .await
        {
            Ok(Ok(stream)) => return Ok((stream, ip)),
            Ok(Err(e)) => last_err = Some(e),
            Err(_) => {
                last_err = Some(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    "upstream connect timed out",
                ));
            }
        }
    }
    Err(last_err.unwrap_or_else(|| std::io::Error::other("no upstream IP reachable")))
}

fn strip_hop_by_hop_headers(headers: &mut hyper::HeaderMap) {
    // Collect any extra headers named in `Connection` before removing hop-by-hop headers (RFC 9110 §7.6.1)
    let connection_tokens: Vec<String> = headers
        .get_all(hyper::header::CONNECTION)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|s| s.split(','))
        .map(|t| t.trim().to_ascii_lowercase())
        .filter(|t| !t.is_empty())
        .collect();
    for token in connection_tokens {
        if let Ok(name) = hyper::header::HeaderName::from_bytes(token.as_bytes()) {
            headers.remove(name);
        }
    }
    for name in [
        "proxy-connection",
        "proxy-authorization",
        "proxy-authenticate",
        "keep-alive",
        "te",
        "trailers",
        "upgrade",
    ] {
        headers.remove(name);
    }
}

fn split_authority(authority: &str, default_port: u16) -> Option<(String, u16)> {
    let trimmed = authority.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.starts_with('[')
        && let Some(end) = trimmed.find(']')
    {
        let host = &trimmed[..=end];
        let port = trimmed[end + 1..]
            .strip_prefix(':')
            .and_then(|p| p.parse::<u16>().ok())
            .unwrap_or(default_port);
        return Some((host.to_string(), port));
    }
    if let Some((h, p)) = trimmed.rsplit_once(':')
        && !h.is_empty()
        && let Ok(port) = p.parse::<u16>()
    {
        return Some((h.to_string(), port));
    }
    Some((trimmed.to_string(), default_port))
}

async fn handle_proxy_request(
    req: Request<Incoming>,
    state: Arc<ShieldState>,
    proxy_port: u16,
) -> Result<Response<ProxyBody>, hyper::Error> {
    if req.method() == Method::CONNECT {
        let Some(authority) = req.uri().authority().map(|a| a.as_str().to_string()) else {
            return Ok(blocked_response("Missing CONNECT authority"));
        };
        let Some((host, port)) = split_authority(&authority, 443) else {
            return Ok(blocked_response("Invalid CONNECT authority"));
        };

        match state.evaluate_connect_host(&host) {
            RequestVerdict::BlockTelemetry => {
                return Ok(blocked_response("Blocked telemetry domain by AegisLite"));
            }
            RequestVerdict::BlockAdblock(_) => {
                return Ok(blocked_response("Blocked tracker/ad domain by AegisLite"));
            }
            _ => {}
        }

        let Ok(ips) = resolve_target(&state, &host).await else {
            let mut res = Response::new(full_body("DNS resolution failed"));
            *res.status_mut() = StatusCode::BAD_GATEWAY;
            return Ok(res);
        };

        if is_self_loop(&ips, port, proxy_port) {
            return Ok(blocked_response("Proxy self-loop blocked by AegisLite"));
        }

        // Connect upstream BEFORE returning 200 OK so failures cleanly report 502 Bad Gateway.
        let Ok((server_stream, connected_ip)) = connect_any(&ips, port).await else {
            let mut res = Response::new(full_body("Upstream connect failed"));
            *res.status_mut() = StatusCode::BAD_GATEWAY;
            return Ok(res);
        };

        if !is_loopback_ip(connected_ip) {
            state
                .stats
                .external_connections_opened
                .fetch_add(1, Ordering::Relaxed);
        }

        tokio::spawn(async move {
            match hyper::upgrade::on(req).await {
                Ok(upgraded) => {
                    let _ = tunnel(upgraded, server_stream).await;
                }
                Err(e) => {
                    tracing::debug!("CONNECT upgrade failed: {e}");
                }
            }
        });

        return Ok(Response::new(empty_body()));
    }

    // Plain HTTP request handling (direct proxy requests, e.g. libmpv or unencrypted HTTP)
    let (host, port) = if let Some(h) = req.uri().host() {
        (h.to_string(), req.uri().port_u16().unwrap_or(80))
    } else if let Some((h, p)) = req
        .headers()
        .get(hyper::header::HOST)
        .and_then(|v| v.to_str().ok())
        .and_then(|h| split_authority(h, 80))
    {
        (h, p)
    } else {
        let mut res = Response::new(full_body("Missing Host header"));
        *res.status_mut() = StatusCode::BAD_REQUEST;
        return Ok(res);
    };

    // Reconstruct canonical full URL for origin-form requests so shield checks cannot be bypassed
    let eval_url = if req.uri().scheme().is_some() {
        req.uri().to_string()
    } else {
        let paq = req
            .uri()
            .path_and_query()
            .map(|p| p.as_str())
            .unwrap_or("/");
        if port == 80 {
            format!("http://{host}{paq}")
        } else {
            format!("http://{host}:{port}{paq}")
        }
    };

    match state.evaluate_request(&eval_url, &eval_url, "other") {
        RequestVerdict::BlockTelemetry => {
            return Ok(blocked_response("Blocked telemetry by AegisLite"));
        }
        RequestVerdict::BlockAdblock(_) => {
            return Ok(blocked_response("Blocked by AegisLite Adblock"));
        }
        RequestVerdict::UpgradeToHttps(https_url) => {
            if let Ok(res) = Response::builder()
                .status(StatusCode::TEMPORARY_REDIRECT)
                .header(hyper::header::LOCATION, https_url)
                .body(full_body("Upgraded to HTTPS by AegisLite"))
            {
                return Ok(res);
            }
        }
        RequestVerdict::Allow => {}
    }

    let Ok(ips) = resolve_target(&state, &host).await else {
        let mut res = Response::new(full_body("DNS resolution failed"));
        *res.status_mut() = StatusCode::BAD_GATEWAY;
        return Ok(res);
    };

    if is_self_loop(&ips, port, proxy_port) {
        return Ok(blocked_response("Proxy self-loop blocked by AegisLite"));
    }

    let Ok((stream, connected_ip)) = connect_any(&ips, port).await else {
        let mut res = Response::new(full_body("Upstream connect failed"));
        *res.status_mut() = StatusCode::BAD_GATEWAY;
        return Ok(res);
    };

    if !is_loopback_ip(connected_ip) {
        state
            .stats
            .external_connections_opened
            .fetch_add(1, Ordering::Relaxed);
    }

    let io = TokioIo::new(stream);
    let Ok((mut sender, conn)) = hyper::client::conn::http1::handshake(io).await else {
        let mut res = Response::new(full_body("Upstream handshake failed"));
        *res.status_mut() = StatusCode::BAD_GATEWAY;
        return Ok(res);
    };
    tokio::spawn(async move {
        let _ = conn.await;
    });

    // Forward with origin-form path and stripped hop-by-hop proxy headers
    let (mut parts, body) = req.into_parts();
    strip_hop_by_hop_headers(&mut parts.headers);
    if let Some(paq) = parts.uri.path_and_query()
        && let Ok(new_uri) = paq.as_str().parse::<hyper::Uri>()
    {
        parts.uri = new_uri;
    }
    let forward_req = Request::from_parts(parts, body);
    match tokio::time::timeout(UPSTREAM_HTTP_RESPONSE_TIMEOUT, sender.send_request(forward_req))
        .await
    {
        Ok(Ok(resp)) => Ok(resp.map(|b| b.boxed())),
        Ok(Err(_)) => {
            let mut res = Response::new(full_body("Upstream response error"));
            *res.status_mut() = StatusCode::BAD_GATEWAY;
            Ok(res)
        }
        Err(_) => {
            let mut res = Response::new(full_body("Upstream response timeout"));
            *res.status_mut() = StatusCode::GATEWAY_TIMEOUT;
            Ok(res)
        }
    }
}

async fn tunnel(upgraded: Upgraded, mut server: TcpStream) -> std::io::Result<()> {
    let mut client = TokioIo::new(upgraded);
    let _ = tokio::time::timeout(
        TUNNEL_MAX_DURATION,
        tokio::io::copy_bidirectional(&mut client, &mut server),
    )
    .await;
    Ok(())
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn proxy_blocks_telemetry_and_adblock_without_opening_external_sockets() {
        let rt = ShieldRuntime::start(ShieldConfig::default(), &DohEndpoint::Quad9)
            .expect("start proxy runtime");

        let v1 = rt.state.evaluate_connect_host("vortex.data.microsoft.com");
        assert_eq!(v1, RequestVerdict::BlockTelemetry);

        let v2 = rt.state.evaluate_request(
            "https://pagead2.googlesyndication.com/pagead/js/adsbygoogle.js",
            "https://example.org/",
            "script",
        );
        assert!(matches!(v2, RequestVerdict::BlockAdblock(_)));

        let v3 = rt
            .state
            .evaluate_request("http://example.org/login", "http://example.org/", "document");
        assert_eq!(
            v3,
            RequestVerdict::UpgradeToHttps("https://example.org/login".to_string())
        );

        let stats = rt.state.stats_snapshot();
        assert_eq!(stats.blocked_telemetry, 1);
        assert_eq!(stats.blocked_ads, 1);
        assert_eq!(stats.https_upgrades, 1);
        assert_eq!(stats.external_connections_opened, 0);
    }

    #[test]
    fn proxy_connect_returns_403_for_telemetry_over_wire() {
        let rt = ShieldRuntime::start(ShieldConfig::default(), &DohEndpoint::Quad9)
            .expect("start proxy runtime");

        let mut sock = std::net::TcpStream::connect(rt.addr).expect("connect local proxy");
        use std::io::{Read, Write};
        sock.write_all(
            b"CONNECT vortex.data.microsoft.com:443 HTTP/1.1\r\nHost: vortex.data.microsoft.com:443\r\n\r\n",
        )
        .expect("write CONNECT");
        let mut buf = [0u8; 512];
        let n = sock.read(&mut buf).expect("read reply");
        let resp = String::from_utf8_lossy(&buf[..n]);
        assert!(resp.contains("403"), "expected 403 reply, got {resp}");
        assert_eq!(rt.state.stats_snapshot().external_connections_opened, 0);
    }

    #[test]
    fn proxy_forwards_localhost_http_cleanly() {
        let srv = std::net::TcpListener::bind("127.0.0.1:0").expect("bind origin");
        let origin_addr = srv.local_addr().expect("origin addr");
        let server_thread = std::thread::spawn(move || {
            use std::io::{Read, Write};
            if let Ok((mut s, _)) = srv.accept() {
                let mut tmp = [0u8; 1024];
                let _ = s.read(&mut tmp);
                let _ = s.write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\nAEGIS",
                );
            }
        });

        let rt = ShieldRuntime::start(ShieldConfig::default(), &DohEndpoint::Quad9)
            .expect("start proxy");

        use std::io::{Read, Write};
        let mut client = std::net::TcpStream::connect(rt.addr).expect("connect proxy");
        let req = format!(
            "GET http://{origin_addr}/hello HTTP/1.1\r\nHost: {origin_addr}\r\nConnection: close\r\n\r\n"
        );
        client.write_all(req.as_bytes()).expect("write");
        let mut resp = String::new();
        client.read_to_string(&mut resp).expect("read");
        assert!(resp.contains("200 OK"), "unexpected response: {resp}");
        assert!(resp.contains("AEGIS"), "unexpected body: {resp}");
        assert_eq!(rt.state.stats_snapshot().external_connections_opened, 0);
        let _ = server_thread.join();
    }

    #[test]
    fn origin_form_proxy_request_cannot_bypass_shield_and_preserves_host_port() {
        let srv = std::net::TcpListener::bind("127.0.0.1:0").expect("bind origin");
        let origin_addr = srv.local_addr().expect("origin addr");
        let (hdr_tx, hdr_rx) = std::sync::mpsc::channel::<String>();
        let server_thread = std::thread::spawn(move || {
            use std::io::{Read, Write};
            if let Ok((mut s, _)) = srv.accept() {
                let mut tmp = [0u8; 2048];
                let n = s.read(&mut tmp).unwrap_or(0);
                let _ = hdr_tx.send(String::from_utf8_lossy(&tmp[..n]).into_owned());
                let _ = s.write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nOK",
                );
            }
        });

        let rt = ShieldRuntime::start(ShieldConfig::default(), &DohEndpoint::Quad9)
            .expect("start proxy");

        use std::io::{Read, Write};
        // 1. Origin-form telemetry request must be blocked with 403
        {
            let mut client = std::net::TcpStream::connect(rt.addr).expect("connect proxy");
            client
                .write_all(
                    b"GET /beacon HTTP/1.1\r\nHost: vortex.data.microsoft.com:8080\r\nConnection: close\r\n\r\n",
                )
                .expect("write");
            let mut resp = String::new();
            client.read_to_string(&mut resp).expect("read");
            assert!(resp.contains("403"), "origin-form telemetry must be 403, got: {resp}");
        }

        // 2. Origin-form loopback request with non-80 Host port must forward to origin_addr and strip Proxy-Connection
        {
            let mut client = std::net::TcpStream::connect(rt.addr).expect("connect proxy");
            let req = format!(
                "GET /check HTTP/1.1\r\nHost: {origin_addr}\r\nProxy-Connection: keep-alive\r\nConnection: close\r\n\r\n"
            );
            client.write_all(req.as_bytes()).expect("write");
            let mut resp = String::new();
            client.read_to_string(&mut resp).expect("read");
            assert!(resp.contains("200 OK"), "expected 200 OK, got: {resp}");
        }

        let received = hdr_rx.recv().expect("origin received request");
        assert!(
            !received.to_ascii_lowercase().contains("proxy-connection"),
            "hop-by-hop Proxy-Connection header must be stripped: {received}"
        );
        let _ = server_thread.join();
    }

    #[test]
    fn connect_to_unreachable_upstream_returns_502_not_200() {
        // Bind and immediately drop a listener to grab a guaranteed-closed localhost port
        let closed_port = {
            let l = std::net::TcpListener::bind("127.0.0.1:0").expect("ephemeral bind");
            l.local_addr().expect("addr").port()
        };

        let rt = ShieldRuntime::start(ShieldConfig::default(), &DohEndpoint::Quad9)
            .expect("start proxy");

        use std::io::{Read, Write};
        let mut sock = std::net::TcpStream::connect(rt.addr).expect("connect proxy");
        let req = format!(
            "CONNECT 127.0.0.1:{closed_port} HTTP/1.1\r\nHost: 127.0.0.1:{closed_port}\r\n\r\n"
        );
        sock.write_all(req.as_bytes()).expect("write CONNECT");
        let mut buf = [0u8; 512];
        let n = sock.read(&mut buf).expect("read reply");
        let resp = String::from_utf8_lossy(&buf[..n]);
        assert!(resp.contains("502"), "expected 502 Bad Gateway, got: {resp}");
    }

    #[test]
    fn site_adblock_bypass_keeps_telemetry_blocked_and_pause_honored_in_connect() {
        let state = ShieldState::new(ShieldConfig::default(), &DohEndpoint::Quad9)
            .expect("create ShieldState");

        // Skipping adblock must still block OS/Edge telemetry
        assert_eq!(
            state.evaluate_request_ex(
                "https://vortex.data.microsoft.com/collect",
                "https://example.org/",
                "xhr",
                true
            ),
            RequestVerdict::BlockTelemetry
        );
        // Skipping adblock allows ads without incrementing blocked_ads
        assert_eq!(
            state.evaluate_request_ex(
                "https://pagead2.googlesyndication.com/pagead/js/adsbygoogle.js",
                "https://example.org/",
                "script",
                true
            ),
            RequestVerdict::Allow
        );
        assert_eq!(state.stats_snapshot().blocked_ads, 0);

        // Pausing shield must also pause CONNECT filtering
        state.set_paused(true);
        assert_eq!(
            state.evaluate_connect_host("vortex.data.microsoft.com"),
            RequestVerdict::Allow
        );
    }

    #[test]
    fn proxy_blocks_self_loop_on_connect_and_http() {
        let rt = ShieldRuntime::start(ShieldConfig::default(), &DohEndpoint::Quad9)
            .expect("start proxy");
        let port = rt.port();

        use std::io::{Read, Write};
        // 1. CONNECT targeting the proxy itself must return 403 immediately
        {
            let mut sock = std::net::TcpStream::connect(rt.addr).expect("connect proxy");
            let req = format!("CONNECT 127.0.0.1:{port} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n");
            sock.write_all(req.as_bytes()).expect("write CONNECT");
            let mut buf = [0u8; 512];
            let n = sock.read(&mut buf).expect("read reply");
            let resp = String::from_utf8_lossy(&buf[..n]);
            assert!(resp.contains("403"), "CONNECT self-loop must return 403, got: {resp}");
        }

        // 2. Plain HTTP targeting the proxy itself must return 403 immediately
        {
            let mut sock = std::net::TcpStream::connect(rt.addr).expect("connect proxy");
            let req = format!(
                "GET http://localhost:{port}/loop HTTP/1.1\r\nHost: localhost:{port}\r\nConnection: close\r\n\r\n"
            );
            sock.write_all(req.as_bytes()).expect("write HTTP");
            let mut resp = String::new();
            sock.read_to_string(&mut resp).expect("read reply");
            assert!(resp.contains("403"), "HTTP self-loop must return 403, got: {resp}");
        }
    }
}
