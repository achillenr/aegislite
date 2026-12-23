use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateSolidBrush, DeleteObject, GetMonitorInfoW, HBRUSH, MONITOR_DEFAULTTONEAREST, MONITORINFO,
    MonitorFromWindow,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GW_CHILD, GW_OWNER, GetClientRect,
    GetSystemMetrics, GetWindow, HTCAPTION, HWND_TOPMOST, MoveWindow, PostMessageW, RegisterClassW,
    SM_CXSCREEN, SM_CYSCREEN, SW_HIDE, SW_SHOW, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SetParent,
    SetWindowPos, ShowWindow, WM_APP, WM_CLOSE, WM_NCHITTEST, WM_SIZE, WNDCLASSW, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_POPUP, WS_THICKFRAME,
};
use windows::core::w;

/// Custom Win32 message posted to the owner window when the user manually closes the PiP window.
pub const WM_AEGIS_PIP_CLOSED: u32 = WM_APP + 45;

/// Floating borderless `WS_EX_TOPMOST` Picture-in-Picture container window.
/// Can reparent the `libmpv` host child HWND seamlessly with zero re-buffering.
pub struct PipWindow {
    hwnd: HWND,
    child_hwnd: Option<HWND>,
}

impl PipWindow {
    pub fn create(owner: HWND) -> Result<Self, windows::core::Error> {
        // SAFETY: Fetching current module HINSTANCE.
        let hinstance = unsafe { GetModuleHandleW(None)? };
        let class_name = w!("AegisLitePipWindow");

        // SAFETY: Static dark brush for empty frame background.
        let bg_brush =
            unsafe { CreateSolidBrush(windows::Win32::Foundation::COLORREF(0x00110F0F)) };
        let wc = WNDCLASSW {
            lpfnWndProc: Some(pip_wnd_proc),
            hInstance: hinstance.into(),
            lpszClassName: class_name,
            hbrBackground: HBRUSH(bg_brush.0),
            ..Default::default()
        };
        // SAFETY: Registering window class; free brush if class was already registered.
        let atom = unsafe { RegisterClassW(&wc) };
        if atom == 0 {
            // SAFETY: Class registration failed (already registered); prevent GDI HBRUSH leak.
            let _ = unsafe { DeleteObject(bg_brush.into()) };
        }

        let w = 480;
        let h = 270;
        // Prefer the active monitor's work area (`rcWork`, excluding taskbar) for multi-monitor support.
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        // SAFETY: Querying monitor work area for `owner` window.
        let (x, y) = if unsafe {
            let hmon = MonitorFromWindow(owner, MONITOR_DEFAULTTONEAREST);
            GetMonitorInfoW(hmon, &raw mut mi).as_bool()
        } {
            let work = mi.rcWork;
            let px = (work.right - w - 24).max(work.left + 16);
            let py = (work.bottom - h - 24).max(work.top + 16);
            (px, py)
        } else {
            // SAFETY: Fallback to primary screen metrics.
            let screen_w = unsafe { GetSystemMetrics(SM_CXSCREEN) };
            let screen_h = unsafe { GetSystemMetrics(SM_CYSCREEN) };
            ((screen_w - w - 28).max(40), (screen_h - h - 72).max(40))
        };

        // SAFETY: Creating owned `WS_POPUP | WS_THICKFRAME` topmost window.
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
                class_name,
                w!("AegisLite PiP"),
                WS_POPUP | WS_THICKFRAME,
                x,
                y,
                w,
                h,
                Some(owner),
                None,
                Some(hinstance.into()),
                None,
            )?
        };

        Ok(Self {
            hwnd,
            child_hwnd: None,
        })
    }

    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    pub fn attach_child(&mut self, child: HWND) {
        self.child_hwnd = Some(child);
        // SAFETY: Reparenting `child` into the PiP popup and resizing to fit client area.
        unsafe {
            let _ = SetParent(child, Some(self.hwnd));
            let mut rc = RECT::default();
            let _ = GetClientRect(self.hwnd, &raw mut rc);
            let _ = MoveWindow(child, 0, 0, rc.right - rc.left, rc.bottom - rc.top, true);
            let _ = ShowWindow(self.hwnd, SW_SHOW);
            let _ = SetWindowPos(
                self.hwnd,
                Some(HWND_TOPMOST),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
        }
    }

    pub fn detach_to(&mut self, original_parent: HWND, rect: (i32, i32, i32, i32)) {
        if let Some(child) = self.child_hwnd.take() {
            // SAFETY: Restoring child window back to main browser viewport.
            unsafe {
                let _ = SetParent(child, Some(original_parent));
                let _ = MoveWindow(child, rect.0, rect.1, rect.2, rect.3, true);
            }
        }
        // SAFETY: Hiding PiP window when returning to tab view.
        let _ = unsafe { ShowWindow(self.hwnd, SW_HIDE) };
    }
}

impl Drop for PipWindow {
    fn drop(&mut self) {
        // SAFETY: Destroying owned Win32 window handle on drop.
        let _ = unsafe { DestroyWindow(self.hwnd) };
    }
}

unsafe extern "system" fn pip_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_NCHITTEST => {
            // SAFETY: Call default hit-test first so thick borders remain resizable.
            let res = unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
            if res.0 == 1 {
                // HTCLIENT -> allow dragging PiP window from anywhere inside client rect
                return LRESULT(HTCAPTION as isize);
            }
            res
        }
        WM_SIZE => {
            // Resize any child HWND (libmpv surface) to fill PiP client rect.
            let mut rc = RECT::default();
            // SAFETY: Valid hwnd and RECT pointer.
            if unsafe { GetClientRect(hwnd, &raw mut rc) }.is_ok() {
                // SAFETY: Find first child HWND hosted inside PiP window.
                if let Ok(child) = unsafe { GetWindow(hwnd, GW_CHILD) } {
                    // SAFETY: Resize child to match PiP client dimensions.
                    let _ = unsafe {
                        MoveWindow(child, 0, 0, rc.right - rc.left, rc.bottom - rc.top, true)
                    };
                }
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            // SAFETY: Hide PiP and notify owner so the video surface re-attaches to the main viewport.
            unsafe {
                let _ = ShowWindow(hwnd, SW_HIDE);
                if let Ok(owner) = GetWindow(hwnd, GW_OWNER)
                    && !owner.0.is_null()
                {
                    let _ = PostMessageW(Some(owner), WM_AEGIS_PIP_CLOSED, WPARAM(0), LPARAM(0));
                }
            }
            LRESULT(0)
        }
        // SAFETY: Default window procedure for unhandled messages.
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}
