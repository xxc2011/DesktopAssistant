use crate::diag;
use once_cell::sync::Lazy;
use parking_lot::Mutex;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};
use windows::core::{implement, Interface, GUID, HRESULT, PCWSTR};
use windows::Win32::Foundation::{
    CloseHandle, BOOL, DRAGDROP_S_CANCEL, DRAGDROP_S_DROP, DRAGDROP_S_USEDEFAULTCURSORS,
    DV_E_FORMATETC, E_NOTIMPL, HANDLE, HGLOBAL, HWND, LPARAM, LRESULT, POINT, RECT, S_OK, WPARAM,
};
use windows::Win32::Graphics::Dwm::{
    DwmGetWindowAttribute, DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS,
};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, MonitorFromPoint, MonitorFromWindow, HDC, HMONITOR,
    MONITORINFO, MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTOPRIMARY,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FindClose, FindFirstFileW, ReadDirectoryChangesW, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_LIST_DIRECTORY, FILE_NOTIFY_CHANGE_DIR_NAME, FILE_NOTIFY_CHANGE_FILE_NAME,
    FILE_NOTIFY_CHANGE_LAST_WRITE, FILE_NOTIFY_CHANGE_SIZE, FILE_SHARE_DELETE, FILE_SHARE_READ,
    FILE_SHARE_WRITE, OPEN_EXISTING, WIN32_FIND_DATAW,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, IAdviseSink, IDataObject, IDataObject_Impl,
    IEnumFORMATETC, IEnumSTATDATA, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, DATADIR_GET,
    DVASPECT_CONTENT, FORMATETC, STGMEDIUM, TYMED_HGLOBAL,
};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, GetClipboardSequenceNumber,
    IsClipboardFormatAvailable, OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
};
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE, GMEM_ZEROINIT};
use windows::Win32::System::Ole::{
    DoDragDrop, IDropSource, IDropSource_Impl, OleFlushClipboard, OleGetClipboard, OleInitialize,
    OleSetClipboard, DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_LINK, DROPEFFECT_MOVE,
};
use windows::Win32::System::SystemServices::MODIFIERKEYS_FLAGS;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::ProcessStatus::EnumProcesses;
use windows::Win32::System::SystemInformation::GetTickCount;
use windows::Win32::System::Threading::{
    AttachThreadInput, GetCurrentProcessId, GetCurrentThreadId, OpenProcess,
    QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, GetDpiForSystem, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetDoubleClickTime, GetKeyState, GetLastInputInfo, IsWindowEnabled, ReleaseCapture, SendInput,
    SetFocus, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, LASTINPUTINFO,
    VIRTUAL_KEY,
};
use windows::Win32::UI::Input::{
    GetRawInputData, RegisterRawInputDevices, HRAWINPUT, RAWINPUT, RAWINPUTDEVICE, RAWINPUTHEADER,
    RIDEV_INPUTSINK, RID_INPUT,
};
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::{
    FileOperation, IContextMenu, IContextMenu2, IContextMenu3, IFileOperation, IShellFolder,
    IShellItem, SHBindToParent, SHChangeNotify, SHCreateItemFromParsingName, SHCreateStdEnumFmtEtc,
    SHFileOperationW, SHGetDesktopFolder, SHGetKnownFolderIDList, SHGetKnownFolderPath,
    SHOpenFolderAndSelectItems, SHParseDisplayName, ShellExecuteExW, ShellExecuteW, CMF_CANRENAME,
    CMF_EXPLORE, CMF_NORMAL, CMIC_MASK_PTINVOKE, CMINVOKECOMMANDINFOEX, DROPFILES,
    FOFX_ADDUNDORECORD, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOCONFIRMMKDIR, FO_DELETE,
    GCS_VERBA, GCS_VERBW, KF_FLAG_DEFAULT, SEE_MASK_IDLIST, SEE_MASK_INVOKEIDLIST,
    SHCNE_RENAMEITEM, SHCNF_PATHW, SHELLEXECUTEINFOW, SHFILEOPSTRUCTW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, AppendMenuW, BringWindowToTop, CallNextHookEx, CreatePopupMenu,
    CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow, DispatchMessageW, EnumWindows,
    FindWindowExW, FindWindowW, GetAncestor, GetClassNameW, GetCursorPos, GetForegroundWindow,
    GetGUIThreadInfo, GetLayeredWindowAttributes, GetMenuItemCount, GetMenuItemID, GetMessageW,
    GetParent, GetSystemMetrics, GetTopWindow, GetWindow, GetWindowLongW, GetWindowRect,
    GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId, InsertMenuW, IsIconic,
    IsWindow, IsWindowVisible, IsZoomed, PostMessageW, PostThreadMessageW, RegisterClassW,
    SetForegroundWindow, SetWindowPos, SetWindowsHookExW, ShowWindow, TrackPopupMenuEx,
    TranslateMessage, UnhookWindowsHookEx, WindowFromPoint, ASFW_ANY, GA_ROOT, GUITHREADINFO,
    GWL_EXSTYLE, GWL_STYLE, GW_HWNDNEXT, GW_HWNDPREV, HHOOK, HMENU, HWND_NOTOPMOST, HWND_TOP,
    HWND_TOPMOST, LAYERED_WINDOW_ATTRIBUTES_FLAGS, LWA_ALPHA, MF_BYPOSITION, MF_POPUP,
    MF_SEPARATOR, MF_STRING, MSG, MSLLHOOKSTRUCT, SM_CXDOUBLECLK, SM_CXSCREEN, SM_CXVIRTUALSCREEN,
    SM_CYDOUBLECLK, SM_CYSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SW_HIDE, SW_RESTORE, SW_SHOW, SW_SHOWNORMAL,
    TPM_RETURNCMD, TPM_RIGHTBUTTON, WH_MOUSE_LL, WM_CANCELMODE, WM_DRAWITEM, WM_INITMENUPOPUP,
    WM_LBUTTONDOWN, WM_MEASUREITEM, WM_MENUCHAR, WM_QUIT, WM_RBUTTONDOWN, WM_RBUTTONUP,
    WNDCLASSW, WS_CAPTION, WS_CHILD, WS_EX_LAYERED, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_EX_TRANSPARENT, WS_POPUP,
};

pub fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Returns the **live** effective DPI of the primary monitor (updates immediately if Windows
/// Display Scaling changes at runtime, unlike `GetDpiForSystem` which is frozen at process start).
pub fn get_system_dpi() -> u32 {
    unsafe {
        let hmon = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
        if !hmon.0.is_null() {
            let mut dx = 0u32;
            let mut dy = 0u32;
            if GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy).is_ok() && dx >= 72 {
                return dx;
            }
        }
        let d = GetDpiForSystem();
        if d == 0 {
            96
        } else {
            d
        }
    }
}

pub fn dpi_scale() -> f64 {
    (get_system_dpi() as f64) / 96.0
}

pub fn screen_size() -> (i32, i32) {
    unsafe {
        (
            GetSystemMetrics(SM_CXSCREEN).max(800),
            GetSystemMetrics(SM_CYSCREEN).max(600),
        )
    }
}

/// Returns `(x, y, width, height)` of the entire multi-monitor virtual desktop.
/// On a single monitor this equals `(0, 0, primary_w, primary_h)`.
pub fn virtual_screen_rect() -> (i32, i32, i32, i32) {
    unsafe {
        let vx = GetSystemMetrics(SM_XVIRTUALSCREEN);
        let vy = GetSystemMetrics(SM_YVIRTUALSCREEN);
        let vw = GetSystemMetrics(SM_CXVIRTUALSCREEN);
        let vh = GetSystemMetrics(SM_CYVIRTUALSCREEN);
        if vw >= 800 && vh >= 600 {
            (vx, vy, vw, vh)
        } else {
            let (sw, sh) = screen_size();
            (0, 0, sw, sh)
        }
    }
}

fn expand_win_env_vars(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '%' {
            let mut var = String::new();
            let mut closed = false;
            while let Some(&nc) = chars.peek() {
                chars.next();
                if nc == '%' {
                    closed = true;
                    break;
                }
                var.push(nc);
            }
            if closed && !var.is_empty() {
                if let Ok(val) = std::env::var(&var) {
                    out.push_str(&val);
                } else if let Some((_, val)) = std::env::vars()
                    .find(|(k, _)| k.eq_ignore_ascii_case(&var))
                {
                    out.push_str(&val);
                } else {
                    out.push('%');
                    out.push_str(&var);
                    out.push('%');
                }
            } else {
                out.push('%');
                out.push_str(&var);
                if closed {
                    out.push('%');
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// Reads a Windows Shell Folder path (e.g. `"Desktop"` from HKCU or `"Common Desktop"` from HKLM)
/// and expands `%USERPROFILE%` / `%PUBLIC%` etc., so moved desktops & OneDrive Desktop are detected.
pub fn read_shell_folder_path(hklm: bool, value_name: &str) -> Option<std::path::PathBuf> {
    use windows::Win32::System::Registry::{
        RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE,
        KEY_READ,
    };
    unsafe {
        let root = if hklm { HKEY_LOCAL_MACHINE } else { HKEY_CURRENT_USER };
        let sub = to_wide(r"Software\Microsoft\Windows\CurrentVersion\Explorer\User Shell Folders");
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(root, PCWSTR(sub.as_ptr()), 0, KEY_READ, &mut hkey).is_err() {
            return None;
        }
        let val_w = to_wide(value_name);
        let mut buf_bytes = vec![0u8; 1024];
        let mut cb = buf_bytes.len() as u32;
        let ok = RegQueryValueExW(
            hkey,
            PCWSTR(val_w.as_ptr()),
            None,
            None,
            Some(buf_bytes.as_mut_ptr()),
            Some(&mut cb),
        )
        .is_ok();
        let _ = RegCloseKey(hkey);
        if !ok || cb < 2 {
            return None;
        }
        let u16_len = (cb as usize) / 2;
        let raw_u16: Vec<u16> = buf_bytes[..u16_len * 2]
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        let end = raw_u16.iter().position(|&c| c == 0).unwrap_or(raw_u16.len());
        let raw_str = String::from_utf16_lossy(&raw_u16[..end]);
        let path_str = expand_win_env_vars(&raw_str);
        let trimmed = path_str.trim();
        if trimmed.is_empty() {
            return None;
        }
        let p = std::path::PathBuf::from(trimmed);
        if p.is_dir() {
            Some(p)
        } else {
            None
        }
    }
}

pub fn work_area() -> RECT {
    let mut out = RECT {
        left: 0,
        top: 0,
        right: 1920,
        bottom: 1040,
    };
    unsafe {
        let _ = windows::Win32::UI::WindowsAndMessaging::SystemParametersInfoW(
            windows::Win32::UI::WindowsAndMessaging::SPI_GETWORKAREA,
            0,
            Some(&mut out as *mut _ as *mut _),
            Default::default(),
        );
    }
    out
}

pub fn idle_time_ms() -> u64 {
    unsafe {
        let mut lii = LASTINPUTINFO {
            cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32,
            dwTime: 0,
        };
        if GetLastInputInfo(&mut lii).as_bool() {
            let now = GetTickCount();
            now.wrapping_sub(lii.dwTime) as u64
        } else {
            0
        }
    }
}

pub fn cursor_pos() -> POINT {
    let mut pt = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut pt);
    }
    pt
}

pub fn window_class_name(hwnd: HWND) -> String {
    if hwnd.0.is_null() {
        return String::new();
    }
    let mut buf = [0u16; 128];
    let len = unsafe { GetClassNameW(hwnd, &mut buf) };
    if len > 0 {
        String::from_utf16_lossy(&buf[..len as usize])
    } else {
        String::new()
    }
}

pub fn window_title(hwnd: HWND) -> String {
    if hwnd.0.is_null() {
        return String::new();
    }
    let len = unsafe { GetWindowTextLengthW(hwnd) };
    if len <= 0 {
        return String::new();
    }
    let mut buf = vec![0u16; (len + 1) as usize];
    let got = unsafe { GetWindowTextW(hwnd, &mut buf) };
    String::from_utf16_lossy(&buf[..got as usize])
}

pub fn describe_window(hwnd: HWND) -> String {
    if hwnd.0.is_null() {
        return "（无窗口）".to_string();
    }
    let cls = window_class_name(hwnd);
    let title = window_title(hwnd);
    let mut pid = 0u32;
    unsafe {
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
    }
    format!("0x{:X} [{}] \"{}\" (PID {})", hwnd.0 as usize, cls, title, pid)
}

// =========================================================================
// DesktopLayer (Progman / WorkerW / SHELLDLL_DefView / SysListView32)
// =========================================================================

struct LayerCache {
    host: isize,
    def_view: isize,
    list_view: isize,
    last_scan: Option<Instant>,
}

static LAYER: Lazy<Mutex<LayerCache>> = Lazy::new(|| {
    Mutex::new(LayerCache {
        host: 0,
        def_view: 0,
        list_view: 0,
        last_scan: None,
    })
});

pub fn desktop_layer_invalidate() {
    let mut c = LAYER.lock();
    c.host = 0;
    c.def_view = 0;
    c.list_view = 0;
}

fn find_defview_in(parent: HWND) -> HWND {
    let cls = to_wide("SHELLDLL_DefView");
    unsafe { FindWindowExW(parent, HWND::default(), PCWSTR(cls.as_ptr()), PCWSTR::null()).unwrap_or_default() }
}

fn find_listview_in(defview: HWND) -> HWND {
    let cls = to_wide("SysListView32");
    unsafe { FindWindowExW(defview, HWND::default(), PCWSTR(cls.as_ptr()), PCWSTR::null()).unwrap_or_default() }
}

fn scan_desktop_host() -> (HWND, HWND, HWND) {
    unsafe {
        let prog_cls = to_wide("Progman");
        if let Ok(progman) = FindWindowW(PCWSTR(prog_cls.as_ptr()), PCWSTR::null()) {
            if !progman.0.is_null() {
                let dv = find_defview_in(progman);
                if !dv.0.is_null() {
                    return (progman, dv, find_listview_in(dv));
                }
            }
        }
        let mut found: (isize, isize, isize) = (0, 0, 0);
        unsafe extern "system" fn cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
            let dv = find_defview_in(hwnd);
            if !dv.0.is_null() {
                let lv = find_listview_in(dv);
                let out = &mut *(lparam.0 as *mut (isize, isize, isize));
                *out = (hwnd.0 as isize, dv.0 as isize, lv.0 as isize);
                return BOOL(0);
            }
            BOOL(1)
        }
        let _ = EnumWindows(Some(cb), LPARAM(&mut found as *mut _ as isize));
        (
            HWND(found.0 as *mut _),
            HWND(found.1 as *mut _),
            HWND(found.2 as *mut _),
        )
    }
}

pub fn desktop_host() -> HWND {
    let mut c = LAYER.lock();
    let cached = HWND(c.host as *mut _);
    if !cached.0.is_null()
        && unsafe { IsWindow(cached).as_bool() }
        && !find_defview_in(cached).0.is_null()
    {
        return cached;
    }
    if c.last_scan.map_or(false, |t| t.elapsed() < Duration::from_millis(3000)) && c.host != 0 {
        return HWND::default();
    }
    c.last_scan = Some(Instant::now());
    let (h, dv, lv) = scan_desktop_host();
    c.host = h.0 as isize;
    c.def_view = dv.0 as isize;
    c.list_view = lv.0 as isize;
    h
}

pub fn desktop_listview() -> HWND {
    let _ = desktop_host();
    let c = LAYER.lock();
    HWND(c.list_view as *mut _)
}

pub fn desktop_defview() -> HWND {
    let _ = desktop_host();
    let c = LAYER.lock();
    HWND(c.def_view as *mut _)
}

/// Triggers the exact native Windows Desktop empty-area context menu (`SHELLDLL_DefView` `WM_CONTEXTMENU`)
/// at the given screen coordinates. Falls back to `show_shell_background_menu("")` if `SHELLDLL_DefView` is unavailable.
pub fn trigger_desktop_empty_context_menu(screen_x: i32, screen_y: i32) -> bool {
    let dv = desktop_defview();
    if !dv.0.is_null() {
        unsafe {
            let _ = AllowSetForegroundWindow(ASFW_ANY);
            let _ = SetForegroundWindow(dv);
            let lp = (((screen_y as i16 as u16 as usize) << 16)
                | (screen_x as i16 as u16 as usize)) as isize;
            if PostMessageW(
                dv,
                windows::Win32::UI::WindowsAndMessaging::WM_CONTEXTMENU,
                WPARAM(dv.0 as usize),
                LPARAM(lp),
            )
            .is_ok()
            {
                return true;
            }
        }
    }
    show_shell_background_menu("", screen_x, screen_y).is_ok()
}

pub fn ensure_defview_visible() {
    let _ = desktop_host();
    let dv = HWND(LAYER.lock().def_view as *mut _);
    if !dv.0.is_null() {
        unsafe {
            if !IsWindowVisible(dv).as_bool() {
                let _ = ShowWindow(dv, SW_SHOW);
            }
        }
    }
}

pub fn set_native_icons_visible(visible: bool) -> bool {
    ensure_defview_visible();
    let lv = desktop_listview();
    if lv.0.is_null() {
        return false;
    }
    unsafe {
        let _ = ShowWindow(lv, if visible { SW_SHOW } else { SW_HIDE });
    }
    true
}

/// Pin `overlay_hwnd` immediately above desktop host (`Progman` / `WorkerW`) without activating.
pub fn pin_above_desktop(overlay_hwnd: HWND) -> bool {
    let host = desktop_host();
    if host.0.is_null() || overlay_hwnd.0.is_null() {
        return false;
    }
    unsafe {
        let prev = GetWindow(host, GW_HWNDPREV).unwrap_or(HWND::default());
        if prev == overlay_hwnd {
            return true;
        }
        let insert_after = if !prev.0.is_null() { prev } else { HWND_NOTOPMOST };
        SetWindowPos(
            overlay_hwnd,
            insert_after,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        )
        .is_ok()
    }
}

// =========================================================================
// Foreground forcing
// =========================================================================

pub fn force_foreground(hwnd: HWND) -> bool {
    if hwnd.0.is_null() {
        return false;
    }
    unsafe {
        if IsIconic(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        }
        if !IsWindowVisible(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_SHOW);
        }
        if !IsWindowEnabled(hwnd).as_bool() {
            return false;
        }
        let fg = GetForegroundWindow();
        let my_tid = GetCurrentThreadId();
        let fg_tid = if !fg.0.is_null() {
            GetWindowThreadProcessId(fg, None)
        } else {
            0
        };
        let attached = fg_tid != 0 && fg_tid != my_tid && AttachThreadInput(my_tid, fg_tid, true).as_bool();
        let _ = BringWindowToTop(hwnd);
        let _ = SetForegroundWindow(hwnd);
        let _ = SetFocus(hwnd);
        if attached {
            let _ = AttachThreadInput(my_tid, fg_tid, false);
        }
        GetForegroundWindow() == hwnd
    }
}

pub fn tap_vk(vk: u16) {
    let inputs = [
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VIRTUAL_KEY(vk),
                    ..Default::default()
                },
            },
        },
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VIRTUAL_KEY(vk),
                    dwFlags: KEYEVENTF_KEYUP,
                    ..Default::default()
                },
            },
        },
    ];
    unsafe {
        let _ = SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
    }
}

pub fn try_force_foreground(hwnd: HWND) -> bool {
    if force_foreground(hwnd) || force_foreground(hwnd) {
        return true;
    }
    // Tap Alt to bypass foreground lock
    tap_vk(0x12);
    if force_foreground(hwnd) {
        return true;
    }
    // Topmost bounce
    unsafe {
        let _ = SetWindowPos(hwnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE);
        let ok = force_foreground(hwnd);
        let _ = SetWindowPos(hwnd, HWND_NOTOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE);
        ok
    }
}

// =========================================================================
// Shell actions (Open, Reveal in Explorer, Properties, Recycle Delete)
// =========================================================================

pub fn shell_open(target: &str, verb: &str, params: &str) -> bool {
    let v = to_wide(verb);
    let f = to_wide(target);
    let p = to_wide(params);
    unsafe {
        let res = ShellExecuteW(
            HWND::default(),
            if verb.is_empty() { PCWSTR::null() } else { PCWSTR(v.as_ptr()) },
            PCWSTR(f.as_ptr()),
            if params.is_empty() { PCWSTR::null() } else { PCWSTR(p.as_ptr()) },
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
        (res.0 as isize) > 32
    }
}

pub fn known_folder_path(folder_id: &GUID) -> Option<PathBuf> {
    unsafe {
        let pwstr = SHGetKnownFolderPath(folder_id, KF_FLAG_DEFAULT, HANDLE::default()).ok()?;
        let s = pwstr.to_string().ok();
        CoTaskMemFree(Some(pwstr.0 as *const _));
        s.filter(|p| !p.trim().is_empty()).map(PathBuf::from)
    }
}

unsafe fn shell_open_pidl(pidl: *const ITEMIDLIST) -> bool {
    if pidl.is_null() {
        return false;
    }
    let verb = to_wide("open");
    let mut sei = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_IDLIST,
        lpVerb: PCWSTR(verb.as_ptr()),
        lpIDList: pidl as *mut std::ffi::c_void,
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    ShellExecuteExW(&mut sei).is_ok()
}

pub fn open_known_folder_id(folder_id: &GUID) -> bool {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let Ok(pidl) = SHGetKnownFolderIDList(folder_id, KF_FLAG_DEFAULT.0 as u32, HANDLE::default())
        else {
            return false;
        };
        let ok = shell_open_pidl(pidl);
        CoTaskMemFree(Some(pidl as *const _));
        ok
    }
}

pub fn open_shell_clsid(clsid: &GUID) -> bool {
    let d4 = clsid.data4;
    let display = format!(
        "shell:::{{{:08X}-{:04X}-{:04X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}}}",
        clsid.data1,
        clsid.data2,
        clsid.data3,
        d4[0],
        d4[1],
        d4[2],
        d4[3],
        d4[4],
        d4[5],
        d4[6],
        d4[7],
    );
    let wide = to_wide(&display);
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let mut pidl: *mut ITEMIDLIST = std::ptr::null_mut();
        if SHParseDisplayName(PCWSTR(wide.as_ptr()), None, &mut pidl, 0, None).is_err()
            || pidl.is_null()
        {
            return false;
        }
        let ok = shell_open_pidl(pidl);
        CoTaskMemFree(Some(pidl as *const _));
        ok
    }
}

pub fn open_in_explorer_select(path: &str) -> bool {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return false;
    }
    let mut opened = false;
    unsafe {
        let _ = AllowSetForegroundWindow(ASFW_ANY);
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let wide = to_wide(trimmed);
        let mut full_pidl: *mut ITEMIDLIST = std::ptr::null_mut();
        if SHParseDisplayName(PCWSTR(wide.as_ptr()), None, &mut full_pidl, 0, None).is_ok()
            && !full_pidl.is_null()
        {
            if let Some(parent_dir) = std::path::Path::new(trimmed).parent() {
                let pwide = to_wide(&parent_dir.to_string_lossy());
                let mut parent_pidl: *mut ITEMIDLIST = std::ptr::null_mut();
                if SHParseDisplayName(PCWSTR(pwide.as_ptr()), None, &mut parent_pidl, 0, None).is_ok()
                    && !parent_pidl.is_null()
                {
                    let mut child: *mut ITEMIDLIST = std::ptr::null_mut();
                    if SHBindToParent::<IShellFolder>(full_pidl, Some(&mut child)).is_ok()
                        && !child.is_null()
                    {
                        let slice = [child as *const ITEMIDLIST];
                        if SHOpenFolderAndSelectItems(parent_pidl, Some(&slice), 0).is_ok() {
                            opened = true;
                        }
                    }
                    CoTaskMemFree(Some(parent_pidl as *const _));
                }
            }
            if !opened && SHOpenFolderAndSelectItems(full_pidl, None, 0).is_ok() {
                opened = true;
            }
            CoTaskMemFree(Some(full_pidl as *const _));
        }
    }
    if !opened {
        let args = format!("/select,\"{}\"", trimmed);
        opened = shell_open("explorer.exe", "open", &args);
    }
    if opened {
        std::thread::spawn(|| {
            std::thread::sleep(std::time::Duration::from_millis(160));
            let cls = to_wide("CabinetWClass");
            unsafe {
                let hwnd = FindWindowW(PCWSTR(cls.as_ptr()), PCWSTR::null()).unwrap_or(HWND::default());
                if !hwnd.0.is_null() {
                    let _ = force_foreground(hwnd);
                }
            }
        });
    }
    opened
}

pub fn open_properties_owned(owner: HWND, path: &str) -> bool {
    let verb = to_wide("properties");
    let file = to_wide(path);
    let mut sei = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_INVOKEIDLIST,
        hwnd: owner,
        lpVerb: PCWSTR(verb.as_ptr()),
        lpFile: PCWSTR(file.as_ptr()),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        ShellExecuteExW(&mut sei).is_ok()
    }
}

pub fn open_properties(path: &str) -> bool {
    open_properties_owned(HWND::default(), path)
}

pub fn recycle_delete(paths: &[String]) -> bool {
    if paths.is_empty() {
        return false;
    }
    let mut double_nul: Vec<u16> = Vec::new();
    for p in paths {
        double_nul.extend(p.encode_utf16());
        double_nul.push(0);
    }
    double_nul.push(0);
    let mut op = SHFILEOPSTRUCTW {
        wFunc: FO_DELETE,
        pFrom: PCWSTR(double_nul.as_ptr()),
        fFlags: (FOF_ALLOWUNDO.0 | FOF_NOCONFIRMATION.0) as u16,
        ..Default::default()
    };
    unsafe { SHFileOperationW(&mut op) == 0 }
}

// =========================================================================
// QuickLook Process & Named Pipe Integration
// =========================================================================

fn query_process_image_path(pid: u32) -> Option<PathBuf> {
    if pid == 0 {
        return None;
    }
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = vec![0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(
            h,
            PROCESS_NAME_WIN32,
            windows::core::PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
        .is_ok();
        let _ = CloseHandle(h);
        if ok && len > 0 {
            Some(PathBuf::from(String::from_utf16_lossy(&buf[..len as usize])))
        } else {
            None
        }
    }
}

pub fn is_hwnd_process(hwnd: HWND, exe_substr_lower: &str) -> bool {
    if hwnd.0.is_null() {
        return false;
    }
    let mut pid = 0u32;
    unsafe {
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
    }
    if let Some(p) = query_process_image_path(pid) {
        if let Some(name) = p.file_name().and_then(|n| n.to_str()) {
            return name.to_ascii_lowercase().contains(exe_substr_lower);
        }
    }
    false
}

pub fn find_running_quicklook_exe() -> Option<PathBuf> {
    let mut pids = vec![0u32; 2048];
    let mut bytes_returned = 0u32;
    unsafe {
        if EnumProcesses(
            pids.as_mut_ptr(),
            (pids.len() * std::mem::size_of::<u32>()) as u32,
            &mut bytes_returned,
        )
        .is_err()
        {
            return None;
        }
    }
    let count = (bytes_returned as usize) / std::mem::size_of::<u32>();
    for &pid in &pids[..count] {
        if let Some(p) = query_process_image_path(pid) {
            if p.file_name()
                .and_then(|n| n.to_str())
                .map(|n| n.eq_ignore_ascii_case("QuickLook.exe"))
                .unwrap_or(false)
            {
                return Some(p);
            }
        }
    }
    None
}

fn find_running_quicklook_pipe() -> Option<String> {
    let pat = to_wide(r"\\.\pipe\QuickLook.App.Pipe.*");
    let mut fd = WIN32_FIND_DATAW::default();
    unsafe {
        let h = FindFirstFileW(PCWSTR(pat.as_ptr()), &mut fd).ok()?;
        let _ = FindClose(h);
    }
    let end = fd
        .cFileName
        .iter()
        .position(|&c| c == 0)
        .unwrap_or(fd.cFileName.len());
    let name = String::from_utf16_lossy(&fd.cFileName[..end]);
    if name.is_empty() {
        None
    } else {
        Some(format!(r"\\.\pipe\{}", name))
    }
}

pub fn is_quicklook_running() -> bool {
    find_running_quicklook_pipe().is_some() || find_running_quicklook_exe().is_some()
}

/// Checks a manual directory/exe path, running process, and standard Windows install locations
/// to locate `QuickLook.exe` on disk.
pub fn find_installed_quicklook_exe(manual_dir: &str) -> Option<PathBuf> {
    let trimmed = manual_dir.trim();
    if !trimmed.is_empty() {
        let p = PathBuf::from(trimmed);
        if p.is_file()
            && p.file_name()
                .and_then(|n| n.to_str())
                .map(|n| n.eq_ignore_ascii_case("QuickLook.exe"))
                .unwrap_or(false)
        {
            return Some(p);
        }
        let sub = p.join("QuickLook.exe");
        if sub.is_file() {
            return Some(sub);
        }
    }
    if let Some(p) = find_running_quicklook_exe() {
        if p.is_file() {
            return Some(p);
        }
    }
    let env_candidates = [
        std::env::var_os("LOCALAPPDATA")
            .map(|b| PathBuf::from(b).join("Programs").join("QuickLook").join("QuickLook.exe")),
        std::env::var_os("LOCALAPPDATA")
            .map(|b| PathBuf::from(b).join("Microsoft").join("WindowsApps").join("QuickLook.exe")),
        std::env::var_os("ProgramFiles")
            .map(|b| PathBuf::from(b).join("QuickLook").join("QuickLook.exe")),
        std::env::var_os("ProgramFiles(x86)")
            .map(|b| PathBuf::from(b).join("QuickLook").join("QuickLook.exe")),
    ];
    for cand in env_candidates.into_iter().flatten() {
        if cand.is_file() {
            return Some(cand);
        }
    }
    None
}

/// If QuickLook is actively running in system processes, asks it to preview `path` and returns `true`.
pub fn preview_with_quicklook(path: &str) -> bool {
    if path.trim().is_empty() {
        return false;
    }
    unsafe {
        let _ = AllowSetForegroundWindow(ASFW_ANY);
    }
    if let Some(exe) = find_running_quicklook_exe() {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        if std::process::Command::new(&exe)
            .arg(path)
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .is_ok()
        {
            return true;
        }
    }
    if let Some(pipe_path) = find_running_quicklook_pipe() {
        use std::io::Write;
        if let Ok(mut f) = std::fs::OpenOptions::new().write(true).open(&pipe_path) {
            let msg = format!("QuickLook.App.PipeMessages.Toggle|{}\0", path);
            if f.write_all(msg.as_bytes()).is_ok() {
                return true;
            }
        }
    }
    false
}

/// Launches `exe_path` in the background when QuickLook is not running yet, waits until its pipe
/// becomes ready, then opens `target_path` for preview and posts `msg_ready` to `notify_hwnd`.
pub fn start_quicklook_and_preview_async(
    exe_path: PathBuf,
    target_path: String,
    notify_hwnd: HWND,
    msg_ready: u32,
) -> bool {
    if !exe_path.is_file() || target_path.trim().is_empty() {
        return false;
    }
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    if std::process::Command::new(&exe_path)
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .is_err()
    {
        return false;
    }
    let hwnd_raw = notify_hwnd.0 as isize;
    thread::spawn(move || {
        for _ in 0..40 {
            if find_running_quicklook_pipe().is_some() {
                break;
            }
            thread::sleep(Duration::from_millis(120));
        }
        thread::sleep(Duration::from_millis(250));
        unsafe {
            let _ = AllowSetForegroundWindow(ASFW_ANY);
        }
        let sent = preview_with_quicklook(&target_path)
            || std::process::Command::new(&exe_path)
                .arg(&target_path)
                .creation_flags(CREATE_NO_WINDOW)
                .spawn()
                .is_ok();
        if sent {
            unsafe {
                let _ = PostMessageW(
                    HWND(hwnd_raw as *mut _),
                    msg_ready,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
        }
    });
    true
}

/// Positions `search_hwnd` on the left half of the current monitor work area and tiles a visible
/// QuickLook or WPS preview window onto the right half side-by-side without hiding `search_hwnd`.
pub fn raise_external_preview_above(search_hwnd: HWND) -> bool {
    #[derive(Default)]
    struct EnumState {
        search_raw: isize,
        self_pid: u32,
        fg_raw: isize,
        ql_hwnd: isize,
        wps_named_hwnd: isize,
        wps_fg_hwnd: isize,
    }

    unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let st = &mut *(lparam.0 as *mut EnumState);
        if (hwnd.0 as isize) == st.search_raw {
            return BOOL(1);
        }
        if !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
            return BOOL(1);
        }
        let mut rc = RECT::default();
        if GetWindowRect(hwnd, &mut rc).is_err()
            || (rc.right - rc.left) < 160
            || (rc.bottom - rc.top) < 120
        {
            return BOOL(1);
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 || pid == st.self_pid {
            return BOOL(1);
        }
        if let Some(p) = query_process_image_path(pid) {
            let name = p
                .file_name()
                .and_then(|n| n.to_str())
                .map(|s| s.to_ascii_lowercase())
                .unwrap_or_default();
            if name.contains("quicklook") {
                if st.ql_hwnd == 0 {
                    st.ql_hwnd = hwnd.0 as isize;
                }
            } else if name.starts_with("wps") || name.starts_with("et") || name.starts_with("wpp") {
                if (hwnd.0 as isize) == st.fg_raw && st.wps_fg_hwnd == 0 {
                    st.wps_fg_hwnd = hwnd.0 as isize;
                }
                let mut buf = [0u16; 256];
                let len = GetWindowTextW(hwnd, &mut buf) as usize;
                let title = if len > 0 {
                    String::from_utf16_lossy(&buf[..len])
                } else {
                    String::new()
                };
                if st.wps_named_hwnd == 0
                    && (title.contains("预览")
                        || title.to_ascii_lowercase().contains("preview"))
                {
                    st.wps_named_hwnd = hwnd.0 as isize;
                }
            }
        }
        BOOL(1)
    }

    unsafe {
        let mut wa = work_area();
        let mon = MonitorFromWindow(search_hwnd, MONITOR_DEFAULTTONEAREST);
        if !mon.0.is_null() {
            let mut mi = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if GetMonitorInfoW(mon, &mut mi).as_bool() {
                wa = mi.rcWork;
            }
        }
        let wa_w = (wa.right - wa.left).max(800);
        let wa_h = (wa.bottom - wa.top).max(520);
        let pad_x = ((wa_w as f32) * 0.012).round().clamp(10.0, 24.0) as i32;
        let gap = ((wa_w as f32) * 0.008).round().clamp(8.0, 16.0) as i32;
        let win_h = ((wa_h as f32) * 0.86).round().max(480.0) as i32;
        let top_y = wa.top + (wa_h - win_h) / 2;
        let avail_w = (wa_w - pad_x * 2 - gap).max(600);
        let left_w = ((avail_w as f32) * 0.45).round() as i32;
        let right_w = (avail_w - left_w).max(300);
        let left_x = wa.left + pad_x;
        let right_x = left_x + left_w + gap;

        let mut cur_s = RECT::default();
        let need_move_s = GetWindowRect(search_hwnd, &mut cur_s).is_err()
            || (cur_s.left - left_x).abs() > 4
            || (cur_s.top - top_y).abs() > 4
            || ((cur_s.right - cur_s.left) - left_w).abs() > 4
            || ((cur_s.bottom - cur_s.top) - win_h).abs() > 4;
        let _ = SetWindowPos(
            search_hwnd,
            HWND_NOTOPMOST,
            left_x,
            top_y,
            left_w,
            win_h,
            if need_move_s {
                SWP_NOACTIVATE
            } else {
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE
            },
        );

        let mut st = EnumState {
            search_raw: search_hwnd.0 as isize,
            self_pid: GetCurrentProcessId(),
            fg_raw: GetForegroundWindow().0 as isize,
            ..Default::default()
        };
        let _ = EnumWindows(Some(enum_proc), LPARAM(&mut st as *mut _ as isize));
        let target_raw = if st.ql_hwnd != 0 {
            st.ql_hwnd
        } else if st.wps_fg_hwnd != 0 {
            st.wps_fg_hwnd
        } else {
            st.wps_named_hwnd
        };
        if target_raw != 0 {
            let pv = HWND(target_raw as *mut _);
            if IsZoomed(pv).as_bool() {
                let _ = ShowWindow(pv, SW_RESTORE);
            }
            let mut cur_p = RECT::default();
            let need_move_p = GetWindowRect(pv, &mut cur_p).is_err()
                || (cur_p.left - right_x).abs() > 4
                || (cur_p.top - top_y).abs() > 4
                || ((cur_p.right - cur_p.left) - right_w).abs() > 4
                || ((cur_p.bottom - cur_p.top) - win_h).abs() > 4;
            let _ = SetWindowPos(
                pv,
                HWND_TOP,
                right_x,
                top_y,
                right_w,
                win_h,
                if need_move_p {
                    SWP_NOACTIVATE
                } else {
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE
                },
            );
            let _ = SetWindowPos(
                search_hwnd,
                pv,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
            return true;
        }
        false
    }
}

// =========================================================================
// Raw Input Mouse Wheel (for WS_EX_NOACTIVATE overlay)
// =========================================================================

pub fn register_raw_mouse_wheel(hwnd: HWND) -> bool {
    let rid = RAWINPUTDEVICE {
        usUsagePage: 0x01,
        usUsage: 0x02,
        dwFlags: RIDEV_INPUTSINK,
        hwndTarget: hwnd,
    };
    unsafe { RegisterRawInputDevices(&[rid], std::mem::size_of::<RAWINPUTDEVICE>() as u32).is_ok() }
}

pub fn read_raw_wheel_delta(lparam: LPARAM) -> Option<i16> {
    const RI_MOUSE_WHEEL: u16 = 0x0400;
    let hraw = HRAWINPUT(lparam.0 as *mut _);
    let mut size = 0u32;
    unsafe {
        GetRawInputData(
            hraw,
            RID_INPUT,
            None,
            &mut size,
            std::mem::size_of::<RAWINPUTHEADER>() as u32,
        );
        if size == 0 || size > 256 {
            return None;
        }
        let mut buf = vec![0u8; size as usize];
        let got = GetRawInputData(
            hraw,
            RID_INPUT,
            Some(buf.as_mut_ptr() as *mut _),
            &mut size,
            std::mem::size_of::<RAWINPUTHEADER>() as u32,
        );
        if got == u32::MAX {
            return None;
        }
        let ri = &*(buf.as_ptr() as *const RAWINPUT);
        let mouse = ri.data.mouse;
        if (mouse.Anonymous.Anonymous.usButtonFlags & RI_MOUSE_WHEEL) != 0 {
            Some(mouse.Anonymous.Anonymous.usButtonData as i16)
        } else {
            None
        }
    }
}

// =========================================================================
// DesktopRightClick (WH_MOUSE_LL paired swallow + release stuck capture)
// =========================================================================

/// Tag attached to `SendInput` mouse events synthesized by our AutoClicker so
/// the desktop double-click hook ignores our own clicker without blocking remote-desktop input.
pub const AUTOCLICKER_MOUSE_TAG: usize = 0x4441_4143;

type DesktopRClickCb = Arc<dyn Fn(i32, i32) + Send + Sync>;
type DesktopDblClickCb = Arc<dyn Fn() + Send + Sync>;

static RCLICK_CB: Lazy<Mutex<Option<DesktopRClickCb>>> = Lazy::new(|| Mutex::new(None));
static RCLICK_ENABLED: AtomicBool = AtomicBool::new(false);
static RCLICK_DOWN_SWALLOWED: AtomicBool = AtomicBool::new(false);
static RCLICK_THREAD_ID: AtomicU32 = AtomicU32::new(0);

static DBLCLICK_CB: Lazy<Mutex<Option<DesktopDblClickCb>>> = Lazy::new(|| Mutex::new(None));
static DBLCLICK_ENABLED: AtomicBool = AtomicBool::new(false);
static LAST_DESKTOP_LCLICK: Lazy<Mutex<Option<(Instant, i32, i32)>>> = Lazy::new(|| Mutex::new(None));

pub struct DesktopRightClick;

impl DesktopRightClick {
    pub fn start(cb: DesktopRClickCb) {
        *RCLICK_CB.lock() = Some(cb);
        if RCLICK_THREAD_ID.load(Ordering::SeqCst) != 0 {
            RCLICK_ENABLED.store(true, Ordering::SeqCst);
            return;
        }
        RCLICK_ENABLED.store(true, Ordering::SeqCst);
        let _ = thread::Builder::new()
            .name("desktop-rclick".to_string())
            .spawn(|| unsafe {
                let tid = GetCurrentThreadId();
                RCLICK_THREAD_ID.store(tid, Ordering::SeqCst);
                let hmod = GetModuleHandleW(None).unwrap_or_default();
                let hook = SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_ll_proc), hmod, 0);
                let mut msg = MSG::default();
                while GetMessageW(&mut msg, HWND::default(), 0, 0).as_bool() {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
                if let Ok(h) = hook {
                    let _ = UnhookWindowsHookEx(h);
                }
                RCLICK_THREAD_ID.store(0, Ordering::SeqCst);
            });
    }

    pub fn set_enabled(enabled: bool) {
        RCLICK_ENABLED.store(enabled, Ordering::SeqCst);
        if !enabled {
            RCLICK_DOWN_SWALLOWED.store(false, Ordering::SeqCst);
        }
    }

    pub fn set_dblclick_handler(cb: DesktopDblClickCb) {
        *DBLCLICK_CB.lock() = Some(cb);
    }

    pub fn set_dblclick_enabled(enabled: bool) {
        DBLCLICK_ENABLED.store(enabled, Ordering::SeqCst);
        if !enabled {
            *LAST_DESKTOP_LCLICK.lock() = None;
        }
    }

    pub fn stop() {
        RCLICK_ENABLED.store(false, Ordering::SeqCst);
        DBLCLICK_ENABLED.store(false, Ordering::SeqCst);
        let tid = RCLICK_THREAD_ID.load(Ordering::SeqCst);
        if tid != 0 {
            unsafe {
                let _ = PostThreadMessageW(tid, WM_QUIT, WPARAM(0), LPARAM(0));
            }
        }
    }

    pub fn release_stuck_desktop_capture() -> String {
        unsafe {
            if (GetKeyState(0x02) as u16 & 0x8000) != 0 {
                return "右键正被按下，跳过".to_string();
            }
            for _ in 0..4 {
                let host = desktop_host();
                if host.0.is_null() {
                    break;
                }
                let tid = GetWindowThreadProcessId(host, None);
                let mut gti = GUITHREADINFO {
                    cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
                    ..Default::default()
                };
                if GetGUIThreadInfo(tid, &mut gti).is_ok() && !gti.hwndCapture.0.is_null() {
                    let cap = gti.hwndCapture;
                    let cls = window_class_name(cap);
                    if is_desktop_class(&cls) {
                        let my_tid = GetCurrentThreadId();
                        let att = AttachThreadInput(my_tid, tid, true).as_bool();
                        let _ = ReleaseCapture();
                        let _ = PostMessageW(cap, WM_CANCELMODE, WPARAM(0), LPARAM(0));
                        if att {
                            let _ = AttachThreadInput(my_tid, tid, false);
                        }
                        thread::sleep(Duration::from_millis(60));
                        continue;
                    }
                }
                break;
            }
            let host = desktop_host();
            if !host.0.is_null() {
                let tid = GetWindowThreadProcessId(host, None);
                let mut gti = GUITHREADINFO {
                    cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
                    ..Default::default()
                };
                if GetGUIThreadInfo(tid, &mut gti).is_ok() && !gti.hwndCapture.0.is_null() {
                    return describe_window(gti.hwndCapture);
                }
            }
            "(无)".to_string()
        }
    }
}

fn is_desktop_class(cls: &str) -> bool {
    matches!(
        cls,
        "Progman" | "WorkerW" | "SHELLDLL_DefView" | "SysListView32"
    )
}

/// Pure structural verifier for whether the window under the cursor truly belongs to
/// the Windows Desktop host (`Progman` / wallpaper `WorkerW`), excluding Explorer folder
/// windows (`CabinetWClass`), file dialogs (`#32770`), and third-party `SysListView32` controls.
fn is_valid_desktop_hierarchy(
    hwnd_cls: &str,
    parent_cls: &str,
    parent_is_root: bool,
    grandparent_is_root: bool,
    root_cls: &str,
    root_is_desktop_host: bool,
    same_explorer_pid: bool,
) -> bool {
    if !same_explorer_pid || !root_is_desktop_host {
        return false;
    }
    if !matches!(root_cls, "Progman" | "WorkerW") {
        return false;
    }
    match hwnd_cls {
        "Progman" | "WorkerW" => true,
        "SHELLDLL_DefView" => parent_is_root,
        "SysListView32" => parent_cls == "SHELLDLL_DefView" && grandparent_is_root,
        _ => false,
    }
}

unsafe fn is_wallpaper_workerw(hwnd: HWND, root_cls: &str, explorer_pid: u32) -> bool {
    if root_cls != "WorkerW" || hwnd.0.is_null() {
        return false;
    }
    if explorer_pid != 0 {
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid != explorer_pid {
            return false;
        }
    }
    let style = GetWindowLongW(hwnd, GWL_STYLE) as u32;
    if (style & WS_CAPTION.0) != 0 || (style & WS_CHILD.0) != 0 {
        return false;
    }
    let mut rc = RECT::default();
    if GetWindowRect(hwnd, &mut rc).is_err() {
        return false;
    }
    let w = rc.right - rc.left;
    let h = rc.bottom - rc.top;
    // Wallpaper WorkerW spans at least a full monitor; small auxiliary WorkerW windows do not.
    w >= 640 && h >= 480
}

unsafe fn window_visual_rect(hwnd: HWND) -> Option<RECT> {
    let mut rc = RECT::default();
    let ok = DwmGetWindowAttribute(
        hwnd,
        DWMWA_EXTENDED_FRAME_BOUNDS,
        &mut rc as *mut RECT as *mut _,
        std::mem::size_of::<RECT>() as u32,
    )
    .is_ok();
    if !ok && GetWindowRect(hwnd, &mut rc).is_err() {
        return None;
    }
    if rc.right > rc.left && rc.bottom > rc.top {
        Some(rc)
    } else {
        None
    }
}

unsafe fn is_window_cloaked(hwnd: HWND) -> bool {
    let mut cloaked: u32 = 0;
    DwmGetWindowAttribute(
        hwnd,
        DWMWA_CLOAKED,
        &mut cloaked as *mut u32 as *mut _,
        std::mem::size_of::<u32>() as u32,
    )
    .is_ok()
        && cloaked != 0
}

/// Checks if any visible, non-cloaked, non-click-through third-party top-level window
/// sits above the desktop layer in Z-order and covers `pt`.
unsafe fn has_occluding_window_above_desktop(
    pt: POINT,
    self_pid: u32,
    root: HWND,
    host: HWND,
    progman: HWND,
) -> bool {
    let mut cur = GetTopWindow(HWND::default()).unwrap_or_default();
    let mut steps = 0usize;
    while !cur.0.is_null() && steps < 512 {
        steps += 1;
        if cur == root || (!host.0.is_null() && cur == host) || (!progman.0.is_null() && cur == progman) {
            return false;
        }
        if IsWindowVisible(cur).as_bool() && !IsIconic(cur).as_bool() {
            let mut cur_pid = 0u32;
            GetWindowThreadProcessId(cur, Some(&mut cur_pid));
            if cur_pid != self_pid && !is_window_cloaked(cur) {
                let ex = GetWindowLongW(cur, GWL_EXSTYLE) as u32;
                let click_through = (ex & WS_EX_TRANSPARENT.0) != 0 && (ex & WS_EX_LAYERED.0) != 0;
                let fully_transparent = if (ex & WS_EX_LAYERED.0) != 0 {
                    let mut alpha: u8 = 255;
                    let mut flags = LAYERED_WINDOW_ATTRIBUTES_FLAGS(0);
                    GetLayeredWindowAttributes(cur, None, Some(&mut alpha), Some(&mut flags)).is_ok()
                        && (flags.0 & LWA_ALPHA.0) != 0
                        && alpha == 0
                } else {
                    false
                };
                if !click_through && !fully_transparent {
                    let cls = window_class_name(cur);
                    let ignore_shell_dummy = matches!(
                        cls.as_str(),
                        "Progman"
                            | "WorkerW"
                            | "EdgeUiInputTopWndClass"
                            | "MultitaskingViewFrame"
                            | "ForegroundStaging"
                            | "ApplicationManager_DesktopShellWindow"
                            | "DummyDWMListenerWindow"
                    );
                    if !ignore_shell_dummy {
                        if let Some(rc) = window_visual_rect(cur) {
                            if pt.x >= rc.left && pt.x < rc.right && pt.y >= rc.top && pt.y < rc.bottom {
                                return true;
                            }
                        }
                    }
                }
            }
        }
        cur = GetWindow(cur, GW_HWNDNEXT).unwrap_or_default();
    }
    false
}

/// Strictly verifies that `pt` is on the Windows desktop background itself rather than on
/// any third-party application window, Explorer folder window, or file dialog.
unsafe fn is_point_on_empty_desktop(pt: POINT) -> bool {
    let hwnd = WindowFromPoint(pt);
    if hwnd.0.is_null() {
        return false;
    }
    let self_pid = GetCurrentProcessId();
    let mut pid = 0u32;
    GetWindowThreadProcessId(hwnd, Some(&mut pid));
    if pid == self_pid {
        return false;
    }

    let root = GetAncestor(hwnd, GA_ROOT);
    if root.0.is_null() {
        return false;
    }
    let mut root_pid = 0u32;
    GetWindowThreadProcessId(root, Some(&mut root_pid));
    if root_pid == self_pid {
        return false;
    }

    let prog_cls = to_wide("Progman");
    let progman = FindWindowW(PCWSTR(prog_cls.as_ptr()), PCWSTR::null()).unwrap_or_default();
    let host = desktop_host();

    let mut explorer_pid = 0u32;
    if !progman.0.is_null() {
        GetWindowThreadProcessId(progman, Some(&mut explorer_pid));
    } else if !host.0.is_null() {
        GetWindowThreadProcessId(host, Some(&mut explorer_pid));
    }
    let same_explorer_pid = explorer_pid != 0 && root_pid == explorer_pid;

    let hwnd_cls = window_class_name(hwnd);
    let root_cls = window_class_name(root);
    let root_is_desktop_host = (!host.0.is_null() && root == host)
        || (!progman.0.is_null() && root == progman)
        || !find_defview_in(root).0.is_null()
        || is_wallpaper_workerw(root, &root_cls, explorer_pid);

    let parent = GetParent(hwnd).unwrap_or_default();
    let parent_cls = window_class_name(parent);
    let parent_is_root = !parent.0.is_null() && parent == root;
    let grandparent = if !parent.0.is_null() {
        GetParent(parent).unwrap_or_default()
    } else {
        HWND::default()
    };
    let grandparent_is_root = !grandparent.0.is_null() && grandparent == root;

    if !is_valid_desktop_hierarchy(
        &hwnd_cls,
        &parent_cls,
        parent_is_root,
        grandparent_is_root,
        &root_cls,
        root_is_desktop_host,
        same_explorer_pid,
    ) {
        return false;
    }

    if has_occluding_window_above_desktop(pt, self_pid, root, host, progman) {
        return false;
    }

    true
}

unsafe extern "system" fn mouse_ll_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 {
        let msg = wparam.0 as u32;
        if msg == WM_LBUTTONDOWN && DBLCLICK_ENABLED.load(Ordering::Relaxed) {
            let ms = &*(lparam.0 as *const MSLLHOOKSTRUCT);
            // Allow remote-desktop injected clicks (e.g. UU / ToDesk / RDP) while ignoring our own AutoClicker
            if ms.dwExtraInfo != AUTOCLICKER_MOUSE_TAG && is_point_on_empty_desktop(ms.pt) {
                let now = Instant::now();
                let dbl_ms = (GetDoubleClickTime() as u64).clamp(450, 1000);
                let dpi_tol = (dpi_scale() * 14.0).round() as i32;
                let tol_x = (GetSystemMetrics(SM_CXDOUBLECLK) * 2).max(dpi_tol).max(16);
                let tol_y = (GetSystemMetrics(SM_CYDOUBLECLK) * 2).max(dpi_tol).max(16);
                let mut prev = LAST_DESKTOP_LCLICK.lock();
                let triggered = if let Some((t, px, py)) = *prev {
                    now.duration_since(t) <= Duration::from_millis(dbl_ms)
                        && (ms.pt.x - px).abs() <= tol_x
                        && (ms.pt.y - py).abs() <= tol_y
                } else {
                    false
                };
                if triggered {
                    *prev = None;
                    diag::event("桌面空白处双击：切换格子显隐与右键接管");
                    if let Some(cb) = DBLCLICK_CB.lock().clone() {
                        thread::spawn(move || cb());
                    }
                } else {
                    *prev = Some((now, ms.pt.x, ms.pt.y));
                }
            } else {
                *LAST_DESKTOP_LCLICK.lock() = None;
            }
        } else if RCLICK_ENABLED.load(Ordering::Relaxed) && (msg == WM_RBUTTONDOWN || msg == WM_RBUTTONUP) {
            let ms = &*(lparam.0 as *const MSLLHOOKSTRUCT);
            if msg == WM_RBUTTONDOWN {
                let on_desktop = is_point_on_empty_desktop(ms.pt);
                if on_desktop {
                    RCLICK_DOWN_SWALLOWED.store(true, Ordering::SeqCst);
                    return LRESULT(1);
                }
                RCLICK_DOWN_SWALLOWED.store(false, Ordering::SeqCst);
            } else if msg == WM_RBUTTONUP {
                let paired = RCLICK_DOWN_SWALLOWED.swap(false, Ordering::SeqCst);
                if paired {
                    let on_desktop = is_point_on_empty_desktop(ms.pt);
                    if on_desktop {
                        if let Some(cb) = RCLICK_CB.lock().clone() {
                            let x = ms.pt.x;
                            let y = ms.pt.y;
                            thread::spawn(move || cb(x, y));
                        }
                    }
                    return LRESULT(1);
                }
            }
        }
    }
    CallNextHookEx(HHOOK::default(), code, wparam, lparam)
}

// =========================================================================
// FolderWatch (up to 64 Win32 ReadDirectoryChangesW watchers)
// =========================================================================

pub const MAX_WATCHERS: usize = 64;

struct WatchEntry {
    stop: Arc<AtomicBool>,
    faulted: Arc<AtomicBool>,
    handle: AtomicIsize,
}

pub struct FolderWatch {
    entries: Mutex<HashMap<String, Arc<WatchEntry>>>,
    on_change: Arc<dyn Fn() + Send + Sync>,
}

impl FolderWatch {
    pub fn new<F: Fn() + Send + Sync + 'static>(on_change: F) -> Self {
        Self {
            entries: Mutex::new(HashMap::new()),
            on_change: Arc::new(on_change),
        }
    }

    pub fn sync(&self, wanted: &[PathBuf]) {
        let mut map = self.entries.lock();
        let wanted_keys: HashMap<String, PathBuf> = wanted
            .iter()
            .filter(|p| p.is_dir())
            .take(MAX_WATCHERS)
            .map(|p| (p.to_string_lossy().to_ascii_lowercase(), p.clone()))
            .collect();

        // Remove unneeded or faulted watchers
        let to_remove: Vec<String> = map
            .iter()
            .filter(|(k, v)| !wanted_keys.contains_key(*k) || v.faulted.load(Ordering::Relaxed))
            .map(|(k, _)| k.clone())
            .collect();

        for k in to_remove {
            if let Some(ent) = map.remove(&k) {
                ent.stop.store(true, Ordering::SeqCst);
                let h = ent.handle.swap(0, Ordering::SeqCst);
                if h != 0 {
                    unsafe {
                        let _ = windows::Win32::System::IO::CancelIoEx(HANDLE(h as *mut _), None);
                        let _ = CloseHandle(HANDLE(h as *mut _));
                    }
                }
            }
        }

        // Add missing watchers
        for (k, path) in wanted_keys {
            if map.contains_key(&k) {
                continue;
            }
            let ent = Arc::new(WatchEntry {
                stop: Arc::new(AtomicBool::new(false)),
                faulted: Arc::new(AtomicBool::new(false)),
                handle: AtomicIsize::new(0),
            });
            let ent_clone = ent.clone();
            let cb = self.on_change.clone();
            let _ = thread::Builder::new()
                .name("folder-watch".to_string())
                .spawn(move || {
                    watch_dir_loop(&path, &ent_clone, &cb);
                });
            map.insert(k, ent);
        }
    }

    pub fn active_count(&self) -> usize {
        self.entries.lock().len()
    }

    pub fn suspects(&self) -> Vec<String> {
        let map = self.entries.lock();
        map.iter()
            .filter(|(k, v)| v.faulted.load(Ordering::Relaxed) || !Path::new(k).is_dir())
            .map(|(k, _)| k.clone())
            .collect()
    }

    pub fn stop_all(&self) {
        self.sync(&[]);
    }
}

fn watch_dir_loop(dir: &Path, ent: &WatchEntry, cb: &Arc<dyn Fn() + Send + Sync>) {
    let wide = to_wide(&dir.to_string_lossy());
    let handle = unsafe {
        CreateFileW(
            PCWSTR(wide.as_ptr()),
            FILE_LIST_DIRECTORY.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            None,
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS,
            HANDLE::default(),
        )
    };
    let Ok(h) = handle else {
        ent.faulted.store(true, Ordering::SeqCst);
        return;
    };
    ent.handle.store(h.0 as isize, Ordering::SeqCst);

    let mut buf = vec![0u8; 16 * 1024];
    let filter = FILE_NOTIFY_CHANGE_FILE_NAME
        | FILE_NOTIFY_CHANGE_DIR_NAME
        | FILE_NOTIFY_CHANGE_LAST_WRITE
        | FILE_NOTIFY_CHANGE_SIZE;

    while !ent.stop.load(Ordering::Relaxed) {
        let mut bytes_ret = 0u32;
        let ok = unsafe {
            ReadDirectoryChangesW(
                h,
                buf.as_mut_ptr() as *mut _,
                buf.len() as u32,
                false,
                filter,
                Some(&mut bytes_ret),
                None,
                None,
            )
            .is_ok()
        };
        if ent.stop.load(Ordering::Relaxed) {
            break;
        }
        if !ok {
            ent.faulted.store(true, Ordering::SeqCst);
            cb();
            break;
        }
        cb();
    }

    let prev = ent.handle.swap(0, Ordering::SeqCst);
    if prev != 0 {
        unsafe {
            let _ = CloseHandle(HANDLE(prev as *mut _));
        }
    }
}

// =========================================================================
// ScreenGuard (display geometry composite signature)
// =========================================================================

pub fn screen_signature() -> String {
    let (pw, ph) = screen_size();
    let wa = work_area();
    let dpi = get_system_dpi();
    let mut rects: Vec<String> = Vec::new();
    unsafe extern "system" fn cb(
        hmon: HMONITOR,
        _hdc: HDC,
        _rc: *mut RECT,
        lparam: LPARAM,
    ) -> BOOL {
        let list = &mut *(lparam.0 as *mut Vec<String>);
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(hmon, &mut mi).as_bool() {
            let mut mdpi = 0u32;
            let mut mdpi_y = 0u32;
            let _ = GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut mdpi, &mut mdpi_y);
            list.push(format!(
                "{},{},{},{}|{},{},{},{}|{}@{}",
                mi.rcMonitor.left,
                mi.rcMonitor.top,
                mi.rcMonitor.right,
                mi.rcMonitor.bottom,
                mi.rcWork.left,
                mi.rcWork.top,
                mi.rcWork.right,
                mi.rcWork.bottom,
                mi.dwFlags,
                mdpi
            ));
        }
        BOOL(1)
    }
    unsafe {
        let _ = EnumDisplayMonitors(HDC::default(), None, Some(cb), LPARAM(&mut rects as *mut _ as isize));
    }
    rects.sort();
    format!(
        "{}x{}|{},{},{},{}|dpi={}|{}",
        pw,
        ph,
        wa.left,
        wa.top,
        wa.right,
        wa.bottom,
        dpi,
        rects.join(";")
    )
}

// =========================================================================
// ShellContextMenu (Native Windows Explorer IContextMenu + Custom Items)
// =========================================================================

pub struct ShellCustomItem {
    pub id: u32,
    pub label: String,
    pub is_separator: bool,
    pub children: Vec<ShellCustomItem>,
}

const ID_CMD_FIRST: u32 = 0x1000;
const ID_CMD_LAST: u32 = 0x1FFF;
pub const ID_CUSTOM_BASE: u32 = 0x4000;
const ID_RENAME_FALLBACK: u32 = 0x4F00;

/// Result of showing a native Explorer Shell context menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellMenuOutcome {
    Cancelled,
    Invoked,
    Custom(u32),
    Rename,
}

static ACTIVE_CTX2: AtomicIsize = AtomicIsize::new(0);
static ACTIVE_CTX3: AtomicIsize = AtomicIsize::new(0);

unsafe extern "system" fn shell_menu_host_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if matches!(
        msg,
        WM_INITMENUPOPUP | WM_DRAWITEM | WM_MEASUREITEM | WM_MENUCHAR
    ) {
        let c3 = ACTIVE_CTX3.load(Ordering::SeqCst);
        if c3 != 0 {
            let cm3: &IContextMenu3 = &*(c3 as *const IContextMenu3);
            let mut lres = LRESULT(0);
            if cm3.HandleMenuMsg2(msg, wparam, lparam, Some(&mut lres)).is_ok() {
                return lres;
            }
        }
        let c2 = ACTIVE_CTX2.load(Ordering::SeqCst);
        if c2 != 0 {
            let cm2: &IContextMenu2 = &*(c2 as *const IContextMenu2);
            if cm2.HandleMenuMsg(msg, wparam, lparam).is_ok() {
                return LRESULT(0);
            }
        }
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

/// Shows native Explorer Shell Context Menu for `paths` with appended `custom_items`.
/// Returns `Ok(Some(custom_id))` if user clicked a custom item, `Ok(None)` if Explorer handled or cancelled.
pub fn show_shell_context_menu(
    paths: &[String],
    screen_x: i32,
    screen_y: i32,
    custom_items: &[ShellCustomItem],
) -> anyhow::Result<Option<u32>> {
    match show_shell_context_menu_with_rename(paths, screen_x, screen_y, custom_items, false)? {
        ShellMenuOutcome::Custom(id) => Ok(Some(id)),
        _ => Ok(None),
    }
}

pub fn are_paths_in_same_parent(paths: &[String]) -> bool {
    if paths.len() <= 1 {
        return true;
    }
    let first_parent = Path::new(&paths[0])
        .parent()
        .map(|p| p.to_string_lossy().to_ascii_lowercase());
    paths.iter().all(|p| {
        Path::new(p)
            .parent()
            .map(|pp| pp.to_string_lossy().to_ascii_lowercase())
            == first_parent
    })
}

/// Renames a file or folder via Windows COM `IFileOperation::RenameItem` so it
/// integrates with UAC elevation prompts (e.g. `C:\Users\Public\Desktop`),
/// Windows Explorer's Undo stack (`Ctrl+Z`), and `SHChangeNotify`.
/// Returns `Ok(true)` on rename, `Ok(false)` if cancelled/aborted by the user,
/// or `Err(reason)` on failure.
pub fn shell_rename_item(old_path: &str, new_name: &str) -> Result<bool, String> {
    let old_p = Path::new(old_path);
    let new_p = old_p.parent().map(|parent| parent.join(new_name));
    unsafe {
        let _ = OleInitialize(None);
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let op: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_INPROC_SERVER)
            .map_err(|e| format!("无法创建 IFileOperation: {e}"))?;
        op.SetOperationFlags(FOF_ALLOWUNDO | FOF_NOCONFIRMMKDIR | FOFX_ADDUNDORECORD)
            .map_err(|e| format!("SetOperationFlags 失败: {e}"))?;
        let old_w = to_wide(old_path);
        let new_w = to_wide(new_name);
        let item: IShellItem = SHCreateItemFromParsingName(PCWSTR(old_w.as_ptr()), None)
            .map_err(|e| format!("SHCreateItemFromParsingName 失败: {e}"))?;
        op.RenameItem(&item, PCWSTR(new_w.as_ptr()), None)
            .map_err(|e| format!("RenameItem 失败: {e}"))?;
        match op.PerformOperations() {
            Ok(()) => {
                let aborted = op.GetAnyOperationsAborted().map(|b| b.as_bool()).unwrap_or(false);
                if aborted {
                    return Ok(false);
                }
                if let Some(ref np) = new_p {
                    let np_w = to_wide(&np.to_string_lossy());
                    SHChangeNotify(
                        SHCNE_RENAMEITEM,
                        SHCNF_PATHW,
                        Some(old_w.as_ptr() as *const _),
                        Some(np_w.as_ptr() as *const _),
                    );
                }
                Ok(true)
            }
            Err(e) => {
                // HRESULT_FROM_WIN32(ERROR_CANCELLED) = 0x800704C7
                if e.code().0 as u32 == 0x8007_04C7 {
                    Ok(false)
                } else {
                    Err(e.to_string())
                }
            }
        }
    }
}

/// Shows native Explorer Shell Context Menu for `paths`.
/// When `allow_rename` is true and a single item is selected, ensures a working "Rename"
/// entry is present and intercepts the `rename` verb so callers can display an in-app
/// rename dialog (standalone `IContextMenu` hosts without `IShellView` often omit or
/// silently ignore native `rename`).
pub fn show_shell_context_menu_with_rename(
    paths: &[String],
    screen_x: i32,
    screen_y: i32,
    custom_items: &[ShellCustomItem],
    allow_rename: bool,
) -> anyhow::Result<ShellMenuOutcome> {
    if paths.is_empty() {
        return Ok(ShellMenuOutcome::Cancelled);
    }
    unsafe {
        let _ = OleInitialize(None);
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);

        // Group check: all paths share parent directory?
        let same_parent = are_paths_in_same_parent(paths);
        let target_paths: &[String] = if same_parent { paths } else { &paths[..1] };

        let mut abs_pidls: Vec<*mut ITEMIDLIST> = Vec::new();
        let mut child_pidls: Vec<*const ITEMIDLIST> = Vec::new();
        let mut folder: Option<IShellFolder> = None;

        for p in target_paths {
            let wp = to_wide(p);
            let mut pidl: *mut ITEMIDLIST = std::ptr::null_mut();
            if SHParseDisplayName(PCWSTR(wp.as_ptr()), None, &mut pidl, 0, None).is_err()
                || pidl.is_null()
            {
                continue;
            }
            let mut child: *mut ITEMIDLIST = std::ptr::null_mut();
            match SHBindToParent::<IShellFolder>(pidl, Some(&mut child)) {
                Ok(sf) => {
                    if folder.is_none() {
                        folder = Some(sf);
                    }
                    abs_pidls.push(pidl);
                    child_pidls.push(child as *const ITEMIDLIST);
                }
                Err(_) => {
                    CoTaskMemFree(Some(pidl as *const _));
                }
            }
        }

        let Some(sf) = folder else {
            for p in abs_pidls {
                CoTaskMemFree(Some(p as *const _));
            }
            anyhow::bail!("无法绑定 Shell 目录");
        };

        let host = create_shell_menu_host()?;
        let ctx: IContextMenu = match sf.GetUIObjectOf(host, &child_pidls, None) {
            Ok(c) => c,
            Err(e) => {
                let _ = DestroyWindow(host);
                for p in abs_pidls {
                    CoTaskMemFree(Some(p as *const _));
                }
                return Err(e.into());
            }
        };
        let outcome = run_shell_context_menu_with_host(
            host,
            &ctx,
            screen_x,
            screen_y,
            custom_items,
            Some(paths),
            allow_rename && target_paths.len() == 1,
        )?;

        for p in abs_pidls {
            CoTaskMemFree(Some(p as *const _));
        }

        Ok(outcome)
    }
}

/// Shows the native Windows Explorer background context menu (View, Sort by, Refresh, Display settings, Personalize, New, etc.).
/// When `dir_path` is empty, uses the virtual Desktop shell folder (`SHGetDesktopFolder()`) directly so it matches
/// the exact native context menu shown on empty Windows desktop space.
pub fn show_shell_background_menu(
    dir_path: &str,
    screen_x: i32,
    screen_y: i32,
) -> anyhow::Result<()> {
    unsafe {
        let _ = OleInitialize(None);
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let host = create_shell_menu_host()?;
        let desktop_sf = SHGetDesktopFolder()?;
        let mut pidl: *mut ITEMIDLIST = std::ptr::null_mut();
        let folder: IShellFolder = if !dir_path.trim().is_empty() {
            let wp = to_wide(dir_path.trim());
            if SHParseDisplayName(PCWSTR(wp.as_ptr()), None, &mut pidl, 0, None).is_ok()
                && !pidl.is_null()
            {
                desktop_sf
                    .BindToObject::<_, IShellFolder>(pidl, None)
                    .unwrap_or_else(|_| desktop_sf.clone())
            } else {
                desktop_sf.clone()
            }
        } else {
            desktop_sf.clone()
        };

        let ctx_res: windows::core::Result<IContextMenu> = folder.CreateViewObject(host);
        if !pidl.is_null() {
            CoTaskMemFree(Some(pidl as *const _));
        }
        let ctx = match ctx_res {
            Ok(c) => c,
            Err(e) => {
                let _ = DestroyWindow(host);
                return Err(e.into());
            }
        };
        let _ = run_shell_context_menu_with_host(host, &ctx, screen_x, screen_y, &[], None, false)?;
        Ok(())
    }
}

thread_local! {
    /// Holds recently used shell menu host windows on the owning UI thread so async
    /// `IContextMenu::InvokeCommand` dialogs (e.g. Properties, archive tools, cloud extensions)
    /// do not immediately lose their parent HWND. Expired hosts are destroyed safely on the
    /// same UI thread when the next menu opens.
    static DEFERRED_SHELL_HOSTS: std::cell::RefCell<Vec<(Instant, isize)>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

unsafe fn create_shell_menu_host() -> anyhow::Result<HWND> {
    DEFERRED_SHELL_HOSTS.with(|q| {
        let mut list = q.borrow_mut();
        list.retain(|(created, raw)| {
            if created.elapsed() >= Duration::from_secs(15) {
                if *raw != 0 {
                    let _ = DestroyWindow(HWND(*raw as *mut _));
                }
                false
            } else {
                true
            }
        });
    });

    let hinst = GetModuleHandleW(None).unwrap_or_default();
    let cls_name = to_wide("DesktopOrganizerShellMenuHost");
    let wc = WNDCLASSW {
        lpfnWndProc: Some(shell_menu_host_proc),
        hInstance: hinst.into(),
        lpszClassName: PCWSTR(cls_name.as_ptr()),
        ..Default::default()
    };
    let _ = RegisterClassW(&wc);
    let host = CreateWindowExW(
        WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
        PCWSTR(cls_name.as_ptr()),
        PCWSTR::null(),
        WS_POPUP,
        0,
        0,
        0,
        0,
        HWND::default(),
        HMENU::default(),
        hinst,
        None,
    )?;
    Ok(host)
}

unsafe fn query_menu_verb(ctx: &IContextMenu, verb_id: usize) -> String {
    let mut wbuf = [0u16; 128];
    if ctx
        .GetCommandString(
            verb_id,
            GCS_VERBW,
            None,
            windows::core::PSTR(wbuf.as_mut_ptr() as *mut u8),
            wbuf.len() as u32,
        )
        .is_ok()
    {
        let nul = wbuf.iter().position(|&c| c == 0).unwrap_or(wbuf.len());
        let s = String::from_utf16_lossy(&wbuf[..nul]).trim().to_ascii_lowercase();
        if !s.is_empty() {
            return s;
        }
    }
    let mut abuf = [0u8; 128];
    if ctx
        .GetCommandString(
            verb_id,
            GCS_VERBA,
            None,
            windows::core::PSTR(abuf.as_mut_ptr()),
            abuf.len() as u32,
        )
        .is_ok()
    {
        let nul = abuf.iter().position(|&c| c == 0).unwrap_or(abuf.len());
        return String::from_utf8_lossy(&abuf[..nul]).trim().to_ascii_lowercase();
    }
    String::new()
}

unsafe fn run_shell_context_menu_with_host(
    host: HWND,
    ctx: &IContextMenu,
    screen_x: i32,
    screen_y: i32,
    custom_items: &[ShellCustomItem],
    selected_paths: Option<&[String]>,
    allow_rename: bool,
) -> anyhow::Result<ShellMenuOutcome> {
    let hmenu = CreatePopupMenu()?;
    ctx.QueryContextMenu(
        hmenu,
        0,
        ID_CMD_FIRST,
        ID_CMD_LAST,
        CMF_NORMAL | CMF_EXPLORE | CMF_CANRENAME,
    )?;

    // Ensure a visible "Rename" menu item when a single item is selected.
    // On many Win10/Win11 systems without an Explorer IShellView host, `QueryContextMenu`
    // omits "rename" even when `CMF_CANRENAME` is passed.
    if allow_rename {
        let count = GetMenuItemCount(hmenu);
        let mut has_rename = false;
        let mut delete_pos: Option<u32> = None;
        let mut props_pos: Option<u32> = None;
        for i in 0..count {
            let id = GetMenuItemID(hmenu, i);
            if (ID_CMD_FIRST..=ID_CMD_LAST).contains(&id) {
                let verb = query_menu_verb(ctx, (id - ID_CMD_FIRST) as usize);
                if verb == "rename" {
                    has_rename = true;
                    break;
                } else if verb == "delete" {
                    delete_pos = Some(i as u32);
                } else if verb == "properties" {
                    props_pos = Some(i as u32);
                }
            }
        }
        if !has_rename {
            let insert_pos = delete_pos
                .map(|p| p + 1)
                .or(props_pos)
                .unwrap_or(count.max(0) as u32);
            let lbl = to_wide(crate::i18n::tr("重命名(&M)", "Rename(&M)"));
            let _ = InsertMenuW(
                hmenu,
                insert_pos,
                MF_BYPOSITION | MF_STRING,
                ID_RENAME_FALLBACK as usize,
                PCWSTR(lbl.as_ptr()),
            );
        }
    }

    if !custom_items.is_empty() {
        let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, PCWSTR::null());
        append_custom_items(hmenu, custom_items);
    }

    let cm2: Option<IContextMenu2> = ctx.cast().ok();
    let cm3: Option<IContextMenu3> = ctx.cast().ok();
    ACTIVE_CTX2.store(
        cm2.as_ref().map(|c| c as *const _ as isize).unwrap_or(0),
        Ordering::SeqCst,
    );
    ACTIVE_CTX3.store(
        cm3.as_ref().map(|c| c as *const _ as isize).unwrap_or(0),
        Ordering::SeqCst,
    );

    let prev_fg = GetForegroundWindow();
    try_force_foreground(host);
    let cmd = TrackPopupMenuEx(
        hmenu,
        (TPM_RETURNCMD | TPM_RIGHTBUTTON).0,
        screen_x,
        screen_y,
        host,
        None,
    )
    .0 as u32;
    let _ = PostMessageW(host, windows::Win32::UI::WindowsAndMessaging::WM_NULL, WPARAM(0), LPARAM(0));

    ACTIVE_CTX2.store(0, Ordering::SeqCst);
    ACTIVE_CTX3.store(0, Ordering::SeqCst);

    let mut outcome = ShellMenuOutcome::Cancelled;
    if cmd == ID_RENAME_FALLBACK {
        outcome = ShellMenuOutcome::Rename;
    } else if cmd >= ID_CUSTOM_BASE {
        outcome = ShellMenuOutcome::Custom(cmd);
    } else if (ID_CMD_FIRST..=ID_CMD_LAST).contains(&cmd) {
        let verb_id = (cmd - ID_CMD_FIRST) as usize;
        let verb = query_menu_verb(ctx, verb_id);
        if allow_rename && verb == "rename" {
            outcome = ShellMenuOutcome::Rename;
        } else {
            const CMIC_MASK_UNICODE: u32 = 0x0000_4000;
            const CMIC_MASK_ASYNCOK: u32 = 0x0010_0000;
            let ici = CMINVOKECOMMANDINFOEX {
                cbSize: std::mem::size_of::<CMINVOKECOMMANDINFOEX>() as u32,
                fMask: CMIC_MASK_UNICODE | CMIC_MASK_PTINVOKE | CMIC_MASK_ASYNCOK,
                hwnd: host,
                lpVerb: windows::core::PCSTR(verb_id as *const u8),
                lpVerbW: PCWSTR(verb_id as *const u16),
                nShow: SW_SHOWNORMAL.0,
                ptInvoke: POINT {
                    x: screen_x,
                    y: screen_y,
                },
                ..Default::default()
            };
            if let Err(e) = ctx.InvokeCommand(&ici as *const CMINVOKECOMMANDINFOEX as *const _) {
                diag::error(&format!("ShellContextMenu InvokeCommand 失败 (verb={}): {}", verb, e));
            }
            outcome = ShellMenuOutcome::Invoked;

            // Preserve the live Explorer Shell IDataObject on the clipboard so Explorer,
            // Directory Opus, and other targets see Preferred DropEffect (1=Copy, 2=Move) and can
            // report Performed DropEffect without any premature OleFlushClipboard teardown or
            // OpenClipboard race wiping Shell IDList Array.
            if verb == "copy" || verb == "cut" {
                let is_cut = verb == "cut";
                if let Some(paths) = selected_paths {
                    let (has_hdrop, eff) = read_ole_clipboard_file_state();
                    let needs_repair = if !has_hdrop {
                        true
                    } else if let Some(v) = eff {
                        if is_cut {
                            v != DROPEFFECT_MOVE.0
                        } else {
                            v == DROPEFFECT_MOVE.0
                        }
                    } else {
                        false
                    };
                    if needs_repair {
                        let _ = set_clipboard_files(paths, is_cut);
                    }
                }
            }
        }
    }

    let _ = DestroyMenu(hmenu);
    if matches!(outcome, ShellMenuOutcome::Invoked) {
        // Keep the owning host HWND alive briefly on this UI thread for async Shell extensions.
        DEFERRED_SHELL_HOSTS.with(|q| {
            q.borrow_mut().push((Instant::now(), host.0 as isize));
        });
    } else {
        let _ = DestroyWindow(host);
    }
    if !prev_fg.0.is_null() {
        let _ = SetForegroundWindow(prev_fg);
    }

    Ok(outcome)
}

unsafe fn append_custom_items(hmenu: HMENU, items: &[ShellCustomItem]) {
    for item in items {
        if item.is_separator {
            let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, PCWSTR::null());
        } else if !item.children.is_empty() {
            if let Ok(sub) = CreatePopupMenu() {
                append_custom_items(sub, &item.children);
                let w = to_wide(&item.label);
                let _ = AppendMenuW(hmenu, MF_POPUP, sub.0 as usize, PCWSTR(w.as_ptr()));
            }
        } else {
            let w = to_wide(&item.label);
            let _ = AppendMenuW(hmenu, MF_STRING, item.id as usize, PCWSTR(w.as_ptr()));
        }
    }
}

/// Turns all displays off (`on = false`) or wakes them back up (`on = true`).
pub fn set_monitor_power(on: bool) {
    std::thread::spawn(move || unsafe {
        use windows::Win32::System::Power::{
            SetThreadExecutionState, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED,
        };
        use windows::Win32::UI::Input::KeyboardAndMouse::{
            SendInput, INPUT, INPUT_0, INPUT_MOUSE, MOUSEEVENTF_MOVE, MOUSEINPUT,
        };
        use windows::Win32::UI::WindowsAndMessaging::{
            SendNotifyMessageW, HWND_BROADCAST, SC_MONITORPOWER, WM_SYSCOMMAND,
        };

        if on {
            let _ = SetThreadExecutionState(ES_DISPLAY_REQUIRED | ES_SYSTEM_REQUIRED);
            let _ = SendNotifyMessageW(
                HWND_BROADCAST,
                WM_SYSCOMMAND,
                WPARAM(SC_MONITORPOWER as usize),
                LPARAM(-1),
            );
            let inp = INPUT {
                r#type: INPUT_MOUSE,
                Anonymous: INPUT_0 {
                    mi: MOUSEINPUT {
                        dx: 0,
                        dy: 0,
                        mouseData: 0,
                        dwFlags: MOUSEEVENTF_MOVE,
                        time: 0,
                        dwExtraInfo: 0,
                    },
                },
            };
            let _ = SendInput(&[inp], std::mem::size_of::<INPUT>() as i32);
        } else {
            // Brief delay so hotkey key-up does not immediately wake the display.
            std::thread::sleep(std::time::Duration::from_millis(220));
            let _ = SendNotifyMessageW(
                HWND_BROADCAST,
                WM_SYSCOMMAND,
                WPARAM(SC_MONITORPOWER as usize),
                LPARAM(2),
            );
        }
    });
}

/// Returns true when another application (excluding Windows desktop/taskbar shells
/// and our own windows) is currently running fullscreen on its monitor.
pub fn is_foreground_fullscreen() -> bool {
    unsafe {
        let fg = GetForegroundWindow();
        if fg.0.is_null() || IsIconic(fg).as_bool() || !IsWindowVisible(fg).as_bool() {
            return false;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(fg, Some(&mut pid));
        if pid == std::process::id() {
            return false;
        }
        let mut cls_buf = [0u16; 128];
        let len = GetClassNameW(fg, &mut cls_buf) as usize;
        if len > 0 {
            let cls = String::from_utf16_lossy(&cls_buf[..len]);
            if matches!(
                cls.as_str(),
                "Progman"
                    | "WorkerW"
                    | "Shell_TrayWnd"
                    | "Shell_SecondaryTrayWnd"
                    | "XamlExplorerHostWindow"
                    | "Windows.UI.Core.CoreWindow"
            ) {
                return false;
            }
        }
        let mut wr = RECT::default();
        if GetWindowRect(fg, &mut wr).is_err() {
            return false;
        }
        let mon = MonitorFromWindow(fg, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(mon, &mut mi).as_bool() {
            return false;
        }
        let mr = mi.rcMonitor;
        wr.left <= mr.left + 2
            && wr.top <= mr.top + 2
            && wr.right >= mr.right - 2
            && wr.bottom >= mr.bottom - 2
    }
}

#[cfg(test)]
mod tests {
    use super::is_valid_desktop_hierarchy;

    #[test]
    fn rejects_explorer_folder_dialog_and_third_party_listviews() {
        // Explorer folder window: CabinetWClass -> ... -> SHELLDLL_DefView -> SysListView32
        assert!(!is_valid_desktop_hierarchy(
            "SysListView32",
            "SHELLDLL_DefView",
            false,
            false,
            "CabinetWClass",
            false,
            true,
        ));
        // File Open/Save dialog: #32770 -> SHELLDLL_DefView -> SysListView32
        assert!(!is_valid_desktop_hierarchy(
            "SysListView32",
            "SHELLDLL_DefView",
            false,
            false,
            "#32770",
            false,
            false,
        ));
        // Third-party app ListView or spoofed WorkerW
        assert!(!is_valid_desktop_hierarchy(
            "SysListView32",
            "MyAppMainPanel",
            false,
            false,
            "MyAppMainWnd",
            false,
            false,
        ));
        assert!(!is_valid_desktop_hierarchy(
            "WorkerW",
            "",
            false,
            false,
            "WorkerW",
            true,
            false,
        ));
    }

    #[test]
    fn accepts_true_desktop_progman_and_workerw_targets() {
        // Classic Win10/11 desktop: WorkerW -> SHELLDLL_DefView -> SysListView32
        assert!(is_valid_desktop_hierarchy(
            "SysListView32",
            "SHELLDLL_DefView",
            false,
            true,
            "WorkerW",
            true,
            true,
        ));
        // Progman -> SHELLDLL_DefView -> SysListView32
        assert!(is_valid_desktop_hierarchy(
            "SysListView32",
            "SHELLDLL_DefView",
            false,
            true,
            "Progman",
            true,
            true,
        ));
        // Empty wallpaper WorkerW or Progman background directly
        assert!(is_valid_desktop_hierarchy(
            "WorkerW",
            "",
            false,
            false,
            "WorkerW",
            true,
            true,
        ));
        assert!(is_valid_desktop_hierarchy(
            "SHELLDLL_DefView",
            "Progman",
            true,
            false,
            "Progman",
            true,
            true,
        ));
    }

    #[test]
    fn set_clipboard_files_writes_hdrop_and_preferred_drop_effect() {
        let tmp = std::env::temp_dir().join(format!("da_clip_test_{}.txt", std::process::id()));
        std::fs::write(&tmp, b"clipboard-test").unwrap();
        let path_str = tmp.to_string_lossy().to_string();

        assert!(super::set_clipboard_files(&[path_str.clone()], true));
        let (has_drop_cut, eff_cut) = super::read_clipboard_file_state();
        assert!(has_drop_cut);
        assert_eq!(eff_cut, Some(super::DROPEFFECT_MOVE.0));

        assert!(super::set_clipboard_files(&[path_str], false));
        let (has_drop_copy, eff_copy) = super::read_clipboard_file_state();
        assert!(has_drop_copy);
        assert_eq!(eff_copy, Some(super::DROPEFFECT_COPY.0));

        // Clear synthetic test data from global clipboard
        unsafe {
            let _ = super::OleSetClipboard(None);
            if super::OpenClipboard(super::HWND::default()).is_ok() {
                let _ = super::EmptyClipboard();
                let _ = super::CloseClipboard();
            }
        }
        let _ = std::fs::remove_file(&tmp);
    }

    #[test]
    fn shell_cut_preserves_live_move_effect_and_moves_file_on_paste() {
        use windows::Win32::System::Com::{CoInitializeEx, CoTaskMemFree, COINIT_APARTMENTTHREADED};
        use windows::Win32::System::Ole::OleInitialize;
        use windows::Win32::UI::Shell::{
            SHBindToParent, SHGetDesktopFolder, SHParseDisplayName, CMF_CANRENAME, CMF_EXPLORE,
            CMF_NORMAL, CMINVOKECOMMANDINFO, IContextMenu, IShellFolder, Common::ITEMIDLIST,
        };
        use windows::Win32::UI::WindowsAndMessaging::{
            CreatePopupMenu, DestroyMenu, DestroyWindow, GetMenuItemCount, GetMenuItemID,
        };

        let stamp = std::process::id();
        let src_file = std::env::temp_dir().join(format!("da_live_cut_src_{stamp}.txt"));
        let dst_dir = std::env::temp_dir().join(format!("da_live_cut_dst_{stamp}"));
        let _ = std::fs::create_dir_all(&dst_dir);
        std::fs::write(&src_file, b"cut-move-test").unwrap();
        let path_str = src_file.to_string_lossy().to_string();

        unsafe {
            let _ = OleInitialize(None);
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let host = super::create_shell_menu_host().unwrap();
            let wp = super::to_wide(&path_str);
            let mut pidl: *mut ITEMIDLIST = std::ptr::null_mut();
            SHParseDisplayName(super::PCWSTR(wp.as_ptr()), None, &mut pidl, 0, None).unwrap();
            let mut child: *mut ITEMIDLIST = std::ptr::null_mut();
            let sf = SHBindToParent::<IShellFolder>(pidl, Some(&mut child)).unwrap();
            let ctx: IContextMenu = sf.GetUIObjectOf(host, &[child as *const ITEMIDLIST], None).unwrap();
            let hmenu = CreatePopupMenu().unwrap();
            ctx.QueryContextMenu(hmenu, 0, 1, 0x7FFF, CMF_NORMAL | CMF_EXPLORE | CMF_CANRENAME).unwrap();
            let count = GetMenuItemCount(hmenu);
            let cut_vid = (0..count)
                .filter_map(|i| {
                    let id = GetMenuItemID(hmenu, i);
                    if id != u32::MAX && id >= 1 && id < 0x7FFF {
                        let vid = (id - 1) as usize;
                        (super::query_menu_verb(&ctx, vid) == "cut").then_some(vid)
                    } else {
                        None
                    }
                })
                .next()
                .expect("expected 'cut' verb in Shell context menu");

            let ici = CMINVOKECOMMANDINFO {
                cbSize: std::mem::size_of::<CMINVOKECOMMANDINFO>() as u32,
                hwnd: host,
                lpVerb: windows::core::PCSTR(cut_vid as *const u8),
                nShow: 1,
                ..Default::default()
            };
            ctx.InvokeCommand(&ici).expect("InvokeCommand cut");

            let (has_hdrop, eff) = super::read_ole_clipboard_file_state();
            assert!(has_hdrop);
            assert_eq!(eff, Some(super::DROPEFFECT_MOVE.0));

            let _ = DestroyWindow(host);
            let _ = DestroyMenu(hmenu);
            CoTaskMemFree(Some(pidl as *const _));

            // Perform real Windows Shell Paste via destination background IContextMenu
            let dst_w = super::to_wide(&dst_dir.to_string_lossy());
            let desktop_sf = SHGetDesktopFolder().unwrap();
            let mut dst_pidl: *mut ITEMIDLIST = std::ptr::null_mut();
            SHParseDisplayName(super::PCWSTR(dst_w.as_ptr()), None, &mut dst_pidl, 0, None).unwrap();
            let dst_sf: IShellFolder = desktop_sf.BindToObject(dst_pidl, None).unwrap();
            let dst_host = super::create_shell_menu_host().unwrap();
            let bg_ctx: IContextMenu = dst_sf.CreateViewObject(dst_host).unwrap();
            let bg_menu = CreatePopupMenu().unwrap();
            bg_ctx.QueryContextMenu(bg_menu, 0, 1, 0x7FFF, CMF_NORMAL | CMF_EXPLORE).unwrap();
            let paste_verb = std::ffi::CString::new("paste").unwrap();
            let p_ici = CMINVOKECOMMANDINFO {
                cbSize: std::mem::size_of::<CMINVOKECOMMANDINFO>() as u32,
                hwnd: dst_host,
                lpVerb: windows::core::PCSTR(paste_verb.as_ptr() as *const u8),
                nShow: 1,
                ..Default::default()
            };
            bg_ctx.InvokeCommand(&p_ici).expect("InvokeCommand paste");
            let _ = DestroyWindow(dst_host);
            let _ = DestroyMenu(bg_menu);
            CoTaskMemFree(Some(dst_pidl as *const _));

            let _ = super::OleSetClipboard(None);
            if super::OpenClipboard(super::HWND::default()).is_ok() {
                let _ = super::EmptyClipboard();
                let _ = super::CloseClipboard();
            }
        }

        let moved_dst = dst_dir.join(src_file.file_name().unwrap());
        assert!(!src_file.exists(), "source file should have been moved away");
        assert!(moved_dst.exists(), "destination file should exist after move");
        let _ = std::fs::remove_dir_all(&dst_dir);
        let _ = std::fs::remove_file(&src_file);
    }
}

#[implement(IDropSource)]
struct FileDropSource;

impl IDropSource_Impl for FileDropSource_Impl {
    fn QueryContinueDrag(
        &self,
        fescapepressed: BOOL,
        grfkeystate: MODIFIERKEYS_FLAGS,
    ) -> HRESULT {
        if fescapepressed.as_bool() {
            return DRAGDROP_S_CANCEL;
        }
        // MK_LBUTTON = 0x0001
        if (grfkeystate.0 & 0x0001) == 0 {
            return DRAGDROP_S_DROP;
        }
        S_OK
    }

    fn GiveFeedback(&self, _dweffect: DROPEFFECT) -> HRESULT {
        DRAGDROP_S_USEDEFAULTCURSORS
    }
}

#[implement(IDataObject)]
struct FileDropDataObject {
    utf16_multi_sz: Vec<u16>,
    preferred_drop_effect: Option<u32>,
}

impl FileDropDataObject {
    fn build_hdrop(&self) -> windows::core::Result<HGLOBAL> {
        alloc_hdrop_hglobal(&self.utf16_multi_sz)
    }
}

const CF_HDROP_FMT: u16 = 15;

fn alloc_dword_hglobal(val: u32) -> windows::core::Result<HGLOBAL> {
    unsafe {
        let hmem = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, std::mem::size_of::<u32>())?;
        let ptr = GlobalLock(hmem) as *mut u32;
        if ptr.is_null() {
            return Err(windows::core::Error::from_win32());
        }
        *ptr = val;
        let _ = GlobalUnlock(hmem);
        Ok(hmem)
    }
}

impl IDataObject_Impl for FileDropDataObject_Impl {
    fn GetData(&self, pformatetcin: *const FORMATETC) -> windows::core::Result<STGMEDIUM> {
        if pformatetcin.is_null() {
            return Err(DV_E_FORMATETC.into());
        }
        let fmt = unsafe { &*pformatetcin };
        if (fmt.tymed & (TYMED_HGLOBAL.0 as u32)) == 0 {
            return Err(DV_E_FORMATETC.into());
        }
        if fmt.cfFormat == CF_HDROP_FMT {
            let hmem = self.build_hdrop()?;
            return Ok(STGMEDIUM {
                tymed: TYMED_HGLOBAL.0 as u32,
                u: windows::Win32::System::Com::STGMEDIUM_0 { hGlobal: hmem },
                pUnkForRelease: std::mem::ManuallyDrop::new(None),
            });
        }
        let cf_eff = preferred_drop_effect_format() as u16;
        if let Some(eff) = self.preferred_drop_effect {
            if cf_eff != 0 && fmt.cfFormat == cf_eff {
                let hmem = alloc_dword_hglobal(eff)?;
                return Ok(STGMEDIUM {
                    tymed: TYMED_HGLOBAL.0 as u32,
                    u: windows::Win32::System::Com::STGMEDIUM_0 { hGlobal: hmem },
                    pUnkForRelease: std::mem::ManuallyDrop::new(None),
                });
            }
        }
        Err(DV_E_FORMATETC.into())
    }

    fn GetDataHere(
        &self,
        _pformatetc: *const FORMATETC,
        _pmedium: *mut STGMEDIUM,
    ) -> windows::core::Result<()> {
        Err(E_NOTIMPL.into())
    }

    fn QueryGetData(&self, pformatetc: *const FORMATETC) -> HRESULT {
        if pformatetc.is_null() {
            return DV_E_FORMATETC;
        }
        let fmt = unsafe { &*pformatetc };
        if (fmt.tymed & (TYMED_HGLOBAL.0 as u32)) == 0 {
            return DV_E_FORMATETC;
        }
        if fmt.cfFormat == CF_HDROP_FMT {
            return S_OK;
        }
        let cf_eff = preferred_drop_effect_format() as u16;
        if self.preferred_drop_effect.is_some() && cf_eff != 0 && fmt.cfFormat == cf_eff {
            S_OK
        } else {
            DV_E_FORMATETC
        }
    }

    fn GetCanonicalFormatEtc(
        &self,
        _pformatectin: *const FORMATETC,
        pformatetcout: *mut FORMATETC,
    ) -> HRESULT {
        if !pformatetcout.is_null() {
            unsafe {
                (*pformatetcout).ptd = std::ptr::null_mut();
            }
        }
        windows::Win32::Foundation::DATA_S_SAMEFORMATETC
    }

    fn SetData(
        &self,
        _pformatetc: *const FORMATETC,
        _pmedium: *const STGMEDIUM,
        _frelease: BOOL,
    ) -> windows::core::Result<()> {
        Ok(())
    }

    fn EnumFormatEtc(&self, dwdirection: u32) -> windows::core::Result<IEnumFORMATETC> {
        if dwdirection != DATADIR_GET.0 as u32 {
            return Err(E_NOTIMPL.into());
        }
        let mut fmts = vec![FORMATETC {
            cfFormat: CF_HDROP_FMT,
            ptd: std::ptr::null_mut(),
            dwAspect: DVASPECT_CONTENT.0,
            lindex: -1,
            tymed: TYMED_HGLOBAL.0 as u32,
        }];
        let cf_eff = preferred_drop_effect_format() as u16;
        if self.preferred_drop_effect.is_some() && cf_eff != 0 {
            fmts.push(FORMATETC {
                cfFormat: cf_eff,
                ptd: std::ptr::null_mut(),
                dwAspect: DVASPECT_CONTENT.0,
                lindex: -1,
                tymed: TYMED_HGLOBAL.0 as u32,
            });
        }
        unsafe { SHCreateStdEnumFmtEtc(&fmts) }
    }

    fn DAdvise(
        &self,
        _pformatetc: *const FORMATETC,
        _advf: u32,
        _padvsink: Option<&IAdviseSink>,
    ) -> windows::core::Result<u32> {
        Err(windows::Win32::Foundation::OLE_E_ADVISENOTSUPPORTED.into())
    }

    fn DUnadvise(&self, _dwconnection: u32) -> windows::core::Result<()> {
        Err(windows::Win32::Foundation::OLE_E_ADVISENOTSUPPORTED.into())
    }

    fn EnumDAdvise(&self) -> windows::core::Result<IEnumSTATDATA> {
        Err(windows::Win32::Foundation::OLE_E_ADVISENOTSUPPORTED.into())
    }
}

/// Initiates a standard Windows OLE `CF_HDROP` drag-and-drop operation so users can drag files
/// or folders out of desktop boxes into external applications (browsers, chats, Explorer, etc.).
pub fn start_file_drag_drop(paths: &[String]) -> bool {
    let valid: Vec<&str> = paths
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty() && !s.starts_with("::{") && Path::new(s).exists())
        .collect();
    if valid.is_empty() {
        return false;
    }

    let mut utf16_multi_sz: Vec<u16> = Vec::new();
    for p in valid {
        utf16_multi_sz.extend(p.encode_utf16());
        utf16_multi_sz.push(0);
    }
    utf16_multi_sz.push(0);

    unsafe {
        let _ = OleInitialize(None);
        let data_obj: IDataObject = FileDropDataObject {
            utf16_multi_sz,
            preferred_drop_effect: None,
        }
        .into();
        let drop_src: IDropSource = FileDropSource.into();
        let mut effect = DROPEFFECT(0);
        let hr = DoDragDrop(
            &data_obj,
            &drop_src,
            DROPEFFECT_COPY | DROPEFFECT_MOVE | DROPEFFECT_LINK,
            &mut effect,
        );
        let _ = hr;
        hr == DRAGDROP_S_DROP || effect.0 != 0
    }
}

fn build_utf16_multi_sz(paths: &[String]) -> Option<Vec<u16>> {
    let valid: Vec<&str> = paths
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty() && !s.starts_with("::{") && Path::new(s).exists())
        .collect();
    if valid.is_empty() {
        return None;
    }
    let mut utf16_multi_sz: Vec<u16> = Vec::new();
    for p in valid {
        utf16_multi_sz.extend(p.encode_utf16());
        utf16_multi_sz.push(0);
    }
    utf16_multi_sz.push(0);
    Some(utf16_multi_sz)
}

fn alloc_hdrop_hglobal(utf16_multi_sz: &[u16]) -> windows::core::Result<HGLOBAL> {
    let drop_sz = std::mem::size_of::<DROPFILES>();
    let data_bytes = utf16_multi_sz.len() * std::mem::size_of::<u16>();
    let total = drop_sz + data_bytes;
    unsafe {
        let hmem = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, total)?;
        let ptr = GlobalLock(hmem) as *mut u8;
        if ptr.is_null() {
            return Err(windows::core::Error::from_win32());
        }
        let df = ptr as *mut DROPFILES;
        (*df).pFiles = drop_sz as u32;
        (*df).pt = POINT { x: 0, y: 0 };
        (*df).fNC = BOOL(0);
        (*df).fWide = BOOL(1);
        std::ptr::copy_nonoverlapping(
            utf16_multi_sz.as_ptr() as *const u8,
            ptr.add(drop_sz),
            data_bytes,
        );
        let _ = GlobalUnlock(hmem);
        Ok(hmem)
    }
}

fn preferred_drop_effect_format() -> u32 {
    let name = to_wide("Preferred DropEffect");
    unsafe { RegisterClipboardFormatW(PCWSTR(name.as_ptr())) }
}

/// Reads current `(has_cf_hdrop, preferred_drop_effect)` from the Windows clipboard.
pub fn read_clipboard_file_state() -> (bool, Option<u32>) {
    unsafe {
        let has_hdrop = IsClipboardFormatAvailable(CF_HDROP_FMT as u32).is_ok();
        let cf_eff = preferred_drop_effect_format();
        let mut eff = None;
        if cf_eff != 0 && IsClipboardFormatAvailable(cf_eff).is_ok() {
            for _ in 0..5 {
                if OpenClipboard(HWND::default()).is_ok() {
                    if let Ok(h) = GetClipboardData(cf_eff) {
                        let hg = HGLOBAL(h.0);
                        let p = GlobalLock(hg) as *const u32;
                        if !p.is_null() {
                            eff = Some(*p);
                            let _ = GlobalUnlock(hg);
                        }
                    }
                    let _ = CloseClipboard();
                    break;
                }
                thread::sleep(Duration::from_millis(10));
            }
        }
        (has_hdrop, eff)
    }
}

/// Flushes any live OLE clipboard data object rendered by this process before exit.
pub fn flush_ole_clipboard() {
    unsafe {
        let _ = OleFlushClipboard();
    }
}

/// Reads `(has_cf_hdrop, preferred_drop_effect)` via COM `OleGetClipboard` without
/// calling `OpenClipboard`, avoiding lock contention with clipboard history / listeners.
pub fn read_ole_clipboard_file_state() -> (bool, Option<u32>) {
    unsafe {
        let _ = OleInitialize(None);
        let Ok(obj) = OleGetClipboard() else {
            return read_clipboard_file_state();
        };
        let f_drop = FORMATETC {
            cfFormat: CF_HDROP_FMT,
            ptd: std::ptr::null_mut(),
            dwAspect: DVASPECT_CONTENT.0,
            lindex: -1,
            tymed: TYMED_HGLOBAL.0 as u32,
        };
        let has_hdrop = obj.QueryGetData(&f_drop).is_ok()
            || IsClipboardFormatAvailable(CF_HDROP_FMT as u32).is_ok();

        let mut eff = None;
        let cf_eff = preferred_drop_effect_format();
        if cf_eff != 0 {
            let f_eff = FORMATETC {
                cfFormat: cf_eff as u16,
                ptd: std::ptr::null_mut(),
                dwAspect: DVASPECT_CONTENT.0,
                lindex: -1,
                tymed: TYMED_HGLOBAL.0 as u32,
            };
            if let Ok(med) = obj.GetData(&f_eff) {
                if (med.tymed & (TYMED_HGLOBAL.0 as u32)) != 0 {
                    let hg = med.u.hGlobal;
                    let p = GlobalLock(hg) as *const u32;
                    if !p.is_null() {
                        eff = Some(*p);
                        let _ = GlobalUnlock(hg);
                    }
                }
                let mut med = med;
                windows::Win32::System::Ole::ReleaseStgMedium(&mut med);
            }
        }
        if eff.is_none() {
            let (win_drop, win_eff) = read_clipboard_file_state();
            return (has_hdrop || win_drop, win_eff);
        }
        (has_hdrop, eff)
    }
}

/// Reads lowercase file paths currently on the Windows clipboard with a `DROPEFFECT_MOVE`
/// (cut) effect so overlay boxes can dim cut icons like Windows Explorer.
/// Cached by `GetClipboardSequenceNumber()` for near-zero overhead on repaint.
pub fn read_cut_clipboard_paths() -> std::collections::HashSet<String> {
    use parking_lot::Mutex;
    use std::collections::HashSet;

    static CACHE: once_cell::sync::Lazy<Mutex<(u32, HashSet<String>)>> =
        once_cell::sync::Lazy::new(|| Mutex::new((u32::MAX, HashSet::new())));

    let seq = unsafe { GetClipboardSequenceNumber() };
    {
        let g = CACHE.lock();
        if g.0 == seq {
            return g.1.clone();
        }
    }

    let mut set = HashSet::new();
    let (has_drop, eff) = read_ole_clipboard_file_state();
    if has_drop && eff == Some(DROPEFFECT_MOVE.0) {
        unsafe {
            if let Ok(obj) = OleGetClipboard() {
                let f_drop = FORMATETC {
                    cfFormat: CF_HDROP_FMT,
                    ptd: std::ptr::null_mut(),
                    dwAspect: DVASPECT_CONTENT.0,
                    lindex: -1,
                    tymed: TYMED_HGLOBAL.0 as u32,
                };
                if let Ok(mut med) = obj.GetData(&f_drop) {
                    if (med.tymed & (TYMED_HGLOBAL.0 as u32)) != 0 {
                        let hg = med.u.hGlobal;
                        let ptr = GlobalLock(hg) as *const u8;
                        if !ptr.is_null() {
                            let df = &*(ptr as *const DROPFILES);
                            let base_off = df.pFiles as usize;
                            let total_sz = windows::Win32::System::Memory::GlobalSize(hg);
                            if base_off < total_sz {
                                let payload = std::slice::from_raw_parts(
                                    ptr.add(base_off),
                                    total_sz - base_off,
                                );
                                if df.fWide.as_bool() {
                                    let mut pos = 0usize;
                                    while pos + 2 <= payload.len() {
                                        let mut u16s = Vec::new();
                                        while pos + 2 <= payload.len() {
                                            let w = u16::from_le_bytes([payload[pos], payload[pos + 1]]);
                                            pos += 2;
                                            if w == 0 {
                                                break;
                                            }
                                            u16s.push(w);
                                        }
                                        if u16s.is_empty() {
                                            break;
                                        }
                                        set.insert(String::from_utf16_lossy(&u16s).to_ascii_lowercase());
                                    }
                                }
                            }
                            let _ = GlobalUnlock(hg);
                        }
                    }
                    windows::Win32::System::Ole::ReleaseStgMedium(&mut med);
                }
            }
        }
    }

    let mut g = CACHE.lock();
    *g = (seq, set.clone());
    set
}

/// Writes `paths` to the Windows clipboard using an OLE `IDataObject` (`CF_HDROP` +
/// `"Preferred DropEffect"` = `DROPEFFECT_COPY` or `DROPEFFECT_MOVE`), falling back to
/// direct Win32 `SetClipboardData` if `OleSetClipboard` is unavailable.
pub fn set_clipboard_files(paths: &[String], is_cut: bool) -> bool {
    let Some(multi) = build_utf16_multi_sz(paths) else {
        return false;
    };
    let eff_val: u32 = if is_cut {
        DROPEFFECT_MOVE.0
    } else {
        DROPEFFECT_COPY.0
    };
    unsafe {
        let _ = OleInitialize(None);
        let data_obj: IDataObject = FileDropDataObject {
            utf16_multi_sz: multi.clone(),
            preferred_drop_effect: Some(eff_val),
        }
        .into();
        if OleSetClipboard(&data_obj).is_ok() {
            return true;
        }
    }

    let Ok(hdrop) = alloc_hdrop_hglobal(&multi) else {
        return false;
    };
    let cf_eff = preferred_drop_effect_format();
    unsafe {
        let Ok(eff_mem) = alloc_dword_hglobal(eff_val) else {
            return false;
        };
        for _ in 0..10 {
            if OpenClipboard(HWND::default()).is_ok() {
                let _ = EmptyClipboard();
                let ok_drop = SetClipboardData(CF_HDROP_FMT as u32, HANDLE(hdrop.0)).is_ok();
                let ok_eff = if cf_eff != 0 {
                    SetClipboardData(cf_eff, HANDLE(eff_mem.0)).is_ok()
                } else {
                    false
                };
                let _ = CloseClipboard();
                return ok_drop && ok_eff;
            }
            thread::sleep(Duration::from_millis(15));
        }
        false
    }
}
