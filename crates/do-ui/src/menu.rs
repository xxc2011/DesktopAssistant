use do_core::native::{to_wide, try_force_foreground};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, BITMAPINFO, BITMAPINFOHEADER,
    BI_RGB, DIB_RGB_COLORS, HBITMAP, HDC,
};
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY,
    NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow,
    GetForegroundWindow, GetMenuItemCount, InsertMenuItemW, LoadIconW, PostMessageW,
    RegisterClassW, SendMessageW, SetForegroundWindow, TrackPopupMenuEx, HMENU, ICON_BIG,
    ICON_SMALL, IDI_APPLICATION, MENUITEMINFOW, MF_CHECKED, MF_GRAYED, MF_POPUP, MF_SEPARATOR,
    MF_STRING, MFS_ENABLED, MIIM_BITMAP, MIIM_ID, MIIM_STATE, TPM_RETURNCMD, TPM_RIGHTBUTTON,
    WM_APP, WM_NULL, WM_SETICON, WNDCLASSW, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

/// Sets the executable's embedded app icon (`app.ico`, resource ID 1) as both
/// large (taskbar / Alt+Tab) and small (titlebar / switcher) icons on `hwnd`.
pub fn apply_window_app_icon(hwnd: HWND) {
    unsafe {
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let icon = LoadIconW(hinst, PCWSTR(1 as *const u16))
            .or_else(|_| LoadIconW(None, IDI_APPLICATION))
            .unwrap_or_default();
        if !icon.is_invalid() {
            let _ = SendMessageW(hwnd, WM_SETICON, WPARAM(ICON_BIG as usize), LPARAM(icon.0 as isize));
            let _ = SendMessageW(hwnd, WM_SETICON, WPARAM(ICON_SMALL as usize), LPARAM(icon.0 as isize));
        }
    }
}

pub const WM_TRAY_ICON: u32 = WM_APP + 101;
const TRAY_UID: u32 = 1;

#[derive(Debug, Clone)]
pub enum MenuEntry {
    Item {
        id: u32,
        label: String,
        checked: bool,
        disabled: bool,
    },
    Separator,
    Submenu {
        label: String,
        items: Vec<MenuEntry>,
    },
    BitmapPreview {
        bgra: Vec<u8>,
        width: u32,
        height: u32,
    },
}

impl MenuEntry {
    pub fn item(id: u32, label: impl Into<String>) -> Self {
        Self::Item {
            id,
            label: label.into(),
            checked: false,
            disabled: false,
        }
    }

    pub fn checked(id: u32, label: impl Into<String>, checked: bool) -> Self {
        Self::Item {
            id,
            label: label.into(),
            checked,
            disabled: false,
        }
    }

    pub fn disabled(label: impl Into<String>) -> Self {
        Self::Item {
            id: 0,
            label: label.into(),
            checked: false,
            disabled: true,
        }
    }

    pub fn sep() -> Self {
        Self::Separator
    }

    pub fn submenu(label: impl Into<String>, items: Vec<MenuEntry>) -> Self {
        Self::Submenu {
            label: label.into(),
            items,
        }
    }

    pub fn bitmap_preview(bgra: Vec<u8>, width: u32, height: u32) -> Self {
        Self::BitmapPreview { bgra, width, height }
    }
}

unsafe extern "system" fn popup_host_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

pub fn show_popup_menu(owner: HWND, screen_x: i32, screen_y: i32, entries: &[MenuEntry]) -> Option<u32> {
    unsafe {
        let Ok(hmenu) = CreatePopupMenu() else {
            return None;
        };
        let mut bitmaps: Vec<HBITMAP> = Vec::new();
        populate_menu(hmenu, entries, &mut bitmaps);

        // Create a temporary activating host window so TrackPopupMenuEx always owns
        // foreground focus and dismisses cleanly on any outside left-click (even when
        // invoked from a WS_EX_NOACTIVATE overlay or WH_MOUSE_LL desktop hook).
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let cls = to_wide("DesktopOrganizerPopupMenuHost");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(popup_host_proc),
            hInstance: hinst.into(),
            lpszClassName: PCWSTR(cls.as_ptr()),
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);
        let temp_host = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
            PCWSTR(cls.as_ptr()),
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
        )
        .ok();
        let host = temp_host.unwrap_or(owner);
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
        let _ = PostMessageW(host, WM_NULL, WPARAM(0), LPARAM(0));
        if let Some(th) = temp_host {
            let _ = DestroyWindow(th);
        }
        if !prev_fg.0.is_null() && prev_fg != host {
            let _ = SetForegroundWindow(prev_fg);
        }
        let _ = DestroyMenu(hmenu);
        for bmp in bitmaps {
            let _ = DeleteObject(bmp);
        }
        if cmd == 0 {
            None
        } else {
            Some(cmd)
        }
    }
}

unsafe fn populate_menu(hmenu: HMENU, entries: &[MenuEntry], bitmaps: &mut Vec<HBITMAP>) {
    for ent in entries {
        match ent {
            MenuEntry::Separator => {
                let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, PCWSTR::null());
            }
            MenuEntry::Item {
                id,
                label,
                checked,
                disabled,
            } => {
                let mut flags = MF_STRING;
                if *checked {
                    flags |= MF_CHECKED;
                }
                if *disabled {
                    flags |= MF_GRAYED;
                }
                let w = to_wide(label);
                let _ = AppendMenuW(hmenu, flags, *id as usize, PCWSTR(w.as_ptr()));
            }
            MenuEntry::Submenu { label, items } => {
                if let Ok(sub) = CreatePopupMenu() {
                    populate_menu(sub, items, bitmaps);
                    let w = to_wide(label);
                    let _ = AppendMenuW(hmenu, MF_POPUP, sub.0 as usize, PCWSTR(w.as_ptr()));
                }
            }
            MenuEntry::BitmapPreview { bgra, width, height } => {
                if *width > 0 && *height > 0 && bgra.len() >= (*width as usize) * (*height as usize) * 4 {
                    let hdc = CreateCompatibleDC(HDC::default());
                    let bmi = BITMAPINFO {
                        bmiHeader: BITMAPINFOHEADER {
                            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                            biWidth: *width as i32,
                            biHeight: -(*height as i32),
                            biPlanes: 1,
                            biBitCount: 32,
                            biCompression: BI_RGB.0,
                            ..Default::default()
                        },
                        ..Default::default()
                    };
                    let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
                    if let Ok(hbmp) = CreateDIBSection(hdc, &bmi, DIB_RGB_COLORS, &mut bits, None, 0) {
                        if !bits.is_null() {
                            let len = (*width as usize) * (*height as usize) * 4;
                            std::ptr::copy_nonoverlapping(bgra.as_ptr(), bits as *mut u8, len);
                            let pos = GetMenuItemCount(hmenu).max(0) as u32;
                            let mii = MENUITEMINFOW {
                                cbSize: std::mem::size_of::<MENUITEMINFOW>() as u32,
                                fMask: MIIM_BITMAP | MIIM_ID | MIIM_STATE,
                                fState: MFS_ENABLED,
                                wID: 7090,
                                hbmpItem: hbmp,
                                ..Default::default()
                            };
                            let _ = InsertMenuItemW(hmenu, pos, true, &mii);
                            bitmaps.push(hbmp);
                        } else {
                            let _ = DeleteObject(hbmp);
                        }
                    }
                    let _ = DeleteDC(hdc);
                }
            }
        }
    }
}

// =========================================================================
// System Tray Icon (`Shell_NotifyIconW`)
// =========================================================================

pub struct TrayIcon {
    hwnd: HWND,
    added: bool,
}

impl TrayIcon {
    pub fn new(hwnd: HWND) -> Self {
        Self { hwnd, added: false }
    }

    pub fn set_visible(&mut self, visible: bool, tooltip: &str) {
        if visible == self.added {
            if visible {
                self.update_tooltip(tooltip);
            }
            return;
        }
        if visible {
            self.add(tooltip);
        } else {
            self.remove();
        }
    }

    pub fn readd(&mut self, tooltip: &str) {
        self.remove();
        self.add(tooltip);
    }

    fn add(&mut self, tooltip: &str) {
        unsafe {
            let hinst = GetModuleHandleW(None).unwrap_or_default();
            // Resource ID 1 is where winresource embeds app.ico
            let icon = LoadIconW(hinst, PCWSTR(1 as *const u16))
                .or_else(|_| LoadIconW(None, IDI_APPLICATION))
                .unwrap_or_default();
            let mut nid = NOTIFYICONDATAW {
                cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
                hWnd: self.hwnd,
                uID: TRAY_UID,
                uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
                uCallbackMessage: WM_TRAY_ICON,
                hIcon: icon,
                ..Default::default()
            };
            copy_wide_fixed(&mut nid.szTip, tooltip);
            if Shell_NotifyIconW(NIM_ADD, &nid).as_bool() {
                self.added = true;
            }
        }
    }

    pub fn update_tooltip(&self, tooltip: &str) {
        if !self.added {
            return;
        }
        unsafe {
            let mut nid = NOTIFYICONDATAW {
                cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
                hWnd: self.hwnd,
                uID: TRAY_UID,
                uFlags: NIF_TIP,
                ..Default::default()
            };
            copy_wide_fixed(&mut nid.szTip, tooltip);
            let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
        }
    }

    pub fn show_balloon(&self, title: &str, body: &str) {
        if !self.added {
            return;
        }
        unsafe {
            let mut nid = NOTIFYICONDATAW {
                cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
                hWnd: self.hwnd,
                uID: TRAY_UID,
                uFlags: NIF_INFO,
                ..Default::default()
            };
            copy_wide_fixed(&mut nid.szInfoTitle, title);
            copy_wide_fixed(&mut nid.szInfo, body);
            let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
        }
    }

    pub fn remove(&mut self) {
        if !self.added {
            return;
        }
        unsafe {
            let nid = NOTIFYICONDATAW {
                cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
                hWnd: self.hwnd,
                uID: TRAY_UID,
                ..Default::default()
            };
            let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
            self.added = false;
        }
    }
}

impl Drop for TrayIcon {
    fn drop(&mut self) {
        self.remove();
    }
}

fn copy_wide_fixed(dst: &mut [u16], text: &str) {
    dst.fill(0);
    for (i, ch) in text.encode_utf16().take(dst.len().saturating_sub(1)).enumerate() {
        dst[i] = ch;
    }
}
