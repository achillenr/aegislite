use crate::d2d::{
    AlignH, D2dResources, WindowRenderTarget, draw_text, fill_rect, fill_round_rect, rect_f,
    stroke_round_rect,
};
use crate::theme;
use browser_core::{AppConfig, DohProvider, TabId, TabSummary};
use media_mpv::{TrackKind, VideoTelemetry};
use net_shield::ShieldStatsSnapshot;
use std::cell::RefCell;
use std::rc::Rc;
use win_sys::BrowserMemoryReport;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;
use windows::Win32::Graphics::Direct2D::{ID2D1HwndRenderTarget, ID2D1SolidColorBrush};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, ClientToScreen, EndPaint, InvalidateRect, PAINTSTRUCT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GWLP_USERDATA, GetWindowLongPtrW, HWND_TOP,
    PostMessageW, RegisterClassW, SW_HIDE, SW_SHOW, SWP_NOACTIVATE, SetWindowLongPtrW,
    SetWindowPos, ShowWindow, WA_INACTIVE, WM_ACTIVATE, WM_APP, WM_LBUTTONDOWN, WM_PAINT, WM_SIZE,
    WNDCLASSW, WS_BORDER, WS_EX_TOOLWINDOW, WS_POPUP,
};
use windows::core::w;

pub const WM_AEGIS_POPUP_ACTION: u32 = WM_APP + 42;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PopupKind {
    Shield,
    RamMonitor,
    VideoTracks,
}

#[derive(Debug, Clone)]
pub enum PopupCommand {
    ToggleAdblock,
    ToggleDoh,
    CycleDohProvider,
    ToggleHttpsOnly,
    ToggleFingerprint,
    ToggleTelemetry,
    ToggleSiteWhitelist(String),
    HibernateAllInactive,
    TrimRam,
    HibernateSpecific(TabId),
    SelectAudioTrack(i64),
    SelectSubTrack(Option<i64>),
    LoadExternalSub,
    SetSpeed(f64),
    AdjustSubDelay(f64),
}

#[derive(Clone)]
pub struct PopupSnapshot {
    pub kind: PopupKind,
    pub cfg: AppConfig,
    pub stats: ShieldStatsSnapshot,
    pub active_host: String,
    pub site_whitelisted: bool,
    pub mem_report: Option<BrowserMemoryReport>,
    pub tabs: Vec<TabSummary>,
    pub video_tel: VideoTelemetry,
}

struct PopupHit {
    rect: D2D_RECT_F,
    cmd: PopupCommand,
}

struct PopupInner {
    owner: HWND,
    dpi: u32,
    rt: WindowRenderTarget,
    d2d: Rc<D2dResources>,
    snapshot: Option<PopupSnapshot>,
    hits: Vec<PopupHit>,
    last_cmd: Option<PopupCommand>,
}

pub struct PopupWindow {
    hwnd: HWND,
    inner: Box<RefCell<PopupInner>>,
}

impl PopupWindow {
    pub fn create(owner: HWND, d2d: Rc<D2dResources>, dpi: u32) -> windows_core::Result<Self> {
        // SAFETY: Fetching current module HINSTANCE.
        let hinstance = unsafe { GetModuleHandleW(None)? };
        let class_name = w!("AegisPopupPanel");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(popup_wnd_proc),
            hInstance: hinstance.into(),
            lpszClassName: class_name,
            ..Default::default()
        };
        // SAFETY: Idempotent class registration.
        let _ = unsafe { RegisterClassW(&wc) };

        // SAFETY: Creating owned `WS_POPUP | WS_BORDER` floating panel.
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_TOOLWINDOW,
                class_name,
                w!(""),
                WS_POPUP | WS_BORDER,
                100,
                100,
                340,
                360,
                Some(owner),
                None,
                Some(hinstance.into()),
                None,
            )?
        };

        let inner = Box::new(RefCell::new(PopupInner {
            owner,
            dpi,
            rt: WindowRenderTarget::new(hwnd),
            d2d,
            snapshot: None,
            hits: Vec::new(),
            last_cmd: None,
        }));
        let ptr = (&raw const *inner) as isize;
        // SAFETY: Storing stable pointer to boxed `RefCell<PopupInner>` in HWND user data.
        unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, ptr) };

        Ok(Self { hwnd, inner })
    }

    pub fn is_visible(&self) -> bool {
        self.inner.borrow().snapshot.is_some()
    }

    pub fn current_kind(&self) -> Option<PopupKind> {
        self.inner.borrow().snapshot.as_ref().map(|s| s.kind)
    }

    pub fn take_pending_command(&self) -> Option<PopupCommand> {
        self.inner.borrow_mut().last_cmd.take()
    }

    pub fn show_at(
        &self,
        anchor_client_x: i32,
        anchor_client_y: i32,
        dpi: u32,
        snap: PopupSnapshot,
    ) {
        let s = dpi as f32 / 96.0;
        let (w, h) = match snap.kind {
            PopupKind::Shield => ((340.0 * s) as i32, (390.0 * s) as i32),
            PopupKind::RamMonitor => ((380.0 * s) as i32, (400.0 * s) as i32),
            PopupKind::VideoTracks => ((360.0 * s) as i32, (370.0 * s) as i32),
        };
        let owner = self.inner.borrow().owner;
        let mut pt = POINT {
            x: anchor_client_x,
            y: anchor_client_y,
        };
        // SAFETY: Converting client coordinates on owner window to screen coordinates.
        let _ = unsafe { ClientToScreen(owner, &raw mut pt) };

        {
            let mut inner = self.inner.borrow_mut();
            inner.dpi = dpi;
            inner.snapshot = Some(snap);
        }

        // SAFETY: Positioning and displaying owned popup above WebView2/libmpv.
        unsafe {
            let _ = SetWindowPos(
                hwnd_from(self.hwnd),
                Some(HWND_TOP),
                pt.x,
                pt.y,
                w,
                h,
                SWP_NOACTIVATE,
            );
            let _ = ShowWindow(self.hwnd, SW_SHOW);
            let _ = InvalidateRect(Some(self.hwnd), None, false);
        }
    }

    pub fn update_snapshot(&self, snap: PopupSnapshot) {
        self.inner.borrow_mut().snapshot = Some(snap);
        // SAFETY: Request repaint of visible popup.
        let _ = unsafe { InvalidateRect(Some(self.hwnd), None, false) };
    }

    pub fn set_d2d(&self, d2d: Rc<D2dResources>, dpi: u32) {
        let mut inner = self.inner.borrow_mut();
        inner.d2d = d2d;
        inner.dpi = dpi;
        inner.rt.invalidate_target();
    }

    pub fn hide(&self) {
        self.inner.borrow_mut().snapshot = None;
        // SAFETY: Hiding popup panel.
        let _ = unsafe { ShowWindow(self.hwnd, SW_HIDE) };
    }
}

fn hwnd_from(h: HWND) -> HWND {
    h
}

impl Drop for PopupWindow {
    fn drop(&mut self) {
        // SAFETY: Clearing GWLP_USERDATA before destroying HWND.
        unsafe {
            SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0);
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

unsafe extern "system" fn popup_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: Retrieving pointer stored in GWLP_USERDATA.
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const RefCell<PopupInner>;
    if ptr.is_null() {
        // SAFETY: Default window procedure before initialization or after teardown.
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }
    // SAFETY: `ptr` remains valid while `PopupWindow` owns `hwnd`.
    let cell = unsafe { &*ptr };

    match msg {
        WM_SIZE => {
            let w = (lparam.0 & 0xFFFF) as u32;
            let h = ((lparam.0 >> 16) & 0xFFFF) as u32;
            if let Ok(mut inner) = cell.try_borrow_mut() {
                inner.rt.resize(w, h);
            }
            LRESULT(0)
        }
        WM_ACTIVATE => {
            if (wparam.0 & 0xFFFF) as u32 == WA_INACTIVE {
                if let Ok(mut inner) = cell.try_borrow_mut() {
                    inner.snapshot = None;
                }
                // SAFETY: Hide popup when focus moves away.
                let _ = unsafe { ShowWindow(hwnd, SW_HIDE) };
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let x = (lparam.0 & 0xFFFF) as i16 as f32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
            let owner = if let Ok(mut inner) = cell.try_borrow_mut() {
                let found = inner
                    .hits
                    .iter()
                    .find(|h| {
                        x >= h.rect.left
                            && x <= h.rect.right
                            && y >= h.rect.top
                            && y <= h.rect.bottom
                    })
                    .map(|h| h.cmd.clone());
                if let Some(cmd) = found {
                    inner.last_cmd = Some(cmd);
                    Some(inner.owner)
                } else {
                    None
                }
            } else {
                None
            };
            if let Some(ow) = owner {
                // SAFETY: Posting non-blocking action notification to main browser window.
                let _ =
                    unsafe { PostMessageW(Some(ow), WM_AEGIS_POPUP_ACTION, WPARAM(0), LPARAM(0)) };
            }
            LRESULT(0)
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            // SAFETY: Standard BeginPaint/EndPaint Win32 paint bracket.
            unsafe { BeginPaint(hwnd, &raw mut ps) };
            if let Ok(mut inner) = cell.try_borrow_mut() {
                let mut rc = windows::Win32::Foundation::RECT::default();
                // SAFETY: Reading popup client rect.
                let _ = unsafe {
                    windows::Win32::UI::WindowsAndMessaging::GetClientRect(hwnd, &raw mut rc)
                };
                let w = rc.right as f32;
                let h = rc.bottom as f32;
                let dpi = inner.dpi;
                let snap_opt = inner.snapshot.clone();
                let d2d = Rc::clone(&inner.d2d);

                if let Ok((rt, brush)) = inner.rt.ensure(&d2d) {
                    // SAFETY: Beginning Direct2D render frame.
                    unsafe { rt.BeginDraw() };
                    fill_rect(rt, brush, rect_f(0.0, 0.0, w, h), theme::BG_SURFACE);
                    let mut hits = Vec::new();
                    if let Some(snap) = snap_opt {
                        paint_popup_contents(rt, brush, &d2d, w, h, dpi, &snap, &mut hits);
                    }
                    // SAFETY: Ending Direct2D render frame.
                    let end_res = unsafe { rt.EndDraw(None, None) };
                    inner.hits = hits;
                    if end_res.is_err() {
                        inner.rt.invalidate_target();
                    }
                }
            }
            // SAFETY: Always close Win32 BeginPaint bracket even if RefCell was re-entrantly borrowed.
            unsafe {
                let _ = EndPaint(hwnd, &raw const ps);
            }
            LRESULT(0)
        }
        // SAFETY: Default window procedure for unhandled messages.
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

#[allow(clippy::too_many_arguments)]
fn add_toggle_row(
    rt: &ID2D1HwndRenderTarget,
    brush: &ID2D1SolidColorBrush,
    res: &D2dResources,
    hits: &mut Vec<PopupHit>,
    x0: f32,
    y: &mut f32,
    w: f32,
    s: f32,
    label: &str,
    enabled: bool,
    cmd: PopupCommand,
) {
    let row_h = 32.0 * s;
    let rc = rect_f(x0, *y, x0 + w, *y + row_h);
    fill_round_rect(rt, brush, rc, 6.0, theme::BG_INPUT);
    draw_text(
        rt,
        brush,
        &res.font_regular,
        label,
        rect_f(rc.left + 10.0 * s, rc.top, rc.right - 56.0 * s, rc.bottom),
        theme::TEXT_PRIMARY,
        AlignH::Left,
        true,
    );
    let badge_rc = rect_f(
        rc.right - 50.0 * s,
        rc.top + 5.0 * s,
        rc.right - 8.0 * s,
        rc.bottom - 5.0 * s,
    );
    fill_round_rect(
        rt,
        brush,
        badge_rc,
        4.0,
        if enabled {
            theme::SHIELD_GREEN
        } else {
            theme::BG_SURFACE_HOVER
        },
    );
    draw_text(
        rt,
        brush,
        &res.font_small,
        if enabled { "ON" } else { "OFF" },
        badge_rc,
        if enabled {
            theme::BG_ROOT
        } else {
            theme::TEXT_MUTED
        },
        AlignH::Center,
        true,
    );
    hits.push(PopupHit { rect: rc, cmd });
    *y += row_h + 6.0 * s;
}

#[allow(clippy::too_many_arguments)]
fn paint_popup_contents(
    rt: &ID2D1HwndRenderTarget,
    brush: &ID2D1SolidColorBrush,
    res: &D2dResources,
    w: f32,
    _h: f32,
    dpi: u32,
    snap: &PopupSnapshot,
    hits: &mut Vec<PopupHit>,
) {
    let s = dpi as f32 / 96.0;
    let pad = 12.0 * s;
    let cw = w - pad * 2.0;
    let mut y = pad;

    match snap.kind {
        PopupKind::Shield => {
            draw_text(
                rt,
                brush,
                &res.font_bold,
                "Bouclier Vie Privée AegisLite",
                rect_f(pad, y, pad + cw, y + 24.0 * s),
                theme::SHIELD_GREEN,
                AlignH::Left,
                true,
            );
            y += 28.0 * s;

            let stats_txt = format!(
                "Pubs/Trackers: {}  •  Télémétrie: {}  •  HTTPS↑: {}  •  DoH: {}",
                snap.stats.blocked_ads,
                snap.stats.blocked_telemetry,
                snap.stats.https_upgrades,
                snap.stats.doh_queries
            );
            draw_text(
                rt,
                brush,
                &res.font_small,
                &stats_txt,
                rect_f(pad, y, pad + cw, y + 22.0 * s),
                theme::ACCENT_CYAN,
                AlignH::Left,
                true,
            );
            y += 28.0 * s;

            add_toggle_row(
                rt,
                brush,
                res,
                hits,
                pad,
                &mut y,
                cw,
                s,
                "Bloqueur Adblock-Rust",
                snap.cfg.adblock_enabled,
                PopupCommand::ToggleAdblock,
            );
            add_toggle_row(
                rt,
                brush,
                res,
                hits,
                pad,
                &mut y,
                cw,
                s,
                "DNS-over-HTTPS (DoH)",
                snap.cfg.doh_enabled,
                PopupCommand::ToggleDoh,
            );

            // Cycle DoH provider row
            let doh_name = match snap.cfg.doh_provider {
                DohProvider::Quad9 => "Serveur DoH : Quad9 (9.9.9.9)  [Changer]",
                DohProvider::Cloudflare => "Serveur DoH : Cloudflare (1.1.1.1)  [Changer]",
                DohProvider::Mullvad => "Serveur DoH : Mullvad  [Changer]",
                DohProvider::Custom(_) => "Serveur DoH : Personnalisé  [Changer]",
            };
            let p_rc = rect_f(pad, y, pad + cw, y + 28.0 * s);
            fill_round_rect(rt, brush, p_rc, 6.0, theme::BG_SURFACE_HOVER);
            draw_text(
                rt,
                brush,
                &res.font_small,
                doh_name,
                p_rc,
                theme::ACCENT_CYAN,
                AlignH::Center,
                true,
            );
            hits.push(PopupHit {
                rect: p_rc,
                cmd: PopupCommand::CycleDohProvider,
            });
            y += 34.0 * s;

            add_toggle_row(
                rt,
                brush,
                res,
                hits,
                pad,
                &mut y,
                cw,
                s,
                "HTTPS-Only strict",
                snap.cfg.https_only,
                PopupCommand::ToggleHttpsOnly,
            );
            add_toggle_row(
                rt,
                brush,
                res,
                hits,
                pad,
                &mut y,
                cw,
                s,
                "Anti-Fingerprinting",
                snap.cfg.anti_fingerprint_enabled,
                PopupCommand::ToggleFingerprint,
            );
            add_toggle_row(
                rt,
                brush,
                res,
                hits,
                pad,
                &mut y,
                cw,
                s,
                "Blocage Télémétrie OS/Edge",
                snap.cfg.block_telemetry,
                PopupCommand::ToggleTelemetry,
            );

            if !snap.active_host.is_empty() {
                add_toggle_row(
                    rt,
                    brush,
                    res,
                    hits,
                    pad,
                    &mut y,
                    cw,
                    s,
                    &format!("Liste blanche : {}", snap.active_host),
                    snap.site_whitelisted,
                    PopupCommand::ToggleSiteWhitelist(snap.active_host.clone()),
                );
            }
        }
        PopupKind::RamMonitor => {
            draw_text(
                rt,
                brush,
                &res.font_bold,
                "Moniteur RAM & Hibernation",
                rect_f(pad, y, pad + cw, y + 24.0 * s),
                theme::ACCENT_CYAN,
                AlignH::Left,
                true,
            );
            y += 28.0 * s;

            if let Some(mem) = &snap.mem_report {
                let shell_mb = mem.self_mem.private_bytes as f64 / (1024.0 * 1024.0);
                let total_priv_mb = mem.total_private_mb();
                let total_ws_mb = mem.total_working_set_mb();
                let summary = format!(
                    "Shell UI: {shell_mb:.1} Mo  |  Total Privé: {total_priv_mb:.1} Mo\n\
                     Working Set: {total_ws_mb:.1} Mo  |  Processus enfants: {}  |  RAM PC: {}%",
                    mem.children.len(),
                    mem.system_memory_load_pct
                );
                draw_text(
                    rt,
                    brush,
                    &res.font_small,
                    &summary,
                    rect_f(pad, y, pad + cw, y + 38.0 * s),
                    theme::TEXT_PRIMARY,
                    AlignH::Left,
                    false,
                );
                y += 44.0 * s;
            }

            // Action buttons
            let half = (cw - 8.0 * s) * 0.5;
            let hib_btn = rect_f(pad, y, pad + half, y + 32.0 * s);
            fill_round_rect(rt, brush, hib_btn, 6.0, theme::ACCENT_CYAN);
            draw_text(
                rt,
                brush,
                &res.font_small,
                "Hiberner inactifs",
                hib_btn,
                theme::BG_ROOT,
                AlignH::Center,
                true,
            );
            hits.push(PopupHit {
                rect: hib_btn,
                cmd: PopupCommand::HibernateAllInactive,
            });

            let trim_btn = rect_f(pad + half + 8.0 * s, y, pad + cw, y + 32.0 * s);
            fill_round_rect(rt, brush, trim_btn, 6.0, theme::BG_INPUT);
            stroke_round_rect(rt, brush, trim_btn, 6.0, 1.0, theme::SHIELD_GREEN);
            draw_text(
                rt,
                brush,
                &res.font_small,
                "Optimiser RAM",
                trim_btn,
                theme::SHIELD_GREEN,
                AlignH::Center,
                true,
            );
            hits.push(PopupHit {
                rect: trim_btn,
                cmd: PopupCommand::TrimRam,
            });
            y += 42.0 * s;

            // Tabs list (click active non-focused tab to hibernate)
            for t in snap.tabs.iter().take(7) {
                let row = rect_f(pad, y, pad + cw, y + 28.0 * s);
                fill_round_rect(rt, brush, row, 5.0, theme::BG_INPUT);
                let state = if t.is_hibernated {
                    "Hiberné (<1 Mo)"
                } else if t.is_native_video {
                    "MPV natif"
                } else if t.is_internal {
                    "Interne"
                } else if t.is_active {
                    "Actif"
                } else {
                    "Veille [Hiberner]"
                };
                let line = format!("{} — {state}", t.title);
                draw_text(
                    rt,
                    brush,
                    &res.font_small,
                    &line,
                    rect_f(row.left + 8.0 * s, row.top, row.right - 8.0 * s, row.bottom),
                    if t.is_hibernated {
                        theme::TEXT_MUTED
                    } else {
                        theme::TEXT_PRIMARY
                    },
                    AlignH::Left,
                    true,
                );
                if !t.is_active && !t.is_hibernated && !t.is_native_video && !t.is_internal {
                    hits.push(PopupHit {
                        rect: row,
                        cmd: PopupCommand::HibernateSpecific(t.id),
                    });
                }
                y += 32.0 * s;
            }
        }
        PopupKind::VideoTracks => {
            draw_text(
                rt,
                brush,
                &res.font_bold,
                "Outils Vidéo • Pistes & Vitesse",
                rect_f(pad, y, pad + cw, y + 24.0 * s),
                theme::VIDEO_PURPLE,
                AlignH::Left,
                true,
            );
            y += 28.0 * s;

            // Speed buttons
            let speeds = [0.5, 1.0, 1.25, 1.5, 2.0];
            let sw = (cw - 16.0 * s) / 5.0;
            for (idx, &sp) in speeds.iter().enumerate() {
                let sx = pad + idx as f32 * (sw + 4.0 * s);
                let rc = rect_f(sx, y, sx + sw, y + 26.0 * s);
                let active = (snap.video_tel.speed - sp).abs() < 0.05;
                fill_round_rect(
                    rt,
                    brush,
                    rc,
                    5.0,
                    if active {
                        theme::VIDEO_PURPLE
                    } else {
                        theme::BG_INPUT
                    },
                );
                draw_text(
                    rt,
                    brush,
                    &res.font_small,
                    &format!("{sp}x"),
                    rc,
                    theme::TEXT_PRIMARY,
                    AlignH::Center,
                    true,
                );
                hits.push(PopupHit {
                    rect: rc,
                    cmd: PopupCommand::SetSpeed(sp),
                });
            }
            y += 34.0 * s;

            // Audio tracks
            draw_text(
                rt,
                brush,
                &res.font_small,
                "Pistes Audio :",
                rect_f(pad, y, pad + cw, y + 20.0 * s),
                theme::TEXT_MUTED,
                AlignH::Left,
                true,
            );
            y += 22.0 * s;
            for tr in snap
                .video_tel
                .tracks
                .iter()
                .filter(|t| t.kind == TrackKind::Audio)
                .take(3)
            {
                let rc = rect_f(pad, y, pad + cw, y + 26.0 * s);
                fill_round_rect(
                    rt,
                    brush,
                    rc,
                    5.0,
                    if tr.selected {
                        theme::BG_SURFACE_HOVER
                    } else {
                        theme::BG_INPUT
                    },
                );
                let lbl = format!(
                    "Audio #{} {} ({}) {}",
                    tr.id,
                    tr.lang,
                    tr.codec,
                    if tr.selected { "✓" } else { "" }
                );
                draw_text(
                    rt,
                    brush,
                    &res.font_small,
                    &lbl,
                    rect_f(rc.left + 8.0 * s, rc.top, rc.right - 8.0 * s, rc.bottom),
                    theme::TEXT_PRIMARY,
                    AlignH::Left,
                    true,
                );
                hits.push(PopupHit {
                    rect: rc,
                    cmd: PopupCommand::SelectAudioTrack(tr.id),
                });
                y += 30.0 * s;
            }

            // Subtitle tracks
            draw_text(
                rt,
                brush,
                &res.font_small,
                "Sous-titres :",
                rect_f(pad, y, pad + cw, y + 20.0 * s),
                theme::TEXT_MUTED,
                AlignH::Left,
                true,
            );
            y += 22.0 * s;
            let off_rc = rect_f(pad, y, pad + cw, y + 26.0 * s);
            fill_round_rect(rt, brush, off_rc, 5.0, theme::BG_INPUT);
            draw_text(
                rt,
                brush,
                &res.font_small,
                "Désactiver les sous-titres",
                off_rc,
                theme::TEXT_MUTED,
                AlignH::Center,
                true,
            );
            hits.push(PopupHit {
                rect: off_rc,
                cmd: PopupCommand::SelectSubTrack(None),
            });
            y += 30.0 * s;

            for tr in snap
                .video_tel
                .tracks
                .iter()
                .filter(|t| t.kind == TrackKind::Sub)
                .take(3)
            {
                let rc = rect_f(pad, y, pad + cw, y + 26.0 * s);
                fill_round_rect(
                    rt,
                    brush,
                    rc,
                    5.0,
                    if tr.selected {
                        theme::BG_SURFACE_HOVER
                    } else {
                        theme::BG_INPUT
                    },
                );
                let lbl = format!(
                    "Sub #{} {} {} {}",
                    tr.id,
                    tr.lang,
                    tr.title,
                    if tr.selected { "✓" } else { "" }
                );
                draw_text(
                    rt,
                    brush,
                    &res.font_small,
                    &lbl,
                    rect_f(rc.left + 8.0 * s, rc.top, rc.right - 8.0 * s, rc.bottom),
                    theme::TEXT_PRIMARY,
                    AlignH::Left,
                    true,
                );
                hits.push(PopupHit {
                    rect: rc,
                    cmd: PopupCommand::SelectSubTrack(Some(tr.id)),
                });
                y += 30.0 * s;
            }

            let ext_rc = rect_f(pad, y, pad + cw, y + 28.0 * s);
            fill_round_rect(rt, brush, ext_rc, 6.0, theme::ACCENT_CYAN);
            draw_text(
                rt,
                brush,
                &res.font_small,
                "Charger sous-titres (.srt / .ass / .vtt)",
                ext_rc,
                theme::BG_ROOT,
                AlignH::Center,
                true,
            );
            hits.push(PopupHit {
                rect: ext_rc,
                cmd: PopupCommand::LoadExternalSub,
            });
            y += 34.0 * s;

            let half = (cw - 8.0 * s) * 0.5;
            let dec = rect_f(pad, y, pad + half, y + 26.0 * s);
            fill_round_rect(rt, brush, dec, 5.0, theme::BG_INPUT);
            draw_text(
                rt,
                brush,
                &res.font_small,
                "Sync Sub -100ms",
                dec,
                theme::TEXT_PRIMARY,
                AlignH::Center,
                true,
            );
            hits.push(PopupHit {
                rect: dec,
                cmd: PopupCommand::AdjustSubDelay(-0.1),
            });

            let inc = rect_f(pad + half + 8.0 * s, y, pad + cw, y + 26.0 * s);
            fill_round_rect(rt, brush, inc, 5.0, theme::BG_INPUT);
            draw_text(
                rt,
                brush,
                &res.font_small,
                "Sync Sub +100ms",
                inc,
                theme::TEXT_PRIMARY,
                AlignH::Center,
                true,
            );
            hits.push(PopupHit {
                rect: inc,
                cmd: PopupCommand::AdjustSubDelay(0.1),
            });
        }
    }
}
