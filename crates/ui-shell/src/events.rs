use crate::chrome::{ChromeHit, hit_test_chrome};
use crate::internal_pages::InternalAction;
use crate::popups::{PopupCommand, PopupKind, PopupSnapshot};
use crate::theme;
use crate::video_hud::VideoHudHit;
use crate::{BrowserShell, doh_endpoint_from_provider, open_file_dialog};
use browser_core::{
    AddressAction, DohProvider, InternalPage, QuickCommand, SearchEngine, TabKind,
    parse_address_input,
};
use engine_api::{EngineEvent, WebEngine};
use net_shield::ShieldConfig;
use std::path::PathBuf;
use std::time::{Duration, Instant};
use win_sys::{collect_browser_memory, scale_px};
use windows::Win32::UI::WindowsAndMessaging::GetWindowTextLengthW;

impl BrowserShell {
    pub(crate) fn handle_address_submit(&mut self) {
        let len = unsafe { GetWindowTextLengthW(self.addr_edit) } as usize;
        let mut buf = vec![0u16; len + 1];
        // SAFETY: Reading native EDIT box text.
        let read = unsafe {
            windows::Win32::UI::WindowsAndMessaging::GetWindowTextW(self.addr_edit, &mut buf)
        } as usize;
        let raw = String::from_utf16_lossy(&buf[..read]);
        let Some(action) =
            parse_address_input(&raw, &self.config.search_engine, self.config.https_only)
        else {
            return;
        };

        let Some(active_id) = self.tabs.active_id() else {
            return;
        };

        match action {
            AddressAction::Navigate(url) => self.navigate_tab(active_id, url),
            AddressAction::OpenInternal(page) => {
                if self.active_video_tab_id == Some(active_id) {
                    self.stop_video_playback();
                }
                if let Some(mut wtab) = self.web_tabs.remove(&active_id) {
                    let _ = wtab.destroy();
                }
                if let Some(tab) = self.tabs.get_mut(active_id) {
                    tab.kind = TabKind::Internal(page);
                }
                self.relayout();
            }
            AddressAction::OpenVideo(src) => {
                let is_local = PathBuf::from(&src).is_absolute();
                self.open_or_switch_video_tab(None, src, is_local);
            }
            AddressAction::Command(cmd) => match cmd {
                QuickCommand::ShowRamMonitor => self.open_popup(PopupKind::RamMonitor),
                QuickCommand::ClearSession => self.purge_session(),
                QuickCommand::HibernateInactive => {
                    self.hibernate_all_inactive();
                }
                QuickCommand::ToggleShield => self.open_popup(PopupKind::Shield),
                QuickCommand::OpenVideoPicker => self.pick_and_open_video(),
                QuickCommand::OpenVideoTarget(t) => {
                    let is_local = PathBuf::from(&t).is_absolute();
                    self.open_or_switch_video_tab(None, t, is_local);
                }
                QuickCommand::GoHome => {
                    if self.active_video_tab_id == Some(active_id) {
                        self.stop_video_playback();
                    }
                    if let Some(mut wtab) = self.web_tabs.remove(&active_id) {
                        let _ = wtab.destroy();
                    }
                    if let Some(tab) = self.tabs.get_mut(active_id) {
                        tab.kind = TabKind::Internal(InternalPage::Home);
                    }
                    self.relayout();
                }
                QuickCommand::OpenSettings => {
                    if self.active_video_tab_id == Some(active_id) {
                        self.stop_video_playback();
                    }
                    if let Some(mut wtab) = self.web_tabs.remove(&active_id) {
                        let _ = wtab.destroy();
                    }
                    if let Some(tab) = self.tabs.get_mut(active_id) {
                        tab.kind = TabKind::Internal(InternalPage::Settings);
                    }
                    self.relayout();
                }
                QuickCommand::ToggleBookmark => {
                    self.toggle_bookmark_active_tab();
                }
            },
        }
    }

    pub(crate) fn open_popup(&mut self, kind: PopupKind) {
        if self.popup.is_visible() && self.popup.current_kind() == Some(kind) {
            self.popup.hide();
            return;
        }
        let snap = self.build_popup_snapshot(kind);
        let s = self.dpi as f32 / 96.0;
        let (ax, ay) = match kind {
            PopupKind::Shield => ((108.0 * s) as i32, self.chrome_layout.chrome_h as i32 + 2),
            PopupKind::RamMonitor => (
                (self.width - (390.0 * s) as i32).max(10),
                self.chrome_layout.tab_bar_h as i32 + 2,
            ),
            PopupKind::VideoTracks => (
                (self.width - (370.0 * s) as i32).max(10),
                (self.height - scale_px(theme::VIDEO_HUD_H, self.dpi) - (376.0 * s) as i32).max(20),
            ),
        };
        self.popup.show_at(ax, ay, self.dpi, snap);
    }

    pub(crate) fn build_popup_snapshot(&self, kind: PopupKind) -> PopupSnapshot {
        let active_url = self
            .tabs
            .active_tab()
            .map(|t| t.address_bar_url())
            .unwrap_or_default();
        let active_host = url::Url::parse(&active_url)
            .ok()
            .and_then(|u| u.host_str().map(str::to_string))
            .unwrap_or_default();
        let site_whitelisted = !active_host.is_empty()
            && self
                .shield_runtime
                .state
                .adblock
                .is_domain_whitelisted(&active_host);
        let video_tel = self
            .mpv_player
            .as_ref()
            .map(|p| p.telemetry())
            .unwrap_or_default();

        PopupSnapshot {
            kind,
            cfg: self.config.clone(),
            stats: self.shield_runtime.state.stats_snapshot(),
            active_host,
            site_whitelisted,
            mem_report: Some(self.last_mem_report.clone()),
            tabs: self.tabs.summaries(),
            video_tel,
        }
    }

    pub(crate) fn sync_shield_config(&self) {
        self.shield_runtime.state.set_config(ShieldConfig {
            adblock_enabled: self.config.adblock_enabled,
            block_telemetry: self.config.block_telemetry,
            doh_enabled: self.config.doh_enabled,
            https_only: self.config.https_only,
            strip_tracking_params: self.config.strip_tracking_params,
        });
        let _ = self
            .shield_runtime
            .state
            .doh
            .reconfigure(&doh_endpoint_from_provider(&self.config.doh_provider));
        if !self.profile_dir.is_ephemeral() {
            let _ = self.config.save(&self.config_path);
        }
    }

    pub(crate) fn process_popup_command(&mut self, cmd: PopupCommand) {
        match cmd {
            PopupCommand::ToggleAdblock => {
                self.config.adblock_enabled = !self.config.adblock_enabled;
                self.sync_shield_config();
            }
            PopupCommand::ToggleDoh => {
                self.config.doh_enabled = !self.config.doh_enabled;
                self.sync_shield_config();
            }
            PopupCommand::CycleDohProvider => {
                self.config.doh_provider = match self.config.doh_provider {
                    DohProvider::Quad9 => DohProvider::Cloudflare,
                    DohProvider::Cloudflare => DohProvider::Mullvad,
                    DohProvider::Mullvad | DohProvider::Custom(_) => DohProvider::Quad9,
                };
                self.sync_shield_config();
            }
            PopupCommand::ToggleHttpsOnly => {
                self.config.https_only = !self.config.https_only;
                self.sync_shield_config();
            }
            PopupCommand::ToggleFingerprint => {
                self.config.anti_fingerprint_enabled = !self.config.anti_fingerprint_enabled;
                if let Ok(mut p) = self.privacy_policy.write() {
                    p.anti_fingerprint_enabled = self.config.anti_fingerprint_enabled;
                }
                if !self.profile_dir.is_ephemeral() {
                    let _ = self.config.save(&self.config_path);
                }
            }
            PopupCommand::ToggleTelemetry => {
                self.config.block_telemetry = !self.config.block_telemetry;
                self.sync_shield_config();
            }
            PopupCommand::ToggleSiteWhitelist(host) => {
                let current = self
                    .shield_runtime
                    .state
                    .adblock
                    .is_domain_whitelisted(&host);
                let next = !current;
                self.shield_runtime
                    .state
                    .adblock
                    .set_domain_whitelisted(&host, next);
                if let Ok(mut p) = self.privacy_policy.write() {
                    p.overrides
                        .entry(host.to_ascii_lowercase())
                        .or_default()
                        .adblock_disabled = next;
                }
                self.persisted_state.set_whitelisted_domain(&host, next);
                self.save_persisted_state();
            }
            PopupCommand::HibernateAllInactive => {
                self.hibernate_all_inactive();
            }
            PopupCommand::TrimRam => {
                self.trim_all_working_sets();
            }
            PopupCommand::HibernateSpecific(id) => {
                self.hibernate_tab(id);
                self.trim_all_working_sets();
                self.relayout();
            }
            PopupCommand::SelectAudioTrack(id) => {
                if let Some(mpv) = &self.mpv_player {
                    let _ = mpv.select_audio_track(id);
                }
            }
            PopupCommand::SelectSubTrack(id_opt) => {
                if let Some(mpv) = &self.mpv_player {
                    let _ = mpv.select_subtitle_track(id_opt);
                }
            }
            PopupCommand::LoadExternalSub => {
                self.popup.hide();
                if let Some(path) = open_file_dialog(
                    self.hwnd,
                    "Sous-titres (*.srt;*.ass;*.vtt;*.sub)\0*.srt;*.ass;*.vtt;*.sub\0\0",
                ) && let Some(mpv) = &self.mpv_player
                {
                    let _ = mpv.add_external_subtitle(&PathBuf::from(path));
                }
                return;
            }
            PopupCommand::SetSpeed(sp) => {
                if let Some(mpv) = &self.mpv_player {
                    let _ = mpv.set_speed(sp);
                }
            }
            PopupCommand::AdjustSubDelay(delta) => {
                self.sub_delay_secs += delta;
                if let Some(mpv) = &self.mpv_player {
                    let _ = mpv.set_sub_delay(self.sub_delay_secs);
                }
            }
        }
        self.refresh_memory_snapshot();
        if let Some(kind) = self.popup.current_kind() {
            let snap = self.build_popup_snapshot(kind);
            self.popup.update_snapshot(snap);
        }
        self.request_paint();
    }

    pub(crate) fn drain_engine_events(&mut self) {
        let mut needs_relayout = false;
        let mut needs_paint = false;

        while let Ok(ev) = self.engine_rx.try_recv() {
            match ev {
                EngineEvent::ProcessPidDiscovered { pid } => {
                    let _ = self.job_guard.assign_pid(pid);
                }
                EngineEvent::TitleChanged { tab_id, title } => {
                    if let Some(tab) = self.tabs.get_mut(tab_id)
                        && let TabKind::WebActive { title: t, .. } = &mut tab.kind
                    {
                        *t = title;
                        needs_paint = true;
                    }
                }
                EngineEvent::UrlChanged {
                    tab_id,
                    url,
                    can_go_back,
                    can_go_forward,
                } => {
                    if let Some(tab) = self.tabs.get_mut(tab_id)
                        && let TabKind::WebActive {
                            url: u,
                            can_go_back: cb,
                            can_go_forward: cf,
                            ..
                        } = &mut tab.kind
                    {
                        *u = url;
                        *cb = can_go_back;
                        *cf = can_go_forward;
                        if self.tabs.active_id() == Some(tab_id) {
                            self.sync_address_bar();
                        }
                        needs_paint = true;
                    }
                }
                EngineEvent::LoadingChanged { tab_id, is_loading } => {
                    if let Some(tab) = self.tabs.get_mut(tab_id)
                        && let TabKind::WebActive { loading, .. } = &mut tab.kind
                    {
                        *loading = is_loading;
                        needs_paint = true;
                    }
                    if !is_loading
                        && let Some(scroll_y) = self.pending_scroll_restore.remove(&tab_id)
                        && let Some(wtab) = self.web_tabs.get(&tab_id)
                    {
                        let _ = wtab.execute_script(&format!("window.scrollTo(0, {scroll_y});"));
                    }
                }
                EngineEvent::ResourceBlocked { tab_id, .. } => {
                    if let Some(tab) = self.tabs.get_mut(tab_id) {
                        tab.blocked_count += 1;
                        needs_paint = true;
                    }
                }
                EngineEvent::HttpsUpgradeFailed {
                    tab_id,
                    attempted_https_url,
                    original_http_url,
                    reason,
                } => {
                    if let Some(mut wtab) = self.web_tabs.remove(&tab_id) {
                        let _ = wtab.destroy();
                    }
                    if let Some(tab) = self.tabs.get_mut(tab_id) {
                        tab.kind = TabKind::Internal(InternalPage::HttpsWarning {
                            target_url: attempted_https_url,
                            original_http_url,
                            reason,
                        });
                    }
                    needs_relayout = true;
                }
                EngineEvent::DirectMediaDetected { tab_id, url, .. } => {
                    self.open_or_switch_video_tab(Some(tab_id), url, false);
                    needs_relayout = true;
                }
                EngineEvent::MediaStreamDetected { tab_id, stream } => {
                    if let Some(tab) = self.tabs.get_mut(tab_id)
                        && !tab.detected_streams.iter().any(|s| s.url == stream.url)
                    {
                        tab.detected_streams
                            .push(browser_core::tab::DetectedMediaStream {
                                url: stream.url,
                                content_type: stream.content_type,
                                format_label: stream.format_label,
                            });
                        if self.tabs.active_id() == Some(tab_id) {
                            needs_relayout = true;
                        }
                    }
                }
                EngineEvent::OpenNewTabRequested { url } => {
                    self.open_new_web_tab(url);
                    needs_relayout = true;
                }
                EngineEvent::DownloadStarted { uri, path, .. } => {
                    let label = if !path.is_empty() {
                        PathBuf::from(&path)
                            .file_name()
                            .and_then(|n| n.to_str())
                            .map(str::to_string)
                            .unwrap_or(path)
                    } else {
                        uri
                    };
                    tracing::info!("Download started: {label}");
                    self.recent_downloads.push(label);
                    if self.recent_downloads.len() > 10 {
                        self.recent_downloads.remove(0);
                    }
                    needs_paint = true;
                }
                EngineEvent::TabFailed { tab_id, reason } => {
                    tracing::error!("Tab {tab_id} renderer process failed: {reason}");
                    // Immediately release dead COM controller/webview handles and transition tab
                    // into a clean hibernated state so the user can wake/reload it in one click.
                    if let Some(mut dead_tab) = self.web_tabs.remove(&tab_id) {
                        let _ = dead_tab.destroy();
                    }
                    if self.tabs.hibernate(tab_id, 0).is_some()
                        && let Some(tab) = self.tabs.get_mut(tab_id)
                        && let TabKind::WebHibernated(snap) = &mut tab.kind
                    {
                        snap.title = format!("Crash récupéré ({reason}) — {}", snap.title);
                    }
                    needs_relayout = true;
                }
                EngineEvent::TabCreated { .. } => {}
            }
        }

        if needs_relayout {
            self.relayout();
        } else if needs_paint {
            self.request_paint();
        }
    }

    pub(crate) fn refresh_memory_snapshot(&mut self) {
        let mut extra = Vec::new();
        if let Some(pid) = self.engine.browser_process_pid() {
            extra.push(pid);
        }
        self.last_mem_report = collect_browser_memory(Some(&self.job_guard), &extra);
    }

    pub(crate) fn maintenance_tick(&mut self) {
        self.drain_engine_events();
        self.refresh_memory_snapshot();

        // Auto-hibernate inactive tabs after configured idle timeout
        let timeout = Duration::from_secs(self.config.hibernation_timeout_secs.max(15));
        let stale = self.tabs.find_hibernatable_tabs(timeout);
        let mut changed = false;
        for id in stale {
            if self.hibernate_tab(id) {
                changed = true;
            }
        }

        // Auto-hibernate oldest inactive tab under RAM pressure
        let total_mb = self.last_mem_report.total_private_mb();
        if total_mb > self.config.ram_pressure_threshold_mb as f64
            && let Some(oldest) = self.tabs.inactive_web_tabs_oldest_first().first().copied()
            && self.hibernate_tab(oldest)
        {
            changed = true;
        }

        if changed {
            self.trim_all_working_sets();
            self.relayout();
        }

        let new_mb_round = total_mb.round() as u64;
        if new_mb_round != self.last_displayed_ram_mb {
            self.last_displayed_ram_mb = new_mb_round;
            self.request_paint();
        } else if self.tabs.active_tab().is_some_and(|t| t.is_native_video())
            && self.last_video_hud_tick.elapsed() >= Duration::from_millis(450)
        {
            self.last_video_hud_tick = Instant::now();
            self.request_paint();
        }
    }

    pub(crate) fn handle_find_submit(&mut self, backwards: bool) {
        let len = unsafe { GetWindowTextLengthW(self.find_edit) } as usize;
        if len == 0 {
            return;
        }
        let mut buf = vec![0u16; len + 1];
        // SAFETY: Reading native find EDIT box text.
        let read = unsafe {
            windows::Win32::UI::WindowsAndMessaging::GetWindowTextW(self.find_edit, &mut buf)
        } as usize;
        let query = String::from_utf16_lossy(&buf[..read]);
        let trimmed = query.trim();
        if trimmed.is_empty() {
            return;
        }
        if let Some(id) = self.tabs.active_id()
            && let Some(wtab) = self.web_tabs.get(&id)
        {
            let script = crate::shortcuts::build_find_script(trimmed, backwards);
            let _ = wtab.execute_script(&script);
        }
    }

    pub(crate) fn handle_mouse_click(&mut self, x: f32, y: f32) {
        if !self.fullscreen && y <= self.chrome_layout.chrome_h {
            if let Some(hit) = hit_test_chrome(&self.chrome_layout, x, y) {
                match hit {
                    ChromeHit::ScrollTabsLeft => {
                        self.tab_scroll_offset = self.tab_scroll_offset.saturating_sub(1);
                        self.relayout();
                    }
                    ChromeHit::ScrollTabsRight => {
                        let max_off = self
                            .tabs
                            .count()
                            .saturating_sub(self.chrome_layout.visible_tab_capacity.max(1));
                        self.tab_scroll_offset = (self.tab_scroll_offset + 1).min(max_off);
                        self.relayout();
                    }
                    ChromeHit::SelectTab(id) => self.activate_tab(id),
                    ChromeHit::CloseTab(id) => self.close_tab(id),
                    ChromeHit::NewTab => self.open_new_home_tab(),
                    ChromeHit::RamBadge => self.open_popup(PopupKind::RamMonitor),
                    ChromeHit::Back => {
                        if let Some(id) = self.tabs.active_id()
                            && let Some(w) = self.web_tabs.get(&id)
                        {
                            let _ = w.go_back();
                        }
                    }
                    ChromeHit::Forward => {
                        if let Some(id) = self.tabs.active_id()
                            && let Some(w) = self.web_tabs.get(&id)
                        {
                            let _ = w.go_forward();
                        }
                    }
                    ChromeHit::Reload => {
                        if let Some(id) = self.tabs.active_id()
                            && let Some(w) = self.web_tabs.get(&id)
                        {
                            let _ = w.reload();
                        }
                    }
                    ChromeHit::ShieldBtn => self.open_popup(PopupKind::Shield),
                    ChromeHit::SwitchToMpv => {
                        if let Some(tab) = self.tabs.active_tab()
                            && let Some(stream) = tab.detected_streams.last().cloned()
                        {
                            let tid = tab.id;
                            self.open_or_switch_video_tab(Some(tid), stream.url, false);
                        }
                    }
                    ChromeHit::OpenVideoFile => self.pick_and_open_video(),
                    ChromeHit::PurgeSession => self.purge_session(),
                }
            }
            return;
        }

        // Check video HUD clicks
        if self.tabs.active_tab().is_some_and(|t| t.is_native_video()) && !self.pip_active {
            for b in self.video_hud_boxes.clone() {
                if x >= b.rect.left && x <= b.rect.right && y >= b.rect.top && y <= b.rect.bottom {
                    if b.is_seek_bar {
                        let ratio =
                            ((x - b.rect.left) / (b.rect.right - b.rect.left).max(1.0)) as f64;
                        if let Some(mpv) = &self.mpv_player {
                            let dur = mpv.telemetry().duration_secs;
                            if dur > 0.0 {
                                let _ = mpv.seek_absolute(dur * ratio);
                            }
                        }
                    } else {
                        match b.hit {
                            VideoHudHit::PlayPause => {
                                if let Some(mpv) = &self.mpv_player {
                                    let _ = mpv.toggle_pause();
                                }
                            }
                            VideoHudHit::Back5 => {
                                if let Some(mpv) = &self.mpv_player {
                                    let _ = mpv.seek_relative(-5.0);
                                }
                            }
                            VideoHudHit::Fwd5 => {
                                if let Some(mpv) = &self.mpv_player {
                                    let _ = mpv.seek_relative(5.0);
                                }
                            }
                            VideoHudHit::Mute => {
                                if let Some(mpv) = &self.mpv_player {
                                    let _ = mpv.toggle_mute();
                                }
                            }
                            VideoHudHit::SpeedCycle => {
                                if let Some(mpv) = &self.mpv_player {
                                    let cur = mpv.telemetry().speed;
                                    let next = if cur < 1.2 {
                                        1.25
                                    } else if cur < 1.4 {
                                        1.5
                                    } else if cur < 1.9 {
                                        2.0
                                    } else {
                                        1.0
                                    };
                                    let _ = mpv.set_speed(next);
                                }
                            }
                            VideoHudHit::TracksPopup => self.open_popup(PopupKind::VideoTracks),
                            VideoHudHit::Screenshot => {
                                if let Some(mpv) = &self.mpv_player {
                                    let ts = std::time::SystemTime::now()
                                        .duration_since(std::time::UNIX_EPOCH)
                                        .map(|d| d.as_secs())
                                        .unwrap_or(0);
                                    let path = std::env::temp_dir()
                                        .join(format!("aegislite-shot-{ts}.png"));
                                    let _ = mpv.screenshot_png(&path);
                                }
                            }
                            VideoHudHit::ToggleDiag => {
                                self.show_video_diag = !self.show_video_diag;
                                self.relayout();
                            }
                            VideoHudHit::TogglePip => self.toggle_pip(),
                            VideoHudHit::SeekRatio(_) => {}
                        }
                    }
                    self.request_paint();
                    return;
                }
            }
        }

        // Check internal page interactive buttons
        for hb in self.internal_hits.clone() {
            if x >= hb.rect.left && x <= hb.rect.right && y >= hb.rect.top && y <= hb.rect.bottom {
                match hb.action {
                    InternalAction::OpenVideoPicker => self.pick_and_open_video(),
                    InternalAction::HibernateAll => {
                        self.hibernate_all_inactive();
                    }
                    InternalAction::OpenRamPopup => self.open_popup(PopupKind::RamMonitor),
                    InternalAction::GoSafeHome(tid) => {
                        if let Some(tab) = self.tabs.get_mut(tid) {
                            tab.kind = TabKind::Internal(InternalPage::Home);
                        }
                        self.relayout();
                    }
                    InternalAction::ProceedHttpOnce { tab_id, http_url } => {
                        if let Ok(u) = url::Url::parse(&http_url)
                            && let Some(host) = u.host_str()
                        {
                            self.shield_runtime.state.allow_http_exception(host);
                            if let Ok(mut p) = self.privacy_policy.write() {
                                p.allow_http_temporarily(host);
                            }
                        }
                        self.navigate_tab(tab_id, http_url);
                    }
                    InternalAction::WakeTab(tid) => self.activate_tab(tid),
                    InternalAction::OpenBookmark(url) => {
                        if let Some(aid) = self.tabs.active_id() {
                            self.navigate_tab(aid, url);
                        }
                    }
                    InternalAction::CycleSearchEngine => {
                        self.config.search_engine = match self.config.search_engine {
                            SearchEngine::DuckDuckGo => SearchEngine::Startpage,
                            SearchEngine::Startpage => SearchEngine::Brave,
                            SearchEngine::Brave | SearchEngine::Custom(_) => {
                                SearchEngine::DuckDuckGo
                            }
                        };
                        self.sync_shield_config();
                        self.request_paint();
                    }
                    InternalAction::CycleDohProvider => {
                        self.config.doh_provider = match self.config.doh_provider {
                            DohProvider::Quad9 => DohProvider::Cloudflare,
                            DohProvider::Cloudflare => DohProvider::Mullvad,
                            DohProvider::Mullvad | DohProvider::Custom(_) => DohProvider::Quad9,
                        };
                        self.sync_shield_config();
                        self.request_paint();
                    }
                    InternalAction::ToggleStripTracking => {
                        self.config.strip_tracking_params = !self.config.strip_tracking_params;
                        self.sync_shield_config();
                        self.request_paint();
                    }
                    InternalAction::CycleHibernationTimeout => {
                        self.config.hibernation_timeout_secs =
                            match self.config.hibernation_timeout_secs {
                                0..=90 => 180,
                                91..=240 => 300,
                                241..=450 => 600,
                                _ => 60,
                            };
                        self.sync_shield_config();
                        self.request_paint();
                    }
                    InternalAction::CycleRamThreshold => {
                        self.config.ram_pressure_threshold_mb =
                            match self.config.ram_pressure_threshold_mb {
                                0..=450 => 600,
                                451..=700 => 800,
                                701..=1000 => 1200,
                                _ => 400,
                            };
                        self.sync_shield_config();
                        self.request_paint();
                    }
                    InternalAction::ToggleRestoreSession => {
                        self.config.restore_session = !self.config.restore_session;
                        self.sync_shield_config();
                        self.request_paint();
                    }
                }
                return;
            }
        }
    }
}
