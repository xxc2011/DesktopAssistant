//! Boss Key disguise window (Office Word / WPS Writer) and One-Click Screen Off
//! blackout overlay window.

use crate::d2d::{effective_scale, FontWeight, HwndSurface, Painter, TextAlign};
use crate::overlay_widgets::RectF;
use do_core::i18n::{is_en, tr};
use do_core::native::{to_wide, try_force_foreground, work_area};
use do_core::palette::Rgba;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateFontW, CreateSolidBrush, DeleteObject, EndPaint, FillRect, InvalidateRect,
    RedrawWindow, SetBkColor, SetTextColor, HBRUSH, HFONT, PAINTSTRUCT, RDW_ERASE,
    RDW_INVALIDATE, RDW_UPDATENOW,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::SetFocus;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetSystemMetrics, GetWindowLongPtrW,
    GetWindowTextLengthW, IsWindowVisible, LoadCursorW, MoveWindow, RegisterClassW, SendMessageW,
    SetCursor, SetWindowLongPtrW, SetWindowPos, ShowWindow, EN_CHANGE, ES_AUTOVSCROLL,
    ES_MULTILINE, ES_WANTRETURN, GWLP_USERDATA, HMENU, HWND_TOPMOST, IDC_ARROW, SM_CXVIRTUALSCREEN,
    SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SWP_NOACTIVATE, SWP_SHOWWINDOW,
    SW_HIDE, SW_SHOW, WINDOW_STYLE, WM_CLOSE, WM_COMMAND, WM_CTLCOLOREDIT, WM_ERASEBKGND,
    WM_LBUTTONUP, WM_PAINT, WM_SETCURSOR, WM_SETFONT, WM_SIZE, WNDCLASSW, WS_CHILD,
    WS_CLIPCHILDREN, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP, WS_VISIBLE,
};

const IDC_BOSS_EDIT: usize = 7001;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum BossStyle {
    Office,
    Wps,
}

impl BossStyle {
    pub fn from_str(s: &str) -> Self {
        if s.eq_ignore_ascii_case("wps") {
            Self::Wps
        } else {
            Self::Office
        }
    }
}

struct BossState {
    hwnd: HWND,
    edit_hwnd: HWND,
    edit_font: HFONT,
    white_brush: HBRUSH,
    surface: Option<HwndSurface>,
    style: BossStyle,
    w: u32,
    h: u32,
    dpi_scale: f32,
    close_rc: RectF,
    char_count: i32,
}

impl Drop for BossState {
    fn drop(&mut self) {
        unsafe {
            if !self.edit_font.0.is_null() {
                let _ = DeleteObject(self.edit_font);
            }
            if !self.white_brush.0.is_null() {
                let _ = DeleteObject(self.white_brush);
            }
        }
    }
}

pub struct BossWindow {
    hwnd: HWND,
}

impl BossWindow {
    pub fn create(style_str: &str) -> Option<Self> {
        unsafe {
            let hinst = GetModuleHandleW(None).unwrap_or_default();
            let cls = to_wide("DesktopAssistantBossWnd");
            let wc = WNDCLASSW {
                lpfnWndProc: Some(boss_wnd_proc),
                hInstance: hinst.into(),
                lpszClassName: PCWSTR(cls.as_ptr()),
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                ..Default::default()
            };
            let _ = RegisterClassW(&wc);

            let wa = work_area();
            let w = (wa.right - wa.left).max(960) as u32;
            let h = (wa.bottom - wa.top).max(640) as u32;

            let hwnd = CreateWindowExW(
                WS_EX_TOOLWINDOW,
                PCWSTR(cls.as_ptr()),
                PCWSTR(to_wide("文档1 - Word").as_ptr()),
                WS_POPUP | WS_CLIPCHILDREN,
                wa.left,
                wa.top,
                w as i32,
                h as i32,
                HWND::default(),
                HMENU::default(),
                hinst,
                None,
            )
            .ok()?;

            let scale = effective_scale(hwnd).max(1.0);
            let edit_hwnd = CreateWindowExW(
                Default::default(),
                PCWSTR(to_wide("EDIT").as_ptr()),
                PCWSTR::null(),
                WINDOW_STYLE(
                    WS_CHILD.0
                        | WS_VISIBLE.0
                        | ES_MULTILINE as u32
                        | ES_AUTOVSCROLL as u32
                        | ES_WANTRETURN as u32,
                ),
                100,
                200,
                600,
                300,
                hwnd,
                HMENU(IDC_BOSS_EDIT as *mut _),
                hinst,
                None,
            )
            .unwrap_or_default();

            let font_px = -((15.5 * scale).round() as i32);
            let font_name = to_wide("Microsoft YaHei UI");
            let edit_font = CreateFontW(
                font_px,
                0,
                0,
                0,
                400,
                0,
                0,
                0,
                1,
                0,
                0,
                5,
                0,
                PCWSTR(font_name.as_ptr()),
            );
            if !edit_hwnd.0.is_null() && !edit_font.0.is_null() {
                let _ = SendMessageW(edit_hwnd, WM_SETFONT, WPARAM(edit_font.0 as usize), LPARAM(1));
            }
            let white_brush = CreateSolidBrush(COLORREF(0x00FF_FFFF));
            let surface = HwndSurface::new(hwnd, w, h).ok();

            let mut st = Box::new(BossState {
                hwnd,
                edit_hwnd,
                edit_font,
                white_brush,
                surface,
                style: BossStyle::from_str(style_str),
                w,
                h,
                dpi_scale: scale,
                close_rc: RectF::new(0.0, 0.0, 0.0, 0.0),
                char_count: 0,
            });
            layout_edit(&mut st);
            let ptr = Box::into_raw(st);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, ptr as isize);
            Some(Self { hwnd })
        }
    }

    pub fn is_visible(&self) -> bool {
        unsafe { IsWindowVisible(self.hwnd).as_bool() }
    }

    pub fn set_style(&self, style_str: &str) {
        unsafe {
            let ptr = GetWindowLongPtrW(self.hwnd, GWLP_USERDATA) as *mut BossState;
            if !ptr.is_null() {
                let st = &mut *ptr;
                st.style = BossStyle::from_str(style_str);
                layout_edit(st);
                let _ = InvalidateRect(self.hwnd, None, false);
            }
        }
    }

    pub fn toggle(&self, style_str: &str) {
        if self.is_visible() {
            self.hide();
        } else {
            self.show(style_str);
        }
    }

    pub fn show(&self, style_str: &str) {
        unsafe {
            let wa = work_area();
            let w = (wa.right - wa.left).max(960);
            let h = (wa.bottom - wa.top).max(640);
            let _ = MoveWindow(self.hwnd, wa.left, wa.top, w, h, true);
            self.set_style(style_str);
            let _ = ShowWindow(self.hwnd, SW_SHOW);
            try_force_foreground(self.hwnd);
            let ptr = GetWindowLongPtrW(self.hwnd, GWLP_USERDATA) as *mut BossState;
            if !ptr.is_null() && !(*ptr).edit_hwnd.0.is_null() {
                let _ = SetFocus((*ptr).edit_hwnd);
            }
            let _ = InvalidateRect(self.hwnd, None, false);
        }
    }

    pub fn hide(&self) {
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
    }
}

impl Drop for BossWindow {
    fn drop(&mut self) {
        unsafe {
            let ptr = GetWindowLongPtrW(self.hwnd, GWLP_USERDATA) as *mut BossState;
            if !ptr.is_null() {
                SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0);
                drop(Box::from_raw(ptr));
            }
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

fn header_height(style: BossStyle) -> f32 {
    match style {
        BossStyle::Office => 158.0,
        BossStyle::Wps => 150.0,
    }
}

const RULER_H: f32 = 22.0;

fn paper_rect(dip_w: f32, dip_h: f32, header_h: f32) -> RectF {
    let status_h = 26.0;
    let top_y = header_h + RULER_H + 14.0;
    let avail_h = (dip_h - top_y - status_h - 14.0).max(200.0);
    let pw = (dip_w - 96.0).clamp(520.0, 820.0);
    let px = (dip_w - pw) * 0.5;
    RectF::new(px, top_y, pw, avail_h)
}

unsafe fn layout_edit(st: &mut BossState) {
    if st.edit_hwnd.0.is_null() {
        return;
    }
    let scale = effective_scale(st.hwnd).max(1.0);
    st.dpi_scale = scale;
    let dip_w = st.w as f32 / scale;
    let dip_h = st.h as f32 / scale;

    let hh = header_height(st.style);
    let pr = paper_rect(dip_w, dip_h, hh);
    let pad_x = 64.0;
    let pad_y = 48.0;
    let ex = ((pr.x + pad_x) * scale).round() as i32;
    let ey = ((pr.y + pad_y) * scale).round() as i32;
    let ew = ((pr.w - pad_x * 2.0).max(200.0) * scale).round() as i32;
    let eh = ((pr.h - pad_y * 2.0).max(120.0) * scale).round() as i32;
    let _ = MoveWindow(st.edit_hwnd, ex, ey, ew, eh, true);
}

unsafe extern "system" fn boss_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut BossState;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let st = &mut *ptr;

    match msg {
        WM_CLOSE => {
            let _ = ShowWindow(hwnd, SW_HIDE);
            return LRESULT(0);
        }
        WM_ERASEBKGND => return LRESULT(1),
        WM_SIZE => {
            let nw = (lparam.0 & 0xFFFF) as u32;
            let nh = ((lparam.0 >> 16) & 0xFFFF) as u32;
            if nw > 0 && nh > 0 {
                st.w = nw;
                st.h = nh;
                if let Some(ref mut surf) = st.surface {
                    let _ = surf.resize(nw, nh);
                }
                layout_edit(st);
            }
            return LRESULT(0);
        }
        WM_CTLCOLOREDIT => {
            let hdc = windows::Win32::Graphics::Gdi::HDC(wparam.0 as *mut _);
            SetTextColor(hdc, COLORREF(0x0024_1F1E));
            SetBkColor(hdc, COLORREF(0x00FF_FFFF));
            return LRESULT(st.white_brush.0 as isize);
        }
        WM_COMMAND => {
            let id = (wparam.0 & 0xFFFF) as usize;
            let code = ((wparam.0 >> 16) & 0xFFFF) as u32;
            if id == IDC_BOSS_EDIT && code == EN_CHANGE {
                st.char_count = GetWindowTextLengthW(st.edit_hwnd);
                let status_rc = RECT {
                    left: 0,
                    top: (st.h as i32) - (34.0 * st.dpi_scale).ceil() as i32,
                    right: st.w as i32,
                    bottom: st.h as i32,
                };
                let _ = InvalidateRect(hwnd, Some(&status_rc), false);
            }
            return LRESULT(0);
        }
        WM_LBUTTONUP => {
            let mx = ((lparam.0 & 0xFFFF) as i16 as f32) / st.dpi_scale;
            let my = (((lparam.0 >> 16) & 0xFFFF) as i16 as f32) / st.dpi_scale;
            if st.close_rc.contains(mx, my) {
                let _ = ShowWindow(hwnd, SW_HIDE);
            } else if !st.edit_hwnd.0.is_null() {
                let _ = SetFocus(st.edit_hwnd);
            }
            return LRESULT(0);
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let _ = BeginPaint(hwnd, &mut ps);
            paint_boss(st);
            let _ = EndPaint(hwnd, &ps);
            if !st.edit_hwnd.0.is_null() {
                let _ = RedrawWindow(
                    st.edit_hwnd,
                    None,
                    None,
                    RDW_INVALIDATE | RDW_UPDATENOW | RDW_ERASE,
                );
            }
            return LRESULT(0);
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

fn paint_boss(st: &mut BossState) {
    let Some(surf) = st.surface.take() else { return };
    let scale = st.dpi_scale.max(1.0);
    let w = st.w as f32 / scale;
    let h = st.h as f32 / scale;

    let bg = match st.style {
        BossStyle::Office => Rgba::rgb(0xE6, 0xE8, 0xEC),
        BossStyle::Wps => Rgba::rgb(0xEA, 0xEC, 0xF0),
    };
    if let Ok(rt) = surf.begin_draw(bg) {
        let p = Painter::new(&rt);
        match st.style {
            BossStyle::Office => paint_office_chrome(&p, st, w, h),
            BossStyle::Wps => paint_wps_chrome(&p, st, w, h),
        }

        let hh = header_height(st.style);
        let pr = paper_rect(w, h, hh);

        // Horizontal page ruler
        paint_ruler(&p, w, hh, pr);

        // Subtle paper shadow + crisp A4 white page
        p.fill_rounded_rect(pr.x + 2.0, pr.y + 3.0, pr.w, pr.h, 2.0, Rgba::argb(26, 0, 0, 0));
        p.fill_rect(pr.x, pr.y, pr.w, pr.h, Rgba::rgb(255, 255, 255));
        p.stroke_rounded_rect(pr.x, pr.y, pr.w, pr.h, 1.0, Rgba::rgb(0xD0, 0xD5, 0xDD), 1.0, false);

        // Classic Office/WPS margin corner marks inside A4 page
        let m_col = Rgba::rgb(0xCB, 0xD5, 0xE1);
        let mx_l = pr.x + 60.0;
        let mx_r = pr.x + pr.w - 60.0;
        let my_t = pr.y + 42.0;
        p.fill_rect(mx_l - 10.0, my_t, 10.0, 1.0, m_col);
        p.fill_rect(mx_l, my_t - 10.0, 1.0, 10.0, m_col);
        p.fill_rect(mx_r, my_t, 10.0, 1.0, m_col);
        p.fill_rect(mx_r, my_t - 10.0, 1.0, 10.0, m_col);

        // Bottom Status Bar
        let status_y = h - 26.0;
        p.fill_rect(0.0, status_y, w, 26.0, Rgba::rgb(0xF3, 0xF2, 0xF1));
        p.fill_rect(0.0, status_y, w, 1.0, Rgba::rgb(0xE1, 0xDF, 0xDD));
        let left_status = match st.style {
            BossStyle::Office => format!(
                "{}   |   {} {}   |   {}   |   {}",
                tr("第 1 页，共 1 页", "Page 1 of 1"),
                st.char_count,
                tr("个字", "words"),
                tr("中文(中国)", "English (United States)"),
                tr("辅助功能: 良好", "Accessibility: Good to go")
            ),
            BossStyle::Wps => format!(
                "{}: 1/1   |   {}: {}   |   {}   |   {}",
                tr("页", "Page"),
                tr("字数", "Words"),
                st.char_count,
                tr("拼写检查", "Spell Check"),
                tr("就绪", "Ready")
            ),
        };
        p.draw_text(
            &left_status,
            16.0,
            status_y,
            620.0,
            26.0,
            11.0,
            FontWeight::Normal,
            Rgba::rgb(0x47, 0x55, 0x69),
            TextAlign::Left,
            true,
            false,
        );

        // Right-side view icons & zoom slider
        let zx = w - 210.0;
        if zx > 620.0 {
            p.draw_text(
                "📖    📄    🌐",
                zx,
                status_y,
                76.0,
                26.0,
                11.0,
                FontWeight::Normal,
                Rgba::rgb(0x47, 0x55, 0x69),
                TextAlign::Center,
                true,
                false,
            );
            p.fill_rect(zx + 86.0, status_y + 12.5, 68.0, 1.5, Rgba::rgb(0x94, 0xA3, 0xB8));
            p.fill_rect(zx + 119.0, status_y + 8.0, 2.0, 10.0, Rgba::rgb(0x47, 0x55, 0x69));
        }
        p.draw_text(
            "100%",
            w - 56.0,
            status_y,
            44.0,
            26.0,
            11.0,
            FontWeight::Normal,
            Rgba::rgb(0x47, 0x55, 0x69),
            TextAlign::Right,
            true,
            false,
        );

        let _ = surf.end_draw();
    }
    st.surface = Some(surf);
}

fn paint_ruler(p: &Painter, w: f32, hh: f32, pr: RectF) {
    p.fill_rect(0.0, hh, w, RULER_H, Rgba::rgb(0xF3, 0xF2, 0xF1));
    p.fill_rect(0.0, hh + RULER_H - 1.0, w, 1.0, Rgba::rgb(0xDC, 0xDF, 0xE6));

    // Ruler white active body vs grey margins
    let rx = pr.x;
    let rw = pr.w;
    let margin_w = 60.0;
    p.fill_rect(rx, hh + 3.0, rw, RULER_H - 6.0, Rgba::rgb(0xDE, 0xE1, 0xE6));
    p.fill_rect(rx + margin_w, hh + 3.0, rw - margin_w * 2.0, RULER_H - 6.0, Rgba::rgb(255, 255, 255));

    // Tick marks across the active ruler
    let start_x = rx + margin_w;
    let end_x = rx + rw - margin_w;
    let mut x = start_x;
    let mut idx = 0usize;
    while x <= end_x {
        if idx % 4 == 0 {
            p.fill_rect(x, hh + 7.0, 1.0, 8.0, Rgba::rgb(0x94, 0xA3, 0xB8));
            if idx > 0 {
                let num = format!("{}", idx / 2);
                p.draw_text(
                    &num,
                    x - 8.0,
                    hh + 3.0,
                    16.0,
                    RULER_H - 6.0,
                    9.0,
                    FontWeight::Normal,
                    Rgba::rgb(0x64, 0x74, 0x8B),
                    TextAlign::Center,
                    true,
                    false,
                );
            }
        } else {
            p.fill_rect(x, hh + 10.0, 1.0, 4.0, Rgba::rgb(0xCB, 0xD5, 0xE1));
        }
        x += 12.0;
        idx += 1;
    }
}

fn paint_office_chrome(p: &Painter, st: &mut BossState, w: f32, _h: f32) {
    let blue = Rgba::rgb(0x18, 0x5A, 0xBD);
    // Title bar (36px)
    p.fill_rect(0.0, 0.0, w, 36.0, blue);
    p.fill_rounded_rect(12.0, 8.0, 20.0, 20.0, 3.0, Rgba::rgb(0x0F, 0x3D, 0x8A));
    p.draw_text("W", 12.0, 8.0, 20.0, 20.0, 11.5, FontWeight::Bold, Rgba::rgb(255, 255, 255), TextAlign::Center, true, false);

    p.draw_text(
        "💾   ↶   ↷   ▾",
        42.0,
        0.0,
        118.0,
        36.0,
        12.0,
        FontWeight::Normal,
        Rgba::rgb(240, 246, 255),
        TextAlign::Left,
        true,
        false,
    );
    p.draw_text(
        tr("文档1 - Word", "Document1 - Word"),
        168.0,
        0.0,
        210.0,
        36.0,
        12.0,
        FontWeight::Normal,
        Rgba::rgb(245, 248, 255),
        TextAlign::Left,
        true,
        false,
    );
    // Search box centered in title bar
    let sx = (w * 0.5 - 160.0).max(380.0);
    if sx + 320.0 < w - 190.0 {
        p.fill_rounded_rect(sx, 6.0, 320.0, 24.0, 4.0, Rgba::argb(225, 255, 255, 255));
        p.draw_text(
            tr("🔍  搜索 (Alt+Q)", "🔍  Search (Alt+Q)"),
            sx + 10.0,
            6.0,
            300.0,
            24.0,
            11.0,
            FontWeight::Normal,
            Rgba::rgb(0x47, 0x55, 0x69),
            TextAlign::Left,
            true,
            false,
        );
    }
    // User avatar + window controls
    p.fill_rounded_rect(w - 156.0, 7.0, 22.0, 22.0, 11.0, Rgba::argb(70, 255, 255, 255));
    p.draw_text("👤", w - 156.0, 7.0, 22.0, 22.0, 11.0, FontWeight::Normal, Rgba::rgb(255, 255, 255), TextAlign::Center, true, false);
    p.draw_text("─     □", w - 122.0, 0.0, 74.0, 36.0, 12.0, FontWeight::Normal, Rgba::rgb(255, 255, 255), TextAlign::Center, true, false);
    st.close_rc = RectF::new(w - 44.0, 0.0, 44.0, 36.0);
    p.draw_text("✕", st.close_rc.x, 0.0, st.close_rc.w, 36.0, 12.0, FontWeight::Normal, Rgba::rgb(255, 255, 255), TextAlign::Center, true, false);

    // Ribbon tabs (30px)
    p.fill_rect(0.0, 36.0, w, 30.0, blue);
    let tabs: &[&str] = if is_en() {
        &["File", "Home", "Insert", "Draw", "Design", "Layout", "References", "Mailings", "Review", "View", "Help"]
    } else {
        &["文件", "开始", "插入", "绘图", "设计", "布局", "引用", "邮件", "审阅", "视图", "帮助"]
    };
    let mut tx = 14.0;
    for (i, &tb) in tabs.iter().enumerate() {
        let tw = (tb.chars().count() as f32) * 13.0 + 20.0;
        if i == 1 {
            p.fill_rounded_rect(tx, 39.0, tw, 27.0, 4.0, Rgba::rgb(255, 255, 255));
            p.draw_text(tb, tx, 39.0, tw, 27.0, 12.0, FontWeight::SemiBold, blue, TextAlign::Center, true, false);
        } else {
            p.draw_text(tb, tx, 38.0, tw, 28.0, 12.0, FontWeight::Normal, Rgba::rgb(240, 246, 255), TextAlign::Center, true, false);
        }
        tx += tw + 2.0;
    }
    if w - tx > 165.0 {
        p.fill_rounded_rect(w - 154.0, 41.0, 66.0, 21.0, 4.0, Rgba::argb(45, 255, 255, 255));
        p.draw_text(tr("💬 批注", "💬 Comments"), w - 154.0, 41.0, 66.0, 21.0, 10.5, FontWeight::Normal, Rgba::rgb(255, 255, 255), TextAlign::Center, true, false);
        p.fill_rounded_rect(w - 80.0, 41.0, 66.0, 21.0, 4.0, Rgba::rgb(255, 255, 255));
        p.draw_text(tr("共享", "Share"), w - 80.0, 41.0, 66.0, 21.0, 10.5, FontWeight::SemiBold, blue, TextAlign::Center, true, false);
    }

    // Ribbon body (92px)
    p.fill_rect(0.0, 66.0, w, 92.0, Rgba::rgb(255, 255, 255));
    p.fill_rect(0.0, 157.0, w, 1.0, Rgba::rgb(0xE1, 0xDF, 0xDD));
    paint_ribbon_groups(p, w, 66.0, 91.0, blue);
}

fn paint_wps_chrome(p: &Painter, st: &mut BossState, w: f32, _h: f32) {
    let wps_red = Rgba::rgb(0xD9, 0x3F, 0x2B);
    // Top Tab Bar (38px)
    p.fill_rect(0.0, 0.0, w, 38.0, Rgba::rgb(0xEC, 0xEE, 0xF2));
    p.fill_rounded_rect(12.0, 8.0, 22.0, 22.0, 5.0, wps_red);
    p.draw_text("W", 12.0, 8.0, 22.0, 22.0, 12.0, FontWeight::Bold, Rgba::rgb(255, 255, 255), TextAlign::Center, true, false);
    p.draw_text("🏠", 42.0, 8.0, 24.0, 24.0, 13.0, FontWeight::Normal, Rgba::rgb(0x47, 0x55, 0x69), TextAlign::Center, true, false);

    // Active Doc Tab
    p.fill_rounded_rect(72.0, 6.0, 196.0, 32.0, 7.0, Rgba::rgb(255, 255, 255));
    p.draw_text(
        tr("文字文稿1.docx", "Document1.docx"),
        86.0,
        8.0,
        150.0,
        28.0,
        11.5,
        FontWeight::SemiBold,
        Rgba::rgb(0x1E, 0x29, 0x3B),
        TextAlign::Left,
        true,
        false,
    );
    p.draw_text("×", 244.0, 8.0, 18.0, 28.0, 12.0, FontWeight::Normal, Rgba::rgb(0x94, 0xA3, 0xB8), TextAlign::Center, true, false);
    p.draw_text("+", 274.0, 7.0, 24.0, 26.0, 15.0, FontWeight::Normal, Rgba::rgb(0x64, 0x74, 0x8B), TextAlign::Center, true, false);

    p.draw_text("👕   👤", w - 188.0, 0.0, 60.0, 38.0, 12.0, FontWeight::Normal, Rgba::rgb(0x64, 0x74, 0x8B), TextAlign::Center, true, false);
    p.draw_text("─     □", w - 120.0, 0.0, 72.0, 38.0, 12.0, FontWeight::Normal, Rgba::rgb(0x47, 0x55, 0x69), TextAlign::Center, true, false);
    st.close_rc = RectF::new(w - 44.0, 0.0, 44.0, 38.0);
    p.draw_text("✕", st.close_rc.x, 0.0, st.close_rc.w, 38.0, 12.0, FontWeight::Normal, Rgba::rgb(0x47, 0x55, 0x69), TextAlign::Center, true, false);

    // WPS Ribbon Tabs (28px)
    p.fill_rect(0.0, 38.0, w, 28.0, Rgba::rgb(255, 255, 255));
    let tabs: &[&str] = if is_en() {
        &["File", "Home", "Insert", "Page", "References", "Review", "View", "Tools", "WPS AI"]
    } else {
        &["文件", "开始", "插入", "页面", "引用", "审阅", "视图", "效率", "会员专享"]
    };
    let mut tx = 14.0;
    for (i, &tb) in tabs.iter().enumerate() {
        let tw = (tb.chars().count() as f32) * 13.0 + 20.0;
        if i == 0 {
            p.fill_rounded_rect(tx, 41.0, tw, 22.0, 4.0, wps_red);
            p.draw_text(tb, tx, 41.0, tw, 22.0, 11.5, FontWeight::SemiBold, Rgba::rgb(255, 255, 255), TextAlign::Center, true, false);
        } else if i == 1 {
            p.draw_text(tb, tx, 38.0, tw, 26.0, 12.0, FontWeight::Bold, wps_red, TextAlign::Center, true, false);
            p.fill_rect(tx + 8.0, 64.0, tw - 16.0, 2.0, wps_red);
        } else {
            p.draw_text(tb, tx, 38.0, tw, 26.0, 12.0, FontWeight::Normal, Rgba::rgb(0x33, 0x41, 0x55), TextAlign::Center, true, false);
        }
        tx += tw + 4.0;
    }

    // WPS Ribbon Body (84px)
    p.fill_rect(0.0, 66.0, w, 84.0, Rgba::rgb(255, 255, 255));
    p.fill_rect(0.0, 149.0, w, 1.0, Rgba::rgb(0xE2, 0xE8, 0xF0));
    paint_ribbon_groups(p, w, 66.0, 83.0, wps_red);
}

fn paint_ribbon_groups(p: &Painter, w: f32, top: f32, h: f32, accent: Rgba) {
    let txt = Rgba::rgb(0x1E, 0x29, 0x3B);
    let sub = Rgba::rgb(0x64, 0x74, 0x8B);
    let box_bg = Rgba::rgb(0xF8, 0xFA, 0xFC);
    let border = Rgba::rgb(0xE2, 0xE8, 0xF0);
    let label_y = top + h - 17.0;

    // Group 1: Clipboard (0..124)
    p.draw_text("📋", 14.0, top + 6.0, 38.0, 32.0, 21.0, FontWeight::Normal, txt, TextAlign::Center, true, false);
    p.draw_text(tr("粘贴", "Paste"), 12.0, top + 40.0, 42.0, 18.0, 10.5, FontWeight::Normal, txt, TextAlign::Center, true, false);
    p.draw_text(tr("✂ 剪切", "✂ Cut"), 58.0, top + 6.0, 58.0, 16.0, 10.5, FontWeight::Normal, txt, TextAlign::Left, true, false);
    p.draw_text(tr("📄 复制", "📄 Copy"), 58.0, top + 24.0, 58.0, 16.0, 10.5, FontWeight::Normal, txt, TextAlign::Left, true, false);
    p.draw_text(tr("🖌 格式刷", "🖌 Painter"), 58.0, top + 42.0, 62.0, 16.0, 10.5, FontWeight::Normal, txt, TextAlign::Left, true, false);
    p.draw_text(tr("剪贴板", "Clipboard"), 10.0, label_y, 108.0, 15.0, 9.5, FontWeight::Normal, sub, TextAlign::Center, true, false);
    p.fill_rect(124.0, top + 8.0, 1.0, h - 16.0, border);

    // Group 2: Font (125..368)
    p.fill_rounded_rect(136.0, top + 8.0, 122.0, 22.0, 3.0, box_bg);
    p.stroke_rounded_rect(136.0, top + 8.0, 122.0, 22.0, 3.0, border, 1.0, false);
    p.draw_text(tr("等线 (中文正文)", "Calibri (Body)"), 142.0, top + 8.0, 102.0, 22.0, 10.5, FontWeight::Normal, txt, TextAlign::Left, true, false);
    p.draw_text("▾", 244.0, top + 8.0, 12.0, 22.0, 10.0, FontWeight::Normal, sub, TextAlign::Center, true, false);

    p.fill_rounded_rect(262.0, top + 8.0, 46.0, 22.0, 3.0, box_bg);
    p.stroke_rounded_rect(262.0, top + 8.0, 46.0, 22.0, 3.0, border, 1.0, false);
    p.draw_text(tr("五号 ▾", "11 ▾"), 264.0, top + 8.0, 42.0, 22.0, 10.5, FontWeight::Normal, txt, TextAlign::Center, true, false);
    p.draw_text("A▲  A▼", 314.0, top + 8.0, 48.0, 22.0, 10.5, FontWeight::SemiBold, txt, TextAlign::Center, true, false);

    p.draw_text("B    I    U    abc    x₂    x²", 138.0, top + 36.0, 154.0, 20.0, 11.5, FontWeight::Bold, txt, TextAlign::Left, true, false);
    p.fill_rect(298.0, top + 38.0, 18.0, 16.0, Rgba::rgb(0xFE, 0xF0, 0x8A));
    p.draw_text("ab", 298.0, top + 36.0, 18.0, 18.0, 10.5, FontWeight::SemiBold, txt, TextAlign::Center, true, false);
    p.draw_text("A", 322.0, top + 35.0, 18.0, 18.0, 12.0, FontWeight::Bold, txt, TextAlign::Center, true, false);
    p.fill_rect(324.0, top + 52.0, 14.0, 3.0, Rgba::rgb(0xEF, 0x44, 0x44));
    p.draw_text("▾", 342.0, top + 36.0, 14.0, 18.0, 10.0, FontWeight::Normal, sub, TextAlign::Center, true, false);
    p.draw_text(tr("字体", "Font"), 136.0, label_y, 224.0, 15.0, 9.5, FontWeight::Normal, sub, TextAlign::Center, true, false);
    p.fill_rect(368.0, top + 8.0, 1.0, h - 16.0, border);

    // Group 3: Paragraph (369..554)
    p.draw_text("•≡   1≡   ⋮≡   ⇤   ⇥   ¶", 380.0, top + 8.0, 164.0, 22.0, 11.5, FontWeight::Normal, txt, TextAlign::Left, true, false);
    p.fill_rounded_rect(378.0, top + 35.0, 22.0, 20.0, 3.0, Rgba::argb(28, accent.r, accent.g, accent.b));
    p.draw_text("≡", 378.0, top + 35.0, 22.0, 20.0, 12.5, FontWeight::Bold, accent, TextAlign::Center, true, false);
    p.draw_text("≣    ≡    ▤    ↕    🪣    ⊞", 404.0, top + 35.0, 142.0, 20.0, 11.5, FontWeight::Normal, txt, TextAlign::Left, true, false);
    p.draw_text(tr("段落", "Paragraph"), 380.0, label_y, 166.0, 15.0, 9.5, FontWeight::Normal, sub, TextAlign::Center, true, false);
    p.fill_rect(554.0, top + 8.0, 1.0, h - 16.0, border);

    // Group 4: Styles Gallery
    if w > 820.0 {
        let style_cards: [(&str, &str, bool, bool); 4] = [
            ("AaBbCc", tr("正文", "Normal"), true, false),
            ("AaBbCc", tr("无间隔", "No Spacing"), false, false),
            ("AaBbCc", tr("标题 1", "Heading 1"), false, true),
            ("AaBbCc", tr("标题 2", "Heading 2"), false, true),
        ];
        let mut sx = 566.0;
        let card_w = 72.0;
        let card_h = h - 28.0;
        for (idx, (sample, name, selected, is_heading)) in style_cards.iter().enumerate() {
            if sx + card_w > w - 130.0 && idx > 1 {
                break;
            }
            p.fill_rounded_rect(sx, top + 7.0, card_w, card_h, 4.0, box_bg);
            if *selected {
                p.stroke_rounded_rect(sx, top + 7.0, card_w, card_h, 4.0, accent, 1.5, false);
            } else {
                p.stroke_rounded_rect(sx, top + 7.0, card_w, card_h, 4.0, border, 1.0, false);
            }
            let sample_col = if *is_heading { accent } else { txt };
            p.draw_text(sample, sx + 2.0, top + 11.0, card_w - 4.0, 22.0, 12.0, FontWeight::SemiBold, sample_col, TextAlign::Center, true, false);
            p.draw_text(name, sx + 2.0, top + 34.0, card_w - 4.0, 16.0, 10.0, FontWeight::Normal, sub, TextAlign::Center, true, false);
            sx += card_w + 6.0;
        }
        p.draw_text(tr("样式", "Styles"), 566.0, label_y, (sx - 566.0).max(80.0), 15.0, 9.5, FontWeight::Normal, sub, TextAlign::Center, true, false);
        p.fill_rect(sx + 4.0, top + 8.0, 1.0, h - 16.0, border);

        // Group 5: Editing
        let ex = sx + 16.0;
        if ex + 84.0 < w {
            p.draw_text(tr("🔍 查找", "🔍 Find"), ex, top + 8.0, 80.0, 16.0, 10.5, FontWeight::Normal, txt, TextAlign::Left, true, false);
            p.draw_text(tr("⇄ 替换", "⇄ Replace"), ex, top + 26.0, 80.0, 16.0, 10.5, FontWeight::Normal, txt, TextAlign::Left, true, false);
            p.draw_text(tr("⬚ 选择", "⬚ Select"), ex, top + 44.0, 80.0, 16.0, 10.5, FontWeight::Normal, txt, TextAlign::Left, true, false);
            p.draw_text(tr("编辑", "Editing"), ex, label_y, 76.0, 15.0, 9.5, FontWeight::Normal, sub, TextAlign::Center, true, false);
        }
    }
}

/// Full-virtual-screen pitch-black topmost blackout window for One-Click Screen Off.
/// Moving the mouse or clicking does NOT dismiss or light up the screen; only pressing
/// the configured screen-off hotkey toggles it back off.
pub struct BlackoutWindow {
    hwnd: HWND,
    key_blocker: Option<do_core::hotkeys::ScreenOffKeyBlocker>,
}

impl BlackoutWindow {
    pub fn create() -> Option<Self> {
        unsafe {
            let hinst = GetModuleHandleW(None).unwrap_or_default();
            let cls = to_wide("DesktopAssistantBlackoutWnd");
            let black_brush = CreateSolidBrush(COLORREF(0));
            let wc = WNDCLASSW {
                lpfnWndProc: Some(blackout_wnd_proc),
                hInstance: hinst.into(),
                lpszClassName: PCWSTR(cls.as_ptr()),
                hbrBackground: black_brush,
                ..Default::default()
            };
            let _ = RegisterClassW(&wc);

            let vx = GetSystemMetrics(SM_XVIRTUALSCREEN);
            let vy = GetSystemMetrics(SM_YVIRTUALSCREEN);
            let vw = GetSystemMetrics(SM_CXVIRTUALSCREEN).max(1920);
            let vh = GetSystemMetrics(SM_CYVIRTUALSCREEN).max(1080);

            let hwnd = CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
                PCWSTR(cls.as_ptr()),
                PCWSTR::null(),
                WS_POPUP,
                vx,
                vy,
                vw,
                vh,
                HWND::default(),
                HMENU::default(),
                hinst,
                None,
            )
            .ok()?;

            Some(Self {
                hwnd,
                key_blocker: None,
            })
        }
    }

    pub fn is_visible(&self) -> bool {
        unsafe { IsWindowVisible(self.hwnd).as_bool() }
    }

    pub fn toggle(
        &mut self,
        block_keys: bool,
        host_hwnd: HWND,
        wake_msg_id: u32,
        hotkey: &str,
    ) -> bool {
        if self.is_visible() {
            self.hide();
            false
        } else {
            self.show_with_options(block_keys, host_hwnd, wake_msg_id, hotkey);
            true
        }
    }

    pub fn show(&mut self) {
        self.show_with_options(false, HWND::default(), 0, "");
    }

    pub fn show_with_options(
        &mut self,
        block_keys: bool,
        host_hwnd: HWND,
        wake_msg_id: u32,
        hotkey: &str,
    ) {
        self.key_blocker = None;
        unsafe {
            let vx = GetSystemMetrics(SM_XVIRTUALSCREEN);
            let vy = GetSystemMetrics(SM_YVIRTUALSCREEN);
            let vw = GetSystemMetrics(SM_CXVIRTUALSCREEN).max(1920);
            let vh = GetSystemMetrics(SM_CYVIRTUALSCREEN).max(1080);
            let _ = SetWindowPos(
                self.hwnd,
                HWND_TOPMOST,
                vx,
                vy,
                vw,
                vh,
                SWP_SHOWWINDOW | SWP_NOACTIVATE,
            );
            let _ = ShowWindow(self.hwnd, SW_SHOW);
            let _ = InvalidateRect(self.hwnd, None, true);
        }
        if block_keys && !host_hwnd.0.is_null() && wake_msg_id != 0 {
            self.key_blocker =
                do_core::hotkeys::ScreenOffKeyBlocker::install(host_hwnd, wake_msg_id, hotkey);
        }
    }

    pub fn hide(&mut self) {
        self.key_blocker = None;
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
    }
}

impl Drop for BlackoutWindow {
    fn drop(&mut self) {
        self.key_blocker = None;
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

unsafe extern "system" fn blackout_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_SETCURSOR => {
            let _ = SetCursor(None);
            return LRESULT(1);
        }
        WM_ERASEBKGND => {
            let hdc = windows::Win32::Graphics::Gdi::HDC(wparam.0 as *mut _);
            let mut rc = RECT::default();
            let _ = windows::Win32::UI::WindowsAndMessaging::GetClientRect(hwnd, &mut rc);
            let brush = CreateSolidBrush(COLORREF(0));
            let _ = FillRect(hdc, &rc, brush);
            let _ = DeleteObject(brush);
            return LRESULT(1);
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            let brush = CreateSolidBrush(COLORREF(0));
            let _ = FillRect(hdc, &ps.rcPaint, brush);
            let _ = DeleteObject(brush);
            let _ = EndPaint(hwnd, &ps);
            return LRESULT(0);
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}
