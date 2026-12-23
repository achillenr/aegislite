use windows::Win32::Foundation::COLORREF;
use windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F;

pub const TAB_BAR_H: i32 = 36;
pub const TOOLBAR_H: i32 = 42;
pub const CHROME_H: i32 = TAB_BAR_H + TOOLBAR_H;
pub const FIND_BAR_H: i32 = 34;
pub const VIDEO_HUD_H: i32 = 54;
pub const VIDEO_DIAG_H: i32 = 28;

pub const fn rgb(r: u8, g: u8, b: u8) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: r as f32 / 255.0,
        g: g as f32 / 255.0,
        b: b as f32 / 255.0,
        a: 1.0,
    }
}

pub const fn rgba(r: u8, g: u8, b: u8, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: r as f32 / 255.0,
        g: g as f32 / 255.0,
        b: b as f32 / 255.0,
        a,
    }
}

pub const BG_ROOT: D2D1_COLOR_F = rgb(13, 15, 22);
pub const BG_CHROME: D2D1_COLOR_F = rgb(19, 22, 31);
pub const BG_SURFACE: D2D1_COLOR_F = rgb(27, 31, 44);
pub const BG_SURFACE_HOVER: D2D1_COLOR_F = rgb(36, 42, 58);
pub const BG_INPUT: D2D1_COLOR_F = rgb(15, 18, 26);
pub const BORDER_SUBTLE: D2D1_COLOR_F = rgb(44, 51, 70);
pub const TEXT_PRIMARY: D2D1_COLOR_F = rgb(236, 240, 248);
pub const TEXT_MUTED: D2D1_COLOR_F = rgb(148, 160, 184);
pub const ACCENT_CYAN: D2D1_COLOR_F = rgb(56, 189, 248);
pub const SHIELD_GREEN: D2D1_COLOR_F = rgb(34, 197, 94);
pub const SHIELD_AMBER: D2D1_COLOR_F = rgb(245, 158, 11);
pub const DANGER_RED: D2D1_COLOR_F = rgb(239, 68, 68);
pub const VIDEO_PURPLE: D2D1_COLOR_F = rgb(168, 85, 247);

// Win32 COLORREF (0x00BBGGRR) matching BG_INPUT and TEXT_PRIMARY for the native EDIT control
pub const EDIT_BG_COLORREF: COLORREF = COLORREF(0x001A_120F);
pub const EDIT_TEXT_COLORREF: COLORREF = COLORREF(0x00F8_F0EC);
