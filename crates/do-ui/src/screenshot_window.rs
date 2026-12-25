use crate::d2d::{FontWeight, HwndSurface, Painter, TextAlign};
use crate::dialogs;
use crate::overlay_widgets::RectF;
use do_core::config::ScreenshotCfg;
use do_core::i18n::tr;
use do_core::native::{to_wide, try_force_foreground};
use do_core::palette::{Palette, Rgba};
use do_core::screenshot::{self, CapturedScreen, OcrError, ScrollStitcher, ScrollStepOutcome};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{BOOL, COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DwmGetWindowAttribute, DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS,
};
use windows::Win32::Graphics::Gdi::{BeginPaint, EndPaint, InvalidateRect, PAINTSTRUCT};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetKeyState, ReleaseCapture, SendInput, SetCapture, SetFocus, INPUT, INPUT_0,
    INPUT_MOUSE, MOUSEEVENTF_WHEEL, MOUSEINPUT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, EnumWindows, GetClassNameW,
    GetCursorPos, GetWindowLongPtrW, GetWindowRect, GetWindowTextW, IsIconic,
    IsWindowVisible, KillTimer, LoadCursorW, RegisterClassW, SetCursor, SetCursorPos,
    SetLayeredWindowAttributes, SetTimer, SetWindowLongPtrW, ShowWindow, TranslateMessage,
    GetMessageW, GWLP_USERDATA, HMENU, IDC_ARROW, IDC_CROSS, LWA_ALPHA, MSG, SW_SHOW,
    SW_SHOWNOACTIVATE, WM_DESTROY, WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MOUSEMOVE, WM_PAINT, WM_RBUTTONUP, WM_TIMER, WNDCLASSW, WS_BORDER, WS_CHILD,
    WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP, WS_VISIBLE,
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

const ANNOT_COLORS: &[(&str, Rgba)] = &[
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
enum ToolKind {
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
enum Annotation {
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
}

struct ShotState {
    hwnd: HWND,
    cfg: ScreenshotCfg,
    screen: CapturedScreen,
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
    opened_at: std::time::Instant,
}

pub fn run_screenshot(cfg: &ScreenshotCfg) -> Option<ScreenshotResult> {
    let screen = screenshot::capture_screen(cfg.include_cursor).ok()?;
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
        let mut st = Box::new(ShotState {
            hwnd: HWND::default(),
            cfg: cfg.clone(),
            screen,
            surface: None,
            sel: None,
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

const SHUTTER_WAV_BYTES: &[u8] = include_bytes!("../../../assets/shutter.wav");

/// Extracts the embedded `shutter.wav` to `<data_dir>/shutter.wav` on startup if missing.
pub fn ensure_shutter_sound_extracted() {
    let path = do_core::app_info::data_dir().join("shutter.wav");
    if !path.exists() {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::write(&path, SHUTTER_WAV_BYTES);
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
    unsafe {
        let _ = PlaySoundW(
            SHUTTER_WAV_BYTES.as_ptr(),
            0,
            SND_ASYNC | SND_NODEFAULT | SND_MEMORY,
        );
    }
}

#[derive(Debug, Clone)]
struct WindowCandidate {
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
const TIMER_SCROLL_STEP: usize = 31;
const TIMER_SCROLL_KEYS: usize = 32;

struct ScrollPickState {
    screen: CapturedScreen,
    surface: Option<HwndSurface>,
    start: Option<(f32, f32)>,
    sel: Option<RectF>,
    dragging: bool,
    picked: Option<RectF>,
    done: bool,
    opened_at: std::time::Instant,
}

fn pick_scroll_region(include_cursor: bool) -> Option<(i32, i32, u32, u32)> {
    let screen = screenshot::capture_screen(include_cursor).ok()?;
    let b = screen.bounds;
    unsafe {
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let cls = to_wide("DesktopOrganizerScrollPickWnd");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(scroll_pick_wnd_proc),
            hInstance: hinst.into(),
            hCursor: LoadCursorW(None, IDC_CROSS).unwrap_or_default(),
            lpszClassName: PCWSTR(cls.as_ptr()),
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);

        let mut st = Box::new(ScrollPickState {
            screen,
            surface: None,
            start: None,
            sel: None,
            dragging: false,
            picked: None,
            done: false,
            opened_at: std::time::Instant::now(),
        });
        let st_ptr = &mut *st as *mut ScrollPickState;

        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            PCWSTR(cls.as_ptr()),
            PCWSTR(to_wide("滚动长截屏选区").as_ptr()),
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
        let _ = SetTimer(hwnd, 2, 50, None);
        let _ = InvalidateRect(hwnd, None, false);

        let mut msg = MSG::default();
        while !st.done && GetMessageW(&mut msg, HWND::default(), 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        let _ = KillTimer(hwnd, 2);
        let _ = DestroyWindow(hwnd);

        let r = st.picked?;
        let rx = r.x.round() as i32;
        let ry = r.y.round() as i32;
        let rw = r.w.round() as i32;
        let rh = r.h.round() as i32;
        if rw < 80 || rh < 80 {
            return None;
        }
        Some((b.x + rx, b.y + ry, rw as u32, rh as u32))
    }
}

unsafe extern "system" fn scroll_pick_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut ScrollPickState;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let st = &mut *ptr;
    match msg {
        WM_ERASEBKGND => return LRESULT(1),
        WM_TIMER => {
            if wparam.0 == 2 {
                if st.opened_at.elapsed().as_secs_f32() >= 5.0 {
                    let _ = KillTimer(hwnd, 2);
                }
                let _ = InvalidateRect(hwnd, None, false);
                return LRESULT(0);
            }
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let _ = BeginPaint(hwnd, &mut ps);
            paint_scroll_pick(st);
            let _ = EndPaint(hwnd, &mut ps);
            return LRESULT(0);
        }
        WM_LBUTTONDOWN => {
            let mx = (lparam.0 & 0xFFFF) as i16 as f32;
            let my = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
            st.start = Some((mx, my));
            st.dragging = true;
            st.sel = Some(RectF::new(mx, my, 1.0, 1.0));
            let _ = SetCapture(hwnd);
            let _ = InvalidateRect(hwnd, None, false);
            return LRESULT(0);
        }
        WM_MOUSEMOVE => {
            if st.dragging {
                if let Some((sx, sy)) = st.start {
                    let mx = (lparam.0 & 0xFFFF) as i16 as f32;
                    let my = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
                    let x0 = sx.min(mx);
                    let y0 = sy.min(my);
                    let x1 = sx.max(mx);
                    let y1 = sy.max(my);
                    st.sel = Some(RectF::new(x0, y0, (x1 - x0).max(1.0), (y1 - y0).max(1.0)));
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
            return LRESULT(0);
        }
        WM_LBUTTONUP => {
            if st.dragging {
                st.dragging = false;
                let _ = ReleaseCapture();
                if let Some(r) = st.sel {
                    if r.w >= 80.0 && r.h >= 80.0 {
                        st.picked = Some(r);
                        st.done = true;
                    } else {
                        st.sel = None;
                        st.start = None;
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                }
            }
            return LRESULT(0);
        }
        WM_RBUTTONUP => {
            if st.dragging {
                st.dragging = false;
                let _ = ReleaseCapture();
            }
            st.done = true;
            return LRESULT(0);
        }
        WM_KEYDOWN => {
            if (wparam.0 as u32) == 0x1B {
                st.done = true;
                return LRESULT(0);
            }
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

fn paint_scroll_pick(st: &mut ScrollPickState) {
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
        if let Some(r) = st.sel {
            p.fill_rect(0.0, 0.0, sw, r.y, dim);
            p.fill_rect(0.0, r.y + r.h, sw, (sh - (r.y + r.h)).max(0.0), dim);
            p.fill_rect(0.0, r.y, r.x, r.h, dim);
            p.fill_rect(r.x + r.w, r.y, (sw - (r.x + r.w)).max(0.0), r.h, dim);
            p.stroke_rounded_rect(r.x, r.y, r.w, r.h, 2.0, Rgba::rgb(0x3B, 0x82, 0xF6), 2.5, false);

            let badge = format!("📜 {} × {} px", r.w.round() as i32, r.h.round() as i32);
            let bw = 180.0;
            let bh = 26.0;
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
            let alpha = prompt_alpha(st.opened_at.elapsed().as_secs_f32());
            if alpha > 0.0 {
                let tip = tr(
                    "拖动框选可滚动区域（尽量避开固定顶栏），松开开始自动滚屏 · 右键 / Esc 取消",
                    "Drag scrollable area (avoid sticky headers), release to auto-scroll · Right-click / Esc cancel",
                );
                let fs = prompt_font_for_height(st.screen.height as i32);
                let scale = fs / 12.0;
                let tw = (if do_core::i18n::is_en() { 560.0 } else { 520.0 }) * scale;
                let th = 36.0 * scale;
                let tx = (sw - tw) * 0.5;
                let ty = (sh - th) * 0.5;
                let bg_a = (225.0 * alpha).round().clamp(0.0, 255.0) as u8;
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
        }
        let _ = surf.end_draw();
    }
    st.surface = Some(surf);
}

struct ScrollHudState {
    hwnd: HWND,
    pal: Palette,
    surface: Option<HwndSurface>,
    dpi: f32,
    hud_rect: RECT,
    cap_x: i32,
    cap_y: i32,
    cap_w: u32,
    cap_h: u32,
    stitcher: ScrollStitcher,
    scroll_delta: i32,
    default_delta: i32,
    unchanged_streak: u32,
    no_overlap_streak: u32,
    finish_btn: RectF,
    cancel_btn: RectF,
    hovered_btn: i32,
    done: bool,
    save_result: bool,
}

fn compute_scroll_hud_pos(
    cap_x: i32,
    cap_y: i32,
    cap_w: i32,
    cap_h: i32,
    hud_w: i32,
    hud_h: i32,
) -> (i32, i32) {
    let vb = screenshot::virtual_bounds();
    let min_x = vb.x + 8;
    let max_x = (vb.x + vb.width - hud_w - 8).max(min_x);
    let min_y = vb.y + 8;
    let max_y = (vb.y + vb.height - hud_h - 8).max(min_y);
    let centered_x = (cap_x + (cap_w - hud_w) / 2).clamp(min_x, max_x);

    let below_y = cap_y + cap_h + 10;
    if below_y <= max_y {
        return (centered_x, below_y);
    }
    let above_y = cap_y - hud_h - 10;
    if above_y >= min_y {
        return (centered_x, above_y);
    }
    let right_x = cap_x + cap_w + 10;
    if right_x <= max_x {
        return (right_x, (cap_y + (cap_h - hud_h) / 2).clamp(min_y, max_y));
    }
    let left_x = cap_x - hud_w - 10;
    if left_x >= min_x {
        return (left_x, (cap_y + (cap_h - hud_h) / 2).clamp(min_y, max_y));
    }
    ((vb.x + vb.width - hud_w - 14).max(min_x), min_y + 4)
}

fn send_wheel_scroll(delta: i32) {
    unsafe {
        let inp = INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx: 0,
                    dy: 0,
                    mouseData: delta as u32,
                    dwFlags: MOUSEEVENTF_WHEEL,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        };
        let _ = SendInput(&[inp], std::mem::size_of::<INPUT>() as i32);
    }
}

fn cursor_inside_rect(rc: RECT) -> bool {
    let mut pt = POINT::default();
    if unsafe { GetCursorPos(&mut pt) }.is_err() {
        return false;
    }
    pt.x >= rc.left && pt.x <= rc.right && pt.y >= rc.top && pt.y <= rc.bottom
}

/// Interactive Scrolling Long Screenshot flow:
/// 1. Lets the user drag-select a scrollable region on screen.
/// 2. Opens a compact Direct2D floating control HUD (matching `theme`) outside the capture box
///    and automatically scrolls + captures + stitches vertical frames until reaching the bottom,
///    clicking "Finish & Save", or hitting max height (`16384 px`).
pub fn run_scroll_screenshot(cfg: &ScreenshotCfg, theme: &str) -> Option<std::path::PathBuf> {
    let (cap_x, cap_y, cap_w, cap_h) = pick_scroll_region(cfg.include_cursor)?;
    std::thread::sleep(std::time::Duration::from_millis(130));
    let first_frame = screenshot::capture_region_bgra(cap_x, cap_y, cap_w, cap_h).ok()?;

    let dpi = do_core::native::dpi_scale() as f32;
    let hud_w = (460.0 * dpi).round() as i32;
    let hud_h = (54.0 * dpi).round() as i32;
    let (hx, hy) = compute_scroll_hud_pos(cap_x, cap_y, cap_w as i32, cap_h as i32, hud_w, hud_h);
    let default_delta = if cap_h < 340 {
        -120
    } else if cap_h < 780 {
        -240
    } else {
        -360
    };

    let pal = Palette::for_theme(theme);
    let (stitched_bgra, total_h, should_save) = unsafe {
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let cls = to_wide("DesktopOrganizerScrollHudWnd");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(scroll_hud_wnd_proc),
            hInstance: hinst.into(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: PCWSTR(cls.as_ptr()),
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);

        let finish_w = 118.0 * dpi;
        let cancel_w = 72.0 * dpi;
        let bh = 32.0 * dpi;
        let by = (hud_h as f32 - bh) * 0.5;
        let cancel_btn = RectF::new(hud_w as f32 - 12.0 * dpi - cancel_w, by, cancel_w, bh);
        let finish_btn = RectF::new(cancel_btn.x - 8.0 * dpi - finish_w, by, finish_w, bh);

        let mut st = Box::new(ScrollHudState {
            hwnd: HWND::default(),
            pal,
            surface: None,
            dpi,
            hud_rect: RECT {
                left: hx,
                top: hy,
                right: hx + hud_w,
                bottom: hy + hud_h,
            },
            cap_x,
            cap_y,
            cap_w,
            cap_h,
            stitcher: ScrollStitcher::new(cap_w, cap_h, first_frame, SCROLL_MAX_HEIGHT),
            scroll_delta: default_delta,
            default_delta,
            unchanged_streak: 0,
            no_overlap_streak: 0,
            finish_btn,
            cancel_btn,
            hovered_btn: 0,
            done: false,
            save_result: false,
        });
        let st_ptr = &mut *st as *mut ScrollHudState;

        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            PCWSTR(cls.as_ptr()),
            PCWSTR(to_wide("滚动截屏控制栏").as_ptr()),
            WS_POPUP,
            hx,
            hy,
            hud_w,
            hud_h,
            HWND::default(),
            HMENU::default(),
            hinst,
            None,
        )
        .ok()?;
        st.hwnd = hwnd;
        st.surface = HwndSurface::new_unscaled(hwnd, hud_w as u32, hud_h as u32).ok();
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, st_ptr as isize);

        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        let _ = InvalidateRect(hwnd, None, false);

        // Place cursor slightly right-of-center inside selected region so centered nested
        // lists don't needlessly trap every wheel tick, then start first wheel scroll.
        let cx = cap_x + ((cap_w as i32 * 3) / 5).max(1);
        let cy = cap_y + (cap_h as i32) / 2;
        let _ = SetCursorPos(cx, cy);
        send_wheel_scroll(st.scroll_delta);

        let _ = SetTimer(hwnd, TIMER_SCROLL_STEP, 440, None);
        let _ = SetTimer(hwnd, TIMER_SCROLL_KEYS, 50, None);

        let mut msg = MSG::default();
        while !st.done && GetMessageW(&mut msg, HWND::default(), 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        let _ = KillTimer(hwnd, TIMER_SCROLL_STEP);
        let _ = KillTimer(hwnd, TIMER_SCROLL_KEYS);
        let _ = DestroyWindow(hwnd);
        (
            std::mem::take(&mut st.stitcher.stitched),
            st.stitcher.total_height,
            st.save_result,
        )
    };

    if !should_save || stitched_bgra.is_empty() || total_h == 0 {
        return None;
    }

    let in_fullscreen = do_core::native::is_foreground_fullscreen();
    let copied = if cfg.copy_to_clipboard {
        screenshot::copy_bgra_to_clipboard(cap_w, total_h, &stitched_bgra).is_ok()
    } else {
        false
    };
    let saved = if cfg.auto_save || !cfg.copy_to_clipboard {
        screenshot::save_to_disk(cap_w, total_h, &stitched_bgra, cfg).ok()
    } else {
        None
    };

    if in_fullscreen {
        play_shutter_sound();
    } else {
        let subtitle = match (&saved, copied) {
            (Some(p), true) => {
                let name = p.file_name().and_then(|s| s.to_str()).unwrap_or(tr("已保存", "Saved"));
                format!("{} {} ({}×{})", tr("已保存并复制：", "Saved & copied: "), name, cap_w, total_h)
            }
            (Some(p), false) => {
                let name = p.file_name().and_then(|s| s.to_str()).unwrap_or(tr("已保存", "Saved"));
                format!("{}{} ({}×{})", tr("已保存：", "Saved: "), name, cap_w, total_h)
            }
            (None, true) => format!("{} ({}×{})", tr("已复制到剪贴板，可直接 Ctrl+V 粘贴", "Copied to clipboard (Ctrl+V)"), cap_w, total_h),
            (None, false) => format!("{} ({}×{})", tr("滚动长截屏已捕获", "Scrolling screenshot captured"), cap_w, total_h),
        };
        show_screenshot_toast_async(
            tr("✓ 滚动长截屏已完成", "✓ Scrolling Screenshot Saved").to_string(),
            subtitle,
            5000,
        );
    }
    saved
}

unsafe extern "system" fn scroll_hud_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut ScrollHudState;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let st = &mut *ptr;
    match msg {
        WM_ERASEBKGND => return LRESULT(1),
        WM_TIMER => {
            if wparam.0 == TIMER_SCROLL_KEYS {
                // Esc cancels, Enter/Space saves & finishes without needing HUD focus
                if GetAsyncKeyState(0x1B) < 0 {
                    st.save_result = false;
                    st.done = true;
                } else if GetAsyncKeyState(0x0D) < 0 {
                    st.save_result = true;
                    st.done = true;
                }
                return LRESULT(0);
            }
            if wparam.0 == TIMER_SCROLL_STEP && !st.done {
                // Pause auto-scroll while cursor hovers the HUD so user can click buttons easily
                if cursor_inside_rect(st.hud_rect) {
                    return LRESULT(0);
                }
                if let Ok(curr) = screenshot::capture_region_bgra(st.cap_x, st.cap_y, st.cap_w, st.cap_h) {
                    match st.stitcher.push_frame(curr) {
                        ScrollStepOutcome::Appended { .. } => {
                            st.unchanged_streak = 0;
                            st.no_overlap_streak = 0;
                            st.scroll_delta = st.default_delta;
                            let _ = InvalidateRect(hwnd, None, false);
                        }
                        ScrollStepOutcome::Identical => {
                            st.unchanged_streak += 1;
                            // Wait 3 consecutive identical captures before concluding true bottom
                            // (allows smooth-scroll animation or nested list handoff to complete).
                            if st.unchanged_streak >= 3 {
                                st.save_result = true;
                                st.done = true;
                                return LRESULT(0);
                            }
                        }
                        ScrollStepOutcome::NoOverlap => {
                            st.no_overlap_streak += 1;
                            st.scroll_delta = if st.cap_h < 400 { -120 } else { -240 };
                            // Do NOT abort quickly on sticky headers / nested scroll boxes; give up
                            // only after ~7s (16 ticks) with no stitchable overlap.
                            if st.no_overlap_streak >= 16 {
                                st.save_result = true;
                                st.done = true;
                                return LRESULT(0);
                            }
                        }
                        ScrollStepOutcome::MaxHeightReached => {
                            st.save_result = true;
                            st.done = true;
                            return LRESULT(0);
                        }
                    }
                }
                send_wheel_scroll(st.scroll_delta);
                return LRESULT(0);
            }
        }
        WM_MOUSEMOVE => {
            let mx = (lparam.0 & 0xFFFF) as i16 as f32;
            let my = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
            let hov = if st.finish_btn.contains(mx, my) {
                1
            } else if st.cancel_btn.contains(mx, my) {
                2
            } else {
                0
            };
            if hov != st.hovered_btn {
                st.hovered_btn = hov;
                let _ = InvalidateRect(hwnd, None, false);
            }
            return LRESULT(0);
        }
        WM_LBUTTONUP => {
            let mx = (lparam.0 & 0xFFFF) as i16 as f32;
            let my = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
            if st.finish_btn.contains(mx, my) {
                st.save_result = true;
                st.done = true;
            } else if st.cancel_btn.contains(mx, my) {
                st.save_result = false;
                st.done = true;
            }
            return LRESULT(0);
        }
        WM_RBUTTONUP => {
            st.save_result = false;
            st.done = true;
            return LRESULT(0);
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let _ = BeginPaint(hwnd, &mut ps);
            paint_scroll_hud(st);
            let _ = EndPaint(hwnd, &mut ps);
            return LRESULT(0);
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

fn paint_scroll_hud(st: &mut ScrollHudState) {
    let Some(surf) = st.surface.take() else { return };
    let pal = st.pal;
    let sc = st.dpi;
    let w = (st.hud_rect.right - st.hud_rect.left) as f32;
    let h = (st.hud_rect.bottom - st.hud_rect.top) as f32;
    if let Ok(rt) = surf.begin_draw(pal.panel_bg) {
        let p = Painter::new(&rt);
        p.stroke_rounded_rect(1.0, 1.0, w - 2.0, h - 2.0, 10.0 * sc, pal.panel_border, 1.2, false);
        p.fill_ellipse(20.0 * sc, h * 0.5, 5.0 * sc, 5.0 * sc, pal.accent);

        let info_w = (st.finish_btn.x - 36.0 * sc).max(80.0);
        let title = tr("滚动长截屏中…", "Scrolling Capture…");
        let detail = format!(
            "{} {} · {}×{} px",
            tr("已拼接屏数", "Frames"),
            st.stitcher.frame_count,
            st.cap_w,
            st.stitcher.total_height
        );
        p.draw_text(
            title,
            32.0 * sc,
            8.0 * sc,
            info_w,
            18.0 * sc,
            12.5 * sc,
            FontWeight::SemiBold,
            pal.text,
            TextAlign::Left,
            true,
            false,
        );
        p.draw_text(
            &detail,
            32.0 * sc,
            27.0 * sc,
            info_w,
            18.0 * sc,
            11.0 * sc,
            FontWeight::Normal,
            pal.text_sub,
            TextAlign::Left,
            true,
            false,
        );

        let fb = st.finish_btn;
        let f_bg = if st.hovered_btn == 1 {
            do_core::palette::mix(pal.accent, Rgba::rgb(255, 255, 255), 0.16)
        } else {
            pal.accent
        };
        p.fill_rounded_rect(fb.x, fb.y, fb.w, fb.h, 6.0 * sc, f_bg);
        p.draw_text(
            tr("完成保存 (Enter)", "Finish (Enter)"),
            fb.x,
            fb.y,
            fb.w,
            fb.h,
            11.5 * sc,
            FontWeight::SemiBold,
            Rgba::rgb(255, 255, 255),
            TextAlign::Center,
            true,
            false,
        );

        let cb = st.cancel_btn;
        let c_bg = if st.hovered_btn == 2 { pal.row_hover } else { pal.panel_sub };
        p.fill_rounded_rect(cb.x, cb.y, cb.w, cb.h, 6.0 * sc, c_bg);
        p.stroke_rounded_rect(cb.x, cb.y, cb.w, cb.h, 6.0 * sc, pal.panel_border, 1.0, false);
        p.draw_text(
            tr("取消 (Esc)", "Cancel"),
            cb.x,
            cb.y,
            cb.w,
            cb.h,
            11.5 * sc,
            FontWeight::Normal,
            pal.text,
            TextAlign::Center,
            true,
            false,
        );
        let _ = surf.end_draw();
    }
    st.surface = Some(surf);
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

            // Check 8 resize handles
            if let Some(sel) = st.sel {
                for (hi, hrc) in selection_handles(sel).iter().enumerate() {
                    if hrc.contains(x, y) {
                        st.drag = DragMode::ResizeHandle(hi);
                        SetCapture(hwnd);
                        return LRESULT(0);
                    }
                }
                // Inside selection with an annotation tool active
                if sel.contains(x, y) && st.tool != ToolKind::None {
                    if st.tool == ToolKind::Text {
                        spawn_text_edit(st, x, y);
                        return LRESULT(0);
                    }
                    st.drag = DragMode::Drawing { sx: x, sy: y };
                    if matches!(st.tool, ToolKind::Brush | ToolKind::Highlighter) {
                        st.draft = Some(Annotation::Stroke {
                            pts: vec![(x, y)],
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
                if sel.contains(x, y) && st.tool == ToolKind::None {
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
                    match st.tool {
                        ToolKind::Rect => {
                            st.draft = Some(Annotation::Rect {
                                x0: sx,
                                y0: sy,
                                x1: x,
                                y1: y,
                                color: st.color,
                                width: st.stroke_w as f32,
                            });
                        }
                        ToolKind::Ellipse => {
                            st.draft = Some(Annotation::Ellipse {
                                x0: sx,
                                y0: sy,
                                x1: x,
                                y1: y,
                                color: st.color,
                                width: st.stroke_w as f32,
                            });
                        }
                        ToolKind::Arrow => {
                            st.draft = Some(Annotation::Arrow {
                                x0: sx,
                                y0: sy,
                                x1: x,
                                y1: y,
                                color: st.color,
                                width: st.stroke_w as f32,
                            });
                        }
                        ToolKind::Mosaic => {
                            st.draft = Some(Annotation::Mosaic {
                                x0: sx,
                                y0: sy,
                                x1: x,
                                y1: y,
                                block: st.cfg.mosaic_block.clamp(4, 40),
                            });
                        }
                        ToolKind::Brush | ToolKind::Highlighter => {
                            if let Some(Annotation::Stroke { ref mut pts, .. }) = st.draft {
                                pts.push((x, y));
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
            st.annotations.push(Annotation::Text {
                x,
                y,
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
    let sel = st.sel?;
    let x0 = sel.x.round().max(0.0) as u32;
    let y0 = sel.y.round().max(0.0) as u32;
    let w = (sel.w.round() as u32).min(st.screen.width.saturating_sub(x0));
    let h = (sel.h.round() as u32).min(st.screen.height.saturating_sub(y0));
    if w < 2 || h < 2 {
        return None;
    }

    let mut bgra = st.screen.crop_bgra(x0, y0, w, h);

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
    // for 100% WYSIWYG export parity (including crisp text, filled arrows, anti-aliased ellipses, highlighter).
    if st.annotations.iter().any(|a| !matches!(a, Annotation::Mosaic { .. })) {
        let mut composited = false;
        if let Ok(surf) = crate::d2d::LayeredSurface::new(w as i32, h as i32) {
            if let Ok(rt) = surf.begin_draw() {
                let p = Painter::new(&rt);
                p.draw_bgra_bitmap(0.0, 0.0, w as f32, h as f32, w, h, &bgra, 1.0);
                for ann in &st.annotations {
                    if !matches!(ann, Annotation::Mosaic { .. }) {
                        draw_annotation(&p, ann, -(x0 as f32), -(y0 as f32));
                    }
                }
                if let Ok(mut out_px) = surf.end_and_copy_bgra() {
                    for chunk in out_px.chunks_exact_mut(4) {
                        chunk[3] = 255;
                    }
                    bgra = out_px;
                    composited = true;
                }
            }
        }
        if !composited {
            rasterize_annotations_into_bgra(&st.annotations, x0 as f32, y0 as f32, w, h, &mut bgra);
        }
    }

    Some((w, h, bgra))
}

fn rasterize_annotations_into_bgra(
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

        // 2. Annotations
        for ann in &st.annotations {
            draw_annotation_live(&p, &st.screen, ann, 0.0, 0.0);
        }
        if let Some(ref draft) = st.draft {
            draw_annotation_live(&p, &st.screen, draft, 0.0, 0.0);
        }

        // 3. Dim overlay outside selection
        let dim = Rgba::argb(112, 0, 0, 0);
        st.toolbar_btns.clear();
        st.color_btns.clear();
        st.width_btns.clear();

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
        ("ocr", tr("📝 识字", "📝 OCR")),
        ("translate", tr("🌐 翻译", "🌐 Trans")),
        ("copy", tr("复制", "Copy")),
        ("save", tr("保存", "Save")),
        ("finish", tr("完成", "Done")),
        ("close", "×"),
    ];

    let sc = crate::d2d::effective_scale(st.hwnd);
    let bar_w = 796.0f32 * sc;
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
            "ocr" => 64.0 * sc,
            "translate" => 70.0 * sc,
            "close" => 28.0 * sc,
            "finish" => 50.0 * sc,
            _ => 42.0 * sc,
        };
        let rc = RectF::new(cx, ry1, bw, bh1);
        if cmd == "finish" {
            p.fill_rounded_rect(rc.x, rc.y, rc.w, rc.h, 5.0 * sc, Rgba::rgb(0x1E, 0x9E, 0x62));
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

fn draw_annotation_live(p: &Painter, screen: &CapturedScreen, ann: &Annotation, ox: f32, oy: f32) {
    if let Annotation::Mosaic { x0, y0, x1, y1, block } = ann {
        let rx = x0.min(*x1).max(0.0) as u32;
        let ry = y0.min(*y1).max(0.0) as u32;
        let rx1 = (x0.max(*x1) as u32).min(screen.width);
        let ry1 = (y0.max(*y1) as u32).min(screen.height);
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
                        let i = ((py * screen.width + px) * 4) as usize;
                        sb += screen.bgra[i] as u64;
                        sg += screen.bgra[i + 1] as u64;
                        sr += screen.bgra[i + 2] as u64;
                        cnt += 1;
                    }
                }
                if cnt > 0 {
                    let col = Rgba::rgb((sr / cnt) as u8, (sg / cnt) as u8, (sb / cnt) as u8);
                    p.fill_rect(bx as f32 + ox, by as f32 + oy, bw as f32, bh as f32, col);
                }
                bx += blk;
            }
            by += blk;
        }
        return;
    }
    draw_annotation(p, ann, ox, oy);
}

fn draw_annotation(p: &Painter, ann: &Annotation, ox: f32, oy: f32) {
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
