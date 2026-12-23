#![forbid(unsafe_code)]
//! Privacy hardening: deterministic anti-fingerprinting pre-document script,
//! per-site privacy policies, and persistent or ephemeral session profile management.

pub mod fingerprint;
pub mod policy;
pub mod session;

pub use fingerprint::{SessionSeed, build_anti_fingerprint_script};
pub use policy::{PrivacyPolicy, SiteOverride};
pub use session::{ProfileDir, ProfileError};
