use crate::d2d::{FontWeight, HwndSurface, Painter, TextAlign};
use crate::dialogs;
use crate::menu::{show_popup_menu, MenuEntry};
use crate::overlay_widgets::RectF;
use chrono::{DateTime, Local, Utc};
use do_core::config::AppConfig;
use do_core::i18n::tr;
use do_core::native::{
    find_installed_quicklook_exe, is_hwnd_process, is_quicklook_running, open_in_explorer_select,
    preview_with_quicklook, raise_external_preview_above, screen_size, shell_open,
    start_quicklook_and_preview_async, to_wide, try_force_foreground, work_area,
};
use do_core::palette::{Palette, Rgba};
use do_core::screenshot::copy_text_to_clipboard;
use do_search::catalog::{self, AppAndSettingsCatalog, LaunchItem, LaunchItemKind};
use do_search::engine::{
    FastSearchEngine, SearchHit, SearchQueryOptions, SearchSizeFilter, SearchSortBy,
    SearchTimeFilter, SearchTypeFilter,
};
use do_search::pinyin::CompiledTerm;
use do_search::preview::{self, OfficeBlock, RichPreview};
use parking_lot::Mutex;
use std::path::PathBuf;
use std::sync::atomic::{AtomicIsize, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateSolidBrush, DeleteObject, DrawTextW, EndPaint, GetDC, InvalidateRect,
    ReleaseDC, ScreenToClient, SelectObject, SetBkColor, SetBkMode, SetTextColor, DT_END_ELLIPSIS,
    DT_LEFT, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER, HBRUSH, HDC, HFONT, HGDIOBJ, PAINTSTRUCT,
    TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, SetFocus,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallWindowProcW, CreateWindowExW, DefWindowProcW, DestroyWindow, GetClientRect, GetParent,
    GetWindowLongPtrW, GetWindowTextLengthW, GetWindowThreadProcessId, KillTimer, MoveWindow,
    PostMessageW, RegisterClassW, SendMessageW, SetTimer, SetWindowLongPtrW, SetWindowPos,
    ShowWindow, EN_CHANGE, ES_AUTOHSCROLL, GWLP_USERDATA, GWLP_WNDPROC, HMENU, HWND_TOPMOST,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SW_HIDE, SW_SHOW, WM_ACTIVATE, WM_APP,
    WM_CHAR, WM_CLOSE, WM_COMMAND, WM_CTLCOLOREDIT, WM_DESTROY, WM_ERASEBKGND, WM_GETFONT,
    WM_KEYDOWN, WM_KILLFOCUS, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE,
    WM_MOUSEWHEEL, WM_PAINT, WM_RBUTTONUP, WM_SETFOCUS, WM_SIZE, WM_TIMER, WNDCLASSW, WNDPROC,
    WS_CHILD, WS_EX_APPWINDOW, WS_EX_TOPMOST, WS_POPUP, WS_VISIBLE,
};

/// Single source of truth for the search box outer frame and inner native EDIT rect (DIPs).
/// Right-side top buttons occupy 332 DIPs (`12 + 30+6+30+6+30+6+54+6+50+6+96`),
/// leaving a clean 12 DIP gap between the input frame and the "汉字简拼音" button.
fn search_input_layout(dip_w: f32) -> (RectF, RectF) {
    let frame_x = 12.0f32;
    let frame_y = 11.0f32;
    let frame_w = (dip_w - 356.0).max(180.0);
    let frame_h = 36.0f32;
    let edit_x = frame_x + 8.0;
    let edit_y = 16.0f32;
    let edit_w = (frame_w - 16.0).max(164.0);
    let edit_h = 26.0f32;
    (
        RectF::new(frame_x, frame_y, frame_w, frame_h),
        RectF::new(edit_x, edit_y, edit_w, edit_h),
    )
}

static ORIG_SEARCH_EDIT_WNDPROC: AtomicIsize = AtomicIsize::new(0);

unsafe extern "system" fn search_edit_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_MOUSEWHEEL => {
            if let Ok(parent) = GetParent(hwnd) {
                if !parent.0.is_null() {
                    return SendMessageW(parent, msg, wparam, lparam);
                }
            }
        }
        WM_KEYDOWN => {
            let vk = wparam.0 as u32;
            let ctrl = (GetKeyState(0x11) as u16 & 0x8000) != 0;
            let alt = (GetKeyState(0x12) as u16 & 0x8000) != 0;
            if matches!(vk, 0x1B | 0x26 | 0x28 | 0x0D | 0x7A)
                || (ctrl && vk == 0x45)
                || (alt && vk == 0x50)
            {
                if let Ok(parent) = GetParent(hwnd) {
                    if !parent.0.is_null() {
                        return SendMessageW(parent, msg, wparam, lparam);
                    }
                }
            }
        }
        WM_CHAR => {
            let ch = wparam.0 as u32;
            if ch == 0x0D || ch == 0x1B {
                return LRESULT(0);
            }
        }
        WM_PAINT => {
            let orig = ORIG_SEARCH_EDIT_WNDPROC.load(Ordering::Relaxed);
            let res = if orig != 0 {
                let proc: WNDPROC = std::mem::transmute(orig);
                CallWindowProcW(proc, hwnd, msg, wparam, lparam)
            } else {
                DefWindowProcW(hwnd, msg, wparam, lparam)
            };
            if GetWindowTextLengthW(hwnd) == 0 {
                let hdc = GetDC(hwnd);
                if !hdc.0.is_null() {
                    let mut rc = windows::Win32::Foundation::RECT::default();
                    let _ = GetClientRect(hwnd, &mut rc);
                    rc.left += 2;
                    rc.right = (rc.right - 2).max(rc.left);
                    let font_raw = SendMessageW(hwnd, WM_GETFONT, WPARAM(0), LPARAM(0)).0;
                    let old_font = if font_raw != 0 {
                        SelectObject(hdc, HGDIOBJ(font_raw as *mut _))
                    } else {
                        HGDIOBJ::default()
                    };
                    SetBkMode(hdc, TRANSPARENT);
                    // Neutral mid-gray placeholder readable on both light and dark themes
                    SetTextColor(hdc, windows::Win32::Foundation::COLORREF(0x00968E8A));
                    let mut hint = to_wide(tr(
                        "如搜索不到请查看是否被设置里面排除掉，如再有问题请告知。",
                        "If not found, check Exclude Dirs in Settings; feel free to report any issue.",
                    ));
                    // Exclude trailing NUL when passing mutable slice to DrawTextW
                    let slice_len = hint.len().saturating_sub(1);
                    let _ = DrawTextW(
                        hdc,
                        &mut hint[..slice_len],
                        &mut rc,
                        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
                    );
                    if !old_font.0.is_null() {
                        SelectObject(hdc, old_font);
                    }
                    let _ = ReleaseDC(hwnd, hdc);
                }
            }
            return res;
        }
        WM_SETFOCUS | WM_KILLFOCUS => {
            let orig = ORIG_SEARCH_EDIT_WNDPROC.load(Ordering::Relaxed);
            let res = if orig != 0 {
                let proc: WNDPROC = std::mem::transmute(orig);
                CallWindowProcW(proc, hwnd, msg, wparam, lparam)
            } else {
                DefWindowProcW(hwnd, msg, wparam, lparam)
            };
            let _ = InvalidateRect(hwnd, None, false);
            return res;
        }
        _ => {}
    }
    let orig = ORIG_SEARCH_EDIT_WNDPROC.load(Ordering::Relaxed);
    if orig != 0 {
        let proc: WNDPROC = std::mem::transmute(orig);
        CallWindowProcW(proc, hwnd, msg, wparam, lparam)
    } else {
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }
}

const WM_SEARCH_RESULTS: u32 = WM_APP + 210;
const WM_PREVIEW_READY: u32 = WM_APP + 211;
const WM_QL_READY: u32 = WM_APP + 212;
const TIMER_DEBOUNCE: usize = 1;
const TIMER_QL_ZORDER: usize = 2;

static DETECTED_QL_CACHE: Mutex<Option<PathBuf>> = Mutex::new(None);

/// Discovers `QuickLook.exe` from manual setting, running process, standard install paths,
/// or the live FastSearchEngine index.
pub fn resolve_quicklook_exe(manual_dir: &str) -> Option<PathBuf> {
    if let Some(p) = find_installed_quicklook_exe(manual_dir) {
        *DETECTED_QL_CACHE.lock() = Some(p.clone());
        return Some(p);
    }
    if let Some(cached) = DETECTED_QL_CACHE.lock().clone() {
        if cached.is_file() {
            return Some(cached);
        }
    }
    if FastSearchEngine::instance().live_count() > 0 {
        if let Some(found) = FastSearchEngine::instance().find_exact_file_path("quicklook.exe") {
            let pb = PathBuf::from(found);
            if pb.is_file() {
                *DETECTED_QL_CACHE.lock() = Some(pb.clone());
                return Some(pb);
            }
        }
    }
    None
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SearchTab {
    All = 0,
    Files = 1,
    Content = 2,
    Apps = 3,
    Windows = 4,
}

#[derive(Debug, Clone)]
enum DisplayRow {
    File(SearchHit),
    Launch(LaunchItem),
}

impl DisplayRow {
    fn name(&self) -> &str {
        match self {
            DisplayRow::File(f) => &f.name,
            DisplayRow::Launch(l) => &l.name,
        }
    }
    fn full_path(&self) -> &str {
        match self {
            DisplayRow::File(f) => &f.full_path,
            DisplayRow::Launch(l) => &l.target,
        }
    }
    fn badge(&self) -> &'static str {
        match self {
            DisplayRow::File(f) => {
                if f.is_dir {
                    tr("目录", "Dir")
                } else {
                    tr("文件", "File")
                }
            }
            DisplayRow::Launch(l) => match l.kind {
                LaunchItemKind::App => tr("应用", "App"),
                LaunchItemKind::Setting => tr("设置", "Set"),
                LaunchItemKind::Window => tr("窗口", "Win"),
            },
        }
    }
}

pub struct SearchWindow {
    hwnd: HWND,
    state: Box<SearchState>,
}

struct SearchState {
    hwnd: HWND,
    edit_hwnd: HWND,
    font: HFONT,
    edit_brush: HBRUSH,
    surface: Option<HwndSurface>,
    pal: Palette,
    cfg: AppConfig,
    catalog: Arc<AppAndSettingsCatalog>,
    visible: bool,
    shown_at: Instant,
    maximized: bool,
    saved_bounds: (i32, i32, i32, i32),
    last_scale: f32,

    // UI toggles
    tab: SearchTab,
    prioritize_han_pinyin: bool,
    show_panel: bool,
    show_preview: bool,
    grid_mode: bool,
    use_regex: bool,
    result_limit: usize,
    type_filter: SearchTypeFilter,
    time_filter: SearchTimeFilter,
    size_filter: SearchSizeFilter,
    sort_by: SearchSortBy,
    sort_desc: bool,
    preview_width: f32,

    // Results & preview
    query_seq: u64,
    latest_query_seq: Arc<AtomicU64>,
    pending_results: Arc<Mutex<Option<(u64, Vec<DisplayRow>, bool)>>>,
    rows: Vec<DisplayRow>,
    last_search_sig: String,
    preserve_selection_on_results: bool,
    selected_idx: usize,
    scroll_y: f32,
    preview_seq: u64,
    pending_preview: Arc<Mutex<Option<(u64, RichPreview)>>>,
    current_preview: Option<RichPreview>,
    preview_scroll_y: f32,
    preview_zoom: f32,
    pdf_page: u32,
    searching: bool,

    // Interactive layout hit rects
    dragging_window: Option<(i32, i32, i32, i32)>,
    dragging_splitter: bool,
    suppress_auto_hide: bool,
    ql_preview_mode: bool,
    ql_sync_ticks: u8,
    ql_saved_bounds: Option<(i32, i32, i32, i32)>,
    ql_saved_show_preview: Option<bool>,
    click_rects: Vec<(String, RectF)>,
    row_rects: Vec<(usize, RectF)>,
    splitter_rect: RectF,
    preview_rect: RectF,
    list_rect: RectF,
    history: Vec<String>,
    history_rects: Vec<(usize, RectF)>,
    on_save_limit: Option<Arc<dyn Fn(i32) + Send + Sync>>,
}

const MAX_SEARCH_HISTORY: usize = 20;

fn search_history_path() -> PathBuf {
    do_core::app_info::data_dir().join("search_history.json")
}

fn load_search_history() -> Vec<String> {
    let path = search_history_path();
    let Ok(raw) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    serde_json::from_str::<Vec<String>>(&raw)
        .unwrap_or_default()
        .into_iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .take(MAX_SEARCH_HISTORY)
        .collect()
}

fn save_search_history(items: &[String]) {
    let path = search_history_path();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(json) = serde_json::to_string_pretty(items) {
        let _ = std::fs::write(path, json);
    }
}

fn record_search_history(st: &mut SearchState, query: &str) {
    let q = query.trim();
    if q.is_empty() {
        return;
    }
    st.history.retain(|x| !x.eq_ignore_ascii_case(q));
    st.history.insert(0, q.to_string());
    if st.history.len() > MAX_SEARCH_HISTORY {
        st.history.truncate(MAX_SEARCH_HISTORY);
    }
    save_search_history(&st.history);
}

impl SearchWindow {
    pub fn new(cfg: &AppConfig, pal: Palette, on_save_limit: Arc<dyn Fn(i32) + Send + Sync>) -> anyhow::Result<Self> {
        unsafe {
            let hinst = GetModuleHandleW(None).unwrap_or_default();
            let cls = to_wide("DesktopOrganizerSearchWnd");
            let wc = WNDCLASSW {
                style: windows::Win32::UI::WindowsAndMessaging::CS_DBLCLKS,
                lpfnWndProc: Some(search_wnd_proc),
                hInstance: hinst.into(),
                hCursor: windows::Win32::UI::WindowsAndMessaging::LoadCursorW(
                    None,
                    windows::Win32::UI::WindowsAndMessaging::IDC_ARROW,
                )
                .unwrap_or_default(),
                lpszClassName: PCWSTR(cls.as_ptr()),
                ..Default::default()
            };
            let _ = RegisterClassW(&wc);

            let (sw, sh) = screen_size();
            let eff_scale = (do_core::native::dpi_scale() as f32) * crate::d2d::global_font_scale();
            let w = ((1160.0 * eff_scale).round() as i32).min(sw - 40);
            let h = ((680.0 * eff_scale).round() as i32).min(sh - 80);
            let x = (sw - w) / 2;
            let y = ((sh - h) / 3).max(24);

            let catalog = Arc::new(AppAndSettingsCatalog::build(
                &cfg.search.portable_app_dirs,
                &cfg.search.app_aliases,
            ));

            let font = dialogs::create_ui_font((16.0 * eff_scale).round() as i32, false);
            let edit_brush = CreateSolidBrush(windows::Win32::Foundation::COLORREF(pal.panel_sub.to_colorref()));

            let mut state = Box::new(SearchState {
                hwnd: HWND::default(),
                edit_hwnd: HWND::default(),
                font,
                edit_brush,
                surface: None,
                pal,
                cfg: cfg.clone(),
                catalog,
                visible: false,
                shown_at: Instant::now(),
                maximized: false,
                saved_bounds: (x, y, w, h),
                last_scale: eff_scale,
                tab: SearchTab::All,
                prioritize_han_pinyin: cfg.search.pinyin,
                show_panel: true,
                show_preview: true,
                grid_mode: false,
                use_regex: false,
                result_limit: cfg.search.result_limit.max(0) as usize,
                type_filter: SearchTypeFilter::All,
                time_filter: SearchTimeFilter::All,
                size_filter: SearchSizeFilter::All,
                sort_by: SearchSortBy::Modified,
                sort_desc: true,
                preview_width: 420.0,
                query_seq: 0,
                latest_query_seq: Arc::new(AtomicU64::new(0)),
                pending_results: Arc::new(Mutex::new(None)),
                rows: Vec::new(),
                last_search_sig: String::new(),
                preserve_selection_on_results: false,
                selected_idx: 0,
                scroll_y: 0.0,
                preview_seq: 0,
                pending_preview: Arc::new(Mutex::new(None)),
                current_preview: None,
                preview_scroll_y: 0.0,
                preview_zoom: 1.0,
                pdf_page: 0,
                searching: false,
                dragging_window: None,
                dragging_splitter: false,
                suppress_auto_hide: false,
                ql_preview_mode: false,
                ql_sync_ticks: 0,
                ql_saved_bounds: None,
                ql_saved_show_preview: None,
                click_rects: Vec::new(),
                row_rects: Vec::new(),
                splitter_rect: RectF::new(0.0, 0.0, 0.0, 0.0),
                preview_rect: RectF::new(0.0, 0.0, 0.0, 0.0),
                list_rect: RectF::new(0.0, 0.0, 0.0, 0.0),
                history: load_search_history(),
                history_rects: Vec::new(),
                on_save_limit: Some(on_save_limit),
            });

            let hwnd = CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_APPWINDOW,
                PCWSTR(cls.as_ptr()),
                PCWSTR(to_wide(tr("桌面助手 - 文件搜索", "Desktop Assistant - Search")).as_ptr()),
                WS_POPUP,
                x,
                y,
                w,
                h,
                HWND::default(),
                HMENU::default(),
                hinst,
                None,
            )?;
            crate::menu::apply_window_app_icon(hwnd);

            state.hwnd = hwnd;
            let live_sc = crate::d2d::effective_scale(hwnd);
            state.last_scale = live_sc;
            state.surface = HwndSurface::new(hwnd, w as u32, h as u32).ok();

            let dip_w = (w as f32) / live_sc;
            let (_, edit_rc) = search_input_layout(dip_w);
            let edit_x = (edit_rc.x * live_sc).round() as i32;
            let edit_y = (edit_rc.y * live_sc).round() as i32;
            let edit_w = (edit_rc.w * live_sc).round() as i32;
            let edit_h = (edit_rc.h * live_sc).round() as i32;
            let edit_cls = to_wide("EDIT");
            let edit_hwnd = CreateWindowExW(
                Default::default(),
                PCWSTR(edit_cls.as_ptr()),
                PCWSTR::null(),
                WS_CHILD
                    | WS_VISIBLE
                    | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(ES_AUTOHSCROLL as u32),
                edit_x,
                edit_y,
                edit_w,
                edit_h,
                hwnd,
                HMENU(501 as *mut _),
                hinst,
                None,
            )?;
            dialogs::set_font(edit_hwnd, font);
            let prev_proc = SetWindowLongPtrW(edit_hwnd, GWLP_WNDPROC, search_edit_wnd_proc as *const () as isize);
            let _ = ORIG_SEARCH_EDIT_WNDPROC.compare_exchange(
                0,
                prev_proc,
                Ordering::Relaxed,
                Ordering::Relaxed,
            );
            state.edit_hwnd = edit_hwnd;

            let ptr = &mut *state as *mut SearchState;
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, ptr as isize);

            Ok(Self { hwnd, state })
        }
    }

    pub fn update_theme_and_cfg(&mut self, cfg: &AppConfig, pal: Palette) {
        let cat_changed = self.state.cfg.search.portable_app_dirs != cfg.search.portable_app_dirs
            || self.state.cfg.search.app_aliases != cfg.search.app_aliases;
        self.state.cfg = cfg.clone();
        self.state.pal = pal;
        if cat_changed {
            self.state.catalog = Arc::new(AppAndSettingsCatalog::build(
                &cfg.search.portable_app_dirs,
                &cfg.search.app_aliases,
            ));
        }
        sync_search_dpi_and_edit(&mut self.state, false);
        unsafe {
            let _ = DeleteObject(self.state.edit_brush);
            self.state.edit_brush =
                CreateSolidBrush(windows::Win32::Foundation::COLORREF(pal.panel_sub.to_colorref()));
        }
        if self.state.visible {
            unsafe {
                let _ = InvalidateRect(self.hwnd, None, false);
            }
        }
    }

    pub fn is_visible(&self) -> bool {
        self.state.visible
    }

    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    pub fn toggle(&mut self) {
        if self.state.visible {
            self.hide();
        } else {
            self.show();
        }
    }

    pub fn show(&mut self) {
        self.state.visible = true;
        self.state.shown_at = Instant::now();
        exit_ql_preview_mode(&mut self.state, true);
        sync_search_dpi_and_edit(&mut self.state, true);
        unsafe {
            let _ = SetWindowPos(
                self.hwnd,
                HWND_TOPMOST,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
            let _ = ShowWindow(self.hwnd, SW_SHOW);
            try_force_foreground(self.hwnd);
            let _ = SetFocus(self.state.edit_hwnd);
        }
        trigger_search(&mut self.state);
        unsafe {
            let _ = InvalidateRect(self.hwnd, None, false);
        }
    }

    pub fn hide(&mut self) {
        self.state.visible = false;
        self.state.current_preview = None;
        exit_ql_preview_mode(&mut self.state, true);
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
        do_search::mem_trim::trim_working_set();
    }
}

impl Drop for SearchWindow {
    fn drop(&mut self) {
        unsafe {
            SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0);
            let _ = DestroyWindow(self.hwnd);
            let _ = DeleteObject(self.state.font);
            let _ = DeleteObject(self.state.edit_brush);
        }
    }
}

unsafe extern "system" fn search_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut SearchState;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let st = &mut *ptr;

    match msg {
        WM_ERASEBKGND => return LRESULT(1),
        WM_CTLCOLOREDIT => {
            let hdc = HDC(wparam.0 as *mut _);
            SetTextColor(hdc, windows::Win32::Foundation::COLORREF(st.pal.text.to_colorref()));
            SetBkColor(hdc, windows::Win32::Foundation::COLORREF(st.pal.panel_sub.to_colorref()));
            return LRESULT(st.edit_brush.0 as isize);
        }
        0x02E0 /* WM_DPICHANGED */ => {
            sync_search_dpi_and_edit(st, true);
            let _ = InvalidateRect(hwnd, None, false);
            return LRESULT(0);
        }
        WM_SIZE => {
            let w = (lparam.0 & 0xFFFF) as i32;
            let h = ((lparam.0 >> 16) & 0xFFFF) as i32;
            if let Some(ref mut surf) = st.surface {
                surf.resize(w.max(1) as u32, h.max(1) as u32);
            }
            sync_search_dpi_and_edit(st, false);
            let _ = InvalidateRect(hwnd, None, false);
            return LRESULT(0);
        }
        WM_ACTIVATE => {
            let active = (wparam.0 & 0xFFFF) != 0;
            let other = HWND(lparam.0 as *mut _);
            let mut other_pid = 0u32;
            if !other.0.is_null() {
                GetWindowThreadProcessId(other, Some(&mut other_pid));
            }
            let is_ql_or_wps = is_hwnd_process(other, "quicklook")
                || (st.ql_preview_mode
                    && (other.0.is_null()
                        || is_hwnd_process(other, "wps")
                        || is_hwnd_process(other, "et")
                        || is_hwnd_process(other, "wpp")));
            let keep_active = other_pid == std::process::id() || is_ql_or_wps;
            if !active
                && !keep_active
                && st.visible
                && !st.suppress_auto_hide
                && st.cfg.search.close_on_outside_click
                && !st.cfg.search.window_locked
                && st.shown_at.elapsed() >= Duration::from_millis(350)
            {
                st.visible = false;
                st.current_preview = None;
                exit_ql_preview_mode(st, true);
                let _ = ShowWindow(hwnd, SW_HIDE);
            }
            return LRESULT(0);
        }
        WM_COMMAND => {
            let id = (wparam.0 & 0xFFFF) as u16;
            let code = ((wparam.0 >> 16) & 0xFFFF) as u32;
            if id == 501 && code == EN_CHANGE {
                let delay = if st.tab == SearchTab::Content { 260 } else { 140 };
                let _ = SetTimer(hwnd, TIMER_DEBOUNCE, delay, None);
                return LRESULT(0);
            }
        }
        WM_TIMER => {
            if wparam.0 == TIMER_DEBOUNCE {
                let _ = KillTimer(hwnd, TIMER_DEBOUNCE);
                trigger_search(st);
                let _ = InvalidateRect(hwnd, None, false);
                return LRESULT(0);
            }
            if wparam.0 == TIMER_QL_ZORDER {
                st.ql_sync_ticks = st.ql_sync_ticks.saturating_add(1);
                let _ = raise_external_preview_above(hwnd);
                if st.ql_sync_ticks >= 6 || !st.visible {
                    let _ = KillTimer(hwnd, TIMER_QL_ZORDER);
                }
                return LRESULT(0);
            }
        }
        WM_SEARCH_RESULTS => {
            let taken = st.pending_results.lock().take();
            if let Some((seq, rows, still_searching)) = taken {
                if seq == st.query_seq {
                    let prev_sel = st.selected_idx;
                    let had_rows = !st.rows.is_empty();
                    st.rows = rows;
                    if (st.preserve_selection_on_results || (had_rows && still_searching))
                        && prev_sel < st.rows.len()
                    {
                        st.selected_idx = prev_sel;
                    } else {
                        st.selected_idx = 0;
                        st.scroll_y = 0.0;
                    }
                    if !still_searching {
                        st.preserve_selection_on_results = false;
                    }
                    st.searching = still_searching;
                    request_preview_for_selected(st);
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
            return LRESULT(0);
        }
        WM_PREVIEW_READY => {
            if let Some((seq, prev)) = st.pending_preview.lock().take() {
                if seq == st.preview_seq {
                    st.current_preview = Some(prev);
                    st.preview_scroll_y = 0.0;
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
            return LRESULT(0);
        }
        WM_QL_READY => {
            if st.visible {
                enter_ql_preview_layout(st);
            }
            return LRESULT(0);
        }
        WM_KEYDOWN => {
            let vk = wparam.0 as u32;
            let ctrl = (GetKeyState(0x11) as u16 & 0x8000) != 0;
            let alt = (GetKeyState(0x12) as u16 & 0x8000) != 0;
            match vk {
                0x1B => {
                    st.visible = false;
                    exit_ql_preview_mode(st, true);
                    let _ = ShowWindow(hwnd, SW_HIDE);
                    return LRESULT(0);
                }
                0x7A => {
                    // F11 maximize/restore
                    toggle_maximize(st);
                    return LRESULT(0);
                }
                0x45 if ctrl => {
                    st.show_panel = !st.show_panel;
                    let _ = InvalidateRect(hwnd, None, false);
                    return LRESULT(0);
                }
                0x50 if alt => {
                    st.show_preview = !st.show_preview;
                    request_preview_for_selected(st);
                    let _ = InvalidateRect(hwnd, None, false);
                    return LRESULT(0);
                }
                0x26 => {
                    // Up
                    if st.selected_idx > 0 {
                        st.selected_idx -= 1;
                        ensure_selected_visible(st);
                        request_preview_for_selected(st);
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                    return LRESULT(0);
                }
                0x28 => {
                    // Down
                    if st.selected_idx + 1 < st.rows.len() {
                        st.selected_idx += 1;
                        ensure_selected_visible(st);
                        request_preview_for_selected(st);
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                    return LRESULT(0);
                }
                0x0D => {
                    // Enter / Ctrl+Enter
                    let cur_q = dialogs::get_edit_text(st.edit_hwnd);
                    record_search_history(st, &cur_q);
                    if ctrl {
                        reveal_selected(st);
                    } else {
                        open_selected(st);
                    }
                    return LRESULT(0);
                }
                0x46 | 0x4C if ctrl => {
                    let _ = SetFocus(st.edit_hwnd);
                    return LRESULT(0);
                }
                0x20 => {
                    // Spacebar on selected row: use QuickLook (auto-launching if enabled and found), else built-in preview
                    if let Some(row) = st.rows.get(st.selected_idx).cloned() {
                        let ql_target = match &row {
                            DisplayRow::File(f) => Some(f.full_path.clone()),
                            DisplayRow::Launch(l) if !l.target.is_empty() && l.kind != LaunchItemKind::Window => {
                                Some(l.target.clone())
                            }
                            _ => None,
                        };
                        let used_ql = if st.cfg.search.use_quicklook {
                            if let Some(target) = ql_target.as_deref() {
                                if is_quicklook_running() && preview_with_quicklook(target) {
                                    enter_ql_preview_layout(st);
                                    true
                                } else if let Some(ql_exe) =
                                    resolve_quicklook_exe(&st.cfg.search.quicklook_dir)
                                {
                                    enter_ql_preview_layout(st);
                                    start_quicklook_and_preview_async(
                                        ql_exe,
                                        target.to_string(),
                                        hwnd,
                                        WM_QL_READY,
                                    )
                                } else {
                                    false
                                }
                            } else {
                                false
                            }
                        } else {
                            false
                        };
                        if !used_ql {
                            if !st.show_preview {
                                st.show_preview = true;
                            }
                            request_preview_for_selected(st);
                            let _ = InvalidateRect(hwnd, None, false);
                        }
                        return LRESULT(0);
                    }
                }
                0x43 if ctrl => {
                    if let Some(row) = st.rows.get(st.selected_idx) {
                        let _ = copy_text_to_clipboard(row.full_path());
                    }
                    return LRESULT(0);
                }
                _ => {}
            }
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam.0 >> 16) as i16) as f32 / 120.0;
            let pt = do_core::native::cursor_pos();
            let mut lpt = POINT { x: pt.x, y: pt.y };
            let _ = ScreenToClient(hwnd, &mut lpt);
            let sc = crate::d2d::effective_scale(hwnd);
            let px = (lpt.x as f32) / sc;
            let py = (lpt.y as f32) / sc;

            if st.show_preview && st.preview_rect.contains(px, py) {
                if matches!(st.current_preview, Some(RichPreview::Image { .. })) {
                    let factor = if delta > 0.0 { 1.15 } else { 1.0 / 1.15 };
                    st.preview_zoom = (st.preview_zoom * factor).clamp(0.25, 5.0);
                } else {
                    st.preview_scroll_y = (st.preview_scroll_y - delta * 64.0).max(0.0);
                }
            } else {
                let row_h = if st.grid_mode { 136.0 } else { 48.0 };
                let max_s = ((st.rows.len() as f32) * row_h - st.list_rect.h).max(0.0);
                st.scroll_y = (st.scroll_y - delta * row_h * 2.0).clamp(0.0, max_s);
            }
            let _ = InvalidateRect(hwnd, None, false);
            return LRESULT(0);
        }
        WM_LBUTTONDOWN => {
            let sc = crate::d2d::effective_scale(hwnd);
            let x = ((lparam.0 & 0xFFFF) as i16 as f32) / sc;
            let y = (((lparam.0 >> 16) & 0xFFFF) as i16 as f32) / sc;

            // Splitter drag
            if st.show_preview && st.splitter_rect.contains(x, y) {
                st.dragging_splitter = true;
                SetCapture(hwnd);
                return LRESULT(0);
            }

            // Interactive buttons/chips/headers
            for (cmd, rc) in st.click_rects.clone() {
                if rc.contains(x, y) {
                    handle_click(st, &cmd);
                    let _ = InvalidateRect(hwnd, None, false);
                    return LRESULT(0);
                }
            }

            // Row click (shift focus to list view so Spacebar won't type into search edit and reset scroll)
            for (idx, rc) in st.row_rects.clone() {
                if rc.contains(x, y) {
                    let _ = SetFocus(hwnd);
                    st.selected_idx = idx;
                    st.pdf_page = 0;
                    st.preview_zoom = 1.0;
                    request_preview_for_selected(st);
                    let _ = InvalidateRect(hwnd, None, false);
                    return LRESULT(0);
                }
            }

            // Drag window from top area
            if y < 56.0 && !st.maximized {
                let mut wrc = windows::Win32::Foundation::RECT::default();
                let _ = windows::Win32::UI::WindowsAndMessaging::GetWindowRect(hwnd, &mut wrc);
                let pt = do_core::native::cursor_pos();
                st.dragging_window = Some((pt.x, pt.y, wrc.left, wrc.top));
                SetCapture(hwnd);
            }
            return LRESULT(0);
        }
        WM_LBUTTONDBLCLK => {
            let sc = crate::d2d::effective_scale(hwnd);
            let x = ((lparam.0 & 0xFFFF) as i16 as f32) / sc;
            let y = (((lparam.0 >> 16) & 0xFFFF) as i16 as f32) / sc;
            if st.show_preview && st.preview_rect.contains(x, y) {
                st.preview_zoom = 1.0;
                let _ = InvalidateRect(hwnd, None, false);
                return LRESULT(0);
            }
            for (idx, rc) in st.row_rects.clone() {
                if rc.contains(x, y) {
                    st.selected_idx = idx;
                    open_selected(st);
                    return LRESULT(0);
                }
            }
            return LRESULT(0);
        }
        WM_MOUSEMOVE => {
            if st.dragging_splitter {
                let sc = crate::d2d::effective_scale(hwnd);
                let x = ((lparam.0 & 0xFFFF) as i16 as f32) / sc;
                let mut crc = windows::Win32::Foundation::RECT::default();
                let _ = GetClientRect(hwnd, &mut crc);
                let w = (crc.right as f32) / sc;
                st.preview_width = (w - x - 14.0).clamp(240.0, (w - 300.0).max(240.0));
                let _ = InvalidateRect(hwnd, None, false);
                return LRESULT(0);
            }
            if let Some((sx, sy, wl, wt)) = st.dragging_window {
                let pt = do_core::native::cursor_pos();
                let _ = SetWindowPos(
                    hwnd,
                    HWND::default(),
                    wl + (pt.x - sx),
                    wt + (pt.y - sy),
                    0,
                    0,
                    SWP_NOZORDER | SWP_NOSIZE | SWP_NOACTIVATE,
                );
                return LRESULT(0);
            }
        }
        WM_LBUTTONUP => {
            if st.dragging_splitter || st.dragging_window.is_some() {
                st.dragging_splitter = false;
                st.dragging_window = None;
                let _ = ReleaseCapture();
            }
            return LRESULT(0);
        }
        WM_RBUTTONUP => {
            let sc = crate::d2d::effective_scale(hwnd);
            let x = ((lparam.0 & 0xFFFF) as i16 as f32) / sc;
            let y = (((lparam.0 >> 16) & 0xFFFF) as i16 as f32) / sc;
            // Right-click on a search history chip to remove or clear
            for (hidx, rc) in st.history_rects.clone() {
                if rc.contains(x, y) {
                    let pt = do_core::native::cursor_pos();
                    let entries = vec![
                        MenuEntry::item(1, tr("删除此条历史", "Remove from History")),
                        MenuEntry::item(2, tr("清空全部历史", "Clear All History")),
                    ];
                    st.suppress_auto_hide = true;
                    let picked = show_popup_menu(hwnd, pt.x, pt.y, &entries);
                    if picked == Some(1) && hidx < st.history.len() {
                        st.history.remove(hidx);
                        save_search_history(&st.history);
                    } else if picked == Some(2) {
                        st.history.clear();
                        save_search_history(&st.history);
                    }
                    st.shown_at = Instant::now();
                    st.suppress_auto_hide = false;
                    let _ = InvalidateRect(hwnd, None, false);
                    return LRESULT(0);
                }
            }
            for (idx, rc) in st.row_rects.clone() {
                if rc.contains(x, y) {
                    st.selected_idx = idx;
                    st.pdf_page = 0;
                    st.preview_zoom = 1.0;
                    request_preview_for_selected(st);
                    let _ = InvalidateRect(hwnd, None, false);
                    let pt = do_core::native::cursor_pos();
                    let entries = vec![
                        MenuEntry::item(1, tr("打开 (Enter)", "Open (Enter)")),
                        MenuEntry::item(2, tr("打开所在位置 (Ctrl+Enter)", "Open Folder (Ctrl+Enter)")),
                        MenuEntry::item(3, tr("复制完整路径", "Copy Full Path")),
                        MenuEntry::item(4, tr("复制文件名", "Copy Filename")),
                        MenuEntry::sep(),
                        MenuEntry::item(5, tr("属性", "Properties")),
                    ];
                    st.suppress_auto_hide = true;
                    let picked = show_popup_menu(hwnd, pt.x, pt.y, &entries);
                    let mut opened_props = false;
                    if let Some(cmd) = picked {
                        match cmd {
                            1 => open_selected(st),
                            2 => reveal_selected(st),
                            3 => {
                                if let Some(row) = st.rows.get(st.selected_idx) {
                                    let _ = copy_text_to_clipboard(row.full_path());
                                }
                            }
                            4 => {
                                if let Some(row) = st.rows.get(st.selected_idx) {
                                    let name = match row {
                                        DisplayRow::Launch(l) => l.name.clone(),
                                        DisplayRow::File(f) => f.name.clone(),
                                    };
                                    let _ = copy_text_to_clipboard(&name);
                                }
                            }
                            5 => {
                                let target_path = match st.rows.get(st.selected_idx) {
                                    Some(DisplayRow::File(f)) => Some(f.full_path.clone()),
                                    Some(DisplayRow::Launch(l))
                                        if !l.target.is_empty()
                                            && l.kind != LaunchItemKind::Window =>
                                    {
                                        Some(l.target.clone())
                                    }
                                    _ => None,
                                };
                                if let Some(p) = target_path {
                                    opened_props = do_core::native::open_properties_owned(hwnd, &p);
                                }
                            }
                            _ => {}
                        }
                    }
                    st.shown_at = Instant::now();
                    st.suppress_auto_hide = false;
                    if !opened_props && st.visible {
                        try_force_foreground(hwnd);
                    }
                    return LRESULT(0);
                }
            }
            return LRESULT(0);
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let _ = BeginPaint(hwnd, &mut ps);
            paint_search(st);
            let _ = EndPaint(hwnd, &ps);
            return LRESULT(0);
        }
        WM_CLOSE => {
            st.visible = false;
            exit_ql_preview_mode(st, true);
            let _ = ShowWindow(hwnd, SW_HIDE);
            return LRESULT(0);
        }
        WM_DESTROY => return LRESULT(0),
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

fn enter_ql_preview_layout(st: &mut SearchState) {
    let hwnd = st.hwnd;
    st.shown_at = Instant::now();
    unsafe {
        if !st.ql_preview_mode {
            if !st.maximized {
                let mut r = windows::Win32::Foundation::RECT::default();
                if windows::Win32::UI::WindowsAndMessaging::GetWindowRect(hwnd, &mut r).is_ok() {
                    st.ql_saved_bounds = Some((r.left, r.top, r.right - r.left, r.bottom - r.top));
                }
            }
            st.ql_saved_show_preview = Some(st.show_preview);
            st.show_preview = false;
            st.current_preview = None;
            st.ql_preview_mode = true;
            let _ = InvalidateRect(hwnd, None, false);
        }
        st.ql_sync_ticks = 0;
        let _ = raise_external_preview_above(hwnd);
        let _ = SetTimer(hwnd, TIMER_QL_ZORDER, 160, None);
    }
}

fn exit_ql_preview_mode(st: &mut SearchState, restore_layout: bool) {
    st.ql_preview_mode = false;
    st.ql_sync_ticks = 0;
    unsafe {
        let _ = KillTimer(st.hwnd, TIMER_QL_ZORDER);
    }
    if restore_layout {
        if let Some(sp) = st.ql_saved_show_preview.take() {
            st.show_preview = sp;
        }
        if let Some((x, y, w, h)) = st.ql_saved_bounds.take() {
            if !st.maximized {
                unsafe {
                    let _ = MoveWindow(st.hwnd, x, y, w, h, true);
                }
            }
        }
    }
}

fn toggle_maximize(st: &mut SearchState) {
    unsafe {
        if st.maximized {
            let (x, y, w, h) = st.saved_bounds;
            let _ = MoveWindow(st.hwnd, x, y, w, h, true);
            st.maximized = false;
            st.preview_width = 420.0;
        } else {
            let mut rc = windows::Win32::Foundation::RECT::default();
            let _ = windows::Win32::UI::WindowsAndMessaging::GetWindowRect(st.hwnd, &mut rc);
            st.saved_bounds = (rc.left, rc.top, rc.right - rc.left, rc.bottom - rc.top);
            let wa = work_area();
            let _ = MoveWindow(
                st.hwnd,
                wa.left,
                wa.top,
                wa.right - wa.left,
                wa.bottom - wa.top,
                true,
            );
            st.maximized = true;
            st.preview_width = ((wa.right - wa.left) as f32 * 0.42).clamp(420.0, 760.0);
        }
    }
}

fn handle_click(st: &mut SearchState, cmd: &str) {
    match cmd {
        "close" => {
            st.visible = false;
            unsafe {
                let _ = ShowWindow(st.hwnd, SW_HIDE);
            }
        }
        "max" => toggle_maximize(st),
        "han_py" => {
            st.prioritize_han_pinyin = !st.prioritize_han_pinyin;
            trigger_search(st);
        }
        "panel" => st.show_panel = !st.show_panel,
        "preview" => {
            st.show_preview = !st.show_preview;
            request_preview_for_selected(st);
        }
        "win_lock" => {
            st.cfg.search.window_locked = !st.cfg.search.window_locked;
        }
        "grid" => st.grid_mode = !st.grid_mode,
        "regex" => {
            st.use_regex = !st.use_regex;
            trigger_search(st);
        }
        "tab_0" => { st.tab = SearchTab::All; trigger_search(st); }
        "tab_1" => { st.tab = SearchTab::Files; trigger_search(st); }
        "tab_2" => { st.tab = SearchTab::Content; trigger_search(st); }
        "tab_3" => { st.tab = SearchTab::Apps; trigger_search(st); }
        "tab_4" => { st.tab = SearchTab::Windows; trigger_search(st); }
        "open_cleaner" => {
            crate::cleaner_window::open_or_focus(st.pal);
        }
        "limit_cycle" => {
            let choices = [100usize, 200, 500, 1000, 5000, 0];
            let pos = choices.iter().position(|&c| c == st.result_limit).unwrap_or(2);
            st.result_limit = choices[(pos + 1) % choices.len()];
            if let Some(ref cb) = st.on_save_limit {
                cb(st.result_limit as i32);
            }
            trigger_search(st);
        }
        "sort_name" => {
            if st.sort_by == SearchSortBy::Name {
                st.sort_desc = !st.sort_desc;
            } else {
                st.sort_by = SearchSortBy::Name;
                st.sort_desc = false;
            }
            trigger_search(st);
        }
        "sort_size" => {
            if st.sort_by == SearchSortBy::Size {
                st.sort_desc = !st.sort_desc;
            } else {
                st.sort_by = SearchSortBy::Size;
                st.sort_desc = true;
            }
            trigger_search(st);
        }
        "sort_mod" => {
            if st.sort_by == SearchSortBy::Modified {
                st.sort_desc = !st.sort_desc;
            } else {
                st.sort_by = SearchSortBy::Modified;
                st.sort_desc = true;
            }
            trigger_search(st);
        }
        "type_cycle" => {
            st.type_filter = match st.type_filter {
                SearchTypeFilter::All => SearchTypeFilter::FileOnly,
                SearchTypeFilter::FileOnly => SearchTypeFilter::FolderOnly,
                SearchTypeFilter::FolderOnly => SearchTypeFilter::Document,
                SearchTypeFilter::Document => SearchTypeFilter::Image,
                SearchTypeFilter::Image => SearchTypeFilter::Archive,
                SearchTypeFilter::Archive => SearchTypeFilter::Media,
                SearchTypeFilter::Media => SearchTypeFilter::Code,
                SearchTypeFilter::Code | SearchTypeFilter::RichDoc | SearchTypeFilter::PlainDoc | SearchTypeFilter::SearchableContent | SearchTypeFilter::SourceCode => SearchTypeFilter::All,
            };
            trigger_search(st);
        }
        "time_cycle" => {
            st.time_filter = match st.time_filter {
                SearchTimeFilter::All => SearchTimeFilter::Today,
                SearchTimeFilter::Today => SearchTimeFilter::Last7Days,
                SearchTimeFilter::Last7Days => SearchTimeFilter::Last30Days,
                SearchTimeFilter::Last30Days => SearchTimeFilter::All,
            };
            trigger_search(st);
        }
        "size_cycle" => {
            st.size_filter = match st.size_filter {
                SearchSizeFilter::All => SearchSizeFilter::Over1Mb,
                SearchSizeFilter::Over1Mb => SearchSizeFilter::Over10Mb,
                SearchSizeFilter::Over10Mb => SearchSizeFilter::Over100Mb,
                SearchSizeFilter::Over100Mb => SearchSizeFilter::All,
            };
            trigger_search(st);
        }
        "open_selected" => open_selected(st),
        "pdf_prev" => {
            if st.pdf_page > 0 {
                st.pdf_page -= 1;
                request_preview_for_selected(st);
            }
        }
        "pdf_next" => {
            st.pdf_page += 1;
            request_preview_for_selected(st);
        }
        "hist_clear" => {
            st.history.clear();
            save_search_history(&st.history);
        }
        other if other.starts_with("hist_") => {
            if let Ok(idx) = other[5..].parse::<usize>() {
                if let Some(q) = st.history.get(idx).cloned() {
                    dialogs::set_edit_text(st.edit_hwnd, &q);
                    record_search_history(st, &q);
                    trigger_search(st);
                    unsafe {
                        let _ = SetFocus(st.edit_hwnd);
                    }
                }
            }
        }
        other if other.starts_with("qf_") => {
            if let Ok(idx) = other[3..].parse::<usize>() {
                if let Some(raw) = st.cfg.search.quick_filters.get(idx).cloned() {
                    let parts: Vec<&str> = raw.split('|').collect();
                    if parts.len() >= 5 {
                        dialogs::set_edit_text(st.edit_hwnd, parts[1]);
                        st.type_filter = match parts[2].parse::<u8>().unwrap_or(0) {
                            1 => SearchTypeFilter::FileOnly,
                            2 => SearchTypeFilter::FolderOnly,
                            3 => SearchTypeFilter::Document,
                            4 => SearchTypeFilter::Image,
                            5 => SearchTypeFilter::Archive,
                            6 => SearchTypeFilter::Media,
                            7 => SearchTypeFilter::Code,
                            _ => SearchTypeFilter::All,
                        };
                        st.time_filter = match parts[3].parse::<u8>().unwrap_or(0) {
                            1 => SearchTimeFilter::Today,
                            2 => SearchTimeFilter::Last7Days,
                            3 => SearchTimeFilter::Last30Days,
                            _ => SearchTimeFilter::All,
                        };
                        st.size_filter = match parts[4].parse::<u8>().unwrap_or(0) {
                            1 => SearchSizeFilter::Over1Mb,
                            2 => SearchSizeFilter::Over10Mb,
                            3 => SearchSizeFilter::Over100Mb,
                            _ => SearchSizeFilter::All,
                        };
                        trigger_search(st);
                    }
                }
            }
        }
        _ => {}
    }
}

fn middle_ellipsis(s: &str, max_chars: usize) -> String {
    let count = s.chars().count();
    if count <= max_chars || max_chars < 10 {
        return s.to_string();
    }
    let keep_head = (max_chars - 1) * 2 / 5;
    let keep_tail = max_chars - 1 - keep_head;
    let head: String = s.chars().take(keep_head).collect();
    let tail: String = s.chars().skip(count - keep_tail).collect();
    format!("{}…{}", head, tail)
}

fn ensure_selected_visible(st: &mut SearchState) {
    let row_h = if st.grid_mode { 136.0 } else { 48.0 };
    let y = (st.selected_idx as f32) * row_h;
    if y < st.scroll_y {
        st.scroll_y = y;
    } else if y + row_h > st.scroll_y + st.list_rect.h {
        st.scroll_y = (y + row_h - st.list_rect.h).max(0.0);
    }
}

fn open_selected(st: &mut SearchState) {
    let cur_q = dialogs::get_edit_text(st.edit_hwnd);
    record_search_history(st, &cur_q);
    let Some(row) = st.rows.get(st.selected_idx).cloned() else {
        return;
    };
    match row {
        DisplayRow::File(f) => {
            let _ = shell_open(&f.full_path, "open", "");
        }
        DisplayRow::Launch(l) => {
            let _ = catalog::launch_item(&l);
        }
    }
    st.visible = false;
    exit_ql_preview_mode(st, true);
    unsafe {
        let _ = ShowWindow(st.hwnd, SW_HIDE);
    }
}

fn reveal_selected(st: &mut SearchState) {
    let cur_q = dialogs::get_edit_text(st.edit_hwnd);
    record_search_history(st, &cur_q);
    if let Some(DisplayRow::File(f)) = st.rows.get(st.selected_idx) {
        let _ = open_in_explorer_select(&f.full_path);
    }
}

fn trigger_search(st: &mut SearchState) {
    st.query_seq += 1;
    let seq = st.query_seq;
    st.latest_query_seq.store(seq, Ordering::Relaxed);
    let latest_seq = st.latest_query_seq.clone();
    let query = dialogs::get_edit_text(st.edit_hwnd);
    let tab = st.tab;
    let sig = format!(
        "{}|{:?}|{:?}|{:?}|{:?}|{:?}|{}|{}|{}",
        query.trim(),
        tab as u8,
        st.type_filter as u8,
        st.time_filter as u8,
        st.size_filter as u8,
        st.sort_by as u8,
        st.sort_desc,
        st.use_regex,
        st.prioritize_han_pinyin
    );
    st.preserve_selection_on_results = sig == st.last_search_sig;
    st.last_search_sig = sig;
    let opts = SearchQueryOptions {
        query: query.clone(),
        type_filter: st.type_filter,
        time_filter: st.time_filter,
        size_filter: st.size_filter,
        sort_by: if !query.trim().is_empty() && st.sort_by == SearchSortBy::Modified {
            SearchSortBy::Relevance
        } else {
            st.sort_by
        },
        descending: st.sort_desc,
        prioritize_chinese_pinyin: st.prioritize_han_pinyin,
        enable_pinyin: st.cfg.search.pinyin,
        limit: st.result_limit,
    };
    let use_regex = st.use_regex;
    let cat = st.catalog.clone();
    let pending = st.pending_results.clone();
    let hwnd_raw = st.hwnd.0 as isize;
    st.searching = true;

    thread::spawn(move || {
        let terms: Vec<CompiledTerm> = query
            .split_whitespace()
            .map(CompiledTerm::compile)
            .collect();
        let mut out: Vec<DisplayRow> = Vec::new();
        match tab {
            SearchTab::All => {
                if !terms.is_empty() {
                    for w in catalog::enum_open_windows(&terms, opts.enable_pinyin).into_iter().take(6) {
                        out.push(DisplayRow::Launch(w));
                    }
                    for a in cat.search(&terms, opts.enable_pinyin, 10) {
                        out.push(DisplayRow::Launch(a));
                    }
                }
                for f in FastSearchEngine::instance().search_files(&opts) {
                    out.push(DisplayRow::File(f));
                }
            }
            SearchTab::Files => {
                for f in FastSearchEngine::instance().search_files(&opts) {
                    out.push(DisplayRow::File(f));
                }
            }
            SearchTab::Content => {
                let pending_p = pending.clone();
                for f in FastSearchEngine::instance().search_content_progressive(
                    &query,
                    use_regex,
                    200,
                    Some(&latest_seq),
                    seq,
                    6_000,
                    |partial| {
                        let partial_rows: Vec<DisplayRow> =
                            partial.into_iter().map(DisplayRow::File).collect();
                        *pending_p.lock() = Some((seq, partial_rows, true));
                        unsafe {
                            let _ = PostMessageW(
                                HWND(hwnd_raw as *mut _),
                                WM_SEARCH_RESULTS,
                                WPARAM(0),
                                LPARAM(0),
                            );
                        }
                    },
                ) {
                    out.push(DisplayRow::File(f));
                }
            }
            SearchTab::Apps => {
                for a in cat.search(&terms, opts.enable_pinyin, 100) {
                    out.push(DisplayRow::Launch(a));
                }
            }
            SearchTab::Windows => {
                for w in catalog::enum_open_windows(&terms, opts.enable_pinyin) {
                    out.push(DisplayRow::Launch(w));
                }
            }
        }
        *pending.lock() = Some((seq, out, false));
        unsafe {
            let _ = PostMessageW(HWND(hwnd_raw as *mut _), WM_SEARCH_RESULTS, WPARAM(0), LPARAM(0));
        }
    });
}

fn request_preview_for_selected(st: &mut SearchState) {
    if !st.show_preview {
        st.current_preview = None;
        return;
    }
    st.preview_seq += 1;
    let seq = st.preview_seq;
    let Some(row) = st.rows.get(st.selected_idx).cloned() else {
        st.current_preview = None;
        return;
    };
    match row {
        DisplayRow::Launch(l) => {
            let info = if l.kind == LaunchItemKind::Window {
                format!("{}\n\n{}\n\n按 Enter 切换到此窗口", l.name, l.sub_text)
            } else {
                format!(
                    "{}\n{}\n\n目标：{}\n别名：{}",
                    l.name, l.sub_text, l.target, l.aliases
                )
            };
            st.current_preview = Some(RichPreview::Message(info));
        }
        DisplayRow::File(f) => {
            let path = PathBuf::from(f.full_path);
            let page = st.pdf_page;
            let pending = st.pending_preview.clone();
            let hwnd_raw = st.hwnd.0 as isize;
            thread::spawn(move || {
                // 50ms debounce
                thread::sleep(Duration::from_millis(50));
                let prev = preview::build_preview(&path, page);
                *pending.lock() = Some((seq, prev));
                unsafe {
                    let _ = PostMessageW(
                        HWND(hwnd_raw as *mut _),
                        WM_PREVIEW_READY,
                        WPARAM(0),
                        LPARAM(0),
                    );
                }
            });
        }
    }
}

fn sync_search_dpi_and_edit(st: &mut SearchState, rescale_window: bool) {
    let sc = crate::d2d::effective_scale(st.hwnd).max(0.5);
    let prev_sc = st.last_scale.max(0.5);
    let scale_changed = (sc - prev_sc).abs() > 0.005;

    unsafe {
        if scale_changed && rescale_window && !st.maximized {
            let mut wrc = windows::Win32::Foundation::RECT::default();
            if windows::Win32::UI::WindowsAndMessaging::GetWindowRect(st.hwnd, &mut wrc).is_ok() {
                let ratio = sc / prev_sc;
                let (sw, sh) = screen_size();
                let cur_w = (wrc.right - wrc.left).max(400);
                let cur_h = (wrc.bottom - wrc.top).max(300);
                let new_w = ((cur_w as f32 * ratio).round() as i32).clamp(520, (sw - 40).max(520));
                let new_h = ((cur_h as f32 * ratio).round() as i32).clamp(360, (sh - 80).max(360));
                let cx = wrc.left + cur_w / 2;
                let cy = wrc.top + cur_h / 2;
                let new_x = (cx - new_w / 2).clamp(12, (sw - new_w - 12).max(12));
                let new_y = (cy - new_h / 2).clamp(12, (sh - new_h - 12).max(12));
                st.last_scale = sc;
                let _ = SetWindowPos(
                    st.hwnd,
                    HWND::default(),
                    new_x,
                    new_y,
                    new_w,
                    new_h,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
        }
        st.last_scale = sc;

        if let Some(ref mut surf) = st.surface {
            let mut crc = windows::Win32::Foundation::RECT::default();
            let _ = GetClientRect(st.hwnd, &mut crc);
            surf.resize(crc.right.max(1) as u32, crc.bottom.max(1) as u32);
            surf.set_dpi(96.0 * sc);
        }

        if scale_changed {
            let _ = DeleteObject(st.font);
            st.font = dialogs::create_ui_font((16.0 * sc).round() as i32, false);
            dialogs::set_font(st.edit_hwnd, st.font);
        }

        let mut crc = windows::Win32::Foundation::RECT::default();
        let _ = GetClientRect(st.hwnd, &mut crc);
        let dip_w = (crc.right as f32) / sc;
        let (_, edit_rc) = search_input_layout(dip_w);
        let _ = MoveWindow(
            st.edit_hwnd,
            (edit_rc.x * sc).round() as i32,
            (edit_rc.y * sc).round() as i32,
            (edit_rc.w * sc).round() as i32,
            (edit_rc.h * sc).round() as i32,
            true,
        );
    }
}

fn paint_search(st: &mut SearchState) {
    let sc = crate::d2d::effective_scale(st.hwnd);
    if (sc - st.last_scale).abs() > 0.005 {
        sync_search_dpi_and_edit(st, false);
    }
    let mut crc = windows::Win32::Foundation::RECT::default();
    unsafe {
        let _ = GetClientRect(st.hwnd, &mut crc);
    }
    let w = (crc.right as f32) / sc;
    let h = (crc.bottom as f32) / sc;
    let Some(surf) = st.surface.take() else { return };
    let Ok(rt) = surf.begin_draw(st.pal.panel_bg) else {
        st.surface = Some(surf);
        return;
    };
    let p = Painter::new(&rt);
    let pal = st.pal;

    st.click_rects.clear();
    st.row_rects.clear();
    st.history_rects.clear();

    // Outer frame border
    p.stroke_rounded_rect(0.5, 0.5, w - 1.0, h - 1.0, 8.0, pal.panel_border, 1.5, false);

    // Search input frame (strictly aligned with native EDIT control)
    let (frame_rc, _) = search_input_layout(w);
    p.fill_rounded_rect(frame_rc.x, frame_rc.y, frame_rc.w, frame_rc.h, 7.0, pal.panel_sub);
    p.stroke_rounded_rect(frame_rc.x, frame_rc.y, frame_rc.w, frame_rc.h, 7.0, pal.accent.with_alpha(150), 1.2, false);

    // Top-right toggles: 汉字简拼音 / 面板 / 预览 / 锁定 / □ / ×
    let mut rx = w - 12.0;
    let mut add_top_btn = |cmd: &str, lbl: &str, bw: f32, active: bool| {
        rx -= bw;
        let rc = RectF::new(rx, 14.0, bw, 30.0);
        if active {
            p.fill_rounded_rect(rc.x, rc.y, rc.w, rc.h, 6.0, pal.accent.with_alpha(45));
            p.stroke_rounded_rect(rc.x, rc.y, rc.w, rc.h, 6.0, pal.accent, 1.0, false);
        } else {
            p.fill_rounded_rect(rc.x, rc.y, rc.w, rc.h, 6.0, pal.panel_sub);
        }
        p.draw_text(
            lbl,
            rc.x,
            rc.y,
            rc.w,
            rc.h,
            12.0,
            FontWeight::Normal,
            if active { pal.accent_text } else { pal.text },
            TextAlign::Center,
            true,
            false,
        );
        st.click_rects.push((cmd.to_string(), rc));
        rx -= 6.0;
    };

    add_top_btn("close", "×", 30.0, false);
    add_top_btn("max", if st.maximized { "❐" } else { "□" }, 30.0, st.maximized);
    add_top_btn("win_lock", if st.cfg.search.window_locked { "🔒" } else { "🔓" }, 30.0, st.cfg.search.window_locked);
    add_top_btn("preview", tr("预览", "Preview"), 54.0, st.show_preview);
    add_top_btn("panel", tr("面板", "Filters"), 50.0, st.show_panel);
    add_top_btn(
        "han_py",
        if st.prioritize_han_pinyin {
            tr("☑ 汉字简拼音", "☑ Pinyin")
        } else {
            tr("☐ 汉字简拼音", "☐ Pinyin")
        },
        96.0,
        st.prioritize_han_pinyin,
    );

    // Mode tabs bar (y = 54)
    let tab_y = 54.0;
    let tabs = [
        ("tab_0", tr("全部", "All"), SearchTab::All),
        ("tab_1", tr("搜文件", "Files"), SearchTab::Files),
        ("tab_2", tr("搜内容", "Content"), SearchTab::Content),
        ("tab_3", tr("应用与设置", "Apps & Settings"), SearchTab::Apps),
        ("tab_4", tr("已开窗口", "Windows"), SearchTab::Windows),
    ];
    let mut tx = 14.0;
    for (cmd, lbl, tk) in tabs {
        let bw = lbl
            .chars()
            .map(|c| if c.is_ascii() { 7.6 } else { 14.0 })
            .sum::<f32>()
            + 22.0;
        let rc = RectF::new(tx, tab_y, bw, 26.0);
        let active = st.tab == tk;
        if active {
            p.fill_rounded_rect(rc.x, rc.y, rc.w, rc.h, 6.0, pal.accent);
        }
        p.draw_text(
            lbl,
            rc.x,
            rc.y,
            rc.w,
            rc.h,
            12.0,
            if active { FontWeight::SemiBold } else { FontWeight::Normal },
            if active { Rgba::rgb(255, 255, 255) } else { pal.text_body },
            TextAlign::Center,
            true,
            false,
        );
        st.click_rects.push((cmd.to_string(), rc));
        tx += bw + 6.0;
    }

    // Standalone modular "电脑清理大师" button placed right beside "已开窗口"
    let clean_x = tx + 10.0;
    let clean_w = 112.0;
    if clean_x + clean_w < w - 200.0 {
        let crc = RectF::new(clean_x, tab_y, clean_w, 26.0);
        let c_accent = Rgba::rgb(0x16, 0xA3, 0x4A);
        p.fill_rounded_rect(crc.x, crc.y, crc.w, crc.h, 6.0, c_accent.with_alpha(32));
        p.stroke_rounded_rect(crc.x, crc.y, crc.w, crc.h, 6.0, c_accent.with_alpha(150), 1.0, false);
        p.draw_text(
            tr("电脑清理大师", "PC Cleaner"),
            crc.x,
            crc.y,
            crc.w,
            crc.h,
            12.0,
            FontWeight::SemiBold,
            c_accent,
            TextAlign::Center,
            true,
            false,
        );
        st.click_rects.push(("open_cleaner".to_string(), crc));
    }

    // Right side of tab bar: limit selector + grid toggle + regex toggle
    let limit_lbl = if st.result_limit == 0 {
        tr("显示 不限 ▾", "Show All ▾").to_string()
    } else {
        format!("{} {} {} ▾", tr("显示", "Show"), st.result_limit, tr("条", ""))
    };
    let lim_rc = RectF::new(w - 118.0, tab_y, 104.0, 26.0);
    p.fill_rounded_rect(lim_rc.x, lim_rc.y, lim_rc.w, lim_rc.h, 6.0, pal.panel_sub);
    p.draw_text(&limit_lbl, lim_rc.x, lim_rc.y, lim_rc.w, lim_rc.h, 11.5, FontWeight::Normal, pal.text, TextAlign::Center, true, false);
    st.click_rects.push(("limit_cycle".to_string(), lim_rc));

    let grid_rc = RectF::new(lim_rc.x - 68.0, tab_y, 62.0, 26.0);
    if st.grid_mode {
        p.fill_rounded_rect(grid_rc.x, grid_rc.y, grid_rc.w, grid_rc.h, 6.0, pal.accent.with_alpha(48));
    }
    p.draw_text(tr("网格", "Grid"), grid_rc.x, grid_rc.y, grid_rc.w, grid_rc.h, 11.5, FontWeight::Normal, pal.text, TextAlign::Center, true, false);
    st.click_rects.push(("grid".to_string(), grid_rc));

    if st.tab == SearchTab::Content {
        let reg_rc = RectF::new(grid_rc.x - 62.0, tab_y, 56.0, 26.0);
        if st.use_regex {
            p.fill_rounded_rect(reg_rc.x, reg_rc.y, reg_rc.w, reg_rc.h, 6.0, pal.accent.with_alpha(48));
        }
        p.draw_text(tr("正则", "Regex"), reg_rc.x, reg_rc.y, reg_rc.w, reg_rc.h, 11.5, FontWeight::Normal, pal.text, TextAlign::Center, true, false);
        st.click_rects.push(("regex".to_string(), reg_rc));
    }

    let mut body_top = 86.0;

    // Optional Filter Panel (Ctrl+E)
    if st.show_panel {
        p.fill_rounded_rect(14.0, body_top, w - 28.0, 32.0, 6.0, pal.panel_sub);
        let mut fx = 22.0;
        let type_lbl = format!(
            "{}: {} ▾",
            tr("类型", "Type"),
            match st.type_filter {
                SearchTypeFilter::All => tr("全部", "All"),
                SearchTypeFilter::FileOnly => tr("文件", "Files"),
                SearchTypeFilter::FolderOnly => tr("文件夹", "Folders"),
                SearchTypeFilter::Document => tr("文档", "Docs"),
                SearchTypeFilter::Image => tr("图片", "Images"),
                SearchTypeFilter::Archive => tr("压缩包", "Archives"),
                SearchTypeFilter::Media => tr("音视频", "Media"),
                SearchTypeFilter::Code => tr("代码", "Code"),
                SearchTypeFilter::RichDoc | SearchTypeFilter::PlainDoc | SearchTypeFilter::SearchableContent | SearchTypeFilter::SourceCode => tr("常见文档", "Common Docs"),
            }
        );
        let time_lbl = format!(
            "{}: {} ▾",
            tr("时间", "Time"),
            match st.time_filter {
                SearchTimeFilter::All => tr("不限", "Any"),
                SearchTimeFilter::Today => tr("今天", "Today"),
                SearchTimeFilter::Last7Days => tr("7天内", "7 Days"),
                SearchTimeFilter::Last30Days => tr("30天内", "30 Days"),
            }
        );
        let size_lbl = format!(
            "{}: {} ▾",
            tr("大小", "Size"),
            match st.size_filter {
                SearchSizeFilter::All => tr("不限", "Any"),
                SearchSizeFilter::Over1Mb => ">1MB",
                SearchSizeFilter::Over10Mb => ">10MB",
                SearchSizeFilter::Over100Mb => ">100MB",
            }
        );
        for (cmd, lbl, bw) in [
            ("type_cycle", type_lbl.as_str(), 106.0),
            ("time_cycle", time_lbl.as_str(), 106.0),
            ("size_cycle", size_lbl.as_str(), 106.0),
        ] {
            let rc = RectF::new(fx, body_top + 4.0, bw, 24.0);
            p.fill_rounded_rect(rc.x, rc.y, rc.w, rc.h, 5.0, pal.panel_bg);
            p.stroke_rounded_rect(rc.x, rc.y, rc.w, rc.h, 5.0, pal.panel_border, 1.0, false);
            p.draw_text(lbl, rc.x + 6.0, rc.y, rc.w - 12.0, rc.h, 11.0, FontWeight::Normal, pal.text, TextAlign::Left, true, false);
            st.click_rects.push((cmd.to_string(), rc));
            fx += bw + 8.0;
        }
        // Quick filter chips
        for (i, raw) in st.cfg.search.quick_filters.iter().take(5).enumerate() {
            let raw_name = raw.split('|').next().unwrap_or("");
            if raw_name.is_empty() {
                continue;
            }
            let name = if do_core::i18n::is_en() {
                match raw_name {
                    "最近文档" => "Recent Docs",
                    "PDF 文档" => "PDF Docs",
                    "图片" => "Images",
                    "大文件 >10MB" => "Large >10MB",
                    other => other,
                }
            } else {
                raw_name
            };
            let bw = name
                .chars()
                .map(|c| if c.is_ascii() { 7.0 } else { 11.5 })
                .sum::<f32>()
                + 18.0;
            if fx + bw > w - 20.0 {
                break;
            }
            let rc = RectF::new(fx, body_top + 4.0, bw, 24.0);
            p.fill_rounded_rect(rc.x, rc.y, rc.w, rc.h, 12.0, pal.accent.with_alpha(30));
            p.draw_text(name, rc.x, rc.y, rc.w, rc.h, 11.0, FontWeight::Normal, pal.accent_text, TextAlign::Center, true, false);
            st.click_rects.push((format!("qf_{}", i), rc));
            fx += bw + 6.0;
        }
        body_top += 38.0;
    }

    // Recent Search History bar (shown automatically when input box is empty)
    let cur_query_trim = dialogs::get_edit_text(st.edit_hwnd).trim().to_string();
    if cur_query_trim.is_empty() && !st.history.is_empty() {
        let bar_h = 30.0;
        p.fill_rounded_rect(14.0, body_top, w - 28.0, bar_h, 6.0, pal.panel_sub.with_alpha(200));
        let lbl = tr("最近搜索:", "Recent:");
        p.draw_text(
            lbl,
            22.0,
            body_top,
            66.0,
            bar_h,
            11.0,
            FontWeight::SemiBold,
            pal.text_sub,
            TextAlign::Left,
            true,
            false,
        );
        let clear_w = 48.0;
        let clear_rc = RectF::new(w - 20.0 - clear_w, body_top + 4.0, clear_w, 22.0);
        p.fill_rounded_rect(clear_rc.x, clear_rc.y, clear_rc.w, clear_rc.h, 5.0, pal.panel_bg);
        p.stroke_rounded_rect(clear_rc.x, clear_rc.y, clear_rc.w, clear_rc.h, 5.0, pal.panel_border, 1.0, false);
        p.draw_text(
            tr("清空", "Clear"),
            clear_rc.x,
            clear_rc.y,
            clear_rc.w,
            clear_rc.h,
            10.5,
            FontWeight::Normal,
            pal.text_sub,
            TextAlign::Center,
            true,
            false,
        );
        st.click_rects.push(("hist_clear".to_string(), clear_rc));

        let mut hx = 86.0;
        let max_hx = clear_rc.x - 8.0;
        for (idx, item) in st.history.iter().take(10).enumerate() {
            let disp = if item.chars().count() > 16 {
                format!("{}…", item.chars().take(15).collect::<String>())
            } else {
                item.clone()
            };
            let bw = (disp
                .chars()
                .map(|c| if c.is_ascii() { 7.0 } else { 11.5 })
                .sum::<f32>()
                + 16.0)
                .min(180.0);
            if hx + bw > max_hx {
                break;
            }
            let rc = RectF::new(hx, body_top + 4.0, bw, 22.0);
            p.fill_rounded_rect(rc.x, rc.y, rc.w, rc.h, 11.0, pal.panel_bg);
            p.stroke_rounded_rect(rc.x, rc.y, rc.w, rc.h, 11.0, pal.panel_border, 1.0, false);
            p.draw_text(
                &disp,
                rc.x + 6.0,
                rc.y,
                rc.w - 12.0,
                rc.h,
                10.8,
                FontWeight::Normal,
                pal.text,
                TextAlign::Center,
                true,
                false,
            );
            st.click_rects.push((format!("hist_{}", idx), rc));
            st.history_rects.push((idx, rc));
            hx += bw + 6.0;
        }
        body_top += bar_h + 6.0;
    }

    let status_h = 28.0;
    let body_h = (h - body_top - status_h - 6.0).max(120.0);
    let list_w = if st.show_preview {
        (w - 28.0 - st.preview_width - 8.0).max(260.0)
    } else {
        w - 28.0
    };

    // Sortable 3-column header
    let hdr_h = 26.0;
    p.fill_rect(14.0, body_top, list_w, hdr_h, pal.panel_sub);
    let arrow = |col: SearchSortBy| -> &'static str {
        if st.sort_by == col {
            if st.sort_desc { " ▼" } else { " ▲" }
        } else {
            ""
        }
    };
    let size_col_w = 88.0f32;
    let mod_col_w = 136.0f32;
    let name_col_w = (list_w - size_col_w - mod_col_w).max(120.0);

    let r_name = RectF::new(14.0, body_top, name_col_w, hdr_h);
    let r_size = RectF::new(14.0 + name_col_w, body_top, size_col_w, hdr_h);
    let r_mod = RectF::new(14.0 + name_col_w + size_col_w, body_top, mod_col_w, hdr_h);
    p.draw_text(&format!("{}{}", tr("名称 / 具体路径", "Name / Path"), arrow(SearchSortBy::Name)), r_name.x + 8.0, r_name.y, r_name.w - 12.0, hdr_h, 11.5, FontWeight::SemiBold, pal.text_sub, TextAlign::Left, true, false);
    p.draw_text(&format!("{}{}", tr("大小", "Size"), arrow(SearchSortBy::Size)), r_size.x, r_size.y, r_size.w - 8.0, hdr_h, 11.5, FontWeight::SemiBold, pal.text_sub, TextAlign::Right, true, false);
    p.draw_text(&format!("{}{}", tr("最后修改时间", "Modified"), arrow(SearchSortBy::Modified)), r_mod.x, r_mod.y, r_mod.w - 8.0, hdr_h, 11.5, FontWeight::SemiBold, pal.text_sub, TextAlign::Right, true, false);
    st.click_rects.push(("sort_name".to_string(), r_name));
    st.click_rects.push(("sort_size".to_string(), r_size));
    st.click_rects.push(("sort_mod".to_string(), r_mod));

    // Results list viewport
    let list_y = body_top + hdr_h;
    let list_h = (body_h - hdr_h).max(80.0);
    st.list_rect = RectF::new(14.0, list_y, list_w, list_h);
    p.push_clip(st.list_rect.x, st.list_rect.y, st.list_rect.w, st.list_rect.h);

    if st.searching && st.rows.is_empty() {
        p.draw_text(tr("搜索中…", "Searching…"), st.list_rect.x, st.list_rect.y + 24.0, list_w, 30.0, 13.0, FontWeight::Normal, pal.text_sub, TextAlign::Center, true, false);
    } else if st.rows.is_empty() {
        p.draw_text(tr("没有匹配的结果", "No matching results"), st.list_rect.x, st.list_rect.y + 24.0, list_w, 30.0, 13.0, FontWeight::Normal, pal.text_sub, TextAlign::Center, true, false);
    } else if st.grid_mode {
        let cell_w = 138.0f32;
        let cell_h = 128.0f32;
        let cols = (list_w / cell_w).floor().max(1.0) as usize;
        for (idx, row) in st.rows.iter().enumerate() {
            let r = idx / cols;
            let c = idx % cols;
            let rx = 14.0 + (c as f32) * cell_w;
            let ry = list_y + (r as f32) * (cell_h + 8.0) - st.scroll_y;
            if ry + cell_h < list_y || ry > list_y + list_h {
                continue;
            }
            let rc = RectF::new(rx + 4.0, ry + 4.0, cell_w - 8.0, cell_h - 8.0);
            st.row_rects.push((idx, rc));
            if idx == st.selected_idx {
                p.fill_rounded_rect(rc.x, rc.y, rc.w, rc.h, 6.0, pal.accent.with_alpha(45));
                p.stroke_rounded_rect(rc.x, rc.y, rc.w, rc.h, 6.0, pal.accent, 1.0, false);
            } else {
                p.fill_rounded_rect(rc.x, rc.y, rc.w, rc.h, 6.0, pal.panel_sub);
            }
            p.draw_text(row.badge(), rc.x, rc.y + 8.0, rc.w, 20.0, 12.0, FontWeight::SemiBold, pal.accent_text, TextAlign::Center, true, false);
            p.draw_text(row.name(), rc.x + 6.0, rc.y + 32.0, rc.w - 12.0, 48.0, 11.0, FontWeight::Normal, pal.text, TextAlign::Center, false, true);
            let gp = middle_ellipsis(row.full_path(), 24);
            p.draw_text(&gp, rc.x + 6.0, rc.y + rc.h - 22.0, rc.w - 12.0, 18.0, 9.5, FontWeight::Normal, pal.text_sub, TextAlign::Center, true, false);
        }
    } else {
        let row_h = 48.0f32;
        let first_idx = ((st.scroll_y / row_h).floor().max(0.0) as usize).min(st.rows.len());
        let visible_n = ((list_h / row_h).ceil() as usize) + 2;
        let end_idx = (first_idx + visible_n).min(st.rows.len());
        for idx in first_idx..end_idx {
            let row = &st.rows[idx];
            let ry = list_y + (idx as f32) * row_h - st.scroll_y;
            let rc = RectF::new(14.0, ry, list_w, row_h);
            st.row_rects.push((idx, rc));
            if idx == st.selected_idx {
                p.fill_rounded_rect(rc.x + 2.0, rc.y + 1.0, rc.w - 4.0, row_h - 2.0, 5.0, pal.accent.with_alpha(42));
            } else if idx % 2 == 1 {
                p.fill_rect(rc.x, rc.y, rc.w, row_h, pal.panel_sub.with_alpha(110));
            }
            // Badge
            p.fill_rounded_rect(rc.x + 6.0, ry + 14.0, 42.0, 20.0, 4.0, pal.accent.with_alpha(32));
            p.draw_text(row.badge(), rc.x + 6.0, ry + 14.0, 42.0, 20.0, 10.0, FontWeight::SemiBold, pal.accent_text, TextAlign::Center, true, false);

            let tx = rc.x + 56.0;
            let tw = (name_col_w - 60.0).max(60.0);
            p.draw_text(row.name(), tx, ry + 4.0, tw, 20.0, 12.5, FontWeight::SemiBold, pal.text, TextAlign::Left, true, false);
            let max_path_chars = ((tw / 5.4).max(28.0)) as usize;
            match row {
                DisplayRow::File(f) => {
                    let path_disp = if !f.matched_line.is_empty() {
                        format!("{}  ·  {}", middle_ellipsis(&f.full_path, max_path_chars.min(46)), f.matched_line)
                    } else {
                        middle_ellipsis(&f.full_path, max_path_chars)
                    };
                    p.draw_text(&path_disp, tx, ry + 24.0, tw, 20.0, 10.5, FontWeight::Normal, pal.text_sub, TextAlign::Left, true, false);
                    let sz_txt = if f.is_dir { String::new() } else { format_size(f.size) };
                    p.draw_text(&sz_txt, 14.0 + name_col_w, ry, size_col_w - 8.0, row_h, 11.0, FontWeight::Normal, pal.text_sub, TextAlign::Right, true, false);
                    let mod_txt = format_unix_time(f.mod_sec);
                    p.draw_text(&mod_txt, 14.0 + name_col_w + size_col_w, ry, mod_col_w - 8.0, row_h, 11.0, FontWeight::Normal, pal.text_sub, TextAlign::Right, true, false);
                }
                DisplayRow::Launch(l) => {
                    let sub_disp = if !l.target.is_empty() && l.kind != LaunchItemKind::Window {
                        middle_ellipsis(&l.target, max_path_chars)
                    } else {
                        l.sub_text.clone()
                    };
                    p.draw_text(&sub_disp, tx, ry + 24.0, tw, 20.0, 10.5, FontWeight::Normal, pal.text_sub, TextAlign::Left, true, false);
                }
            }
        }
    }
    p.pop_clip();

    // Splitter + Preview Pane
    if st.show_preview {
        let sx = 14.0 + list_w + 1.0;
        st.splitter_rect = RectF::new(sx, body_top, 6.0, body_h);
        p.fill_rect(sx + 2.0, body_top, 2.0, body_h, pal.divider);

        let px = sx + 7.0;
        let pw = (w - px - 14.0).max(160.0);
        st.preview_rect = RectF::new(px, body_top, pw, body_h);
        p.fill_rounded_rect(px, body_top, pw, body_h, 6.0, pal.panel_sub);
        p.stroke_rounded_rect(px, body_top, pw, body_h, 6.0, pal.panel_border, 1.0, false);

        // Preview header + concrete full path line
        let sel_row = st.rows.get(st.selected_idx);
        let sel_name = sel_row.map(|r| r.name()).unwrap_or(tr("预览", "Preview"));
        let sel_path = sel_row.map(|r| r.full_path()).unwrap_or("");
        p.draw_text(sel_name, px + 10.0, body_top + 6.0, pw - 90.0, 22.0, 12.0, FontWeight::SemiBold, pal.text, TextAlign::Left, true, false);
        if !sel_path.is_empty() {
            let max_pv_chars = ((pw / 5.4).max(26.0)) as usize;
            p.draw_text(&middle_ellipsis(sel_path, max_pv_chars), px + 10.0, body_top + 28.0, pw - 20.0, 18.0, 10.2, FontWeight::Normal, pal.accent_text, TextAlign::Left, true, false);
        }
        let open_rc = RectF::new(px + pw - 74.0, body_top + 6.0, 64.0, 22.0);
        p.fill_rounded_rect(open_rc.x, open_rc.y, open_rc.w, open_rc.h, 5.0, pal.accent);
        p.draw_text(tr("打开文件", "Open File"), open_rc.x, open_rc.y, open_rc.w, open_rc.h, 11.0, FontWeight::SemiBold, Rgba::rgb(255, 255, 255), TextAlign::Center, true, false);
        st.click_rects.push(("open_selected".to_string(), open_rc));

        let content_y = body_top + 50.0;
        let content_h = (body_h - 56.0).max(40.0);
        p.push_clip(px + 8.0, content_y, pw - 16.0, content_h);
        draw_preview_content(&p, st, px + 8.0, content_y, pw - 16.0, content_h);
        p.pop_clip();
    } else {
        st.splitter_rect = RectF::new(0.0, 0.0, 0.0, 0.0);
        st.preview_rect = RectF::new(0.0, 0.0, 0.0, 0.0);
    }

    // Status bar
    let sy = h - status_h;
    p.draw_line(14.0, sy, w - 14.0, sy, pal.divider, 1.0);
    let idx_status = do_core::i18n::translate_runtime_msg(&FastSearchEngine::instance().status_text());
    let sel_full = st.rows.get(st.selected_idx).map(|r| r.full_path()).unwrap_or("");
    let status = if sel_full.is_empty() {
        format!(
            "{} {}{} · {} · {}",
            tr("共", "Results:"),
            st.rows.len(),
            if st.searching { tr("（扫描中…）", " (Scanning…)") } else { "" },
            idx_status,
            tr("Enter 打开 · Ctrl+Enter 定位 · Ctrl+E 筛选 · Alt+P 预览 · F11 最大化", "Enter Open · Ctrl+Enter Locate · Ctrl+E Filter · Alt+P Preview · F11 Max")
        )
    } else {
        format!(
            "{}{}  |  {} {}{} · {} · {}",
            tr("路径：", "Path: "),
            middle_ellipsis(sel_full, 68),
            tr("共", "Count:"),
            st.rows.len(),
            if st.searching { tr("（继续扫描中…）", " (Scanning…)") } else { "" },
            idx_status,
            tr("Enter 打开 · Ctrl+Enter 定位", "Enter Open · Ctrl+Enter Locate")
        )
    };
    p.draw_text(&status, 16.0, sy, w - 32.0, status_h, 11.0, FontWeight::Normal, pal.text_sub, TextAlign::Left, true, false);

    let _ = surf.end_draw();
    st.surface = Some(surf);
}

fn draw_preview_content(p: &Painter, st: &mut SearchState, x: f32, y: f32, w: f32, h: f32) {
    let pal = st.pal;
    let Some(ref prev) = st.current_preview.clone() else {
        p.draw_text(tr("选中文件即可异步预览内容", "Select a file to preview"), x, y + 20.0, w, 28.0, 12.0, FontWeight::Normal, pal.text_sub, TextAlign::Center, true, false);
        return;
    };

    match prev {
        RichPreview::Message(msg) => {
            p.draw_text(msg, x, y + 4.0, w, h, 12.0, FontWeight::Normal, pal.text_body, TextAlign::Left, false, true);
        }
        RichPreview::Text { text, is_code, truncated, .. } => {
            if *is_code {
                let dark = pal.text.r > 150;
                let c_comment = if dark { Rgba::rgb(106, 153, 85) } else { Rgba::rgb(0, 128, 0) };
                let c_kw = if dark { Rgba::rgb(86, 156, 214) } else { Rgba::rgb(0, 0, 200) };
                let c_str = if dark { Rgba::rgb(206, 145, 120) } else { Rgba::rgb(163, 21, 21) };
                let c_prep = if dark { Rgba::rgb(197, 134, 192) } else { Rgba::rgb(140, 40, 160) };
                let mut cy = y - st.preview_scroll_y;
                let lh = 17.0;
                for (idx, line) in text.lines().enumerate() {
                    if cy + lh >= y && cy <= y + h {
                        let ln = format!("{:>3}", idx + 1);
                        p.draw_text(&ln, x, cy, 28.0, lh, 10.5, FontWeight::Normal, pal.text_sub, TextAlign::Right, true, false);
                        let trim = line.trim_start();
                        let col = if trim.starts_with("//") || trim.starts_with('#') || trim.starts_with("--") || trim.starts_with("/*") || trim.starts_with('*') {
                            if trim.starts_with("#include") || trim.starts_with("#define") || trim.starts_with("#[") {
                                c_prep
                            } else {
                                c_comment
                            }
                        } else if trim.starts_with("use ") || trim.starts_with("import ") || trim.starts_with("using ") || trim.starts_with("from ") || trim.starts_with("package ") {
                            c_prep
                        } else if trim.starts_with("pub ") || trim.starts_with("fn ") || trim.starts_with("struct ") || trim.starts_with("enum ")
                            || trim.starts_with("impl ") || trim.starts_with("class ") || trim.starts_with("def ") || trim.starts_with("async ")
                            || trim.starts_with("function ") || trim.starts_with("const ") || trim.starts_with("let ") || trim.starts_with("public ")
                            || trim.starts_with("private ") || trim.starts_with("static ") || trim.starts_with("return ")
                        {
                            c_kw
                        } else if trim.contains('"') || trim.contains('\'') {
                            c_str
                        } else {
                            pal.text_body
                        };
                        p.draw_text(line, x + 34.0, cy, (w - 36.0).max(40.0), lh, 11.0, FontWeight::Normal, col, TextAlign::Left, true, false);
                    }
                    cy += lh;
                }
                if *truncated && cy <= y + h {
                    p.draw_text(tr("…（仅展示前 300 行）", "… (First 300 lines only)"), x + 34.0, cy + 4.0, w - 36.0, lh, 11.0, FontWeight::Normal, pal.text_sub, TextAlign::Left, true, false);
                }
            } else {
                let suffix = if *truncated { tr("\n\n…（仅展示前 300 行）", "\n\n… (First 300 lines only)") } else { "" };
                let full = format!("{}{}", text, suffix);
                p.draw_text(&full, x, y - st.preview_scroll_y, w, h + st.preview_scroll_y + 2000.0, 11.5, FontWeight::Normal, pal.text_body, TextAlign::Left, false, true);
            }
        }
        RichPreview::Image { width, height, bgra, orig_w, orig_h } => {
            let meta = format!("{} × {} px · {} ({:.0}%) · {}", orig_w, orig_h, tr("滚轮缩放", "Wheel Zoom"), st.preview_zoom * 100.0, tr("双击复位", "Double-click Reset"));
            p.draw_text(&meta, x, y, w, 20.0, 10.5, FontWeight::Normal, pal.text_sub, TextAlign::Left, true, false);
            let avail_h = (h - 24.0).max(40.0);
            let base_scale = (w / (*width as f32)).min(avail_h / (*height as f32)).min(1.0);
            let dw = (*width as f32) * base_scale * st.preview_zoom;
            let dh = (*height as f32) * base_scale * st.preview_zoom;
            let dx = x + (w - dw) * 0.5;
            let dy = y + 24.0 + (avail_h - dh) * 0.5;
            p.draw_bgra_bitmap(dx, dy, dw, dh, *width, *height, bgra, 1.0);
        }
        RichPreview::Archive { entries, total_files, total_size, total_compressed } => {
            let hdr = format!(
                "{} {} · {} {} / {} {}",
                tr("压缩包", "Archive:"),
                total_files,
                tr("原始", "Raw"),
                format_size(*total_size),
                tr("压缩后", "Compressed"),
                format_size(*total_compressed)
            );
            p.draw_text(&hdr, x, y, w, 22.0, 11.5, FontWeight::SemiBold, pal.accent_text, TextAlign::Left, true, false);
            let mut cy = y + 26.0 - st.preview_scroll_y;
            for ent in entries {
                if cy + 20.0 >= y && cy <= y + h {
                    let line = format!(
                        "{} {}  ({})",
                        if ent.is_dir { "📁" } else { "📄" },
                        ent.name,
                        format_size(ent.size)
                    );
                    p.draw_text(&line, x, cy, w, 20.0, 11.0, FontWeight::Normal, pal.text_body, TextAlign::Left, true, false);
                }
                cy += 20.0;
            }
        }
        RichPreview::Office { blocks, notice } => {
            if !notice.is_empty() {
                p.draw_text(notice, x, y + 12.0, w, 60.0, 12.0, FontWeight::Normal, pal.danger, TextAlign::Left, false, true);
                return;
            }
            let mut cy = y + 4.0 - st.preview_scroll_y;
            for b in blocks {
                match b {
                    OfficeBlock::Heading(t) => {
                        p.draw_text(t, x, cy, w, 26.0, 13.5, FontWeight::Bold, pal.accent_text, TextAlign::Left, false, true);
                        cy += 28.0;
                    }
                    OfficeBlock::Paragraph(t) => {
                        let (_, th) = crate::d2d::measure_text(t, 11.5, FontWeight::Normal, w);
                        let hh = th.clamp(18.0, 220.0);
                        p.draw_text(t, x, cy, w, hh + 4.0, 11.5, FontWeight::Normal, pal.text_body, TextAlign::Left, false, true);
                        cy += hh + 8.0;
                    }
                    OfficeBlock::Table(rows) => {
                        for (ri, row) in rows.iter().take(40).enumerate() {
                            let cols = row.len().max(1);
                            let cw = (w / cols as f32).max(40.0);
                            if ri == 0 {
                                p.fill_rect(x, cy, w, 22.0, pal.accent.with_alpha(28));
                            }
                            for (ci, cell) in row.iter().enumerate() {
                                let cx = x + (ci as f32) * cw;
                                p.stroke_rounded_rect(cx, cy, cw, 22.0, 0.0, pal.divider, 0.6, false);
                                p.draw_text(cell, cx + 3.0, cy, cw - 6.0, 22.0, 10.5, if ri == 0 { FontWeight::SemiBold } else { FontWeight::Normal }, pal.text_body, TextAlign::Left, true, false);
                            }
                            cy += 22.0;
                        }
                        cy += 8.0;
                    }
                }
            }
        }
        RichPreview::Pdf { page_index, page_count, width, height, bgra } => {
            let mut top_off = 0.0;
            if *page_count > 1 {
                let prev_rc = RectF::new(x, y, 72.0, 24.0);
                let next_rc = RectF::new(x + w - 72.0, y, 72.0, 24.0);
                p.fill_rounded_rect(prev_rc.x, prev_rc.y, prev_rc.w, prev_rc.h, 5.0, pal.panel_bg);
                p.fill_rounded_rect(next_rc.x, next_rc.y, next_rc.w, next_rc.h, 5.0, pal.panel_bg);
                p.draw_text(tr("◀ 上一页", "◀ Prev"), prev_rc.x, prev_rc.y, prev_rc.w, prev_rc.h, 11.0, FontWeight::Normal, pal.text, TextAlign::Center, true, false);
                p.draw_text(tr("下一页 ▶", "Next ▶"), next_rc.x, next_rc.y, next_rc.w, next_rc.h, 11.0, FontWeight::Normal, pal.text, TextAlign::Center, true, false);
                p.draw_text(&format!("{} {} / {}", tr("页", "Page"), page_index + 1, page_count), x + 76.0, y, w - 152.0, 24.0, 11.0, FontWeight::SemiBold, pal.text_sub, TextAlign::Center, true, false);
                st.click_rects.push(("pdf_prev".to_string(), prev_rc));
                st.click_rects.push(("pdf_next".to_string(), next_rc));
                top_off = 28.0;
            }
            let avail_h = (h - top_off).max(40.0);
            let sc = (w / (*width as f32)).min(avail_h / (*height as f32)).min(1.0);
            let dw = (*width as f32) * sc;
            let dh = (*height as f32) * sc;
            p.draw_bgra_bitmap(x + (w - dw) * 0.5, y + top_off, dw, dh, *width, *height, bgra, 1.0);
        }
        RichPreview::Media { path, ext } => {
            p.draw_text(
                &format!("{} ({})\n{}\n\n{}", tr("音视频文件", "Media File"), ext, path, tr("点击右上角「打开文件」或按 Enter 播放", "Click Open File or press Enter to play")),
                x,
                y + 16.0,
                w,
                120.0,
                12.0,
                FontWeight::Normal,
                pal.text_body,
                TextAlign::Left,
                false,
                true,
            );
        }
    }
}

fn format_size(bytes: u64) -> String {
    if bytes >= 1024 * 1024 * 1024 {
        format!("{:.1} GB", bytes as f64 / (1024.0 * 1024.0 * 1024.0))
    } else if bytes >= 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    } else if bytes >= 1024 {
        format!("{:.0} KB", bytes as f64 / 1024.0)
    } else {
        format!("{} B", bytes)
    }
}

fn format_unix_time(sec: u32) -> String {
    if sec == 0 {
        return String::new();
    }
    DateTime::<Utc>::from_timestamp(sec as i64, 0)
        .map(|dt| dt.with_timezone(&Local).format("%Y-%m-%d %H:%M").to_string())
        .unwrap_or_default()
}
