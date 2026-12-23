#![allow(unsafe_code)]
//! Hardened Microsoft Edge WebView2 COM backend implementing `engine-api`.
//! Environment creation is strictly lazy so `aegis://home` startup spawns 0 WebView2 processes.

pub mod env;
pub mod hooks;
pub mod tab;

pub use env::WebView2Engine;
pub use tab::WebView2Tab;
