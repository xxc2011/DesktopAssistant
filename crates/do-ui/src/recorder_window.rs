use crate::d2d::{FontWeight, HwndSurface, LayeredSurface, Painter, TextAlign};
use crate::dialogs;
use crate::overlay_widgets::RectF;
use crate::pin_window;
use do_core::app_info;
use do_core::config::ScreenshotCfg;
use do_core::i18n::tr;
use do_core::native::{to_wide, try_force_foreground, work_area};
use do_core::palette::{Palette, Rgba};
use do_core::screenshot as shot_core;
use do_services::recorder::{
    default_record_filename, export_clip_with_progress, resolve_record_dir, start_recording,
    ClipFrameReader, ExportParams, RecordOptions, RecordedClip, RecordingHandle,
};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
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
    CREATESTRUCTW, GWLP_USERDATA, HMENU, IDC_ARROW, IDC_CROSS, MSG, SWP_NOACTIVATE, SWP_NOSIZE,
    SWP_NOZORDER, SW_MINIMIZE, SW_SHOW, SW_SHOWNOACTIVATE, WM_APP, WM_CLOSE, WM_DESTROY,
    WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_NCCREATE, WM_PAINT,
    WM_RBUTTONUP, WM_SETCURSOR, WM_TIMER, WNDCLASSW, WS_EX_APPWINDOW, WS_EX_LAYERED,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};

const TIMER_REC_TICK: usize = 71;
const TIMER_PLAY_TICK: usize = 72;
const TIMER_EXPORT_POLL: usize = 73;
const WM_REC_EXPORT_DONE: u32 = WM_APP + 225;

#[derive(Debug, Clone, Copy, PartialEq)]
enum SelDrag {
    None,
    Drawing { sx: f32, sy: f32 },
}

struct RegionPickState {
    hwnd: HWND,
    screen: shot_core::CapturedScreen,
    surface: Option<HwndSurface>,
    sel: Option<RectF>,
    drag: SelDrag,
    accepted: Option<(i32, i32, u32, u32)>,
    done: bool,
}

fn spawn_explorer_select(path: PathBuf) {
    std::thread::Builder::new()
        .name("RecRevealExplorer".into())
        .spawn(move || {
            let _ = do_core::native::open_in_explorer_select(&path.to_string_lossy());
        })
        .ok();
}

fn pick_record_region() -> Option<(i32, i32, u32, u32)> {
    let screen = shot_core::capture_screen(false).ok()?;
    let b = screen.bounds;
    unsafe {
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let cls = to_wide("DesktopAssistantRecPickWnd");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(pick_wnd_proc),
            hInstance: hinst.into(),
            hCursor: LoadCursorW(None, IDC_CROSS).unwrap_or_default(),
            lpszClassName: PCWSTR(cls.as_ptr()),
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);
        let state = Box::new(RegionPickState {
            hwnd: HWND::default(),
            screen,
            surface: None,
            sel: None,
            drag: SelDrag::None,
            accepted: None,
            done: false,
        });
        let raw = Box::into_raw(state);
        let Ok(hwnd) = CreateWindowExW(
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
            Some(raw as *const _),
        ) else {
            let _ = Box::from_raw(raw);
            return None;
        };
        let st = &mut *raw;
        st.hwnd = hwnd;
        st.surface = HwndSurface::new_unscaled(hwnd, b.width as u32, b.height as u32).ok();
        let _ = ShowWindow(hwnd, SW_SHOW);
        try_force_foreground(hwnd);
        let _ = SetFocus(hwnd);
        let _ = InvalidateRect(hwnd, None, false);

        let mut msg = MSG::default();
        while !st.done && GetMessageW(&mut msg, HWND::default(), 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        let res = st.accepted;
        let _ = DestroyWindow(hwnd);
        let _ = Box::from_raw(raw);
        res
    }
}

fn paint_pick(st: &mut RegionPickState) {
    let Some(ref surf) = st.surface else { return };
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
        let dim = Rgba::argb(115, 0, 0, 0);
        if let Some(sel) = st.sel {
            p.fill_rect(0.0, 0.0, sw, sel.y, dim);
            p.fill_rect(0.0, sel.y + sel.h, sw, (sh - (sel.y + sel.h)).max(0.0), dim);
            p.fill_rect(0.0, sel.y, sel.x, sel.h, dim);
            p.fill_rect(sel.x + sel.w, sel.y, (sw - (sel.x + sel.w)).max(0.0), sel.h, dim);
            p.stroke_rounded_rect(sel.x, sel.y, sel.w, sel.h, 0.0, Rgba::rgb(239, 68, 68), 2.0, false);
            let badge = format!("{} × {}", sel.w.round() as i32, sel.h.round() as i32);
            p.fill_rounded_rect(sel.x, (sel.y - 24.0).max(4.0), 96.0, 20.0, 4.0, Rgba::argb(215, 22, 26, 36));
            p.draw_text(
                &badge,
                sel.x,
                (sel.y - 24.0).max(4.0),
                96.0,
                20.0,
                11.0,
                FontWeight::SemiBold,
                Rgba::rgb(255, 255, 255),
                TextAlign::Center,
                true,
                false,
            );
        } else {
            p.fill_rect(0.0, 0.0, sw, sh, dim);
            p.fill_rounded_rect((sw - 360.0) * 0.5, 28.0, 360.0, 34.0, 8.0, Rgba::argb(225, 22, 26, 36));
            p.draw_text(
                tr(
                    "拖动鼠标框选录屏区域（右键 / Esc 取消）",
                    "Drag to select recording region (Right-click / Esc to cancel)",
                ),
                (sw - 360.0) * 0.5,
                28.0,
                360.0,
                34.0,
                12.5,
                FontWeight::SemiBold,
                Rgba::rgb(245, 248, 255),
                TextAlign::Center,
                true,
                false,
            );
        }
        let _ = surf.end_draw();
    }
}

unsafe extern "system" fn pick_wnd_proc(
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
    if msg == WM_SETCURSOR {
        let _ = SetCursor(LoadCursorW(None, IDC_CROSS).unwrap_or_default());
        return LRESULT(1);
    }
    if msg == WM_ERASEBKGND {
        return LRESULT(1);
    }
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut RegionPickState;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let st = &mut *ptr;
    match msg {
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let _ = BeginPaint(hwnd, &mut ps);
            paint_pick(st);
            let _ = EndPaint(hwnd, &ps);
            return LRESULT(0);
        }
        WM_LBUTTONDOWN => {
            let x = ((lparam.0 & 0xFFFF) as i16) as f32;
            let y = (((lparam.0 >> 16) & 0xFFFF) as i16) as f32;
            st.drag = SelDrag::Drawing { sx: x, sy: y };
            st.sel = Some(RectF::new(x, y, 0.0, 0.0));
            let _ = SetCapture(hwnd);
            let _ = InvalidateRect(hwnd, None, false);
            return LRESULT(0);
        }
        WM_MOUSEMOVE => {
            if let SelDrag::Drawing { sx, sy } = st.drag {
                let x = ((lparam.0 & 0xFFFF) as i16) as f32;
                let y = (((lparam.0 >> 16) & 0xFFFF) as i16) as f32;
                st.sel = Some(RectF::new(sx.min(x), sy.min(y), (x - sx).abs(), (y - sy).abs()));
                let _ = InvalidateRect(hwnd, None, false);
            }
            return LRESULT(0);
        }
        WM_LBUTTONUP => {
            if matches!(st.drag, SelDrag::Drawing { .. }) {
                st.drag = SelDrag::None;
                let _ = ReleaseCapture();
                if let Some(sel) = st.sel {
                    if sel.w >= 16.0 && sel.h >= 16.0 {
                        st.accepted = Some((
                            st.screen.bounds.x + sel.x.round() as i32,
                            st.screen.bounds.y + sel.y.round() as i32,
                            sel.w.round() as u32,
                            sel.h.round() as u32,
                        ));
                        st.done = true;
                    }
                }
            }
            return LRESULT(0);
        }
        WM_RBUTTONUP => {
            st.done = true;
            return LRESULT(0);
        }
        WM_KEYDOWN => {
            if wparam.0 as u32 == 0x1B {
                st.done = true;
            }
            return LRESULT(0);
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

// =========================================================================
// Live Recording Border + Floating Control Toolbar
// =========================================================================

struct RecLiveState {
    border_hwnd: HWND,
    bar_hwnd: HWND,
    border_surf: Option<LayeredSurface>,
    bar_surf: Option<LayeredSurface>,
    cfg: ScreenshotCfg,
    rx: i32,
    ry: i32,
    rw: u32,
    rh: u32,
    bar_x: i32,
    bar_y: i32,
    format: String,
    fps: i32,
    quick_mode: bool,
    sys_audio: bool,
    mic_audio: bool,
    recorder: Option<RecordingHandle>,
    btns: Vec<(String, RectF)>,
    drag_bar: Option<(i32, i32, i32, i32)>,
    finished_clip: Option<RecordedClip>,
    cancelled: bool,
    done: bool,
}

pub fn run_recorder(cfg: &ScreenshotCfg, initial_region: Option<(i32, i32, u32, u32)>) {
    let Some((rx, ry, rw, rh)) = initial_region.or_else(pick_record_region) else {
        return;
    };
    let rw = (rw & !1).max(16);
    let rh = (rh & !1).max(16);

    unsafe {
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let border_cls = to_wide("DesktopAssistantRecBorderWnd");
        let wc_b = WNDCLASSW {
            lpfnWndProc: Some(rec_border_proc),
            hInstance: hinst.into(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: PCWSTR(border_cls.as_ptr()),
            ..Default::default()
        };
        let _ = RegisterClassW(&wc_b);

        let bar_cls = to_wide("DesktopAssistantRecBarWnd");
        let wc_bar = WNDCLASSW {
            lpfnWndProc: Some(rec_bar_proc),
            hInstance: hinst.into(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: PCWSTR(bar_cls.as_ptr()),
            ..Default::default()
        };
        let _ = RegisterClassW(&wc_bar);

        let virt = do_core::native::virtual_screen_rect();
        let bar_w = 540i32;
        let bar_h = 40i32;
        let bar_x = (rx + rw as i32 - bar_w)
            .max(virt.0 + 8)
            .min(virt.0 + virt.2 - bar_w - 8);
        let bar_y = if ry + rh as i32 + bar_h + 12 <= virt.1 + virt.3 {
            ry + rh as i32 + 8
        } else if ry - bar_h - 12 >= virt.1 {
            ry - bar_h - 8
        } else {
            (virt.1 + virt.3 - bar_h - 14).max(virt.1 + 8)
        };

        let state = Box::new(RecLiveState {
            border_hwnd: HWND::default(),
            bar_hwnd: HWND::default(),
            border_surf: None,
            bar_surf: None,
            cfg: cfg.clone(),
            rx,
            ry,
            rw,
            rh,
            bar_x,
            bar_y,
            format: if cfg.rec_format.eq_ignore_ascii_case("gif") {
                "gif".into()
            } else {
                "mp4".into()
            },
            fps: cfg.rec_fps.clamp(5, 60),
            quick_mode: cfg.rec_mode.eq_ignore_ascii_case("quick"),
            sys_audio: cfg.rec_system_audio,
            mic_audio: cfg.rec_mic_audio,
            recorder: None,
            btns: Vec::new(),
            drag_bar: None,
            finished_clip: None,
            cancelled: false,
            done: false,
        });
        let raw = Box::into_raw(state);

        let bw = rw as i32 + 8;
        let bh = rh as i32 + 8;
        let Ok(border_hwnd) = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
            PCWSTR(border_cls.as_ptr()),
            PCWSTR::null(),
            WS_POPUP,
            rx - 4,
            ry - 4,
            bw,
            bh,
            HWND::default(),
            HMENU::default(),
            hinst,
            None,
        ) else {
            let _ = Box::from_raw(raw);
            return;
        };

        let Ok(bar_hwnd) = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
            PCWSTR(bar_cls.as_ptr()),
            PCWSTR::null(),
            WS_POPUP,
            bar_x,
            bar_y,
            bar_w,
            bar_h,
            HWND::default(),
            HMENU::default(),
            hinst,
            Some(raw as *const _),
        ) else {
            let _ = DestroyWindow(border_hwnd);
            let _ = Box::from_raw(raw);
            return;
        };

        let st = &mut *raw;
        st.border_hwnd = border_hwnd;
        st.bar_hwnd = bar_hwnd;
        st.border_surf = LayeredSurface::new(bw, bh).ok();
        st.bar_surf = LayeredSurface::new(bar_w, bar_h).ok();

        paint_rec_border(st);
        paint_rec_bar(st);
        let _ = ShowWindow(border_hwnd, SW_SHOWNOACTIVATE);
        let _ = ShowWindow(bar_hwnd, SW_SHOW);
        try_force_foreground(bar_hwnd);
        let _ = SetTimer(bar_hwnd, TIMER_REC_TICK, 150, None);

        let mut msg = MSG::default();
        while !st.done && GetMessageW(&mut msg, HWND::default(), 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        let _ = KillTimer(bar_hwnd, TIMER_REC_TICK);
        let _ = DestroyWindow(bar_hwnd);
        let _ = DestroyWindow(border_hwnd);
        let clip_opt = st.finished_clip.take();
        let quick = st.quick_mode;
        let fmt = st.format.clone();
        let cancelled = st.cancelled;
        let _ = Box::from_raw(raw);

        if cancelled {
            return;
        }
        if let Some(clip) = clip_opt {
            if quick {
                let dir = resolve_record_dir(cfg);
                let ext = if fmt == "gif" { "gif" } else { "mp4" };
                let out_path = dir.join(default_record_filename(ext));
                let params = ExportParams {
                    format: fmt.clone(),
                    trim_start_ms: 0,
                    trim_end_ms: clip.duration_ms,
                    speed: 1.0,
                    sys_vol: if cfg.rec_system_audio { 1.0 } else { 0.0 },
                    mic_vol: if cfg.rec_mic_audio { 1.0 } else { 0.0 },
                };
                show_quick_export_progress(Arc::new(clip), params, out_path);
            } else {
                show_playback_preview_window(Arc::new(clip), cfg, &fmt);
            }
        }
    }
}

fn paint_rec_border(st: &mut RecLiveState) {
    let Some(ref surf) = st.border_surf else { return };
    if let Ok(rt) = surf.begin_draw() {
        let p = Painter::new(&rt);
        let bw = surf.width() as f32;
        let bh = surf.height() as f32;
        let col = if let Some(ref rec) = st.recorder {
            if rec.is_paused() {
                Rgba::rgb(245, 158, 11)
            } else {
                Rgba::rgb(239, 68, 68)
            }
        } else {
            Rgba::rgb(59, 130, 246)
        };
        p.stroke_rounded_rect(1.5, 1.5, bw - 3.0, bh - 3.0, 2.0, col, 3.0, false);
        let _ = surf.end_and_present(st.border_hwnd, st.rx - 4, st.ry - 4);
    }
}

fn paint_rec_bar(st: &mut RecLiveState) {
    let Some(ref surf) = st.bar_surf else { return };
    if let Ok(rt) = surf.begin_draw() {
        let p = Painter::new(&rt);
        let bw = surf.width() as f32;
        let bh = surf.height() as f32;
        let pal = crate::d2d::global_palette();
        p.fill_rounded_rect(0.0, 0.0, bw, bh, 8.0, Rgba::argb(242, 22, 26, 36));
        p.stroke_rounded_rect(
            0.5,
            0.5,
            bw - 1.0,
            bh - 1.0,
            8.0,
            Rgba::argb(105, 255, 255, 255),
            1.0,
            false,
        );

        st.btns.clear();
        let mut cx = 10.0f32;
        let ry = 7.0f32;
        let rbh = 26.0f32;

        if let Some(ref rec) = st.recorder {
            let secs = (rec.elapsed_ms() / 1000) as i64;
            let time_txt = format!(
                "{} {:02}:{:02} · {}帧",
                if rec.is_paused() { "⏸" } else { "●" },
                secs / 60,
                secs % 60,
                rec.frame_count()
            );
            p.draw_text(
                &time_txt,
                cx,
                ry,
                148.0,
                rbh,
                12.0,
                FontWeight::SemiBold,
                if rec.is_paused() {
                    Rgba::rgb(251, 191, 36)
                } else {
                    Rgba::rgb(248, 113, 113)
                },
                TextAlign::Left,
                true,
                false,
            );
            cx += 154.0;

            let pause_lbl = if rec.is_paused() {
                tr("▶ 继续", "▶ Resume")
            } else {
                tr("⏸ 暂停", "⏸ Pause")
            };
            let r_pause = RectF::new(cx, ry, 72.0, rbh);
            p.fill_rounded_rect(
                r_pause.x,
                r_pause.y,
                r_pause.w,
                r_pause.h,
                5.0,
                Rgba::argb(65, 255, 255, 255),
            );
            p.draw_text(
                pause_lbl,
                r_pause.x,
                r_pause.y,
                r_pause.w,
                r_pause.h,
                11.5,
                FontWeight::SemiBold,
                Rgba::rgb(242, 246, 252),
                TextAlign::Center,
                true,
                false,
            );
            st.btns.push(("pause".into(), r_pause));
            cx += 80.0;

            let r_stop = RectF::new(cx, ry, 98.0, rbh);
            p.fill_rounded_rect(r_stop.x, r_stop.y, r_stop.w, r_stop.h, 5.0, pal.danger);
            p.draw_text(
                tr("■ 停止保存", "■ Stop"),
                r_stop.x,
                r_stop.y,
                r_stop.w,
                r_stop.h,
                11.5,
                FontWeight::SemiBold,
                Rgba::rgb(255, 255, 255),
                TextAlign::Center,
                true,
                false,
            );
            st.btns.push(("stop".into(), r_stop));
            cx += 106.0;

            let r_cancel = RectF::new((bw - 34.0).max(cx), ry, 26.0, rbh);
            p.draw_text(
                "×",
                r_cancel.x,
                r_cancel.y,
                r_cancel.w,
                r_cancel.h,
                14.5,
                FontWeight::Bold,
                Rgba::rgb(205, 212, 224),
                TextAlign::Center,
                true,
                false,
            );
            st.btns.push(("cancel".into(), r_cancel));
        } else {
            let dim_lbl = format!("{}×{}", st.rw, st.rh);
            p.draw_text(
                &dim_lbl,
                cx,
                ry,
                74.0,
                rbh,
                11.0,
                FontWeight::SemiBold,
                Rgba::rgb(176, 190, 212),
                TextAlign::Left,
                true,
                false,
            );
            cx += 78.0;

            let fmt_lbl = st.format.to_ascii_uppercase();
            let fps_lbl = format!("{}fps", st.fps);
            let mode_lbl = if st.quick_mode {
                tr("快速直存", "Quick")
            } else {
                tr("普通预览", "Normal")
            };
            let sys_lbl = if st.sys_audio { "🔊系统声" } else { "🔇系统" };
            let mic_lbl = if st.mic_audio { "🎙麦克风" } else { "🎙关" };
            for (cmd, lbl, bw_b, active) in [
                ("fmt", fmt_lbl.as_str(), 44.0f32, true),
                ("fps", fps_lbl.as_str(), 50.0, true),
                ("mode", mode_lbl, 64.0, st.quick_mode),
                ("sys", sys_lbl, 66.0, st.sys_audio && st.format == "mp4"),
                ("mic", mic_lbl, 62.0, st.mic_audio && st.format == "mp4"),
            ] {
                let rc = RectF::new(cx, ry, bw_b, rbh);
                p.fill_rounded_rect(
                    rc.x,
                    rc.y,
                    rc.w,
                    rc.h,
                    5.0,
                    if active {
                        Rgba::argb(72, 59, 130, 246)
                    } else {
                        Rgba::argb(40, 255, 255, 255)
                    },
                );
                p.draw_text(
                    lbl,
                    rc.x,
                    rc.y,
                    rc.w,
                    rc.h,
                    11.0,
                    FontWeight::Normal,
                    Rgba::rgb(238, 243, 252),
                    TextAlign::Center,
                    true,
                    false,
                );
                st.btns.push((cmd.into(), rc));
                cx += bw_b + 5.0;
            }

            let r_start = RectF::new(cx + 4.0, ry, 86.0, rbh);
            p.fill_rounded_rect(
                r_start.x,
                r_start.y,
                r_start.w,
                r_start.h,
                5.0,
                Rgba::rgb(220, 38, 38),
            );
            p.draw_text(
                tr("● 开始录屏", "● Record"),
                r_start.x,
                r_start.y,
                r_start.w,
                r_start.h,
                11.5,
                FontWeight::SemiBold,
                Rgba::rgb(255, 255, 255),
                TextAlign::Center,
                true,
                false,
            );
            st.btns.push(("start".into(), r_start));
            cx += 96.0;

            let r_cancel = RectF::new((bw - 32.0).max(cx), ry, 24.0, rbh);
            p.draw_text(
                "×",
                r_cancel.x,
                r_cancel.y,
                r_cancel.w,
                r_cancel.h,
                14.5,
                FontWeight::Bold,
                Rgba::rgb(205, 212, 224),
                TextAlign::Center,
                true,
                false,
            );
            st.btns.push(("cancel".into(), r_cancel));
        }

        let _ = surf.end_and_present(st.bar_hwnd, st.bar_x, st.bar_y);
    }
}

unsafe extern "system" fn rec_border_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_SETCURSOR {
        let _ = SetCursor(LoadCursorW(None, IDC_ARROW).unwrap_or_default());
        return LRESULT(1);
    }
    if msg == WM_ERASEBKGND {
        return LRESULT(1);
    }
    if msg == WM_PAINT {
        let mut ps = PAINTSTRUCT::default();
        let _ = BeginPaint(hwnd, &mut ps);
        let _ = EndPaint(hwnd, &ps);
        return LRESULT(0);
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

unsafe extern "system" fn rec_bar_proc(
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
    if msg == WM_SETCURSOR {
        let _ = SetCursor(LoadCursorW(None, IDC_ARROW).unwrap_or_default());
        return LRESULT(1);
    }
    if msg == WM_ERASEBKGND {
        return LRESULT(1);
    }
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut RecLiveState;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let st = &mut *ptr;
    match msg {
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let _ = BeginPaint(hwnd, &mut ps);
            let _ = EndPaint(hwnd, &ps);
            return LRESULT(0);
        }
        WM_TIMER => {
            if wparam.0 == TIMER_REC_TICK && st.recorder.is_some() {
                paint_rec_bar(st);
            }
            return LRESULT(0);
        }
        WM_LBUTTONDOWN => {
            let x = ((lparam.0 & 0xFFFF) as i16) as f32;
            let y = (((lparam.0 >> 16) & 0xFFFF) as i16) as f32;
            for (cmd, rc) in st.btns.clone() {
                if rc.contains(x, y) {
                    match cmd.as_str() {
                        "fmt" => {
                            st.format = if st.format == "gif" {
                                "mp4".into()
                            } else {
                                "gif".into()
                            };
                        }
                        "fps" => {
                            let opts = [5, 16, 24, 30, 60];
                            let pos = opts.iter().position(|&v| v == st.fps).unwrap_or(2);
                            st.fps = opts[(pos + 1) % opts.len()];
                        }
                        "mode" => st.quick_mode = !st.quick_mode,
                        "sys" => st.sys_audio = !st.sys_audio,
                        "mic" => st.mic_audio = !st.mic_audio,
                        "start" => {
                            let opts = RecordOptions {
                                x: st.rx,
                                y: st.ry,
                                width: st.rw,
                                height: st.rh,
                                fps: st.fps,
                                capture_sys_audio: st.sys_audio && st.format == "mp4",
                                capture_mic_audio: st.mic_audio && st.format == "mp4",
                                include_cursor: st.cfg.rec_include_cursor,
                            };
                            match start_recording(opts) {
                                Ok(h) => {
                                    st.recorder = Some(h);
                                    paint_rec_border(st);
                                }
                                Err(e) => {
                                    dialogs::msg_warn(
                                        tr("启动录屏失败", "Failed to Start Recording"),
                                        &e.to_string(),
                                    );
                                    st.cancelled = true;
                                    st.done = true;
                                }
                            }
                        }
                        "pause" => {
                            if let Some(ref rec) = st.recorder {
                                rec.set_paused(!rec.is_paused());
                                paint_rec_border(st);
                            }
                        }
                        "stop" => {
                            if let Some(rec) = st.recorder.take() {
                                if let Ok(clip) = rec.stop() {
                                    st.finished_clip = Some(clip);
                                }
                                st.done = true;
                            }
                        }
                        "cancel" => {
                            if let Some(rec) = st.recorder.take() {
                                let _ = rec.stop();
                            }
                            st.cancelled = true;
                            st.done = true;
                        }
                        _ => {}
                    }
                    if !st.done {
                        paint_rec_bar(st);
                    }
                    return LRESULT(0);
                }
            }
            let mut cpt = POINT::default();
            let _ = GetCursorPos(&mut cpt);
            st.drag_bar = Some((cpt.x, cpt.y, st.bar_x, st.bar_y));
            let _ = SetCapture(hwnd);
            return LRESULT(0);
        }
        WM_MOUSEMOVE => {
            if let Some((sx, sy, bx, by)) = st.drag_bar {
                let mut cpt = POINT::default();
                let _ = GetCursorPos(&mut cpt);
                st.bar_x = bx + (cpt.x - sx);
                st.bar_y = by + (cpt.y - sy);
                let _ = SetWindowPos(
                    hwnd,
                    HWND::default(),
                    st.bar_x,
                    st.bar_y,
                    0,
                    0,
                    SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
            return LRESULT(0);
        }
        WM_LBUTTONUP => {
            if st.drag_bar.take().is_some() {
                let _ = ReleaseCapture();
            }
            return LRESULT(0);
        }
        WM_KEYDOWN => {
            if wparam.0 as u32 == 0x1B {
                if let Some(rec) = st.recorder.take() {
                    let _ = rec.stop();
                }
                st.cancelled = true;
                st.done = true;
            }
            return LRESULT(0);
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

// =========================================================================
// Shared Theme Helpers (Matched to Settings Window)
// =========================================================================

fn draw_themed_btn(
    p: &Painter,
    pal: &Palette,
    rc: RectF,
    label: &str,
    primary: bool,
    disabled: bool,
    size: f32,
) {
    let fill = if disabled {
        pal.panel_sub
    } else if primary {
        pal.accent
    } else {
        pal.panel_bg
    };
    let border = if disabled {
        pal.divider
    } else if primary {
        pal.accent
    } else {
        pal.panel_border
    };
    let fg = if disabled {
        pal.text_sub
    } else if primary {
        Rgba::rgb(255, 255, 255)
    } else {
        pal.text
    };
    p.fill_rounded_rect(rc.x, rc.y, rc.w, rc.h, 6.0, fill);
    p.stroke_rounded_rect(rc.x, rc.y, rc.w, rc.h, 6.0, border, 1.0, false);
    p.draw_text(
        label,
        rc.x + 4.0,
        rc.y,
        (rc.w - 8.0).max(8.0),
        rc.h,
        size,
        if primary { FontWeight::SemiBold } else { FontWeight::Normal },
        fg,
        TextAlign::Center,
        true,
        false,
    );
}

// =========================================================================
// Quick Export Light Progress Dialog (Settings-Matched, Non-Blocking UI)
// =========================================================================

struct QuickExportState {
    hwnd: HWND,
    surf: Option<HwndSurface>,
    pal: Palette,
    out_path: PathBuf,
    prog_done: Arc<AtomicUsize>,
    prog_total: Arc<AtomicUsize>,
    export_err: Option<String>,
    done: bool,
}

fn show_quick_export_progress(clip: Arc<RecordedClip>, params: ExportParams, out_path: PathBuf) {
    unsafe {
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let cls = to_wide("DesktopAssistantRecQuickExportWnd");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(quick_export_wnd_proc),
            hInstance: hinst.into(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: PCWSTR(cls.as_ptr()),
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);

        let eff = (do_core::native::dpi_scale() as f32) * crate::d2d::global_font_scale();
        let w = (460.0 * eff).round() as i32;
        let h = (132.0 * eff).round() as i32;
        let wa = work_area();
        let wx = wa.left + ((wa.right - wa.left) - w) / 2;
        let wy = wa.top + ((wa.bottom - wa.top) - h) / 2;

        let pal = crate::d2d::global_palette();
        let prog_done = Arc::new(AtomicUsize::new(0));
        let prog_total = Arc::new(AtomicUsize::new(clip.frames.len().max(1)));
        let state = Box::new(QuickExportState {
            hwnd: HWND::default(),
            surf: None,
            pal,
            out_path: out_path.clone(),
            prog_done: prog_done.clone(),
            prog_total: prog_total.clone(),
            export_err: None,
            done: false,
        });
        let raw = Box::into_raw(state);
        let Ok(hwnd) = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
            PCWSTR(cls.as_ptr()),
            PCWSTR::null(),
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
        let st = &mut *raw;
        st.hwnd = hwnd;
        st.surf = HwndSurface::new(hwnd, w as u32, h as u32).ok();
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetTimer(hwnd, TIMER_EXPORT_POLL, 60, None);
        let _ = InvalidateRect(hwnd, None, false);

        let hwnd_raw = hwnd.0 as isize;
        let path_w = out_path.clone();
        std::thread::Builder::new()
            .name("RecQuickExport".into())
            .spawn(move || {
                let res = export_clip_with_progress(&clip, &params, &path_w, |d, t| {
                    prog_done.store(d, Ordering::Relaxed);
                    prog_total.store(t.max(1), Ordering::Relaxed);
                });
                let err_box = match res {
                    Ok(()) => 0isize,
                    Err(e) => Box::into_raw(Box::new(e.to_string())) as isize,
                };
                let _ = PostMessageW(HWND(hwnd_raw as *mut _), WM_REC_EXPORT_DONE, WPARAM(0), LPARAM(err_box));
            })
            .ok();

        let mut msg = MSG::default();
        while !st.done && GetMessageW(&mut msg, HWND::default(), 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        let _ = KillTimer(hwnd, TIMER_EXPORT_POLL);
        let err = st.export_err.take();
        let _ = DestroyWindow(hwnd);
        let _ = Box::from_raw(raw);
        if let Some(msg) = err {
            dialogs::msg_warn(tr("录屏保存失败", "Recording Export Failed"), &msg);
        } else {
            spawn_explorer_select(out_path);
        }
    }
}

fn paint_quick_export(st: &mut QuickExportState) {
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
    p.stroke_rounded_rect(0.5, 0.5, w - 1.0, h - 1.0, 8.0, pal.panel_border, 1.5, false);

    let done = st.prog_done.load(Ordering::Relaxed);
    let total = st.prog_total.load(Ordering::Relaxed).max(1);
    let pct = ((done as f32 / total as f32) * 100.0).clamp(0.0, 100.0);

    p.draw_text(
        tr("正在保存录屏文件…", "Saving Screen Recording…"),
        18.0,
        14.0,
        w - 36.0,
        24.0,
        13.5,
        FontWeight::Bold,
        pal.text,
        TextAlign::Left,
        true,
        false,
    );
    let fname = st
        .out_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("recording");
    p.draw_text(
        &format!("{}   ({:.0}% · {}/{})", fname, pct, done, total),
        18.0,
        44.0,
        w - 36.0,
        22.0,
        11.5,
        FontWeight::Normal,
        pal.text_sub,
        TextAlign::Left,
        true,
        false,
    );
    let bar_w = w - 36.0;
    p.fill_rounded_rect(18.0, 78.0, bar_w, 10.0, 5.0, pal.panel_sub);
    p.stroke_rounded_rect(18.0, 78.0, bar_w, 10.0, 5.0, pal.panel_border, 1.0, false);
    if pct > 0.5 {
        p.fill_rounded_rect(18.0, 78.0, (bar_w * (pct / 100.0)).max(10.0), 10.0, 5.0, pal.accent);
    }
    let _ = surf.end_draw();
    st.surf = Some(surf);
}

unsafe extern "system" fn quick_export_wnd_proc(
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
    if msg == WM_SETCURSOR {
        let _ = SetCursor(LoadCursorW(None, IDC_ARROW).unwrap_or_default());
        return LRESULT(1);
    }
    if msg == WM_ERASEBKGND {
        return LRESULT(1);
    }
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut QuickExportState;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let st = &mut *ptr;
    match msg {
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let _ = BeginPaint(hwnd, &mut ps);
            paint_quick_export(st);
            let _ = EndPaint(hwnd, &ps);
            return LRESULT(0);
        }
        WM_TIMER => {
            if wparam.0 == TIMER_EXPORT_POLL {
                let _ = InvalidateRect(hwnd, None, false);
            }
            return LRESULT(0);
        }
        WM_REC_EXPORT_DONE => {
            if lparam.0 != 0 {
                let err = Box::from_raw(lparam.0 as *mut String);
                st.export_err = Some(*err);
            }
            st.done = true;
            return LRESULT(0);
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

// =========================================================================
// Playback, Trim, Speed, Audio Mix & Export Window (100% Matched to Settings UI)
// =========================================================================

struct PlaybackState {
    hwnd: HWND,
    surf: Option<HwndSurface>,
    pal: Palette,
    clip: Arc<RecordedClip>,
    reader: Option<ClipFrameReader>,
    cfg: ScreenshotCfg,
    playing: bool,
    play_ms: u64,
    trim_start_ms: u64,
    trim_end_ms: u64,
    speed: f32,
    format: String,
    sys_vol: f32,
    mic_vol: f32,
    cur_frame_idx: usize,
    cur_frame_bgra: Option<Vec<u8>>,
    exporting: bool,
    prog_done: Arc<AtomicUsize>,
    prog_total: Arc<AtomicUsize>,
    pending_saved_path: Option<PathBuf>,
    status_msg: String,
    btns: Vec<(String, RectF)>,
    timeline_rect: RectF,
    viewport_rect: RectF,
    dragging_timeline: bool,
    dragging_win: Option<(i32, i32, i32, i32)>,
    done: bool,
}

fn fmt_sec(ms: u64) -> String {
    let tenths = (ms / 100) % 10;
    let secs = ms / 1000;
    let mins = secs / 60;
    let rem_s = secs % 60;
    format!("{:02}:{:02}.{}", mins, rem_s, tenths)
}

fn show_playback_preview_window(clip: Arc<RecordedClip>, cfg: &ScreenshotCfg, initial_fmt: &str) {
    unsafe {
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let cls = to_wide("DesktopAssistantRecPreviewWnd");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(playback_wnd_proc),
            hInstance: hinst.into(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: PCWSTR(cls.as_ptr()),
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);

        let wa = work_area();
        let wa_w = (wa.right - wa.left).max(600);
        let wa_h = (wa.bottom - wa.top).max(460);
        let eff_scale = (do_core::native::dpi_scale() as f32) * crate::d2d::global_font_scale();
        let win_w = ((920.0 * eff_scale).round() as i32).min((wa_w - 24).max(600));
        let win_h = ((670.0 * eff_scale).round() as i32).min((wa_h - 24).max(460));
        let wx = wa.left + (wa_w - win_w) / 2;
        let wy = wa.top + (wa_h - win_h) / 2;

        let dur = clip.duration_ms.max(100);
        let mut reader = clip.open_reader();
        let first_bgra = reader
            .as_mut()
            .and_then(|r| clip.frames.first().and_then(|f| r.decode_entry(f).map(|s| s.to_vec())));
        let pal = crate::d2d::global_palette();

        let state = Box::new(PlaybackState {
            hwnd: HWND::default(),
            surf: None,
            pal,
            clip,
            reader,
            cfg: cfg.clone(),
            playing: true,
            play_ms: 0,
            trim_start_ms: 0,
            trim_end_ms: dur,
            speed: 1.0,
            format: initial_fmt.to_string(),
            sys_vol: 1.0,
            mic_vol: 1.0,
            cur_frame_idx: 0,
            cur_frame_bgra: first_bgra,
            exporting: false,
            prog_done: Arc::new(AtomicUsize::new(0)),
            prog_total: Arc::new(AtomicUsize::new(1)),
            pending_saved_path: None,
            status_msg: String::new(),
            btns: Vec::new(),
            timeline_rect: RectF::new(0.0, 0.0, 0.0, 0.0),
            viewport_rect: RectF::new(0.0, 0.0, 0.0, 0.0),
            dragging_timeline: false,
            dragging_win: None,
            done: false,
        });
        let raw = Box::into_raw(state);
        let Ok(hwnd) = CreateWindowExW(
            WS_EX_APPWINDOW,
            PCWSTR(cls.as_ptr()),
            PCWSTR(to_wide(tr("桌面助手 - 录屏导出", "Desktop Assistant - Recording Export")).as_ptr()),
            WS_POPUP,
            wx,
            wy,
            win_w,
            win_h,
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
        st.surf = HwndSurface::new(hwnd, win_w as u32, win_h as u32).ok();
        let _ = ShowWindow(hwnd, SW_SHOW);
        try_force_foreground(hwnd);
        let _ = SetFocus(hwnd);
        let _ = InvalidateRect(hwnd, None, false);
        let tick_ms = (1000 / st.clip.fps.clamp(5, 30) as u32).clamp(33, 120);
        let _ = SetTimer(hwnd, TIMER_PLAY_TICK, tick_ms, None);

        let mut msg = MSG::default();
        while !st.done && GetMessageW(&mut msg, HWND::default(), 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        let _ = KillTimer(hwnd, TIMER_PLAY_TICK);
        let _ = KillTimer(hwnd, TIMER_EXPORT_POLL);
        let _ = DestroyWindow(hwnd);
        let _ = Box::from_raw(raw);
    }
}

fn load_frame_at(st: &mut PlaybackState, idx: usize) {
    if idx == st.cur_frame_idx && st.cur_frame_bgra.is_some() {
        return;
    }
    let Some(entry) = st.clip.frames.get(idx).copied() else {
        return;
    };
    if let Some(ref mut r) = st.reader {
        if let Some(bytes) = r.decode_entry(&entry) {
            st.cur_frame_idx = idx;
            st.cur_frame_bgra = Some(bytes.to_vec());
        }
    }
}

fn paint_playback(st: &mut PlaybackState) {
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

    // Outer frame matched to Settings
    p.stroke_rounded_rect(0.5, 0.5, w - 1.0, h - 1.0, 8.0, pal.panel_border, 1.5, false);

    // ── Header Titlebar (42px) ──
    let meta = format!(
        "{} · {}（{}×{} · {} FPS · {}）",
        app_info::display_name(),
        tr("录屏回放与剪辑导出", "Recording Preview & Export"),
        st.clip.width,
        st.clip.height,
        st.clip.fps,
        fmt_sec(st.clip.duration_ms),
    );
    p.draw_text(
        &meta,
        18.0,
        0.0,
        w - 104.0,
        42.0,
        13.5,
        FontWeight::Bold,
        pal.text,
        TextAlign::Left,
        true,
        false,
    );
    let min_rc = RectF::new(w - 76.0, 7.0, 30.0, 28.0);
    p.draw_text("—", min_rc.x, min_rc.y, min_rc.w, min_rc.h, 13.0, FontWeight::Bold, pal.text_sub, TextAlign::Center, true, false);
    st.btns.push(("minimize".into(), min_rc));

    let close_rc = RectF::new(w - 42.0, 7.0, 30.0, 28.0);
    p.draw_text("×", close_rc.x, close_rc.y, close_rc.w, close_rc.h, 16.0, FontWeight::Bold, pal.text_sub, TextAlign::Center, true, false);
    st.btns.push(("close".into(), close_rc));
    p.draw_line(16.0, 42.0, w - 16.0, 42.0, pal.divider, 1.0);

    let footer_h = 56.0f32;
    let footer_y = h - footer_h;
    let pad_x = 18.0f32;
    let card_w = w - pad_x * 2.0;

    // ── Export Parameters Card (bottom-most card above footer, 60px) ──
    let cfg_h = 60.0f32;
    let cfg_y = footer_y - cfg_h - 10.0;
    p.fill_rounded_rect(pad_x, cfg_y, card_w, cfg_h, 8.0, pal.panel_sub);
    p.stroke_rounded_rect(pad_x, cfg_y, card_w, cfg_h, 8.0, pal.panel_border, 1.0, false);

    // ── Timeline & Trim Card (72px above Export Card) ──
    let tl_card_h = 72.0f32;
    let tl_card_y = cfg_y - tl_card_h - 10.0;
    p.fill_rounded_rect(pad_x, tl_card_y, card_w, tl_card_h, 8.0, pal.panel_sub);
    p.stroke_rounded_rect(pad_x, tl_card_y, card_w, tl_card_h, 8.0, pal.panel_border, 1.0, false);

    // ── Video Stage Viewport (fills remaining flexible middle area) ──
    let stage_y = 52.0f32;
    let stage_h = (tl_card_y - stage_y - 10.0).max(160.0);
    let stage_rc = RectF::new(pad_x, stage_y, card_w, stage_h);
    st.viewport_rect = stage_rc;
    p.fill_rounded_rect(stage_rc.x, stage_rc.y, stage_rc.w, stage_rc.h, 8.0, Rgba::rgb(14, 17, 24));
    p.stroke_rounded_rect(stage_rc.x, stage_rc.y, stage_rc.w, stage_rc.h, 8.0, pal.panel_border, 1.0, false);

    if let Some(ref bgra) = st.cur_frame_bgra {
        let inner_pad = 8.0f32;
        let avail_w = (stage_rc.w - inner_pad * 2.0).max(40.0);
        let avail_h = (stage_rc.h - inner_pad * 2.0).max(40.0);
        let scale = (avail_w / st.clip.width.max(1) as f32).min(avail_h / st.clip.height.max(1) as f32);
        let dw = st.clip.width as f32 * scale;
        let dh = st.clip.height as f32 * scale;
        let dx = stage_rc.x + (stage_rc.w - dw) * 0.5;
        let dy = stage_rc.y + (stage_rc.h - dh) * 0.5;
        p.draw_bgra_bitmap(dx, dy, dw, dh, st.clip.width, st.clip.height, bgra, 1.0);
    }
    if !st.playing {
        let badge = RectF::new(stage_rc.x + 12.0, stage_rc.y + stage_rc.h - 34.0, 96.0, 24.0);
        p.fill_rounded_rect(badge.x, badge.y, badge.w, badge.h, 12.0, Rgba::argb(185, 18, 22, 32));
        p.draw_text(
            tr("⏸ 已暂停（点击继续）", "⏸ Paused"),
            badge.x,
            badge.y,
            badge.w,
            badge.h,
            10.5,
            FontWeight::SemiBold,
            Rgba::rgb(245, 248, 255),
            TextAlign::Center,
            true,
            false,
        );
    }

    // ── Timeline Scrubber inside Timeline Card ──
    let tl = RectF::new(pad_x + 14.0, tl_card_y + 10.0, card_w - 28.0, 22.0);
    st.timeline_rect = tl;
    p.fill_rounded_rect(tl.x, tl.y + 7.0, tl.w, 8.0, 4.0, pal.divider);
    let dur = st.clip.duration_ms.max(1) as f32;
    let x_start = tl.x + (st.trim_start_ms as f32 / dur) * tl.w;
    let x_end = tl.x + (st.trim_end_ms as f32 / dur) * tl.w;
    p.fill_rounded_rect(
        x_start,
        tl.y + 6.0,
        (x_end - x_start).max(4.0),
        10.0,
        4.0,
        pal.accent.with_alpha(180),
    );
    // Start & End trim markers
    p.fill_rounded_rect(x_start - 2.0, tl.y + 3.0, 4.0, 16.0, 2.0, pal.accent);
    p.fill_rounded_rect(x_end - 2.0, tl.y + 3.0, 4.0, 16.0, 2.0, pal.accent);

    let x_play = tl.x + (st.play_ms as f32 / dur) * tl.w;
    p.fill_ellipse(x_play, tl.y + 11.0, 7.5, 7.5, Rgba::rgb(255, 255, 255));
    p.stroke_rounded_rect(x_play - 7.5, tl.y + 3.5, 15.0, 15.0, 7.5, pal.accent, 2.0, false);

    // Row inside Timeline Card: Play / Trim + Clean Readout
    let mut bx = pad_x + 14.0;
    let tr_y = tl_card_y + 36.0;
    let play_lbl = if st.playing { tr("⏸ 暂停", "⏸ Pause") } else { tr("▶ 播放", "▶ Play") };
    for (cmd, lbl, bw) in [
        ("toggle_play", play_lbl, 82.0f32),
        ("set_start", tr("设为起点", "Trim Start"), 78.0),
        ("set_end", tr("设为终点", "Trim End"), 78.0),
        ("reset_trim", tr("重置范围", "Reset Trim"), 78.0),
    ] {
        let rc = RectF::new(bx, tr_y, bw, 26.0);
        draw_themed_btn(&p, &pal, rc, lbl, false, false, 11.5);
        st.btns.push((cmd.into(), rc));
        bx += bw + 8.0;
    }
    let trim_dur = st.trim_end_ms.saturating_sub(st.trim_start_ms);
    let info = format!(
        "{} {} / {} {}   ·   {} {} – {} ({})",
        tr("当前", "Pos"),
        fmt_sec(st.play_ms),
        tr("总长", "Total"),
        fmt_sec(st.clip.duration_ms),
        tr("裁剪区间", "Trim"),
        fmt_sec(st.trim_start_ms),
        fmt_sec(st.trim_end_ms),
        fmt_sec(trim_dur),
    );
    p.draw_text(
        &info,
        bx + 8.0,
        tr_y,
        (pad_x + card_w - 14.0 - (bx + 8.0)).max(120.0),
        26.0,
        11.2,
        FontWeight::Normal,
        pal.text_sub,
        TextAlign::Right,
        true,
        false,
    );

    // ── Export Settings Card: Segmented Pills with Clear Labels ──
    let mut sx = pad_x + 16.0;
    let lbl_y = cfg_y + 7.0;
    let ctrl_y = cfg_y + 26.0;
    let ctrl_h = 26.0f32;

    p.draw_text(tr("导出格式", "Output Format"), sx, lbl_y, 160.0, 16.0, 10.5, FontWeight::SemiBold, pal.text_sub, TextAlign::Left, true, false);
    for (cmd, lbl, bw, active) in [
        ("fmt_mp4", tr("MP4 视频", "MP4"), 78.0f32, st.format == "mp4"),
        ("fmt_gif", tr("GIF 动图", "GIF"), 78.0f32, st.format == "gif"),
    ] {
        let rc = RectF::new(sx, ctrl_y, bw, ctrl_h);
        draw_themed_btn(&p, &pal, rc, lbl, active, false, 11.2);
        st.btns.push((cmd.into(), rc));
        sx += bw + 6.0;
    }

    sx += 18.0;
    p.draw_text(tr("播放倍速", "Playback Speed"), sx, lbl_y, 220.0, 16.0, 10.5, FontWeight::SemiBold, pal.text_sub, TextAlign::Left, true, false);
    for (spd, lbl) in [(0.5f32, "0.5x"), (1.0, "1.0x"), (1.5, "1.5x"), (2.0, "2.0x")] {
        let rc = RectF::new(sx, ctrl_y, 48.0, ctrl_h);
        let active = (st.speed - spd).abs() < 0.05;
        draw_themed_btn(&p, &pal, rc, lbl, active, false, 11.2);
        st.btns.push((format!("spd_{}", (spd * 10.0).round() as i32), rc));
        sx += 52.0;
    }

    sx += 18.0;
    p.draw_text(tr("音频混音（仅 MP4）", "Audio Mix (MP4 Only)"), sx, lbl_y, 260.0, 16.0, 10.5, FontWeight::SemiBold, pal.text_sub, TextAlign::Left, true, false);
    let sys_en = st.clip.has_sys_audio() && st.format == "mp4";
    let sys_lbl = if !st.clip.has_sys_audio() {
        tr("🔊 系统声：未录制", "🔊 Sys: None").to_string()
    } else {
        format!("{} {}%", tr("🔊 系统声", "🔊 Sys"), (st.sys_vol * 100.0).round() as i32)
    };
    let sys_rc = RectF::new(sx, ctrl_y, 128.0, ctrl_h);
    draw_themed_btn(&p, &pal, sys_rc, &sys_lbl, sys_en && st.sys_vol > 0.01, !sys_en, 11.0);
    if sys_en {
        st.btns.push(("cycle_sys".into(), sys_rc));
    }
    sx += 136.0;

    let mic_en = st.clip.has_mic_audio() && st.format == "mp4";
    let mic_lbl = if !st.clip.has_mic_audio() {
        tr("🎙 麦克风：未录制", "🎙 Mic: None").to_string()
    } else {
        format!("{} {}%", tr("🎙 麦克风", "🎙 Mic"), (st.mic_vol * 100.0).round() as i32)
    };
    let mic_rc = RectF::new(sx, ctrl_y, 128.0, ctrl_h);
    draw_themed_btn(&p, &pal, mic_rc, &mic_lbl, mic_en && st.mic_vol > 0.01, !mic_en, 11.0);
    if mic_en {
        st.btns.push(("cycle_mic".into(), mic_rc));
    }

    // ── Footer Bar (Matched to Settings Save/Cancel Footer) ──
    p.draw_line(16.0, footer_y, w - 16.0, footer_y, pal.divider, 1.0);

    let mut rx_btn = w - pad_x;
    let fy = footer_y + 12.0;
    let fh = 32.0f32;
    let export_lbl = if st.exporting {
        let d = st.prog_done.load(Ordering::Relaxed);
        let t = st.prog_total.load(Ordering::Relaxed).max(1);
        format!("{} {:.0}%", tr("导出中", "Saving"), (d as f32 / t as f32) * 100.0)
    } else {
        tr("保存导出", "Save & Export").to_string()
    };
    for (cmd, lbl, bw, primary, disabled) in [
        ("export", export_lbl.as_str(), 108.0f32, true, st.exporting),
        ("save_as", tr("另存为…", "Save As…"), 88.0, false, st.exporting),
        ("pin_frame", tr("📌 贴图此帧", "📌 Pin Frame"), 96.0, false, false),
        ("close", tr("关闭", "Close"), 70.0, false, false),
    ] {
        rx_btn -= bw;
        let rc = RectF::new(rx_btn, fy, bw, fh);
        draw_themed_btn(&p, &pal, rc, lbl, primary, disabled, 12.0);
        if !disabled {
            st.btns.push((cmd.into(), rc));
        }
        rx_btn -= 8.0;
    }

    let status_w = (rx_btn - pad_x - 8.0).max(140.0);
    if st.exporting {
        let d = st.prog_done.load(Ordering::Relaxed);
        let t = st.prog_total.load(Ordering::Relaxed).max(1);
        let pct = (d as f32 / t as f32).clamp(0.0, 1.0);
        let msg = format!(
            "{} {:.0}%（{}/{} {}）",
            tr("正在极速编码保存：", "Encoding:"),
            pct * 100.0,
            d,
            t,
            tr("帧", "frames")
        );
        p.draw_text(&msg, pad_x, fy - 2.0, status_w, 18.0, 11.2, FontWeight::SemiBold, pal.accent_text, TextAlign::Left, true, false);
        p.fill_rounded_rect(pad_x, fy + 20.0, status_w, 8.0, 4.0, pal.panel_sub);
        p.stroke_rounded_rect(pad_x, fy + 20.0, status_w, 8.0, 4.0, pal.panel_border, 1.0, false);
        if pct > 0.01 {
            p.fill_rounded_rect(pad_x, fy + 20.0, (status_w * pct).max(8.0), 8.0, 4.0, pal.accent);
        }
    } else {
        let status = if st.status_msg.is_empty() {
            format!(
                "{} {}",
                tr("默认保存目录：", "Folder:"),
                resolve_record_dir(&st.cfg).display()
            )
        } else {
            st.status_msg.clone()
        };
        p.draw_text(
            &status,
            pad_x,
            fy,
            status_w,
            fh,
            11.2,
            FontWeight::Normal,
            pal.text_sub,
            TextAlign::Left,
            true,
            false,
        );
    }

    let _ = surf.end_draw();
    st.surf = Some(surf);
}

fn scrub_to_x(st: &mut PlaybackState, x: f32) {
    let ratio = ((x - st.timeline_rect.x) / st.timeline_rect.w.max(1.0)).clamp(0.0, 1.0);
    st.play_ms = (ratio * st.clip.duration_ms as f32).round() as u64;
    let idx = st.clip.frame_index_at_ms(st.play_ms);
    load_frame_at(st, idx);
}

fn start_async_export(st: &mut PlaybackState, out_path: PathBuf) {
    if st.exporting {
        return;
    }
    let fmt = out_path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_else(|| st.format.clone());
    let params = ExportParams {
        format: fmt,
        trim_start_ms: st.trim_start_ms,
        trim_end_ms: st.trim_end_ms,
        speed: st.speed,
        sys_vol: st.sys_vol,
        mic_vol: st.mic_vol,
    };
    st.exporting = true;
    st.playing = false;
    st.prog_done.store(0, Ordering::Relaxed);
    st.prog_total.store(st.clip.frames.len().max(1), Ordering::Relaxed);
    st.pending_saved_path = Some(out_path.clone());
    st.status_msg = tr("正在准备编码…", "Preparing encoder…").to_string();

    unsafe {
        let _ = SetTimer(st.hwnd, TIMER_EXPORT_POLL, 60, None);
        let _ = InvalidateRect(st.hwnd, None, false);
    }

    let clip = st.clip.clone();
    let done_c = st.prog_done.clone();
    let total_c = st.prog_total.clone();
    let hwnd_raw = st.hwnd.0 as isize;
    std::thread::Builder::new()
        .name("RecPreviewExport".into())
        .spawn(move || {
            let res = export_clip_with_progress(&clip, &params, &out_path, |d, t| {
                done_c.store(d, Ordering::Relaxed);
                total_c.store(t.max(1), Ordering::Relaxed);
            });
            let err_ptr = match res {
                Ok(()) => 0isize,
                Err(e) => Box::into_raw(Box::new(e.to_string())) as isize,
            };
            unsafe {
                let _ = PostMessageW(
                    HWND(hwnd_raw as *mut _),
                    WM_REC_EXPORT_DONE,
                    WPARAM(0),
                    LPARAM(err_ptr),
                );
            }
        })
        .ok();
}

unsafe extern "system" fn playback_wnd_proc(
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
    if msg == WM_SETCURSOR {
        let _ = SetCursor(LoadCursorW(None, IDC_ARROW).unwrap_or_default());
        return LRESULT(1);
    }
    if msg == WM_ERASEBKGND {
        return LRESULT(1);
    }
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut PlaybackState;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let st = &mut *ptr;
    match msg {
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let _ = BeginPaint(hwnd, &mut ps);
            paint_playback(st);
            let _ = EndPaint(hwnd, &ps);
            return LRESULT(0);
        }
        WM_TIMER => {
            if wparam.0 == TIMER_PLAY_TICK && st.playing && !st.exporting {
                let base_step = (1000 / st.clip.fps.clamp(5, 30) as u64).max(33);
                let step = ((base_step as f32) * st.speed).round() as u64;
                st.play_ms += step.max(15);
                if st.play_ms > st.trim_end_ms {
                    st.play_ms = st.trim_start_ms;
                }
                let idx = st.clip.frame_index_at_ms(st.play_ms);
                load_frame_at(st, idx);
                let _ = InvalidateRect(hwnd, None, false);
            } else if wparam.0 == TIMER_EXPORT_POLL && st.exporting {
                let _ = InvalidateRect(hwnd, None, false);
            }
            return LRESULT(0);
        }
        WM_REC_EXPORT_DONE => {
            let _ = KillTimer(hwnd, TIMER_EXPORT_POLL);
            st.exporting = false;
            if lparam.0 != 0 {
                let err = Box::from_raw(lparam.0 as *mut String);
                st.status_msg = format!("{} {}", tr("导出失败：", "Export failed:"), *err);
                st.pending_saved_path = None;
            } else if let Some(path) = st.pending_saved_path.take() {
                st.status_msg = format!("{} {}", tr("已保存：", "Saved:"), path.display());
                spawn_explorer_select(path);
            }
            let _ = InvalidateRect(hwnd, None, false);
            return LRESULT(0);
        }
        WM_LBUTTONDOWN => {
            let sc = crate::d2d::effective_scale(hwnd);
            let x = (((lparam.0 & 0xFFFF) as i16) as f32) / sc;
            let y = ((((lparam.0 >> 16) & 0xFFFF) as i16) as f32) / sc;

            if st.timeline_rect.contains(x, y) {
                st.dragging_timeline = true;
                scrub_to_x(st, x);
                let _ = SetCapture(hwnd);
                let _ = InvalidateRect(hwnd, None, false);
                return LRESULT(0);
            }

            for (cmd, rc) in st.btns.clone() {
                if rc.contains(x, y) {
                    match cmd.as_str() {
                        "minimize" => {
                            let _ = ShowWindow(hwnd, SW_MINIMIZE);
                            return LRESULT(0);
                        }
                        "close" => st.done = true,
                        "toggle_play" => st.playing = !st.playing,
                        "set_start" => {
                            st.trim_start_ms = st.play_ms.min(st.trim_end_ms.saturating_sub(100));
                        }
                        "set_end" => {
                            st.trim_end_ms = st.play_ms.max(st.trim_start_ms + 100);
                        }
                        "reset_trim" => {
                            st.trim_start_ms = 0;
                            st.trim_end_ms = st.clip.duration_ms;
                        }
                        "fmt_mp4" => st.format = "mp4".into(),
                        "fmt_gif" => st.format = "gif".into(),
                        "spd_5" => st.speed = 0.5,
                        "spd_10" => st.speed = 1.0,
                        "spd_15" => st.speed = 1.5,
                        "spd_20" => st.speed = 2.0,
                        "cycle_sys" => {
                            st.sys_vol = if st.sys_vol > 0.75 {
                                0.5
                            } else if st.sys_vol > 0.1 {
                                0.0
                            } else {
                                1.0
                            };
                        }
                        "cycle_mic" => {
                            st.mic_vol = if st.mic_vol > 0.75 {
                                0.5
                            } else if st.mic_vol > 0.1 {
                                0.0
                            } else {
                                1.0
                            };
                        }
                        "pin_frame" => {
                            if let Some(ref bgra) = st.cur_frame_bgra {
                                pin_window::spawn_pin(
                                    st.clip.width,
                                    st.clip.height,
                                    bgra.clone(),
                                    160,
                                    120,
                                    st.cfg.clone(),
                                );
                                st.status_msg = tr(
                                    "已将当前帧贴图到屏幕最前面",
                                    "Pinned current frame on top",
                                )
                                .to_string();
                            }
                        }
                        "export" if !st.exporting => {
                            let dir = resolve_record_dir(&st.cfg);
                            let out_path = dir.join(default_record_filename(&st.format));
                            start_async_export(st, out_path);
                        }
                        "save_as" if !st.exporting => {
                            let def = default_record_filename(&st.format);
                            if let Some(path) = dialogs::save_recording_dialog(
                                tr("保存录屏文件", "Save Recording"),
                                &def,
                                st.format == "gif",
                            ) {
                                start_async_export(st, path);
                            }
                        }
                        _ => {}
                    }
                    let _ = InvalidateRect(hwnd, None, false);
                    return LRESULT(0);
                }
            }

            if st.viewport_rect.contains(x, y) {
                st.playing = !st.playing;
                let _ = InvalidateRect(hwnd, None, false);
                return LRESULT(0);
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
        WM_MOUSEMOVE => {
            if st.dragging_timeline {
                let sc = crate::d2d::effective_scale(hwnd);
                let x = (((lparam.0 & 0xFFFF) as i16) as f32) / sc;
                scrub_to_x(st, x);
                let _ = InvalidateRect(hwnd, None, false);
                return LRESULT(0);
            }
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
        }
        WM_LBUTTONUP => {
            if st.dragging_timeline || st.dragging_win.is_some() {
                st.dragging_timeline = false;
                st.dragging_win = None;
                let _ = ReleaseCapture();
            }
            return LRESULT(0);
        }
        WM_KEYDOWN => {
            let vk = wparam.0 as u32;
            if vk == 0x20 {
                st.playing = !st.playing;
                let _ = InvalidateRect(hwnd, None, false);
                return LRESULT(0);
            }
            if vk == 0x1B && !st.exporting {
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
