use crate::d2d::{LayeredSurface, Painter};
use crate::dialogs::{self, NoteEditOutcome};
use crate::menu::{show_popup_menu, MenuEntry};
use crate::overlay_widgets::{
    self, BoxRuntimeState, DatePanelRuntime, MonitorPanelRuntime, NoteCardRuntime, RectF,
    TitleBtnKind, TodoPanelRuntime,
};
use do_core::clipboard_store::ClipboardStore;
use do_core::config::{AppConfig, BoxSpec, BoxViewMode};
use do_core::desktop_model::{self, DesktopItem};
use do_core::i18n::tr;
use do_core::native::{
    self, open_in_explorer_select, open_properties, pin_above_desktop, read_raw_wheel_delta,
    recycle_delete, register_raw_mouse_wheel, screen_signature, shell_open,
    show_shell_context_menu_with_rename, to_wide, virtual_screen_rect, work_area,
    ShellMenuOutcome,
};
use do_core::note_store;
use do_core::palette::Palette;
use do_core::screenshot::copy_text_to_clipboard;
use do_core::todo_store;
use do_services::icons;
use do_services::monitor::MonitorSnapshot;
use do_services::wallpaper;
use do_services::weather::WeatherReport;
use parking_lot::Mutex;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, ReleaseCapture, SetCapture};
use windows::Win32::UI::Shell::{DragAcceptFiles, DragFinish, DragQueryFileW, HDROP};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetWindowLongPtrW, LoadCursorW, PostMessageW,
    RegisterClassW, SetTimer, SetWindowLongPtrW, SetWindowPos, ShowWindow, CS_DBLCLKS,
    GWLP_USERDATA, HMENU, IDC_ARROW,
    SWP_NOACTIVATE, SWP_NOZORDER, SW_HIDE, SW_SHOWNOACTIVATE, WM_APP, WM_DISPLAYCHANGE, WM_DROPFILES,
    WM_INPUT, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_RBUTTONUP, WM_TIMER,
    WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_POPUP,
};

pub const WM_OVERLAY_REPAINT: u32 = WM_APP + 150;
pub const WM_OVERLAY_DESKTOP_RCLICK: u32 = WM_APP + 151;

const TIMER_ZORDER: usize = 10;
const TIMER_MONITOR_AND_PIP: usize = 11;
const TIMER_LUMA: usize = 12;
const TIMER_AUTOLOCK: usize = 13;
const TIMER_SCREEN_GUARD: usize = 14;

#[derive(Debug, Clone)]
pub enum OverlayAction {
    OpenSettings(Option<String>),
    HideOverlay,
    ExitApp,
    RefreshWeather,
    NtpSyncNow,
    ShowSearch,
    QuickReminder,
    OpenCleaner,
    StartScreenshot,
    StartFullscreenScreenshot,
    StartWindowScreenshot,
    WallpaperStep(i32), // -1 prev, +1 next, 0 random, 2 toggle pin
    MonitorConfigChanged,
    ElevateAsAdmin,
    ToggleAutoStart,
    ToggleDesktopRightClick,
    ClipboardActivate(usize),
    ClipboardPaste(usize),
    ClipboardRemove(usize),
    ClipboardClear,
    ConfigChanged,
}

#[derive(Debug, Clone)]
enum DragAction {
    None,
    MoveBox { id: String, sx: f32, sy: f32, ox: f32, oy: f32 },
    ResizeBox { id: String, edge: u8, sx: f32, sy: f32, ow: f32, oh: f32 },
    Marquee { box_id: String, sx: f32, sy: f32 },
    DragItems {
        src_box: String,
        paths: Vec<String>,
        sx: f32,
        sy: f32,
        click_open_path: Option<String>,
    },
    MoveDate { sx: f32, sy: f32, ox: f32, oy: f32 },
    ScaleDate { sx: f32, start_scale: f64 },
    MoveTodo { sx: f32, sy: f32, ox: f32, oy: f32 },
    MoveNote { id: String, sx: f32, sy: f32, ox: f32, oy: f32 },
    ResizeNote { id: String, sx: f32, sy: f32, ow: f32, oh: f32 },
    MoveMonitor { sx: f32, sy: f32, ox: f32, oy: f32 },
    ScaleMonitor { sx: f32, start_scale: f64 },
    ReorderMonitorGroup { group: do_core::config::MonitorGroup },
}

pub struct OverlayWindow {
    hwnd: HWND,
    state: Box<OverlayState>,
}

struct OverlayState {
    hwnd: HWND,
    surface: LayeredSurface,
    scale: f32,
    virt_x: i32,
    virt_y: i32,
    screen_w: f32,
    screen_h: f32,
    visible: bool,
    cfg: Arc<Mutex<AppConfig>>,
    pal: Palette,
    clipboard: Arc<ClipboardStore>,
    on_action: Arc<dyn Fn(OverlayAction) + Send + Sync>,

    // Data projections
    desktop_map: HashMap<String, Vec<DesktopItem>>,
    pin_map: HashMap<String, Vec<DesktopItem>>,
    weather: Option<WeatherReport>,
    monitor_snap: MonitorSnapshot,

    // Widget runtimes
    box_states: HashMap<String, BoxRuntimeState>,
    date_rt: DatePanelRuntime,
    todo_rt: TodoPanelRuntime,
    monitor_rt: MonitorPanelRuntime,
    note_rts: Vec<NoteCardRuntime>,

    // Interaction state
    drag: DragAction,
    last_screen_sig: String,
    zorder_misses: u32,
    hover_tab: Option<(String, Instant)>,
    hovered_tip: Option<(RectF, String)>,
    auto_start_enabled: bool,
}

impl OverlayWindow {
    pub fn new(
        cfg: Arc<Mutex<AppConfig>>,
        pal: Palette,
        clipboard: Arc<ClipboardStore>,
        on_action: Arc<dyn Fn(OverlayAction) + Send + Sync>,
    ) -> anyhow::Result<Self> {
        unsafe {
            let hinst = GetModuleHandleW(None).unwrap_or_default();
            let cls = to_wide("DesktopOrganizerOverlayWnd");
            let wc = WNDCLASSW {
                style: CS_DBLCLKS,
                lpfnWndProc: Some(overlay_wnd_proc),
                hInstance: hinst.into(),
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                lpszClassName: PCWSTR(cls.as_ptr()),
                ..Default::default()
            };
            let _ = RegisterClassW(&wc);

            let (vx, vy, sw, sh) = virtual_screen_rect();
            let hwnd = CreateWindowExW(
                WS_EX_LAYERED | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
                PCWSTR(cls.as_ptr()),
                PCWSTR::null(),
                WS_POPUP,
                vx,
                vy,
                sw,
                sh,
                HWND::default(),
                HMENU::default(),
                hinst,
                None,
            )?;

            DragAcceptFiles(hwnd, true);
            register_raw_mouse_wheel(hwnd);

            let surface = LayeredSurface::new(sw, sh)?;
            let scale = crate::d2d::effective_scale(hwnd);
            surface.set_dpi(96.0 * scale);
            let mut box_states = HashMap::new();
            {
                let g = cfg.lock();
                if g.merged.autohide && !g.merged.locked {
                    box_states.insert(
                        "merged".to_string(),
                        BoxRuntimeState {
                            rolled: true,
                            ..Default::default()
                        },
                    );
                }
                for b in g.pin_boxes() {
                    if b.autohide && !b.locked {
                        box_states.insert(
                            b.id.clone(),
                            BoxRuntimeState {
                                rolled: true,
                                ..Default::default()
                            },
                        );
                    }
                }
            }

            let mut state = Box::new(OverlayState {
                hwnd,
                surface,
                scale,
                virt_x: vx,
                virt_y: vy,
                screen_w: (sw as f32) / scale,
                screen_h: (sh as f32) / scale,
                visible: true,
                cfg,
                pal,
                clipboard,
                on_action,
                desktop_map: HashMap::new(),
                pin_map: HashMap::new(),
                weather: None,
                monitor_snap: MonitorSnapshot::default(),
                box_states,
                date_rt: DatePanelRuntime::default(),
                todo_rt: TodoPanelRuntime::default(),
                monitor_rt: MonitorPanelRuntime::default(),
                note_rts: Vec::new(),
                drag: DragAction::None,
                last_screen_sig: screen_signature(),
                zorder_misses: 0,
                hover_tab: None,
                hovered_tip: None,
                auto_start_enabled: false,
            });

            let ptr = &mut *state as *mut OverlayState;
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, ptr as isize);

            let _ = SetTimer(hwnd, TIMER_ZORDER, 600, None);
            let _ = SetTimer(hwnd, TIMER_MONITOR_AND_PIP, 150, None);
            let _ = SetTimer(hwnd, TIMER_LUMA, 6000, None);
            let _ = SetTimer(hwnd, TIMER_AUTOLOCK, 30_000, None);
            let _ = SetTimer(hwnd, TIMER_SCREEN_GUARD, 2000, None);

            Ok(Self { hwnd, state })
        }
    }

    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    pub fn show(&mut self) {
        self.state.visible = true;
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
        }
        pin_above_desktop(self.hwnd);
        repaint_overlay(&mut self.state);
    }

    pub fn hide(&mut self) {
        self.state.visible = false;
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
    }

    pub fn is_visible(&self) -> bool {
        self.state.visible
    }

    pub fn set_palette(&mut self, pal: Palette) {
        self.state.pal = pal;
        self.repaint();
    }

    pub fn set_auto_start_flag(&mut self, on: bool) {
        self.state.auto_start_enabled = on;
    }

    pub fn set_weather(&mut self, rep: WeatherReport) {
        self.state.weather = Some(rep);
        self.repaint();
    }

    pub fn set_monitor_snapshot(&mut self, snap: MonitorSnapshot) {
        self.state.monitor_snap = snap;
        if self.state.visible {
            repaint_overlay(&mut self.state);
        }
    }

    pub fn refresh_items(&mut self) {
        refresh_items_inner(&mut self.state);
        self.repaint();
    }

    pub fn refresh_luma(&mut self) {
        sample_all_luma(&mut self.state);
        self.repaint();
    }

    pub fn arrange_if_needed(&mut self) {
        arrange_windows(&mut self.state);
        self.repaint();
    }

    pub fn refit_to_screen(&mut self) {
        let (vx, vy, sw, sh) = virtual_screen_rect();
        let scale = crate::d2d::effective_scale(self.hwnd);
        self.state.scale = scale;
        self.state.virt_x = vx;
        self.state.virt_y = vy;
        self.state.screen_w = (sw as f32) / scale;
        self.state.screen_h = (sh as f32) / scale;
        self.state.last_screen_sig = screen_signature();
        let _ = self.state.surface.resize(sw, sh);
        self.state.surface.set_dpi(96.0 * scale);
        unsafe {
            let _ = SetWindowPos(self.hwnd, HWND::default(), vx, vy, sw, sh, SWP_NOZORDER | SWP_NOACTIVATE);
        }
        apply_smart_default_layout(&mut self.state);
        self.repaint();
    }

    pub fn sync_dpi(&mut self) {
        let (vx, vy, sw, sh) = virtual_screen_rect();
        let scale = crate::d2d::effective_scale(self.hwnd);
        self.state.scale = scale;
        self.state.virt_x = vx;
        self.state.virt_y = vy;
        self.state.screen_w = (sw as f32) / scale;
        self.state.screen_h = (sh as f32) / scale;
        self.state.surface.set_dpi(96.0 * scale);
        self.repaint();
    }

    pub fn repaint(&mut self) {
        if self.state.visible {
            repaint_overlay(&mut self.state);
        }
    }

    pub fn show_empty_context_menu_at(&mut self, _sx: i32, _sy: i32) {
        // Desktop empty-area assistant context menu removed per user preference
    }
}

impl Drop for OverlayWindow {
    fn drop(&mut self) {
        unsafe {
            SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0);
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

fn refresh_items_inner(st: &mut OverlayState) {
    let mut cfg = st.cfg.lock();
    let desktop_items = desktop_model::scan_desktop(
        cfg.rules.include_public_desktop,
        cfg.rules.show_hidden,
    );
    st.desktop_map = desktop_model::organize(&mut cfg, &desktop_items);
    st.pin_map.clear();
    let mut pins_pruned = false;
    for b in &mut cfg.boxes {
        if b.is_pin_box() {
            if let Some(ref mut pins) = b.pins {
                let before = pins.len();
                // Automatically remove items that were cut/moved/deleted from an existing local folder
                // (while keeping placeholders if the parent folder itself is currently unmounted/offline).
                pins.retain(|p| {
                    let path = std::path::Path::new(p);
                    if path.exists() {
                        true
                    } else {
                        !path.parent().map_or(false, |par| par.exists())
                    }
                });
                if pins.len() != before {
                    pins_pruned = true;
                }
            }
            let pins = b.pins.as_deref().unwrap_or(&[]);
            let mut items = desktop_model::build_pinned(pins);
            desktop_model::sort_items(&mut items, &b.sort);
            st.pin_map.insert(b.id.clone(), items);
        }
    }
    if pins_pruned {
        let _ = cfg.save(false);
    }
    drop(cfg);

    // Trigger async Shell icon + image thumbnail extraction for visible items
    let hwnd_raw = st.hwnd.0 as isize;
    for list in st.desktop_map.values().chain(st.pin_map.values()) {
        for it in list {
            if !it.missing && icons::try_cached(&it.path, it.is_dir).is_none() {
                icons::request_async(it.path.clone(), it.is_dir, move |_| unsafe {
                    let _ = PostMessageW(
                        HWND(hwnd_raw as *mut _),
                        WM_OVERLAY_REPAINT,
                        WPARAM(0),
                        LPARAM(0),
                    );
                });
            }
            if !it.missing
                && !it.is_dir
                && desktop_model::is_image_file_path(&it.path)
                && icons::try_cached_thumb(&it.path).is_none()
            {
                icons::request_thumb_async(it.path.clone(), move |_| unsafe {
                    let _ = PostMessageW(
                        HWND(hwnd_raw as *mut _),
                        WM_OVERLAY_REPAINT,
                        WPARAM(0),
                        LPARAM(0),
                    );
                });
            }
        }
    }
}

fn sample_all_luma(st: &mut OverlayState) {
    let sw = st.screen_w.max(1.0) as f64;
    let sh = st.screen_h.max(1.0) as f64;
    let sample = |r: RectF| -> f64 {
        if r.w <= 1.0 || r.h <= 1.0 {
            return -1.0;
        }
        wallpaper::region_luma(r.x as f64 / sw, r.y as f64 / sh, r.w as f64 / sw, r.h as f64 / sh)
    };
    for bs in st.box_states.values_mut() {
        bs.adaptive_luma = sample(bs.rect);
    }
    st.date_rt.adaptive_luma = sample(st.date_rt.rect);
    st.todo_rt.adaptive_luma = sample(st.todo_rt.rect);
    st.monitor_rt.adaptive_luma = sample(st.monitor_rt.rect);
    for nr in &mut st.note_rts {
        nr.adaptive_luma = sample(nr.rect);
    }
}

fn arrange_windows(st: &mut OverlayState) {
    let mut cfg = st.cfg.lock();
    let wa_rc = primary_work_area_local(st);
    let sw = st.screen_w.max(400.0);
    let sh = st.screen_h.max(300.0);
    let wa_left = wa_rc.x;
    let wa_top = wa_rc.y;

    let mut occupied: Vec<RectF> = Vec::new();

    // 1. Primary desktop box ("merged") hugs the top-left corner flush (0 gap).
    if cfg.merged.auto_arrange && !(cfg.merged.autohide && !cfg.merged.locked) {
        cfg.merged.x_ratio = (wa_left / sw) as f64;
        cfg.merged.y_ratio = (wa_top / sh) as f64;
    }
    let mut merged_h_for_match = 0.0f32;
    if !(cfg.merged.autohide && !cfg.merged.locked) {
        let (mw, mh) = st
            .box_states
            .get("merged")
            .filter(|b| b.rect.w > 10.0 && b.rect.h > 10.0)
            .map(|b| (b.rect.w, b.rect.h))
            .unwrap_or(((cfg.merged.width as f32).max(240.0), 280.0));
        merged_h_for_match = mh;
        let mx = ((cfg.merged.x_ratio as f32) * sw).clamp(wa_rc.x, (wa_rc.x + wa_rc.w - mw).max(wa_rc.x));
        let my = ((cfg.merged.y_ratio as f32) * sh).clamp(wa_rc.y, (wa_rc.y + wa_rc.h - mh).max(wa_rc.y));
        occupied.push(RectF::new(mx, my, mw, mh));
    }

    // 2. Reserve Date, Todo, Monitor panels, Notes + non-auto-arranged pin boxes so nothing overlaps.
    for r in [st.date_rt.rect, st.todo_rt.rect, st.monitor_rt.rect] {
        if r.w > 10.0 && r.h > 10.0 {
            occupied.push(r);
        }
    }
    for nr in &st.note_rts {
        if nr.rect.w > 10.0 && nr.rect.h > 10.0 {
            occupied.push(nr.rect);
        }
    }
    for b in &cfg.boxes {
        if !b.is_pin_box() || b.auto_arrange || (b.autohide && !b.locked) {
            continue;
        }
        let (bw, bh) = st
            .box_states
            .get(&b.id)
            .filter(|r| r.rect.w > 10.0 && r.rect.h > 10.0)
            .map(|r| (r.rect.w, r.rect.h))
            .unwrap_or(((b.width as f32).max(160.0), 220.0));
        let bx = ((b.x_ratio as f32) * sw).clamp(wa_rc.x, (wa_rc.x + wa_rc.w - bw).max(wa_rc.x));
        let by = ((b.y_ratio as f32) * sh).clamp(wa_rc.y, (wa_rc.y + wa_rc.h - bh).max(wa_rc.y));
        occupied.push(RectF::new(bx, by, bw, bh));
    }

    // 3. Place every auto-arranged secondary box in a verified non-overlapping slot (never top-left).
    //    If there is no room on the desktop, auto-dock & roll it up to the top edge.
    let mut rolled_ids: Vec<String> = Vec::new();
    for b in &mut cfg.boxes {
        if !b.is_pin_box() || !b.auto_arrange || (b.autohide && !b.locked) {
            continue;
        }
        let (bw, mut bh) = st
            .box_states
            .get(&b.id)
            .filter(|r| r.rect.w > 10.0 && r.rect.h > 10.0)
            .map(|r| (r.rect.w, r.rect.h))
            .unwrap_or(((b.width as f32).max(160.0), 220.0));
        if merged_h_for_match >= 120.0 && b.height < 80.0 {
            bh = merged_h_for_match;
        }
        if let Some((nx, ny)) = overlay_widgets::try_find_non_overlapping_box_pos(bw, bh, wa_rc, &occupied) {
            if merged_h_for_match >= 120.0 && (ny - wa_top).abs() < 4.0 {
                b.height = merged_h_for_match as f64;
            }
            b.x_ratio = (nx / sw).clamp(0.0, 0.92) as f64;
            b.y_ratio = (ny / sh).clamp(0.0, 0.92) as f64;
            occupied.push(RectF::new(nx, ny, bw, bh));
        } else {
            let docked_rc = dock_roll_non_overlapping(b, wa_rc, sw, &occupied);
            occupied.push(docked_rc);
            rolled_ids.push(b.id.clone());
        }
    }
    let _ = cfg.save(false);
    drop(cfg);
    for id in rolled_ids {
        if let Some(bs) = st.box_states.get_mut(&id) {
            bs.rolled = true;
            bs.left_at = None;
        }
    }
}

/// Docks `spec` to the top edge (`autohide = true, y_ratio = 0.0`) at an X slot that avoids
/// overlapping any existing box or panel (`occupied`), shrinking its width down to 140px if needed.
fn dock_roll_non_overlapping(spec: &mut BoxSpec, wa_rc: RectF, sw: f32, occupied: &[RectF]) -> RectF {
    spec.autohide = true;
    if spec.y_before_dock.is_none() {
        spec.y_before_dock = Some(spec.y_ratio);
    }
    spec.y_ratio = 0.0;

    let orig_w = (spec.width as f32).clamp(140.0, (wa_rc.w - 32.0).max(140.0));
    let mut candidates_w = vec![
        orig_w,
        (orig_w * 0.80).max(140.0),
        (orig_w * 0.65).max(140.0),
        140.0,
    ];
    candidates_w.dedup_by(|a, b| (*a - *b).abs() < 4.0);

    let min_x = wa_rc.x + 12.0;
    let strip_y = wa_rc.y;
    let strip_h = 24.0f32;
    for cw in candidates_w {
        let max_x = (wa_rc.x + wa_rc.w - 12.0 - cw).max(min_x);
        let mut xs = vec![min_x];
        for o in occupied {
            let rx = o.x + o.w + 8.0;
            if rx >= min_x && rx <= max_x {
                xs.push(rx);
            }
        }
        let mut gx = min_x;
        while gx <= max_x {
            xs.push(gx);
            gx += 20.0;
        }
        xs.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        xs.dedup_by(|a, b| (*a - *b).abs() < 1.0);

        for cx in xs {
            let cand = RectF::new(cx, strip_y, cw, strip_h);
            if !occupied
                .iter()
                .any(|o| overlay_widgets::rects_overlap_with_gap(cand, *o, 4.0))
            {
                spec.width = cw as f64;
                spec.x_ratio = (cx / sw).clamp(0.0, 0.94) as f64;
                return RectF::new(cx, strip_y, cw, overlay_widgets::BOX_ROLL_H);
            }
        }
    }

    // Extreme fallback: narrowest strip on the rightmost free edge
    let cw = 140.0f32;
    let cx = (wa_rc.x + wa_rc.w - 12.0 - cw).max(min_x);
    spec.width = cw as f64;
    spec.x_ratio = (cx / sw).clamp(0.0, 0.94) as f64;
    RectF::new(cx, strip_y, cw, overlay_widgets::BOX_ROLL_H)
}

/// Resolves overlaps after a user manually moves or resizes `moved_bid`.
/// Conflicting unlocked boxes are pushed away to non-overlapping positions; if the desktop has
/// no free space, the displaced box auto-docks & rolls up to the top edge.
fn resolve_box_overlaps(st: &mut OverlayState, moved_bid: &str) {
    let wa_rc = primary_work_area_local(st);
    let sw = st.screen_w.max(400.0);
    let sh = st.screen_h.max(300.0);

    let box_rect_for = |spec: &BoxSpec, id: &str| -> RectF {
        let (bw, bh) = st
            .box_states
            .get(id)
            .filter(|r| r.rect.w > 10.0 && r.rect.h > 10.0)
            .map(|r| (r.rect.w, r.rect.h))
            .unwrap_or(((spec.width as f32).max(160.0), 220.0));
        let bx = ((spec.x_ratio as f32) * sw).clamp(wa_rc.x, (wa_rc.x + wa_rc.w - bw).max(wa_rc.x));
        let by = ((spec.y_ratio as f32) * sh).clamp(wa_rc.y, (wa_rc.y + wa_rc.h - bh).max(wa_rc.y));
        RectF::new(bx, by, bw, bh)
    };

    let mut cfg = st.cfg.lock();
    let mut occupied: Vec<RectF> = Vec::new();
    for r in [st.date_rt.rect, st.todo_rt.rect, st.monitor_rt.rect] {
        if r.w > 10.0 && r.h > 10.0 {
            occupied.push(r);
        }
    }
    for nr in &st.note_rts {
        if nr.rect.w > 10.0 && nr.rect.h > 10.0 {
            occupied.push(nr.rect);
        }
    }

    // Reserve locked boxes first (they cannot move)
    if cfg.merged.locked {
        occupied.push(box_rect_for(&cfg.merged, "merged"));
    }
    for b in &cfg.boxes {
        if b.is_pin_box() && b.locked {
            occupied.push(box_rect_for(b, &b.id));
        }
    }

    let mut rolled_ids: Vec<String> = Vec::new();

    // Helper to keep or relocate a single box against `occupied`
    let place_or_roll = |spec: &mut BoxSpec, id: &str, occupied: &mut Vec<RectF>, rolled: &mut Vec<String>| {
        if spec.locked || spec.autohide {
            return;
        }
        let cur = box_rect_for(spec, id);
        let collides = occupied
            .iter()
            .any(|o| overlay_widgets::rects_overlap_with_gap(cur, *o, 4.0));
        if !collides {
            occupied.push(cur);
            return;
        }
        if let Some((nx, ny)) = overlay_widgets::try_find_non_overlapping_box_pos(cur.w, cur.h, wa_rc, occupied) {
            spec.x_ratio = (nx / sw).clamp(0.0, 0.92) as f64;
            spec.y_ratio = (ny / sh).clamp(0.0, 0.92) as f64;
            occupied.push(RectF::new(nx, ny, cur.w, cur.h));
        } else {
            let docked_rc = dock_roll_non_overlapping(spec, wa_rc, sw, occupied);
            occupied.push(docked_rc);
            rolled.push(id.to_string());
        }
    };

    // Priority 1: Keep the box the user just moved/resized where they put it (unless it collides with a locked box/panel)
    if moved_bid == "merged" {
        let mut m_copy = cfg.merged.clone();
        place_or_roll(&mut m_copy, "merged", &mut occupied, &mut rolled_ids);
        cfg.merged = m_copy;
    } else if let Some(b) = cfg.boxes.iter_mut().find(|b| b.id == moved_bid) {
        let id = b.id.clone();
        place_or_roll(b, &id, &mut occupied, &mut rolled_ids);
    }

    // Priority 2: Push away any other unlocked boxes that now overlap
    if moved_bid != "merged" {
        let mut m_copy = cfg.merged.clone();
        place_or_roll(&mut m_copy, "merged", &mut occupied, &mut rolled_ids);
        cfg.merged = m_copy;
    }
    for b in &mut cfg.boxes {
        if !b.is_pin_box() || b.id == moved_bid {
            continue;
        }
        let id = b.id.clone();
        place_or_roll(b, &id, &mut occupied, &mut rolled_ids);
    }

    let _ = cfg.save(false);
    drop(cfg);
    for id in rolled_ids {
        if let Some(bs) = st.box_states.get_mut(&id) {
            bs.rolled = true;
            bs.left_at = None;
        }
    }
}

fn primary_work_area_local(st: &OverlayState) -> RectF {
    let wa = work_area();
    let sc = st.scale.max(0.5);
    let left = ((wa.left - st.virt_x) as f32) / sc;
    let top = ((wa.top - st.virt_y) as f32) / sc;
    let right = ((wa.right - st.virt_x) as f32) / sc;
    let bottom = ((wa.bottom - st.virt_y) as f32) / sc;
    RectF::new(left, top, (right - left).max(320.0), (bottom - top).max(240.0))
}

fn current_note_coords() -> Vec<(String, f64, f64)> {
    note_store::all()
        .into_iter()
        .map(|n| (n.id, n.x_ratio, n.y_ratio))
        .collect()
}

fn restore_note_coords(saved: &std::collections::HashMap<String, (f64, f64)>) {
    if saved.is_empty() {
        return;
    }
    for n in note_store::all() {
        if let Some(&(xr, yr)) = saved.get(&n.id) {
            note_store::update_geometry(&n.id, xr, yr, n.width, n.height, n.folded, n.display_height);
        }
    }
}

fn handle_screen_change(st: &mut OverlayState, new_sig: String) {
    let (vx, vy, sw, sh) = virtual_screen_rect();
    let scale = crate::d2d::effective_scale(st.hwnd);
    st.last_screen_sig = new_sig.clone();
    st.scale = scale;
    st.virt_x = vx;
    st.virt_y = vy;
    st.screen_w = (sw as f32) / scale;
    st.screen_h = (sh as f32) / scale;
    let _ = st.surface.resize(sw, sh);
    st.surface.set_dpi(96.0 * scale);
    unsafe {
        let _ = SetWindowPos(st.hwnd, HWND::default(), vx, vy, sw, sh, SWP_NOZORDER | SWP_NOACTIVATE);
    }

    // If the user already has a saved layout profile for this resolution (e.g. returning from a
    // 2K fullscreen game back to 4K), restore it verbatim; otherwise NEVER overwrite saved coords
    // — anchored widgets and non-destructive render clamping will adapt cleanly without data loss.
    let restored_notes = {
        let mut cfg = st.cfg.lock();
        cfg.apply_layout_profile(&new_sig)
    };
    if let Some(notes_map) = restored_notes {
        restore_note_coords(&notes_map);
    }
    repaint_overlay(st);
}

/// Arranges all desktop components cleanly into a collision-free four-corner layout:
/// - Top-Left: Desktop main box (+ custom pin boxes below)
/// - Top-Right waterfall: Date/Weather -> Todo -> Visible Notes (overflowing notes shift to a left sub-column)
/// - Bottom-Right: Resource Monitor (strictly above taskbar)
/// Automatically tightens spacing/scale on small displays so panels never overlap.
fn apply_smart_default_layout(st: &mut OverlayState) {
    let wa = primary_work_area_local(st);
    let sw = st.screen_w.max(400.0);
    let sh = st.screen_h.max(300.0);
    let wa_left = wa.x;
    let wa_top = wa.y;
    let wa_right = wa.x + wa.w;
    let wa_bottom = wa.y + wa.h;
    let wa_h = wa.h;
    let wa_w = wa.w;

    let mut pad = 14.0f32;
    let mut gap = 12.0f32;

    let mut cfg = st.cfg.lock();

    // Estimate initial heights of Right-Column widgets: Date/Weather + Todo + Monitor
    let todo_count = todo_store::recent(cfg.todos.max_items as usize).len().max(1);
    let est_todo_h = |c: &AppConfig| -> f32 {
        if !c.todos.panel_visible {
            return 0.0;
        }
        if c.todos.folded {
            52.0
        } else {
            (24.0 + 28.0 + 6.0 + (todo_count as f32) * 27.0 + 18.0).min(wa_h * 0.36)
        }
    };

    let (mut dw, mut dh) = if cfg.datetime.enabled {
        overlay_widgets::date_panel_size(&cfg)
    } else {
        (0.0, 0.0)
    };
    let mut th = est_todo_h(&cfg);
    let tw = if cfg.todos.panel_visible {
        cfg.todos.width.clamp(220.0, 520.0) as f32
    } else {
        0.0
    };
    let (mut mw, mut mh) = if cfg.monitor.enabled && !cfg.monitor.enabled_module_ids().is_empty() {
        overlay_widgets::monitor_panel_size(&cfg, &st.monitor_snap)
    } else {
        (0.0, 0.0)
    };

    let right_stack_h = |dh: f32, th: f32, mh: f32, p: f32, g: f32| -> f32 {
        let mut h = p * 2.0;
        let mut n = 0;
        for v in [dh, th, mh] {
            if v > 0.0 {
                if n > 0 {
                    h += g;
                }
                h += v;
                n += 1;
            }
        }
        h
    };

    // Step 1: tighten spacing if tight vertically
    if right_stack_h(dh, th, mh, pad, gap) > wa_h {
        pad = 10.0;
        gap = 8.0;
    }

    // Step 2: if Date + Todo + Monitor still exceed vertical work area, gently scale Date & Monitor
    let needed = right_stack_h(dh, th, mh, pad, gap);
    if needed > wa_h && (dh + mh) > 1.0 {
        let fixed = pad * 2.0 + gap * 2.0 + th;
        let avail_scalable = (wa_h - fixed).max(160.0);
        let factor = (avail_scalable / (dh + mh)).clamp(0.78, 1.0) as f64;
        if cfg.datetime.enabled {
            cfg.datetime.scale = ((cfg.datetime.scale * factor).clamp(0.8, 2.4) * 20.0).round() / 20.0;
            let sz = overlay_widgets::date_panel_size(&cfg);
            dw = sz.0;
            dh = sz.1;
        }
        if cfg.monitor.enabled && !cfg.monitor.enabled_module_ids().is_empty() {
            cfg.monitor.scale = ((cfg.monitor.scale * factor).clamp(0.75, 2.4) * 20.0).round() / 20.0;
            let sz = overlay_widgets::monitor_panel_size(&cfg, &st.monitor_snap);
            mw = sz.0;
            mh = sz.1;
        }
    }

    // Place Right-Column top-down: Date/Weather (top-right) -> Todo (below Date)
    let mut right_top_y = wa_top + pad;
    if cfg.datetime.enabled {
        let dx = (wa_right - dw - pad).max(wa_left);
        cfg.datetime.anchor = "tr".to_string();
        cfg.datetime.margin_x = pad as f64;
        cfg.datetime.margin_y = pad as f64;
        cfg.datetime.x_ratio = (dx / sw).clamp(0.0, 0.96) as f64;
        cfg.datetime.y_ratio = (right_top_y / sh).clamp(0.0, 0.96) as f64;
        right_top_y += dh + gap;
    }

    if cfg.todos.panel_visible {
        let tx = (wa_right - tw - pad).max(wa_left);
        let top_margin = (right_top_y - wa_top).max(pad);
        cfg.todos.anchor = "tr".to_string();
        cfg.todos.margin_x = pad as f64;
        cfg.todos.margin_y = top_margin as f64;
        cfg.todos.x_ratio = (tx / sw).clamp(0.0, 0.96) as f64;
        cfg.todos.y_ratio = (right_top_y / sh).clamp(0.0, 0.96) as f64;
        th = est_todo_h(&cfg);
        right_top_y += th + gap;
    }

    // Place Monitor at Bottom-Right (strictly above taskbar)
    let mon_top_y = if cfg.monitor.enabled && !cfg.monitor.enabled_module_ids().is_empty() {
        let mx = (wa_right - mw - pad).max(wa_left);
        let my = (wa_bottom - mh - pad).max(wa_top);
        cfg.monitor.anchor = "br".to_string();
        cfg.monitor.margin_x = pad as f64;
        cfg.monitor.margin_y = pad as f64;
        cfg.monitor.x_ratio = (mx / sw).clamp(0.0, 0.96) as f64;
        cfg.monitor.y_ratio = (my / sh).clamp(0.0, 0.96) as f64;
        my
    } else {
        wa_bottom - pad
    };

    // Place Visible Notes below Todo on the right column; if space before Monitor is insufficient,
    // spill notes cleanly into a secondary column to the left of Date/Todo so nothing overlaps.
    let right_col_w = dw.max(tw).max(mw);
    let mut right_zone_left = (wa_right - right_col_w - pad).max(wa_left);
    if cfg.notes.visible {
        let vis_notes = note_store::visible_notes();
        let mut ny = right_top_y;
        let mut in_spill_col = false;
        let mut spill_y = wa_top + pad;
        for note in vis_notes {
            let nw = note.width.clamp(168.0, 420.0) as f32;
            let nh = if note.folded {
                34.0
            } else {
                note.display_height.max(note.height).clamp(74.0, 360.0) as f32
            };
            let (nx, target_y) = if !in_spill_col && (ny + nh + gap <= mon_top_y) {
                let y = ny;
                ny += nh + gap;
                ((wa_right - nw - pad).max(wa_left), y)
            } else {
                in_spill_col = true;
                let col_x = (wa_right - right_col_w - pad - gap - nw).max(wa_left + pad);
                right_zone_left = right_zone_left.min(col_x);
                let y = if spill_y + nh <= wa_bottom - pad {
                    let cur = spill_y;
                    spill_y += nh + gap;
                    cur
                } else {
                    (wa_bottom - nh - pad).max(wa_top + pad)
                };
                (col_x, y)
            };
            note_store::update_geometry(
                &note.id,
                (nx / sw).clamp(0.0, 0.96) as f64,
                (target_y / sh).clamp(0.0, 0.96) as f64,
                note.width,
                note.height,
                note.folded,
                note.display_height,
            );
        }
    }

    // Place Desktop Main Box at Top-Left, ensuring it does not collide horizontally with right widgets
    let safe_left_w = (right_zone_left - (wa_left + pad) - gap)
        .max(260.0)
        .min((wa_w - pad * 2.0).max(260.0)) as f64;
    if cfg.merged.width > safe_left_w {
        cfg.merged.width = safe_left_w;
    }
    cfg.merged.x_ratio = ((wa_left + pad) / sw).clamp(0.0, 0.90) as f64;
    cfg.merged.y_ratio = ((wa_top + pad) / sh).clamp(0.0, 0.90) as f64;

    // Place Custom Pin Boxes cleanly below the Main Box without overlapping right column or taskbar
    let merged_h = st
        .box_states
        .get("merged")
        .map(|r| r.rect.h)
        .unwrap_or(280.0)
        .max(120.0);
    let merged_w_f32 = cfg.merged.width as f32;
    let mut pin_x = wa_left + pad;
    let mut pin_y = wa_top + pad + merged_h + gap;
    for b in &mut cfg.boxes {
        if !b.is_pin_box() || (b.autohide && !b.locked) {
            continue;
        }
        if b.width > safe_left_w {
            b.width = safe_left_w;
        }
        let bw = b.width as f32;
        let bh = st.box_states.get(&b.id).map(|r| r.rect.h).unwrap_or(200.0).max(80.0);
        if pin_y + bh > wa_bottom - pad {
            pin_y = wa_top + pad;
            let next_x = pin_x + merged_w_f32 + gap;
            if next_x + bw <= right_zone_left - gap {
                pin_x = next_x;
            }
        }
        b.x_ratio = (pin_x / sw).clamp(0.0, 0.95) as f64;
        b.y_ratio = (pin_y / sh).clamp(0.0, 0.95) as f64;
        pin_y += bh + gap;
    }

    cfg.layout_reset = false;
    cfg.first_run = false;
    let notes_snap = current_note_coords();
    cfg.capture_layout_profile(&st.last_screen_sig, &notes_snap);
    let _ = cfg.save(false);
}

fn apply_corner_dock_if_needed(st: &mut OverlayState) {
    let need_smart_reset = {
        let cfg = st.cfg.lock();
        cfg.layout_reset || cfg.first_run
    };
    if need_smart_reset {
        apply_smart_default_layout(st);
        return;
    }

    // Record initial native resolution profile once without mutating any user coordinates,
    // so switching into a lower-resolution fullscreen game and back restores 100% verbatim.
    let sig = st.last_screen_sig.clone();
    if !sig.is_empty() {
        let has_profile = st.cfg.lock().layout_profiles.contains_key(&sig);
        if !has_profile {
            let notes_snap = current_note_coords();
            let mut cfg = st.cfg.lock();
            cfg.capture_layout_profile(&sig, &notes_snap);
            let _ = cfg.save(false);
        }
    }
}

fn repaint_overlay(st: &mut OverlayState) {
    if !st.visible {
        return;
    }
    let live_scale = crate::d2d::effective_scale(st.hwnd);
    if (live_scale - st.scale).abs() > 0.005 {
        let (vx, vy, sw, sh) = virtual_screen_rect();
        st.scale = live_scale;
        st.virt_x = vx;
        st.virt_y = vy;
        st.screen_w = (sw as f32) / live_scale;
        st.screen_h = (sh as f32) / live_scale;
        let _ = st.surface.resize(sw, sh);
        st.surface.set_dpi(96.0 * live_scale);
    }
    apply_corner_dock_if_needed(st);
    let Ok(rt) = st.surface.begin_draw() else {
        return;
    };
    let p = Painter::new(&rt);
    let cfg = st.cfg.lock().clone();
    let pal = st.pal;
    let sw = st.screen_w;
    let sh = st.screen_h;

    // 1. Merged organizer box
    let tabs: Vec<&BoxSpec> = cfg.tab_boxes();
    let active_items = st
        .desktop_map
        .get(&cfg.merged.active_tab)
        .map(|v| v.as_slice())
        .unwrap_or(&[]);
    {
        let bs = st.box_states.entry("merged".to_string()).or_default();
        overlay_widgets::draw_grid_box(
            &p,
            &cfg,
            &pal,
            &cfg.merged,
            true,
            &tabs,
            active_items,
            bs,
            sw,
            sh,
        );
    }

    // 2. Pin boxes (inherit main box's adaptive_luma so all boxes keep consistent text contrast)
    let merged_luma = st.box_states.get("merged").map(|b| b.adaptive_luma).unwrap_or(-1.0);
    for pb in cfg.pin_boxes() {
        let items = st
            .pin_map
            .get(&pb.id)
            .map(|v| v.as_slice())
            .unwrap_or(&[]);
        if pb.hide_when_empty && items.is_empty() {
            continue;
        }
        let bs = st.box_states.entry(pb.id.clone()).or_default();
        if merged_luma >= 0.0 {
            bs.adaptive_luma = merged_luma;
        } else if bs.adaptive_luma < 0.0 {
            bs.adaptive_luma = wallpaper::region_luma(pb.x_ratio, pb.y_ratio, 0.16, 0.24);
        }
        overlay_widgets::draw_grid_box(&p, &cfg, &pal, pb, false, &[], items, bs, sw, sh);
    }

    // 3. Date & Weather panel
    let wa_local = primary_work_area_local(st);
    let pending_todos = todo_store::pending_count();
    overlay_widgets::draw_date_weather_panel(
        &p,
        &cfg,
        &pal,
        st.weather.as_ref(),
        pending_todos,
        &mut st.date_rt,
        sw,
        sh,
        wa_local,
    );

    // 4. Todo panel
    let todos = todo_store::recent(cfg.todos.max_items as usize);
    let date_rc_opt = if cfg.datetime.enabled { Some(st.date_rt.rect) } else { None };
    overlay_widgets::draw_todo_panel(&p, &cfg, &pal, &todos, &mut st.todo_rt, date_rc_opt, sw, sh, wa_local);

    // 5. Hardware Monitor panel
    overlay_widgets::draw_monitor_panel(
        &p,
        &cfg,
        &pal,
        &st.monitor_snap,
        &mut st.monitor_rt,
        sw,
        sh,
        wa_local,
    );

    // 6. Sticky Notes
    st.note_rts.clear();
    if cfg.notes.visible {
        let locked = note_store::has_password() && !note_store::is_unlocked();
        let locked_w = note_store::locked_width() as f32;
        let notes = note_store::visible_notes();
        for note in &notes {
            let luma = wallpaper::region_luma(note.x_ratio, note.y_ratio, 0.12, 0.14);
            let nr = overlay_widgets::draw_note_card(
                &p, &cfg, &pal, note, locked, locked_w, sw, sh, luma,
            );
            st.note_rts.push(nr);
        }
    }

    // 6b. Upcoming reminder 5-minute corner countdown badge
    let countdowns = do_services::reminders::latest_countdowns();
    overlay_widgets::draw_reminder_countdown_badge(&p, &cfg, &pal, &countdowns, wa_local);

    // 7. Floating hover tooltip (topmost layer)
    if let Some((anchor, tip)) = &st.hovered_tip {
        let (tw, _) = crate::d2d::measure_text(tip, 11.5, crate::d2d::FontWeight::Normal, 320.0);
        let box_w = (tw + 16.0).max(52.0);
        let box_h = 24.0;
        let tx = (anchor.x + (anchor.w - box_w) * 0.5).clamp(6.0, (sw - box_w - 6.0).max(6.0));
        let ty = if anchor.y >= box_h + 10.0 {
            anchor.y - box_h - 6.0
        } else {
            anchor.y + anchor.h + 6.0
        };
        p.fill_rounded_rect(tx, ty, box_w, box_h, 5.0, do_core::palette::Rgba::argb(236, 24, 28, 36));
        p.stroke_rounded_rect(tx, ty, box_w, box_h, 5.0, do_core::palette::Rgba::argb(95, 255, 255, 255), 0.9, false);
        p.draw_text(
            tip,
            tx + 8.0,
            ty,
            box_w - 16.0,
            box_h,
            11.5,
            crate::d2d::FontWeight::Normal,
            do_core::palette::Rgba::rgb(244, 247, 252),
            crate::d2d::TextAlign::Center,
            true,
            false,
        );
    }

    let _ = st.surface.end_and_present(st.hwnd, st.virt_x, st.virt_y);
}

unsafe extern "system" fn overlay_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut OverlayState;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let st = &mut *ptr;

    match msg {
        WM_OVERLAY_REPAINT => {
            repaint_overlay(st);
            return LRESULT(0);
        }
        WM_OVERLAY_DESKTOP_RCLICK => {
            return LRESULT(0);
        }
        WM_DISPLAYCHANGE | 0x02E0 /* WM_DPICHANGED */ => {
            let sig = screen_signature();
            handle_screen_change(st, sig);
            return LRESULT(0);
        }
        WM_TIMER => {
            match wparam.0 {
                TIMER_ZORDER => {
                    if st.visible {
                        // Guard across Windows Virtual Desktop switches: keep toolwindow visible & pinned
                        if !windows::Win32::UI::WindowsAndMessaging::IsWindowVisible(hwnd).as_bool() {
                            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                            repaint_overlay(st);
                        }
                        if pin_above_desktop(hwnd) {
                            st.zorder_misses = 0;
                        } else {
                            st.zorder_misses += 1;
                            if st.zorder_misses >= 5 {
                                native::desktop_layer_invalidate();
                                st.zorder_misses = 0;
                            }
                        }
                    }
                }
                TIMER_MONITOR_AND_PIP => {
                    let mut dirty = false;
                    for bs in st.box_states.values_mut() {
                        if bs.scroll_pip_alpha > 0.01 {
                            bs.scroll_pip_alpha = (bs.scroll_pip_alpha - 0.14).max(0.0);
                            dirty = true;
                        }
                    }
                    // Hover tab switch dwell (90ms)
                    if let Some((tab_id, since)) = st.hover_tab.clone() {
                        if since.elapsed() >= Duration::from_millis(90) {
                            st.hover_tab = None;
                            let mut cfg = st.cfg.lock();
                            if cfg.merged.tab_hover && cfg.merged.active_tab != tab_id {
                                cfg.merged.active_tab = tab_id;
                                let _ = cfg.save(false);
                                dirty = true;
                            }
                        }
                    }
                    // Auto-hide hover expansion / leave-to-roll watchdog (works even when cursor is over transparent desktop)
                    if st.visible && matches!(st.drag, DragAction::None) {
                        let pt = native::cursor_pos();
                        let px = ((pt.x - st.virt_x) as f32) / st.scale;
                        let py = ((pt.y - st.virt_y) as f32) / st.scale;
                        let autohide_ids: Vec<(String, bool)> = {
                            let cfg = st.cfg.lock();
                            let mut v = vec![("merged".to_string(), cfg.merged.autohide && !cfg.merged.locked)];
                            for b in cfg.pin_boxes() {
                                v.push((b.id.clone(), b.autohide && !b.locked));
                            }
                            v
                        };
                        for (id, ah) in autohide_ids {
                            if !ah {
                                continue;
                            }
                            if let Some(bs) = st.box_states.get_mut(&id) {
                                let inside = if bs.rolled {
                                    px >= bs.rect.x
                                        && px <= bs.rect.x + bs.rect.w
                                        && py >= 0.0
                                        && py <= 14.0
                                } else {
                                    bs.rect.contains(px, py)
                                };
                                if inside {
                                    bs.left_at = None;
                                    if bs.rolled {
                                        bs.rolled = false;
                                        dirty = true;
                                    }
                                } else if !bs.rolled {
                                    let since = bs.left_at.get_or_insert_with(Instant::now);
                                    if since.elapsed() >= Duration::from_millis(450) {
                                        bs.left_at = None;
                                        bs.rolled = true;
                                        bs.hovered_title_btn = None;
                                        bs.hovered_tile = None;
                                        st.hovered_tip = None;
                                        dirty = true;
                                    }
                                }
                            }
                        }
                    }
                    if dirty {
                        repaint_overlay(st);
                    }
                }
                TIMER_LUMA => {
                    if st.visible {
                        sample_all_luma(st);
                        repaint_overlay(st);
                    }
                }
                TIMER_AUTOLOCK => {
                    let mins = st.cfg.lock().notes.auto_lock_minutes;
                    if mins > 0 && note_store::has_password() && note_store::is_unlocked() {
                        if native::idle_time_ms() >= (mins as u64) * 60_000 {
                            note_store::lock();
                            repaint_overlay(st);
                        }
                    }
                }
                TIMER_SCREEN_GUARD => {
                    let sig = screen_signature();
                    let live_scale = crate::d2d::effective_scale(hwnd);
                    if sig != st.last_screen_sig || (live_scale - st.scale).abs() > 0.005 {
                        handle_screen_change(st, sig);
                    }
                }
                _ => {}
            }
            return LRESULT(0);
        }
        WM_INPUT => {
            if st.visible {
                if let Some(delta) = read_raw_wheel_delta(lparam) {
                    let pt = native::cursor_pos();
                    let px = ((pt.x - st.virt_x) as f32) / st.scale;
                    let py = ((pt.y - st.virt_y) as f32) / st.scale;
                    let lines = -(delta as f32 / 120.0);
                    if st.todo_rt.rect.contains(px, py) && st.todo_rt.max_scroll > 0.0 {
                        st.todo_rt.scroll_y =
                            (st.todo_rt.scroll_y + lines * 54.0).clamp(0.0, st.todo_rt.max_scroll);
                        repaint_overlay(st);
                    } else {
                        let (isz, isc, gap_y, hovered_view_mode) = {
                            let g = st.cfg.lock();
                            let hovered_bid = st
                                .box_states
                                .iter()
                                .find(|(_, bs)| bs.rect.contains(px, py) && bs.max_scroll > 0.0)
                                .map(|(id, _)| id.clone());
                            let mode = hovered_bid
                                .as_deref()
                                .map(|id| g.box_view_mode(id))
                                .unwrap_or(BoxViewMode::Tiles);
                            (
                                g.appearance.icon_size,
                                g.appearance.icon_scale,
                                g.appearance.icon_gap_y.clamp(0, 32) as f32,
                                mode,
                            )
                        };
                        let step = match hovered_view_mode {
                            BoxViewMode::Details => overlay_widgets::DETAILS_ROW_H * 2.0,
                            BoxViewMode::Preview => {
                                let (_, _, ch) = overlay_widgets::preview_tile_metrics(isz, isc);
                                ch + gap_y
                            }
                            BoxViewMode::Tiles => {
                                let (_, _, tile_h) = overlay_widgets::tile_metrics(isz, isc);
                                tile_h + gap_y
                            }
                        };
                        for bs in st.box_states.values_mut() {
                            if bs.rect.contains(px, py) && bs.max_scroll > 0.0 {
                                bs.scroll_y = (bs.scroll_y + lines * step).clamp(0.0, bs.max_scroll);
                                bs.scroll_pip_alpha = 1.0;
                                repaint_overlay(st);
                                break;
                            }
                        }
                    }
                }
            }
            return LRESULT(0);
        }
        WM_DROPFILES => {
            let hdrop = HDROP(wparam.0 as *mut _);
            let pt = native::cursor_pos();
            let px = ((pt.x - st.virt_x) as f32) / st.scale;
            let py = ((pt.y - st.virt_y) as f32) / st.scale;
            let count = DragQueryFileW(hdrop, u32::MAX, None);
            let mut dropped = Vec::new();
            for i in 0..count {
                let len = DragQueryFileW(hdrop, i, None);
                if len > 0 {
                    let mut buf = vec![0u16; (len + 1) as usize];
                    DragQueryFileW(hdrop, i, Some(&mut buf));
                    dropped.push(String::from_utf16_lossy(&buf[..len as usize]));
                }
            }
            DragFinish(hdrop);

            // External CF_HDROP accepted by unlocked pin boxes
            let target_pin = st
                .box_states
                .iter()
                .find(|(id, bs)| *id != "merged" && bs.rect.contains(px, py))
                .map(|(id, _)| id.clone());
            if let Some(pid) = target_pin {
                let mut changed = false;
                {
                    let mut cfg = st.cfg.lock();
                    if let Some(b) = cfg.boxes.iter_mut().find(|b| b.id == pid && b.is_pin_box() && !b.locked) {
                        let pins = b.pins.get_or_insert_with(Vec::new);
                        for p in dropped {
                            if !pins.iter().any(|x| x.eq_ignore_ascii_case(&p)) {
                                pins.push(p);
                                changed = true;
                            }
                        }
                        if changed {
                            let _ = cfg.save(false);
                        }
                    }
                }
                if changed {
                    refresh_items_inner(st);
                    repaint_overlay(st);
                }
            }
            return LRESULT(0);
        }
        WM_LBUTTONDOWN => {
            let x = ((lparam.0 & 0xFFFF) as i16 as f32) / st.scale;
            let y = (((lparam.0 >> 16) & 0xFFFF) as i16 as f32) / st.scale;
            on_lbutton_down(st, x, y);
            return LRESULT(0);
        }
        WM_MOUSEMOVE => {
            let x = ((lparam.0 & 0xFFFF) as i16 as f32) / st.scale;
            let y = (((lparam.0 >> 16) & 0xFFFF) as i16 as f32) / st.scale;
            on_mouse_move(st, x, y);
            return LRESULT(0);
        }
        WM_LBUTTONUP => {
            let x = ((lparam.0 & 0xFFFF) as i16 as f32) / st.scale;
            let y = (((lparam.0 >> 16) & 0xFFFF) as i16 as f32) / st.scale;
            on_lbutton_up(st, x, y);
            return LRESULT(0);
        }
        WM_LBUTTONDBLCLK => {
            let x = ((lparam.0 & 0xFFFF) as i16 as f32) / st.scale;
            let y = (((lparam.0 >> 16) & 0xFFFF) as i16 as f32) / st.scale;
            on_lbutton_dblclk(st, x, y);
            return LRESULT(0);
        }
        WM_RBUTTONUP => {
            let x = ((lparam.0 & 0xFFFF) as i16 as f32) / st.scale;
            let y = (((lparam.0 >> 16) & 0xFFFF) as i16 as f32) / st.scale;
            on_rbutton_up(st, x, y);
            return LRESULT(0);
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

fn on_lbutton_down(st: &mut OverlayState, x: f32, y: f32) {
    // 1. Sticky notes (top layer)
    let locked = note_store::has_password() && !note_store::is_unlocked();
    for nr in st.note_rts.clone().into_iter().rev() {
        if nr.rect.contains(x, y) {
            if locked {
                // Top 34px header strip moves the locked note; clicking anywhere below unlocks it.
                if y <= nr.rect.y + 34.0 {
                    st.drag = DragAction::MoveNote {
                        id: nr.id,
                        sx: x,
                        sy: y,
                        ox: nr.rect.x,
                        oy: nr.rect.y,
                    };
                    unsafe { SetCapture(st.hwnd); }
                    return;
                }
                let _ = dialogs::unlock_notes_interactive(st.hwnd);
                pin_above_desktop(st.hwnd);
                repaint_overlay(st);
                return;
            }
            if nr.add_rect.contains(x, y) {
                create_new_note(st);
                return;
            }
            if nr.fold_rect.contains(x, y) {
                if let Some(mut n) = note_store::all().into_iter().find(|i| i.id == nr.id) {
                    n.folded = !n.folded;
                    note_store::update(&n);
                    repaint_overlay(st);
                }
                return;
            }
            if nr.close_rect.contains(x, y) {
                if let Some(mut n) = note_store::all().into_iter().find(|i| i.id == nr.id) {
                    n.hidden = true;
                    note_store::update(&n);
                    repaint_overlay(st);
                }
                return;
            }
            if nr.resize_rect.contains(x, y) {
                st.drag = DragAction::ResizeNote {
                    id: nr.id,
                    sx: x,
                    sy: y,
                    ow: nr.rect.w,
                    oh: nr.rect.h,
                };
                unsafe { SetCapture(st.hwnd); }
                return;
            }
            st.drag = DragAction::MoveNote {
                id: nr.id,
                sx: x,
                sy: y,
                ox: nr.rect.x,
                oy: nr.rect.y,
            };
            unsafe { SetCapture(st.hwnd); }
            return;
        }
    }

    // 2. Monitor Panel
    if st.monitor_rt.rect.contains(x, y) {
        if st.monitor_rt.edit_mode {
            if let Some(rc) = st.monitor_rt.edit_done_rect {
                if rc.contains(x, y) {
                    st.monitor_rt.edit_mode = false;
                    st.monitor_rt.drag_group = None;
                    st.monitor_rt.drag_insert = None;
                    repaint_overlay(st);
                    return;
                }
            }
            if let Some(rc) = st.monitor_rt.edit_col_toggle_rect {
                if rc.contains(x, y) {
                    let mut cfg = st.cfg.lock();
                    cfg.monitor.columns = if cfg.monitor.columns == 2 { 1 } else { 2 };
                    let _ = cfg.save(false);
                    drop(cfg);
                    repaint_overlay(st);
                    return;
                }
            }
            for (cmd, rc) in st.monitor_rt.edit_ctrl_rects.clone() {
                if rc.contains(x, y) {
                    handle_monitor_edit_ctrl(st, &cmd);
                    return;
                }
            }
            for &(grp, _, rc) in &st.monitor_rt.group_rects {
                if rc.contains(x, y) {
                    st.monitor_rt.drag_group = Some(grp);
                    st.monitor_rt.drag_cursor = Some((x, y));
                    st.monitor_rt.drag_insert = compute_monitor_drag_insert(st, x, y);
                    st.drag = DragAction::ReorderMonitorGroup { group: grp };
                    unsafe { SetCapture(st.hwnd); }
                    repaint_overlay(st);
                    return;
                }
            }
        } else if st.monitor_rt.net_switch_rects.iter().any(|rc| rc.contains(x, y)) {
            let pt = do_core::native::cursor_pos();
            show_net_adapter_menu(st, pt.x, pt.y);
            return;
        }
        let r = st.monitor_rt.rect;
        let locked = st.cfg.lock().monitor.locked;
        if locked {
            return;
        }
        if x >= r.x + r.w - 20.0 && y >= r.y + r.h - 20.0 {
            let sc = st.cfg.lock().monitor.scale;
            st.drag = DragAction::ScaleMonitor { sx: x, start_scale: sc };
        } else {
            st.drag = DragAction::MoveMonitor { sx: x, sy: y, ox: r.x, oy: r.y };
        }
        unsafe { SetCapture(st.hwnd); }
        return;
    }

    // 3. Todo Panel
    if st.todo_rt.rect.contains(x, y) {
        if st.todo_rt.add_rect.contains(x, y) {
            add_todo_prompt(st);
            return;
        }
        if st.todo_rt.close_rect.contains(x, y) {
            let mut cfg = st.cfg.lock();
            cfg.todos.panel_visible = false;
            let _ = cfg.save(false);
            drop(cfg);
            repaint_overlay(st);
            return;
        }
        if st.todo_rt.fold_rect.contains(x, y) {
            let mut cfg = st.cfg.lock();
            cfg.todos.folded = !cfg.todos.folded;
            let _ = cfg.save(false);
            drop(cfg);
            repaint_overlay(st);
            return;
        }
        for (id, rrc) in st.todo_rt.row_rects.clone() {
            if rrc.contains(x, y) {
                todo_store::toggle(&id);
                repaint_overlay(st);
                return;
            }
        }
        if st.cfg.lock().todos.locked {
            return;
        }
        let r = st.todo_rt.rect;
        st.drag = DragAction::MoveTodo { sx: x, sy: y, ox: r.x, oy: r.y };
        unsafe { SetCapture(st.hwnd); }
        return;
    }

    // 4. Date & Weather panel
    if st.date_rt.rect.contains(x, y) {
        if st.date_rt.prev_rect.contains(x, y) {
            st.date_rt.nav_offset -= 1;
            repaint_overlay(st);
            return;
        }
        if st.date_rt.next_rect.contains(x, y) {
            st.date_rt.nav_offset += 1;
            repaint_overlay(st);
            return;
        }
        if st.date_rt.today_rect.contains(x, y) {
            st.date_rt.nav_offset = 0;
            repaint_overlay(st);
            return;
        }
        if st.date_rt.todo_badge_rect.contains(x, y) {
            let wa = primary_work_area_local(st);
            let date_rc = st.date_rt.rect;
            let item_count = todo_store::all().len();
            let notes_snap = current_note_coords();
            {
                let mut cfg = st.cfg.lock();
                overlay_widgets::place_todo_centered_below_date(
                    &mut cfg,
                    date_rc,
                    item_count,
                    st.screen_w,
                    st.screen_h,
                    wa,
                );
                cfg.capture_layout_profile(&st.last_screen_sig, &notes_snap);
                let _ = cfg.save(false);
            }
            repaint_overlay(st);
            return;
        }
        let r = st.date_rt.rect;
        let locked = st.cfg.lock().datetime.locked;
        if !locked && x >= r.x + r.w - 18.0 && y >= r.y + r.h - 18.0 {
            let sc = st.cfg.lock().datetime.scale;
            st.drag = DragAction::ScaleDate { sx: x, start_scale: sc };
        } else {
            // Even when locked, allow click-through to refresh weather or cycle date view;
            // on_mouse_move will ignore dragging when locked.
            st.drag = DragAction::MoveDate { sx: x, sy: y, ox: r.x, oy: r.y };
        }
        unsafe { SetCapture(st.hwnd); }
        return;
    }

    // 5. Grid Boxes (pin boxes + merged)
    let box_ids: Vec<String> = {
        let cfg = st.cfg.lock();
        let mut ids: Vec<String> = cfg.pin_boxes().iter().map(|b| b.id.clone()).collect();
        ids.push("merged".to_string());
        ids
    };
    for bid in box_ids {
        let Some(bs) = st.box_states.get(&bid).cloned() else { continue };
        if !bs.rect.contains(x, y) {
            continue;
        }
        // Title bar buttons
        for (kind, rc, dimmed) in &bs.title_btns {
            if rc.contains(x, y) {
                if *dimmed {
                    return; // Eat click on dimmed button so box doesn't drag
                }
                handle_title_button(st, &bid, *kind);
                return;
            }
        }
        // Tab click
        for (tid, rc) in &bs.tab_rects {
            if rc.contains(x, y) {
                let mut cfg = st.cfg.lock();
                cfg.merged.active_tab = tid.clone();
                let _ = cfg.save(false);
                drop(cfg);
                if let Some(mbs) = st.box_states.get_mut("merged") {
                    mbs.scroll_y = 0.0;
                    mbs.selected_paths.clear();
                }
                repaint_overlay(st);
                return;
            }
        }
        // Resize edges (if unlocked)
        let is_locked = box_is_locked(st, &bid);
        if !is_locked {
            let right_edge = x >= bs.rect.x + bs.rect.w - 10.0;
            let bottom_edge = y >= bs.rect.y + bs.rect.h - 10.0;
            let edge = (if right_edge { 1 } else { 0 }) | (if bottom_edge { 2 } else { 0 });
            if edge != 0 {
                st.drag = DragAction::ResizeBox {
                    id: bid,
                    edge,
                    sx: x,
                    sy: y,
                    ow: bs.rect.w,
                    oh: bs.rect.h,
                };
                unsafe { SetCapture(st.hwnd); }
                return;
            }
        }
        // Tile click / selection / drag start
        let items = items_for_box(st, &bid);
        let ctrl = unsafe { (GetKeyState(0x11) as u16 & 0x8000) != 0 };
        let shift = unsafe { (GetKeyState(0x10) as u16 & 0x8000) != 0 };
        for (idx, trc) in &bs.tile_rects {
            if trc.contains(x, y) {
                if let Some(item) = items.get(*idx) {
                    let key = item.path.to_ascii_lowercase();
                    let bs_mut = st.box_states.get_mut(&bid).unwrap();
                    if shift {
                        let anchor = bs_mut.last_clicked_idx.unwrap_or(*idx).min(items.len().saturating_sub(1));
                        let (lo, hi) = if anchor <= *idx { (anchor, *idx) } else { (*idx, anchor) };
                        if !ctrl {
                            bs_mut.selected_paths.clear();
                        }
                        for it in &items[lo..=hi] {
                            bs_mut.selected_paths.insert(it.path.to_ascii_lowercase());
                        }
                    } else if ctrl {
                        if !bs_mut.selected_paths.remove(&key) {
                            bs_mut.selected_paths.insert(key);
                        }
                        bs_mut.last_clicked_idx = Some(*idx);
                    } else {
                        if !bs_mut.selected_paths.contains(&key) {
                            bs_mut.selected_paths.clear();
                            bs_mut.selected_paths.insert(key);
                        }
                        bs_mut.last_clicked_idx = Some(*idx);
                    }
                    let paths: Vec<String> = items
                        .iter()
                        .filter(|i| bs_mut.selected_paths.contains(&i.path.to_ascii_lowercase()))
                        .map(|i| i.path.clone())
                        .collect();
                    let click_open_path = if !ctrl && !shift && !item.missing {
                        Some(item.path.clone())
                    } else {
                        None
                    };
                    st.drag = DragAction::DragItems {
                        src_box: bid,
                        paths,
                        sx: x,
                        sy: y,
                        click_open_path,
                    };
                    unsafe { SetCapture(st.hwnd); }
                    repaint_overlay(st);
                }
                return;
            }
        }

        // Title bar drag -> move box
        if y <= bs.rect.y + overlay_widgets::BOX_PAD + overlay_widgets::BOX_TITLE_H + 4.0 {
            if !is_locked {
                st.drag = DragAction::MoveBox {
                    id: bid,
                    sx: x,
                    sy: y,
                    ox: bs.rect.x,
                    oy: bs.rect.y,
                };
                unsafe { SetCapture(st.hwnd); }
            }
            return;
        }

        // Empty interior area -> rubber-band marquee
        if let Some(bs_mut) = st.box_states.get_mut(&bid) {
            if !ctrl {
                bs_mut.selected_paths.clear();
            }
        }
        st.drag = DragAction::Marquee {
            box_id: bid,
            sx: x,
            sy: y,
        };
        unsafe { SetCapture(st.hwnd); }
        repaint_overlay(st);
        return;
    }
}

fn on_mouse_move(st: &mut OverlayState, x: f32, y: f32) {
    // Handle active drag operations
    match st.drag.clone() {
        DragAction::MoveBox { id, sx, sy, ox, oy } => {
            let mut nx = ox + (x - sx);
            let mut ny = oy + (y - sy);
            let snap = st.cfg.lock().appearance.snap_to_edge;
            if snap {
                let bw = st.box_states.get(&id).map(|b| b.rect.w).unwrap_or(240.0);
                let bh = st.box_states.get(&id).map(|b| b.rect.h).unwrap_or(200.0);
                if nx.abs() < 24.0 { nx = 0.0; }
                if (st.screen_w - (nx + bw)).abs() < 24.0 { nx = st.screen_w - bw; }
                if ny.abs() < 24.0 { ny = 0.0; }
                if (st.screen_h - (ny + bh)).abs() < 24.0 { ny = st.screen_h - bh; }
            }
            let mut cfg = st.cfg.lock();
            if id == "merged" {
                cfg.merged.x_ratio = (nx / st.screen_w).clamp(0.0, 0.95) as f64;
                cfg.merged.y_ratio = (ny / st.screen_h).clamp(0.0, 0.95) as f64;
                cfg.merged.auto_arrange = false;
            } else if let Some(b) = cfg.boxes.iter_mut().find(|b| b.id == id) {
                b.x_ratio = (nx / st.screen_w).clamp(0.0, 0.95) as f64;
                b.y_ratio = (ny / st.screen_h).clamp(0.0, 0.95) as f64;
                b.auto_arrange = false;
            }
            drop(cfg);
            repaint_overlay(st);
            return;
        }
        DragAction::ResizeBox { id, edge, sx, sy, ow, oh } => {
            let nw = if (edge & 1) != 0 { (ow + (x - sx)).clamp(160.0, st.screen_w * 0.85) } else { ow };
            let nh = if (edge & 2) != 0 { (oh + (y - sy)).clamp(110.0, st.screen_h * 0.9) } else { oh };
            let mut cfg = st.cfg.lock();
            if id == "merged" {
                cfg.merged.width = nw as f64;
                cfg.merged.height = nh as f64;
                cfg.merged.auto_size = false;
            } else if let Some(b) = cfg.boxes.iter_mut().find(|b| b.id == id) {
                b.width = nw as f64;
                b.height = nh as f64;
            }
            drop(cfg);
            repaint_overlay(st);
            return;
        }
        DragAction::Marquee { box_id, sx, sy } => {
            let m = RectF::new(sx.min(x), sy.min(y), (x - sx).abs(), (y - sy).abs());
            let items = items_for_box(st, &box_id);
            if let Some(bs) = st.box_states.get_mut(&box_id) {
                bs.marquee = Some(m);
                for (idx, trc) in &bs.tile_rects {
                    let hit = trc.x < m.x + m.w
                        && trc.x + trc.w > m.x
                        && trc.y < m.y + m.h
                        && trc.y + trc.h > m.y;
                    if hit {
                        if let Some(it) = items.get(*idx) {
                            bs.selected_paths.insert(it.path.to_ascii_lowercase());
                        }
                    }
                }
            }
            repaint_overlay(st);
            return;
        }
        DragAction::DragItems { sx, sy, paths, .. } => {
            let dist = (x - sx).abs() + (y - sy).abs();
            let inside_any_box = st.box_states.values().any(|bs| bs.rect.contains(x, y));
            if dist >= 8.0 && !inside_any_box && !paths.is_empty() {
                let drag_paths = paths.clone();
                for bs in st.box_states.values_mut() {
                    bs.drop_hover = false;
                }
                st.drag = DragAction::None;
                unsafe { let _ = ReleaseCapture(); }
                repaint_overlay(st);
                let _ = do_core::native::start_file_drag_drop(&drag_paths);
                return;
            }
            for (bid, bs) in st.box_states.iter_mut() {
                let locked = {
                    let cfg = st.cfg.lock();
                    if bid == "merged" {
                        cfg.merged.locked
                    } else {
                        cfg.boxes.iter().find(|b| &b.id == bid).map(|b| b.locked).unwrap_or(false)
                    }
                };
                bs.drop_hover = !locked && bs.rect.contains(x, y);
            }
            repaint_overlay(st);
            return;
        }
        DragAction::MoveDate { sx, sy, ox, oy } => {
            let mut cfg = st.cfg.lock();
            if cfg.datetime.locked {
                return;
            }
            cfg.datetime.anchor = "free".to_string();
            cfg.datetime.x_ratio = ((ox + x - sx) / st.screen_w).clamp(0.0, 0.96) as f64;
            cfg.datetime.y_ratio = ((oy + y - sy) / st.screen_h).clamp(0.0, 0.96) as f64;
            cfg.datetime.manual = true;
            drop(cfg);
            repaint_overlay(st);
            return;
        }
        DragAction::ScaleDate { sx, start_scale } => {
            let mut cfg = st.cfg.lock();
            let raw = (start_scale + ((x - sx) as f64) / 340.0).clamp(0.8, 2.4);
            cfg.datetime.scale = (raw * 20.0).round() / 20.0;
            drop(cfg);
            repaint_overlay(st);
            return;
        }
        DragAction::MoveTodo { sx, sy, ox, oy } => {
            let mut cfg = st.cfg.lock();
            if cfg.todos.locked {
                return;
            }
            let cand_x = ox + x - sx;
            let cand_y = oy + y - sy;
            let cand_rc = RectF::new(cand_x, cand_y, st.todo_rt.rect.w, st.todo_rt.rect.h);
            if cfg.datetime.enabled
                && overlay_widgets::should_snap_todo_below_date(cand_rc, st.date_rt.rect, 24.0)
            {
                cfg.todos.anchor = "below_date".to_string();
                cfg.todos.margin_x = 0.0;
                cfg.todos.margin_y = 0.0;
            } else {
                cfg.todos.anchor = "free".to_string();
                cfg.todos.x_ratio = (cand_x / st.screen_w).clamp(0.0, 0.96) as f64;
                cfg.todos.y_ratio = (cand_y / st.screen_h).clamp(0.0, 0.96) as f64;
            }
            drop(cfg);
            repaint_overlay(st);
            return;
        }
        DragAction::MoveNote { id, sx, sy, ox, oy } => {
            let nx = ((ox + x - sx) / st.screen_w).clamp(0.0, 0.96) as f64;
            let ny = ((oy + y - sy) / st.screen_h).clamp(0.0, 0.96) as f64;
            if let Some(n) = note_store::all().into_iter().find(|i| i.id == id) {
                note_store::update_geometry(&id, nx, ny, n.width, n.height, n.folded, n.display_height);
            }
            repaint_overlay(st);
            return;
        }
        DragAction::ResizeNote { id, sx, sy, ow, oh } => {
            let nw = (ow + x - sx).clamp(168.0, 520.0) as f64;
            let nh = (oh + y - sy).clamp(74.0, 620.0) as f64;
            if let Some(n) = note_store::all().into_iter().find(|i| i.id == id) {
                note_store::update_geometry(&id, n.x_ratio, n.y_ratio, nw, nh, n.folded, nh);
            }
            repaint_overlay(st);
            return;
        }
        DragAction::MoveMonitor { sx, sy, ox, oy } => {
            let mut cfg = st.cfg.lock();
            if cfg.monitor.locked {
                return;
            }
            cfg.monitor.anchor = "free".to_string();
            cfg.monitor.x_ratio = ((ox + x - sx) / st.screen_w).clamp(0.0, 0.96) as f64;
            cfg.monitor.y_ratio = ((oy + y - sy) / st.screen_h).clamp(0.0, 0.96) as f64;
            drop(cfg);
            repaint_overlay(st);
            return;
        }
        DragAction::ScaleMonitor { sx, start_scale } => {
            let mut cfg = st.cfg.lock();
            let raw = (start_scale + ((x - sx) as f64) / 300.0).clamp(0.7, 2.4);
            cfg.monitor.scale = (raw * 20.0).round() / 20.0;
            drop(cfg);
            repaint_overlay(st);
            return;
        }
        DragAction::ReorderMonitorGroup { .. } => {
            st.monitor_rt.drag_cursor = Some((x, y));
            st.monitor_rt.drag_insert = compute_monitor_drag_insert(st, x, y);
            repaint_overlay(st);
            return;
        }
        DragAction::None => {}
    }

    // Hover feedback: tile hover + tab hover switch + auto-hide roll unroll/roll
    let mut dirty = false;
    let tab_hover_on = st.cfg.lock().merged.tab_hover;
    if tab_hover_on {
        if let Some(mbs) = st.box_states.get("merged") {
            let hit_tab = mbs
                .tab_rects
                .iter()
                .find(|(_, r)| r.contains(x, y))
                .map(|(id, _)| id.clone());
            match hit_tab {
                Some(tid) => {
                    if st.hover_tab.as_ref().map(|(k, _)| k != &tid).unwrap_or(true) {
                        st.hover_tab = Some((tid, Instant::now()));
                    }
                }
                None => st.hover_tab = None,
            }
        }
    }

    for bs in st.box_states.values_mut() {
        let new_hov = bs.tile_rects.iter().find(|(_, r)| r.contains(x, y)).map(|(i, _)| *i);
        if bs.hovered_tile != new_hov {
            bs.hovered_tile = new_hov;
            dirty = true;
        }
    }

    // Title-bar function icon hover & tooltip
    let mut new_tip: Option<(RectF, String)> = None;
    let wp_pinned = st.cfg.lock().wallpaper.pinned;
    for (bid, bs) in st.box_states.iter_mut() {
        let hit = bs.title_btns.iter().find(|(_, r, _)| r.contains(x, y)).map(|(k, r, _)| (*k, *r));
        let new_btn = hit.map(|(k, _)| k);
        if bs.hovered_title_btn != new_btn {
            bs.hovered_title_btn = new_btn;
            dirty = true;
        }
        if let Some((kind, rc)) = hit {
            let (collapsed, autohide, locked, view_mode) = {
                let cfg = st.cfg.lock();
                let vm = cfg.box_view_mode(bid);
                if bid == "merged" {
                    (cfg.merged.collapsed, cfg.merged.autohide, cfg.merged.locked, vm)
                } else {
                    cfg.boxes
                        .iter()
                        .find(|b| &b.id == bid)
                        .map(|b| (b.collapsed, b.autohide, b.locked, vm))
                        .unwrap_or((false, false, false, vm))
                }
            };
            let msg = match kind {
                TitleBtnKind::ViewMode => match view_mode {
                    BoxViewMode::Tiles => tr(
                        "切换视图：当前为平铺（点击切为图片预览）",
                        "Switch View: Tiles (click for Image Preview)",
                    ),
                    BoxViewMode::Preview => tr(
                        "切换视图：当前为图片预览（点击切为详细信息）",
                        "Switch View: Image Preview (click for Details)",
                    ),
                    BoxViewMode::Details => tr(
                        "切换视图：当前为详细信息（点击切为平铺）",
                        "Switch View: Details (click for Tiles)",
                    ),
                },
                TitleBtnKind::WallPrev => "上一张壁纸",
                TitleBtnKind::WallNext => "下一张壁纸",
                TitleBtnKind::WallRandom => "随机切换壁纸",
                TitleBtnKind::WallPin => {
                    if wp_pinned {
                        "取消固定壁纸（恢复每日自动切换）"
                    } else {
                        "固定当前壁纸（暂停自动切换）"
                    }
                }
                TitleBtnKind::QuickReminder => tr("快速一次性定时提醒（倒计时）", "Quick Countdown Reminder"),
                TitleBtnKind::Cleaner => tr("电脑清理大师（C盘瘦身与大文件清理）", "PC Cleaner Master"),
                TitleBtnKind::Search => "快速搜索文件与应用（双击 Ctrl）",
                TitleBtnKind::Lock => {
                    if locked {
                        "解锁格子位置"
                    } else {
                        "锁定格子位置（防止误拖）"
                    }
                }
                TitleBtnKind::Dock => {
                    if autohide {
                        "关闭贴边自动收起"
                    } else {
                        "开启贴边自动收起"
                    }
                }
                TitleBtnKind::Fold => {
                    if collapsed {
                        "展开格子"
                    } else {
                        "折叠格子"
                    }
                }
            };
            new_tip = Some((rc, msg.to_string()));
        }
    }
    let tip_changed = match (&st.hovered_tip, &new_tip) {
        (None, None) => false,
        (Some((a, ta)), Some((b, tb))) => ta != tb || (a.x - b.x).abs() > 0.5 || (a.y - b.y).abs() > 0.5,
        _ => true,
    };
    if tip_changed {
        st.hovered_tip = new_tip;
        dirty = true;
    }

    // Auto-hide hover expansion
    let autohide_ids: Vec<(String, bool)> = {
        let cfg = st.cfg.lock();
        let mut v = vec![("merged".to_string(), cfg.merged.autohide && !cfg.merged.locked)];
        for b in cfg.pin_boxes() {
            v.push((b.id.clone(), b.autohide && !b.locked));
        }
        v
    };
    for (id, ah) in autohide_ids {
        if !ah {
            continue;
        }
        if let Some(bs) = st.box_states.get_mut(&id) {
            let inside = if bs.rolled {
                x >= bs.rect.x && x <= bs.rect.x + bs.rect.w && y >= 0.0 && y <= 14.0
            } else {
                bs.rect.contains(x, y)
            };
            if inside {
                bs.left_at = None;
                if bs.rolled {
                    bs.rolled = false;
                    dirty = true;
                }
            }
        }
    }

    if dirty {
        repaint_overlay(st);
    }
}

fn on_lbutton_up(st: &mut OverlayState, x: f32, y: f32) {
    let prev = std::mem::replace(&mut st.drag, DragAction::None);
    if !matches!(prev, DragAction::None) {
        unsafe { let _ = ReleaseCapture(); }
    }

    match prev {
        DragAction::MoveBox { id, .. } | DragAction::ResizeBox { id, .. } => {
            resolve_box_overlaps(st, &id);
            let notes_snap = current_note_coords();
            let mut cfg = st.cfg.lock();
            cfg.capture_layout_profile(&st.last_screen_sig, &notes_snap);
            let _ = cfg.save(false);
            drop(cfg);
            repaint_overlay(st);
        }
        DragAction::MoveNote { .. }
        | DragAction::ScaleMonitor { .. }
        | DragAction::ScaleDate { .. } => {
            let notes_snap = current_note_coords();
            let mut cfg = st.cfg.lock();
            cfg.capture_layout_profile(&st.last_screen_sig, &notes_snap);
            let _ = cfg.save(false);
        }
        DragAction::MoveTodo { .. } => {
            let wa = primary_work_area_local(st);
            let date_rc = st.date_rt.rect;
            let todo_rc = st.todo_rt.rect;
            let notes_snap = current_note_coords();
            let mut cfg = st.cfg.lock();
            if cfg.datetime.enabled
                && (cfg.todos.anchor == "below_date"
                    || overlay_widgets::should_snap_todo_below_date(todo_rc, date_rc, 32.0))
            {
                let (bx, by) = overlay_widgets::centered_pos_below_date(
                    date_rc,
                    todo_rc.w,
                    todo_rc.h,
                    st.screen_w,
                    st.screen_h,
                    wa,
                );
                cfg.todos.anchor = "below_date".to_string();
                cfg.todos.margin_x = 0.0;
                cfg.todos.margin_y = 0.0;
                cfg.todos.x_ratio = (bx / st.screen_w.max(1.0)).clamp(0.0, 0.99) as f64;
                cfg.todos.y_ratio = (by / st.screen_h.max(1.0)).clamp(0.0, 0.99) as f64;
            } else {
                let (anc, mx, my) = overlay_widgets::detect_edge_anchor(todo_rc, wa);
                cfg.todos.anchor = anc;
                cfg.todos.margin_x = mx;
                cfg.todos.margin_y = my;
            }
            cfg.capture_layout_profile(&st.last_screen_sig, &notes_snap);
            let _ = cfg.save(false);
        }
        DragAction::MoveMonitor { .. } => {
            let wa = primary_work_area_local(st);
            let (anc, mx, my) = overlay_widgets::detect_edge_anchor(st.monitor_rt.rect, wa);
            let notes_snap = current_note_coords();
            let mut cfg = st.cfg.lock();
            cfg.monitor.anchor = anc;
            cfg.monitor.margin_x = mx;
            cfg.monitor.margin_y = my;
            cfg.capture_layout_profile(&st.last_screen_sig, &notes_snap);
            let _ = cfg.save(false);
        }
        DragAction::ReorderMonitorGroup { group } => {
            if let Some((to_right, before_grp, _)) = st.monitor_rt.drag_insert.take() {
                let mut cfg = st.cfg.lock();
                cfg.monitor.place_group_before(group, to_right, before_grp);
                let _ = cfg.save(false);
            }
            st.monitor_rt.drag_group = None;
            st.monitor_rt.drag_cursor = None;
            repaint_overlay(st);
        }
        DragAction::MoveDate { sx, sy, .. } => {
            if (x - sx).abs() < 4.0 && (y - sy).abs() < 4.0 {
                // Click without drag: weather refreshes, date cycles mode
                if st.date_rt.weather_rect.contains(x, y) {
                    (st.on_action)(OverlayAction::RefreshWeather);
                } else if st.date_rt.date_rect.contains(x, y) {
                    let mut cfg = st.cfg.lock();
                    cfg.datetime.mode = match cfg.datetime.mode.as_str() {
                        "day" => "week".to_string(),
                        "week" => "month".to_string(),
                        _ => "day".to_string(),
                    };
                    st.date_rt.nav_offset = 0;
                    let _ = cfg.save(false);
                    drop(cfg);
                    repaint_overlay(st);
                }
            } else {
                let wa = primary_work_area_local(st);
                let (anc, mx, my) = overlay_widgets::detect_edge_anchor(st.date_rt.rect, wa);
                let notes_snap = current_note_coords();
                let mut cfg = st.cfg.lock();
                if !cfg.datetime.locked {
                    cfg.datetime.anchor = anc;
                    cfg.datetime.margin_x = mx;
                    cfg.datetime.margin_y = my;
                    cfg.capture_layout_profile(&st.last_screen_sig, &notes_snap);
                    let _ = cfg.save(false);
                }
            }
        }
        DragAction::Marquee { box_id, .. } => {
            if let Some(bs) = st.box_states.get_mut(&box_id) {
                bs.marquee = None;
            }
            repaint_overlay(st);
        }
        DragAction::DragItems { src_box, paths, sx, sy, click_open_path } => {
            for bs in st.box_states.values_mut() {
                bs.drop_hover = false;
            }
            let dist = (x - sx).abs() + (y - sy).abs();
            if dist >= 10.0 && !paths.is_empty() {
                // Check drop onto a tab inside merged box or onto another pin box
                let mut changed = false;
                if let Some(mbs) = st.box_states.get("merged").cloned() {
                    if let Some((tid, _)) = mbs.tab_rects.iter().find(|(_, r)| r.contains(x, y)) {
                        let mut cfg = st.cfg.lock();
                        if !cfg.merged.locked {
                            for p in &paths {
                                cfg.pinned.insert(p.clone(), tid.clone());
                            }
                            let _ = cfg.save(false);
                            changed = true;
                        }
                    }
                }
                if !changed {
                    let target_pin = st
                        .box_states
                        .iter()
                        .find(|(id, bs)| *id != "merged" && *id != &src_box && bs.rect.contains(x, y))
                        .map(|(id, _)| id.clone());
                    if let Some(pid) = target_pin {
                        let mut cfg = st.cfg.lock();
                        if let Some(b) = cfg.boxes.iter_mut().find(|b| b.id == pid && b.is_pin_box() && !b.locked) {
                            let pins = b.pins.get_or_insert_with(Vec::new);
                            for p in &paths {
                                if !pins.iter().any(|ex| ex.eq_ignore_ascii_case(p)) {
                                    pins.push(p.clone());
                                    changed = true;
                                }
                            }
                            if changed {
                                let _ = cfg.save(false);
                            }
                        }
                    }
                }
                if changed {
                    refresh_items_inner(st);
                }
            } else if dist < 6.0 {
                let ctrl_up = unsafe { (GetKeyState(0x11) as u16 & 0x8000) != 0 };
                let shift_up = unsafe { (GetKeyState(0x10) as u16 & 0x8000) != 0 };
                if !ctrl_up && !shift_up && st.cfg.lock().general.single_click_open {
                    if let Some(p) = click_open_path {
                        desktop_model::open_desktop_item_path(&p);
                    }
                }
            }
            repaint_overlay(st);
        }
        _ => {}
    }
}

fn on_lbutton_dblclk(st: &mut OverlayState, x: f32, y: f32) {
    // 1. Sticky note double-click -> open editor
    let locked = note_store::has_password() && !note_store::is_unlocked();
    for nr in st.note_rts.clone().into_iter().rev() {
        if nr.rect.contains(x, y) {
            if locked {
                if y > nr.rect.y + 34.0 {
                    let _ = dialogs::unlock_notes_interactive(st.hwnd);
                    pin_above_desktop(st.hwnd);
                    repaint_overlay(st);
                }
            } else if let Some(note) = note_store::all().into_iter().find(|i| i.id == nr.id) {
                match dialogs::show_note_editor(&note) {
                    NoteEditOutcome::Saved(updated) => {
                        note_store::update(&updated);
                        repaint_overlay(st);
                    }
                    NoteEditOutcome::Deleted(id) => {
                        note_store::remove(&id);
                        repaint_overlay(st);
                    }
                    NoteEditOutcome::Cancelled => {}
                }
            }
            return;
        }
    }

    // 2. GridBox item double-click -> open file/folder; title double-click -> rename
    let single_click_open = st.cfg.lock().general.single_click_open;
    for (bid, bs) in st.box_states.clone() {
        if !bs.rect.contains(x, y) {
            continue;
        }
        let items = items_for_box(st, &bid);
        for (idx, trc) in &bs.tile_rects {
            if trc.contains(x, y) {
                if !single_click_open {
                    if let Some(it) = items.get(*idx) {
                        if !it.missing {
                            desktop_model::open_desktop_item_path(&it.path);
                        }
                    }
                }
                return;
            }
        }
        if y <= bs.rect.y + overlay_widgets::BOX_PAD + overlay_widgets::BOX_TITLE_H {
            rename_box(st, &bid);
            return;
        }
    }
}

fn on_rbutton_up(st: &mut OverlayState, x: f32, y: f32) {
    let sx = (x * st.scale).round() as i32;
    let sy = (y * st.scale).round() as i32;

    // 1. Sticky note right-click
    for nr in st.note_rts.clone().into_iter().rev() {
        if nr.rect.contains(x, y) {
            show_note_menu(st, &nr.id, sx, sy);
            return;
        }
    }
    // 2. Monitor Panel right-click
    if st.monitor_rt.rect.contains(x, y) {
        show_monitor_menu(st, sx, sy);
        return;
    }
    // 3. Todo Panel right-click
    if st.todo_rt.rect.contains(x, y) {
        let row_id = st.todo_rt.row_rects.iter().find(|(_, r)| r.contains(x, y)).map(|(id, _)| id.clone());
        show_todo_menu(st, row_id, sx, sy);
        return;
    }
    // 4. Date & Weather right-click
    if st.date_rt.rect.contains(x, y) {
        show_date_menu(st, sx, sy);
        return;
    }
    // 5. GridBox right-click (Item / Tab / Window)
    for (bid, bs) in st.box_states.clone() {
        if !bs.rect.contains(x, y) {
            continue;
        }
        // Tab menu
        if let Some((tid, _)) = bs.tab_rects.iter().find(|(_, r)| r.contains(x, y)) {
            show_tab_menu(st, tid, sx, sy);
            return;
        }
        // Item menu (native Windows Explorer ShellContextMenu only)
        let items = items_for_box(st, &bid);
        if let Some((idx, _)) = bs.tile_rects.iter().find(|(_, r)| r.contains(x, y)) {
            if let Some(it) = items.get(*idx) {
                show_item_menu(st, &bid, it, sx, sy);
                return;
            }
        }
        // Box window menu: ONLY on the box title bar; box empty area triggers exact native Windows Desktop empty-space menu
        let title_bottom = bs.rect.y + overlay_widgets::BOX_PAD * 0.7 + overlay_widgets::BOX_TITLE_H + 4.0;
        if y <= title_bottom {
            show_box_menu(st, &bid, sx, sy);
        } else {
            let _ = do_core::native::trigger_desktop_empty_context_menu(sx, sy);
        }
        return;
    }
}

fn handle_title_button(st: &mut OverlayState, bid: &str, kind: TitleBtnKind) {
    match kind {
        TitleBtnKind::Fold => {
            let mut cfg = st.cfg.lock();
            if bid == "merged" {
                cfg.merged.collapsed = !cfg.merged.collapsed;
            } else if let Some(b) = cfg.boxes.iter_mut().find(|b| b.id == bid) {
                b.collapsed = !b.collapsed;
            }
            let _ = cfg.save(false);
            drop(cfg);
            repaint_overlay(st);
        }
        TitleBtnKind::Dock => {
            let mut cfg = st.cfg.lock();
            let toggle_box = |b: &mut BoxSpec| {
                let next = !b.autohide;
                b.autohide = next;
                if next {
                    b.y_before_dock = Some(b.y_ratio);
                    b.y_ratio = 0.0;
                } else {
                    if let Some(prev_y) = b.y_before_dock.take() {
                        b.y_ratio = prev_y;
                    }
                }
            };
            if bid == "merged" && !cfg.merged.locked {
                toggle_box(&mut cfg.merged);
            } else if let Some(b) = cfg.boxes.iter_mut().find(|b| b.id == bid && !b.locked) {
                toggle_box(b);
            }
            let _ = cfg.save(false);
            drop(cfg);
            if let Some(bs) = st.box_states.get_mut(bid) {
                bs.rolled = false;
                bs.left_at = None;
            }
            repaint_overlay(st);
        }
        TitleBtnKind::Lock => {
            let mut cfg = st.cfg.lock();
            if bid == "merged" {
                cfg.merged.locked = !cfg.merged.locked;
                if cfg.merged.locked { cfg.merged.autohide = false; }
            } else if let Some(b) = cfg.boxes.iter_mut().find(|b| b.id == bid) {
                b.locked = !b.locked;
                if b.locked { b.autohide = false; }
            }
            let _ = cfg.save(false);
            drop(cfg);
            repaint_overlay(st);
        }
        TitleBtnKind::ViewMode => {
            let mut cfg = st.cfg.lock();
            let next_mode = cfg.box_view_mode(bid).next();
            cfg.set_box_view_mode(bid, next_mode);
            let _ = cfg.save(false);
            drop(cfg);
            if let Some(bs) = st.box_states.get_mut(bid) {
                bs.scroll_y = 0.0;
            }
            repaint_overlay(st);
        }
        TitleBtnKind::QuickReminder => (st.on_action)(OverlayAction::QuickReminder),
        TitleBtnKind::Cleaner => (st.on_action)(OverlayAction::OpenCleaner),
        TitleBtnKind::Search => (st.on_action)(OverlayAction::ShowSearch),
        TitleBtnKind::WallPrev => (st.on_action)(OverlayAction::WallpaperStep(-1)),
        TitleBtnKind::WallNext => (st.on_action)(OverlayAction::WallpaperStep(1)),
        TitleBtnKind::WallRandom => (st.on_action)(OverlayAction::WallpaperStep(0)),
        TitleBtnKind::WallPin => (st.on_action)(OverlayAction::WallpaperStep(2)),
    }
}

fn box_is_locked(st: &OverlayState, bid: &str) -> bool {
    let cfg = st.cfg.lock();
    if bid == "merged" {
        cfg.merged.locked
    } else {
        cfg.boxes.iter().find(|b| b.id == bid).map(|b| b.locked).unwrap_or(false)
    }
}

fn items_for_box(st: &OverlayState, bid: &str) -> Vec<DesktopItem> {
    if bid == "merged" {
        let active = st.cfg.lock().merged.active_tab.clone();
        st.desktop_map.get(&active).cloned().unwrap_or_default()
    } else {
        st.pin_map.get(bid).cloned().unwrap_or_default()
    }
}

fn rename_box(st: &mut OverlayState, bid: &str) {
    let cur = {
        let cfg = st.cfg.lock();
        if bid == "merged" {
            cfg.merged.name.clone()
        } else {
            cfg.boxes.iter().find(|b| b.id == bid).map(|b| b.name.clone()).unwrap_or_default()
        }
    };
    if let Some(new_name) = dialogs::prompt_input("重命名窗口", "请输入新的名称：", &cur, false) {
        let t = new_name.trim();
        if !t.is_empty() {
            let mut cfg = st.cfg.lock();
            if bid == "merged" {
                cfg.merged.name = t.to_string();
            } else if let Some(b) = cfg.boxes.iter_mut().find(|b| b.id == bid) {
                b.name = t.to_string();
            }
            let _ = cfg.save(false);
            drop(cfg);
            repaint_overlay(st);
        }
    }
}

// =========================================================================
// Context Menus (Empty Desktop / GridBox / Tab / Item / Date / Todo / Note / Monitor)
// =========================================================================

fn view_submenu(
    cur_sz: i32,
    view_mode: BoxViewMode,
    cmd_tiles: u32,
    cmd_preview: u32,
    cmd_details: u32,
) -> MenuEntry {
    MenuEntry::submenu(
        tr("查看", "View"),
        vec![
            MenuEntry::checked(6016, tr("小（16 px）", "Small (16 px)"), cur_sz == 16),
            MenuEntry::checked(6024, tr("中（24 px）", "Medium (24 px)"), cur_sz == 24),
            MenuEntry::checked(6032, tr("大（32 px）", "Large (32 px)"), cur_sz == 32),
            MenuEntry::checked(6048, tr("特大（48 px）", "Extra Large (48 px)"), cur_sz == 48),
            MenuEntry::checked(6064, tr("超大（64 px）", "XXL (64 px)"), cur_sz == 64),
            MenuEntry::sep(),
            MenuEntry::checked(cmd_tiles, tr("平铺", "Tiles"), view_mode == BoxViewMode::Tiles),
            MenuEntry::checked(
                cmd_preview,
                tr("图片预览", "Image Preview"),
                view_mode == BoxViewMode::Preview,
            ),
            MenuEntry::checked(cmd_details, tr("详细信息", "Details"), view_mode == BoxViewMode::Details),
        ],
    )
}

fn build_image_preview_entry(image_file: &str, scale: f32) -> Option<MenuEntry> {
    if image_file.is_empty() {
        return None;
    }
    let path = ClipboardStore::image_full_path(image_file);
    let img = image::open(&path).ok()?;
    let (ow, oh) = (img.width().max(1), img.height().max(1));
    let max_w = (260.0 * scale.clamp(1.0, 2.5)).round() as u32;
    let max_h = (180.0 * scale.clamp(1.0, 2.5)).round() as u32;
    let ratio = (max_w as f32 / ow as f32).min(max_h as f32 / oh as f32).min(1.0);
    let tw = ((ow as f32) * ratio).round().max(24.0) as u32;
    let th = ((oh as f32) * ratio).round().max(24.0) as u32;
    let resized = img
        .resize_exact(tw, th, image::imageops::FilterType::Triangle)
        .to_rgba8();
    let mut bgra = vec![0u8; (tw as usize) * (th as usize) * 4];
    for y in 0..th {
        for x in 0..tw {
            let p = resized.get_pixel(x, y);
            let idx = ((y * tw + x) * 4) as usize;
            let border = x == 0 || y == 0 || x + 1 == tw || y + 1 == th;
            if border {
                bgra[idx] = 180;
                bgra[idx + 1] = 180;
                bgra[idx + 2] = 180;
                bgra[idx + 3] = 255;
            } else {
                let a = p[3] as f32 / 255.0;
                let bg = 245.0 * (1.0 - a);
                bgra[idx] = (p[2] as f32 * a + bg).min(255.0) as u8;
                bgra[idx + 1] = (p[1] as f32 * a + bg).min(255.0) as u8;
                bgra[idx + 2] = (p[0] as f32 * a + bg).min(255.0) as u8;
                bgra[idx + 3] = 255;
            }
        }
    }
    Some(MenuEntry::bitmap_preview(bgra, tw, th))
}

fn wrap_preview_lines(text: &str, max_chars: usize, line_width: usize, max_lines: usize) -> Vec<String> {
    let total_chars = text.chars().count();
    let truncated = total_chars > max_chars;
    let slice: String = text.chars().take(max_chars).collect();
    let mut lines = Vec::new();
    for raw_line in slice.lines() {
        let mut cur = String::new();
        let mut w = 0usize;
        for ch in raw_line.chars() {
            let cw = if ch.is_ascii() { 1 } else { 2 };
            if w + cw > line_width && !cur.is_empty() {
                lines.push(cur);
                cur = String::new();
                w = 0;
                if lines.len() >= max_lines {
                    break;
                }
            }
            cur.push(ch);
            w += cw;
        }
        if lines.len() >= max_lines {
            break;
        }
        if !cur.is_empty() {
            lines.push(cur);
        }
        if lines.len() >= max_lines {
            break;
        }
    }
    if lines.is_empty() {
        lines.push("（空白文本）".to_string());
    }
    if truncated {
        if let Some(last) = lines.last_mut() {
            last.push('…');
        }
    }
    lines
}

fn build_text_preview_entry(text: &str, scale: f32) -> MenuEntry {
    let lines = wrap_preview_lines(text, 200, 38, 6);
    let total_chars = text.chars().count();
    let sc = scale.clamp(1.0, 2.5);
    let dip_w = 296.0f32;
    let line_h = 19.0f32;
    let dip_h = 14.0 + (lines.len() as f32) * line_h + 18.0;
    let pw = (dip_w * sc).round() as i32;
    let ph = (dip_h * sc).round() as i32;
    if let Ok(surf) = LayeredSurface::new(pw, ph) {
        surf.set_dpi(96.0 * sc);
        if let Ok(rt) = surf.begin_draw() {
            let p = Painter::new(&rt);
            // Soft tinted card with vivid cobalt-blue accent bar & high-contrast sapphire text
            p.fill_rounded_rect(0.0, 0.0, dip_w, dip_h, 6.0, do_core::palette::Rgba::rgb(240, 246, 255));
            p.stroke_rounded_rect(0.5, 0.5, dip_w - 1.0, dip_h - 1.0, 6.0, do_core::palette::Rgba::rgb(191, 219, 254), 1.0, false);
            p.fill_rounded_rect(0.0, 4.0, 3.5, dip_h - 8.0, 1.5, do_core::palette::Rgba::rgb(37, 99, 235));
            let mut cy = 7.0f32;
            for line in &lines {
                p.draw_text(
                    line,
                    10.0,
                    cy,
                    dip_w - 18.0,
                    line_h,
                    12.0,
                    crate::d2d::FontWeight::SemiBold,
                    do_core::palette::Rgba::rgb(29, 78, 216),
                    crate::d2d::TextAlign::Left,
                    true,
                    false,
                );
                cy += line_h;
            }
            p.draw_text(
                &format!("预览 · 共 {} 字", total_chars),
                10.0,
                cy + 1.0,
                dip_w - 18.0,
                16.0,
                10.5,
                crate::d2d::FontWeight::Normal,
                do_core::palette::Rgba::rgb(59, 130, 246),
                crate::d2d::TextAlign::Left,
                true,
                false,
            );
            if let Ok(mut bgra) = surf.end_and_copy_bgra() {
                for px in bgra.chunks_exact_mut(4) {
                    px[3] = 255;
                }
                return MenuEntry::bitmap_preview(bgra, pw as u32, ph as u32);
            }
        }
    }
    MenuEntry::item(7090, lines.join(" "))
}

pub fn clipboard_submenu(store: &ClipboardStore, cfg: &AppConfig, scale: f32) -> MenuEntry {
    let entries = store.all_reverse();
    let enabled = cfg.clipboard.enabled;
    let title = if enabled {
        format!("{} ({})", tr("多粘贴板", "Clipboard"), entries.len())
    } else {
        tr("多粘贴板（已停用）", "Clipboard (Disabled)").to_string()
    };
    let mut items = Vec::new();
    if entries.is_empty() {
        items.push(MenuEntry::disabled(tr("（暂无剪贴板记录）", "(No clipboard history)")));
    } else {
        for (i, ent) in entries.iter().take(15).enumerate() {
            let slot = (i + 1) as u32;
            let hk = cfg
                .clipboard
                .slot_hotkeys
                .get(i)
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
                .map(|s| format!("  ({})", s))
                .unwrap_or_default();
            let mut sub_items = Vec::new();
            if ent.is_image() {
                if let Some(bmp_ent) = build_image_preview_entry(&ent.image_file, scale) {
                    sub_items.push(bmp_ent);
                }
                sub_items.push(MenuEntry::item(7090, format!("{} · {} × {} px", tr("预览", "Preview"), ent.width, ent.height)));
                sub_items.push(MenuEntry::sep());
            } else {
                sub_items.push(build_text_preview_entry(&ent.text, scale));
                sub_items.push(MenuEntry::sep());
            }
            sub_items.push(MenuEntry::item(7100 + slot, tr("激活为当前（置顶排序）", "Set Active (Pin to Top)")));
            sub_items.push(MenuEntry::item(7200 + slot, tr("立即粘贴", "Paste Now")));
            sub_items.push(MenuEntry::sep());
            sub_items.push(MenuEntry::item(7300 + slot, tr("删除这条", "Delete Entry")));

            items.push(MenuEntry::submenu(
                format!("{}. {}{}", slot, ent.preview(28), hk),
                sub_items,
            ));
        }
        items.push(MenuEntry::sep());
        items.push(MenuEntry::item(7098, tr("清空全部记录", "Clear All History")));
    }
    items.push(MenuEntry::sep());
    items.push(MenuEntry::item(7099, tr("粘贴板设置…", "Clipboard Settings…")));
    MenuEntry::submenu(title, items)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotesMenuAction {
    NotHandled,
    Handled,
    CreateNewNote,
    OpenNoteSettings,
}

/// Builds a rich cascading "Notes" submenu modeled after `clipboard_submenu`:
/// hover any note to preview its text, or View/Edit, Hide from Desktop, Place on Desktop, or Delete.
/// When notes are password-locked, plaintext is never exposed and every operation requires unlocking first.
pub fn notes_submenu(scale: f32) -> (MenuEntry, Vec<String>) {
    let all = note_store::all();
    let locked = note_store::has_password() && !note_store::is_unlocked();
    let title = if locked {
        format!(
            "🔒 {} ({} · {})",
            tr("便条", "Notes"),
            all.len(),
            tr("已加密", "Locked")
        )
    } else {
        format!("{} ({})", tr("便条", "Notes"), all.len())
    };

    let mut items = Vec::new();
    let mut ids = Vec::new();
    if locked {
        items.push(MenuEntry::item(7501, tr("🔓 解锁便条…", "🔓 Unlock Notes…")));
    } else {
        items.push(MenuEntry::item(7502, tr("＋ 新建便条…", "＋ New Note…")));
        if note_store::has_password() {
            items.push(MenuEntry::item(7503, tr("🔒 立即锁定全部便条", "🔒 Lock All Notes Now")));
        }
    }
    items.push(MenuEntry::sep());

    if all.is_empty() {
        items.push(MenuEntry::disabled(tr("（暂无便条）", "(No notes yet)")));
    } else {
        for (i, n) in all.iter().take(25).enumerate() {
            let slot = i as u32;
            ids.push(n.id.clone());
            let state_tag = if n.hidden {
                tr("已隐藏", "Hidden")
            } else {
                tr("桌面", "Desktop")
            };

            let mut sub_items = Vec::new();
            if locked {
                sub_items.push(MenuEntry::disabled(tr(
                    "🔒 便条已加密，需先解锁才能操作",
                    "🔒 Encrypted — unlock required before any action",
                )));
                sub_items.push(MenuEntry::sep());
                sub_items.push(MenuEntry::item(
                    7600 + slot,
                    tr("查看 / 编辑（先解锁）…", "View / Edit (Unlock)…"),
                ));
                if n.hidden {
                    sub_items.push(MenuEntry::item(
                        7800 + slot,
                        tr("置于桌面（先解锁）", "Place on Desktop (Unlock)"),
                    ));
                } else {
                    sub_items.push(MenuEntry::item(
                        7700 + slot,
                        tr("隐藏（从桌面隐藏 · 先解锁）", "Hide from Desktop (Unlock)"),
                    ));
                }
                sub_items.push(MenuEntry::sep());
                sub_items.push(MenuEntry::item(
                    7900 + slot,
                    tr("销毁（先解锁）", "Delete (Unlock)"),
                ));

                items.push(MenuEntry::submenu(
                    format!(
                        "{}. 🔒 [{}] {}",
                        i + 1,
                        state_tag,
                        tr("已加密便条", "Encrypted Note")
                    ),
                    sub_items,
                ));
            } else {
                let preview_body = if !n.title.trim().is_empty() && !n.text.trim().is_empty() {
                    format!("{}\n{}", n.title.trim(), n.text.trim())
                } else if !n.title.trim().is_empty() {
                    n.title.trim().to_string()
                } else if !n.text.trim().is_empty() {
                    n.text.trim().to_string()
                } else {
                    tr("（空白便条）", "(Empty note)").to_string()
                };
                sub_items.push(build_text_preview_entry(&preview_body, scale));
                sub_items.push(MenuEntry::sep());
                sub_items.push(MenuEntry::item(7600 + slot, tr("查看 / 编辑…", "View / Edit…")));
                if n.hidden {
                    sub_items.push(MenuEntry::item(7800 + slot, tr("置于桌面", "Place on Desktop")));
                } else {
                    sub_items.push(MenuEntry::item(
                        7700 + slot,
                        tr("隐藏（从桌面隐藏）", "Hide from Desktop"),
                    ));
                }
                sub_items.push(MenuEntry::sep());
                sub_items.push(MenuEntry::item(7900 + slot, tr("销毁", "Delete")));

                let short: String = n.preview().chars().take(24).collect();
                items.push(MenuEntry::submenu(
                    format!("{}. [{}] {}  ({})", i + 1, state_tag, short, n.time_text()),
                    sub_items,
                ));
            }
        }
    }

    items.push(MenuEntry::sep());
    items.push(MenuEntry::item(7599, tr("便条设置…", "Note Settings…")));
    (MenuEntry::submenu(title, items), ids)
}

pub fn handle_notes_menu_cmd(owner_hwnd: HWND, cmd: u32, note_ids: &[String]) -> NotesMenuAction {
    let ensure_unlocked = || -> bool {
        if note_store::has_password() && !note_store::is_unlocked() {
            dialogs::unlock_notes_interactive(owner_hwnd)
        } else {
            true
        }
    };

    match cmd {
        7501 => {
            let _ = dialogs::unlock_notes_interactive(owner_hwnd);
            NotesMenuAction::Handled
        }
        7502 => NotesMenuAction::CreateNewNote,
        7503 => {
            note_store::lock();
            NotesMenuAction::Handled
        }
        7599 => NotesMenuAction::OpenNoteSettings,
        c if (7600..7700).contains(&c) => {
            if let Some(id) = note_ids.get((c - 7600) as usize) {
                if ensure_unlocked() {
                    if let Some(note) = note_store::all().into_iter().find(|n| &n.id == id) {
                        match dialogs::show_note_editor(&note) {
                            NoteEditOutcome::Saved(u) => {
                                note_store::update(&u);
                            }
                            NoteEditOutcome::Deleted(del_id) => {
                                note_store::remove(&del_id);
                            }
                            NoteEditOutcome::Cancelled => {}
                        }
                    }
                }
            }
            NotesMenuAction::Handled
        }
        c if (7700..7800).contains(&c) => {
            if let Some(id) = note_ids.get((c - 7700) as usize) {
                if ensure_unlocked() {
                    if !note_store::set_hidden(id, true) {
                        let err = note_store::last_error();
                        if !err.is_empty() {
                            dialogs::msg_warn(tr("隐藏便条失败", "Failed to Hide Note"), &err);
                        }
                    }
                }
            }
            NotesMenuAction::Handled
        }
        c if (7800..7900).contains(&c) => {
            if let Some(id) = note_ids.get((c - 7800) as usize) {
                if ensure_unlocked() {
                    if !note_store::set_hidden(id, false) {
                        let err = note_store::last_error();
                        if !err.is_empty() {
                            dialogs::msg_warn(tr("置于桌面失败", "Failed to Place Note on Desktop"), &err);
                        }
                    }
                }
            }
            NotesMenuAction::Handled
        }
        c if (7900..8000).contains(&c) => {
            if let Some(id) = note_ids.get((c - 7900) as usize) {
                if ensure_unlocked() {
                    if dialogs::ask_yes_no(
                        tr("销毁便条", "Delete Note"),
                        tr("确定要永久销毁这张便条吗？此操作无法恢复。", "Permanently delete this note? This cannot be undone."),
                    ) {
                        note_store::remove(id);
                    }
                }
            }
            NotesMenuAction::Handled
        }
        _ => NotesMenuAction::NotHandled,
    }
}

fn handle_shared_menu_cmd(st: &mut OverlayState, cmd: u32) -> bool {
    match cmd {
        6016 | 6024 | 6032 | 6048 | 6064 => {
            let sz = (cmd - 6000) as i32;
            let mut cfg = st.cfg.lock();
            cfg.appearance.icon_size = sz;
            let _ = cfg.save(false);
            drop(cfg);
            repaint_overlay(st);
            true
        }
        6101 | 6102 | 6103 => {
            let mode = match cmd {
                6102 => BoxViewMode::Details,
                6103 => BoxViewMode::Preview,
                _ => BoxViewMode::Tiles,
            };
            let mut cfg = st.cfg.lock();
            cfg.appearance.item_view = mode.as_str().to_string();
            for b in cfg.boxes.iter_mut() {
                b.view = mode.as_str().to_string();
            }
            let _ = cfg.save(false);
            drop(cfg);
            for bs in st.box_states.values_mut() {
                bs.scroll_y = 0.0;
            }
            repaint_overlay(st);
            true
        }
        7090 => true,
        7098 => {
            (st.on_action)(OverlayAction::ClipboardClear);
            true
        }
        7099 => {
            (st.on_action)(OverlayAction::OpenSettings(Some("粘贴板".to_string())));
            true
        }
        c if (7101..=7199).contains(&c) => {
            (st.on_action)(OverlayAction::ClipboardActivate((c - 7100) as usize));
            true
        }
        c if (7201..=7299).contains(&c) => {
            (st.on_action)(OverlayAction::ClipboardPaste((c - 7200) as usize));
            true
        }
        c if (7301..=7399).contains(&c) => {
            (st.on_action)(OverlayAction::ClipboardRemove((c - 7300) as usize));
            true
        }
        _ => false,
    }
}

fn hide_desktop_menu_entry(cmd: u32, visible: bool) -> MenuEntry {
    MenuEntry::checked(cmd, tr("隐藏桌面窗口", "Hide Desktop Boxes"), visible)
}

#[allow(dead_code)]
fn show_empty_menu(st: &mut OverlayState, sx: i32, sy: i32) {
    let cfg_snap = st.cfg.lock().clone();
    let cur_sz = cfg_snap.appearance.icon_size;
    let view_mode = BoxViewMode::from_str_lossy(&cfg_snap.appearance.item_view);
    let wp_pinned = cfg_snap.wallpaper.pinned;
    let (notes_menu, note_ids) = notes_submenu(st.scale);
    let entries = vec![
        MenuEntry::item(1001, tr("立即整理桌面", "Organize Desktop Now")),
        MenuEntry::item(1017, tr("按当前屏幕智能重排窗口", "Smart Reflow Windows to Screen")),
        view_submenu(cur_sz, view_mode, 6101, 6103, 6102),
        MenuEntry::item(1002, tr("新建便条", "New Note")),
        notes_menu,
        clipboard_submenu(&st.clipboard, &cfg_snap, st.scale),
        MenuEntry::submenu(
            tr("换壁纸", "Wallpaper"),
            vec![
                MenuEntry::item(1010, tr("上一张", "Previous")),
                MenuEntry::item(1011, tr("下一张", "Next")),
                MenuEntry::item(1012, tr("随机一张", "Random")),
                MenuEntry::checked(1013, tr("固定当天的壁纸", "Pin Today's Wallpaper"), wp_pinned),
            ],
        ),
        MenuEntry::item(1003, tr("立即更新天气", "Refresh Weather")),
        MenuEntry::item(1004, tr("立即对时", "Sync Time (NTP)")),
        MenuEntry::item(1005, tr("搜索文件…", "Search Files…")),
        MenuEntry::item(1016, tr("电脑清理大师…", "PC Cleaner Master…")),
        if note_store::has_password() && note_store::is_unlocked() {
            MenuEntry::item(1006, tr("锁定所有便条", "Lock All Notes"))
        } else {
            MenuEntry::disabled(tr("锁定所有便条", "Lock All Notes"))
        },
        MenuEntry::sep(),
        MenuEntry::checked(1014, tr("显示日期与天气", "Show Date & Weather"), cfg_snap.datetime.enabled),
        MenuEntry::checked(1015, tr("资源监控", "Resource Monitor"), cfg_snap.monitor.enabled),
        MenuEntry::checked(
            1018,
            tr("接管桌面空白处右键", "Take Over Empty Desktop Right-Click"),
            cfg_snap.general.takeover_desktop_right_click,
        ),
        MenuEntry::checked(1007, tr("开机自动启动", "Start with Windows"), st.auto_start_enabled),
        MenuEntry::item(1008, tr("设置…", "Settings…")),
        hide_desktop_menu_entry(1009, st.visible),
        MenuEntry::item(1099, tr("退出", "Exit")),
    ];
    if let Some(cmd) = show_popup_menu(st.hwnd, sx, sy, &entries) {
        if handle_shared_menu_cmd(st, cmd) {
            return;
        }
        match handle_notes_menu_cmd(st.hwnd, cmd, &note_ids) {
            NotesMenuAction::Handled => {
                pin_above_desktop(st.hwnd);
                repaint_overlay(st);
                return;
            }
            NotesMenuAction::CreateNewNote => {
                create_new_note(st);
                return;
            }
            NotesMenuAction::OpenNoteSettings => {
                (st.on_action)(OverlayAction::OpenSettings(Some("便条".to_string())));
                return;
            }
            NotesMenuAction::NotHandled => {}
        }
        match cmd {
            1001 => { refresh_items_inner(st); repaint_overlay(st); }
            1017 => { apply_smart_default_layout(st); repaint_overlay(st); }
            1002 => create_new_note(st),
            1003 => (st.on_action)(OverlayAction::RefreshWeather),
            1004 => (st.on_action)(OverlayAction::NtpSyncNow),
            1005 => (st.on_action)(OverlayAction::ShowSearch),
            1016 => (st.on_action)(OverlayAction::OpenCleaner),
            1006 => { note_store::lock(); repaint_overlay(st); }
            1014 => {
                let turned_on = {
                    let mut cfg = st.cfg.lock();
                    cfg.datetime.enabled = !cfg.datetime.enabled;
                    let on = cfg.datetime.enabled;
                    let _ = cfg.save(false);
                    on
                };
                if turned_on && st.weather.is_none() {
                    (st.on_action)(OverlayAction::RefreshWeather);
                }
                repaint_overlay(st);
            }
            1015 => {
                {
                    let mut cfg = st.cfg.lock();
                    cfg.monitor.enabled = !cfg.monitor.enabled;
                    let _ = cfg.save(false);
                }
                (st.on_action)(OverlayAction::MonitorConfigChanged);
                repaint_overlay(st);
            }
            1018 => (st.on_action)(OverlayAction::ToggleDesktopRightClick),
            1007 => (st.on_action)(OverlayAction::ToggleAutoStart),
            1008 => (st.on_action)(OverlayAction::OpenSettings(None)),
            1009 => (st.on_action)(OverlayAction::HideOverlay),
            1010 => (st.on_action)(OverlayAction::WallpaperStep(-1)),
            1011 => (st.on_action)(OverlayAction::WallpaperStep(1)),
            1012 => (st.on_action)(OverlayAction::WallpaperStep(0)),
            1013 => (st.on_action)(OverlayAction::WallpaperStep(2)),
            1099 => (st.on_action)(OverlayAction::ExitApp),
            _ => {}
        }
    }
}

fn show_box_menu(st: &mut OverlayState, bid: &str, sx: i32, sy: i32) {
    let (cur_sz, view_mode, is_merged, auto_size, auto_arr, locked, autohide, takeover_rc) = {
        let cfg = st.cfg.lock();
        let view_mode = cfg.box_view_mode(bid);
        if bid == "merged" {
            (
                cfg.appearance.icon_size,
                view_mode,
                true,
                cfg.merged.auto_size,
                cfg.merged.auto_arrange,
                cfg.merged.locked,
                cfg.merged.autohide,
                cfg.general.takeover_desktop_right_click,
            )
        } else if let Some(b) = cfg.boxes.iter().find(|b| b.id == bid) {
            (
                cfg.appearance.icon_size,
                view_mode,
                false,
                false,
                b.auto_arrange,
                b.locked,
                b.autohide,
                cfg.general.takeover_desktop_right_click,
            )
        } else {
            return;
        }
    };

    let (notes_menu, note_ids) = notes_submenu(st.scale);
    let mut entries = vec![
        MenuEntry::item(2001, tr("立即整理桌面", "Organize Desktop Now")),
        view_submenu(cur_sz, view_mode, 2051, 2053, 2052),
        MenuEntry::item(2002, tr("新建便条", "New Note")),
        notes_menu,
        clipboard_submenu(&st.clipboard, &st.cfg.lock(), st.scale),
        MenuEntry::sep(),
        MenuEntry::item(2003, tr("全选", "Select All")),
        MenuEntry::item(2004, tr("取消选择", "Clear Selection")),
        MenuEntry::item(2005, tr("重命名窗口…", "Rename Box…")),
    ];
    if is_merged {
        entries.push(MenuEntry::item(2010, tr("新建分类页签…", "New Category Tab…")));
        let active_tab_info = {
            let cfg = st.cfg.lock();
            cfg.tab_boxes()
                .into_iter()
                .find(|t| t.id == cfg.merged.active_tab)
                .map(|t| (t.id.clone(), t.name.clone(), !t.is_builtin_tab()))
        };
        if let Some((_tid, tname, can_del)) = active_tab_info {
            let mut sub = vec![MenuEntry::item(2012, tr("重命名…", "Rename…"))];
            if can_del {
                sub.push(MenuEntry::item(2013, tr("删除此页签", "Delete This Tab")));
            }
            entries.push(MenuEntry::submenu(
                format!("{}{}", tr("当前页签：", "Current Tab: "), do_core::i18n::box_display_name(&tname)),
                sub,
            ));
        }
        entries.push(MenuEntry::checked(2011, tr("自动大小", "Auto Size"), auto_size));
    } else {
        entries.push(MenuEntry::item(2020, tr("添加文件…", "Add Files…")));
        entries.push(MenuEntry::item(2021, tr("添加文件夹…", "Add Folder…")));
        entries.push(MenuEntry::item(2022, tr("清空格子", "Clear Box")));
        entries.push(MenuEntry::item(2023, tr("从桌面移除这个格子", "Remove Box from Desktop")));
    }
    let arrange_lbl = if is_merged {
        tr("自动排列窗口（贴左上角）", "Auto-Arrange Window (Top-Left)")
    } else {
        tr("自动排列窗口（避让不重叠）", "Auto-Arrange Window (No Overlap)")
    };
    entries.extend([
        MenuEntry::checked(2030, arrange_lbl, auto_arr),
        MenuEntry::item(2031, tr("高度自适应内容", "Fit Height to Content")),
        MenuEntry::checked(2032, tr("锁定位置与尺寸", "Lock Position & Size"), locked),
        MenuEntry::checked(2033, tr("自动隐藏（缩到顶部）", "Auto-Hide (Roll to Top)"), autohide),
        MenuEntry::sep(),
        MenuEntry::checked(
            2042,
            tr("接管桌面空白处右键", "Take Over Empty Desktop Right-Click"),
            takeover_rc,
        ),
        MenuEntry::item(2040, tr("设置…", "Settings…")),
        hide_desktop_menu_entry(2041, st.visible),
        MenuEntry::item(2099, tr("退出", "Exit")),
    ]);

    if let Some(cmd) = show_popup_menu(st.hwnd, sx, sy, &entries) {
        if handle_shared_menu_cmd(st, cmd) {
            return;
        }
        match handle_notes_menu_cmd(st.hwnd, cmd, &note_ids) {
            NotesMenuAction::Handled => {
                pin_above_desktop(st.hwnd);
                repaint_overlay(st);
                return;
            }
            NotesMenuAction::CreateNewNote => {
                create_new_note(st);
                return;
            }
            NotesMenuAction::OpenNoteSettings => {
                (st.on_action)(OverlayAction::OpenSettings(Some("便条".to_string())));
                return;
            }
            NotesMenuAction::NotHandled => {}
        }
        match cmd {
            2001 => { refresh_items_inner(st); repaint_overlay(st); }
            2002 => create_new_note(st),
            2003 => {
                let items = items_for_box(st, bid);
                if let Some(bs) = st.box_states.get_mut(bid) {
                    bs.selected_paths = items.iter().map(|i| i.path.to_ascii_lowercase()).collect();
                }
                repaint_overlay(st);
            }
            2004 => {
                if let Some(bs) = st.box_states.get_mut(bid) {
                    bs.selected_paths.clear();
                }
                repaint_overlay(st);
            }
            2005 => rename_box(st, bid),
            2010 => create_new_custom_tab(st),
            2012 => {
                let tid = st.cfg.lock().merged.active_tab.clone();
                let cur_name = st.cfg.lock().boxes.iter().find(|b| b.id == tid).map(|b| b.name.clone()).unwrap_or_default();
                if let Some(new_name) = dialogs::prompt_input("重命名页签", "输入新的页签名称：", &cur_name, false) {
                    let trimmed = new_name.trim();
                    if !trimmed.is_empty() {
                        let mut cfg = st.cfg.lock();
                        if let Some(b) = cfg.boxes.iter_mut().find(|b| b.id == tid) {
                            b.name = trimmed.to_string();
                        }
                        let _ = cfg.save(false);
                        drop(cfg);
                        repaint_overlay(st);
                    }
                }
            }
            2013 => {
                let tid = st.cfg.lock().merged.active_tab.clone();
                let mut cfg = st.cfg.lock();
                if cfg.boxes.iter().any(|b| b.id == tid && !b.is_builtin_tab()) {
                    cfg.boxes.retain(|b| b.id != tid);
                    cfg.merged.active_tab = cfg
                        .tab_boxes()
                        .first()
                        .map(|b| b.id.clone())
                        .unwrap_or_else(|| "system".to_string());
                    let _ = cfg.save(false);
                }
                drop(cfg);
                refresh_items_inner(st);
                repaint_overlay(st);
            }
            2011 => {
                let mut cfg = st.cfg.lock();
                cfg.merged.auto_size = !cfg.merged.auto_size;
                let _ = cfg.save(false);
                drop(cfg);
                repaint_overlay(st);
            }
            2020 => {
                let files = dialogs::pick_files_dialog("添加文件到格子", true);
                if !files.is_empty() {
                    let mut cfg = st.cfg.lock();
                    if let Some(b) = cfg.boxes.iter_mut().find(|b| b.id == bid) {
                        let pins = b.pins.get_or_insert_with(Vec::new);
                        for f in files {
                            let s = f.to_string_lossy().into_owned();
                            if !pins.iter().any(|x| x.eq_ignore_ascii_case(&s)) {
                                pins.push(s);
                            }
                        }
                        let _ = cfg.save(false);
                    }
                    drop(cfg);
                    refresh_items_inner(st);
                    repaint_overlay(st);
                }
            }
            2021 => {
                if let Some(dir) = dialogs::pick_folder_dialog("添加文件夹到格子") {
                    let s = dir.to_string_lossy().into_owned();
                    let mut cfg = st.cfg.lock();
                    if let Some(b) = cfg.boxes.iter_mut().find(|b| b.id == bid) {
                        let pins = b.pins.get_or_insert_with(Vec::new);
                        if !pins.iter().any(|x| x.eq_ignore_ascii_case(&s)) {
                            pins.push(s);
                        }
                        let _ = cfg.save(false);
                    }
                    drop(cfg);
                    refresh_items_inner(st);
                    repaint_overlay(st);
                }
            }
            2022 => {
                let mut cfg = st.cfg.lock();
                if let Some(b) = cfg.boxes.iter_mut().find(|b| b.id == bid) {
                    b.pins = Some(Vec::new());
                    let _ = cfg.save(false);
                }
                drop(cfg);
                refresh_items_inner(st);
                repaint_overlay(st);
            }
            2023 => {
                let mut cfg = st.cfg.lock();
                cfg.boxes.retain(|b| b.id != bid);
                let _ = cfg.save(false);
                drop(cfg);
                st.box_states.remove(bid);
                refresh_items_inner(st);
                repaint_overlay(st);
            }
            2030 => {
                {
                    let mut cfg = st.cfg.lock();
                    if bid == "merged" {
                        cfg.merged.auto_arrange = !cfg.merged.auto_arrange;
                    } else if let Some(b) = cfg.boxes.iter_mut().find(|b| b.id == bid) {
                        b.auto_arrange = !b.auto_arrange;
                    }
                }
                arrange_windows(st);
                repaint_overlay(st);
            }
            2031 => {
                let mut cfg = st.cfg.lock();
                if bid == "merged" {
                    cfg.merged.height = 0.0;
                } else if let Some(b) = cfg.boxes.iter_mut().find(|b| b.id == bid) {
                    b.height = 0.0;
                }
                let _ = cfg.save(false);
                drop(cfg);
                repaint_overlay(st);
            }
            2032 => handle_title_button(st, bid, TitleBtnKind::Lock),
            2033 => handle_title_button(st, bid, TitleBtnKind::Dock),
            2051 | 2052 | 2053 => {
                let mode = match cmd {
                    2052 => BoxViewMode::Details,
                    2053 => BoxViewMode::Preview,
                    _ => BoxViewMode::Tiles,
                };
                let mut cfg = st.cfg.lock();
                cfg.set_box_view_mode(bid, mode);
                let _ = cfg.save(false);
                drop(cfg);
                if let Some(bs) = st.box_states.get_mut(bid) {
                    bs.scroll_y = 0.0;
                }
                repaint_overlay(st);
            }
            2042 => (st.on_action)(OverlayAction::ToggleDesktopRightClick),
            2040 => (st.on_action)(OverlayAction::OpenSettings(None)),
            2041 => (st.on_action)(OverlayAction::HideOverlay),
            2099 => (st.on_action)(OverlayAction::ExitApp),
            _ => {}
        }
    }
}

fn show_tab_menu(st: &mut OverlayState, tid: &str, sx: i32, sy: i32) {
    let is_builtin = st
        .cfg
        .lock()
        .boxes
        .iter()
        .find(|b| b.id == tid)
        .map(|b| b.is_builtin_tab())
        .unwrap_or(true);
    let mut entries = vec![
        MenuEntry::item(2501, "切换到这个页签"),
        MenuEntry::item(2502, "重命名页签…"),
    ];
    if !is_builtin {
        entries.push(MenuEntry::item(2503, "删除这个页签"));
    }
    entries.push(MenuEntry::item(2504, "新建分类页签…"));
    entries.push(MenuEntry::item(2505, "设置…"));
    if let Some(cmd) = show_popup_menu(st.hwnd, sx, sy, &entries) {
        match cmd {
            2501 => {
                let mut cfg = st.cfg.lock();
                cfg.merged.active_tab = tid.to_string();
                let _ = cfg.save(false);
                drop(cfg);
                repaint_overlay(st);
            }
            2502 => rename_box(st, tid),
            2503 => {
                let mut cfg = st.cfg.lock();
                cfg.boxes.retain(|b| b.id != tid);
                cfg.canonicalize();
                let _ = cfg.save(false);
                drop(cfg);
                refresh_items_inner(st);
                repaint_overlay(st);
            }
            2504 => create_new_custom_tab(st),
            2505 => (st.on_action)(OverlayAction::OpenSettings(Some("分类".to_string()))),
            _ => {}
        }
    }
}

fn show_item_menu(st: &mut OverlayState, bid: &str, item: &DesktopItem, sx: i32, sy: i32) {
    let is_system_tab = bid == "merged" && {
        let cfg = st.cfg.lock();
        cfg.boxes
            .iter()
            .any(|b| b.id == cfg.merged.active_tab && b.kind == "system")
    };
    if is_system_tab || desktop_model::is_virtual_shell_path(&item.path) {
        let mut entries = vec![MenuEntry::item(3201, tr("打开", "Open"))];
        if !desktop_model::is_virtual_shell_path(&item.path) {
            entries.push(MenuEntry::item(3203, tr("复制完整路径", "Copy Full Path")));
        }
        if let Some(cmd) = show_popup_menu(st.hwnd, sx, sy, &entries) {
            match cmd {
                3201 => desktop_model::open_desktop_item_path(&item.path),
                3203 => {
                    let _ = copy_text_to_clipboard(&item.path);
                }
                _ => {}
            }
        }
        return;
    }

    if item.missing {
        let entries = vec![
            MenuEntry::disabled("现在找不到这一项"),
            MenuEntry::item(3001, "从格子里移走"),
            MenuEntry::item(3002, "复制路径"),
        ];
        if let Some(cmd) = show_popup_menu(st.hwnd, sx, sy, &entries) {
            if cmd == 3001 {
                remove_from_pin_box(st, bid, &[item.path.clone()]);
            } else if cmd == 3002 {
                let _ = copy_text_to_clipboard(&item.path);
            }
        }
        return;
    }

    let sel_paths: Vec<String> = {
        let items = items_for_box(st, bid);
        let sel = st
            .box_states
            .get(bid)
            .map(|b| &b.selected_paths)
            .cloned()
            .unwrap_or_default();
        if sel.contains(&item.path.to_ascii_lowercase()) && sel.len() > 1 {
            items
                .into_iter()
                .filter(|i| sel.contains(&i.path.to_ascii_lowercase()))
                .map(|i| i.path)
                .collect()
        } else {
            vec![item.path.clone()]
        }
    };

    // Cross-directory multi-select: native SHBindToParent only supports a single parent folder,
    // so show a complete batch menu instead of silently dropping all items except the first.
    if sel_paths.len() > 1 && !do_core::native::are_paths_in_same_parent(&sel_paths) {
        let is_pin_box = st
            .cfg
            .lock()
            .boxes
            .iter()
            .any(|b| b.id == bid && b.is_pin_box());
        let header = if do_core::i18n::is_en() {
            format!("{} items selected (multiple folders)", sel_paths.len())
        } else {
            format!("已选中 {} 项（跨多个目录）", sel_paths.len())
        };
        let mut entries = vec![
            MenuEntry::disabled(&header),
            MenuEntry::sep(),
            MenuEntry::item(3301, tr("全部打开", "Open All")),
            MenuEntry::item(3302, tr("复制全部路径", "Copy All Paths")),
        ];
        if is_pin_box {
            entries.push(MenuEntry::item(3303, tr("从此格子移出", "Remove from This Box")));
        }
        entries.push(MenuEntry::sep());
        entries.push(MenuEntry::item(3304, tr("删除到回收站", "Delete to Recycle Bin")));
        if let Some(c) = show_popup_menu(st.hwnd, sx, sy, &entries) {
            match c {
                3301 => {
                    for p in &sel_paths {
                        desktop_model::open_desktop_item_path(p);
                    }
                }
                3302 => {
                    let _ = copy_text_to_clipboard(&sel_paths.join("\r\n"));
                }
                3303 => remove_from_pin_box(st, bid, &sel_paths),
                3304 => {
                    let _ = recycle_delete(&sel_paths);
                    refresh_items_inner(st);
                    repaint_overlay(st);
                }
                _ => {}
            }
        }
        return;
    }

    match show_shell_context_menu_with_rename(&sel_paths, sx, sy, &[], sel_paths.len() == 1) {
        Ok(ShellMenuOutcome::Rename) => {
            if let Some(path) = sel_paths.first() {
                rename_desktop_item(st, bid, path);
            }
        }
        Ok(_) => {}
        Err(_) => {
            // Fallback menu if Shell COM fails
            let mut fb = vec![
                MenuEntry::item(3101, tr("打开", "Open")),
                MenuEntry::item(3102, tr("打开文件所在位置", "Open File Location")),
            ];
            if sel_paths.len() == 1 {
                fb.push(MenuEntry::item(3105, tr("重命名…", "Rename…")));
            }
            fb.push(MenuEntry::item(3103, tr("属性", "Properties")));
            fb.push(MenuEntry::item(3104, tr("删除到回收站", "Delete to Recycle Bin")));
            if let Some(c) = show_popup_menu(st.hwnd, sx, sy, &fb) {
                match c {
                    3101 => { desktop_model::open_desktop_item_path(&item.path); }
                    3102 => { let _ = open_in_explorer_select(&item.path); }
                    3103 => { let _ = open_properties(&item.path); }
                    3105 => {
                        if let Some(path) = sel_paths.first() {
                            rename_desktop_item(st, bid, path);
                        }
                    }
                    3104 => {
                        let _ = recycle_delete(&sel_paths);
                        refresh_items_inner(st);
                        repaint_overlay(st);
                    }
                    _ => {}
                }
            }
        }
    }
}

fn validate_rename_target(new_name: &str) -> Result<(), &'static str> {
    if new_name.is_empty() {
        return Err("名称不能为空");
    }
    if new_name == "." || new_name == ".." {
        return Err("名称不能为 . 或 ..");
    }
    if new_name.ends_with('.') || new_name.ends_with(' ') {
        return Err("名称不能以句点或空格结尾");
    }
    if new_name
        .chars()
        .any(|c| matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|') || c.is_control())
    {
        return Err("名称不能包含 \\ / : * ? \" < > | 等非法字符");
    }
    Ok(())
}

fn rename_desktop_item(st: &mut OverlayState, bid: &str, old_path: &str) {
    let old_p = std::path::PathBuf::from(old_path);
    let Some(parent) = old_p.parent() else {
        dialogs::msg_warn(tr("重命名失败", "Rename Failed"), tr("无法确定父目录。", "Cannot determine parent folder."));
        return;
    };
    let Some(old_name) = old_p.file_name().map(|n| n.to_string_lossy().into_owned()) else {
        return;
    };
    let is_dir = old_p.is_dir();
    let label = if is_dir {
        tr("请输入新的文件夹名称：", "Enter a new folder name:")
    } else {
        tr("请输入新的名称（请保留扩展名）：", "Enter a new name (keep extension):")
    };
    let Some(raw) = dialogs::prompt_rename_input(tr("重命名", "Rename"), label, &old_name, is_dir) else {
        return;
    };
    let new_name = raw.trim().to_string();
    if new_name == old_name {
        return;
    }
    if let Err(reason) = validate_rename_target(&new_name) {
        dialogs::msg_warn(tr("名称无效", "Invalid Name"), reason);
        return;
    }
    let new_p = parent.join(&new_name);
    let case_only = new_name.eq_ignore_ascii_case(&old_name);
    if !is_dir {
        let old_ext = old_p
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let new_ext = new_p
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if old_ext != new_ext
            && !dialogs::ask_yes_no(
                tr("更改文件扩展名", "Change File Extension"),
                tr(
                    "如果改变文件扩展名，可能会导致文件不可用。确定要更改吗？",
                    "Changing the file extension may make the file unusable. Are you sure you want to change it?",
                ),
            )
        {
            return;
        }
    }
    if !case_only && new_p.exists() {
        dialogs::msg_warn(
            tr("重命名失败", "Rename Failed"),
            &format!("{}: {}", tr("同名文件或文件夹已存在", "An item with that name already exists"), new_name),
        );
        return;
    }
    match do_core::native::shell_rename_item(old_path, &new_name) {
        Ok(true) => {}
        Ok(false) => return, // User cancelled UAC or Windows confirmation prompt
        Err(e) => {
            dialogs::msg_warn(
                tr("重命名失败", "Rename Failed"),
                &format!("{} ({e})", tr("文件可能正在使用中或没有权限", "File may be in use or access denied")),
            );
            return;
        }
    }

    let new_path_str = new_p.to_string_lossy().into_owned();
    // Keep custom pin boxes pointing to the renamed item instead of leaving a broken ghost.
    {
        let mut cfg = st.cfg.lock();
        let mut changed = false;
        for b in cfg.boxes.iter_mut() {
            if let Some(ref mut pins) = b.pins {
                for p in pins.iter_mut() {
                    if p.eq_ignore_ascii_case(old_path) {
                        *p = new_path_str.clone();
                        changed = true;
                    }
                }
            }
        }
        if changed {
            let _ = cfg.save(false);
        }
    }
    if let Some(bs) = st.box_states.get_mut(bid) {
        bs.selected_paths.retain(|p| !p.eq_ignore_ascii_case(old_path));
        bs.selected_paths.insert(new_path_str.to_ascii_lowercase());
    }
    refresh_items_inner(st);
    repaint_overlay(st);
}

fn remove_from_pin_box(st: &mut OverlayState, bid: &str, paths: &[String]) {
    let mut cfg = st.cfg.lock();
    if let Some(b) = cfg.boxes.iter_mut().find(|b| b.id == bid) {
        if let Some(ref mut pins) = b.pins {
            pins.retain(|p| !paths.iter().any(|r| r.eq_ignore_ascii_case(p)));
        }
        let _ = cfg.save(false);
    }
    drop(cfg);
    refresh_items_inner(st);
    repaint_overlay(st);
}

fn show_date_menu(st: &mut OverlayState, sx: i32, sy: i32) {
    let (todo_vis, mode, locked) = {
        let cfg = st.cfg.lock();
        (cfg.todos.panel_visible, cfg.datetime.mode.clone(), cfg.datetime.locked)
    };
    let entries = vec![
        MenuEntry::item(4001, tr("添加待办…", "Add Todo…")),
        MenuEntry::checked(4002, tr("显示待办窗口", "Show Todo Panel"), todo_vis),
        MenuEntry::checked(4022, tr("锁定位置", "Lock Position"), locked),
        MenuEntry::sep(),
        MenuEntry::item(4003, tr("放大 (+10%)", "Zoom In (+10%)")),
        MenuEntry::item(4004, tr("缩小 (-10%)", "Zoom Out (-10%)")),
        MenuEntry::item(4005, tr("恢复原始大小（100%）", "Reset Size (100%)")),
        MenuEntry::item(4006, tr("刷新天气", "Refresh Weather")),
        MenuEntry::submenu(
            tr("日期视图", "Date View"),
            vec![
                MenuEntry::checked(4010, tr("日视图", "Day View"), mode == "day"),
                MenuEntry::checked(4011, tr("周视图", "Week View"), mode == "week"),
                MenuEntry::checked(4012, tr("月视图", "Month View"), mode == "month"),
            ],
        ),
        MenuEntry::sep(),
        MenuEntry::item(4020, tr("设置…", "Settings…")),
        MenuEntry::item(4021, tr("隐藏日期面板", "Hide Date Panel")),
    ];
    if let Some(cmd) = show_popup_menu(st.hwnd, sx, sy, &entries) {
        match cmd {
            4001 => add_todo_prompt(st),
            4002 => {
                let mut cfg = st.cfg.lock();
                cfg.todos.panel_visible = !cfg.todos.panel_visible;
                let _ = cfg.save(false);
                drop(cfg);
                repaint_overlay(st);
            }
            4003 | 4004 | 4005 => {
                let mut cfg = st.cfg.lock();
                cfg.datetime.scale = match cmd {
                    4003 => (cfg.datetime.scale + 0.1).min(2.4),
                    4004 => (cfg.datetime.scale - 0.1).max(0.8),
                    _ => 1.0,
                };
                let _ = cfg.save(false);
                drop(cfg);
                repaint_overlay(st);
            }
            4006 => (st.on_action)(OverlayAction::RefreshWeather),
            4010..=4012 => {
                let mut cfg = st.cfg.lock();
                cfg.datetime.mode = match cmd {
                    4011 => "week".to_string(),
                    4012 => "month".to_string(),
                    _ => "day".to_string(),
                };
                st.date_rt.nav_offset = 0;
                let _ = cfg.save(false);
                drop(cfg);
                repaint_overlay(st);
            }
            4020 => (st.on_action)(OverlayAction::OpenSettings(Some("日期与天气".to_string()))),
            4021 => {
                let mut cfg = st.cfg.lock();
                cfg.datetime.enabled = false;
                let _ = cfg.save(false);
                drop(cfg);
                repaint_overlay(st);
            }
            4022 => {
                let mut cfg = st.cfg.lock();
                cfg.datetime.locked = !cfg.datetime.locked;
                let _ = cfg.save(false);
            }
            _ => {}
        }
    }
}

fn show_todo_menu(st: &mut OverlayState, row_id: Option<String>, sx: i32, sy: i32) {
    let done_cnt = todo_store::done_count();
    let (folded, locked) = {
        let cfg = st.cfg.lock();
        (cfg.todos.folded, cfg.todos.locked)
    };
    let mut entries = Vec::new();
    if row_id.is_some() {
        entries.push(MenuEntry::item(4501, tr("切换完成状态", "Toggle Done")));
        entries.push(MenuEntry::item(4502, tr("删除这条", "Delete Item")));
        entries.push(MenuEntry::sep());
    }
    entries.push(MenuEntry::item(4503, tr("添加待办…", "Add Todo…")));
    if done_cnt > 0 {
        entries.push(MenuEntry::item(4504, format!("{} ({})", tr("清除已完成", "Clear Completed"), done_cnt)));
    }
    entries.push(MenuEntry::item(4505, if folded { tr("展开", "Expand") } else { tr("折叠", "Collapse") }));
    entries.push(MenuEntry::checked(4508, tr("锁定位置", "Lock Position"), locked));
    entries.push(MenuEntry::item(4506, tr("隐藏待办窗口", "Hide Todo Panel")));
    entries.push(MenuEntry::item(4507, tr("设置…", "Settings…")));

    if let Some(cmd) = show_popup_menu(st.hwnd, sx, sy, &entries) {
        match cmd {
            4501 => {
                if let Some(id) = row_id {
                    todo_store::toggle(&id);
                    repaint_overlay(st);
                }
            }
            4502 => {
                if let Some(id) = row_id {
                    todo_store::remove(&id);
                    repaint_overlay(st);
                }
            }
            4503 => add_todo_prompt(st),
            4504 => {
                todo_store::clear_done();
                repaint_overlay(st);
            }
            4505 => {
                let mut cfg = st.cfg.lock();
                cfg.todos.folded = !cfg.todos.folded;
                let _ = cfg.save(false);
                drop(cfg);
                repaint_overlay(st);
            }
            4506 => {
                let mut cfg = st.cfg.lock();
                cfg.todos.panel_visible = false;
                let _ = cfg.save(false);
                drop(cfg);
                repaint_overlay(st);
            }
            4507 => (st.on_action)(OverlayAction::OpenSettings(Some("日期与天气".to_string()))),
            4508 => {
                let mut cfg = st.cfg.lock();
                cfg.todos.locked = !cfg.todos.locked;
                let _ = cfg.save(false);
            }
            _ => {}
        }
    }
}

fn show_note_menu(st: &mut OverlayState, note_id: &str, sx: i32, sy: i32) {
    let locked = note_store::has_password() && !note_store::is_unlocked();
    let Some(note) = note_store::all().into_iter().find(|n| n.id == note_id) else {
        return;
    };
    let entries = if locked {
        vec![
            MenuEntry::item(5001, tr("解锁便条…", "Unlock Notes…")),
            MenuEntry::item(5002, tr("新建便条", "New Note")),
            MenuEntry::item(5003, tr("隐藏这张便条", "Hide Note")),
            MenuEntry::checked(5004, tr("锁定在桌面", "Pin to Desktop"), note.pinned),
            MenuEntry::item(5005, tr("销毁这张便条", "Delete Note")),
            MenuEntry::item(5006, tr("便条设置…", "Note Settings…")),
        ]
    } else {
        let color_names = if do_core::i18n::is_en() {
            ["Yellow", "Orange", "Pink", "Blue", "Green", "Purple", "White", "Gray"]
        } else {
            ["鹅黄", "暖橙", "柔粉", "天蓝", "淡绿", "浅紫", "素白", "暖灰"]
        };
        let c_items: Vec<MenuEntry> = note_store::COLORS
            .iter()
            .enumerate()
            .map(|(i, hex)| MenuEntry::checked(5100 + i as u32, color_names[i], note.color.eq_ignore_ascii_case(hex)))
            .collect();
        let mut v = vec![
            MenuEntry::item(5010, tr("编辑…", "Edit…")),
            MenuEntry::item(5002, tr("新建便条", "New Note")),
            MenuEntry::submenu(tr("背景色", "Background Color"), c_items),
            MenuEntry::item(5011, if note.folded { tr("展开便条", "Expand Note") } else { tr("折叠成一条", "Fold Note") }),
            MenuEntry::item(5012, tr("高度改为跟随内容", "Fit Height to Content")),
            MenuEntry::item(5013, tr("用当前背景色做默认", "Set Color as Default")),
        ];
        if note_store::has_password() {
            v.push(MenuEntry::item(5014, tr("立即锁定全部便条", "Lock All Notes Now")));
        }
        v.extend([
            MenuEntry::sep(),
            MenuEntry::item(5003, tr("隐藏这张便条", "Hide Note")),
            MenuEntry::checked(5004, tr("锁定在桌面", "Pin to Desktop"), note.pinned),
            MenuEntry::item(5005, tr("销毁这张便条", "Delete Note")),
            MenuEntry::item(5006, tr("便条设置…", "Note Settings…")),
        ]);
        v
    };

    if let Some(cmd) = show_popup_menu(st.hwnd, sx, sy, &entries) {
        match cmd {
            5001 => {
                let _ = dialogs::unlock_notes_interactive(st.hwnd);
                pin_above_desktop(st.hwnd);
                repaint_overlay(st);
            }
            5002 => create_new_note(st),
            5003 => {
                if !locked || dialogs::unlock_notes_interactive(st.hwnd) {
                    note_store::set_hidden(note_id, true);
                    pin_above_desktop(st.hwnd);
                    repaint_overlay(st);
                }
            }
            5004 => {
                if !locked || dialogs::unlock_notes_interactive(st.hwnd) {
                    note_store::set_pinned(note_id, !note.pinned);
                    pin_above_desktop(st.hwnd);
                    repaint_overlay(st);
                }
            }
            5005 => {
                if !locked || dialogs::unlock_notes_interactive(st.hwnd) {
                    if dialogs::ask_yes_no(
                        tr("销毁便条", "Delete Note"),
                        tr("确定要永久销毁这张便条吗？此操作无法恢复。", "Permanently delete this note? This cannot be undone."),
                    ) {
                        note_store::remove(note_id);
                        repaint_overlay(st);
                    }
                }
            }
            5006 => (st.on_action)(OverlayAction::OpenSettings(Some("便条".to_string()))),
            5010 => {
                match dialogs::show_note_editor(&note) {
                    NoteEditOutcome::Saved(u) => { note_store::update(&u); repaint_overlay(st); }
                    NoteEditOutcome::Deleted(id) => { note_store::remove(&id); repaint_overlay(st); }
                    NoteEditOutcome::Cancelled => {}
                }
            }
            5011 => {
                let mut n = note;
                n.folded = !n.folded;
                note_store::update(&n);
                repaint_overlay(st);
            }
            5012 => {
                let mut n = note;
                n.height = 0.0;
                note_store::update(&n);
                repaint_overlay(st);
            }
            5013 => {
                let mut cfg = st.cfg.lock();
                cfg.notes.default_color = note.color;
                let _ = cfg.save(false);
            }
            5014 => {
                note_store::lock();
                repaint_overlay(st);
            }
            c if (5100..5108).contains(&c) => {
                let mut n = note;
                n.color = note_store::COLORS[(c - 5100) as usize].to_string();
                note_store::update(&n);
                repaint_overlay(st);
            }
            _ => {}
        }
    }
}

fn handle_monitor_edit_ctrl(st: &mut OverlayState, cmd: &str) {
    if let Some(gid) = cmd.strip_prefix("swap_") {
        if let Some(g) = do_core::config::MonitorGroup::from_id(gid) {
            let mut cfg = st.cfg.lock();
            cfg.monitor.swap_group_column(g);
            let _ = cfg.save(false);
        }
        repaint_overlay(st);
        return;
    }
    let (is_up, gid) = if let Some(rest) = cmd.strip_prefix("up_") {
        (true, rest)
    } else if let Some(rest) = cmd.strip_prefix("dn_") {
        (false, rest)
    } else {
        return;
    };
    let Some(g) = do_core::config::MonitorGroup::from_id(gid) else {
        return;
    };
    let same_col = st
        .monitor_rt
        .group_rects
        .iter()
        .find(|(grp, _, _)| *grp == g)
        .map(|(_, is_r, _)| *is_r)
        .unwrap_or(false);
    let mut visible_in_col: Vec<(do_core::config::MonitorGroup, f32)> = st
        .monitor_rt
        .group_rects
        .iter()
        .filter(|(_, is_r, _)| *is_r == same_col)
        .map(|(grp, _, rc)| (*grp, rc.y))
        .collect();
    visible_in_col.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
    if let Some(pos) = visible_in_col.iter().position(|(grp, _)| *grp == g) {
        let neighbor = if is_up && pos > 0 {
            Some(visible_in_col[pos - 1].0)
        } else if !is_up && pos + 1 < visible_in_col.len() {
            Some(visible_in_col[pos + 1].0)
        } else {
            None
        };
        if let Some(nb) = neighbor {
            let mut cfg = st.cfg.lock();
            cfg.monitor.swap_groups_in_layout(g, nb);
            let _ = cfg.save(false);
        }
        repaint_overlay(st);
    }
}

fn compute_monitor_drag_insert(
    st: &OverlayState,
    x: f32,
    y: f32,
) -> Option<(bool, Option<do_core::config::MonitorGroup>, RectF)> {
    let two_col = st.cfg.lock().monitor.columns == 2 && st.monitor_rt.right_col_rect.is_some();
    let to_right = if two_col {
        if let (Some(lr), Some(rr)) = (st.monitor_rt.left_col_rect, st.monitor_rt.right_col_rect) {
            let mid_x = (lr.x + lr.w + rr.x) * 0.5;
            x >= mid_x
        } else {
            false
        }
    } else {
        false
    };
    let col_rc = if to_right {
        st.monitor_rt.right_col_rect.or(st.monitor_rt.left_col_rect)?
    } else {
        st.monitor_rt.left_col_rect?
    };

    let mut cards: Vec<(do_core::config::MonitorGroup, RectF)> = st
        .monitor_rt
        .group_rects
        .iter()
        .filter(|(_, is_r, _)| *is_r == to_right)
        .map(|(g, _, rc)| (*g, *rc))
        .collect();
    cards.sort_by(|a, b| a.1.y.partial_cmp(&b.1.y).unwrap_or(std::cmp::Ordering::Equal));

    if cards.is_empty() {
        return Some((
            to_right,
            None,
            RectF::new(col_rc.x, col_rc.y + 4.0, col_rc.w, 3.0),
        ));
    }
    for (g, rc) in &cards {
        if y < rc.y + rc.h * 0.5 {
            return Some((
                to_right,
                Some(*g),
                RectF::new(col_rc.x, rc.y - 4.5, col_rc.w, 3.0),
            ));
        }
    }
    let last_rc = cards.last().unwrap().1;
    Some((
        to_right,
        None,
        RectF::new(col_rc.x, last_rc.y + last_rc.h + 2.5, col_rc.w, 3.0),
    ))
}

fn build_net_adapter_menu_items(
    cur_mode: &str,
    cur_active_name: &str,
    adapters: &[do_services::monitor::NetAdapterInfo],
) -> (Vec<MenuEntry>, Vec<String>) {
    let is_auto = cur_mode.trim().is_empty() || cur_mode.eq_ignore_ascii_case("auto");
    let is_all = cur_mode.eq_ignore_ascii_case("all");
    let auto_lbl = if is_auto && !cur_active_name.is_empty() {
        format!(
            "{}（{}：{}）",
            tr("智能选择", "Smart Auto"),
            tr("当前", "Active"),
            cur_active_name
        )
    } else {
        tr("智能选择（自动主网卡）", "Smart Auto (Primary Adapter)").to_string()
    };

    let mut items = vec![
        MenuEntry::checked(5600, &auto_lbl, is_auto),
        MenuEntry::checked(5601, tr("全部物理网卡汇总", "All Physical Adapters"), is_all),
    ];
    let mut aliases = Vec::new();
    if !adapters.is_empty() {
        items.push(MenuEntry::sep());
        for (i, a) in adapters.iter().take(24).enumerate() {
            let status = if !a.is_up {
                tr("未连接", "Disconnected").to_string()
            } else if a.down_bps + a.up_bps > 64.0 {
                format!(
                    "↓{} ↑{}",
                    do_services::monitor::fmt_net_rate(a.down_bps),
                    do_services::monitor::fmt_net_rate(a.up_bps)
                )
            } else {
                tr("已连接", "Connected").to_string()
            };
            let short_desc: String = a.description.chars().take(28).collect();
            let text = if short_desc.is_empty() {
                format!("{}  [{}]", a.alias, status)
            } else {
                format!("{}  [{}]  ({})", a.alias, status, short_desc)
            };
            let checked = !is_auto && !is_all && a.alias == cur_mode;
            items.push(MenuEntry::checked(5610 + i as u32, &text, checked));
            aliases.push(a.alias.clone());
        }
    }
    (items, aliases)
}

fn apply_net_adapter_choice(st: &mut OverlayState, target: String, aliases: &[String], cmd: u32) -> bool {
    let next = match cmd {
        5600 => "auto".to_string(),
        5601 => "all".to_string(),
        c if c >= 5610 => {
            let idx = (c - 5610) as usize;
            if let Some(a) = aliases.get(idx) {
                a.clone()
            } else {
                return false;
            }
        }
        _ => return false,
    };
    let _ = target;
    {
        let mut cfg = st.cfg.lock();
        cfg.monitor.net_adapter = next.clone();
        let _ = cfg.save(false);
    }
    st.monitor_snap.net_adapter_mode = next.clone();
    st.monitor_snap.net_adapter = if next == "all" {
        tr("全部物理网卡", "All Adapters").to_string()
    } else if next == "auto" {
        st.monitor_snap
            .net_adapters
            .iter()
            .find(|a| a.is_up && a.is_hardware && !a.is_tunnel)
            .or_else(|| st.monitor_snap.net_adapters.first())
            .map(|a| a.alias.clone())
            .unwrap_or_default()
    } else {
        next
    };
    st.monitor_snap.net_down_bps = 0.0;
    st.monitor_snap.net_up_bps = 0.0;
    st.monitor_snap.net_down_history.clear();
    st.monitor_snap.net_up_history.clear();

    (st.on_action)(OverlayAction::MonitorConfigChanged);
    repaint_overlay(st);
    true
}

fn show_net_adapter_menu(st: &mut OverlayState, sx: i32, sy: i32) {
    let cur_mode = st.cfg.lock().monitor.net_adapter.clone();
    let adapters = if st.monitor_snap.net_adapters.is_empty() {
        do_services::monitor::sample_net_interfaces()
    } else {
        st.monitor_snap.net_adapters.clone()
    };
    let (items, aliases) = build_net_adapter_menu_items(&cur_mode, &st.monitor_snap.net_adapter, &adapters);
    if let Some(cmd) = show_popup_menu(st.hwnd, sx, sy, &items) {
        let _ = apply_net_adapter_choice(st, cur_mode, &aliases, cmd);
    }
}

fn show_monitor_menu(st: &mut OverlayState, sx: i32, sy: i32) {
    let m = st.cfg.lock().monitor.clone();
    let adapters = if st.monitor_snap.net_adapters.is_empty() {
        do_services::monitor::sample_net_interfaces()
    } else {
        st.monitor_snap.net_adapters.clone()
    };
    let (net_items, net_aliases) =
        build_net_adapter_menu_items(&m.net_adapter, &st.monitor_snap.net_adapter, &adapters);
    let mut entries = vec![
        MenuEntry::checked(5536, tr("锁定位置", "Lock Position"), m.locked),
        MenuEntry::checked(5535, tr("排版编辑模式（移动模块）", "Layout Edit Mode (Reorder)"), st.monitor_rt.edit_mode),
        MenuEntry::item(5534, tr("自定义指标、样式与排列…", "Customize Metrics, Styles & Layout…")),
        MenuEntry::submenu(
            tr("显示模块", "Modules"),
            vec![
                MenuEntry::checked(5501, tr("时钟", "Clock"), m.group_enabled(do_core::config::MonitorGroup::Clock)),
                MenuEntry::checked(5502, tr("处理器", "CPU"), m.group_enabled(do_core::config::MonitorGroup::Cpu)),
                MenuEntry::checked(5503, tr("显卡", "GPU"), m.group_enabled(do_core::config::MonitorGroup::Gpu)),
                MenuEntry::checked(5504, tr("内存", "Memory"), m.group_enabled(do_core::config::MonitorGroup::Memory)),
                MenuEntry::checked(5505, tr("网络", "Network"), m.group_enabled(do_core::config::MonitorGroup::Net)),
                MenuEntry::checked(5506, tr("磁盘与存储", "Disk & Storage"), m.group_enabled(do_core::config::MonitorGroup::Disk)),
                MenuEntry::checked(5507, tr("电源与系统", "Power & System"), m.group_enabled(do_core::config::MonitorGroup::System)),
            ],
        ),
        MenuEntry::submenu(tr("切换监控网卡", "Network Adapter"), net_items),
        MenuEntry::submenu(
            tr("面板排列", "Arrangement"),
            vec![
                MenuEntry::checked(5515, tr("单列纵向", "1 Column"), m.columns != 2),
                MenuEntry::checked(5516, tr("双列紧凑", "2 Columns"), m.columns == 2),
            ],
        ),
        MenuEntry::item(5510, tr("放大 (+10%)", "Zoom In (+10%)")),
        MenuEntry::item(5511, tr("缩小 (-10%)", "Zoom Out (-10%)")),
        MenuEntry::item(5512, tr("恢复原始大小（100%）", "Reset Size (100%)")),
        MenuEntry::submenu(
            tr("底板浓度", "Backdrop Opacity"),
            vec![
                MenuEntry::checked(5520, tr("全透明 (0%)", "Transparent (0%)"), m.opacity == 0),
                MenuEntry::checked(5521, tr("极轻 (14%)", "Light (14%)"), m.opacity == 14),
                MenuEntry::checked(5522, tr("适中 (26%)", "Medium (26%)"), m.opacity == 26),
                MenuEntry::checked(5523, tr("浓郁 (46%)", "Dense (46%)"), m.opacity == 46),
            ],
        ),
        MenuEntry::sep(),
        MenuEntry::item(5530, tr("设置…", "Settings…")),
        MenuEntry::item(5531, tr("传感器诊断…", "Sensor Diagnostics…")),
    ];
    if do_core::diagnostics::is_elevated() || do_services::monitor::sensor_client_try_fresh().is_some() {
        entries.push(MenuEntry::disabled(tr("✓ 监控传感器（管理员运行中）", "✓ Sensor Host (Running as Admin)")));
    } else {
        entries.push(MenuEntry::item(5532, tr("以管理员启动监控传感器（免重启）", "Start Sensor Host as Admin (No Restart)")));
    }
    entries.push(MenuEntry::item(5533, tr("隐藏监控面板", "Hide Monitor Panel")));

    if let Some(cmd) = show_popup_menu(st.hwnd, sx, sy, &entries) {
        if cmd == 5535 {
            st.monitor_rt.edit_mode = !st.monitor_rt.edit_mode;
            st.monitor_rt.drag_group = None;
            st.monitor_rt.drag_insert = None;
            repaint_overlay(st);
            return;
        }
        if cmd == 5534 {
            let pal = st.pal;
            if let Some(updated) = crate::monitor_metrics_window::show_monitor_metrics_window(st.hwnd, &m, &pal) {
                {
                    let mut cfg = st.cfg.lock();
                    cfg.monitor = updated;
                    let _ = cfg.save(false);
                }
                (st.on_action)(OverlayAction::MonitorConfigChanged);
                repaint_overlay(st);
            }
            return;
        }
        if cmd == 5600 || cmd == 5601 || cmd >= 5610 {
            let _ = apply_net_adapter_choice(st, m.net_adapter, &net_aliases, cmd);
            return;
        }
        let mut mon_changed = false;
        {
            let mut cfg = st.cfg.lock();
            match cmd {
                5501 => { cfg.monitor.toggle_group(do_core::config::MonitorGroup::Clock); mon_changed = true; }
                5502 => { cfg.monitor.toggle_group(do_core::config::MonitorGroup::Cpu); mon_changed = true; }
                5503 => { cfg.monitor.toggle_group(do_core::config::MonitorGroup::Gpu); mon_changed = true; }
                5504 => { cfg.monitor.toggle_group(do_core::config::MonitorGroup::Memory); mon_changed = true; }
                5505 => { cfg.monitor.toggle_group(do_core::config::MonitorGroup::Net); mon_changed = true; }
                5506 => { cfg.monitor.toggle_group(do_core::config::MonitorGroup::Disk); mon_changed = true; }
                5507 => { cfg.monitor.toggle_group(do_core::config::MonitorGroup::System); mon_changed = true; }
                5515 => { cfg.monitor.columns = 1; }
                5516 => { cfg.monitor.columns = 2; }
                5510 => cfg.monitor.scale = (cfg.monitor.scale + 0.1).min(2.4),
                5511 => cfg.monitor.scale = (cfg.monitor.scale - 0.1).max(0.7),
                5512 => cfg.monitor.scale = 1.0,
                5520 => cfg.monitor.opacity = 0,
                5521 => cfg.monitor.opacity = 14,
                5522 => cfg.monitor.opacity = 26,
                5523 => cfg.monitor.opacity = 46,
                5533 => { cfg.monitor.enabled = false; mon_changed = true; }
                5536 => { cfg.monitor.locked = !cfg.monitor.locked; }
                _ => {}
            }
            let _ = cfg.save(false);
        }
        match cmd {
            5530 => (st.on_action)(OverlayAction::OpenSettings(Some("资源监控".to_string()))),
            5531 => {
                do_services::monitor::write_sensor_report(&do_core::app_info::data_dir());
                let p = do_core::app_info::data_dir().join("sensors.txt");
                let _ = shell_open(&p.to_string_lossy(), "open", "");
            }
            5532 => (st.on_action)(OverlayAction::ElevateAsAdmin),
            _ => {
                if mon_changed {
                    (st.on_action)(OverlayAction::MonitorConfigChanged);
                }
                repaint_overlay(st);
            }
        }
    }
}

fn add_todo_prompt(st: &mut OverlayState) {
    if let Some(txt) = dialogs::prompt_input("添加待办", "请输入待办内容：", "", false) {
        if todo_store::add(&txt).is_some() {
            repaint_overlay(st);
        }
    }
}

fn create_new_note(st: &mut OverlayState) {
    if note_store::has_password() && !note_store::is_unlocked() {
        if !dialogs::unlock_notes_interactive(st.hwnd) {
            return;
        }
    }
    let (color, w, h, edit_on_create) = {
        let cfg = st.cfg.lock();
        (cfg.notes.default_color.clone(), cfg.notes.default_width, cfg.notes.default_height, cfg.notes.edit_on_create)
    };
    match note_store::add("", "", &color, w, h) {
        Some(item) => {
            repaint_overlay(st);
            if edit_on_create {
                match dialogs::show_note_editor(&item) {
                    NoteEditOutcome::Saved(u) => { note_store::update(&u); repaint_overlay(st); }
                    NoteEditOutcome::Deleted(id) => { note_store::remove(&id); repaint_overlay(st); }
                    NoteEditOutcome::Cancelled => {}
                }
            }
        }
        None => {
            let err = note_store::last_error();
            if !err.is_empty() {
                dialogs::msg_warn("无法新建便条", &err);
            }
        }
    }
}

fn create_new_custom_tab(st: &mut OverlayState) {
    if let Some(name) = dialogs::prompt_input("新建分类页签", "请输入分类页签名称：", "新分类", false) {
        let t = name.trim();
        if t.is_empty() {
            return;
        }
        let id = format!("tab_{}", &uuid::Uuid::new_v4().simple().to_string()[..6]);
        let mut cfg = st.cfg.lock();
        cfg.boxes.push(BoxSpec {
            id: id.clone(),
            name: t.to_string(),
            kind: "custom".to_string(),
            recent_days: 7,
            ..Default::default()
        });
        cfg.merged.active_tab = id;
        let _ = cfg.save(false);
        drop(cfg);
        refresh_items_inner(st);
        repaint_overlay(st);
    }
}
