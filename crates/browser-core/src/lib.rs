#![forbid(unsafe_code)]
//! Core browser domain model: configuration, tabs, hibernation snapshots, and address bar commands.

pub mod commands;
pub mod config;
pub mod storage;
pub mod tab;

pub use commands::{AddressAction, QuickCommand, has_video_extension, parse_address_input};
pub use config::{AppConfig, DohProvider, SearchEngine};
pub use storage::{Bookmark, PersistedState};
pub use tab::{
    ClosedTabEntry, InternalPage, TabId, TabKind, TabManager, TabSnapshot, TabSummary,
    VideoTabInfo,
};
