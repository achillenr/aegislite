use crate::hooks::install_tab_hooks;
use crate::tab::WebView2Tab;
use engine_api::{EngineError, EngineEvent, Rect, WebEngine, WebTab};
use net_shield::ShieldState;
use privacy_guard::{PrivacyPolicy, SessionSeed, build_anti_fingerprint_script};
use std::path::PathBuf;
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, RwLock};
use webview2_com::Microsoft::Web::WebView2::Win32::{
    COREWEBVIEW2_BROWSING_DATA_KINDS_ALL_PROFILE, CreateCoreWebView2EnvironmentWithOptions,
    ICoreWebView2, ICoreWebView2_13, ICoreWebView2Controller, ICoreWebView2Environment,
    ICoreWebView2EnvironmentOptions, ICoreWebView2Profile2, ICoreWebView2Settings4,
    ICoreWebView2Settings6,
};
use webview2_com::{
    ClearBrowsingDataCompletedHandler, CoreWebView2EnvironmentOptions,
    CreateCoreWebView2ControllerCompletedHandler, CreateCoreWebView2EnvironmentCompletedHandler,
    wait_with_pump,
};
use win_sys::JobGuard;
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};
use windows_core::{HSTRING, Interface, PCWSTR};

/// Hardened WebView2 engine manager with lazy environment initialization.
pub struct WebView2Engine {
    user_data_dir: PathBuf,
    proxy_port: u16,
    shield: Arc<ShieldState>,
    privacy_policy: Arc<RwLock<PrivacyPolicy>>,
    session_seed: SessionSeed,
    job_guard: Option<Arc<JobGuard>>,
    event_tx: Sender<EngineEvent>,
    event_notifier: Option<Arc<dyn Fn() + Send + Sync>>,
    env: Option<ICoreWebView2Environment>,
    browser_pid: Option<u32>,
    live_webviews: Vec<ICoreWebView2>,
}

impl WebView2Engine {
    pub fn new(
        user_data_dir: PathBuf,
        proxy_port: u16,
        shield: Arc<ShieldState>,
        privacy_policy: Arc<RwLock<PrivacyPolicy>>,
        session_seed: SessionSeed,
        job_guard: Option<Arc<JobGuard>>,
        event_tx: Sender<EngineEvent>,
    ) -> Self {
        Self {
            user_data_dir,
            proxy_port,
            shield,
            privacy_policy,
            session_seed,
            job_guard,
            event_tx,
            event_notifier: None,
            env: None,
            browser_pid: None,
            live_webviews: Vec::new(),
        }
    }

    /// Registers a thread-safe wake callback invoked immediately whenever an `EngineEvent` is emitted.
    pub fn set_event_notifier(&mut self, notifier: Arc<dyn Fn() + Send + Sync>) {
        self.event_notifier = Some(notifier);
    }

    fn emit_event(&self, ev: EngineEvent) {
        let _ = self.event_tx.send(ev);
        if let Some(notify) = &self.event_notifier {
            notify();
        }
    }

    pub fn is_initialized(&self) -> bool {
        self.env.is_some()
    }

    fn build_hardened_args(&self) -> String {
        format!(
            "--proxy-server=http://127.0.0.1:{} \
             --disable-quic \
             --force-webrtc-ip-handling-policy=disable_non_proxied_udp \
             --disable-background-networking \
             --disable-component-update \
             --disable-sync \
             --disable-domain-reliability \
             --disable-breakpad \
             --disable-client-side-phishing-detection \
             --no-pings \
             --disable-features=msEdgeAccountConsistency,msEdgeSmartScreen,AutofillServerCommunication,OptimizationHints,InterestFeedContentSuggestions,MediaRouter,EdgeCollections,EdgeSidebar \
             --renderer-process-limit=4 \
             --disk-cache-size=33554432 \
             --js-flags=--max-old-space-size=256",
            self.proxy_port
        )
    }

    fn ensure_environment(&mut self) -> Result<ICoreWebView2Environment, EngineError> {
        if let Some(existing) = &self.env {
            return Ok(existing.clone());
        }

        // SAFETY: STA COM initialization is required on the Win32 UI thread for WebView2.
        let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };

        let _ = std::fs::create_dir_all(&self.user_data_dir);
        let udf_h = HSTRING::from(self.user_data_dir.to_string_lossy().as_ref());

        let opts = CoreWebView2EnvironmentOptions::default();
        // SAFETY: Setting additional Chromium flags on newly created `CoreWebView2EnvironmentOptions`.
        unsafe {
            opts.set_additional_browser_arguments(self.build_hardened_args());
            opts.set_is_custom_crash_reporting_enabled(false);
            opts.set_allow_single_sign_on_using_os_primary_account(false);
            opts.set_enable_tracking_prevention(true);
            opts.set_are_browser_extensions_enabled(false);
        }
        let opts_iface: ICoreWebView2EnvironmentOptions = opts.into();

        let (tx, rx) = mpsc::channel();
        let handler =
            CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(move |hr, env_opt| {
                let res = hr.and_then(|()| {
                    env_opt
                        .ok_or_else(|| windows_core::Error::from_hresult(windows_core::HRESULT(-1)))
                });
                let _ = tx.send(res);
                Ok(())
            }));

        // SAFETY: Valid HSTRING path, environment options interface, and COM completion handler.
        unsafe {
            CreateCoreWebView2EnvironmentWithOptions(
                PCWSTR::null(),
                PCWSTR::from_raw(udf_h.as_ptr()),
                &opts_iface,
                &handler,
            )
            .map_err(|e| EngineError::Init(format!("CreateCoreWebView2Environment: {e}")))?;
        }

        let created = wait_with_pump(rx)
            .map_err(|e| EngineError::Init(format!("wait env pump: {e}")))?
            .map_err(|e| EngineError::Init(format!("env callback failed: {e}")))?;

        self.env = Some(created.clone());
        Ok(created)
    }

    fn apply_hardened_settings(&self, webview: &ICoreWebView2) {
        // SAFETY: Querying core WebView2 settings on valid STA instance.
        if let Ok(settings) = unsafe { webview.Settings() } {
            // SAFETY: Hardening WebView2 settings against autofill, password saving, and swipe nav.
            unsafe {
                let _ = settings.SetIsStatusBarEnabled(false);
                let _ = settings.SetIsBuiltInErrorPageEnabled(true);
            }
            if let Ok(s4) = settings.cast::<ICoreWebView2Settings4>() {
                // SAFETY: Valid `ICoreWebView2Settings4` cast.
                unsafe {
                    let _ = s4.SetIsGeneralAutofillEnabled(false);
                    let _ = s4.SetIsPasswordAutosaveEnabled(false);
                }
            }
            if let Ok(s6) = settings.cast::<ICoreWebView2Settings6>() {
                // SAFETY: Valid `ICoreWebView2Settings6` cast.
                unsafe {
                    let _ = s6.SetIsSwipeNavigationEnabled(false);
                }
            }
        }
    }
}

impl WebEngine for WebView2Engine {
    fn create_tab(
        &mut self,
        tab_id: u64,
        parent_hwnd: isize,
        bounds: Rect,
        initial_url: Option<&str>,
    ) -> Result<Box<dyn WebTab>, EngineError> {
        let env = self.ensure_environment()?;
        let hwnd = HWND(parent_hwnd as *mut _);

        let (tx, rx) = mpsc::channel::<windows_core::Result<ICoreWebView2Controller>>();
        let handler =
            CreateCoreWebView2ControllerCompletedHandler::create(Box::new(move |hr, ctrl_opt| {
                let res = hr.and_then(|()| {
                    ctrl_opt
                        .ok_or_else(|| windows_core::Error::from_hresult(windows_core::HRESULT(-1)))
                });
                let _ = tx.send(res);
                Ok(())
            }));

        // SAFETY: `hwnd` is the valid top-level parent Win32 window and `handler` is valid COM object.
        unsafe {
            env.CreateCoreWebView2Controller(hwnd, &handler)
                .map_err(|e| EngineError::Init(format!("CreateController: {e}")))?;
        }

        let controller = wait_with_pump(rx)
            .map_err(|e| EngineError::Init(format!("wait controller pump: {e}")))?
            .map_err(|e| EngineError::Init(format!("controller callback failed: {e}")))?;

        let win_rect = RECT {
            left: bounds.left,
            top: bounds.top,
            right: bounds.right,
            bottom: bounds.bottom,
        };
        // SAFETY: Positioning and displaying WebView2 controller inside viewport bounds.
        unsafe {
            let _ = controller.SetBounds(win_rect);
            let _ = controller.SetIsVisible(true);
        }

        // SAFETY: Extracting underlying `ICoreWebView2` interface.
        let webview = unsafe { controller.CoreWebView2() }
            .map_err(|e| EngineError::Init(format!("CoreWebView2(): {e}")))?;

        self.apply_hardened_settings(&webview);

        let mut pid = 0u32;
        // SAFETY: Querying WebView2 browser process PID for Job Object tracking.
        if unsafe { webview.BrowserProcessId(&mut pid) }.is_ok() && pid != 0 {
            self.browser_pid = Some(pid);
            if let Some(job) = &self.job_guard {
                let _ = job.assign_pid(pid);
            }
            self.emit_event(EngineEvent::ProcessPidDiscovered { pid });
        }

        // Install pre-document anti-fingerprinting script BEFORE first navigation
        let policy_snapshot = self
            .privacy_policy
            .read()
            .map(|p| p.clone())
            .unwrap_or_default();
        let fp_script = build_anti_fingerprint_script(&self.session_seed, &policy_snapshot);

        let hook_tokens = install_tab_hooks(
            tab_id,
            &webview,
            &env,
            Arc::clone(&self.shield),
            Arc::clone(&self.privacy_policy),
            self.event_tx.clone(),
            self.event_notifier.clone(),
        );

        let tab = WebView2Tab::new(
            tab_id,
            controller,
            webview.clone(),
            env.clone(),
            hook_tokens,
        );
        if !fp_script.is_empty() {
            let _ = tab.add_pre_document_script(&fp_script);
        }

        // Retain only live webviews so closed tabs don't break `clear_all_browsing_data`.
        self.live_webviews.retain(|w| {
            let mut probe = 0u32;
            // SAFETY: Probing whether an existing COM webview is still open.
            unsafe { w.BrowserProcessId(&mut probe) }.is_ok()
        });
        self.live_webviews.push(webview);
        self.emit_event(EngineEvent::TabCreated {
            tab_id,
            browser_pid: self.browser_pid,
        });

        if let Some(url) = initial_url {
            tab.navigate(url)?;
        }

        Ok(Box::new(tab))
    }

    fn clear_all_browsing_data(&self) -> Result<(), EngineError> {
        for wv in self.live_webviews.iter().rev() {
            if let Ok(wv13) = wv.cast::<ICoreWebView2_13>()
                && let Ok(profile) = unsafe { wv13.Profile() }
                && let Ok(profile2) = profile.cast::<ICoreWebView2Profile2>()
            {
                let (tx, rx) = mpsc::channel();
                let handler = ClearBrowsingDataCompletedHandler::create(Box::new(move |hr| {
                    let _ = tx.send(hr);
                    Ok(())
                }));
                // SAFETY: Calling `ClearBrowsingData` on live `ICoreWebView2Profile2`.
                if unsafe {
                    profile2
                        .ClearBrowsingData(COREWEBVIEW2_BROWSING_DATA_KINDS_ALL_PROFILE, &handler)
                }
                .is_ok()
                {
                    let _ = wait_with_pump(rx);
                    return Ok(());
                }
            }
        }
        Ok(())
    }

    fn browser_process_pid(&self) -> Option<u32> {
        self.browser_pid
    }
}
