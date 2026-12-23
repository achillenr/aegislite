use std::mem::size_of;
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Dwm::{DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForWindow, SetProcessDpiAwarenessContext,
};
use windows::core::BOOL;

/// Enables Per-Monitor V2 DPI awareness for crisp Direct2D text and layout on high-DPI displays.
pub fn enable_dpi_awareness() {
    // SAFETY: Standard Win32 DPI awareness initialization called before creating windows.
    let _ = unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
}

/// Requests Windows 11/10 DWM dark mode styling for the window frame/titlebar.
pub fn enable_dark_titlebar(hwnd: HWND) {
    let dark = BOOL(1);
    // SAFETY: `hwnd` is a valid top-level window handle and `dark` matches `BOOL` size.
    let _ = unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            (&raw const dark).cast(),
            size_of::<BOOL>() as u32,
        )
    };
}

/// Returns the DPI for the given window (defaults to 96 if invalid).
pub fn get_dpi_for_window(hwnd: HWND) -> u32 {
    // SAFETY: `GetDpiForWindow` safely returns 0 when hwnd is null/invalid.
    let dpi = unsafe { GetDpiForWindow(hwnd) };
    if dpi == 0 { 96 } else { dpi }
}

/// Scales a 96-DPI logical pixel count to physical pixels for the given DPI.
pub fn scale_px(logical_px: i32, dpi: u32) -> i32 {
    (logical_px * dpi as i32 + 48) / 96
}
