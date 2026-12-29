use crate::d2d::{measure_text, FontWeight, Painter, TextAlign};
use chrono::{Datelike, Duration, Local, NaiveDate};
use do_core::config::{AppConfig, BoxSpec, BoxViewMode, MetricStyle, MonitorGroup, MonitorMetricMeta};
use do_core::desktop_model::{is_image_file_path, DesktopItem};
use do_core::i18n::{self, tr};
use do_core::note_store::NoteItem;
use do_core::palette::{self, AdaptiveColors, Palette, Rgba};
use do_core::todo_store::TodoItem;
use do_services::holiday;
use do_services::icons;
use do_services::lunar;
use do_services::monitor::{self, MonitorSnapshot};
use do_services::weather::WeatherReport;
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone, Copy)]
pub struct RectF {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl RectF {
    pub fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    pub fn contains(&self, px: f32, py: f32) -> bool {
        px >= self.x && px <= self.x + self.w && py >= self.y && py <= self.y + self.h
    }
}

/// Resolves a widget's rendered `(x, y)` in overlay-local DIP coordinates using smart edge
/// anchoring (`"tl"`, `"tr"`, `"bl"`, `"br"`) when anchored to the primary work area, or
/// free virtual-screen ratio (`"free"` / `""`) for centered or secondary-monitor placements.
/// Always performs a **non-destructive render-only clamp** to the full virtual screen so
/// temporary resolution drops (e.g. 4K -> 2K fullscreen games) never corrupt saved configs.
#[allow(clippy::too_many_arguments)]
pub fn resolve_anchored_pos(
    anchor: &str,
    margin_x: f64,
    margin_y: f64,
    x_ratio: f64,
    y_ratio: f64,
    w: f32,
    h: f32,
    screen_w: f32,
    screen_h: f32,
    wa: RectF,
) -> (f32, f32) {
    let wa_right = wa.x + wa.w;
    let wa_bottom = wa.y + wa.h;
    let mx = margin_x.max(0.0) as f32;
    let my = margin_y.max(0.0) as f32;
    let (raw_x, raw_y) = match anchor {
        "tl" => (wa.x + mx, wa.y + my),
        "tr" => (wa_right - w - mx, wa.y + my),
        "bl" => (wa.x + mx, wa_bottom - h - my),
        "br" => (wa_right - w - mx, wa_bottom - h - my),
        _ => ((x_ratio as f32) * screen_w, (y_ratio as f32) * screen_h),
    };
    let max_x = (screen_w - w).max(0.0);
    let max_y = (screen_h - h).max(0.0);
    (raw_x.clamp(0.0, max_x), raw_y.clamp(0.0, max_y))
}

/// Detects whether a manually dropped widget rectangle lies near an edge/corner of the primary
/// work area. Panels dragged onto a secondary monitor (outside `wa`) receive `"free"` so they
/// are never pulled back to the primary display.
pub fn detect_edge_anchor(rect: RectF, wa: RectF) -> (String, f64, f64) {
    let wa_right = wa.x + wa.w;
    let wa_bottom = wa.y + wa.h;
    let cx = rect.x + rect.w * 0.5;
    let cy = rect.y + rect.h * 0.5;
    // Secondary monitor or completely outside primary work area -> free virtual coordinates
    if cx < wa.x || cx > wa_right || cy < wa.y || cy > wa_bottom {
        return ("free".to_string(), 0.0, 0.0);
    }

    let dist_left = (rect.x - wa.x).max(0.0);
    let dist_right = (wa_right - (rect.x + rect.w)).max(0.0);
    let dist_top = (rect.y - wa.y).max(0.0);
    let dist_bottom = (wa_bottom - (rect.y + rect.h)).max(0.0);

    let snap_x = 120.0f32;
    let snap_y = 120.0f32;
    let near_h = dist_left <= snap_x || dist_right <= snap_x;
    let near_v = dist_top <= snap_y || dist_bottom <= snap_y;

    if !near_h && !near_v {
        return ("free".to_string(), 0.0, 0.0);
    }

    let is_right = dist_right < dist_left;
    let is_bottom = dist_bottom < dist_top;
    let anchor = match (is_right, is_bottom) {
        (false, false) => "tl",
        (true, false) => "tr",
        (false, true) => "bl",
        (true, true) => "br",
    };
    let mx = if is_right { dist_right } else { dist_left };
    let my = if is_bottom { dist_bottom } else { dist_top };
    (anchor.to_string(), mx.round() as f64, my.round() as f64)
}

// =========================================================================
// GridBox Layout & Rendering (`Ui/GridBox.cs` + `Ui/ItemTile.cs`)
// =========================================================================

pub const BOX_PAD: f32 = 12.0;
pub const BOX_TITLE_H: f32 = 28.0;
pub const BOX_TAB_H: f32 = 26.0;
pub const BOX_CELL_GAP: f32 = 6.0;
pub const BOX_ROLL_H: f32 = 7.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TitleBtnKind {
    Fold,
    Dock,
    Lock,
    ViewMode,
    QuickReminder,
    Cleaner,
    Search,
    WallPin,
    WallRandom,
    WallNext,
    WallPrev,
}

#[derive(Debug, Clone)]
pub struct BoxRuntimeState {
    pub rect: RectF,
    pub scroll_y: f32,
    pub max_scroll: f32,
    pub scroll_pip_alpha: f32,
    pub rolled: bool,
    pub left_at: Option<std::time::Instant>,
    pub drop_hover: bool,
    pub hovered_tile: Option<usize>,
    pub hovered_title_btn: Option<TitleBtnKind>,
    pub last_clicked_idx: Option<usize>,
    pub selected_paths: HashSet<String>,
    pub marquee: Option<RectF>,
    pub tab_rects: Vec<(String, RectF)>,
    pub title_btns: Vec<(TitleBtnKind, RectF, bool)>, // (kind, rect, dimmed)
    pub tile_rects: Vec<(usize, RectF)>,
    pub adaptive_luma: f64,
}

impl Default for BoxRuntimeState {
    fn default() -> Self {
        Self {
            rect: RectF::new(16.0, 16.0, 336.0, 260.0),
            scroll_y: 0.0,
            max_scroll: 0.0,
            scroll_pip_alpha: 0.0,
            rolled: false,
            left_at: None,
            drop_hover: false,
            hovered_tile: None,
            hovered_title_btn: None,
            last_clicked_idx: None,
            selected_paths: HashSet::new(),
            marquee: None,
            tab_rects: Vec::new(),
            title_btns: Vec::new(),
            tile_rects: Vec::new(),
            adaptive_luma: -1.0,
        }
    }
}

pub const DETAILS_HEADER_H: f32 = 22.0;
pub const DETAILS_ROW_H: f32 = 26.0;

pub fn is_details_view(item_view: &str) -> bool {
    BoxViewMode::from_str_lossy(item_view) == BoxViewMode::Details
}

pub fn view_mode_from_str(item_view: &str) -> BoxViewMode {
    BoxViewMode::from_str_lossy(item_view)
}

pub fn format_item_size(size: u64, is_dir: bool) -> String {
    if is_dir {
        return i18n::tr("文件夹", "Folder").to_string();
    }
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    const TB: f64 = GB * 1024.0;
    let s = size as f64;
    if size < 1024 {
        format!("{size} B")
    } else if s < MB {
        format!("{:.1} KB", s / KB)
    } else if s < GB {
        format!("{:.1} MB", s / MB)
    } else if s < TB {
        format!("{:.2} GB", s / GB)
    } else {
        format!("{:.2} TB", s / TB)
    }
}

pub fn details_column_widths(view_w: f32) -> (f32, f32, f32) {
    if view_w >= 280.0 {
        let date_w = 104.0f32;
        let size_w = 66.0f32;
        let name_w = (view_w - date_w - size_w - 8.0).max(80.0);
        (name_w, size_w, date_w)
    } else {
        let date_w = (view_w * 0.34).clamp(62.0, 96.0);
        let size_w = (view_w * 0.22).clamp(46.0, 62.0);
        let name_w = (view_w - date_w - size_w - 6.0).max(48.0);
        (name_w, size_w, date_w)
    }
}

pub fn effective_icon_px(icon_size: i32, icon_scale: f64) -> f32 {
    ((icon_size.clamp(16, 96) as f32) * (icon_scale as f32).clamp(0.8, 2.5)).clamp(16.0, 160.0)
}

pub fn tile_metrics(icon_size: i32, icon_scale: f64) -> (f32, f32, f32) {
    let icon = effective_icon_px(icon_size, icon_scale);
    let min_w = (icon + 26.0).max(70.0);
    let max_w = (min_w + 20.0).max(108.0);
    let tile_h = (icon + 34.0).max(58.0);
    (min_w, max_w, tile_h)
}

/// Returns `(min_card_w, thumb_box_h, total_card_h)` for `BoxViewMode::Preview`.
pub fn preview_tile_metrics(icon_size: i32, icon_scale: f64) -> (f32, f32, f32) {
    let icon = effective_icon_px(icon_size, icon_scale);
    let thumb_h = (icon + 42.0).clamp(74.0, 136.0);
    let min_w = (thumb_h + 24.0).clamp(98.0, 156.0);
    let card_h = thumb_h + 32.0;
    (min_w, thumb_h, card_h)
}

#[allow(clippy::too_many_arguments)]
pub fn compute_box_geometry(
    spec: &BoxSpec,
    is_merged: bool,
    tabs: &[&BoxSpec],
    items: &[DesktopItem],
    icon_size: i32,
    icon_scale: f64,
    gap_x: f32,
    gap_y: f32,
    screen_w: f32,
    screen_h: f32,
    rolled: bool,
    details_mode: bool,
) -> (f32, f32, usize, f32) {
    let mode = if details_mode {
        BoxViewMode::Details
    } else {
        BoxViewMode::Tiles
    };
    compute_box_geometry_for_mode(
        spec,
        is_merged,
        tabs,
        items,
        icon_size,
        icon_scale,
        gap_x,
        gap_y,
        screen_w,
        screen_h,
        rolled,
        mode,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn compute_box_geometry_for_mode(
    spec: &BoxSpec,
    is_merged: bool,
    tabs: &[&BoxSpec],
    items: &[DesktopItem],
    icon_size: i32,
    icon_scale: f64,
    gap_x: f32,
    gap_y: f32,
    screen_w: f32,
    screen_h: f32,
    rolled: bool,
    view_mode: BoxViewMode,
) -> (f32, f32, usize, f32) {
    let (tile_min_w, tile_h) = match view_mode {
        BoxViewMode::Preview => {
            let (mw, _, ch) = preview_tile_metrics(icon_size, icon_scale);
            (mw, ch)
        }
        _ => {
            let (mw, _, th) = tile_metrics(icon_size, icon_scale);
            (mw, th)
        }
    };
    let has_tabs = is_merged && tabs.len() > 1;
    let tab_area_h = if has_tabs { BOX_TAB_H + 6.0 } else { 0.0 };

    let mut width = spec.width as f32;
    if is_merged && spec.auto_size {
        let max_rows = cfg_max_rows(spec);
        let cols = ((items.len() + max_rows - 1) / max_rows).clamp(2, 5);
        let items_need = BOX_PAD * 2.0 + (cols as f32) * tile_min_w + ((cols - 1) as f32) * gap_x + 14.0;
        let tabs_need: f32 = tabs
            .iter()
            .map(|t| (measure_text(&i18n::box_display_name(&t.name), 12.0, FontWeight::Normal, 200.0).0 + 20.0).max(46.0) + 4.0)
            .sum::<f32>()
            + BOX_PAD * 2.0;
        width = items_need.max(tabs_need).max(200.0).min(screen_w * 0.50);
        if view_mode == BoxViewMode::Details {
            width = width.max(360.0).min(screen_w * 0.52);
        }
    } else {
        width = width.clamp(if is_merged { 200.0 } else { 140.0 }, screen_w * 0.85);
    }

    let (cols, row_h, row_gap, header_extra_h, rows) = if view_mode == BoxViewMode::Details {
        let hdr_h = if items.is_empty() { 0.0 } else { DETAILS_HEADER_H + 2.0 };
        (1usize, DETAILS_ROW_H, 0.0f32, hdr_h, items.len().max(1))
    } else {
        let inner_w = (width - BOX_PAD * 2.0 - 10.0).max(tile_min_w);
        let cols = ((inner_w + gap_x) / (tile_min_w + gap_x)).floor().max(1.0) as usize;
        let rows = if items.is_empty() {
            1
        } else {
            (items.len() + cols - 1) / cols
        };
        (cols, tile_h, gap_y, 0.0f32, rows)
    };

    let content_h = (rows as f32) * row_h + ((rows.saturating_sub(1)) as f32) * row_gap;
    let header_h = BOX_PAD + BOX_TITLE_H + tab_area_h + 6.0 + header_extra_h;

    if rolled && spec.autohide && !spec.locked {
        return (width, BOX_ROLL_H, cols, 0.0);
    }
    if spec.collapsed {
        return (width, BOX_PAD * 2.0 + BOX_TITLE_H, cols, 0.0);
    }

    let max_auto_h = screen_h * if is_merged { 0.68 } else { 0.66 };
    let height = if spec.height >= 80.0 {
        (spec.height as f32).min(screen_h - 24.0)
    } else {
        let natural = header_h + content_h + BOX_PAD;
        if natural <= max_auto_h {
            natural.max(header_h + row_h + BOX_PAD)
        } else {
            let avail_rows = ((max_auto_h - header_h - BOX_PAD + row_gap) / (row_h + row_gap))
                .floor()
                .max(1.0);
            header_h + avail_rows * row_h + (avail_rows - 1.0) * row_gap + BOX_PAD
        }
    };

    let viewport_h = (height - header_h - BOX_PAD).max(row_h);
    let max_scroll = (content_h - viewport_h).max(0.0);
    (width, height, cols, max_scroll)
}

#[inline]
fn cfg_max_rows(spec: &BoxSpec) -> usize {
    spec.max_rows.clamp(2, 12) as usize
}

pub fn draw_grid_box(
    p: &Painter,
    cfg: &AppConfig,
    pal: &Palette,
    spec: &BoxSpec,
    is_merged: bool,
    tabs: &[&BoxSpec],
    items: &[DesktopItem],
    state: &mut BoxRuntimeState,
    screen_w: f32,
    screen_h: f32,
) {
    let icon_size = cfg.appearance.icon_size;
    let icon_scale = cfg.appearance.icon_scale;
    let gap_x = cfg.appearance.icon_gap_x.clamp(0, 32) as f32;
    let gap_y = cfg.appearance.icon_gap_y.clamp(0, 32) as f32;
    let view_mode = cfg.box_view_mode(if is_merged { "merged" } else { &spec.id });
    let (w, h, cols, max_scroll) = compute_box_geometry_for_mode(
        spec,
        is_merged,
        tabs,
        items,
        icon_size,
        icon_scale,
        gap_x,
        gap_y,
        screen_w,
        screen_h,
        state.rolled,
        view_mode,
    );
    let x = ((spec.x_ratio as f32) * screen_w).clamp(0.0, (screen_w - w).max(0.0));
    let y = if spec.autohide && !spec.locked {
        0.0
    } else {
        ((spec.y_ratio as f32) * screen_h).clamp(0.0, (screen_h - h).max(0.0))
    };
    state.rect = RectF::new(x, y, w, h);
    state.max_scroll = max_scroll;
    state.scroll_y = state.scroll_y.clamp(0.0, max_scroll);
    state.tab_rects.clear();
    state.title_btns.clear();
    state.tile_rects.clear();

    // Rolled-up top dock bar (7px accent pill)
    if state.rolled && spec.autohide && !spec.locked {
        p.fill_rounded_rect(x, 0.0, w, BOX_ROLL_H, 3.5, pal.accent.with_alpha(210));
        return;
    }

    let opacity = cfg.appearance.opacity;
    let radius = cfg.appearance.corner_radius as f32;
    p.fill_frosted_panel(x, y, w, h, radius, opacity, pal, state.drop_hover);

    // Blend text color between adaptive wallpaper color and theme palette based on panel opacity
    let adap = AdaptiveColors::resolve(state.adaptive_luma, pal);
    let t = (opacity as f64 / 65.0).clamp(0.0, 1.0);
    let fg = palette::mix(adap.fg, pal.text, t);
    let sub = palette::mix(adap.sub, pal.text_sub, t);
    let glow_alpha = ((adap.glow.a as f64) * (1.0 - t)).round().clamp(0.0, 255.0) as u8;
    let glow = adap.glow.with_alpha(glow_alpha);

    // Title bar
    let title_y = y + BOX_PAD * 0.7;
    let btn_sz = 22.0f32;
    let mut bx = x + w - BOX_PAD - btn_sz;
    let hovered_btn = state.hovered_title_btn;

    let mut add_btn = |bx: &mut f32, kind: TitleBtnKind, active: bool, dimmed: bool| {
        let rc = RectF::new(*bx, title_y + 2.0, btn_sz, btn_sz);
        let is_hov = hovered_btn == Some(kind) && !dimmed;
        if active {
            p.fill_rounded_rect(rc.x, rc.y, rc.w, rc.h, 5.5, pal.accent.with_alpha(if is_hov { 76 } else { 48 }));
        } else if is_hov {
            p.fill_rounded_rect(rc.x, rc.y, rc.w, rc.h, 5.5, pal.row_hover.with_alpha(150));
        }
        let col = if dimmed {
            sub.with_alpha(85)
        } else if active {
            pal.accent_text
        } else if is_hov {
            fg
        } else {
            fg.with_alpha(210)
        };
        draw_title_btn_icon(p, kind, rc, col, active, view_mode, spec.collapsed, spec.locked);
        state.title_btns.push((kind, rc, dimmed));
        *bx -= btn_sz + 3.0;
    };

    add_btn(&mut bx, TitleBtnKind::Fold, spec.collapsed, false);
    add_btn(&mut bx, TitleBtnKind::Dock, spec.autohide, spec.locked);
    add_btn(&mut bx, TitleBtnKind::Lock, spec.locked, false);
    add_btn(&mut bx, TitleBtnKind::ViewMode, view_mode != BoxViewMode::Tiles, false);
    add_btn(&mut bx, TitleBtnKind::QuickReminder, false, false);
    add_btn(&mut bx, TitleBtnKind::Cleaner, false, false);
    if cfg.search.enabled {
        add_btn(&mut bx, TitleBtnKind::Search, false, false);
    }

    if is_merged {
        // Subtle separator between tools and wallpaper controls
        p.draw_line(bx + btn_sz - 1.0, title_y + 6.0, bx + btn_sz - 1.0, title_y + 20.0, pal.divider.with_alpha(110), 1.0);
        bx -= 4.0;
        let wp_dim = !cfg.wallpaper.enabled || cfg.wallpaper.pinned;
        add_btn(&mut bx, TitleBtnKind::WallPin, cfg.wallpaper.pinned, !cfg.wallpaper.enabled);
        add_btn(&mut bx, TitleBtnKind::WallRandom, false, wp_dim);
        add_btn(&mut bx, TitleBtnKind::WallNext, false, wp_dim);
        add_btn(&mut bx, TitleBtnKind::WallPrev, false, wp_dim);
    }

    let title_w = (bx + btn_sz - (x + BOX_PAD)).max(40.0);
    let box_name = i18n::box_display_name(&spec.name);
    let title_label = if is_merged {
        format!("{} ({})", box_name, items.len())
    } else {
        format!("{} · {}", box_name, items.len())
    };
    p.draw_glow_text(
        &title_label,
        x + BOX_PAD,
        title_y,
        title_w,
        BOX_TITLE_H,
        13.0,
        FontWeight::SemiBold,
        fg,
        glow,
        TextAlign::Left,
        true,
        false,
    );

    if spec.collapsed {
        return;
    }

    // Tabs row (for merged box with >1 tab)
    let mut cur_y = y + BOX_PAD * 0.7 + BOX_TITLE_H + 2.0;
    if is_merged && tabs.len() > 1 {
        let avail_w = w - BOX_PAD * 2.0;
        let natural: Vec<f32> = tabs
            .iter()
            .map(|tb| (measure_text(&i18n::box_display_name(&tb.name), 11.5, FontWeight::Normal, 200.0).0 + 18.0).max(44.0))
            .collect();
        let sum_nat: f32 = natural.iter().sum::<f32>() + ((tabs.len() - 1) as f32) * 4.0;
        let scale = if sum_nat > avail_w && sum_nat > 0.0 {
            avail_w / sum_nat
        } else {
            1.0
        };
        let mut tx = x + BOX_PAD;
        for (i, tb) in tabs.iter().enumerate() {
            let tw = (natural[i] * scale).max(34.0);
            let rc = RectF::new(tx, cur_y, tw, BOX_TAB_H - 2.0);
            let is_active = tb.id == spec.active_tab;
            if is_active {
                p.fill_rounded_rect(rc.x, rc.y, rc.w, rc.h, 6.0, pal.accent.with_alpha(52));
                p.draw_line(
                    rc.x + 8.0,
                    rc.y + rc.h - 1.5,
                    rc.x + rc.w - 8.0,
                    rc.y + rc.h - 1.5,
                    pal.accent,
                    2.0,
                );
            }
            p.draw_glow_text(
                &i18n::box_display_name(&tb.name),
                rc.x + 2.0,
                rc.y,
                rc.w - 4.0,
                rc.h,
                11.5,
                if is_active { FontWeight::SemiBold } else { FontWeight::Normal },
                if is_active { pal.accent_text } else { fg },
                glow,
                TextAlign::Center,
                true,
                false,
            );
            state.tab_rects.push((tb.id.clone(), rc));
            tx += tw + 4.0;
        }
        cur_y += BOX_TAB_H + 4.0;
    }

    // Subtle divider
    p.draw_line(x + BOX_PAD, cur_y, x + w - BOX_PAD, cur_y, pal.divider.with_alpha(95), 1.0);
    cur_y += 5.0;

    // Items viewport (no permanent scrollbar gutter; scroll pip fades out completely when idle)
    let view_x = x + BOX_PAD;
    let view_y = cur_y;
    let view_w = (w - BOX_PAD * 2.0 - 2.0).max(60.0);
    let view_h = (y + h - BOX_PAD - cur_y).max(20.0);

    // Refresh clipboard cut-state cache once per box paint for Explorer-like dimmed icons.
    refresh_cut_paths_cache();

    if items.is_empty() {
        let hint = if spec.is_pin_box() {
            i18n::t("把文件或文件夹拖到这里，或右键添加")
        } else {
            i18n::t("这个分类里目前是空的")
        };
        p.draw_glow_text(
            hint,
            view_x,
            view_y,
            view_w,
            view_h,
            12.0,
            FontWeight::Normal,
            sub,
            glow,
            TextAlign::Center,
            true,
            true,
        );
    } else if view_mode == BoxViewMode::Details {
        draw_details_items(p, pal, items, state, view_x, view_y, view_w, view_h, fg, sub, glow);

        // Subtle, ultra-thin scroll indicator only while actively scrolling
        if state.max_scroll > 1.0 && state.scroll_pip_alpha > 0.02 {
            let rows_y = view_y + DETAILS_HEADER_H + 2.0;
            let rows_h = (view_h - DETAILS_HEADER_H - 2.0).max(DETAILS_ROW_H);
            let total_h = rows_h + state.max_scroll;
            let thumb_h = ((rows_h / total_h) * rows_h).clamp(20.0, rows_h);
            let thumb_y = rows_y + (state.scroll_y / state.max_scroll) * (rows_h - thumb_h);
            let a = (state.scroll_pip_alpha * 90.0).clamp(0.0, 96.0) as u8;
            p.fill_rounded_rect(x + w - 4.5, thumb_y, 2.5, thumb_h, 1.25, pal.accent.with_alpha(a));
        }
    } else if view_mode == BoxViewMode::Preview {
        let (_, thumb_h, card_h) = preview_tile_metrics(icon_size, icon_scale);
        let col_w = (view_w - ((cols - 1) as f32) * gap_x) / (cols as f32);
        let icon_f = effective_icon_px(icon_size, icon_scale);

        p.push_clip(view_x - 2.0, view_y, view_w + 4.0, view_h);
        for (idx, item) in items.iter().enumerate() {
            let r = idx / cols;
            let c = idx % cols;
            let tx = view_x + (c as f32) * (col_w + gap_x);
            let ty = view_y + (r as f32) * (card_h + gap_y) - state.scroll_y;
            if ty + card_h < view_y || ty > view_y + view_h {
                continue;
            }
            let rc = RectF::new(tx, ty, col_w, card_h);
            state.tile_rects.push((idx, rc));

            let is_sel = state.selected_paths.contains(&item.path.to_ascii_lowercase());
            let is_hov = state.hovered_tile == Some(idx);
            if is_sel {
                p.fill_rounded_rect(tx, ty, col_w, card_h, 7.0, pal.accent.with_alpha(58));
                p.stroke_rounded_rect(tx, ty, col_w, card_h, 7.0, pal.accent.with_alpha(190), 1.0, false);
            } else if is_hov {
                p.fill_rounded_rect(tx, ty, col_w, card_h, 7.0, pal.row_hover.with_alpha(110));
            }

            let frame_x = tx + 5.0;
            let frame_y = ty + 4.0;
            let frame_w = (col_w - 10.0).max(24.0);
            let frame_h = thumb_h;

            p.fill_rounded_rect(frame_x, frame_y, frame_w, frame_h, 6.0, pal.panel_sub.with_alpha(90));
            if !item.missing && is_image_file_path(&item.path) {
                if let Some(thumb) = icons::try_cached_thumb(&item.path) {
                    let scale = (frame_w / thumb.width.max(1) as f32)
                        .min(frame_h / thumb.height.max(1) as f32);
                    let dw = (thumb.width as f32 * scale).max(12.0);
                    let dh = (thumb.height as f32 * scale).max(12.0);
                    let dx = frame_x + (frame_w - dw) * 0.5;
                    let dy = frame_y + (frame_h - dh) * 0.5;
                    let is_cut = is_item_cut(&item.path);
                    let thumb_alpha = if is_cut { 0.45 } else { 1.0 };
                    p.draw_bgra_bitmap(dx, dy, dw, dh, thumb.width, thumb.height, &thumb.bgra, thumb_alpha);
                    p.stroke_rounded_rect(dx, dy, dw, dh, 3.0, sub.with_alpha(110), 1.0, false);
                } else {
                    let fallback_ic = icon_f.min(frame_h * 0.65);
                    let ix = frame_x + (frame_w - fallback_ic) * 0.5;
                    let iy = frame_y + (frame_h - fallback_ic) * 0.5;
                    draw_box_item_icon(p, pal, item, ix, iy, fallback_ic, sub);
                }
            } else {
                let fallback_ic = icon_f.min(frame_h * 0.70);
                let ix = frame_x + (frame_w - fallback_ic) * 0.5;
                let iy = frame_y + (frame_h - fallback_ic) * 0.5;
                draw_box_item_icon(p, pal, item, ix, iy, fallback_ic, sub);
            }
            p.stroke_rounded_rect(frame_x, frame_y, frame_w, frame_h, 6.0, sub.with_alpha(65), 0.85, false);

            let label_y = frame_y + frame_h + 3.0;
            let label_h = (card_h - frame_h - 8.0).max(20.0);
            let is_cut = is_item_cut(&item.path);
            let label_fg = if item.missing {
                fg.with_alpha(120)
            } else if is_cut {
                fg.with_alpha(145)
            } else {
                fg
            };
            p.draw_glow_text(
                &item.display_name,
                tx + 3.0,
                label_y,
                col_w - 6.0,
                label_h,
                11.0,
                FontWeight::Normal,
                label_fg,
                glow,
                TextAlign::Center,
                true,
                false,
            );
        }

        if let Some(m) = state.marquee {
            p.fill_rect(m.x, m.y, m.w, m.h, pal.accent.with_alpha(45));
            p.stroke_rounded_rect(m.x, m.y, m.w, m.h, 2.0, pal.accent.with_alpha(200), 1.0, false);
        }
        p.pop_clip();

        if state.max_scroll > 1.0 && state.scroll_pip_alpha > 0.02 {
            let total_h = view_h + state.max_scroll;
            let thumb_h = ((view_h / total_h) * view_h).clamp(20.0, view_h);
            let thumb_y = view_y + (state.scroll_y / state.max_scroll) * (view_h - thumb_h);
            let a = (state.scroll_pip_alpha * 90.0).clamp(0.0, 96.0) as u8;
            p.fill_rounded_rect(x + w - 4.5, thumb_y, 2.5, thumb_h, 1.25, pal.accent.with_alpha(a));
        }
    } else {
        let (_, _, tile_h) = tile_metrics(icon_size, icon_scale);
        let col_w = (view_w - ((cols - 1) as f32) * gap_x) / (cols as f32);
        let icon_f = effective_icon_px(icon_size, icon_scale);

        p.push_clip(view_x - 2.0, view_y, view_w + 4.0, view_h);
        for (idx, item) in items.iter().enumerate() {
            let r = idx / cols;
            let c = idx % cols;
            let tx = view_x + (c as f32) * (col_w + gap_x);
            let ty = view_y + (r as f32) * (tile_h + gap_y) - state.scroll_y;
            if ty + tile_h < view_y || ty > view_y + view_h {
                continue;
            }
            let rc = RectF::new(tx, ty, col_w, tile_h);
            state.tile_rects.push((idx, rc));

            let is_sel = state.selected_paths.contains(&item.path.to_ascii_lowercase());
            let is_hov = state.hovered_tile == Some(idx);
            if is_sel {
                p.fill_rounded_rect(tx, ty, col_w, tile_h, 6.0, pal.accent.with_alpha(58));
                p.stroke_rounded_rect(tx, ty, col_w, tile_h, 6.0, pal.accent.with_alpha(190), 1.0, false);
            } else if is_hov {
                p.fill_rounded_rect(tx, ty, col_w, tile_h, 6.0, pal.row_hover.with_alpha(110));
            }

            let ix = tx + (col_w - icon_f) * 0.5;
            let iy = ty + 4.0;
            draw_box_item_icon(p, pal, item, ix, iy, icon_f, sub);

            let label_y = iy + icon_f + 2.0;
            let label_h = (tile_h - (icon_f + 8.0)).max(24.0);
            let is_cut = is_item_cut(&item.path);
            let label_fg = if item.missing {
                fg.with_alpha(120)
            } else if is_cut {
                fg.with_alpha(145)
            } else {
                fg
            };
            p.draw_glow_text(
                &item.display_name,
                tx + 3.0,
                label_y,
                col_w - 6.0,
                label_h,
                11.0,
                FontWeight::Normal,
                label_fg,
                glow,
                TextAlign::Center,
                false,
                true,
            );
        }

        // Rubber-band selection marquee
        if let Some(m) = state.marquee {
            p.fill_rect(m.x, m.y, m.w, m.h, pal.accent.with_alpha(45));
            p.stroke_rounded_rect(m.x, m.y, m.w, m.h, 2.0, pal.accent.with_alpha(200), 1.0, false);
        }
        p.pop_clip();

        // Subtle, ultra-thin scroll indicator only while actively scrolling
        if state.max_scroll > 1.0 && state.scroll_pip_alpha > 0.02 {
            let total_h = view_h + state.max_scroll;
            let thumb_h = ((view_h / total_h) * view_h).clamp(20.0, view_h);
            let thumb_y = view_y + (state.scroll_y / state.max_scroll) * (view_h - thumb_h);
            let a = (state.scroll_pip_alpha * 90.0).clamp(0.0, 96.0) as u8;
            p.fill_rounded_rect(x + w - 4.5, thumb_y, 2.5, thumb_h, 1.25, pal.accent.with_alpha(a));
        }
    }

    // Bottom-right 3-line resize grip (when unlocked)
    if !spec.locked {
        let gc = sub.with_alpha(120);
        for d in [4.0f32, 8.0, 12.0] {
            p.draw_line(x + w - d, y + h - 2.0, x + w - 2.0, y + h - d, gc, 1.0);
        }
    }
}

fn draw_title_btn_icon(
    p: &Painter,
    kind: TitleBtnKind,
    rc: RectF,
    col: Rgba,
    active: bool,
    view_mode: BoxViewMode,
    collapsed: bool,
    locked: bool,
) {
    let cx = rc.x + rc.w * 0.5;
    let cy = rc.y + rc.h * 0.5;
    match kind {
        TitleBtnKind::Fold => {
            if collapsed {
                p.draw_polyline(
                    &[(cx - 4.0, cy - 1.6), (cx, cy + 2.4), (cx + 4.0, cy - 1.6)],
                    col,
                    1.6,
                );
            } else {
                p.draw_polyline(
                    &[(cx - 4.0, cy + 1.8), (cx, cy - 2.2), (cx + 4.0, cy + 1.8)],
                    col,
                    1.6,
                );
            }
        }
        TitleBtnKind::Dock => {
            p.draw_line(cx - 4.4, cy - 4.2, cx + 4.4, cy - 4.2, col, 1.55);
            p.draw_line(cx, cy + 4.4, cx, cy - 1.2, col, 1.55);
            p.draw_polyline(
                &[(cx - 2.8, cy + 1.4), (cx, cy - 1.4), (cx + 2.8, cy + 1.4)],
                col,
                1.55,
            );
        }
        TitleBtnKind::Lock => {
            if locked {
                p.fill_rounded_rect(cx - 4.0, cy - 0.6, 8.0, 6.0, 1.6, col.with_alpha(55));
            }
            p.stroke_rounded_rect(cx - 4.0, cy - 0.6, 8.0, 6.0, 1.6, col, 1.45, false);
            if locked {
                p.draw_polyline(
                    &[
                        (cx - 2.4, cy - 0.6),
                        (cx - 2.4, cy - 3.6),
                        (cx - 1.2, cy - 4.8),
                        (cx + 1.2, cy - 4.8),
                        (cx + 2.4, cy - 3.6),
                        (cx + 2.4, cy - 0.6),
                    ],
                    col,
                    1.45,
                );
            } else {
                p.draw_polyline(
                    &[
                        (cx - 2.2, cy - 0.6),
                        (cx - 2.2, cy - 3.8),
                        (cx - 1.0, cy - 5.0),
                        (cx + 1.4, cy - 5.0),
                        (cx + 2.6, cy - 3.8),
                        (cx + 2.6, cy - 2.4),
                    ],
                    col,
                    1.45,
                );
            }
        }
        TitleBtnKind::ViewMode => {
            match view_mode {
                BoxViewMode::Details => {
                    // Details list icon (3 rows)
                    for dy in [-3.4f32, 0.0, 3.4] {
                        p.fill_rounded_rect(cx - 4.4, cy + dy - 0.8, 1.8, 1.6, 0.6, col);
                        p.draw_line(cx - 1.4, cy + dy, cx + 4.4, cy + dy, col, 1.45);
                    }
                }
                BoxViewMode::Preview => {
                    // Picture frame icon (rounded frame + sun + landscape)
                    p.stroke_rounded_rect(cx - 4.6, cy - 4.0, 9.2, 8.0, 1.4, col, 1.35, false);
                    p.fill_ellipse(cx - 2.0, cy - 1.6, 1.0, 1.0, col);
                    p.draw_polyline(
                        &[
                            (cx - 3.6, cy + 2.6),
                            (cx - 0.8, cy - 0.2),
                            (cx + 1.0, cy + 1.4),
                            (cx + 2.4, cy + 0.0),
                            (cx + 3.8, cy + 2.6),
                        ],
                        col,
                        1.25,
                    );
                }
                BoxViewMode::Tiles => {
                    // Tiles 2x2 grid icon
                    p.stroke_rounded_rect(cx - 4.4, cy - 4.4, 3.6, 3.6, 0.8, col, 1.3, false);
                    p.stroke_rounded_rect(cx + 0.8, cy - 4.4, 3.6, 3.6, 0.8, col, 1.3, false);
                    p.stroke_rounded_rect(cx - 4.4, cy + 0.8, 3.6, 3.6, 0.8, col, 1.3, false);
                    p.stroke_rounded_rect(cx + 0.8, cy + 0.8, 3.6, 3.6, 0.8, col, 1.3, false);
                }
            }
        }
        TitleBtnKind::QuickReminder => {
            // Crisp alarm clock icon
            p.stroke_ellipse(cx, cy + 0.6, 4.2, 4.2, col, 1.45);
            p.draw_line(cx - 4.4, cy - 3.6, cx - 2.6, cy - 5.0, col, 1.45);
            p.draw_line(cx + 4.4, cy - 3.6, cx + 2.6, cy - 5.0, col, 1.45);
            p.draw_polyline(
                &[(cx, cy - 1.8), (cx, cy + 0.8), (cx + 2.0, cy + 1.8)],
                col,
                1.35,
            );
        }
        TitleBtnKind::Cleaner => {
            // Sweeper broom + clean sparkle icon
            p.draw_line(cx + 4.4, cy - 4.8, cx + 0.6, cy - 1.0, col, 1.55);
            p.draw_line(cx - 2.2, cy - 2.2, cx + 2.4, cy + 2.4, col, 1.65);
            p.draw_polyline(
                &[
                    (cx - 2.0, cy - 2.0),
                    (cx - 4.8, cy + 2.0),
                    (cx - 0.6, cy + 4.8),
                    (cx + 2.2, cy + 2.4),
                ],
                col,
                1.35,
            );
            p.draw_line(cx - 0.6, cy - 0.6, cx - 3.0, cy + 3.2, col, 1.1);
            p.draw_line(cx + 0.8, cy + 0.8, cx - 1.8, cy + 4.1, col, 1.1);
            // Tiny clean sparkle top-left
            p.draw_line(cx - 4.2, cy - 3.4, cx - 2.4, cy - 3.4, col, 1.15);
            p.draw_line(cx - 3.3, cy - 4.3, cx - 3.3, cy - 2.5, col, 1.15);
        }
        TitleBtnKind::Search => {
            p.stroke_ellipse(cx - 1.2, cy - 1.2, 3.6, 3.6, col, 1.5);
            p.draw_line(cx + 1.4, cy + 1.4, cx + 4.6, cy + 4.6, col, 1.65);
        }
        TitleBtnKind::WallPin => {
            if active {
                p.fill_rounded_rect(cx - 3.2, cy - 4.8, 6.4, 2.0, 0.8, col);
                p.fill_rect(cx - 1.8, cy - 2.8, 3.6, 3.4, col);
            } else {
                p.draw_line(cx - 3.2, cy - 4.4, cx + 3.2, cy - 4.4, col, 1.5);
                p.stroke_rounded_rect(cx - 2.0, cy - 2.8, 4.0, 3.6, 0.5, col, 1.35, false);
            }
            p.draw_line(cx - 4.0, cy + 1.0, cx + 4.0, cy + 1.0, col, 1.5);
            p.draw_line(cx, cy + 1.0, cx, cy + 5.2, col, 1.5);
        }
        TitleBtnKind::WallRandom => {
            p.draw_line(cx - 4.4, cy - 3.0, cx + 4.2, cy + 3.0, col, 1.45);
            p.draw_polyline(
                &[(cx + 1.8, cy + 3.2), (cx + 4.4, cy + 3.2), (cx + 4.2, cy + 0.8)],
                col,
                1.45,
            );
            p.draw_line(cx - 4.4, cy + 3.0, cx + 4.2, cy - 3.0, col, 1.45);
            p.draw_polyline(
                &[(cx + 1.8, cy - 3.2), (cx + 4.4, cy - 3.2), (cx + 4.2, cy - 0.8)],
                col,
                1.45,
            );
        }
        TitleBtnKind::WallNext => {
            p.draw_polyline(
                &[(cx - 2.0, cy - 4.2), (cx + 2.4, cy), (cx - 2.0, cy + 4.2)],
                col,
                1.65,
            );
        }
        TitleBtnKind::WallPrev => {
            p.draw_polyline(
                &[(cx + 2.0, cy - 4.2), (cx - 2.4, cy), (cx + 2.0, cy + 4.2)],
                col,
                1.65,
            );
        }
    }
}

// =========================================================================
// DateWeatherPanel (`Ui/DateWeatherPanel.cs`)
// =========================================================================

#[derive(Debug, Clone)]
pub struct DatePanelRuntime {
    pub rect: RectF,
    pub weather_rect: RectF,
    pub date_rect: RectF,
    pub prev_rect: RectF,
    pub next_rect: RectF,
    pub today_rect: RectF,
    pub todo_badge_rect: RectF,
    pub nav_offset: i32,
    pub adaptive_luma: f64,
}

impl Default for DatePanelRuntime {
    fn default() -> Self {
        Self {
            rect: RectF::new(1100.0, 60.0, 340.0, 260.0),
            weather_rect: RectF::new(0.0, 0.0, 0.0, 0.0),
            date_rect: RectF::new(0.0, 0.0, 0.0, 0.0),
            prev_rect: RectF::new(0.0, 0.0, 0.0, 0.0),
            next_rect: RectF::new(0.0, 0.0, 0.0, 0.0),
            today_rect: RectF::new(0.0, 0.0, 0.0, 0.0),
            todo_badge_rect: RectF::new(0.0, 0.0, 0.0, 0.0),
            nav_offset: 0,
            adaptive_luma: -1.0,
        }
    }
}

pub fn date_panel_size(cfg: &AppConfig) -> (f32, f32) {
    let s = cfg.datetime.scale.clamp(0.8, 2.4) as f32;
    let w = 340.0 * s;
    let weather_h = if cfg.datetime.show_weather && cfg.weather.enabled {
        118.0 * s
    } else {
        0.0
    };
    let date_h = match cfg.datetime.mode.as_str() {
        "week" => 118.0 * s,
        "month" => 228.0 * s,
        _ => 116.0 * s,
    };
    (w, weather_h + date_h + 16.0 * s)
}

pub fn draw_date_weather_panel(
    p: &Painter,
    cfg: &AppConfig,
    pal: &Palette,
    weather: Option<&WeatherReport>,
    pending_todos: usize,
    rt: &mut DatePanelRuntime,
    screen_w: f32,
    screen_h: f32,
    wa: RectF,
) {
    rt.todo_badge_rect = RectF::new(0.0, 0.0, 0.0, 0.0);
    if !cfg.datetime.enabled {
        rt.rect = RectF::new(0.0, 0.0, 0.0, 0.0);
        return;
    }
    let s = cfg.datetime.scale.clamp(0.8, 2.4) as f32;
    let (w, h) = date_panel_size(cfg);
    let (x, y) = resolve_anchored_pos(
        &cfg.datetime.anchor,
        cfg.datetime.margin_x,
        cfg.datetime.margin_y,
        cfg.datetime.x_ratio,
        cfg.datetime.y_ratio,
        w,
        h,
        screen_w,
        screen_h,
        wa,
    );
    rt.rect = RectF::new(x, y, w, h);
    rt.prev_rect = RectF::new(0.0, 0.0, 0.0, 0.0);
    rt.next_rect = RectF::new(0.0, 0.0, 0.0, 0.0);
    rt.today_rect = RectF::new(0.0, 0.0, 0.0, 0.0);

    // Alpha=1 invisible hit layer so drags & clicks work everywhere on panel
    p.fill_rounded_rect(x, y, w, h, 10.0 * s, Rgba::argb(1, 0, 0, 0));

    let adap = AdaptiveColors::resolve(rt.adaptive_luma, pal);
    let fg = adap.fg;
    let sub = adap.sub;
    let glow = adap.glow;

    let mut cy = y + 8.0 * s;
    let pad = 12.0 * s;

    // 1. Weather section
    let mode = cfg.datetime.mode.as_str();
    let weather_h = if cfg.datetime.show_weather && cfg.weather.enabled {
        118.0 * s
    } else {
        0.0
    };
    let date_h = match mode {
        "week" => 118.0 * s,
        "month" => 228.0 * s,
        _ => 116.0 * s,
    };
    if weather_h > 0.0 {
        rt.weather_rect = RectF::new(x, cy, w, weather_h);
        if let Some(rep) = weather {
            let cur_wea = rep
                .current
                .as_ref()
                .map(|c| c.weather.as_str())
                .filter(|w| !w.is_empty())
                .or_else(|| rep.days.first().map(|d| d.weather.as_str()))
                .unwrap_or("晴");
            let temp_unit = cfg.weather.temp_unit.as_str();
            let cur_temp = rep
                .current
                .as_ref()
                .filter(|c| !c.temp.is_empty())
                .map(|c| i18n::format_temp_str(&c.temp, temp_unit))
                .or_else(|| {
                    rep.days.first().and_then(|d| d.temp_hi).map(|t| {
                        let v = i18n::format_temp_num(t, temp_unit);
                        if temp_unit.eq_ignore_ascii_case("F") {
                            format!("{}°F", v)
                        } else {
                            format!("{}°", v)
                        }
                    })
                })
                .unwrap_or_else(|| "—".to_string());

            p.draw_weather_glyph(cur_wea, x + pad, cy + 4.0 * s, 28.0 * s, pal.accent, fg);
            p.draw_glow_text(
                &cur_temp,
                x + pad + 34.0 * s,
                cy,
                74.0 * s,
                34.0 * s,
                22.0 * s,
                FontWeight::Bold,
                fg,
                glow,
                TextAlign::Left,
                true,
                false,
            );
            p.draw_glow_text(
                &format!(
                    "{} · {}",
                    i18n::translate_city_name(&rep.city),
                    i18n::translate_weather_cond(cur_wea)
                ),
                x + pad + 104.0 * s,
                cy + 2.0 * s,
                w - pad * 2.0 - 104.0 * s,
                18.0 * s,
                12.5 * s,
                FontWeight::SemiBold,
                fg,
                glow,
                TextAlign::Left,
                true,
                false,
            );
            p.draw_glow_text(
                &format!("{} {}", rep.updated_at, tr("更新", "updated")),
                x + pad + 104.0 * s,
                cy + 20.0 * s,
                w - pad * 2.0 - 104.0 * s,
                14.0 * s,
                10.0 * s,
                FontWeight::Normal,
                sub,
                glow,
                TextAlign::Left,
                true,
                false,
            );

            // 7-day forecast strip
            let strip_y = cy + 42.0 * s;
            let strip_h = 68.0 * s;
            let n = rep.days.len().min(7);
            if n > 0 {
                let col_w = (w - pad * 2.0) / (n as f32);
                for (i, d) in rep.days.iter().take(7).enumerate() {
                    let cx = x + pad + (i as f32) * col_w;
                    if i == 0 {
                        p.fill_rounded_rect(cx, strip_y, col_w - 2.0, strip_h, 6.0 * s, pal.accent.with_alpha(38));
                    }
                    let wk = NaiveDate::parse_from_str(&d.date, "%Y-%m-%d")
                        .map(|nd| {
                            if i == 0 {
                                i18n::t("今天")
                            } else {
                                i18n::weekday_short(nd.weekday())
                            }
                        })
                        .unwrap_or("—");
                    p.draw_glow_text(
                        wk,
                        cx,
                        strip_y + 2.0 * s,
                        col_w,
                        15.0 * s,
                        10.0 * s,
                        if i == 0 { FontWeight::SemiBold } else { FontWeight::Normal },
                        fg,
                        glow,
                        TextAlign::Center,
                        true,
                        false,
                    );
                    p.draw_weather_glyph(
                        &d.weather,
                        cx + (col_w - 18.0 * s) * 0.5,
                        strip_y + 20.0 * s,
                        18.0 * s,
                        pal.accent,
                        fg,
                    );
                    let hilo = match (d.temp_hi, d.temp_lo) {
                        (Some(hi), Some(lo)) => format!(
                            "{}/{}°",
                            i18n::format_temp_num(hi, temp_unit),
                            i18n::format_temp_num(lo, temp_unit)
                        ),
                        (Some(hi), None) => format!("{}°", i18n::format_temp_num(hi, temp_unit)),
                        _ => "—".to_string(),
                    };
                    p.draw_glow_text(
                        &hilo,
                        cx,
                        strip_y + 44.0 * s,
                        col_w,
                        16.0 * s,
                        10.0 * s,
                        FontWeight::Normal,
                        sub,
                        glow,
                        TextAlign::Center,
                        true,
                        false,
                    );
                }
            }
        } else {
            let loading_lbl = if cfg.weather.city.trim().is_empty() {
                tr("正在自动定位天气…", "Auto-locating weather…").to_string()
            } else {
                format!("{} · {}", cfg.weather.city, tr("点击刷新天气…", "Click to refresh weather…"))
            };
            p.draw_glow_text(
                &loading_lbl,
                x + pad,
                cy + 14.0 * s,
                w - pad * 2.0,
                24.0 * s,
                13.0 * s,
                FontWeight::Normal,
                sub,
                glow,
                TextAlign::Left,
                true,
                false,
            );
        }
        cy += weather_h;
        p.draw_line(x + pad, cy - 4.0 * s, x + w - pad, cy - 4.0 * s, fg.with_alpha(50), 1.0);
    } else {
        rt.weather_rect = RectF::new(0.0, 0.0, 0.0, 0.0);
    }

    // 2. Date section
    rt.date_rect = RectF::new(x, cy, w, date_h);
    let today = Local::now().date_naive();
    let week_starts_sun = i18n::effective_week_starts_sunday(&cfg.datetime.week_start);
    let show_hol = i18n::effective_show_holiday(cfg.datetime.show_holiday, &cfg.datetime.holiday_region);

    match mode {
        "week" => {
            let anchor = today + Duration::days((rt.nav_offset * 7) as i64);
            let lead = if week_starts_sun {
                anchor.weekday().num_days_from_sunday() as i64
            } else {
                anchor.weekday().num_days_from_monday() as i64
            };
            let week_start = anchor - Duration::days(lead);
            let header = if rt.nav_offset == 0 {
                i18n::t("本周").to_string()
            } else {
                let week_end = week_start + Duration::days(6);
                format!("{}/{} – {}/{}", week_start.month(), week_start.day(), week_end.month(), week_end.day())
            };
            draw_calendar_nav_header(p, &header, pending_todos, rt, x, cy, w, s, pal, fg, glow);

            let cell_y = cy + 28.0 * s;
            let col_w = (w - pad * 2.0) / 7.0;
            for i in 0..7 {
                let d = week_start + Duration::days(i);
                let cx = x + pad + (i as f32) * col_w;
                let is_today = d == today;
                if is_today {
                    p.fill_rounded_rect(cx + 1.0, cell_y, col_w - 2.0, 72.0 * s, 6.0 * s, pal.accent.with_alpha(60));
                }
                p.draw_glow_text(
                    i18n::weekday_short(d.weekday()),
                    cx,
                    cell_y + 4.0 * s,
                    col_w,
                    15.0 * s,
                    10.0 * s,
                    FontWeight::Normal,
                    sub,
                    glow,
                    TextAlign::Center,
                    true,
                    false,
                );
                p.draw_glow_text(
                    &d.day().to_string(),
                    cx,
                    cell_y + 22.0 * s,
                    col_w,
                    22.0 * s,
                    14.0 * s,
                    if is_today { FontWeight::Bold } else { FontWeight::SemiBold },
                    fg,
                    glow,
                    TextAlign::Center,
                    true,
                    false,
                );
                let (sub_lbl, sub_col) = calendar_cell_sub(d, show_hol, cfg.datetime.show_lunar, sub);
                p.draw_glow_text(
                    &sub_lbl,
                    cx,
                    cell_y + 48.0 * s,
                    col_w,
                    16.0 * s,
                    9.5 * s,
                    FontWeight::Normal,
                    sub_col,
                    glow,
                    TextAlign::Center,
                    true,
                    false,
                );
            }
        }
        "month" => {
            let total_months = today.year() * 12 + (today.month() as i32 - 1) + rt.nav_offset;
            let my = total_months.div_euclid(12);
            let mm = (total_months.rem_euclid(12) + 1) as u32;
            let header = i18n::format_month_header(my, mm);
            draw_calendar_nav_header(p, &header, pending_todos, rt, x, cy, w, s, pal, fg, glow);

            let col_w = (w - pad * 2.0) / 7.0;
            let hdr_y = cy + 28.0 * s;
            let wk_order: [chrono::Weekday; 7] = if week_starts_sun {
                [
                    chrono::Weekday::Sun,
                    chrono::Weekday::Mon,
                    chrono::Weekday::Tue,
                    chrono::Weekday::Wed,
                    chrono::Weekday::Thu,
                    chrono::Weekday::Fri,
                    chrono::Weekday::Sat,
                ]
            } else {
                [
                    chrono::Weekday::Mon,
                    chrono::Weekday::Tue,
                    chrono::Weekday::Wed,
                    chrono::Weekday::Thu,
                    chrono::Weekday::Fri,
                    chrono::Weekday::Sat,
                    chrono::Weekday::Sun,
                ]
            };
            for (i, &wd) in wk_order.iter().enumerate() {
                p.draw_glow_text(
                    i18n::weekday_narrow(wd),
                    x + pad + (i as f32) * col_w,
                    hdr_y,
                    col_w,
                    16.0 * s,
                    10.0 * s,
                    FontWeight::SemiBold,
                    sub,
                    glow,
                    TextAlign::Center,
                    true,
                    false,
                );
            }

            let first = NaiveDate::from_ymd_opt(my, mm, 1).unwrap_or(today);
            let lead = if week_starts_sun {
                first.weekday().num_days_from_sunday() as i64
            } else {
                first.weekday().num_days_from_monday() as i64
            };
            let start = first - Duration::days(lead);
            let row_h = 28.0 * s;
            let grid_y = hdr_y + 18.0 * s;

            for r in 0..6 {
                for c in 0..7 {
                    let d = start + Duration::days((r * 7 + c) as i64);
                    let cx = x + pad + (c as f32) * col_w;
                    let ry = grid_y + (r as f32) * row_h;
                    let in_month = d.month() == mm;
                    let is_today = d == today;
                    if is_today {
                        p.fill_rounded_rect(cx + 2.0, ry, col_w - 4.0, row_h - 2.0, 5.0 * s, pal.accent.with_alpha(72));
                    }
                    let dcol = if in_month { fg } else { sub.with_alpha(110) };
                    p.draw_glow_text(
                        &d.day().to_string(),
                        cx,
                        ry + 1.0 * s,
                        col_w,
                        14.0 * s,
                        11.0 * s,
                        if is_today { FontWeight::Bold } else { FontWeight::Normal },
                        dcol,
                        glow,
                        TextAlign::Center,
                        true,
                        false,
                    );
                    let (sub_lbl, sub_col) =
                        calendar_cell_sub(d, show_hol, cfg.datetime.show_lunar, sub);
                    p.draw_glow_text(
                        &sub_lbl,
                        cx,
                        ry + 14.0 * s,
                        col_w,
                        12.0 * s,
                        8.5 * s,
                        FontWeight::Normal,
                        if in_month { sub_col } else { sub_col.with_alpha(95) },
                        glow,
                        TextAlign::Center,
                        true,
                        false,
                    );
                }
            }
        }
        _ => {
            // Day mode
            let big = i18n::format_day_big(today.month(), today.day());
            p.draw_glow_text(
                &big,
                x + pad,
                cy + 2.0 * s,
                160.0 * s,
                38.0 * s,
                26.0 * s,
                FontWeight::Bold,
                fg,
                glow,
                TextAlign::Left,
                true,
                false,
            );
            let wk_day = i18n::weekday_long(today.weekday());
            p.draw_glow_text(
                wk_day,
                x + pad + 150.0 * s,
                cy + 14.0 * s,
                96.0 * s,
                22.0 * s,
                13.5 * s,
                FontWeight::SemiBold,
                fg,
                glow,
                TextAlign::Left,
                true,
                false,
            );
            if pending_todos > 0 {
                let badge = format!("{} {}", pending_todos, tr("待办", "Todo"));
                let bw = 58.0 * s;
                let bh = 20.0 * s;
                let bx = x + w - pad - bw;
                let by = cy + 12.0 * s;
                rt.todo_badge_rect = RectF::new(bx, by, bw, bh);
                p.fill_rounded_rect(bx, by, bw, bh, 10.0 * s, Rgba::rgb(0xE5, 0x39, 0x35));
                p.draw_text(
                    &badge,
                    bx,
                    by,
                    bw,
                    bh,
                    10.5 * s,
                    FontWeight::SemiBold,
                    Rgba::rgb(255, 255, 255),
                    TextAlign::Center,
                    true,
                    false,
                );
            }

            let mut line_y = cy + 46.0 * s;
            if cfg.datetime.show_lunar {
                let l = lunar::get(today);
                let mut parts = vec![format!("农历 {}", l.text), format!("{}{}年", l.gan_zhi, l.animal)];
                if !l.jie_qi.is_empty() {
                    parts.push(l.jie_qi);
                }
                if !l.festival.is_empty() {
                    parts.push(l.festival);
                }
                p.draw_glow_text(
                    &parts.join(" · "),
                    x + pad,
                    line_y,
                    w - pad * 2.0,
                    20.0 * s,
                    12.0 * s,
                    FontWeight::Normal,
                    fg,
                    glow,
                    TextAlign::Left,
                    true,
                    false,
                );
                line_y += 24.0 * s;
            }
            if show_hol {
                let (dot_col, text) = if let Some(h) = holiday::get(today) {
                    if h.is_rest() {
                        (
                            Rgba::rgb(0xEF, 0x44, 0x44),
                            format!("{}放假 · 第 {} 天 / 共 {} 天", h.name, h.index, h.length),
                        )
                    } else {
                        (
                            Rgba::rgb(0x3B, 0x82, 0xF6),
                            format!("{}调休上班", h.name),
                        )
                    }
                } else if let Some(next_h) = holiday::next(today) {
                    let days = (next_h.start - today).num_days();
                    (
                        Rgba::rgb(0x22, 0xC5, 0x5E),
                        format!("距{}还有 {} 天（共 {} 天）", next_h.name, days, next_h.days()),
                    )
                } else {
                    (Rgba::argb(0, 0, 0, 0), String::new())
                };
                if !text.is_empty() {
                    p.fill_ellipse(x + pad + 4.0 * s, line_y + 10.0 * s, 3.5 * s, 3.5 * s, dot_col);
                    p.draw_glow_text(
                        &text,
                        x + pad + 14.0 * s,
                        line_y,
                        w - pad * 2.0 - 14.0 * s,
                        20.0 * s,
                        11.5 * s,
                        FontWeight::Normal,
                        sub,
                        glow,
                        TextAlign::Left,
                        true,
                        false,
                    );
                }
            }
        }
    }
}

fn draw_calendar_nav_header(
    p: &Painter,
    title: &str,
    pending_todos: usize,
    rt: &mut DatePanelRuntime,
    x: f32,
    y: f32,
    w: f32,
    s: f32,
    pal: &Palette,
    fg: Rgba,
    glow: Rgba,
) {
    let pad = 12.0 * s;
    p.draw_glow_text(
        title,
        x + pad,
        y,
        140.0 * s,
        24.0 * s,
        14.0 * s,
        FontWeight::Bold,
        fg,
        glow,
        TextAlign::Left,
        true,
        false,
    );
    if pending_todos > 0 {
        let bx = x + pad + 108.0 * s;
        let badge_rc = RectF::new(bx, y + 3.0 * s, 46.0 * s, 18.0 * s);
        rt.todo_badge_rect = badge_rc;
        p.fill_rounded_rect(badge_rc.x, badge_rc.y, badge_rc.w, badge_rc.h, 9.0 * s, Rgba::rgb(0xE5, 0x39, 0x35));
        p.draw_text(
            &format!("{} {}", pending_todos, tr("待办", "Todo")),
            bx,
            y + 3.0 * s,
            46.0 * s,
            18.0 * s,
            9.5 * s,
            FontWeight::SemiBold,
            Rgba::rgb(255, 255, 255),
            TextAlign::Center,
            true,
            false,
        );
    }

    let btn_w = 22.0 * s;
    let next_rc = RectF::new(x + w - pad - btn_w, y + 2.0 * s, btn_w, 20.0 * s);
    let prev_rc = RectF::new(next_rc.x - btn_w - 4.0 * s, y + 2.0 * s, btn_w, 20.0 * s);
    rt.prev_rect = prev_rc;
    rt.next_rect = next_rc;
    p.draw_glow_text("‹", prev_rc.x, prev_rc.y, prev_rc.w, prev_rc.h, 14.0 * s, FontWeight::Bold, fg, glow, TextAlign::Center, true, false);
    p.draw_glow_text("›", next_rc.x, next_rc.y, next_rc.w, next_rc.h, 14.0 * s, FontWeight::Bold, fg, glow, TextAlign::Center, true, false);

    if rt.nav_offset != 0 {
        let trc = RectF::new(prev_rc.x - 40.0 * s, y + 3.0 * s, 36.0 * s, 18.0 * s);
        rt.today_rect = trc;
        p.fill_rounded_rect(trc.x, trc.y, trc.w, trc.h, 9.0 * s, pal.accent.with_alpha(64));
        p.draw_glow_text(i18n::t("今天"), trc.x, trc.y, trc.w, trc.h, 10.0 * s, FontWeight::SemiBold, fg, glow, TextAlign::Center, true, false);
    }
}

fn calendar_cell_sub(d: NaiveDate, show_hol: bool, show_lunar: bool, default_sub: Rgba) -> (String, Rgba) {
    if i18n::is_en() {
        if show_hol {
            if let Some(h) = holiday::get(d) {
                if h.is_work() {
                    return ("Work".to_string(), Rgba::rgb(0x3B, 0x82, 0xF6));
                }
                if h.is_rest() {
                    let lbl = if h.index == 1 {
                        match h.short.as_str() {
                            "元旦" => "NewYear".to_string(),
                            "春节" => "CNY".to_string(),
                            "清明" => "Qingming".to_string(),
                            "劳动" => "Labor".to_string(),
                            "端午" => "Dragon".to_string(),
                            "中秋" => "Mid-Aut".to_string(),
                            "国庆" => "National".to_string(),
                            _ => "Off".to_string(),
                        }
                    } else {
                        "Off".to_string()
                    };
                    return (lbl, Rgba::rgb(0xEF, 0x44, 0x44));
                }
            }
        }
        if show_lunar {
            let l = lunar::get(d);
            if l.festival == "圣诞节" {
                return ("Xmas".to_string(), Rgba::rgb(0xEF, 0x44, 0x44));
            }
            if l.festival == "元旦" {
                return ("NewYear".to_string(), Rgba::rgb(0xEF, 0x44, 0x44));
            }
        }
        return (String::new(), default_sub);
    }
    if show_hol {
        if let Some(h) = holiday::get(d) {
            if h.is_work() {
                return ("班".to_string(), Rgba::rgb(0x3B, 0x82, 0xF6));
            }
            if h.is_rest() {
                let lbl = if h.index == 1 { h.short } else { "休".to_string() };
                return (lbl, Rgba::rgb(0xEF, 0x44, 0x44));
            }
        }
    }
    if show_lunar {
        let l = lunar::get(d);
        if !l.festival.is_empty() {
            return (l.festival, Rgba::rgb(0xEF, 0x44, 0x44));
        }
        if !l.jie_qi.is_empty() {
            return (l.jie_qi, Rgba::rgb(0x22, 0xC5, 0x5E));
        }
        if l.day == 1 {
            return (l.month_text, default_sub);
        }
        return (l.day_text, default_sub);
    }
    (String::new(), default_sub)
}

// =========================================================================
// TodoPanel (`Ui/TodoPanel.cs`)
// =========================================================================

#[derive(Debug, Clone)]
pub struct TodoPanelRuntime {
    pub rect: RectF,
    pub add_rect: RectF,
    pub fold_rect: RectF,
    pub close_rect: RectF,
    pub row_rects: Vec<(String, RectF)>,
    pub scroll_y: f32,
    pub max_scroll: f32,
    pub adaptive_luma: f64,
}

impl Default for TodoPanelRuntime {
    fn default() -> Self {
        Self {
            rect: RectF::new(500.0, 300.0, 320.0, 200.0),
            add_rect: RectF::new(0.0, 0.0, 0.0, 0.0),
            fold_rect: RectF::new(0.0, 0.0, 0.0, 0.0),
            close_rect: RectF::new(0.0, 0.0, 0.0, 0.0),
            row_rects: Vec::new(),
            scroll_y: 0.0,
            max_scroll: 0.0,
            adaptive_luma: -1.0,
        }
    }
}

pub fn todo_panel_bounds_size(cfg: &AppConfig, item_count: usize, screen_h: f32) -> (f32, f32) {
    let w = cfg.todos.width.clamp(220.0, 520.0) as f32;
    let pad = 12.0f32;
    let title_h = 28.0f32;
    let row_h = 27.0f32;
    let footer_h = 18.0f32;
    let content_h = (item_count.max(1) as f32) * row_h;
    let h = if cfg.todos.folded {
        pad * 2.0 + title_h
    } else {
        (pad * 2.0 + title_h + 6.0 + content_h + footer_h).min(screen_h * 0.68)
    };
    (w, h)
}

pub fn centered_pos_below_date(
    date_rc: RectF,
    tw: f32,
    th: f32,
    screen_w: f32,
    screen_h: f32,
    wa: RectF,
) -> (f32, f32) {
    let gap = 10.0f32;
    let raw_x = date_rc.x + (date_rc.w - tw) * 0.5;
    let raw_y = date_rc.y + date_rc.h + gap;

    let date_cx = date_rc.x + date_rc.w * 0.5;
    let date_cy = date_rc.y + date_rc.h * 0.5;
    let in_primary_wa =
        date_cx >= wa.x && date_cx <= wa.x + wa.w && date_cy >= wa.y && date_cy <= wa.y + wa.h;

    if in_primary_wa {
        let min_x = wa.x;
        let max_x = (wa.x + wa.w - tw).max(min_x);
        let min_y = wa.y;
        let max_y = (wa.y + wa.h - th).max(min_y);
        (raw_x.clamp(min_x, max_x), raw_y.clamp(min_y, max_y))
    } else {
        let max_x = (screen_w - tw).max(0.0);
        let max_y = (screen_h - th).max(0.0);
        (raw_x.clamp(0.0, max_x), raw_y.clamp(0.0, max_y))
    }
}

pub fn should_snap_todo_below_date(todo_rc: RectF, date_rc: RectF, threshold: f32) -> bool {
    if date_rc.w <= 1.0 || date_rc.h <= 1.0 {
        return false;
    }
    let date_bottom = date_rc.y + date_rc.h;
    let v_dist = (todo_rc.y - date_bottom).abs();
    let todo_cx = todo_rc.x + todo_rc.w * 0.5;
    let date_cx = date_rc.x + date_rc.w * 0.5;
    let h_tol = (date_rc.w * 0.65).max(120.0);
    v_dist <= threshold && (todo_cx - date_cx).abs() <= h_tol
}

/// Opens (and unfolds) the Todo panel and docks it horizontally centered right below
/// the Calendar panel (`date_rc`), adapting cleanly to Month / Week / Day calendar heights.
pub fn place_todo_centered_below_date(
    cfg: &mut AppConfig,
    date_rc: RectF,
    item_count: usize,
    screen_w: f32,
    screen_h: f32,
    wa: RectF,
) {
    cfg.todos.panel_visible = true;
    cfg.todos.folded = false;

    let (tw, th) = todo_panel_bounds_size(cfg, item_count, screen_h);
    let (x, y) = centered_pos_below_date(date_rc, tw, th, screen_w, screen_h, wa);

    cfg.todos.anchor = "below_date".to_string();
    cfg.todos.margin_x = 0.0;
    cfg.todos.margin_y = 0.0;
    cfg.todos.x_ratio = (x / screen_w.max(1.0)).clamp(0.0, 0.99) as f64;
    cfg.todos.y_ratio = (y / screen_h.max(1.0)).clamp(0.0, 0.99) as f64;
}

pub fn draw_todo_panel(
    p: &Painter,
    cfg: &AppConfig,
    pal: &Palette,
    items: &[TodoItem],
    rt: &mut TodoPanelRuntime,
    date_rc: Option<RectF>,
    screen_w: f32,
    screen_h: f32,
    wa: RectF,
) {
    rt.row_rects.clear();
    if !cfg.todos.panel_visible {
        rt.rect = RectF::new(0.0, 0.0, 0.0, 0.0);
        return;
    }

    let w = cfg.todos.width.clamp(220.0, 520.0) as f32;
    let pad = 12.0f32;
    let title_h = 28.0f32;
    let row_h = 27.0f32;
    let footer_h = 18.0f32;

    let content_h = (items.len().max(1) as f32) * row_h;
    let h = if cfg.todos.folded {
        pad * 2.0 + title_h
    } else {
        (pad * 2.0 + title_h + 6.0 + content_h + footer_h).min(screen_h * 0.68)
    };
    let (x, y) = if cfg.todos.anchor == "below_date" {
        if let Some(drc) = date_rc.filter(|r| r.w > 1.0 && r.h > 1.0) {
            centered_pos_below_date(drc, w, h, screen_w, screen_h, wa)
        } else {
            resolve_anchored_pos(
                "free",
                cfg.todos.margin_x,
                cfg.todos.margin_y,
                cfg.todos.x_ratio,
                cfg.todos.y_ratio,
                w,
                h,
                screen_w,
                screen_h,
                wa,
            )
        }
    } else {
        resolve_anchored_pos(
            &cfg.todos.anchor,
            cfg.todos.margin_x,
            cfg.todos.margin_y,
            cfg.todos.x_ratio,
            cfg.todos.y_ratio,
            w,
            h,
            screen_w,
            screen_h,
            wa,
        )
    };
    rt.rect = RectF::new(x, y, w, h);

    let op = cfg.todos.opacity;
    p.fill_frosted_panel(x, y, w, h, cfg.appearance.corner_radius as f32, op, pal, false);

    let adap = AdaptiveColors::resolve(rt.adaptive_luma, pal);
    let t = (op as f64 / 65.0).clamp(0.0, 1.0);
    let fg = palette::mix(adap.fg, pal.text, t);
    let sub = palette::mix(adap.sub, pal.text_sub, t);
    let glow = adap.glow.with_alpha(((adap.glow.a as f64) * (1.0 - t)).round() as u8);

    let pending = items.iter().filter(|i| !i.done).count();
    let status = if items.is_empty() {
        i18n::t("空").to_string()
    } else if pending == 0 {
        i18n::t("全部完成").to_string()
    } else {
        format!("{} {}", pending, tr("项未完成", "pending"))
    };

    p.draw_glow_text(i18n::t("待办"), x + pad, y + pad * 0.7, 56.0, title_h, 13.5, FontWeight::SemiBold, fg, glow, TextAlign::Left, true, false);
    p.draw_glow_text(&status, x + pad + 52.0, y + pad * 0.7, w - 140.0, title_h, 11.5, FontWeight::Normal, sub, glow, TextAlign::Left, true, false);

    rt.close_rect = RectF::new(x + w - pad - 18.0, y + pad * 0.7 + 4.0, 18.0, 18.0);
    rt.fold_rect = RectF::new(rt.close_rect.x - 22.0, rt.close_rect.y, 18.0, 18.0);
    rt.add_rect = RectF::new(rt.fold_rect.x - 22.0, rt.close_rect.y, 18.0, 18.0);
    p.draw_glow_text("＋", rt.add_rect.x, rt.add_rect.y, 18.0, 18.0, 13.0, FontWeight::Bold, pal.accent_text, glow, TextAlign::Center, true, false);
    p.draw_glow_text(if cfg.todos.folded { "▾" } else { "▴" }, rt.fold_rect.x, rt.fold_rect.y, 18.0, 18.0, 13.0, FontWeight::Bold, fg, glow, TextAlign::Center, true, false);
    p.draw_glow_text("×", rt.close_rect.x, rt.close_rect.y, 18.0, 18.0, 13.0, FontWeight::Bold, fg, glow, TextAlign::Center, true, false);

    if cfg.todos.folded {
        return;
    }

    let list_y = y + pad * 0.7 + title_h + 4.0;
    let list_h = (y + h - pad - footer_h - list_y).max(row_h);
    rt.max_scroll = (content_h - list_h).max(0.0);
    rt.scroll_y = rt.scroll_y.clamp(0.0, rt.max_scroll);

    p.push_clip(x + pad, list_y, w - pad * 2.0, list_h);
    if items.is_empty() {
        p.draw_glow_text(i18n::t("右键添加待办事项…"), x + pad, list_y, w - pad * 2.0, row_h, 12.0, FontWeight::Normal, sub, glow, TextAlign::Left, true, false);
    } else {
        for (i, it) in items.iter().enumerate() {
            let ry = list_y + (i as f32) * row_h - rt.scroll_y;
            if ry + row_h < list_y || ry > list_y + list_h {
                continue;
            }
            let rrc = RectF::new(x + pad, ry, w - pad * 2.0, row_h);
            rt.row_rects.push((it.id.clone(), rrc));

            // Checkbox
            let cbx = x + pad + 2.0;
            let cby = ry + 6.0;
            if it.done {
                p.fill_rounded_rect(cbx, cby, 14.0, 14.0, 3.0, pal.success);
                p.draw_text("✓", cbx, cby - 1.0, 14.0, 14.0, 10.5, FontWeight::Bold, Rgba::rgb(255, 255, 255), TextAlign::Center, true, false);
            } else {
                p.stroke_rounded_rect(cbx, cby, 14.0, 14.0, 3.0, fg.with_alpha(170), 1.2, false);
            }

            let tcol = if it.done { sub.with_alpha(160) } else { fg };
            let text_w = (w - pad * 2.0 - 94.0).max(60.0);
            p.draw_glow_text(&it.text, cbx + 20.0, ry, text_w, row_h, 12.0, FontWeight::Normal, tcol, glow, TextAlign::Left, true, false);
            if it.done {
                let tw = measure_text(&it.text, 12.0, FontWeight::Normal, text_w).0.min(text_w);
                p.draw_line(cbx + 20.0, ry + row_h * 0.5, cbx + 20.0 + tw, ry + row_h * 0.5, sub.with_alpha(170), 1.0);
            }
            p.draw_glow_text(&it.time_text(), x + w - pad - 68.0, ry, 68.0, row_h, 10.0, FontWeight::Normal, sub, glow, TextAlign::Right, true, false);
        }
    }
    p.pop_clip();

    p.draw_glow_text(
        &if i18n::is_en() {
            format!("{} items · Click to toggle · Right-click menu", items.len())
        } else {
            format!("共 {} 条 · 单击勾选 · 右键管理", items.len())
        },
        x + pad,
        y + h - pad * 0.5 - footer_h,
        w - pad * 2.0,
        footer_h,
        10.0,
        FontWeight::Normal,
        sub,
        glow,
        TextAlign::Left,
        true,
        false,
    );
}

// =========================================================================
// NoteCard (`Ui/NoteCard.cs`)
// =========================================================================

#[derive(Debug, Clone)]
pub struct NoteCardRuntime {
    pub id: String,
    pub rect: RectF,
    pub add_rect: RectF,
    pub fold_rect: RectF,
    pub close_rect: RectF,
    pub resize_rect: RectF,
    pub adaptive_luma: f64,
}

pub fn draw_note_card(
    p: &Painter,
    cfg: &AppConfig,
    pal: &Palette,
    note: &NoteItem,
    locked: bool,
    locked_w: f32,
    screen_w: f32,
    screen_h: f32,
    adaptive_luma: f64,
) -> NoteCardRuntime {
    let w = if locked {
        locked_w
    } else {
        (note.width as f32).clamp(168.0, 520.0)
    };
    let h = if locked {
        110.0
    } else if note.folded {
        36.0
    } else if note.height >= 74.0 {
        (note.height as f32).clamp(74.0, 620.0)
    } else {
        let (_, th) = measure_text(&note.text, 12.0, FontWeight::Normal, (w - 24.0).max(80.0));
        (th + 54.0).clamp(96.0, 420.0)
    };
    let x = ((note.x_ratio as f32) * screen_w).clamp(0.0, (screen_w - w).max(0.0));
    let y = ((note.y_ratio as f32) * screen_h).clamp(0.0, (screen_h - h).max(0.0));
    let rect = RectF::new(x, y, w, h);

    let paper = Rgba::from_hex(&note.color).unwrap_or(Rgba::rgb(0xFF, 0xF3, 0xB0));
    let op = cfg.notes.opacity.clamp(0, 100);
    let alpha = if op == 0 {
        1u8
    } else {
        ((op as f32 / 100.0) * 245.0).round().clamp(1.0, 248.0) as u8
    };

    // Soft 2-layer drop shadow when opaque
    if op >= 15 {
        p.fill_rounded_rect(x + 2.0, y + 3.0, w, h, 8.0, Rgba::argb(26, 0, 0, 0));
    }
    p.fill_rounded_rect(x, y, w, h, 8.0, paper.with_alpha(alpha));
    p.stroke_rounded_rect(
        x + 0.5,
        y + 0.5,
        w - 1.0,
        h - 1.0,
        8.0,
        if op == 0 { pal.border_clear } else { Rgba::argb(60, 0, 0, 0) },
        1.0,
        false,
    );

    // 15px top-right dog-ear folded triangle
    let ear = 15.0f32;
    p.fill_polygon(
        &[(x + w - ear, y), (x + w, y + ear), (x + w - ear, y + ear)],
        Rgba::argb(if op == 0 { 45 } else { 55 }, 0, 0, 0),
    );

    let adap = AdaptiveColors::resolve(adaptive_luma, pal);
    let t = (op as f64 / 55.0).clamp(0.0, 1.0);
    let fg = palette::mix(adap.fg, Rgba::rgb(0x2B, 0x24, 0x18), t);
    let sub = palette::mix(adap.sub, Rgba::rgb(0x6E, 0x62, 0x4E), t);
    let glow = adap.glow.with_alpha(((adap.glow.a as f64) * (1.0 - t)).round() as u8);

    let mut add_rect = RectF::new(0.0, 0.0, 0.0, 0.0);
    let mut fold_rect = RectF::new(0.0, 0.0, 0.0, 0.0);
    let mut close_rect = RectF::new(0.0, 0.0, 0.0, 0.0);
    let mut resize_rect = RectF::new(0.0, 0.0, 0.0, 0.0);

    if locked {
        p.draw_glow_text("🔒", x + 10.0, y + 8.0, 22.0, 20.0, 12.0, FontWeight::Normal, fg, glow, TextAlign::Left, true, false);
        p.draw_line(x + 10.0, y + 34.0, x + w - 10.0, y + 34.0, Rgba::argb(24, 0, 0, 0), 1.0);
        p.draw_glow_text(i18n::t("🔒  点击解锁"), x + 10.0, y + 44.0, w - 20.0, 36.0, 13.0, FontWeight::SemiBold, fg, glow, TextAlign::Center, true, false);
    } else {
        let title_str = if note.title.trim().is_empty() {
            i18n::t("便条")
        } else {
            note.title.trim()
        };
        let pin_prefix = if note.pinned { "📌 " } else { "" };
        let show_time = w >= 215.0;
        let title_right_pad = if show_time { 122.0 } else { 76.0 };
        p.draw_glow_text(
            &format!("{}{}", pin_prefix, title_str),
            x + 10.0,
            y + 7.0,
            (w - title_right_pad).max(36.0),
            21.0,
            12.5,
            FontWeight::SemiBold,
            fg,
            glow,
            TextAlign::Left,
            true,
            false,
        );
        if show_time {
            p.draw_glow_text(
                &note.time_text(),
                x + w - 118.0,
                y + 7.0,
                44.0,
                21.0,
                10.0,
                FontWeight::Normal,
                sub,
                glow,
                TextAlign::Right,
                true,
                false,
            );
        }
        close_rect = RectF::new(x + w - 30.0, y + 7.0, 18.0, 20.0);
        fold_rect = RectF::new(close_rect.x - 20.0, y + 7.0, 18.0, 20.0);
        add_rect = RectF::new(fold_rect.x - 20.0, y + 7.0, 18.0, 20.0);
        p.draw_glow_text("＋", add_rect.x, add_rect.y, 18.0, 20.0, 12.5, FontWeight::Bold, pal.accent_text, glow, TextAlign::Center, true, false);
        p.draw_glow_text(if note.folded { "▾" } else { "▴" }, fold_rect.x, fold_rect.y, 18.0, 20.0, 12.0, FontWeight::Bold, fg, glow, TextAlign::Center, true, false);
        p.draw_glow_text("×", close_rect.x, close_rect.y, 18.0, 20.0, 13.0, FontWeight::Bold, fg, glow, TextAlign::Center, true, false);

        if !note.folded {
            p.draw_line(x + 10.0, y + 31.0, x + w - 10.0, y + 31.0, fg.with_alpha(38), 1.0);
            let body = if note.text.trim().is_empty() {
                i18n::t("双击编辑便条内容…")
            } else {
                &note.text
            };
            p.draw_glow_text(
                body,
                x + 10.0,
                y + 36.0,
                w - 20.0,
                (h - 46.0).max(18.0),
                12.0,
                FontWeight::Normal,
                if note.text.trim().is_empty() { sub } else { fg },
                glow,
                TextAlign::Left,
                false,
                true,
            );
            resize_rect = RectF::new(x + w - 15.0, y + h - 15.0, 15.0, 15.0);
            let gc = sub.with_alpha(120);
            for d in [4.0f32, 8.0, 12.0] {
                p.draw_line(x + w - d, y + h - 2.0, x + w - 2.0, y + h - d, gc, 1.0);
            }
        }
    }

    NoteCardRuntime {
        id: note.id.clone(),
        rect,
        add_rect,
        fold_rect,
        close_rect,
        resize_rect,
        adaptive_luma,
    }
}

// =========================================================================
// MonitorPanel (`Ui/MonitorPanel.cs` + Customizable Multi-Style Layout)
// =========================================================================

#[derive(Debug, Clone)]
pub struct MonitorPanelRuntime {
    pub rect: RectF,
    pub adaptive_luma: f64,
    pub net_switch_rects: Vec<RectF>,
    pub edit_mode: bool,
    pub edit_done_rect: Option<RectF>,
    pub edit_col_toggle_rect: Option<RectF>,
    pub edit_ctrl_rects: Vec<(String, RectF)>,
    pub group_rects: Vec<(MonitorGroup, bool, RectF)>,
    pub left_col_rect: Option<RectF>,
    pub right_col_rect: Option<RectF>,
    pub drag_group: Option<MonitorGroup>,
    pub drag_cursor: Option<(f32, f32)>,
    pub drag_insert: Option<(bool, Option<MonitorGroup>, RectF)>,
}

impl Default for MonitorPanelRuntime {
    fn default() -> Self {
        Self {
            rect: RectF::new(40.0, 560.0, 300.0, 300.0),
            adaptive_luma: -1.0,
            net_switch_rects: Vec::new(),
            edit_mode: false,
            edit_done_rect: None,
            edit_col_toggle_rect: None,
            edit_ctrl_rects: Vec::new(),
            group_rects: Vec::new(),
            left_col_rect: None,
            right_col_rect: None,
            drag_group: None,
            drag_cursor: None,
            drag_insert: None,
        }
    }
}

struct PreparedMetric {
    meta: &'static MonitorMetricMeta,
    style: MetricStyle,
    val_text: String,
    ring_text: String,
    frac: f32,
    warn_level: u8, // 0=normal, 1=warn, 2=crit
    history: Vec<f64>,
    history2: Vec<f64>,
    history_max: Option<f64>,
}

struct PreparedGroup {
    group: MonitorGroup,
    title: String,
    subtitle: String,
    items: Vec<PreparedMetric>,
}

fn prepare_metric(
    meta: &'static MonitorMetricMeta,
    style: MetricStyle,
    snap: &MonitorSnapshot,
    auto_hide_unavail: bool,
) -> Option<PreparedMetric> {
    let (avail, _) = monitor::preview_metric_value(snap, meta.id);
    if auto_hide_unavail && !avail {
        return None;
    }

    let val_text;
    let mut ring_text = String::new();
    let mut frac = 0.0f32;
    let mut warn_level = 0u8;
    let mut history = Vec::new();
    let mut history2 = Vec::new();
    let mut history_max = None;

    match meta.id {
        "cpu_load" => {
            val_text = format!("{:.0}%", snap.cpu_load);
            ring_text = val_text.clone();
            frac = (snap.cpu_load / 100.0).clamp(0.0, 1.0) as f32;
            warn_level = if snap.cpu_load >= 85.0 { 2 } else if snap.cpu_load >= 60.0 { 1 } else { 0 };
            history = snap.cpu_history.clone();
            history_max = Some(100.0);
        }
        "cpu_temp" => {
            val_text = monitor::fmt_temp(snap.cpu_temp, snap.cpu_temp_approx);
            ring_text = if snap.cpu_temp.is_finite() && snap.cpu_temp > 0.0 {
                format!("{:.0}°", snap.cpu_temp)
            } else {
                "—".to_string()
            };
            frac = (snap.cpu_temp / 100.0).clamp(0.0, 1.0) as f32;
            warn_level = if snap.cpu_temp >= 85.0 { 2 } else if snap.cpu_temp >= 70.0 { 1 } else { 0 };
            history = snap.cpu_temp_history.clone();
            history_max = Some(100.0);
        }
        "cpu_clock" => {
            let ghz = if snap.cpu_clock.is_finite() { snap.cpu_clock / 1000.0 } else { f64::NAN };
            val_text = monitor::fmt_with_unit(ghz, " GHz");
            ring_text = if ghz.is_finite() { format!("{:.1}G", ghz) } else { "—".to_string() };
            frac = (ghz / 5.5).clamp(0.0, 1.0) as f32;
            history = snap.cpu_clock_history.clone();
            history_max = Some(5.5);
        }
        "cpu_fan" => {
            val_text = monitor::fmt_fan(snap.cpu_fan, snap.fan_unsupported);
            ring_text = if snap.cpu_fan.is_finite() && snap.cpu_fan > 0.0 {
                format!("{:.0}", snap.cpu_fan)
            } else {
                "—".to_string()
            };
            frac = (snap.cpu_fan / 2500.0).clamp(0.0, 1.0) as f32;
            history = snap.cpu_fan_history.clone();
        }
        "cpu_power" => {
            val_text = monitor::fmt_with_unit(snap.cpu_power, " W");
            ring_text = if snap.cpu_power.is_finite() { format!("{:.0}W", snap.cpu_power) } else { "—".to_string() };
            frac = (snap.cpu_power / 150.0).clamp(0.0, 1.0) as f32;
            history = snap.cpu_power_history.clone();
        }
        "cpu_voltage" => {
            val_text = if snap.cpu_voltage.is_finite() { format!("{:.2} V", snap.cpu_voltage) } else { "—".to_string() };
            ring_text = if snap.cpu_voltage.is_finite() { format!("{:.2}V", snap.cpu_voltage) } else { "—".to_string() };
            frac = (snap.cpu_voltage / 1.6).clamp(0.0, 1.0) as f32;
            history = snap.cpu_voltage_history.clone();
            history_max = Some(1.6);
        }
        "cpu_cores" => {
            val_text = format!("{} {}", snap.cpu_cores, tr("线程", "threads"));
            ring_text = format!("{}", snap.cpu_cores);
        }
        "gpu_temp" => {
            val_text = monitor::fmt_temp(snap.gpu_temp, false);
            ring_text = if snap.gpu_temp.is_finite() && snap.gpu_temp > 0.0 { format!("{:.0}°", snap.gpu_temp) } else { "—".to_string() };
            frac = (snap.gpu_temp / 100.0).clamp(0.0, 1.0) as f32;
            warn_level = if snap.gpu_temp >= 85.0 { 2 } else if snap.gpu_temp >= 70.0 { 1 } else { 0 };
            history = snap.gpu_temp_history.clone();
            history_max = Some(100.0);
        }
        "gpu_load" => {
            val_text = monitor::fmt_with_unit(snap.gpu_load, "%");
            ring_text = if snap.gpu_load.is_finite() { format!("{:.0}%", snap.gpu_load) } else { "—".to_string() };
            frac = (snap.gpu_load / 100.0).clamp(0.0, 1.0) as f32;
            warn_level = if snap.gpu_load >= 88.0 { 2 } else { 0 };
            history = snap.gpu_load_history.clone();
            history_max = Some(100.0);
        }
        "gpu_vram" => {
            val_text = if snap.gpu_mem_total_mb.is_finite() && snap.gpu_mem_total_mb > 0.0 {
                let used = if snap.gpu_mem_used_mb.is_finite() { snap.gpu_mem_used_mb / 1024.0 } else { 0.0 };
                format!("{:.1}/{:.1} GB", used, snap.gpu_mem_total_mb / 1024.0)
            } else {
                "—".to_string()
            };
            let pct = snap.gpu_vram_percent();
            ring_text = if pct.is_finite() { format!("{:.0}%", pct) } else { "—".to_string() };
            frac = if pct.is_finite() { (pct / 100.0).clamp(0.0, 1.0) as f32 } else { 0.0 };
            history = snap.gpu_vram_history.clone();
            history_max = Some(100.0);
        }
        "gpu_fan" => {
            if snap.gpu_fan_pct.is_finite() {
                val_text = format!("{:.0}%", snap.gpu_fan_pct);
                ring_text = val_text.clone();
                frac = (snap.gpu_fan_pct / 100.0).clamp(0.0, 1.0) as f32;
            } else if snap.gpu_fan_rpm.is_finite() {
                val_text = format!("{:.0} RPM", snap.gpu_fan_rpm);
                ring_text = format!("{:.0}", snap.gpu_fan_rpm);
                frac = (snap.gpu_fan_rpm / 3000.0).clamp(0.0, 1.0) as f32;
            } else {
                val_text = "—".to_string();
                ring_text = "—".to_string();
            }
            history = snap.gpu_fan_history.clone();
        }
        "gpu_mem_load" => {
            val_text = monitor::fmt_with_unit(snap.gpu_mem_load, "%");
            ring_text = if snap.gpu_mem_load.is_finite() { format!("{:.0}%", snap.gpu_mem_load) } else { "—".to_string() };
            frac = (snap.gpu_mem_load / 100.0).clamp(0.0, 1.0) as f32;
            history = snap.gpu_mem_load_history.clone();
            history_max = Some(100.0);
        }
        "gpu_power" => {
            val_text = monitor::fmt_with_unit(snap.gpu_power_w, " W");
            ring_text = if snap.gpu_power_w.is_finite() { format!("{:.0}W", snap.gpu_power_w) } else { "—".to_string() };
            frac = (snap.gpu_power_w / 300.0).clamp(0.0, 1.0) as f32;
            history = snap.gpu_power_history.clone();
        }
        "gpu_clock" => {
            val_text = if snap.gpu_clock_mhz.is_finite() { format!("{:.0} MHz", snap.gpu_clock_mhz) } else { "—".to_string() };
            ring_text = if snap.gpu_clock_mhz.is_finite() { format!("{:.1}G", snap.gpu_clock_mhz / 1000.0) } else { "—".to_string() };
            frac = (snap.gpu_clock_mhz / 2800.0).clamp(0.0, 1.0) as f32;
            history = snap.gpu_clock_history.clone();
        }
        "mem_phys" => {
            let pct = snap.mem_percent();
            val_text = format!("{:.1} / {:.1} GB", snap.mem_used_mb / 1024.0, snap.mem_total_mb / 1024.0);
            ring_text = format!("{:.0}%", pct);
            frac = (pct / 100.0).clamp(0.0, 1.0) as f32;
            warn_level = if pct >= 88.0 { 2 } else { 0 };
            history = snap.mem_history.clone();
            history_max = Some(100.0);
        }
        "mem_avail" => {
            let avail_pct = if snap.mem_total_mb > 0.0 {
                (snap.mem_avail_mb / snap.mem_total_mb * 100.0).clamp(0.0, 100.0)
            } else {
                0.0
            };
            val_text = format!("{:.1} GB", snap.mem_avail_mb / 1024.0);
            ring_text = val_text.clone();
            frac = (avail_pct / 100.0).clamp(0.0, 1.0) as f32;
        }
        "mem_commit" => {
            let pct = snap.mem_commit_percent();
            val_text = format!("{:.1} / {:.1} GB", snap.mem_commit_used_mb / 1024.0, snap.mem_commit_total_mb / 1024.0);
            ring_text = format!("{:.0}%", pct);
            frac = (pct / 100.0).clamp(0.0, 1.0) as f32;
            history = snap.mem_commit_history.clone();
            history_max = Some(100.0);
        }
        "net_speed" => {
            val_text = format!(
                "↓ {}  ↑ {}",
                monitor::fmt_net_rate(snap.net_down_bps),
                monitor::fmt_net_rate(snap.net_up_bps)
            );
            let peak = snap
                .net_down_history
                .iter()
                .chain(snap.net_up_history.iter())
                .copied()
                .fold(1024.0 * 64.0_f64, f64::max);
            frac = ((snap.net_down_bps + snap.net_up_bps) / peak).clamp(0.0, 1.0) as f32;
            history = snap.net_down_history.clone();
            history2 = snap.net_up_history.clone();
        }
        "net_down" => {
            val_text = monitor::fmt_net_rate(snap.net_down_bps);
            ring_text = val_text.clone();
            let peak = snap.net_down_history.iter().copied().fold(1024.0 * 64.0_f64, f64::max);
            frac = (snap.net_down_bps / peak).clamp(0.0, 1.0) as f32;
            history = snap.net_down_history.clone();
        }
        "net_up" => {
            val_text = monitor::fmt_net_rate(snap.net_up_bps);
            ring_text = val_text.clone();
            let peak = snap.net_up_history.iter().copied().fold(1024.0 * 64.0_f64, f64::max);
            frac = (snap.net_up_bps / peak).clamp(0.0, 1.0) as f32;
            history = snap.net_up_history.clone();
        }
        "net_adapter" => {
            val_text = if snap.net_adapter.is_empty() { "—".to_string() } else { snap.net_adapter.clone() };
        }
        "net_traffic" => {
            val_text = format!(
                "↓ {} / ↑ {}",
                monitor::fmt_bytes_total(snap.net_rx_total_bytes),
                monitor::fmt_bytes_total(snap.net_tx_total_bytes)
            );
        }
        "disk_io" => {
            let r = if snap.disk_read_bps.is_finite() { snap.disk_read_bps } else { 0.0 };
            let w = if snap.disk_write_bps.is_finite() { snap.disk_write_bps } else { 0.0 };
            val_text = format!(
                "{}{}  {}{}",
                tr("读", "R"),
                monitor::fmt_net_rate(r),
                tr("写", "W"),
                monitor::fmt_net_rate(w)
            );
            let peak = snap
                .disk_read_history
                .iter()
                .chain(snap.disk_write_history.iter())
                .copied()
                .fold(1024.0 * 1024.0_f64, f64::max);
            frac = ((r + w) / peak).clamp(0.0, 1.0) as f32;
            history = snap.disk_read_history.clone();
            history2 = snap.disk_write_history.clone();
        }
        "disk_active" => {
            val_text = monitor::fmt_with_unit(snap.disk_active_pct, "%");
            ring_text = if snap.disk_active_pct.is_finite() { format!("{:.0}%", snap.disk_active_pct) } else { "—".to_string() };
            frac = (snap.disk_active_pct / 100.0).clamp(0.0, 1.0) as f32;
            history = snap.disk_active_history.clone();
            history_max = Some(100.0);
        }
        "disk_sys" => {
            if let Some(d) = snap.system_drive() {
                val_text = format!("{} {:.0}/{:.0} GB", d.letter, d.used_gb, d.total_gb);
                ring_text = format!("{:.0}%", d.percent());
                frac = (d.percent() / 100.0).clamp(0.0, 1.0) as f32;
                warn_level = if d.percent() >= 90.0 { 2 } else { 0 };
            } else {
                val_text = "—".to_string();
                ring_text = "—".to_string();
            }
        }
        "disk_all" => {
            if snap.disk_drives.is_empty() {
                val_text = "—".to_string();
            } else {
                let parts: Vec<String> = snap
                    .disk_drives
                    .iter()
                    .take(4)
                    .map(|d| format!("{} {:.0}%", d.letter, d.percent()))
                    .collect();
                val_text = parts.join("  ");
                let avg = snap.disk_drives.iter().map(|d| d.percent()).sum::<f64>()
                    / (snap.disk_drives.len() as f64);
                frac = (avg / 100.0).clamp(0.0, 1.0) as f32;
            }
        }
        "sys_battery" => {
            if !snap.battery_present {
                val_text = tr("交流供电", "AC Power").to_string();
                ring_text = "AC".to_string();
                frac = 1.0;
            } else if snap.battery_pct.is_finite() {
                let tag = if snap.battery_charging {
                    tr("⚡充电", "⚡")
                } else if snap.battery_ac_online {
                    tr("🔌", "🔌")
                } else {
                    ""
                };
                val_text = format!("{:.0}% {}", snap.battery_pct, tag).trim().to_string();
                ring_text = format!("{:.0}%", snap.battery_pct);
                frac = (snap.battery_pct / 100.0).clamp(0.0, 1.0) as f32;
                warn_level = if snap.battery_pct <= 20.0 && !snap.battery_charging { 2 } else { 0 };
            } else {
                val_text = "—".to_string();
                ring_text = "—".to_string();
            }
        }
        "sys_uptime" => {
            val_text = monitor::fmt_uptime(snap.sys_uptime_sec);
        }
        "sys_procs" => {
            val_text = format!("{}P · {}T · {}H", snap.sys_processes, snap.sys_threads, snap.sys_handles);
        }
        _ => {
            let (_, prev) = monitor::preview_metric_value(snap, meta.id);
            val_text = prev;
        }
    }

    Some(PreparedMetric {
        meta,
        style,
        val_text,
        ring_text,
        frac,
        warn_level,
        history,
        history2,
        history_max,
    })
}

fn build_prepared_group_one(
    cfg: &AppConfig,
    snap: &MonitorSnapshot,
    group: MonitorGroup,
) -> Option<PreparedGroup> {
    let m = &cfg.monitor;
    if !m.group_enabled(group) {
        return None;
    }
    // Preserve legacy GPU gating: if GPU probe failed completely and no metrics are valid, skip block
    if group == MonitorGroup::Gpu && !snap.gpu_ok {
        return None;
    }
    let ordered = m.ordered_enabled_metrics_in_group(group);
    let mut items = Vec::with_capacity(ordered.len());
    for (meta, style) in ordered {
        if let Some(pm) = prepare_metric(meta, style, snap, m.auto_hide_unavailable) {
            items.push(pm);
        }
    }
    if items.is_empty() {
        return None;
    }

    let (title, subtitle) = match group {
        MonitorGroup::Clock => (String::new(), String::new()),
        MonitorGroup::Cpu => (i18n::t("处理器").to_string(), snap.cpu_name.clone()),
        MonitorGroup::Gpu => (i18n::t("显卡").to_string(), snap.gpu_name.clone()),
        MonitorGroup::Memory => (i18n::t("内存").to_string(), String::new()),
        MonitorGroup::Net => (i18n::t("网络").to_string(), snap.net_adapter.clone()),
        MonitorGroup::Disk => (
            tr("磁盘", "Disk").to_string(),
            snap.system_drive()
                .map(|d| format!("{} {:.0}/{:.0} GB", d.letter, d.used_gb, d.total_gb))
                .unwrap_or_default(),
        ),
        MonitorGroup::System => (tr("电源与系统", "System").to_string(), String::new()),
    };

    Some(PreparedGroup {
        group,
        title,
        subtitle,
        items,
    })
}

fn build_prepared_groups(cfg: &AppConfig, snap: &MonitorSnapshot) -> Vec<PreparedGroup> {
    cfg.monitor
        .ordered_groups()
        .into_iter()
        .filter_map(|g| build_prepared_group_one(cfg, snap, g))
        .collect()
}

fn build_prepared_columns(
    cfg: &AppConfig,
    snap: &MonitorSnapshot,
) -> (Vec<PreparedGroup>, Vec<PreparedGroup>) {
    let left = cfg
        .monitor
        .ordered_groups_in_column(false)
        .into_iter()
        .filter_map(|g| build_prepared_group_one(cfg, snap, g))
        .collect();
    let right = cfg
        .monitor
        .ordered_groups_in_column(true)
        .into_iter()
        .filter_map(|g| build_prepared_group_one(cfg, snap, g))
        .collect();
    (left, right)
}

fn is_classic_ring_plus_bars(grp: &PreparedGroup) -> bool {
    if grp.group == MonitorGroup::Clock || grp.items.len() < 2 || grp.items.len() > 5 {
        return false;
    }
    let first_is_ring = grp.items[0].style == MetricStyle::Ring;
    let rest_all_bar_or_text = grp.items[1..]
        .iter()
        .all(|it| matches!(it.style, MetricStyle::Bar | MetricStyle::Text));
    first_is_ring && rest_all_bar_or_text
}

fn is_classic_single_mem_bar(grp: &PreparedGroup) -> bool {
    grp.group == MonitorGroup::Memory
        && grp.items.len() == 1
        && grp.items[0].meta.id == "mem_phys"
        && grp.items[0].style == MetricStyle::Bar
}

fn is_classic_single_net_curve(grp: &PreparedGroup) -> bool {
    grp.group == MonitorGroup::Net
        && grp.items.len() == 1
        && grp.items[0].meta.id == "net_speed"
        && grp.items[0].style == MetricStyle::Curve
}

fn measure_group_height(grp: &PreparedGroup, k: f32) -> f32 {
    if grp.group == MonitorGroup::Clock {
        let has_lunar = grp.items.iter().any(|i| i.meta.id == "clock_lunar");
        return if has_lunar { 54.0 * k } else { 44.0 * k };
    }
    if is_classic_single_mem_bar(grp) {
        return 54.0 * k;
    }
    if is_classic_single_net_curve(grp) {
        return 64.0 * k;
    }
    if is_classic_ring_plus_bars(grp) {
        let right_h = (grp.items.len() - 1) as f32 * 17.0 * k;
        return 20.0 * k + right_h.max(66.0 * k) + 4.0 * k;
    }

    let mut h = 20.0 * k; // Header row
    let mut i = 0usize;
    while i < grp.items.len() {
        let item = &grp.items[i];
        match item.style {
            MetricStyle::Ring => {
                let mut count = 0usize;
                while i + count < grp.items.len() && grp.items[i + count].style == MetricStyle::Ring {
                    count += 1;
                }
                let rows = (count + 2) / 3;
                h += (rows as f32) * 62.0 * k;
                i += count;
            }
            MetricStyle::Curve => {
                h += 58.0 * k;
                i += 1;
            }
            MetricStyle::Bar | MetricStyle::Text => {
                h += 17.0 * k;
                i += 1;
            }
        }
    }
    h
}

fn measure_card_height(grp: &PreparedGroup, k: f32, edit_mode: bool) -> f32 {
    let base = measure_group_height(grp, k);
    if edit_mode {
        base + 24.0 * k
    } else {
        base
    }
}

fn measure_col_height(groups: &[PreparedGroup], k: f32, gap: f32, edit_mode: bool) -> f32 {
    if groups.is_empty() {
        return if edit_mode { 72.0 * k } else { 0.0 };
    }
    let mut h = 0.0f32;
    for (idx, grp) in groups.iter().enumerate() {
        if idx > 0 {
            h += gap;
        }
        h += measure_card_height(grp, k, edit_mode);
    }
    h
}

pub fn monitor_panel_size(cfg: &AppConfig, snap: &MonitorSnapshot) -> (f32, f32) {
    monitor_panel_size_inner(cfg, snap, false)
}

fn monitor_panel_size_inner(cfg: &AppConfig, snap: &MonitorSnapshot, edit_mode: bool) -> (f32, f32) {
    let m = &cfg.monitor;
    let k = m.scale.clamp(0.7, 2.4) as f32;
    let pad = 15.0 * k;
    let gap = 9.0 * k;
    let edit_bar_h = if edit_mode { 30.0 * k } else { 0.0 };

    if m.columns == 2 {
        let (left_g, right_g) = build_prepared_columns(cfg, snap);
        if left_g.is_empty() && right_g.is_empty() {
            return (300.0 * k, pad * 2.0 + edit_bar_h);
        }
        if !edit_mode && (left_g.is_empty() || right_g.is_empty()) {
            let only = if !left_g.is_empty() { &left_g } else { &right_g };
            let w = 300.0 * k;
            let total_h = pad * 2.0 + measure_col_height(only, k, gap, false);
            return (w, total_h);
        }
        let col_w = 270.0 * k;
        let col_gap = 14.0 * k;
        let w = pad * 2.0 + col_w * 2.0 + col_gap;
        let lh = measure_col_height(&left_g, k, gap, edit_mode);
        let rh = measure_col_height(&right_g, k, gap, edit_mode);
        let total_h = pad * 2.0 + edit_bar_h + lh.max(rh);
        (w, total_h)
    } else {
        let groups = build_prepared_groups(cfg, snap);
        if groups.is_empty() {
            return (300.0 * k, pad * 2.0 + edit_bar_h);
        }
        let w = 300.0 * k;
        let total_h = pad * 2.0 + edit_bar_h + measure_col_height(&groups, k, gap, edit_mode);
        (w, total_h)
    }
}

pub fn draw_monitor_panel(
    p: &Painter,
    cfg: &AppConfig,
    pal: &Palette,
    snap: &MonitorSnapshot,
    rt: &mut MonitorPanelRuntime,
    screen_w: f32,
    screen_h: f32,
    wa: RectF,
) {
    let m = &cfg.monitor;
    rt.net_switch_rects.clear();
    rt.edit_done_rect = None;
    rt.edit_col_toggle_rect = None;
    rt.edit_ctrl_rects.clear();
    rt.group_rects.clear();
    rt.left_col_rect = None;
    rt.right_col_rect = None;

    if !m.enabled || m.enabled_module_ids().is_empty() {
        rt.rect = RectF::new(0.0, 0.0, 0.0, 0.0);
        rt.edit_mode = false;
        rt.drag_group = None;
        return;
    }

    let k = m.scale.clamp(0.7, 2.4) as f32;
    let pad = 15.0 * k;
    let gap = 9.0 * k;
    let edit_mode = rt.edit_mode;
    let (w, total_h) = monitor_panel_size_inner(cfg, snap, edit_mode);

    let (x, y) = resolve_anchored_pos(
        &m.anchor,
        m.margin_x,
        m.margin_y,
        m.x_ratio,
        m.y_ratio,
        w,
        total_h,
        screen_w,
        screen_h,
        wa,
    );
    rt.rect = RectF::new(x, y, w, total_h);

    p.fill_frosted_panel(x, y, w, total_h, cfg.appearance.corner_radius as f32, m.opacity, pal, edit_mode);

    let adap = AdaptiveColors::resolve(rt.adaptive_luma, pal);
    let t = (m.opacity as f64 / 65.0).clamp(0.0, 1.0);
    let fg = palette::mix(adap.fg, pal.text, t);
    let sub = palette::mix(adap.sub, pal.text_sub, t);
    let glow = adap.glow.with_alpha(((adap.glow.a as f64) * (1.0 - t)).round() as u8);
    let track = fg.with_alpha(36);

    let mut content_y = y + pad;
    if edit_mode {
        let bar_h = 22.0 * k;
        let inner_w = w - pad * 2.0;
        let done_w = 54.0 * k;
        let col_w_btn = 58.0 * k;
        let done_rc = RectF::new(x + pad + inner_w - done_w, content_y, done_w, bar_h);
        let col_rc = RectF::new(done_rc.x - col_w_btn - 6.0 * k, content_y, col_w_btn, bar_h);
        let hint_w = (col_rc.x - (x + pad) - 6.0 * k).max(40.0 * k);

        p.draw_glow_text(
            tr("排版编辑 · 拖动卡片或点按钮移动", "Layout Edit · Drag or click buttons"),
            x + pad,
            content_y,
            hint_w,
            bar_h,
            10.5 * k,
            FontWeight::SemiBold,
            pal.accent_text,
            glow,
            TextAlign::Left,
            true,
            false,
        );

        let col_lbl = if m.columns == 2 { tr("2列 ⇄", "2 Cols") } else { tr("1列 ⇄", "1 Col") };
        p.fill_rounded_rect(col_rc.x, col_rc.y, col_rc.w, col_rc.h, 5.0 * k, track.with_alpha(65));
        p.stroke_rounded_rect(col_rc.x, col_rc.y, col_rc.w, col_rc.h, 5.0 * k, fg.with_alpha(60), 0.9, false);
        p.draw_glow_text(col_lbl, col_rc.x, col_rc.y, col_rc.w, col_rc.h, 10.0 * k, FontWeight::SemiBold, fg, glow, TextAlign::Center, true, false);
        rt.edit_col_toggle_rect = Some(col_rc);

        p.fill_rounded_rect(done_rc.x, done_rc.y, done_rc.w, done_rc.h, 5.0 * k, pal.accent);
        p.draw_text(tr("完成 ✓", "Done ✓"), done_rc.x, done_rc.y, done_rc.w, done_rc.h, 10.0 * k, FontWeight::Bold, Rgba::rgb(255, 255, 255), TextAlign::Center, true, false);
        rt.edit_done_rect = Some(done_rc);

        content_y += 30.0 * k;
    }

    if m.columns == 2 {
        let (left_g, right_g) = build_prepared_columns(cfg, snap);
        if left_g.is_empty() && right_g.is_empty() {
            return;
        }
        if !edit_mode && (left_g.is_empty() || right_g.is_empty()) {
            let only = if !left_g.is_empty() { &left_g } else { &right_g };
            let inner_w = w - pad * 2.0;
            let mut cy = content_y;
            for (idx, grp) in only.iter().enumerate() {
                let gh = measure_card_height(grp, k, false);
                let is_r = !left_g.is_empty();
                draw_group_card(p, grp, cfg, snap, rt, x + pad, cy, inner_w, gh, k, !is_r, idx, only.len(), true, pal, fg, sub, glow, track);
                cy += gh + gap;
            }
            return;
        }

        let col_w = 270.0 * k;
        let col_gap = 14.0 * k;
        let lx = x + pad;
        let rx = lx + col_w + col_gap;
        let lh = measure_col_height(&left_g, k, gap, edit_mode);
        let rh = measure_col_height(&right_g, k, gap, edit_mode);
        let col_h = lh.max(rh).max(72.0 * k);
        rt.left_col_rect = Some(RectF::new(lx, content_y, col_w, col_h));
        rt.right_col_rect = Some(RectF::new(rx, content_y, col_w, col_h));

        if left_g.is_empty() && edit_mode {
            draw_empty_column_dropzone(p, lx, content_y, col_w, 72.0 * k, k, sub, glow, track);
        } else {
            let mut ly = content_y;
            for (idx, grp) in left_g.iter().enumerate() {
                let gh = measure_card_height(grp, k, edit_mode);
                draw_group_card(p, grp, cfg, snap, rt, lx, ly, col_w, gh, k, false, idx, left_g.len(), true, pal, fg, sub, glow, track);
                ly += gh + gap;
            }
        }

        if right_g.is_empty() && edit_mode {
            draw_empty_column_dropzone(p, rx, content_y, col_w, 72.0 * k, k, sub, glow, track);
        } else {
            let mut ry = content_y;
            for (idx, grp) in right_g.iter().enumerate() {
                let gh = measure_card_height(grp, k, edit_mode);
                draw_group_card(p, grp, cfg, snap, rt, rx, ry, col_w, gh, k, true, idx, right_g.len(), true, pal, fg, sub, glow, track);
                ry += gh + gap;
            }
        }

        let div_bot = content_y + col_h;
        if div_bot > content_y + 10.0 * k {
            let div_x = lx + col_w + col_gap * 0.5;
            p.draw_line(div_x, content_y, div_x, div_bot, fg.with_alpha(28), 1.0);
        }
    } else {
        let groups = build_prepared_groups(cfg, snap);
        if groups.is_empty() {
            return;
        }
        let inner_w = w - pad * 2.0;
        let mut cy = content_y;
        let col_h = measure_col_height(&groups, k, gap, edit_mode);
        rt.left_col_rect = Some(RectF::new(x + pad, content_y, inner_w, col_h));
        for (idx, grp) in groups.iter().enumerate() {
            let gh = measure_card_height(grp, k, edit_mode);
            draw_group_card(p, grp, cfg, snap, rt, x + pad, cy, inner_w, gh, k, false, idx, groups.len(), false, pal, fg, sub, glow, track);
            cy += gh + gap;
        }
    }

    // Drag insertion indicator & floating badge while rearranging in edit mode
    if edit_mode {
        if let Some((_, _, line_rc)) = rt.drag_insert {
            p.fill_rounded_rect(line_rc.x, line_rc.y, line_rc.w, line_rc.h, 1.5 * k, pal.accent);
            p.fill_ellipse(line_rc.x, line_rc.y + line_rc.h * 0.5, 4.0 * k, 4.0 * k, pal.accent);
            p.fill_ellipse(line_rc.x + line_rc.w, line_rc.y + line_rc.h * 0.5, 4.0 * k, 4.0 * k, pal.accent);
        }
        if let (Some(dg), Some((mx, my))) = (rt.drag_group, rt.drag_cursor) {
            let lbl = if i18n::is_en() { dg.label_en() } else { dg.label_zh() };
            let bw = (measure_text(lbl, 11.0 * k, FontWeight::Bold, 160.0 * k).0 + 22.0 * k).max(76.0 * k);
            let bh = 24.0 * k;
            let bx = mx - bw * 0.5;
            let by = my - bh - 8.0 * k;
            p.fill_rounded_rect(bx, by, bw, bh, 6.0 * k, pal.accent.with_alpha(230));
            p.draw_text(lbl, bx, by, bw, bh, 11.0 * k, FontWeight::Bold, Rgba::rgb(255, 255, 255), TextAlign::Center, true, false);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_empty_column_dropzone(
    p: &Painter,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    k: f32,
    sub: Rgba,
    glow: Rgba,
    track: Rgba,
) {
    p.fill_rounded_rect(x, y, w, h, 6.0 * k, track.with_alpha(20));
    p.stroke_rounded_rect(x, y, w, h, 6.0 * k, sub.with_alpha(120), 1.2, true);
    p.draw_glow_text(
        tr("拖动监控卡片到此列", "Drag a module here"),
        x + 8.0 * k,
        y,
        w - 16.0 * k,
        h,
        10.5 * k,
        FontWeight::Normal,
        sub,
        glow,
        TextAlign::Center,
        true,
        false,
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_group_card(
    p: &Painter,
    grp: &PreparedGroup,
    cfg: &AppConfig,
    snap: &MonitorSnapshot,
    rt: &mut MonitorPanelRuntime,
    x: f32,
    y: f32,
    w: f32,
    total_h: f32,
    k: f32,
    is_right: bool,
    idx: usize,
    col_len: usize,
    two_col: bool,
    pal: &Palette,
    fg: Rgba,
    sub: Rgba,
    glow: Rgba,
    track: Rgba,
) {
    let card_rc = RectF::new(x, y, w, total_h);
    rt.group_rects.push((grp.group, is_right, card_rc));

    if rt.edit_mode {
        let is_dragged = rt.drag_group == Some(grp.group);
        let border_col = if is_dragged { pal.accent } else { fg.with_alpha(95) };
        p.fill_rounded_rect(
            x - 3.0 * k,
            y - 2.0 * k,
            w + 6.0 * k,
            total_h + 4.0 * k,
            6.0 * k,
            if is_dragged { pal.accent.with_alpha(26) } else { track.with_alpha(24) },
        );
        p.stroke_rounded_rect(
            x - 3.0 * k,
            y - 2.0 * k,
            w + 6.0 * k,
            total_h + 4.0 * k,
            6.0 * k,
            border_col,
            if is_dragged { 1.6 } else { 1.0 },
            !is_dragged,
        );

        let glbl = if i18n::is_en() { grp.group.label_en() } else { grp.group.label_zh() };
        let bar_h = 18.0 * k;
        p.draw_glow_text(
            &format!("⋮⋮ {}", glbl),
            x + 2.0 * k,
            y,
            w * 0.5,
            bar_h,
            9.8 * k,
            FontWeight::SemiBold,
            pal.accent_text,
            glow,
            TextAlign::Left,
            true,
            false,
        );

        let btn_w = 20.0 * k;
        let btn_h = 16.0 * k;
        let mut bx = x + w - btn_w;
        if two_col {
            let swap_rc = RectF::new(bx, y + 1.0 * k, btn_w, btn_h);
            let arrow = if is_right { "←" } else { "→" };
            p.fill_rounded_rect(swap_rc.x, swap_rc.y, swap_rc.w, swap_rc.h, 3.5 * k, track.with_alpha(75));
            p.draw_glow_text(arrow, swap_rc.x, swap_rc.y, swap_rc.w, swap_rc.h, 10.0 * k, FontWeight::Bold, fg, glow, TextAlign::Center, true, false);
            rt.edit_ctrl_rects.push((format!("swap_{}", grp.group.id()), swap_rc));
            bx -= btn_w + 4.0 * k;
        }
        if idx + 1 < col_len {
            let dn_rc = RectF::new(bx, y + 1.0 * k, btn_w, btn_h);
            p.fill_rounded_rect(dn_rc.x, dn_rc.y, dn_rc.w, dn_rc.h, 3.5 * k, track.with_alpha(75));
            p.draw_glow_text("↓", dn_rc.x, dn_rc.y, dn_rc.w, dn_rc.h, 10.0 * k, FontWeight::Bold, fg, glow, TextAlign::Center, true, false);
            rt.edit_ctrl_rects.push((format!("dn_{}", grp.group.id()), dn_rc));
            bx -= btn_w + 4.0 * k;
        }
        if idx > 0 {
            let up_rc = RectF::new(bx, y + 1.0 * k, btn_w, btn_h);
            p.fill_rounded_rect(up_rc.x, up_rc.y, up_rc.w, up_rc.h, 3.5 * k, track.with_alpha(75));
            p.draw_glow_text("↑", up_rc.x, up_rc.y, up_rc.w, up_rc.h, 10.0 * k, FontWeight::Bold, fg, glow, TextAlign::Center, true, false);
            rt.edit_ctrl_rects.push((format!("up_{}", grp.group.id()), up_rc));
        }

        draw_prepared_group(p, grp, cfg, snap, rt, x, y + 22.0 * k, w, k, pal, fg, sub, glow, track);
    } else {
        draw_prepared_group(p, grp, cfg, snap, rt, x, y, w, k, pal, fg, sub, glow, track);
    }
}

fn level_color(warn: u8, pal: &Palette) -> Rgba {
    match warn {
        2 => Rgba::rgb(0xE5, 0x48, 0x4D),
        1 => Rgba::rgb(0xE0, 0x8A, 0x2E),
        _ => pal.accent,
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_net_switcher_pill(
    p: &Painter,
    cfg: &AppConfig,
    snap: &MonitorSnapshot,
    rt: &mut MonitorPanelRuntime,
    x: f32,
    y: f32,
    max_w: f32,
    right_align: bool,
    k: f32,
    fg: Rgba,
    sub: Rgba,
    glow: Rgba,
    track: Rgba,
) {
    if max_w < 30.0 * k {
        return;
    }
    let is_auto = cfg.monitor.net_adapter.trim().is_empty()
        || cfg.monitor.net_adapter.eq_ignore_ascii_case("auto");
    let raw_name = if snap.net_adapter.is_empty() {
        tr("网卡", "Adapter").to_string()
    } else if is_auto {
        format!("{}·{}", tr("智能", "Auto"), snap.net_adapter)
    } else {
        snap.net_adapter.clone()
    };
    let label = format!("{} ▾", raw_name);
    let nat_w = measure_text(&label, 9.5 * k, FontWeight::Normal, max_w).0 + 10.0 * k;
    let pw = nat_w.clamp(34.0 * k, max_w);
    let px = if right_align { x + max_w - pw } else { x };
    let ph = 15.5 * k;
    let rc = RectF::new(px, y + 0.5 * k, pw, ph);
    p.fill_rounded_rect(rc.x, rc.y, rc.w, rc.h, 4.0 * k, track.with_alpha(52));
    p.stroke_rounded_rect(rc.x, rc.y, rc.w, rc.h, 4.0 * k, fg.with_alpha(45), 0.8, false);
    p.draw_glow_text(
        &label,
        rc.x + 4.0 * k,
        rc.y,
        (rc.w - 8.0 * k).max(12.0),
        rc.h,
        9.5 * k,
        FontWeight::Normal,
        sub,
        glow,
        TextAlign::Center,
        true,
        false,
    );
    rt.net_switch_rects.push(rc);
}

#[allow(clippy::too_many_arguments)]
fn draw_prepared_group(
    p: &Painter,
    grp: &PreparedGroup,
    cfg: &AppConfig,
    snap: &MonitorSnapshot,
    rt: &mut MonitorPanelRuntime,
    x: f32,
    y: f32,
    w: f32,
    k: f32,
    pal: &Palette,
    fg: Rgba,
    sub: Rgba,
    glow: Rgba,
    track: Rgba,
) {
    // 1. Clock group
    if grp.group == MonitorGroup::Clock {
        let has_time = grp.items.iter().any(|i| i.meta.id == "clock_time");
        let has_date = grp.items.iter().any(|i| i.meta.id == "clock_date");
        let has_lunar = grp.items.iter().any(|i| i.meta.id == "clock_lunar");
        if has_time {
            let hm = snap.at.format("%H:%M").to_string();
            let ss = snap.at.format(":%S").to_string();
            p.draw_glow_text(&hm, x, y, 110.0 * k, 36.0 * k, 26.0 * k, FontWeight::Bold, fg, glow, TextAlign::Left, true, false);
            p.draw_glow_text(&ss, x + 82.0 * k, y + 12.0 * k, 40.0 * k, 20.0 * k, 13.0 * k, FontWeight::Normal, sub, glow, TextAlign::Left, true, false);
        }
        let date_str = if has_date {
            i18n::format_monitor_date(snap.at.date_naive())
        } else {
            String::new()
        };
        if !date_str.is_empty() {
            let dx = if has_time { x + 126.0 * k } else { x };
            let dw = if has_time { w - 126.0 * k } else { w };
            let align = if has_time { TextAlign::Right } else { TextAlign::Left };
            p.draw_glow_text(&date_str, dx, y + (if has_lunar { 4.0 } else { 10.0 }) * k, dw, 20.0 * k, 12.0 * k, FontWeight::Normal, sub, glow, align, true, false);
        }
        if has_lunar {
            let ltxt = lunar::get(snap.at.date_naive()).text;
            let lx = if has_time { x + 126.0 * k } else { x };
            let lw = if has_time { w - 126.0 * k } else { w };
            let align = if has_time { TextAlign::Right } else { TextAlign::Left };
            p.draw_glow_text(&ltxt, lx, y + 26.0 * k, lw, 18.0 * k, 10.5 * k, FontWeight::Normal, sub, glow, align, true, false);
        }
        return;
    }

    // 2. Classic single memory bar (exact fidelity to original Memory block)
    if is_classic_single_mem_bar(grp) {
        let item = &grp.items[0];
        let pct = snap.mem_percent();
        p.draw_glow_text(&grp.title, x, y, 48.0 * k, 16.0 * k, 11.5 * k, FontWeight::SemiBold, fg, glow, TextAlign::Left, true, false);
        p.draw_glow_text(&item.val_text, x + 48.0 * k, y, w - 48.0 * k, 16.0 * k, 10.5 * k, FontWeight::Normal, sub, glow, TextAlign::Right, true, false);
        p.fill_rounded_rect(x, y + 22.0 * k, w, 7.0 * k, 3.5 * k, track);
        let fill_w = (w * item.frac).max(2.0);
        p.fill_rounded_rect(x, y + 22.0 * k, fill_w, 7.0 * k, 3.5 * k, level_color(item.warn_level, pal));
        p.draw_glow_text(&format!("{:.0}% {}", pct, i18n::t("已用")), x, y + 33.0 * k, w, 16.0 * k, 10.0 * k, FontWeight::Normal, sub, glow, TextAlign::Left, true, false);
        return;
    }

    // 3. Classic single network curve (exact fidelity to original Network block + clickable adapter switcher)
    if is_classic_single_net_curve(grp) {
        let item = &grp.items[0];
        p.draw_glow_text(&grp.title, x, y, 36.0 * k, 16.0 * k, 11.5 * k, FontWeight::SemiBold, fg, glow, TextAlign::Left, true, false);
        let rate_w = (measure_text(&item.val_text, 10.0 * k, FontWeight::Normal, w * 0.6).0 + 6.0 * k).min(w * 0.56);
        let pill_x = x + 36.0 * k;
        let pill_max_w = (w - 36.0 * k - rate_w - 4.0 * k).max(0.0);
        draw_net_switcher_pill(p, cfg, snap, rt, pill_x, y, pill_max_w, false, k, fg, sub, glow, track);
        p.draw_glow_text(&item.val_text, x + w - rate_w, y, rate_w, 16.0 * k, 10.0 * k, FontWeight::Normal, sub, glow, TextAlign::Right, true, false);
        draw_dual_curve(p, &item.history, &item.history2, item.history_max, x, y + 22.0 * k, w, 38.0 * k, k, pal.accent, track);
        return;
    }

    // Group header
    let title_w = 72.0 * k;
    p.draw_glow_text(&grp.title, x, y, title_w, 16.0 * k, 11.5 * k, FontWeight::SemiBold, fg, glow, TextAlign::Left, true, false);
    if grp.group == MonitorGroup::Net {
        draw_net_switcher_pill(
            p,
            cfg,
            snap,
            rt,
            x + 42.0 * k,
            y,
            (w - 42.0 * k).max(36.0 * k),
            true,
            k,
            fg,
            sub,
            glow,
            track,
        );
    } else if !grp.subtitle.is_empty() {
        p.draw_glow_text(&grp.subtitle, x + title_w - 4.0 * k, y, w - title_w + 4.0 * k, 16.0 * k, 10.0 * k, FontWeight::Normal, sub, glow, TextAlign::Right, true, false);
    }

    // 4. Classic "1 Ring on left + Bars/Texts on right" (e.g. default CPU block)
    if is_classic_ring_plus_bars(grp) {
        let ring_item = &grp.items[0];
        let ring_cx = x + 26.0 * k;
        let ring_cy = y + 52.0 * k;
        let ring_r = 22.0 * k;
        let ring_col = level_color(ring_item.warn_level, pal);
        p.stroke_ellipse(ring_cx, ring_cy, ring_r, ring_r, track, 4.5 * k);
        p.draw_progress_arc(ring_cx, ring_cy, ring_r, ring_item.frac, ring_col, 4.5 * k);
        p.draw_glow_text(
            &ring_item.ring_text,
            ring_cx - 22.0 * k,
            ring_cy - 10.0 * k,
            44.0 * k,
            20.0 * k,
            11.0 * k,
            FontWeight::Bold,
            fg,
            glow,
            TextAlign::Center,
            true,
            false,
        );

        let bx = x + 62.0 * k;
        let bw = (w - 62.0 * k).max(40.0 * k);
        let mut by = y + 20.0 * k;
        for item in &grp.items[1..] {
            let lbl = if i18n::is_en() { item.meta.short_en } else { item.meta.short_zh };
            let col = level_color(item.warn_level, pal);
            match item.style {
                MetricStyle::Text => {
                    draw_metric_text_row(p, lbl, &item.val_text, bx, by, bw, k, fg, sub, glow);
                }
                _ => {
                    draw_metric_bar(p, lbl, &item.val_text, item.frac, bx, by, bw, k, col, track, fg, sub, glow);
                }
            }
            by += 17.0 * k;
        }
        return;
    }

    // 5. General flexible layout (multi-rings, bars, curves, texts)
    let mut cy = y + 20.0 * k;
    let mut i = 0usize;
    while i < grp.items.len() {
        let item = &grp.items[i];
        match item.style {
            MetricStyle::Ring => {
                let mut end = i;
                while end < grp.items.len() && grp.items[end].style == MetricStyle::Ring {
                    end += 1;
                }
                let slice = &grp.items[i..end];
                for chunk in slice.chunks(3) {
                    let cols = chunk.len() as f32;
                    let cell_w = w / cols;
                    let ring_r = 18.0 * k;
                    for (ci, ritem) in chunk.iter().enumerate() {
                        let cx = x + cell_w * (ci as f32 + 0.5);
                        let ring_cy = cy + 22.0 * k;
                        let col = level_color(ritem.warn_level, pal);
                        p.stroke_ellipse(cx, ring_cy, ring_r, ring_r, track, 4.0 * k);
                        p.draw_progress_arc(cx, ring_cy, ring_r, ritem.frac, col, 4.0 * k);
                        p.draw_glow_text(
                            &ritem.ring_text,
                            cx - 19.0 * k,
                            ring_cy - 9.0 * k,
                            38.0 * k,
                            18.0 * k,
                            9.5 * k,
                            FontWeight::Bold,
                            fg,
                            glow,
                            TextAlign::Center,
                            true,
                            false,
                        );
                        let lbl = if i18n::is_en() { ritem.meta.short_en } else { ritem.meta.short_zh };
                        p.draw_glow_text(
                            lbl,
                            x + cell_w * (ci as f32),
                            cy + 43.0 * k,
                            cell_w,
                            15.0 * k,
                            9.5 * k,
                            FontWeight::Normal,
                            sub,
                            glow,
                            TextAlign::Center,
                            true,
                            false,
                        );
                    }
                    cy += 62.0 * k;
                }
                i = end;
            }
            MetricStyle::Curve => {
                let lbl = if i18n::is_en() { item.meta.short_en } else { item.meta.short_zh };
                p.draw_glow_text(lbl, x, cy, w * 0.45, 16.0 * k, 10.5 * k, FontWeight::Normal, sub, glow, TextAlign::Left, true, false);
                p.draw_glow_text(&item.val_text, x + w * 0.35, cy, w * 0.65, 16.0 * k, 10.5 * k, FontWeight::SemiBold, fg, glow, TextAlign::Right, true, false);
                let col = level_color(item.warn_level, pal);
                draw_dual_curve(p, &item.history, &item.history2, item.history_max, x, cy + 18.0 * k, w, 36.0 * k, k, col, track);
                cy += 58.0 * k;
                i += 1;
            }
            MetricStyle::Bar => {
                let lbl = if i18n::is_en() { item.meta.short_en } else { item.meta.short_zh };
                let col = level_color(item.warn_level, pal);
                draw_metric_bar(p, lbl, &item.val_text, item.frac, x, cy, w, k, col, track, fg, sub, glow);
                cy += 17.0 * k;
                i += 1;
            }
            MetricStyle::Text => {
                let lbl = if i18n::is_en() { item.meta.short_en } else { item.meta.short_zh };
                let disp = if item.meta.id == "net_adapter" {
                    format!("{} ▾", item.val_text)
                } else {
                    item.val_text.clone()
                };
                draw_metric_text_row(p, lbl, &disp, x, cy, w, k, fg, sub, glow);
                if item.meta.id == "net_adapter" {
                    rt.net_switch_rects.push(RectF::new(x, cy, w, 16.0 * k));
                }
                cy += 17.0 * k;
                i += 1;
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_dual_curve(
    p: &Painter,
    hist1: &[f64],
    hist2: &[f64],
    fixed_max: Option<f64>,
    gx: f32,
    gy: f32,
    gw: f32,
    gh: f32,
    k: f32,
    col: Rgba,
    track: Rgba,
) {
    p.fill_rounded_rect(gx, gy, gw, gh, 4.0 * k, track.with_alpha(20));

    let max_v = fixed_max.unwrap_or_else(|| {
        hist1
            .iter()
            .chain(hist2.iter())
            .copied()
            .filter(|v| v.is_finite())
            .fold(1.0f64, f64::max)
            .max(1.0)
    });

    let build_pts = |hist: &[f64]| -> Vec<(f32, f32)> {
        let n = hist.len();
        if n < 2 {
            return Vec::new();
        }
        let step = gw / (monitor::HISTORY_LENGTH.saturating_sub(1) as f32);
        let start_i = monitor::HISTORY_LENGTH.saturating_sub(n);
        hist.iter()
            .enumerate()
            .map(|(i, &v)| {
                let px = gx + ((start_i + i) as f32) * step;
                let norm = if v.is_finite() { (v / max_v).clamp(0.0, 1.0) } else { 0.0 };
                let py = gy + gh - (norm as f32) * (gh - 4.0 * k) - 2.0 * k;
                (px, py)
            })
            .collect()
    };

    if !hist2.is_empty() {
        let pts2 = build_pts(hist2);
        p.draw_polyline(&pts2, col.with_alpha(120), 1.3 * k);
    }
    let pts1 = build_pts(hist1);
    if pts1.len() >= 2 && hist2.is_empty() {
        let mut poly = pts1.clone();
        if let (Some(&first), Some(&last)) = (pts1.first(), pts1.last()) {
            poly.push((last.0, gy + gh));
            poly.push((first.0, gy + gh));
            p.fill_polygon(&poly, col.with_alpha(38));
        }
    }
    p.draw_polyline(&pts1, col, 1.8 * k);
}

#[allow(clippy::too_many_arguments)]
fn draw_metric_text_row(
    p: &Painter,
    label: &str,
    val: &str,
    x: f32,
    y: f32,
    w: f32,
    k: f32,
    fg: Rgba,
    sub: Rgba,
    glow: Rgba,
) {
    let lbl_w = (w * 0.34).min(68.0 * k);
    p.draw_glow_text(label, x, y, lbl_w, 15.0 * k, 10.0 * k, FontWeight::Normal, sub, glow, TextAlign::Left, true, false);
    p.draw_glow_text(val, x + lbl_w, y, (w - lbl_w).max(40.0 * k), 15.0 * k, 10.0 * k, FontWeight::SemiBold, fg, glow, TextAlign::Right, true, false);
}

#[allow(clippy::too_many_arguments)]
fn draw_metric_bar(
    p: &Painter,
    label: &str,
    val: &str,
    frac: f32,
    x: f32,
    y: f32,
    w: f32,
    k: f32,
    bar_col: Rgba,
    track: Rgba,
    fg: Rgba,
    sub: Rgba,
    glow: Rgba,
) {
    let lbl_w = (measure_text(label, 10.0 * k, FontWeight::Normal, 80.0 * k).0 + 6.0 * k).clamp(36.0 * k, 54.0 * k);
    let val_w = 72.0 * k;
    let bar_x = x + lbl_w;
    let bar_w = (w - lbl_w - val_w - 6.0 * k).max(20.0);
    p.draw_glow_text(label, x, y, lbl_w, 15.0 * k, 10.0 * k, FontWeight::Normal, sub, glow, TextAlign::Left, true, false);
    p.fill_rounded_rect(bar_x, y + 5.0 * k, bar_w, 5.0 * k, 2.5 * k, track);
    if frac.is_finite() && frac > 0.01 {
        p.fill_rounded_rect(bar_x, y + 5.0 * k, (bar_w * frac).max(2.0), 5.0 * k, 2.5 * k, bar_col);
    }
    p.draw_glow_text(val, x + w - val_w, y, val_w, 15.0 * k, 10.0 * k, FontWeight::SemiBold, fg, glow, TextAlign::Right, true, false);
}

#[allow(dead_code)]
fn _keep_hashmap(_: HashMap<String, Vec<DesktopItem>>) {}

pub fn rects_overlap_with_gap(a: RectF, b: RectF, gap: f32) -> bool {
    let half = gap * 0.5;
    (a.x - half) < (b.x + b.w + half)
        && (a.x + a.w + half) > (b.x - half)
        && (a.y - half) < (b.y + b.h + half)
        && (a.y + a.h + half) > (b.y - half)
}

/// Tries to find a non-overlapping `(x, y)` inside `wa` for a box of size `(w, h)`,
/// avoiding all `occupied` rects. Prefers top-aligned side-by-side placement with ~4px (~1mm) gap.
/// Returns `None` when there is not enough free space.
pub fn try_find_non_overlapping_box_pos(
    w: f32,
    h: f32,
    wa: RectF,
    occupied: &[RectF],
) -> Option<(f32, f32)> {
    let min_x = wa.x;
    let min_y = wa.y;
    let max_x = (wa.x + wa.w - w).max(min_x);
    let max_y = (wa.y + wa.h - h).max(min_y);

    for gap in [4.0f32, 2.0f32, 0.0f32] {
        let mut xs: Vec<f32> = vec![min_x];
        let mut ys: Vec<f32> = vec![min_y];
        for o in occupied {
            // Align top with existing boxes first, or stack below with `gap`
            if o.y >= min_y && o.y <= max_y {
                ys.push(o.y);
            }
            let rx = o.x + o.w + gap;
            if rx >= min_x && rx <= max_x {
                xs.push(rx);
            }
            let by = o.y + o.h + gap;
            if by >= min_y && by <= max_y {
                ys.push(by);
            }
        }
        let mut gx = min_x;
        while gx <= max_x {
            xs.push(gx);
            gx += 24.0;
        }
        let mut gy = min_y;
        while gy <= max_y {
            ys.push(gy);
            gy += 24.0;
        }
        xs.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        xs.dedup_by(|a, b| (*a - *b).abs() < 1.0);
        ys.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        ys.dedup_by(|a, b| (*a - *b).abs() < 1.0);

        // Scan row-first (ys outer, xs inner) so side-by-side top-aligned slots are picked first
        for &cy in &ys {
            for &cx in &xs {
                let cand = RectF::new(cx, cy, w, h);
                if !occupied.iter().any(|o| rects_overlap_with_gap(cand, *o, gap)) {
                    return Some((cx, cy));
                }
            }
        }
    }
    None
}

/// Finds a non-overlapping `(x, y)` inside `wa` for a box of size `(w, h)`,
/// avoiding all `occupied` rects (primary desktop box, other boxes, panels).
pub fn find_non_overlapping_box_pos(w: f32, h: f32, wa: RectF, occupied: &[RectF]) -> (f32, f32) {
    if let Some(pos) = try_find_non_overlapping_box_pos(w, h, wa, occupied) {
        return pos;
    }
    let margin = 16.0f32;
    let min_x = wa.x + margin;
    let min_y = wa.y + margin;
    (
        (wa.x + wa.w - margin - w).max(min_x),
        (wa.y + wa.h - margin - h).max(min_y),
    )
}

pub fn draw_reminder_countdown_badge(
    p: &Painter,
    cfg: &AppConfig,
    pal: &Palette,
    countdowns: &[do_services::reminders::ActiveCountdown],
    wa: RectF,
) {
    if !cfg.reminders.enabled || countdowns.is_empty() {
        return;
    }
    let show = &countdowns[..countdowns.len().min(3)];
    let w = 236.0f32;
    let row_h = 28.0f32;
    let pad = 10.0f32;
    let h = pad * 2.0 + (show.len() as f32) * row_h;
    let margin = 18.0f32;
    let x = match cfg.reminders.corner.as_str() {
        "tl" | "bl" => wa.x + margin,
        _ => (wa.x + wa.w - w - margin).max(wa.x + margin),
    };
    let y = match cfg.reminders.corner.as_str() {
        "tl" | "tr" => wa.y + margin,
        _ => (wa.y + wa.h - h - margin).max(wa.y + margin),
    };

    p.fill_frosted_panel(x, y, w, h, 10.0, 88, pal, false);
    p.stroke_rounded_rect(x + 0.5, y + 0.5, w - 1.0, h - 1.0, 10.0, pal.accent.with_alpha(190), 1.4, false);

    for (i, item) in show.iter().enumerate() {
        let ry = y + pad + (i as f32) * row_h;
        let cd = do_services::reminders::format_countdown(item.remaining_secs);
        p.draw_text(
            &format!("⏰ {}", item.name),
            x + 12.0,
            ry,
            w - 92.0,
            row_h,
            12.5,
            FontWeight::SemiBold,
            pal.text,
            TextAlign::Left,
            true,
            false,
        );
        p.draw_text(
            &cd,
            x + w - 76.0,
            ry,
            64.0,
            row_h,
            13.0,
            FontWeight::Bold,
            pal.accent_text,
            TextAlign::Right,
            true,
            false,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn monitor_panel_size_default_and_two_column() {
        let mut cfg = AppConfig::default();
        let mut snap = MonitorSnapshot::default();
        snap.cpu_ok = true;
        snap.gpu_ok = true;
        snap.mem_ok = true;
        snap.net_ok = true;

        let (w1, h1) = monitor_panel_size(&cfg, &snap);
        assert!((w1 - 300.0).abs() < 0.1);
        assert!(h1 > 300.0);

        cfg.monitor.columns = 2;
        let (w2, h2) = monitor_panel_size(&cfg, &snap);
        assert!(w2 > 500.0);
        assert!(h2 < h1);
    }

    #[test]
    fn edge_anchor_keeps_corners_across_4k_2k_switch() {
        let wa_4k = RectF::new(0.0, 0.0, 2560.0, 1400.0); // 4K @ 150% DPI
        let wa_2k = RectF::new(0.0, 0.0, 1707.0, 920.0);  // 2K @ 150% DPI
        let (w, h) = (320.0f32, 420.0f32);

        // Bottom-right monitor panel stays pinned 14px from bottom-right in 4K, 2K, and back to 4K
        let (x4, y4) = resolve_anchored_pos("br", 14.0, 14.0, 0.0, 0.0, w, h, 2560.0, 1440.0, wa_4k);
        assert!((x4 - (2560.0 - w - 14.0)).abs() < 0.5);
        assert!((y4 - (1400.0 - h - 14.0)).abs() < 0.5);

        let (x2, y2) = resolve_anchored_pos("br", 14.0, 14.0, 0.0, 0.0, w, h, 1707.0, 960.0, wa_2k);
        assert!((x2 - (1707.0 - w - 14.0)).abs() < 0.5);
        assert!((y2 - (920.0 - h - 14.0)).abs() < 0.5);

        let (x4_back, y4_back) = resolve_anchored_pos("br", 14.0, 14.0, 0.0, 0.0, w, h, 2560.0, 1440.0, wa_4k);
        assert!((x4_back - x4).abs() < 0.1);
        assert!((y4_back - y4).abs() < 0.1);
    }

    #[test]
    fn secondary_monitor_uses_free_anchor_not_pulled_back() {
        // Primary monitor is [0..1920], secondary monitor is to the right [1920..3840]
        let wa_primary = RectF::new(0.0, 0.0, 1920.0, 1040.0);
        let placed_on_secondary = RectF::new(2400.0, 120.0, 300.0, 400.0);
        let (anchor, _, _) = detect_edge_anchor(placed_on_secondary, wa_primary);
        assert_eq!(anchor, "free");

        // Rendering keeps it on the secondary monitor without clamping into primary wa
        let xr = 2400.0 / 3840.0;
        let yr = 120.0 / 1080.0;
        let (rx, ry) = resolve_anchored_pos(&anchor, 0.0, 0.0, xr, yr, 300.0, 400.0, 3840.0, 1080.0, wa_primary);
        assert!((rx - 2400.0).abs() < 1.0);
        assert!((ry - 120.0).abs() < 1.0);
    }

    #[test]
    fn todo_opens_centered_below_date_for_all_modes() {
        let wa = RectF::new(0.0, 0.0, 1920.0, 1040.0);
        let (sw, sh) = (1920.0f32, 1080.0f32);
        for mode in ["month", "week", "day"] {
            let mut cfg = AppConfig::default();
            cfg.datetime.mode = mode.to_string();
            cfg.todos.panel_visible = false;
            cfg.todos.folded = true;
            cfg.todos.anchor = "tr".to_string();
            cfg.todos.width = 280.0;

            let (dw, dh) = date_panel_size(&cfg);
            let date_rc = RectF::new(1200.0, 40.0, dw, dh);
            place_todo_centered_below_date(&mut cfg, date_rc, 3, sw, sh, wa);

            assert!(cfg.todos.panel_visible);
            assert!(!cfg.todos.folded);
            assert_eq!(cfg.todos.anchor, "below_date");

            let (tw, th) = todo_panel_bounds_size(&cfg, 3, sh);
            let (tx, ty) = centered_pos_below_date(date_rc, tw, th, sw, sh, wa);
            let date_center = date_rc.x + date_rc.w * 0.5;
            let todo_center = tx + tw * 0.5;
            assert!((todo_center - date_center).abs() < 1.0, "mode={mode}");
            assert!((ty - (date_rc.y + date_rc.h + 10.0)).abs() < 1.0, "mode={mode}");

            // Dragging Todo close to the bottom of Calendar triggers magnetic snap
            let near_rc = RectF::new(date_rc.x + 10.0, date_rc.y + date_rc.h + 18.0, tw, th);
            assert!(should_snap_todo_below_date(near_rc, date_rc, 24.0), "mode={mode}");
            let far_rc = RectF::new(date_rc.x + 10.0, date_rc.y + date_rc.h + 90.0, tw, th);
            assert!(!should_snap_todo_below_date(far_rc, date_rc, 24.0), "mode={mode}");
        }
    }

    #[test]
    fn details_view_helpers_and_geometry() {
        assert!(!is_details_view("small_icon"));
        assert!(!is_details_view("tiles"));
        assert!(is_details_view("details"));
        assert!(is_details_view("Details"));

        assert_eq!(format_item_size(512, false), "512 B");
        assert_eq!(format_item_size(2048, false), "2.0 KB");
        assert_eq!(format_item_size(3 * 1024 * 1024, false), "3.0 MB");

        let (nw, sw, dw) = details_column_widths(380.0);
        assert!(nw >= 180.0 && sw > 50.0 && dw > 90.0);
        assert!(nw + sw + dw <= 380.0);

        let spec = BoxSpec::default();
        let items: Vec<DesktopItem> = (0..12)
            .map(|i| DesktopItem {
                path: format!("C:\\Users\\test\\Desktop\\file_{i}.txt"),
                name: format!("file_{i}.txt"),
                display_name: format!("file_{i}"),
                ext: "txt".to_string(),
                is_dir: false,
                size: 1024 * (i as u64 + 1),
                mtime: chrono::Local::now(),
                missing: false,
            })
            .collect();
        let (_w, h, cols, max_scroll) = compute_box_geometry(
            &spec,
            false,
            &[],
            &items,
            32,
            1.0,
            6.0,
            8.0,
            1920.0,
            1080.0,
            false,
            true,
        );
        assert_eq!(cols, 1);
        assert!(h > DETAILS_HEADER_H + DETAILS_ROW_H);
        assert_eq!(max_scroll, 0.0);
    }

    #[test]
    fn non_overlapping_box_placement_never_collides_with_primary_or_siblings() {
        let wa = RectF::new(0.0, 0.0, 1920.0, 1040.0);
        let primary = RectF::new(16.0, 16.0, 520.0, 620.0);
        let date_panel = RectF::new(1620.0, 16.0, 280.0, 260.0);
        let mut occupied = vec![primary, date_panel];

        let (x1, y1) = find_non_overlapping_box_pos(260.0, 240.0, wa, &occupied);
        let r1 = RectF::new(x1, y1, 260.0, 240.0);
        assert!(!rects_overlap_with_gap(r1, primary, 3.0));
        assert!(!rects_overlap_with_gap(r1, date_panel, 3.0));
        occupied.push(r1);

        let (x2, y2) = find_non_overlapping_box_pos(260.0, 240.0, wa, &occupied);
        let r2 = RectF::new(x2, y2, 260.0, 240.0);
        assert!(!rects_overlap_with_gap(r2, primary, 3.0));
        assert!(!rects_overlap_with_gap(r2, r1, 3.0));
        assert!(!rects_overlap_with_gap(r2, date_panel, 3.0));

        // When screen is completely covered, try_find_non_overlapping_box_pos returns None
        let full_screen = vec![RectF::new(0.0, 0.0, 1920.0, 1040.0)];
        assert!(try_find_non_overlapping_box_pos(260.0, 240.0, wa, &full_screen).is_none());
    }

    #[test]
    fn preview_view_metrics_and_geometry() {
        assert_eq!(view_mode_from_str("preview"), BoxViewMode::Preview);
        let (pw, th, ch) = preview_tile_metrics(32, 1.0);
        let (tw, _, tile_h) = tile_metrics(32, 1.0);
        assert!(pw > tw);
        assert!(ch > tile_h);
        assert!(th >= 74.0);

        let mut spec = BoxSpec::default();
        spec.view = "preview".to_string();
        spec.width = 460.0;
        let items: Vec<DesktopItem> = (0..6)
            .map(|i| DesktopItem {
                path: format!("C:\\Users\\test\\Desktop\\pic_{i}.jpg"),
                name: format!("pic_{i}.jpg"),
                display_name: format!("pic_{i}"),
                ext: "jpg".to_string(),
                is_dir: false,
                size: 1024,
                mtime: chrono::Local::now(),
                missing: false,
            })
            .collect();
        let (_w, h, cols, _max_scroll) = compute_box_geometry_for_mode(
            &spec,
            false,
            &[],
            &items,
            32,
            1.0,
            6.0,
            8.0,
            1920.0,
            1080.0,
            false,
            BoxViewMode::Preview,
        );
        assert!(cols >= 2);
        assert!(h > ch);
    }
}

thread_local! {
    static CUT_PATHS_CACHE: std::cell::RefCell<std::collections::HashSet<String>> =
        std::cell::RefCell::new(std::collections::HashSet::new());
}

fn refresh_cut_paths_cache() {
    let paths = do_core::native::read_cut_clipboard_paths();
    CUT_PATHS_CACHE.with(|c| {
        *c.borrow_mut() = paths;
    });
}

fn is_item_cut(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    CUT_PATHS_CACHE.with(|c| c.borrow().contains(&lower))
}

fn draw_box_item_icon(p: &Painter, pal: &Palette, item: &DesktopItem, ix: f32, iy: f32, icon_f: f32, sub: Rgba) {
    let is_cut = !item.missing && is_item_cut(&item.path);
    let alpha_mul = if item.missing {
        0.38
    } else if is_cut {
        0.45
    } else {
        1.0
    };
    if item.missing {
        p.stroke_rounded_rect(ix, iy, icon_f, icon_f, 4.0, sub.with_alpha(130), 1.0, true);
    } else if let Some(ic) = icons::try_cached(&item.path, item.is_dir) {
        p.draw_bgra_bitmap(ix, iy, icon_f, icon_f, ic.width, ic.height, &ic.bgra, alpha_mul);
    } else {
        let fallback_col = if item.is_dir {
            Rgba::rgb(0xF5, 0x9E, 0x0B)
        } else {
            pal.accent
        };
        let fill_a = if is_cut { 85 } else { 180 };
        p.fill_rounded_rect(ix + 2.0, iy + 2.0, icon_f - 4.0, icon_f - 4.0, 4.0, fallback_col.with_alpha(fill_a));
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_details_items(
    p: &Painter,
    pal: &Palette,
    items: &[DesktopItem],
    state: &mut BoxRuntimeState,
    view_x: f32,
    view_y: f32,
    view_w: f32,
    view_h: f32,
    fg: Rgba,
    sub: Rgba,
    glow: Rgba,
) {
    let (name_w, size_w, date_w) = details_column_widths(view_w);
    let name_x = view_x;
    let size_x = name_x + name_w + 4.0;
    let date_x = size_x + size_w + 4.0;

    // Sticky column header
    let hdr_sub = sub.with_alpha(210);
    p.draw_glow_text(
        i18n::tr("名称", "Name"),
        name_x + 24.0,
        view_y,
        (name_w - 24.0).max(20.0),
        DETAILS_HEADER_H,
        10.5,
        FontWeight::SemiBold,
        hdr_sub,
        glow,
        TextAlign::Left,
        true,
        false,
    );
    p.draw_glow_text(
        i18n::tr("大小", "Size"),
        size_x,
        view_y,
        size_w,
        DETAILS_HEADER_H,
        10.5,
        FontWeight::SemiBold,
        hdr_sub,
        glow,
        TextAlign::Right,
        true,
        false,
    );
    p.draw_glow_text(
        i18n::tr("修改日期", "Date Modified"),
        date_x,
        view_y,
        date_w,
        DETAILS_HEADER_H,
        10.5,
        FontWeight::SemiBold,
        hdr_sub,
        glow,
        TextAlign::Right,
        true,
        false,
    );
    p.draw_line(
        view_x,
        view_y + DETAILS_HEADER_H,
        view_x + view_w,
        view_y + DETAILS_HEADER_H,
        pal.divider.with_alpha(70),
        1.0,
    );

    let rows_y = view_y + DETAILS_HEADER_H + 2.0;
    let rows_h = (view_h - DETAILS_HEADER_H - 2.0).max(DETAILS_ROW_H);
    p.push_clip(view_x - 2.0, rows_y, view_w + 4.0, rows_h);
    let icon_f = 16.0f32;
    for (idx, item) in items.iter().enumerate() {
        let ry = rows_y + (idx as f32) * DETAILS_ROW_H - state.scroll_y;
        if ry + DETAILS_ROW_H < rows_y || ry > rows_y + rows_h {
            continue;
        }
        let rc = RectF::new(view_x, ry, view_w, DETAILS_ROW_H);
        state.tile_rects.push((idx, rc));

        let is_sel = state.selected_paths.contains(&item.path.to_ascii_lowercase());
        let is_hov = state.hovered_tile == Some(idx);
        if is_sel {
            p.fill_rounded_rect(view_x, ry + 1.0, view_w, DETAILS_ROW_H - 2.0, 5.0, pal.accent.with_alpha(58));
            p.stroke_rounded_rect(view_x, ry + 1.0, view_w, DETAILS_ROW_H - 2.0, 5.0, pal.accent.with_alpha(190), 1.0, false);
        } else if is_hov {
            p.fill_rounded_rect(view_x, ry + 1.0, view_w, DETAILS_ROW_H - 2.0, 5.0, pal.row_hover.with_alpha(110));
        }

        let ix = name_x + 4.0;
        let iy = ry + (DETAILS_ROW_H - icon_f) * 0.5;
        draw_box_item_icon(p, pal, item, ix, iy, icon_f, sub);

        let is_cut = is_item_cut(&item.path);
        let label_fg = if item.missing {
            fg.with_alpha(120)
        } else if is_cut {
            fg.with_alpha(145)
        } else {
            fg
        };
        let meta_fg = if item.missing {
            sub.with_alpha(105)
        } else if is_cut {
            sub.with_alpha(130)
        } else {
            sub
        };
        p.draw_glow_text(
            &item.display_name,
            name_x + 24.0,
            ry,
            (name_w - 26.0).max(20.0),
            DETAILS_ROW_H,
            11.0,
            FontWeight::Normal,
            label_fg,
            glow,
            TextAlign::Left,
            true,
            true,
        );

        let size_str = format_item_size(item.size, item.is_dir);
        p.draw_glow_text(
            &size_str,
            size_x,
            ry,
            size_w,
            DETAILS_ROW_H,
            10.5,
            FontWeight::Normal,
            meta_fg,
            glow,
            TextAlign::Right,
            true,
            true,
        );

        let date_str = item.mtime.format("%Y-%m-%d %H:%M").to_string();
        p.draw_glow_text(
            &date_str,
            date_x,
            ry,
            date_w,
            DETAILS_ROW_H,
            10.5,
            FontWeight::Normal,
            meta_fg,
            glow,
            TextAlign::Right,
            true,
            true,
        );
    }

    if let Some(m) = state.marquee {
        p.fill_rect(m.x, m.y, m.w, m.h, pal.accent.with_alpha(45));
        p.stroke_rounded_rect(m.x, m.y, m.w, m.h, 2.0, pal.accent.with_alpha(200), 1.0, false);
    }
    p.pop_clip();
}
