#![allow(unsafe_code)]
//! Windows system primitives: Job Objects (`KILL_ON_JOB_CLOSE`), RAM telemetry,
//! working-set trimming, DPI awareness, and DWM dark mode integration.

pub mod job;
pub mod memory;
pub mod window;

pub use job::JobGuard;
pub use memory::{
    BrowserMemoryReport, ProcessMemInfo, collect_browser_memory, trim_current_working_set,
    trim_pid_working_set,
};
pub use window::{
    enable_dark_titlebar, enable_dpi_awareness, get_dpi_for_window, scale_px,
};
