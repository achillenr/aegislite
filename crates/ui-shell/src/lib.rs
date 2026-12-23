#![allow(unsafe_code)]
//! Event-driven Win32 + Direct2D/DirectWrite browser shell and orchestration.

pub mod benchmark;
pub mod chrome;
pub mod d2d;
pub mod events;
pub mod internal_pages;
pub mod popups;
pub mod shortcuts;
pub mod theme;
pub mod video;
pub mod video_hud;

pub use crate::benchmark::{BenchmarkMode, BenchmarkReport};

use crate::benchmark::run_benchmark_loop;
use crate::chrome::{ChromeLayout, compute_layout, paint_chrome};
use crate::d2d::{
    AlignH, D2dResources, WindowRenderTarget, draw_text, fill_rect, fill_round_rect, rect_f,
    stroke_round_rect,
};
use crate::internal_pages::{InternalHitBox, paint_internal_page};
use crate::popups::PopupWindow;
use crate::video::is_subtitle_file;
use crate::video_hud::{VideoHudBox, VideoSurface, paint_video_hud};
use browser_core::{
    AddressAction, AppConfig, DohProvider, InternalPage, PersistedState, TabId, TabKind,
    TabManager, has_video_extension, parse_address_input,
};
use engine_api::{EngineEvent, Rect, WebEngine, WebTab};
use engine_webview2::WebView2Engine;
use media_mpv::{MpvPlayer, PipWindow, WM_AEGIS_PIP_CLOSED};
use net_shield::{DohEndpoint, ShieldConfig, ShieldRuntime};
use privacy_guard::{PrivacyPolicy, ProfileDir, SessionSeed};
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, RwLock};
use std::time::Instant;
use win_sys::{
    BrowserMemoryReport, JobGuard, collect_browser_memory, enable_dark_titlebar,
    enable_dpi_awareness, get_dpi_for_window, scale_px, trim_current_working_set,
    trim_pid_working_set,
};
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateFontW, CreateSolidBrush, DeleteObject, EndPaint, FONT_CHARSET,
    FONT_CLIP_PRECISION, FONT_OUTPUT_PRECISION, FONT_QUALITY, HBRUSH, HDC, HFONT, InvalidateRect,
    PAINTSTRUCT, SetBkColor, SetTextColor,
};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::Dialogs::{
    GetOpenFileNameW, OFN_FILEMUSTEXIST, OFN_PATHMUSTEXIST, OPENFILENAMEW,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, VK_CONTROL};
use windows::Win32::UI::Shell::{DragAcceptFiles, DragFinish, DragQueryFileW, HDROP};
use windows::Win32::UI::WindowsAndMessaging::{
    CallWindowProcW, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GWL_STYLE,
    GWLP_USERDATA, GWLP_WNDPROC, GetClientRect, GetMessageW, GetWindowLongPtrW, HMENU, IsZoomed,
    KillTimer, MSG, MoveWindow, PostQuitMessage, RegisterClassW, SIZE_MINIMIZED, SW_SHOW,
    SW_SHOWMAXIMIZED, SW_SHOWNORMAL, SetTimer, SetWindowLongPtrW, SetWindowTextW, ShowWindow,
    TranslateMessage, WINDOW_EX_STYLE, WM_APP, WM_CHAR, WM_CLOSE, WM_COMMAND, WM_CTLCOLOREDIT,
    WM_DESTROY, WM_DPICHANGED, WM_DROPFILES, WM_KEYDOWN, WM_LBUTTONDOWN, WM_PAINT, WM_SIZE,
    WM_TIMER, WNDCLASSW, WNDPROC, WS_CHILD, WS_OVERLAPPEDWINDOW, WS_VISIBLE,
};
use windows::core::{HSTRING, PCWSTR, w};

const TIMER_MAINTENANCE_ID: usize = 1;
const ID_ADDR_EDIT: usize = 1001;
const ID_FIND_EDIT: usize = 1002;
const EN_SETFOCUS_CODE: u16 = 0x0100;
const WM_AEGIS_ADDRESS_SUBMIT: u32 = WM_APP + 43;
const WM_AEGIS_ENGINE_EVENT: u32 = WM_APP + 44;
const WM_AEGIS_FIND_SUBMIT: u32 = WM_APP + 46;
const WM_AEGIS_FIND_CLOSE: u32 = WM_APP + 47;

#[derive(Debug, Clone)]
pub struct LaunchOptions {
    pub initial_url: Option<String>,
    pub initial_video: Option<String>,
    pub ephemeral: bool,
    pub profile_dir: Option<PathBuf>,
    pub benchmark: Option<BenchmarkMode>,
}

pub fn doh_endpoint_from_provider(p: &DohProvider) -> DohEndpoint {
    match p {
        DohProvider::Quad9 => DohEndpoint::Quad9,
        DohProvider::Cloudflare => DohEndpoint::Cloudflare,
        DohProvider::Mullvad => DohEndpoint::Mullvad,
        DohProvider::Custom(spec) => match DohEndpoint::parse_custom(spec) {
            Ok(ep) => ep,
            Err(err) => {
                tracing::warn!(
                    "Invalid custom DoH endpoint '{spec}' ({err}); falling back to Quad9"
                );
                DohEndpoint::Quad9
            }
        },
    }
}

fn create_edit_font(dpi: u32) -> HFONT {
    let font_h = -scale_px(15, dpi);
    // SAFETY: Creating Segoe UI font scaled for the window's current DPI.
    unsafe {
        CreateFontW(
            font_h,
            0,
            0,
            0,
            400,
            0,
            0,
            0,
            FONT_CHARSET(1),
            FONT_OUTPUT_PRECISION(0),
            FONT_CLIP_PRECISION(0),
            FONT_QUALITY(5), // CLEARTYPE_QUALITY
            0,
            w!("Segoe UI"),
        )
    }
}

pub(crate) struct BrowserShell {
    pub(crate) hwnd: HWND,
    pub(crate) addr_edit: HWND,
    pub(crate) find_edit: HWND,
    pub(crate) find_active: bool,
    pub(crate) tab_scroll_offset: usize,
    pub(crate) edit_bg_brush: HBRUSH,
    pub(crate) edit_font: HFONT,
    pub(crate) dpi: u32,
    pub(crate) width: i32,
    pub(crate) height: i32,
    pub(crate) config: AppConfig,
    pub(crate) config_path: PathBuf,
    pub(crate) state_path: PathBuf,
    pub(crate) persisted_state: PersistedState,
    pub(crate) recent_downloads: Vec<String>,
    pub(crate) profile_dir: ProfileDir,
    pub(crate) job_guard: Arc<JobGuard>,
    pub(crate) shield_runtime: ShieldRuntime,
    pub(crate) privacy_policy: Arc<RwLock<PrivacyPolicy>>,
    pub(crate) engine: WebView2Engine,
    pub(crate) engine_rx: Receiver<EngineEvent>,
    pub(crate) tabs: TabManager,
    pub(crate) web_tabs: HashMap<TabId, Box<dyn WebTab>>,
    pub(crate) video_surface: VideoSurface,
    pub(crate) mpv_player: Option<MpvPlayer>,
    pub(crate) active_video_tab_id: Option<TabId>,
    pub(crate) pip_window: Option<PipWindow>,
    pub(crate) pip_active: bool,
    pub(crate) show_video_diag: bool,
    pub(crate) sub_delay_secs: f64,
    pub(crate) last_video_hud_tick: Instant,
    pub(crate) d2d: Rc<D2dResources>,
    pub(crate) rt: WindowRenderTarget,
    pub(crate) popup: PopupWindow,
    pub(crate) chrome_layout: ChromeLayout,
    pub(crate) internal_hits: Vec<InternalHitBox>,
    pub(crate) video_hud_boxes: Vec<VideoHudBox>,
    pub(crate) last_mem_report: BrowserMemoryReport,
    pub(crate) last_displayed_ram_mb: u64,
    pub(crate) last_addr_synced: String,
    pub(crate) fullscreen: bool,
    pub(crate) pending_scroll_restore: HashMap<TabId, i32>,
}

impl BrowserShell {
    pub(crate) fn sync_address_bar(&mut self) {
        let target = self
            .tabs
            .active_tab()
            .map(|t| t.address_bar_url())
            .unwrap_or_default();
        if target != self.last_addr_synced {
            self.last_addr_synced = target.clone();
            let h = HSTRING::from(target.as_str());
            // SAFETY: Updating native EDIT text with valid HSTRING.
            let _ = unsafe { SetWindowTextW(self.addr_edit, PCWSTR::from_raw(h.as_ptr())) };
        }
    }

    pub(crate) fn viewport_rect(&self) -> (i32, i32, i32, i32) {
        let mut top = if self.fullscreen {
            0
        } else {
            self.chrome_layout.chrome_h as i32
        };
        if self.find_active {
            top += scale_px(theme::FIND_BAR_H, self.dpi);
        }
        let is_video = self.tabs.active_tab().is_some_and(|t| t.is_native_video());
        let hud_h = if is_video && !self.pip_active {
            let logical_h = theme::VIDEO_HUD_H
                + if self.show_video_diag {
                    theme::VIDEO_DIAG_H
                } else {
                    0
                };
            scale_px(logical_h, self.dpi)
        } else {
            0
        };
        let h = (self.height - top - hud_h).max(1);
        (0, top, self.width.max(1), h)
    }

    pub(crate) fn relayout(&mut self) {
        let summaries = self.tabs.summaries();
        let has_stream = self
            .tabs
            .active_tab()
            .is_some_and(|t| !t.detected_streams.is_empty());
        let initial_layout = compute_layout(
            self.width,
            self.dpi,
            &summaries,
            self.tab_scroll_offset,
            has_stream,
        );
        self.tab_scroll_offset = initial_layout.clamped_scroll_offset;
        // Ensure active tab stays scrolled into view when switching via keyboard/new-tab
        if let Some(active_idx) = self.tabs.active_index() {
            let cap = initial_layout.visible_tab_capacity.max(1);
            if active_idx < self.tab_scroll_offset {
                self.tab_scroll_offset = active_idx;
            } else if active_idx >= self.tab_scroll_offset + cap {
                self.tab_scroll_offset = active_idx + 1 - cap;
            }
        }
        self.chrome_layout = compute_layout(
            self.width,
            self.dpi,
            &summaries,
            self.tab_scroll_offset,
            has_stream,
        );
        self.tab_scroll_offset = self.chrome_layout.clamped_scroll_offset;

        let (ax, ay, aw, ah) = self.chrome_layout.address_edit_rect;
        if self.fullscreen {
            // SAFETY: Hiding EDIT bar in fullscreen mode.
            let _ = unsafe {
                ShowWindow(
                    self.addr_edit,
                    windows::Win32::UI::WindowsAndMessaging::SW_HIDE,
                )
            };
        } else {
            // SAFETY: Showing and positioning native EDIT address bar.
            unsafe {
                let _ = ShowWindow(self.addr_edit, SW_SHOW);
                let _ = MoveWindow(self.addr_edit, ax, ay, aw, ah, true);
            }
        }

        if self.find_active {
            let bar_top = if self.fullscreen {
                0
            } else {
                self.chrome_layout.chrome_h as i32
            };
            let bar_h = scale_px(theme::FIND_BAR_H, self.dpi);
            let fw = scale_px(260, self.dpi).min((self.width - scale_px(180, self.dpi)).max(120));
            let fx = scale_px(120, self.dpi);
            let fy = bar_top + scale_px(5, self.dpi);
            let fh = (bar_h - scale_px(10, self.dpi)).max(16);
            // SAFETY: Positioning and displaying native Find-in-page EDIT box.
            unsafe {
                let _ = ShowWindow(self.find_edit, SW_SHOW);
                let _ = MoveWindow(self.find_edit, fx, fy, fw, fh, true);
            }
        } else {
            // SAFETY: Hiding Find-in-page EDIT box when inactive.
            let _ = unsafe {
                ShowWindow(
                    self.find_edit,
                    windows::Win32::UI::WindowsAndMessaging::SW_HIDE,
                )
            };
        }

        let (vx, vy, vw, vh) = self.viewport_rect();
        let active_id = self.tabs.active_id();

        for (&id, wtab) in &self.web_tabs {
            let show = Some(id) == active_id;
            let _ = wtab.set_visible(show);
            if show {
                let _ = wtab.set_bounds(Rect::new(vx, vy, vx + vw, vy + vh));
            }
        }

        let show_mpv =
            self.tabs.active_tab().is_some_and(|t| t.is_native_video()) && !self.pip_active;
        self.video_surface.set_visible(show_mpv);
        if show_mpv {
            self.video_surface.set_bounds(vx, vy, vw, vh);
        }

        self.sync_address_bar();
        self.request_paint();
    }

    pub(crate) fn request_paint(&self) {
        // SAFETY: Marking main window invalid to trigger event-driven WM_PAINT.
        let _ = unsafe { InvalidateRect(Some(self.hwnd), None, false) };
    }

    pub(crate) fn open_new_home_tab(&mut self) {
        let id = self.tabs.open_internal(InternalPage::Home, true);
        let _ = id;
        self.relayout();
    }

    pub(crate) fn navigate_tab(&mut self, tab_id: TabId, url: String) {
        // Check direct media URLs before touching WebView2
        if net_shield::is_direct_media_url(&url) || has_video_extension(&url) {
            self.open_or_switch_video_tab(Some(tab_id), url, false);
            return;
        }

        if self.active_video_tab_id == Some(tab_id) {
            self.stop_video_playback();
        }

        // Convert active tab or create WebView2 tab
        if let Some(tab) = self.tabs.get_mut(tab_id) {
            tab.kind = TabKind::WebActive {
                url: url.clone(),
                title: url.clone(),
                loading: true,
                can_go_back: false,
                can_go_forward: false,
                last_active: Instant::now(),
            };
            tab.detected_streams.clear();
        }

        if let Some(wtab) = self.web_tabs.get(&tab_id) {
            let _ = wtab.navigate(&url);
        } else {
            let (vx, vy, vw, vh) = self.viewport_rect();
            match self.engine.create_tab(
                tab_id,
                self.hwnd.0 as isize,
                Rect::new(vx, vy, vx + vw, vy + vh),
                Some(&url),
            ) {
                Ok(wtab) => {
                    self.web_tabs.insert(tab_id, wtab);
                }
                Err(e) => {
                    tracing::error!("Failed creating WebView2 tab {tab_id}: {e}");
                }
            }
        }
        self.relayout();
    }

    pub(crate) fn open_new_web_tab(&mut self, url: String) {
        let id = self.tabs.open_web(url.clone(), true);
        self.navigate_tab(id, url);
    }

    pub(crate) fn save_persisted_state(&self) {
        if !self.profile_dir.is_ephemeral() {
            let _ = self.persisted_state.save_atomic(&self.state_path);
        }
    }

    pub(crate) fn toggle_bookmark_active_tab(&mut self) {
        let Some(tab) = self.tabs.active_tab() else {
            return;
        };
        let url = tab.address_bar_url();
        if !url.starts_with("http://") && !url.starts_with("https://") {
            return;
        }
        let title = tab.display_title().to_string();
        self.persisted_state.toggle_bookmark(title, url);
        self.save_persisted_state();
        self.request_paint();
    }

    pub(crate) fn hibernate_tab(&mut self, id: TabId) -> bool {
        if self.tabs.active_id() == Some(id) {
            return false;
        }
        if let Some(mut wtab) = self.web_tabs.remove(&id) {
            // Capture real scroll_y with a strict 150ms anti-hang timeout before closing WebView2.
            let scroll_y = wtab.query_scroll_y(150);
            let _ = wtab.destroy();
            self.tabs.hibernate(id, scroll_y);
            return true;
        }
        false
    }

    pub(crate) fn hibernate_all_inactive(&mut self) -> usize {
        let candidates = self.tabs.inactive_web_tabs_oldest_first();
        let mut count = 0;
        for id in candidates {
            if self.hibernate_tab(id) {
                count += 1;
            }
        }
        if count > 0 {
            self.trim_all_working_sets();
            self.relayout();
        }
        count
    }

    pub(crate) fn activate_tab(&mut self, id: TabId) {
        if !self.tabs.set_active(id) {
            return;
        }
        if let Some(snap) = self.tabs.wake(id) {
            if snap.scroll_y > 0 {
                self.pending_scroll_restore.insert(id, snap.scroll_y);
            }
            self.navigate_tab(id, snap.url);
            return;
        }
        // If switching to a different NativeVideo tab, reload its media source into libmpv
        if self.active_video_tab_id != Some(id)
            && let Some(video_info) = self.tabs.get(id).and_then(|t| match &t.kind {
                TabKind::NativeVideo(v) => Some((v.source.clone(), v.is_local)),
                _ => None,
            })
        {
            self.relayout();
            let _ = self.start_mpv_for_tab(id, &video_info.0, video_info.1);
        }
        self.relayout();
    }

    pub(crate) fn close_tab(&mut self, id: TabId) {
        if let Some(mut wtab) = self.web_tabs.remove(&id) {
            let _ = wtab.destroy();
        }
        if self.active_video_tab_id == Some(id) {
            self.stop_video_playback();
        }
        self.tabs.close(id);
        if self.tabs.count() == 0 {
            self.tabs.open_internal(InternalPage::Home, true);
        }
        self.relayout();
    }

    pub(crate) fn trim_all_working_sets(&self) {
        trim_current_working_set();
        if let Ok(pids) = self.job_guard.list_pids() {
            for pid in pids {
                trim_pid_working_set(pid);
            }
        }
    }

    pub(crate) fn purge_session(&mut self) {
        // Clear WebView2 profile data BEFORE closing live WebView2 controllers,
        // otherwise `ICoreWebView2Profile2::ClearBrowsingData` fails on closed instances.
        let _ = self.engine.clear_all_browsing_data();
        let ids = self.tabs.tab_ids();
        for id in ids {
            if let Some(mut wtab) = self.web_tabs.remove(&id) {
                let _ = wtab.destroy();
            }
            self.tabs.close(id);
        }
        self.stop_video_playback();
        self.tabs.clear_closed_history();
        let _ = self.profile_dir.purge_contents();
        self.tabs.open_internal(InternalPage::Home, true);
        self.trim_all_working_sets();
        self.relayout();
    }

    pub(crate) fn paint(&mut self) {
        let mut ps = PAINTSTRUCT::default();
        // SAFETY: Standard Win32 BeginPaint.
        unsafe { BeginPaint(self.hwnd, &raw mut ps) };

        let d2d = Rc::clone(&self.d2d);
        let summaries = self.tabs.summaries();
        let ram_mb = self.last_mem_report.total_private_mb();
        let stats = self.shield_runtime.state.stats_snapshot();
        let total_blocked = stats.blocked_ads + stats.blocked_telemetry;
        let adblock_rules = self.shield_runtime.state.adblock.loaded_rule_count();
        let ephemeral = self.profile_dir.is_ephemeral();
        let (can_back, can_fwd, active_tab_id, active_internal, is_video) =
            match self.tabs.active_tab() {
                Some(t) => match &t.kind {
                    TabKind::WebActive {
                        can_go_back,
                        can_go_forward,
                        ..
                    } => (Some(*can_go_back), Some(*can_go_forward), t.id, None, false),
                    TabKind::Internal(p) => (None, None, t.id, Some(p.clone()), false),
                    TabKind::NativeVideo(_) => (None, None, t.id, None, true),
                    TabKind::WebHibernated(_) => {
                        (None, None, t.id, Some(InternalPage::Hibernated), false)
                    }
                },
                None => (None, None, 0, None, false),
            };
        let (vx, vy, vw, vh) = self.viewport_rect();
        let video_tel = self
            .mpv_player
            .as_ref()
            .map(|p| p.telemetry())
            .unwrap_or_default();

        if let Ok((rt, brush)) = self.rt.ensure(&d2d) {
            // SAFETY: Begin Direct2D draw frame.
            unsafe { rt.BeginDraw() };

            if !self.fullscreen {
                paint_chrome(
                    rt,
                    brush,
                    &d2d,
                    &self.chrome_layout,
                    self.width,
                    self.dpi,
                    &summaries,
                    ram_mb,
                    total_blocked,
                    self.config.https_only && self.config.doh_enabled,
                    ephemeral,
                    can_back.unwrap_or(false),
                    can_fwd.unwrap_or(false),
                );
            }

            if self.find_active {
                let s = self.dpi as f32 / 96.0;
                let bar_top = if self.fullscreen {
                    0.0
                } else {
                    self.chrome_layout.chrome_h
                };
                let bar_h = theme::FIND_BAR_H as f32 * s;
                let bar_rc = rect_f(0.0, bar_top, self.width as f32, bar_top + bar_h);
                fill_rect(rt, brush, bar_rc, theme::BG_CHROME);
                draw_text(
                    rt,
                    brush,
                    &d2d.font_small,
                    "Rechercher :",
                    rect_f(12.0 * s, bar_top, 114.0 * s, bar_top + bar_h),
                    theme::ACCENT_CYAN,
                    AlignH::Left,
                    true,
                );
                let hint_left = (120.0 * s + 268.0 * s).min(self.width as f32 - 40.0 * s);
                if hint_left < self.width as f32 - 60.0 * s {
                    draw_text(
                        rt,
                        brush,
                        &d2d.font_small,
                        "Entrée: suivant • Shift+Entrée: précédent • Échap: fermer",
                        rect_f(
                            hint_left,
                            bar_top,
                            self.width as f32 - 12.0 * s,
                            bar_top + bar_h,
                        ),
                        theme::TEXT_MUTED,
                        AlignH::Left,
                        true,
                    );
                }
                let input_box = rect_f(
                    116.0 * s,
                    bar_top + 3.0 * s,
                    380.0_f32.min((self.width as f32 / s) - 60.0).max(240.0) * s + 4.0 * s,
                    bar_top + bar_h - 3.0 * s,
                );
                fill_round_rect(rt, brush, input_box, 5.0, theme::BG_INPUT);
                stroke_round_rect(rt, brush, input_box, 5.0, 1.0, theme::ACCENT_CYAN);
            }

            if let Some(page) = active_internal {
                let vp = rect_f(vx as f32, vy as f32, (vx + vw) as f32, (vy + vh) as f32);
                self.internal_hits = paint_internal_page(
                    rt,
                    brush,
                    &d2d,
                    vp,
                    self.dpi,
                    active_tab_id,
                    &page,
                    &self.config,
                    &stats,
                    adblock_rules,
                    ram_mb,
                    ephemeral,
                    &self.persisted_state.bookmarks,
                    &self.recent_downloads,
                );
            } else {
                self.internal_hits.clear();
            }

            if is_video && !self.pip_active {
                let hud_rc = rect_f(0.0, (vy + vh) as f32, self.width as f32, self.height as f32);
                self.video_hud_boxes = paint_video_hud(
                    rt,
                    brush,
                    &d2d,
                    hud_rc,
                    self.dpi,
                    &video_tel,
                    self.show_video_diag,
                    self.pip_active,
                    ram_mb,
                );
            } else {
                self.video_hud_boxes.clear();
            }

            // SAFETY: End Direct2D draw frame.
            let res = unsafe { rt.EndDraw(None, None) };
            if res.is_err() {
                self.rt.invalidate_target();
            }
        }

        // SAFETY: Standard Win32 EndPaint.
        unsafe {
            let _ = EndPaint(self.hwnd, &raw const ps);
        }
    }
}

static mut ORIG_EDIT_PROC: WNDPROC = None;
static mut ORIG_FIND_PROC: WNDPROC = None;

unsafe extern "system" fn find_edit_subclass_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_KEYDOWN && wparam.0 == 0x0D {
        let shift = unsafe { windows::Win32::UI::Input::KeyboardAndMouse::GetKeyState(0x10) } < 0;
        if let Ok(parent) = unsafe { windows::Win32::UI::WindowsAndMessaging::GetParent(hwnd) } {
            let _ = unsafe {
                windows::Win32::UI::WindowsAndMessaging::PostMessageW(
                    Some(parent),
                    WM_AEGIS_FIND_SUBMIT,
                    WPARAM(usize::from(shift)),
                    LPARAM(0),
                )
            };
        }
        return LRESULT(0);
    }
    if msg == WM_KEYDOWN && wparam.0 == 0x1B {
        if let Ok(parent) = unsafe { windows::Win32::UI::WindowsAndMessaging::GetParent(hwnd) } {
            let _ = unsafe {
                windows::Win32::UI::WindowsAndMessaging::PostMessageW(
                    Some(parent),
                    WM_AEGIS_FIND_CLOSE,
                    WPARAM(0),
                    LPARAM(0),
                )
            };
        }
        return LRESULT(0);
    }
    if msg == WM_CHAR && (wparam.0 == 0x0D || wparam.0 == 0x1B) {
        return LRESULT(0);
    }
    if let Some(orig) = unsafe { ORIG_FIND_PROC } {
        unsafe { CallWindowProcW(Some(orig), hwnd, msg, wparam, lparam) }
    } else {
        unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
    }
}

unsafe extern "system" fn edit_subclass_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_KEYDOWN && wparam.0 == 0x0D {
        // Enter in address bar -> notify parent via WM_AEGIS_ADDRESS_SUBMIT
        // SAFETY: Getting parent HWND and posting submit notification.
        if let Ok(parent) = unsafe { windows::Win32::UI::WindowsAndMessaging::GetParent(hwnd) } {
            let _ = unsafe {
                windows::Win32::UI::WindowsAndMessaging::PostMessageW(
                    Some(parent),
                    WM_AEGIS_ADDRESS_SUBMIT,
                    WPARAM(0),
                    LPARAM(0),
                )
            };
        }
        return LRESULT(0);
    }
    if msg == WM_CHAR && wparam.0 == 0x0D {
        return LRESULT(0); // Suppress Windows default beep on single-line EDIT Enter
    }
    if msg == WM_KEYDOWN && wparam.0 == 0x41 && unsafe { GetKeyState(VK_CONTROL.0 as i32) } < 0 {
        // Ctrl+A select all
        let _ = unsafe {
            windows::Win32::UI::WindowsAndMessaging::SendMessageW(
                hwnd,
                0x00B1, // EM_SETSEL
                Some(WPARAM(0)),
                Some(LPARAM(-1)),
            )
        };
        return LRESULT(0);
    }
    // SAFETY: Forwarding all other messages to original EDIT window proc.
    if let Some(orig) = unsafe { ORIG_EDIT_PROC } {
        unsafe { CallWindowProcW(Some(orig), hwnd, msg, wparam, lparam) }
    } else {
        unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
    }
}

unsafe extern "system" fn main_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: Reading pointer stored in GWLP_USERDATA.
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const RefCell<BrowserShell>;
    if ptr.is_null() {
        // SAFETY: Default proc before `BrowserShell` attaches.
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }
    // SAFETY: Pointer stays valid until `WM_DESTROY` / `BrowserShell` drop.
    let cell = unsafe { &*ptr };

    match msg {
        WM_SIZE => {
            let w = (lparam.0 & 0xFFFF) as i32;
            let h = ((lparam.0 >> 16) & 0xFFFF) as i32;
            if wparam.0 as u32 == SIZE_MINIMIZED {
                if let Ok(app) = cell.try_borrow() {
                    app.trim_all_working_sets();
                }
                return LRESULT(0);
            }
            if let Ok(mut app) = cell.try_borrow_mut() {
                app.width = w.max(1);
                app.height = h.max(1);
                app.rt.resize(w.max(1) as u32, h.max(1) as u32);
                app.relayout();
            }
            LRESULT(0)
        }
        WM_DPICHANGED => {
            let new_dpi = ((wparam.0 & 0xFFFF) as u32).max(96);
            if let Ok(mut app) = cell.try_borrow_mut() {
                app.dpi = new_dpi;
                let new_font = create_edit_font(new_dpi);
                // SAFETY: Switching native EDIT font to newly DPI-scaled HFONT before deleting old font.
                unsafe {
                    let _ = windows::Win32::UI::WindowsAndMessaging::SendMessageW(
                        app.addr_edit,
                        0x0030, // WM_SETFONT
                        Some(WPARAM(new_font.0 as usize)),
                        Some(LPARAM(1)),
                    );
                    let _ = windows::Win32::UI::WindowsAndMessaging::SendMessageW(
                        app.find_edit,
                        0x0030, // WM_SETFONT
                        Some(WPARAM(new_font.0 as usize)),
                        Some(LPARAM(1)),
                    );
                    let _ = DeleteObject(app.edit_font.into());
                }
                app.edit_font = new_font;
                if let Ok(new_d2d) = D2dResources::new_for_dpi(new_dpi) {
                    let rc_d2d = Rc::new(new_d2d);
                    app.popup.set_d2d(Rc::clone(&rc_d2d), new_dpi);
                    app.d2d = rc_d2d;
                    app.rt.invalidate_target();
                }
                // Apply Windows-suggested monitor-scaled window rectangle when provided in lparam.
                if lparam.0 != 0 {
                    // SAFETY: Windows guarantees `lparam` points to a valid `RECT` during `WM_DPICHANGED`.
                    let suggested = unsafe { &*(lparam.0 as *const RECT) };
                    let w = (suggested.right - suggested.left).max(320);
                    let h = (suggested.bottom - suggested.top).max(240);
                    // SAFETY: Resizing window to Windows-suggested DPI rectangle.
                    let _ = unsafe {
                        windows::Win32::UI::WindowsAndMessaging::SetWindowPos(
                            hwnd,
                            None,
                            suggested.left,
                            suggested.top,
                            w,
                            h,
                            windows::Win32::UI::WindowsAndMessaging::SWP_NOZORDER
                                | windows::Win32::UI::WindowsAndMessaging::SWP_NOACTIVATE,
                        )
                    };
                }
                app.relayout();
            }
            LRESULT(0)
        }
        WM_PAINT => {
            if let Ok(mut app) = cell.try_borrow_mut() {
                app.paint();
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let x = (lparam.0 & 0xFFFF) as i16 as f32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
            if let Ok(mut app) = cell.try_borrow_mut() {
                app.handle_mouse_click(x, y);
            }
            LRESULT(0)
        }
        WM_KEYDOWN => {
            let vk = wparam.0 as u32;
            if let Ok(mut app) = cell.try_borrow_mut()
                && app.handle_shortcut(vk)
            {
                return LRESULT(0);
            }
            // SAFETY: Unhandled key falls through to default proc.
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_TIMER => {
            if wparam.0 == TIMER_MAINTENANCE_ID
                && let Ok(mut app) = cell.try_borrow_mut()
            {
                app.maintenance_tick();
            }
            LRESULT(0)
        }
        WM_DROPFILES => {
            let hdrop = HDROP(wparam.0 as *mut _);
            // SAFETY: Querying required buffer length for first dropped file path.
            let needed = unsafe { DragQueryFileW(hdrop, 0, None) } as usize;
            let path = if needed > 0 {
                let mut buf = vec![0u16; needed + 1];
                // SAFETY: Copying full dropped path into appropriately sized buffer.
                let len = unsafe { DragQueryFileW(hdrop, 0, Some(&mut buf)) } as usize;
                String::from_utf16_lossy(&buf[..len])
            } else {
                String::new()
            };
            // SAFETY: Finishing drag-drop shell allocation.
            unsafe { DragFinish(hdrop) };
            if !path.is_empty()
                && let Ok(mut app) = cell.try_borrow_mut()
            {
                if is_subtitle_file(&path)
                    && let Some(mpv) = &app.mpv_player
                {
                    let _ = mpv.add_external_subtitle(&PathBuf::from(&path));
                } else if has_video_extension(&path) {
                    app.open_or_switch_video_tab(None, path, true);
                } else {
                    let normalized = path.replace('\\', "/");
                    app.open_new_web_tab(format!("file:///{normalized}"));
                }
            }
            LRESULT(0)
        }
        WM_CTLCOLOREDIT => {
            let hdc = HDC(wparam.0 as *mut _);
            if let Ok(app) = cell.try_borrow() {
                // SAFETY: Coloring native EDIT address bar to match dark theme.
                unsafe {
                    SetTextColor(hdc, theme::EDIT_TEXT_COLORREF);
                    SetBkColor(hdc, theme::EDIT_BG_COLORREF);
                }
                return LRESULT(app.edit_bg_brush.0 as isize);
            }
            // SAFETY: Fallback.
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_COMMAND => {
            let id = wparam.0 & 0xFFFF;
            let code = ((wparam.0 >> 16) & 0xFFFF) as u16;
            if id == ID_ADDR_EDIT
                && code == EN_SETFOCUS_CODE
                && let Ok(app) = cell.try_borrow()
            {
                // Keep popup closed when user edits address bar
                app.popup.hide();
            }
            LRESULT(0)
        }
        x if x == WM_AEGIS_ADDRESS_SUBMIT => {
            if let Ok(mut app) = cell.try_borrow_mut() {
                app.handle_address_submit();
            }
            LRESULT(0)
        }
        x if x == WM_AEGIS_FIND_SUBMIT => {
            if let Ok(mut app) = cell.try_borrow_mut() {
                app.handle_find_submit(wparam.0 != 0);
            }
            LRESULT(0)
        }
        x if x == WM_AEGIS_FIND_CLOSE => {
            if let Ok(mut app) = cell.try_borrow_mut() {
                app.toggle_find_bar(false);
            }
            LRESULT(0)
        }
        x if x == WM_AEGIS_ENGINE_EVENT => {
            if let Ok(mut app) = cell.try_borrow_mut() {
                app.drain_engine_events();
            }
            LRESULT(0)
        }
        x if x == WM_AEGIS_PIP_CLOSED => {
            if let Ok(mut app) = cell.try_borrow_mut()
                && app.pip_active
            {
                app.toggle_pip();
            }
            LRESULT(0)
        }
        x if x == popups::WM_AEGIS_POPUP_ACTION => {
            if let Ok(mut app) = cell.try_borrow_mut()
                && let Some(cmd) = app.popup.take_pending_command()
            {
                app.process_popup_command(cmd);
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            // SAFETY: Posting WM_QUIT cleanly via DestroyWindow.
            let _ = unsafe { DestroyWindow(hwnd) };
            LRESULT(0)
        }
        WM_DESTROY => {
            // SAFETY: Posting quit message when main window destroys.
            unsafe {
                let _ = KillTimer(Some(hwnd), TIMER_MAINTENANCE_ID);
                PostQuitMessage(0);
            }
            LRESULT(0)
        }
        // SAFETY: Default window procedure.
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

pub(crate) fn open_file_dialog(owner: HWND, filter_double_nul: &str) -> Option<String> {
    let filter_u16: Vec<u16> = filter_double_nul.encode_utf16().collect();
    let mut file_buf = vec![0u16; 1024];
    let mut ofn = OPENFILENAMEW {
        lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: owner,
        lpstrFilter: PCWSTR::from_raw(filter_u16.as_ptr()),
        lpstrFile: windows::core::PWSTR::from_raw(file_buf.as_mut_ptr()),
        nMaxFile: file_buf.len() as u32,
        Flags: OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST,
        ..Default::default()
    };
    // SAFETY: Valid `OPENFILENAMEW` pointing to live buffers.
    let ok = unsafe { GetOpenFileNameW(&raw mut ofn).as_bool() };
    if !ok {
        return None;
    }
    let end = file_buf
        .iter()
        .position(|&c| c == 0)
        .unwrap_or(file_buf.len());
    Some(String::from_utf16_lossy(&file_buf[..end]))
}

pub fn run_browser(opts: LaunchOptions) -> Result<Option<BenchmarkReport>, String> {
    let t_start = Instant::now();
    enable_dpi_awareness();

    // SAFETY: Initializing single-threaded COM apartment on UI thread.
    let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };

    let config_path = AppConfig::default_config_path();
    let config = AppConfig::load_or_default(&config_path);
    let ephemeral = opts.ephemeral || config.ephemeral_default;
    let state_path = PersistedState::default_path();
    let persisted_state = if ephemeral {
        PersistedState::default()
    } else {
        PersistedState::load_or_default(&state_path)
    };
    let profile_dir = if ephemeral {
        ProfileDir::ephemeral().map_err(|e| e.to_string())?
    } else {
        ProfileDir::persistent(opts.profile_dir.clone()).map_err(|e| e.to_string())?
    };

    let job_guard = Arc::new(JobGuard::new().map_err(|e| e.to_string())?);
    let shield_cfg = ShieldConfig {
        adblock_enabled: config.adblock_enabled,
        block_telemetry: config.block_telemetry,
        doh_enabled: config.doh_enabled,
        https_only: config.https_only,
        strip_tracking_params: config.strip_tracking_params,
    };
    let shield_runtime = ShieldRuntime::start(
        shield_cfg,
        &doh_endpoint_from_provider(&config.doh_provider),
    )
    .map_err(|e| e.to_string())?;

    // Load optional local EasyList / custom `.txt` filter lists if present (zero network traffic).
    if let Some(cfg_dir) = config_path.parent() {
        let filters_dir = cfg_dir.join("filters");
        if filters_dir.is_dir() {
            match shield_runtime
                .state
                .adblock
                .load_local_directory(&filters_dir)
            {
                Ok(n) => tracing::info!("Loaded {n} adblock rules from {}", filters_dir.display()),
                Err(e) => tracing::warn!("Failed loading local adblock filters: {e}"),
            }
        }
    }

    let mut initial_policy = PrivacyPolicy {
        anti_fingerprint_enabled: config.anti_fingerprint_enabled,
        strict_webrtc_guard: config.strict_webrtc_guard,
        ..Default::default()
    };
    // Restore persisted per-site adblock whitelist (skipped in --ephemeral mode).
    for host in &persisted_state.whitelisted_domains {
        shield_runtime
            .state
            .adblock
            .set_domain_whitelisted(host, true);
        initial_policy
            .overrides
            .entry(host.to_ascii_lowercase())
            .or_default()
            .adblock_disabled = true;
    }
    let privacy_policy = Arc::new(RwLock::new(initial_policy));
    let session_seed = SessionSeed::random();

    let (engine_tx, engine_rx) = mpsc::channel();
    let wv2_data_dir = profile_dir.path().join("webview2");
    let mut engine = WebView2Engine::new(
        wv2_data_dir,
        shield_runtime.port(),
        Arc::clone(&shield_runtime.state),
        Arc::clone(&privacy_policy),
        session_seed,
        Some(Arc::clone(&job_guard)),
        engine_tx,
    );

    // Register & create main Win32 window
    // SAFETY: Getting module handle for window registration.
    let hinstance = unsafe { GetModuleHandleW(None) }.map_err(|e| e.to_string())?;
    let class_name = w!("AegisLiteMainWindow");
    let bg_brush = unsafe { CreateSolidBrush(COLORREF(0x0016_0F0D)) };
    let wc = WNDCLASSW {
        lpfnWndProc: Some(main_wnd_proc),
        hInstance: hinstance.into(),
        lpszClassName: class_name,
        hbrBackground: bg_brush,
        ..Default::default()
    };
    // SAFETY: Registering main window class; free brush if already registered.
    let class_atom = unsafe { RegisterClassW(&wc) };
    if class_atom == 0 {
        // SAFETY: Avoid leaking GDI HBRUSH when class was already registered.
        let _ = unsafe { DeleteObject(bg_brush.into()) };
    }

    let title = if ephemeral {
        w!("AegisLite [Éphémère]")
    } else {
        w!("AegisLite")
    };
    // SAFETY: Creating top-level overlapped browser window.
    let hwnd = unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            class_name,
            title,
            WS_OVERLAPPEDWINDOW,
            120,
            80,
            1240,
            780,
            None,
            None,
            Some(HINSTANCE::from(hinstance)),
            None,
        )
    }
    .map_err(|e| e.to_string())?;

    // Wake UI thread immediately on any WebView2 engine event (0ms latency, 0% idle CPU).
    let raw_hwnd = hwnd.0 as isize;
    engine.set_event_notifier(Arc::new(move || {
        // SAFETY: `PostMessageW` is thread-safe and harmless if `hwnd` has already closed.
        let _ = unsafe {
            windows::Win32::UI::WindowsAndMessaging::PostMessageW(
                Some(HWND(raw_hwnd as *mut _)),
                WM_AEGIS_ENGINE_EVENT,
                WPARAM(0),
                LPARAM(0),
            )
        };
    }));

    enable_dark_titlebar(hwnd);
    // SAFETY: Enable file drag-and-drop onto the browser window.
    unsafe { DragAcceptFiles(hwnd, true) };

    let dpi = get_dpi_for_window(hwnd);
    let mut rc = RECT::default();
    // SAFETY: Reading initial client area size.
    let _ = unsafe { GetClientRect(hwnd, &raw mut rc) };

    // Create native Win32 borderless EDIT box for the address bar
    // SAFETY: Creating child EDIT control with ID `ID_ADDR_EDIT`.
    let addr_edit = unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("EDIT"),
            w!("aegis://home"),
            WS_CHILD | WS_VISIBLE | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(0x0080), // ES_AUTOHSCROLL
            220,
            42,
            600,
            24,
            Some(hwnd),
            Some(HMENU(ID_ADDR_EDIT as *mut _)),
            Some(HINSTANCE::from(hinstance)),
            None,
        )
    }
    .map_err(|e| e.to_string())?;

    // Subclass EDIT to intercept Enter cleanly without beep
    // SAFETY: Replacing WNDPROC of owned child EDIT control.
    let prev_proc = unsafe {
        SetWindowLongPtrW(
            addr_edit,
            GWLP_WNDPROC,
            edit_subclass_proc as *const () as isize,
        )
    };
    // SAFETY: Storing original EDIT WNDPROC once on UI thread.
    unsafe {
        ORIG_EDIT_PROC = std::mem::transmute::<isize, WNDPROC>(prev_proc);
    }

    // Create hidden native EDIT control for Ctrl+F Find-in-page bar
    // SAFETY: Creating child EDIT control with ID `ID_FIND_EDIT`.
    let find_edit = unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("EDIT"),
            w!(""),
            WS_CHILD | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(0x0080), // ES_AUTOHSCROLL
            120,
            82,
            260,
            22,
            Some(hwnd),
            Some(HMENU(ID_FIND_EDIT as *mut _)),
            Some(HINSTANCE::from(hinstance)),
            None,
        )
    }
    .map_err(|e| e.to_string())?;
    let prev_find_proc = unsafe {
        SetWindowLongPtrW(
            find_edit,
            GWLP_WNDPROC,
            find_edit_subclass_proc as *const () as isize,
        )
    };
    unsafe {
        ORIG_FIND_PROC = std::mem::transmute::<isize, WNDPROC>(prev_find_proc);
    }

    let edit_font = create_edit_font(dpi);
    // SAFETY: Setting font on EDIT controls.
    unsafe {
        let _ = windows::Win32::UI::WindowsAndMessaging::SendMessageW(
            addr_edit,
            0x0030, // WM_SETFONT
            Some(WPARAM(edit_font.0 as usize)),
            Some(LPARAM(1)),
        );
        let _ = windows::Win32::UI::WindowsAndMessaging::SendMessageW(
            find_edit,
            0x0030, // WM_SETFONT
            Some(WPARAM(edit_font.0 as usize)),
            Some(LPARAM(1)),
        );
    }
    let edit_bg_brush = unsafe { CreateSolidBrush(theme::EDIT_BG_COLORREF) };

    let d2d = Rc::new(D2dResources::new_for_dpi(dpi).map_err(|e| e.to_string())?);
    let rt = WindowRenderTarget::new(hwnd);
    let popup = PopupWindow::create(hwnd, Rc::clone(&d2d), dpi).map_err(|e| e.to_string())?;
    let video_surface = VideoSurface::create(hwnd).map_err(|e| e.to_string())?;
    video_surface.set_visible(false);

    let mut tabs = TabManager::new();
    tabs.open_internal(InternalPage::Home, true);
    let chrome_layout = compute_layout(rc.right.max(1), dpi, &tabs.summaries(), 0, false);
    let initial_mem = collect_browser_memory(Some(&job_guard), &[]);

    let shell = Box::new(RefCell::new(BrowserShell {
        hwnd,
        addr_edit,
        find_edit,
        find_active: false,
        tab_scroll_offset: 0,
        edit_bg_brush,
        edit_font,
        dpi,
        width: rc.right.max(1),
        height: rc.bottom.max(1),
        config,
        config_path,
        state_path,
        persisted_state,
        recent_downloads: Vec::new(),
        profile_dir,
        job_guard,
        shield_runtime,
        privacy_policy,
        engine,
        engine_rx,
        tabs,
        web_tabs: HashMap::new(),
        video_surface,
        mpv_player: None,
        active_video_tab_id: None,
        pip_window: None,
        pip_active: false,
        show_video_diag: true,
        sub_delay_secs: 0.0,
        last_video_hud_tick: Instant::now(),
        d2d,
        rt,
        popup,
        chrome_layout,
        internal_hits: Vec::new(),
        video_hud_boxes: Vec::new(),
        last_mem_report: initial_mem,
        last_displayed_ram_mb: 0,
        last_addr_synced: String::new(),
        fullscreen: false,
        pending_scroll_restore: HashMap::new(),
    }));

    let shell_ptr = (&raw const *shell) as isize;
    // SAFETY: Storing stable pointer to boxed `RefCell<BrowserShell>` in main HWND user data.
    unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, shell_ptr) };

    {
        let mut s = shell.borrow_mut();
        s.relayout();
        if let Some(video) = opts.initial_video.clone() {
            let is_local = PathBuf::from(&video).is_absolute();
            let tid = s.tabs.active_id();
            s.open_or_switch_video_tab(tid, video, is_local);
        } else if let Some(url) = opts.initial_url.clone()
            && let Some(tid) = s.tabs.active_id()
        {
            match parse_address_input(&url, &s.config.search_engine, s.config.https_only) {
                Some(AddressAction::Navigate(resolved)) => s.navigate_tab(tid, resolved),
                Some(AddressAction::OpenVideo(src)) => {
                    let is_local = PathBuf::from(&src).is_absolute();
                    s.open_or_switch_video_tab(Some(tid), src, is_local);
                }
                Some(AddressAction::OpenInternal(page)) => {
                    if let Some(tab) = s.tabs.get_mut(tid) {
                        tab.kind = TabKind::Internal(page);
                    }
                    s.relayout();
                }
                _ => s.navigate_tab(tid, url),
            }
        } else if !ephemeral
            && s.config.restore_session
            && opts.benchmark.is_none()
            && !s.persisted_state.last_session_urls.is_empty()
        {
            let urls = s.persisted_state.last_session_urls.clone();
            for u in urls {
                let id = s.tabs.open_web(u, false);
                let _ = s.tabs.hibernate(id, 0);
            }
            s.relayout();
        }
    }

    // SAFETY: Displaying main window and scheduling periodic maintenance timer (2s).
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOWNORMAL);
        let _ = windows::Win32::Graphics::Gdi::UpdateWindow(hwnd);
        let _ = SetTimer(Some(hwnd), TIMER_MAINTENANCE_ID, 2000, None);
    }
    trim_current_working_set();

    let startup_ms = t_start.elapsed().as_millis() as u64;

    let report = if let Some(bench) = opts.benchmark {
        Some(run_benchmark_loop(&shell, bench, startup_ms, t_start))
    } else {
        // Normal interactive Win32 event loop (blocks cleanly with GetMessageW -> ~0% CPU at rest)
        let mut msg = MSG::default();
        // SAFETY: Standard Win32 UI message loop.
        while unsafe { GetMessageW(&raw mut msg, None, 0, 0) }.as_bool() {
            // Intercept global browser shortcuts even when focus is inside child controls
            if msg.message == WM_KEYDOWN {
                let mut handled = false;
                if let Ok(mut app) = shell.try_borrow_mut() {
                    let vk = msg.wParam.0 as u32;
                    // SAFETY: Only intercept Ctrl/Alt shortcuts or F5/F11/Space globally when not typing in EDIT
                    let ctrl = unsafe { GetKeyState(VK_CONTROL.0 as i32) } < 0;
                    let alt = unsafe { GetKeyState(0x12) } < 0;
                    let focus = unsafe { windows::Win32::UI::Input::KeyboardAndMouse::GetFocus() };
                    let typing_in_edit = focus == addr_edit || focus == find_edit;
                    if ctrl
                        || alt
                        || vk == 0x74
                        || vk == 0x7A
                        || vk == 0x1B
                        || (vk == 0x20 && !typing_in_edit)
                    {
                        handled = app.handle_shortcut(vk);
                    }
                }
                if handled {
                    continue;
                }
            }
            // SAFETY: Standard message dispatch.
            unsafe {
                let _ = TranslateMessage(&raw const msg);
                DispatchMessageW(&raw const msg);
            }
        }
        None
    };

    // Deterministic clean teardown before uninitializing COM
    // SAFETY: Clearing GWLP_USERDATA prior to dropping `BrowserShell`.
    unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) };
    {
        let mut s = shell.borrow_mut();
        // Persist open web tab URLs if restore_session is enabled (strictly skipped in --ephemeral).
        if !s.profile_dir.is_ephemeral() && s.config.restore_session {
            s.persisted_state.last_session_urls = s
                .tabs
                .summaries()
                .into_iter()
                .filter(|t| !t.is_internal && !t.is_native_video)
                .map(|t| t.url)
                .collect();
            s.save_persisted_state();
        }
        s.stop_video_playback();
        s.pip_window = None;
        for (_, mut wtab) in s.web_tabs.drain() {
            let _ = wtab.destroy();
        }
        // SAFETY: Freeing GDI brush & font created during window setup after HWND teardown.
        unsafe {
            let _ = DeleteObject(s.edit_bg_brush.into());
            let _ = DeleteObject(s.edit_font.into());
        }
    }
    drop(shell);
    // SAFETY: Uninitialize COM cleanly at exit.
    unsafe { CoUninitialize() };
    let _ = bg_brush;
    let _ = IsZoomed;
    let _ = SW_SHOWMAXIMIZED;
    let _ = GWL_STYLE;

    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn custom_doh_provider_maps_to_ip_pinned_endpoint_or_falls_back_cleanly() {
        let ep = doh_endpoint_from_provider(&DohProvider::Custom(
            "94.140.14.14@dns.adguard-dns.com".to_string(),
        ));
        assert_eq!(
            ep,
            DohEndpoint::Custom {
                ips: vec![std::net::IpAddr::V4(std::net::Ipv4Addr::new(
                    94, 140, 14, 14
                ))],
                tls_dns_name: "dns.adguard-dns.com".to_string(),
            }
        );

        // Invalid custom endpoint without bootstrap IP must fall back to Quad9 (not pair 9.9.9.9 with foreign SNI)
        let fallback = doh_endpoint_from_provider(&DohProvider::Custom(
            "https://unknown.example/dns-query".to_string(),
        ));
        assert_eq!(fallback, DohEndpoint::Quad9);
    }

    #[test]
    fn detects_dropped_subtitle_files() {
        assert!(is_subtitle_file("C:\\subs\\movie.SRT"));
        assert!(is_subtitle_file("track.ass"));
        assert!(is_subtitle_file("captions.vtt"));
        assert!(!is_subtitle_file("movie.mp4"));
        assert!(!is_subtitle_file("index.html"));
    }
}
