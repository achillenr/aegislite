use crate::BrowserShell;
use windows::Win32::Foundation::{LPARAM, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, SetFocus, VK_CONTROL, VK_SHIFT};

/// Builds a lightweight JS call using `window.find` with safely JSON-escaped query text.
pub(crate) fn build_find_script(query: &str, backwards: bool) -> String {
    let escaped = serde_json::to_string(query).unwrap_or_else(|_| "\"\"".to_string());
    let dir = if backwards { "true" } else { "false" };
    format!("window.find({escaped}, false, {dir}, true, false, true, false);")
}

impl BrowserShell {
    pub(crate) fn adjust_zoom(&self, delta: Option<f64>) {
        let Some(id) = self.tabs.active_id() else {
            return;
        };
        let Some(wtab) = self.web_tabs.get(&id) else {
            return;
        };
        let next = match delta {
            Some(d) => {
                let cur = wtab.zoom_factor().unwrap_or(1.0);
                (cur + d).clamp(0.25, 5.0)
            }
            None => 1.0,
        };
        let _ = wtab.set_zoom_factor(next);
    }

    pub(crate) fn reopen_last_closed_tab(&mut self) {
        let Some(entry) = self.tabs.pop_last_closed() else {
            return;
        };
        if entry.is_video {
            self.open_or_switch_video_tab(None, entry.url, entry.is_local);
        } else {
            self.open_new_web_tab(entry.url);
        }
    }

    pub(crate) fn toggle_find_bar(&mut self, open: bool) {
        if self.find_active == open {
            if open {
                // SAFETY: Focusing and selecting text in find bar EDIT control.
                unsafe {
                    let _ = SetFocus(Some(self.find_edit));
                    let _ = windows::Win32::UI::WindowsAndMessaging::SendMessageW(
                        self.find_edit,
                        0x00B1, // EM_SETSEL
                        Some(WPARAM(0)),
                        Some(LPARAM(-1)),
                    );
                }
            }
            return;
        }
        self.find_active = open;
        self.relayout();
        if open {
            // SAFETY: Focusing and selecting text in find bar EDIT control.
            unsafe {
                let _ = SetFocus(Some(self.find_edit));
                let _ = windows::Win32::UI::WindowsAndMessaging::SendMessageW(
                    self.find_edit,
                    0x00B1, // EM_SETSEL
                    Some(WPARAM(0)),
                    Some(LPARAM(-1)),
                );
            }
        }
    }

    pub(crate) fn handle_shortcut(&mut self, vk: u32) -> bool {
        // SAFETY: Querying modifier key state.
        let ctrl = unsafe { GetKeyState(VK_CONTROL.0 as i32) } < 0;
        // SAFETY: Querying modifier key state.
        let shift = unsafe { GetKeyState(VK_SHIFT.0 as i32) } < 0;
        // SAFETY: Querying Alt key state.
        let alt = unsafe { GetKeyState(0x12) } < 0; // VK_MENU

        match (ctrl, shift, alt, vk) {
            (true, false, false, 0x54) => {
                // Ctrl+T
                self.open_new_home_tab();
                true
            }
            (true, true, false, 0x54) => {
                // Ctrl+Shift+T -> reopen last closed tab
                self.reopen_last_closed_tab();
                true
            }
            (true, false, false, 0x57) => {
                // Ctrl+W
                if let Some(id) = self.tabs.active_id() {
                    self.close_tab(id);
                }
                true
            }
            (true, false, false, 0x09) => {
                // Ctrl+Tab -> next tab
                if let Some(next) = self.tabs.adjacent_tab_id(true) {
                    self.activate_tab(next);
                }
                true
            }
            (true, true, false, 0x09) => {
                // Ctrl+Shift+Tab -> previous tab
                if let Some(prev) = self.tabs.adjacent_tab_id(false) {
                    self.activate_tab(prev);
                }
                true
            }
            (true, false, false, 0x31..=0x38) => {
                // Ctrl+1..8 -> jump to tab 1..8
                let idx = (vk - 0x31) as usize;
                if let Some(id) = self.tabs.tab_id_at_index(idx) {
                    self.activate_tab(id);
                }
                true
            }
            (true, false, false, 0x39) => {
                // Ctrl+9 -> jump to last tab
                if let Some(id) = self.tabs.last_tab_id() {
                    self.activate_tab(id);
                }
                true
            }
            (true, false, false, 0x46) => {
                // Ctrl+F -> open/focus Find-in-page bar
                self.toggle_find_bar(true);
                true
            }
            (true, false, false, 0x44) => {
                // Ctrl+D -> toggle bookmark on current web tab
                self.toggle_bookmark_active_tab();
                true
            }
            (true, false, false, 0xBB | 0x6B) => {
                // Ctrl++ / Ctrl+= -> zoom in
                self.adjust_zoom(Some(0.1));
                true
            }
            (true, false, false, 0xBD | 0x6D) => {
                // Ctrl+- -> zoom out
                self.adjust_zoom(Some(-0.1));
                true
            }
            (true, false, false, 0x30 | 0x60) => {
                // Ctrl+0 -> reset zoom to 100%
                self.adjust_zoom(None);
                true
            }
            (true, false, false, 0x4C) => {
                // Ctrl+L
                // SAFETY: Focusing native EDIT address bar.
                unsafe {
                    let _ = SetFocus(Some(self.addr_edit));
                    let _ = windows::Win32::UI::WindowsAndMessaging::SendMessageW(
                        self.addr_edit,
                        0x00B1, // EM_SETSEL
                        Some(WPARAM(0)),
                        Some(LPARAM(-1)),
                    );
                }
                true
            }
            (true, true, false, 0x48) => {
                // Ctrl+Shift+H
                self.hibernate_all_inactive();
                true
            }
            (true, true, false, 0x56) => {
                // Ctrl+Shift+V
                self.pick_and_open_video();
                true
            }
            (true, true, false, 0x2E) => {
                // Ctrl+Shift+Del
                self.purge_session();
                true
            }
            (false, false, true, 0x50) => {
                // Alt+P -> toggle PiP
                self.toggle_pip();
                true
            }
            (false, false, false, 0x1B) => {
                // Escape -> close Find-in-page bar or popup
                let mut handled = false;
                if self.find_active {
                    self.toggle_find_bar(false);
                    handled = true;
                }
                if self.popup.is_visible() {
                    self.popup.hide();
                    handled = true;
                }
                handled
            }
            (false, false, false, 0x74) => {
                // F5
                if let Some(id) = self.tabs.active_id()
                    && let Some(w) = self.web_tabs.get(&id)
                {
                    let _ = w.reload();
                }
                true
            }
            (false, false, false, 0x7A) => {
                // F11
                self.fullscreen = !self.fullscreen;
                self.relayout();
                true
            }
            (false, false, false, 0x20)
                if self.tabs.active_tab().is_some_and(|t| t.is_native_video()) =>
            {
                if let Some(mpv) = &self.mpv_player {
                    let _ = mpv.toggle_pause();
                    self.request_paint();
                }
                true
            }
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn find_script_escapes_quotes_and_sets_direction() {
        let fwd = build_find_script("a\"b\\c", false);
        assert!(fwd.starts_with("window.find(\"a\\\"b\\\\c\", false, false"));
        let bwd = build_find_script("rust", true);
        assert!(bwd.starts_with("window.find(\"rust\", false, true"));
    }
}
