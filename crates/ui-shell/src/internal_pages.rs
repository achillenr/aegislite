use crate::d2d::{
    AlignH, D2dResources, draw_text, fill_rect, fill_round_rect, rect_f, stroke_round_rect,
};
use crate::theme;
use browser_core::{AppConfig, Bookmark, InternalPage, TabId};
use net_shield::ShieldStatsSnapshot;
use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;
use windows::Win32::Graphics::Direct2D::{ID2D1HwndRenderTarget, ID2D1SolidColorBrush};

#[derive(Debug, Clone)]
pub enum InternalAction {
    OpenVideoPicker,
    HibernateAll,
    OpenRamPopup,
    ProceedHttpOnce { tab_id: TabId, http_url: String },
    GoSafeHome(TabId),
    WakeTab(TabId),
    OpenBookmark(String),
    CycleSearchEngine,
    CycleDohProvider,
    ToggleStripTracking,
    CycleHibernationTimeout,
    CycleRamThreshold,
    ToggleRestoreSession,
}

#[derive(Debug, Clone)]
pub struct InternalHitBox {
    pub rect: D2D_RECT_F,
    pub action: InternalAction,
}

#[allow(clippy::too_many_arguments)]
pub fn paint_internal_page(
    rt: &ID2D1HwndRenderTarget,
    brush: &ID2D1SolidColorBrush,
    res: &D2dResources,
    vp: D2D_RECT_F,
    dpi: u32,
    tab_id: TabId,
    page: &InternalPage,
    cfg: &AppConfig,
    stats: &ShieldStatsSnapshot,
    adblock_rules: usize,
    ram_mb: f64,
    ephemeral: bool,
    bookmarks: &[Bookmark],
    recent_downloads: &[String],
) -> Vec<InternalHitBox> {
    let s = dpi as f32 / 96.0;
    fill_rect(rt, brush, vp, theme::BG_ROOT);

    let cx = (vp.left + vp.right) * 0.5;
    let cy = vp.top + 56.0 * s;
    let mut hits = Vec::new();

    match page {
        InternalPage::Home => {
            let card_w = (680.0 * s).min(vp.right - vp.left - 48.0 * s);
            let left = cx - card_w * 0.5;
            let right = cx + card_w * 0.5;

            draw_text(
                rt,
                brush,
                &res.font_title,
                "AegisLite",
                rect_f(left, cy, right, cy + 36.0 * s),
                theme::TEXT_PRIMARY,
                AlignH::Center,
                true,
            );
            let subtitle = if ephemeral {
                "Session Éphémère Active • Zéro télémétrie • RAM minimale"
            } else {
                "Navigateur Windows Hybride • Zéro télémétrie • Lecteur Vidéo Natif libmpv"
            };
            draw_text(
                rt,
                brush,
                &res.font_regular,
                subtitle,
                rect_f(left, cy + 38.0 * s, right, cy + 64.0 * s),
                theme::ACCENT_CYAN,
                AlignH::Center,
                true,
            );

            // Shield status card
            let box1 = rect_f(left, cy + 84.0 * s, right, cy + 196.0 * s);
            fill_round_rect(rt, brush, box1, 10.0, theme::BG_SURFACE);
            stroke_round_rect(rt, brush, box1, 10.0, 1.0, theme::BORDER_SUBTLE);

            let doh_txt = if cfg.doh_enabled {
                cfg.doh_provider.display_name()
            } else {
                "Désactivé"
            };
            let status_lines = format!(
                "Bouclier Réseau : DoH {doh_txt} | HTTPS-Only: {} | Anti-Fingerprint: {}\n\
                 Règles Adblock chargées : {} | Pubs bloquées : {} | Télémétrie bloquée : {}\n\
                 Connexions externes ouvertes : {} | RAM Shell : {:.1} Mo",
                if cfg.https_only { "Strict" } else { "Souple" },
                if cfg.anti_fingerprint_enabled {
                    "Actif"
                } else {
                    "Inactif"
                },
                adblock_rules,
                stats.blocked_ads,
                stats.blocked_telemetry,
                stats.external_connections_opened,
                ram_mb,
            );
            draw_text(
                rt,
                brush,
                &res.font_regular,
                &status_lines,
                rect_f(
                    box1.left + 18.0 * s,
                    box1.top + 14.0 * s,
                    box1.right - 18.0 * s,
                    box1.bottom - 14.0 * s,
                ),
                theme::TEXT_PRIMARY,
                AlignH::Left,
                true,
            );

            // Action buttons row
            let btn_y0 = box1.bottom + 20.0 * s;
            let btn_y1 = btn_y0 + 42.0 * s;
            let gap = 12.0 * s;
            let bw = (card_w - gap * 2.0) / 3.0;

            let b1 = rect_f(left, btn_y0, left + bw, btn_y1);
            fill_round_rect(rt, brush, b1, 8.0, theme::VIDEO_PURPLE);
            draw_text(
                rt,
                brush,
                &res.font_bold,
                "Ouvrir vidéo (libmpv)",
                b1,
                theme::TEXT_PRIMARY,
                AlignH::Center,
                true,
            );
            hits.push(InternalHitBox {
                rect: b1,
                action: InternalAction::OpenVideoPicker,
            });

            let b2 = rect_f(b1.right + gap, btn_y0, b1.right + gap + bw, btn_y1);
            fill_round_rect(rt, brush, b2, 8.0, theme::BG_SURFACE);
            stroke_round_rect(rt, brush, b2, 8.0, 1.0, theme::BORDER_SUBTLE);
            draw_text(
                rt,
                brush,
                &res.font_bold,
                "Moniteur RAM (:ram)",
                b2,
                theme::ACCENT_CYAN,
                AlignH::Center,
                true,
            );
            hits.push(InternalHitBox {
                rect: b2,
                action: InternalAction::OpenRamPopup,
            });

            let b3 = rect_f(b2.right + gap, btn_y0, right, btn_y1);
            fill_round_rect(rt, brush, b3, 8.0, theme::BG_SURFACE);
            stroke_round_rect(rt, brush, b3, 8.0, 1.0, theme::BORDER_SUBTLE);
            draw_text(
                rt,
                brush,
                &res.font_bold,
                "Hiberner inactifs",
                b3,
                theme::TEXT_PRIMARY,
                AlignH::Center,
                true,
            );
            hits.push(InternalHitBox {
                rect: b3,
                action: InternalAction::HibernateAll,
            });

            let hints = "Raccourcis : Ctrl+T nouvel onglet • Ctrl+Tab naviguer • Ctrl+Shift+T rouvrir • Ctrl+F rechercher • Ctrl+D favori • Ctrl+L adresse • Alt+P PiP\nGlissez-déposez un fichier MP4, MKV, WebM (AV1), AVI ou MOV directement dans la fenêtre pour le lire sans moteur web.";
            draw_text(
                rt,
                brush,
                &res.font_small,
                hints,
                rect_f(left, btn_y1 + 24.0 * s, right, btn_y1 + 88.0 * s),
                theme::TEXT_MUTED,
                AlignH::Center,
                false,
            );

            // Optional bookmarks quick-access strip (only populated in persistent mode)
            if !bookmarks.is_empty() {
                let mut by = btn_y1 + 96.0 * s;
                draw_text(
                    rt,
                    brush,
                    &res.font_small,
                    "Favoris :",
                    rect_f(left, by, right, by + 20.0 * s),
                    theme::ACCENT_CYAN,
                    AlignH::Left,
                    true,
                );
                by += 24.0 * s;
                let max_bm = bookmarks.len().min(4);
                let bm_w = (card_w - gap * (max_bm.saturating_sub(1) as f32)) / max_bm as f32;
                for (i, bm) in bookmarks.iter().take(4).enumerate() {
                    let bx = left + i as f32 * (bm_w + gap);
                    let brc = rect_f(bx, by, bx + bm_w, by + 32.0 * s);
                    fill_round_rect(rt, brush, brc, 6.0, theme::BG_SURFACE);
                    stroke_round_rect(rt, brush, brc, 6.0, 1.0, theme::BORDER_SUBTLE);
                    let lbl = if bm.title.is_empty() {
                        &bm.url
                    } else {
                        &bm.title
                    };
                    draw_text(
                        rt,
                        brush,
                        &res.font_small,
                        lbl,
                        rect_f(brc.left + 8.0 * s, brc.top, brc.right - 8.0 * s, brc.bottom),
                        theme::TEXT_PRIMARY,
                        AlignH::Center,
                        true,
                    );
                    hits.push(InternalHitBox {
                        rect: brc,
                        action: InternalAction::OpenBookmark(bm.url.clone()),
                    });
                }
            }

            if let Some(last_dl) = recent_downloads.last() {
                let dl_y = vp.bottom - 34.0 * s;
                draw_text(
                    rt,
                    brush,
                    &res.font_small,
                    &format!("Dernier téléchargement : {last_dl}"),
                    rect_f(left, dl_y, right, dl_y + 24.0 * s),
                    theme::SHIELD_GREEN,
                    AlignH::Center,
                    true,
                );
            }
        }
        InternalPage::HttpsWarning {
            target_url,
            original_http_url,
            reason,
        } => {
            let card_w = (560.0 * s).min(vp.right - vp.left - 48.0 * s);
            let left = cx - card_w * 0.5;
            let right = cx + card_w * 0.5;
            let card = rect_f(left, cy + 20.0 * s, right, cy + 260.0 * s);
            fill_round_rect(rt, brush, card, 10.0, theme::BG_SURFACE);
            stroke_round_rect(rt, brush, card, 10.0, 1.5, theme::SHIELD_AMBER);

            draw_text(
                rt,
                brush,
                &res.font_title,
                "Connexion HTTPS impossible",
                rect_f(
                    left + 20.0 * s,
                    card.top + 16.0 * s,
                    right - 20.0 * s,
                    card.top + 54.0 * s,
                ),
                theme::SHIELD_AMBER,
                AlignH::Left,
                true,
            );
            let body = format!(
                "Le mode HTTPS-Only strict a tenté de sécuriser {original_http_url} vers {target_url}, mais a échoué ({reason}).\n\nContinuer en HTTP expose le trafic en clair sur le réseau."
            );
            draw_text(
                rt,
                brush,
                &res.font_regular,
                &body,
                rect_f(
                    left + 20.0 * s,
                    card.top + 62.0 * s,
                    right - 20.0 * s,
                    card.top + 168.0 * s,
                ),
                theme::TEXT_PRIMARY,
                AlignH::Left,
                false,
            );

            let safe_btn = rect_f(
                left + 20.0 * s,
                card.bottom - 56.0 * s,
                left + 220.0 * s,
                card.bottom - 18.0 * s,
            );
            fill_round_rect(rt, brush, safe_btn, 6.0, theme::SHIELD_GREEN);
            draw_text(
                rt,
                brush,
                &res.font_bold,
                "Retour en sécurité",
                safe_btn,
                theme::BG_ROOT,
                AlignH::Center,
                true,
            );
            hits.push(InternalHitBox {
                rect: safe_btn,
                action: InternalAction::GoSafeHome(tab_id),
            });

            let http_btn = rect_f(
                left + 236.0 * s,
                card.bottom - 56.0 * s,
                right - 20.0 * s,
                card.bottom - 18.0 * s,
            );
            fill_round_rect(rt, brush, http_btn, 6.0, theme::BG_INPUT);
            stroke_round_rect(rt, brush, http_btn, 6.0, 1.0, theme::SHIELD_AMBER);
            draw_text(
                rt,
                brush,
                &res.font_small,
                "Continuer en HTTP (exception)",
                http_btn,
                theme::SHIELD_AMBER,
                AlignH::Center,
                true,
            );
            hits.push(InternalHitBox {
                rect: http_btn,
                action: InternalAction::ProceedHttpOnce {
                    tab_id,
                    http_url: original_http_url.clone(),
                },
            });
        }
        InternalPage::Hibernated => {
            let btn = rect_f(
                cx - 120.0 * s,
                cy + 80.0 * s,
                cx + 120.0 * s,
                cy + 122.0 * s,
            );
            fill_round_rect(rt, brush, btn, 8.0, theme::ACCENT_CYAN);
            draw_text(
                rt,
                brush,
                &res.font_bold,
                "Réveiller cet onglet",
                btn,
                theme::BG_ROOT,
                AlignH::Center,
                true,
            );
            hits.push(InternalHitBox {
                rect: btn,
                action: InternalAction::WakeTab(tab_id),
            });
        }
        InternalPage::Settings => {
            let card_w = (640.0 * s).min(vp.right - vp.left - 48.0 * s);
            let left = cx - card_w * 0.5;
            let right = cx + card_w * 0.5;
            let card = rect_f(left, cy, right, cy + 370.0 * s);
            fill_round_rect(rt, brush, card, 10.0, theme::BG_SURFACE);
            stroke_round_rect(rt, brush, card, 10.0, 1.0, theme::BORDER_SUBTLE);

            draw_text(
                rt,
                brush,
                &res.font_title,
                "Paramètres AegisLite (cliquer pour modifier)",
                rect_f(
                    left + 20.0 * s,
                    card.top + 14.0 * s,
                    right - 20.0 * s,
                    card.top + 48.0 * s,
                ),
                theme::ACCENT_CYAN,
                AlignH::Left,
                true,
            );

            let rows: Vec<(String, InternalAction)> = vec![
                (
                    format!(
                        "Moteur de recherche : {}  [Changer]",
                        cfg.search_engine.display_name()
                    ),
                    InternalAction::CycleSearchEngine,
                ),
                (
                    format!(
                        "Fournisseur DoH : {}  [Changer]",
                        cfg.doh_provider.display_name()
                    ),
                    InternalAction::CycleDohProvider,
                ),
                (
                    format!(
                        "Nettoyage paramètres tracking URL : {}  [Basculer]",
                        if cfg.strip_tracking_params {
                            "Actif"
                        } else {
                            "Inactif"
                        }
                    ),
                    InternalAction::ToggleStripTracking,
                ),
                (
                    format!(
                        "Hibernation auto : {} s  [Changer]",
                        cfg.hibernation_timeout_secs
                    ),
                    InternalAction::CycleHibernationTimeout,
                ),
                (
                    format!(
                        "Seuil pression RAM : {} Mo  [Changer]",
                        cfg.ram_pressure_threshold_mb
                    ),
                    InternalAction::CycleRamThreshold,
                ),
                (
                    format!(
                        "Restaurer la session précédente (hors --ephemeral) : {}  [Basculer]",
                        if cfg.restore_session {
                            "Actif"
                        } else {
                            "Inactif"
                        }
                    ),
                    InternalAction::ToggleRestoreSession,
                ),
            ];

            let mut ry = card.top + 60.0 * s;
            for (label, action) in rows {
                let rrc = rect_f(left + 20.0 * s, ry, right - 20.0 * s, ry + 34.0 * s);
                fill_round_rect(rt, brush, rrc, 6.0, theme::BG_INPUT);
                stroke_round_rect(rt, brush, rrc, 6.0, 1.0, theme::BORDER_SUBTLE);
                draw_text(
                    rt,
                    brush,
                    &res.font_regular,
                    &label,
                    rect_f(
                        rrc.left + 12.0 * s,
                        rrc.top,
                        rrc.right - 12.0 * s,
                        rrc.bottom,
                    ),
                    theme::TEXT_PRIMARY,
                    AlignH::Left,
                    true,
                );
                hits.push(InternalHitBox { rect: rrc, action });
                ry += 42.0 * s;
            }

            let footer = format!(
                "Décodeur vidéo : {} (cache {} MiB) • Commandes : :ram, :clear, :hibernate, :shield, :bookmark, :video <chemin>",
                cfg.video_hwdec, cfg.video_demuxer_max_mb
            );
            draw_text(
                rt,
                brush,
                &res.font_small,
                &footer,
                rect_f(
                    left + 20.0 * s,
                    ry + 6.0 * s,
                    right - 20.0 * s,
                    card.bottom - 10.0 * s,
                ),
                theme::TEXT_MUTED,
                AlignH::Left,
                true,
            );
        }
    }

    hits
}
