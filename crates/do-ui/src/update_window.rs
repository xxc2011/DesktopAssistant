use crate::d2d::{measure_text, FontWeight, HwndSurface, LayeredSurface, Painter, TextAlign};
use crate::overlay_widgets::RectF;
use do_core::app_info;
use do_core::i18n::{is_en, tr};
use do_core::native::{shell_open, to_wide, try_force_foreground, work_area};
use do_core::palette::{Palette, Rgba};
use do_services::updater::{self, UpdateInfo};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{BeginPaint, EndPaint, InvalidateRect, PAINTSTRUCT};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture, SetFocus};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect, GetCursorPos,
    GetMessageW, GetWindowLongPtrW, KillTimer, LoadCursorW, PostMessageW, RegisterClassW,
    SetCursor, SetTimer, SetWindowLongPtrW, SetWindowPos, ShowWindow, TranslateMessage,
    CREATESTRUCTW, GWLP_USERDATA, HMENU, IDC_ARROW, IDC_HAND, MSG, SWP_NOACTIVATE, SWP_NOSIZE,
    SWP_NOZORDER, SW_SHOW, SW_SHOWNOACTIVATE, WM_APP, WM_CLOSE, WM_DESTROY, WM_ERASEBKGND,
    WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCCREATE, WM_PAINT,
    WM_SETCURSOR, WM_TIMER, WNDCLASSW, WS_EX_APPWINDOW, WS_EX_LAYERED, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_POPUP,
};

const GITHUB_REPO_URL: &str = "https://github.com/xxc2011/DesktopAssistant";
const GITHUB_RELEASES_URL: &str = "https://github.com/xxc2011/DesktopAssistant/releases";
const WEBSITE_HOME_URL: &str = "https://xxc666.com";

const TIMER_DL_POLL: usize = 81;
const TIMER_PREVIEW_DL: usize = 82;
const WM_DL_FINISHED: u32 = WM_APP + 240;

static UPDATE_UI_ACTIVE: AtomicBool = AtomicBool::new(false);

fn subtle_btn_fill(pal: &Palette, hover: bool) -> Rgba {
    if hover {
        pal.row_hover
    } else if pal.is_dark {
        pal.panel_sub
    } else {
        pal.panel_bg
    }
}

/// Opens the Settings-theme-matched two-stage update UI on a dedicated UI thread:
/// - `skip_toast = false` (automatic check): starts with the bottom-right Toast card
///   ("发现新版本 vX -> vY"); clicking "立即更新" opens the Detail + Source/Defender-notice
///   + live progress modal.
/// - `skip_toast = true` (manual tray "检查更新…"): opens the Detail modal directly.
pub fn open_update_prompt(
    info: UpdateInfo,
    skip_toast: bool,
    on_restart: Arc<dyn Fn() + Send + Sync>,
) {
    if UPDATE_UI_ACTIVE.swap(true, Ordering::SeqCst) {
        return;
    }
    std::thread::Builder::new()
        .name("UpdatePromptUI".to_string())
        .spawn(move || {
            let proceed = if skip_toast {
                true
            } else {
                show_toast_notification(&info)
            };
            if proceed {
                show_detail_and_download_dialog(info, false, on_restart);
            }
            UPDATE_UI_ACTIVE.store(false, Ordering::SeqCst);
        })
        .ok();
}

/// Launches an interactive local preview of the full two-stage update experience
/// (Stage 1 Toast -> Stage 2 Detail/Virus Notice/GitHub Source Link -> Stage 3 Progress Bar)
/// using sample v2.4.25 -> v2.4.26 release data without altering any installed executable.
pub fn open_update_preview(blocking: bool) {
    if UPDATE_UI_ACTIVE.swap(true, Ordering::SeqCst) {
        return;
    }
    let sample = UpdateInfo {
        version: app_info::VERSION.to_string(),
        url: WEBSITE_HOME_URL.to_string(),
        download_url: "https://dl.xxc666.com/DesktopAssistant.exe".to_string(),
        notes_zh: "贴图悬浮窗：截图「识字」前一键贴图最顶层显示，支持滚轮缩放、鼠标穿透胶囊、OCR 文本划选、文档/表格/公式/二维码识别、旋转翻转/灰度反色/亮度调节、标注与多图拼接、缩略图漫游。\n原生录屏与剪辑导出：Ctrl+Alt+G 或截图栏按 G 即可录屏，免外部 ffmpeg，支持硬件加速 H.264/AAC MP4 与高帧率 GIF、WASAPI 系统声音+麦克风采集，以及与设置同款风格的裁剪倍速混音与异步进度条导出。\n设置 → 截图面板升级：新增贴图与录屏热键、默认目录、默认格式/帧率与系统声/麦克风开关配置。\n全新两段式自动更新体验：支持启动与周期到期自动检测，右下角优雅卡片通知并展示详细更新说明、杀软误报提示、GitHub 源码直达链接与实时下载进度条。".to_string(),
        notes_en: "PixPin-Style Floating Pin Windows: pin screenshots always-on-top before OCR with wheel zoom, click-through overlay pill, OCR text selection, Document/Table/Formula/QR recognition, rotate/flip/grayscale/invert/brightness filters, annotations, collage stitching, and thumbnail mode.\nNative Screen Recorder & Export Studio: press Ctrl+Alt+G or 'G' in screenshot toolbar for zero-dependency hardware-accelerated MP4 (H.264/AAC) & GIF capture, WASAPI system/mic audio, and a Settings-matched trim/speed/audio mixer with async export progress.\nSettings -> Screenshot Upgrade: added Pin & Recording hotkeys, output folder, format/FPS, and audio options.\nNew Two-Stage Online Updater UX: automatic startup & scheduled checks with bottom-right toast, detailed changelog modal with clickable GitHub source link, antivirus notice, and live download progress bar.".to_string(),
        recent_releases: Vec::new(),
    };
    let noop: Arc<dyn Fn() + Send + Sync> = Arc::new(|| {});
    let run = move || {
        if show_toast_notification(&sample) {
            show_detail_and_download_dialog(sample, true, noop);
        }
        UPDATE_UI_ACTIVE.store(false, Ordering::SeqCst);
    };
    if blocking {
        run();
    } else {
        std::thread::Builder::new()
            .name("UpdatePreviewUI".to_string())
            .spawn(run)
            .ok();
    }
}

// =========================================================================
// Stage 1: Bottom-Right Floating Update Toast (Matched to Screenshot 1 + Settings Theme)
// =========================================================================

struct ToastState {
    hwnd: HWND,
    surf: Option<LayeredSurface>,
    pal: Palette,
    scale: f32,
    wx: i32,
    wy: i32,
    info: UpdateInfo,
    hover_cmd: Option<String>,
    btns: Vec<(String, RectF)>,
    accepted: bool,
    done: bool,
}

fn clean_ver(v: &str) -> String {
    let trimmed = v.trim().trim_start_matches(['v', 'V']);
    format!("v{}", trimmed)
}

fn show_toast_notification(info: &UpdateInfo) -> bool {
    unsafe {
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let cls = to_wide("DesktopAssistantUpdateToastWnd");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(toast_wnd_proc),
            hInstance: hinst.into(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: PCWSTR(cls.as_ptr()),
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);

        let sc = (do_core::native::dpi_scale() as f32) * crate::d2d::global_font_scale();
        let lw = 382.0f32;
        let lh = 114.0f32;
        let pw = (lw * sc).round() as i32;
        let ph = (lh * sc).round() as i32;
        let wa = work_area();
        let margin = (16.0 * sc).round() as i32;
        let wx = (wa.right - pw - margin).max(wa.left + 8);
        let wy = (wa.bottom - ph - margin).max(wa.top + 8);

        let pal = crate::d2d::global_palette();
        let state = Box::new(ToastState {
            hwnd: HWND::default(),
            surf: None,
            pal,
            scale: sc,
            wx,
            wy,
            info: info.clone(),
            hover_cmd: None,
            btns: Vec::new(),
            accepted: false,
            done: false,
        });
        let raw = Box::into_raw(state);
        let Ok(hwnd) = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
            PCWSTR(cls.as_ptr()),
            PCWSTR::null(),
            WS_POPUP,
            wx,
            wy,
            pw,
            ph,
            HWND::default(),
            HMENU::default(),
            hinst,
            Some(raw as *const _),
        ) else {
            let _ = Box::from_raw(raw);
            return false;
        };
        let st = &mut *raw;
        st.hwnd = hwnd;
        st.surf = LayeredSurface::new(pw, ph).ok();
        paint_toast(st);
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);

        let mut msg = MSG::default();
        while !st.done && GetMessageW(&mut msg, HWND::default(), 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        let accepted = st.accepted;
        let _ = DestroyWindow(hwnd);
        let _ = Box::from_raw(raw);
        accepted
    }
}

fn paint_toast(st: &mut ToastState) {
    let Some(surf) = st.surf.take() else { return };
    let Ok(rt) = surf.begin_draw() else {
        st.surf = Some(surf);
        return;
    };
    let p = Painter::new(&rt);
    let pal = st.pal;
    let sc = st.scale;
    let pw = surf.width() as f32;
    let ph = surf.height() as f32;
    st.btns.clear();

    let m = 4.0 * sc;
    let cw = pw - m * 2.0;
    let ch = ph - m * 2.0;
    let r = 10.0 * sc;

    // Elevation shadow + Settings-matched card background & border
    p.fill_rounded_rect(m - 1.5 * sc, m - 1.0 * sc, cw + 3.0 * sc, ch + 3.0 * sc, r + 1.0 * sc, Rgba::argb(if pal.is_dark { 72 } else { 36 }, 0, 0, 0));
    p.fill_rounded_rect(m, m, cw, ch, r, pal.panel_bg);
    p.stroke_rounded_rect(m, m, cw, ch, r, pal.panel_border, 1.2 * sc, false);

    // Left vertical accent stripe clipped cleanly to rounded card
    p.push_clip(m, m, cw, ch);
    p.fill_rect(m, m, 3.8 * sc, ch, pal.accent);
    p.pop_clip();

    // Circular download badge icon
    let cx = m + 28.0 * sc;
    let cy = m + 29.0 * sc;
    p.fill_ellipse(cx, cy, 14.0 * sc, 14.0 * sc, pal.accent.with_alpha(38));
    let ic = pal.accent_text;
    let lw = 1.6 * sc;
    p.draw_line(cx, cy - 5.5 * sc, cx, cy + 2.5 * sc, ic, lw);
    p.draw_line(cx - 3.5 * sc, cy - 0.5 * sc, cx, cy + 3.0 * sc, ic, lw);
    p.draw_line(cx + 3.5 * sc, cy - 0.5 * sc, cx, cy + 3.0 * sc, ic, lw);
    p.draw_line(cx - 5.0 * sc, cy + 5.5 * sc, cx + 5.0 * sc, cy + 5.5 * sc, ic, lw);

    // Header & version diff
    let tx = m + 52.0 * sc;
    p.draw_text(
        tr("发现新版本", "Update Available"),
        tx,
        m + 12.0 * sc,
        cw - 92.0 * sc,
        22.0 * sc,
        14.0 * sc,
        FontWeight::Bold,
        pal.text,
        TextAlign::Left,
        true,
        false,
    );
    let ver_line = format!(
        "{}  →  {}",
        clean_ver(app_info::VERSION),
        clean_ver(&st.info.version)
    );
    p.draw_text(
        &ver_line,
        tx,
        m + 34.0 * sc,
        cw - 76.0 * sc,
        20.0 * sc,
        12.2 * sc,
        FontWeight::Normal,
        pal.text_sub,
        TextAlign::Left,
        true,
        false,
    );

    // Close button '×'
    let close_rc = RectF::new(m + cw - 34.0 * sc, m + 10.0 * sc, 24.0 * sc, 24.0 * sc);
    if st.hover_cmd.as_deref() == Some("close") {
        p.fill_rounded_rect(close_rc.x, close_rc.y, close_rc.w, close_rc.h, 5.0 * sc, pal.row_hover);
    }
    p.draw_text(
        "×",
        close_rc.x,
        close_rc.y,
        close_rc.w,
        close_rc.h,
        15.0 * sc,
        FontWeight::SemiBold,
        pal.text_sub,
        TextAlign::Center,
        true,
        false,
    );
    st.btns.push(("close".into(), close_rc));

    // Bottom-right action buttons: [稍后]  [立即更新]
    let btn_y = m + ch - 38.0 * sc;
    let btn_h = 27.0 * sc;
    let update_w = 82.0 * sc;
    let later_w = 56.0 * sc;
    let r_upd = RectF::new(m + cw - update_w - 14.0 * sc, btn_y, update_w, btn_h);
    let r_later = RectF::new(r_upd.x - later_w - 8.0 * sc, btn_y, later_w, btn_h);

    let later_fill = subtle_btn_fill(&pal, st.hover_cmd.as_deref() == Some("later_btn"));
    p.fill_rounded_rect(r_later.x, r_later.y, r_later.w, r_later.h, 6.0 * sc, later_fill);
    p.stroke_rounded_rect(r_later.x, r_later.y, r_later.w, r_later.h, 6.0 * sc, pal.panel_border, 1.0 * sc, false);
    p.draw_text(
        tr("稍后", "Later"),
        r_later.x,
        r_later.y,
        r_later.w,
        r_later.h,
        12.0 * sc,
        FontWeight::Normal,
        pal.text,
        TextAlign::Center,
        true,
        false,
    );
    st.btns.push(("later_btn".into(), r_later));

    let upd_col = if st.hover_cmd.as_deref() == Some("update") {
        pal.accent.with_alpha(230)
    } else {
        pal.accent
    };
    p.fill_rounded_rect(r_upd.x, r_upd.y, r_upd.w, r_upd.h, 6.0 * sc, upd_col);
    p.draw_text(
        tr("立即更新", "Update"),
        r_upd.x,
        r_upd.y,
        r_upd.w,
        r_upd.h,
        12.0 * sc,
        FontWeight::SemiBold,
        Rgba::rgb(255, 255, 255),
        TextAlign::Center,
        true,
        false,
    );
    st.btns.push(("update".into(), r_upd));

    let _ = surf.end_and_present(st.hwnd, st.wx, st.wy);
    st.surf = Some(surf);
}

unsafe extern "system" fn toast_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_NCCREATE {
        let cs = &*(lparam.0 as *const CREATESTRUCTW);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize);
        return LRESULT(1);
    }
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut ToastState;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let st = &mut *ptr;
    match msg {
        WM_SETCURSOR => {
            let cur = if st.hover_cmd.is_some() { IDC_HAND } else { IDC_ARROW };
            let _ = SetCursor(LoadCursorW(None, cur).unwrap_or_default());
            return LRESULT(1);
        }
        WM_ERASEBKGND => return LRESULT(1),
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let _ = BeginPaint(hwnd, &mut ps);
            let _ = EndPaint(hwnd, &ps);
            return LRESULT(0);
        }
        WM_MOUSEMOVE => {
            let x = ((lparam.0 & 0xFFFF) as i16) as f32;
            let y = (((lparam.0 >> 16) & 0xFFFF) as i16) as f32;
            let next = st
                .btns
                .iter()
                .find(|(_, r)| r.contains(x, y))
                .map(|(c, _)| c.clone());
            if next != st.hover_cmd {
                st.hover_cmd = next;
                paint_toast(st);
            }
            return LRESULT(0);
        }
        WM_LBUTTONDOWN => {
            let x = ((lparam.0 & 0xFFFF) as i16) as f32;
            let y = (((lparam.0 >> 16) & 0xFFFF) as i16) as f32;
            for (cmd, rc) in st.btns.clone() {
                if rc.contains(x, y) {
                    if cmd == "update" {
                        st.accepted = true;
                    }
                    st.done = true;
                    return LRESULT(0);
                }
            }
            return LRESULT(0);
        }
        WM_KEYDOWN => {
            let vk = wparam.0 as u32;
            if vk == 0x1B {
                st.done = true;
                return LRESULT(0);
            }
            if vk == 0x0D {
                st.accepted = true;
                st.done = true;
                return LRESULT(0);
            }
        }
        WM_CLOSE | WM_DESTROY => {
            st.done = true;
            return LRESULT(0);
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

// =========================================================================
// Stage 2 & 3: Detail Modal + Virus Notice + Clickable Source Links + Download Progress
//              (100% Matched to Settings Window Theme & Typography)
// =========================================================================

#[derive(Debug, Clone, PartialEq, Eq)]
enum DownloadPhase {
    Idle,
    Downloading,
    Applying,
    PreviewDone,
    Failed(String),
}

struct DetailState {
    hwnd: HWND,
    surf: Option<HwndSurface>,
    pal: Palette,
    info: UpdateInfo,
    is_preview: bool,
    on_restart: Arc<dyn Fn() + Send + Sync>,
    notes_bullets: Vec<String>,
    scroll_y: f32,
    content_total_h: f32,
    box_rect: RectF,
    hover_cmd: Option<String>,
    hover_link: Option<String>,
    btns: Vec<(String, RectF)>,
    link_hits: Vec<(RectF, String)>,
    phase: DownloadPhase,
    dl_bytes: Arc<AtomicU64>,
    dl_total: Arc<AtomicU64>,
    dragging_win: Option<(i32, i32, i32, i32)>,
    done: bool,
}

fn split_release_notes(raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return out;
    }
    let lines: Vec<&str> = if trimmed.contains('\n') {
        trimmed.lines().collect()
    } else {
        trimmed.split('；').collect()
    };
    for line in lines {
        let s = line
            .trim()
            .trim_start_matches(['•', '-', '*', '·'])
            .trim();
        if s.is_empty() {
            continue;
        }
        let cleaned = if let Some(rest) = s
            .strip_prefix("1.")
            .or_else(|| s.strip_prefix("2."))
            .or_else(|| s.strip_prefix("3."))
            .or_else(|| s.strip_prefix("4."))
            .or_else(|| s.strip_prefix("5."))
        {
            rest.trim()
        } else {
            s
        };
        if !cleaned.is_empty() {
            out.push(cleaned.trim_end_matches([';', '；']).to_string());
        }
    }
    out
}

fn show_detail_and_download_dialog(
    info: UpdateInfo,
    is_preview: bool,
    on_restart: Arc<dyn Fn() + Send + Sync>,
) {
    unsafe {
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let cls = to_wide("DesktopAssistantUpdateDetailWnd");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(detail_wnd_proc),
            hInstance: hinst.into(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: PCWSTR(cls.as_ptr()),
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);

        let wa = work_area();
        let wa_w = (wa.right - wa.left).max(480);
        let wa_h = (wa.bottom - wa.top).max(420);
        let eff = (do_core::native::dpi_scale() as f32) * crate::d2d::global_font_scale();
        let w = ((572.0 * eff).round() as i32).min((wa_w - 24).max(460));
        let h = ((528.0 * eff).round() as i32).min((wa_h - 24).max(400));
        let wx = wa.left + (wa_w - w) / 2;
        let wy = wa.top + (wa_h - h) / 2;

        let raw_notes = if is_en() {
            if !info.notes_en.trim().is_empty() {
                &info.notes_en
            } else {
                &info.notes_zh
            }
        } else if !info.notes_zh.trim().is_empty() {
            &info.notes_zh
        } else {
            &info.notes_en
        };
        let notes_bullets = split_release_notes(raw_notes);
        let pal = crate::d2d::global_palette();

        let state = Box::new(DetailState {
            hwnd: HWND::default(),
            surf: None,
            pal,
            info,
            is_preview,
            on_restart,
            notes_bullets,
            scroll_y: 0.0,
            content_total_h: 0.0,
            box_rect: RectF::new(0.0, 0.0, 0.0, 0.0),
            hover_cmd: None,
            hover_link: None,
            btns: Vec::new(),
            link_hits: Vec::new(),
            phase: DownloadPhase::Idle,
            dl_bytes: Arc::new(AtomicU64::new(0)),
            dl_total: Arc::new(AtomicU64::new(0)),
            dragging_win: None,
            done: false,
        });
        let raw = Box::into_raw(state);
        let Ok(hwnd) = CreateWindowExW(
            WS_EX_APPWINDOW | WS_EX_TOPMOST,
            PCWSTR(cls.as_ptr()),
            PCWSTR(to_wide(tr("桌面助手 - 检查更新", "Desktop Assistant - Update")).as_ptr()),
            WS_POPUP,
            wx,
            wy,
            w,
            h,
            HWND::default(),
            HMENU::default(),
            hinst,
            Some(raw as *const _),
        ) else {
            let _ = Box::from_raw(raw);
            return;
        };
        crate::menu::apply_window_app_icon(hwnd);
        let st = &mut *raw;
        st.hwnd = hwnd;
        st.surf = HwndSurface::new(hwnd, w as u32, h as u32).ok();
        let _ = ShowWindow(hwnd, SW_SHOW);
        try_force_foreground(hwnd);
        let _ = SetFocus(hwnd);
        let _ = InvalidateRect(hwnd, None, false);

        let mut msg = MSG::default();
        while !st.done && GetMessageW(&mut msg, HWND::default(), 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        let _ = KillTimer(hwnd, TIMER_DL_POLL);
        let _ = KillTimer(hwnd, TIMER_PREVIEW_DL);
        let _ = DestroyWindow(hwnd);
        let _ = Box::from_raw(raw);
    }
}

fn start_download_worker(st: &mut DetailState) {
    if matches!(st.phase, DownloadPhase::Downloading | DownloadPhase::Applying) {
        return;
    }
    if st.is_preview {
        st.phase = DownloadPhase::Downloading;
        st.dl_bytes.store(0, Ordering::Relaxed);
        st.dl_total.store(11_106_304, Ordering::Relaxed);
        unsafe {
            let _ = SetTimer(st.hwnd, TIMER_PREVIEW_DL, 50, None);
            let _ = InvalidateRect(st.hwnd, None, false);
        }
        return;
    }
    let Some(exe_url) = st.info.direct_exe_url().map(|s| s.to_string()) else {
        let _ = shell_open(&st.info.url, "open", "");
        st.done = true;
        return;
    };
    st.phase = DownloadPhase::Downloading;
    st.dl_bytes.store(0, Ordering::Relaxed);
    st.dl_total.store(0, Ordering::Relaxed);

    unsafe {
        let _ = SetTimer(st.hwnd, TIMER_DL_POLL, 60, None);
        let _ = InvalidateRect(st.hwnd, None, false);
    }

    let bytes_c = st.dl_bytes.clone();
    let total_c = st.dl_total.clone();
    let hwnd_raw = st.hwnd.0 as isize;
    std::thread::Builder::new()
        .name("UpdateDownloader".into())
        .spawn(move || {
            let res: Result<Vec<u8>, String> = updater::download_exe_with_progress(&exe_url, |done, total| {
                bytes_c.store(done, Ordering::Relaxed);
                total_c.store(total, Ordering::Relaxed);
            })
            .map_err(|e| e.to_string());
            let ptr = Box::into_raw(Box::new(res)) as isize;
            unsafe {
                let _ = PostMessageW(HWND(hwnd_raw as *mut _), WM_DL_FINISHED, WPARAM(0), LPARAM(ptr));
            }
        })
        .ok();
}

fn paint_detail(st: &mut DetailState) {
    let mut crc = RECT::default();
    unsafe { let _ = GetClientRect(st.hwnd, &mut crc); }
    let sc = crate::d2d::effective_scale(st.hwnd);
    let w = (crc.right as f32) / sc;
    let h = (crc.bottom as f32) / sc;
    let Some(surf) = st.surf.take() else { return };
    let Ok(rt) = surf.begin_draw(st.pal.panel_bg) else {
        st.surf = Some(surf);
        return;
    };
    let p = Painter::new(&rt);
    let pal = st.pal;
    st.btns.clear();
    st.link_hits.clear();

    // Outer frame matched 1:1 with Settings window
    p.stroke_rounded_rect(0.5, 0.5, w - 1.0, h - 1.0, 8.0, pal.panel_border, 1.5, false);

    // Header Titlebar (42px)
    let title_str = if st.is_preview {
        tr("发现新版本（交互预览）", "Update Available (Preview)")
    } else {
        tr("发现新版本", "Update Available")
    };
    p.draw_text(
        title_str,
        44.0,
        0.0,
        w - 88.0,
        42.0,
        14.0,
        FontWeight::Bold,
        pal.text,
        TextAlign::Center,
        true,
        false,
    );
    let close_rc = RectF::new(w - 38.0, 7.0, 28.0, 28.0);
    if st.hover_cmd.as_deref() == Some("close") {
        p.fill_rounded_rect(close_rc.x, close_rc.y, close_rc.w, close_rc.h, 6.0, pal.row_hover);
    }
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
    st.btns.push(("close".into(), close_rc));
    p.draw_line(16.0, 42.0, w - 16.0, 42.0, pal.divider, 1.0);

    let pad_x = 20.0f32;
    let cw = w - pad_x * 2.0;

    // Version heading + subtitle
    let ver_hdr = format!(
        "{} {} → {}",
        tr("版本号", "Version"),
        clean_ver(app_info::VERSION),
        clean_ver(&st.info.version)
    );
    p.draw_text(
        &ver_hdr,
        pad_x,
        50.0,
        cw,
        24.0,
        15.0,
        FontWeight::Bold,
        pal.text,
        TextAlign::Left,
        true,
        false,
    );
    p.draw_text(
        tr(
            "本程序为纯 Rust 绿色便携版，点击「立即更新」将自动下载并热替换重启。",
            "Portable pure-Rust single binary — click Update Now to download and restart automatically.",
        ),
        pad_x,
        76.0,
        cw,
        20.0,
        11.8,
        FontWeight::Normal,
        pal.text_sub,
        TextAlign::Left,
        true,
        false,
    );

    let footer_h = match st.phase {
        DownloadPhase::Downloading | DownloadPhase::Applying => 68.0f32,
        DownloadPhase::PreviewDone | DownloadPhase::Failed(_) => 76.0f32,
        DownloadPhase::Idle => 62.0f32,
    };
    let footer_y = h - footer_h;

    // Inner scrollable card (Settings-matched panel_sub + panel_border)
    let box_y = 104.0f32;
    let box_h = (footer_y - box_y - 12.0).max(160.0);
    let box_rc = RectF::new(pad_x, box_y, cw, box_h);
    st.box_rect = box_rc;
    p.fill_rounded_rect(box_rc.x, box_rc.y, box_rc.w, box_rc.h, 8.0, pal.panel_sub);
    p.stroke_rounded_rect(box_rc.x, box_rc.y, box_rc.w, box_rc.h, 8.0, pal.panel_border, 1.0, false);

    let in_pad = 16.0f32;
    let text_w = cw - in_pad * 2.0 - 10.0;
    let start_y = box_y + 14.0 - st.scroll_y;
    let mut cy = start_y;

    p.push_clip(box_rc.x + 2.0, box_rc.y + 4.0, box_rc.w - 4.0, box_rc.h - 8.0);

    let bullet_x = box_rc.x + in_pad;
    let text_x = bullet_x + 14.0;
    let bullet_text_w = (text_w - 14.0).max(120.0);
    if !st.info.recent_releases.is_empty() {
        for (ri, rel) in st.info.recent_releases.iter().enumerate() {
            if ri > 0 {
                p.draw_line(bullet_x, cy, bullet_x + text_w, cy, pal.divider, 1.0);
                cy += 10.0;
            }
            let ver_hdr = if rel.date.is_empty() {
                rel.version.clone()
            } else {
                format!("{}  ·  {}", rel.version, rel.date)
            };
            p.draw_text(
                &ver_hdr,
                bullet_x,
                cy,
                text_w,
                20.0,
                12.5,
                FontWeight::Bold,
                pal.accent_text,
                TextAlign::Left,
                true,
                false,
            );
            cy += 22.0;
            let rel_title = if is_en() {
                if !rel.title_en.is_empty() { &rel.title_en } else { &rel.title_zh }
            } else if !rel.title_zh.is_empty() {
                &rel.title_zh
            } else {
                &rel.title_en
            };
            if !rel_title.trim().is_empty() {
                let (_, th) = measure_text(rel_title, 11.8, FontWeight::SemiBold, text_w);
                p.draw_text(
                    rel_title,
                    bullet_x,
                    cy,
                    text_w,
                    th + 2.0,
                    11.8,
                    FontWeight::SemiBold,
                    pal.text,
                    TextAlign::Left,
                    false,
                    true,
                );
                cy += th + 6.0;
            }
            let items = if is_en() {
                if !rel.items_en.is_empty() { &rel.items_en } else { &rel.items_zh }
            } else if !rel.items_zh.is_empty() {
                &rel.items_zh
            } else {
                &rel.items_en
            };
            for item in items {
                let (_, th) = measure_text(item, 12.0, FontWeight::Normal, bullet_text_w);
                p.fill_ellipse(bullet_x + 3.5, cy + 8.5, 2.5, 2.5, pal.text_body);
                p.draw_text(
                    item,
                    text_x,
                    cy,
                    bullet_text_w,
                    th + 2.0,
                    12.0,
                    FontWeight::Normal,
                    pal.text_body,
                    TextAlign::Left,
                    false,
                    true,
                );
                cy += th + 6.0;
            }
            cy += 6.0;
        }
    } else {
        for item in &st.notes_bullets {
            let (_, th) = measure_text(item, 12.0, FontWeight::Normal, bullet_text_w);
            p.fill_ellipse(bullet_x + 3.5, cy + 8.5, 2.5, 2.5, pal.text_body);
            p.draw_text(
                item,
                text_x,
                cy,
                bullet_text_w,
                th + 2.0,
                12.0,
                FontWeight::Normal,
                pal.text_body,
                TextAlign::Left,
                false,
                true,
            );
            cy += th + 8.0;
        }

        if !st.notes_bullets.is_empty() {
            cy += 4.0;
        }
    }

    // "说明" section
    p.draw_text(
        tr("说明", "Notice"),
        bullet_x,
        cy,
        text_w,
        22.0,
        13.0,
        FontWeight::Bold,
        pal.text,
        TextAlign::Left,
        true,
        false,
    );
    cy += 26.0;

    let notices = [
        tr(
            "本软件未购买商业代码签名证书，未签名的可执行文件可能被部分杀毒引擎（如 Windows Defender 等）触发启发式误报。如遇拦截，可在杀毒软件中添加排除/信任规则放行；本软件纯本地运行，绝无任何恶意行为。",
            "This open-source app does not carry a commercial code-signing certificate, so unsigned executables may trigger heuristic false positives in some antivirus engines (e.g., Windows Defender). Add an exclusion if blocked.",
        ),
        tr(
            "请务必从官方开源渠道下载（GitHub 开源仓库与官方网站）；如仍有顾虑，可直接点击下方链接前往 GitHub 查阅完整源代码或自行本地编译运行：",
            "Please download only from our official GitHub repository or website. You can inspect the complete source code or build from source at the links below:",
        ),
    ];
    for n_txt in notices {
        let (_, th) = measure_text(n_txt, 12.0, FontWeight::Normal, bullet_text_w);
        p.fill_ellipse(bullet_x + 3.5, cy + 8.5, 2.5, 2.5, pal.text_body);
        p.draw_text(
            n_txt,
            text_x,
            cy,
            bullet_text_w,
            th + 2.0,
            12.0,
            FontWeight::Normal,
            pal.text_body,
            TextAlign::Left,
            false,
            true,
        );
        cy += th + 8.0;
    }

    // Clickable GitHub & Website links
    let links = [
        (
            format!("GitHub {}：{}", tr("源代码仓库", "Source Code"), GITHUB_REPO_URL),
            GITHUB_REPO_URL.to_string(),
        ),
        (
            format!("{}：{}", tr("官方网站与更新日志", "Official Website & Changelog"), WEBSITE_HOME_URL),
            WEBSITE_HOME_URL.to_string(),
        ),
    ];
    for (lbl, url) in links {
        let (lw, lh) = measure_text(&lbl, 12.0, FontWeight::SemiBold, bullet_text_w);
        let lrc = RectF::new(text_x, cy, lw.min(bullet_text_w), lh + 2.0);
        let hovered = st.hover_link.as_deref() == Some(url.as_str());
        let lcol = if hovered {
            pal.accent
        } else {
            pal.accent_text
        };
        p.draw_text(
            &lbl,
            lrc.x,
            lrc.y,
            lrc.w,
            lrc.h,
            12.0,
            FontWeight::SemiBold,
            lcol,
            TextAlign::Left,
            false,
            true,
        );
        p.draw_line(
            lrc.x,
            lrc.y + lrc.h - 1.0,
            lrc.x + lw.min(bullet_text_w),
            lrc.y + lrc.h - 1.0,
            lcol,
            1.0,
        );
        if lrc.y + lrc.h > box_rc.y && lrc.y < box_rc.y + box_rc.h {
            let clipped = RectF::new(
                lrc.x,
                lrc.y.max(box_rc.y),
                lrc.w,
                (lrc.y + lrc.h).min(box_rc.y + box_rc.h) - lrc.y.max(box_rc.y),
            );
            if clipped.h > 2.0 {
                st.link_hits.push((clipped, url));
            }
        }
        cy += lh + 7.0;
    }

    p.pop_clip();

    st.content_total_h = (cy - start_y) + 12.0;
    let max_scroll = (st.content_total_h - box_rc.h).max(0.0);
    if st.scroll_y > max_scroll {
        st.scroll_y = max_scroll;
    }

    if max_scroll > 1.0 {
        let sb_track_h = box_rc.h - 16.0;
        let thumb_h = ((box_rc.h / st.content_total_h) * sb_track_h).clamp(28.0, sb_track_h);
        let ratio = st.scroll_y / max_scroll;
        let thumb_y = box_rc.y + 8.0 + (sb_track_h - thumb_h) * ratio;
        p.fill_rounded_rect(
            box_rc.x + box_rc.w - 9.0,
            thumb_y,
            5.0,
            thumb_h,
            2.5,
            pal.text_sub.with_alpha(150),
        );
    }

    p.draw_line(16.0, footer_y, w - 16.0, footer_y, pal.divider, 1.0);

    // ── Bottom Footer Area ──
    match &st.phase {
        DownloadPhase::Idle => {
            let by = footer_y + 15.0;
            let bh = 32.0;
            let mut rx = w - pad_x;
            for (cmd, lbl, bw, primary) in [
                ("update", tr("立即更新", "Update Now"), 94.0f32, true),
                ("later", tr("稍后", "Later"), 68.0, false),
                ("details", tr("查看详情", "Details"), 86.0, false),
            ] {
                rx -= bw;
                let rc = RectF::new(rx, by, bw, bh);
                let hov = st.hover_cmd.as_deref() == Some(cmd);
                let fill = if primary {
                    if hov { pal.accent.with_alpha(230) } else { pal.accent }
                } else {
                    subtle_btn_fill(&pal, hov)
                };
                p.fill_rounded_rect(rc.x, rc.y, rc.w, rc.h, 6.0, fill);
                if !primary {
                    p.stroke_rounded_rect(rc.x, rc.y, rc.w, rc.h, 6.0, pal.panel_border, 1.0, false);
                }
                p.draw_text(
                    lbl,
                    rc.x,
                    rc.y,
                    rc.w,
                    rc.h,
                    12.5,
                    if primary { FontWeight::SemiBold } else { FontWeight::Normal },
                    if primary { Rgba::rgb(255, 255, 255) } else { pal.text },
                    TextAlign::Center,
                    true,
                    false,
                );
                st.btns.push((cmd.into(), rc));
                rx -= 10.0;
            }
        }
        DownloadPhase::Downloading | DownloadPhase::Applying => {
            let done = st.dl_bytes.load(Ordering::Relaxed);
            let total = st.dl_total.load(Ordering::Relaxed);
            let is_applying = matches!(st.phase, DownloadPhase::Applying);
            let pct = if is_applying {
                100.0f32
            } else if total > 0 {
                ((done as f64 / total as f64) * 100.0).clamp(0.0, 100.0) as f32
            } else {
                (((done / 100_000) % 70) + 15) as f32
            };

            let bar_y = footer_y + 13.0;
            let bar_w = (cw - 52.0).max(160.0);
            p.fill_rounded_rect(pad_x, bar_y, bar_w, 8.0, 4.0, pal.divider);
            if pct > 0.5 {
                p.fill_rounded_rect(
                    pad_x,
                    bar_y,
                    (bar_w * (pct / 100.0)).max(8.0),
                    8.0,
                    4.0,
                    pal.accent,
                );
            }
            let pct_lbl = if is_applying || total > 0 {
                format!("{:.0}%", pct)
            } else {
                "…".to_string()
            };
            p.draw_text(
                &pct_lbl,
                pad_x + bar_w + 8.0,
                bar_y - 5.0,
                44.0,
                18.0,
                12.0,
                FontWeight::SemiBold,
                pal.text,
                TextAlign::Right,
                true,
                false,
            );

            let done_mb = (done as f64) / (1024.0 * 1024.0);
            let msg = if is_applying {
                tr(
                    "下载完成，正在替换并重启最新版桌面助手…",
                    "Download complete — applying update and restarting…",
                )
                .to_string()
            } else if total > 0 {
                let total_mb = (total as f64) / (1024.0 * 1024.0);
                format!(
                    "{} ({:.1} MB / {:.1} MB)",
                    tr("正在下载更新...", "Downloading update..."),
                    done_mb,
                    total_mb
                )
            } else {
                format!(
                    "{} ({:.1} MB)",
                    tr("正在下载更新...", "Downloading update..."),
                    done_mb
                )
            };
            p.draw_text(
                &msg,
                pad_x,
                bar_y + 18.0,
                cw,
                22.0,
                12.0,
                FontWeight::Normal,
                pal.text_sub,
                TextAlign::Left,
                true,
                false,
            );
        }
        DownloadPhase::PreviewDone => {
            p.draw_text(
                tr(
                    "100% 预览验证完成（真实更新时将在此自动替换并重启）",
                    "100% Preview Complete (Real updates restart automatically here)",
                ),
                pad_x,
                footer_y + 10.0,
                cw - 92.0,
                24.0,
                12.0,
                FontWeight::SemiBold,
                pal.success,
                TextAlign::Left,
                true,
                false,
            );
            p.fill_rounded_rect(pad_x, footer_y + 42.0, (cw - 102.0).max(120.0), 8.0, 4.0, pal.accent);
            let close_btn = RectF::new(w - pad_x - 82.0, footer_y + 22.0, 82.0, 32.0);
            p.fill_rounded_rect(close_btn.x, close_btn.y, close_btn.w, close_btn.h, 6.0, pal.accent);
            p.draw_text(
                tr("完成关闭", "Done"),
                close_btn.x,
                close_btn.y,
                close_btn.w,
                close_btn.h,
                12.2,
                FontWeight::SemiBold,
                Rgba::rgb(255, 255, 255),
                TextAlign::Center,
                true,
                false,
            );
            st.btns.push(("close".into(), close_btn));
        }
        DownloadPhase::Failed(err) => {
            p.draw_text(
                &format!("{} {}", tr("下载失败：", "Download failed:"), err),
                pad_x,
                footer_y + 6.0,
                cw,
                22.0,
                11.8,
                FontWeight::Normal,
                pal.danger,
                TextAlign::Left,
                true,
                false,
            );
            let by = footer_y + 34.0;
            let mut rx = w - pad_x;
            for (cmd, lbl, bw, primary) in [
                ("update", tr("重试下载", "Retry"), 88.0f32, true),
                ("manual_dl", tr("官网手动下载", "Open Website"), 108.0, false),
                ("later", tr("关闭", "Close"), 68.0, false),
            ] {
                rx -= bw;
                let rc = RectF::new(rx, by, bw, 30.0);
                let hov = st.hover_cmd.as_deref() == Some(cmd);
                let fill = if primary {
                    pal.accent
                } else {
                    subtle_btn_fill(&pal, hov)
                };
                p.fill_rounded_rect(rc.x, rc.y, rc.w, rc.h, 6.0, fill);
                if !primary {
                    p.stroke_rounded_rect(rc.x, rc.y, rc.w, rc.h, 6.0, pal.panel_border, 1.0, false);
                }
                p.draw_text(
                    lbl,
                    rc.x,
                    rc.y,
                    rc.w,
                    rc.h,
                    12.0,
                    FontWeight::SemiBold,
                    if primary { Rgba::rgb(255, 255, 255) } else { pal.text },
                    TextAlign::Center,
                    true,
                    false,
                );
                st.btns.push((cmd.into(), rc));
                rx -= 8.0;
            }
        }
    }

    let _ = surf.end_draw();
    st.surf = Some(surf);
}

unsafe extern "system" fn detail_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_NCCREATE {
        let cs = &*(lparam.0 as *const CREATESTRUCTW);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize);
        return LRESULT(1);
    }
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut DetailState;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let st = &mut *ptr;
    match msg {
        WM_SETCURSOR => {
            let cur = if st.hover_link.is_some() || st.hover_cmd.is_some() {
                IDC_HAND
            } else {
                IDC_ARROW
            };
            let _ = SetCursor(LoadCursorW(None, cur).unwrap_or_default());
            return LRESULT(1);
        }
        WM_ERASEBKGND => return LRESULT(1),
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let _ = BeginPaint(hwnd, &mut ps);
            paint_detail(st);
            let _ = EndPaint(hwnd, &ps);
            return LRESULT(0);
        }
        WM_TIMER => {
            if wparam.0 == TIMER_DL_POLL && matches!(st.phase, DownloadPhase::Downloading) {
                let _ = InvalidateRect(hwnd, None, false);
            } else if wparam.0 == TIMER_PREVIEW_DL && matches!(st.phase, DownloadPhase::Downloading) {
                let total = st.dl_total.load(Ordering::Relaxed).max(1);
                let next = (st.dl_bytes.load(Ordering::Relaxed) + 390_000).min(total);
                st.dl_bytes.store(next, Ordering::Relaxed);
                if next >= total {
                    let _ = KillTimer(hwnd, TIMER_PREVIEW_DL);
                    st.phase = DownloadPhase::PreviewDone;
                }
                let _ = InvalidateRect(hwnd, None, false);
            }
            return LRESULT(0);
        }
        WM_DL_FINISHED => {
            let _ = KillTimer(hwnd, TIMER_DL_POLL);
            if lparam.0 != 0 {
                let boxed = Box::from_raw(lparam.0 as *mut Result<Vec<u8>, String>);
                match *boxed {
                    Ok(bytes) => {
                        st.phase = DownloadPhase::Applying;
                        let _ = InvalidateRect(hwnd, None, false);
                        match updater::apply_downloaded_update(&bytes) {
                            Ok(()) => {
                                (st.on_restart)();
                                st.done = true;
                            }
                            Err(e) => {
                                st.phase = DownloadPhase::Failed(e.to_string());
                            }
                        }
                    }
                    Err(e) => {
                        st.phase = DownloadPhase::Failed(e);
                    }
                }
                let _ = InvalidateRect(hwnd, None, false);
            }
            return LRESULT(0);
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam.0 >> 16) as i16) as f32;
            let max_scroll = (st.content_total_h - st.box_rect.h).max(0.0);
            if max_scroll > 0.0 {
                st.scroll_y = (st.scroll_y - (delta / 120.0) * 36.0).clamp(0.0, max_scroll);
                let _ = InvalidateRect(hwnd, None, false);
            }
            return LRESULT(0);
        }
        WM_MOUSEMOVE => {
            if let Some((sx, sy, wl, wt)) = st.dragging_win {
                let mut pt = POINT::default();
                let _ = GetCursorPos(&mut pt);
                let _ = SetWindowPos(
                    hwnd,
                    HWND::default(),
                    wl + (pt.x - sx),
                    wt + (pt.y - sy),
                    0,
                    0,
                    SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                );
                return LRESULT(0);
            }
            let sc = crate::d2d::effective_scale(hwnd);
            let x = (((lparam.0 & 0xFFFF) as i16) as f32) / sc;
            let y = ((((lparam.0 >> 16) & 0xFFFF) as i16) as f32) / sc;
            let nh_cmd = st
                .btns
                .iter()
                .find(|(_, r)| r.contains(x, y))
                .map(|(c, _)| c.clone());
            let nh_link = st
                .link_hits
                .iter()
                .find(|(r, _)| r.contains(x, y))
                .map(|(_, u)| u.clone());
            if nh_cmd != st.hover_cmd || nh_link != st.hover_link {
                st.hover_cmd = nh_cmd;
                st.hover_link = nh_link;
                let _ = InvalidateRect(hwnd, None, false);
            }
            return LRESULT(0);
        }
        WM_LBUTTONDOWN => {
            let sc = crate::d2d::effective_scale(hwnd);
            let x = (((lparam.0 & 0xFFFF) as i16) as f32) / sc;
            let y = ((((lparam.0 >> 16) & 0xFFFF) as i16) as f32) / sc;

            for (rc, url) in st.link_hits.clone() {
                if rc.contains(x, y) {
                    let _ = shell_open(&url, "open", "");
                    return LRESULT(0);
                }
            }

            for (cmd, rc) in st.btns.clone() {
                if rc.contains(x, y) {
                    match cmd.as_str() {
                        "close" | "later" => st.done = true,
                        "details" => {
                            let _ = shell_open(GITHUB_RELEASES_URL, "open", "");
                        }
                        "manual_dl" => {
                            let _ = shell_open(&st.info.url, "open", "");
                            st.done = true;
                        }
                        "update" => start_download_worker(st),
                        _ => {}
                    }
                    let _ = InvalidateRect(hwnd, None, false);
                    return LRESULT(0);
                }
            }

            if y <= 42.0 {
                let mut pt = POINT::default();
                let _ = GetCursorPos(&mut pt);
                let mut wr = RECT::default();
                let _ = windows::Win32::UI::WindowsAndMessaging::GetWindowRect(hwnd, &mut wr);
                st.dragging_win = Some((pt.x, pt.y, wr.left, wr.top));
                let _ = SetCapture(hwnd);
                return LRESULT(0);
            }
            return LRESULT(0);
        }
        WM_LBUTTONUP => {
            if st.dragging_win.take().is_some() {
                let _ = ReleaseCapture();
            }
            return LRESULT(0);
        }
        WM_KEYDOWN => {
            if wparam.0 as u32 == 0x1B && !matches!(st.phase, DownloadPhase::Downloading | DownloadPhase::Applying) {
                st.done = true;
                return LRESULT(0);
            }
        }
        WM_CLOSE | WM_DESTROY => {
            st.done = true;
            return LRESULT(0);
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}
