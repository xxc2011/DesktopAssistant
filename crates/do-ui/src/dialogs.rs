use do_core::config_location::{self, ConfigChoice, MODE_CUSTOM, MODE_PORTABLE, MODE_USER};
use do_core::i18n::tr;
use do_core::native::{screen_size, to_wide, try_force_foreground};
use do_core::note_store::{self, NoteItem};
use do_services::hello_auth::{self, HelloAvailability};
use std::cell::RefCell;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RPC_E_CHANGED_MODE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateFontW, DeleteObject, GetStockObject, HFONT, WHITE_BRUSH,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_INPROC_SERVER,
    COINIT_APARTMENTTHREADED,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::Dialogs::{
    GetOpenFileNameW, GetSaveFileNameW, OFN_ALLOWMULTISELECT, OFN_EXPLORER, OFN_FILEMUSTEXIST,
    OFN_OVERWRITEPROMPT, OPENFILENAMEW,
};
use windows::Win32::UI::Shell::{
    FileOpenDialog, IFileOpenDialog, FOS_FORCEFILESYSTEM, FOS_PICKFOLDERS, SIGDN_FILESYSPATH,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, GetActiveWindow, SetFocus};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, FindWindowW,
    GetForegroundWindow, GetMessageW, GetWindowLongPtrW, GetWindowTextLengthW, GetWindowTextW,
    GetWindowThreadProcessId, KillTimer, MessageBoxW, PeekMessageW, PostMessageW, PostQuitMessage,
    RegisterClassW, SendMessageW, SetTimer, SetWindowLongPtrW, SetWindowPos, SetWindowTextW,
    ShowWindow, TranslateMessage, BM_GETCHECK, BM_SETCHECK, BS_AUTOCHECKBOX, BS_AUTORADIOBUTTON,
    BS_DEFPUSHBUTTON, BS_PUSHBUTTON, ES_AUTOHSCROLL, ES_AUTOVSCROLL, ES_MULTILINE, ES_PASSWORD,
    ES_READONLY, ES_WANTRETURN, GWL_EXSTYLE, GWLP_USERDATA, HMENU, HWND_NOTOPMOST, HWND_TOPMOST,
    IDYES, MB_ICONINFORMATION, MB_ICONWARNING, MB_OK, MB_SETFOREGROUND, MB_TOPMOST, MB_YESNO, MSG,
    PM_REMOVE, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SW_SHOW, WM_APP, WM_CLOSE, WM_COMMAND,
    WM_KEYDOWN, WM_SETFONT, WM_TIMER, WNDCLASSW, WS_BORDER, WS_CAPTION, WS_CHILD,
    WS_EX_DLGMODALFRAME, WS_EX_TOPMOST, WS_GROUP, WS_POPUP, WS_SYSMENU, WS_TABSTOP, WS_VISIBLE,
    WS_VSCROLL,
};

fn active_dialog_owner() -> HWND {
    unsafe {
        let act = GetActiveWindow();
        if !act.0.is_null() {
            return act;
        }
        let fg = GetForegroundWindow();
        if !fg.0.is_null() {
            let mut pid = 0u32;
            GetWindowThreadProcessId(fg, Some(&mut pid));
            if pid == std::process::id() {
                return fg;
            }
        }
        HWND::default()
    }
}

fn sc(v: i32) -> i32 {
    let s = (do_core::native::dpi_scale() as f32) * crate::d2d::global_font_scale();
    ((v as f32) * s).round() as i32
}

pub fn create_ui_font(height: i32, bold: bool) -> HFONT {
    let family = crate::d2d::global_font_family();
    let scaled_h = ((height as f32) * crate::d2d::global_text_scale()).round().max(8.0) as i32;
    let face = to_wide(&family);
    unsafe {
        CreateFontW(
            -scaled_h,
            0,
            0,
            0,
            if bold { 700 } else { 400 },
            0,
            0,
            0,
            1, // DEFAULT_CHARSET
            0,
            0,
            5, // CLEARTYPE_QUALITY
            0,
            PCWSTR(face.as_ptr()),
        )
    }
}

pub fn set_font(hwnd: HWND, font: HFONT) {
    unsafe {
        SendMessageW(hwnd, WM_SETFONT, WPARAM(font.0 as usize), LPARAM(1));
    }
}

pub fn get_edit_text(hwnd: HWND) -> String {
    unsafe {
        let len = GetWindowTextLengthW(hwnd);
        if len <= 0 {
            return String::new();
        }
        let mut buf = vec![0u16; (len + 1) as usize];
        let got = GetWindowTextW(hwnd, &mut buf);
        String::from_utf16_lossy(&buf[..got as usize])
    }
}

pub fn set_edit_text(hwnd: HWND, text: &str) {
    let w = to_wide(text);
    unsafe {
        let _ = SetWindowTextW(hwnd, PCWSTR(w.as_ptr()));
    }
}

pub fn msg_info(title: &str, text: &str) {
    let t = to_wide(title);
    let m = to_wide(text);
    unsafe {
        MessageBoxW(
            active_dialog_owner(),
            PCWSTR(m.as_ptr()),
            PCWSTR(t.as_ptr()),
            MB_OK | MB_ICONINFORMATION | MB_TOPMOST | MB_SETFOREGROUND,
        );
    }
}

pub fn msg_warn(title: &str, text: &str) {
    let t = to_wide(title);
    let m = to_wide(text);
    unsafe {
        MessageBoxW(
            active_dialog_owner(),
            PCWSTR(m.as_ptr()),
            PCWSTR(t.as_ptr()),
            MB_OK | MB_ICONWARNING | MB_TOPMOST | MB_SETFOREGROUND,
        );
    }
}

pub fn ask_yes_no(title: &str, text: &str) -> bool {
    let t = to_wide(title);
    let m = to_wide(text);
    unsafe {
        MessageBoxW(
            active_dialog_owner(),
            PCWSTR(m.as_ptr()),
            PCWSTR(t.as_ptr()),
            MB_YESNO | MB_ICONINFORMATION | MB_TOPMOST | MB_SETFOREGROUND,
        ) == IDYES
    }
}

// =========================================================================
// Native File & Folder Pickers
// =========================================================================

pub fn pick_files_dialog(title: &str, multi: bool) -> Vec<PathBuf> {
    let mut buf = vec![0u16; 32_768];
    let filter: Vec<u16> = "所有文件 (*.*)\0*.*\0\0".encode_utf16().collect();
    let title_w = to_wide(title);
    let mut flags = OFN_EXPLORER | OFN_FILEMUSTEXIST;
    if multi {
        flags |= OFN_ALLOWMULTISELECT;
    }
    let owner = active_dialog_owner();
    let _guard = TempUntopmostGuard::new(owner);
    let mut ofn = OPENFILENAMEW {
        lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: owner,
        lpstrFilter: PCWSTR(filter.as_ptr()),
        lpstrFile: PWSTR(buf.as_mut_ptr()),
        nMaxFile: buf.len() as u32,
        lpstrTitle: PCWSTR(title_w.as_ptr()),
        Flags: flags,
        ..Default::default()
    };
    unsafe {
        if !GetOpenFileNameW(&mut ofn).as_bool() {
            return Vec::new();
        }
    }
    // Parse NUL-separated list
    let mut parts = Vec::new();
    let mut cur = Vec::new();
    for &w in &buf {
        if w == 0 {
            if cur.is_empty() {
                break;
            }
            parts.push(String::from_utf16_lossy(&cur));
            cur.clear();
        } else {
            cur.push(w);
        }
    }
    if parts.is_empty() {
        Vec::new()
    } else if parts.len() == 1 {
        vec![PathBuf::from(&parts[0])]
    } else {
        let dir = PathBuf::from(&parts[0]);
        parts[1..].iter().map(|f| dir.join(f)).collect()
    }
}

pub fn save_file_dialog(title: &str, default_name: &str, is_jpg: bool) -> Option<PathBuf> {
    let mut buf = vec![0u16; 1024];
    for (i, u) in default_name.encode_utf16().take(500).enumerate() {
        buf[i] = u;
    }
    let filter: Vec<u16> = if is_jpg {
        "JPEG 图片 (*.jpg)\0*.jpg\0PNG 图片 (*.png)\0*.png\0\0"
    } else {
        "PNG 图片 (*.png)\0*.png\0JPEG 图片 (*.jpg)\0*.jpg\0\0"
    }
    .encode_utf16()
    .collect();
    let title_w = to_wide(title);
    let def_ext = to_wide(if is_jpg { "jpg" } else { "png" });
    let owner = active_dialog_owner();
    let _guard = TempUntopmostGuard::new(owner);
    let mut ofn = OPENFILENAMEW {
        lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: owner,
        lpstrFilter: PCWSTR(filter.as_ptr()),
        lpstrFile: PWSTR(buf.as_mut_ptr()),
        nMaxFile: buf.len() as u32,
        lpstrTitle: PCWSTR(title_w.as_ptr()),
        lpstrDefExt: PCWSTR(def_ext.as_ptr()),
        Flags: OFN_EXPLORER | OFN_OVERWRITEPROMPT,
        ..Default::default()
    };
    unsafe {
        if GetSaveFileNameW(&mut ofn).as_bool() {
            let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
            Some(PathBuf::from(String::from_utf16_lossy(&buf[..end])))
        } else {
            None
        }
    }
}

pub fn save_recording_dialog(title: &str, default_name: &str, is_gif: bool) -> Option<PathBuf> {
    let mut buf = vec![0u16; 1024];
    for (i, u) in default_name.encode_utf16().take(500).enumerate() {
        buf[i] = u;
    }
    let filter: Vec<u16> = if is_gif {
        "GIF 动图 (*.gif)\0*.gif\0MP4 视频 (*.mp4)\0*.mp4\0\0"
    } else {
        "MP4 视频 (*.mp4)\0*.mp4\0GIF 动图 (*.gif)\0*.gif\0\0"
    }
    .encode_utf16()
    .collect();
    let title_w = to_wide(title);
    let def_ext = to_wide(if is_gif { "gif" } else { "mp4" });
    let owner = active_dialog_owner();
    let _guard = TempUntopmostGuard::new(owner);
    let mut ofn = OPENFILENAMEW {
        lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: owner,
        lpstrFilter: PCWSTR(filter.as_ptr()),
        lpstrFile: PWSTR(buf.as_mut_ptr()),
        nMaxFile: buf.len() as u32,
        lpstrTitle: PCWSTR(title_w.as_ptr()),
        lpstrDefExt: PCWSTR(def_ext.as_ptr()),
        Flags: OFN_EXPLORER | OFN_OVERWRITEPROMPT,
        ..Default::default()
    };
    unsafe {
        if GetSaveFileNameW(&mut ofn).as_bool() {
            let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
            Some(PathBuf::from(String::from_utf16_lossy(&buf[..end])))
        } else {
            None
        }
    }
}

struct TextResultDlgState {
    edit_hwnd: HWND,
    done: bool,
}

unsafe extern "system" fn text_result_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut TextResultDlgState;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let st = &mut *ptr;
    match msg {
        WM_COMMAND => {
            let id = (wparam.0 & 0xFFFF) as u16;
            match id {
                801 => {
                    let txt = get_edit_text(st.edit_hwnd);
                    let _ = do_core::screenshot::copy_text_to_clipboard(&txt);
                }
                802 => {
                    st.done = true;
                }
                _ => {}
            }
            return LRESULT(0);
        }
        WM_KEYDOWN => {
            if wparam.0 as u32 == 0x1B {
                st.done = true;
                return LRESULT(0);
            }
        }
        WM_CLOSE => {
            st.done = true;
            return LRESULT(0);
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

/// Shows a read-only multi-line text result dialog (used by OCR / QR / formula recognition)
/// with one-click Copy and Close buttons.
pub fn show_text_result_dialog(title: &str, content: &str) {
    unsafe {
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let cls = to_wide("DesktopOrganizerTextResultDlg");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(text_result_wnd_proc),
            hInstance: hinst.into(),
            hCursor: windows::Win32::UI::WindowsAndMessaging::LoadCursorW(
                None,
                windows::Win32::UI::WindowsAndMessaging::IDC_ARROW,
            )
            .unwrap_or_default(),
            hbrBackground: windows::Win32::Graphics::Gdi::HBRUSH(GetStockObject(WHITE_BRUSH).0),
            lpszClassName: PCWSTR(cls.as_ptr()),
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);

        let (sw, sh) = screen_size();
        let w = sc(540).min(sw - 32);
        let h = sc(380).min(sh - 48);

        let mut st = Box::new(TextResultDlgState {
            edit_hwnd: HWND::default(),
            done: false,
        });
        let st_ptr = &mut *st as *mut TextResultDlgState;

        let title_w = to_wide(title);
        let hwnd = match CreateWindowExW(
            WS_EX_DLGMODALFRAME | WS_EX_TOPMOST,
            PCWSTR(cls.as_ptr()),
            PCWSTR(title_w.as_ptr()),
            WS_POPUP | WS_CAPTION | WS_SYSMENU,
            (sw - w) / 2,
            (sh - h) / 2,
            w,
            h,
            HWND::default(),
            HMENU::default(),
            hinst,
            None,
        ) {
            Ok(h) => h,
            Err(_) => return,
        };
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, st_ptr as isize);

        let font = create_ui_font(sc(14), false);
        let pad = sc(14);
        let inner_w = w - pad * 2 - sc(12);
        let btn_h = sc(32);
        let edit_h = h - pad * 3 - btn_h - sc(38);

        let edit_cls = to_wide("EDIT");
        let crlf = content.replace("\r\n", "\n").replace('\n', "\r\n");
        let content_w = to_wide(&crlf);
        st.edit_hwnd = CreateWindowExW(
            Default::default(),
            PCWSTR(edit_cls.as_ptr()),
            PCWSTR(content_w.as_ptr()),
            WS_CHILD
                | WS_VISIBLE
                | WS_BORDER
                | WS_VSCROLL
                | WS_TABSTOP
                | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(
                    (ES_MULTILINE | ES_AUTOVSCROLL | ES_READONLY | ES_WANTRETURN) as u32,
                ),
            pad,
            pad,
            inner_w,
            edit_h.max(sc(120)),
            hwnd,
            HMENU::default(),
            hinst,
            None,
        )
        .unwrap_or_default();
        set_font(st.edit_hwnd, font);

        let btn_cls = to_wide("BUTTON");
        let by = pad * 2 + edit_h.max(sc(120));
        let cp_lbl = to_wide(tr("复制全部", "Copy All"));
        let h_cp = CreateWindowExW(
            Default::default(),
            PCWSTR(btn_cls.as_ptr()),
            PCWSTR(cp_lbl.as_ptr()),
            WS_CHILD
                | WS_VISIBLE
                | WS_TABSTOP
                | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(BS_DEFPUSHBUTTON as u32),
            pad + inner_w - sc(196),
            by,
            sc(104),
            btn_h,
            hwnd,
            HMENU(801 as *mut _),
            hinst,
            None,
        )
        .unwrap_or_default();
        set_font(h_cp, font);

        let cl_lbl = to_wide(tr("关闭", "Close"));
        let h_cl = CreateWindowExW(
            Default::default(),
            PCWSTR(btn_cls.as_ptr()),
            PCWSTR(cl_lbl.as_ptr()),
            WS_CHILD
                | WS_VISIBLE
                | WS_TABSTOP
                | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(BS_PUSHBUTTON as u32),
            pad + inner_w - sc(84),
            by,
            sc(84),
            btn_h,
            hwnd,
            HMENU(802 as *mut _),
            hinst,
            None,
        )
        .unwrap_or_default();
        set_font(h_cl, font);

        let _ = ShowWindow(hwnd, SW_SHOW);
        try_force_foreground(hwnd);
        let _ = SetFocus(st.edit_hwnd);

        let mut msg = MSG::default();
        while !st.done && GetMessageW(&mut msg, HWND::default(), 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        let _ = DestroyWindow(hwnd);
    }
}

struct TempUntopmostGuard {
    hwnd: HWND,
    was_topmost: bool,
}

impl TempUntopmostGuard {
    fn new(hwnd: HWND) -> Self {
        unsafe {
            let was_topmost = !hwnd.0.is_null()
                && ((GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32) & WS_EX_TOPMOST.0) != 0;
            if was_topmost {
                let _ = SetWindowPos(
                    hwnd,
                    HWND_NOTOPMOST,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                );
            }
            Self { hwnd, was_topmost }
        }
    }
}

impl Drop for TempUntopmostGuard {
    fn drop(&mut self) {
        unsafe {
            if self.was_topmost && !self.hwnd.0.is_null() {
                let _ = SetWindowPos(
                    self.hwnd,
                    HWND_TOPMOST,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                );
            }
            if !self.hwnd.0.is_null() {
                try_force_foreground(self.hwnd);
            }
        }
    }
}

pub fn pick_folder_dialog(title: &str) -> Option<PathBuf> {
    pick_folder_dialog_owned(active_dialog_owner(), title)
}

unsafe fn show_folder_dialog_on_sta(owner: HWND, title: &str) -> Option<PathBuf> {
    let dlg: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
    let opts = dlg.GetOptions().ok()?;
    dlg.SetOptions(opts | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM).ok()?;
    let tw = to_wide(title);
    let _ = dlg.SetTitle(PCWSTR(tw.as_ptr()));
    dlg.Show(owner).ok()?;
    let item = dlg.GetResult().ok()?;
    let pwstr = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
    let s = pwstr.to_string().ok();
    CoTaskMemFree(Some(pwstr.0 as *const _));
    s.map(PathBuf::from)
}

pub fn pick_folder_dialog_owned(owner: HWND, title: &str) -> Option<PathBuf> {
    unsafe {
        let effective_owner = if !owner.0.is_null() { owner } else { active_dialog_owner() };
        let _guard = TempUntopmostGuard::new(effective_owner);
        let hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        if hr == RPC_E_CHANGED_MODE {
            // Current thread is initialized as MTA (e.g. WinRT); IFileOpenDialog must run on an STA thread.
            let title_owned = title.to_string();
            let done = std::sync::Arc::new(AtomicBool::new(false));
            let done_bg = done.clone();
            if !effective_owner.0.is_null() {
                let _ = EnableWindow(effective_owner, false);
            }
            let handle = std::thread::spawn(move || {
                let hr_bg = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
                let res = if hr_bg.is_ok() {
                    let r = show_folder_dialog_on_sta(HWND::default(), &title_owned);
                    CoUninitialize();
                    r
                } else {
                    None
                };
                done_bg.store(true, Ordering::SeqCst);
                res
            });
            let mut msg = MSG::default();
            while !done.load(Ordering::SeqCst) {
                while PeekMessageW(&mut msg, HWND::default(), 0, 0, PM_REMOVE).as_bool() {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
                std::thread::sleep(std::time::Duration::from_millis(15));
            }
            if !effective_owner.0.is_null() {
                let _ = EnableWindow(effective_owner, true);
            }
            return handle.join().ok().flatten();
        }
        let res = show_folder_dialog_on_sta(effective_owner, title);
        if hr == windows::Win32::Foundation::S_OK {
            CoUninitialize();
        }
        res
    }
}

// =========================================================================
// Single-Line Prompt Dialog (Rename / Add Todo / New Box)
// =========================================================================

struct PromptState {
    hwnd: HWND,
    edit: HWND,
    surface: Option<crate::d2d::HwndSurface>,
    pal: do_core::palette::Palette,
    edit_brush: windows::Win32::Graphics::Gdi::HBRUSH,
    title: String,
    label: String,
    hover_btn: Option<&'static str>,
    dragging: Option<(i32, i32, i32, i32)>,
    close_rc: crate::overlay_widgets::RectF,
    ok_rc: crate::overlay_widgets::RectF,
    cancel_rc: crate::overlay_widgets::RectF,
    input_rc: crate::overlay_widgets::RectF,
    result: Option<String>,
    done: bool,
}

fn prompt_layout(
    w: f32,
    h: f32,
) -> (
    crate::overlay_widgets::RectF,
    crate::overlay_widgets::RectF,
    crate::overlay_widgets::RectF,
    crate::overlay_widgets::RectF,
) {
    use crate::overlay_widgets::RectF;
    let close_rc = RectF::new(w - 40.0, 9.0, 28.0, 28.0);
    let input_rc = RectF::new(20.0, 84.0, w - 40.0, 40.0);
    let ok_rc = RectF::new(w - 20.0 - 98.0, h - 20.0 - 34.0, 98.0, 34.0);
    let cancel_rc = RectF::new(ok_rc.x - 10.0 - 84.0, ok_rc.y, 84.0, 34.0);
    (close_rc, input_rc, ok_rc, cancel_rc)
}

pub fn prompt_input(title: &str, label: &str, initial: &str, password: bool) -> Option<String> {
    prompt_input_inner(title, label, initial, password, false)
}

/// Like `prompt_input`, but pre-selects only the filename stem (excluding the final
/// extension dot and suffix) so renaming files matches Windows Explorer UX.
pub fn prompt_rename_input(title: &str, label: &str, initial: &str, is_dir: bool) -> Option<String> {
    prompt_input_inner(title, label, initial, false, !is_dir)
}

fn prompt_input_inner(
    title: &str,
    label: &str,
    initial: &str,
    password: bool,
    select_stem: bool,
) -> Option<String> {
    use crate::d2d::{effective_scale, global_palette, HwndSurface};
    use windows::Win32::Graphics::Dwm::{
        DwmSetWindowAttribute, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
    };
    use windows::Win32::Graphics::Gdi::{CreateSolidBrush, InvalidateRect};
    use windows::Win32::UI::WindowsAndMessaging::{
        GetClientRect, LoadCursorW, MoveWindow, IDC_ARROW,
    };

    unsafe {
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let cls = to_wide("DesktopOrganizerPromptD2DDlg");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(prompt_wnd_proc),
            hInstance: hinst.into(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: PCWSTR(cls.as_ptr()),
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);

        let pal = global_palette();
        let width_dip = 460.0f32;
        let height_dip = 206.0f32;
        let (sw, sh) = screen_size();
        let init_sc = (do_core::native::dpi_scale() as f32) * crate::d2d::global_font_scale();
        let w = ((width_dip * init_sc).round() as i32).min(sw - 32);
        let h = ((height_dip * init_sc).round() as i32).min(sh - 32);
        let x = (sw - w) / 2;
        let y = (sh - h) / 2;

        let edit_brush =
            CreateSolidBrush(windows::Win32::Foundation::COLORREF(pal.panel_sub.to_colorref()));
        let (close_rc, input_rc, ok_rc, cancel_rc) = prompt_layout(width_dip, height_dip);

        let mut st = Box::new(PromptState {
            hwnd: HWND::default(),
            edit: HWND::default(),
            surface: None,
            pal,
            edit_brush,
            title: title.to_string(),
            label: label.to_string(),
            hover_btn: None,
            dragging: None,
            close_rc,
            ok_rc,
            cancel_rc,
            input_rc,
            result: None,
            done: false,
        });
        let st_ptr = &mut *st as *mut PromptState;

        let tw = to_wide(title);
        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | windows::Win32::UI::WindowsAndMessaging::WS_EX_TOOLWINDOW,
            PCWSTR(cls.as_ptr()),
            PCWSTR(tw.as_ptr()),
            WS_POPUP,
            x,
            y,
            w,
            h,
            HWND::default(),
            HMENU::default(),
            hinst,
            None,
        )
        .ok()?;
        st.hwnd = hwnd;
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, st_ptr as isize);

        let round_pref: u32 = DWMWCP_ROUND.0 as u32;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &round_pref as *const u32 as *const _,
            std::mem::size_of::<u32>() as u32,
        );

        let sc = effective_scale(hwnd).max(0.5);
        let real_w = ((width_dip * sc).round() as i32).min(sw - 32);
        let real_h = ((height_dip * sc).round() as i32).min(sh - 32);
        if real_w != w || real_h != h {
            let rx = (sw - real_w) / 2;
            let ry = (sh - real_h) / 2;
            let _ = MoveWindow(hwnd, rx, ry, real_w, real_h, false);
        }

        let mut crc = windows::Win32::Foundation::RECT::default();
        let _ = GetClientRect(hwnd, &mut crc);
        st.surface = HwndSurface::new(hwnd, crc.right.max(1) as u32, crc.bottom.max(1) as u32).ok();

        let font = create_ui_font((15.5 * sc).round() as i32, false);
        let edit_cls = to_wide("EDIT");
        let mut edit_style = WS_CHILD
            | WS_VISIBLE
            | WS_TABSTOP
            | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(ES_AUTOHSCROLL as u32);
        if password {
            edit_style |= windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(ES_PASSWORD as u32);
        }
        let iw = to_wide(initial);
        let ex = ((input_rc.x + 12.0) * sc).round() as i32;
        let ey = ((input_rc.y + 9.0) * sc).round() as i32;
        let ew = ((input_rc.w - 24.0) * sc).round() as i32;
        let eh = ((input_rc.h - 18.0) * sc).round() as i32;
        let h_edit = CreateWindowExW(
            Default::default(),
            PCWSTR(edit_cls.as_ptr()),
            PCWSTR(iw.as_ptr()),
            edit_style,
            ex,
            ey,
            ew,
            eh,
            hwnd,
            HMENU(101 as *mut _),
            hinst,
            None,
        )
        .unwrap_or_default();
        set_font(h_edit, font);
        if !password {
            let cue = to_wide(tr("请输入内容…", "Type here…"));
            // EM_SETCUEBANNER = 0x1501
            SendMessageW(h_edit, 0x1501, WPARAM(1), LPARAM(cue.as_ptr() as isize));
        }
        if !initial.is_empty() {
            // EM_SETSEL = 0x00B1 (select stem only for files with an extension, like Explorer)
            let sel_end: isize = if select_stem {
                if let Some(dot_pos) = initial.rfind('.') {
                    if dot_pos > 0 {
                        initial[..dot_pos].encode_utf16().count() as isize
                    } else {
                        -1
                    }
                } else {
                    -1
                }
            } else {
                -1
            };
            SendMessageW(h_edit, 0x00B1, WPARAM(0), LPARAM(sel_end));
        }
        st.edit = h_edit;

        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = InvalidateRect(hwnd, None, false);
        try_force_foreground(hwnd);
        let _ = SetFocus(h_edit);

        let mut msg = MSG::default();
        while !st.done && GetMessageW(&mut msg, HWND::default(), 0, 0).as_bool() {
            if msg.message == WM_KEYDOWN && msg.wParam.0 == 0x0D {
                st.result = Some(get_edit_text(st.edit));
                st.done = true;
                break;
            }
            if msg.message == WM_KEYDOWN && msg.wParam.0 == 0x1B {
                st.done = true;
                break;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        st.surface = None;
        let _ = DestroyWindow(hwnd);
        let _ = DeleteObject(font);
        let _ = DeleteObject(st.edit_brush);
        st.result
    }
}

fn paint_prompt_dialog(st: &mut PromptState) {
    use crate::d2d::{effective_scale, FontWeight, Painter, TextAlign};
    use crate::overlay_widgets::RectF;
    use do_core::palette::Rgba;
    use windows::Win32::UI::WindowsAndMessaging::GetClientRect;

    let sc = effective_scale(st.hwnd).max(0.5);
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

    let (close_rc, input_rc, ok_rc, cancel_rc) = prompt_layout(w, h);
    st.close_rc = close_rc;
    st.input_rc = input_rc;
    st.ok_rc = ok_rc;
    st.cancel_rc = cancel_rc;

    // Outer frame border
    p.stroke_rounded_rect(0.5, 0.5, w - 1.0, h - 1.0, 12.0, pal.panel_border, 1.2, false);

    // Header accent bar + title
    p.fill_rounded_rect(20.0, 14.0, 4.0, 18.0, 2.0, pal.accent);
    p.draw_text(
        &st.title,
        32.0,
        10.0,
        w - 84.0,
        26.0,
        14.5,
        FontWeight::SemiBold,
        pal.text,
        TextAlign::Left,
        true,
        false,
    );

    // Close button (×)
    if st.hover_btn == Some("close") {
        p.fill_rounded_rect(close_rc.x, close_rc.y, close_rc.w, close_rc.h, 7.0, pal.panel_sub);
    }
    p.draw_text(
        "×",
        close_rc.x,
        close_rc.y - 1.0,
        close_rc.w,
        close_rc.h,
        16.0,
        FontWeight::Normal,
        if st.hover_btn == Some("close") { pal.text } else { pal.text_sub },
        TextAlign::Center,
        true,
        false,
    );

    // Subtle divider
    p.draw_line(20.0, 44.0, w - 20.0, 44.0, pal.divider.with_alpha(90), 1.0);

    // Descriptive label
    p.draw_text(
        &st.label,
        20.0,
        52.0,
        w - 40.0,
        26.0,
        12.5,
        FontWeight::Normal,
        pal.text_sub,
        TextAlign::Left,
        true,
        false,
    );

    // Rounded input box frame
    p.fill_rounded_rect(input_rc.x, input_rc.y, input_rc.w, input_rc.h, 9.0, pal.panel_sub);
    p.stroke_rounded_rect(
        input_rc.x,
        input_rc.y,
        input_rc.w,
        input_rc.h,
        9.0,
        pal.accent.with_alpha(190),
        1.5,
        false,
    );

    // Keyboard hint on bottom-left
    p.draw_text(
        tr("Enter 确认 · Esc 取消", "Enter to confirm · Esc to cancel"),
        20.0,
        ok_rc.y,
        cancel_rc.x - 28.0,
        ok_rc.h,
        11.0,
        FontWeight::Normal,
        pal.text_sub.with_alpha(185),
        TextAlign::Left,
        true,
        false,
    );

    // Cancel button
    let cancel_bg = if st.hover_btn == Some("cancel") {
        pal.panel_border.with_alpha(120)
    } else {
        pal.panel_sub
    };
    p.fill_rounded_rect(cancel_rc.x, cancel_rc.y, cancel_rc.w, cancel_rc.h, 8.0, cancel_bg);
    p.stroke_rounded_rect(cancel_rc.x, cancel_rc.y, cancel_rc.w, cancel_rc.h, 8.0, pal.panel_border, 1.0, false);
    p.draw_text(
        tr("取消", "Cancel"),
        cancel_rc.x,
        cancel_rc.y,
        cancel_rc.w,
        cancel_rc.h,
        12.5,
        FontWeight::Normal,
        pal.text,
        TextAlign::Center,
        true,
        false,
    );

    // Primary OK button
    let ok_bg = if st.hover_btn == Some("ok") {
        pal.accent.with_alpha(230)
    } else {
        pal.accent
    };
    p.fill_rounded_rect(ok_rc.x, ok_rc.y, ok_rc.w, ok_rc.h, 8.0, ok_bg);
    p.draw_text(
        tr("确定", "OK"),
        ok_rc.x,
        ok_rc.y,
        ok_rc.w,
        ok_rc.h,
        12.5,
        FontWeight::SemiBold,
        Rgba::rgb(255, 255, 255),
        TextAlign::Center,
        true,
        false,
    );

    let _ = surf.end_draw();
    st.surface = Some(surf);
    let _ = RectF::new(0.0, 0.0, 0.0, 0.0);
}

unsafe extern "system" fn prompt_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    use windows::Win32::Graphics::Gdi::{
        BeginPaint, EndPaint, InvalidateRect, SetBkColor, SetTextColor, HDC, PAINTSTRUCT,
    };
    use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture};
    use windows::Win32::UI::WindowsAndMessaging::{
        GetCursorPos, GetWindowRect, MoveWindow, WM_CTLCOLOREDIT, WM_ERASEBKGND, WM_LBUTTONDOWN,
        WM_LBUTTONUP, WM_MOUSEMOVE, WM_PAINT,
    };

    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut PromptState;
    if !ptr.is_null() {
        let st = &mut *ptr;
        match msg {
            WM_ERASEBKGND => return LRESULT(1),
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let _ = BeginPaint(hwnd, &mut ps);
                paint_prompt_dialog(st);
                let _ = EndPaint(hwnd, &ps);
                return LRESULT(0);
            }
            WM_CTLCOLOREDIT => {
                let hdc = HDC(wparam.0 as *mut _);
                SetTextColor(hdc, windows::Win32::Foundation::COLORREF(st.pal.text.to_colorref()));
                SetBkColor(hdc, windows::Win32::Foundation::COLORREF(st.pal.panel_sub.to_colorref()));
                return LRESULT(st.edit_brush.0 as isize);
            }
            WM_MOUSEMOVE => {
                let sc = crate::d2d::effective_scale(hwnd).max(0.5);
                let mx = ((lparam.0 & 0xFFFF) as i16 as f32) / sc;
                let my = (((lparam.0 >> 16) & 0xFFFF) as i16 as f32) / sc;
                if let Some((sx, sy, wl, wt)) = st.dragging {
                    let mut pt = windows::Win32::Foundation::POINT::default();
                    let _ = GetCursorPos(&mut pt);
                    let _ = SetWindowPos(
                        hwnd,
                        HWND::default(),
                        wl + (pt.x - sx),
                        wt + (pt.y - sy),
                        0,
                        0,
                        SWP_NOSIZE | SWP_NOACTIVATE | windows::Win32::UI::WindowsAndMessaging::SWP_NOZORDER,
                    );
                    return LRESULT(0);
                }
                let next_hover = if st.close_rc.contains(mx, my) {
                    Some("close")
                } else if st.ok_rc.contains(mx, my) {
                    Some("ok")
                } else if st.cancel_rc.contains(mx, my) {
                    Some("cancel")
                } else {
                    None
                };
                if next_hover != st.hover_btn {
                    st.hover_btn = next_hover;
                    let _ = InvalidateRect(hwnd, None, false);
                }
                return LRESULT(0);
            }
            WM_LBUTTONDOWN => {
                let sc = crate::d2d::effective_scale(hwnd).max(0.5);
                let mx = ((lparam.0 & 0xFFFF) as i16 as f32) / sc;
                let my = (((lparam.0 >> 16) & 0xFFFF) as i16 as f32) / sc;
                if st.ok_rc.contains(mx, my) {
                    st.result = Some(get_edit_text(st.edit));
                    st.done = true;
                    return LRESULT(0);
                }
                if st.cancel_rc.contains(mx, my) || st.close_rc.contains(mx, my) {
                    st.done = true;
                    return LRESULT(0);
                }
                if st.input_rc.contains(mx, my) {
                    let _ = SetFocus(st.edit);
                    return LRESULT(0);
                }
                if my < 44.0 {
                    let mut wrc = windows::Win32::Foundation::RECT::default();
                    let _ = GetWindowRect(hwnd, &mut wrc);
                    let mut pt = windows::Win32::Foundation::POINT::default();
                    let _ = GetCursorPos(&mut pt);
                    st.dragging = Some((pt.x, pt.y, wrc.left, wrc.top));
                    SetCapture(hwnd);
                }
                return LRESULT(0);
            }
            WM_LBUTTONUP => {
                if st.dragging.take().is_some() {
                    let _ = ReleaseCapture();
                }
                return LRESULT(0);
            }
            0x02E0 /* WM_DPICHANGED */ => {
                if lparam.0 != 0 {
                    let suggested = *(lparam.0 as *const windows::Win32::Foundation::RECT);
                    let nw = (suggested.right - suggested.left).max(200);
                    let nh = (suggested.bottom - suggested.top).max(120);
                    let _ = MoveWindow(hwnd, suggested.left, suggested.top, nw, nh, false);
                    let sc = crate::d2d::effective_scale(hwnd).max(0.5);
                    if let Some(ref mut surf) = st.surface {
                        surf.resize(nw as u32, nh as u32);
                        surf.set_dpi(96.0 * sc);
                    }
                    let _ = MoveWindow(
                        st.edit,
                        ((st.input_rc.x + 12.0) * sc).round() as i32,
                        ((st.input_rc.y + 9.0) * sc).round() as i32,
                        ((st.input_rc.w - 24.0) * sc).round() as i32,
                        ((st.input_rc.h - 18.0) * sc).round() as i32,
                        true,
                    );
                }
                let _ = InvalidateRect(hwnd, None, false);
                return LRESULT(0);
            }
            WM_CLOSE => {
                st.done = true;
                return LRESULT(0);
            }
            _ => {}
        }
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

// =========================================================================
// Modern Direct2D System Font Picker Dialog (Search + Live Preview)
// =========================================================================

struct FontPickerState {
    hwnd: HWND,
    search_edit: HWND,
    surface: Option<crate::d2d::HwndSurface>,
    pal: do_core::palette::Palette,
    edit_brush: windows::Win32::Graphics::Gdi::HBRUSH,
    all_fonts: Vec<String>,
    filtered: Vec<String>,
    selected: String,
    scroll_y: f32,
    max_scroll: f32,
    hover_btn: Option<&'static str>,
    hover_idx: Option<usize>,
    dragging: Option<(i32, i32, i32, i32)>,
    close_rc: crate::overlay_widgets::RectF,
    search_rc: crate::overlay_widgets::RectF,
    list_rc: crate::overlay_widgets::RectF,
    preview_rc: crate::overlay_widgets::RectF,
    reset_rc: crate::overlay_widgets::RectF,
    cancel_rc: crate::overlay_widgets::RectF,
    ok_rc: crate::overlay_widgets::RectF,
    row_rects: Vec<(usize, crate::overlay_widgets::RectF)>,
    result: Option<String>,
    done: bool,
}

fn font_picker_layout(
    w: f32,
    h: f32,
) -> (
    crate::overlay_widgets::RectF,
    crate::overlay_widgets::RectF,
    crate::overlay_widgets::RectF,
    crate::overlay_widgets::RectF,
    crate::overlay_widgets::RectF,
    crate::overlay_widgets::RectF,
    crate::overlay_widgets::RectF,
) {
    use crate::overlay_widgets::RectF;
    let close_rc = RectF::new(w - 40.0, 9.0, 28.0, 28.0);
    let search_rc = RectF::new(20.0, 56.0, w - 40.0, 36.0);
    let ok_rc = RectF::new(w - 20.0 - 94.0, h - 18.0 - 34.0, 94.0, 34.0);
    let cancel_rc = RectF::new(ok_rc.x - 10.0 - 80.0, ok_rc.y, 80.0, 34.0);
    let reset_rc = RectF::new(20.0, ok_rc.y, 112.0, 34.0);
    let preview_h = 84.0f32;
    let preview_rc = RectF::new(20.0, ok_rc.y - 14.0 - preview_h, w - 40.0, preview_h);
    let list_y = search_rc.y + search_rc.h + 12.0;
    let list_h = (preview_rc.y - 12.0 - list_y).max(120.0);
    let list_rc = RectF::new(20.0, list_y, w - 40.0, list_h);
    (close_rc, search_rc, list_rc, preview_rc, reset_rc, cancel_rc, ok_rc)
}

/// Opens a modern Direct2D searchable system font picker dialog.
/// Returns `Some("")` if user resets to default font, `Some(family)` on OK, or `None` on Cancel.
pub fn pick_font_dialog(current_family: &str) -> Option<String> {
    use crate::d2d::{effective_scale, global_palette, list_installed_font_families, HwndSurface, DEFAULT_FONT_FAMILY};
    use windows::Win32::Graphics::Dwm::{
        DwmSetWindowAttribute, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
    };
    use windows::Win32::Graphics::Gdi::{CreateSolidBrush, InvalidateRect};
    use windows::Win32::UI::WindowsAndMessaging::{
        GetClientRect, LoadCursorW, MoveWindow, IDC_ARROW,
    };

    unsafe {
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let cls = to_wide("DesktopOrganizerFontPickerDlg");
        let wc = WNDCLASSW {
            style: windows::Win32::UI::WindowsAndMessaging::CS_DBLCLKS,
            lpfnWndProc: Some(font_picker_wnd_proc),
            hInstance: hinst.into(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: PCWSTR(cls.as_ptr()),
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);

        let all_fonts = list_installed_font_families();
        let cur_sel = if current_family.trim().is_empty() {
            DEFAULT_FONT_FAMILY.to_string()
        } else {
            current_family.trim().to_string()
        };
        let pal = global_palette();
        let width_dip = 520.0f32;
        let height_dip = 540.0f32;
        let (sw, sh) = screen_size();
        let init_sc = (do_core::native::dpi_scale() as f32) * crate::d2d::global_font_scale();
        let w = ((width_dip * init_sc).round() as i32).min(sw - 32);
        let h = ((height_dip * init_sc).round() as i32).min(sh - 32);
        let x = (sw - w) / 2;
        let y = (sh - h) / 2;

        let edit_brush =
            CreateSolidBrush(windows::Win32::Foundation::COLORREF(pal.panel_sub.to_colorref()));
        let (close_rc, search_rc, list_rc, preview_rc, reset_rc, cancel_rc, ok_rc) =
            font_picker_layout(width_dip, height_dip);

        let initial_scroll = all_fonts
            .iter()
            .position(|f| f.eq_ignore_ascii_case(&cur_sel))
            .map(|idx| ((idx as f32) * 34.0 - 80.0).max(0.0))
            .unwrap_or(0.0);

        let mut st = Box::new(FontPickerState {
            hwnd: HWND::default(),
            search_edit: HWND::default(),
            surface: None,
            pal,
            edit_brush,
            filtered: all_fonts.clone(),
            all_fonts,
            selected: cur_sel,
            scroll_y: initial_scroll,
            max_scroll: 0.0,
            hover_btn: None,
            hover_idx: None,
            dragging: None,
            close_rc,
            search_rc,
            list_rc,
            preview_rc,
            reset_rc,
            cancel_rc,
            ok_rc,
            row_rects: Vec::new(),
            result: None,
            done: false,
        });
        let st_ptr = &mut *st as *mut FontPickerState;

        let tw = to_wide(tr("选择全局字体", "Select Global Font"));
        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | windows::Win32::UI::WindowsAndMessaging::WS_EX_TOOLWINDOW,
            PCWSTR(cls.as_ptr()),
            PCWSTR(tw.as_ptr()),
            WS_POPUP,
            x,
            y,
            w,
            h,
            HWND::default(),
            HMENU::default(),
            hinst,
            None,
        )
        .ok()?;
        st.hwnd = hwnd;
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, st_ptr as isize);

        let round_pref: u32 = DWMWCP_ROUND.0 as u32;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &round_pref as *const u32 as *const _,
            std::mem::size_of::<u32>() as u32,
        );

        let sc = effective_scale(hwnd).max(0.5);
        let real_w = ((width_dip * sc).round() as i32).min(sw - 32);
        let real_h = ((height_dip * sc).round() as i32).min(sh - 32);
        if real_w != w || real_h != h {
            let rx = (sw - real_w) / 2;
            let ry = (sh - real_h) / 2;
            let _ = MoveWindow(hwnd, rx, ry, real_w, real_h, false);
        }

        let mut crc = windows::Win32::Foundation::RECT::default();
        let _ = GetClientRect(hwnd, &mut crc);
        st.surface = HwndSurface::new(hwnd, crc.right.max(1) as u32, crc.bottom.max(1) as u32).ok();

        let font = create_ui_font((14.5 * sc).round() as i32, false);
        let edit_cls = to_wide("EDIT");
        let ex = ((search_rc.x + 12.0) * sc).round() as i32;
        let ey = ((search_rc.y + 8.0) * sc).round() as i32;
        let ew = ((search_rc.w - 24.0) * sc).round() as i32;
        let eh = ((search_rc.h - 16.0) * sc).round() as i32;
        let h_edit = CreateWindowExW(
            Default::default(),
            PCWSTR(edit_cls.as_ptr()),
            PCWSTR::null(),
            WS_CHILD
                | WS_VISIBLE
                | WS_TABSTOP
                | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(ES_AUTOHSCROLL as u32),
            ex,
            ey,
            ew,
            eh,
            hwnd,
            HMENU(201 as *mut _),
            hinst,
            None,
        )
        .unwrap_or_default();
        set_font(h_edit, font);
        let cue = to_wide(tr("搜索已安装的系统字体（如 微软雅黑 / 楷体 / 思源 / Segoe）…", "Filter installed system fonts…"));
        SendMessageW(h_edit, 0x1501, WPARAM(1), LPARAM(cue.as_ptr() as isize));
        st.search_edit = h_edit;

        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = InvalidateRect(hwnd, None, false);
        try_force_foreground(hwnd);
        let _ = SetFocus(h_edit);

        let mut msg = MSG::default();
        while !st.done && GetMessageW(&mut msg, HWND::default(), 0, 0).as_bool() {
            if msg.message == WM_KEYDOWN {
                if msg.wParam.0 == 0x0D {
                    let chosen = if st.selected.eq_ignore_ascii_case(DEFAULT_FONT_FAMILY) {
                        String::new()
                    } else {
                        st.selected.clone()
                    };
                    st.result = Some(chosen);
                    st.done = true;
                    break;
                }
                if msg.wParam.0 == 0x1B {
                    st.done = true;
                    break;
                }
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        st.surface = None;
        let _ = DestroyWindow(hwnd);
        let _ = DeleteObject(font);
        let _ = DeleteObject(st.edit_brush);
        st.result
    }
}

fn paint_font_picker(st: &mut FontPickerState) {
    use crate::d2d::{effective_scale, FontWeight, Painter, TextAlign, DEFAULT_FONT_FAMILY};
    use crate::overlay_widgets::RectF;
    use do_core::palette::Rgba;
    use windows::Win32::UI::WindowsAndMessaging::GetClientRect;

    let sc = effective_scale(st.hwnd).max(0.5);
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

    let (close_rc, search_rc, list_rc, preview_rc, reset_rc, cancel_rc, ok_rc) =
        font_picker_layout(w, h);
    st.close_rc = close_rc;
    st.search_rc = search_rc;
    st.list_rc = list_rc;
    st.preview_rc = preview_rc;
    st.reset_rc = reset_rc;
    st.cancel_rc = cancel_rc;
    st.ok_rc = ok_rc;

    // Outer frame
    p.stroke_rounded_rect(0.5, 0.5, w - 1.0, h - 1.0, 12.0, pal.panel_border, 1.2, false);

    // Header
    p.fill_rounded_rect(20.0, 14.0, 4.0, 18.0, 2.0, pal.accent);
    let hdr = format!(
        "{} ({})",
        tr("选择全局字体", "Select Global Font"),
        st.filtered.len()
    );
    p.draw_text(&hdr, 32.0, 10.0, w - 88.0, 26.0, 14.5, FontWeight::SemiBold, pal.text, TextAlign::Left, true, false);
    if st.hover_btn == Some("close") {
        p.fill_rounded_rect(close_rc.x, close_rc.y, close_rc.w, close_rc.h, 7.0, pal.panel_sub);
    }
    p.draw_text("×", close_rc.x, close_rc.y - 1.0, close_rc.w, close_rc.h, 16.0, FontWeight::Normal, pal.text_sub, TextAlign::Center, true, false);
    p.draw_line(20.0, 44.0, w - 20.0, 44.0, pal.divider.with_alpha(90), 1.0);

    // Search input frame
    p.fill_rounded_rect(search_rc.x, search_rc.y, search_rc.w, search_rc.h, 8.0, pal.panel_sub);
    p.stroke_rounded_rect(search_rc.x, search_rc.y, search_rc.w, search_rc.h, 8.0, pal.accent.with_alpha(160), 1.2, false);

    // Scrollable font list
    p.fill_rounded_rect(list_rc.x, list_rc.y, list_rc.w, list_rc.h, 9.0, pal.panel_sub.with_alpha(180));
    p.stroke_rounded_rect(list_rc.x, list_rc.y, list_rc.w, list_rc.h, 9.0, pal.panel_border, 1.0, false);

    let row_h = 34.0f32;
    let total_h = (st.filtered.len() as f32) * row_h + 8.0;
    st.max_scroll = (total_h - list_rc.h).max(0.0);
    st.scroll_y = st.scroll_y.clamp(0.0, st.max_scroll);

    st.row_rects.clear();
    p.push_clip(list_rc.x + 2.0, list_rc.y + 2.0, list_rc.w - 4.0, list_rc.h - 4.0);
    if st.filtered.is_empty() {
        p.draw_text(
            tr("未找到匹配的字体名称", "No matching fonts found"),
            list_rc.x,
            list_rc.y + 24.0,
            list_rc.w,
            26.0,
            12.5,
            FontWeight::Normal,
            pal.text_sub,
            TextAlign::Center,
            true,
            false,
        );
    } else {
        let first_vis = ((st.scroll_y / row_h).floor() as usize).saturating_sub(1);
        let vis_count = ((list_rc.h / row_h).ceil() as usize) + 3;
        let end_vis = (first_vis + vis_count).min(st.filtered.len());
        for idx in first_vis..end_vis {
            let fam = &st.filtered[idx];
            let ry = list_rc.y + 4.0 + (idx as f32) * row_h - st.scroll_y;
            let rrc = RectF::new(list_rc.x + 6.0, ry, list_rc.w - 18.0, row_h - 3.0);
            let is_sel = fam.eq_ignore_ascii_case(&st.selected);
            if is_sel {
                p.fill_rounded_rect(rrc.x, rrc.y, rrc.w, rrc.h, 6.0, pal.accent.with_alpha(48));
                p.stroke_rounded_rect(rrc.x, rrc.y, rrc.w, rrc.h, 6.0, pal.accent.with_alpha(170), 1.0, false);
            } else if st.hover_idx == Some(idx) {
                p.fill_rounded_rect(rrc.x, rrc.y, rrc.w, rrc.h, 6.0, pal.panel_border.with_alpha(85));
            }
            let disp = if fam.eq_ignore_ascii_case(DEFAULT_FONT_FAMILY) {
                format!("{} {}", fam, tr("（默认）", "(Default)"))
            } else {
                fam.clone()
            };
            p.draw_text(
                &disp,
                rrc.x + 10.0,
                rrc.y,
                rrc.w * 0.56,
                rrc.h,
                12.0,
                if is_sel { FontWeight::SemiBold } else { FontWeight::Normal },
                if is_sel { pal.accent_text } else { pal.text },
                TextAlign::Left,
                true,
                false,
            );
            // Sample in its own actual font family
            p.draw_text_family(
                fam,
                "桌面助手 Abc 123",
                rrc.x + rrc.w * 0.56 + 6.0,
                rrc.y,
                rrc.w * 0.44 - 14.0,
                rrc.h,
                12.5,
                FontWeight::Normal,
                pal.text_sub,
                TextAlign::Right,
                true,
                false,
            );
            st.row_rects.push((idx, rrc));
        }
        // Subtle scrollbar thumb
        if st.max_scroll > 0.0 {
            let track_h = list_rc.h - 12.0;
            let thumb_h = ((list_rc.h / total_h) * track_h).clamp(24.0, track_h);
            let thumb_y = list_rc.y + 6.0 + (st.scroll_y / st.max_scroll) * (track_h - thumb_h);
            p.fill_rounded_rect(list_rc.x + list_rc.w - 8.0, thumb_y, 4.0, thumb_h, 2.0, pal.panel_border);
        }
    }
    p.pop_clip();

    // Live preview card
    p.fill_rounded_rect(preview_rc.x, preview_rc.y, preview_rc.w, preview_rc.h, 9.0, pal.panel_sub);
    p.stroke_rounded_rect(preview_rc.x, preview_rc.y, preview_rc.w, preview_rc.h, 9.0, pal.panel_border, 1.0, false);
    p.draw_text(
        &format!("{}{}", tr("实时预览 · ", "Live Preview · "), st.selected),
        preview_rc.x + 12.0,
        preview_rc.y + 6.0,
        preview_rc.w - 24.0,
        18.0,
        10.5,
        FontWeight::Normal,
        pal.text_sub,
        TextAlign::Left,
        true,
        false,
    );
    p.draw_text_family(
        &st.selected,
        "桌面助手 Desktop Assistant · 清爽高效 0123456789",
        preview_rc.x + 12.0,
        preview_rc.y + 26.0,
        preview_rc.w - 24.0,
        28.0,
        15.5,
        FontWeight::SemiBold,
        pal.text,
        TextAlign::Left,
        true,
        false,
    );
    p.draw_text_family(
        &st.selected,
        "The quick brown fox jumps over the lazy dog · 待办、日历与硬件监控",
        preview_rc.x + 12.0,
        preview_rc.y + 54.0,
        preview_rc.w - 24.0,
        22.0,
        11.5,
        FontWeight::Normal,
        pal.text_sub,
        TextAlign::Left,
        true,
        false,
    );

    // Buttons: Reset Default / Cancel / OK
    let reset_bg = if st.hover_btn == Some("reset") { pal.panel_border.with_alpha(120) } else { pal.panel_sub };
    p.fill_rounded_rect(reset_rc.x, reset_rc.y, reset_rc.w, reset_rc.h, 8.0, reset_bg);
    p.stroke_rounded_rect(reset_rc.x, reset_rc.y, reset_rc.w, reset_rc.h, 8.0, pal.panel_border, 1.0, false);
    p.draw_text(tr("恢复默认字体", "Reset Default"), reset_rc.x, reset_rc.y, reset_rc.w, reset_rc.h, 12.0, FontWeight::Normal, pal.text, TextAlign::Center, true, false);

    let cancel_bg = if st.hover_btn == Some("cancel") { pal.panel_border.with_alpha(120) } else { pal.panel_sub };
    p.fill_rounded_rect(cancel_rc.x, cancel_rc.y, cancel_rc.w, cancel_rc.h, 8.0, cancel_bg);
    p.stroke_rounded_rect(cancel_rc.x, cancel_rc.y, cancel_rc.w, cancel_rc.h, 8.0, pal.panel_border, 1.0, false);
    p.draw_text(tr("取消", "Cancel"), cancel_rc.x, cancel_rc.y, cancel_rc.w, cancel_rc.h, 12.5, FontWeight::Normal, pal.text, TextAlign::Center, true, false);

    let ok_bg = if st.hover_btn == Some("ok") { pal.accent.with_alpha(230) } else { pal.accent };
    p.fill_rounded_rect(ok_rc.x, ok_rc.y, ok_rc.w, ok_rc.h, 8.0, ok_bg);
    p.draw_text(tr("确定应用", "Apply"), ok_rc.x, ok_rc.y, ok_rc.w, ok_rc.h, 12.5, FontWeight::SemiBold, Rgba::rgb(255, 255, 255), TextAlign::Center, true, false);

    let _ = surf.end_draw();
    st.surface = Some(surf);
}

unsafe extern "system" fn font_picker_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    use crate::d2d::DEFAULT_FONT_FAMILY;
    use windows::Win32::Graphics::Gdi::{
        BeginPaint, EndPaint, InvalidateRect, SetBkColor, SetTextColor, HDC, PAINTSTRUCT,
    };
    use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture};
    use windows::Win32::UI::WindowsAndMessaging::{
        GetCursorPos, GetWindowRect, WM_CTLCOLOREDIT, WM_ERASEBKGND, WM_LBUTTONDBLCLK,
        WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_PAINT,
    };

    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut FontPickerState;
    if !ptr.is_null() {
        let st = &mut *ptr;
        match msg {
            WM_ERASEBKGND => return LRESULT(1),
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let _ = BeginPaint(hwnd, &mut ps);
                paint_font_picker(st);
                let _ = EndPaint(hwnd, &ps);
                return LRESULT(0);
            }
            WM_CTLCOLOREDIT => {
                let hdc = HDC(wparam.0 as *mut _);
                SetTextColor(hdc, windows::Win32::Foundation::COLORREF(st.pal.text.to_colorref()));
                SetBkColor(hdc, windows::Win32::Foundation::COLORREF(st.pal.panel_sub.to_colorref()));
                return LRESULT(st.edit_brush.0 as isize);
            }
            WM_COMMAND => {
                // EN_CHANGE = 0x0300 on control id 201
                let id = (wparam.0 & 0xFFFF) as u16;
                let code = ((wparam.0 >> 16) & 0xFFFF) as u16;
                if id == 201 && code == 0x0300 {
                    let q = get_edit_text(st.search_edit).trim().to_lowercase();
                    st.filtered = if q.is_empty() {
                        st.all_fonts.clone()
                    } else {
                        st.all_fonts
                            .iter()
                            .filter(|f| f.to_lowercase().contains(&q))
                            .cloned()
                            .collect()
                    };
                    st.scroll_y = 0.0;
                    let _ = InvalidateRect(hwnd, None, false);
                    return LRESULT(0);
                }
            }
            WM_MOUSEWHEEL => {
                let delta = ((wparam.0 >> 16) as i16) as f32 / 120.0;
                st.scroll_y = (st.scroll_y - delta * 84.0).clamp(0.0, st.max_scroll);
                let _ = InvalidateRect(hwnd, None, false);
                return LRESULT(0);
            }
            WM_MOUSEMOVE => {
                let sc = crate::d2d::effective_scale(hwnd).max(0.5);
                let mx = ((lparam.0 & 0xFFFF) as i16 as f32) / sc;
                let my = (((lparam.0 >> 16) & 0xFFFF) as i16 as f32) / sc;
                if let Some((sx, sy, wl, wt)) = st.dragging {
                    let mut pt = windows::Win32::Foundation::POINT::default();
                    let _ = GetCursorPos(&mut pt);
                    let _ = SetWindowPos(
                        hwnd,
                        HWND::default(),
                        wl + (pt.x - sx),
                        wt + (pt.y - sy),
                        0,
                        0,
                        SWP_NOSIZE | SWP_NOACTIVATE | windows::Win32::UI::WindowsAndMessaging::SWP_NOZORDER,
                    );
                    return LRESULT(0);
                }
                let next_btn = if st.close_rc.contains(mx, my) {
                    Some("close")
                } else if st.reset_rc.contains(mx, my) {
                    Some("reset")
                } else if st.cancel_rc.contains(mx, my) {
                    Some("cancel")
                } else if st.ok_rc.contains(mx, my) {
                    Some("ok")
                } else {
                    None
                };
                let next_idx = if st.list_rc.contains(mx, my) {
                    st.row_rects
                        .iter()
                        .find(|(_, rc)| rc.contains(mx, my))
                        .map(|(i, _)| *i)
                } else {
                    None
                };
                if next_btn != st.hover_btn || next_idx != st.hover_idx {
                    st.hover_btn = next_btn;
                    st.hover_idx = next_idx;
                    let _ = InvalidateRect(hwnd, None, false);
                }
                return LRESULT(0);
            }
            WM_LBUTTONDOWN => {
                let sc = crate::d2d::effective_scale(hwnd).max(0.5);
                let mx = ((lparam.0 & 0xFFFF) as i16 as f32) / sc;
                let my = (((lparam.0 >> 16) & 0xFFFF) as i16 as f32) / sc;
                if st.ok_rc.contains(mx, my) {
                    let chosen = if st.selected.eq_ignore_ascii_case(DEFAULT_FONT_FAMILY) {
                        String::new()
                    } else {
                        st.selected.clone()
                    };
                    st.result = Some(chosen);
                    st.done = true;
                    return LRESULT(0);
                }
                if st.reset_rc.contains(mx, my) {
                    st.result = Some(String::new());
                    st.done = true;
                    return LRESULT(0);
                }
                if st.cancel_rc.contains(mx, my) || st.close_rc.contains(mx, my) {
                    st.done = true;
                    return LRESULT(0);
                }
                if st.search_rc.contains(mx, my) {
                    let _ = SetFocus(st.search_edit);
                    return LRESULT(0);
                }
                if st.list_rc.contains(mx, my) {
                    if let Some((idx, _)) = st.row_rects.iter().find(|(_, rc)| rc.contains(mx, my)) {
                        if let Some(fam) = st.filtered.get(*idx).cloned() {
                            st.selected = fam;
                            let _ = InvalidateRect(hwnd, None, false);
                        }
                    }
                    return LRESULT(0);
                }
                if my < 44.0 {
                    let mut wrc = windows::Win32::Foundation::RECT::default();
                    let _ = GetWindowRect(hwnd, &mut wrc);
                    let mut pt = windows::Win32::Foundation::POINT::default();
                    let _ = GetCursorPos(&mut pt);
                    st.dragging = Some((pt.x, pt.y, wrc.left, wrc.top));
                    SetCapture(hwnd);
                }
                return LRESULT(0);
            }
            WM_LBUTTONDBLCLK => {
                let sc = crate::d2d::effective_scale(hwnd).max(0.5);
                let mx = ((lparam.0 & 0xFFFF) as i16 as f32) / sc;
                let my = (((lparam.0 >> 16) & 0xFFFF) as i16 as f32) / sc;
                if st.list_rc.contains(mx, my) {
                    if let Some((idx, _)) = st.row_rects.iter().find(|(_, rc)| rc.contains(mx, my)) {
                        if let Some(fam) = st.filtered.get(*idx).cloned() {
                            st.result = Some(if fam.eq_ignore_ascii_case(DEFAULT_FONT_FAMILY) {
                                String::new()
                            } else {
                                fam
                            });
                            st.done = true;
                        }
                    }
                    return LRESULT(0);
                }
            }
            WM_LBUTTONUP => {
                if st.dragging.take().is_some() {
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
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

// =========================================================================
// OCR Success Tip Dialog with "下次不再提醒" checkbox
// =========================================================================

struct TipState {
    chk: HWND,
    dont_remind: bool,
    done: bool,
}

/// Returns `true` if user checked "下次不再提醒"
pub fn show_ocr_success_tip() -> bool {
    unsafe {
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let cls = to_wide("DesktopOrganizerOcrTipDlg");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(tip_wnd_proc),
            hInstance: hinst.into(),
            hCursor: windows::Win32::UI::WindowsAndMessaging::LoadCursorW(None, windows::Win32::UI::WindowsAndMessaging::IDC_ARROW).unwrap_or_default(),
            hbrBackground: windows::Win32::Graphics::Gdi::HBRUSH(GetStockObject(WHITE_BRUSH).0),
            lpszClassName: PCWSTR(cls.as_ptr()),
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);

        let (sw, sh) = screen_size();
        let w = sc(420).min(sw - 32);
        let h = sc(152).min(sh - 32);
        let mut st = Box::new(TipState {
            chk: HWND::default(),
            dont_remind: false,
            done: false,
        });
        let st_ptr = &mut *st as *mut TipState;
        let tw = to_wide("识字完成");
        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_DLGMODALFRAME,
            PCWSTR(cls.as_ptr()),
            PCWSTR(tw.as_ptr()),
            WS_POPUP | WS_CAPTION | WS_SYSMENU,
            (sw - w) / 2,
            (sh - h) / 2,
            w,
            h,
            HWND::default(),
            HMENU::default(),
            hinst,
            None,
        )
        .unwrap_or_default();
        if hwnd.0.is_null() {
            return false;
        }
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, st_ptr as isize);

        let font = create_ui_font(sc(15), false);
        let static_cls = to_wide("STATIC");
        let btn_cls = to_wide("BUTTON");

        let msg_w = to_wide("识别成功，已写入剪贴板，按 Ctrl+V 即可粘贴。");
        let h_lbl = CreateWindowExW(
            Default::default(),
            PCWSTR(static_cls.as_ptr()),
            PCWSTR(msg_w.as_ptr()),
            WS_CHILD | WS_VISIBLE,
            sc(18),
            sc(18),
            w - sc(40),
            sc(26),
            hwnd,
            HMENU::default(),
            hinst,
            None,
        )
        .unwrap_or_default();
        set_font(h_lbl, font);

        let chk_w = to_wide("下次不再提醒");
        let h_chk = CreateWindowExW(
            Default::default(),
            PCWSTR(btn_cls.as_ptr()),
            PCWSTR(chk_w.as_ptr()),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(BS_AUTOCHECKBOX as u32),
            sc(18),
            sc(72),
            sc(140),
            sc(24),
            hwnd,
            HMENU(102 as *mut _),
            hinst,
            None,
        )
        .unwrap_or_default();
        set_font(h_chk, font);
        st.chk = h_chk;

        let ok_w = to_wide("知道了");
        let h_ok = CreateWindowExW(
            Default::default(),
            PCWSTR(btn_cls.as_ptr()),
            PCWSTR(ok_w.as_ptr()),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(BS_DEFPUSHBUTTON as u32),
            w - sc(108),
            sc(68),
            sc(84),
            sc(30),
            hwnd,
            HMENU(1 as *mut _),
            hinst,
            None,
        )
        .unwrap_or_default();
        set_font(h_ok, font);

        let _ = ShowWindow(hwnd, SW_SHOW);
        try_force_foreground(hwnd);

        let mut msg = MSG::default();
        while !st.done && GetMessageW(&mut msg, HWND::default(), 0, 0).as_bool() {
            if msg.message == WM_KEYDOWN && (msg.wParam.0 == 0x0D || msg.wParam.0 == 0x1B) {
                st.dont_remind = SendMessageW(st.chk, BM_GETCHECK, WPARAM(0), LPARAM(0)).0 == 1;
                st.done = true;
                break;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        let _ = DestroyWindow(hwnd);
        let _ = DeleteObject(font);
        st.dont_remind
    }
}

unsafe extern "system" fn tip_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut TipState;
    if !ptr.is_null() {
        let st = &mut *ptr;
        if msg == WM_COMMAND && (wparam.0 & 0xFFFF) == 1 {
            st.dont_remind = SendMessageW(st.chk, BM_GETCHECK, WPARAM(0), LPARAM(0)).0 == 1;
            st.done = true;
            return LRESULT(0);
        }
        if msg == WM_CLOSE {
            st.done = true;
            return LRESULT(0);
        }
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}


// =========================================================================
// NoteEditorWindow (430x360 paper-colored sticky note editor)
// =========================================================================

#[derive(Debug, Clone)]
pub enum NoteEditOutcome {
    Saved(NoteItem),
    Deleted(String),
    Cancelled,
}

struct NoteEditorState {
    hwnd: HWND,
    item: NoteItem,
    is_new: bool,
    title_edit: HWND,
    body_edit: HWND,
    surface: Option<crate::d2d::HwndSurface>,
    paper_brush: windows::Win32::Graphics::Gdi::HBRUSH,
    card_brush: windows::Win32::Graphics::Gdi::HBRUSH,
    hover_btn: Option<&'static str>,
    hover_color: Option<usize>,
    dragging: Option<(i32, i32, i32, i32)>,
    close_rc: crate::overlay_widgets::RectF,
    title_rc: crate::overlay_widgets::RectF,
    body_rc: crate::overlay_widgets::RectF,
    color_rcs: Vec<crate::overlay_widgets::RectF>,
    del_rc: crate::overlay_widgets::RectF,
    cancel_rc: crate::overlay_widgets::RectF,
    save_rc: crate::overlay_widgets::RectF,
    outcome: NoteEditOutcome,
    done: bool,
}

fn note_editor_colors(hex: &str) -> (do_core::palette::Rgba, do_core::palette::Rgba, do_core::palette::Rgba, do_core::palette::Rgba) {
    use do_core::palette::{self, Rgba};
    let paper = Rgba::from_hex(hex).unwrap_or(Rgba::rgb(0xFF, 0xF3, 0xB0));
    // Slightly richer header strip, softer bright inner card for crisp text contrast, subtle ink border
    let header = palette::mix(paper, Rgba::rgb(0xB8, 0x98, 0x60), 0.14);
    let card = palette::mix(paper, Rgba::rgb(255, 255, 255), 0.56);
    let border = palette::mix(paper, Rgba::rgb(0x64, 0x54, 0x3C), 0.28);
    (paper, header, card, border)
}

fn note_editor_layout(
    w: f32,
    h: f32,
) -> (
    crate::overlay_widgets::RectF,
    crate::overlay_widgets::RectF,
    crate::overlay_widgets::RectF,
    Vec<crate::overlay_widgets::RectF>,
    crate::overlay_widgets::RectF,
    crate::overlay_widgets::RectF,
    crate::overlay_widgets::RectF,
) {
    use crate::overlay_widgets::RectF;
    let close_rc = RectF::new(w - 40.0, 9.0, 28.0, 28.0);
    let title_rc = RectF::new(20.0, 56.0, w - 40.0, 38.0);
    let save_rc = RectF::new(w - 20.0 - 92.0, h - 18.0 - 34.0, 92.0, 34.0);
    let cancel_rc = RectF::new(save_rc.x - 10.0 - 78.0, save_rc.y, 78.0, 34.0);
    let del_rc = RectF::new(20.0, save_rc.y, 74.0, 34.0);
    let color_y = save_rc.y - 36.0;
    let mut color_rcs = Vec::with_capacity(note_store::COLORS.len());
    let start_cx = 64.0f32;
    for i in 0..note_store::COLORS.len() {
        color_rcs.push(RectF::new(start_cx + (i as f32) * 32.0, color_y, 24.0, 24.0));
    }
    let body_y = title_rc.y + title_rc.h + 12.0;
    let body_h = (color_y - 12.0 - body_y).max(120.0);
    let body_rc = RectF::new(20.0, body_y, w - 40.0, body_h);
    (close_rc, title_rc, body_rc, color_rcs, del_rc, cancel_rc, save_rc)
}

pub fn show_note_editor(note: &NoteItem) -> NoteEditOutcome {
    use crate::d2d::{effective_scale, HwndSurface};
    use windows::Win32::Graphics::Dwm::{
        DwmSetWindowAttribute, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
    };
    use windows::Win32::Graphics::Gdi::{CreateSolidBrush, InvalidateRect};
    use windows::Win32::UI::WindowsAndMessaging::{
        GetClientRect, LoadCursorW, MoveWindow, IDC_ARROW,
    };

    unsafe {
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let cls = to_wide("DesktopOrganizerNoteEditorD2D");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(note_editor_proc),
            hInstance: hinst.into(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: PCWSTR(cls.as_ptr()),
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);

        let is_new = note.title.trim().is_empty() && note.text.trim().is_empty();
        let width_dip = 480.0f32;
        let height_dip = 448.0f32;
        let (sw, sh) = screen_size();
        let init_sc = (do_core::native::dpi_scale() as f32) * crate::d2d::global_font_scale();
        let w = ((width_dip * init_sc).round() as i32).min(sw - 32);
        let h = ((height_dip * init_sc).round() as i32).min(sh - 32);

        let (paper, _hdr, card, _bdr) = note_editor_colors(&note.color);
        let paper_brush =
            CreateSolidBrush(windows::Win32::Foundation::COLORREF(paper.to_colorref()));
        let card_brush =
            CreateSolidBrush(windows::Win32::Foundation::COLORREF(card.to_colorref()));
        let (close_rc, title_rc, body_rc, color_rcs, del_rc, cancel_rc, save_rc) =
            note_editor_layout(width_dip, height_dip);

        let mut st = Box::new(NoteEditorState {
            hwnd: HWND::default(),
            item: note.clone(),
            is_new,
            title_edit: HWND::default(),
            body_edit: HWND::default(),
            surface: None,
            paper_brush,
            card_brush,
            hover_btn: None,
            hover_color: None,
            dragging: None,
            close_rc,
            title_rc,
            body_rc,
            color_rcs,
            del_rc,
            cancel_rc,
            save_rc,
            outcome: NoteEditOutcome::Cancelled,
            done: false,
        });
        let st_ptr = &mut *st as *mut NoteEditorState;

        let tw = to_wide(if is_new {
            tr("新建便条", "New Note")
        } else {
            tr("编辑便条", "Edit Note")
        });
        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | windows::Win32::UI::WindowsAndMessaging::WS_EX_TOOLWINDOW,
            PCWSTR(cls.as_ptr()),
            PCWSTR(tw.as_ptr()),
            WS_POPUP,
            (sw - w) / 2,
            (sh - h) / 2,
            w,
            h,
            HWND::default(),
            HMENU::default(),
            hinst,
            None,
        )
        .unwrap_or_default();
        if hwnd.0.is_null() {
            let _ = DeleteObject(paper_brush);
            let _ = DeleteObject(card_brush);
            return NoteEditOutcome::Cancelled;
        }
        st.hwnd = hwnd;
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, st_ptr as isize);

        let round_pref: u32 = DWMWCP_ROUND.0 as u32;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &round_pref as *const u32 as *const _,
            std::mem::size_of::<u32>() as u32,
        );

        let sc = effective_scale(hwnd).max(0.5);
        let real_w = ((width_dip * sc).round() as i32).min(sw - 32);
        let real_h = ((height_dip * sc).round() as i32).min(sh - 32);
        if real_w != w || real_h != h {
            let _ = MoveWindow(hwnd, (sw - real_w) / 2, (sh - real_h) / 2, real_w, real_h, false);
        }

        let mut crc = windows::Win32::Foundation::RECT::default();
        let _ = GetClientRect(hwnd, &mut crc);
        st.surface = HwndSurface::new(hwnd, crc.right.max(1) as u32, crc.bottom.max(1) as u32).ok();

        let font = create_ui_font((14.5 * sc).round() as i32, false);
        let font_bold = create_ui_font((15.5 * sc).round() as i32, true);
        let edit_cls = to_wide("EDIT");

        let title_w = to_wide(&note.title);
        let h_title = CreateWindowExW(
            Default::default(),
            PCWSTR(edit_cls.as_ptr()),
            PCWSTR(title_w.as_ptr()),
            WS_CHILD
                | WS_VISIBLE
                | WS_TABSTOP
                | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(ES_AUTOHSCROLL as u32),
            ((title_rc.x + 12.0) * sc).round() as i32,
            ((title_rc.y + 8.0) * sc).round() as i32,
            ((title_rc.w - 24.0) * sc).round() as i32,
            ((title_rc.h - 16.0) * sc).round() as i32,
            hwnd,
            HMENU(201 as *mut _),
            hinst,
            None,
        )
        .unwrap_or_default();
        set_font(h_title, font_bold);
        let title_cue = to_wide(tr("输入标题（可选）…", "Title (optional)…"));
        SendMessageW(h_title, 0x1501, WPARAM(1), LPARAM(title_cue.as_ptr() as isize));
        st.title_edit = h_title;

        let body_crlf = note.text.replace("\r\n", "\n").replace('\n', "\r\n");
        let body_w = to_wide(&body_crlf);
        let h_body = CreateWindowExW(
            Default::default(),
            PCWSTR(edit_cls.as_ptr()),
            PCWSTR(body_w.as_ptr()),
            WS_CHILD
                | WS_VISIBLE
                | WS_VSCROLL
                | WS_TABSTOP
                | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(
                    (ES_MULTILINE | ES_WANTRETURN | ES_AUTOVSCROLL) as u32,
                ),
            ((body_rc.x + 12.0) * sc).round() as i32,
            ((body_rc.y + 10.0) * sc).round() as i32,
            ((body_rc.w - 22.0) * sc).round() as i32,
            ((body_rc.h - 20.0) * sc).round() as i32,
            hwnd,
            HMENU(202 as *mut _),
            hinst,
            None,
        )
        .unwrap_or_default();
        set_font(h_body, font);
        st.body_edit = h_body;

        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = InvalidateRect(hwnd, None, false);
        try_force_foreground(hwnd);
        let _ = SetFocus(h_body);

        let mut msg = MSG::default();
        while !st.done && GetMessageW(&mut msg, HWND::default(), 0, 0).as_bool() {
            if msg.message == WM_KEYDOWN && msg.wParam.0 == 0x1B {
                st.done = true;
                break;
            }
            if msg.message == WM_KEYDOWN && msg.wParam.0 == 0x0D {
                let ctrl = (windows::Win32::UI::Input::KeyboardAndMouse::GetKeyState(0x11) as u16 & 0x8000) != 0;
                if ctrl {
                    st.item.title = get_edit_text(st.title_edit);
                    st.item.text = get_edit_text(st.body_edit).replace("\r\n", "\n");
                    st.outcome = NoteEditOutcome::Saved(st.item.clone());
                    st.done = true;
                    break;
                }
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        st.surface = None;
        let _ = DestroyWindow(hwnd);
        let _ = DeleteObject(font);
        let _ = DeleteObject(font_bold);
        let _ = DeleteObject(st.paper_brush);
        let _ = DeleteObject(st.card_brush);
        st.outcome
    }
}

fn paint_note_editor(st: &mut NoteEditorState) {
    use crate::d2d::{effective_scale, global_palette, FontWeight, Painter, TextAlign};
    use do_core::palette::Rgba;
    use windows::Win32::UI::WindowsAndMessaging::GetClientRect;

    let sc = effective_scale(st.hwnd).max(0.5);
    let mut crc = windows::Win32::Foundation::RECT::default();
    unsafe {
        let _ = GetClientRect(st.hwnd, &mut crc);
    }
    let w = (crc.right as f32) / sc;
    let h = (crc.bottom as f32) / sc;
    let Some(surf) = st.surface.take() else { return };

    let (paper, header, card, border) = note_editor_colors(&st.item.color);
    let ink = Rgba::rgb(0x28, 0x24, 0x1E);
    let ink_sub = Rgba::rgb(0x6E, 0x62, 0x52);
    let accent = global_palette().accent;

    let Ok(rt) = surf.begin_draw(paper) else {
        st.surface = Some(surf);
        return;
    };
    let p = Painter::new(&rt);

    let (close_rc, title_rc, body_rc, color_rcs, del_rc, cancel_rc, save_rc) =
        note_editor_layout(w, h);
    st.close_rc = close_rc;
    st.title_rc = title_rc;
    st.body_rc = body_rc;
    st.color_rcs = color_rcs.clone();
    st.del_rc = del_rc;
    st.cancel_rc = cancel_rc;
    st.save_rc = save_rc;

    // Soft top header band
    p.fill_rounded_rect(0.0, 0.0, w, 46.0, 12.0, header);
    p.fill_rect(0.0, 32.0, w, 14.0, header);
    p.draw_line(0.0, 46.0, w, 46.0, border.with_alpha(120), 1.0);

    // Outer frame border
    p.stroke_rounded_rect(0.5, 0.5, w - 1.0, h - 1.0, 12.0, border.with_alpha(190), 1.3, false);

    // Header title + timestamp
    p.fill_rounded_rect(20.0, 14.0, 4.0, 18.0, 2.0, accent);
    let heading = if st.is_new {
        tr("新建便条", "New Note")
    } else {
        tr("编辑便条", "Edit Note")
    };
    p.draw_text(heading, 32.0, 10.0, 160.0, 26.0, 14.5, FontWeight::SemiBold, ink, TextAlign::Left, true, false);
    if !st.is_new {
        p.draw_text(
            &st.item.time_text(),
            190.0,
            10.0,
            w - 240.0,
            26.0,
            11.0,
            FontWeight::Normal,
            ink_sub,
            TextAlign::Right,
            true,
            false,
        );
    }

    // Close button (×)
    if st.hover_btn == Some("close") {
        p.fill_rounded_rect(close_rc.x, close_rc.y, close_rc.w, close_rc.h, 7.0, Rgba::argb(36, 0, 0, 0));
    }
    p.draw_text("×", close_rc.x, close_rc.y - 1.0, close_rc.w, close_rc.h, 16.0, FontWeight::Normal, ink, TextAlign::Center, true, false);

    // Title rounded card container
    p.fill_rounded_rect(title_rc.x, title_rc.y, title_rc.w, title_rc.h, 9.0, card);
    p.stroke_rounded_rect(title_rc.x, title_rc.y, title_rc.w, title_rc.h, 9.0, border.with_alpha(130), 1.0, false);

    // Body rounded card container
    p.fill_rounded_rect(body_rc.x, body_rc.y, body_rc.w, body_rc.h, 10.0, card);
    p.stroke_rounded_rect(body_rc.x, body_rc.y, body_rc.w, body_rc.h, 10.0, border.with_alpha(150), 1.1, false);

    // 8 circular pastel color swatches
    let swatch_y = color_rcs.first().map(|r| r.y).unwrap_or(h - 90.0);
    p.draw_text(tr("纸色", "Color"), 20.0, swatch_y, 40.0, 24.0, 11.5, FontWeight::SemiBold, ink_sub, TextAlign::Left, true, false);
    for (i, &hex) in note_store::COLORS.iter().enumerate() {
        let rc = color_rcs[i];
        let col = Rgba::from_hex(hex).unwrap_or(paper);
        let cx = rc.x + rc.w * 0.5;
        let cy = rc.y + rc.h * 0.5;
        let is_sel = st.item.color.eq_ignore_ascii_case(hex);
        let is_hov = st.hover_color == Some(i);
        p.fill_ellipse(cx, cy, 10.5, 10.5, col);
        let ring_col = if is_sel {
            ink
        } else if is_hov {
            accent
        } else {
            Rgba::argb(120, 90, 78, 62)
        };
        p.stroke_ellipse(cx, cy, 10.5, 10.5, ring_col, if is_sel { 2.0 } else { 1.1 });
        if is_sel {
            p.draw_text("✓", rc.x, rc.y, rc.w, rc.h, 11.5, FontWeight::Bold, ink, TextAlign::Center, true, false);
        }
    }

    // Shortcut hint to the right of swatches
    p.draw_text(
        tr("Ctrl+Enter 保存", "Ctrl+Enter to save"),
        324.0,
        swatch_y,
        w - 344.0,
        24.0,
        10.5,
        FontWeight::Normal,
        ink_sub,
        TextAlign::Right,
        true,
        false,
    );

    // Delete button (soft danger pill)
    let del_bg = if st.hover_btn == Some("delete") {
        Rgba::argb(230, 0xDC, 0x26, 0x26)
    } else {
        Rgba::argb(28, 0xDC, 0x26, 0x26)
    };
    let del_fg = if st.hover_btn == Some("delete") {
        Rgba::rgb(255, 255, 255)
    } else {
        Rgba::rgb(0xB9, 0x1C, 0x1C)
    };
    p.fill_rounded_rect(del_rc.x, del_rc.y, del_rc.w, del_rc.h, 8.0, del_bg);
    p.stroke_rounded_rect(del_rc.x, del_rc.y, del_rc.w, del_rc.h, 8.0, Rgba::argb(110, 0xDC, 0x26, 0x26), 1.0, false);
    p.draw_text(tr("销毁", "Delete"), del_rc.x, del_rc.y, del_rc.w, del_rc.h, 12.0, FontWeight::SemiBold, del_fg, TextAlign::Center, true, false);

    // Cancel button
    let cancel_bg = if st.hover_btn == Some("cancel") {
        Rgba::argb(46, 0, 0, 0)
    } else {
        card
    };
    p.fill_rounded_rect(cancel_rc.x, cancel_rc.y, cancel_rc.w, cancel_rc.h, 8.0, cancel_bg);
    p.stroke_rounded_rect(cancel_rc.x, cancel_rc.y, cancel_rc.w, cancel_rc.h, 8.0, border.with_alpha(170), 1.0, false);
    p.draw_text(tr("取消", "Cancel"), cancel_rc.x, cancel_rc.y, cancel_rc.w, cancel_rc.h, 12.5, FontWeight::Normal, ink, TextAlign::Center, true, false);

    // Primary Save button
    let save_bg = if st.hover_btn == Some("save") {
        accent.with_alpha(230)
    } else {
        accent
    };
    p.fill_rounded_rect(save_rc.x, save_rc.y, save_rc.w, save_rc.h, 8.0, save_bg);
    p.draw_text(tr("保存", "Save"), save_rc.x, save_rc.y, save_rc.w, save_rc.h, 12.5, FontWeight::SemiBold, Rgba::rgb(255, 255, 255), TextAlign::Center, true, false);

    let _ = surf.end_draw();
    st.surface = Some(surf);
}

unsafe extern "system" fn note_editor_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    use windows::Win32::Graphics::Gdi::{
        BeginPaint, CreateSolidBrush, EndPaint, InvalidateRect, SetBkColor, SetTextColor, HDC,
        PAINTSTRUCT,
    };
    use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture};
    use windows::Win32::UI::WindowsAndMessaging::{
        GetCursorPos, GetWindowRect, MoveWindow, WM_CTLCOLOREDIT, WM_ERASEBKGND, WM_LBUTTONDOWN,
        WM_LBUTTONUP, WM_MOUSEMOVE, WM_PAINT,
    };

    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut NoteEditorState;
    if !ptr.is_null() {
        let st = &mut *ptr;
        match msg {
            WM_ERASEBKGND => return LRESULT(1),
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let _ = BeginPaint(hwnd, &mut ps);
                paint_note_editor(st);
                let _ = EndPaint(hwnd, &ps);
                return LRESULT(0);
            }
            WM_CTLCOLOREDIT => {
                let hdc = HDC(wparam.0 as *mut _);
                let (_, _, card, _) = note_editor_colors(&st.item.color);
                let ink = do_core::palette::Rgba::rgb(0x28, 0x24, 0x1E);
                SetTextColor(hdc, windows::Win32::Foundation::COLORREF(ink.to_colorref()));
                SetBkColor(hdc, windows::Win32::Foundation::COLORREF(card.to_colorref()));
                return LRESULT(st.card_brush.0 as isize);
            }
            WM_MOUSEMOVE => {
                let sc = crate::d2d::effective_scale(hwnd).max(0.5);
                let mx = ((lparam.0 & 0xFFFF) as i16 as f32) / sc;
                let my = (((lparam.0 >> 16) & 0xFFFF) as i16 as f32) / sc;
                if let Some((sx, sy, wl, wt)) = st.dragging {
                    let mut pt = windows::Win32::Foundation::POINT::default();
                    let _ = GetCursorPos(&mut pt);
                    let _ = SetWindowPos(
                        hwnd,
                        HWND::default(),
                        wl + (pt.x - sx),
                        wt + (pt.y - sy),
                        0,
                        0,
                        SWP_NOSIZE | SWP_NOACTIVATE | windows::Win32::UI::WindowsAndMessaging::SWP_NOZORDER,
                    );
                    return LRESULT(0);
                }
                let next_btn = if st.close_rc.contains(mx, my) {
                    Some("close")
                } else if st.del_rc.contains(mx, my) {
                    Some("delete")
                } else if st.cancel_rc.contains(mx, my) {
                    Some("cancel")
                } else if st.save_rc.contains(mx, my) {
                    Some("save")
                } else {
                    None
                };
                let next_col = st
                    .color_rcs
                    .iter()
                    .enumerate()
                    .find(|(_, r)| r.contains(mx, my))
                    .map(|(i, _)| i);
                if next_btn != st.hover_btn || next_col != st.hover_color {
                    st.hover_btn = next_btn;
                    st.hover_color = next_col;
                    let _ = InvalidateRect(hwnd, None, false);
                }
                return LRESULT(0);
            }
            WM_LBUTTONDOWN => {
                let sc = crate::d2d::effective_scale(hwnd).max(0.5);
                let mx = ((lparam.0 & 0xFFFF) as i16 as f32) / sc;
                let my = (((lparam.0 >> 16) & 0xFFFF) as i16 as f32) / sc;
                if st.save_rc.contains(mx, my) {
                    st.item.title = get_edit_text(st.title_edit);
                    st.item.text = get_edit_text(st.body_edit).replace("\r\n", "\n");
                    st.outcome = NoteEditOutcome::Saved(st.item.clone());
                    st.done = true;
                    return LRESULT(0);
                }
                if st.cancel_rc.contains(mx, my) || st.close_rc.contains(mx, my) {
                    st.done = true;
                    return LRESULT(0);
                }
                if st.del_rc.contains(mx, my) {
                    if ask_yes_no(
                        tr("销毁便条", "Delete Note"),
                        tr("确定要永久销毁这张便条吗？此操作无法恢复。", "Permanently delete this note? This cannot be undone."),
                    ) {
                        st.outcome = NoteEditOutcome::Deleted(st.item.id.clone());
                        st.done = true;
                    }
                    return LRESULT(0);
                }
                for (i, rc) in st.color_rcs.iter().enumerate() {
                    if rc.contains(mx, my) {
                        st.item.color = note_store::COLORS[i].to_string();
                        let (paper, _, card, _) = note_editor_colors(&st.item.color);
                        let _ = DeleteObject(st.paper_brush);
                        let _ = DeleteObject(st.card_brush);
                        st.paper_brush = CreateSolidBrush(windows::Win32::Foundation::COLORREF(paper.to_colorref()));
                        st.card_brush = CreateSolidBrush(windows::Win32::Foundation::COLORREF(card.to_colorref()));
                        let _ = InvalidateRect(hwnd, None, false);
                        let _ = InvalidateRect(st.title_edit, None, true);
                        let _ = InvalidateRect(st.body_edit, None, true);
                        return LRESULT(0);
                    }
                }
                if st.title_rc.contains(mx, my) {
                    let _ = SetFocus(st.title_edit);
                    return LRESULT(0);
                }
                if st.body_rc.contains(mx, my) {
                    let _ = SetFocus(st.body_edit);
                    return LRESULT(0);
                }
                if my < 46.0 {
                    let mut wrc = windows::Win32::Foundation::RECT::default();
                    let _ = GetWindowRect(hwnd, &mut wrc);
                    let mut pt = windows::Win32::Foundation::POINT::default();
                    let _ = GetCursorPos(&mut pt);
                    st.dragging = Some((pt.x, pt.y, wrc.left, wrc.top));
                    SetCapture(hwnd);
                }
                return LRESULT(0);
            }
            WM_LBUTTONUP => {
                if st.dragging.take().is_some() {
                    let _ = ReleaseCapture();
                }
                return LRESULT(0);
            }
            0x02E0 /* WM_DPICHANGED */ => {
                if lparam.0 != 0 {
                    let suggested = *(lparam.0 as *const windows::Win32::Foundation::RECT);
                    let nw = (suggested.right - suggested.left).max(260);
                    let nh = (suggested.bottom - suggested.top).max(240);
                    let _ = MoveWindow(hwnd, suggested.left, suggested.top, nw, nh, false);
                    let sc = crate::d2d::effective_scale(hwnd).max(0.5);
                    if let Some(ref mut surf) = st.surface {
                        surf.resize(nw as u32, nh as u32);
                        surf.set_dpi(96.0 * sc);
                    }
                    let _ = MoveWindow(
                        st.title_edit,
                        ((st.title_rc.x + 12.0) * sc).round() as i32,
                        ((st.title_rc.y + 8.0) * sc).round() as i32,
                        ((st.title_rc.w - 24.0) * sc).round() as i32,
                        ((st.title_rc.h - 16.0) * sc).round() as i32,
                        true,
                    );
                    let _ = MoveWindow(
                        st.body_edit,
                        ((st.body_rc.x + 12.0) * sc).round() as i32,
                        ((st.body_rc.y + 10.0) * sc).round() as i32,
                        ((st.body_rc.w - 22.0) * sc).round() as i32,
                        ((st.body_rc.h - 20.0) * sc).round() as i32,
                        true,
                    );
                }
                let _ = InvalidateRect(hwnd, None, false);
                return LRESULT(0);
            }
            WM_CLOSE => {
                st.done = true;
                return LRESULT(0);
            }
            _ => {}
        }
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}


// =========================================================================
// NoteUnlockWindow (Non-blocking Re-entrancy Guard + Direct Windows Hello + Password Fallback)
// =========================================================================

static UNLOCK_IN_PROGRESS: AtomicBool = AtomicBool::new(false);

pub fn unlock_notes_interactive(anchor: HWND) -> bool {
    if note_store::is_unlocked() {
        return true;
    }
    // Prevent same-thread re-entrancy deadlock (e.g. WM_LBUTTONDOWN + WM_LBUTTONDBLCLK)
    if UNLOCK_IN_PROGRESS.swap(true, Ordering::SeqCst) {
        unsafe {
            let cls = to_wide("DesktopOrganizerPromptDlg");
            if let Ok(existing) = FindWindowW(PCWSTR(cls.as_ptr()), PCWSTR::null()) {
                if !existing.0.is_null() {
                    let _ = try_force_foreground(existing);
                    return false;
                }
            }
        }
        if let Some(&cred) = hello_auth::find_cred_windows().first() {
            let _ = try_force_foreground(cred);
        }
        return false;
    }
    struct UnlockGuard;
    impl Drop for UnlockGuard {
        fn drop(&mut self) {
            UNLOCK_IN_PROGRESS.store(false, Ordering::SeqCst);
        }
    }
    let _guard = UnlockGuard;

    // Direct Windows Hello without showing password dialog if enrolled & available
    if note_store::allow_hello()
        && note_store::hello_enrolled()
        && hello_auth::check_availability(false) == HelloAvailability::Available
    {
        if let Ok(true) = hello_auth::verify_sync(
            tr("解锁桌面助手便条", "Unlock Desktop Assistant Notes"),
            anchor,
        ) {
            if note_store::unlock_with_windows().is_ok() {
                return true;
            }
        }
    }
    // Password fallback dialog
    loop {
        let Some(pwd) = prompt_input(
            tr("解锁便条", "Unlock Notes"),
            tr("请输入便条密码：", "Enter note password:"),
            "",
            true,
        ) else {
            return false;
        };
        match note_store::unlock_with_password(&pwd) {
            Ok(()) => return true,
            Err(e) => {
                msg_warn(tr("解锁失败", "Unlock Failed"), &e.to_string());
            }
        }
    }
}

// =========================================================================
// ConfigLocationWindow (Portable / User / Custom + Copy + Ask every start)
// =========================================================================

struct CfgLocState {
    r_portable: HWND,
    r_user: HWND,
    r_custom: HWND,
    e_custom: HWND,
    chk_copy: HWND,
    chk_ask: HWND,
    ok: bool,
    done: bool,
    choice: ConfigChoice,
    copy_existing: bool,
}

pub fn show_config_location_dialog() -> Option<(ConfigChoice, bool)> {
    unsafe {
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let cls = to_wide("DesktopOrganizerCfgLocDlg");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(cfgloc_wnd_proc),
            hInstance: hinst.into(),
            hCursor: windows::Win32::UI::WindowsAndMessaging::LoadCursorW(None, windows::Win32::UI::WindowsAndMessaging::IDC_ARROW).unwrap_or_default(),
            hbrBackground: windows::Win32::Graphics::Gdi::HBRUSH(GetStockObject(WHITE_BRUSH).0),
            lpszClassName: PCWSTR(cls.as_ptr()),
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);

        let cur_choice = config_location::load_choice().unwrap_or_default();
        let (sw, sh) = screen_size();
        let w = sc(560).min(sw - 32);
        let h = sc(320).min(sh - 32);
        let mut st = Box::new(CfgLocState {
            r_portable: HWND::default(),
            r_user: HWND::default(),
            r_custom: HWND::default(),
            e_custom: HWND::default(),
            chk_copy: HWND::default(),
            chk_ask: HWND::default(),
            ok: false,
            done: false,
            choice: cur_choice.clone(),
            copy_existing: true,
        });
        let st_ptr = &mut *st as *mut CfgLocState;

        let tw = to_wide("选择配置与数据保存位置");
        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_DLGMODALFRAME,
            PCWSTR(cls.as_ptr()),
            PCWSTR(tw.as_ptr()),
            WS_POPUP | WS_CAPTION | WS_SYSMENU,
            (sw - w) / 2,
            (sh - h) / 2,
            w,
            h,
            HWND::default(),
            HMENU::default(),
            hinst,
            None,
        )
        .ok()?;
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, st_ptr as isize);

        let font = create_ui_font(sc(15), false);
        let btn_cls = to_wide("BUTTON");
        let edit_cls = to_wide("EDIT");

        let p_lbl = to_wide(&format!("程序运行目录（便携）：{}", config_location::portable_dir().display()));
        st.r_portable = CreateWindowExW(
            Default::default(),
            PCWSTR(btn_cls.as_ptr()),
            PCWSTR(p_lbl.as_ptr()),
            WS_CHILD | WS_VISIBLE | WS_GROUP | WS_TABSTOP | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(BS_AUTORADIOBUTTON as u32),
            sc(18),
            sc(18),
            w - sc(48),
            sc(26),
            hwnd,
            HMENU(401 as *mut _),
            hinst,
            None,
        )
        .unwrap_or_default();
        set_font(st.r_portable, font);

        let u_lbl = to_wide(&format!("用户目录（默认）：{}", config_location::user_dir().display()));
        st.r_user = CreateWindowExW(
            Default::default(),
            PCWSTR(btn_cls.as_ptr()),
            PCWSTR(u_lbl.as_ptr()),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(BS_AUTORADIOBUTTON as u32),
            sc(18),
            sc(52),
            w - sc(48),
            sc(26),
            hwnd,
            HMENU(402 as *mut _),
            hinst,
            None,
        )
        .unwrap_or_default();
        set_font(st.r_user, font);

        let c_lbl = to_wide("指定目录：");
        st.r_custom = CreateWindowExW(
            Default::default(),
            PCWSTR(btn_cls.as_ptr()),
            PCWSTR(c_lbl.as_ptr()),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(BS_AUTORADIOBUTTON as u32),
            sc(18),
            sc(86),
            sc(110),
            sc(26),
            hwnd,
            HMENU(403 as *mut _),
            hinst,
            None,
        )
        .unwrap_or_default();
        set_font(st.r_custom, font);

        let cw = to_wide(&cur_choice.path);
        st.e_custom = CreateWindowExW(
            Default::default(),
            PCWSTR(edit_cls.as_ptr()),
            PCWSTR(cw.as_ptr()),
            WS_CHILD | WS_VISIBLE | WS_BORDER | WS_TABSTOP | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(ES_AUTOHSCROLL as u32),
            sc(36),
            sc(118),
            w - sc(140),
            sc(28),
            hwnd,
            HMENU(404 as *mut _),
            hinst,
            None,
        )
        .unwrap_or_default();
        set_font(st.e_custom, font);

        let bw = to_wide("浏览…");
        let h_br = CreateWindowExW(
            Default::default(),
            PCWSTR(btn_cls.as_ptr()),
            PCWSTR(bw.as_ptr()),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(BS_PUSHBUTTON as u32),
            w - sc(96),
            sc(117),
            sc(72),
            sc(30),
            hwnd,
            HMENU(405 as *mut _),
            hinst,
            None,
        )
        .unwrap_or_default();
        set_font(h_br, font);

        let cp_w = to_wide("把当前配置与便条复制到新位置");
        st.chk_copy = CreateWindowExW(
            Default::default(),
            PCWSTR(btn_cls.as_ptr()),
            PCWSTR(cp_w.as_ptr()),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(BS_AUTOCHECKBOX as u32),
            sc(18),
            sc(164),
            w - sc(48),
            sc(24),
            hwnd,
            HMENU(406 as *mut _),
            hinst,
            None,
        )
        .unwrap_or_default();
        set_font(st.chk_copy, font);
        SendMessageW(st.chk_copy, BM_SETCHECK, WPARAM(1), LPARAM(0));

        let ask_w = to_wide("每次启动都问一次");
        st.chk_ask = CreateWindowExW(
            Default::default(),
            PCWSTR(btn_cls.as_ptr()),
            PCWSTR(ask_w.as_ptr()),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(BS_AUTOCHECKBOX as u32),
            sc(18),
            sc(194),
            w - sc(48),
            sc(24),
            hwnd,
            HMENU(407 as *mut _),
            hinst,
            None,
        )
        .unwrap_or_default();
        set_font(st.chk_ask, font);
        if cur_choice.ask_every_start {
            SendMessageW(st.chk_ask, BM_SETCHECK, WPARAM(1), LPARAM(0));
        }

        // Initial radio selection
        let sel_hwnd = match cur_choice.mode.as_str() {
            MODE_PORTABLE => st.r_portable,
            MODE_CUSTOM => st.r_custom,
            _ => st.r_user,
        };
        SendMessageW(sel_hwnd, BM_SETCHECK, WPARAM(1), LPARAM(0));
        let _ = EnableWindow(st.e_custom, cur_choice.mode == MODE_CUSTOM);

        let ok_w = to_wide(tr("确定", "OK"));
        let h_ok = CreateWindowExW(
            Default::default(),
            PCWSTR(btn_cls.as_ptr()),
            PCWSTR(ok_w.as_ptr()),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(BS_DEFPUSHBUTTON as u32),
            w - sc(190),
            sc(240),
            sc(78),
            sc(32),
            hwnd,
            HMENU(1 as *mut _),
            hinst,
            None,
        )
        .unwrap_or_default();
        set_font(h_ok, font);

        let cc_w = to_wide(tr("取消", "Cancel"));
        let h_cc = CreateWindowExW(
            Default::default(),
            PCWSTR(btn_cls.as_ptr()),
            PCWSTR(cc_w.as_ptr()),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(BS_PUSHBUTTON as u32),
            w - sc(102),
            sc(240),
            sc(78),
            sc(32),
            hwnd,
            HMENU(2 as *mut _),
            hinst,
            None,
        )
        .unwrap_or_default();
        set_font(h_cc, font);

        let _ = ShowWindow(hwnd, SW_SHOW);
        try_force_foreground(hwnd);

        let mut msg = MSG::default();
        while !st.done && GetMessageW(&mut msg, HWND::default(), 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        let _ = DestroyWindow(hwnd);
        let _ = DeleteObject(font);
        if st.ok {
            Some((st.choice, st.copy_existing))
        } else {
            None
        }
    }
}

unsafe extern "system" fn cfgloc_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut CfgLocState;
    if !ptr.is_null() {
        let st = &mut *ptr;
        match msg {
            WM_COMMAND => {
                let id = (wparam.0 & 0xFFFF) as u16;
                match id {
                    401 => {
                        st.choice.mode = MODE_PORTABLE.to_string();
                        let _ = EnableWindow(st.e_custom, false);
                    }
                    402 => {
                        st.choice.mode = MODE_USER.to_string();
                        let _ = EnableWindow(st.e_custom, false);
                    }
                    403 => {
                        st.choice.mode = MODE_CUSTOM.to_string();
                        let _ = EnableWindow(st.e_custom, true);
                    }
                    405 => {
                        if let Some(dir) = pick_folder_dialog("选择配置数据目录") {
                            set_edit_text(st.e_custom, &dir.to_string_lossy());
                            SendMessageW(st.r_portable, BM_SETCHECK, WPARAM(0), LPARAM(0));
                            SendMessageW(st.r_user, BM_SETCHECK, WPARAM(0), LPARAM(0));
                            SendMessageW(st.r_custom, BM_SETCHECK, WPARAM(1), LPARAM(0));
                            st.choice.mode = MODE_CUSTOM.to_string();
                            let _ = EnableWindow(st.e_custom, true);
                        }
                    }
                    1 => {
                        st.choice.path = get_edit_text(st.e_custom).trim().to_string();
                        st.choice.ask_every_start =
                            SendMessageW(st.chk_ask, BM_GETCHECK, WPARAM(0), LPARAM(0)).0 == 1;
                        st.copy_existing =
                            SendMessageW(st.chk_copy, BM_GETCHECK, WPARAM(0), LPARAM(0)).0 == 1;
                        let target = config_location::resolve_choice_dir(&st.choice);
                        if let Err(err) = config_location::probe_writable(&target) {
                            msg_warn(tr("目录不可写", "Directory Not Writable"), &err);
                            return LRESULT(0);
                        }
                        st.ok = true;
                        st.done = true;
                    }
                    2 => {
                        st.done = true;
                    }
                    _ => {}
                }
                return LRESULT(0);
            }
            WM_CLOSE => {
                st.done = true;
                return LRESULT(0);
            }
            _ => {}
        }
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}


// =========================================================================
// QuickTranslateDialog (Free Text & Screenshot Translation)
// =========================================================================

const WM_TRANSLATE_DONE: u32 = WM_APP + 51;

struct TranslateOutcome {
    req_id: u64,
    result: anyhow::Result<do_services::translate::TranslateResult>,
}

struct TranslateDlgState {
    hwnd: HWND,
    r_auto: HWND,
    r_zh2en: HWND,
    r_en2zh: HWND,
    src_edit: HWND,
    dst_edit: HWND,
    status_lbl: HWND,
    btn_translate: HWND,
    mode: String,
    req_seq: u64,
    shared_outcome: Arc<Mutex<Option<TranslateOutcome>>>,
    done: bool,
}

fn trigger_translate_async(st: &mut TranslateDlgState) {
    let raw = get_edit_text(st.src_edit).replace("\r\n", "\n");
    let trimmed = raw.trim().to_string();
    if trimmed.is_empty() {
        set_edit_text(st.dst_edit, "");
        set_edit_text(
            st.status_lbl,
            tr("请输入或粘贴需要翻译的文本（Ctrl+Enter 快速翻译）", "Enter or paste text to translate (Ctrl+Enter)"),
        );
        return;
    }

    st.req_seq += 1;
    let req_id = st.req_seq;
    let mode = st.mode.clone();
    let hwnd_raw = st.hwnd.0 as isize;
    let slot = st.shared_outcome.clone();

    set_edit_text(
        st.status_lbl,
        tr("正在翻译中，请稍候…", "Translating, please wait…"),
    );

    std::thread::spawn(move || {
        let res = do_services::translate::translate_text(&trimmed, &mode);
        if let Ok(mut guard) = slot.lock() {
            *guard = Some(TranslateOutcome { req_id, result: res });
        }
        unsafe {
            let h = HWND(hwnd_raw as *mut _);
            let _ = PostMessageW(h, WM_TRANSLATE_DONE, WPARAM(req_id as usize), LPARAM(0));
        }
    });
}

/// Shows a clean, non-blocking bilingual translation dialog powered by free translation services.
/// If `initial_text` is non-empty (e.g. from Screenshot Translate), translation starts automatically.
/// Returns the last selected mode (`"auto"` / `"zh2en"` / `"en2zh"`).
pub fn show_translate_dialog(initial_text: &str, initial_mode: &str) -> String {
    let norm_mode = match initial_mode {
        "zh2en" | "en2zh" => initial_mode.to_string(),
        _ => "auto".to_string(),
    };
    unsafe {
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let cls = to_wide("DesktopOrganizerTranslateDlg");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(translate_dlg_proc),
            hInstance: hinst.into(),
            hCursor: windows::Win32::UI::WindowsAndMessaging::LoadCursorW(
                None,
                windows::Win32::UI::WindowsAndMessaging::IDC_ARROW,
            )
            .unwrap_or_default(),
            hbrBackground: windows::Win32::Graphics::Gdi::HBRUSH(GetStockObject(WHITE_BRUSH).0),
            lpszClassName: PCWSTR(cls.as_ptr()),
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);

        let (sw, sh) = screen_size();
        let w = sc(600).min(sw - 32);
        let h = sc(480).min(sh - 48);

        let mut st = Box::new(TranslateDlgState {
            hwnd: HWND::default(),
            r_auto: HWND::default(),
            r_zh2en: HWND::default(),
            r_en2zh: HWND::default(),
            src_edit: HWND::default(),
            dst_edit: HWND::default(),
            status_lbl: HWND::default(),
            btn_translate: HWND::default(),
            mode: norm_mode.clone(),
            req_seq: 0,
            shared_outcome: Arc::new(Mutex::new(None)),
            done: false,
        });
        let st_ptr = &mut *st as *mut TranslateDlgState;

        let title = to_wide(tr("桌面助手 · 免费快捷翻译", "Desktop Assistant · Free Quick Translate"));
        let hwnd = match CreateWindowExW(
            WS_EX_DLGMODALFRAME,
            PCWSTR(cls.as_ptr()),
            PCWSTR(title.as_ptr()),
            WS_POPUP | WS_CAPTION | WS_SYSMENU,
            (sw - w) / 2,
            (sh - h) / 2,
            w,
            h,
            HWND::default(),
            HMENU::default(),
            hinst,
            None,
        ) {
            Ok(h) => h,
            Err(_) => return norm_mode,
        };
        st.hwnd = hwnd;
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, st_ptr as isize);

        let font = create_ui_font(sc(15), false);
        let font_sm = create_ui_font(sc(13), false);
        let btn_cls = to_wide("BUTTON");
        let edit_cls = to_wide("EDIT");
        let static_cls = to_wide("STATIC");

        let pad = sc(16);
        let inner_w = w - pad * 2 - sc(12);

        // Row 1: Translation direction radio buttons
        let r_auto_lbl = to_wide(tr("智能识别 (中↔英)", "Smart Auto (ZH↔EN)"));
        st.r_auto = CreateWindowExW(
            Default::default(),
            PCWSTR(btn_cls.as_ptr()),
            PCWSTR(r_auto_lbl.as_ptr()),
            WS_CHILD
                | WS_VISIBLE
                | WS_GROUP
                | WS_TABSTOP
                | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(BS_AUTORADIOBUTTON as u32),
            pad,
            sc(14),
            sc(168),
            sc(26),
            hwnd,
            HMENU(601 as *mut _),
            hinst,
            None,
        )
        .unwrap_or_default();
        set_font(st.r_auto, font);

        let r_z2e_lbl = to_wide(tr("中 → 英", "ZH → EN"));
        st.r_zh2en = CreateWindowExW(
            Default::default(),
            PCWSTR(btn_cls.as_ptr()),
            PCWSTR(r_z2e_lbl.as_ptr()),
            WS_CHILD
                | WS_VISIBLE
                | WS_TABSTOP
                | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(BS_AUTORADIOBUTTON as u32),
            pad + sc(174),
            sc(14),
            sc(96),
            sc(26),
            hwnd,
            HMENU(602 as *mut _),
            hinst,
            None,
        )
        .unwrap_or_default();
        set_font(st.r_zh2en, font);

        let r_e2z_lbl = to_wide(tr("英 → 中", "EN → ZH"));
        st.r_en2zh = CreateWindowExW(
            Default::default(),
            PCWSTR(btn_cls.as_ptr()),
            PCWSTR(r_e2z_lbl.as_ptr()),
            WS_CHILD
                | WS_VISIBLE
                | WS_TABSTOP
                | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(BS_AUTORADIOBUTTON as u32),
            pad + sc(274),
            sc(14),
            sc(96),
            sc(26),
            hwnd,
            HMENU(603 as *mut _),
            hinst,
            None,
        )
        .unwrap_or_default();
        set_font(st.r_en2zh, font);

        match st.mode.as_str() {
            "zh2en" => {
                SendMessageW(st.r_zh2en, BM_SETCHECK, WPARAM(1), LPARAM(0));
            }
            "en2zh" => {
                SendMessageW(st.r_en2zh, BM_SETCHECK, WPARAM(1), LPARAM(0));
            }
            _ => {
                SendMessageW(st.r_auto, BM_SETCHECK, WPARAM(1), LPARAM(0));
            }
        }

        // Translate / Copy / Clear buttons on right of row 1
        let btn_tr_lbl = to_wide(tr("翻译", "Translate"));
        st.btn_translate = CreateWindowExW(
            Default::default(),
            PCWSTR(btn_cls.as_ptr()),
            PCWSTR(btn_tr_lbl.as_ptr()),
            WS_CHILD
                | WS_VISIBLE
                | WS_TABSTOP
                | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(BS_DEFPUSHBUTTON as u32),
            pad + inner_w - sc(186),
            sc(11),
            sc(78),
            sc(30),
            hwnd,
            HMENU(610 as *mut _),
            hinst,
            None,
        )
        .unwrap_or_default();
        set_font(st.btn_translate, font);

        let btn_cp_lbl = to_wide(tr("复制译文", "Copy"));
        let h_cp = CreateWindowExW(
            Default::default(),
            PCWSTR(btn_cls.as_ptr()),
            PCWSTR(btn_cp_lbl.as_ptr()),
            WS_CHILD
                | WS_VISIBLE
                | WS_TABSTOP
                | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(BS_PUSHBUTTON as u32),
            pad + inner_w - sc(102),
            sc(11),
            sc(102),
            sc(30),
            hwnd,
            HMENU(611 as *mut _),
            hinst,
            None,
        )
        .unwrap_or_default();
        set_font(h_cp, font);

        // Source label + multiline edit
        let src_hdr = to_wide(tr("原文（Ctrl+Enter 快速翻译）", "Source Text (Ctrl+Enter to translate)"));
        let h_src_lbl = CreateWindowExW(
            Default::default(),
            PCWSTR(static_cls.as_ptr()),
            PCWSTR(src_hdr.as_ptr()),
            WS_CHILD | WS_VISIBLE,
            pad,
            sc(50),
            inner_w - sc(72),
            sc(20),
            hwnd,
            HMENU::default(),
            hinst,
            None,
        )
        .unwrap_or_default();
        set_font(h_src_lbl, font_sm);

        let clr_lbl = to_wide(tr("清空", "Clear"));
        let h_clr = CreateWindowExW(
            Default::default(),
            PCWSTR(btn_cls.as_ptr()),
            PCWSTR(clr_lbl.as_ptr()),
            WS_CHILD
                | WS_VISIBLE
                | WS_TABSTOP
                | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(BS_PUSHBUTTON as u32),
            pad + inner_w - sc(64),
            sc(46),
            sc(64),
            sc(24),
            hwnd,
            HMENU(612 as *mut _),
            hinst,
            None,
        )
        .unwrap_or_default();
        set_font(h_clr, font_sm);

        let init_norm = initial_text.replace("\r\n", "\n").replace('\n', "\r\n");
        let init_w = to_wide(&init_norm);
        st.src_edit = CreateWindowExW(
            Default::default(),
            PCWSTR(edit_cls.as_ptr()),
            PCWSTR(init_w.as_ptr()),
            WS_CHILD
                | WS_VISIBLE
                | WS_BORDER
                | WS_VSCROLL
                | WS_TABSTOP
                | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(
                    (ES_MULTILINE | ES_WANTRETURN | ES_AUTOVSCROLL) as u32,
                ),
            pad,
            sc(74),
            inner_w,
            sc(146),
            hwnd,
            HMENU(620 as *mut _),
            hinst,
            None,
        )
        .unwrap_or_default();
        set_font(st.src_edit, font);

        // Result label + read-only multiline edit
        let dst_hdr = to_wide(tr("译文结果", "Translation Result"));
        let h_dst_lbl = CreateWindowExW(
            Default::default(),
            PCWSTR(static_cls.as_ptr()),
            PCWSTR(dst_hdr.as_ptr()),
            WS_CHILD | WS_VISIBLE,
            pad,
            sc(230),
            inner_w,
            sc(20),
            hwnd,
            HMENU::default(),
            hinst,
            None,
        )
        .unwrap_or_default();
        set_font(h_dst_lbl, font_sm);

        st.dst_edit = CreateWindowExW(
            Default::default(),
            PCWSTR(edit_cls.as_ptr()),
            PCWSTR::null(),
            WS_CHILD
                | WS_VISIBLE
                | WS_BORDER
                | WS_VSCROLL
                | WS_TABSTOP
                | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(
                    (ES_MULTILINE | ES_READONLY | ES_AUTOVSCROLL) as u32,
                ),
            pad,
            sc(254),
            inner_w,
            sc(146),
            hwnd,
            HMENU(621 as *mut _),
            hinst,
            None,
        )
        .unwrap_or_default();
        set_font(st.dst_edit, font);

        // Status line
        let init_status = to_wide(tr(
            "免费免 API Key · 自动智能中英互译（Google / MyMemory 双通道兜底）",
            "Free & No API Key · Smart ZH↔EN (Google / MyMemory fallback)",
        ));
        st.status_lbl = CreateWindowExW(
            Default::default(),
            PCWSTR(static_cls.as_ptr()),
            PCWSTR(init_status.as_ptr()),
            WS_CHILD | WS_VISIBLE,
            pad,
            sc(410),
            inner_w,
            sc(24),
            hwnd,
            HMENU(622 as *mut _),
            hinst,
            None,
        )
        .unwrap_or_default();
        set_font(st.status_lbl, font_sm);

        let _ = ShowWindow(hwnd, SW_SHOW);
        try_force_foreground(hwnd);
        let _ = SetFocus(st.src_edit);

        if !initial_text.trim().is_empty() {
            trigger_translate_async(&mut st);
        }

        let mut msg = MSG::default();
        while !st.done && GetMessageW(&mut msg, HWND::default(), 0, 0).as_bool() {
            if msg.message == WM_KEYDOWN {
                let vk = msg.wParam.0 as u32;
                if vk == 0x1B {
                    st.done = true;
                    break;
                }
                if vk == 0x0D {
                    let ctrl = (windows::Win32::UI::Input::KeyboardAndMouse::GetKeyState(0x11)
                        as u16
                        & 0x8000)
                        != 0;
                    if ctrl {
                        trigger_translate_async(&mut st);
                        continue;
                    }
                }
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        let chosen_mode = st.mode.clone();
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        let _ = DestroyWindow(hwnd);
        let _ = DeleteObject(font);
        let _ = DeleteObject(font_sm);
        chosen_mode
    }
}

unsafe extern "system" fn translate_dlg_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut TranslateDlgState;
    if !ptr.is_null() {
        let st = &mut *ptr;
        match msg {
            WM_COMMAND => {
                let id = (wparam.0 & 0xFFFF) as u16;
                match id {
                    601 => {
                        st.mode = "auto".to_string();
                        if !get_edit_text(st.src_edit).trim().is_empty() {
                            trigger_translate_async(st);
                        }
                    }
                    602 => {
                        st.mode = "zh2en".to_string();
                        if !get_edit_text(st.src_edit).trim().is_empty() {
                            trigger_translate_async(st);
                        }
                    }
                    603 => {
                        st.mode = "en2zh".to_string();
                        if !get_edit_text(st.src_edit).trim().is_empty() {
                            trigger_translate_async(st);
                        }
                    }
                    610 => {
                        trigger_translate_async(st);
                    }
                    611 => {
                        let out = get_edit_text(st.dst_edit).replace("\r\n", "\n");
                        if !out.trim().is_empty() {
                            match do_core::screenshot::copy_text_to_clipboard(&out) {
                                Ok(()) => set_edit_text(
                                    st.status_lbl,
                                    tr("✓ 已复制译文到剪贴板", "✓ Translation copied to clipboard"),
                                ),
                                Err(e) => set_edit_text(
                                    st.status_lbl,
                                    &format!("{}: {}", tr("复制失败", "Copy failed"), e),
                                ),
                            }
                        }
                    }
                    612 => {
                        set_edit_text(st.src_edit, "");
                        set_edit_text(st.dst_edit, "");
                        set_edit_text(
                            st.status_lbl,
                            tr("已清空，请输入需要翻译的内容", "Cleared; enter text to translate"),
                        );
                        let _ = SetFocus(st.src_edit);
                    }
                    _ => {}
                }
                return LRESULT(0);
            }
            WM_TRANSLATE_DONE => {
                let outcome = st
                    .shared_outcome
                    .lock()
                    .ok()
                    .and_then(|mut g| g.take());
                if let Some(oc) = outcome {
                    if oc.req_id == st.req_seq {
                        match oc.result {
                            Ok(res) => {
                                let formatted = res.translated.replace("\r\n", "\n").replace('\n', "\r\n");
                                set_edit_text(st.dst_edit, &formatted);
                                let dir = do_services::translate::direction_label(
                                    &res.source_lang,
                                    &res.target_lang,
                                );
                                set_edit_text(
                                    st.status_lbl,
                                    &format!(
                                        "{} · {} ({})",
                                        tr("✓ 翻译完成", "✓ Done"),
                                        dir,
                                        res.engine
                                    ),
                                );
                            }
                            Err(e) => {
                                set_edit_text(
                                    st.status_lbl,
                                    &format!("⚠ {}", e),
                                );
                            }
                        }
                    }
                }
                return LRESULT(0);
            }
            WM_CLOSE => {
                st.done = true;
                return LRESULT(0);
            }
            _ => {}
        }
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}


// =========================================================================
// ShutdownWarningDialog (60-second Countdown with Cancel / Snooze / Now)
// =========================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShutdownWarnChoice {
    Proceed,
    Snooze15,
    Cancel,
}

struct ShutdownWarnState {
    lbl: HWND,
    action_text: String,
    remaining: i32,
    choice: ShutdownWarnChoice,
    done: bool,
}

/// Displays a topmost countdown warning dialog before a scheduled shutdown/restart/sleep/hibernate.
/// If the user does not respond before `countdown_secs` reaches 0, returns `ShutdownWarnChoice::Proceed`.
pub fn show_shutdown_warning_dialog(action: &str, countdown_secs: i32) -> ShutdownWarnChoice {
    let action_text = do_services::shutdown::action_label(action).to_string();
    unsafe {
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let cls = to_wide("DesktopOrganizerShutdownWarnDlg");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(shutdown_warn_proc),
            hInstance: hinst.into(),
            hCursor: windows::Win32::UI::WindowsAndMessaging::LoadCursorW(
                None,
                windows::Win32::UI::WindowsAndMessaging::IDC_ARROW,
            )
            .unwrap_or_default(),
            hbrBackground: windows::Win32::Graphics::Gdi::HBRUSH(GetStockObject(WHITE_BRUSH).0),
            lpszClassName: PCWSTR(cls.as_ptr()),
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);

        let (sw, sh) = screen_size();
        let w = sc(450).min(sw - 32);
        let h = sc(200).min(sh - 48);

        let mut st = Box::new(ShutdownWarnState {
            lbl: HWND::default(),
            action_text: action_text.clone(),
            remaining: countdown_secs.clamp(5, 120),
            choice: ShutdownWarnChoice::Cancel,
            done: false,
        });
        let st_ptr = &mut *st as *mut ShutdownWarnState;

        let title = to_wide(tr("桌面助手 · 定时关机提醒", "Desktop Assistant · Scheduled Power Action"));
        let hwnd = match CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_DLGMODALFRAME,
            PCWSTR(cls.as_ptr()),
            PCWSTR(title.as_ptr()),
            WS_POPUP | WS_CAPTION | WS_SYSMENU,
            (sw - w) / 2,
            (sh - h) / 2,
            w,
            h,
            HWND::default(),
            HMENU::default(),
            hinst,
            None,
        ) {
            Ok(h) => h,
            Err(_) => return ShutdownWarnChoice::Proceed,
        };
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, st_ptr as isize);

        let font = create_ui_font(sc(16), false);
        let font_bold = create_ui_font(sc(17), true);
        let static_cls = to_wide("STATIC");
        let btn_cls = to_wide("BUTTON");

        let msg_txt = format_shutdown_warn_text(&st.action_text, st.remaining);
        let msg_w = to_wide(&msg_txt);
        st.lbl = CreateWindowExW(
            Default::default(),
            PCWSTR(static_cls.as_ptr()),
            PCWSTR(msg_w.as_ptr()),
            WS_CHILD | WS_VISIBLE,
            sc(20),
            sc(22),
            w - sc(52),
            sc(64),
            hwnd,
            HMENU(700 as *mut _),
            hinst,
            None,
        )
        .unwrap_or_default();
        set_font(st.lbl, font_bold);

        let btn_y = sc(106);
        let btn_h = sc(34);
        let b_cancel_lbl = to_wide(tr("取消定时", "Cancel"));
        let h_cancel = CreateWindowExW(
            Default::default(),
            PCWSTR(btn_cls.as_ptr()),
            PCWSTR(b_cancel_lbl.as_ptr()),
            WS_CHILD
                | WS_VISIBLE
                | WS_TABSTOP
                | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(BS_DEFPUSHBUTTON as u32),
            sc(20),
            btn_y,
            sc(118),
            btn_h,
            hwnd,
            HMENU(701 as *mut _),
            hinst,
            None,
        )
        .unwrap_or_default();
        set_font(h_cancel, font);

        let b_snooze_lbl = to_wide(tr("延后 15 分钟", "Snooze 15m"));
        let h_snooze = CreateWindowExW(
            Default::default(),
            PCWSTR(btn_cls.as_ptr()),
            PCWSTR(b_snooze_lbl.as_ptr()),
            WS_CHILD
                | WS_VISIBLE
                | WS_TABSTOP
                | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(BS_PUSHBUTTON as u32),
            sc(148),
            btn_y,
            sc(132),
            btn_h,
            hwnd,
            HMENU(702 as *mut _),
            hinst,
            None,
        )
        .unwrap_or_default();
        set_font(h_snooze, font);

        let b_now_lbl = to_wide(tr("立即执行", "Run Now"));
        let h_now = CreateWindowExW(
            Default::default(),
            PCWSTR(btn_cls.as_ptr()),
            PCWSTR(b_now_lbl.as_ptr()),
            WS_CHILD
                | WS_VISIBLE
                | WS_TABSTOP
                | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(BS_PUSHBUTTON as u32),
            sc(290),
            btn_y,
            sc(118),
            btn_h,
            hwnd,
            HMENU(703 as *mut _),
            hinst,
            None,
        )
        .unwrap_or_default();
        set_font(h_now, font);

        let _ = ShowWindow(hwnd, SW_SHOW);
        try_force_foreground(hwnd);
        let _ = SetTimer(hwnd, 77, 1000, None);

        let mut msg = MSG::default();
        while !st.done && GetMessageW(&mut msg, HWND::default(), 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        let _ = KillTimer(hwnd, 77);
        let res = st.choice;
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        let _ = DestroyWindow(hwnd);
        let _ = DeleteObject(font);
        let _ = DeleteObject(font_bold);
        res
    }
}

fn format_shutdown_warn_text(action_text: &str, rem: i32) -> String {
    if do_core::i18n::is_en() {
        format!(
            "Scheduled action \"{}\" will run in {} second(s).\nPlease save your open work, or click Cancel / Snooze.",
            action_text, rem
        )
    } else {
        format!(
            "系统将在 {} 秒后执行「{}」操作。\n请及时保存未保存的文件，或点击下方取消 / 延后。",
            rem, action_text
        )
    }
}

unsafe extern "system" fn shutdown_warn_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut ShutdownWarnState;
    if !ptr.is_null() {
        let st = &mut *ptr;
        match msg {
            WM_TIMER => {
                if wparam.0 == 77 {
                    st.remaining -= 1;
                    if st.remaining <= 0 {
                        st.choice = ShutdownWarnChoice::Proceed;
                        st.done = true;
                    } else {
                        let txt = format_shutdown_warn_text(&st.action_text, st.remaining);
                        set_edit_text(st.lbl, &txt);
                    }
                    return LRESULT(0);
                }
            }
            WM_COMMAND => {
                let id = (wparam.0 & 0xFFFF) as u16;
                match id {
                    701 => {
                        st.choice = ShutdownWarnChoice::Cancel;
                        st.done = true;
                    }
                    702 => {
                        st.choice = ShutdownWarnChoice::Snooze15;
                        st.done = true;
                    }
                    703 => {
                        st.choice = ShutdownWarnChoice::Proceed;
                        st.done = true;
                    }
                    _ => {}
                }
                return LRESULT(0);
            }
            WM_CLOSE => {
                st.choice = ShutdownWarnChoice::Cancel;
                st.done = true;
                return LRESULT(0);
            }
            _ => {}
        }
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}


#[allow(dead_code)]
fn _keep_quit() {
    let _ = PostQuitMessage;
    let _ = std::mem::size_of::<RefCell<()>>();
}

struct QuickReminderState {
    surface: crate::d2d::HwndSurface,
    pal: do_core::palette::Palette,
    scale: f32,
    w_dip: f32,
    h_dip: f32,
    hours: i32,
    minutes: i32,
    name: String,
    presets: Vec<String>,
    hits: Vec<(String, crate::overlay_widgets::RectF)>,
    hovered: Option<String>,
    dragging: Option<(i32, i32, i32, i32)>,
    accepted: bool,
    done: bool,
}

/// Shows a Direct2D theme-matched dialog (consistent with the Settings window) to quickly
/// create a one-shot countdown reminder: pick hours first, then minutes, then name, and save.
pub fn show_quick_reminder_dialog(presets: &[String], theme: &str) -> Option<(i32, i32, String)> {
    unsafe {
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let cls = to_wide("DesktopOrganizerQuickReminderD2D");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(quick_reminder_proc),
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

        let scale = (sc(100) as f32 / 100.0).clamp(1.0, 2.5);
        let w_dip = 468.0f32;
        let h_dip = 368.0f32;
        let pw = (w_dip * scale).round() as i32;
        let ph = (h_dip * scale).round() as i32;
        let wa = do_core::native::work_area();
        let x = wa.left + ((wa.right - wa.left - pw) / 2).max(0);
        let y = wa.top + ((wa.bottom - wa.top - ph) / 2).max(0);

        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | windows::Win32::UI::WindowsAndMessaging::WS_EX_TOOLWINDOW,
            PCWSTR(cls.as_ptr()),
            PCWSTR::null(),
            WS_POPUP,
            x,
            y,
            pw,
            ph,
            HWND::default(),
            HMENU::default(),
            hinst,
            None,
        )
        .ok()?;

        let Ok(surface) = crate::d2d::HwndSurface::new(hwnd, pw as u32, ph as u32) else {
            let _ = DestroyWindow(hwnd);
            return None;
        };
        surface.set_dpi(96.0 * scale);

        let preset_list = if presets.is_empty() {
            vec!["吃饭".to_string(), "下班".to_string(), "开会".to_string()]
        } else {
            presets.to_vec()
        };
        let default_name = preset_list.first().cloned().unwrap_or_else(|| "吃饭".to_string());
        let pal = do_core::palette::Palette::for_theme(theme);

        let mut st = Box::new(QuickReminderState {
            surface,
            pal,
            scale,
            w_dip,
            h_dip,
            hours: 0,
            minutes: 15,
            name: default_name,
            presets: preset_list,
            hits: Vec::new(),
            hovered: None,
            dragging: None,
            accepted: false,
            done: false,
        });
        let st_ptr = &mut *st as *mut QuickReminderState;
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, st_ptr as isize);

        let _ = ShowWindow(hwnd, windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL);
        do_core::native::try_force_foreground(hwnd);
        paint_quick_reminder(&mut st);

        let mut msg = MSG::default();
        while !st.done && GetMessageW(&mut msg, HWND::default(), 0, 0).into() {
            if msg.message == WM_KEYDOWN {
                if msg.wParam.0 == 0x1B {
                    st.accepted = false;
                    st.done = true;
                    break;
                } else if msg.wParam.0 == 0x0D {
                    st.accepted = st.hours > 0 || st.minutes > 0;
                    st.done = true;
                    break;
                }
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        let res = if st.accepted && (st.hours > 0 || st.minutes > 0) {
            let nm = st.name.trim();
            Some((
                st.hours.clamp(0, 72),
                st.minutes.clamp(0, 59),
                if nm.is_empty() { "定时提醒".to_string() } else { nm.to_string() },
            ))
        } else {
            None
        };

        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        let _ = DestroyWindow(hwnd);
        res
    }
}

fn paint_quick_reminder(st: &mut QuickReminderState) {
    let pal = st.pal;
    let Ok(rt) = st.surface.begin_draw(pal.panel_bg) else {
        return;
    };
    let p = crate::d2d::Painter::new(&rt);
    let w = st.w_dip;
    let h = st.h_dip;
    st.hits.clear();

    // Settings-window style rounded card & top accent header
    p.fill_rounded_rect(0.0, 0.0, w, h, 12.0, pal.panel_bg);
    p.fill_rounded_rect(1.0, 1.0, w - 2.0, 44.0, 11.0, pal.panel_sub);
    p.fill_rect(1.0, 24.0, w - 2.0, 21.0, pal.panel_sub);
    p.fill_rect(14.0, 0.0, w - 28.0, 3.0, pal.accent);
    p.draw_line(1.0, 45.0, w - 1.0, 45.0, pal.divider, 1.0);
    p.stroke_rounded_rect(0.5, 0.5, w - 1.0, h - 1.0, 12.0, pal.panel_border, 1.2, false);

    p.draw_text(
        tr("快速一次性定时提醒（倒计时）", "Quick Countdown Reminder"),
        18.0,
        10.0,
        w - 64.0,
        26.0,
        13.5,
        crate::d2d::FontWeight::SemiBold,
        pal.text,
        crate::d2d::TextAlign::Left,
        true,
        false,
    );

    let x_rc = crate::overlay_widgets::RectF::new(w - 36.0, 10.0, 26.0, 26.0);
    if st.hovered.as_deref() == Some("close") {
        p.fill_rounded_rect(x_rc.x, x_rc.y, x_rc.w, x_rc.h, 6.0, pal.row_hover);
    }
    p.draw_text("×", x_rc.x, x_rc.y - 1.0, x_rc.w, x_rc.h, 16.0, crate::d2d::FontWeight::Normal, pal.text_sub, crate::d2d::TextAlign::Center, true, false);
    st.hits.push(("close".to_string(), x_rc));

    let mut draw_chip = |cmd: String, lbl: &str, rx: f32, ry: f32, rw: f32, rh: f32, active: bool| {
        let rc = crate::overlay_widgets::RectF::new(rx, ry, rw, rh);
        let hov = st.hovered.as_deref() == Some(cmd.as_str());
        if active {
            p.fill_rounded_rect(rc.x, rc.y, rc.w, rc.h, 6.0, pal.accent);
            p.draw_text(lbl, rc.x, rc.y, rc.w, rc.h, 11.5, crate::d2d::FontWeight::SemiBold, do_core::palette::Rgba::rgb(255, 255, 255), crate::d2d::TextAlign::Center, true, false);
        } else {
            p.fill_rounded_rect(rc.x, rc.y, rc.w, rc.h, 6.0, if hov { pal.row_hover } else { pal.panel_sub });
            p.stroke_rounded_rect(rc.x, rc.y, rc.w, rc.h, 6.0, pal.panel_border, 1.0, false);
            p.draw_text(lbl, rc.x, rc.y, rc.w, rc.h, 11.5, crate::d2d::FontWeight::Normal, pal.text, crate::d2d::TextAlign::Center, true, false);
        }
        st.hits.push((cmd, rc));
    };

    let pad = 18.0f32;
    let cw = w - pad * 2.0;
    let mut cy = 56.0f32;

    // 1. Hours card
    p.draw_text(tr("1. 选择小时后：", "1. Hours:"), pad, cy, 120.0, 26.0, 12.0, crate::d2d::FontWeight::SemiBold, pal.text, crate::d2d::TextAlign::Left, true, false);
    draw_chip("h_dec".to_string(), "−", pad + 124.0, cy, 28.0, 26.0, false);
    draw_chip("h_pick".to_string(), &format!("{} {}", st.hours, tr("小时", "hr")), pad + 158.0, cy, 78.0, 26.0, false);
    draw_chip("h_inc".to_string(), "+", pad + 242.0, cy, 28.0, 26.0, false);
    cy += 32.0;
    let h_vals = [0i32, 1, 2, 3, 4, 5, 6];
    let hw = (cw - 6.0 * (h_vals.len() as f32 - 1.0)) / (h_vals.len() as f32);
    for (i, hv) in h_vals.iter().enumerate() {
        draw_chip(format!("h_set_{}", hv), &format!("{}h", hv), pad + (i as f32) * (hw + 6.0), cy, hw, 26.0, st.hours == *hv);
    }
    cy += 38.0;

    // 2. Minutes card
    p.draw_text(tr("2. 选择分钟后：", "2. Minutes:"), pad, cy, 120.0, 26.0, 12.0, crate::d2d::FontWeight::SemiBold, pal.text, crate::d2d::TextAlign::Left, true, false);
    draw_chip("m_dec".to_string(), "−", pad + 124.0, cy, 28.0, 26.0, false);
    draw_chip("m_pick".to_string(), &format!("{} {}", st.minutes, tr("分钟", "min")), pad + 158.0, cy, 78.0, 26.0, false);
    draw_chip("m_inc".to_string(), "+", pad + 242.0, cy, 28.0, 26.0, false);
    cy += 32.0;
    let m_vals = [0i32, 5, 10, 15, 20, 30, 45];
    let mw = (cw - 6.0 * (m_vals.len() as f32 - 1.0)) / (m_vals.len() as f32);
    for (i, mv) in m_vals.iter().enumerate() {
        draw_chip(format!("m_set_{}", mv), &format!("{}m", mv), pad + (i as f32) * (mw + 6.0), cy, mw, 26.0, st.minutes == *mv);
    }
    cy += 40.0;

    // 3. Name + presets
    p.draw_text(tr("3. 选择或输入提醒名称：", "3. Reminder Name:"), pad, cy, 180.0, 24.0, 12.0, crate::d2d::FontWeight::SemiBold, pal.text, crate::d2d::TextAlign::Left, true, false);
    draw_chip("name_custom".to_string(), &format!("{}  ✎", st.name), pad + 186.0, cy, cw - 186.0, 26.0, false);
    cy += 32.0;

    let mut px = pad;
    let preset_snap = st.presets.clone();
    for (i, pname) in preset_snap.iter().take(6).enumerate() {
        let bw = ((pname.chars().count() as f32) * 14.0 + 24.0).clamp(56.0, 112.0);
        if px + bw > pad + cw {
            break;
        }
        let active = st.name == *pname;
        draw_chip(format!("p_set_{}", i), pname, px, cy, bw, 26.0, active);
        px += bw + 8.0;
    }
    cy += 38.0;

    // Target clock preview banner
    let target_dt = chrono::Local::now() + chrono::Duration::seconds((st.hours as i64) * 3600 + (st.minutes as i64) * 60);
    let preview_txt = if do_core::i18n::is_en() {
        format!(
            "⏰ In {}h {}m ({}) · \"{}\"",
            st.hours,
            st.minutes,
            target_dt.format("%H:%M"),
            st.name
        )
    } else {
        format!(
            "⏰ 将在 {} 小时 {} 分钟后（{}）提醒：「{}」",
            st.hours,
            st.minutes,
            target_dt.format("%H:%M"),
            st.name
        )
    };
    p.fill_rounded_rect(pad, cy, cw, 28.0, 6.0, pal.accent.with_alpha(26));
    p.draw_text(&preview_txt, pad + 10.0, cy, cw - 20.0, 28.0, 11.5, crate::d2d::FontWeight::SemiBold, pal.accent_text, crate::d2d::TextAlign::Left, true, false);

    // Bottom buttons (Save + Cancel)
    let by = h - 48.0;
    draw_chip("save".to_string(), tr("保存提醒", "Save"), w - pad - 208.0, by, 108.0, 32.0, true);
    draw_chip("close".to_string(), tr("取消", "Cancel"), w - pad - 92.0, by, 92.0, 32.0, false);

    let _ = st.surface.end_draw();
}

unsafe extern "system" fn quick_reminder_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut QuickReminderState;
    if !ptr.is_null() {
        let st = &mut *ptr;
        match msg {
            windows::Win32::UI::WindowsAndMessaging::WM_ERASEBKGND => return LRESULT(1),
            windows::Win32::UI::WindowsAndMessaging::WM_PAINT => {
                let mut ps = windows::Win32::Graphics::Gdi::PAINTSTRUCT::default();
                let _ = windows::Win32::Graphics::Gdi::BeginPaint(hwnd, &mut ps);
                paint_quick_reminder(st);
                let _ = windows::Win32::Graphics::Gdi::EndPaint(hwnd, &ps);
                return LRESULT(0);
            }
            windows::Win32::UI::WindowsAndMessaging::WM_MOUSEMOVE => {
                let px = ((lparam.0 & 0xFFFF) as i16) as f32 / st.scale;
                let py = (((lparam.0 >> 16) & 0xFFFF) as i16) as f32 / st.scale;
                if let Some((sx, sy, wx, wy)) = st.dragging {
                    let cur = do_core::native::cursor_pos();
                    let _ = windows::Win32::UI::WindowsAndMessaging::SetWindowPos(
                        hwnd,
                        HWND::default(),
                        wx + (cur.x - sx),
                        wy + (cur.y - sy),
                        0,
                        0,
                        windows::Win32::UI::WindowsAndMessaging::SWP_NOSIZE
                            | windows::Win32::UI::WindowsAndMessaging::SWP_NOZORDER
                            | windows::Win32::UI::WindowsAndMessaging::SWP_NOACTIVATE,
                    );
                    return LRESULT(0);
                }
                let next_hov = st.hits.iter().rev().find(|(_, r)| r.contains(px, py)).map(|(id, _)| id.clone());
                if next_hov != st.hovered {
                    st.hovered = next_hov;
                    paint_quick_reminder(st);
                }
                return LRESULT(0);
            }
            windows::Win32::UI::WindowsAndMessaging::WM_LBUTTONDOWN => {
                let px = ((lparam.0 & 0xFFFF) as i16) as f32 / st.scale;
                let py = (((lparam.0 >> 16) & 0xFFFF) as i16) as f32 / st.scale;
                if let Some((cmd, _)) = st.hits.iter().rev().find(|(_, r)| r.contains(px, py)).cloned() {
                    match cmd.as_str() {
                        "close" => {
                            st.accepted = false;
                            st.done = true;
                        }
                        "save" => {
                            if st.hours == 0 && st.minutes == 0 {
                                msg_warn(tr("时间无效", "Invalid Time"), tr("请先选择大于 0 的小时或分钟数。", "Please select at least 1 minute or hour."));
                            } else {
                                st.accepted = true;
                                st.done = true;
                            }
                        }
                        "h_dec" => st.hours = (st.hours - 1).max(0),
                        "h_inc" => st.hours = (st.hours + 1).min(72),
                        "m_dec" => st.minutes = (st.minutes - 1).max(0),
                        "m_inc" => st.minutes = (st.minutes + 1).min(59),
                        "h_pick" => {
                            if let Some(raw) = prompt_input(tr("输入小时数", "Enter Hours"), tr("请输入 0~72 之间的整数小时：", "Enter hours (0-72):"), &st.hours.to_string(), false) {
                                if let Ok(v) = raw.trim().parse::<i32>() {
                                    st.hours = v.clamp(0, 72);
                                }
                            }
                        }
                        "m_pick" => {
                            if let Some(raw) = prompt_input(tr("输入分钟数", "Enter Minutes"), tr("请输入 0~59 之间的整数分钟：", "Enter minutes (0-59):"), &st.minutes.to_string(), false) {
                                if let Ok(v) = raw.trim().parse::<i32>() {
                                    st.minutes = v.clamp(0, 59);
                                }
                            }
                        }
                        "name_custom" => {
                            if let Some(raw) = prompt_input(tr("提醒名称", "Reminder Name"), tr("输入提醒名称（如 吃饭 / 下班 / 开会）：", "Enter reminder name:"), &st.name, false) {
                                if !raw.trim().is_empty() {
                                    st.name = raw.trim().to_string();
                                }
                            }
                        }
                        other if other.starts_with("h_set_") => {
                            if let Ok(v) = other[6..].parse::<i32>() {
                                st.hours = v.clamp(0, 72);
                            }
                        }
                        other if other.starts_with("m_set_") => {
                            if let Ok(v) = other[6..].parse::<i32>() {
                                st.minutes = v.clamp(0, 59);
                            }
                        }
                        other if other.starts_with("p_set_") => {
                            if let Ok(i) = other[6..].parse::<usize>() {
                                if let Some(p) = st.presets.get(i) {
                                    st.name = p.clone();
                                }
                            }
                        }
                        _ => {}
                    }
                    paint_quick_reminder(st);
                    return LRESULT(0);
                }
                if py <= 45.0 {
                    let cur = do_core::native::cursor_pos();
                    let mut rc = windows::Win32::Foundation::RECT::default();
                    let _ = windows::Win32::UI::WindowsAndMessaging::GetWindowRect(hwnd, &mut rc);
                    st.dragging = Some((cur.x, cur.y, rc.left, rc.top));
                    let _ = windows::Win32::UI::Input::KeyboardAndMouse::SetCapture(hwnd);
                }
                return LRESULT(0);
            }
            windows::Win32::UI::WindowsAndMessaging::WM_LBUTTONUP => {
                if st.dragging.take().is_some() {
                    let _ = windows::Win32::UI::Input::KeyboardAndMouse::ReleaseCapture();
                }
                return LRESULT(0);
            }
            WM_CLOSE => {
                st.accepted = false;
                st.done = true;
                return LRESULT(0);
            }
            _ => {}
        }
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

struct AlarmPopupState {
    surface: crate::d2d::HwndSurface,
    pal: do_core::palette::Palette,
    scale: f32,
    w_dip: f32,
    h_dip: f32,
    name: String,
    time_str: String,
    hover_close: bool,
    hover_x: bool,
    dragging: Option<(i32, i32, i32, i32)>,
    done: bool,
}

/// Shows a prominent, Direct2D theme-matched topmost alarm popup when a reminder fires,
/// matching the visual style of the Settings window. Stays visible until explicitly closed.
pub fn show_reminder_alarm_popup(name: &str, time_str: &str, sound_enabled: bool, theme: &str) {
    if sound_enabled {
        do_services::reminders::start_alarm_sound();
    }
    unsafe {
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let cls = to_wide("DesktopOrganizerReminderAlarmD2D");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(alarm_popup_proc),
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

        let scale = (sc(100) as f32 / 100.0).clamp(1.0, 2.5);
        let w_dip = 420.0f32;
        let h_dip = 236.0f32;
        let pw = (w_dip * scale).round() as i32;
        let ph = (h_dip * scale).round() as i32;
        let wa = do_core::native::work_area();
        let x = wa.left + ((wa.right - wa.left - pw) / 2).max(0);
        let y = wa.top + ((wa.bottom - wa.top - ph) / 2).max(0);

        let Ok(hwnd) = CreateWindowExW(
            WS_EX_TOPMOST | windows::Win32::UI::WindowsAndMessaging::WS_EX_TOOLWINDOW,
            PCWSTR(cls.as_ptr()),
            PCWSTR::null(),
            WS_POPUP,
            x,
            y,
            pw,
            ph,
            HWND::default(),
            HMENU::default(),
            hinst,
            None,
        ) else {
            do_services::reminders::stop_alarm_sound();
            return;
        };

        let Ok(surface) = crate::d2d::HwndSurface::new(hwnd, pw as u32, ph as u32) else {
            let _ = DestroyWindow(hwnd);
            do_services::reminders::stop_alarm_sound();
            return;
        };
        surface.set_dpi(96.0 * scale);

        let pal = do_core::palette::Palette::for_theme(theme);
        let mut st = Box::new(AlarmPopupState {
            surface,
            pal,
            scale,
            w_dip,
            h_dip,
            name: name.to_string(),
            time_str: time_str.to_string(),
            hover_close: false,
            hover_x: false,
            dragging: None,
            done: false,
        });
        let st_ptr = &mut *st as *mut AlarmPopupState;
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, st_ptr as isize);

        let _ = ShowWindow(hwnd, windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL);
        do_core::native::try_force_foreground(hwnd);
        paint_alarm_popup(&mut st);

        let mut msg = MSG::default();
        while !st.done && GetMessageW(&mut msg, HWND::default(), 0, 0).into() {
            if msg.message == WM_KEYDOWN && (msg.wParam.0 == 0x1B || msg.wParam.0 == 0x0D) {
                st.done = true;
                break;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        do_services::reminders::stop_alarm_sound();
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        let _ = DestroyWindow(hwnd);
    }
}

fn alarm_popup_rects(w: f32, h: f32) -> (crate::overlay_widgets::RectF, crate::overlay_widgets::RectF) {
    let x_btn = crate::overlay_widgets::RectF::new(w - 36.0, 10.0, 26.0, 26.0);
    let close_btn = crate::overlay_widgets::RectF::new((w - 156.0) * 0.5, h - 54.0, 156.0, 36.0);
    (x_btn, close_btn)
}

fn paint_alarm_popup(st: &mut AlarmPopupState) {
    let pal = st.pal;
    let Ok(rt) = st.surface.begin_draw(pal.panel_bg) else {
        return;
    };
    let p = crate::d2d::Painter::new(&rt);
    let w = st.w_dip;
    let h = st.h_dip;

    // Settings-window style rounded card background & accent header bar
    p.fill_rounded_rect(0.0, 0.0, w, h, 12.0, pal.panel_bg);
    p.fill_rounded_rect(1.0, 1.0, w - 2.0, 44.0, 11.0, pal.panel_sub);
    p.fill_rect(1.0, 24.0, w - 2.0, 21.0, pal.panel_sub);
    p.fill_rect(14.0, 0.0, w - 28.0, 3.0, pal.accent);
    p.draw_line(1.0, 45.0, w - 1.0, 45.0, pal.divider, 1.0);
    p.stroke_rounded_rect(0.5, 0.5, w - 1.0, h - 1.0, 12.0, pal.panel_border, 1.2, false);

    // Header title
    p.draw_text(
        tr("桌面助手 · 定时提醒", "Desktop Assistant · Reminder"),
        16.0,
        10.0,
        w - 64.0,
        26.0,
        13.0,
        crate::d2d::FontWeight::SemiBold,
        pal.text,
        crate::d2d::TextAlign::Left,
        true,
        false,
    );

    let (x_btn, close_btn) = alarm_popup_rects(w, h);
    if st.hover_x {
        p.fill_rounded_rect(x_btn.x, x_btn.y, x_btn.w, x_btn.h, 6.0, pal.row_hover);
    }
    p.draw_text(
        "×",
        x_btn.x,
        x_btn.y - 1.0,
        x_btn.w,
        x_btn.h,
        16.0,
        crate::d2d::FontWeight::Normal,
        pal.text_sub,
        crate::d2d::TextAlign::Center,
        true,
        false,
    );

    // Inner body card
    let card_x = 18.0f32;
    let card_y = 58.0f32;
    let card_w = w - 36.0;
    let card_h = h - 124.0;
    p.fill_rounded_rect(card_x, card_y, card_w, card_h, 10.0, pal.panel_sub);
    p.stroke_rounded_rect(card_x, card_y, card_w, card_h, 10.0, pal.panel_border, 1.0, false);

    // Vector alarm clock badge on the left
    let icx = card_x + 42.0;
    let icy = card_y + card_h * 0.5;
    p.fill_rounded_rect(icx - 24.0, icy - 24.0, 48.0, 48.0, 24.0, pal.accent.with_alpha(38));
    p.stroke_ellipse(icx, icy + 1.5, 13.0, 13.0, pal.accent, 2.2);
    p.draw_line(icx - 13.0, icy - 10.0, icx - 8.0, icy - 14.5, pal.accent, 2.2);
    p.draw_line(icx + 13.0, icy - 10.0, icx + 8.0, icy - 14.5, pal.accent, 2.2);
    p.draw_polyline(
        &[(icx, icy - 5.5), (icx, icy + 1.8), (icx + 5.5, icy + 4.5)],
        pal.accent,
        2.0,
    );

    // Big reminder title + scheduled time
    let text_x = card_x + 80.0;
    let text_w = (card_w - 94.0).max(120.0);
    p.draw_text(
        &st.name,
        text_x,
        card_y + 18.0,
        text_w,
        34.0,
        22.0,
        crate::d2d::FontWeight::Bold,
        pal.text,
        crate::d2d::TextAlign::Left,
        true,
        false,
    );
    let sub_txt = if do_core::i18n::is_en() {
        format!("Scheduled time reached ({})", st.time_str)
    } else {
        format!("设定时间已到（{}），请点击下方按钮关闭", st.time_str)
    };
    p.draw_text(
        &sub_txt,
        text_x,
        card_y + 56.0,
        text_w,
        26.0,
        12.5,
        crate::d2d::FontWeight::Normal,
        pal.text_sub,
        crate::d2d::TextAlign::Left,
        true,
        false,
    );

    // Accent pill button
    let btn_col = if st.hover_close {
        pal.accent.with_alpha(220)
    } else {
        pal.accent
    };
    p.fill_rounded_rect(close_btn.x, close_btn.y, close_btn.w, close_btn.h, 8.0, btn_col);
    p.draw_text(
        tr("关闭提醒", "Dismiss"),
        close_btn.x,
        close_btn.y,
        close_btn.w,
        close_btn.h,
        13.5,
        crate::d2d::FontWeight::SemiBold,
        do_core::palette::Rgba::rgb(255, 255, 255),
        crate::d2d::TextAlign::Center,
        true,
        false,
    );

    let _ = st.surface.end_draw();
}

unsafe extern "system" fn alarm_popup_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut AlarmPopupState;
    if !ptr.is_null() {
        let st = &mut *ptr;
        match msg {
            windows::Win32::UI::WindowsAndMessaging::WM_ERASEBKGND => return LRESULT(1),
            windows::Win32::UI::WindowsAndMessaging::WM_PAINT => {
                let mut ps = windows::Win32::Graphics::Gdi::PAINTSTRUCT::default();
                let _ = windows::Win32::Graphics::Gdi::BeginPaint(hwnd, &mut ps);
                paint_alarm_popup(st);
                let _ = windows::Win32::Graphics::Gdi::EndPaint(hwnd, &ps);
                return LRESULT(0);
            }
            windows::Win32::UI::WindowsAndMessaging::WM_MOUSEMOVE => {
                let px = ((lparam.0 & 0xFFFF) as i16) as f32 / st.scale;
                let py = (((lparam.0 >> 16) & 0xFFFF) as i16) as f32 / st.scale;
                if let Some((sx, sy, wx, wy)) = st.dragging {
                    let cur = do_core::native::cursor_pos();
                    let _ = windows::Win32::UI::WindowsAndMessaging::SetWindowPos(
                        hwnd,
                        HWND::default(),
                        wx + (cur.x - sx),
                        wy + (cur.y - sy),
                        0,
                        0,
                        windows::Win32::UI::WindowsAndMessaging::SWP_NOSIZE
                            | windows::Win32::UI::WindowsAndMessaging::SWP_NOZORDER
                            | windows::Win32::UI::WindowsAndMessaging::SWP_NOACTIVATE,
                    );
                    return LRESULT(0);
                }
                let (x_btn, close_btn) = alarm_popup_rects(st.w_dip, st.h_dip);
                let hx = x_btn.contains(px, py);
                let hc = close_btn.contains(px, py);
                if hx != st.hover_x || hc != st.hover_close {
                    st.hover_x = hx;
                    st.hover_close = hc;
                    paint_alarm_popup(st);
                }
                return LRESULT(0);
            }
            windows::Win32::UI::WindowsAndMessaging::WM_LBUTTONDOWN => {
                let px = ((lparam.0 & 0xFFFF) as i16) as f32 / st.scale;
                let py = (((lparam.0 >> 16) & 0xFFFF) as i16) as f32 / st.scale;
                let (x_btn, close_btn) = alarm_popup_rects(st.w_dip, st.h_dip);
                if x_btn.contains(px, py) || close_btn.contains(px, py) {
                    st.done = true;
                    return LRESULT(0);
                }
                if py <= 45.0 {
                    let cur = do_core::native::cursor_pos();
                    let mut rc = windows::Win32::Foundation::RECT::default();
                    let _ = windows::Win32::UI::WindowsAndMessaging::GetWindowRect(hwnd, &mut rc);
                    st.dragging = Some((cur.x, cur.y, rc.left, rc.top));
                    let _ = windows::Win32::UI::Input::KeyboardAndMouse::SetCapture(hwnd);
                }
                return LRESULT(0);
            }
            windows::Win32::UI::WindowsAndMessaging::WM_LBUTTONUP => {
                if st.dragging.take().is_some() {
                    let _ = windows::Win32::UI::Input::KeyboardAndMouse::ReleaseCapture();
                }
                return LRESULT(0);
            }
            WM_CLOSE => {
                st.done = true;
                return LRESULT(0);
            }
            _ => {}
        }
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

// =========================================================================
// Guided Weather Location Picker Dialog (D2D, matches SettingsWindow style)
// =========================================================================

const WM_CITY_SEARCH_DONE: u32 = WM_APP + 511;

#[derive(Debug, Clone)]
pub enum PickedWeatherLocation {
    AutoLocate,
    Manual {
        code: String,
        city: String,
        region: String,
    },
}

struct CityPickerLayout {
    close_rc: crate::overlay_widgets::RectF,
    input_rc: crate::overlay_widgets::RectF,
    search_btn_rc: crate::overlay_widgets::RectF,
    auto_btn_rc: crate::overlay_widgets::RectF,
    list_rc: crate::overlay_widgets::RectF,
    cancel_rc: crate::overlay_widgets::RectF,
    ok_rc: crate::overlay_widgets::RectF,
}

fn city_picker_layout(w: f32, h: f32) -> CityPickerLayout {
    use crate::overlay_widgets::RectF;
    let pad = 20.0;
    let close_rc = RectF::new(w - 40.0, 9.0, 28.0, 28.0);
    let auto_w = 96.0;
    let search_w = 78.0;
    let gap = 8.0;
    let row_y = 78.0;
    let row_h = 38.0;
    let auto_btn_rc = RectF::new(w - pad - auto_w, row_y, auto_w, row_h);
    let search_btn_rc = RectF::new(auto_btn_rc.x - gap - search_w, row_y, search_w, row_h);
    let input_rc = RectF::new(pad, row_y, (search_btn_rc.x - gap - pad).max(120.0), row_h);
    let list_top = 150.0;
    let bot_h = 56.0;
    let list_h = (h - list_top - bot_h - 6.0).max(140.0);
    let list_rc = RectF::new(pad, list_top, w - pad * 2.0, list_h);
    let ok_w = 148.0;
    let cancel_w = 76.0;
    let btn_y = h - 46.0;
    let ok_rc = RectF::new(w - pad - ok_w, btn_y, ok_w, 34.0);
    let cancel_rc = RectF::new(ok_rc.x - 10.0 - cancel_w, btn_y, cancel_w, 34.0);
    CityPickerLayout {
        close_rc,
        input_rc,
        search_btn_rc,
        auto_btn_rc,
        list_rc,
        cancel_rc,
        ok_rc,
    }
}

fn default_popular_cities() -> Vec<(String, String, String)> {
    if do_core::i18n::is_en() {
        vec![
            ("geo:51.5074,-0.1278", "London", "United Kingdom"),
            ("geo:40.7128,-74.0060", "New York", "United States"),
            ("geo:34.0522,-118.2437", "Los Angeles", "United States"),
            ("geo:35.6762,139.6503", "Tokyo", "Japan"),
            ("geo:1.3521,103.8198", "Singapore", "Singapore"),
            ("geo:-33.8688,151.2093", "Sydney", "Australia"),
            ("geo:48.8566,2.3522", "Paris", "France"),
            ("geo:52.5200,13.4050", "Berlin", "Germany"),
            ("geo:37.5665,126.9780", "Seoul", "South Korea"),
            ("geo:43.6532,-79.3832", "Toronto", "Canada"),
        ]
    } else {
        vec![
            ("101010100", "北京", "北京"),
            ("101020100", "上海", "上海"),
            ("101280101", "广州", "广东"),
            ("101280601", "深圳", "广东"),
            ("101210101", "杭州", "浙江"),
            ("101270101", "成都", "四川"),
            ("101200101", "武汉", "湖北"),
            ("101190101", "南京", "江苏"),
            ("101110101", "西安", "陕西"),
            ("101040100", "重庆", "重庆"),
            ("101190401", "苏州", "江苏"),
            ("101030100", "天津", "天津"),
        ]
    }
    .into_iter()
    .map(|(c, n, r)| (c.to_string(), n.to_string(), r.to_string()))
    .collect()
}

struct CityPickerState {
    hwnd: HWND,
    edit: HWND,
    surface: Option<crate::d2d::HwndSurface>,
    pal: do_core::palette::Palette,
    edit_brush: windows::Win32::Graphics::Gdi::HBRUSH,
    current_city: String,
    current_code: String,
    auto_locate: bool,
    items: Vec<(String, String, String)>,
    selected_idx: Option<usize>,
    scroll_y: f32,
    max_scroll: f32,
    searched: bool,
    searching: bool,
    last_query: String,
    search_seq: u64,
    pending_results: Arc<parking_lot::Mutex<Option<(u64, String, Vec<(String, String, String)>)>>>,
    hover_id: String,
    dragging: Option<(i32, i32, i32, i32)>,
    result: Option<PickedWeatherLocation>,
    done: bool,
}

fn start_city_picker_search(st: &mut CityPickerState) {
    let q = get_edit_text(st.edit).trim().to_string();
    st.search_seq = st.search_seq.wrapping_add(1);
    let seq = st.search_seq;
    st.last_query = q.clone();
    st.scroll_y = 0.0;
    if q.is_empty() {
        st.searching = false;
        st.searched = false;
        st.items = default_popular_cities();
        st.selected_idx = st.items.iter().position(|(c, _, _)| *c == st.current_code);
        unsafe {
            let _ = windows::Win32::Graphics::Gdi::InvalidateRect(st.hwnd, None, false);
        }
        return;
    }
    st.searching = true;
    st.searched = true;
    let slot = st.pending_results.clone();
    let hwnd_raw = st.hwnd.0 as isize;
    std::thread::spawn(move || {
        let matches = do_services::weather::search_locations(&q);
        *slot.lock() = Some((seq, q, matches));
        unsafe {
            let hwnd = HWND(hwnd_raw as *mut _);
            if windows::Win32::UI::WindowsAndMessaging::IsWindow(hwnd).as_bool() {
                let _ = PostMessageW(hwnd, WM_CITY_SEARCH_DONE, WPARAM(0), LPARAM(0));
            }
        }
    });
    unsafe {
        let _ = windows::Win32::Graphics::Gdi::InvalidateRect(st.hwnd, None, false);
    }
}

pub fn pick_weather_location(
    current_city: &str,
    current_code: &str,
    auto_locate: bool,
) -> Option<PickedWeatherLocation> {
    use crate::d2d::{effective_scale, global_palette, HwndSurface};
    use windows::Win32::Graphics::Dwm::{
        DwmSetWindowAttribute, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
    };
    use windows::Win32::Graphics::Gdi::{CreateSolidBrush, InvalidateRect};
    use windows::Win32::UI::WindowsAndMessaging::{
        GetClientRect, LoadCursorW, MoveWindow, IDC_ARROW, WS_CLIPCHILDREN, WS_EX_TOOLWINDOW,
    };

    unsafe {
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let cls = to_wide("DesktopOrganizerCityPickerD2DDlg");
        let wc = WNDCLASSW {
            style: windows::Win32::UI::WindowsAndMessaging::CS_DBLCLKS,
            lpfnWndProc: Some(city_picker_wnd_proc),
            hInstance: hinst.into(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: PCWSTR(cls.as_ptr()),
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);

        let pal = global_palette();
        let width_dip = 540.0f32;
        let height_dip = 476.0f32;
        let (sw, sh) = screen_size();
        let init_sc = (do_core::native::dpi_scale() as f32) * crate::d2d::global_font_scale();
        let w = ((width_dip * init_sc).round() as i32).min(sw - 32);
        let h = ((height_dip * init_sc).round() as i32).min(sh - 32);
        let x = (sw - w) / 2;
        let y = (sh - h) / 2;

        let edit_brush =
            CreateSolidBrush(windows::Win32::Foundation::COLORREF(pal.panel_sub.to_colorref()));
        let default_items = default_popular_cities();
        let sel = default_items.iter().position(|(c, _, _)| *c == current_code);

        let mut st = Box::new(CityPickerState {
            hwnd: HWND::default(),
            edit: HWND::default(),
            surface: None,
            pal,
            edit_brush,
            current_city: current_city.to_string(),
            current_code: current_code.to_string(),
            auto_locate,
            items: default_items,
            selected_idx: sel,
            scroll_y: 0.0,
            max_scroll: 0.0,
            searched: false,
            searching: false,
            last_query: String::new(),
            search_seq: 0,
            pending_results: Arc::new(parking_lot::Mutex::new(None)),
            hover_id: String::new(),
            dragging: None,
            result: None,
            done: false,
        });
        let st_ptr = &mut *st as *mut CityPickerState;

        let title = tr("搜索并选择城市 / 县区", "Search & Select City / County");
        let tw = to_wide(title);
        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            PCWSTR(cls.as_ptr()),
            PCWSTR(tw.as_ptr()),
            WS_POPUP | WS_CLIPCHILDREN,
            x,
            y,
            w,
            h,
            HWND::default(),
            HMENU::default(),
            hinst,
            None,
        )
        .ok()?;
        st.hwnd = hwnd;
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, st_ptr as isize);

        let round_pref: u32 = DWMWCP_ROUND.0 as u32;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &round_pref as *const u32 as *const _,
            std::mem::size_of::<u32>() as u32,
        );

        let sc = effective_scale(hwnd).max(0.5);
        let real_w = ((width_dip * sc).round() as i32).min(sw - 32);
        let real_h = ((height_dip * sc).round() as i32).min(sh - 32);
        if real_w != w || real_h != h {
            let rx = (sw - real_w) / 2;
            let ry = (sh - real_h) / 2;
            let _ = MoveWindow(hwnd, rx, ry, real_w, real_h, false);
        }

        let mut crc = windows::Win32::Foundation::RECT::default();
        let _ = GetClientRect(hwnd, &mut crc);
        st.surface = HwndSurface::new(hwnd, crc.right.max(1) as u32, crc.bottom.max(1) as u32).ok();

        let cw = (crc.right as f32) / sc;
        let ch = (crc.bottom as f32) / sc;
        let lay = city_picker_layout(cw, ch);
        let font = create_ui_font((14.5 * sc).round() as i32, false);
        let edit_cls = to_wide("EDIT");
        let edit_style = WS_CHILD
            | WS_VISIBLE
            | WS_TABSTOP
            | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(ES_AUTOHSCROLL as u32);
        let h_edit = CreateWindowExW(
            Default::default(),
            PCWSTR(edit_cls.as_ptr()),
            PCWSTR(to_wide("").as_ptr()),
            edit_style,
            ((lay.input_rc.x + 12.0) * sc).round() as i32,
            ((lay.input_rc.y + 9.0) * sc).round() as i32,
            ((lay.input_rc.w - 24.0) * sc).round() as i32,
            ((lay.input_rc.h - 18.0) * sc).round() as i32,
            hwnd,
            HMENU(201 as *mut _),
            hinst,
            None,
        )
        .unwrap_or_default();
        set_font(h_edit, font);
        let cue = to_wide(tr(
            "输入地级市、县、区或镇（如：海淀、阳朔、昆山）",
            "Type city, county, or district (e.g. Tokyo, London)",
        ));
        SendMessageW(h_edit, 0x1501, WPARAM(1), LPARAM(cue.as_ptr() as isize));
        st.edit = h_edit;

        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = InvalidateRect(hwnd, None, false);
        try_force_foreground(hwnd);
        let _ = SetFocus(h_edit);

        let mut msg = MSG::default();
        while !st.done && GetMessageW(&mut msg, HWND::default(), 0, 0).as_bool() {
            if msg.message == WM_KEYDOWN && msg.wParam.0 == 0x0D {
                start_city_picker_search(&mut st);
                continue;
            }
            if msg.message == WM_KEYDOWN && msg.wParam.0 == 0x1B {
                st.done = true;
                break;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        st.surface = None;
        let _ = DestroyWindow(hwnd);
        let _ = DeleteObject(font);
        let _ = DeleteObject(st.edit_brush);
        st.result
    }
}

fn paint_city_picker_dialog(st: &mut CityPickerState) {
    use crate::d2d::{effective_scale, FontWeight, Painter, TextAlign};
    use crate::overlay_widgets::RectF;
    use do_core::palette::Rgba;
    use windows::Win32::UI::WindowsAndMessaging::GetClientRect;

    let sc = effective_scale(st.hwnd).max(0.5);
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
    let lay = city_picker_layout(w, h);

    // Outer border
    p.stroke_rounded_rect(0.5, 0.5, w - 1.0, h - 1.0, 12.0, pal.panel_border, 1.2, false);

    // Title bar
    p.fill_rounded_rect(20.0, 14.0, 4.0, 18.0, 2.0, pal.accent);
    p.draw_text(
        tr("搜索并选择城市 / 县区", "Search & Select City / County"),
        32.0,
        10.0,
        240.0,
        26.0,
        14.5,
        FontWeight::SemiBold,
        pal.text,
        TextAlign::Left,
        true,
        false,
    );

    // Current badge in header
    let cur_disp = if st.current_city.trim().is_empty() {
        tr("自动定位", "Auto-locate").to_string()
    } else if st.auto_locate {
        format!("{}{}", tr("自动 · ", "Auto · "), st.current_city)
    } else {
        format!("{}{}", tr("当前 · ", "Current · "), st.current_city)
    };
    let badge_w = ((cur_disp.chars().count() as f32) * 10.0 + 24.0).clamp(76.0, 180.0);
    let badge_x = lay.close_rc.x - 10.0 - badge_w;
    p.fill_rounded_rect(badge_x, 12.0, badge_w, 22.0, 11.0, pal.accent.with_alpha(30));
    p.draw_text(
        &cur_disp,
        badge_x + 6.0,
        12.0,
        badge_w - 12.0,
        22.0,
        10.5,
        FontWeight::SemiBold,
        pal.accent_text,
        TextAlign::Center,
        true,
        false,
    );

    if st.hover_id == "close" {
        p.fill_rounded_rect(lay.close_rc.x, lay.close_rc.y, lay.close_rc.w, lay.close_rc.h, 7.0, pal.panel_sub);
    }
    p.draw_text(
        "×",
        lay.close_rc.x,
        lay.close_rc.y - 1.0,
        lay.close_rc.w,
        lay.close_rc.h,
        16.0,
        FontWeight::Normal,
        if st.hover_id == "close" { pal.text } else { pal.text_sub },
        TextAlign::Center,
        true,
        false,
    );
    p.draw_line(20.0, 44.0, w - 20.0, 44.0, pal.divider.with_alpha(90), 1.0);

    // Step-by-step guidance line
    p.draw_text(
        tr(
            "第 1 步：输入城市/县/区并点击「搜索」（或按 Enter）  →  第 2 步：点击下方结果选中",
            "Step 1: Type city/county & click Search (or Enter)  →  Step 2: Click a result below",
        ),
        20.0,
        52.0,
        w - 40.0,
        20.0,
        11.0,
        FontWeight::Normal,
        pal.text_sub,
        TextAlign::Left,
        true,
        false,
    );

    // Input frame
    p.fill_rounded_rect(lay.input_rc.x, lay.input_rc.y, lay.input_rc.w, lay.input_rc.h, 8.0, pal.panel_sub);
    p.stroke_rounded_rect(
        lay.input_rc.x,
        lay.input_rc.y,
        lay.input_rc.w,
        lay.input_rc.h,
        8.0,
        pal.accent.with_alpha(190),
        1.5,
        false,
    );

    // Search button (primary)
    let search_bg = if st.searching {
        pal.accent.with_alpha(160)
    } else if st.hover_id == "search" {
        pal.accent.with_alpha(230)
    } else {
        pal.accent
    };
    p.fill_rounded_rect(lay.search_btn_rc.x, lay.search_btn_rc.y, lay.search_btn_rc.w, lay.search_btn_rc.h, 8.0, search_bg);
    p.draw_text(
        if st.searching { tr("搜索中…", "Searching…") } else { tr("搜索", "Search") },
        lay.search_btn_rc.x,
        lay.search_btn_rc.y,
        lay.search_btn_rc.w,
        lay.search_btn_rc.h,
        12.0,
        FontWeight::SemiBold,
        Rgba::rgb(255, 255, 255),
        TextAlign::Center,
        true,
        false,
    );

    // Auto-locate button (secondary)
    let auto_bg = if st.hover_id == "auto" {
        pal.accent.with_alpha(38)
    } else {
        pal.panel_sub
    };
    p.fill_rounded_rect(lay.auto_btn_rc.x, lay.auto_btn_rc.y, lay.auto_btn_rc.w, lay.auto_btn_rc.h, 8.0, auto_bg);
    p.stroke_rounded_rect(
        lay.auto_btn_rc.x,
        lay.auto_btn_rc.y,
        lay.auto_btn_rc.w,
        lay.auto_btn_rc.h,
        8.0,
        if st.hover_id == "auto" { pal.accent } else { pal.panel_border },
        1.0,
        false,
    );
    p.draw_text(
        tr("自动定位", "Auto-locate"),
        lay.auto_btn_rc.x,
        lay.auto_btn_rc.y,
        lay.auto_btn_rc.w,
        lay.auto_btn_rc.h,
        12.0,
        FontWeight::SemiBold,
        if st.hover_id == "auto" { pal.accent_text } else { pal.text },
        TextAlign::Center,
        true,
        false,
    );

    // List header caption
    let cap_text = if st.searching {
        format!("{}{}{}", tr("正在联网搜索「", "Searching for \""), st.last_query, tr("」…", "\"…"))
    } else if !st.searched {
        tr(
            "常用城市（可直接点击选中，或在上方搜索全国市/县/区）",
            "Popular cities (click to select, or search any city above)",
        )
        .to_string()
    } else if st.items.is_empty() {
        format!(
            "{}{}{}",
            tr("未找到「", "No results for \""),
            st.last_query,
            tr("」，请尝试输入简短地名（如：海淀、阳朔、深圳）", "\". Try a shorter name.")
        )
    } else {
        format!(
            "{} {} {}",
            tr("找到", "Found"),
            st.items.len(),
            tr("个匹配地区，请点击选中（双击可直接确认）：", "matches — click to select (double-click to apply):")
        )
    };
    p.draw_text(
        &cap_text,
        20.0,
        124.0,
        w - 40.0,
        20.0,
        11.0,
        FontWeight::Normal,
        if st.searched && !st.searching && st.items.is_empty() {
            Rgba::rgb(0xD9, 0x77, 0x06)
        } else {
            pal.text_sub
        },
        TextAlign::Left,
        true,
        false,
    );

    // List container
    let lrc = lay.list_rc;
    p.fill_rounded_rect(lrc.x, lrc.y, lrc.w, lrc.h, 8.0, pal.panel_sub);
    p.stroke_rounded_rect(lrc.x, lrc.y, lrc.w, lrc.h, 8.0, pal.panel_border, 1.0, false);

    let row_h = 40.0f32;
    let row_gap = 4.0f32;
    let step = row_h + row_gap;
    let pad_in = 8.0f32;
    let content_h = if st.items.is_empty() {
        0.0
    } else {
        st.items.len() as f32 * step - row_gap + pad_in * 2.0
    };
    st.max_scroll = (content_h - lrc.h).max(0.0);
    st.scroll_y = st.scroll_y.clamp(0.0, st.max_scroll);
    let inner_w = lrc.w - pad_in * 2.0 - if st.max_scroll > 1.0 { 10.0 } else { 0.0 };

    if st.items.is_empty() && !st.searching {
        p.draw_text(
            tr(
                "暂无匹配结果\n试试输入更短的关键词，例如「北京」「海淀」「昆山」",
                "No matches\nTry a shorter keyword such as \"London\" or \"Tokyo\"",
            ),
            lrc.x + 20.0,
            lrc.y + lrc.h * 0.36,
            lrc.w - 40.0,
            56.0,
            12.0,
            FontWeight::Normal,
            pal.text_sub,
            TextAlign::Center,
            false,
            true,
        );
    } else {
        p.push_clip(lrc.x + 1.0, lrc.y + 1.0, lrc.w - 2.0, lrc.h - 2.0);
        for (i, (code, city, region)) in st.items.iter().enumerate() {
            let ry = lrc.y + pad_in + (i as f32) * step - st.scroll_y;
            if ry + row_h < lrc.y || ry > lrc.y + lrc.h {
                continue;
            }
            let rrc = RectF::new(lrc.x + pad_in, ry, inner_w, row_h);
            let is_sel = st.selected_idx == Some(i);
            let is_hov = st.hover_id == format!("item_{i}");
            if is_sel {
                p.fill_rounded_rect(rrc.x, rrc.y, rrc.w, rrc.h, 6.0, pal.accent.with_alpha(40));
                p.stroke_rounded_rect(rrc.x, rrc.y, rrc.w, rrc.h, 6.0, pal.accent.with_alpha(170), 1.0, false);
                p.fill_rounded_rect(rrc.x + 3.0, rrc.y + 8.0, 3.0, rrc.h - 16.0, 1.5, pal.accent);
            } else if is_hov {
                p.fill_rounded_rect(rrc.x, rrc.y, rrc.w, rrc.h, 6.0, pal.accent.with_alpha(20));
                p.stroke_rounded_rect(rrc.x, rrc.y, rrc.w, rrc.h, 6.0, pal.panel_border, 1.0, false);
            }

            let title_x = rrc.x + 14.0;
            let right_reserve = if is_sel { 154.0 } else { 90.0 };
            let text_w = (rrc.w - 22.0 - right_reserve).max(80.0);
            p.draw_text(
                city,
                title_x,
                rrc.y + 4.0,
                text_w,
                18.0,
                12.5,
                if is_sel { FontWeight::Bold } else { FontWeight::SemiBold },
                pal.text,
                TextAlign::Left,
                true,
                false,
            );
            let sub_txt = if region.is_empty() { code.as_str() } else { region.as_str() };
            p.draw_text(
                sub_txt,
                title_x,
                rrc.y + 21.0,
                text_w,
                15.0,
                10.5,
                FontWeight::Normal,
                pal.text_sub,
                TextAlign::Left,
                true,
                false,
            );

            // Source badge
            let is_geo = code.starts_with("geo:");
            let src_lbl = if is_geo {
                tr("县区·全球", "County/Geo")
            } else {
                tr("国内气象", "CN CMA")
            };
            let badge_col = if is_geo {
                Rgba::rgb(0x25, 0x63, 0xEB)
            } else {
                Rgba::rgb(0x16, 0xA3, 0x4A)
            };
            let bx = rrc.x + rrc.w - if is_sel { 148.0 } else { 82.0 };
            let bw = 72.0;
            p.fill_rounded_rect(bx, rrc.y + 10.0, bw, 20.0, 4.0, badge_col.with_alpha(28));
            p.draw_text(
                src_lbl,
                bx,
                rrc.y + 10.0,
                bw,
                20.0,
                9.5,
                FontWeight::SemiBold,
                badge_col,
                TextAlign::Center,
                true,
                false,
            );

            if is_sel {
                p.draw_text(
                    tr("✓ 已选中", "✓ Selected"),
                    rrc.x + rrc.w - 72.0,
                    rrc.y,
                    64.0,
                    rrc.h,
                    10.5,
                    FontWeight::SemiBold,
                    pal.accent_text,
                    TextAlign::Right,
                    true,
                    false,
                );
            }
        }
        p.pop_clip();

        // Thin scrollbar indicator
        if st.max_scroll > 1.0 {
            let track_x = lrc.x + lrc.w - 7.0;
            let track_y = lrc.y + 6.0;
            let track_h = lrc.h - 12.0;
            p.fill_rounded_rect(track_x, track_y, 4.0, track_h, 2.0, pal.panel_border.with_alpha(70));
            let thumb_h = ((lrc.h / content_h.max(1.0)) * track_h).clamp(24.0, track_h);
            let ratio = (st.scroll_y / st.max_scroll).clamp(0.0, 1.0);
            let thumb_y = track_y + ratio * (track_h - thumb_h).max(0.0);
            p.fill_rounded_rect(track_x, thumb_y, 4.0, thumb_h, 2.0, pal.text_sub.with_alpha(150));
        }
    }

    // Bottom hint & action buttons
    p.draw_text(
        tr("双击列表项可直接确认 · Esc 取消", "Double-click an item to apply · Esc to cancel"),
        20.0,
        lay.ok_rc.y,
        lay.cancel_rc.x - 28.0,
        lay.ok_rc.h,
        11.0,
        FontWeight::Normal,
        pal.text_sub.with_alpha(190),
        TextAlign::Left,
        true,
        false,
    );

    let cancel_bg = if st.hover_id == "cancel" {
        pal.panel_border.with_alpha(120)
    } else {
        pal.panel_sub
    };
    p.fill_rounded_rect(lay.cancel_rc.x, lay.cancel_rc.y, lay.cancel_rc.w, lay.cancel_rc.h, 8.0, cancel_bg);
    p.stroke_rounded_rect(lay.cancel_rc.x, lay.cancel_rc.y, lay.cancel_rc.w, lay.cancel_rc.h, 8.0, pal.panel_border, 1.0, false);
    p.draw_text(
        tr("取消", "Cancel"),
        lay.cancel_rc.x,
        lay.cancel_rc.y,
        lay.cancel_rc.w,
        lay.cancel_rc.h,
        12.0,
        FontWeight::Normal,
        pal.text,
        TextAlign::Center,
        true,
        false,
    );

    let sel_city = st.selected_idx.and_then(|i| st.items.get(i)).map(|(_, c, _)| c.as_str());
    let has_sel = sel_city.is_some();
    let ok_lbl = match sel_city {
        Some(name) => format!("{}{}{}", tr("确认使用「", "Use \""), name, tr("」", "\"")),
        None => tr("请先选择地区", "Select a Location").to_string(),
    };
    let ok_bg = if !has_sel {
        pal.panel_border.with_alpha(110)
    } else if st.hover_id == "ok" {
        pal.accent.with_alpha(230)
    } else {
        pal.accent
    };
    p.fill_rounded_rect(lay.ok_rc.x, lay.ok_rc.y, lay.ok_rc.w, lay.ok_rc.h, 8.0, ok_bg);
    p.draw_text(
        &ok_lbl,
        lay.ok_rc.x + 8.0,
        lay.ok_rc.y,
        lay.ok_rc.w - 16.0,
        lay.ok_rc.h,
        12.0,
        FontWeight::SemiBold,
        if has_sel { Rgba::rgb(255, 255, 255) } else { pal.text_sub },
        TextAlign::Center,
        true,
        false,
    );

    let _ = surf.end_draw();
    st.surface = Some(surf);
}

fn hit_test_city_picker(st: &CityPickerState, w: f32, h: f32, mx: f32, my: f32) -> String {
    let lay = city_picker_layout(w, h);
    if lay.close_rc.contains(mx, my) {
        return "close".to_string();
    }
    if lay.search_btn_rc.contains(mx, my) {
        return "search".to_string();
    }
    if lay.auto_btn_rc.contains(mx, my) {
        return "auto".to_string();
    }
    if lay.cancel_rc.contains(mx, my) {
        return "cancel".to_string();
    }
    if lay.ok_rc.contains(mx, my) {
        return "ok".to_string();
    }
    if lay.list_rc.contains(mx, my) {
        let pad_in = 8.0f32;
        let step = 44.0f32;
        let rel_y = my - lay.list_rc.y - pad_in + st.scroll_y;
        if rel_y >= 0.0 {
            let idx = (rel_y / step) as usize;
            let in_row = rel_y - (idx as f32) * step;
            if idx < st.items.len() && in_row <= 40.0 {
                return format!("item_{idx}");
            }
        }
    }
    String::new()
}

unsafe extern "system" fn city_picker_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    use windows::Win32::Graphics::Gdi::{
        BeginPaint, EndPaint, InvalidateRect, SetBkColor, SetTextColor, HDC, PAINTSTRUCT,
    };
    use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture};
    use windows::Win32::UI::WindowsAndMessaging::{
        GetClientRect, GetCursorPos, GetWindowRect, LoadCursorW, SetCursor, IDC_HAND,
        WM_CTLCOLOREDIT, WM_ERASEBKGND, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP,
        WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_PAINT, WM_SETCURSOR,
    };

    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut CityPickerState;
    if !ptr.is_null() {
        let st = &mut *ptr;
        match msg {
            WM_ERASEBKGND => return LRESULT(1),
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let _ = BeginPaint(hwnd, &mut ps);
                paint_city_picker_dialog(st);
                let _ = EndPaint(hwnd, &ps);
                return LRESULT(0);
            }
            WM_CTLCOLOREDIT => {
                let hdc = HDC(wparam.0 as *mut _);
                SetTextColor(hdc, windows::Win32::Foundation::COLORREF(st.pal.text.to_colorref()));
                SetBkColor(hdc, windows::Win32::Foundation::COLORREF(st.pal.panel_sub.to_colorref()));
                return LRESULT(st.edit_brush.0 as isize);
            }
            WM_CITY_SEARCH_DONE => {
                if let Some((seq, _q, matches)) = st.pending_results.lock().take() {
                    if seq == st.search_seq {
                        st.searching = false;
                        st.items = matches;
                        st.scroll_y = 0.0;
                        st.selected_idx = if st.items.is_empty() { None } else { Some(0) };
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                }
                return LRESULT(0);
            }
            WM_SETCURSOR => {
                if (lparam.0 & 0xFFFF) == 1 && !st.hover_id.is_empty() {
                    if let Ok(cur) = LoadCursorW(None, IDC_HAND) {
                        SetCursor(cur);
                        return LRESULT(1);
                    }
                }
            }
            WM_MOUSEWHEEL => {
                let delta = ((wparam.0 >> 16) as i16) as f32 / 120.0;
                if st.max_scroll > 0.0 {
                    st.scroll_y = (st.scroll_y - delta * 56.0).clamp(0.0, st.max_scroll);
                    let _ = InvalidateRect(hwnd, None, false);
                }
                return LRESULT(0);
            }
            WM_MOUSEMOVE => {
                let sc = crate::d2d::effective_scale(hwnd).max(0.5);
                let mx = ((lparam.0 & 0xFFFF) as i16 as f32) / sc;
                let my = (((lparam.0 >> 16) & 0xFFFF) as i16 as f32) / sc;
                if let Some((sx, sy, wl, wt)) = st.dragging {
                    let mut pt = windows::Win32::Foundation::POINT::default();
                    let _ = GetCursorPos(&mut pt);
                    let _ = SetWindowPos(
                        hwnd,
                        HWND::default(),
                        wl + (pt.x - sx),
                        wt + (pt.y - sy),
                        0,
                        0,
                        SWP_NOSIZE
                            | SWP_NOACTIVATE
                            | windows::Win32::UI::WindowsAndMessaging::SWP_NOZORDER,
                    );
                    return LRESULT(0);
                }
                let mut crc = windows::Win32::Foundation::RECT::default();
                let _ = GetClientRect(hwnd, &mut crc);
                let next_hover = hit_test_city_picker(st, crc.right as f32 / sc, crc.bottom as f32 / sc, mx, my);
                if next_hover != st.hover_id {
                    st.hover_id = next_hover;
                    let _ = InvalidateRect(hwnd, None, false);
                }
                return LRESULT(0);
            }
            WM_LBUTTONDOWN => {
                let sc = crate::d2d::effective_scale(hwnd).max(0.5);
                let mx = ((lparam.0 & 0xFFFF) as i16 as f32) / sc;
                let my = (((lparam.0 >> 16) & 0xFFFF) as i16 as f32) / sc;
                let mut crc = windows::Win32::Foundation::RECT::default();
                let _ = GetClientRect(hwnd, &mut crc);
                let cw = crc.right as f32 / sc;
                let ch = crc.bottom as f32 / sc;
                let lay = city_picker_layout(cw, ch);
                let hit = hit_test_city_picker(st, cw, ch, mx, my);
                match hit.as_str() {
                    "close" | "cancel" => {
                        st.done = true;
                    }
                    "search" => {
                        if !st.searching {
                            start_city_picker_search(st);
                        }
                    }
                    "auto" => {
                        st.result = Some(PickedWeatherLocation::AutoLocate);
                        st.done = true;
                    }
                    "ok" => {
                        if let Some(idx) = st.selected_idx {
                            if let Some((code, city, region)) = st.items.get(idx).cloned() {
                                st.result = Some(PickedWeatherLocation::Manual {
                                    code,
                                    city,
                                    region,
                                });
                                st.done = true;
                            }
                        }
                    }
                    other if other.starts_with("item_") => {
                        if let Ok(idx) = other[5..].parse::<usize>() {
                            if idx < st.items.len() {
                                st.selected_idx = Some(idx);
                                let _ = InvalidateRect(hwnd, None, false);
                            }
                        }
                    }
                    _ => {
                        if lay.input_rc.contains(mx, my) {
                            let _ = SetFocus(st.edit);
                        } else if my < 44.0 {
                            let mut wrc = windows::Win32::Foundation::RECT::default();
                            let _ = GetWindowRect(hwnd, &mut wrc);
                            let mut pt = windows::Win32::Foundation::POINT::default();
                            let _ = GetCursorPos(&mut pt);
                            st.dragging = Some((pt.x, pt.y, wrc.left, wrc.top));
                            SetCapture(hwnd);
                        }
                    }
                }
                return LRESULT(0);
            }
            WM_LBUTTONDBLCLK => {
                let sc = crate::d2d::effective_scale(hwnd).max(0.5);
                let mx = ((lparam.0 & 0xFFFF) as i16 as f32) / sc;
                let my = (((lparam.0 >> 16) & 0xFFFF) as i16 as f32) / sc;
                let mut crc = windows::Win32::Foundation::RECT::default();
                let _ = GetClientRect(hwnd, &mut crc);
                let hit = hit_test_city_picker(st, crc.right as f32 / sc, crc.bottom as f32 / sc, mx, my);
                if let Some(rest) = hit.strip_prefix("item_") {
                    if let Ok(idx) = rest.parse::<usize>() {
                        if let Some((code, city, region)) = st.items.get(idx).cloned() {
                            st.result = Some(PickedWeatherLocation::Manual {
                                code,
                                city,
                                region,
                            });
                            st.done = true;
                        }
                    }
                }
                return LRESULT(0);
            }
            WM_LBUTTONUP => {
                if st.dragging.take().is_some() {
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
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

// =========================================================================
// Wake-on-LAN D2D Dialogs (Device Editor / LAN Scanner Picker / Relay Setup)
// =========================================================================

fn create_d2d_edit(
    parent: HWND,
    id: usize,
    initial: &str,
    cue: &str,
    rc: crate::overlay_widgets::RectF,
    sc: f32,
    font: HFONT,
    multiline: bool,
) -> HWND {
    unsafe {
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let edit_cls = to_wide("EDIT");
        let mut style = WS_CHILD
            | WS_VISIBLE
            | WS_TABSTOP
            | if multiline {
                windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(
                    (ES_MULTILINE | ES_AUTOVSCROLL | ES_WANTRETURN) as u32,
                )
            } else {
                windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(ES_AUTOHSCROLL as u32)
            };
        if multiline {
            style |= WS_VSCROLL;
        }
        let ex = ((rc.x + 10.0) * sc).round() as i32;
        let ey = ((rc.y + if multiline { 6.0 } else { 7.0 }) * sc).round() as i32;
        let ew = ((rc.w - 20.0) * sc).round().max(32.0) as i32;
        let eh = ((rc.h - if multiline { 12.0 } else { 14.0 }) * sc).round().max(18.0) as i32;
        let h_edit = CreateWindowExW(
            Default::default(),
            PCWSTR(edit_cls.as_ptr()),
            PCWSTR(to_wide(initial).as_ptr()),
            style,
            ex,
            ey,
            ew,
            eh,
            parent,
            HMENU(id as *mut _),
            hinst,
            None,
        )
        .unwrap_or_default();
        set_font(h_edit, font);
        if !cue.is_empty() && !multiline {
            let cw = to_wide(cue);
            SendMessageW(h_edit, 0x1501, WPARAM(1), LPARAM(cw.as_ptr() as isize));
        }
        h_edit
    }
}

fn draw_d2d_input_frame(p: &crate::d2d::Painter, pal: &do_core::palette::Palette, rc: crate::overlay_widgets::RectF) {
    p.fill_rounded_rect(rc.x, rc.y, rc.w, rc.h, 6.0, pal.panel_sub);
    p.stroke_rounded_rect(rc.x, rc.y, rc.w, rc.h, 6.0, pal.panel_border, 1.0, false);
}

fn draw_d2d_chip(
    p: &crate::d2d::Painter,
    pal: &do_core::palette::Palette,
    rc: crate::overlay_widgets::RectF,
    label: &str,
    active: bool,
    hover: bool,
) {
    let bg = if active {
        pal.accent
    } else if hover {
        pal.accent.with_alpha(30)
    } else {
        pal.panel_sub
    };
    p.fill_rounded_rect(rc.x, rc.y, rc.w, rc.h, 6.0, bg);
    if !active {
        p.stroke_rounded_rect(
            rc.x,
            rc.y,
            rc.w,
            rc.h,
            6.0,
            if hover { pal.accent } else { pal.panel_border },
            1.0,
            false,
        );
    }
    p.draw_text(
        label,
        rc.x,
        rc.y,
        rc.w,
        rc.h,
        11.0,
        if active {
            crate::d2d::FontWeight::SemiBold
        } else {
            crate::d2d::FontWeight::Normal
        },
        if active {
            do_core::palette::Rgba::rgb(255, 255, 255)
        } else {
            pal.text
        },
        crate::d2d::TextAlign::Center,
        true,
        false,
    );
}

// --- 1. Edit / Add WoL Device Dialog ---

struct WolEditState {
    hwnd: HWND,
    surface: Option<crate::d2d::HwndSurface>,
    pal: do_core::palette::Palette,
    edit_brush: windows::Win32::Graphics::Gdi::HBRUSH,
    is_new: bool,
    dev_id: String,
    last_sched_date: String,
    mode: String,
    sched_enabled: bool,
    sched_repeat: String,
    edits: Vec<HWND>, // 0:name, 1:mac, 2:broadcast, 3:port, 4:check_host, 5:check_port, 6:sched_time, 7:group, 8:secure_on, 9:override_url
    error_msg: String,
    hover_id: String,
    hits: Vec<(String, crate::overlay_widgets::RectF)>,
    dragging: Option<(i32, i32, i32, i32)>,
    result: Option<do_core::config::WolDevice>,
    done: bool,
}

fn wol_edit_field_rects(w: f32) -> [crate::overlay_widgets::RectF; 10] {
    use crate::overlay_widgets::RectF;
    let pad = 20.0;
    let gap = 14.0;
    let half = (w - pad * 2.0 - gap) * 0.5;
    let lx = pad;
    let rx = pad + half + gap;
    let h = 32.0;
    [
        RectF::new(lx, 76.0, half, h),   // 0 name
        RectF::new(rx, 76.0, half, h),   // 1 mac
        RectF::new(lx, 134.0, half, h),  // 2 broadcast
        RectF::new(rx, 134.0, half, h),  // 3 port
        RectF::new(lx, 192.0, half, h),  // 4 check_host
        RectF::new(rx, 192.0, half, h),  // 5 check_port
        RectF::new(lx, 308.0, 120.0, h), // 6 sched_time
        RectF::new(rx, 366.0, half, h),  // 7 group
        RectF::new(lx, 366.0, half, h),  // 8 secure_on
        RectF::new(lx, 424.0, w - pad * 2.0, h), // 9 override url / ssh
    ]
}

pub fn edit_wol_device(
    existing: Option<&do_core::config::WolDevice>,
    default_broadcast: &str,
) -> Option<do_core::config::WolDevice> {
    use crate::d2d::{effective_scale, global_palette, HwndSurface};
    use windows::Win32::Graphics::Dwm::{
        DwmSetWindowAttribute, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
    };
    use windows::Win32::Graphics::Gdi::{CreateSolidBrush, InvalidateRect};
    use windows::Win32::UI::WindowsAndMessaging::{
        GetClientRect, LoadCursorW, MoveWindow, IDC_ARROW, WS_CLIPCHILDREN, WS_EX_TOOLWINDOW,
    };

    let base = existing.cloned().unwrap_or_else(|| {
        let mut d = do_core::config::WolDevice::default();
        if !default_broadcast.trim().is_empty() {
            d.broadcast = default_broadcast.trim().to_string();
        }
        d.id = format!("wol_{}", chrono::Local::now().timestamp_millis());
        d
    });

    unsafe {
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let cls = to_wide("DesktopOrganizerWolEditD2DDlg");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wol_edit_wnd_proc),
            hInstance: hinst.into(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: PCWSTR(cls.as_ptr()),
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);

        let pal = global_palette();
        let width_dip = 560.0f32;
        let height_dip = 532.0f32;
        let (sw, sh) = screen_size();
        let init_sc = (do_core::native::dpi_scale() as f32) * crate::d2d::global_font_scale();
        let w = ((width_dip * init_sc).round() as i32).min(sw - 32);
        let h = ((height_dip * init_sc).round() as i32).min(sh - 32);
        let x = (sw - w) / 2;
        let y = (sh - h) / 2;
        let edit_brush =
            CreateSolidBrush(windows::Win32::Foundation::COLORREF(pal.panel_sub.to_colorref()));

        let mut st = Box::new(WolEditState {
            hwnd: HWND::default(),
            surface: None,
            pal,
            edit_brush,
            is_new: existing.is_none(),
            dev_id: base.id.clone(),
            last_sched_date: base.last_sched_date.clone(),
            mode: if base.mode.is_empty() {
                "lan".to_string()
            } else {
                base.mode.clone()
            },
            sched_enabled: base.schedule_enabled,
            sched_repeat: if base.schedule_repeat.is_empty() {
                "workdays".to_string()
            } else {
                base.schedule_repeat.clone()
            },
            edits: Vec::new(),
            error_msg: String::new(),
            hover_id: String::new(),
            hits: Vec::new(),
            dragging: None,
            result: None,
            done: false,
        });
        let st_ptr = &mut *st as *mut WolEditState;

        let title = if existing.is_some() {
            tr("编辑唤醒设备", "Edit WoL Device")
        } else {
            tr("新增唤醒设备", "Add WoL Device")
        };
        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            PCWSTR(cls.as_ptr()),
            PCWSTR(to_wide(title).as_ptr()),
            WS_POPUP | WS_CLIPCHILDREN,
            x,
            y,
            w,
            h,
            HWND::default(),
            HMENU::default(),
            hinst,
            None,
        )
        .ok()?;
        st.hwnd = hwnd;
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, st_ptr as isize);

        let round_pref: u32 = DWMWCP_ROUND.0 as u32;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &round_pref as *const u32 as *const _,
            std::mem::size_of::<u32>() as u32,
        );

        let sc = effective_scale(hwnd).max(0.5);
        let real_w = ((width_dip * sc).round() as i32).min(sw - 32);
        let real_h = ((height_dip * sc).round() as i32).min(sh - 32);
        if real_w != w || real_h != h {
            let _ = MoveWindow(hwnd, (sw - real_w) / 2, (sh - real_h) / 2, real_w, real_h, false);
        }
        let mut crc = windows::Win32::Foundation::RECT::default();
        let _ = GetClientRect(hwnd, &mut crc);
        st.surface = HwndSurface::new(hwnd, crc.right.max(1) as u32, crc.bottom.max(1) as u32).ok();

        let cw = (crc.right as f32) / sc;
        let rects = wol_edit_field_rects(cw);
        let font = create_ui_font((13.0 * sc).round() as i32, false);
        let override_init = if base.mode == "ssh" {
            base.ssh_target.as_str()
        } else {
            base.relay_url.as_str()
        };
        let specs = [
            (base.name.as_str(), tr("如：家里台式机 / 群晖", "e.g. Home PC / NAS")),
            (base.mac.as_str(), "AA:BB:CC:DD:EE:FF"),
            (base.broadcast.as_str(), "255.255.255.255"),
            (&base.port.to_string(), "9"),
            (base.check_host.as_str(), tr("如：192.168.88.50 或 100.x.y.z", "IP or hostname")),
            (&base.check_port.to_string(), "0 = Ping / 3389 = RDP"),
            (base.schedule_time.as_str(), "08:50"),
            (base.group.as_str(), tr("可选，如：家庭 / 办公", "Optional group")),
            (base.secure_on.as_str(), tr("可选，6 字节密码", "Optional 6-byte password")),
            (override_init, tr("可选：留空则使用全局中继 / SSH 地址", "Optional override URL or SSH target")),
        ];
        for (idx, (val, cue)) in specs.iter().enumerate() {
            let e = create_d2d_edit(hwnd, 300 + idx, val, cue, rects[idx], sc, font, false);
            st.edits.push(e);
        }

        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = InvalidateRect(hwnd, None, false);
        try_force_foreground(hwnd);
        if let Some(first) = st.edits.first() {
            let _ = SetFocus(*first);
        }

        let mut msg = MSG::default();
        while !st.done && GetMessageW(&mut msg, HWND::default(), 0, 0).as_bool() {
            if msg.message == WM_KEYDOWN && msg.wParam.0 == 0x1B {
                st.done = true;
                break;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        st.surface = None;
        let _ = DestroyWindow(hwnd);
        let _ = DeleteObject(font);
        let _ = DeleteObject(st.edit_brush);
        st.result
    }
}

fn collect_wol_edit_and_validate(st: &mut WolEditState) -> bool {
    let name = get_edit_text(st.edits[0]).trim().to_string();
    let mac_raw = get_edit_text(st.edits[1]).trim().to_string();
    let broadcast = get_edit_text(st.edits[2]).trim().to_string();
    let port = get_edit_text(st.edits[3]).trim().parse::<u16>().unwrap_or(9).max(1);
    let check_host = get_edit_text(st.edits[4]).trim().to_string();
    let check_port = get_edit_text(st.edits[5]).trim().parse::<u16>().unwrap_or(0);
    let sched_time = get_edit_text(st.edits[6]).trim().to_string();
    let group = get_edit_text(st.edits[7]).trim().to_string();
    let secure_on = get_edit_text(st.edits[8]).trim().to_string();
    let ov_val = get_edit_text(st.edits[9]).trim().to_string();

    if name.is_empty() {
        st.error_msg = tr("请输入设备名称", "Please enter a device name").to_string();
        return false;
    }
    let mac_bytes = match do_services::wol::parse_mac(&mac_raw) {
        Ok(b) => b,
        Err(e) => {
            st.error_msg = e;
            return false;
        }
    };
    if !secure_on.is_empty() && do_services::wol::parse_mac(&secure_on).is_err() {
        st.error_msg = tr(
            "SecureOn 密码格式无效（需 6 字节十六进制，留空表示不启用）",
            "Invalid SecureOn password (expected 6 hex bytes, or leave empty)",
        )
        .to_string();
        return false;
    }
    if st.sched_enabled && chrono::NaiveTime::parse_from_str(&sched_time, "%H:%M").is_err() {
        st.error_msg = tr("定时时间格式无效，请填写 HH:MM（如 08:50）", "Invalid time format; use HH:MM").to_string();
        return false;
    }

    let (relay_url, ssh_target) = if st.mode == "ssh" {
        (String::new(), ov_val)
    } else {
        (ov_val, String::new())
    };
    st.result = Some(do_core::config::WolDevice {
        id: st.dev_id.clone(),
        name,
        mac: do_services::wol::format_mac(&mac_bytes),
        broadcast: if broadcast.is_empty() {
            "255.255.255.255".to_string()
        } else {
            broadcast
        },
        port,
        secure_on,
        check_host,
        check_port,
        mode: st.mode.clone(),
        group,
        relay_url,
        ssh_target,
        schedule_enabled: st.sched_enabled,
        schedule_time: if sched_time.is_empty() {
            "08:50".to_string()
        } else {
            sched_time
        },
        schedule_repeat: st.sched_repeat.clone(),
        last_sched_date: st.last_sched_date.clone(),
    });
    true
}

fn paint_wol_edit_dialog(st: &mut WolEditState) {
    use crate::d2d::{effective_scale, FontWeight, Painter, TextAlign};
    use crate::overlay_widgets::RectF;
    use do_core::palette::Rgba;
    use windows::Win32::UI::WindowsAndMessaging::GetClientRect;

    let sc = effective_scale(st.hwnd).max(0.5);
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
    st.hits.clear();

    p.stroke_rounded_rect(0.5, 0.5, w - 1.0, h - 1.0, 12.0, pal.panel_border, 1.2, false);
    p.fill_rounded_rect(20.0, 14.0, 4.0, 18.0, 2.0, pal.accent);
    p.draw_text(
        if st.is_new {
            tr("新增网络唤醒设备", "Add Wake-on-LAN Device")
        } else {
            tr("编辑网络唤醒设备", "Edit Wake-on-LAN Device")
        },
        32.0,
        10.0,
        w - 84.0,
        26.0,
        14.5,
        FontWeight::SemiBold,
        pal.text,
        TextAlign::Left,
        true,
        false,
    );
    let close_rc = RectF::new(w - 40.0, 9.0, 28.0, 28.0);
    if st.hover_id == "close" {
        p.fill_rounded_rect(close_rc.x, close_rc.y, close_rc.w, close_rc.h, 7.0, pal.panel_sub);
    }
    p.draw_text("×", close_rc.x, close_rc.y - 1.0, close_rc.w, close_rc.h, 16.0, FontWeight::Normal, pal.text_sub, TextAlign::Center, true, false);
    st.hits.push(("close".to_string(), close_rc));
    p.draw_line(20.0, 44.0, w - 20.0, 44.0, pal.divider.with_alpha(90), 1.0);

    let rects = wol_edit_field_rects(w);
    let labels = [
        tr("设备名称 *", "Device Name *"),
        tr("MAC 地址 *", "MAC Address *"),
        tr("广播 / 目标地址", "Broadcast / Target IP"),
        tr("UDP 端口（默认 9）", "UDP Port (default 9)"),
        tr("在线检测 IP / 主机（可选）", "Online Probe Host (optional)"),
        tr("检测端口（0=Ping，如 3389）", "Probe Port (0=Ping, e.g. 3389)"),
        tr("定时时间 (HH:MM)", "Time (HH:MM)"),
        tr("备注 / 分组（可选）", "Group / Note (optional)"),
        tr("SecureOn 密码（可选）", "SecureOn Password (optional)"),
        if st.mode == "ssh" {
            tr("独立 SSH 目标覆盖（可选，留空用全局配置）", "SSH Target Override (optional)")
        } else {
            tr("独立中继地址覆盖（可选，留空用全局配置）", "Relay URL Override (optional)")
        },
    ];
    for (i, rc) in rects.iter().enumerate() {
        p.draw_text(labels[i], rc.x, rc.y - 19.0, rc.w, 16.0, 10.5, FontWeight::Normal, pal.text_sub, TextAlign::Left, true, false);
        draw_d2d_input_frame(&p, &pal, *rc);
    }

    // Wake mode chip selector row (y = 232..282)
    p.draw_text(tr("唤醒方式", "Wake Method"), 20.0, 234.0, w - 40.0, 16.0, 10.5, FontWeight::Normal, pal.text_sub, TextAlign::Left, true, false);
    let modes = [
        ("lan", tr("局域网直发", "LAN Direct")),
        ("da_relay", tr("Tailscale 中继", "DA Relay")),
        ("ssh", tr("SSH 中继", "SSH Relay")),
        ("webhook", tr("Webhook", "Webhook")),
    ];
    let gap = 8.0;
    let mw = (w - 40.0 - gap * 3.0) / 4.0;
    for (i, (code, lbl)) in modes.iter().enumerate() {
        let rc = RectF::new(20.0 + (i as f32) * (mw + gap), 254.0, mw, 28.0);
        let id = format!("mode_{code}");
        draw_d2d_chip(&p, &pal, rc, lbl, st.mode == *code, st.hover_id == id);
        st.hits.push((id, rc));
    }

    // Schedule repeat row (right of time input at y = 308)
    let sched_btn = RectF::new(150.0, 308.0, 82.0, 32.0);
    draw_d2d_chip(
        &p,
        &pal,
        sched_btn,
        if st.sched_enabled { tr("定时已开", "On") } else { tr("定时已关", "Off") },
        st.sched_enabled,
        st.hover_id == "sched_toggle",
    );
    st.hits.push(("sched_toggle".to_string(), sched_btn));
    p.draw_text(tr("定时周期", "Schedule Repeat"), 240.0, 289.0, 200.0, 16.0, 10.5, FontWeight::Normal, pal.text_sub, TextAlign::Left, true, false);
    let rep_opts = [
        ("workdays", tr("工作日", "Workdays")),
        ("daily", tr("每天", "Daily")),
        ("weekends", tr("周末", "Weekends")),
        ("once", tr("一次", "Once")),
    ];
    let rw = (w - 20.0 - 240.0 - 6.0 * 3.0) / 4.0;
    for (i, (code, lbl)) in rep_opts.iter().enumerate() {
        let rc = RectF::new(240.0 + (i as f32) * (rw + 6.0), 308.0, rw, 32.0);
        let id = format!("rep_{code}");
        draw_d2d_chip(&p, &pal, rc, lbl, st.sched_repeat == *code, st.hover_id == id);
        st.hits.push((id, rc));
    }

    // Validation error or footer hint
    let btn_y = h - 48.0;
    if !st.error_msg.is_empty() {
        p.draw_text(
            &st.error_msg,
            20.0,
            btn_y,
            w - 220.0,
            34.0,
            11.0,
            FontWeight::SemiBold,
            Rgba::rgb(0xDC, 0x26, 0x26),
            TextAlign::Left,
            false,
            true,
        );
    } else {
        p.draw_text(
            tr("Esc 取消 · 保存后需在设置页右下角点「保存」持久化", "Esc to cancel · Click Save in Settings to persist"),
            20.0,
            btn_y,
            w - 220.0,
            34.0,
            10.5,
            FontWeight::Normal,
            pal.text_sub,
            TextAlign::Left,
            true,
            false,
        );
    }

    let ok_rc = RectF::new(w - 20.0 - 94.0, btn_y, 94.0, 34.0);
    let cancel_rc = RectF::new(ok_rc.x - 10.0 - 78.0, btn_y, 78.0, 34.0);
    draw_d2d_chip(&p, &pal, cancel_rc, tr("取消", "Cancel"), false, st.hover_id == "cancel");
    p.fill_rounded_rect(ok_rc.x, ok_rc.y, ok_rc.w, ok_rc.h, 7.0, if st.hover_id == "ok" { pal.accent.with_alpha(230) } else { pal.accent });
    p.draw_text(tr("保存设备", "Save Device"), ok_rc.x, ok_rc.y, ok_rc.w, ok_rc.h, 12.0, FontWeight::SemiBold, Rgba::rgb(255, 255, 255), TextAlign::Center, true, false);
    st.hits.push(("cancel".to_string(), cancel_rc));
    st.hits.push(("ok".to_string(), ok_rc));

    let _ = surf.end_draw();
    st.surface = Some(surf);
}

unsafe extern "system" fn wol_edit_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    use windows::Win32::Graphics::Gdi::{
        BeginPaint, EndPaint, InvalidateRect, SetBkColor, SetTextColor, HDC, PAINTSTRUCT,
    };
    use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture};
    use windows::Win32::UI::WindowsAndMessaging::{
        GetCursorPos, GetWindowRect, LoadCursorW, SetCursor, IDC_HAND, WM_CTLCOLOREDIT,
        WM_ERASEBKGND, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_PAINT, WM_SETCURSOR,
    };

    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WolEditState;
    if !ptr.is_null() {
        let st = &mut *ptr;
        match msg {
            WM_ERASEBKGND => return LRESULT(1),
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let _ = BeginPaint(hwnd, &mut ps);
                paint_wol_edit_dialog(st);
                let _ = EndPaint(hwnd, &ps);
                return LRESULT(0);
            }
            WM_CTLCOLOREDIT => {
                let hdc = HDC(wparam.0 as *mut _);
                SetTextColor(hdc, windows::Win32::Foundation::COLORREF(st.pal.text.to_colorref()));
                SetBkColor(hdc, windows::Win32::Foundation::COLORREF(st.pal.panel_sub.to_colorref()));
                return LRESULT(st.edit_brush.0 as isize);
            }
            WM_SETCURSOR => {
                if (lparam.0 & 0xFFFF) == 1 && !st.hover_id.is_empty() {
                    if let Ok(cur) = LoadCursorW(None, IDC_HAND) {
                        SetCursor(cur);
                        return LRESULT(1);
                    }
                }
            }
            WM_MOUSEMOVE => {
                let sc = crate::d2d::effective_scale(hwnd).max(0.5);
                let mx = ((lparam.0 & 0xFFFF) as i16 as f32) / sc;
                let my = (((lparam.0 >> 16) & 0xFFFF) as i16 as f32) / sc;
                if let Some((sx, sy, wl, wt)) = st.dragging {
                    let mut pt = windows::Win32::Foundation::POINT::default();
                    let _ = GetCursorPos(&mut pt);
                    let _ = SetWindowPos(
                        hwnd,
                        HWND::default(),
                        wl + (pt.x - sx),
                        wt + (pt.y - sy),
                        0,
                        0,
                        SWP_NOSIZE
                            | SWP_NOACTIVATE
                            | windows::Win32::UI::WindowsAndMessaging::SWP_NOZORDER,
                    );
                    return LRESULT(0);
                }
                let next = st
                    .hits
                    .iter()
                    .rev()
                    .find(|(_, rc)| rc.contains(mx, my))
                    .map(|(id, _)| id.clone())
                    .unwrap_or_default();
                if next != st.hover_id {
                    st.hover_id = next;
                    let _ = InvalidateRect(hwnd, None, false);
                }
                return LRESULT(0);
            }
            WM_LBUTTONDOWN => {
                let sc = crate::d2d::effective_scale(hwnd).max(0.5);
                let mx = ((lparam.0 & 0xFFFF) as i16 as f32) / sc;
                let my = (((lparam.0 >> 16) & 0xFFFF) as i16 as f32) / sc;
                if let Some(cmd) = st
                    .hits
                    .iter()
                    .rev()
                    .find(|(_, rc)| rc.contains(mx, my))
                    .map(|(id, _)| id.clone())
                {
                    match cmd.as_str() {
                        "close" | "cancel" => st.done = true,
                        "ok" => {
                            if collect_wol_edit_and_validate(st) {
                                st.done = true;
                            } else {
                                let _ = InvalidateRect(hwnd, None, false);
                            }
                        }
                        "sched_toggle" => {
                            st.sched_enabled = !st.sched_enabled;
                            let _ = InvalidateRect(hwnd, None, false);
                        }
                        other if other.starts_with("mode_") => {
                            st.mode = other[5..].to_string();
                            let _ = InvalidateRect(hwnd, None, false);
                        }
                        other if other.starts_with("rep_") => {
                            st.sched_repeat = other[4..].to_string();
                            let _ = InvalidateRect(hwnd, None, false);
                        }
                        _ => {}
                    }
                    return LRESULT(0);
                }
                if my < 44.0 {
                    let mut wrc = windows::Win32::Foundation::RECT::default();
                    let _ = GetWindowRect(hwnd, &mut wrc);
                    let mut pt = windows::Win32::Foundation::POINT::default();
                    let _ = GetCursorPos(&mut pt);
                    st.dragging = Some((pt.x, pt.y, wrc.left, wrc.top));
                    SetCapture(hwnd);
                }
                return LRESULT(0);
            }
            WM_LBUTTONUP => {
                if st.dragging.take().is_some() {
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
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

// --- 2. LAN Discovered Devices Picker ---

struct LanPickerState {
    hwnd: HWND,
    surface: Option<crate::d2d::HwndSurface>,
    pal: do_core::palette::Palette,
    devices: Vec<do_services::wol::LanDiscoveredDevice>,
    checked: Vec<bool>,
    exists_flags: Vec<bool>,
    scroll_y: f32,
    max_scroll: f32,
    hover_id: String,
    hits: Vec<(String, crate::overlay_widgets::RectF)>,
    dragging: Option<(i32, i32, i32, i32)>,
    accepted: bool,
    done: bool,
}

pub fn pick_lan_discovered_devices(
    devices: &[do_services::wol::LanDiscoveredDevice],
    existing_macs: &[String],
) -> Vec<do_services::wol::LanDiscoveredDevice> {
    use crate::d2d::{effective_scale, global_palette, HwndSurface};
    use windows::Win32::Graphics::Dwm::{
        DwmSetWindowAttribute, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
    };
    use windows::Win32::Graphics::Gdi::InvalidateRect;
    use windows::Win32::UI::WindowsAndMessaging::{
        GetClientRect, LoadCursorW, MoveWindow, IDC_ARROW, WS_EX_TOOLWINDOW,
    };

    let exist_upper: std::collections::HashSet<String> = existing_macs
        .iter()
        .map(|m| m.trim().to_ascii_uppercase())
        .collect();
    let exists_flags: Vec<bool> = devices
        .iter()
        .map(|d| exist_upper.contains(&d.mac.to_ascii_uppercase()))
        .collect();

    unsafe {
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let cls = to_wide("DesktopOrganizerLanPickerD2DDlg");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(lan_picker_wnd_proc),
            hInstance: hinst.into(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: PCWSTR(cls.as_ptr()),
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);

        let pal = global_palette();
        let width_dip = 560.0f32;
        let height_dip = 440.0f32;
        let (sw, sh) = screen_size();
        let init_sc = (do_core::native::dpi_scale() as f32) * crate::d2d::global_font_scale();
        let w = ((width_dip * init_sc).round() as i32).min(sw - 32);
        let h = ((height_dip * init_sc).round() as i32).min(sh - 32);

        let mut st = Box::new(LanPickerState {
            hwnd: HWND::default(),
            surface: None,
            pal,
            devices: devices.to_vec(),
            checked: vec![false; devices.len()],
            exists_flags,
            scroll_y: 0.0,
            max_scroll: 0.0,
            hover_id: String::new(),
            hits: Vec::new(),
            dragging: None,
            accepted: false,
            done: false,
        });
        let st_ptr = &mut *st as *mut LanPickerState;
        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            PCWSTR(cls.as_ptr()),
            PCWSTR(to_wide(tr("局域网设备扫描结果", "LAN Discovery Results")).as_ptr()),
            WS_POPUP,
            (sw - w) / 2,
            (sh - h) / 2,
            w,
            h,
            HWND::default(),
            HMENU::default(),
            hinst,
            None,
        )
        .ok();
        let Some(hwnd) = hwnd else { return Vec::new() };
        st.hwnd = hwnd;
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, st_ptr as isize);

        let round_pref: u32 = DWMWCP_ROUND.0 as u32;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &round_pref as *const u32 as *const _,
            std::mem::size_of::<u32>() as u32,
        );
        let sc = effective_scale(hwnd).max(0.5);
        let rw = ((width_dip * sc).round() as i32).min(sw - 32);
        let rh = ((height_dip * sc).round() as i32).min(sh - 32);
        if rw != w || rh != h {
            let _ = MoveWindow(hwnd, (sw - rw) / 2, (sh - rh) / 2, rw, rh, false);
        }
        let mut crc = windows::Win32::Foundation::RECT::default();
        let _ = GetClientRect(hwnd, &mut crc);
        st.surface = HwndSurface::new(hwnd, crc.right.max(1) as u32, crc.bottom.max(1) as u32).ok();

        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = InvalidateRect(hwnd, None, false);
        try_force_foreground(hwnd);

        let mut msg = MSG::default();
        while !st.done && GetMessageW(&mut msg, HWND::default(), 0, 0).as_bool() {
            if msg.message == WM_KEYDOWN && msg.wParam.0 == 0x1B {
                st.done = true;
                break;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        st.surface = None;
        let _ = DestroyWindow(hwnd);
        if st.accepted {
            st.devices
                .into_iter()
                .zip(st.checked)
                .filter_map(|(d, c)| if c { Some(d) } else { None })
                .collect()
        } else {
            Vec::new()
        }
    }
}

fn paint_lan_picker_dialog(st: &mut LanPickerState) {
    use crate::d2d::{effective_scale, FontWeight, Painter, TextAlign};
    use crate::overlay_widgets::RectF;
    use do_core::palette::Rgba;
    use windows::Win32::UI::WindowsAndMessaging::GetClientRect;

    let sc = effective_scale(st.hwnd).max(0.5);
    let mut crc = windows::Win32::Foundation::RECT::default();
    unsafe { let _ = GetClientRect(st.hwnd, &mut crc); }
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

    p.stroke_rounded_rect(0.5, 0.5, w - 1.0, h - 1.0, 12.0, pal.panel_border, 1.2, false);
    p.fill_rounded_rect(20.0, 14.0, 4.0, 18.0, 2.0, pal.accent);
    p.draw_text(
        &format!("{}（{}）", tr("局域网发现设备", "Discovered LAN Devices"), st.devices.len()),
        32.0,
        10.0,
        w - 160.0,
        26.0,
        14.5,
        FontWeight::SemiBold,
        pal.text,
        TextAlign::Left,
        true,
        false,
    );
    let close_rc = RectF::new(w - 40.0, 9.0, 28.0, 28.0);
    p.draw_text("×", close_rc.x, close_rc.y - 1.0, close_rc.w, close_rc.h, 16.0, FontWeight::Normal, pal.text_sub, TextAlign::Center, true, false);
    st.hits.push(("close".to_string(), close_rc));
    p.draw_line(20.0, 44.0, w - 20.0, 44.0, pal.divider.with_alpha(90), 1.0);

    p.draw_text(
        tr("勾选需要导入的局域网设备，导入后可在设备列表中修改名称或切换为中继模式。", "Select discovered devices to import into your Wake-on-LAN list."),
        20.0,
        52.0,
        w - 135.0,
        22.0,
        11.0,
        FontWeight::Normal,
        pal.text_sub,
        TextAlign::Left,
        true,
        false,
    );
    let sel_new_rc = RectF::new(w - 20.0 - 98.0, 50.0, 98.0, 24.0);
    draw_d2d_chip(&p, &pal, sel_new_rc, tr("全选未添加", "Select New"), false, st.hover_id == "sel_new");
    st.hits.push(("sel_new".to_string(), sel_new_rc));

    let lrc = RectF::new(20.0, 82.0, w - 40.0, h - 142.0);
    p.fill_rounded_rect(lrc.x, lrc.y, lrc.w, lrc.h, 8.0, pal.panel_sub);
    p.stroke_rounded_rect(lrc.x, lrc.y, lrc.w, lrc.h, 8.0, pal.panel_border, 1.0, false);

    let row_h = 40.0f32;
    let gap = 4.0f32;
    let step = row_h + gap;
    let content_h = if st.devices.is_empty() { 0.0 } else { st.devices.len() as f32 * step - gap + 12.0 };
    st.max_scroll = (content_h - lrc.h).max(0.0);
    st.scroll_y = st.scroll_y.clamp(0.0, st.max_scroll);
    let inner_w = lrc.w - 16.0 - if st.max_scroll > 1.0 { 8.0 } else { 0.0 };

    if st.devices.is_empty() {
        p.draw_text(
            tr("未扫描到可用局域网设备（请确认目标设备当前在线且与本机在同一网段）", "No active LAN devices discovered in the current subnet."),
            lrc.x + 20.0,
            lrc.y + lrc.h * 0.42,
            lrc.w - 40.0,
            40.0,
            12.0,
            FontWeight::Normal,
            pal.text_sub,
            TextAlign::Center,
            false,
            true,
        );
    } else {
        p.push_clip(lrc.x + 1.0, lrc.y + 1.0, lrc.w - 2.0, lrc.h - 2.0);
        for (i, d) in st.devices.iter().enumerate() {
            let ry = lrc.y + 6.0 + (i as f32) * step - st.scroll_y;
            if ry + row_h < lrc.y || ry > lrc.y + lrc.h {
                continue;
            }
            let rrc = RectF::new(lrc.x + 8.0, ry, inner_w, row_h);
            let chk = st.checked[i];
            let exists = st.exists_flags[i];
            let id = format!("row_{i}");
            if chk {
                p.fill_rounded_rect(rrc.x, rrc.y, rrc.w, rrc.h, 6.0, pal.accent.with_alpha(30));
            } else if st.hover_id == id {
                p.fill_rounded_rect(rrc.x, rrc.y, rrc.w, rrc.h, 6.0, pal.accent.with_alpha(16));
            }
            let cbox = RectF::new(rrc.x + 10.0, rrc.y + 12.0, 16.0, 16.0);
            p.fill_rounded_rect(cbox.x, cbox.y, 16.0, 16.0, 4.0, if chk { pal.accent } else { pal.panel_bg });
            p.stroke_rounded_rect(cbox.x, cbox.y, 16.0, 16.0, 4.0, if chk { pal.accent } else { pal.panel_border }, 1.2, false);
            if chk {
                p.draw_text("✓", cbox.x, cbox.y - 1.0, 16.0, 16.0, 11.0, FontWeight::Bold, Rgba::rgb(255, 255, 255), TextAlign::Center, true, false);
            }
            p.draw_text(&d.ip, rrc.x + 36.0, rrc.y + 4.0, 160.0, 18.0, 12.0, FontWeight::SemiBold, pal.text, TextAlign::Left, true, false);
            p.draw_text(&format!("MAC: {}  ·  {}: {}", d.mac, tr("广播", "Bcast"), d.subnet_broadcast), rrc.x + 36.0, rrc.y + 21.0, rrc.w - 110.0, 15.0, 10.0, FontWeight::Normal, pal.text_sub, TextAlign::Left, true, false);
            if exists {
                p.fill_rounded_rect(rrc.x + rrc.w - 64.0, rrc.y + 10.0, 56.0, 20.0, 4.0, pal.panel_border.with_alpha(120));
                p.draw_text(tr("已存在", "Added"), rrc.x + rrc.w - 64.0, rrc.y + 10.0, 56.0, 20.0, 9.5, FontWeight::Normal, pal.text_sub, TextAlign::Center, true, false);
            }
            let vt = rrc.y.max(lrc.y);
            let vb = (rrc.y + rrc.h).min(lrc.y + lrc.h);
            if vb > vt {
                st.hits.push((id, RectF::new(rrc.x, vt, rrc.w, vb - vt)));
            }
        }
        p.pop_clip();
    }

    let sel_cnt = st.checked.iter().filter(|&&c| c).count();
    let btn_y = h - 46.0;
    let ok_rc = RectF::new(w - 20.0 - 126.0, btn_y, 126.0, 34.0);
    let cancel_rc = RectF::new(ok_rc.x - 10.0 - 76.0, btn_y, 76.0, 34.0);
    draw_d2d_chip(&p, &pal, cancel_rc, tr("取消", "Cancel"), false, st.hover_id == "cancel");
    let ok_bg = if sel_cnt == 0 {
        pal.panel_border.with_alpha(110)
    } else if st.hover_id == "ok" {
        pal.accent.with_alpha(230)
    } else {
        pal.accent
    };
    p.fill_rounded_rect(ok_rc.x, ok_rc.y, ok_rc.w, ok_rc.h, 7.0, ok_bg);
    p.draw_text(
        &format!("{} ({sel_cnt})", tr("导入选中", "Import")),
        ok_rc.x,
        ok_rc.y,
        ok_rc.w,
        ok_rc.h,
        12.0,
        FontWeight::SemiBold,
        if sel_cnt > 0 { Rgba::rgb(255, 255, 255) } else { pal.text_sub },
        TextAlign::Center,
        true,
        false,
    );
    st.hits.push(("cancel".to_string(), cancel_rc));
    st.hits.push(("ok".to_string(), ok_rc));

    let _ = surf.end_draw();
    st.surface = Some(surf);
}

unsafe extern "system" fn lan_picker_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    use windows::Win32::Graphics::Gdi::{BeginPaint, EndPaint, InvalidateRect, PAINTSTRUCT};
    use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture};
    use windows::Win32::UI::WindowsAndMessaging::{
        GetCursorPos, GetWindowRect, LoadCursorW, SetCursor, IDC_HAND, WM_ERASEBKGND,
        WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_PAINT, WM_SETCURSOR,
    };

    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut LanPickerState;
    if !ptr.is_null() {
        let st = &mut *ptr;
        match msg {
            WM_ERASEBKGND => return LRESULT(1),
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let _ = BeginPaint(hwnd, &mut ps);
                paint_lan_picker_dialog(st);
                let _ = EndPaint(hwnd, &ps);
                return LRESULT(0);
            }
            WM_SETCURSOR => {
                if (lparam.0 & 0xFFFF) == 1 && !st.hover_id.is_empty() {
                    if let Ok(cur) = LoadCursorW(None, IDC_HAND) {
                        SetCursor(cur);
                        return LRESULT(1);
                    }
                }
            }
            WM_MOUSEWHEEL => {
                let delta = ((wparam.0 >> 16) as i16) as f32 / 120.0;
                st.scroll_y = (st.scroll_y - delta * 56.0).clamp(0.0, st.max_scroll);
                let _ = InvalidateRect(hwnd, None, false);
                return LRESULT(0);
            }
            WM_MOUSEMOVE => {
                let sc = crate::d2d::effective_scale(hwnd).max(0.5);
                let mx = ((lparam.0 & 0xFFFF) as i16 as f32) / sc;
                let my = (((lparam.0 >> 16) & 0xFFFF) as i16 as f32) / sc;
                if let Some((sx, sy, wl, wt)) = st.dragging {
                    let mut pt = windows::Win32::Foundation::POINT::default();
                    let _ = GetCursorPos(&mut pt);
                    let _ = SetWindowPos(hwnd, HWND::default(), wl + (pt.x - sx), wt + (pt.y - sy), 0, 0, SWP_NOSIZE | SWP_NOACTIVATE | windows::Win32::UI::WindowsAndMessaging::SWP_NOZORDER);
                    return LRESULT(0);
                }
                let next = st.hits.iter().rev().find(|(_, rc)| rc.contains(mx, my)).map(|(id, _)| id.clone()).unwrap_or_default();
                if next != st.hover_id {
                    st.hover_id = next;
                    let _ = InvalidateRect(hwnd, None, false);
                }
                return LRESULT(0);
            }
            WM_LBUTTONDOWN => {
                let sc = crate::d2d::effective_scale(hwnd).max(0.5);
                let mx = ((lparam.0 & 0xFFFF) as i16 as f32) / sc;
                let my = (((lparam.0 >> 16) & 0xFFFF) as i16 as f32) / sc;
                if let Some(cmd) = st.hits.iter().rev().find(|(_, rc)| rc.contains(mx, my)).map(|(id, _)| id.clone()) {
                    match cmd.as_str() {
                        "close" | "cancel" => st.done = true,
                        "ok" => {
                            if st.checked.iter().any(|&c| c) {
                                st.accepted = true;
                                st.done = true;
                            }
                        }
                        "sel_new" => {
                            for i in 0..st.checked.len() {
                                st.checked[i] = !st.exists_flags[i];
                            }
                            let _ = InvalidateRect(hwnd, None, false);
                        }
                        other if other.starts_with("row_") => {
                            if let Ok(idx) = other[4..].parse::<usize>() {
                                if idx < st.checked.len() {
                                    st.checked[idx] = !st.checked[idx];
                                    let _ = InvalidateRect(hwnd, None, false);
                                }
                            }
                        }
                        _ => {}
                    }
                    return LRESULT(0);
                }
                if my < 44.0 {
                    let mut wrc = windows::Win32::Foundation::RECT::default();
                    let _ = GetWindowRect(hwnd, &mut wrc);
                    let mut pt = windows::Win32::Foundation::POINT::default();
                    let _ = GetCursorPos(&mut pt);
                    st.dragging = Some((pt.x, pt.y, wrc.left, wrc.top));
                    SetCapture(hwnd);
                }
                return LRESULT(0);
            }
            WM_LBUTTONUP => {
                if st.dragging.take().is_some() {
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
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

// --- 3. Relay Configuration Dialog (server / da_relay / ssh / webhook) ---

struct WolRelayEditState {
    hwnd: HWND,
    surface: Option<crate::d2d::HwndSurface>,
    pal: do_core::palette::Palette,
    edit_brush: windows::Win32::Graphics::Gdi::HBRUSH,
    kind: String,
    title: String,
    hint: String,
    labels: Vec<String>,
    rects: Vec<crate::overlay_widgets::RectF>,
    edits: Vec<HWND>,
    webhook_method: String,
    hover_id: String,
    hits: Vec<(String, crate::overlay_widgets::RectF)>,
    dragging: Option<(i32, i32, i32, i32)>,
    saved: bool,
    done: bool,
}

pub fn edit_wol_relay_config(kind: &str, cfg: &mut do_core::config::WolCfg) -> bool {
    use crate::d2d::{effective_scale, global_palette, HwndSurface};
    use crate::overlay_widgets::RectF;
    use windows::Win32::Graphics::Dwm::{
        DwmSetWindowAttribute, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
    };
    use windows::Win32::Graphics::Gdi::{CreateSolidBrush, InvalidateRect};
    use windows::Win32::UI::WindowsAndMessaging::{
        GetClientRect, LoadCursorW, MoveWindow, IDC_ARROW, WS_CLIPCHILDREN, WS_EX_TOOLWINDOW,
    };

    let (title, hint, fields, h_dip): (&str, &str, Vec<(&str, String, &str, bool)>, f32) = match kind {
        "server" => (
            tr("配置本机唤醒中继服务", "Local WoL Relay Server"),
            tr("在目标局域网的在线电脑开启本服务后，外网可通过 Tailscale IP（如 http://100.x.y.z:19527）中继唤醒。", "Run on an always-on PC in your target LAN to accept Tailscale relay wake requests."),
            vec![
                (tr("监听地址（推荐 0.0.0.0）", "Bind Address"), cfg.relay_server.bind_addr.clone(), "0.0.0.0", false),
                (tr("监听端口（默认 19527）", "Port"), cfg.relay_server.port.to_string(), "19527", false),
                (tr("共享密钥 Token（必设，防未授权唤醒）", "Shared Token (required)"), cfg.relay_server.token.clone(), tr("留空则自动生成", "Auto-generated if empty"), false),
            ],
            318.0,
        ),
        "da_relay" => (
            tr("配置桌面助手远程中继（Tailscale）", "Remote Desktop Assistant Relay"),
            tr("填写目标局域网中已开启中继服务的电脑 Tailscale IP 与密钥（会自动绕过系统代理直连）。", "Connects directly (bypassing system proxy) to a remote Desktop Assistant relay."),
            vec![
                (tr("远程中继地址", "Relay Base URL"), cfg.da_relay_url.clone(), "http://100.x.y.z:19527", false),
                (tr("共享密钥 Token", "Shared Token"), cfg.da_relay_token.clone(), tr("与对端中继服务保持一致", "Must match server token"), false),
            ],
            262.0,
        ),
        "ssh" => (
            tr("配置 SSH 中继（群晖 NAS / Linux / OpenWrt）", "SSH Relay Settings"),
            tr("支持占位符：{mac} {mac_dash} {mac_plain} {broadcast} {port}。需配置免密 SSH 私钥。", "Placeholders: {mac} {mac_dash} {mac_plain} {broadcast} {port}. Requires key-based SSH."),
            vec![
                (tr("SSH 主机（如 admin@100.x.y.z 或 ssh 别名）", "SSH Target"), cfg.ssh_host.clone(), "admin@100.x.y.z", false),
                (tr("SSH 端口", "SSH Port"), cfg.ssh_port.to_string(), "22", false),
                (tr("私钥路径（可选，留空使用系统默认）", "Identity Key Path (optional)"), cfg.ssh_key_path.clone(), r"C:\Users\you\.ssh\id_ed25519", false),
                (tr("唤醒命令模板", "Command Template"), cfg.ssh_cmd_template.clone(), "synonet --wake {mac}", true),
            ],
            408.0,
        ),
        _ => (
            tr("配置 HTTP Webhook 中继", "HTTP Webhook Relay"),
            tr("支持占位符：{mac} {mac_dash} {mac_plain} {broadcast} {port}，适合对接 Home Assistant / 路由器。", "Placeholders: {mac} {mac_dash} {mac_plain} {broadcast} {port}."),
            vec![
                (tr("Webhook URL", "Webhook URL"), cfg.webhook_url.clone(), "http://192.168.88.1/api/wol?mac={mac}", false),
                (tr("自定义请求头（每行一条 Key: Value）", "Headers (one Key: Value per line)"), cfg.webhook_header.clone(), "Authorization: Bearer token", true),
                (tr("POST 请求体模板", "Request Body Template"), cfg.webhook_body.clone(), r#"{"mac":"{mac}"}"#, true),
            ],
            412.0,
        ),
    };

    unsafe {
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let cls = to_wide("DesktopOrganizerWolRelayD2DDlg");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wol_relay_wnd_proc),
            hInstance: hinst.into(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: PCWSTR(cls.as_ptr()),
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);

        let pal = global_palette();
        let width_dip = 540.0f32;
        let (sw, sh) = screen_size();
        let init_sc = (do_core::native::dpi_scale() as f32) * crate::d2d::global_font_scale();
        let w = ((width_dip * init_sc).round() as i32).min(sw - 32);
        let h = ((h_dip * init_sc).round() as i32).min(sh - 32);
        let edit_brush =
            CreateSolidBrush(windows::Win32::Foundation::COLORREF(pal.panel_sub.to_colorref()));

        let mut st = Box::new(WolRelayEditState {
            hwnd: HWND::default(),
            surface: None,
            pal,
            edit_brush,
            kind: kind.to_string(),
            title: title.to_string(),
            hint: hint.to_string(),
            labels: Vec::new(),
            rects: Vec::new(),
            edits: Vec::new(),
            webhook_method: cfg.webhook_method.clone(),
            hover_id: String::new(),
            hits: Vec::new(),
            dragging: None,
            saved: false,
            done: false,
        });
        let st_ptr = &mut *st as *mut WolRelayEditState;
        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            PCWSTR(cls.as_ptr()),
            PCWSTR(to_wide(title).as_ptr()),
            WS_POPUP | WS_CLIPCHILDREN,
            (sw - w) / 2,
            (sh - h) / 2,
            w,
            h,
            HWND::default(),
            HMENU::default(),
            hinst,
            None,
        )
        .ok();
        let Some(hwnd) = hwnd else { return false };
        st.hwnd = hwnd;
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, st_ptr as isize);
        let round_pref: u32 = DWMWCP_ROUND.0 as u32;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &round_pref as *const u32 as *const _,
            std::mem::size_of::<u32>() as u32,
        );
        let sc = effective_scale(hwnd).max(0.5);
        let rw = ((width_dip * sc).round() as i32).min(sw - 32);
        let rh = ((h_dip * sc).round() as i32).min(sh - 32);
        if rw != w || rh != h {
            let _ = MoveWindow(hwnd, (sw - rw) / 2, (sh - rh) / 2, rw, rh, false);
        }
        let mut crc = windows::Win32::Foundation::RECT::default();
        let _ = GetClientRect(hwnd, &mut crc);
        st.surface = HwndSurface::new(hwnd, crc.right.max(1) as u32, crc.bottom.max(1) as u32).ok();

        let cw = (crc.right as f32) / sc;
        let font = create_ui_font((12.5 * sc).round() as i32, false);
        let mut fy = 104.0f32;
        for (i, (lbl, val, cue, multi)) in fields.iter().enumerate() {
            let fh = if *multi { 62.0 } else { 32.0 };
            let fw = if kind == "server" && i == 2 {
                cw - 40.0 - 94.0
            } else if kind == "webhook" && i == 0 {
                cw - 40.0 - 94.0
            } else {
                cw - 40.0
            };
            let rc = RectF::new(20.0, fy, fw, fh);
            st.labels.push((*lbl).to_string());
            st.rects.push(rc);
            let e = create_d2d_edit(hwnd, 400 + i, val, cue, rc, sc, font, *multi);
            st.edits.push(e);
            fy += fh + 26.0;
        }

        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = InvalidateRect(hwnd, None, false);
        try_force_foreground(hwnd);
        if let Some(f0) = st.edits.first() {
            let _ = SetFocus(*f0);
        }

        let mut msg = MSG::default();
        while !st.done && GetMessageW(&mut msg, HWND::default(), 0, 0).as_bool() {
            if msg.message == WM_KEYDOWN && msg.wParam.0 == 0x1B {
                st.done = true;
                break;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        if st.saved {
            match kind {
                "server" => {
                    cfg.relay_server.bind_addr = get_edit_text(st.edits[0]).trim().to_string();
                    if cfg.relay_server.bind_addr.is_empty() {
                        cfg.relay_server.bind_addr = "0.0.0.0".to_string();
                    }
                    cfg.relay_server.port = get_edit_text(st.edits[1])
                        .trim()
                        .parse::<u16>()
                        .unwrap_or(19527)
                        .clamp(1024, 65535);
                    let tok = get_edit_text(st.edits[2]).trim().to_string();
                    cfg.relay_server.token = if tok.is_empty() {
                        do_services::wol::generate_relay_token()
                    } else {
                        tok
                    };
                }
                "da_relay" => {
                    cfg.da_relay_url = get_edit_text(st.edits[0]).trim().to_string();
                    cfg.da_relay_token = get_edit_text(st.edits[1]).trim().to_string();
                }
                "ssh" => {
                    cfg.ssh_host = get_edit_text(st.edits[0]).trim().to_string();
                    cfg.ssh_port = get_edit_text(st.edits[1])
                        .trim()
                        .parse::<u16>()
                        .unwrap_or(22)
                        .max(1);
                    cfg.ssh_key_path = get_edit_text(st.edits[2]).trim().to_string();
                    cfg.ssh_cmd_template = get_edit_text(st.edits[3]).trim().to_string();
                }
                _ => {
                    cfg.webhook_url = get_edit_text(st.edits[0]).trim().to_string();
                    cfg.webhook_method = st.webhook_method.clone();
                    cfg.webhook_header = get_edit_text(st.edits[1]).trim().to_string();
                    cfg.webhook_body = get_edit_text(st.edits[2]).trim().to_string();
                }
            }
        }
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        st.surface = None;
        let _ = DestroyWindow(hwnd);
        let _ = DeleteObject(font);
        let _ = DeleteObject(st.edit_brush);
        st.saved
    }
}

fn paint_wol_relay_dialog(st: &mut WolRelayEditState) {
    use crate::d2d::{effective_scale, FontWeight, Painter, TextAlign};
    use crate::overlay_widgets::RectF;
    use do_core::palette::Rgba;
    use windows::Win32::UI::WindowsAndMessaging::GetClientRect;

    let sc = effective_scale(st.hwnd).max(0.5);
    let mut crc = windows::Win32::Foundation::RECT::default();
    unsafe { let _ = GetClientRect(st.hwnd, &mut crc); }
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

    p.stroke_rounded_rect(0.5, 0.5, w - 1.0, h - 1.0, 12.0, pal.panel_border, 1.2, false);
    p.fill_rounded_rect(20.0, 14.0, 4.0, 18.0, 2.0, pal.accent);
    p.draw_text(&st.title, 32.0, 10.0, w - 84.0, 26.0, 14.0, FontWeight::SemiBold, pal.text, TextAlign::Left, true, false);
    let close_rc = RectF::new(w - 40.0, 9.0, 28.0, 28.0);
    p.draw_text("×", close_rc.x, close_rc.y - 1.0, close_rc.w, close_rc.h, 16.0, FontWeight::Normal, pal.text_sub, TextAlign::Center, true, false);
    st.hits.push(("close".to_string(), close_rc));
    p.draw_line(20.0, 44.0, w - 20.0, 44.0, pal.divider.with_alpha(90), 1.0);
    p.draw_text(&st.hint, 20.0, 50.0, w - 40.0, 30.0, 10.5, FontWeight::Normal, pal.text_sub, TextAlign::Left, false, true);

    for (i, rc) in st.rects.iter().enumerate() {
        p.draw_text(&st.labels[i], rc.x, rc.y - 18.0, rc.w, 16.0, 10.5, FontWeight::Normal, pal.text_sub, TextAlign::Left, true, false);
        draw_d2d_input_frame(&p, &pal, *rc);
        if st.kind == "server" && i == 2 {
            let gen_rc = RectF::new(rc.x + rc.w + 8.0, rc.y, 86.0, rc.h);
            draw_d2d_chip(&p, &pal, gen_rc, tr("随机生成", "Generate"), false, st.hover_id == "gen_tok");
            st.hits.push(("gen_tok".to_string(), gen_rc));
        }
        if st.kind == "webhook" && i == 0 {
            let m_rc = RectF::new(rc.x + rc.w + 8.0, rc.y, 86.0, rc.h);
            draw_d2d_chip(&p, &pal, m_rc, &format!("{} ▾", st.webhook_method), false, st.hover_id == "wh_method");
            st.hits.push(("wh_method".to_string(), m_rc));
        }
    }

    let btn_y = h - 46.0;
    let ok_rc = RectF::new(w - 20.0 - 86.0, btn_y, 86.0, 34.0);
    let cancel_rc = RectF::new(ok_rc.x - 10.0 - 76.0, btn_y, 76.0, 34.0);
    draw_d2d_chip(&p, &pal, cancel_rc, tr("取消", "Cancel"), false, st.hover_id == "cancel");
    p.fill_rounded_rect(ok_rc.x, ok_rc.y, ok_rc.w, ok_rc.h, 7.0, if st.hover_id == "ok" { pal.accent.with_alpha(230) } else { pal.accent });
    p.draw_text(tr("确定", "OK"), ok_rc.x, ok_rc.y, ok_rc.w, ok_rc.h, 12.0, FontWeight::SemiBold, Rgba::rgb(255, 255, 255), TextAlign::Center, true, false);
    st.hits.push(("cancel".to_string(), cancel_rc));
    st.hits.push(("ok".to_string(), ok_rc));

    let _ = surf.end_draw();
    st.surface = Some(surf);
}

unsafe extern "system" fn wol_relay_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    use windows::Win32::Graphics::Gdi::{
        BeginPaint, EndPaint, InvalidateRect, SetBkColor, SetTextColor, HDC, PAINTSTRUCT,
    };
    use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture};
    use windows::Win32::UI::WindowsAndMessaging::{
        GetCursorPos, GetWindowRect, LoadCursorW, SetCursor, IDC_HAND, WM_CTLCOLOREDIT,
        WM_ERASEBKGND, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_PAINT, WM_SETCURSOR,
    };

    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WolRelayEditState;
    if !ptr.is_null() {
        let st = &mut *ptr;
        match msg {
            WM_ERASEBKGND => return LRESULT(1),
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let _ = BeginPaint(hwnd, &mut ps);
                paint_wol_relay_dialog(st);
                let _ = EndPaint(hwnd, &ps);
                return LRESULT(0);
            }
            WM_CTLCOLOREDIT => {
                let hdc = HDC(wparam.0 as *mut _);
                SetTextColor(hdc, windows::Win32::Foundation::COLORREF(st.pal.text.to_colorref()));
                SetBkColor(hdc, windows::Win32::Foundation::COLORREF(st.pal.panel_sub.to_colorref()));
                return LRESULT(st.edit_brush.0 as isize);
            }
            WM_SETCURSOR => {
                if (lparam.0 & 0xFFFF) == 1 && !st.hover_id.is_empty() {
                    if let Ok(cur) = LoadCursorW(None, IDC_HAND) {
                        SetCursor(cur);
                        return LRESULT(1);
                    }
                }
            }
            WM_MOUSEMOVE => {
                let sc = crate::d2d::effective_scale(hwnd).max(0.5);
                let mx = ((lparam.0 & 0xFFFF) as i16 as f32) / sc;
                let my = (((lparam.0 >> 16) & 0xFFFF) as i16 as f32) / sc;
                if let Some((sx, sy, wl, wt)) = st.dragging {
                    let mut pt = windows::Win32::Foundation::POINT::default();
                    let _ = GetCursorPos(&mut pt);
                    let _ = SetWindowPos(hwnd, HWND::default(), wl + (pt.x - sx), wt + (pt.y - sy), 0, 0, SWP_NOSIZE | SWP_NOACTIVATE | windows::Win32::UI::WindowsAndMessaging::SWP_NOZORDER);
                    return LRESULT(0);
                }
                let next = st.hits.iter().rev().find(|(_, rc)| rc.contains(mx, my)).map(|(id, _)| id.clone()).unwrap_or_default();
                if next != st.hover_id {
                    st.hover_id = next;
                    let _ = InvalidateRect(hwnd, None, false);
                }
                return LRESULT(0);
            }
            WM_LBUTTONDOWN => {
                let sc = crate::d2d::effective_scale(hwnd).max(0.5);
                let mx = ((lparam.0 & 0xFFFF) as i16 as f32) / sc;
                let my = (((lparam.0 >> 16) & 0xFFFF) as i16 as f32) / sc;
                if let Some(cmd) = st.hits.iter().rev().find(|(_, rc)| rc.contains(mx, my)).map(|(id, _)| id.clone()) {
                    match cmd.as_str() {
                        "close" | "cancel" => st.done = true,
                        "ok" => {
                            st.saved = true;
                            st.done = true;
                        }
                        "gen_tok" => {
                            if let Some(e) = st.edits.get(2) {
                                set_edit_text(*e, &do_services::wol::generate_relay_token());
                            }
                        }
                        "wh_method" => {
                            st.webhook_method = if st.webhook_method == "POST" {
                                "GET".to_string()
                            } else {
                                "POST".to_string()
                            };
                            let _ = InvalidateRect(hwnd, None, false);
                        }
                        _ => {}
                    }
                    return LRESULT(0);
                }
                if my < 44.0 {
                    let mut wrc = windows::Win32::Foundation::RECT::default();
                    let _ = GetWindowRect(hwnd, &mut wrc);
                    let mut pt = windows::Win32::Foundation::POINT::default();
                    let _ = GetCursorPos(&mut pt);
                    st.dragging = Some((pt.x, pt.y, wrc.left, wrc.top));
                    SetCapture(hwnd);
                }
                return LRESULT(0);
            }
            WM_LBUTTONUP => {
                if st.dragging.take().is_some() {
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
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}
