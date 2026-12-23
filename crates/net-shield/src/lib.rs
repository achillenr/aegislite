#![forbid(unsafe_code)]
//! Pure-Rust network shield: local DoH proxy (`127.0.0.1`), `adblock-rust` filtering,
//! telemetry blocking, tracking parameter stripping, HTTPS-Only checks, and media stream sniffing.

pub mod adblock_engine;
pub mod doh;
pub mod media_sniffer;
pub mod proxy;
pub mod telemetry;
pub mod url_cleaner;

pub use adblock_engine::{AdblockCheck, AdblockShield};
pub use doh::{DohEndpoint, DohResolver};
pub use media_sniffer::{
    MediaFormat, detect_media_from_content_type, detect_media_from_url, is_direct_media_url,
};
pub use proxy::{
    RequestVerdict, ShieldConfig, ShieldRuntime, ShieldState, ShieldStatsSnapshot,
};
pub use telemetry::is_telemetry_domain;
pub use url_cleaner::clean_tracking_params;
