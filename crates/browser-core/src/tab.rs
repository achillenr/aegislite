use serde::{Deserialize, Serialize};
use std::time::{Duration, Instant};

pub type TabId = u64;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum InternalPage {
    Home,
    HttpsWarning {
        target_url: String,
        original_http_url: String,
        reason: String,
    },
    Hibernated,
    Settings,
}

impl InternalPage {
    pub fn as_url(&self) -> String {
        match self {
            Self::Home => "aegis://home".to_string(),
            Self::HttpsWarning { target_url, .. } => {
                format!("aegis://https-warning?url={target_url}")
            }
            Self::Hibernated => "aegis://hibernated".to_string(),
            Self::Settings => "aegis://settings".to_string(),
        }
    }

    pub fn title(&self) -> &str {
        match self {
            Self::Home => "AegisLite",
            Self::HttpsWarning { .. } => "Connexion HTTP bloquée",
            Self::Hibernated => "Onglet hiberné",
            Self::Settings => "Paramètres",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TabSnapshot {
    pub url: String,
    pub title: String,
    pub scroll_y: i32,
    pub back_stack: Vec<String>,
    pub forward_stack: Vec<String>,
    pub blocked_count: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VideoTabInfo {
    pub source: String,
    pub title: String,
    pub is_local: bool,
    pub pip_active: bool,
}

#[derive(Debug, Clone)]
pub struct DetectedMediaStream {
    pub url: String,
    pub content_type: String,
    pub format_label: String,
}

#[derive(Debug, Clone)]
pub enum TabKind {
    Internal(InternalPage),
    WebActive {
        url: String,
        title: String,
        loading: bool,
        can_go_back: bool,
        can_go_forward: bool,
        last_active: Instant,
    },
    WebHibernated(TabSnapshot),
    NativeVideo(VideoTabInfo),
}

#[derive(Debug, Clone)]
pub struct TabModel {
    pub id: TabId,
    pub kind: TabKind,
    pub blocked_count: u64,
    pub detected_streams: Vec<DetectedMediaStream>,
}

impl TabModel {
    pub fn display_title(&self) -> &str {
        match &self.kind {
            TabKind::Internal(p) => p.title(),
            TabKind::WebActive { title, url, .. } => {
                if title.is_empty() {
                    url.as_str()
                } else {
                    title.as_str()
                }
            }
            TabKind::WebHibernated(snap) => {
                if snap.title.is_empty() {
                    snap.url.as_str()
                } else {
                    snap.title.as_str()
                }
            }
            TabKind::NativeVideo(v) => v.title.as_str(),
        }
    }

    pub fn address_bar_url(&self) -> String {
        match &self.kind {
            TabKind::Internal(p) => p.as_url(),
            TabKind::WebActive { url, .. } => url.clone(),
            TabKind::WebHibernated(snap) => snap.url.clone(),
            TabKind::NativeVideo(v) => v.source.clone(),
        }
    }

    pub fn is_hibernated(&self) -> bool {
        matches!(self.kind, TabKind::WebHibernated(_))
    }

    pub fn is_native_video(&self) -> bool {
        matches!(self.kind, TabKind::NativeVideo(_))
    }

    pub fn is_web_active(&self) -> bool {
        matches!(self.kind, TabKind::WebActive { .. })
    }
}

#[derive(Debug, Clone)]
pub struct TabSummary {
    pub id: TabId,
    pub title: String,
    pub url: String,
    pub is_active: bool,
    pub is_internal: bool,
    pub is_hibernated: bool,
    pub is_native_video: bool,
    pub loading: bool,
    pub blocked_count: u64,
    pub has_detected_stream: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClosedTabEntry {
    pub url: String,
    pub title: String,
    pub is_video: bool,
    pub is_local: bool,
}

const MAX_CLOSED_TABS: usize = 25;

#[derive(Debug)]
pub struct TabManager {
    next_id: TabId,
    tabs: Vec<TabModel>,
    active_id: Option<TabId>,
    closed_tabs: Vec<ClosedTabEntry>,
}

impl Default for TabManager {
    fn default() -> Self {
        Self::new()
    }
}

impl TabManager {
    pub fn new() -> Self {
        Self {
            next_id: 1,
            tabs: Vec::new(),
            active_id: None,
            closed_tabs: Vec::new(),
        }
    }

    pub fn open_internal(&mut self, page: InternalPage, activate: bool) -> TabId {
        let id = self.next_id;
        self.next_id += 1;
        self.tabs.push(TabModel {
            id,
            kind: TabKind::Internal(page),
            blocked_count: 0,
            detected_streams: Vec::new(),
        });
        if activate || self.active_id.is_none() {
            self.active_id = Some(id);
        }
        id
    }

    pub fn open_web(&mut self, url: String, activate: bool) -> TabId {
        let id = self.next_id;
        self.next_id += 1;
        self.tabs.push(TabModel {
            id,
            kind: TabKind::WebActive {
                url: url.clone(),
                title: url,
                loading: true,
                can_go_back: false,
                can_go_forward: false,
                last_active: Instant::now(),
            },
            blocked_count: 0,
            detected_streams: Vec::new(),
        });
        if activate || self.active_id.is_none() {
            self.active_id = Some(id);
        }
        id
    }

    pub fn open_video(
        &mut self,
        source: String,
        title: String,
        is_local: bool,
        activate: bool,
    ) -> TabId {
        let id = self.next_id;
        self.next_id += 1;
        self.tabs.push(TabModel {
            id,
            kind: TabKind::NativeVideo(VideoTabInfo {
                source,
                title,
                is_local,
                pip_active: false,
            }),
            blocked_count: 0,
            detected_streams: Vec::new(),
        });
        if activate || self.active_id.is_none() {
            self.active_id = Some(id);
        }
        id
    }

    pub fn active_id(&self) -> Option<TabId> {
        self.active_id
    }

    pub fn active_tab(&self) -> Option<&TabModel> {
        let id = self.active_id?;
        self.tabs.iter().find(|t| t.id == id)
    }

    pub fn get(&self, id: TabId) -> Option<&TabModel> {
        self.tabs.iter().find(|t| t.id == id)
    }

    pub fn get_mut(&mut self, id: TabId) -> Option<&mut TabModel> {
        self.tabs.iter_mut().find(|t| t.id == id)
    }

    pub fn set_active(&mut self, id: TabId) -> bool {
        if !self.tabs.iter().any(|t| t.id == id) {
            return false;
        }
        // Refresh last_active on previously active web tab before switching away.
        if let Some(prev_id) = self.active_id
            && let Some(prev) = self.tabs.iter_mut().find(|t| t.id == prev_id)
            && let TabKind::WebActive { last_active, .. } = &mut prev.kind
        {
            *last_active = Instant::now();
        }
        self.active_id = Some(id);
        if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == id)
            && let TabKind::WebActive { last_active, .. } = &mut tab.kind
        {
            *last_active = Instant::now();
        }
        true
    }

    pub fn close(&mut self, id: TabId) -> Option<TabModel> {
        let idx = self.tabs.iter().position(|t| t.id == id)?;
        let removed = self.tabs.remove(idx);
        let closed_entry = match &removed.kind {
            TabKind::WebActive { url, title, .. } if !url.is_empty() => Some(ClosedTabEntry {
                url: url.clone(),
                title: title.clone(),
                is_video: false,
                is_local: false,
            }),
            TabKind::WebHibernated(snap) if !snap.url.is_empty() => Some(ClosedTabEntry {
                url: snap.url.clone(),
                title: snap.title.clone(),
                is_video: false,
                is_local: false,
            }),
            TabKind::NativeVideo(v) if !v.source.is_empty() => Some(ClosedTabEntry {
                url: v.source.clone(),
                title: v.title.clone(),
                is_video: true,
                is_local: v.is_local,
            }),
            _ => None,
        };
        if let Some(entry) = closed_entry {
            if self.closed_tabs.len() >= MAX_CLOSED_TABS {
                self.closed_tabs.remove(0);
            }
            self.closed_tabs.push(entry);
        }
        if self.active_id == Some(id) {
            self.active_id = if self.tabs.is_empty() {
                None
            } else {
                let next_idx = idx.min(self.tabs.len() - 1);
                Some(self.tabs[next_idx].id)
            };
        }
        Some(removed)
    }

    pub fn pop_last_closed(&mut self) -> Option<ClosedTabEntry> {
        self.closed_tabs.pop()
    }

    pub fn clear_closed_history(&mut self) {
        self.closed_tabs.clear();
    }

    pub fn adjacent_tab_id(&self, forward: bool) -> Option<TabId> {
        if self.tabs.len() <= 1 {
            return self.active_id;
        }
        let cur_idx = self
            .active_id
            .and_then(|aid| self.tabs.iter().position(|t| t.id == aid))
            .unwrap_or(0);
        let next_idx = if forward {
            (cur_idx + 1) % self.tabs.len()
        } else if cur_idx == 0 {
            self.tabs.len() - 1
        } else {
            cur_idx - 1
        };
        Some(self.tabs[next_idx].id)
    }

    pub fn tab_id_at_index(&self, zero_based_idx: usize) -> Option<TabId> {
        self.tabs.get(zero_based_idx).map(|t| t.id)
    }

    pub fn last_tab_id(&self) -> Option<TabId> {
        self.tabs.last().map(|t| t.id)
    }

    pub fn active_index(&self) -> Option<usize> {
        let aid = self.active_id?;
        self.tabs.iter().position(|t| t.id == aid)
    }

    /// Transitions an active web tab into a minimal `WebHibernated` snapshot (< 1 KB in memory).
    pub fn hibernate(&mut self, id: TabId, scroll_y: i32) -> Option<TabSnapshot> {
        let tab = self.tabs.iter_mut().find(|t| t.id == id)?;
        if let TabKind::WebActive { url, title, .. } = &tab.kind {
            let snap = TabSnapshot {
                url: url.clone(),
                title: title.clone(),
                scroll_y,
                back_stack: Vec::new(),
                forward_stack: Vec::new(),
                blocked_count: tab.blocked_count,
            };
            tab.kind = TabKind::WebHibernated(snap.clone());
            tab.detected_streams.clear();
            Some(snap)
        } else {
            None
        }
    }

    /// Wakes a hibernated tab back into `WebActive` and returns its URL to navigate.
    pub fn wake(&mut self, id: TabId) -> Option<TabSnapshot> {
        let tab = self.tabs.iter_mut().find(|t| t.id == id)?;
        if let TabKind::WebHibernated(snap) = &tab.kind {
            let cloned = snap.clone();
            tab.kind = TabKind::WebActive {
                url: cloned.url.clone(),
                title: cloned.title.clone(),
                loading: true,
                can_go_back: false,
                can_go_forward: false,
                last_active: Instant::now(),
            };
            Some(cloned)
        } else {
            None
        }
    }

    /// Returns IDs of inactive web tabs eligible for hibernation after `timeout`.
    pub fn find_hibernatable_tabs(&self, timeout: Duration) -> Vec<TabId> {
        let now = Instant::now();
        self.tabs
            .iter()
            .filter(|t| Some(t.id) != self.active_id)
            .filter_map(|t| match &t.kind {
                TabKind::WebActive { last_active, .. }
                    if now.duration_since(*last_active) >= timeout =>
                {
                    Some(t.id)
                }
                _ => None,
            })
            .collect()
    }

    /// Returns all non-active `WebActive` tab IDs ordered oldest-first (for immediate/pressure hibernation).
    pub fn inactive_web_tabs_oldest_first(&self) -> Vec<TabId> {
        let mut list: Vec<(TabId, Instant)> = self
            .tabs
            .iter()
            .filter(|t| Some(t.id) != self.active_id)
            .filter_map(|t| match &t.kind {
                TabKind::WebActive { last_active, .. } => Some((t.id, *last_active)),
                _ => None,
            })
            .collect();
        list.sort_by_key(|(_, ts)| *ts);
        list.into_iter().map(|(id, _)| id).collect()
    }

    pub fn summaries(&self) -> Vec<TabSummary> {
        self.tabs
            .iter()
            .map(|t| {
                let loading = matches!(t.kind, TabKind::WebActive { loading: true, .. });
                TabSummary {
                    id: t.id,
                    title: t.display_title().to_string(),
                    url: t.address_bar_url(),
                    is_active: Some(t.id) == self.active_id,
                    is_internal: matches!(t.kind, TabKind::Internal(_)),
                    is_hibernated: t.is_hibernated(),
                    is_native_video: t.is_native_video(),
                    loading,
                    blocked_count: t.blocked_count,
                    has_detected_stream: !t.detected_streams.is_empty(),
                }
            })
            .collect()
    }

    pub fn count(&self) -> usize {
        self.tabs.len()
    }

    pub fn active_web_count(&self) -> usize {
        self.tabs.iter().filter(|t| t.is_web_active()).count()
    }

    pub fn hibernated_count(&self) -> usize {
        self.tabs.iter().filter(|t| t.is_hibernated()).count()
    }

    pub fn tab_ids(&self) -> Vec<TabId> {
        self.tabs.iter().map(|t| t.id).collect()
    }
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn tab_hibernation_and_wake_preserves_snapshot() {
        let mut mgr = TabManager::new();
        let t1 = mgr.open_web("https://example.org".to_string(), true);
        let t2 = mgr.open_internal(InternalPage::Home, true);
        assert_eq!(mgr.active_id(), Some(t2));
        assert_eq!(mgr.active_web_count(), 1);

        let snap = mgr.hibernate(t1, 420).expect("must hibernate t1");
        assert_eq!(snap.url, "https://example.org");
        assert_eq!(snap.scroll_y, 420);
        assert_eq!(mgr.hibernated_count(), 1);
        assert_eq!(mgr.active_web_count(), 0);

        let woken = mgr.wake(t1).expect("must wake t1");
        assert_eq!(woken.url, "https://example.org");
        assert_eq!(mgr.hibernated_count(), 0);
        assert_eq!(mgr.active_web_count(), 1);
    }

    #[test]
    fn tab_snapshot_footprint_is_under_1kb() {
        assert!(std::mem::size_of::<TabSnapshot>() < 1024);
        assert!(std::mem::size_of::<TabModel>() < 1024);
    }

    #[test]
    fn tab_summary_marks_internal_tabs_accurately() {
        let mut mgr = TabManager::new();
        let home_id = mgr.open_internal(InternalPage::Home, true);
        let web_id = mgr.open_web("https://example.org".to_string(), true);
        let summaries = mgr.summaries();
        let home = summaries.iter().find(|s| s.id == home_id).expect("home");
        let web = summaries.iter().find(|s| s.id == web_id).expect("web");
        assert!(home.is_internal);
        assert!(!web.is_internal);
    }

    #[test]
    fn tab_cycling_indexing_and_closed_history_work() {
        let mut mgr = TabManager::new();
        let t1 = mgr.open_web("https://one.example".to_string(), true);
        let t2 = mgr.open_web("https://two.example".to_string(), true);
        let t3 = mgr.open_web("https://three.example".to_string(), true);

        assert_eq!(mgr.active_id(), Some(t3));
        assert_eq!(mgr.adjacent_tab_id(true), Some(t1));
        assert_eq!(mgr.adjacent_tab_id(false), Some(t2));
        assert_eq!(mgr.tab_id_at_index(0), Some(t1));
        assert_eq!(mgr.last_tab_id(), Some(t3));

        mgr.close(t2);
        let reopened = mgr.pop_last_closed().expect("closed tab recorded");
        assert_eq!(reopened.url, "https://two.example");
        assert!(!reopened.is_video);
        assert!(mgr.pop_last_closed().is_none());
    }
}
