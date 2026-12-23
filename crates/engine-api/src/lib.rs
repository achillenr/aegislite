#![forbid(unsafe_code)]
//! Abstract engine traits separating browser core and UI from the underlying web runtime.

use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum EngineError {
    #[error("Engine initialization failed: {0}")]
    Init(String),
    #[error("Tab operation failed: {0}")]
    TabOp(String),
    #[error("Tab has been destroyed or hibernated")]
    Destroyed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl Rect {
    pub fn new(left: i32, top: i32, right: i32, bottom: i32) -> Self {
        Self {
            left,
            top,
            right: right.max(left),
            bottom: bottom.max(top),
        }
    }

    pub fn width(self) -> i32 {
        (self.right - self.left).max(0)
    }

    pub fn height(self) -> i32 {
        (self.bottom - self.top).max(0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum NavigationDecision {
    Allow,
    Redirect(String),
    Block(String),
    OpenNativeVideo(String),
    ShowHttpsWarning(String),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DetectedStream {
    pub url: String,
    pub content_type: String,
    pub format_label: String,
}

#[derive(Debug, Clone)]
pub enum EngineEvent {
    TabCreated {
        tab_id: u64,
        browser_pid: Option<u32>,
    },
    TitleChanged {
        tab_id: u64,
        title: String,
    },
    UrlChanged {
        tab_id: u64,
        url: String,
        can_go_back: bool,
        can_go_forward: bool,
    },
    LoadingChanged {
        tab_id: u64,
        is_loading: bool,
    },
    ResourceBlocked {
        tab_id: u64,
        url: String,
        reason: String,
    },
    HttpsUpgradeFailed {
        tab_id: u64,
        attempted_https_url: String,
        original_http_url: String,
        reason: String,
    },
    DirectMediaDetected {
        tab_id: u64,
        url: String,
        format_label: String,
    },
    MediaStreamDetected {
        tab_id: u64,
        stream: DetectedStream,
    },
    OpenNewTabRequested {
        url: String,
    },
    DownloadStarted {
        tab_id: u64,
        uri: String,
        path: String,
    },
    ProcessPidDiscovered {
        pid: u32,
    },
    TabFailed {
        tab_id: u64,
        reason: String,
    },
}

/// Abstract tab handle implemented by `engine-webview2` (or future alternative engines).
pub trait WebTab {
    fn navigate(&self, url: &str) -> Result<(), EngineError>;
    fn reload(&self) -> Result<(), EngineError>;
    fn stop(&self) -> Result<(), EngineError>;
    fn go_back(&self) -> Result<(), EngineError>;
    fn go_forward(&self) -> Result<(), EngineError>;
    fn set_bounds(&self, bounds: Rect) -> Result<(), EngineError>;
    fn set_visible(&self, visible: bool) -> Result<(), EngineError>;
    fn set_zoom_factor(&self, factor: f64) -> Result<(), EngineError>;
    fn zoom_factor(&self) -> Result<f64, EngineError>;
    fn execute_script(&self, script: &str) -> Result<(), EngineError>;
    fn add_pre_document_script(&self, script: &str) -> Result<(), EngineError>;
    fn query_scroll_y(&self, _timeout_ms: u64) -> i32 {
        0
    }
    fn destroy(&mut self) -> Result<(), EngineError>;
}

/// Abstract web engine lifecycle manager.
pub trait WebEngine {
    fn create_tab(
        &mut self,
        tab_id: u64,
        parent_hwnd: isize,
        bounds: Rect,
        initial_url: Option<&str>,
    ) -> Result<Box<dyn WebTab>, EngineError>;

    fn clear_all_browsing_data(&self) -> Result<(), EngineError>;
    fn browser_process_pid(&self) -> Option<u32>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rect_clamps_inverted_bounds_safely() {
        let normal = Rect::new(10, 20, 110, 220);
        assert_eq!(normal.width(), 100);
        assert_eq!(normal.height(), 200);

        let inverted = Rect::new(50, 80, 10, 20);
        assert_eq!(inverted.right, 50);
        assert_eq!(inverted.bottom, 80);
        assert_eq!(inverted.width(), 0);
        assert_eq!(inverted.height(), 0);
    }
}
