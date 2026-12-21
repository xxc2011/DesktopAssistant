//! Modal Direct2D window for browsing all hardware/system metrics detectable on
//! this PC, toggling visibility, choosing display styles (Ring / Bar / Curve / Text),
//! reordering groups and metrics, and selecting 1-column or 2-column layout.

use crate::d2d::{FontWeight, HwndSurface, Painter, TextAlign};
use crate::overlay_widgets::RectF;
use do_core::config::{MetricStyle, MonitorCfg, MonitorGroup, MONITOR_METRICS};
use do_core::i18n::{self, tr};
use do_core::native::{cursor_pos, screen_size, to_wide, try_force_foreground};
use do_core::palette::{Palette, Rgba};
use do_services::monitor::{self, MonitorHost, MonitorSnapshot};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Gdi::{BeginPaint, EndPaint, InvalidateRect, PAINTSTRUCT};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, ReleaseCapture, SetCapture};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect, GetMessageW,
    GetWindowLongPtrW, GetWindowRect, KillTimer, LoadCursorW, RegisterClassW, SetTimer,
    SetWindowLongPtrW, SetWindowPos, ShowWindow, TranslateMessage, GWLP_USERDATA, HMENU,
    HWND_TOPMOST, IDC_ARROW, MSG, SWP_NOACTIVATE, SWP_NOSIZE, SW_SHOW, WM_CLOSE, WM_ERASEBKGND,
    WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_PAINT, WM_TIMER,
    WNDCLASSW, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

const TIMER_LIVE_PROBE: usize = 101;

struct MetricsWndState {
    hwnd: HWND,
    surface: Option<HwndSurface>,
    cfg: MonitorCfg,
    pal: Palette,
    probe: MonitorHost,
    snap: MonitorSnapshot,
    scroll_y: f32,
    max_scroll_y: f32,
    hits: Vec<(String, RectF)>,
    dragging_win: Option<(i32, i32, i32, i32)>,
    confirmed: bool,
    done: bool,
    status_msg: String,
}

/// Opens a modal window listing all metrics the app can probe on this machine.
/// Returns `Some(updated_monitor_cfg)` if the user clicked Confirm, or `None` if cancelled.
pub fn show_monitor_metrics_window(
    owner: HWND,
    initial: &MonitorCfg,
    pal: &Palette,
) -> Option<MonitorCfg> {
    let mut cfg = initial.clone();
    cfg.ensure_metrics();

    let all_mods: Vec<String> = MonitorGroup::all()
        .iter()
        .map(|g| g.id().to_string())
        .collect();
    let probe = MonitorHost::start(all_mods);
    let snap = probe.snapshot();

    unsafe {
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let cls = to_wide("DesktopOrganizerMonMetricsWnd");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(metrics_wnd_proc),
            hInstance: hinst.into(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: PCWSTR(cls.as_ptr()),
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);

        let (sw, sh) = screen_size();
        let eff_scale = crate::d2d::effective_scale(owner);
        let w = ((900.0 * eff_scale).round() as i32).min(sw - 32);
        let h = ((680.0 * eff_scale).round() as i32).min(sh - 48);
        let x = (sw - w) / 2;
        let y = (sh - h) / 2;

        let mut st = Box::new(MetricsWndState {
            hwnd: HWND::default(),
            surface: None,
            cfg,
            pal: *pal,
            probe,
            snap,
            scroll_y: 0.0,
            max_scroll_y: 0.0,
            hits: Vec::new(),
            dragging_win: None,
            confirmed: false,
            done: false,
            status_msg: String::new(),
        });
        let st_ptr = &mut *st as *mut MetricsWndState;

        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            PCWSTR(cls.as_ptr()),
            PCWSTR::null(),
            WS_POPUP,
            x,
            y,
            w,
            h,
            owner,
            HMENU::default(),
            hinst,
            None,
        )
        .ok()?;
        st.hwnd = hwnd;
        st.surface = HwndSurface::new(hwnd, w as u32, h as u32).ok();
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, st_ptr as isize);

        if !owner.0.is_null() {
            let _ = EnableWindow(owner, false);
        }

        let _ = SetTimer(hwnd, TIMER_LIVE_PROBE, 1000, None);
        let _ = ShowWindow(hwnd, SW_SHOW);
        try_force_foreground(hwnd);
        let _ = InvalidateRect(hwnd, None, false);

        let mut msg = MSG::default();
        while !st.done && GetMessageW(&mut msg, HWND::default(), 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        let _ = KillTimer(hwnd, TIMER_LIVE_PROBE);
        st.probe.stop();
        if !owner.0.is_null() {
            let _ = EnableWindow(owner, true);
            try_force_foreground(owner);
        }
        let _ = DestroyWindow(hwnd);

        if st.confirmed {
            Some(st.cfg)
        } else {
            None
        }
    }
}

unsafe extern "system" fn metrics_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut MetricsWndState;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let st = &mut *ptr;

    match msg {
        WM_ERASEBKGND => return LRESULT(1),
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let _ = BeginPaint(hwnd, &mut ps);
            paint_metrics_wnd(st);
            let _ = EndPaint(hwnd, &ps);
            return LRESULT(0);
        }
        WM_TIMER => {
            if wparam.0 == TIMER_LIVE_PROBE {
                st.snap = st.probe.snapshot();
                let _ = InvalidateRect(hwnd, None, false);
            }
            return LRESULT(0);
        }
        WM_KEYDOWN => {
            if wparam.0 as u32 == 0x1B {
                st.done = true;
                return LRESULT(0);
            }
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam.0 >> 16) as i16) as f32 / 120.0;
            st.scroll_y = (st.scroll_y - delta * 56.0).clamp(0.0, st.max_scroll_y);
            let _ = InvalidateRect(hwnd, None, false);
            return LRESULT(0);
        }
        WM_LBUTTONDOWN => {
            let sc = crate::d2d::effective_scale(hwnd);
            let x = ((lparam.0 & 0xFFFF) as i16 as f32) / sc;
            let y = (((lparam.0 >> 16) & 0xFFFF) as i16 as f32) / sc;
            for (cmd, rc) in st.hits.clone() {
                if rc.contains(x, y) {
                    handle_click(st, &cmd);
                    let _ = InvalidateRect(hwnd, None, false);
                    return LRESULT(0);
                }
            }
            if y < 44.0 {
                let mut wrc = windows::Win32::Foundation::RECT::default();
                let _ = GetWindowRect(hwnd, &mut wrc);
                let pt = cursor_pos();
                st.dragging_win = Some((pt.x, pt.y, wrc.left, wrc.top));
                SetCapture(hwnd);
            }
            return LRESULT(0);
        }
        WM_MOUSEMOVE => {
            if let Some((sx, sy, wl, wt)) = st.dragging_win {
                let pt = cursor_pos();
                let _ = SetWindowPos(
                    hwnd,
                    HWND_TOPMOST,
                    wl + (pt.x - sx),
                    wt + (pt.y - sy),
                    0,
                    0,
                    SWP_NOSIZE | SWP_NOACTIVATE,
                );
                return LRESULT(0);
            }
        }
        WM_LBUTTONUP => {
            if st.dragging_win.is_some() {
                st.dragging_win = None;
                let _ = ReleaseCapture();
            }
            return LRESULT(0);
        }
        WM_CLOSE => {
            st.done = true;
            return LRESULT(0);
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

fn style_from_tag(tag: &str) -> Option<MetricStyle> {
    match tag {
        "ring" => Some(MetricStyle::Ring),
        "bar" => Some(MetricStyle::Bar),
        "curve" => Some(MetricStyle::Curve),
        "text" => Some(MetricStyle::Text),
        _ => None,
    }
}

fn style_tag(s: MetricStyle) -> &'static str {
    match s {
        MetricStyle::Ring => "ring",
        MetricStyle::Bar => "bar",
        MetricStyle::Curve => "curve",
        MetricStyle::Text => "text",
    }
}

fn style_label(s: MetricStyle) -> &'static str {
    if i18n::is_en() {
        s.label_en()
    } else {
        s.label_zh()
    }
}

fn set_group_switch(cfg: &mut MonitorCfg, group: MonitorGroup, on: bool) {
    match group {
        MonitorGroup::Clock => cfg.show_clock = on,
        MonitorGroup::Cpu => cfg.show_cpu = on,
        MonitorGroup::Gpu => cfg.show_gpu = on,
        MonitorGroup::Memory => cfg.show_memory = on,
        MonitorGroup::Net => cfg.show_net = on,
        MonitorGroup::Disk => cfg.show_disk = on,
        MonitorGroup::System => cfg.show_system = on,
    }
}

fn get_group_switch(cfg: &MonitorCfg, group: MonitorGroup) -> bool {
    match group {
        MonitorGroup::Clock => cfg.show_clock,
        MonitorGroup::Cpu => cfg.show_cpu,
        MonitorGroup::Gpu => cfg.show_gpu,
        MonitorGroup::Memory => cfg.show_memory,
        MonitorGroup::Net => cfg.show_net,
        MonitorGroup::Disk => cfg.show_disk,
        MonitorGroup::System => cfg.show_system,
    }
}

fn handle_click(st: &mut MetricsWndState, cmd: &str) {
    match cmd {
        "close" | "cancel" => {
            st.done = true;
        }
        "confirm" => {
            st.cfg.ensure_metrics();
            st.confirmed = true;
            st.done = true;
        }
        "reset_default" => {
            st.cfg.reset_metrics_to_default();
            st.status_msg = tr("已恢复默认显示内容与默认顺序", "Restored default metrics & order").to_string();
        }
        "filter_avail" => {
            let mut disabled_n = 0usize;
            for meta in MONITOR_METRICS {
                let (avail, _) = monitor::preview_metric_value(&st.snap, meta.id);
                let (on, style) = st.cfg.metric_state(meta.id);
                if on && !avail {
                    st.cfg.set_metric_state(meta.id, false, style);
                    disabled_n += 1;
                }
            }
            st.status_msg = if disabled_n == 0 {
                tr("当前已勾选的指标在本机均可用", "All enabled metrics are available on this PC").to_string()
            } else {
                format!(
                    "{} {} {}",
                    tr("已取消勾选", "Disabled"),
                    disabled_n,
                    tr("项本机暂不可用的指标", "unavailable metric(s) on this PC")
                )
            };
        }
        "col_1" => st.cfg.columns = 1,
        "col_2" => st.cfg.columns = 2,
        "toggle_auto_hide" => {
            st.cfg.auto_hide_unavailable = !st.cfg.auto_hide_unavailable;
        }
        _ => {
            if let Some(gid) = cmd.strip_prefix("grp_toggle_") {
                if let Some(g) = MonitorGroup::from_id(gid) {
                    let next = !get_group_switch(&st.cfg, g);
                    set_group_switch(&mut st.cfg, g, next);
                    if next && st.cfg.ordered_enabled_metrics_in_group(g).is_empty() {
                        // Enable all metrics in this group when turning on an empty group
                        let ids: Vec<&'static str> = MONITOR_METRICS
                            .iter()
                            .filter(|m| m.group == g)
                            .map(|m| m.id)
                            .collect();
                        for id in ids {
                            let (_, style) = st.cfg.metric_state(id);
                            st.cfg.set_metric_state(id, true, style);
                        }
                    }
                }
                return;
            }
            if let Some(gid) = cmd.strip_prefix("grp_col_") {
                if let Some(g) = MonitorGroup::from_id(gid) {
                    st.cfg.swap_group_column(g);
                }
                return;
            }
            if let Some(gid) = cmd.strip_prefix("grp_up_") {
                if let Some(g) = MonitorGroup::from_id(gid) {
                    if st.cfg.columns == 2 {
                        st.cfg.move_group_in_column(g, -1);
                    } else {
                        st.cfg.move_group(g, -1);
                    }
                }
                return;
            }
            if let Some(gid) = cmd.strip_prefix("grp_dn_") {
                if let Some(g) = MonitorGroup::from_id(gid) {
                    if st.cfg.columns == 2 {
                        st.cfg.move_group_in_column(g, 1);
                    } else {
                        st.cfg.move_group(g, 1);
                    }
                }
                return;
            }
            if let Some(id) = cmd.strip_prefix("m_tog_") {
                let (on, style) = st.cfg.metric_state(id);
                st.cfg.set_metric_state(id, !on, style);
                return;
            }
            if let Some(id) = cmd.strip_prefix("m_up_") {
                st.cfg.move_metric_in_group(id, -1);
                return;
            }
            if let Some(id) = cmd.strip_prefix("m_dn_") {
                st.cfg.move_metric_in_group(id, 1);
                return;
            }
            if let Some(rest) = cmd.strip_prefix("m_style_") {
                if let Some((style_s, id)) = rest.split_once('_') {
                    if let Some(style) = style_from_tag(style_s) {
                        let (on, _) = st.cfg.metric_state(id);
                        st.cfg.set_metric_state(id, on, style);
                    }
                }
            }
        }
    }
}

fn paint_metrics_wnd(st: &mut MetricsWndState) {
    let mut crc = windows::Win32::Foundation::RECT::default();
    unsafe {
        let _ = GetClientRect(st.hwnd, &mut crc);
    }
    let sc = crate::d2d::effective_scale(st.hwnd);
    let w = (crc.right as f32) / sc;
    let h = (crc.bottom as f32) / sc;
    let Some(surf) = st.surface.take() else { return };
    let Ok(rt) = surf.begin_draw(st.pal.panel_bg) else {
        st.surface = Some(surf);
        return;
    };
    let p = Painter::new(&rt);
    let pal = st.pal;
    st.hits.clear();

    p.stroke_rounded_rect(0.5, 0.5, w - 1.0, h - 1.0, 8.0, pal.panel_border, 1.5, false);

    // 1. Title bar (44px)
    p.draw_text(
        tr(
            "自定义资源监控指标与显示排列（本机实时探测）",
            "Customize Monitor Metrics, Display Styles & Arrangement",
        ),
        18.0,
        6.0,
        w - 64.0,
        32.0,
        14.0,
        FontWeight::Bold,
        pal.text,
        TextAlign::Left,
        true,
        false,
    );
    let close_rc = RectF::new(w - 42.0, 8.0, 30.0, 28.0);
    p.draw_text(
        "×",
        close_rc.x,
        close_rc.y,
        close_rc.w,
        close_rc.h,
        16.0,
        FontWeight::Bold,
        pal.text_sub,
        TextAlign::Center,
        true,
        false,
    );
    st.hits.push(("close".to_string(), close_rc));

    // 2. Top toolbar: Arrangement + Auto-hide unavailable + Quick actions
    let tb_y = 44.0;
    p.fill_rounded_rect(16.0, tb_y, w - 32.0, 42.0, 7.0, pal.panel_sub);
    p.stroke_rounded_rect(16.0, tb_y, w - 32.0, 42.0, 7.0, pal.panel_border, 1.0, false);

    let mut tx = 26.0;
    p.draw_text(
        tr("排列方式：", "Layout:"),
        tx,
        tb_y,
        68.0,
        42.0,
        11.5,
        FontWeight::SemiBold,
        pal.text,
        TextAlign::Left,
        true,
        false,
    );
    tx += 66.0;
    draw_pill(&p, st, "col_1", tr("单列纵向", "1 Column"), st.cfg.columns != 2, tx, tb_y + 9.0, 76.0, 24.0);
    tx += 82.0;
    draw_pill(&p, st, "col_2", tr("双列紧凑", "2 Columns"), st.cfg.columns == 2, tx, tb_y + 9.0, 76.0, 24.0);
    tx += 92.0;

    // Auto-hide unavailable checkbox
    let chk_rc = RectF::new(tx, tb_y + 9.0, 210.0, 24.0);
    if st.cfg.auto_hide_unavailable {
        p.fill_rounded_rect(tx, tb_y + 13.0, 15.0, 15.0, 3.5, pal.accent);
        p.draw_text("✓", tx, tb_y + 12.0, 15.0, 15.0, 10.5, FontWeight::Bold, Rgba::rgb(255, 255, 255), TextAlign::Center, true, false);
    } else {
        p.stroke_rounded_rect(tx, tb_y + 13.0, 15.0, 15.0, 3.5, pal.panel_border, 1.2, false);
    }
    p.draw_text(
        tr("自动隐藏本机无数据指标", "Auto-hide unavailable metrics"),
        tx + 21.0,
        tb_y + 9.0,
        186.0,
        24.0,
        11.5,
        FontWeight::Normal,
        pal.text,
        TextAlign::Left,
        true,
        false,
    );
    st.hits.push(("toggle_auto_hide".to_string(), chk_rc));

    draw_btn(
        &p,
        st,
        "filter_avail",
        tr("剔除本机不可用项", "Uncheck Unavailable"),
        false,
        w - 224.0,
        tb_y + 8.0,
        118.0,
        26.0,
    );
    draw_btn(
        &p,
        st,
        "reset_default",
        tr("恢复默认", "Defaults"),
        false,
        w - 100.0,
        tb_y + 8.0,
        76.0,
        26.0,
    );

    // 3. Scrollable list area
    let list_top = tb_y + 52.0;
    let footer_h = 54.0;
    let list_h = (h - list_top - footer_h).max(120.0);
    let list_x = 16.0;
    let list_w = w - 42.0;

    p.push_clip(list_x - 2.0, list_top, list_w + 4.0, list_h);

    let mut cy = list_top - st.scroll_y;
    let groups: Vec<(MonitorGroup, usize, usize)> = if st.cfg.columns == 2 {
        let left = st.cfg.ordered_groups_in_column(false);
        let right = st.cfg.ordered_groups_in_column(true);
        let ln = left.len();
        let rn = right.len();
        left.into_iter()
            .enumerate()
            .map(|(i, g)| (g, i, ln))
            .chain(right.into_iter().enumerate().map(|(i, g)| (g, i, rn)))
            .collect()
    } else {
        let all = st.cfg.ordered_groups();
        let n = all.len();
        all.into_iter().enumerate().map(|(i, g)| (g, i, n)).collect()
    };

    let mut total_avail = 0usize;
    let mut total_enabled = 0usize;

    for (group, g_idx, group_cnt) in groups.into_iter() {
        let items = st.cfg.metrics_in_group_for_ui(group);
        let group_on = get_group_switch(&st.cfg, group);
        let enabled_in_grp = items.iter().filter(|(_, on, _)| *on).count();
        if group_on {
            total_enabled += enabled_in_grp;
        }

        let hdr_h = 34.0;
        let row_h = 44.0;
        let card_h = hdr_h + (items.len() as f32) * row_h + 6.0;

        let visible = cy + card_h >= list_top - 20.0 && cy <= list_top + list_h + 20.0;
        if visible {
            p.fill_rounded_rect(list_x, cy, list_w, card_h, 8.0, pal.panel_sub.with_alpha(150));
            p.stroke_rounded_rect(list_x, cy, list_w, card_h, 8.0, pal.panel_border, 1.0, false);

            // Group header bar
            let hdr_bg = pal.panel_sub;
            p.fill_rounded_rect(list_x + 1.0, cy + 1.0, list_w - 2.0, hdr_h - 1.0, 7.0, hdr_bg);
            p.draw_line(list_x + 8.0, cy + hdr_h, list_x + list_w - 8.0, cy + hdr_h, pal.divider, 1.0);

            // Group toggle checkbox
            let gchk_rc = RectF::new(list_x + 10.0, cy + 5.0, 220.0, 24.0);
            if group_on {
                p.fill_rounded_rect(list_x + 12.0, cy + 9.0, 15.0, 15.0, 3.5, pal.accent);
                p.draw_text("✓", list_x + 12.0, cy + 8.0, 15.0, 15.0, 10.5, FontWeight::Bold, Rgba::rgb(255, 255, 255), TextAlign::Center, true, false);
            } else {
                p.stroke_rounded_rect(list_x + 12.0, cy + 9.0, 15.0, 15.0, 3.5, pal.panel_border, 1.2, false);
            }
            let glbl = if i18n::is_en() { group.label_en() } else { group.label_zh() };
            p.draw_text(
                &format!("{}  ({}/{})", glbl, enabled_in_grp, items.len()),
                list_x + 34.0,
                cy + 5.0,
                260.0,
                24.0,
                12.5,
                FontWeight::Bold,
                if group_on { pal.accent_text } else { pal.text_sub },
                TextAlign::Left,
                true,
                false,
            );
            if cy + 5.0 >= list_top - 10.0 && cy + 29.0 <= list_top + list_h + 10.0 {
                st.hits.push((format!("grp_toggle_{}", group.id()), gchk_rc));
            }

            // Sensor elevation hint on CPU group if kernel sensors unavailable
            if group == MonitorGroup::Cpu && !st.snap.hardware_engine_ok {
                p.draw_text(
                    tr("提示：温度/功耗/风扇需提权传感器以读取完整内核数据", "Tip: Elevated sensor enables full temp/power/fan"),
                    list_x + 280.0,
                    cy + 5.0,
                    list_w - 430.0,
                    24.0,
                    10.5,
                    FontWeight::Normal,
                    pal.text_sub,
                    TextAlign::Left,
                    true,
                    false,
                );
            }

            // Group order & column buttons ▲ ▼ [左列/右列]
            let order_btn_y = cy + 6.0;
            if order_btn_y >= list_top - 10.0 && order_btn_y + 22.0 <= list_top + list_h + 10.0 {
                if st.cfg.columns == 2 {
                    let in_right = st.cfg.is_group_in_right_col(group);
                    let col_lbl = if in_right {
                        tr("右列 ⇄", "Right ⇄")
                    } else {
                        tr("左列 ⇄", "Left ⇄")
                    };
                    draw_pill(&p, st, &format!("grp_col_{}", group.id()), col_lbl, in_right, list_x + list_w - 208.0, order_btn_y, 68.0, 22.0);
                }
                if g_idx > 0 {
                    draw_small_btn(&p, st, &format!("grp_up_{}", group.id()), tr("▲ 上移", "▲ Up"), list_x + list_w - 134.0, order_btn_y, 60.0, 22.0);
                }
                if g_idx + 1 < group_cnt {
                    draw_small_btn(&p, st, &format!("grp_dn_{}", group.id()), tr("▼ 下移", "▼ Down"), list_x + list_w - 68.0, order_btn_y, 60.0, 22.0);
                }
            }
        }

        let item_cnt = items.len();
        let mut ry = cy + hdr_h + 3.0;
        for (i_idx, (meta, on, cur_style)) in items.into_iter().enumerate() {
            let (avail, preview) = monitor::preview_metric_value(&st.snap, meta.id);
            if avail {
                total_avail += 1;
            }

            let row_vis = ry + row_h >= list_top - 10.0 && ry <= list_top + list_h + 10.0;
            if row_vis {
                if i_idx % 2 == 1 {
                    p.fill_rounded_rect(list_x + 6.0, ry, list_w - 12.0, row_h - 2.0, 5.0, pal.panel_bg.with_alpha(90));
                }

                // Checkbox + Title + Description
                let name = if i18n::is_en() { meta.name_en } else { meta.name_zh };
                let desc = if i18n::is_en() { meta.desc_en } else { meta.desc_zh };
                let mchk_rc = RectF::new(list_x + 14.0, ry + 2.0, 260.0, row_h - 4.0);
                let active = on && group_on;
                if on {
                    p.fill_rounded_rect(list_x + 16.0, ry + 13.0, 15.0, 15.0, 3.5, if group_on { pal.accent } else { pal.text_sub });
                    p.draw_text("✓", list_x + 16.0, ry + 12.0, 15.0, 15.0, 10.5, FontWeight::Bold, Rgba::rgb(255, 255, 255), TextAlign::Center, true, false);
                } else {
                    p.stroke_rounded_rect(list_x + 16.0, ry + 13.0, 15.0, 15.0, 3.5, pal.panel_border, 1.2, false);
                }
                p.draw_text(
                    name,
                    list_x + 38.0,
                    ry + 4.0,
                    236.0,
                    18.0,
                    11.5,
                    if active { FontWeight::SemiBold } else { FontWeight::Normal },
                    if active { pal.text } else { pal.text_sub },
                    TextAlign::Left,
                    true,
                    false,
                );
                p.draw_text(
                    desc,
                    list_x + 38.0,
                    ry + 22.0,
                    246.0,
                    16.0,
                    9.8,
                    FontWeight::Normal,
                    pal.text_sub,
                    TextAlign::Left,
                    true,
                    false,
                );
                if ry >= list_top - 4.0 && ry + row_h <= list_top + list_h + 12.0 {
                    st.hits.push((format!("m_tog_{}", meta.id), mchk_rc));
                }

                // Live probed value + availability pill
                let val_x = list_x + 286.0;
                let val_w = 178.0;
                let badge_bg = if avail {
                    Rgba::argb(24, 34, 160, 88)
                } else {
                    Rgba::argb(24, 150, 150, 160)
                };
                let badge_fg = if avail {
                    if pal.is_dark { Rgba::rgb(100, 225, 145) } else { Rgba::rgb(20, 130, 68) }
                } else {
                    pal.text_sub
                };
                let disp_val = if avail {
                    preview
                } else {
                    format!("{} · {}", preview, tr("本机无数据", "Unavailable"))
                };
                p.fill_rounded_rect(val_x, ry + 10.0, val_w, 22.0, 5.0, badge_bg);
                p.draw_text(
                    &disp_val,
                    val_x + 7.0,
                    ry + 10.0,
                    val_w - 14.0,
                    22.0,
                    10.5,
                    FontWeight::SemiBold,
                    badge_fg,
                    TextAlign::Left,
                    true,
                    false,
                );

                // Style selector pills (Ring / Bar / Curve / Text)
                let mut sx = list_x + 474.0;
                let sy = ry + 10.0;
                for &s in meta.styles {
                    let sw_btn = 46.0;
                    let selected = cur_style == s;
                    let pill_rc = RectF::new(sx, sy, sw_btn, 22.0);
                    if selected {
                        p.fill_rounded_rect(pill_rc.x, pill_rc.y, pill_rc.w, pill_rc.h, 5.0, pal.accent);
                        p.draw_text(style_label(s), pill_rc.x, pill_rc.y, pill_rc.w, pill_rc.h, 10.5, FontWeight::SemiBold, Rgba::rgb(255, 255, 255), TextAlign::Center, true, false);
                    } else {
                        p.fill_rounded_rect(pill_rc.x, pill_rc.y, pill_rc.w, pill_rc.h, 5.0, pal.panel_bg);
                        p.stroke_rounded_rect(pill_rc.x, pill_rc.y, pill_rc.w, pill_rc.h, 5.0, pal.panel_border, 1.0, false);
                        p.draw_text(style_label(s), pill_rc.x, pill_rc.y, pill_rc.w, pill_rc.h, 10.5, FontWeight::Normal, pal.text_body, TextAlign::Center, true, false);
                    }
                    if sy >= list_top - 4.0 && sy + 22.0 <= list_top + list_h + 6.0 && meta.styles.len() > 1 {
                        st.hits.push((format!("m_style_{}_{}", style_tag(s), meta.id), pill_rc));
                    }
                    sx += sw_btn + 4.0;
                }

                // Within-group order buttons ↑ ↓
                if ry + 10.0 >= list_top - 4.0 && ry + 32.0 <= list_top + list_h + 6.0 {
                    if i_idx > 0 {
                        draw_small_btn(&p, st, &format!("m_up_{}", meta.id), "↑", list_x + list_w - 60.0, ry + 10.0, 24.0, 22.0);
                    }
                    if i_idx + 1 < item_cnt {
                        draw_small_btn(&p, st, &format!("m_dn_{}", meta.id), "↓", list_x + list_w - 32.0, ry + 10.0, 24.0, 22.0);
                    }
                }
            }
            ry += row_h;
        }

        cy += card_h + 10.0;
    }

    p.pop_clip();

    let total_content_h = (cy + st.scroll_y) - list_top;
    st.max_scroll_y = (total_content_h - list_h).max(0.0);
    if st.scroll_y > st.max_scroll_y {
        st.scroll_y = st.max_scroll_y;
    }

    // Scrollbar indicator
    if st.max_scroll_y > 1.0 {
        let sb_x = w - 18.0;
        p.fill_rounded_rect(sb_x, list_top, 5.0, list_h, 2.5, pal.panel_sub);
        let thumb_h = (list_h * (list_h / total_content_h)).clamp(28.0, list_h);
        let thumb_y = list_top + (list_h - thumb_h) * (st.scroll_y / st.max_scroll_y);
        p.fill_rounded_rect(sb_x, thumb_y, 5.0, thumb_h, 2.5, pal.accent.with_alpha(180));
    }

    // 4. Footer bar
    let fy = h - footer_h;
    p.draw_line(16.0, fy, w - 16.0, fy, pal.divider, 1.0);
    let summary = if !st.status_msg.is_empty() {
        st.status_msg.clone()
    } else {
        format!(
            "{} {}/{} {}  ·  {} {} {}  ·  {}",
            tr("已启用", "Enabled"),
            total_enabled,
            MONITOR_METRICS.len(),
            tr("项", "metrics"),
            tr("本机当前可用", "Available on this PC:"),
            total_avail,
            tr("项", ""),
            if st.cfg.columns == 2 {
                tr("排列：双列紧凑", "Layout: 2 Columns")
            } else {
                tr("排列：单列纵向", "Layout: 1 Column")
            }
        )
    };
    p.draw_text(&summary, 18.0, fy + 11.0, w - 230.0, 32.0, 11.5, FontWeight::Normal, pal.text_sub, TextAlign::Left, true, false);

    draw_btn(&p, st, "confirm", tr("确定", "Confirm"), true, w - 190.0, fy + 11.0, 82.0, 32.0);
    draw_btn(&p, st, "cancel", tr("取消", "Cancel"), false, w - 98.0, fy + 11.0, 80.0, 32.0);

    let _ = surf.end_draw();
    st.surface = Some(surf);
}

#[allow(clippy::too_many_arguments)]
fn draw_pill(p: &Painter, st: &mut MetricsWndState, cmd: &str, label: &str, active: bool, x: f32, y: f32, w: f32, h: f32) {
    let pal = st.pal;
    let rc = RectF::new(x, y, w, h);
    if active {
        p.fill_rounded_rect(rc.x, rc.y, rc.w, rc.h, 12.0, pal.accent);
        p.draw_text(label, rc.x, rc.y, rc.w, rc.h, 11.0, FontWeight::SemiBold, Rgba::rgb(255, 255, 255), TextAlign::Center, true, false);
    } else {
        p.fill_rounded_rect(rc.x, rc.y, rc.w, rc.h, 12.0, pal.panel_bg);
        p.stroke_rounded_rect(rc.x, rc.y, rc.w, rc.h, 12.0, pal.panel_border, 1.0, false);
        p.draw_text(label, rc.x, rc.y, rc.w, rc.h, 11.0, FontWeight::Normal, pal.text, TextAlign::Center, true, false);
    }
    st.hits.push((cmd.to_string(), rc));
}

#[allow(clippy::too_many_arguments)]
fn draw_btn(p: &Painter, st: &mut MetricsWndState, cmd: &str, label: &str, primary: bool, x: f32, y: f32, w: f32, h: f32) {
    let pal = st.pal;
    let rc = RectF::new(x, y, w, h);
    if primary {
        p.fill_rounded_rect(rc.x, rc.y, rc.w, rc.h, 6.0, pal.accent);
        p.draw_text(label, rc.x, rc.y, rc.w, rc.h, 12.0, FontWeight::SemiBold, Rgba::rgb(255, 255, 255), TextAlign::Center, true, false);
    } else {
        p.fill_rounded_rect(rc.x, rc.y, rc.w, rc.h, 6.0, pal.panel_sub);
        p.stroke_rounded_rect(rc.x, rc.y, rc.w, rc.h, 6.0, pal.panel_border, 1.0, false);
        p.draw_text(label, rc.x, rc.y, rc.w, rc.h, 11.5, FontWeight::Normal, pal.text, TextAlign::Center, true, false);
    }
    st.hits.push((cmd.to_string(), rc));
}

#[allow(clippy::too_many_arguments)]
fn draw_small_btn(p: &Painter, st: &mut MetricsWndState, cmd: &str, label: &str, x: f32, y: f32, w: f32, h: f32) {
    let pal = st.pal;
    let rc = RectF::new(x, y, w, h);
    p.fill_rounded_rect(rc.x, rc.y, rc.w, rc.h, 4.0, pal.panel_bg);
    p.stroke_rounded_rect(rc.x, rc.y, rc.w, rc.h, 4.0, pal.panel_border, 1.0, false);
    p.draw_text(label, rc.x, rc.y, rc.w, rc.h, 10.5, FontWeight::Normal, pal.text_body, TextAlign::Center, true, false);
    st.hits.push((cmd.to_string(), rc));
}
