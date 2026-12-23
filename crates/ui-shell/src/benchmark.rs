use crate::BrowserShell;
use media_mpv::VideoTelemetry;
use net_shield::ShieldStatsSnapshot;
use serde::Serialize;
use std::cell::RefCell;
use std::path::PathBuf;
use std::time::{Duration, Instant};
use windows::Win32::UI::WindowsAndMessaging::{
    DestroyWindow, DispatchMessageW, MSG, PM_REMOVE, PeekMessageW, TranslateMessage, WM_QUIT,
};

#[derive(Debug, Clone)]
pub enum BenchmarkMode {
    Idle { duration_ms: u64 },
    Web { url: String, wait_ms: u64 },
    Hibernation { url: String, tab_count: usize },
    Video { source: String, wait_ms: u64 },
}

#[derive(Debug, Clone, Serialize)]
pub struct BenchmarkReport {
    pub mode: String,
    pub startup_ms: u64,
    pub total_ms: u64,
    pub shell_private_mb: f64,
    pub total_private_mb: f64,
    pub total_working_set_mb: f64,
    pub child_process_count: usize,
    pub webview_initialized: bool,
    pub active_tab_title: String,
    pub peak_private_mb_before_hibernate: Option<f64>,
    pub hibernated_tab_count: usize,
    pub shield_stats: ShieldStatsSnapshot,
    pub video_telemetry: Option<VideoTelemetry>,
}

pub(crate) fn pump_for(shell: &RefCell<BrowserShell>, dur: Duration) {
    let deadline = Instant::now() + dur;
    let mut msg = MSG::default();
    while Instant::now() < deadline {
        // SAFETY: Non-blocking PeekMessageW drain for benchmark automation.
        while unsafe { PeekMessageW(&raw mut msg, None, 0, 0, PM_REMOVE) }.as_bool() {
            if msg.message == WM_QUIT {
                return;
            }
            // SAFETY: Standard message translation & dispatch.
            unsafe {
                let _ = TranslateMessage(&raw const msg);
                DispatchMessageW(&raw const msg);
            }
        }
        if let Ok(mut s) = shell.try_borrow_mut() {
            s.drain_engine_events();
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

pub(crate) fn run_benchmark_loop(
    shell: &RefCell<BrowserShell>,
    mode: BenchmarkMode,
    startup_ms: u64,
    t_start: Instant,
) -> BenchmarkReport {
    let mut peak_before_hib: Option<f64> = None;
    let mode_label;

    match mode {
        BenchmarkMode::Idle { duration_ms } => {
            mode_label = "idle".to_string();
            pump_for(shell, Duration::from_millis(duration_ms));
        }
        BenchmarkMode::Web { url, wait_ms } => {
            mode_label = format!("web:{url}");
            let tid = shell.borrow().tabs.active_id();
            if let Some(tid) = tid {
                shell.borrow_mut().navigate_tab(tid, url);
            }
            pump_for(shell, Duration::from_millis(wait_ms));
        }
        BenchmarkMode::Hibernation { url, tab_count } => {
            mode_label = format!("hibernation:{tab_count}");
            for idx in 0..tab_count {
                let u = format!("{url}?tab={idx}");
                if idx == 0 {
                    let tid = shell.borrow().tabs.active_id();
                    if let Some(tid) = tid {
                        shell.borrow_mut().navigate_tab(tid, u);
                    }
                } else {
                    shell.borrow_mut().open_new_web_tab(u);
                }
                pump_for(shell, Duration::from_millis(250));
            }
            pump_for(shell, Duration::from_millis(1200));
            shell.borrow_mut().refresh_memory_snapshot();
            peak_before_hib = Some(shell.borrow().last_mem_report.total_private_mb());

            let _ = shell.borrow_mut().hibernate_all_inactive();
            pump_for(shell, Duration::from_millis(800));
        }
        BenchmarkMode::Video { source, wait_ms } => {
            mode_label = format!("video:{source}");
            let is_local = PathBuf::from(&source).is_absolute();
            let tid = shell.borrow().tabs.active_id();
            shell
                .borrow_mut()
                .open_or_switch_video_tab(tid, source, is_local);
            pump_for(shell, Duration::from_millis(wait_ms));
            let mut s = shell.borrow_mut();
            if let Some(mpv) = &s.mpv_player {
                mpv.refresh_diagnostics_now();
            }
            let _ = &mut s;
        }
    }

    shell.borrow_mut().refresh_memory_snapshot();
    let s = shell.borrow();
    let mem = &s.last_mem_report;
    let video_telemetry = s.mpv_player.as_ref().map(|m| m.telemetry());
    let active_tab_title = s
        .tabs
        .active_tab()
        .map(|t| t.display_title().to_string())
        .unwrap_or_default();
    let report = BenchmarkReport {
        mode: mode_label,
        startup_ms,
        total_ms: t_start.elapsed().as_millis() as u64,
        shell_private_mb: mem.self_mem.private_bytes as f64 / (1024.0 * 1024.0),
        total_private_mb: mem.total_private_mb(),
        total_working_set_mb: mem.total_working_set_mb(),
        child_process_count: mem.children.len(),
        webview_initialized: s.engine.is_initialized(),
        active_tab_title,
        peak_private_mb_before_hibernate: peak_before_hib,
        hibernated_tab_count: s.tabs.hibernated_count(),
        shield_stats: s.shield_runtime.state.stats_snapshot(),
        video_telemetry,
    };
    let hwnd = s.hwnd;
    drop(s);
    // SAFETY: Closing benchmark window cleanly.
    let _ = unsafe { DestroyWindow(hwnd) };
    report
}
