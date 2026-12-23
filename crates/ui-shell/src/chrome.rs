use crate::d2d::{
    AlignH, D2dResources, draw_h_line, draw_text, fill_rect, fill_round_rect, rect_f,
    stroke_round_rect,
};
use crate::theme;
use browser_core::{TabId, TabSummary};
use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;
use windows::Win32::Graphics::Direct2D::{ID2D1HwndRenderTarget, ID2D1SolidColorBrush};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChromeHit {
    ScrollTabsLeft,
    ScrollTabsRight,
    SelectTab(TabId),
    CloseTab(TabId),
    NewTab,
    RamBadge,
    Back,
    Forward,
    Reload,
    ShieldBtn,
    SwitchToMpv,
    OpenVideoFile,
    PurgeSession,
}

#[derive(Debug, Clone)]
pub struct ChromeHitBox {
    pub rect: D2D_RECT_F,
    pub hit: ChromeHit,
}

pub struct ChromeLayout {
    pub address_edit_rect: (i32, i32, i32, i32),
    pub hit_boxes: Vec<ChromeHitBox>,
    pub tab_bar_h: f32,
    pub toolbar_h: f32,
    pub chrome_h: f32,
    pub visible_tab_capacity: usize,
    pub clamped_scroll_offset: usize,
}

pub fn compute_layout(
    width: i32,
    dpi: u32,
    tabs: &[TabSummary],
    tab_scroll_offset: usize,
    has_stream_button: bool,
) -> ChromeLayout {
    let s = dpi as f32 / 96.0;
    let w = width as f32;
    let tab_bar_h = theme::TAB_BAR_H as f32 * s;
    let toolbar_h = theme::TOOLBAR_H as f32 * s;
    let chrome_h = tab_bar_h + toolbar_h;

    let mut hit_boxes = Vec::new();

    // Row 1: RAM badge on far right
    let ram_w = 108.0 * s;
    let ram_rc = rect_f(
        w - ram_w - 8.0 * s,
        5.0 * s,
        w - 8.0 * s,
        tab_bar_h - 5.0 * s,
    );
    hit_boxes.push(ChromeHitBox {
        rect: ram_rc,
        hit: ChromeHit::RamBadge,
    });

    // Tabs area on left of RAM badge with horizontal overflow scrolling
    let new_btn_w = 28.0 * s;
    let min_tab_w = 72.0 * s;
    let max_tab_w = 196.0 * s;
    let gap = 4.0 * s;
    let raw_avail_w = (ram_rc.left - new_btn_w - 18.0 * s).max(min_tab_w);
    let max_without_arrows = ((raw_avail_w + gap) / (min_tab_w + gap)).floor().max(1.0) as usize;
    let needs_scroll = tabs.len() > max_without_arrows;

    let scroll_btn_w = 22.0 * s;
    let mut tx = 8.0 * s;
    let tabs_avail_w = if needs_scroll {
        hit_boxes.push(ChromeHitBox {
            rect: rect_f(tx, 6.0 * s, tx + scroll_btn_w, tab_bar_h - 6.0 * s),
            hit: ChromeHit::ScrollTabsLeft,
        });
        tx += scroll_btn_w + gap;
        (raw_avail_w - (scroll_btn_w + gap) * 2.0).max(min_tab_w)
    } else {
        raw_avail_w
    };

    let visible_capacity = ((tabs_avail_w + gap) / (min_tab_w + gap)).floor().max(1.0) as usize;
    let max_offset = tabs.len().saturating_sub(visible_capacity);
    let clamped_offset = tab_scroll_offset.min(max_offset);
    let visible_tabs = &tabs[clamped_offset..(clamped_offset + visible_capacity).min(tabs.len())];
    let count = visible_tabs.len().max(1) as f32;
    let tab_w = ((tabs_avail_w - gap * (count - 1.0)) / count).clamp(min_tab_w, max_tab_w);

    for tab in visible_tabs {
        let close_w = 18.0 * s;
        let close_rc = rect_f(
            tx + tab_w - close_w - 4.0 * s,
            8.0 * s,
            tx + tab_w - 4.0 * s,
            tab_bar_h - 8.0 * s,
        );
        hit_boxes.push(ChromeHitBox {
            rect: close_rc,
            hit: ChromeHit::CloseTab(tab.id),
        });
        hit_boxes.push(ChromeHitBox {
            rect: rect_f(tx, 4.0 * s, tx + tab_w, tab_bar_h - 2.0 * s),
            hit: ChromeHit::SelectTab(tab.id),
        });
        tx += tab_w + gap;
    }

    if needs_scroll {
        hit_boxes.push(ChromeHitBox {
            rect: rect_f(tx, 6.0 * s, tx + scroll_btn_w, tab_bar_h - 6.0 * s),
            hit: ChromeHit::ScrollTabsRight,
        });
        tx += scroll_btn_w + gap;
    }

    // '+' New tab button
    hit_boxes.push(ChromeHitBox {
        rect: rect_f(
            tx + 2.0 * s,
            6.0 * s,
            tx + 2.0 * s + new_btn_w,
            tab_bar_h - 6.0 * s,
        ),
        hit: ChromeHit::NewTab,
    });

    // Row 2: Navigation & Shield controls
    let y0 = tab_bar_h + 6.0 * s;
    let y1 = chrome_h - 6.0 * s;
    let btn_w = 30.0 * s;

    let mut bx = 8.0 * s;
    for hit in [ChromeHit::Back, ChromeHit::Forward, ChromeHit::Reload] {
        hit_boxes.push(ChromeHitBox {
            rect: rect_f(bx, y0, bx + btn_w, y1),
            hit,
        });
        bx += btn_w + 4.0 * s;
    }

    // Shield pill
    let shield_w = 78.0 * s;
    hit_boxes.push(ChromeHitBox {
        rect: rect_f(bx + 2.0 * s, y0, bx + 2.0 * s + shield_w, y1),
        hit: ChromeHit::ShieldBtn,
    });
    bx += shield_w + 10.0 * s;

    // Right side toolbar buttons
    let mut rx = w - 8.0 * s;
    let purge_w = 64.0 * s;
    hit_boxes.push(ChromeHitBox {
        rect: rect_f(rx - purge_w, y0, rx, y1),
        hit: ChromeHit::PurgeSession,
    });
    rx -= purge_w + 6.0 * s;

    let video_w = 66.0 * s;
    hit_boxes.push(ChromeHitBox {
        rect: rect_f(rx - video_w, y0, rx, y1),
        hit: ChromeHit::OpenVideoFile,
    });
    rx -= video_w + 6.0 * s;

    if has_stream_button {
        let mpv_w = 78.0 * s;
        hit_boxes.push(ChromeHitBox {
            rect: rect_f(rx - mpv_w, y0, rx, y1),
            hit: ChromeHit::SwitchToMpv,
        });
        rx -= mpv_w + 6.0 * s;
    }

    let addr_left = bx as i32 + (8.0 * s) as i32;
    let addr_right = (rx as i32 - (8.0 * s) as i32).max(addr_left + 80);
    let addr_top = (y0 + 4.0 * s) as i32;
    let addr_h = ((y1 - y0) - 8.0 * s).max(16.0) as i32;

    ChromeLayout {
        address_edit_rect: (addr_left, addr_top, addr_right - addr_left, addr_h),
        hit_boxes,
        tab_bar_h,
        toolbar_h,
        chrome_h,
        visible_tab_capacity: visible_capacity,
        clamped_scroll_offset: clamped_offset,
    }
}

#[allow(clippy::too_many_arguments)]
pub fn paint_chrome(
    rt: &ID2D1HwndRenderTarget,
    brush: &ID2D1SolidColorBrush,
    res: &D2dResources,
    layout: &ChromeLayout,
    width: i32,
    dpi: u32,
    tabs: &[TabSummary],
    ram_mb: f64,
    total_blocked: u64,
    shield_secure: bool,
    ephemeral: bool,
    can_back: bool,
    can_fwd: bool,
) {
    let s = dpi as f32 / 96.0;
    let w = width as f32;

    fill_rect(
        rt,
        brush,
        rect_f(0.0, 0.0, w, layout.chrome_h),
        theme::BG_CHROME,
    );
    draw_h_line(
        rt,
        brush,
        0.0,
        layout.chrome_h - 1.0,
        w,
        1.0,
        theme::BORDER_SUBTLE,
    );

    // Paint tabs & top bar buttons
    for hb in &layout.hit_boxes {
        match &hb.hit {
            ChromeHit::ScrollTabsLeft => {
                fill_round_rect(rt, brush, hb.rect, 5.0, theme::BG_SURFACE);
                draw_text(
                    rt,
                    brush,
                    &res.font_bold,
                    "‹",
                    hb.rect,
                    if layout.clamped_scroll_offset > 0 {
                        theme::TEXT_PRIMARY
                    } else {
                        theme::TEXT_MUTED
                    },
                    AlignH::Center,
                    true,
                );
            }
            ChromeHit::ScrollTabsRight => {
                fill_round_rect(rt, brush, hb.rect, 5.0, theme::BG_SURFACE);
                let has_more =
                    layout.clamped_scroll_offset + layout.visible_tab_capacity < tabs.len();
                draw_text(
                    rt,
                    brush,
                    &res.font_bold,
                    "›",
                    hb.rect,
                    if has_more {
                        theme::TEXT_PRIMARY
                    } else {
                        theme::TEXT_MUTED
                    },
                    AlignH::Center,
                    true,
                );
            }
            ChromeHit::SelectTab(id) => {
                if let Some(tab) = tabs.iter().find(|t| t.id == *id) {
                    let bg = if tab.is_active {
                        theme::BG_SURFACE
                    } else {
                        theme::BG_CHROME
                    };
                    fill_round_rect(rt, brush, hb.rect, 6.0, bg);
                    if tab.is_active {
                        stroke_round_rect(rt, brush, hb.rect, 6.0, 1.0, theme::BORDER_SUBTLE);
                    }
                    let prefix = if tab.is_hibernated {
                        "ZZZ "
                    } else if tab.is_native_video {
                        "MPV "
                    } else if tab.loading {
                        "... "
                    } else {
                        ""
                    };
                    let title_color = if tab.is_hibernated {
                        theme::TEXT_MUTED
                    } else if tab.is_native_video {
                        theme::VIDEO_PURPLE
                    } else if tab.is_active {
                        theme::TEXT_PRIMARY
                    } else {
                        theme::TEXT_MUTED
                    };
                    let label = format!("{prefix}{}", tab.title);
                    let text_rc = rect_f(
                        hb.rect.left + 8.0 * s,
                        hb.rect.top,
                        hb.rect.right - 22.0 * s,
                        hb.rect.bottom,
                    );
                    draw_text(
                        rt,
                        brush,
                        &res.font_small,
                        &label,
                        text_rc,
                        title_color,
                        AlignH::Left,
                        true,
                    );
                }
            }
            ChromeHit::CloseTab(_) => {
                draw_text(
                    rt,
                    brush,
                    &res.font_small,
                    "×",
                    hb.rect,
                    theme::TEXT_MUTED,
                    AlignH::Center,
                    true,
                );
            }
            ChromeHit::NewTab => {
                fill_round_rect(rt, brush, hb.rect, 5.0, theme::BG_SURFACE);
                draw_text(
                    rt,
                    brush,
                    &res.font_bold,
                    "+",
                    hb.rect,
                    theme::TEXT_PRIMARY,
                    AlignH::Center,
                    true,
                );
            }
            ChromeHit::RamBadge => {
                let ram_color = if ram_mb < 80.0 {
                    theme::SHIELD_GREEN
                } else if ram_mb < 350.0 {
                    theme::ACCENT_CYAN
                } else {
                    theme::SHIELD_AMBER
                };
                fill_round_rect(rt, brush, hb.rect, 6.0, theme::BG_SURFACE);
                stroke_round_rect(rt, brush, hb.rect, 6.0, 1.0, theme::BORDER_SUBTLE);
                let txt = format!("RAM {ram_mb:.0} Mo");
                draw_text(
                    rt,
                    brush,
                    &res.font_small,
                    &txt,
                    hb.rect,
                    ram_color,
                    AlignH::Center,
                    true,
                );
            }
            ChromeHit::Back => {
                fill_round_rect(rt, brush, hb.rect, 6.0, theme::BG_SURFACE);
                draw_text(
                    rt,
                    brush,
                    &res.font_bold,
                    "<",
                    hb.rect,
                    if can_back {
                        theme::TEXT_PRIMARY
                    } else {
                        theme::TEXT_MUTED
                    },
                    AlignH::Center,
                    true,
                );
            }
            ChromeHit::Forward => {
                fill_round_rect(rt, brush, hb.rect, 6.0, theme::BG_SURFACE);
                draw_text(
                    rt,
                    brush,
                    &res.font_bold,
                    ">",
                    hb.rect,
                    if can_fwd {
                        theme::TEXT_PRIMARY
                    } else {
                        theme::TEXT_MUTED
                    },
                    AlignH::Center,
                    true,
                );
            }
            ChromeHit::Reload => {
                fill_round_rect(rt, brush, hb.rect, 6.0, theme::BG_SURFACE);
                draw_text(
                    rt,
                    brush,
                    &res.font_bold,
                    "↻",
                    hb.rect,
                    theme::TEXT_PRIMARY,
                    AlignH::Center,
                    true,
                );
            }
            ChromeHit::ShieldBtn => {
                fill_round_rect(rt, brush, hb.rect, 6.0, theme::BG_SURFACE);
                let col = if shield_secure {
                    theme::SHIELD_GREEN
                } else {
                    theme::SHIELD_AMBER
                };
                stroke_round_rect(rt, brush, hb.rect, 6.0, 1.0, col);
                let txt = if total_blocked > 0 {
                    format!("🛡 {total_blocked}")
                } else {
                    "🛡 Protégé".to_string()
                };
                draw_text(
                    rt,
                    brush,
                    &res.font_small,
                    &txt,
                    hb.rect,
                    col,
                    AlignH::Center,
                    true,
                );
            }
            ChromeHit::SwitchToMpv => {
                fill_round_rect(rt, brush, hb.rect, 6.0, theme::VIDEO_PURPLE);
                draw_text(
                    rt,
                    brush,
                    &res.font_small,
                    "▶ MPV",
                    hb.rect,
                    theme::TEXT_PRIMARY,
                    AlignH::Center,
                    true,
                );
            }
            ChromeHit::OpenVideoFile => {
                fill_round_rect(rt, brush, hb.rect, 6.0, theme::BG_SURFACE);
                stroke_round_rect(rt, brush, hb.rect, 6.0, 1.0, theme::BORDER_SUBTLE);
                draw_text(
                    rt,
                    brush,
                    &res.font_small,
                    "Vidéo",
                    hb.rect,
                    theme::ACCENT_CYAN,
                    AlignH::Center,
                    true,
                );
            }
            ChromeHit::PurgeSession => {
                fill_round_rect(rt, brush, hb.rect, 6.0, theme::BG_SURFACE);
                let label = if ephemeral { "Éphém." } else { "Purger" };
                let col = if ephemeral {
                    theme::VIDEO_PURPLE
                } else {
                    theme::TEXT_MUTED
                };
                stroke_round_rect(rt, brush, hb.rect, 6.0, 1.0, theme::BORDER_SUBTLE);
                draw_text(
                    rt,
                    brush,
                    &res.font_small,
                    label,
                    hb.rect,
                    col,
                    AlignH::Center,
                    true,
                );
            }
        }
    }

    // Address bar pill container drawn around the native Win32 EDIT control
    let (ax, ay, aw, ah) = layout.address_edit_rect;
    let addr_box = rect_f(
        ax as f32 - 8.0 * s,
        ay as f32 - 4.0 * s,
        (ax + aw) as f32 + 8.0 * s,
        (ay + ah) as f32 + 4.0 * s,
    );
    fill_round_rect(rt, brush, addr_box, 8.0, theme::BG_INPUT);
    stroke_round_rect(rt, brush, addr_box, 8.0, 1.0, theme::BORDER_SUBTLE);
}

pub fn hit_test_chrome(layout: &ChromeLayout, x: f32, y: f32) -> Option<ChromeHit> {
    // Check specific child hits (CloseTab before SelectTab because they overlap)
    for hb in &layout.hit_boxes {
        if x >= hb.rect.left && x <= hb.rect.right && y >= hb.rect.top && y <= hb.rect.bottom {
            return Some(hb.hit.clone());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dummy_tabs(n: usize) -> Vec<TabSummary> {
        (1..=n)
            .map(|i| TabSummary {
                id: i as u64,
                title: format!("Tab {i}"),
                url: format!("https://tab{i}.example"),
                is_active: i == 1,
                is_internal: false,
                is_hibernated: false,
                is_native_video: false,
                loading: false,
                blocked_count: 0,
                has_detected_stream: false,
            })
            .collect()
    }

    #[test]
    fn overflow_tab_bar_adds_scroll_controls_and_reaches_last_tab() {
        let tabs = dummy_tabs(20);
        let layout = compute_layout(800, 96, &tabs, 0, false);
        assert!(
            layout
                .hit_boxes
                .iter()
                .any(|h| h.hit == ChromeHit::ScrollTabsLeft)
        );
        assert!(
            layout
                .hit_boxes
                .iter()
                .any(|h| h.hit == ChromeHit::ScrollTabsRight)
        );
        assert!(layout.visible_tab_capacity < 20);

        // Scrolling to the end must make tab #20 visible and clickable
        let end_layout = compute_layout(800, 96, &tabs, 99, false);
        assert!(
            end_layout
                .hit_boxes
                .iter()
                .any(|h| h.hit == ChromeHit::SelectTab(20))
        );
    }
}
