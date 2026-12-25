use crate::d2d::{FontWeight, LayeredSurface, Painter, TextAlign};
use crate::dialogs;
use crate::menu::{show_popup_menu, MenuEntry};
use crate::overlay_widgets::RectF;
use crate::screenshot_window::{
    draw_annotation, draw_annotation_live_buf, rasterize_annotations_into_bgra, Annotation,
    ToolKind, ANNOT_COLORS,
};
use do_core::config::ScreenshotCfg;
use do_core::i18n::tr;
use do_core::palette::Rgba;
use do_core::screenshot::{self, OcrWordBox};
use once_cell::sync::Lazy;
use parking_lot::Mutex;
use std::collections::{HashMap, HashSet};
use std::sync::mpsc;
use std::sync::Arc;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, SetFocus,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetCursorPos, GetMessageW,
    GetWindowLongPtrW, PostMessageW, RegisterClassW,
    SetWindowLongPtrW, SetWindowPos, ShowWindow, TranslateMessage, CREATESTRUCTW, GWLP_USERDATA,
    GWL_EXSTYLE, HMENU, HWND_NOTOPMOST, HWND_TOPMOST, MSG, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
    SW_HIDE, SW_SHOWNOACTIVATE, WM_APP, WM_DESTROY, WM_KEYDOWN, WM_LBUTTONDBLCLK,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCCREATE,
    WM_RBUTTONUP, WNDCLASSW, WS_EX_LAYERED, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT,
    WS_POPUP,
};

const WM_PIN_CMD: u32 = WM_APP + 210;
const WM_PIN_OCR_DONE: u32 = WM_APP + 211;

enum PinManagerCmd {
    Spawn {
        width: u32,
        height: u32,
        bgra: Vec<u8>,
        anchor_x: i32,
        anchor_y: i32,
        cfg: ScreenshotCfg,
    },
    ToggleAll,
    TogglePassthroughActive,
    DestroyAll,
}

static PIN_TX: Lazy<Mutex<Option<mpsc::Sender<PinManagerCmd>>>> = Lazy::new(|| Mutex::new(None));
static HOST_HWND: Lazy<Mutex<isize>> = Lazy::new(|| Mutex::new(0));
static LAST_ACTIVE_PIN: Lazy<Mutex<isize>> = Lazy::new(|| Mutex::new(0));
static PIN_REGISTRY: Lazy<Mutex<Vec<isize>>> = Lazy::new(|| Mutex::new(Vec::new()));
static PIN_GROUPS: Lazy<Mutex<HashMap<isize, String>>> = Lazy::new(|| Mutex::new(HashMap::new()));
static ACTIVE_GROUP: Lazy<Mutex<String>> = Lazy::new(|| Mutex::new("默认分组".to_string()));
static ALL_HIDDEN: Lazy<Mutex<bool>> = Lazy::new(|| Mutex::new(false));
static PENDING_CMDS: Lazy<Mutex<Vec<PinManagerCmd>>> = Lazy::new(|| Mutex::new(Vec::new()));

fn ensure_pin_host_thread() -> mpsc::Sender<PinManagerCmd> {
    let mut guard = PIN_TX.lock();
    if let Some(ref tx) = *guard {
        return tx.clone();
    }
    let (tx, rx) = mpsc::channel::<PinManagerCmd>();
    let tx_clone = tx.clone();
    std::thread::Builder::new()
        .name("PinWindowHost".to_string())
        .spawn(move || run_pin_host_loop(rx))
        .expect("spawn PinWindowHost");
    *guard = Some(tx_clone);
    tx
}

pub fn spawn_pin(
    width: u32,
    height: u32,
    bgra: Vec<u8>,
    anchor_x: i32,
    anchor_y: i32,
    cfg: ScreenshotCfg,
) {
    if width < 2 || height < 2 || bgra.len() < (width as usize) * (height as usize) * 4 {
        return;
    }
    let tx = ensure_pin_host_thread();
    let _ = tx.send(PinManagerCmd::Spawn {
        width,
        height,
        bgra,
        anchor_x,
        anchor_y,
        cfg,
    });
    let hwnd_raw = *HOST_HWND.lock();
    if hwnd_raw != 0 {
        unsafe {
            let _ = PostMessageW(HWND(hwnd_raw as *mut _), WM_PIN_CMD, WPARAM(0), LPARAM(0));
        }
    }
}

pub fn toggle_all_visibility() {
    let tx = ensure_pin_host_thread();
    let _ = tx.send(PinManagerCmd::ToggleAll);
    let hwnd_raw = *HOST_HWND.lock();
    if hwnd_raw != 0 {
        unsafe {
            let _ = PostMessageW(HWND(hwnd_raw as *mut _), WM_PIN_CMD, WPARAM(0), LPARAM(0));
        }
    }
}

pub fn toggle_passthrough_active() {
    let tx = ensure_pin_host_thread();
    let _ = tx.send(PinManagerCmd::TogglePassthroughActive);
    let hwnd_raw = *HOST_HWND.lock();
    if hwnd_raw != 0 {
        unsafe {
            let _ = PostMessageW(HWND(hwnd_raw as *mut _), WM_PIN_CMD, WPARAM(0), LPARAM(0));
        }
    }
}

pub fn destroy_all() {
    let guard = PIN_TX.lock();
    if let Some(ref tx) = *guard {
        let _ = tx.send(PinManagerCmd::DestroyAll);
        let hwnd_raw = *HOST_HWND.lock();
        if hwnd_raw != 0 {
            unsafe {
                let _ = PostMessageW(HWND(hwnd_raw as *mut _), WM_PIN_CMD, WPARAM(0), LPARAM(0));
            }
        }
    }
}

pub fn active_pin_count() -> usize {
    PIN_REGISTRY.lock().len()
}

fn run_pin_host_loop(rx: mpsc::Receiver<PinManagerCmd>) {
    unsafe {
        let _ = windows::Win32::System::Com::CoInitializeEx(
            None,
            windows::Win32::System::Com::COINIT_APARTMENTTHREADED,
        );
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let host_cls = do_core::native::to_wide("DesktopAssistantPinHost");
        let wc_host = WNDCLASSW {
            lpfnWndProc: Some(pin_host_wnd_proc),
            hInstance: hinst.into(),
            lpszClassName: PCWSTR(host_cls.as_ptr()),
            ..Default::default()
        };
        let _ = RegisterClassW(&wc_host);

        let pin_cls = do_core::native::to_wide("DesktopAssistantPinWnd");
        let wc_pin = WNDCLASSW {
            style: windows::Win32::UI::WindowsAndMessaging::CS_DBLCLKS,
            lpfnWndProc: Some(pin_wnd_proc),
            hInstance: hinst.into(),
            lpszClassName: PCWSTR(pin_cls.as_ptr()),
            ..Default::default()
        };
        let _ = RegisterClassW(&wc_pin);

        let pill_cls = do_core::native::to_wide("DesktopAssistantPinPassPill");
        let wc_pill = WNDCLASSW {
            lpfnWndProc: Some(pass_pill_wnd_proc),
            hInstance: hinst.into(),
            lpszClassName: PCWSTR(pill_cls.as_ptr()),
            ..Default::default()
        };
        let _ = RegisterClassW(&wc_pill);

        let host_hwnd = CreateWindowExW(
            Default::default(),
            PCWSTR(host_cls.as_ptr()),
            PCWSTR::null(),
            Default::default(),
            0,
            0,
            0,
            0,
            HWND::default(),
            HMENU::default(),
            hinst,
            None,
        )
        .unwrap_or_default();
        *HOST_HWND.lock() = host_hwnd.0 as isize;
        let _ = PostMessageW(host_hwnd, WM_PIN_CMD, WPARAM(0), LPARAM(0));

        // Drain receiver on WM_PIN_CMD using a channel stored on a global receiver bridge
        let host_raw = host_hwnd.0 as isize;
        let rx = Arc::new(Mutex::new(rx));
        let rx_c = rx.clone();
        std::thread::Builder::new()
            .name("PinCmdRelay".to_string())
            .spawn(move || {
                while let Ok(cmd) = rx_c.lock().recv() {
                    let quit = matches!(cmd, PinManagerCmd::DestroyAll);
                    PENDING_CMDS.lock().push(cmd);
                    let _ = PostMessageW(HWND(host_raw as *mut _), WM_PIN_CMD, WPARAM(0), LPARAM(0));
                    if quit {
                        break;
                    }
                }
            })
            .ok();

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, HWND::default(), 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        *HOST_HWND.lock() = 0;
    }
}

unsafe extern "system" fn pin_host_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_PIN_CMD {
        let cmds: Vec<PinManagerCmd> = {
            let mut q = PENDING_CMDS.lock();
            std::mem::take(&mut *q)
        };
        for cmd in cmds {
            match cmd {
                PinManagerCmd::Spawn {
                    width,
                    height,
                    bgra,
                    anchor_x,
                    anchor_y,
                    cfg,
                } => {
                    create_pin_window(width, height, bgra, anchor_x, anchor_y, cfg);
                }
                PinManagerCmd::ToggleAll => {
                    let hide = {
                        let mut h = ALL_HIDDEN.lock();
                        *h = !*h;
                        *h
                    };
                    let hwnds = PIN_REGISTRY.lock().clone();
                    for raw in hwnds {
                        let h = HWND(raw as *mut _);
                        let _ = ShowWindow(h, if hide { SW_HIDE } else { SW_SHOWNOACTIVATE });
                        if let Some(st) = pin_state_mut(h) {
                            st.hidden = hide;
                            sync_pass_pill(st);
                        }
                    }
                }
                PinManagerCmd::TogglePassthroughActive => {
                    let target = *LAST_ACTIVE_PIN.lock();
                    let h = if target != 0 {
                        HWND(target as *mut _)
                    } else {
                        PIN_REGISTRY
                            .lock()
                            .last()
                            .copied()
                            .map(|v| HWND(v as *mut _))
                            .unwrap_or_default()
                    };
                    if !h.0.is_null() {
                        if let Some(st) = pin_state_mut(h) {
                            set_click_through(st, !st.click_through);
                            paint_pin(st);
                        }
                    }
                }
                PinManagerCmd::DestroyAll => {
                    let hwnds = PIN_REGISTRY.lock().clone();
                    for raw in hwnds {
                        let _ = DestroyWindow(HWND(raw as *mut _));
                    }
                }
            }
        }
        return LRESULT(0);
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum PinDrag {
    None,
    MoveWin { sx: i32, sy: i32, wx: i32, wy: i32 },
    PanThumb { sx: f32, sy: f32, ox: f32, oy: f32 },
    TextSel { sx: f32, sy: f32 },
    Annotate { sx: f32, sy: f32 },
}

struct PinState {
    hwnd: HWND,
    pass_pill_hwnd: HWND,
    cfg: ScreenshotCfg,
    surface: Option<LayeredSurface>,
    pill_surface: Option<LayeredSurface>,
    win_x: i32,
    win_y: i32,
    orig_w: u32,
    orig_h: u32,
    orig_bgra: Vec<u8>,
    work_w: u32,
    work_h: u32,
    work_bgra: Vec<u8>,
    disp_bgra: Vec<u8>,
    scale: f32,
    opacity: u8,
    shadow: bool,
    topmost: bool,
    locked: bool,
    hidden: bool,
    click_through: bool,
    thumbnail_mode: bool,
    thumb_pan_x: f32,
    thumb_pan_y: f32,
    title: Option<String>,
    group: String,
    grayscale: bool,
    invert: bool,
    brightness_pct: i32,
    text_select_mode: bool,
    ocr_lang: Option<String>,
    ocr_words: Vec<OcrWordBox>,
    ocr_selected: HashSet<usize>,
    ocr_sel_rect: Option<RectF>,
    ocr_pending: bool,
    annotate_mode: bool,
    hide_annotations: bool,
    tool: ToolKind,
    color_hex: String,
    color: Rgba,
    stroke_w: i32,
    annotations: Vec<Annotation>,
    draft: Option<Annotation>,
    annot_btns: Vec<(String, RectF)>,
    drag: PinDrag,
    pill_btns: Vec<(String, RectF)>,
}

impl PinState {
    fn shadow_pad(&self) -> f32 {
        if self.shadow {
            10.0
        } else {
            2.0
        }
    }

    fn title_h(&self) -> f32 {
        if self.title.is_some() {
            24.0
        } else {
            0.0
        }
    }

    fn annot_bar_h(&self) -> f32 {
        if self.annotate_mode {
            34.0
        } else {
            0.0
        }
    }

    fn content_size(&self) -> (f32, f32) {
        if self.thumbnail_mode {
            let tw = (self.work_w as f32 * self.scale).clamp(110.0, 220.0);
            let th = (self.work_h as f32 * self.scale).clamp(86.0, 156.0);
            (tw.round(), th.round())
        } else {
            let cw = ((self.work_w as f32) * self.scale).round().max(24.0);
            let ch = ((self.work_h as f32) * self.scale).round().max(24.0);
            (cw, ch)
        }
    }

    fn window_size(&self) -> (i32, i32) {
        let pad = self.shadow_pad();
        let (cw, ch) = self.content_size();
        let min_w = if self.annotate_mode { cw.max(430.0) } else { cw };
        let w = (min_w + pad * 2.0).ceil() as i32;
        let h = (ch + self.title_h() + self.annot_bar_h() + pad * 2.0).ceil() as i32;
        (w.max(32), h.max(32))
    }

    fn rebuild_display_pixels(&mut self) {
        self.disp_bgra = screenshot::apply_pin_effects(
            &self.work_bgra,
            self.grayscale,
            self.invert,
            self.brightness_pct,
        );
    }

    fn export_flattened_bgra(&self) -> (u32, u32, Vec<u8>) {
        let mut out = self.disp_bgra.clone();
        if !self.hide_annotations && !self.annotations.is_empty() {
            for ann in &self.annotations {
                if let Annotation::Mosaic { x0, y0, x1, y1, block } = ann {
                    let blk = (*block).clamp(4, 40) as u32;
                    let rx0 = x0.min(*x1).max(0.0) as u32;
                    let ry0 = y0.min(*y1).max(0.0) as u32;
                    let rx1 = (x0.max(*x1).max(0.0) as u32).min(self.work_w);
                    let ry1 = (y0.max(*y1).max(0.0) as u32).min(self.work_h);
                    let mut by = ry0;
                    while by < ry1 {
                        let bh = (ry1 - by).min(blk);
                        let mut bx = rx0;
                        while bx < rx1 {
                            let bw = (rx1 - bx).min(blk);
                            let (mut sb, mut sg, mut sr, mut cnt) = (0u64, 0u64, 0u64, 0u64);
                            for py in by..by + bh {
                                for px in bx..bx + bw {
                                    let i = ((py * self.work_w + px) * 4) as usize;
                                    sb += out[i] as u64;
                                    sg += out[i + 1] as u64;
                                    sr += out[i + 2] as u64;
                                    cnt += 1;
                                }
                            }
                            if cnt > 0 {
                                let (ab, ag, ar) = ((sb / cnt) as u8, (sg / cnt) as u8, (sr / cnt) as u8);
                                for py in by..by + bh {
                                    for px in bx..bx + bw {
                                        let i = ((py * self.work_w + px) * 4) as usize;
                                        out[i] = ab;
                                        out[i + 1] = ag;
                                        out[i + 2] = ar;
                                    }
                                }
                            }
                            bx += blk;
                        }
                        by += blk;
                    }
                }
            }
            if self.annotations.iter().any(|a| !matches!(a, Annotation::Mosaic { .. })) {
                if let Ok(surf) = LayeredSurface::new(self.work_w as i32, self.work_h as i32) {
                    if let Ok(rt) = surf.begin_draw() {
                        let p = Painter::new(&rt);
                        p.draw_bgra_bitmap(0.0, 0.0, self.work_w as f32, self.work_h as f32, self.work_w, self.work_h, &out, 1.0);
                        for ann in &self.annotations {
                            if !matches!(ann, Annotation::Mosaic { .. }) {
                                draw_annotation(&p, ann, 0.0, 0.0);
                            }
                        }
                        if let Ok(mut px) = surf.end_and_copy_bgra() {
                            for chunk in px.chunks_exact_mut(4) {
                                chunk[3] = 255;
                            }
                            out = px;
                        }
                    }
                } else {
                    rasterize_annotations_into_bgra(
                        &self.annotations,
                        0.0,
                        0.0,
                        self.work_w,
                        self.work_h,
                        &mut out,
                    );
                }
            }
        }
        (self.work_w, self.work_h, out)
    }
}

unsafe fn pin_state_mut<'a>(hwnd: HWND) -> Option<&'a mut PinState> {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut PinState;
    if ptr.is_null() {
        None
    } else {
        Some(&mut *ptr)
    }
}

fn create_pin_window(
    width: u32,
    height: u32,
    bgra: Vec<u8>,
    anchor_x: i32,
    anchor_y: i32,
    cfg: ScreenshotCfg,
) {
    unsafe {
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let cls = do_core::native::to_wide("DesktopAssistantPinWnd");
        let color = Rgba::from_hex(&cfg.annot_color).unwrap_or(Rgba::rgb(0xE5, 0x39, 0x35));
        let shadow = cfg.pin_default_shadow;
        let topmost = cfg.pin_default_topmost;
        let disp_bgra = bgra.clone();
        let orig_bgra = bgra.clone();

        let state = Box::new(PinState {
            hwnd: HWND::default(),
            pass_pill_hwnd: HWND::default(),
            cfg: cfg.clone(),
            surface: None,
            pill_surface: None,
            win_x: anchor_x - if shadow { 10 } else { 2 },
            win_y: anchor_y - if shadow { 10 } else { 2 },
            orig_w: width,
            orig_h: height,
            orig_bgra,
            work_w: width,
            work_h: height,
            work_bgra: bgra,
            disp_bgra,
            scale: 1.0,
            opacity: 255,
            shadow,
            topmost,
            locked: false,
            hidden: false,
            click_through: false,
            thumbnail_mode: false,
            thumb_pan_x: 0.0,
            thumb_pan_y: 0.0,
            title: None,
            group: ACTIVE_GROUP.lock().clone(),
            grayscale: false,
            invert: false,
            brightness_pct: 0,
            text_select_mode: false,
            ocr_lang: None,
            ocr_words: Vec::new(),
            ocr_selected: HashSet::new(),
            ocr_sel_rect: None,
            ocr_pending: false,
            annotate_mode: false,
            hide_annotations: false,
            tool: ToolKind::Rect,
            color_hex: cfg.annot_color.clone(),
            color,
            stroke_w: cfg.annot_width.clamp(1, 12),
            annotations: Vec::new(),
            draft: None,
            annot_btns: Vec::new(),
            drag: PinDrag::None,
            pill_btns: Vec::new(),
        });

        let (ww, wh) = state.window_size();
        let raw_ptr = Box::into_raw(state);
        let mut ex = WS_EX_LAYERED | WS_EX_TOOLWINDOW;
        if topmost {
            ex |= WS_EX_TOPMOST;
        }
        let Ok(hwnd) = CreateWindowExW(
            ex,
            PCWSTR(cls.as_ptr()),
            PCWSTR::null(),
            WS_POPUP,
            (*raw_ptr).win_x,
            (*raw_ptr).win_y,
            ww,
            wh,
            HWND::default(),
            HMENU::default(),
            hinst,
            Some(raw_ptr as *const _),
        ) else {
            let _ = Box::from_raw(raw_ptr);
            return;
        };

        let st = &mut *raw_ptr;
        st.hwnd = hwnd;
        if let Ok(surf) = LayeredSurface::new(ww, wh) {
            st.surface = Some(surf);
        }
        PIN_REGISTRY.lock().push(hwnd.0 as isize);
        PIN_GROUPS.lock().insert(hwnd.0 as isize, st.group.clone());
        *LAST_ACTIVE_PIN.lock() = hwnd.0 as isize;

        paint_pin(st);
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
    }
}

fn paint_pin(st: &mut PinState) {
    let (ww, wh) = st.window_size();
    let mut surf = match st.surface.take() {
        Some(s) => s,
        None => match LayeredSurface::new(ww, wh) {
            Ok(s) => s,
            Err(_) => return,
        },
    };
    if surf.width() != ww || surf.height() != wh {
        let _ = surf.resize(ww, wh);
    }
    let Ok(rt) = surf.begin_draw() else {
        st.surface = Some(surf);
        return;
    };
    let p = Painter::new(&rt);
    let pad = st.shadow_pad();
    let title_h = st.title_h();
    let (cw, ch) = st.content_size();

    let card_x = pad;
    let card_y = pad;
    let card_w = cw;
    let card_h = ch + title_h;

    if st.shadow {
        for (expand, a) in [(8.0f32, 16u8), (5.0, 26), (2.5, 42)] {
            p.fill_rounded_rect(
                card_x - expand * 0.5,
                card_y - expand * 0.2,
                card_w + expand,
                card_h + expand,
                7.0,
                Rgba::argb(a, 0, 0, 0),
            );
        }
    }

    if let Some(ref title) = st.title {
        p.fill_rounded_rect(card_x, card_y, card_w, title_h + 4.0, 5.0, Rgba::argb(236, 28, 33, 44));
        p.draw_text(
            title,
            card_x + 8.0,
            card_y,
            (card_w - 16.0).max(20.0),
            title_h,
            11.5,
            FontWeight::SemiBold,
            Rgba::rgb(240, 244, 250),
            TextAlign::Left,
            true,
            false,
        );
    }

    let img_y = card_y + title_h;
    let eff_alpha = if st.click_through {
        ((st.opacity as f32 / 255.0) * 0.65).clamp(0.12, 0.78)
    } else {
        (st.opacity as f32 / 255.0).clamp(0.1, 1.0)
    };

    if st.thumbnail_mode {
        p.push_clip(card_x, img_y, cw, ch);
        let full_w = (st.work_w as f32) * st.scale;
        let full_h = (st.work_h as f32) * st.scale;
        let max_px = (full_w - cw).max(0.0);
        let max_py = (full_h - ch).max(0.0);
        st.thumb_pan_x = st.thumb_pan_x.clamp(0.0, max_px);
        st.thumb_pan_y = st.thumb_pan_y.clamp(0.0, max_py);
        p.draw_bgra_bitmap(
            card_x - st.thumb_pan_x,
            img_y - st.thumb_pan_y,
            full_w,
            full_h,
            st.work_w,
            st.work_h,
            &st.disp_bgra,
            eff_alpha,
        );
        p.pop_clip();
    } else {
        p.draw_bgra_bitmap(card_x, img_y, cw, ch, st.work_w, st.work_h, &st.disp_bgra, eff_alpha);

        // Annotations scaled inside pin image
        if !st.hide_annotations && (!st.annotations.is_empty() || st.draft.is_some()) {
            p.push_clip(card_x, img_y, cw, ch);
            let scale_ann = |ann: &Annotation| -> Annotation { scale_annotation(ann, st.scale) };
            for ann in &st.annotations {
                let scaled = scale_ann(ann);
                draw_annotation_live_buf(
                    &p,
                    st.work_w,
                    st.work_h,
                    &st.disp_bgra,
                    card_x,
                    img_y,
                    &scaled,
                    card_x,
                    img_y,
                );
            }
            if let Some(ref d) = st.draft {
                let scaled = scale_ann(d);
                draw_annotation_live_buf(
                    &p,
                    st.work_w,
                    st.work_h,
                    &st.disp_bgra,
                    card_x,
                    img_y,
                    &scaled,
                    card_x,
                    img_y,
                );
            }
            p.pop_clip();
        }

        // OCR selectable word highlights
        if st.text_select_mode {
            for (idx, wb) in st.ocr_words.iter().enumerate() {
                let rx = card_x + wb.x * st.scale;
                let ry = img_y + wb.y * st.scale;
                let rw = wb.w * st.scale;
                let rh = wb.h * st.scale;
                if st.ocr_selected.contains(&idx) {
                    p.fill_rect(rx, ry, rw, rh, Rgba::argb(115, 37, 99, 235));
                } else {
                    p.fill_rect(rx, ry, rw, rh, Rgba::argb(22, 59, 130, 246));
                }
            }
            if let Some(sr) = st.ocr_sel_rect {
                p.stroke_rounded_rect(sr.x, sr.y, sr.w, sr.h, 2.0, Rgba::rgb(59, 130, 246), 1.2, false);
            }
        }
    }

    // Crisp rim border
    let rim_col = if st.click_through {
        Rgba::argb(235, 34, 197, 94)
    } else if st.annotate_mode {
        Rgba::argb(225, 59, 130, 246)
    } else if st.locked {
        Rgba::argb(200, 245, 158, 11)
    } else {
        Rgba::argb(110, 255, 255, 255)
    };
    let rim_w = if st.click_through || st.annotate_mode { 2.0 } else { 1.0 };
    p.stroke_rounded_rect(card_x, card_y, card_w, card_h, 3.0, rim_col, rim_w, false);

    // Compact annotation toolbar below card when `annotate_mode`
    st.annot_btns.clear();
    if st.annotate_mode {
        let bar_y = card_y + card_h + 4.0;
        let bar_w = (ww as f32 - pad * 2.0).max(400.0);
        p.fill_rounded_rect(card_x, bar_y, bar_w, 28.0, 6.0, Rgba::argb(236, 22, 26, 36));
        p.stroke_rounded_rect(card_x, bar_y, bar_w, 28.0, 6.0, Rgba::argb(90, 255, 255, 255), 1.0, false);

        let mut tx = card_x + 6.0;
        for &(cmd, lbl, tk) in &[
            ("rect", "框", ToolKind::Rect),
            ("ellipse", "圆", ToolKind::Ellipse),
            ("arrow", "箭", ToolKind::Arrow),
            ("brush", "笔", ToolKind::Brush),
            ("high", "光", ToolKind::Highlighter),
            ("mosaic", "码", ToolKind::Mosaic),
        ] {
            let rc = RectF::new(tx, bar_y + 3.0, 28.0, 22.0);
            if st.tool == tk {
                p.fill_rounded_rect(rc.x, rc.y, rc.w, rc.h, 4.0, Rgba::rgb(0x2F, 0x80, 0xED));
            }
            p.draw_text(lbl, rc.x, rc.y, rc.w, rc.h, 11.0, FontWeight::Normal, Rgba::rgb(240, 244, 250), TextAlign::Center, true, false);
            st.annot_btns.push((cmd.to_string(), rc));
            tx += 31.0;
        }
        tx += 4.0;
        for &(hex, col) in ANNOT_COLORS.iter().take(6) {
            let rc = RectF::new(tx, bar_y + 6.0, 15.0, 15.0);
            p.fill_rounded_rect(rc.x, rc.y, rc.w, rc.h, 3.0, col);
            if st.color_hex.eq_ignore_ascii_case(hex) {
                p.stroke_rounded_rect(rc.x - 1.5, rc.y - 1.5, rc.w + 3.0, rc.h + 3.0, 4.0, Rgba::rgb(255, 255, 255), 1.5, false);
            }
            st.annot_btns.push((format!("col:{}", hex), rc));
            tx += 19.0;
        }
        for (cmd, lbl, bw) in [("undo", "撤", 28.0), ("done", "完成", 42.0)] {
            let rc = RectF::new(tx, bar_y + 3.0, bw, 22.0);
            if cmd == "done" {
                p.fill_rounded_rect(rc.x, rc.y, rc.w, rc.h, 4.0, Rgba::rgb(0x1E, 0x9E, 0x62));
            }
            p.draw_text(lbl, rc.x, rc.y, rc.w, rc.h, 11.0, FontWeight::SemiBold, Rgba::rgb(242, 246, 252), TextAlign::Center, true, false);
            st.annot_btns.push((cmd.to_string(), rc));
            tx += bw + 4.0;
        }
    }

    let _ = surf.end_and_present(st.hwnd, st.win_x, st.win_y);
    st.surface = Some(surf);
    sync_pass_pill(st);
}

fn scale_annotation(ann: &Annotation, s: f32) -> Annotation {
    match ann.clone() {
        Annotation::Rect { x0, y0, x1, y1, color, width } => Annotation::Rect {
            x0: x0 * s,
            y0: y0 * s,
            x1: x1 * s,
            y1: y1 * s,
            color,
            width: (width * s).max(1.0),
        },
        Annotation::Ellipse { x0, y0, x1, y1, color, width } => Annotation::Ellipse {
            x0: x0 * s,
            y0: y0 * s,
            x1: x1 * s,
            y1: y1 * s,
            color,
            width: (width * s).max(1.0),
        },
        Annotation::Arrow { x0, y0, x1, y1, color, width } => Annotation::Arrow {
            x0: x0 * s,
            y0: y0 * s,
            x1: x1 * s,
            y1: y1 * s,
            color,
            width: (width * s).max(1.0),
        },
        Annotation::Stroke { pts, color, width, highlighter } => Annotation::Stroke {
            pts: pts.into_iter().map(|(x, y)| (x * s, y * s)).collect(),
            color,
            width: (width * s).max(1.0),
            highlighter,
        },
        Annotation::Text { x, y, text, color, size } => Annotation::Text {
            x: x * s,
            y: y * s,
            text,
            color,
            size: (size * s).max(10.0),
        },
        Annotation::Mosaic { x0, y0, x1, y1, block } => Annotation::Mosaic {
            x0: x0 * s,
            y0: y0 * s,
            x1: x1 * s,
            y1: y1 * s,
            block,
        },
    }
}

fn sync_pass_pill(st: &mut PinState) {
    unsafe {
        if !st.click_through || st.hidden {
            if !st.pass_pill_hwnd.0.is_null() {
                let _ = ShowWindow(st.pass_pill_hwnd, SW_HIDE);
            }
            return;
        }
        if st.pass_pill_hwnd.0.is_null() {
            let hinst = GetModuleHandleW(None).unwrap_or_default();
            let cls = do_core::native::to_wide("DesktopAssistantPinPassPill");
            if let Ok(hw) = CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
                PCWSTR(cls.as_ptr()),
                PCWSTR::null(),
                WS_POPUP,
                st.win_x,
                (st.win_y - 30).max(4),
                172,
                28,
                HWND::default(),
                HMENU::default(),
                hinst,
                Some(st.hwnd.0 as *const _),
            ) {
                st.pass_pill_hwnd = hw;
                st.pill_surface = LayeredSurface::new(172, 28).ok();
            }
        }
        if st.pass_pill_hwnd.0.is_null() {
            return;
        }
        let px = st.win_x + st.shadow_pad() as i32;
        let py = (st.win_y - 26).max(4);
        if let Some(ref mut ps) = st.pill_surface {
            if let Ok(rt) = ps.begin_draw() {
                let p = Painter::new(&rt);
                p.fill_rounded_rect(0.0, 0.0, 172.0, 28.0, 6.0, Rgba::argb(236, 20, 30, 26));
                p.stroke_rounded_rect(0.5, 0.5, 171.0, 27.0, 6.0, Rgba::argb(220, 34, 197, 94), 1.2, false);
                st.pill_btns.clear();
                let b1 = RectF::new(4.0, 3.0, 74.0, 22.0);
                let b2 = RectF::new(82.0, 3.0, 86.0, 22.0);
                p.fill_rounded_rect(b2.x, b2.y, b2.w, b2.h, 4.0, Rgba::rgb(22, 163, 74));
                let pct = ((st.opacity as f32 / 255.0) * 100.0).round() as i32;
                p.draw_text(&format!("透明 {}%", pct), b1.x, b1.y, b1.w, b1.h, 10.5, FontWeight::Normal, Rgba::rgb(226, 240, 232), TextAlign::Center, true, false);
                p.draw_text("退出穿透", b2.x, b2.y, b2.w, b2.h, 10.5, FontWeight::SemiBold, Rgba::rgb(255, 255, 255), TextAlign::Center, true, false);
                st.pill_btns.push(("opacity".into(), b1));
                st.pill_btns.push(("exit_pass".into(), b2));
                let _ = ps.end_and_present(st.pass_pill_hwnd, px, py);
            }
        }
        let _ = ShowWindow(st.pass_pill_hwnd, SW_SHOWNOACTIVATE);
    }
}

fn set_click_through(st: &mut PinState, enabled: bool) {
    st.click_through = enabled;
    unsafe {
        let mut ex = GetWindowLongPtrW(st.hwnd, GWL_EXSTYLE) as u32;
        if enabled {
            ex |= WS_EX_TRANSPARENT.0;
        } else {
            ex &= !WS_EX_TRANSPARENT.0;
        }
        SetWindowLongPtrW(st.hwnd, GWL_EXSTYLE, ex as isize);
    }
}

fn set_topmost(st: &mut PinState, topmost: bool) {
    st.topmost = topmost;
    unsafe {
        let after = if topmost { HWND_TOPMOST } else { HWND_NOTOPMOST };
        let _ = SetWindowPos(st.hwnd, after, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
    }
}

fn trigger_pin_ocr_async(st: &mut PinState) {
    if st.ocr_pending {
        return;
    }
    st.ocr_pending = true;
    let hwnd_raw = st.hwnd.0 as isize;
    let (w, h, bgra) = st.export_flattened_bgra();
    let lang = st.ocr_lang.clone();
    std::thread::spawn(move || {
        let res = screenshot::recognize_bgra_layout(w, h, &bgra, lang.as_deref());
        let boxed = Box::into_raw(Box::new(res));
        unsafe {
            let _ = PostMessageW(HWND(hwnd_raw as *mut _), WM_PIN_OCR_DONE, WPARAM(0), LPARAM(boxed as isize));
        }
    });
}

fn show_pin_context_menu(st: &mut PinState, sx: i32, sy: i32) {
    // Build language submenu dynamically from installed OCR packs
    let langs = screenshot::available_ocr_languages();
    let mut lang_entries = vec![MenuEntry::checked(
        1110,
        tr("自动检测", "Auto"),
        st.ocr_lang.is_none(),
    )];
    for (idx, (tag, name)) in langs.iter().take(12).enumerate() {
        lang_entries.push(MenuEntry::checked(
            1111 + idx as u32,
            format!("{} ({})", name, tag),
            st.ocr_lang.as_deref() == Some(tag.as_str()),
        ));
    }

    // Build group submenu with counts like "默认分组 1/1"
    let all_hwnds = PIN_REGISTRY.lock().clone();
    let grp_map = PIN_GROUPS.lock().clone();
    let mut group_counts: HashMap<String, usize> = HashMap::new();
    for raw in &all_hwnds {
        let g = grp_map.get(raw).cloned().unwrap_or_else(|| "默认分组".to_string());
        *group_counts.entry(g).or_insert(0) += 1;
    }
    group_counts.entry("默认分组".to_string()).or_insert(0);
    let mut group_names: Vec<String> = group_counts.keys().cloned().collect();
    group_names.sort();
    let total_pins = all_hwnds.len().max(1);
    let mut group_entries: Vec<MenuEntry> = group_names
        .iter()
        .enumerate()
        .take(20)
        .map(|(i, g)| {
            let c = group_counts.get(g).copied().unwrap_or(0);
            MenuEntry::checked(
                2000 + i as u32,
                format!("{}   {}/{}", g, c, total_pins),
                st.group == *g,
            )
        })
        .collect();
    group_entries.push(MenuEntry::sep());
    group_entries.push(MenuEntry::item(2099, tr("移动到新组\tG", "Move to New Group\tG")));

    let cur_pct = ((st.opacity as f32 / 255.0) * 100.0).round() as i32;
    let opacity_sub = [100, 90, 80, 70, 60, 50, 30, 10]
        .iter()
        .enumerate()
        .map(|(i, &pct)| MenuEntry::checked(1210 + i as u32, format!("{}%", pct), (cur_pct - pct).abs() <= 5))
        .collect();

    let entries = vec![
        MenuEntry::checked(1001, tr("文本选择\tE", "Text Select\tE"), st.text_select_mode),
        MenuEntry::submenu(
            tr("识别", "Recognize"),
            vec![
                MenuEntry::item(1101, tr("复制所有文本\tShift+C", "Copy All Text\tShift+C")),
                MenuEntry::submenu(tr("识别语言", "OCR Language"), lang_entries),
                MenuEntry::item(1102, tr("文档识别\tShift+E", "Document OCR\tShift+E")),
                MenuEntry::item(1103, tr("表格识别\tShift+Q", "Table OCR\tShift+Q")),
                MenuEntry::item(1104, tr("公式识别\tShift+F", "Formula OCR\tShift+F")),
                MenuEntry::item(1105, tr("二维码识别\tShift+D", "Scan QR Code\tShift+D")),
            ],
        ),
        MenuEntry::sep(),
        MenuEntry::submenu(
            tr("图像处理", "Image Processing"),
            vec![
                MenuEntry::item(1201, tr("向右旋转\t1", "Rotate Right 90°\t1")),
                MenuEntry::item(1202, tr("向左旋转\t2", "Rotate Left 90°\t2")),
                MenuEntry::item(1203, tr("水平翻转\t3", "Flip Horizontal\t3")),
                MenuEntry::item(1204, tr("垂直翻转\t4", "Flip Vertical\t4")),
                MenuEntry::checked(1205, tr("灰度化\t5", "Grayscale\t5"), st.grayscale),
                MenuEntry::checked(1206, tr("反色\t6", "Invert Colors\t6"), st.invert),
                MenuEntry::submenu(tr("不透明度", "Opacity"), opacity_sub),
                MenuEntry::submenu(
                    tr("调整亮度", "Brightness"),
                    vec![
                        MenuEntry::item(1207, tr("增加 10%\t7", "Increase 10%\t7")),
                        MenuEntry::item(1208, tr("减少 10%\t8", "Decrease 10%\t8")),
                    ],
                ),
                MenuEntry::item(1209, tr("重置所有处理\t0", "Reset Effects\t0")),
            ],
        ),
        MenuEntry::item(1301, tr("复制图像\tCtrl+C", "Copy Image\tCtrl+C")),
        MenuEntry::item(1302, tr("保存图像\tCtrl+S", "Save Image\tCtrl+S")),
        MenuEntry::sep(),
        MenuEntry::item(1401, tr("打开拼图窗口\tAlt+D", "Open Collage / Stitch\tAlt+D")),
        MenuEntry::checked(1402, tr("标注\t空格", "Annotate\tSpace"), st.annotate_mode),
        MenuEntry::checked(1403, tr("隐藏标注\tH", "Hide Annotations\tH"), st.hide_annotations),
        MenuEntry::checked(1404, tr("鼠标穿透", "Mouse Click-Through"), st.click_through),
        MenuEntry::checked(1405, tr("窗口阴影\tY", "Window Shadow\tY"), st.shadow),
        MenuEntry::checked(1406, tr("窗口置顶\tT", "Always on Top\tT"), st.topmost),
        MenuEntry::item(1407, tr("隐藏其他贴图\tV", "Hide Other Pins\tV")),
        MenuEntry::item(1408, tr("隐藏选中贴图\tB", "Hide This Pin\tB")),
        MenuEntry::item(1409, tr("显示全部贴图", "Show All Pins")),
        MenuEntry::sep(),
        MenuEntry::submenu(tr("移动到贴图组", "Move to Group"), group_entries),
        MenuEntry::checked(1501, tr("缩略图模式\tR", "Thumbnail Mode\tR"), st.thumbnail_mode),
        MenuEntry::item(1502, tr("设置标题\tF2", "Set Title\tF2")),
        MenuEntry::checked(1503, tr("锁定\tL", "Lock\tL"), st.locked),
        MenuEntry::item(1504, tr("关闭\tEsc", "Close\tEsc")),
        MenuEntry::item(1505, tr("销毁\tShift+Esc", "Destroy\tShift+Esc")),
    ];

    if let Some(cmd) = show_popup_menu(st.hwnd, sx, sy, &entries) {
        execute_pin_command(st, cmd, &langs, &group_names);
    }
}

fn execute_pin_command(
    st: &mut PinState,
    cmd: u32,
    langs: &[(String, String)],
    group_names: &[String],
) {
    match cmd {
        1001 => {
            st.text_select_mode = !st.text_select_mode;
            if st.text_select_mode && st.ocr_words.is_empty() {
                trigger_pin_ocr_async(st);
            } else {
                st.ocr_selected.clear();
                st.ocr_sel_rect = None;
            }
            paint_pin(st);
        }
        1101 | 1102 | 1103 | 1104 => {
            let (w, h, bgra) = st.export_flattened_bgra();
            match screenshot::recognize_bgra_layout(w, h, &bgra, st.ocr_lang.as_deref()) {
                Ok((plain, _boxes, table)) => {
                    let out = if cmd == 1103 { table } else { plain };
                    if out.trim().is_empty() {
                        dialogs::msg_info(tr("识别结果", "OCR Result"), tr("图片内未检测到可识别的文字。", "No recognizable text found."));
                    } else if cmd == 1101 {
                        let _ = screenshot::copy_text_to_clipboard(&out);
                    } else {
                        dialogs::show_text_result_dialog(tr("识别结果", "OCR Result"), &out);
                    }
                }
                Err(screenshot::OcrError::LanguageMissing) => {
                    if dialogs::ask_yes_no(
                        tr("缺少系统 OCR 语言包", "Missing Windows OCR Language Pack"),
                        tr("是否打开 Windows 语言设置安装 OCR 语言包？", "Open Windows Language settings to install an OCR language pack?"),
                    ) {
                        screenshot::open_language_settings();
                    }
                }
                Err(screenshot::OcrError::Failed(e)) => dialogs::msg_warn(tr("识别失败", "OCR Failed"), &e),
            }
        }
        1105 => {
            let (w, h, bgra) = st.export_flattened_bgra();
            let codes = screenshot::decode_qr_from_bgra(w, h, &bgra);
            if codes.is_empty() {
                dialogs::msg_info(tr("二维码识别", "QR Code"), tr("图片中未识别到二维码。", "No QR code detected in this pinned image."));
            } else {
                let joined = codes.join("\r\n");
                let _ = screenshot::copy_text_to_clipboard(&joined);
                dialogs::show_text_result_dialog(tr("二维码识别结果（已复制）", "QR Code Result (Copied)"), &joined);
            }
        }
        1110 => {
            st.ocr_lang = None;
            st.ocr_words.clear();
            if st.text_select_mode {
                trigger_pin_ocr_async(st);
            }
        }
        c if (1111..1199).contains(&c) => {
            if let Some((tag, _)) = langs.get((c - 1111) as usize) {
                st.ocr_lang = Some(tag.clone());
                st.ocr_words.clear();
                if st.text_select_mode {
                    trigger_pin_ocr_async(st);
                }
            }
        }
        1201 => {
            let (nw, nh, buf) = screenshot::rotate_bgra_cw(st.work_w, st.work_h, &st.work_bgra);
            st.work_w = nw;
            st.work_h = nh;
            st.work_bgra = buf;
            st.rebuild_display_pixels();
            paint_pin(st);
        }
        1202 => {
            let (nw, nh, buf) = screenshot::rotate_bgra_ccw(st.work_w, st.work_h, &st.work_bgra);
            st.work_w = nw;
            st.work_h = nh;
            st.work_bgra = buf;
            st.rebuild_display_pixels();
            paint_pin(st);
        }
        1203 => {
            st.work_bgra = screenshot::flip_bgra_h(st.work_w, st.work_h, &st.work_bgra);
            st.rebuild_display_pixels();
            paint_pin(st);
        }
        1204 => {
            st.work_bgra = screenshot::flip_bgra_v(st.work_w, st.work_h, &st.work_bgra);
            st.rebuild_display_pixels();
            paint_pin(st);
        }
        1205 => {
            st.grayscale = !st.grayscale;
            st.rebuild_display_pixels();
            paint_pin(st);
        }
        1206 => {
            st.invert = !st.invert;
            st.rebuild_display_pixels();
            paint_pin(st);
        }
        1207 => {
            st.brightness_pct = (st.brightness_pct + 10).min(100);
            st.rebuild_display_pixels();
            paint_pin(st);
        }
        1208 => {
            st.brightness_pct = (st.brightness_pct - 10).max(-80);
            st.rebuild_display_pixels();
            paint_pin(st);
        }
        1209 => {
            st.work_w = st.orig_w;
            st.work_h = st.orig_h;
            st.work_bgra = st.orig_bgra.clone();
            st.grayscale = false;
            st.invert = false;
            st.brightness_pct = 0;
            st.opacity = 255;
            st.rebuild_display_pixels();
            paint_pin(st);
        }
        c if (1210..=1217).contains(&c) => {
            let pct = [100, 90, 80, 70, 60, 50, 30, 10][(c - 1210) as usize];
            st.opacity = ((pct as f32 / 100.0) * 255.0).round().clamp(25.0, 255.0) as u8;
            paint_pin(st);
        }
        1301 => {
            let (w, h, bgra) = st.export_flattened_bgra();
            let _ = screenshot::copy_bgra_to_clipboard(w, h, &bgra);
        }
        1302 => {
            let (w, h, bgra) = st.export_flattened_bgra();
            let def = screenshot::preview_name(&st.cfg);
            let is_jpg = screenshot::is_jpeg(&st.cfg.format);
            if let Some(path) = dialogs::save_file_dialog(tr("保存贴图图像", "Save Pinned Image"), &def, is_jpg) {
                let fmt = path.extension().and_then(|e| e.to_str()).unwrap_or(&st.cfg.format);
                if let Ok(bytes) = screenshot::encode_bgra(w, h, &bgra, fmt, st.cfg.jpg_quality) {
                    let _ = std::fs::write(&path, bytes);
                }
            }
        }
        1401 => {
            // Stitch all visible pins in the current group horizontally or vertically
            let hwnds = PIN_REGISTRY.lock().clone();
            let mut imgs: Vec<(u32, u32, Vec<u8>)> = Vec::new();
            for raw in hwnds {
                unsafe {
                    if let Some(other) = pin_state_mut(HWND(raw as *mut _)) {
                        if other.group == st.group && !other.hidden {
                            imgs.push(other.export_flattened_bgra());
                        }
                    }
                }
            }
            if imgs.len() < 2 {
                dialogs::msg_info(
                    tr("拼图", "Collage / Stitch"),
                    tr("当前贴图组内不足 2 张可见贴图。\n先多贴几张图到同一分组即可一键拼接！", "Need at least 2 visible pins in this group to stitch."),
                );
            } else {
                let horizontal = dialogs::ask_yes_no(
                    tr("拼图排列方向", "Collage Direction"),
                    tr("「是」= 横向左右拼图\n「否」= 纵向上下拼图", "Yes = Stitch Horizontally\nNo = Stitch Vertically"),
                );
                if let Some((sw, sh, sbuf)) = screenshot::stitch_pin_images(&imgs, horizontal, 8) {
                    spawn_pin(sw, sh, sbuf, st.win_x + 28, st.win_y + 28, st.cfg.clone());
                }
            }
        }
        1402 => {
            st.annotate_mode = !st.annotate_mode;
            if st.annotate_mode {
                st.text_select_mode = false;
                st.hide_annotations = false;
            }
            paint_pin(st);
        }
        1403 => {
            st.hide_annotations = !st.hide_annotations;
            paint_pin(st);
        }
        1404 => {
            set_click_through(st, !st.click_through);
            paint_pin(st);
        }
        1405 => {
            st.shadow = !st.shadow;
            paint_pin(st);
        }
        1406 => {
            set_topmost(st, !st.topmost);
            paint_pin(st);
        }
        1407 => {
            let my = st.hwnd.0 as isize;
            for raw in PIN_REGISTRY.lock().clone() {
                if raw != my {
                    unsafe {
                        let h = HWND(raw as *mut _);
                        let _ = ShowWindow(h, SW_HIDE);
                        if let Some(other) = pin_state_mut(h) {
                            other.hidden = true;
                            sync_pass_pill(other);
                        }
                    }
                }
            }
        }
        1408 | 1504 => {
            st.hidden = true;
            unsafe {
                let _ = ShowWindow(st.hwnd, SW_HIDE);
            }
            sync_pass_pill(st);
        }
        1409 => {
            *ALL_HIDDEN.lock() = false;
            for raw in PIN_REGISTRY.lock().clone() {
                unsafe {
                    let h = HWND(raw as *mut _);
                    let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
                    if let Some(other) = pin_state_mut(h) {
                        other.hidden = false;
                        sync_pass_pill(other);
                    }
                }
            }
        }
        c if (2000..2099).contains(&c) => {
            if let Some(g) = group_names.get((c - 2000) as usize) {
                st.group = g.clone();
                PIN_GROUPS.lock().insert(st.hwnd.0 as isize, g.clone());
            }
        }
        2099 => {
            if let Some(name) = dialogs::prompt_input(tr("移动到新贴图组", "Move to New Group"), tr("输入新分组名称：", "Enter group name:"), "", false) {
                let clean = name.trim().to_string();
                if !clean.is_empty() {
                    st.group = clean.clone();
                    PIN_GROUPS.lock().insert(st.hwnd.0 as isize, clean);
                }
            }
        }
        1501 => {
            st.thumbnail_mode = !st.thumbnail_mode;
            paint_pin(st);
        }
        1502 => {
            let cur = st.title.clone().unwrap_or_default();
            if let Some(t) = dialogs::prompt_input(tr("设置贴图标题", "Set Pin Title"), tr("输入标题（留空可取消标题栏）：", "Title (leave empty to hide bar):"), &cur, false) {
                let clean = t.trim().to_string();
                st.title = if clean.is_empty() { None } else { Some(clean) };
                paint_pin(st);
            }
        }
        1503 => {
            st.locked = !st.locked;
            paint_pin(st);
        }
        1505 => unsafe {
            let _ = DestroyWindow(st.hwnd);
        },
        _ => {}
    }
}

unsafe extern "system" fn pin_wnd_proc(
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
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut PinState;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let st = &mut *ptr;

    match msg {
        WM_PIN_OCR_DONE => {
            st.ocr_pending = false;
            if lparam.0 != 0 {
                let boxed = Box::from_raw(lparam.0 as *mut Result<(String, Vec<OcrWordBox>, String), screenshot::OcrError>);
                if let Ok((_, boxes, _)) = *boxed {
                    st.ocr_words = boxes;
                    paint_pin(st);
                }
            }
            return LRESULT(0);
        }
        WM_LBUTTONDOWN => {
            *LAST_ACTIVE_PIN.lock() = hwnd.0 as isize;
            let _ = SetFocus(hwnd);
            let x = ((lparam.0 & 0xFFFF) as i16) as f32;
            let y = (((lparam.0 >> 16) & 0xFFFF) as i16) as f32;

            if st.annotate_mode {
                for (cmd, rc) in st.annot_btns.clone() {
                    if rc.contains(x, y) {
                        match cmd.as_str() {
                            "rect" => st.tool = ToolKind::Rect,
                            "ellipse" => st.tool = ToolKind::Ellipse,
                            "arrow" => st.tool = ToolKind::Arrow,
                            "brush" => st.tool = ToolKind::Brush,
                            "high" => st.tool = ToolKind::Highlighter,
                            "mosaic" => st.tool = ToolKind::Mosaic,
                            "undo" => { st.annotations.pop(); }
                            "done" => st.annotate_mode = false,
                            c if c.starts_with("col:") => {
                                let hex = &c[4..];
                                if let Some(col) = Rgba::from_hex(hex) {
                                    st.color_hex = hex.to_string();
                                    st.color = col;
                                }
                            }
                            _ => {}
                        }
                        paint_pin(st);
                        return LRESULT(0);
                    }
                }
                let pad = st.shadow_pad();
                let img_y = pad + st.title_h();
                let (cw, ch) = st.content_size();
                if RectF::new(pad, img_y, cw, ch).contains(x, y) {
                    let ix = (x - pad) / st.scale;
                    let iy = (y - img_y) / st.scale;
                    st.drag = PinDrag::Annotate { sx: ix, sy: iy };
                    if matches!(st.tool, ToolKind::Brush | ToolKind::Highlighter) {
                        st.draft = Some(Annotation::Stroke {
                            pts: vec![(ix, iy)],
                            color: st.color,
                            width: if st.tool == ToolKind::Highlighter { (st.stroke_w as f32 * 3.0).max(12.0) } else { st.stroke_w as f32 },
                            highlighter: st.tool == ToolKind::Highlighter,
                        });
                    }
                    let _ = SetCapture(hwnd);
                    return LRESULT(0);
                }
            }

            let shift = (GetKeyState(0x10) as u16 & 0x8000) != 0;
            if st.thumbnail_mode && shift {
                st.drag = PinDrag::PanThumb { sx: x, sy: y, ox: st.thumb_pan_x, oy: st.thumb_pan_y };
                let _ = SetCapture(hwnd);
                return LRESULT(0);
            }
            if st.text_select_mode {
                st.ocr_selected.clear();
                st.ocr_sel_rect = Some(RectF::new(x, y, 0.0, 0.0));
                st.drag = PinDrag::TextSel { sx: x, sy: y };
                let _ = SetCapture(hwnd);
                paint_pin(st);
                return LRESULT(0);
            }
            if !st.locked {
                let mut pt = POINT::default();
                let _ = GetCursorPos(&mut pt);
                st.drag = PinDrag::MoveWin { sx: pt.x, sy: pt.y, wx: st.win_x, wy: st.win_y };
                let _ = SetCapture(hwnd);
            }
            return LRESULT(0);
        }
        WM_MOUSEMOVE => {
            let x = ((lparam.0 & 0xFFFF) as i16) as f32;
            let y = (((lparam.0 >> 16) & 0xFFFF) as i16) as f32;
            match st.drag {
                PinDrag::MoveWin { sx, sy, wx, wy } => {
                    let mut pt = POINT::default();
                    let _ = GetCursorPos(&mut pt);
                    st.win_x = wx + (pt.x - sx);
                    st.win_y = wy + (pt.y - sy);
                    let _ = SetWindowPos(st.hwnd, HWND::default(), st.win_x, st.win_y, 0, 0, SWP_NOSIZE | SWP_NOACTIVATE | windows::Win32::UI::WindowsAndMessaging::SWP_NOZORDER);
                }
                PinDrag::PanThumb { sx, sy, ox, oy } => {
                    st.thumb_pan_x = ox - (x - sx);
                    st.thumb_pan_y = oy - (y - sy);
                    paint_pin(st);
                }
                PinDrag::TextSel { sx, sy } => {
                    let sr = RectF::new(sx.min(x), sy.min(y), (x - sx).abs(), (y - sy).abs());
                    st.ocr_sel_rect = Some(sr);
                    st.ocr_selected.clear();
                    let pad = st.shadow_pad();
                    let img_y = pad + st.title_h();
                    for (idx, wb) in st.ocr_words.iter().enumerate() {
                        let wr = RectF::new(pad + wb.x * st.scale, img_y + wb.y * st.scale, wb.w * st.scale, wb.h * st.scale);
                        if wr.x < sr.x + sr.w && wr.x + wr.w > sr.x && wr.y < sr.y + sr.h && wr.y + wr.h > sr.y {
                            st.ocr_selected.insert(idx);
                        }
                    }
                    paint_pin(st);
                }
                PinDrag::Annotate { sx, sy } => {
                    let pad = st.shadow_pad();
                    let img_y = pad + st.title_h();
                    let ix = (x - pad) / st.scale;
                    let iy = (y - img_y) / st.scale;
                    match st.tool {
                        ToolKind::Rect => st.draft = Some(Annotation::Rect { x0: sx, y0: sy, x1: ix, y1: iy, color: st.color, width: st.stroke_w as f32 }),
                        ToolKind::Ellipse => st.draft = Some(Annotation::Ellipse { x0: sx, y0: sy, x1: ix, y1: iy, color: st.color, width: st.stroke_w as f32 }),
                        ToolKind::Arrow => st.draft = Some(Annotation::Arrow { x0: sx, y0: sy, x1: ix, y1: iy, color: st.color, width: st.stroke_w as f32 }),
                        ToolKind::Mosaic => st.draft = Some(Annotation::Mosaic { x0: sx, y0: sy, x1: ix, y1: iy, block: st.cfg.mosaic_block }),
                        ToolKind::Brush | ToolKind::Highlighter => {
                            if let Some(Annotation::Stroke { ref mut pts, .. }) = st.draft {
                                pts.push((ix, iy));
                            }
                        }
                        _ => {}
                    }
                    paint_pin(st);
                }
                PinDrag::None => {}
            }
            return LRESULT(0);
        }
        WM_LBUTTONUP => {
            if !matches!(st.drag, PinDrag::None) {
                if matches!(st.drag, PinDrag::Annotate { .. }) {
                    if let Some(d) = st.draft.take() {
                        st.annotations.push(d);
                    }
                }
                st.drag = PinDrag::None;
                let _ = ReleaseCapture();
                paint_pin(st);
            }
            return LRESULT(0);
        }
        WM_LBUTTONDBLCLK => {
            let shift = (GetKeyState(0x10) as u16 & 0x8000) != 0;
            if shift {
                st.thumbnail_mode = !st.thumbnail_mode;
                paint_pin(st);
            }
            return LRESULT(0);
        }
        WM_MBUTTONDOWN => {
            if !st.locked {
                st.scale = 1.0;
                st.thumbnail_mode = false;
                paint_pin(st);
            }
            return LRESULT(0);
        }
        WM_MOUSEWHEEL => {
            if !st.locked {
                let delta = ((wparam.0 >> 16) as u16) as i16;
                let alt = (GetKeyState(0x12) as u16 & 0x8000) != 0;
                let step = if alt {
                    0.01f32
                } else {
                    (st.cfg.pin_wheel_step.clamp(1, 30) as f32) / 100.0
                };
                if delta > 0 {
                    st.scale = (st.scale + step).min(5.0);
                } else if delta < 0 {
                    st.scale = (st.scale - step).max(0.10);
                }
                paint_pin(st);
            }
            return LRESULT(0);
        }
        WM_RBUTTONUP => {
            let mut pt = POINT::default();
            let _ = GetCursorPos(&mut pt);
            show_pin_context_menu(st, pt.x, pt.y);
            return LRESULT(0);
        }
        WM_KEYDOWN => {
            let vk = wparam.0 as u32;
            let ctrl = (GetKeyState(0x11) as u16 & 0x8000) != 0;
            let shift = (GetKeyState(0x10) as u16 & 0x8000) != 0;
            let alt = (GetKeyState(0x12) as u16 & 0x8000) != 0;
            let langs = screenshot::available_ocr_languages();
            let grp_names: Vec<String> = vec!["默认分组".to_string()];

            if ctrl && vk == b'C' as u32 {
                if st.text_select_mode && !st.ocr_selected.is_empty() {
                    let mut chosen: Vec<&OcrWordBox> = st
                        .ocr_selected
                        .iter()
                        .filter_map(|&i| st.ocr_words.get(i))
                        .collect();
                    chosen.sort_by(|a, b| (a.line_idx, a.x as i32).cmp(&(b.line_idx, b.x as i32)));
                    let txt = chosen.iter().map(|w| w.text.as_str()).collect::<Vec<_>>().join(" ");
                    let _ = screenshot::copy_text_to_clipboard(&txt);
                } else {
                    execute_pin_command(st, 1301, &langs, &grp_names);
                }
                return LRESULT(0);
            }
            if ctrl && vk == b'S' as u32 {
                execute_pin_command(st, 1302, &langs, &grp_names);
                return LRESULT(0);
            }
            if alt && vk == b'D' as u32 {
                execute_pin_command(st, 1401, &langs, &grp_names);
                return LRESULT(0);
            }
            if shift {
                match vk {
                    0x1B => execute_pin_command(st, 1505, &langs, &grp_names),
                    0x43 => execute_pin_command(st, 1101, &langs, &grp_names), // Shift+C
                    0x45 => execute_pin_command(st, 1102, &langs, &grp_names), // Shift+E
                    0x51 => execute_pin_command(st, 1103, &langs, &grp_names), // Shift+Q
                    0x46 => execute_pin_command(st, 1104, &langs, &grp_names), // Shift+F
                    0x44 => execute_pin_command(st, 1105, &langs, &grp_names), // Shift+D
                    _ => {}
                }
                return LRESULT(0);
            }
            match vk {
                0x1B => execute_pin_command(st, 1504, &langs, &grp_names), // Esc
                0x20 => execute_pin_command(st, 1402, &langs, &grp_names), // Space
                0x71 => execute_pin_command(st, 1502, &langs, &grp_names), // F2
                0x45 => execute_pin_command(st, 1001, &langs, &grp_names), // E
                0x48 => execute_pin_command(st, 1403, &langs, &grp_names), // H
                0x59 => execute_pin_command(st, 1405, &langs, &grp_names), // Y
                0x54 => execute_pin_command(st, 1406, &langs, &grp_names), // T
                0x56 => execute_pin_command(st, 1407, &langs, &grp_names), // V
                0x42 => execute_pin_command(st, 1408, &langs, &grp_names), // B
                0x47 => execute_pin_command(st, 2099, &langs, &grp_names), // G
                0x52 => execute_pin_command(st, 1501, &langs, &grp_names), // R
                0x4C => execute_pin_command(st, 1503, &langs, &grp_names), // L
                0x31 => execute_pin_command(st, 1201, &langs, &grp_names), // 1
                0x32 => execute_pin_command(st, 1202, &langs, &grp_names), // 2
                0x33 => execute_pin_command(st, 1203, &langs, &grp_names), // 3
                0x34 => execute_pin_command(st, 1204, &langs, &grp_names), // 4
                0x35 => execute_pin_command(st, 1205, &langs, &grp_names), // 5
                0x36 => execute_pin_command(st, 1206, &langs, &grp_names), // 6
                0x37 => execute_pin_command(st, 1207, &langs, &grp_names), // 7
                0x38 => execute_pin_command(st, 1208, &langs, &grp_names), // 8
                0x30 => execute_pin_command(st, 1209, &langs, &grp_names), // 0
                _ => {}
            }
            return LRESULT(0);
        }
        WM_DESTROY => {
            if !st.pass_pill_hwnd.0.is_null() {
                let _ = DestroyWindow(st.pass_pill_hwnd);
            }
            PIN_REGISTRY.lock().retain(|&h| h != hwnd.0 as isize);
            PIN_GROUPS.lock().remove(&(hwnd.0 as isize));
            if *LAST_ACTIVE_PIN.lock() == hwnd.0 as isize {
                *LAST_ACTIVE_PIN.lock() = 0;
            }
            let _ = Box::from_raw(ptr);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            return LRESULT(0);
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

unsafe extern "system" fn pass_pill_wnd_proc(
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
    let owner_raw = GetWindowLongPtrW(hwnd, GWLP_USERDATA);
    if msg == WM_LBUTTONUP && owner_raw != 0 {
        let x = ((lparam.0 & 0xFFFF) as i16) as f32;
        let y = (((lparam.0 >> 16) & 0xFFFF) as i16) as f32;
        let owner = HWND(owner_raw as *mut _);
        if let Some(st) = pin_state_mut(owner) {
            for (cmd, rc) in st.pill_btns.clone() {
                if rc.contains(x, y) {
                    if cmd == "exit_pass" {
                        set_click_through(st, false);
                        paint_pin(st);
                    } else if cmd == "opacity" {
                        st.opacity = match st.opacity {
                            200..=255 => 180,
                            120..=199 => 100,
                            _ => 255,
                        };
                        paint_pin(st);
                    }
                    break;
                }
            }
        }
        return LRESULT(0);
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}
