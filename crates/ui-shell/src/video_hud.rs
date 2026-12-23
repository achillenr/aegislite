use crate::d2d::{
    AlignH, D2dResources, draw_h_line, draw_text, fill_rect, fill_round_rect, rect_f,
    stroke_round_rect,
};
use crate::theme;
use media_mpv::VideoTelemetry;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;
use windows::Win32::Graphics::Direct2D::{ID2D1HwndRenderTarget, ID2D1SolidColorBrush};
use windows::Win32::Graphics::Gdi::{CreateSolidBrush, DeleteObject, HBRUSH};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, MoveWindow, RegisterClassW, SW_HIDE, SW_SHOW,
    ShowWindow, WINDOW_EX_STYLE, WNDCLASSW, WS_CHILD, WS_VISIBLE,
};
use windows::core::w;

#[derive(Debug, Clone, PartialEq)]
pub enum VideoHudHit {
    PlayPause,
    Back5,
    Fwd5,
    SeekRatio(f64),
    Mute,
    SpeedCycle,
    TracksPopup,
    Screenshot,
    ToggleDiag,
    TogglePip,
}

#[derive(Debug, Clone)]
pub struct VideoHudBox {
    pub rect: D2D_RECT_F,
    pub hit: VideoHudHit,
    pub is_seek_bar: bool,
}

pub struct VideoSurface {
    pub hwnd: HWND,
}

impl VideoSurface {
    pub fn create(parent: HWND) -> windows_core::Result<Self> {
        // SAFETY: Fetching current module handle.
        let hinstance = unsafe { GetModuleHandleW(None)? };
        let class_name = w!("AegisMpvVideoSurface");
        // SAFETY: Black background brush for video render surface.
        let black_brush = unsafe { CreateSolidBrush(windows::Win32::Foundation::COLORREF(0)) };
        let wc = WNDCLASSW {
            lpfnWndProc: Some(surface_wnd_proc),
            hInstance: hinstance.into(),
            lpszClassName: class_name,
            hbrBackground: HBRUSH(black_brush.0),
            ..Default::default()
        };
        // SAFETY: Registering child video surface class; free brush if already registered.
        let atom = unsafe { RegisterClassW(&wc) };
        if atom == 0 {
            // SAFETY: Class already registered; avoid leaking newly allocated GDI HBRUSH.
            let _ = unsafe { DeleteObject(black_brush.into()) };
        }

        // SAFETY: Creating child HWND inside main browser viewport.
        let hwnd = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                class_name,
                w!(""),
                WS_CHILD | WS_VISIBLE,
                0,
                0,
                100,
                100,
                Some(parent),
                None,
                Some(hinstance.into()),
                None,
            )?
        };
        Ok(Self { hwnd })
    }

    pub fn set_bounds(&self, x: i32, y: i32, w: i32, h: i32) {
        // SAFETY: Valid child HWND.
        let _ = unsafe { MoveWindow(self.hwnd, x, y, w.max(1), h.max(1), true) };
    }

    pub fn set_visible(&self, visible: bool) {
        // SAFETY: Valid child HWND.
        let _ = unsafe { ShowWindow(self.hwnd, if visible { SW_SHOW } else { SW_HIDE }) };
    }
}

impl Drop for VideoSurface {
    fn drop(&mut self) {
        // SAFETY: Destroying owned child video surface.
        let _ = unsafe { DestroyWindow(self.hwnd) };
    }
}

unsafe extern "system" fn surface_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: Default window procedure for child video container.
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

fn fmt_time(secs: f64) -> String {
    if !secs.is_finite() || secs <= 0.0 {
        return "00:00".to_string();
    }
    let total = secs.round() as u64;
    let h = total / 3600;
    let m = (total % 3600) / 60;
    let s = total % 60;
    if h > 0 {
        format!("{h:02}:{m:02}:{s:02}")
    } else {
        format!("{m:02}:{s:02}")
    }
}

#[allow(clippy::too_many_arguments)]
pub fn paint_video_hud(
    rt: &ID2D1HwndRenderTarget,
    brush: &ID2D1SolidColorBrush,
    res: &D2dResources,
    hud_rect: D2D_RECT_F,
    dpi: u32,
    tel: &VideoTelemetry,
    show_diag: bool,
    pip_active: bool,
    ram_mb: f64,
) -> Vec<VideoHudBox> {
    let s = dpi as f32 / 96.0;
    let mut boxes = Vec::new();

    fill_rect(rt, brush, hud_rect, theme::BG_CHROME);
    draw_h_line(
        rt,
        brush,
        hud_rect.left,
        hud_rect.top,
        hud_rect.right,
        1.0,
        theme::BORDER_SUBTLE,
    );

    // Optional compact diagnostics strip painted INSIDE `hud_rect` above the controls
    // so it is never occluded by the child `VideoSurface` HWND.
    let diag_h = if show_diag {
        theme::VIDEO_DIAG_H as f32 * s
    } else {
        0.0
    };
    if show_diag {
        let diag_bar = rect_f(
            hud_rect.left + 8.0 * s,
            hud_rect.top + 3.0 * s,
            hud_rect.right - 8.0 * s,
            hud_rect.top + diag_h - 2.0 * s,
        );
        fill_round_rect(rt, brush, diag_bar, 6.0, theme::rgba(15, 18, 26, 0.92));
        stroke_round_rect(rt, brush, diag_bar, 6.0, 1.0, theme::BORDER_SUBTLE);
        let hw = if tel.hwdec_current.is_empty() {
            "sw"
        } else {
            tel.hwdec_current.as_str()
        };
        let codec = if tel.video_codec.is_empty() {
            "?"
        } else {
            tel.video_codec.as_str()
        };
        let diag_txt = format!(
            "Codec: {codec} | {}x{} @ {:.1} fps | hwdec: {hw} | Drops: {} | RAM: {ram_mb:.0} Mo",
            tel.width, tel.height, tel.fps, tel.dropped_frames
        );
        draw_text(
            rt,
            brush,
            &res.font_small,
            &diag_txt,
            diag_bar,
            theme::ACCENT_CYAN,
            AlignH::Center,
            true,
        );
    }

    let ctrl_top = hud_rect.top + diag_h + 8.0 * s;
    let ctrl_bot = hud_rect.bottom - 8.0 * s;

    let mut x = hud_rect.left + 10.0 * s;

    let play_rc = rect_f(x, ctrl_top, x + 36.0 * s, ctrl_bot);
    fill_round_rect(rt, brush, play_rc, 6.0, theme::VIDEO_PURPLE);
    draw_text(
        rt,
        brush,
        &res.font_bold,
        if tel.paused { "▶" } else { "⏸" },
        play_rc,
        theme::TEXT_PRIMARY,
        AlignH::Center,
        true,
    );
    boxes.push(VideoHudBox {
        rect: play_rc,
        hit: VideoHudHit::PlayPause,
        is_seek_bar: false,
    });
    x += 42.0 * s;

    for (label, hit) in [("-5s", VideoHudHit::Back5), ("+5s", VideoHudHit::Fwd5)] {
        let rc = rect_f(x, ctrl_top, x + 38.0 * s, ctrl_bot);
        fill_round_rect(rt, brush, rc, 6.0, theme::BG_SURFACE);
        draw_text(
            rt,
            brush,
            &res.font_small,
            label,
            rc,
            theme::TEXT_PRIMARY,
            AlignH::Center,
            true,
        );
        boxes.push(VideoHudBox {
            rect: rc,
            hit,
            is_seek_bar: false,
        });
        x += 42.0 * s;
    }

    // Right controls
    let mut rx = hud_rect.right - 10.0 * s;
    let pip_rc = rect_f(rx - 44.0 * s, ctrl_top, rx, ctrl_bot);
    fill_round_rect(
        rt,
        brush,
        pip_rc,
        6.0,
        if pip_active {
            theme::ACCENT_CYAN
        } else {
            theme::BG_SURFACE
        },
    );
    draw_text(
        rt,
        brush,
        &res.font_small,
        "PiP",
        pip_rc,
        if pip_active {
            theme::BG_ROOT
        } else {
            theme::TEXT_PRIMARY
        },
        AlignH::Center,
        true,
    );
    boxes.push(VideoHudBox {
        rect: pip_rc,
        hit: VideoHudHit::TogglePip,
        is_seek_bar: false,
    });
    rx -= 50.0 * s;

    let diag_rc = rect_f(rx - 48.0 * s, ctrl_top, rx, ctrl_bot);
    fill_round_rect(
        rt,
        brush,
        diag_rc,
        6.0,
        if show_diag {
            theme::BG_SURFACE_HOVER
        } else {
            theme::BG_SURFACE
        },
    );
    stroke_round_rect(
        rt,
        brush,
        diag_rc,
        6.0,
        1.0,
        if show_diag {
            theme::ACCENT_CYAN
        } else {
            theme::BORDER_SUBTLE
        },
    );
    draw_text(
        rt,
        brush,
        &res.font_small,
        "Diag",
        diag_rc,
        theme::ACCENT_CYAN,
        AlignH::Center,
        true,
    );
    boxes.push(VideoHudBox {
        rect: diag_rc,
        hit: VideoHudHit::ToggleDiag,
        is_seek_bar: false,
    });
    rx -= 54.0 * s;

    let snap_rc = rect_f(rx - 44.0 * s, ctrl_top, rx, ctrl_bot);
    fill_round_rect(rt, brush, snap_rc, 6.0, theme::BG_SURFACE);
    draw_text(
        rt,
        brush,
        &res.font_small,
        "PNG",
        snap_rc,
        theme::TEXT_PRIMARY,
        AlignH::Center,
        true,
    );
    boxes.push(VideoHudBox {
        rect: snap_rc,
        hit: VideoHudHit::Screenshot,
        is_seek_bar: false,
    });
    rx -= 50.0 * s;

    let tracks_rc = rect_f(rx - 64.0 * s, ctrl_top, rx, ctrl_bot);
    fill_round_rect(rt, brush, tracks_rc, 6.0, theme::BG_SURFACE);
    draw_text(
        rt,
        brush,
        &res.font_small,
        "Pistes",
        tracks_rc,
        theme::TEXT_PRIMARY,
        AlignH::Center,
        true,
    );
    boxes.push(VideoHudBox {
        rect: tracks_rc,
        hit: VideoHudHit::TracksPopup,
        is_seek_bar: false,
    });
    rx -= 70.0 * s;

    let spd_rc = rect_f(rx - 48.0 * s, ctrl_top, rx, ctrl_bot);
    fill_round_rect(rt, brush, spd_rc, 6.0, theme::BG_SURFACE);
    draw_text(
        rt,
        brush,
        &res.font_small,
        &format!("{:.2}x", tel.speed),
        spd_rc,
        theme::TEXT_PRIMARY,
        AlignH::Center,
        true,
    );
    boxes.push(VideoHudBox {
        rect: spd_rc,
        hit: VideoHudHit::SpeedCycle,
        is_seek_bar: false,
    });
    rx -= 54.0 * s;

    let mute_rc = rect_f(rx - 42.0 * s, ctrl_top, rx, ctrl_bot);
    fill_round_rect(rt, brush, mute_rc, 6.0, theme::BG_SURFACE);
    draw_text(
        rt,
        brush,
        &res.font_small,
        if tel.muted { "Muet" } else { "Son" },
        mute_rc,
        if tel.muted {
            theme::SHIELD_AMBER
        } else {
            theme::TEXT_PRIMARY
        },
        AlignH::Center,
        true,
    );
    boxes.push(VideoHudBox {
        rect: mute_rc,
        hit: VideoHudHit::Mute,
        is_seek_bar: false,
    });
    rx -= 50.0 * s;

    // Time readout + interactive seekbar
    let time_w = 104.0 * s;
    let time_rc = rect_f(rx - time_w, ctrl_top, rx, ctrl_bot);
    let time_str = format!(
        "{} / {}",
        fmt_time(tel.position_secs),
        fmt_time(tel.duration_secs)
    );
    draw_text(
        rt,
        brush,
        &res.font_small,
        &time_str,
        time_rc,
        theme::TEXT_MUTED,
        AlignH::Center,
        true,
    );
    rx -= time_w + 8.0 * s;

    if rx > x + 60.0 * s {
        let track_rc = rect_f(x + 4.0 * s, ctrl_top + 12.0 * s, rx, ctrl_bot - 12.0 * s);
        fill_round_rect(rt, brush, track_rc, 4.0, theme::BG_SURFACE);
        let ratio = if tel.duration_secs > 0.01 {
            (tel.position_secs / tel.duration_secs).clamp(0.0, 1.0) as f32
        } else {
            0.0
        };
        let fill_w = (track_rc.right - track_rc.left) * ratio;
        if fill_w > 1.0 {
            fill_round_rect(
                rt,
                brush,
                rect_f(
                    track_rc.left,
                    track_rc.top,
                    track_rc.left + fill_w,
                    track_rc.bottom,
                ),
                4.0,
                theme::VIDEO_PURPLE,
            );
        }
        boxes.push(VideoHudBox {
            rect: rect_f(track_rc.left, ctrl_top, track_rc.right, ctrl_bot),
            hit: VideoHudHit::SeekRatio(0.0),
            is_seek_bar: true,
        });
    }

    boxes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_video_timestamps_safely() {
        assert_eq!(fmt_time(0.0), "00:00");
        assert_eq!(fmt_time(-12.5), "00:00");
        assert_eq!(fmt_time(f64::NAN), "00:00");
        assert_eq!(fmt_time(f64::INFINITY), "00:00");
        assert_eq!(fmt_time(125.0), "02:05");
        assert_eq!(fmt_time(3661.0), "01:01:01");
    }
}
