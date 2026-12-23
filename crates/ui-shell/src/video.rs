use crate::{BrowserShell, open_file_dialog};
use browser_core::{InternalPage, TabId, TabKind};
use media_mpv::{MpvPlayer, PipWindow, VideoConfig};
use std::path::PathBuf;

pub(crate) fn is_subtitle_file(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    [".srt", ".ass", ".ssa", ".vtt", ".sub"]
        .iter()
        .any(|ext| lower.ends_with(ext))
}

impl BrowserShell {
    pub(crate) fn stop_video_playback(&mut self) {
        if self.pip_active {
            self.toggle_pip();
        }
        self.mpv_player = None;
        self.active_video_tab_id = None;
    }

    pub(crate) fn start_mpv_for_tab(
        &mut self,
        tab_id: TabId,
        source: &str,
        is_local: bool,
    ) -> bool {
        // Close any previous native mpv player to keep RAM minimal
        self.stop_video_playback();

        let cfg = VideoConfig {
            hwdec: self.config.video_hwdec.clone(),
            demuxer_max_mb: self.config.video_demuxer_max_mb,
            proxy_url: if is_local {
                None
            } else {
                Some(self.shield_runtime.proxy_url())
            },
            headless: false,
        };

        match MpvPlayer::open(Some(self.video_surface.hwnd.0 as isize), &cfg) {
            Ok(player) => {
                if let Err(e) = player.load_media(source) {
                    tracing::error!("libmpv load_media failed for {source}: {e}");
                }
                self.mpv_player = Some(player);
                self.active_video_tab_id = Some(tab_id);
                self.sub_delay_secs = 0.0;
                true
            }
            Err(e) => {
                tracing::error!("MpvPlayer::open failed: {e}");
                false
            }
        }
    }

    pub(crate) fn open_or_switch_video_tab(
        &mut self,
        replace_tab_id: Option<TabId>,
        source: String,
        is_local: bool,
    ) {
        self.stop_video_playback();

        // If replacing an existing web tab, destroy its WebView2 controller so WebView2 RAM drops!
        if let Some(old_id) = replace_tab_id {
            if let Some(mut wtab) = self.web_tabs.remove(&old_id) {
                let _ = wtab.destroy();
            }
            self.tabs.close(old_id);
        }

        let title = PathBuf::from(&source)
            .file_name()
            .and_then(|n| n.to_str())
            .map(str::to_string)
            .unwrap_or_else(|| source.clone());
        let id = self.tabs.open_video(source.clone(), title, is_local, true);
        self.relayout();

        if !self.start_mpv_for_tab(id, &source, is_local)
            && let Some(tab) = self.tabs.get_mut(id)
        {
            tab.kind = TabKind::Internal(InternalPage::Home);
        }
        self.relayout();
    }

    pub(crate) fn toggle_pip(&mut self) {
        if self.mpv_player.is_none() {
            return;
        }
        if self.pip_active {
            let (vx, vy, vw, vh) = self.viewport_rect();
            if let Some(pip) = &mut self.pip_window {
                pip.detach_to(self.hwnd, (vx, vy, vw, vh));
            }
            self.pip_active = false;
        } else {
            if self.pip_window.is_none() {
                match PipWindow::create(self.hwnd) {
                    Ok(p) => self.pip_window = Some(p),
                    Err(e) => {
                        tracing::error!("PipWindow create failed: {e}");
                        return;
                    }
                }
            }
            if let Some(pip) = &mut self.pip_window {
                pip.attach_child(self.video_surface.hwnd);
                self.pip_active = true;
            }
        }
        self.relayout();
    }

    pub(crate) fn pick_and_open_video(&mut self) {
        if let Some(path) = open_file_dialog(
            self.hwnd,
            "Fichiers vidéo (*.mp4;*.mkv;*.webm;*.avi;*.mov;*.ts;*.flv)\0*.mp4;*.mkv;*.webm;*.avi;*.mov;*.ts;*.flv\0Tous les fichiers (*.*)\0*.*\0\0",
        ) {
            self.open_or_switch_video_tab(None, path, true);
        }
    }
}
