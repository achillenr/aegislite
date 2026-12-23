use crate::hooks::HookTokens;
use engine_api::{EngineError, Rect, WebTab};
use std::sync::mpsc;
use std::time::{Duration, Instant};
use webview2_com::Microsoft::Web::WebView2::Win32::{
    ICoreWebView2, ICoreWebView2Controller, ICoreWebView2Environment,
};
use webview2_com::{
    AddScriptToExecuteOnDocumentCreatedCompletedHandler, ExecuteScriptCompletedHandler,
};
use windows::Win32::Foundation::RECT;
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, MSG, PM_REMOVE, PeekMessageW, TranslateMessage,
};
use windows_core::{HSTRING, PCWSTR};

pub struct WebView2Tab {
    pub tab_id: u64,
    controller: Option<ICoreWebView2Controller>,
    webview: Option<ICoreWebView2>,
    hook_tokens: HookTokens,
    _env: ICoreWebView2Environment,
}

impl WebView2Tab {
    pub fn new(
        tab_id: u64,
        controller: ICoreWebView2Controller,
        webview: ICoreWebView2,
        env: ICoreWebView2Environment,
        hook_tokens: HookTokens,
    ) -> Self {
        Self {
            tab_id,
            controller: Some(controller),
            webview: Some(webview),
            hook_tokens,
            _env: env,
        }
    }

    fn wv(&self) -> Result<&ICoreWebView2, EngineError> {
        self.webview.as_ref().ok_or(EngineError::Destroyed)
    }

    fn ctrl(&self) -> Result<&ICoreWebView2Controller, EngineError> {
        self.controller.as_ref().ok_or(EngineError::Destroyed)
    }
}

impl WebTab for WebView2Tab {
    fn navigate(&self, url: &str) -> Result<(), EngineError> {
        let h = HSTRING::from(url);
        // SAFETY: Valid COM webview instance and HSTRING pointer.
        unsafe { self.wv()?.Navigate(PCWSTR::from_raw(h.as_ptr())) }
            .map_err(|e| EngineError::TabOp(format!("Navigate({url}): {e}")))
    }

    fn reload(&self) -> Result<(), EngineError> {
        // SAFETY: Valid COM webview instance.
        unsafe { self.wv()?.Reload() }.map_err(|e| EngineError::TabOp(format!("Reload: {e}")))
    }

    fn stop(&self) -> Result<(), EngineError> {
        // SAFETY: Valid COM webview instance.
        unsafe { self.wv()?.Stop() }.map_err(|e| EngineError::TabOp(format!("Stop: {e}")))
    }

    fn go_back(&self) -> Result<(), EngineError> {
        // SAFETY: Valid COM webview instance.
        unsafe { self.wv()?.GoBack() }.map_err(|e| EngineError::TabOp(format!("GoBack: {e}")))
    }

    fn go_forward(&self) -> Result<(), EngineError> {
        // SAFETY: Valid COM webview instance.
        unsafe { self.wv()?.GoForward() }.map_err(|e| EngineError::TabOp(format!("GoForward: {e}")))
    }

    fn set_bounds(&self, bounds: Rect) -> Result<(), EngineError> {
        let r = RECT {
            left: bounds.left,
            top: bounds.top,
            right: bounds.right,
            bottom: bounds.bottom,
        };
        // SAFETY: Valid COM controller instance.
        unsafe { self.ctrl()?.SetBounds(r) }
            .map_err(|e| EngineError::TabOp(format!("SetBounds: {e}")))
    }

    fn set_visible(&self, visible: bool) -> Result<(), EngineError> {
        // SAFETY: Valid COM controller instance.
        unsafe { self.ctrl()?.SetIsVisible(visible) }
            .map_err(|e| EngineError::TabOp(format!("SetIsVisible: {e}")))
    }

    fn set_zoom_factor(&self, factor: f64) -> Result<(), EngineError> {
        let clamped = factor.clamp(0.25, 5.0);
        // SAFETY: Valid COM controller instance.
        unsafe { self.ctrl()?.SetZoomFactor(clamped) }
            .map_err(|e| EngineError::TabOp(format!("SetZoomFactor: {e}")))
    }

    fn zoom_factor(&self) -> Result<f64, EngineError> {
        let mut factor = 1.0f64;
        // SAFETY: Valid COM controller instance and output f64 pointer.
        unsafe { self.ctrl()?.ZoomFactor(&mut factor) }
            .map_err(|e| EngineError::TabOp(format!("ZoomFactor: {e}")))?;
        Ok(factor)
    }

    fn execute_script(&self, script: &str) -> Result<(), EngineError> {
        let h = HSTRING::from(script);
        let handler = ExecuteScriptCompletedHandler::create(Box::new(|_hr, _json| Ok(())));
        // SAFETY: Valid COM webview instance and script string.
        unsafe {
            self.wv()?
                .ExecuteScript(PCWSTR::from_raw(h.as_ptr()), &handler)
        }
        .map_err(|e| EngineError::TabOp(format!("ExecuteScript: {e}")))
    }

    fn add_pre_document_script(&self, script: &str) -> Result<(), EngineError> {
        let h = HSTRING::from(script);
        let handler = AddScriptToExecuteOnDocumentCreatedCompletedHandler::create(Box::new(
            |_hr, _id| Ok(()),
        ));
        // SAFETY: Valid COM webview instance and script string.
        unsafe {
            self.wv()?
                .AddScriptToExecuteOnDocumentCreated(PCWSTR::from_raw(h.as_ptr()), &handler)
        }
        .map_err(|e| EngineError::TabOp(format!("AddScriptToExecuteOnDocumentCreated: {e}")))
    }

    fn query_scroll_y(&self, timeout_ms: u64) -> i32 {
        let Ok(wv) = self.wv() else {
            return 0;
        };
        let (tx, rx) = mpsc::channel::<String>();
        let handler = ExecuteScriptCompletedHandler::create(Box::new(move |_hr, json| {
            let _ = tx.send(json);
            Ok(())
        }));
        let script = HSTRING::from("Math.round(window.scrollY || 0)");
        // SAFETY: Valid COM webview instance and script string.
        if unsafe { wv.ExecuteScript(PCWSTR::from_raw(script.as_ptr()), &handler) }.is_err() {
            return 0;
        }
        // Bounded STA pump so a hung renderer can never freeze hibernation.
        let deadline = Instant::now() + Duration::from_millis(timeout_ms.clamp(20, 500));
        let mut msg = MSG::default();
        while Instant::now() < deadline {
            if let Ok(raw) = rx.try_recv() {
                return raw
                    .trim()
                    .trim_matches('"')
                    .parse::<i32>()
                    .unwrap_or(0)
                    .max(0);
            }
            // SAFETY: Non-blocking STA message pump to deliver COM completion callback.
            while unsafe { PeekMessageW(&raw mut msg, None, 0, 0, PM_REMOVE) }.as_bool() {
                unsafe {
                    let _ = TranslateMessage(&raw const msg);
                    DispatchMessageW(&raw const msg);
                }
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        0
    }

    fn destroy(&mut self) -> Result<(), EngineError> {
        // Explicitly unregister COM event handlers first to break reference cycles immediately.
        if let Some(wv) = self.webview.take() {
            self.hook_tokens.unregister(&wv);
        }
        if let Some(ctrl) = self.controller.take() {
            // SAFETY: Explicitly closing WebView2 controller releases renderer resources immediately.
            let _ = unsafe { ctrl.Close() };
        }
        Ok(())
    }
}

impl Drop for WebView2Tab {
    fn drop(&mut self) {
        let _ = self.destroy();
    }
}
