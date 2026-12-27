use crate::d2d::{FontWeight, HwndSurface, Painter, TextAlign};
use crate::dialogs;
use crate::overlay_widgets::RectF;
use do_core::config::ScreenshotCfg;
use do_core::i18n::tr;
use do_core::native::{to_wide, try_force_foreground};
use do_core::palette::Rgba;
use do_core::screenshot::{self, CapturedScreen, OcrError, ScrollStitcher, ScrollStepOutcome};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{BOOL, COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DwmGetWindowAttribute, DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS,
};
use windows::Win32::Graphics::Gdi::{BeginPaint, EndPaint, InvalidateRect, ScreenToClient, PAINTSTRUCT};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetKeyState, ReleaseCapture, SendInput, SetCapture, SetFocus, INPUT, INPUT_0,
    INPUT_MOUSE, MOUSEEVENTF_WHEEL, MOUSEINPUT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    ChildWindowFromPointEx, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
    EnumWindows, GetAncestor, GetClassNameW, GetCursorPos, GetMessageW, GetWindowLongPtrW,
    GetWindowLongW, GetWindowRect, GetWindowTextW, IsIconic, IsWindowVisible, KillTimer,
    LoadCursorW, PostMessageW, RegisterClassW, SetCursor, SetLayeredWindowAttributes, SetTimer,
    SetWindowDisplayAffinity, SetWindowLongPtrW, SetWindowLongW, ShowWindow, TranslateMessage,
    WindowFromPoint, CWP_SKIPDISABLED, CWP_SKIPINVISIBLE, CWP_SKIPTRANSPARENT, GA_ROOT,
    GWLP_USERDATA, GWL_EXSTYLE, HMENU, IDC_ARROW, IDC_CROSS, LWA_ALPHA, MSG, SW_SHOW,
    SW_SHOWNOACTIVATE, WDA_EXCLUDEFROMCAPTURE, WM_DESTROY, WM_ERASEBKGND, WM_KEYDOWN,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_PAINT, WM_RBUTTONUP, WM_TIMER,
    WM_VSCROLL, WNDCLASSW, WS_BORDER, WS_CHILD, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP, WS_VISIBLE,
};

fn prompt_font_for_height(screen_h: i32) -> f32 {
    if screen_h >= 2000 {
        16.0
    } else if screen_h >= 1300 {
        14.0
    } else {
        12.0
    }
}

fn prompt_alpha(elapsed_secs: f32) -> f32 {
    if elapsed_secs < 3.0 {
        1.0
    } else if elapsed_secs < 5.0 {
        ((5.0 - elapsed_secs) / 2.0).clamp(0.0, 1.0)
    } else {
        0.0
    }
}

pub(crate) const ANNOT_COLORS: &[(&str, Rgba)] = &[
    ("#E53935", Rgba::rgb(0xE5, 0x39, 0x35)),
    ("#FB8C00", Rgba::rgb(0xFB, 0x8C, 0x00)),
    ("#FDD835", Rgba::rgb(0xFD, 0xD8, 0x35)),
    ("#43A047", Rgba::rgb(0x43, 0xA0, 0x47)),
    ("#1E88E5", Rgba::rgb(0x1E, 0x88, 0xE5)),
    ("#8E24AA", Rgba::rgb(0x8E, 0x24, 0xAA)),
    ("#FFFFFF", Rgba::rgb(0xFF, 0xFF, 0xFF)),
    ("#212121", Rgba::rgb(0x21, 0x21, 0x21)),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ToolKind {
    None,
    Rect,
    Ellipse,
    Arrow,
    Brush,
    Highlighter,
    Text,
    Mosaic,
}

#[derive(Debug, Clone)]
pub(crate) enum Annotation {
    Rect { x0: f32, y0: f32, x1: f32, y1: f32, color: Rgba, width: f32 },
    Ellipse { x0: f32, y0: f32, x1: f32, y1: f32, color: Rgba, width: f32 },
    Arrow { x0: f32, y0: f32, x1: f32, y1: f32, color: Rgba, width: f32 },
    Stroke { pts: Vec<(f32, f32)>, color: Rgba, width: f32, highlighter: bool },
    Text { x: f32, y: f32, text: String, color: Rgba, size: f32 },
    Mosaic { x0: f32, y0: f32, x1: f32, y1: f32, block: i32 },
}

#[derive(Debug, Clone, Copy)]
enum DragMode {
    None,
    Selecting { sx: f32, sy: f32 },
    MovingSel { sx: f32, sy: f32, ox: f32, oy: f32 },
    ResizeHandle(usize),
    Drawing { sx: f32, sy: f32 },
}

#[derive(Debug, Clone)]
pub struct ScreenshotResult {
    pub updated_color: String,
    pub updated_width: i32,
    pub disable_ocr_tip: bool,
    pub translate_text: Option<String>,
    pub record_region: Option<(i32, i32, u32, u32)>,
}

struct LongDoc {
    width: u32,
    height: u32,
    bgra: Vec<u8>,
    view_rect: RectF,
    scroll_y: f32,
}

struct ShotState {
    hwnd: HWND,
    cfg: ScreenshotCfg,
    screen: CapturedScreen,
    long_doc: Option<LongDoc>,
    surface: Option<HwndSurface>,
    sel: Option<RectF>,
    drag: DragMode,
    tool: ToolKind,
    color_hex: String,
    color: Rgba,
    stroke_w: i32,
    annotations: Vec<Annotation>,
    draft: Option<Annotation>,
    text_edit: Option<(HWND, f32, f32)>,
    toolbar_btns: Vec<(String, RectF)>,
    color_btns: Vec<(String, Rgba, RectF)>,
    width_btns: Vec<(i32, RectF)>,
    done: bool,
    disable_ocr_tip: bool,
    translate_text: Option<String>,
    record_region: Option<(i32, i32, u32, u32)>,
    opened_at: std::time::Instant,
}

fn run_screenshot_editor(
    cfg: &ScreenshotCfg,
    screen: CapturedScreen,
    initial_sel: Option<RectF>,
    long_doc: Option<LongDoc>,
) -> Option<ScreenshotResult> {
    let b = screen.bounds;
    unsafe {
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let cls = to_wide("DesktopOrganizerScreenshotWnd");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(shot_wnd_proc),
            hInstance: hinst.into(),
            hCursor: LoadCursorW(None, IDC_CROSS).unwrap_or_default(),
            lpszClassName: PCWSTR(cls.as_ptr()),
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);

        let col = Rgba::from_hex(&cfg.annot_color).unwrap_or(ANNOT_COLORS[0].1);
        let init_sel = long_doc.as_ref().map(|d| d.view_rect).or(initial_sel);
        let mut st = Box::new(ShotState {
            hwnd: HWND::default(),
            cfg: cfg.clone(),
            screen,
            long_doc,
            surface: None,
            sel: init_sel,
            drag: DragMode::None,
            tool: ToolKind::None,
            color_hex: cfg.annot_color.clone(),
            color: col,
            stroke_w: cfg.annot_width.clamp(1, 12),
            annotations: Vec::new(),
            draft: None,
            text_edit: None,
            toolbar_btns: Vec::new(),
            color_btns: Vec::new(),
            width_btns: Vec::new(),
            done: false,
            disable_ocr_tip: false,
            translate_text: None,
            record_region: None,
            opened_at: std::time::Instant::now(),
        });
        let st_ptr = &mut *st as *mut ShotState;

        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            PCWSTR(cls.as_ptr()),
            PCWSTR::null(),
            WS_POPUP,
            b.x,
            b.y,
            b.width,
            b.height,
            HWND::default(),
            HMENU::default(),
            hinst,
            None,
        )
        .ok()?;
        st.hwnd = hwnd;
        st.surface = HwndSurface::new_unscaled(hwnd, b.width as u32, b.height as u32).ok();
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, st_ptr as isize);

        let _ = ShowWindow(hwnd, SW_SHOW);
        try_force_foreground(hwnd);
        let _ = SetFocus(hwnd);
        let _ = SetTimer(hwnd, 2, 3050, None);
        let _ = InvalidateRect(hwnd, None, false);

        let mut msg = MSG::default();
        while !st.done && GetMessageW(&mut msg, HWND::default(), 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        let _ = KillTimer(hwnd, 2);
        let _ = DestroyWindow(hwnd);
        Some(ScreenshotResult {
            updated_color: st.color_hex,
            updated_width: st.stroke_w,
            disable_ocr_tip: st.disable_ocr_tip,
            translate_text: st.translate_text,
            record_region: st.record_region,
        })
    }
}

/// Immediately captures the entire virtual screen (all monitors) without opening the region
/// selector. Copies to clipboard and/or saves to disk according to `cfg`, then shows a
/// non-blocking 3-second floating toast notification.
pub fn run_fullscreen_screenshot(cfg: &ScreenshotCfg) -> Option<std::path::PathBuf> {
    let in_fullscreen = do_core::native::is_foreground_fullscreen();
    let screen = screenshot::capture_screen(cfg.include_cursor).ok()?;
    let copied = if cfg.copy_to_clipboard {
        screenshot::copy_bgra_to_clipboard(screen.width, screen.height, &screen.bgra).is_ok()
    } else {
        false
    };
    let saved = if cfg.auto_save || !cfg.copy_to_clipboard {
        screenshot::save_to_disk(screen.width, screen.height, &screen.bgra, cfg).ok()
    } else {
        None
    };

    if in_fullscreen {
        play_shutter_sound();
    } else {
        let subtitle = match (&saved, copied) {
            (Some(p), true) => {
                let name = p.file_name().and_then(|s| s.to_str()).unwrap_or(tr("已保存", "Saved"));
                format!("{} {}", tr("已保存并复制到剪贴板：", "Saved & copied: "), name)
            }
            (Some(p), false) => {
                let name = p.file_name().and_then(|s| s.to_str()).unwrap_or(tr("已保存", "Saved"));
                format!("{}{}", tr("已保存：", "Saved: "), name)
            }
            (None, true) => tr("已复制到剪贴板，可直接 Ctrl+V 粘贴", "Copied to clipboard (Ctrl+V to paste)").to_string(),
            (None, false) => tr("全屏截图已捕获", "Fullscreen screenshot captured").to_string(),
        };
        show_screenshot_toast_async(tr("✓ 全屏截图已完成", "✓ Fullscreen Screenshot Saved").to_string(), subtitle, 5000);
    }
    saved
}

/// Extracts the embedded `shutter.wav` to `<data_dir>/shutter.wav` on startup if missing.
pub fn ensure_shutter_sound_extracted() {
    let wav = do_core::res_pack::load_bytes(do_core::res_pack::ID_SHUTTER_WAV);
    if wav.is_empty() {
        return;
    }
    let path = do_core::app_info::data_dir().join("shutter.wav");
    if !path.exists() {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::write(&path, wav);
    }
}

/// Plays the embedded/extracted real camera shutter sound (`shutter.wav`) asynchronously
/// via `winmm.dll`. Uses zero UI windows so exclusive-fullscreen games never alt-tab or flicker.
fn play_shutter_sound() {
    #[link(name = "winmm")]
    extern "system" {
        fn PlaySoundW(psz_sound: *const u8, hmod: isize, fdw_sound: u32) -> i32;
    }
    const SND_ASYNC: u32 = 0x0001;
    const SND_NODEFAULT: u32 = 0x0002;
    const SND_MEMORY: u32 = 0x0004;
    const SND_FILENAME: u32 = 0x00020000;

    let path = do_core::app_info::data_dir().join("shutter.wav");
    if path.exists() {
        let wide = do_core::native::to_wide(&path.to_string_lossy());
        unsafe {
            if PlaySoundW(
                wide.as_ptr() as *const u8,
                0,
                SND_ASYNC | SND_NODEFAULT | SND_FILENAME,
            ) != 0
            {
                return;
            }
        }
    }
    let wav = do_core::res_pack::load_bytes(do_core::res_pack::ID_SHUTTER_WAV);
    if !wav.is_empty() {
        unsafe {
            let _ = PlaySoundW(
                wav.as_ptr(),
                0,
                SND_ASYNC | SND_NODEFAULT | SND_MEMORY,
            );
        }
    }
}

#[derive(Debug, Clone)]
struct WindowCandidate {
    hwnd: HWND,
    rect: RectF, // virtual-screen local coordinates
    title: String,
}

struct WinShotState {
    surface: Option<HwndSurface>,
    screen: CapturedScreen,
    windows: Vec<WindowCandidate>,
    hovered: Option<usize>,
    picked: Option<RectF>,
    done: bool,
    opened_at: std::time::Instant,
}

struct EnumCtx {
    origin_x: i32,
    origin_y: i32,
    max_w: i32,
    max_h: i32,
    out: Vec<WindowCandidate>,
}

unsafe extern "system" fn enum_window_cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let ctx = &mut *(lparam.0 as *mut EnumCtx);
    if !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
        return BOOL(1);
    }
    let mut cloaked: u32 = 0;
    let _ = DwmGetWindowAttribute(
        hwnd,
        DWMWA_CLOAKED,
        &mut cloaked as *mut u32 as *mut _,
        std::mem::size_of::<u32>() as u32,
    );
    if cloaked != 0 {
        return BOOL(1);
    }

    let mut cls_buf = [0u16; 128];
    let clen = GetClassNameW(hwnd, &mut cls_buf) as usize;
    let cls = String::from_utf16_lossy(&cls_buf[..clen]);
    if matches!(
        cls.as_str(),
        "DesktopOrganizerOverlayWnd"
            | "DesktopOrganizerScreenshotWnd"
            | "DesktopOrganizerScrollDragWnd"
            | "DesktopOrganizerScrollPickWnd"
            | "DesktopOrganizerScrollHudWnd"
            | "DeskHelpWinShotWnd"
            | "DeskHelpShotToastWnd"
            | "Progman"
            | "WorkerW"
            | "Windows.UI.Core.CoreWindow"
            | "ApplicationFrameWindow"
    ) {
        // Note: ApplicationFrameWindow hosts UWP apps (Settings/Store/etc.), keep it if it has a title!
        if cls != "ApplicationFrameWindow" {
            return BOOL(1);
        }
    }

    let mut rc = RECT::default();
    let got_dwm = DwmGetWindowAttribute(
        hwnd,
        DWMWA_EXTENDED_FRAME_BOUNDS,
        &mut rc as *mut RECT as *mut _,
        std::mem::size_of::<RECT>() as u32,
    )
    .is_ok();
    if !got_dwm && GetWindowRect(hwnd, &mut rc).is_err() {
        return BOOL(1);
    }

    let x0 = (rc.left - ctx.origin_x).clamp(0, ctx.max_w);
    let y0 = (rc.top - ctx.origin_y).clamp(0, ctx.max_h);
    let x1 = (rc.right - ctx.origin_x).clamp(0, ctx.max_w);
    let y1 = (rc.bottom - ctx.origin_y).clamp(0, ctx.max_h);
    let w = x1 - x0;
    let h = y1 - y0;
    if w < 24 || h < 24 {
        return BOOL(1);
    }

    let mut title_buf = [0u16; 160];
    let tlen = GetWindowTextW(hwnd, &mut title_buf) as usize;
    let title = String::from_utf16_lossy(&title_buf[..tlen]).trim().to_string();
    if title.is_empty() && cls != "Shell_TrayWnd" && cls != "Shell_SecondaryTrayWnd" {
        return BOOL(1);
    }
    let display_title = if title.is_empty() {
        "任务栏".to_string()
    } else {
        title
    };

    ctx.out.push(WindowCandidate {
        hwnd,
        rect: RectF::new(x0 as f32, y0 as f32, w as f32, h as f32),
        title: display_title,
    });
    BOOL(1)
}

fn collect_window_candidates(screen: &CapturedScreen) -> Vec<WindowCandidate> {
    let mut ctx = EnumCtx {
        origin_x: screen.bounds.x,
        origin_y: screen.bounds.y,
        max_w: screen.width as i32,
        max_h: screen.height as i32,
        out: Vec::new(),
    };
    unsafe {
        let _ = EnumWindows(Some(enum_window_cb), LPARAM(&mut ctx as *mut EnumCtx as isize));
    }
    // Fallback: whole virtual screen if cursor is over empty desktop
    ctx.out.push(WindowCandidate {
        hwnd: HWND::default(),
        rect: RectF::new(0.0, 0.0, screen.width as f32, screen.height as f32),
        title: "整个桌面".to_string(),
    });
    ctx.out
}

fn hit_window_candidate(windows: &[WindowCandidate], x: f32, y: f32) -> Option<usize> {
    windows.iter().position(|w| {
        x >= w.rect.x && x < w.rect.x + w.rect.w && y >= w.rect.y && y < w.rect.y + w.rect.h
    })
}

/// Interactive smart window screenshot: hovers over windows in real-time Z-order using DWM
/// shadow-free bounds, left-click captures the highlighted window (copy + save + 3s toast),
/// right-click or Esc cancels.
pub fn run_window_screenshot(cfg: &ScreenshotCfg) -> Option<std::path::PathBuf> {
    let screen = screenshot::capture_screen(cfg.include_cursor).ok()?;
    let b = screen.bounds;
    let windows = collect_window_candidates(&screen);

    let initial_hover = unsafe {
        let mut pt = windows::Win32::Foundation::POINT::default();
        if GetCursorPos(&mut pt).is_ok() {
            hit_window_candidate(&windows, (pt.x - b.x) as f32, (pt.y - b.y) as f32)
        } else {
            windows.first().map(|_| 0)
        }
    };

    let picked_rect = unsafe {
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let cls = to_wide("DeskHelpWinShotWnd");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(win_shot_wnd_proc),
            hInstance: hinst.into(),
            lpszClassName: PCWSTR(cls.as_ptr()),
            hCursor: LoadCursorW(None, IDC_CROSS).unwrap_or_default(),
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);

        let mut st = Box::new(WinShotState {
            surface: None,
            screen,
            windows,
            hovered: initial_hover,
            picked: None,
            done: false,
            opened_at: std::time::Instant::now(),
        });
        let st_ptr = &mut *st as *mut WinShotState;

        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            PCWSTR(cls.as_ptr()),
            PCWSTR(to_wide("智能窗口截图").as_ptr()),
            WS_POPUP,
            b.x,
            b.y,
            b.width,
            b.height,
            HWND::default(),
            HMENU::default(),
            hinst,
            None,
        )
        .ok()?;
        st.surface = HwndSurface::new_unscaled(hwnd, b.width as u32, b.height as u32).ok();
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, st_ptr as isize);

        let _ = ShowWindow(hwnd, SW_SHOW);
        try_force_foreground(hwnd);
        let _ = SetFocus(hwnd);
        let _ = SetTimer(hwnd, 2, 3050, None);
        let _ = InvalidateRect(hwnd, None, false);

        let mut msg = MSG::default();
        while !st.done && GetMessageW(&mut msg, HWND::default(), 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        let _ = KillTimer(hwnd, 2);
        let _ = DestroyWindow(hwnd);

        let res = st.picked.map(|r| (r, st.screen.width, st.screen.height, st.screen.bgra));
        res
    }?;

    let (rect, sw, sh, full_bgra) = picked_rect;
    let x0 = (rect.x.round() as i32).clamp(0, sw as i32) as u32;
    let y0 = (rect.y.round() as i32).clamp(0, sh as i32) as u32;
    let w = (rect.w.round() as i32).clamp(1, (sw - x0) as i32) as u32;
    let h = (rect.h.round() as i32).clamp(1, (sh - y0) as i32) as u32;

    let mut bgra = vec![0u8; (w * h * 4) as usize];
    for row in 0..h {
        let src_off = (((y0 + row) * sw + x0) * 4) as usize;
        let dst_off = (row * w * 4) as usize;
        bgra[dst_off..dst_off + (w * 4) as usize]
            .copy_from_slice(&full_bgra[src_off..src_off + (w * 4) as usize]);
    }

    let copied = if cfg.copy_to_clipboard {
        screenshot::copy_bgra_to_clipboard(w, h, &bgra).is_ok()
    } else {
        false
    };
    let saved = if cfg.auto_save || !cfg.copy_to_clipboard {
        screenshot::save_to_disk(w, h, &bgra, cfg).ok()
    } else {
        None
    };

    let subtitle = match (&saved, copied) {
        (Some(p), true) => {
            let name = p.file_name().and_then(|s| s.to_str()).unwrap_or(tr("已保存", "Saved"));
            format!("{} {}", tr("已保存并复制到剪贴板：", "Saved & copied: "), name)
        }
        (Some(p), false) => {
            let name = p.file_name().and_then(|s| s.to_str()).unwrap_or(tr("已保存", "Saved"));
            format!("{}{}", tr("已保存：", "Saved: "), name)
        }
        (None, true) => tr("已复制到剪贴板，可直接 Ctrl+V 粘贴", "Copied to clipboard (Ctrl+V to paste)").to_string(),
        (None, false) => format!("{} ({}×{})", tr("窗口截图已捕获", "Window screenshot captured"), w, h),
    };
    show_screenshot_toast_async(tr("✓ 窗口截图已完成", "✓ Window Screenshot Saved").to_string(), subtitle, 5000);
    saved
}

const SCROLL_MAX_HEIGHT: u32 = 32_768;
const TIMER_SCROLL_DRAG: usize = 33;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ScrollDir {
    None,
    Down,
    Up,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SettlePhase {
    Idle,
    WaitFirstProbe,
    WaitStableProbe,
}

struct ScrollDragState {
    hwnd: HWND,
    bg_screen: CapturedScreen,
    windows: Vec<WindowCandidate>,
    hovered_win: Option<usize>,
    target_win: Option<WindowCandidate>,
    dragging: bool,
    anchor_x: f32,
    anchor_y: f32,
    cur_x: f32,
    cur_y: f32,
    sel: Option<RectF>,
    abs_x: i32,
    abs_y: i32,
    cap_w: u32,
    cap_h: u32,
    stitcher: Option<ScrollStitcher>,
    last_dir: ScrollDir,
    scroll_delta: i32,
    settle_phase: SettlePhase,
    next_tick: std::time::Instant,
    first_probe: Option<Vec<u8>>,
    settle_retries: u32,
    cant_scroll: bool,
    use_sendinput_fallback: bool,
    layered: Option<crate::d2d::LayeredSurface>,
    last_paint_rect: Option<(i32, i32, i32, i32, u32, u32, bool)>,
    opened_at: std::time::Instant,
    cancelled: bool,
    done: bool,
}

fn find_deepest_child_at(root: HWND, screen_x: i32, screen_y: i32) -> HWND {
    if root.is_invalid() {
        return HWND::default();
    }
    let mut cur = root;
    unsafe {
        for _ in 0..8 {
            let mut pt = POINT { x: screen_x, y: screen_y };
            if !ScreenToClient(cur, &mut pt).as_bool() {
                break;
            }
            let next = ChildWindowFromPointEx(
                cur,
                pt,
                CWP_SKIPINVISIBLE | CWP_SKIPDISABLED | CWP_SKIPTRANSPARENT,
            );
            if next.is_invalid() || next == cur {
                break;
            }
            cur = next;
        }
    }
    cur
}

fn dispatch_scroll_to_window(
    target_top: HWND,
    box_cx: i32,
    box_cy: i32,
    cursor_pt: POINT,
    wheel_delta: i32,
    prefer_sendinput: bool,
) {
    unsafe {
        let lp = LPARAM(
            ((box_cx as i16 as u16 as u32) as usize | (((box_cy as i16 as u16 as u32) as usize) << 16))
                as isize,
        );
        let wp = WPARAM((((wheel_delta as i16 as u16 as usize) << 16)) & 0xFFFF_0000);

        // If the user's cursor is currently inside the target scrollable child window (and our
        // overlay has WS_EX_TRANSPARENT), SendInput routes natively to Chrome/UWP/WPS/Electron
        // without ever touching the user's cursor position.
        let deep_center = if !target_top.is_invalid() {
            find_deepest_child_at(target_top, box_cx, box_cy)
        } else {
            WindowFromPoint(POINT { x: box_cx, y: box_cy })
        };
        let under_cursor = WindowFromPoint(cursor_pt);
        let cursor_root = if !under_cursor.is_invalid() {
            GetAncestor(under_cursor, GA_ROOT)
        } else {
            HWND::default()
        };
        let cursor_in_target = !target_top.is_invalid()
            && (under_cursor == deep_center || cursor_root == target_top);

        if prefer_sendinput && cursor_in_target {
            let inp = INPUT {
                r#type: INPUT_MOUSE,
                Anonymous: INPUT_0 {
                    mi: MOUSEINPUT {
                        dx: 0,
                        dy: 0,
                        mouseData: wheel_delta as u32,
                        dwFlags: MOUSEEVENTF_WHEEL,
                        time: 0,
                        dwExtraInfo: 0,
                    },
                },
            };
            let _ = SendInput(&[inp], std::mem::size_of::<INPUT>() as i32);
            return;
        }

        if !deep_center.is_invalid() {
            let _ = PostMessageW(deep_center, WM_MOUSEWHEEL, wp, lp);
            if deep_center != target_top && !target_top.is_invalid() {
                let _ = PostMessageW(target_top, WM_MOUSEWHEEL, wp, lp);
            }
        }
        if prefer_sendinput && !deep_center.is_invalid() {
            // Classic Win32 line-scroll fallback for controls that ignore posted WM_MOUSEWHEEL
            let cmd = if wheel_delta < 0 { 1usize } else { 0usize }; // SB_LINEDOWN : SB_LINEUP
            let _ = PostMessageW(deep_center, WM_VSCROLL, WPARAM(cmd), LPARAM(0));
        }
    }
}

fn enable_transparent_passthrough(hwnd: HWND) {
    unsafe {
        let ex = GetWindowLongW(hwnd, GWL_EXSTYLE);
        let _ = SetWindowLongW(hwnd, GWL_EXSTYLE, ex | (WS_EX_TRANSPARENT.0 as i32));
    }
}

fn update_scroll_drag_rect(st: &mut ScrollDragState) {
    let sw = st.bg_screen.width as f32;
    let sh = st.bg_screen.height as f32;
    let win_rc = st
        .target_win
        .as_ref()
        .map(|w| w.rect)
        .unwrap_or_else(|| RectF::new(0.0, 0.0, sw, sh));

    let x0 = st.anchor_x.min(st.cur_x).clamp(0.0, (sw - 24.0).max(0.0));
    let x1 = st.anchor_x.max(st.cur_x).clamp(x0 + 24.0, sw);
    let sel_w = (x1 - x0).max(24.0);

    let win_top = win_rc.y.clamp(0.0, (sh - 90.0).max(0.0));
    let win_bot = (win_rc.y + win_rc.h - 14.0).clamp(win_top + 90.0, sh - 8.0);

    let sel_y: f32;
    let sel_h: f32;
    if st.stitcher.is_none() {
        // Initial box sizing: anchor_y to cur_y (clamped cleanly inside detected window)
        let raw_y0 = st.anchor_y.min(st.cur_y).clamp(0.0, (sh - 24.0).max(0.0));
        let raw_y1 = st.anchor_y.max(st.cur_y).clamp(raw_y0 + 24.0, win_bot.max(raw_y0 + 24.0));
        sel_y = raw_y0;
        sel_h = (raw_y1 - raw_y0).max(24.0);
    } else {
        // Once scrolling started, keep top anchor & vertical span locked cleanly inside window
        // (unless user adjusts width or pulls back up inside the middle of the window to resize).
        let locked_y0 = st.anchor_y.clamp(win_top, (win_bot - 80.0).max(win_top));
        let max_h = (win_bot - locked_y0).max(80.0);
        sel_y = locked_y0;
        if st.cur_y >= locked_y0 + 80.0 && st.cur_y < win_bot - 46.0 {
            sel_h = (st.cur_y - locked_y0).clamp(80.0, max_h);
        } else {
            sel_h = max_h;
        }
    }

    st.sel = Some(RectF::new(x0, sel_y, sel_w, sel_h));
    st.abs_x = st.bg_screen.bounds.x + x0.round() as i32;
    st.abs_y = st.bg_screen.bounds.y + sel_y.round() as i32;
    st.cap_w = sel_w.round().max(24.0) as u32;
    st.cap_h = sel_h.round().max(24.0) as u32;
}

fn determine_scroll_intent(st: &ScrollDragState) -> ScrollDir {
    let Some(sel) = st.sel else {
        return ScrollDir::None;
    };
    if sel.w < 60.0 || sel.h < 60.0 {
        return ScrollDir::None;
    }
    let sh = st.bg_screen.height as f32;
    let win_rc = st
        .target_win
        .as_ref()
        .map(|w| w.rect)
        .unwrap_or_else(|| RectF::new(0.0, 0.0, st.bg_screen.width as f32, sh));
    let win_top = win_rc.y.clamp(0.0, (sh - 90.0).max(0.0));
    let win_bot = (win_rc.y + win_rc.h - 14.0).clamp(win_top + 90.0, sh - 8.0);

    unsafe {
        if GetAsyncKeyState(0x28) < 0 {
            return ScrollDir::Down;
        }
        if GetAsyncKeyState(0x26) < 0 {
            return ScrollDir::Up;
        }
    }

    let down_trigger = (win_bot - 46.0).max(sel.y + 100.0);
    if st.cur_y >= down_trigger {
        return ScrollDir::Down;
    }
    if st.cur_y <= win_top + 40.0 || (st.stitcher.is_some() && st.cur_y < sel.y - 14.0) {
        return ScrollDir::Up;
    }
    ScrollDir::None
}

fn paint_scroll_drag_overlay(st: &mut ScrollDragState) {
    let Some(ref surf) = st.layered else { return };
    let sw = st.bg_screen.width as f32;
    let sh = st.bg_screen.height as f32;

    if let Ok(rt) = surf.begin_draw() {
        let p = Painter::new(&rt);
        let dim = Rgba::argb(92, 0, 0, 0);

        if let Some(sel) = st.sel {
            // Paint dim STRICTLY outside `sel`, leaving inside 100% transparent (alpha=0) so the
            // real scrolling window underneath shines through live at 60 FPS!
            p.fill_rect(0.0, 0.0, sw, sel.y, dim);
            p.fill_rect(0.0, sel.y + sel.h, sw, (sh - (sel.y + sel.h)).max(0.0), dim);
            p.fill_rect(0.0, sel.y, sel.x, sel.h, dim);
            p.fill_rect(sel.x + sel.w, sel.y, (sw - (sel.x + sel.w)).max(0.0), sel.h, dim);

            // Draw crisp 2.5px border strictly OUTSIDE `sel` so capture_region_bgra never catches it
            let border_col = if st.cant_scroll {
                Rgba::rgb(0xF5, 0x9E, 0x0B)
            } else {
                Rgba::rgb(0x3B, 0x82, 0xF6)
            };
            p.stroke_rounded_rect(
                (sel.x - 2.0).max(0.0),
                (sel.y - 2.0).max(0.0),
                (sel.w + 4.0).min(sw),
                (sel.h + 4.0).min(sh),
                2.0,
                border_col,
                2.5,
                false,
            );

            // Status pill outside the capture rectangle
            let (frames, total_h) = st
                .stitcher
                .as_ref()
                .map(|s| (s.frame_count, s.total_height))
                .unwrap_or((1, st.cap_h));
            let win_name: String = st
                .target_win
                .as_ref()
                .map(|w| w.title.chars().take(16).collect())
                .unwrap_or_default();
            let status = if st.cant_scroll {
                format!(
                    "⚠ {} · {}×{} px · {}",
                    tr("已到达边界 / 不可滚动", "At edge / not scrollable"),
                    st.cap_w,
                    total_h,
                    tr("松开左键进入编辑", "Release to edit")
                )
            } else if st.stitcher.is_some() {
                format!(
                    "📜 {} {} · {}×{} px · {}",
                    tr("已拼接", "Frames"),
                    frames,
                    st.cap_w,
                    total_h,
                    tr("拉到底部继续滚 / 改宽 / 松开左键编辑", "Pull edge to scroll / resize / release to edit")
                )
            } else {
                format!(
                    "{}{} · {}×{} px · {}",
                    if win_name.is_empty() { String::new() } else { format!("[{}] ", win_name) },
                    tr("实时选区", "Region"),
                    st.cap_w,
                    st.cap_h,
                    tr("拉至窗口底部自动滚屏，松开左键编辑", "Pull to window bottom to scroll · Release to edit")
                )
            };
            let bw = ((status.chars().count() as f32) * 8.2 + 28.0).clamp(240.0, sw - 24.0);
            let bh = 28.0;
            let bx = sel.x.clamp(8.0, (sw - bw - 8.0).max(8.0));
            let by = if sel.y >= bh + 10.0 {
                sel.y - bh - 6.0
            } else if sel.y + sel.h + bh + 10.0 <= sh {
                sel.y + sel.h + 6.0
            } else {
                8.0
            };
            p.fill_rounded_rect(bx, by, bw, bh, 6.0, Rgba::argb(232, 18, 22, 32));
            p.stroke_rounded_rect(bx, by, bw, bh, 6.0, border_col, 1.0, false);
            p.draw_text(
                &status,
                bx + 10.0,
                by,
                bw - 20.0,
                bh,
                11.5,
                FontWeight::SemiBold,
                Rgba::rgb(240, 246, 255),
                TextAlign::Left,
                true,
                false,
            );
        } else {
            // Pre-drag hover highlight: fill interior with alpha=2 (visually transparent, >=1 so
            // WS_EX_LAYERED still captures WM_LBUTTONDOWN instead of clicking through to apps!).
            let hit_clear = Rgba::argb(2, 0, 0, 0);
            if let Some(cand) = st.hovered_win.and_then(|i| st.windows.get(i)) {
                let r = cand.rect;
                p.fill_rect(0.0, 0.0, sw, r.y, dim);
                p.fill_rect(0.0, r.y + r.h, sw, (sh - (r.y + r.h)).max(0.0), dim);
                p.fill_rect(0.0, r.y, r.x, r.h, dim);
                p.fill_rect(r.x + r.w, r.y, (sw - (r.x + r.w)).max(0.0), r.h, dim);
                p.fill_rect(r.x, r.y, r.w, r.h, hit_clear);
                p.stroke_rounded_rect(r.x, r.y, r.w, r.h, 2.0, Rgba::rgb(0x3B, 0x82, 0xF6), 2.0, false);
            } else {
                p.fill_rect(0.0, 0.0, sw, sh, dim);
            }

            let alpha = prompt_alpha(st.opened_at.elapsed().as_secs_f32());
            if alpha > 0.0 {
                let tip = tr(
                    "按住左键画框（松开即普通截图；拉至窗口底部自动滚屏长截，可随时改宽）· 右键 / Esc 取消",
                    "Hold Left-Click & drag (release for region shot, or pull to window bottom to scroll & stitch) · Right-click / Esc cancel",
                );
                let fs = prompt_font_for_height(st.bg_screen.height as i32);
                let scale = fs / 12.0;
                let tw = (if do_core::i18n::is_en() { 760.0 } else { 700.0 }) * scale;
                let tw = tw.min(sw - 32.0);
                let th = 36.0 * scale;
                let tx = (sw - tw) * 0.5;
                let ty = (sh - th) * 0.5;
                let bg_a = (225.0 * alpha).round().clamp(0.0, 255.0) as u8;
                let fg_a = (255.0 * alpha).round().clamp(0.0, 255.0) as u8;
                p.fill_rounded_rect(tx, ty, tw, th, 8.0, Rgba::argb(bg_a, 18, 22, 32));
                p.draw_text(
                    tip,
                    tx + 12.0,
                    ty,
                    tw - 24.0,
                    th,
                    fs,
                    FontWeight::SemiBold,
                    Rgba::argb(fg_a, 238, 244, 255),
                    TextAlign::Center,
                    true,
                    false,
                );
            }
        }
        let _ = surf.end_and_present(st.hwnd, st.bg_screen.bounds.x, st.bg_screen.bounds.y);
    }
}

/// Unified Region & Scrolling Long Screenshot flow:
/// 1. Hover smart-highlights windows; press Left Mouse Button and drag to size box.
/// 2. While holding Left Button: drag down past the window bottom (or press Down) to
///    scroll the identified window downward and live-stitch frames; pull up to rewind or
///    scroll up; drag horizontally anytime to widen/narrow the capture width.
/// 3. Release Left Button to open the standard screenshot editor toolbar (Save, Copy, OCR, Translate, Annotate).
pub fn run_screenshot(cfg: &ScreenshotCfg) -> Option<ScreenshotResult> {
    let bg_screen = screenshot::capture_screen(cfg.include_cursor).ok()?;
    let b = bg_screen.bounds;
    let windows = collect_window_candidates(&bg_screen);
    let initial_hover = unsafe {
        let mut pt = POINT::default();
        if GetCursorPos(&mut pt).is_ok() {
            hit_window_candidate(&windows, (pt.x - b.x) as f32, (pt.y - b.y) as f32)
        } else {
            windows.first().map(|_| 0)
        }
    };

    let (cancelled, final_stitcher, final_sel, _bg_for_editor) = unsafe {
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let cls = to_wide("DesktopOrganizerScrollDragWnd");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(scroll_drag_wnd_proc),
            hInstance: hinst.into(),
            hCursor: LoadCursorW(None, IDC_CROSS).unwrap_or_default(),
            lpszClassName: PCWSTR(cls.as_ptr()),
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);

        let mut layered = crate::d2d::LayeredSurface::new(b.width, b.height).ok();
        if let Some(ref l) = layered {
            l.set_dpi(96.0);
        }

        let mut st = Box::new(ScrollDragState {
            hwnd: HWND::default(),
            bg_screen: bg_screen.clone(),
            windows,
            hovered_win: initial_hover,
            target_win: None,
            dragging: false,
            anchor_x: 0.0,
            anchor_y: 0.0,
            cur_x: 0.0,
            cur_y: 0.0,
            sel: None,
            abs_x: b.x,
            abs_y: b.y,
            cap_w: 0,
            cap_h: 0,
            stitcher: None,
            last_dir: ScrollDir::None,
            scroll_delta: -120,
            settle_phase: SettlePhase::Idle,
            next_tick: std::time::Instant::now(),
            first_probe: None,
            settle_retries: 0,
            cant_scroll: false,
            use_sendinput_fallback: false,
            layered: layered.take(),
            last_paint_rect: None,
            opened_at: std::time::Instant::now(),
            cancelled: false,
            done: false,
        });
        let st_ptr = &mut *st as *mut ScrollDragState;

        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_LAYERED | WS_EX_NOACTIVATE,
            PCWSTR(cls.as_ptr()),
            PCWSTR(to_wide("智能滚动长截屏").as_ptr()),
            WS_POPUP,
            b.x,
            b.y,
            b.width,
            b.height,
            HWND::default(),
            HMENU::default(),
            hinst,
            None,
        )
        .ok()?;
        st.hwnd = hwnd;
        // Hide our guide border & dim overlay from GDI BitBlt / screen capture on Win10 2004+
        let _ = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, st_ptr as isize);
        paint_scroll_drag_overlay(&mut st);
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        let _ = SetTimer(hwnd, TIMER_SCROLL_DRAG, 20, None);

        let mut msg = MSG::default();
        while !st.done && GetMessageW(&mut msg, HWND::default(), 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        let _ = KillTimer(hwnd, TIMER_SCROLL_DRAG);
        let _ = DestroyWindow(hwnd);
        (st.cancelled, st.stitcher.take(), st.sel, bg_screen)
    };

    if cancelled {
        return None;
    }

    if let Some(stitcher) = final_stitcher {
        let cap_w = stitcher.width;
        let (long_bgra, long_h) = stitcher.finalize();
        if cap_w < 8 || long_h < 8 || long_bgra.is_empty() {
            return None;
        }
        let sw = _bg_for_editor.width as f32;
        let sh = _bg_for_editor.height as f32;
        let vw = (cap_w as f32).min((sw - 48.0).max(200.0));
        let vh = (long_h as f32).min((sh - 120.0).max(200.0));
        let vx = final_sel
            .map(|r| r.x.clamp(16.0, (sw - vw - 16.0).max(16.0)))
            .unwrap_or_else(|| (sw - vw) * 0.5);
        let vy = ((sh - 90.0 - vh) * 0.5).max(16.0);
        let long_doc = LongDoc {
            width: cap_w,
            height: long_h,
            bgra: long_bgra,
            view_rect: RectF::new(vx, vy, vw, vh),
            scroll_y: 0.0,
        };
        return run_screenshot_editor(cfg, _bg_for_editor, None, Some(long_doc));
    }

    // If user released Left Button without triggering scroll, open standard screenshot editor
    // using the instant pre-overlay frozen capture (preserving menus/tooltips cleanly).
    if let Some(sel) = final_sel {
        if sel.w >= 12.0 && sel.h >= 12.0 {
            return run_screenshot_editor(cfg, _bg_for_editor, Some(sel), None);
        }
    }
    None
}

unsafe extern "system" fn scroll_drag_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut ScrollDragState;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let st = &mut *ptr;
    match msg {
        WM_ERASEBKGND => return LRESULT(1),
        WM_MOUSEMOVE => {
            if !st.dragging {
                let mx = (lparam.0 & 0xFFFF) as i16 as f32;
                let my = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
                let hov = hit_window_candidate(&st.windows, mx, my);
                if hov != st.hovered_win {
                    st.hovered_win = hov;
                    paint_scroll_drag_overlay(st);
                }
            }
            return LRESULT(0);
        }
        WM_LBUTTONDOWN => {
            let mx = (lparam.0 & 0xFFFF) as i16 as f32;
            let my = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
            st.anchor_x = mx;
            st.anchor_y = my;
            st.cur_x = mx;
            st.cur_y = my;
            st.target_win = hit_window_candidate(&st.windows, mx, my)
                .and_then(|idx| st.windows.get(idx).cloned());
            st.dragging = true;
            update_scroll_drag_rect(st);
            enable_transparent_passthrough(hwnd);
            paint_scroll_drag_overlay(st);
            return LRESULT(0);
        }
        WM_RBUTTONUP => {
            st.cancelled = true;
            st.done = true;
            return LRESULT(0);
        }
        WM_KEYDOWN => {
            if (wparam.0 as u32) == 0x1B {
                st.cancelled = true;
                st.done = true;
                return LRESULT(0);
            }
        }
        WM_TIMER => {
            if wparam.0 == TIMER_SCROLL_DRAG && !st.done {
                if GetAsyncKeyState(0x1B) < 0 {
                    st.cancelled = true;
                    st.done = true;
                    return LRESULT(0);
                }
                let mut pt = POINT::default();
                let _ = GetCursorPos(&mut pt);

                if !st.dragging {
                    let hx = (pt.x - st.bg_screen.bounds.x) as f32;
                    let hy = (pt.y - st.bg_screen.bounds.y) as f32;
                    let hov = hit_window_candidate(&st.windows, hx, hy);
                    // Fade prompt overlay smoothly for 5s before LMB down and track hover window
                    if hov != st.hovered_win || st.opened_at.elapsed().as_secs_f32() <= 5.2 {
                        st.hovered_win = hov;
                        paint_scroll_drag_overlay(st);
                    }
                    return LRESULT(0);
                }

                // Did the user release Left Mouse Button? Transition cleanly to standard editor!
                if GetAsyncKeyState(0x01) >= 0 {
                    if let Some(ref mut stitcher) = st.stitcher {
                        // Grab one final settled frame if needed
                        if let Ok(final_f) =
                            screenshot::capture_region_bgra(st.abs_x, st.abs_y, stitcher.width, stitcher.frame_height)
                        {
                            let _ = stitcher.push_frame(final_f);
                        }
                    }
                    st.done = true;
                    return LRESULT(0);
                }

                st.cur_x = (pt.x - st.bg_screen.bounds.x) as f32;
                st.cur_y = (pt.y - st.bg_screen.bounds.y) as f32;
                let prev_abs_x = st.abs_x;
                let prev_w = st.cap_w;
                update_scroll_drag_rect(st);

                // Re-anchor horizontal width if user widened/narrowed selection while scrolling
                if let Some(ref mut stitcher) = st.stitcher {
                    let dx = (st.abs_x - prev_abs_x).abs();
                    let dw = (st.cap_w as i32 - stitcher.width as i32).abs();
                    if (dx >= 6 || dw >= 6) && st.cap_w >= 24 {
                        if let Ok(fresh) =
                            screenshot::capture_region_bgra(st.abs_x, st.abs_y, st.cap_w, stitcher.frame_height)
                        {
                            let mut cur_x = prev_abs_x;
                            stitcher.sync_horizontal_bounds(&mut cur_x, st.abs_x, st.cap_w, &fresh);
                        }
                    } else {
                        st.abs_x = prev_abs_x;
                        st.cap_w = prev_w;
                    }
                }

                let dir = determine_scroll_intent(st);
                let now = std::time::Instant::now();
                let target_hwnd = st
                    .target_win
                    .as_ref()
                    .map(|w| w.hwnd)
                    .unwrap_or(HWND::default());
                let box_cx = st.abs_x + (st.cap_w as i32) / 2;
                let box_cy = st.abs_y + (st.cap_h as i32) / 2;

                if dir == ScrollDir::None {
                    st.settle_phase = SettlePhase::Idle;
                    st.first_probe = None;
                    st.cant_scroll = false;
                    st.last_dir = ScrollDir::None;
                } else {
                    if dir != st.last_dir {
                        st.cant_scroll = false;
                        st.use_sendinput_fallback = false;
                        st.settle_phase = SettlePhase::Idle;
                        st.first_probe = None;
                        st.last_dir = dir;
                    }
                    match st.settle_phase {
                        SettlePhase::Idle => {
                            if now >= st.next_tick {
                                if st.stitcher.is_none() && st.cap_w >= 48 && st.cap_h >= 48 {
                                    if let Ok(first) = screenshot::capture_region_bgra(
                                        st.abs_x,
                                        st.abs_y,
                                        st.cap_w,
                                        st.cap_h,
                                    ) {
                                        st.stitcher = Some(ScrollStitcher::new(
                                            st.cap_w,
                                            st.cap_h,
                                            first,
                                            SCROLL_MAX_HEIGHT,
                                        ));
                                    }
                                }
                                let wheel_step = match dir {
                                    ScrollDir::Down => st.scroll_delta.min(-120),
                                    ScrollDir::Up => st.scroll_delta.abs().max(120),
                                    ScrollDir::None => 0,
                                };
                                dispatch_scroll_to_window(
                                    target_hwnd,
                                    box_cx,
                                    box_cy,
                                    pt,
                                    wheel_step,
                                    st.use_sendinput_fallback,
                                );
                                st.settle_phase = SettlePhase::WaitFirstProbe;
                                st.next_tick = now + std::time::Duration::from_millis(165);
                            }
                        }
                        SettlePhase::WaitFirstProbe => {
                            if now >= st.next_tick {
                                st.first_probe = screenshot::capture_region_bgra(
                                    st.abs_x,
                                    st.abs_y,
                                    st.cap_w,
                                    st.cap_h,
                                )
                                .ok();
                                st.settle_retries = 0;
                                st.settle_phase = SettlePhase::WaitStableProbe;
                                st.next_tick = now + std::time::Duration::from_millis(80);
                            }
                        }
                        SettlePhase::WaitStableProbe => {
                            if now >= st.next_tick {
                                let fh = st
                                    .stitcher
                                    .as_ref()
                                    .map(|s| s.frame_height)
                                    .unwrap_or(st.cap_h);
                                if let Ok(curr) = screenshot::capture_region_bgra(
                                    st.abs_x,
                                    st.abs_y,
                                    st.cap_w,
                                    fh,
                                ) {
                                    let settled = match st.first_probe.as_ref() {
                                        Some(p1) => {
                                            screenshot::frames_almost_equal(p1, &curr, st.cap_w, fh)
                                        }
                                        None => true,
                                    };
                                    if !settled && st.settle_retries < 4 {
                                        st.first_probe = Some(curr);
                                        st.settle_retries += 1;
                                        st.next_tick = now + std::time::Duration::from_millis(80);
                                    } else {
                                        st.first_probe = None;
                                        st.settle_retries = 0;
                                        if let Some(ref mut stitcher) = st.stitcher {
                                            let outcome = match dir {
                                                ScrollDir::Down => stitcher.push_frame(curr),
                                                ScrollDir::Up => stitcher.push_frame_up(curr),
                                                ScrollDir::None => ScrollStepOutcome::Identical,
                                            };
                                            match outcome {
                                                ScrollStepOutcome::Appended { delta_y, .. } => {
                                                    st.cant_scroll = false;
                                                    if delta_y > 0 && delta_y * 100 < fh * 16 && fh >= 620 {
                                                        st.scroll_delta = -240;
                                                    } else if delta_y * 100 > fh * 44 {
                                                        st.scroll_delta = -120;
                                                    }
                                                }
                                                ScrollStepOutcome::Identical => {
                                                    if !st.use_sendinput_fallback {
                                                        // Retry once using native SendInput/WM_VSCROLL path before
                                                        // concluding window cannot scroll in this direction.
                                                        st.use_sendinput_fallback = true;
                                                    } else {
                                                        st.cant_scroll = true;
                                                    }
                                                }
                                                ScrollStepOutcome::NoOverlap => {
                                                    st.scroll_delta = -120;
                                                }
                                                ScrollStepOutcome::MaxHeightReached => {
                                                    st.cant_scroll = true;
                                                }
                                            }
                                        }
                                        st.settle_phase = SettlePhase::Idle;
                                        st.next_tick = now + std::time::Duration::from_millis(35);
                                    }
                                } else {
                                    st.settle_phase = SettlePhase::Idle;
                                }
                            }
                        }
                    }
                }

                // Repaint layered overlay when rect or stitch progress changed
                let (fc, th) = st
                    .stitcher
                    .as_ref()
                    .map(|s| (s.frame_count, s.total_height))
                    .unwrap_or((1, st.cap_h));
                let cur_state_sig = (
                    st.abs_x,
                    st.abs_y,
                    st.cap_w as i32,
                    st.cap_h as i32,
                    fc,
                    th,
                    st.cant_scroll,
                );
                if st.last_paint_rect != Some(cur_state_sig) {
                    st.last_paint_rect = Some(cur_state_sig);
                    paint_scroll_drag_overlay(st);
                }
                return LRESULT(0);
            }
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

unsafe extern "system" fn win_shot_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WinShotState;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let st = &mut *ptr;
    match msg {
        WM_ERASEBKGND => return LRESULT(1),
        WM_TIMER => {
            if wparam.0 == 2 {
                let elapsed = st.opened_at.elapsed().as_secs_f32();
                if elapsed >= 5.0 {
                    let _ = KillTimer(hwnd, 2);
                } else {
                    let _ = SetTimer(hwnd, 2, 50, None);
                }
                let _ = InvalidateRect(hwnd, None, false);
                return LRESULT(0);
            }
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let _ = BeginPaint(hwnd, &mut ps);
            paint_win_shot(st);
            let _ = EndPaint(hwnd, &ps);
            return LRESULT(0);
        }
        WM_MOUSEMOVE => {
            let mx = (lparam.0 & 0xFFFF) as i16 as f32;
            let my = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
            let next = hit_window_candidate(&st.windows, mx, my);
            if next != st.hovered {
                st.hovered = next;
                let _ = InvalidateRect(hwnd, None, false);
            }
            return LRESULT(0);
        }
        WM_LBUTTONUP => {
            if let Some(idx) = st.hovered {
                if let Some(cand) = st.windows.get(idx) {
                    st.picked = Some(cand.rect);
                }
            }
            st.done = true;
            return LRESULT(0);
        }
        WM_RBUTTONUP => {
            st.done = true;
            return LRESULT(0);
        }
        WM_KEYDOWN => {
            let vk = wparam.0 as u32;
            if vk == 0x1B {
                st.done = true;
                return LRESULT(0);
            }
            if vk == 0x0D {
                if let Some(idx) = st.hovered {
                    if let Some(cand) = st.windows.get(idx) {
                        st.picked = Some(cand.rect);
                    }
                }
                st.done = true;
                return LRESULT(0);
            }
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

fn paint_win_shot(st: &mut WinShotState) {
    let Some(surf) = st.surface.take() else { return };
    if let Ok(rt) = surf.begin_draw(Rgba::rgb(0, 0, 0)) {
        let p = Painter::new(&rt);
        let sw = st.screen.width as f32;
        let sh = st.screen.height as f32;
        p.draw_bgra_bitmap(
            0.0,
            0.0,
            sw,
            sh,
            st.screen.width,
            st.screen.height,
            &st.screen.bgra,
            1.0,
        );

        let dim = Rgba::argb(120, 0, 0, 0);
        if let Some(cand) = st.hovered.and_then(|i| st.windows.get(i)) {
            let r = cand.rect;
            // Dim outside hovered window
            p.fill_rect(0.0, 0.0, sw, r.y, dim);
            p.fill_rect(0.0, r.y + r.h, sw, (sh - (r.y + r.h)).max(0.0), dim);
            p.fill_rect(0.0, r.y, r.x, r.h, dim);
            p.fill_rect(r.x + r.w, r.y, (sw - (r.x + r.w)).max(0.0), r.h, dim);

            // Highlight border
            p.stroke_rounded_rect(r.x, r.y, r.w, r.h, 2.0, Rgba::rgb(0x3B, 0x82, 0xF6), 2.5, false);

            // Window title + dimensions pill
            let short_title: String = cand.title.chars().take(28).collect();
            let badge = format!("{}  ({} × {})", short_title, r.w.round() as i32, r.h.round() as i32);
            let bw = ((badge.chars().count() as f32) * 9.5 + 24.0).clamp(150.0, 420.0);
            let bh = 28.0;
            let bx = r.x.clamp(8.0, (sw - bw - 8.0).max(8.0));
            let by = if r.y >= bh + 10.0 { r.y - bh - 6.0 } else { r.y + 8.0 };
            p.fill_rounded_rect(bx, by, bw, bh, 6.0, Rgba::argb(225, 22, 26, 34));
            p.stroke_rounded_rect(bx, by, bw, bh, 6.0, Rgba::rgb(0x3B, 0x82, 0xF6), 1.0, false);
            p.draw_text(
                &badge,
                bx + 10.0,
                by,
                bw - 20.0,
                bh,
                12.0,
                FontWeight::SemiBold,
                Rgba::rgb(240, 246, 255),
                TextAlign::Left,
                true,
                false,
            );
        } else {
            p.fill_rect(0.0, 0.0, sw, sh, dim);
        }

        // Screen-center instruction bar (full opacity 0-3s, fades 3-5s, hides at 5s)
        let alpha = prompt_alpha(st.opened_at.elapsed().as_secs_f32());
        if alpha > 0.0 {
            let tip = tr(
                "移动鼠标智能识别窗口 · 左键单击截取 · 右键 / Esc 取消",
                "Hover a window · Click / Enter to capture · Right-click / Esc to cancel",
            );
            let fs = prompt_font_for_height(st.screen.height as i32);
            let scale = fs / 12.0;
            let tw = (if do_core::i18n::is_en() { 460.0 } else { 390.0 }) * scale;
            let th = 34.0 * scale;
            let tx = (sw - tw) * 0.5;
            let ty = (sh - th) * 0.5;
            let bg_a = (220.0 * alpha).round().clamp(0.0, 255.0) as u8;
            let fg_a = (255.0 * alpha).round().clamp(0.0, 255.0) as u8;
            p.fill_rounded_rect(tx, ty, tw, th, 8.0, Rgba::argb(bg_a, 20, 24, 32));
            p.draw_text(
                tip,
                tx + 12.0,
                ty,
                tw - 24.0,
                th,
                fs,
                FontWeight::SemiBold,
                Rgba::argb(fg_a, 235, 242, 255),
                TextAlign::Center,
                true,
                false,
            );
        }

        let _ = surf.end_draw();
    }
    st.surface = Some(surf);
}

struct ToastState {
    surface: Option<HwndSurface>,
    title: String,
    subtitle: String,
    font_size: f32,
    w: f32,
    h: f32,
    is_warn: bool,
    opened_at: std::time::Instant,
    duration_ms: u32,
    done: bool,
}

fn show_screenshot_toast_async(title: String, subtitle: String, duration_ms: u32) {
    show_toast_async(title, subtitle, duration_ms, false);
}

/// Shows a non-blocking, fade-out floating toast notification centered on the work area.
pub fn show_toast_async(title: String, subtitle: String, duration_ms: u32, is_warn: bool) {
    std::thread::spawn(move || unsafe {
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let cls = to_wide("DeskHelpShotToastWnd");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(toast_wnd_proc),
            hInstance: hinst.into(),
            lpszClassName: PCWSTR(cls.as_ptr()),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);

        let wa = do_core::native::work_area();
        let screen_h = (wa.bottom - wa.top).abs();
        let fs = prompt_font_for_height(screen_h);
        let scale = fs / 12.0;
        let sub_w = crate::d2d::measure_text(&subtitle, fs, FontWeight::Normal, 560.0 * scale).0;
        let title_w = crate::d2d::measure_text(&title, fs, FontWeight::SemiBold, 560.0 * scale).0;
        let w = ((sub_w.max(title_w) + 36.0 * scale).clamp(320.0 * scale, 560.0 * scale)).round() as i32;
        let h = (64.0 * scale).round() as i32;
        let x = wa.left + ((wa.right - wa.left) - w) / 2;
        let y = wa.top + ((wa.bottom - wa.top) - h) / 2;

        let mut st = Box::new(ToastState {
            surface: None,
            title,
            subtitle,
            font_size: fs,
            w: w as f32,
            h: h as f32,
            is_warn,
            opened_at: std::time::Instant::now(),
            duration_ms: duration_ms.max(3500),
            done: false,
        });
        let st_ptr = &mut *st as *mut ToastState;

        let Ok(hwnd) = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_LAYERED,
            PCWSTR(cls.as_ptr()),
            PCWSTR(to_wide(tr("提示", "Notification")).as_ptr()),
            WS_POPUP,
            x,
            y,
            w,
            h,
            HWND::default(),
            HMENU::default(),
            hinst,
            None,
        ) else {
            return;
        };

        let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA);
        st.surface = HwndSurface::new_unscaled(hwnd, w as u32, h as u32).ok();
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, st_ptr as isize);
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        let _ = InvalidateRect(hwnd, None, false);
        let _ = SetTimer(hwnd, 1, 3000, None);

        let mut msg = MSG::default();
        while !st.done && GetMessageW(&mut msg, HWND::default(), 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        let _ = KillTimer(hwnd, 1);
        let _ = DestroyWindow(hwnd);
    });
}

unsafe extern "system" fn toast_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut ToastState;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let st = &mut *ptr;
    match msg {
        WM_ERASEBKGND => return LRESULT(1),
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let _ = BeginPaint(hwnd, &mut ps);
            if let Some(ref surf) = st.surface {
                if let Ok(rt) = surf.begin_draw(Rgba::rgb(24, 28, 36)) {
                    let p = Painter { rt: &rt };
                    let scale = st.font_size / 12.0;
                    let border_col = if st.is_warn {
                        Rgba::rgb(0xE0, 0x8A, 0x2E)
                    } else {
                        Rgba::rgb(0x1E, 0x9E, 0x62)
                    };
                    p.stroke_rounded_rect(
                        1.0,
                        1.0,
                        st.w - 2.0,
                        st.h - 2.0,
                        8.0,
                        border_col,
                        1.5,
                        false,
                    );
                    p.draw_text(
                        &st.title,
                        14.0,
                        10.0 * scale,
                        st.w - 28.0,
                        22.0 * scale,
                        st.font_size,
                        FontWeight::SemiBold,
                        Rgba::rgb(240, 248, 245),
                        TextAlign::Center,
                        true,
                        false,
                    );
                    p.draw_text(
                        &st.subtitle,
                        14.0,
                        34.0 * scale,
                        st.w - 28.0,
                        20.0 * scale,
                        st.font_size,
                        FontWeight::Normal,
                        Rgba::rgb(176, 190, 206),
                        TextAlign::Center,
                        true,
                        false,
                    );
                    let _ = surf.end_draw();
                }
            }
            let _ = EndPaint(hwnd, &ps);
            return LRESULT(0);
        }
        WM_TIMER => {
            let elapsed_ms = st.opened_at.elapsed().as_millis() as u32;
            if elapsed_ms >= st.duration_ms {
                st.done = true;
            } else {
                let a = (prompt_alpha(elapsed_ms as f32 / 1000.0) * 255.0).round() as u8;
                let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), a, LWA_ALPHA);
                let _ = SetTimer(hwnd, 1, 50, None);
            }
            return LRESULT(0);
        }
        WM_LBUTTONUP | WM_RBUTTONUP => {
            st.done = true;
            return LRESULT(0);
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

unsafe extern "system" fn shot_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut ShotState;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let st = &mut *ptr;
    match msg {
        WM_ERASEBKGND => return LRESULT(1),
        WM_TIMER => {
            if wparam.0 == 2 {
                let elapsed = st.opened_at.elapsed().as_secs_f32();
                if elapsed >= 5.0 {
                    let _ = KillTimer(hwnd, 2);
                } else {
                    let _ = SetTimer(hwnd, 2, 50, None);
                }
                let _ = InvalidateRect(hwnd, None, false);
                return LRESULT(0);
            }
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let _ = BeginPaint(hwnd, &mut ps);
            paint_shot(st);
            let _ = EndPaint(hwnd, &ps);
            return LRESULT(0);
        }
        WM_RBUTTONUP => {
            st.done = true;
            return LRESULT(0);
        }
        WM_KEYDOWN => {
            let vk = wparam.0 as u32;
            let ctrl = (GetKeyState(0x11) as u16 & 0x8000) != 0;
            if vk == 0x1B {
                if st.text_edit.is_some() {
                    cancel_text_edit(st);
                    let _ = InvalidateRect(hwnd, None, false);
                } else {
                    st.done = true;
                }
                return LRESULT(0);
            }
            if vk == 0x0D {
                if st.text_edit.is_some() {
                    commit_text_edit(st);
                    let _ = InvalidateRect(hwnd, None, false);
                } else {
                    action_finish(st);
                }
                return LRESULT(0);
            }
            if ctrl {
                match vk {
                    0x41 => {
                        // Ctrl+A full virtual screen
                        st.sel = Some(RectF::new(
                            0.0,
                            0.0,
                            st.screen.width as f32,
                            st.screen.height as f32,
                        ));
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                    0x5A => {
                        // Ctrl+Z undo
                        st.annotations.pop();
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                    0x43 => action_copy(st), // Ctrl+C
                    0x53 => action_save_as(st), // Ctrl+S
                    0x4F => action_ocr(st), // Ctrl+O
                    0x54 => action_ocr_translate(st), // Ctrl+T
                    _ => {}
                }
                return LRESULT(0);
            }
            if vk == 0x47 && st.text_edit.is_none() {
                action_record(st);
                return LRESULT(0);
            }
        }
        WM_LBUTTONDOWN => {
            let x = (lparam.0 & 0xFFFF) as i16 as f32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;

            if st.text_edit.is_some() {
                commit_text_edit(st);
            }

            // Check toolbar buttons first
            for (cmd, rc) in st.toolbar_btns.clone() {
                if rc.contains(x, y) {
                    handle_toolbar_click(st, &cmd);
                    let _ = InvalidateRect(hwnd, None, false);
                    return LRESULT(0);
                }
            }
            for (hex, col, rc) in st.color_btns.clone() {
                if rc.contains(x, y) {
                    st.color_hex = hex;
                    st.color = col;
                    let _ = InvalidateRect(hwnd, None, false);
                    return LRESULT(0);
                }
            }
            for (w, rc) in st.width_btns.clone() {
                if rc.contains(x, y) {
                    st.stroke_w = w;
                    let _ = InvalidateRect(hwnd, None, false);
                    return LRESULT(0);
                }
            }

            // Check 8 resize handles (disabled in scrolled LongDoc preview so view_rect stays intact)
            if let Some(sel) = st.sel {
                if st.long_doc.is_none() {
                    for (hi, hrc) in selection_handles(sel).iter().enumerate() {
                        if hrc.contains(x, y) {
                            st.drag = DragMode::ResizeHandle(hi);
                            SetCapture(hwnd);
                            return LRESULT(0);
                        }
                    }
                }
                let doc_y = if let Some(ref doc) = st.long_doc {
                    y + doc.scroll_y
                } else {
                    y
                };
                // Inside selection with an annotation tool active
                if sel.contains(x, y) && st.tool != ToolKind::None {
                    if st.tool == ToolKind::Text {
                        spawn_text_edit(st, x, y);
                        return LRESULT(0);
                    }
                    st.drag = DragMode::Drawing { sx: x, sy: doc_y };
                    if matches!(st.tool, ToolKind::Brush | ToolKind::Highlighter) {
                        st.draft = Some(Annotation::Stroke {
                            pts: vec![(x, doc_y)],
                            color: st.color,
                            width: if st.tool == ToolKind::Highlighter {
                                (st.stroke_w as f32) * 3.2
                            } else {
                                st.stroke_w as f32
                            },
                            highlighter: st.tool == ToolKind::Highlighter,
                        });
                    }
                    SetCapture(hwnd);
                    return LRESULT(0);
                }
                if sel.contains(x, y) && st.tool == ToolKind::None && st.long_doc.is_none() {
                    st.drag = DragMode::MovingSel {
                        sx: x,
                        sy: y,
                        ox: sel.x,
                        oy: sel.y,
                    };
                    SetCapture(hwnd);
                    return LRESULT(0);
                }
            }

            if st.long_doc.is_some() {
                return LRESULT(0);
            }

            // Start new selection (clears annotations)
            st.annotations.clear();
            st.draft = None;
            st.tool = ToolKind::None;
            st.sel = Some(RectF::new(x, y, 0.0, 0.0));
            st.drag = DragMode::Selecting { sx: x, sy: y };
            SetCapture(hwnd);
            let _ = InvalidateRect(hwnd, None, false);
            return LRESULT(0);
        }
        WM_MOUSEWHEEL => {
            if let Some(ref mut doc) = st.long_doc {
                let delta = ((wparam.0 >> 16) as u16) as i16 as f32;
                let max_scroll = (doc.height as f32 - doc.view_rect.h).max(0.0);
                if max_scroll > 0.0 {
                    doc.scroll_y = (doc.scroll_y - (delta / 120.0) * 140.0).clamp(0.0, max_scroll);
                    let _ = InvalidateRect(hwnd, None, false);
                }
                return LRESULT(0);
            }
        }
        WM_MOUSEMOVE => {
            let x = (lparam.0 & 0xFFFF) as i16 as f32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
            let over_bar = st.toolbar_btns.iter().any(|(_, r)| r.contains(x, y))
                || st.color_btns.iter().any(|(_, _, r)| r.contains(x, y))
                || st.width_btns.iter().any(|(_, r)| r.contains(x, y));
            if over_bar {
                let _ = SetCursor(LoadCursorW(None, IDC_ARROW).unwrap_or_default());
            } else {
                let _ = SetCursor(LoadCursorW(None, IDC_CROSS).unwrap_or_default());
            }

            match st.drag {
                DragMode::Selecting { sx, sy } => {
                    let rx = sx.min(x);
                    let ry = sy.min(y);
                    st.sel = Some(RectF::new(rx, ry, (x - sx).abs(), (y - sy).abs()));
                    let _ = InvalidateRect(hwnd, None, false);
                }
                DragMode::MovingSel { sx, sy, ox, oy } => {
                    if let Some(mut s) = st.sel {
                        s.x = (ox + x - sx).clamp(0.0, (st.screen.width as f32 - s.w).max(0.0));
                        s.y = (oy + y - sy).clamp(0.0, (st.screen.height as f32 - s.h).max(0.0));
                        st.sel = Some(s);
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                }
                DragMode::ResizeHandle(hi) => {
                    if let Some(mut s) = st.sel {
                        let (mut l, mut t, mut r, mut b) = (s.x, s.y, s.x + s.w, s.y + s.h);
                        match hi {
                            0 => { l = x; t = y; }
                            1 => { t = y; }
                            2 => { r = x; t = y; }
                            3 => { r = x; }
                            4 => { r = x; b = y; }
                            5 => { b = y; }
                            6 => { l = x; b = y; }
                            7 => { l = x; }
                            _ => {}
                        }
                        s.x = l.min(r);
                        s.y = t.min(b);
                        s.w = (r - l).abs().max(8.0);
                        s.h = (b - t).abs().max(8.0);
                        st.sel = Some(s);
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                }
                DragMode::Drawing { sx, sy } => {
                    let dy_pt = if let Some(ref doc) = st.long_doc {
                        y + doc.scroll_y
                    } else {
                        y
                    };
                    match st.tool {
                        ToolKind::Rect => {
                            st.draft = Some(Annotation::Rect {
                                x0: sx,
                                y0: sy,
                                x1: x,
                                y1: dy_pt,
                                color: st.color,
                                width: st.stroke_w as f32,
                            });
                        }
                        ToolKind::Ellipse => {
                            st.draft = Some(Annotation::Ellipse {
                                x0: sx,
                                y0: sy,
                                x1: x,
                                y1: dy_pt,
                                color: st.color,
                                width: st.stroke_w as f32,
                            });
                        }
                        ToolKind::Arrow => {
                            st.draft = Some(Annotation::Arrow {
                                x0: sx,
                                y0: sy,
                                x1: x,
                                y1: dy_pt,
                                color: st.color,
                                width: st.stroke_w as f32,
                            });
                        }
                        ToolKind::Mosaic => {
                            st.draft = Some(Annotation::Mosaic {
                                x0: sx,
                                y0: sy,
                                x1: x,
                                y1: dy_pt,
                                block: st.cfg.mosaic_block.clamp(4, 40),
                            });
                        }
                        ToolKind::Brush | ToolKind::Highlighter => {
                            if let Some(Annotation::Stroke { ref mut pts, .. }) = st.draft {
                                pts.push((x, dy_pt));
                            }
                        }
                        _ => {}
                    }
                    let _ = InvalidateRect(hwnd, None, false);
                }
                DragMode::None => {}
            }
            return LRESULT(0);
        }
        WM_LBUTTONUP => {
            if !matches!(st.drag, DragMode::None) {
                let _ = ReleaseCapture();
            }
            if matches!(st.drag, DragMode::Drawing { .. }) {
                if let Some(a) = st.draft.take() {
                    st.annotations.push(a);
                }
            }
            st.drag = DragMode::None;
            let _ = InvalidateRect(hwnd, None, false);
            return LRESULT(0);
        }
        WM_DESTROY => {
            st.done = true;
            return LRESULT(0);
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

fn handle_toolbar_click(st: &mut ShotState, cmd: &str) {
    match cmd {
        "rect" => st.tool = ToolKind::Rect,
        "ellipse" => st.tool = ToolKind::Ellipse,
        "arrow" => st.tool = ToolKind::Arrow,
        "brush" => st.tool = ToolKind::Brush,
        "high" => st.tool = ToolKind::Highlighter,
        "text" => st.tool = ToolKind::Text,
        "mosaic" => st.tool = ToolKind::Mosaic,
        "undo" => {
            st.annotations.pop();
        }
        "clear" => {
            st.annotations.clear();
        }
        "pin" => action_pin(st),
        "record" => action_record(st),
        "ocr" => action_ocr(st),
        "translate" => action_ocr_translate(st),
        "copy" => action_copy(st),
        "save" => action_save_as(st),
        "finish" => action_finish(st),
        "close" => st.done = true,
        _ => {}
    }
}

fn spawn_text_edit(st: &mut ShotState, x: f32, y: f32) {
    unsafe {
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let cls = to_wide("EDIT");
        if let Ok(he) = CreateWindowExW(
            Default::default(),
            PCWSTR(cls.as_ptr()),
            PCWSTR::null(),
            WS_CHILD | WS_VISIBLE | WS_BORDER,
            x as i32,
            y as i32,
            200,
            28,
            st.hwnd,
            HMENU::default(),
            hinst,
            None,
        ) {
            let font = dialogs::create_ui_font(16, false);
            dialogs::set_font(he, font);
            let _ = SetFocus(he);
            st.text_edit = Some((he, x, y));
        }
    }
}

fn commit_text_edit(st: &mut ShotState) {
    if let Some((he, x, y)) = st.text_edit.take() {
        let text = dialogs::get_edit_text(he).trim().to_string();
        unsafe {
            let _ = DestroyWindow(he);
        }
        if !text.is_empty() {
            let doc_y = if let Some(ref doc) = st.long_doc {
                y + doc.scroll_y
            } else {
                y
            };
            st.annotations.push(Annotation::Text {
                x,
                y: doc_y,
                text,
                color: st.color,
                size: (14.0 + st.stroke_w as f32 * 1.4).clamp(14.0, 32.0),
            });
        }
    }
}

fn cancel_text_edit(st: &mut ShotState) {
    if let Some((he, _, _)) = st.text_edit.take() {
        unsafe {
            let _ = DestroyWindow(he);
        }
    }
}

fn render_export_bgra(st: &ShotState) -> Option<(u32, u32, Vec<u8>)> {
    let (x0, y0, w, h, mut bgra) = if let Some(ref doc) = st.long_doc {
        if doc.width < 2 || doc.height < 2 {
            return None;
        }
        (
            doc.view_rect.x.round().max(0.0) as u32,
            doc.view_rect.y.round().max(0.0) as u32,
            doc.width,
            doc.height,
            doc.bgra.clone(),
        )
    } else {
        let sel = st.sel?;
        let x0 = sel.x.round().max(0.0) as u32;
        let y0 = sel.y.round().max(0.0) as u32;
        let w = (sel.w.round() as u32).min(st.screen.width.saturating_sub(x0));
        let h = (sel.h.round() as u32).min(st.screen.height.saturating_sub(y0));
        if w < 2 || h < 2 {
            return None;
        }
        (x0, y0, w, h, st.screen.crop_bgra(x0, y0, w, h))
    };

    // Apply pixel-level mosaic annotations directly onto BGRA buffer
    for ann in &st.annotations {
        if let Annotation::Mosaic { x0: mx0, y0: my0, x1: mx1, y1: my1, block } = ann {
            let blk = (*block).clamp(4, 40) as u32;
            let rx0 = (mx0.min(*mx1) - x0 as f32).max(0.0) as u32;
            let ry0 = (my0.min(*my1) - y0 as f32).max(0.0) as u32;
            let rx1 = ((mx0.max(*mx1) - x0 as f32).max(0.0) as u32).min(w);
            let ry1 = ((my0.max(*my1) - y0 as f32).max(0.0) as u32).min(h);
            let mut by = ry0;
            while by < ry1 {
                let mut bx = rx0;
                while bx < rx1 {
                    let bw = blk.min(rx1 - bx);
                    let bh = blk.min(ry1 - by);
                    let (mut sb, mut sg, mut sr, mut cnt) = (0u64, 0u64, 0u64, 0u64);
                    for py in by..by + bh {
                        for px in bx..bx + bw {
                            let i = ((py * w + px) * 4) as usize;
                            sb += bgra[i] as u64;
                            sg += bgra[i + 1] as u64;
                            sr += bgra[i + 2] as u64;
                            cnt += 1;
                        }
                    }
                    if cnt > 0 {
                        let (ab, ag, ar) = ((sb / cnt) as u8, (sg / cnt) as u8, (sr / cnt) as u8);
                        for py in by..by + bh {
                            for px in bx..bx + bw {
                                let i = ((py * w + px) * 4) as usize;
                                bgra[i] = ab;
                                bgra[i + 1] = ag;
                                bgra[i + 2] = ar;
                            }
                        }
                    }
                    bx += blk;
                }
                by += blk;
            }
        }
    }

    // Composite all vector + DirectWrite text annotations via offscreen LayeredSurface (Direct2D)
    // in strips <= 8192 px tall so even ultra-tall long screenshots never hit GPU texture limits.
    if st.annotations.iter().any(|a| !matches!(a, Annotation::Mosaic { .. })) {
        let strip_max = 8192u32;
        let stride = (w as usize) * 4;
        let mut y_start = 0u32;
        while y_start < h {
            let strip_h = (h - y_start).min(strip_max);
            let s_off = (y_start as usize) * stride;
            let s_len = (strip_h as usize) * stride;
            let mut composited = false;
            if let Ok(surf) = crate::d2d::LayeredSurface::new(w as i32, strip_h as i32) {
                if let Ok(rt) = surf.begin_draw() {
                    let p = Painter::new(&rt);
                    p.draw_bgra_bitmap(
                        0.0,
                        0.0,
                        w as f32,
                        strip_h as f32,
                        w,
                        strip_h,
                        &bgra[s_off..s_off + s_len],
                        1.0,
                    );
                    for ann in &st.annotations {
                        if !matches!(ann, Annotation::Mosaic { .. }) {
                            draw_annotation(&p, ann, -(x0 as f32), -((y0 + y_start) as f32));
                        }
                    }
                    if let Ok(mut out_px) = surf.end_and_copy_bgra() {
                        for chunk in out_px.chunks_exact_mut(4) {
                            chunk[3] = 255;
                        }
                        bgra[s_off..s_off + s_len].copy_from_slice(&out_px);
                        composited = true;
                    }
                }
            }
            if !composited {
                rasterize_annotations_into_bgra(
                    &st.annotations,
                    x0 as f32,
                    (y0 + y_start) as f32,
                    w,
                    strip_h,
                    &mut bgra[s_off..s_off + s_len],
                );
            }
            y_start += strip_h;
        }
    }

    Some((w, h, bgra))
}

pub(crate) fn rasterize_annotations_into_bgra(
    anns: &[Annotation],
    ox: f32,
    oy: f32,
    w: u32,
    h: u32,
    bgra: &mut [u8],
) {
    let blend_px = |buf: &mut [u8], px: i32, py: i32, c: Rgba| {
        if px < 0 || py < 0 || px >= w as i32 || py >= h as i32 {
            return;
        }
        let i = ((py as u32 * w + px as u32) * 4) as usize;
        let a = c.a as f32 / 255.0;
        let inv = 1.0 - a;
        buf[i] = (c.b as f32 * a + buf[i] as f32 * inv) as u8;
        buf[i + 1] = (c.g as f32 * a + buf[i + 1] as f32 * inv) as u8;
        buf[i + 2] = (c.r as f32 * a + buf[i + 2] as f32 * inv) as u8;
    };
    let draw_seg = |buf: &mut [u8], x0: f32, y0: f32, x1: f32, y1: f32, c: Rgba, width: f32| {
        let steps = ((x1 - x0).hypot(y1 - y0).ceil() as i32).max(1);
        let r = (width * 0.5).max(1.0) as i32;
        for s in 0..=steps {
            let t = s as f32 / steps as f32;
            let cx = (x0 + (x1 - x0) * t).round() as i32;
            let cy = (y0 + (y1 - y0) * t).round() as i32;
            for dy in -r..=r {
                for dx in -r..=r {
                    if dx * dx + dy * dy <= r * r {
                        blend_px(buf, cx + dx, cy + dy, c);
                    }
                }
            }
        }
    };

    for ann in anns {
        match ann {
            Annotation::Rect { x0, y0, x1, y1, color, width } => {
                let (l, t, r, b) = (x0.min(*x1) - ox, y0.min(*y1) - oy, x0.max(*x1) - ox, y0.max(*y1) - oy);
                draw_seg(bgra, l, t, r, t, *color, *width);
                draw_seg(bgra, r, t, r, b, *color, *width);
                draw_seg(bgra, r, b, l, b, *color, *width);
                draw_seg(bgra, l, b, l, t, *color, *width);
            }
            Annotation::Ellipse { x0, y0, x1, y1, color, width } => {
                let cx = (*x0 + *x1) * 0.5 - ox;
                let cy = (*y0 + *y1) * 0.5 - oy;
                let rx = (*x1 - *x0).abs() * 0.5;
                let ry = (*y1 - *y0).abs() * 0.5;
                let segs = 64;
                for i in 0..segs {
                    let a0 = (i as f32) * std::f32::consts::TAU / (segs as f32);
                    let a1 = ((i + 1) as f32) * std::f32::consts::TAU / (segs as f32);
                    draw_seg(bgra, cx + rx * a0.cos(), cy + ry * a0.sin(), cx + rx * a1.cos(), cy + ry * a1.sin(), *color, *width);
                }
            }
            Annotation::Arrow { x0, y0, x1, y1, color, width } => {
                let (ax, ay, bx, by) = (*x0 - ox, *y0 - oy, *x1 - ox, *y1 - oy);
                draw_seg(bgra, ax, ay, bx, by, *color, *width);
                let ang = (by - ay).atan2(bx - ax);
                let hl = (14.0 + *width * 1.5).min(28.0);
                for da in [-0.45f32, 0.45] {
                    draw_seg(bgra, bx, by, bx - hl * (ang + da).cos(), by - hl * (ang + da).sin(), *color, *width);
                }
            }
            Annotation::Stroke { pts, color, width, highlighter } => {
                let c = if *highlighter { color.with_alpha(86) } else { *color };
                for win in pts.windows(2) {
                    draw_seg(bgra, win[0].0 - ox, win[0].1 - oy, win[1].0 - ox, win[1].1 - oy, c, *width);
                }
            }
            _ => {}
        }
    }
}

fn action_copy(st: &mut ShotState) {
    commit_text_edit(st);
    if let Some((w, h, bgra)) = render_export_bgra(st) {
        let _ = screenshot::copy_bgra_to_clipboard(w, h, &bgra);
        st.done = true;
    }
}

fn action_save_as(st: &mut ShotState) {
    commit_text_edit(st);
    if let Some((w, h, bgra)) = render_export_bgra(st) {
        let def = screenshot::preview_name(&st.cfg);
        let is_jpg = screenshot::is_jpeg(&st.cfg.format);
        if let Some(path) = dialogs::save_file_dialog("保存截图", &def, is_jpg) {
            let fmt = path
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or(&st.cfg.format);
            if let Ok(bytes) = screenshot::encode_bgra(w, h, &bgra, fmt, st.cfg.jpg_quality) {
                let _ = std::fs::write(&path, bytes);
                st.done = true;
            }
        }
    }
}

fn action_pin(st: &mut ShotState) {
    commit_text_edit(st);
    let Some((w, h, bgra)) = render_export_bgra(st) else {
        return;
    };
    let (rx, ry) = if let Some(ref doc) = st.long_doc {
        (doc.view_rect.x.round() as i32, doc.view_rect.y.round() as i32)
    } else if let Some(sel) = st.sel {
        (sel.x.round() as i32, sel.y.round() as i32)
    } else {
        (0, 0)
    };
    let ax = st.screen.bounds.x + rx;
    let ay = st.screen.bounds.y + ry;
    st.done = true;
    unsafe {
        let _ = ShowWindow(st.hwnd, windows::Win32::UI::WindowsAndMessaging::SW_HIDE);
    }
    crate::pin_window::spawn_pin(w, h, bgra, ax, ay, st.cfg.clone());
}

fn action_record(st: &mut ShotState) {
    commit_text_edit(st);
    let rect = if let Some(ref doc) = st.long_doc {
        Some(doc.view_rect)
    } else {
        st.sel
    };
    let Some(r) = rect else {
        return;
    };
    let rx = st.screen.bounds.x + r.x.round().max(0.0) as i32;
    let ry = st.screen.bounds.y + r.y.round().max(0.0) as i32;
    let rw = (r.w.round() as u32).max(32);
    let rh = (r.h.round() as u32).max(24);
    st.record_region = Some((rx, ry, rw, rh));
    st.done = true;
    unsafe {
        let _ = ShowWindow(st.hwnd, windows::Win32::UI::WindowsAndMessaging::SW_HIDE);
    }
}

fn action_finish(st: &mut ShotState) {
    commit_text_edit(st);
    let Some((w, h, bgra)) = render_export_bgra(st) else {
        st.done = true;
        return;
    };
    if !st.cfg.auto_save && !st.cfg.copy_to_clipboard {
        action_save_as(st);
        return;
    }
    if st.cfg.copy_to_clipboard {
        let _ = screenshot::copy_bgra_to_clipboard(w, h, &bgra);
    }
    if st.cfg.auto_save {
        let _ = screenshot::save_to_disk(w, h, &bgra, &st.cfg);
    }
    st.done = true;
}

fn action_ocr(st: &mut ShotState) {
    commit_text_edit(st);
    let Some((w, h, bgra)) = render_export_bgra(st) else {
        return;
    };
    // Hide overlay first before showing any message box
    st.done = true;
    unsafe {
        let _ = ShowWindow(st.hwnd, windows::Win32::UI::WindowsAndMessaging::SW_HIDE);
    }
    match screenshot::recognize_bgra(w, h, &bgra) {
        Ok(text) => {
            if text.trim().is_empty() {
                dialogs::msg_info("识字结果", "选区内未检测到可识别的文字。");
            } else if let Err(e) = screenshot::copy_text_to_clipboard(&text) {
                dialogs::msg_warn("剪贴板写入失败", &e.to_string());
            } else if st.cfg.ocr_success_tip {
                if dialogs::show_ocr_success_tip() {
                    st.disable_ocr_tip = true;
                }
            }
        }
        Err(OcrError::LanguageMissing) => {
            if dialogs::ask_yes_no(
                "缺少系统 OCR 语言包",
                "本机未安装 Windows 离线 OCR 语言包。\n是否现在打开 Windows「语言和区域」设置页安装中文/英文语言包？",
            ) {
                screenshot::open_language_settings();
            }
        }
        Err(OcrError::Failed(msg)) => {
            dialogs::msg_warn("识字失败", &msg);
        }
    }
}

fn action_ocr_translate(st: &mut ShotState) {
    commit_text_edit(st);
    let Some((w, h, bgra)) = render_export_bgra(st) else {
        return;
    };
    st.done = true;
    unsafe {
        let _ = ShowWindow(st.hwnd, windows::Win32::UI::WindowsAndMessaging::SW_HIDE);
    }
    match screenshot::recognize_bgra(w, h, &bgra) {
        Ok(text) => {
            if text.trim().is_empty() {
                dialogs::msg_info(
                    tr("截图翻译", "Screenshot Translate"),
                    tr("选区内未检测到可识别的文字。", "No recognizable text found in selection."),
                );
            } else {
                st.translate_text = Some(text);
            }
        }
        Err(OcrError::LanguageMissing) => {
            if dialogs::ask_yes_no(
                tr("缺少系统 OCR 语言包", "Missing Windows OCR Language Pack"),
                tr(
                    "截图翻译需要先识别图片文字，本机未安装 Windows 离线 OCR 语言包。\n是否现在打开 Windows「语言和区域」设置页安装中文/英文语言包？",
                    "Screenshot translation requires a Windows offline OCR language pack.\nOpen Windows Language & Region settings now?",
                ),
            ) {
                screenshot::open_language_settings();
            }
        }
        Err(OcrError::Failed(msg)) => {
            dialogs::msg_warn(tr("截图识字失败", "Screenshot OCR Failed"), &msg);
        }
    }
}

fn selection_handles(sel: RectF) -> [RectF; 8] {
    let mx = sel.x + sel.w * 0.5;
    let my = sel.y + sel.h * 0.5;
    let r = sel.x + sel.w;
    let b = sel.y + sel.h;
    let mk = |cx: f32, cy: f32| RectF::new(cx - 4.0, cy - 4.0, 8.0, 8.0);
    [
        mk(sel.x, sel.y),
        mk(mx, sel.y),
        mk(r, sel.y),
        mk(r, my),
        mk(r, b),
        mk(mx, b),
        mk(sel.x, b),
        mk(sel.x, my),
    ]
}

fn paint_shot(st: &mut ShotState) {
    let Some(surf) = st.surface.take() else { return };
    if let Ok(rt) = surf.begin_draw(Rgba::rgb(0, 0, 0)) {
        let p = Painter::new(&rt);
        let sw = st.screen.width as f32;
        let sh = st.screen.height as f32;

        // 1. Frozen screenshot background
        p.draw_bgra_bitmap(0.0, 0.0, sw, sh, st.screen.width, st.screen.height, &st.screen.bgra, 1.0);

        let dim = Rgba::argb(112, 0, 0, 0);
        st.toolbar_btns.clear();
        st.color_btns.clear();
        st.width_btns.clear();

        if let Some(ref doc) = st.long_doc {
            let vr = doc.view_rect;
            p.fill_rect(0.0, 0.0, sw, sh, Rgba::argb(150, 0, 0, 0));

            let src_y = (doc.scroll_y.round().max(0.0) as u32).min(doc.height.saturating_sub(1));
            let vis_h = (vr.h.round().max(1.0) as u32).min(doc.height.saturating_sub(src_y)).max(1);
            let stride = (doc.width as usize) * 4;
            let s_off = (src_y as usize) * stride;
            let s_len = (vis_h as usize) * stride;
            p.push_clip(vr.x, vr.y, vr.w, vr.h);
            p.draw_bgra_bitmap(
                vr.x,
                vr.y,
                vr.w,
                vis_h as f32,
                doc.width,
                vis_h,
                &doc.bgra[s_off..s_off + s_len],
                1.0,
            );
            for ann in &st.annotations {
                draw_annotation_live_buf(
                    &p,
                    doc.width,
                    doc.height,
                    &doc.bgra,
                    vr.x,
                    vr.y,
                    ann,
                    0.0,
                    -doc.scroll_y,
                );
            }
            if let Some(ref draft) = st.draft {
                draw_annotation_live_buf(
                    &p,
                    doc.width,
                    doc.height,
                    &doc.bgra,
                    vr.x,
                    vr.y,
                    draft,
                    0.0,
                    -doc.scroll_y,
                );
            }
            if doc.height as f32 > vr.h {
                let ratio = (vr.h / doc.height as f32).clamp(0.05, 1.0);
                let thumb_h = (vr.h * ratio).max(28.0);
                let max_scroll = (doc.height as f32 - vr.h).max(1.0);
                let thumb_y = vr.y + (doc.scroll_y / max_scroll) * (vr.h - thumb_h);
                p.fill_rounded_rect(vr.x + vr.w - 8.0, thumb_y, 5.0, thumb_h, 2.5, Rgba::argb(180, 59, 130, 246));
            }
            p.pop_clip();

            p.stroke_rounded_rect(vr.x, vr.y, vr.w, vr.h, 0.0, Rgba::rgb(0x2F, 0x80, 0xED), 1.8, false);
            let badge = if doc.height as f32 > vr.h {
                format!(
                    "📜 {} × {} px · {}",
                    doc.width,
                    doc.height,
                    tr("滚轮可上下预览", "Scroll wheel to preview")
                )
            } else {
                format!("📜 {} × {} px", doc.width, doc.height)
            };
            let by = if vr.y >= 28.0 { vr.y - 26.0 } else { vr.y + 4.0 };
            let bw = ((badge.chars().count() as f32) * 8.0 + 20.0).clamp(160.0, 320.0);
            p.fill_rounded_rect(vr.x, by, bw, 22.0, 4.0, Rgba::argb(215, 18, 22, 30));
            p.draw_text(&badge, vr.x + 8.0, by, bw - 16.0, 22.0, 11.0, FontWeight::SemiBold, Rgba::rgb(240, 244, 250), TextAlign::Left, true, false);
            draw_toolbar(&p, st, vr, sw, sh);
        } else {
            // 2. Annotations (standard region mode)
            for ann in &st.annotations {
                draw_annotation_live(&p, &st.screen, ann, 0.0, 0.0);
            }
            if let Some(ref draft) = st.draft {
                draw_annotation_live(&p, &st.screen, draft, 0.0, 0.0);
            }

            // 3. Dim overlay outside selection
            if let Some(sel) = st.sel {
                if sel.w > 1.0 && sel.h > 1.0 {
                    p.fill_rect(0.0, 0.0, sw, sel.y, dim);
                    p.fill_rect(0.0, sel.y + sel.h, sw, (sh - sel.y - sel.h).max(0.0), dim);
                    p.fill_rect(0.0, sel.y, sel.x, sel.h, dim);
                    p.fill_rect(sel.x + sel.w, sel.y, (sw - sel.x - sel.w).max(0.0), sel.h, dim);

                    // Blue 1.5px border + 8 handles
                    let blue = Rgba::rgb(0x2F, 0x80, 0xED);
                    p.stroke_rounded_rect(sel.x, sel.y, sel.w, sel.h, 0.0, blue, 1.5, false);
                    for hrc in selection_handles(sel) {
                        p.fill_rect(hrc.x, hrc.y, hrc.w, hrc.h, Rgba::rgb(255, 255, 255));
                        p.stroke_rounded_rect(hrc.x, hrc.y, hrc.w, hrc.h, 0.0, blue, 1.0, false);
                    }

                    // Size badge
                    let badge = format!(
                        "{:.0} × {:.0} ({:.0}, {:.0})",
                        sel.w,
                        sel.h,
                        sel.x + st.screen.bounds.x as f32,
                        sel.y + st.screen.bounds.y as f32
                    );
                    let by = if sel.y >= 28.0 { sel.y - 26.0 } else { sel.y + 4.0 };
                    p.fill_rounded_rect(sel.x, by, 180.0, 22.0, 4.0, Rgba::argb(200, 18, 22, 30));
                    p.draw_text(&badge, sel.x + 6.0, by, 168.0, 22.0, 11.0, FontWeight::Normal, Rgba::rgb(240, 244, 250), TextAlign::Left, true, false);

                    // Floating dark toolbar (flips above if near bottom)
                    if !matches!(st.drag, DragMode::Selecting { .. }) {
                        draw_toolbar(&p, st, sel, sw, sh);
                    }
                } else {
                    p.fill_rect(0.0, 0.0, sw, sh, dim);
                }
            } else {
                p.fill_rect(0.0, 0.0, sw, sh, dim);
                let alpha = prompt_alpha(st.opened_at.elapsed().as_secs_f32());
                if alpha > 0.0 {
                    let tip = tr(
                        "左键拖动框选截图区域 · 右键/Esc 退出",
                        "Drag to select area · Right-click / Esc to cancel",
                    );
                    let fs = prompt_font_for_height(st.screen.height as i32);
                    let scale = fs / 12.0;
                    let tw = (if do_core::i18n::is_en() { 360.0 } else { 290.0 }) * scale;
                    let th = 34.0 * scale;
                    let tx = (sw - tw) * 0.5;
                    let ty = (sh - th) * 0.5;
                    let bg_a = (210.0 * alpha).round().clamp(0.0, 255.0) as u8;
                    let fg_a = (255.0 * alpha).round().clamp(0.0, 255.0) as u8;
                    p.fill_rounded_rect(tx, ty, tw, th, 8.0, Rgba::argb(bg_a, 18, 22, 30));
                    p.draw_text(
                        tip,
                        tx + 12.0,
                        ty,
                        tw - 24.0,
                        th,
                        fs,
                        FontWeight::Normal,
                        Rgba::argb(fg_a, 240, 244, 250),
                        TextAlign::Center,
                        true,
                        false,
                    );
                }
            }
        }

        let _ = surf.end_draw();
    }
    st.surface = Some(surf);
}

fn draw_toolbar(p: &Painter, st: &mut ShotState, sel: RectF, sw: f32, sh: f32) {
    let tools: &[(&str, &str, ToolKind)] = &[
        ("rect", tr("矩形", "Rect"), ToolKind::Rect),
        ("ellipse", tr("椭圆", "Oval"), ToolKind::Ellipse),
        ("arrow", tr("箭头", "Arrow"), ToolKind::Arrow),
        ("brush", tr("画笔", "Pen"), ToolKind::Brush),
        ("high", tr("荧光", "Glow"), ToolKind::Highlighter),
        ("text", tr("文字", "Text"), ToolKind::Text),
        ("mosaic", tr("马赛克", "Blur"), ToolKind::Mosaic),
    ];
    let actions: &[(&str, &str)] = &[
        ("undo", tr("撤销", "Undo")),
        ("clear", tr("清空", "Clear")),
        ("pin", tr("📌 贴图", "📌 Pin")),
        ("record", tr("🎥 录屏", "🎥 Rec")),
        ("ocr", tr("📝 识字", "📝 OCR")),
        ("translate", tr("🌐 翻译", "🌐 Trans")),
        ("copy", tr("复制", "Copy")),
        ("save", tr("保存", "Save")),
        ("finish", tr("完成", "Done")),
        ("close", "×"),
    ];

    let sc = crate::d2d::effective_scale(st.hwnd);
    let bar_w = 900.0f32 * sc;
    let bar_h = 66.0f32 * sc;
    let bx = (sel.x + sel.w - bar_w).max(8.0 * sc).min((sw - bar_w - 8.0 * sc).max(8.0 * sc));
    let by = if sel.y + sel.h + bar_h + 10.0 * sc <= sh {
        sel.y + sel.h + 8.0 * sc
    } else if sel.y >= bar_h + 10.0 * sc {
        sel.y - bar_h - 8.0 * sc
    } else {
        (sh - bar_h - 12.0 * sc).max(8.0 * sc)
    };

    p.fill_rounded_rect(bx, by, bar_w, bar_h, 8.0 * sc, Rgba::argb(232, 22, 26, 36));
    p.stroke_rounded_rect(bx, by, bar_w, bar_h, 8.0 * sc, Rgba::argb(90, 255, 255, 255), 1.0 * sc, false);

    // Row 1: Tools + Actions
    let mut cx = bx + 8.0 * sc;
    let ry1 = by + 6.0 * sc;
    let bh1 = 26.0 * sc;
    for &(cmd, lbl, tk) in tools {
        let bw = (if lbl.chars().count() >= 3 { 52.0 } else { 42.0 }) * sc;
        let rc = RectF::new(cx, ry1, bw, bh1);
        if st.tool == tk {
            p.fill_rounded_rect(rc.x, rc.y, rc.w, rc.h, 5.0 * sc, Rgba::rgb(0x2F, 0x80, 0xED));
        }
        p.draw_text(lbl, rc.x, rc.y, rc.w, rc.h, 11.5 * sc, FontWeight::Normal, Rgba::rgb(242, 246, 252), TextAlign::Center, true, false);
        st.toolbar_btns.push((cmd.to_string(), rc));
        cx += bw + 3.0 * sc;
    }

    cx += 8.0 * sc;
    for &(cmd, lbl) in actions {
        let bw = match cmd {
            "pin" | "record" | "ocr" => 64.0 * sc,
            "translate" => 70.0 * sc,
            "close" => 28.0 * sc,
            "finish" => 50.0 * sc,
            _ => 42.0 * sc,
        };
        let rc = RectF::new(cx, ry1, bw, bh1);
        if cmd == "finish" {
            p.fill_rounded_rect(rc.x, rc.y, rc.w, rc.h, 5.0 * sc, Rgba::rgb(0x1E, 0x9E, 0x62));
        } else if cmd == "pin" {
            p.fill_rounded_rect(rc.x, rc.y, rc.w, rc.h, 5.0 * sc, Rgba::rgb(0x0D, 0x94, 0x88));
        } else if cmd == "record" {
            p.fill_rounded_rect(rc.x, rc.y, rc.w, rc.h, 5.0 * sc, Rgba::rgb(0xE1, 0x1D, 0x48));
        } else if cmd == "ocr" {
            p.fill_rounded_rect(rc.x, rc.y, rc.w, rc.h, 5.0 * sc, Rgba::rgb(0x25, 0x63, 0xEB));
        } else if cmd == "translate" {
            p.fill_rounded_rect(rc.x, rc.y, rc.w, rc.h, 5.0 * sc, Rgba::rgb(0x7C, 0x3A, 0xED));
        }
        p.draw_text(lbl, rc.x, rc.y, rc.w, rc.h, 11.5 * sc, FontWeight::SemiBold, Rgba::rgb(245, 248, 255), TextAlign::Center, true, false);
        st.toolbar_btns.push((cmd.to_string(), rc));
        cx += bw + 4.0 * sc;
    }

    // Row 2: Stroke widths (细 2 / 中 4 / 粗 7) + 8 color swatches
    let ry2 = by + 37.0 * sc;
    let mut sx = bx + 10.0 * sc;
    for (w, lbl) in [(2, "细"), (4, "中"), (7, "粗")] {
        let rc = RectF::new(sx, ry2, 34.0 * sc, 22.0 * sc);
        if st.stroke_w == w {
            p.fill_rounded_rect(rc.x, rc.y, rc.w, rc.h, 4.0 * sc, Rgba::argb(90, 59, 130, 246));
        }
        p.draw_text(lbl, rc.x, rc.y, rc.w, rc.h, 11.0 * sc, FontWeight::Normal, Rgba::rgb(230, 236, 245), TextAlign::Center, true, false);
        st.width_btns.push((w, rc));
        sx += 38.0 * sc;
    }

    sx += 12.0 * sc;
    for &(hex, col) in ANNOT_COLORS {
        let rc = RectF::new(sx, ry2 + 2.0 * sc, 18.0 * sc, 18.0 * sc);
        p.fill_rounded_rect(rc.x, rc.y, rc.w, rc.h, 4.0 * sc, col);
        if st.color_hex.eq_ignore_ascii_case(hex) {
            p.stroke_rounded_rect(rc.x - 1.5 * sc, rc.y - 1.5 * sc, rc.w + 3.0 * sc, rc.h + 3.0 * sc, 5.0 * sc, Rgba::rgb(255, 255, 255), 1.8 * sc, false);
        }
        st.color_btns.push((hex.to_string(), col, rc));
        sx += 24.0 * sc;
    }
}

pub(crate) fn draw_annotation_live_buf(
    p: &Painter,
    buf_w: u32,
    buf_h: u32,
    bgra: &[u8],
    buf_ox: f32,
    buf_oy: f32,
    ann: &Annotation,
    ox: f32,
    oy: f32,
) {
    if let Annotation::Mosaic { x0, y0, x1, y1, block } = ann {
        let rx = (x0.min(*x1) - buf_ox).max(0.0) as u32;
        let ry = (y0.min(*y1) - buf_oy).max(0.0) as u32;
        let rx1 = ((x0.max(*x1) - buf_ox).max(0.0) as u32).min(buf_w);
        let ry1 = ((y0.max(*y1) - buf_oy).max(0.0) as u32).min(buf_h);
        let blk = (*block).max(4) as u32;
        let mut by = ry;
        while by < ry1 {
            let bh = (ry1 - by).min(blk);
            let mut bx = rx;
            while bx < rx1 {
                let bw = (rx1 - bx).min(blk);
                let (mut sr, mut sg, mut sb, mut cnt) = (0u64, 0u64, 0u64, 0u64);
                for py in by..by + bh {
                    for px in bx..bx + bw {
                        let i = ((py * buf_w + px) * 4) as usize;
                        sb += bgra[i] as u64;
                        sg += bgra[i + 1] as u64;
                        sr += bgra[i + 2] as u64;
                        cnt += 1;
                    }
                }
                if cnt > 0 {
                    let col = Rgba::rgb((sr / cnt) as u8, (sg / cnt) as u8, (sb / cnt) as u8);
                    p.fill_rect(bx as f32 + buf_ox + ox, by as f32 + buf_oy + oy, bw as f32, bh as f32, col);
                }
                bx += blk;
            }
            by += blk;
        }
        return;
    }
    draw_annotation(p, ann, ox, oy);
}

fn draw_annotation_live(p: &Painter, screen: &CapturedScreen, ann: &Annotation, ox: f32, oy: f32) {
    draw_annotation_live_buf(p, screen.width, screen.height, &screen.bgra, 0.0, 0.0, ann, ox, oy);
}

pub(crate) fn draw_annotation(p: &Painter, ann: &Annotation, ox: f32, oy: f32) {
    match ann {
        Annotation::Rect { x0, y0, x1, y1, color, width } => {
            p.stroke_rounded_rect(
                x0.min(*x1) + ox,
                y0.min(*y1) + oy,
                (x1 - x0).abs(),
                (y1 - y0).abs(),
                0.0,
                *color,
                *width,
                false,
            );
        }
        Annotation::Ellipse { x0, y0, x1, y1, color, width } => {
            p.stroke_ellipse(
                (*x0 + *x1) * 0.5 + ox,
                (*y0 + *y1) * 0.5 + oy,
                (*x1 - *x0).abs() * 0.5,
                (*y1 - *y0).abs() * 0.5,
                *color,
                *width,
            );
        }
        Annotation::Arrow { x0, y0, x1, y1, color, width } => {
            let (ax, ay, bx, by) = (*x0 + ox, *y0 + oy, *x1 + ox, *y1 + oy);
            p.draw_line(ax, ay, bx, by, *color, *width);
            let ang = (by - ay).atan2(bx - ax);
            let hl = (14.0 + *width * 1.5).min(28.0);
            let p1 = (bx - hl * (ang - 0.45).cos(), by - hl * (ang - 0.45).sin());
            let p2 = (bx - hl * (ang + 0.45).cos(), by - hl * (ang + 0.45).sin());
            p.fill_polygon(&[(bx, by), p1, p2], *color);
        }
        Annotation::Stroke { pts, color, width, highlighter } => {
            let c = if *highlighter { color.with_alpha(86) } else { *color };
            let shifted: Vec<(f32, f32)> = pts.iter().map(|&(x, y)| (x + ox, y + oy)).collect();
            p.draw_polyline(&shifted, c, *width);
        }
        Annotation::Text { x, y, text, color, size } => {
            p.draw_text(text, *x + ox, *y + oy, 600.0, 200.0, *size, FontWeight::SemiBold, *color, TextAlign::Left, false, true);
        }
        Annotation::Mosaic { x0, y0, x1, y1, .. } => {
            let rx = x0.min(*x1) + ox;
            let ry = y0.min(*y1) + oy;
            let rw = (x1 - x0).abs();
            let rh = (y1 - y0).abs();
            p.fill_rect(rx, ry, rw, rh, Rgba::argb(140, 128, 128, 128));
            p.stroke_rounded_rect(rx, ry, rw, rh, 0.0, Rgba::argb(200, 255, 255, 255), 1.0, true);
        }
    }
}
