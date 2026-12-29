use crate::d2d::{FontWeight, HwndSurface, Painter, TextAlign};
use crate::dialogs;
use crate::menu::{show_popup_menu, MenuEntry};
use crate::overlay_widgets::RectF;
use do_core::app_info;
use do_core::clipboard_store::ClipboardStore;
use do_core::config::{AppConfig, BoxSpec};
use do_core::hotkeys::{self, OwnerOutcome, ParseResult, WinKeyRecorderHook};
use do_core::i18n::{self, t, tr};
use do_core::native::{shell_open, to_wide, try_force_foreground, work_area};
use do_core::note_store;
use do_core::palette::{self, Palette, Rgba};
use do_core::screenshot;
use do_search::engine::{self, DriveOption, FastSearchEngine};
use do_services::autoclicker;
use do_services::ntp;
use do_services::wallpaper;
use do_services::weather;
use do_services::wol;
use std::collections::HashMap;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::Arc;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Gdi::{BeginPaint, EndPaint, InvalidateRect, PAINTSTRUCT};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Registry::{
    RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY,
    HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_SZ,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, ReleaseCapture, SetCapture};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect, GetMessageW,
    GetWindowLongPtrW, IsWindow, KillTimer, LoadCursorW, PostMessageW, RegisterClassW, SetCursor,
    SetTimer, SetWindowLongPtrW, SetWindowPos, ShowWindow, TranslateMessage, GWLP_USERDATA, HMENU,
    IDC_ARROW, IDC_HAND, MSG, SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER, SW_RESTORE, SW_SHOW,
    WM_CLOSE, WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL,
    WM_PAINT, WM_SETCURSOR, WM_TIMER, WM_USER, WNDCLASSW, WS_EX_APPWINDOW, WS_POPUP,
};

const WM_WINKEY_CAPTURED: u32 = WM_USER + 77;
const WM_SETTINGS_ASYNC_DONE: u32 = WM_USER + 78;
const WM_SETTINGS_SWITCH_TAB: u32 = WM_USER + 79;

static ACTIVE_SETTINGS_HWND: AtomicIsize = AtomicIsize::new(0);

enum SettingsAsyncResult {
    Wallpaper {
        cfg: do_core::config::WallpaperCfg,
        status: String,
    },
    NtpSpeed {
        results: Vec<(String, String)>,
        lan_servers: Vec<String>,
        status: String,
    },
    NtpSync {
        ntp: do_core::config::NtpCfg,
        status: String,
    },
    WeatherLocate {
        city_code: String,
        city: String,
        auto_locate: bool,
        status: String,
    },
    WolWake {
        status: String,
        logs: Vec<String>,
        probe_update: Option<(String, wol::ProbeStatus)>,
    },
    WolScan {
        devices: Vec<wol::LanDiscoveredDevice>,
        status: String,
    },
    WolProbe {
        results: Vec<(String, wol::ProbeStatus)>,
        status: String,
    },
    WolRelayTest {
        status: String,
    },
}

const TABS: &[&str] = &[
    "常规",
    "截图设置",
    "粘贴板",
    "壁纸",
    "分类",
    "格子",
    "便条",
    "日期与天气",
    "资源监控",
    "快捷键",
    "搜索",
    "NTP 对时",
    "鼠标连点",
    "翻译",
    "一键直达",
    "定时提醒",
    "数据与关于",
    "网络唤醒",
];

const TABS_EN: &[&str] = &[
    "General",
    "Screenshot",
    "Clipboard",
    "Wallpaper",
    "Categories",
    "Boxes",
    "Notes",
    "Date & Weather",
    "Monitor",
    "Hotkeys",
    "Search",
    "NTP Sync",
    "Auto Clicker",
    "Translate",
    "Quick Actions",
    "Reminders",
    "Data & About",
    "Wake-on-LAN",
];

const NAV_GROUPS: &[(&str, &str, &[usize])] = &[
    ("基础与外观", "Appearance", &[0, 3, 4, 5, 9]),
    ("桌面组件", "Widgets", &[7, 6, 8]),
    ("效率工具", "Productivity", &[10, 1, 2, 13, 12, 14]),
    ("定时与网络", "Network & Time", &[15, 11, 17]),
    ("系统", "System", &[16]),
];

const SIDEBAR_W: f32 = 176.0;
const CONTENT_X: f32 = 204.0;

fn tab_label(idx: usize) -> &'static str {
    if i18n::is_en() {
        TABS_EN.get(idx).copied().unwrap_or("")
    } else {
        TABS.get(idx).copied().unwrap_or("")
    }
}

const TIMER_MEM_REFRESH: usize = 90;

const SKIP_EXT_PRESETS: &[(&str, &[&str])] = &[
    ("临时/备份", &[".tmp", ".bak", ".old", ".swp"]),
    ("系统组件", &[".dll", ".sys", ".pdb", ".cat"]),
    ("日志/调试", &[".log", ".dmp", ".etl"]),
    ("缓存/索引", &[".cache", ".db-wal", ".db-shm"]),
    ("安装包", &[".msi", ".cab", ".msp"]),
];

const SKIP_NAME_PRESETS: &[&str] = &["~$*", "Thumbs.db", "desktop.ini", ".DS_Store"];

const SHOT_COLORS: &[(&str, &str)] = &[
    ("红", "#E53935"),
    ("橙", "#FB8C00"),
    ("黄", "#FDD835"),
    ("绿", "#43A047"),
    ("蓝", "#1E88E5"),
    ("紫", "#8E24AA"),
    ("白", "#FFFFFF"),
    ("黑", "#212121"),
];

pub fn get_auto_start() -> bool {
    unsafe {
        let sk = to_wide("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
        let vn = to_wide("DesktopOrganizer");
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(HKEY_CURRENT_USER, PCWSTR(sk.as_ptr()), 0, KEY_READ, &mut hkey).is_err() {
            return false;
        }
        let ok = RegQueryValueExW(hkey, PCWSTR(vn.as_ptr()), None, None, None, None).is_ok();
        let _ = RegCloseKey(hkey);
        ok
    }
}

pub fn set_auto_start(enable: bool) {
    unsafe {
        let sk = to_wide("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
        let vn = to_wide("DesktopOrganizer");
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(HKEY_CURRENT_USER, PCWSTR(sk.as_ptr()), 0, KEY_WRITE, &mut hkey).is_err() {
            return;
        }
        if enable {
            let exe = app_info::exe_path();
            let val = format!("\"{}\" --autostart", exe.display());
            let wv = to_wide(&val);
            let bytes = std::slice::from_raw_parts(wv.as_ptr() as *const u8, wv.len() * 2);
            let _ = RegSetValueExW(hkey, PCWSTR(vn.as_ptr()), 0, REG_SZ, Some(bytes));
        } else {
            let _ = RegDeleteValueW(hkey, PCWSTR(vn.as_ptr()));
        }
        let _ = RegCloseKey(hkey);
    }
}

#[derive(Debug, Clone)]
enum HitControl {
    Click(String),
    Slider { id: String, rect: RectF, min: f64, max: f64 },
}

struct SettingsState {
    hwnd: HWND,
    surface: Option<HwndSurface>,
    cfg: AppConfig,
    pal: Palette,
    clipboard: Arc<ClipboardStore>,
    active_tab: usize,
    scroll_y: f32,
    last_saved_cfg: Option<AppConfig>,
    done: bool,
    status_msg: String,
    async_busy: bool,
    async_results: Arc<parking_lot::Mutex<Vec<SettingsAsyncResult>>>,
    on_apply: Option<Arc<dyn Fn(AppConfig) + Send + Sync>>,

    // Selection states for list-based tabs
    sel_cat_idx: usize,
    sel_pin_box_idx: usize,
    sel_pin_item_idx: usize,
    sel_reminder_idx: usize,
    sel_wol_idx: usize,
    wol_probes: HashMap<String, wol::ProbeStatus>,
    wol_logs: Vec<String>,
    sidebar_scroll_y: f32,
    sidebar_max_scroll: f32,
    hover_cmd: String,
    drives: Vec<DriveOption>,
    drives_refreshed_note: String,
    sr_excl_scroll: usize,
    sr_sub_tab: usize,
    sr_sub_scroll: usize,
    sr_ext_scroll: usize,
    ntp_speed_results: Vec<(String, String)>,
    ntp_lan_results: Vec<String>,
    recording_hk: Option<String>,
    win_recorder: Option<WinKeyRecorderHook>,
    hotkey_conflicts: Vec<(String, String)>,
    own_hotkeys: Vec<String>,

    // Interaction tracking
    hits: Vec<(HitControl, RectF)>,
    content_bottom_y: f32,
    active_slider: Option<(String, RectF, f64, f64)>,
    last_slider_paint: Option<std::time::Instant>,
    dragging_win: Option<(i32, i32, i32, i32)>,
}

/// Modal 13-tab SettingsWindow. Clicking 保存 invokes `on_apply` immediately without closing;
/// returns the last saved `AppConfig` (if any) when the user closes via `×` / 取消 / Esc.
pub fn show_settings_window(
    initial_cfg: &AppConfig,
    clipboard: Arc<ClipboardStore>,
    start_page: Option<&str>,
    on_apply: Option<Arc<dyn Fn(AppConfig) + Send + Sync>>,
) -> Option<AppConfig> {
    let start_tab = resolve_start_tab(start_page);
    let existing = ACTIVE_SETTINGS_HWND.load(Ordering::SeqCst);
    if existing != 0 {
        let eh = HWND(existing as *mut _);
        unsafe {
            if IsWindow(eh).as_bool() {
                if start_page.is_some() {
                    let _ = PostMessageW(eh, WM_SETTINGS_SWITCH_TAB, WPARAM(start_tab), LPARAM(0));
                }
                let _ = ShowWindow(eh, SW_RESTORE);
                try_force_foreground(eh);
                return None;
            }
        }
        ACTIVE_SETTINGS_HWND.store(0, Ordering::SeqCst);
    }
    unsafe {
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let cls = to_wide("DesktopOrganizerSettingsWnd");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(settings_wnd_proc),
            hInstance: hinst.into(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: PCWSTR(cls.as_ptr()),
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);

        let wa = work_area();
        let wa_w = (wa.right - wa.left).max(640);
        let wa_h = (wa.bottom - wa.top).max(400);
        let eff_scale = (do_core::native::dpi_scale() as f32) * crate::d2d::global_font_scale();
        let w = ((1140.0 * eff_scale).round() as i32).min((wa_w - 16).max(640));
        let h = ((680.0 * eff_scale).round() as i32).min((wa_h - 16).max(400));
        let x = (wa.left + (wa_w - w) / 2).max((wa.left + 8).max(8));
        let y = (wa.top + (wa_h - h) / 2).max((wa.top + 8).max(8));

        let mut own_hotkeys = vec![
            initial_cfg.hotkeys.toggle.clone(),
            initial_cfg.hotkeys.organize.clone(),
            initial_cfg.hotkeys.new_note.clone(),
            initial_cfg.hotkeys.new_box.clone(),
            initial_cfg.hotkeys.search.clone(),
            initial_cfg.screenshot.hotkey.clone(),
            initial_cfg.screenshot.fullscreen_hotkey.clone(),
            initial_cfg.screenshot.window_hotkey.clone(),
            initial_cfg.screenshot.rec_hotkey.clone(),
            initial_cfg.screenshot.pin_toggle_all_hotkey.clone(),
            initial_cfg.screenshot.pin_passthrough_hotkey.clone(),
            initial_cfg.auto_clicker.toggle_hotkey.clone(),
            initial_cfg.auto_clicker.lock_hotkey.clone(),
            initial_cfg.quick_actions.screen_off_hotkey.clone(),
            initial_cfg.quick_actions.boss_key_hotkey.clone(),
            initial_cfg.translate.hotkey.clone(),
        ];
        own_hotkeys.extend(initial_cfg.clipboard.slot_hotkeys.iter().cloned());

        let pal = Palette::for_theme(&initial_cfg.appearance.theme);
        let mut st = Box::new(SettingsState {
            hwnd: HWND::default(),
            surface: None,
            cfg: initial_cfg.clone(),
            pal,
            clipboard,
            active_tab: start_tab,
            scroll_y: 0.0,
            last_saved_cfg: None,
            done: false,
            status_msg: String::new(),
            async_busy: false,
            async_results: Arc::new(parking_lot::Mutex::new(Vec::new())),
            on_apply,
            sel_cat_idx: 0,
            sel_pin_box_idx: 0,
            sel_pin_item_idx: 0,
            drives: engine::list_drives(),
            drives_refreshed_note: String::new(),
            sr_excl_scroll: 0,
            sr_sub_tab: 0,
            sr_sub_scroll: 0,
            sr_ext_scroll: 0,
            ntp_speed_results: Vec::new(),
            ntp_lan_results: initial_cfg.ntp.lan_servers.clone(),
            recording_hk: None,
            win_recorder: None,
            hotkey_conflicts: Vec::new(),
            own_hotkeys,
            sel_reminder_idx: 0,
            sel_wol_idx: 0,
            wol_probes: HashMap::new(),
            wol_logs: wol::recent_logs(),
            sidebar_scroll_y: 0.0,
            sidebar_max_scroll: 0.0,
            hover_cmd: String::new(),
            hits: Vec::new(),
            content_bottom_y: 0.0,
            active_slider: None,
            last_slider_paint: None,
            dragging_win: None,
        });
        let st_ptr = &mut *st as *mut SettingsState;

        let hwnd = CreateWindowExW(
            WS_EX_APPWINDOW,
            PCWSTR(cls.as_ptr()),
            PCWSTR(to_wide(tr("桌面助手 - 设置", "Desktop Assistant - Settings")).as_ptr()),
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
        crate::menu::apply_window_app_icon(hwnd);
        st.hwnd = hwnd;
        ACTIVE_SETTINGS_HWND.store(hwnd.0 as isize, Ordering::SeqCst);
        st.surface = HwndSurface::new(hwnd, w as u32, h as u32).ok();
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, st_ptr as isize);

        let _ = SetTimer(hwnd, TIMER_MEM_REFRESH, 1000, None);
        let _ = ShowWindow(hwnd, SW_SHOW);
        try_force_foreground(hwnd);
        let _ = InvalidateRect(hwnd, None, false);

        let mut msg = MSG::default();
        while !st.done && GetMessageW(&mut msg, HWND::default(), 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        // Restore global font/text scale to the last saved (or initial) config if user cancelled
        let committed = st.last_saved_cfg.as_ref().unwrap_or(&initial_cfg);
        crate::d2d::set_global_font_scale(committed.appearance.font_scale as f32);
        crate::d2d::set_global_text_scale(committed.appearance.text_scale as f32);

        st.win_recorder = None;
        ACTIVE_SETTINGS_HWND.store(0, Ordering::SeqCst);
        let _ = KillTimer(hwnd, TIMER_MEM_REFRESH);
        let _ = DestroyWindow(hwnd);

        st.last_saved_cfg
    }
}

fn resolve_start_tab(page: Option<&str>) -> usize {
    let Some(raw) = page else { return 0 };
    let mapped = match raw.trim() {
        "目录" | "自定义目录" | "Boxes" => "格子",
        "外观" | "General" => "常规",
        "截图" | "Screenshot" => "截图设置",
        "多粘贴板" | "剪贴板" | "Clipboard" => "粘贴板",
        "Wallpaper" => "壁纸",
        "Categories" => "分类",
        "Notes" => "便条",
        "Date & Weather" => "日期与天气",
        "Monitor" => "资源监控",
        "Hotkeys" => "快捷键",
        "Search" => "搜索",
        "NTP Sync" => "NTP 对时",
        "Auto Clicker" => "鼠标连点",
        "Translate" | "截图翻译" => "翻译",
        "Quick Actions" => "一键直达",
        "Reminders" => "定时提醒",
        "Wake-on-LAN" | "WoL" | "wol" | "网络唤醒" => "网络唤醒",
        "Data & About" => "数据与关于",
        other => other,
    };
    TABS.iter().position(|&t| t == mapped).unwrap_or(0)
}

unsafe extern "system" fn settings_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut SettingsState;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let st = &mut *ptr;

    match msg {
        WM_ERASEBKGND => return LRESULT(1),
        0x02E0 /* WM_DPICHANGED */ => {
            if lparam.0 != 0 {
                let suggested = *(lparam.0 as *const windows::Win32::Foundation::RECT);
                let nw = (suggested.right - suggested.left).max(400);
                let nh = (suggested.bottom - suggested.top).max(300);
                let _ = SetWindowPos(
                    hwnd,
                    HWND::default(),
                    suggested.left,
                    suggested.top,
                    nw,
                    nh,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
                if let Some(ref mut surf) = st.surface {
                    surf.set_dpi(crate::d2d::effective_dpi(hwnd));
                    surf.resize(nw as u32, nh as u32);
                }
            }
            let _ = InvalidateRect(hwnd, None, false);
            return LRESULT(0);
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let _ = BeginPaint(hwnd, &mut ps);
            paint_settings(st);
            let _ = EndPaint(hwnd, &ps);
            return LRESULT(0);
        }
        WM_SETTINGS_SWITCH_TAB => {
            st.active_tab = wparam.0.min(TABS.len().saturating_sub(1));
            st.scroll_y = 0.0;
            let _ = InvalidateRect(hwnd, None, false);
            return LRESULT(0);
        }
        WM_SETTINGS_ASYNC_DONE => {
            let items: Vec<SettingsAsyncResult> = {
                let mut q = st.async_results.lock();
                std::mem::take(&mut *q)
            };
            st.async_busy = false;
            for item in items {
                match item {
                    SettingsAsyncResult::Wallpaper { cfg, status } => {
                        st.cfg.wallpaper = cfg;
                        st.status_msg = status;
                    }
                    SettingsAsyncResult::NtpSpeed { results, lan_servers, status } => {
                        st.ntp_speed_results = results;
                        st.ntp_lan_results = lan_servers.clone();
                        st.cfg.ntp.lan_servers = lan_servers;
                        st.status_msg = status;
                    }
                    SettingsAsyncResult::NtpSync { ntp, status } => {
                        st.cfg.ntp = ntp;
                        st.status_msg = status;
                    }
                    SettingsAsyncResult::WeatherLocate { city_code, city, auto_locate, status } => {
                        if !city_code.is_empty() {
                            st.cfg.weather.city_code = city_code;
                            st.cfg.weather.city = city;
                            st.cfg.weather.auto_locate = auto_locate;
                        }
                        st.status_msg = status;
                    }
                    SettingsAsyncResult::WolWake { status, logs, probe_update } => {
                        st.wol_logs = logs;
                        if let Some((id, ps)) = probe_update {
                            st.wol_probes.insert(id, ps);
                        }
                        st.status_msg = status;
                    }
                    SettingsAsyncResult::WolScan { devices, status } => {
                        st.status_msg = status;
                        let existing_macs: Vec<String> = st.cfg.wol.devices.iter().map(|d| d.mac.clone()).collect();
                        let picked = dialogs::pick_lan_discovered_devices(&devices, &existing_macs);
                        if !picked.is_empty() {
                            let mut added = 0usize;
                            for d in picked {
                                let mac_u = d.mac.to_ascii_uppercase();
                                if st.cfg.wol.devices.iter().any(|x| x.mac.eq_ignore_ascii_case(&mac_u)) {
                                    continue;
                                }
                                let id = format!("wol_{}_{}", chrono::Local::now().timestamp_millis(), added);
                                st.cfg.wol.devices.push(do_core::config::WolDevice {
                                    id,
                                    name: format!("PC-{}", d.ip.split('.').last().unwrap_or("LAN")),
                                    mac: mac_u,
                                    broadcast: d.subnet_broadcast,
                                    port: 9,
                                    check_host: d.ip,
                                    mode: "lan".to_string(),
                                    ..Default::default()
                                });
                                added += 1;
                            }
                            if added > 0 {
                                st.sel_wol_idx = st.cfg.wol.devices.len().saturating_sub(1);
                                st.status_msg = format!(
                                    "{} {} {}",
                                    tr("已导入", "Imported"),
                                    added,
                                    tr("台设备（点击右下角「保存」生效）", "device(s) — click Save to persist")
                                );
                            }
                        }
                    }
                    SettingsAsyncResult::WolProbe { results, status } => {
                        for (id, ps) in results {
                            st.wol_probes.insert(id, ps);
                        }
                        st.status_msg = status;
                    }
                    SettingsAsyncResult::WolRelayTest { status } => {
                        st.status_msg = status;
                    }
                }
            }
            let _ = InvalidateRect(hwnd, None, false);
            return LRESULT(0);
        }
        WM_TIMER => {
            if st.active_tab == 12 {
                let _ = InvalidateRect(hwnd, None, false);
            }
            return LRESULT(0);
        }
        WM_WINKEY_CAPTURED => {
            if let Some(hk_id) = st.recording_hk.take() {
                st.win_recorder = None;
                let mods = wparam.0 as u32;
                let vk = lparam.0 as u32;
                let fmt = hotkeys::format(mods, vk);
                set_hotkey_value(st, &hk_id, &fmt);
                st.status_msg = format!("{}{}", t("已录制热键："), fmt);
                let _ = InvalidateRect(hwnd, None, false);
            }
            return LRESULT(0);
        }
        WM_KEYDOWN | windows::Win32::UI::WindowsAndMessaging::WM_SYSKEYDOWN => {
            let vk = wparam.0 as u32;
            if let Some(hk_id) = st.recording_hk.clone() {
                if vk == 0x1B {
                    st.recording_hk = None;
                    st.win_recorder = None;
                } else if vk == 0x08 || vk == 0x2E {
                    set_hotkey_value(st, &hk_id, "");
                    st.recording_hk = None;
                    st.win_recorder = None;
                } else if !matches!(vk, 0x10 | 0x11 | 0x12 | 0x5B | 0x5C | 0xA0..=0xA5) {
                    let mut mods = 0u32;
                    if (GetKeyState(0x11) as u16 & 0x8000) != 0 { mods |= hotkeys::MOD_CONTROL; }
                    if (GetKeyState(0x12) as u16 & 0x8000) != 0 { mods |= hotkeys::MOD_ALT; }
                    if (GetKeyState(0x10) as u16 & 0x8000) != 0 { mods |= hotkeys::MOD_SHIFT; }
                    if ((GetKeyState(0x5B) as u16) | (GetKeyState(0x5C) as u16)) & 0x8000 != 0 {
                        mods |= hotkeys::MOD_WIN;
                    }
                    if hk_id == "ac_target_key" {
                        let kname = hotkeys::key_name(vk);
                        st.cfg.auto_clicker.key_spec = kname.clone();
                        st.cfg.auto_clicker.button = "key".to_string();
                        st.recording_hk = None;
                        st.win_recorder = None;
                        st.status_msg = format!("{}{}", tr("已设置触发按键：", "Target key set: "), kname);
                    } else {
                        let allow_bare_fn = matches!(hk_id.as_str(), "hk_ac_toggle" | "hk_ac_lock")
                            && (0x70..=0x87).contains(&vk);
                        if mods != 0 || allow_bare_fn {
                            let fmt = hotkeys::format(mods, vk);
                            set_hotkey_value(st, &hk_id, &fmt);
                            st.recording_hk = None;
                            st.win_recorder = None;
                        }
                    }
                }
                let _ = InvalidateRect(hwnd, None, false);
                return LRESULT(0);
            }
            if vk == 0x1B {
                st.done = true;
                return LRESULT(0);
            }
        }
        WM_SETCURSOR => {
            if (lparam.0 & 0xFFFF) == 1 && !st.hover_cmd.is_empty() {
                if let Ok(cur) = LoadCursorW(None, IDC_HAND) {
                    SetCursor(cur);
                    return LRESULT(1);
                }
            }
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam.0 >> 16) as i16) as f32 / 120.0;
            let mut pt = windows::Win32::Foundation::POINT {
                x: (lparam.0 & 0xFFFF) as i16 as i32,
                y: ((lparam.0 >> 16) & 0xFFFF) as i16 as i32,
            };
            let _ = windows::Win32::Graphics::Gdi::ScreenToClient(hwnd, &mut pt);
            let sc = crate::d2d::effective_scale(hwnd).max(0.5);
            let mx = (pt.x as f32) / sc;
            if mx < SIDEBAR_W + 16.0 {
                st.sidebar_scroll_y =
                    (st.sidebar_scroll_y - delta * 44.0).clamp(0.0, st.sidebar_max_scroll);
            } else {
                st.scroll_y = (st.scroll_y - delta * 48.0).clamp(0.0, 900.0);
            }
            let _ = InvalidateRect(hwnd, None, false);
            return LRESULT(0);
        }
        WM_LBUTTONDOWN => {
            let sc = crate::d2d::effective_scale(hwnd);
            let x = ((lparam.0 & 0xFFFF) as i16 as f32) / sc;
            let y = (((lparam.0 >> 16) & 0xFFFF) as i16 as f32) / sc;
            st.recording_hk = None;
            st.win_recorder = None;

            for (ctrl, rc) in st.hits.iter().rev().cloned().collect::<Vec<_>>() {
                if rc.contains(x, y) {
                    match ctrl {
                        HitControl::Slider { id, rect, min, max } => {
                            apply_slider(st, &id, rect, x, min, max);
                            st.active_slider = Some((id, rect, min, max));
                            SetCapture(hwnd);
                        }
                        HitControl::Click(cmd) => {
                            handle_settings_click(st, &cmd);
                        }
                    }
                    let _ = InvalidateRect(hwnd, None, false);
                    return LRESULT(0);
                }
            }

            // Drag frameless title bar
            if y < 42.0 {
                let mut wrc = windows::Win32::Foundation::RECT::default();
                let _ = windows::Win32::UI::WindowsAndMessaging::GetWindowRect(hwnd, &mut wrc);
                let pt = do_core::native::cursor_pos();
                st.dragging_win = Some((pt.x, pt.y, wrc.left, wrc.top));
                SetCapture(hwnd);
            }
            return LRESULT(0);
        }
        WM_MOUSEMOVE => {
            let sc = crate::d2d::effective_scale(hwnd);
            let x = ((lparam.0 & 0xFFFF) as i16 as f32) / sc;
            if let Some((ref id, rect, min, max)) = st.active_slider.clone() {
                apply_slider(st, id, rect, x, min, max);
                let due = st
                    .last_slider_paint
                    .map_or(true, |t| t.elapsed() >= std::time::Duration::from_millis(8));
                if due {
                    st.last_slider_paint = Some(std::time::Instant::now());
                    let _ = InvalidateRect(hwnd, None, false);
                }
                return LRESULT(0);
            }
            if let Some((sx, sy, wl, wt)) = st.dragging_win {
                let pt = do_core::native::cursor_pos();
                let _ = SetWindowPos(
                    hwnd,
                    HWND::default(),
                    wl + (pt.x - sx),
                    wt + (pt.y - sy),
                    0,
                    0,
                    SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOZORDER,
                );
                return LRESULT(0);
            }
            let my = (((lparam.0 >> 16) & 0xFFFF) as i16 as f32) / sc;
            let next_hover = st
                .hits
                .iter()
                .rev()
                .find(|(c, rc)| matches!(c, HitControl::Click(_)) && rc.contains(x, my))
                .and_then(|(c, _)| match c {
                    HitControl::Click(s) => Some(s.clone()),
                    _ => None,
                })
                .unwrap_or_default();
            if next_hover != st.hover_cmd {
                st.hover_cmd = next_hover;
                let _ = InvalidateRect(hwnd, None, false);
            }
        }
        WM_LBUTTONUP => {
            let finished_slider = st.active_slider.take().map(|(id, _, _, _)| id);
            st.last_slider_paint = None;
            let was_dragging = st.dragging_win.take().is_some();
            if finished_slider.is_some() || was_dragging {
                let _ = ReleaseCapture();
            }
            if let Some(id) = finished_slider {
                if id == "font_scale" {
                    // Round to 1% cleanly on release and apply global DPI once
                    st.cfg.appearance.font_scale = (st.cfg.appearance.font_scale * 100.0).round() / 100.0;
                    crate::d2d::set_global_font_scale(st.cfg.appearance.font_scale as f32);
                    if let Some(ref surf) = st.surface {
                        surf.set_dpi(crate::d2d::effective_dpi(st.hwnd));
                    }
                    let _ = InvalidateRect(st.hwnd, None, false);
                } else if id == "text_scale" {
                    st.cfg.appearance.text_scale = (st.cfg.appearance.text_scale * 100.0).round() / 100.0;
                    crate::d2d::set_global_text_scale(st.cfg.appearance.text_scale as f32);
                    let _ = InvalidateRect(st.hwnd, None, false);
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
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

fn apply_slider(st: &mut SettingsState, id: &str, rect: RectF, mx: f32, min: f64, max: f64) {
    let frac = ((mx - rect.x) / rect.w.max(1.0)).clamp(0.0, 1.0) as f64;
    let val = min + (max - min) * frac;
    match id {
        "grid_op" => st.cfg.appearance.opacity = val.round() as i32,
        "todo_op" => st.cfg.todos.opacity = val.round() as i32,
        "note_op" => st.cfg.notes.opacity = val.round() as i32,
        "corner_r" => st.cfg.appearance.corner_radius = val.round() as i32,
        "font_scale" => {
            // Continuous sub-pixel tracking during drag; snap & apply global DPI on release.
            st.cfg.appearance.font_scale = (val / 100.0).clamp(0.8, 2.0);
        }
        "text_scale" => {
            st.cfg.appearance.text_scale = (val / 100.0).clamp(0.8, 1.6);
        }
        "icon_scale" => {
            let s = ((val / 100.0) * 20.0).round() / 20.0;
            st.cfg.appearance.icon_scale = s.clamp(0.8, 2.5);
        }
        "icon_gap_x" => st.cfg.appearance.icon_gap_x = val.round().clamp(0.0, 32.0) as i32,
        "icon_gap_y" => st.cfg.appearance.icon_gap_y = val.round().clamp(0.0, 32.0) as i32,
        "jpg_q" => st.cfg.screenshot.jpg_quality = val.round() as i32,
        "annot_w" => st.cfg.screenshot.annot_width = val.round() as i32,
        "mosaic_b" => st.cfg.screenshot.mosaic_block = val.round() as i32,
        "clip_max" => st.cfg.clipboard.max_items = val.round() as i32,
        "note_max" => st.cfg.notes.max_count = val.round() as i32,
        "dt_scale" => st.cfg.datetime.scale = ((val / 100.0) * 20.0).round() / 20.0,
        "dt_x" => st.cfg.datetime.x_ratio = (val / 100.0).clamp(0.0, 1.0),
        "dt_y" => st.cfg.datetime.y_ratio = (val / 100.0).clamp(0.0, 1.0),
        "mon_scale" => st.cfg.monitor.scale = ((val / 100.0) * 20.0).round() / 20.0,
        "mon_op" => st.cfg.monitor.opacity = val.round() as i32,
        "mon_x" => st.cfg.monitor.x_ratio = (val / 100.0).clamp(0.0, 1.0),
        "mon_y" => st.cfg.monitor.y_ratio = (val / 100.0).clamp(0.0, 1.0),
        _ => {}
    }
}

fn get_hotkey_value(st: &SettingsState, id: &str) -> String {
    match id {
        "hk_toggle" => st.cfg.hotkeys.toggle.clone(),
        "hk_organize" => st.cfg.hotkeys.organize.clone(),
        "hk_newnote" => st.cfg.hotkeys.new_note.clone(),
        "hk_newbox" => st.cfg.hotkeys.new_box.clone(),
        "hk_search" => st.cfg.hotkeys.search.clone(),
        "hk_shot" => st.cfg.screenshot.hotkey.clone(),
        "hk_shot_full" => st.cfg.screenshot.fullscreen_hotkey.clone(),
        "hk_shot_win" => st.cfg.screenshot.window_hotkey.clone(),
        "hk_rec" => st.cfg.screenshot.rec_hotkey.clone(),
        "hk_pin_all" => st.cfg.screenshot.pin_toggle_all_hotkey.clone(),
        "hk_pin_pass" => st.cfg.screenshot.pin_passthrough_hotkey.clone(),
        "hk_qa_screen_off" => st.cfg.quick_actions.screen_off_hotkey.clone(),
        "hk_qa_boss" => st.cfg.quick_actions.boss_key_hotkey.clone(),
        "hk_translate" => st.cfg.translate.hotkey.clone(),
        "hk_ac_toggle" => st.cfg.auto_clicker.toggle_hotkey.clone(),
        "hk_ac_lock" => st.cfg.auto_clicker.lock_hotkey.clone(),
        "ac_target_key" => st.cfg.auto_clicker.key_spec.clone(),
        other if other.starts_with("hk_clip_") => {
            let idx = other[8..].parse::<usize>().unwrap_or(0);
            st.cfg.clipboard.slot_hotkeys.get(idx).cloned().unwrap_or_default()
        }
        _ => String::new(),
    }
}

fn set_hotkey_value(st: &mut SettingsState, id: &str, val: &str) {
    match id {
        "hk_toggle" => st.cfg.hotkeys.toggle = val.to_string(),
        "hk_organize" => st.cfg.hotkeys.organize = val.to_string(),
        "hk_newnote" => st.cfg.hotkeys.new_note = val.to_string(),
        "hk_newbox" => st.cfg.hotkeys.new_box = val.to_string(),
        "hk_search" => st.cfg.hotkeys.search = val.to_string(),
        "hk_shot" => st.cfg.screenshot.hotkey = val.to_string(),
        "hk_shot_full" => st.cfg.screenshot.fullscreen_hotkey = val.to_string(),
        "hk_shot_win" => st.cfg.screenshot.window_hotkey = val.to_string(),
        "hk_rec" => st.cfg.screenshot.rec_hotkey = val.to_string(),
        "hk_pin_all" => st.cfg.screenshot.pin_toggle_all_hotkey = val.to_string(),
        "hk_pin_pass" => st.cfg.screenshot.pin_passthrough_hotkey = val.to_string(),
        "hk_qa_screen_off" => st.cfg.quick_actions.screen_off_hotkey = val.to_string(),
        "hk_qa_boss" => st.cfg.quick_actions.boss_key_hotkey = val.to_string(),
        "hk_translate" => st.cfg.translate.hotkey = val.to_string(),
        "hk_ac_toggle" => st.cfg.auto_clicker.toggle_hotkey = val.to_string(),
        "hk_ac_lock" => st.cfg.auto_clicker.lock_hotkey = val.to_string(),
        "ac_target_key" => st.cfg.auto_clicker.key_spec = val.to_string(),
        other if other.starts_with("hk_clip_") => {
            if let Ok(idx) = other[8..].parse::<usize>() {
                if idx < st.cfg.clipboard.slot_hotkeys.len() {
                    st.cfg.clipboard.slot_hotkeys[idx] = val.to_string();
                }
            }
        }
        _ => {}
    }
}

fn handle_settings_click(st: &mut SettingsState, cmd: &str) {
    if let Some(rest) = cmd.strip_prefix("tab_") {
        if let Ok(idx) = rest.parse::<usize>() {
            st.active_tab = idx.min(TABS.len() - 1);
            st.scroll_y = 0.0;
            st.status_msg.clear();
        }
        return;
    }

    if let Some(hk_id) = cmd.strip_prefix("rec_") {
        st.recording_hk = Some(hk_id.to_string());
        let hwnd_raw = st.hwnd.0 as isize;
        st.win_recorder = WinKeyRecorderHook::install(Arc::new(move |mods, vk| unsafe {
            let _ = PostMessageW(
                HWND(hwnd_raw as *mut _),
                WM_WINKEY_CAPTURED,
                WPARAM(mods as usize),
                LPARAM(vk as isize),
            );
        }));
        st.status_msg = t("请按下目标组合键（支持 Win 键组合；Backspace 清空，Esc 取消）…").to_string();
        return;
    }

    if let Some(hk_id) = cmd.strip_prefix("hunt_") {
        let spec = get_hotkey_value(st, hk_id);
        let allow_fn = matches!(hk_id, "hk_ac_toggle" | "hk_ac_lock");
        let parsed = if allow_fn {
            hotkeys::parse_allow_fn_key(&spec)
        } else {
            hotkeys::parse(&spec)
        };
        if parsed.result != ParseResult::Ok {
            st.status_msg = format!("{}{}", t("无法探测："), parsed.error);
        } else {
            let is_own = st.own_hotkeys.iter().any(|s| {
                if allow_fn {
                    hotkeys::same_allow_fn(s, &spec)
                } else {
                    hotkeys::same(s, &spec)
                }
            });
            if is_own && !hotkeys::try_claim(parsed.mods, parsed.vk) {
                st.status_msg = format!("{}：{}", spec, t("可用（本程序当前已生效）"));
            } else {
                let rep = hotkeys::find_owner(parsed.mods, parsed.vk);
                st.status_msg = match rep.outcome {
                    OwnerOutcome::Free => format!("{}：{}", spec, t("未被其他程序占用")),
                    _ => format!("{}：{}", spec, rep.detail),
                };
            }
        }
        return;
    }

    match cmd {
        "save" => {
            st.cfg.canonicalize();
            if st.cfg.shutdown.enabled {
                let now = do_services::shutdown::now_unix_ts();
                if st.cfg.shutdown.target_unix_ts <= now {
                    st.cfg.shutdown.target_unix_ts =
                        do_services::shutdown::compute_target_ts(&st.cfg.shutdown, now).unwrap_or(0);
                }
            } else {
                st.cfg.shutdown.target_unix_ts = 0;
            }
            do_services::net::set_proxy_config(&st.cfg.proxy);
            i18n::init_language(&st.cfg.general.language);
            let mut own = vec![
                st.cfg.hotkeys.toggle.clone(),
                st.cfg.hotkeys.organize.clone(),
                st.cfg.hotkeys.new_note.clone(),
                st.cfg.hotkeys.new_box.clone(),
                st.cfg.hotkeys.search.clone(),
                st.cfg.screenshot.hotkey.clone(),
                st.cfg.screenshot.fullscreen_hotkey.clone(),
                st.cfg.screenshot.window_hotkey.clone(),
                st.cfg.auto_clicker.toggle_hotkey.clone(),
                st.cfg.auto_clicker.lock_hotkey.clone(),
                st.cfg.quick_actions.screen_off_hotkey.clone(),
                st.cfg.quick_actions.boss_key_hotkey.clone(),
                st.cfg.translate.hotkey.clone(),
            ];
            own.extend(st.cfg.clipboard.slot_hotkeys.iter().cloned());
            st.own_hotkeys = own;
            st.pal = Palette::for_theme(&st.cfg.appearance.theme);
            crate::d2d::set_global_palette(st.pal);
            crate::d2d::set_global_font_scale(st.cfg.appearance.font_scale as f32);
            crate::d2d::set_global_font_family(&st.cfg.appearance.font_family);
            crate::d2d::set_global_text_scale(st.cfg.appearance.text_scale as f32);
            let snapshot = st.cfg.clone();
            st.last_saved_cfg = Some(snapshot.clone());
            if let Some(ref cb) = st.on_apply {
                cb(snapshot);
            }
            st.status_msg = tr(
                "已保存并立即生效（点击右上角 × 关闭）",
                "Saved and applied (click × at top-right to close)",
            )
            .to_string();
        }
        "cancel" | "close" => {
            st.done = true;
        }
        // Tab 1: General
        "g_lang_pick" => {
            let pt = do_core::native::cursor_pos();
            let cur = st.cfg.general.language.trim();
            let is_auto = cur.is_empty() || cur.eq_ignore_ascii_case("auto");
            let cur_resolved = i18n::resolve_lang(cur);
            let mut items = vec![MenuEntry::checked(
                1,
                tr("跟随系统（未匹配默认英文）", "Follow System (English fallback)"),
                is_auto,
            )];
            for (idx, &lang) in i18n::ALL_LANGS.iter().enumerate() {
                items.push(MenuEntry::checked(
                    (idx + 2) as u32,
                    i18n::lang_native_label(lang),
                    !is_auto && cur_resolved == lang,
                ));
            }
            if let Some(c) = show_popup_menu(st.hwnd, pt.x, pt.y, &items) {
                if c == 1 {
                    st.cfg.general.language = "auto".to_string();
                } else if let Some(&lang) = i18n::ALL_LANGS.get((c as usize).saturating_sub(2)) {
                    st.cfg.general.language = i18n::lang_code(lang).to_string();
                }
                i18n::init_language(&st.cfg.general.language);
            }
        }
        "g_autostart" => st.cfg.general.auto_start = !st.cfg.general.auto_start,
        "g_autoorg" => st.cfg.general.auto_organize_on_start = !st.cfg.general.auto_organize_on_start,
        "g_collect" => st.cfg.general.auto_collect_new = !st.cfg.general.auto_collect_new,
        "g_tray" => st.cfg.general.show_tray_icon = !st.cfg.general.show_tray_icon,
        "g_paused" => st.cfg.general.paused = !st.cfg.general.paused,
        "g_hidenative" => st.cfg.general.hide_native_icons = !st.cfg.general.hide_native_icons,
        "g_dblclick_toggle" => {
            st.cfg.general.double_click_desktop_toggle = !st.cfg.general.double_click_desktop_toggle;
        }
        "g_takeover_rc" => {
            st.cfg.general.takeover_desktop_right_click = !st.cfg.general.takeover_desktop_right_click;
        }
        "g_single_click" => st.cfg.general.single_click_open = !st.cfg.general.single_click_open,
        "g_public" => st.cfg.rules.include_public_desktop = !st.cfg.rules.include_public_desktop,
        "g_hidden" => st.cfg.rules.show_hidden = !st.cfg.rules.show_hidden,
        "g_check_update" => st.cfg.general.check_update = !st.cfg.general.check_update,
        "g_preview_upd" => {
            crate::d2d::set_global_palette(st.pal);
            crate::update_window::open_update_preview(false);
        }
        "g_proxy_mode" => {
            let pt = do_core::native::cursor_pos();
            let cur = st.cfg.proxy.mode.as_str();
            let items = vec![
                MenuEntry::checked(
                    1,
                    tr("跟随 Windows 系统代理（默认）", "Use Windows System Proxy (Default)"),
                    cur == "system",
                ),
                MenuEntry::checked(
                    2,
                    tr("自定义代理（HTTP / HTTPS / SOCKS5）", "Custom Proxy (HTTP / HTTPS / SOCKS5)"),
                    cur == "custom",
                ),
                MenuEntry::checked(
                    3,
                    tr("关闭代理（直接连接）", "Off (Direct Connection)"),
                    cur == "off",
                ),
            ];
            if let Some(c) = show_popup_menu(st.hwnd, pt.x, pt.y, &items) {
                st.cfg.proxy.mode = match c {
                    2 => "custom".to_string(),
                    3 => "off".to_string(),
                    _ => "system".to_string(),
                };
            }
        }
        "g_proxy_url" => {
            if let Some(v) = dialogs::prompt_input(
                tr("自定义代理地址", "Custom Proxy URL"),
                tr(
                    "请输入代理地址（支持 http://、https://、socks5://，例如 http://127.0.0.1:7890 或 socks5://127.0.0.1:10808）：",
                    "Enter proxy URL (supports http://, https://, socks5://, e.g. http://127.0.0.1:7890 or socks5://127.0.0.1:10808):",
                ),
                &st.cfg.proxy.url,
                false,
            ) {
                st.cfg.proxy.url = v.trim().to_string();
                if !st.cfg.proxy.url.is_empty() {
                    st.cfg.proxy.mode = "custom".to_string();
                }
            }
        }
        "g_proxy_test" => {
            let pcfg = st.cfg.proxy.clone();
            match do_services::net::test_proxy(&pcfg) {
                Ok(msg) => {
                    st.status_msg = msg.clone();
                    dialogs::msg_info(tr("代理连通性测试", "Proxy Connection Test"), &msg);
                }
                Err(e) => {
                    let emsg = e.to_string();
                    st.status_msg = emsg.clone();
                    dialogs::msg_warn(tr("代理连通性测试失败", "Proxy Test Failed"), &emsg);
                }
            }
        }
        "g_sd_en" => {
            st.cfg.shutdown.enabled = !st.cfg.shutdown.enabled;
            if st.cfg.shutdown.enabled {
                let now = do_services::shutdown::now_unix_ts();
                st.cfg.shutdown.target_unix_ts =
                    do_services::shutdown::compute_target_ts(&st.cfg.shutdown, now).unwrap_or(0);
                if st.cfg.shutdown.target_unix_ts > 0 {
                    let clk = do_services::shutdown::format_target_clock(st.cfg.shutdown.target_unix_ts);
                    st.status_msg = format!(
                        "{} {}（{}）",
                        tr("已设定定时任务：", "Scheduled for:"),
                        clk,
                        tr("点击「保存」生效", "click Save to activate")
                    );
                }
            } else {
                st.cfg.shutdown.target_unix_ts = 0;
                st.status_msg = tr("已关闭定时关机（点击「保存」生效）", "Scheduled shutdown disabled (click Save)").to_string();
            }
        }
        "g_sd_action" => {
            let pt = do_core::native::cursor_pos();
            let cur = st.cfg.shutdown.action.as_str();
            let items = vec![
                MenuEntry::checked(1, tr("关机", "Shut Down"), cur == "shutdown"),
                MenuEntry::checked(2, tr("重启电脑", "Restart PC"), cur == "restart"),
                MenuEntry::checked(3, tr("睡眠", "Sleep"), cur == "sleep"),
                MenuEntry::checked(4, tr("休眠", "Hibernate"), cur == "hibernate"),
            ];
            if let Some(c) = show_popup_menu(st.hwnd, pt.x, pt.y, &items) {
                st.cfg.shutdown.action = match c {
                    2 => "restart".to_string(),
                    3 => "sleep".to_string(),
                    4 => "hibernate".to_string(),
                    _ => "shutdown".to_string(),
                };
            }
        }
        "g_sd_mode" => {
            let pt = do_core::native::cursor_pos();
            let cur = st.cfg.shutdown.mode.as_str();
            let items = vec![
                MenuEntry::checked(1, tr("倒计时（N 分钟后）", "Countdown (after N minutes)"), cur != "at_time"),
                MenuEntry::checked(2, tr("指定时刻（HH:MM）", "At Specific Time (HH:MM)"), cur == "at_time"),
            ];
            if let Some(c) = show_popup_menu(st.hwnd, pt.x, pt.y, &items) {
                st.cfg.shutdown.mode = if c == 2 { "at_time" } else { "countdown" }.to_string();
                if st.cfg.shutdown.enabled {
                    let now = do_services::shutdown::now_unix_ts();
                    st.cfg.shutdown.target_unix_ts =
                        do_services::shutdown::compute_target_ts(&st.cfg.shutdown, now).unwrap_or(0);
                }
            }
        }
        "g_sd_mins" => {
            let pt = do_core::native::cursor_pos();
            let presets = [15i32, 30, 45, 60, 90, 120, 180];
            let cur = st.cfg.shutdown.minutes;
            let mut items: Vec<MenuEntry> = presets
                .iter()
                .enumerate()
                .map(|(i, &m)| {
                    let lbl = if do_core::i18n::is_en() {
                        format!("{} minutes", m)
                    } else {
                        format!("{} 分钟后", m)
                    };
                    MenuEntry::checked((i + 1) as u32, &lbl, cur == m)
                })
                .collect();
            items.push(MenuEntry::sep());
            items.push(MenuEntry::item(99, tr("自定义分钟数…", "Custom minutes…")));
            if let Some(c) = show_popup_menu(st.hwnd, pt.x, pt.y, &items) {
                let mut changed = false;
                if c == 99 {
                    if let Some(v) = dialogs::prompt_input(
                        tr("自定义倒计时分钟", "Custom Countdown Minutes"),
                        tr("请输入分钟数（1 ~ 1440）：", "Enter minutes (1 ~ 1440):"),
                        &st.cfg.shutdown.minutes.to_string(),
                        false,
                    ) {
                        if let Ok(m) = v.trim().parse::<i32>() {
                            st.cfg.shutdown.minutes = m.clamp(1, 1440);
                            changed = true;
                        }
                    }
                } else if let Some(&m) = presets.get((c - 1) as usize) {
                    st.cfg.shutdown.minutes = m;
                    changed = true;
                }
                if changed && st.cfg.shutdown.enabled {
                    let now = do_services::shutdown::now_unix_ts();
                    st.cfg.shutdown.target_unix_ts =
                        do_services::shutdown::compute_target_ts(&st.cfg.shutdown, now).unwrap_or(0);
                }
            }
        }
        "g_sd_time" => {
            let pt = do_core::native::cursor_pos();
            let presets = ["22:30", "23:00", "23:30", "00:00", "01:00"];
            let cur = st.cfg.shutdown.time_hm.trim();
            let mut items: Vec<MenuEntry> = presets
                .iter()
                .enumerate()
                .map(|(i, &hm)| MenuEntry::checked((i + 1) as u32, hm, cur == hm))
                .collect();
            items.push(MenuEntry::sep());
            items.push(MenuEntry::item(99, tr("自定义时间 (HH:MM)…", "Custom Time (HH:MM)…")));
            if let Some(c) = show_popup_menu(st.hwnd, pt.x, pt.y, &items) {
                let mut changed = false;
                if c == 99 {
                    if let Some(v) = dialogs::prompt_input(
                        tr("指定关机时刻", "Scheduled Time"),
                        tr("请输入 24 小时制时间（例如 23:30 或 00:45）：", "Enter 24-hour time (e.g. 23:30 or 00:45):"),
                        &st.cfg.shutdown.time_hm,
                        false,
                    ) {
                        if let Some((hh, mm)) = do_services::shutdown::parse_hm(&v) {
                            st.cfg.shutdown.time_hm = do_services::shutdown::format_hm(hh, mm);
                            changed = true;
                        } else {
                            dialogs::msg_warn(
                                tr("时间格式错误", "Invalid Time Format"),
                                tr("请输入有效的 24 小时制时间，例如 23:30。", "Please enter a valid 24-hour time such as 23:30."),
                            );
                        }
                    }
                } else if let Some(&hm) = presets.get((c - 1) as usize) {
                    st.cfg.shutdown.time_hm = hm.to_string();
                    changed = true;
                }
                if changed && st.cfg.shutdown.enabled {
                    let now = do_services::shutdown::now_unix_ts();
                    st.cfg.shutdown.target_unix_ts =
                        do_services::shutdown::compute_target_ts(&st.cfg.shutdown, now).unwrap_or(0);
                }
            }
        }
        "g_sd_repeat" => {
            st.cfg.shutdown.repeat_daily = !st.cfg.shutdown.repeat_daily;
        }
        "g_sd_warn" => {
            st.cfg.shutdown.warn_before = !st.cfg.shutdown.warn_before;
        }
        "g_sd_cancel" => {
            st.cfg.shutdown.enabled = false;
            st.cfg.shutdown.target_unix_ts = 0;
            st.status_msg = tr("已取消定时关机（点击「保存」生效）", "Scheduled shutdown canceled (click Save)").to_string();
        }
        "g_update_days" => {
            let pt = do_core::native::cursor_pos();
            let days_opts = [1i32, 3, 7, 14, 30];
            let cur = st.cfg.general.update_interval_days.max(1);
            let items: Vec<MenuEntry> = days_opts
                .iter()
                .enumerate()
                .map(|(i, &d)| {
                    let label = if do_core::i18n::is_en() {
                        if d == 1 { "Every 1 day".to_string() } else { format!("Every {} days", d) }
                    } else {
                        format!("每 {} 天检查一次", d)
                    };
                    MenuEntry::checked((i + 1) as u32, &label, cur == d)
                })
                .collect();
            if let Some(c) = show_popup_menu(st.hwnd, pt.x, pt.y, &items) {
                if let Some(&d) = days_opts.get((c - 1) as usize) {
                    st.cfg.general.update_interval_days = d;
                }
            }
        }
        "g_snap" => st.cfg.appearance.snap_to_edge = !st.cfg.appearance.snap_to_edge,
        "g_theme_pick" => {
            let pt = do_core::native::cursor_pos();
            let items: Vec<MenuEntry> = palette::PRESETS
                .iter()
                .enumerate()
                .map(|(i, p)| {
                    MenuEntry::checked(
                        (i + 1) as u32,
                        t(p.name),
                        st.cfg.appearance.theme.eq_ignore_ascii_case(p.id),
                    )
                })
                .collect();
            if let Some(c) = show_popup_menu(st.hwnd, pt.x, pt.y, &items) {
                if let Some(preset) = palette::PRESETS.get((c - 1) as usize) {
                    st.cfg.appearance.theme = preset.id.to_string();
                    st.cfg.appearance.opacity = preset.grid_opacity;
                    st.cfg.todos.opacity = preset.todo_opacity;
                    st.cfg.notes.opacity = preset.note_opacity;
                    st.cfg.appearance.corner_radius = preset.corner_radius;
                    st.pal = Palette::for_theme(preset.id);
                }
            }
        }
        "g_font_pick" => {
            if let Some(chosen) = dialogs::pick_font_dialog(&st.cfg.appearance.font_family) {
                st.cfg.appearance.font_family = chosen;
                crate::d2d::set_global_font_family(&st.cfg.appearance.font_family);
                let disp = if st.cfg.appearance.font_family.is_empty() {
                    crate::d2d::DEFAULT_FONT_FAMILY.to_string()
                } else {
                    st.cfg.appearance.font_family.clone()
                };
                st.status_msg = format!(
                    "{}{}（{}）",
                    tr("已选择全局字体：", "Selected global font: "),
                    disp,
                    tr("点击保存生效到全部窗口", "click Save to apply everywhere")
                );
            }
        }
        "g_font_reset" => {
            st.cfg.appearance.font_family.clear();
            st.cfg.appearance.text_scale = 1.0;
            crate::d2d::set_global_font_family("");
            crate::d2d::set_global_text_scale(1.0);
            st.status_msg = tr("已恢复默认全局字体与字号", "Reset global font & size to default").to_string();
        }
        "g_iconsz_pick" => {
            let pt = do_core::native::cursor_pos();
            let cur = st.cfg.appearance.icon_size;
            let items = vec![
                MenuEntry::checked(16, t("16 px（极小）"), cur == 16),
                MenuEntry::checked(24, t("24 px（小）"), cur == 24),
                MenuEntry::checked(32, t("32 px（中）"), cur == 32),
                MenuEntry::checked(48, t("48 px（大）"), cur == 48),
                MenuEntry::checked(64, t("64 px（特大）"), cur == 64),
                MenuEntry::checked(80, t("80 px（超大）"), cur == 80),
                MenuEntry::checked(96, t("96 px（巨型）"), cur == 96),
            ];
            if let Some(sz) = show_popup_menu(st.hwnd, pt.x, pt.y, &items) {
                st.cfg.appearance.icon_size = sz as i32;
            }
        }
        // Tab 2: Screenshot
        "s_enabled" => st.cfg.screenshot.enabled = !st.cfg.screenshot.enabled,
        "s_autosave" => st.cfg.screenshot.auto_save = !st.cfg.screenshot.auto_save,
        "s_copy" => st.cfg.screenshot.copy_to_clipboard = !st.cfg.screenshot.copy_to_clipboard,
        "s_cursor" => st.cfg.screenshot.include_cursor = !st.cfg.screenshot.include_cursor,
        "s_pin_top" => st.cfg.screenshot.pin_default_topmost = !st.cfg.screenshot.pin_default_topmost,
        "s_pin_shadow" => st.cfg.screenshot.pin_default_shadow = !st.cfg.screenshot.pin_default_shadow,
        "s_rec_mode_cycle" => {
            st.cfg.screenshot.rec_mode = if st.cfg.screenshot.rec_mode.eq_ignore_ascii_case("quick") {
                "normal".to_string()
            } else {
                "quick".to_string()
            };
        }
        "s_rec_fmt_cycle" => {
            st.cfg.screenshot.rec_format = if st.cfg.screenshot.rec_format.eq_ignore_ascii_case("gif") {
                "mp4".to_string()
            } else {
                "gif".to_string()
            };
        }
        "s_rec_fps_cycle" => {
            let opts = [5, 16, 24, 30, 60];
            let pos = opts.iter().position(|&v| v == st.cfg.screenshot.rec_fps).unwrap_or(2);
            st.cfg.screenshot.rec_fps = opts[(pos + 1) % opts.len()];
        }
        "s_rec_sys_audio" => st.cfg.screenshot.rec_system_audio = !st.cfg.screenshot.rec_system_audio,
        "s_rec_mic_audio" => st.cfg.screenshot.rec_mic_audio = !st.cfg.screenshot.rec_mic_audio,
        "s_rec_cursor" => st.cfg.screenshot.rec_include_cursor = !st.cfg.screenshot.rec_include_cursor,
        "s_rec_browse_dir" => {
            if let Some(d) = dialogs::pick_folder_dialog_owned(st.hwnd, tr("选择录屏保存目录", "Select Recording Output Folder")) {
                st.cfg.screenshot.rec_save_dir = d.to_string_lossy().into_owned();
            }
        }
        "s_rec_default_dir" => st.cfg.screenshot.rec_save_dir.clear(),
        "s_browse_dir" => {
            if let Some(d) = dialogs::pick_folder_dialog_owned(st.hwnd, t("选择截图保存目录")) {
                st.cfg.screenshot.save_dir = d.to_string_lossy().into_owned();
            }
        }
        "s_default_dir" => st.cfg.screenshot.save_dir.clear(),
        "s_edit_tpl" => {
            if let Some(v) = dialogs::prompt_input(t("文件名模板"), t("支持 {yyyy}{MM}{dd}{HH}{mm}{ss}{fff}/{date}/{time}："), &st.cfg.screenshot.file_name, false) {
                st.cfg.screenshot.file_name = v;
            }
        }
        "s_fmt_toggle" => {
            st.cfg.screenshot.format = if screenshot::is_jpeg(&st.cfg.screenshot.format) {
                "png".to_string()
            } else {
                "jpg".to_string()
            };
        }
        other if other.starts_with("s_col_") => {
            if let Ok(i) = other[6..].parse::<usize>() {
                if let Some(&(_, hex)) = SHOT_COLORS.get(i) {
                    st.cfg.screenshot.annot_color = hex.to_string();
                }
            }
        }
        // Tab 3: Clipboard
        "c_enabled" => st.cfg.clipboard.enabled = !st.cfg.clipboard.enabled,
        "c_hold_ctrl" => st.cfg.clipboard.hold_ctrl_paste = !st.cfg.clipboard.hold_ctrl_paste,
        "c_clear" => {
            st.clipboard.clear();
            st.status_msg = t("已清空粘贴板历史").to_string();
        }
        "c_check_conflicts" => check_all_hotkey_conflicts(st, true),
        // Tab 4: Wallpaper
        "w_enabled" => st.cfg.wallpaper.enabled = !st.cfg.wallpaper.enabled,
        "w_pinned" => st.cfg.wallpaper.pinned = !st.cfg.wallpaper.pinned,
        "w_res_cycle" => {
            st.cfg.wallpaper.resolution = match st.cfg.wallpaper.resolution.as_str() {
                "auto" => "1080p".to_string(),
                "1080p" => "4k".to_string(),
                _ => "auto".to_string(),
            };
        }
        "w_hist_cycle" => {
            let opts = [7, 14, 30, 60];
            let p = opts.iter().position(|&v| v == st.cfg.wallpaper.history_days).unwrap_or(2);
            st.cfg.wallpaper.history_days = opts[(p + 1) % opts.len()];
        }
        "w_keep_cycle" => {
            let opts = [6, 12, 24, 36];
            let p = opts.iter().position(|&v| v == st.cfg.wallpaper.keep_months).unwrap_or(1);
            st.cfg.wallpaper.keep_months = opts[(p + 1) % opts.len()];
        }
        "w_browse_dir" => {
            if let Some(d) = dialogs::pick_folder_dialog_owned(st.hwnd, t("选择壁纸目录")) {
                st.cfg.wallpaper.dir = d.to_string_lossy().into_owned();
            }
        }
        "w_default_dir" => st.cfg.wallpaper.dir.clear(),
        "w_download" => {
            if st.async_busy {
                st.status_msg = t("已有后台任务正在进行，请稍候…").to_string();
                return;
            }
            st.async_busy = true;
            st.status_msg = t("正在后台下载最近壁纸，请稍候…").to_string();
            let mut wp_cfg = st.cfg.wallpaper.clone();
            let q = st.async_results.clone();
            let hwnd_raw = st.hwnd.0 as isize;
            let done_prefix = t("壁纸下载完成").to_string();
            std::thread::spawn(move || {
                let (ok, fail) = wallpaper::fetch_batch(&mut wp_cfg, 3, true);
                let status = format!("{}: {} ok, {} fail", done_prefix, ok, fail);
                q.lock().push(SettingsAsyncResult::Wallpaper { cfg: wp_cfg, status });
                unsafe {
                    let _ = PostMessageW(HWND(hwnd_raw as *mut _), WM_SETTINGS_ASYNC_DONE, WPARAM(0), LPARAM(0));
                }
            });
        }
        "w_apply_today" => {
            if let Some(first) = st.cfg.wallpaper.days.first().cloned() {
                let p = wallpaper::resolve_dir(&st.cfg.wallpaper).join(&first.file);
                match wallpaper::apply_wallpaper_path(&p) {
                    Ok(()) => {
                        st.cfg.wallpaper.current = first.date;
                        st.status_msg = t("已切换为最新壁纸").to_string();
                    }
                    Err(e) => st.status_msg = format!("{}{}", t("应用失败："), e),
                }
            }
        }
        "w_open_dir" => {
            let dir = wallpaper::resolve_dir(&st.cfg.wallpaper);
            let _ = std::fs::create_dir_all(&dir);
            let _ = shell_open("explorer.exe", "open", &dir.to_string_lossy());
        }
        "open_website" => {
            let _ = shell_open("https://xxc666.com", "open", "");
        }
        "open_github" => {
            let _ = shell_open("https://github.com/xxc2011/DesktopAssistant/issues", "open", "");
        }
        "tr_enabled" => {
            st.cfg.translate.enabled = !st.cfg.translate.enabled;
        }
        "tr_mode_auto" => {
            st.cfg.translate.mode = "auto".to_string();
        }
        "tr_mode_zh2en" => {
            st.cfg.translate.mode = "zh2en".to_string();
        }
        "tr_mode_en2zh" => {
            st.cfg.translate.mode = "en2zh".to_string();
        }
        "tr_open_now" => unsafe {
            if let Ok(host) = windows::Win32::UI::WindowsAndMessaging::FindWindowW(
                PCWSTR(to_wide("DesktopOrganizerHostWnd").as_ptr()),
                PCWSTR::null(),
            ) {
                let mode_code = match st.cfg.translate.mode.as_str() {
                    "zh2en" => 1usize,
                    "en2zh" => 2usize,
                    _ => 0usize,
                };
                let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(
                    host,
                    windows::Win32::UI::WindowsAndMessaging::WM_APP + 309,
                    WPARAM(mode_code),
                    LPARAM(0),
                );
            }
        },
        "qa_screen_off_en" => {
            st.cfg.quick_actions.screen_off_enabled = !st.cfg.quick_actions.screen_off_enabled;
        }
        "qa_screen_off_block_keys" => {
            st.cfg.quick_actions.screen_off_block_keys = !st.cfg.quick_actions.screen_off_block_keys;
        }
        "qa_boss_en" => {
            st.cfg.quick_actions.boss_key_enabled = !st.cfg.quick_actions.boss_key_enabled;
        }
        "qa_boss_style_office" => {
            st.cfg.quick_actions.boss_style = "office".to_string();
        }
        "qa_boss_style_wps" => {
            st.cfg.quick_actions.boss_style = "wps".to_string();
        }
        "rem_enabled" => {
            st.cfg.reminders.enabled = !st.cfg.reminders.enabled;
        }
        "rem_sound" => {
            st.cfg.reminders.sound_enabled = !st.cfg.reminders.sound_enabled;
        }
        "rem_corner_tl" => st.cfg.reminders.corner = "tl".to_string(),
        "rem_corner_bl" => st.cfg.reminders.corner = "bl".to_string(),
        "rem_corner_tr" => st.cfg.reminders.corner = "tr".to_string(),
        "rem_corner_br" => st.cfg.reminders.corner = "br".to_string(),
        "rem_edit_presets" => {
            let cur = st.cfg.reminders.presets.join(", ");
            if let Some(raw) = dialogs::prompt_input(
                t("编辑预设提醒名称"),
                t("用逗号或空格分隔（如：吃饭, 下班, 开会）："),
                &cur,
                false,
            ) {
                let list: Vec<String> = raw
                    .split([',', '，', ';', '、', ' '])
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect();
                if !list.is_empty() {
                    st.cfg.reminders.presets = list;
                }
            }
        }
        "rem_new" => {
            let def_name = st.cfg.reminders.presets.first().cloned().unwrap_or_else(|| "吃饭".to_string());
            st.cfg.reminders.items.push(do_core::config::ReminderItem {
                name: def_name,
                hour: 12,
                minute: 0,
                repeat: "legal_workday".to_string(),
                enabled: true,
                ..Default::default()
            });
            st.sel_reminder_idx = st.cfg.reminders.items.len().saturating_sub(1);
        }
        "rem_del" => {
            if st.sel_reminder_idx < st.cfg.reminders.items.len() {
                st.cfg.reminders.items.remove(st.sel_reminder_idx);
                st.sel_reminder_idx = st.sel_reminder_idx.saturating_sub(1);
            }
        }
        "rem_toggle_item" => {
            if let Some(it) = st.cfg.reminders.items.get_mut(st.sel_reminder_idx) {
                it.enabled = !it.enabled;
            }
        }
        "rem_edit_name" => {
            if let Some(it) = st.cfg.reminders.items.get_mut(st.sel_reminder_idx) {
                if let Some(n) = dialogs::prompt_input(t("提醒名称"), t("输入提醒名称（如 吃饭 / 下班 / 开会）："), &it.name, false) {
                    if !n.trim().is_empty() {
                        it.name = n.trim().to_string();
                    }
                }
            }
        }
        "rem_edit_time" => {
            if let Some(it) = st.cfg.reminders.items.get_mut(st.sel_reminder_idx) {
                let cur = format!("{:02}:{:02}", it.hour, it.minute);
                if let Some(raw) = dialogs::prompt_input(t("提醒时间"), t("输入 24 小时制时间（如 12:00 或 18:30）："), &cur, false) {
                    let clean = raw.trim().replace('：', ":");
                    let parts: Vec<&str> = clean.split(':').collect();
                    if parts.len() == 2 {
                        if let (Ok(h), Ok(m)) = (parts[0].trim().parse::<u8>(), parts[1].trim().parse::<u8>()) {
                            if h < 24 && m < 60 {
                                it.hour = h;
                                it.minute = m;
                                it.last_fired.clear();
                            }
                        }
                    }
                }
            }
        }
        "rem_alt_odd" => {
            if let Some(it) = st.cfg.reminders.items.get_mut(st.sel_reminder_idx) {
                it.alt_week_odd = !it.alt_week_odd;
            }
        }
        "rem_shift_rule" => {
            if let Some(it) = st.cfg.reminders.items.get_mut(st.sel_reminder_idx) {
                let cur = format!("{},{}", it.shift_work_days.max(1), it.shift_rest_days.max(1));
                if let Some(raw) = dialogs::prompt_input(t("轮班制规则"), t("输入「连续工作天数,休息天数」（例如 3,1 或 4,2）："), &cur, false) {
                    let parts: Vec<&str> = raw.split([',', '，', '/', ' ']).filter(|s| !s.trim().is_empty()).collect();
                    if parts.len() >= 2 {
                        if let (Ok(w), Ok(r)) = (parts[0].trim().parse::<i32>(), parts[1].trim().parse::<i32>()) {
                            it.shift_work_days = w.clamp(1, 30);
                            it.shift_rest_days = r.clamp(1, 30);
                            if it.shift_anchor_date.is_empty() {
                                it.shift_anchor_date = chrono::Local::now().format("%Y-%m-%d").to_string();
                            }
                        }
                    }
                }
            }
        }
        other if other.starts_with("rem_sel_") => {
            if let Ok(idx) = other[8..].parse::<usize>() {
                st.sel_reminder_idx = idx;
            }
        }
        other if other.starts_with("rem_rep_") => {
            let code = &other[8..];
            if let Some(it) = st.cfg.reminders.items.get_mut(st.sel_reminder_idx) {
                it.repeat = code.to_string();
            }
        }
        other if other.starts_with("rem_wd_") => {
            if let Ok(wd) = other[7..].parse::<usize>() {
                if let Some(it) = st.cfg.reminders.items.get_mut(st.sel_reminder_idx) {
                    if wd < 7 {
                        it.custom_days[wd] = !it.custom_days[wd];
                    }
                }
            }
        }
        other if other.starts_with("rem_preset_pick_") => {
            if let Ok(idx) = other[16..].parse::<usize>() {
                if let Some(pname) = st.cfg.reminders.presets.get(idx).cloned() {
                    if let Some(it) = st.cfg.reminders.items.get_mut(st.sel_reminder_idx) {
                        it.name = pname;
                    }
                }
            }
        }
        "qa_test_screen_off" => unsafe {
            if let Ok(host) = windows::Win32::UI::WindowsAndMessaging::FindWindowW(
                PCWSTR(to_wide("DesktopOrganizerHostWnd").as_ptr()),
                PCWSTR::null(),
            ) {
                let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(
                    host,
                    windows::Win32::UI::WindowsAndMessaging::WM_APP + 307,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
        },
        "qa_preview_boss" => unsafe {
            if let Ok(host) = windows::Win32::UI::WindowsAndMessaging::FindWindowW(
                PCWSTR(to_wide("DesktopOrganizerHostWnd").as_ptr()),
                PCWSTR::null(),
            ) {
                let is_wps = if st.cfg.quick_actions.boss_style.eq_ignore_ascii_case("wps") {
                    1
                } else {
                    0
                };
                let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(
                    host,
                    windows::Win32::UI::WindowsAndMessaging::WM_APP + 306,
                    WPARAM(is_wps),
                    LPARAM(0),
                );
            }
        },
        // Tab 5: Categories
        "cat_tab_hover" => st.cfg.merged.tab_hover = !st.cfg.merged.tab_hover,
        "cat_autosize" => st.cfg.merged.auto_size = !st.cfg.merged.auto_size,
        "cat_autoarr" => st.cfg.merged.auto_arrange = !st.cfg.merged.auto_arrange,
        "cat_new" => {
            if let Some(name) = dialogs::prompt_input(t("新建分类页签"), t("页签名称："), t("新分类"), false) {
                let t = name.trim();
                if !t.is_empty() {
                    let id = format!("tab_{}", &uuid::Uuid::new_v4().simple().to_string()[..6]);
                    st.cfg.boxes.push(BoxSpec {
                        id,
                        name: t.to_string(),
                        kind: "custom".to_string(),
                        recent_days: 7,
                        ..Default::default()
                    });
                }
            }
        }
        "cat_del" => {
            let tab_ids: Vec<String> = st.cfg.all_tab_boxes().iter().map(|b| b.id.clone()).collect();
            if let Some(id) = tab_ids.get(st.sel_cat_idx) {
                if st.cfg.boxes.iter().any(|b| &b.id == id && !b.is_builtin_tab()) {
                    st.cfg.boxes.retain(|b| &b.id != id);
                    st.sel_cat_idx = st.sel_cat_idx.saturating_sub(1);
                }
            }
        }
        "cat_toggle_visible" => {
            let tab_ids: Vec<String> = st.cfg.all_tab_boxes().iter().map(|b| b.id.clone()).collect();
            if let Some(id) = tab_ids.get(st.sel_cat_idx).cloned() {
                let visible_cnt = st.cfg.boxes.iter().filter(|b| !b.is_pin_box() && b.visible).count();
                let currently_vis = st
                    .cfg
                    .boxes
                    .iter()
                    .find(|b| b.id == id)
                    .map(|b| b.visible)
                    .unwrap_or(true);
                if currently_vis && visible_cnt <= 1 {
                    st.status_msg = tr(
                        "至少需要保留一个显示的分类页签",
                        "At least one category tab must remain visible",
                    )
                    .to_string();
                } else if let Some(b) = st.cfg.boxes.iter_mut().find(|b| b.id == id) {
                    b.visible = !b.visible;
                    if !b.visible && st.cfg.merged.active_tab == id {
                        if let Some(first_vis) = st.cfg.boxes.iter().find(|x| !x.is_pin_box() && x.visible) {
                            st.cfg.merged.active_tab = first_vis.id.clone();
                        }
                    }
                }
            }
        }
        "cat_rename" => {
            let tab_ids: Vec<String> = st.cfg.all_tab_boxes().iter().map(|b| b.id.clone()).collect();
            if let Some(id) = tab_ids.get(st.sel_cat_idx).cloned() {
                let cur = st.cfg.boxes.iter().find(|b| b.id == id).map(|b| b.name.clone()).unwrap_or_default();
                if let Some(n) = dialogs::prompt_input(t("页签名称"), t("输入新的页签名称："), &cur, false) {
                    if let Some(b) = st.cfg.boxes.iter_mut().find(|b| b.id == id) {
                        if !n.trim().is_empty() {
                            b.name = n.trim().to_string();
                        }
                    }
                }
            }
        }
        v @ ("cat_view_tiles" | "cat_view_preview" | "cat_view_details") => {
            let tab_ids: Vec<String> = st.cfg.all_tab_boxes().iter().map(|b| b.id.clone()).collect();
            if let Some(id) = tab_ids.get(st.sel_cat_idx).cloned() {
                let mode = match v {
                    "cat_view_details" => "details",
                    "cat_view_preview" => "preview",
                    _ => "tiles",
                };
                if let Some(b) = st.cfg.boxes.iter_mut().find(|b| b.id == id) {
                    b.view = mode.to_string();
                }
            }
        }
        "cat_edit_patterns" => {
            let tab_ids: Vec<String> = st.cfg.all_tab_boxes().iter().map(|b| b.id.clone()).collect();
            if let Some(id) = tab_ids.get(st.sel_cat_idx).cloned() {
                let cur = st.cfg.boxes.iter().find(|b| b.id == id).map(|b| b.patterns.join(", ")).unwrap_or_default();
                if let Some(raw) = dialogs::prompt_input(t("扩展名或通配符"), t("用逗号或空格分隔（如 .pdf, *.xlsx, 报告）："), &cur, false) {
                    if let Some(b) = st.cfg.boxes.iter_mut().find(|b| b.id == id) {
                        b.patterns = raw
                            .split([',', ';', ' '])
                            .map(|s| s.trim().to_string())
                            .filter(|s| !s.is_empty())
                            .collect();
                    }
                }
            }
        }
        "cat_kind_pick" => {
            let tab_ids: Vec<String> = st.cfg.all_tab_boxes().iter().map(|b| b.id.clone()).collect();
            if let Some(id) = tab_ids.get(st.sel_cat_idx).cloned() {
                let cur_kind = st.cfg.boxes.iter().find(|b| b.id == id).map(|b| b.kind.clone()).unwrap_or_default();
                let kinds = [
                    (9u32, "system", tr("内置 · 系统（此电脑 / 回收站 / 控制面板 / 上帝模式等）", "Built-in · System (This PC / Recycle Bin / Control Panel / God Mode)")),
                    (1u32, "programs", t("内置 · 程序（快捷方式 / exe / bat）")),
                    (2, "documents", t("内置 · 文档（文字 / 表格 / PPT / PDF）")),
                    (3, "folders", t("内置 · 文件夹")),
                    (4, "images", t("内置 · 图片")),
                    (5, "archives", t("内置 · 压缩包")),
                    (6, "recent", t("内置 · 最近 N 天")),
                    (7, "other", t("内置 · 其他")),
                    (8, "custom", t("自定义规则（扩展名 / 通配符 / 最近天数）")),
                ];
                let pt = do_core::native::cursor_pos();
                let items: Vec<MenuEntry> = kinds
                    .iter()
                    .map(|&(cid, k, lbl)| MenuEntry::checked(cid, lbl, cur_kind == k))
                    .collect();
                if let Some(c) = show_popup_menu(st.hwnd, pt.x, pt.y, &items) {
                    if let Some(&(_, k, _)) = kinds.iter().find(|&&(cid, _, _)| cid == c) {
                        if let Some(b) = st.cfg.boxes.iter_mut().find(|b| b.id == id) {
                            b.kind = k.to_string();
                        }
                    }
                }
            }
        }
        "cat_edit_days" => {
            let tab_ids: Vec<String> = st.cfg.all_tab_boxes().iter().map(|b| b.id.clone()).collect();
            if let Some(id) = tab_ids.get(st.sel_cat_idx).cloned() {
                let cur = st.cfg.boxes.iter().find(|b| b.id == id).map(|b| b.recent_days.to_string()).unwrap_or_default();
                if let Some(raw) = dialogs::prompt_input(t("最近 N 天"), t("输入天数（0 表示不限，1-365）："), &cur, false) {
                    if let Ok(days) = raw.trim().parse::<i32>() {
                        if let Some(b) = st.cfg.boxes.iter_mut().find(|b| b.id == id) {
                            b.recent_days = days.clamp(0, 365);
                            if b.kind == "recent" && b.name.starts_with("最近 ") {
                                b.name = format!("最近 {} 天", b.recent_days.max(1));
                            }
                        }
                    }
                }
            }
        }
        "cat_up" => {
            let tab_indices: Vec<usize> = st.cfg.boxes.iter().enumerate().filter(|(_, b)| !b.is_pin_box()).map(|(i, _)| i).collect();
            if st.sel_cat_idx > 0 && st.sel_cat_idx < tab_indices.len() {
                st.cfg.boxes.swap(tab_indices[st.sel_cat_idx], tab_indices[st.sel_cat_idx - 1]);
                st.sel_cat_idx -= 1;
            }
        }
        "cat_down" => {
            let tab_indices: Vec<usize> = st.cfg.boxes.iter().enumerate().filter(|(_, b)| !b.is_pin_box()).map(|(i, _)| i).collect();
            if st.sel_cat_idx + 1 < tab_indices.len() {
                st.cfg.boxes.swap(tab_indices[st.sel_cat_idx], tab_indices[st.sel_cat_idx + 1]);
                st.sel_cat_idx += 1;
            }
        }
        other if other.starts_with("cat_sel_") => {
            if let Ok(i) = other[8..].parse::<usize>() {
                st.sel_cat_idx = i;
            }
        }
        // Tab 6: Pin boxes
        "pin_new" => {
            if let Some(name) = dialogs::prompt_input(t("新建格子"), t("输入格子名称："), t("常用文件"), false) {
                let t = name.trim();
                if !t.is_empty() {
                    let id = format!("pin_{}", &uuid::Uuid::new_v4().simple().to_string()[..6]);
                    st.cfg.boxes.push(BoxSpec {
                        id,
                        name: t.to_string(),
                        kind: "dir".to_string(),
                        pins: Some(Vec::new()),
                        x_ratio: 0.36,
                        y_ratio: 0.06,
                        width: 260.0,
                        auto_arrange: true,
                        ..Default::default()
                    });
                }
            }
        }
        "pin_del" => {
            let ids: Vec<String> = st.cfg.pin_boxes().iter().map(|b| b.id.clone()).collect();
            if let Some(id) = ids.get(st.sel_pin_box_idx) {
                st.cfg.boxes.retain(|b| &b.id != id);
                st.sel_pin_box_idx = st.sel_pin_box_idx.saturating_sub(1);
            }
        }
        v @ ("pin_view_tiles" | "pin_view_preview" | "pin_view_details") => {
            let ids: Vec<String> = st.cfg.pin_boxes().iter().map(|b| b.id.clone()).collect();
            if let Some(id) = ids.get(st.sel_pin_box_idx).cloned() {
                let mode = match v {
                    "pin_view_details" => "details",
                    "pin_view_preview" => "preview",
                    _ => "tiles",
                };
                if let Some(b) = st.cfg.boxes.iter_mut().find(|b| b.id == id) {
                    b.view = mode.to_string();
                }
            }
        }
        "pin_add_files" => {
            let ids: Vec<String> = st.cfg.pin_boxes().iter().map(|b| b.id.clone()).collect();
            if let Some(id) = ids.get(st.sel_pin_box_idx).cloned() {
                let files = dialogs::pick_files_dialog(t("添加文件到格子"), true);
                if let Some(b) = st.cfg.boxes.iter_mut().find(|b| b.id == id) {
                    let pins = b.pins.get_or_insert_with(Vec::new);
                    for f in files {
                        let s = f.to_string_lossy().into_owned();
                        if !pins.iter().any(|x| x.eq_ignore_ascii_case(&s)) {
                            pins.push(s);
                        }
                    }
                }
            }
        }
        "pin_add_folder" => {
            let ids: Vec<String> = st.cfg.pin_boxes().iter().map(|b| b.id.clone()).collect();
            if let Some(id) = ids.get(st.sel_pin_box_idx).cloned() {
                if let Some(dir) = dialogs::pick_folder_dialog_owned(st.hwnd, t("添加文件夹到格子")) {
                    if let Some(b) = st.cfg.boxes.iter_mut().find(|b| b.id == id) {
                        let pins = b.pins.get_or_insert_with(Vec::new);
                        let s = dir.to_string_lossy().into_owned();
                        if !pins.iter().any(|x| x.eq_ignore_ascii_case(&s)) {
                            pins.push(s);
                        }
                    }
                }
            }
        }
        "pin_clear" => {
            let ids: Vec<String> = st.cfg.pin_boxes().iter().map(|b| b.id.clone()).collect();
            if let Some(id) = ids.get(st.sel_pin_box_idx).cloned() {
                if let Some(b) = st.cfg.boxes.iter_mut().find(|b| b.id == id) {
                    b.pins = Some(Vec::new());
                }
            }
        }
        "pin_up" => {
            let pin_indices: Vec<usize> = st.cfg.boxes.iter().enumerate().filter(|(_, b)| b.is_pin_box()).map(|(i, _)| i).collect();
            if st.sel_pin_box_idx > 0 && st.sel_pin_box_idx < pin_indices.len() {
                st.cfg.boxes.swap(pin_indices[st.sel_pin_box_idx], pin_indices[st.sel_pin_box_idx - 1]);
                st.sel_pin_box_idx -= 1;
            }
        }
        "pin_down" => {
            let pin_indices: Vec<usize> = st.cfg.boxes.iter().enumerate().filter(|(_, b)| b.is_pin_box()).map(|(i, _)| i).collect();
            if st.sel_pin_box_idx + 1 < pin_indices.len() {
                st.cfg.boxes.swap(pin_indices[st.sel_pin_box_idx], pin_indices[st.sel_pin_box_idx + 1]);
                st.sel_pin_box_idx += 1;
            }
        }
        "pin_del_item" => {
            let ids: Vec<String> = st.cfg.pin_boxes().iter().map(|b| b.id.clone()).collect();
            if let Some(id) = ids.get(st.sel_pin_box_idx).cloned() {
                if let Some(b) = st.cfg.boxes.iter_mut().find(|b| b.id == id) {
                    if let Some(ref mut pins) = b.pins {
                        if st.sel_pin_item_idx < pins.len() {
                            pins.remove(st.sel_pin_item_idx);
                            st.sel_pin_item_idx = st.sel_pin_item_idx.saturating_sub(1);
                        }
                    }
                }
            }
        }
        other if other.starts_with("pin_item_") => {
            if let Ok(i) = other[9..].parse::<usize>() {
                st.sel_pin_item_idx = i;
            }
        }
        other if other.starts_with("pin_sel_") => {
            if let Ok(i) = other[8..].parse::<usize>() {
                st.sel_pin_box_idx = i;
                st.sel_pin_item_idx = 0;
            }
        }
        // Tab 7: Notes & WebDAV
        "n_set_pwd" => {
            if let Some(p1) = dialogs::prompt_input(t("设置便条密码"), t("输入新密码："), "", true) {
                if !p1.is_empty() {
                    if let Some(p2) = dialogs::prompt_input(t("确认便条密码"), t("再次输入密码："), "", true) {
                        if p1 == p2 {
                            match note_store::set_password(&p1) {
                                Ok(()) => st.status_msg = t("已启用 AES-256-GCM 便条加密").to_string(),
                                Err(e) => st.status_msg = e.to_string(),
                            }
                        } else {
                            st.status_msg = t("两次输入的密码不一致").to_string();
                        }
                    }
                }
            }
        }
        "n_chg_pwd" => {
            if let Some(old) = dialogs::prompt_input(t("修改便条密码"), t("输入原密码："), "", true) {
                if let Some(newp) = dialogs::prompt_input(t("修改便条密码"), t("输入新密码："), "", true) {
                    match note_store::change_password(&old, &newp) {
                        Ok(()) => st.status_msg = t("密码已修改").to_string(),
                        Err(e) => st.status_msg = e.to_string(),
                    }
                }
            }
        }
        "n_rm_pwd" => {
            if let Some(pwd) = dialogs::prompt_input(t("移除便条密码"), t("输入当前密码以解密并转为明文保存："), "", true) {
                match note_store::remove_password(&pwd) {
                    Ok(()) => st.status_msg = t("已移除密码保护").to_string(),
                    Err(e) => st.status_msg = e.to_string(),
                }
            }
        }
        "n_lock_now" => {
            note_store::lock();
            st.status_msg = t("便条已锁定").to_string();
        }
        "n_hello" => {
            st.cfg.notes.allow_hello = !st.cfg.notes.allow_hello;
            note_store::set_allow_hello(st.cfg.notes.allow_hello);
            if !st.cfg.notes.allow_hello {
                note_store::revoke_hello();
            }
        }
        "n_visible" => st.cfg.notes.visible = !st.cfg.notes.visible,
        "n_edit_on_create" => st.cfg.notes.edit_on_create = !st.cfg.notes.edit_on_create,
        "n_autolock" => {
            if let Some(v) = dialogs::prompt_input(t("闲置自动锁定（分钟）"), t("0 表示关闭，范围 0-240："), &st.cfg.notes.auto_lock_minutes.to_string(), false) {
                if let Ok(m) = v.trim().parse::<i32>() {
                    st.cfg.notes.auto_lock_minutes = m.clamp(0, 240);
                }
            }
        }
        other if other.starts_with("n_col_") => {
            if let Ok(i) = other[6..].parse::<usize>() {
                if let Some(&hex) = note_store::COLORS.get(i) {
                    st.cfg.notes.default_color = hex.to_string();
                }
            }
        }
        // Tab 8: Date & Weather
        "dt_enabled" => st.cfg.datetime.enabled = !st.cfg.datetime.enabled,
        "dt_todo_vis" => st.cfg.todos.panel_visible = !st.cfg.todos.panel_visible,
        "dt_holiday" => st.cfg.datetime.show_holiday = !st.cfg.datetime.show_holiday,
        "dt_mode_cycle" => {
            st.cfg.datetime.mode = match st.cfg.datetime.mode.as_str() {
                "day" => "week".to_string(),
                "week" => "month".to_string(),
                _ => "day".to_string(),
            };
        }
        "dt_week_start" => {
            st.cfg.datetime.week_start = match st.cfg.datetime.week_start.as_str() {
                "monday" => "sunday".to_string(),
                "sunday" => "auto".to_string(),
                _ => "monday".to_string(),
            };
        }
        "dt_holiday_region" => {
            st.cfg.datetime.holiday_region = match st.cfg.datetime.holiday_region.as_str() {
                "cn" => "none".to_string(),
                "none" => "auto".to_string(),
                _ => "cn".to_string(),
            };
        }
        "w_temp_unit" => {
            st.cfg.weather.temp_unit = if st.cfg.weather.temp_unit.eq_ignore_ascii_case("F") {
                "C".to_string()
            } else {
                "F".to_string()
            };
        }
        "w_wea_enabled" => st.cfg.weather.enabled = !st.cfg.weather.enabled,
        "dt_lunar" => st.cfg.datetime.show_lunar = !st.cfg.datetime.show_lunar,
        "dt_show_wea" => st.cfg.datetime.show_weather = !st.cfg.datetime.show_weather,
        "w_city_search" => {
            if let Some(picked) = dialogs::pick_weather_location(
                &st.cfg.weather.city,
                &st.cfg.weather.city_code,
                st.cfg.weather.auto_locate,
            ) {
                match picked {
                    dialogs::PickedWeatherLocation::Manual { code, city, region } => {
                        st.cfg.weather.auto_locate = false;
                        st.cfg.weather.city_code = code.clone();
                        st.cfg.weather.city = city.clone();
                        st.status_msg = if region.is_empty() {
                            format!("{}{} ({})", t("已选择城市："), city, tr("点击「保存」生效", "Click Save to apply"))
                        } else {
                            format!("{}{} · {} ({})", t("已选择城市："), city, region, tr("点击「保存」生效", "Click Save to apply"))
                        };
                    }
                    dialogs::PickedWeatherLocation::AutoLocate => {
                        start_weather_auto_locate(st);
                    }
                }
            }
        }
        "w_auto_locate" => {
            start_weather_auto_locate(st);
        }
        "w_refresh_cycle" => {
            let opts = [1.0, 2.0, 3.0, 6.0, 12.0, 24.0];
            let p = opts.iter().position(|&v| (v - st.cfg.weather.refresh_hours).abs() < 0.1).unwrap_or(2);
            st.cfg.weather.refresh_hours = opts[(p + 1) % opts.len()];
        }
        // Tab 9: Monitor
        "m_enabled" => st.cfg.monitor.enabled = !st.cfg.monitor.enabled,
        "m_clock" => st.cfg.monitor.toggle_group(do_core::config::MonitorGroup::Clock),
        "m_cpu" => st.cfg.monitor.toggle_group(do_core::config::MonitorGroup::Cpu),
        "m_gpu" => st.cfg.monitor.toggle_group(do_core::config::MonitorGroup::Gpu),
        "m_mem" => st.cfg.monitor.toggle_group(do_core::config::MonitorGroup::Memory),
        "m_net" => st.cfg.monitor.toggle_group(do_core::config::MonitorGroup::Net),
        "m_disk" => st.cfg.monitor.toggle_group(do_core::config::MonitorGroup::Disk),
        "m_sys" => st.cfg.monitor.toggle_group(do_core::config::MonitorGroup::System),
        "m_col_cycle" => {
            st.cfg.monitor.columns = if st.cfg.monitor.columns == 2 { 1 } else { 2 };
        }
        "m_customize" => {
            if let Some(updated) = crate::monitor_metrics_window::show_monitor_metrics_window(
                st.hwnd,
                &st.cfg.monitor,
                &st.pal,
            ) {
                st.cfg.monitor = updated;
                st.status_msg = tr(
                    "已更新监控指标、显示样式与排列（点击右下角「保存」生效）",
                    "Updated monitor metrics, styles & layout (click Save to apply)",
                )
                .to_string();
            }
        }
        "m_reset_default" => {
            st.cfg.monitor.reset_metrics_to_default();
            st.status_msg = tr(
                "已恢复资源监控默认显示内容（点击右下角「保存」生效）",
                "Restored default monitor display settings (click Save to apply)",
            )
            .to_string();
        }
        "m_sensor_task" => {
            let is_del = ntp::query_sensor_task();
            let op = if is_del { "delete" } else { "register" };
            let res: Result<(), String> = if do_core::diagnostics::is_elevated() {
                if is_del {
                    ntp::delete_sensor_task_core().map_err(|e| e.to_string())
                } else {
                    ntp::register_sensor_task_core(&app_info::data_dir()).map_err(|e| e.to_string())
                }
            } else {
                let rf = std::env::temp_dir().join(format!("da_stask_{}.json", std::process::id()));
                let args = format!("--sensor-task {} --result \"{}\"", op, rf.display());
                let wait_res = do_core::diagnostics::run_elevated_and_wait(&args, 15_000);
                let out = match wait_res {
                    Ok(code) => {
                        let parsed = std::fs::read_to_string(&rf)
                            .ok()
                            .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok());
                        if code == 0 || parsed.as_ref().and_then(|v| v.get("ok").and_then(|b| b.as_bool())).unwrap_or(false) {
                            Ok(())
                        } else {
                            Err(parsed
                                .and_then(|v| v.get("error").and_then(|e| e.as_str()).map(|s| s.to_string()))
                                .unwrap_or_else(|| format!("exit {}", code)))
                        }
                    }
                    Err(e) => Err(e),
                };
                let _ = std::fs::remove_file(&rf);
                out
            };
            match res {
                Ok(()) => {
                    st.cfg.monitor.sensor_autostart = !is_del;
                    st.status_msg = if is_del {
                        t("已删除传感器开机静默提权任务").to_string()
                    } else {
                        t("已注册传感器开机静默提权任务（以后开机自动免 UAC 启动）").to_string()
                    };
                }
                Err(e) => st.status_msg = format!("{}{}", t("操作失败："), e),
            }
        }
        // Tab 10: Hotkeys
        "hk_check_all" => check_all_hotkey_conflicts(st, false),
        // Tab 11: Search
        "sr_enabled" => st.cfg.search.enabled = !st.cfg.search.enabled,
        "sr_dctrl" => st.cfg.search.double_ctrl = !st.cfg.search.double_ctrl,
        "sr_drives" => st.cfg.search.index_drives = !st.cfg.search.index_drives,
        "sr_removable" => st.cfg.search.include_removable = !st.cfg.search.include_removable,
        "sr_outside" => st.cfg.search.close_on_outside_click = !st.cfg.search.close_on_outside_click,
        "sr_quicklook" => st.cfg.search.use_quicklook = !st.cfg.search.use_quicklook,
        "sr_ql_dir" => {
            if let Some(d) = dialogs::pick_folder_dialog_owned(st.hwnd, t("选择 QuickLook 所在目录（含 QuickLook.exe）")) {
                let exe = d.join("QuickLook.exe");
                if exe.is_file() {
                    let dir_str = d.to_string_lossy().into_owned();
                    st.cfg.search.quicklook_dir = dir_str;
                    st.cfg.search.use_quicklook = true;
                    st.status_msg = format!("{}{}", t("已指定 QuickLook："), exe.to_string_lossy());
                } else {
                    st.status_msg = format!("{}{}", t("所选目录未找到 QuickLook.exe："), d.to_string_lossy());
                }
            }
        }
        "sr_ql_dir_clear" => {
            st.cfg.search.quicklook_dir.clear();
            st.status_msg = t("已清除手动指定的 QuickLook 目录，改用自动搜索检测").to_string();
        }
        "sr_refresh_drives" => {
            st.drives = engine::list_drives();
            let fixed_n = st.drives.iter().filter(|d| !d.is_removable).count();
            let rem_n = st.drives.iter().filter(|d| d.is_removable).count();
            let letters: Vec<&str> = st.drives.iter().map(|d| d.letter.as_str()).collect();
            let ts = chrono::Local::now().format("%H:%M:%S").to_string();
            let list_txt = if letters.is_empty() { t("无").to_string() } else { letters.join(", ") };
            st.drives_refreshed_note = format!("{} {} ({}: {})", tr("已于", "Refreshed at"), ts, st.drives.len(), list_txt);
            st.status_msg = format!(
                "{} ({}) — {} ({}, {}/{})",
                tr("磁盘列表已刷新", "Drives refreshed"),
                ts,
                st.drives.len(),
                list_txt,
                fixed_n,
                rem_n
            );
        }
        "sr_rebuild" => {
            FastSearchEngine::instance().update_config(st.cfg.search.clone());
            FastSearchEngine::instance().rebuild_async();
            st.status_msg = t("已在后台启动全盘快速索引重建…").to_string();
        }
        "sr_max_items" => {
            let pt = do_core::native::cursor_pos();
            let presets: &[usize] = &[1_500_000, 3_000_000, 5_000_000, 8_000_000, 10_000_000];
            let cur = st.cfg.search.max_index_items;
            let mut items: Vec<MenuEntry> = presets
                .iter()
                .enumerate()
                .map(|(i, &val)| {
                    let lbl = if do_core::i18n::is_en() {
                        if val == 5_000_000 {
                            "5,000,000 items (Default)".to_string()
                        } else {
                            format!("{:.1}M items", (val as f64) / 1_000_000.0)
                        }
                    } else if val == 5_000_000 {
                        "500 万条（默认推荐）".to_string()
                    } else {
                        format!("{} 万条", val / 10_000)
                    };
                    MenuEntry::checked((i + 1) as u32, &lbl, cur == val)
                })
                .collect();
            items.push(MenuEntry::sep());
            items.push(MenuEntry::item(99, tr("自定义上限（万条）…", "Custom limit (x10,000)…")));
            if let Some(c) = show_popup_menu(st.hwnd, pt.x, pt.y, &items) {
                if c == 99 {
                    let def_wan = (st.cfg.search.max_index_items / 10_000).max(20);
                    if let Some(v) = dialogs::prompt_input(
                        tr("自定义索引条数上限", "Custom Max Index Items"),
                        tr(
                            "请输入最大索引条数（单位：万条，范围 20 ~ 1000，例如 500 表示 500 万条）：",
                            "Enter max items in 10,000s (range 20 ~ 1000, e.g. 500 = 5,000,000):",
                        ),
                        &def_wan.to_string(),
                        false,
                    ) {
                        if let Ok(wan) = v.trim().parse::<usize>() {
                            st.cfg.search.max_index_items = (wan.clamp(20, 1000)) * 10_000;
                            st.status_msg = tr(
                                "已修改索引上限，点击「保存」并「立即重建索引」生效",
                                "Index limit updated; click Save & Rebuild Index to apply",
                            )
                            .to_string();
                        }
                    }
                } else if let Some(&val) = presets.get((c - 1) as usize) {
                    st.cfg.search.max_index_items = val;
                    st.status_msg = tr(
                        "已修改索引上限，点击「保存」并「立即重建索引」生效",
                        "Index limit updated; click Save & Rebuild Index to apply",
                    )
                    .to_string();
                }
            }
        }
        "sr_add_excl" => {
            if let Some(d) = dialogs::pick_folder_dialog_owned(st.hwnd, t("添加排除目录")) {
                let s = d.to_string_lossy().into_owned();
                if !st.cfg.search.exclude_dirs.iter().any(|x| x.eq_ignore_ascii_case(&s)) {
                    st.cfg.search.exclude_dirs.push(s.clone());
                    st.status_msg = format!("{}{}", t("已添加排除目录："), s);
                } else {
                    st.status_msg = format!("{}{}", t("排除目录已存在："), s);
                }
            }
        }
        "sr_add_extra" => {
            if let Some(d) = dialogs::pick_folder_dialog_owned(st.hwnd, t("添加额外索引目录")) {
                let s = d.to_string_lossy().into_owned();
                if !st.cfg.search.extra_dirs.iter().any(|x| x.eq_ignore_ascii_case(&s)) {
                    st.cfg.search.extra_dirs.push(s.clone());
                    st.status_msg = format!("{}{}", t("已添加额外目录："), s);
                } else {
                    st.status_msg = format!("{}{}", t("额外目录已存在："), s);
                }
            }
        }
        "sr_add_portable" => {
            if let Some(d) = dialogs::pick_folder_dialog_owned(st.hwnd, t("添加绿色/便携软件目录")) {
                let s = d.to_string_lossy().into_owned();
                if !st.cfg.search.portable_app_dirs.iter().any(|x| x.eq_ignore_ascii_case(&s)) {
                    st.cfg.search.portable_app_dirs.push(s.clone());
                    st.status_msg = format!("{}{}", t("已添加便携软件目录："), s);
                } else {
                    st.status_msg = format!("{}{}", t("便携软件目录已存在："), s);
                }
            }
        }
        "sr_edit_extra" => {
            let cur = st.cfg.search.extra_dirs.join("; ");
            if let Some(raw) = dialogs::prompt_input(t("编辑额外索引目录"), t("多条用分号 ; 分隔（清空可删除全部）："), &cur, false) {
                st.cfg.search.extra_dirs = raw
                    .split(';')
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect();
                st.status_msg = format!("{}: {}", tr("额外目录已更新", "Extra folders updated"), st.cfg.search.extra_dirs.len());
            }
        }
        "sr_edit_portable" => {
            let cur = st.cfg.search.portable_app_dirs.join("; ");
            if let Some(raw) = dialogs::prompt_input(t("编辑绿色/便携软件目录"), t("多条用分号 ; 分隔（清空可删除全部）："), &cur, false) {
                st.cfg.search.portable_app_dirs = raw
                    .split(';')
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect();
                st.status_msg = format!("{}: {}", tr("便携软件目录已更新", "Portable folders updated"), st.cfg.search.portable_app_dirs.len());
            }
        }
        "sr_add_excl_kw" => {
            if let Some(raw) = dialogs::prompt_input(t("添加排除目录名或路径"), t("支持文件夹名（如 node_modules、WPS网盘）或完整路径（多条用分号 ; 分隔）："), "", false) {
                let mut added = 0usize;
                for s in raw.split(';').map(|x| x.trim()).filter(|x| !x.is_empty()) {
                    if !st.cfg.search.exclude_dirs.iter().any(|x| x.eq_ignore_ascii_case(s)) {
                        st.cfg.search.exclude_dirs.push(s.to_string());
                        added += 1;
                    }
                }
                st.status_msg = format!("+{} ({}: {})", added, tr("排除规则", "Excluded"), st.cfg.search.exclude_dirs.len());
            }
        }
        "sr_excl_up" => {
            st.sr_excl_scroll = st.sr_excl_scroll.saturating_sub(1);
        }
        "sr_excl_dn" => {
            let max_off = st.cfg.search.exclude_dirs.len().saturating_sub(5);
            st.sr_excl_scroll = (st.sr_excl_scroll + 1).min(max_off);
        }
        "sr_sub_extra" => {
            st.sr_sub_tab = 0;
            st.sr_sub_scroll = 0;
        }
        "sr_sub_port" => {
            st.sr_sub_tab = 1;
            st.sr_sub_scroll = 0;
        }
        "sr_add_sub" => {
            if st.sr_sub_tab == 0 {
                if let Some(d) = dialogs::pick_folder_dialog_owned(st.hwnd, t("添加额外索引目录")) {
                    let s = d.to_string_lossy().into_owned();
                    if !st.cfg.search.extra_dirs.iter().any(|x| x.eq_ignore_ascii_case(&s)) {
                        st.cfg.search.extra_dirs.push(s.clone());
                        st.status_msg = format!("{}{}", t("已添加额外目录："), s);
                    } else {
                        st.status_msg = format!("{}{}", t("额外目录已存在："), s);
                    }
                }
            } else if let Some(d) = dialogs::pick_folder_dialog_owned(st.hwnd, t("添加绿色/便携软件目录")) {
                let s = d.to_string_lossy().into_owned();
                if !st.cfg.search.portable_app_dirs.iter().any(|x| x.eq_ignore_ascii_case(&s)) {
                    st.cfg.search.portable_app_dirs.push(s.clone());
                    st.status_msg = format!("{}{}", t("已添加便携软件目录："), s);
                } else {
                    st.status_msg = format!("{}{}", t("便携软件目录已存在："), s);
                }
            }
        }
        "sr_sub_up" => {
            st.sr_sub_scroll = st.sr_sub_scroll.saturating_sub(1);
        }
        "sr_sub_dn" => {
            let len = if st.sr_sub_tab == 0 { st.cfg.search.extra_dirs.len() } else { st.cfg.search.portable_app_dirs.len() };
            let max_off = len.saturating_sub(3);
            st.sr_sub_scroll = (st.sr_sub_scroll + 1).min(max_off);
        }
        "sr_add_ext" => {
            if let Some(raw) = dialogs::prompt_input("添加跳过文件后缀", "输入扩展名（自动补全前导点，多条用空格或逗号分隔，如 .tmp, .psd, log）：", "", false) {
                let mut added = 0usize;
                for tok in raw.split([',', ';', ' ']).map(|s| s.trim()).filter(|s| !s.is_empty()) {
                    let norm = if tok.starts_with('.') { tok.to_ascii_lowercase() } else { format!(".{}", tok.to_ascii_lowercase()) };
                    if !st.cfg.search.skip_exts.iter().any(|x| x.eq_ignore_ascii_case(&norm)) {
                        st.cfg.search.skip_exts.push(norm);
                        added += 1;
                    }
                }
                st.status_msg = format!("+{} ({}: {})", added, t("已跳过后缀"), st.cfg.search.skip_exts.len());
            }
        }
        "sr_ext_up" => {
            st.sr_ext_scroll = st.sr_ext_scroll.saturating_sub(1);
        }
        "sr_ext_dn" => {
            st.sr_ext_scroll = st.sr_ext_scroll.saturating_add(1);
        }
        other if other.starts_with("sr_del_excl_") => {
            if let Ok(idx) = other[12..].parse::<usize>() {
                if idx < st.cfg.search.exclude_dirs.len() {
                    let rem = st.cfg.search.exclude_dirs.remove(idx);
                    let max_off = st.cfg.search.exclude_dirs.len().saturating_sub(5);
                    st.sr_excl_scroll = st.sr_excl_scroll.min(max_off);
                    st.status_msg = format!("{}: {}", tr("已移除排除目录", "Removed excluded dir"), rem);
                }
            }
        }
        other if other.starts_with("sr_del_extra_") => {
            if let Ok(idx) = other[13..].parse::<usize>() {
                if idx < st.cfg.search.extra_dirs.len() {
                    let rem = st.cfg.search.extra_dirs.remove(idx);
                    let max_off = st.cfg.search.extra_dirs.len().saturating_sub(3);
                    st.sr_sub_scroll = st.sr_sub_scroll.min(max_off);
                    st.status_msg = format!("{}: {}", tr("已移除额外目录", "Removed extra dir"), rem);
                }
            }
        }
        other if other.starts_with("sr_del_port_") => {
            if let Ok(idx) = other[12..].parse::<usize>() {
                if idx < st.cfg.search.portable_app_dirs.len() {
                    let rem = st.cfg.search.portable_app_dirs.remove(idx);
                    let max_off = st.cfg.search.portable_app_dirs.len().saturating_sub(3);
                    st.sr_sub_scroll = st.sr_sub_scroll.min(max_off);
                    st.status_msg = format!("{}: {}", tr("已移除便携软件目录", "Removed portable dir"), rem);
                }
            }
        }
        other if other.starts_with("sr_del_ext_") => {
            if let Ok(idx) = other[11..].parse::<usize>() {
                if idx < st.cfg.search.skip_exts.len() {
                    let rem = st.cfg.search.skip_exts.remove(idx);
                    st.status_msg = format!("{}{}", t("已移除跳过后缀："), rem);
                }
            }
        }
        "sr_edit_skip_exts" => {
            let cur = st.cfg.search.skip_exts.join(", ");
            if let Some(raw) = dialogs::prompt_input(t("编辑跳过的文件后缀"), t("用逗号或空格分隔（如 .tmp, .bak, .dll）："), &cur, false) {
                st.cfg.search.skip_exts = raw
                    .split([',', ';', ' '])
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect();
            }
        }
        "sr_edit_excl" => {
            let cur = st.cfg.search.exclude_dirs.join("; ");
            if let Some(raw) = dialogs::prompt_input(t("编辑排除目录（支持路径或网盘文件夹名）"), t("多条用分号 ; 分隔："), &cur, false) {
                st.cfg.search.exclude_dirs = raw
                    .split(';')
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect();
            }
        }
        "sr_edit_aliases" => {
            let cur = st.cfg.search.app_aliases.join("; ");
            if let Some(raw) = dialogs::prompt_input(t("应用自定义别名"), t("格式：应用名=别名1 别名2（多条用分号分隔）："), &cur, false) {
                st.cfg.search.app_aliases = raw
                    .split(';')
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect();
            }
        }
        other if other.starts_with("sr_drv_") => {
            let letter = &other[7..];
            st.cfg.search.custom_drives = true;
            if let Some(pos) = st.cfg.search.selected_drives.iter().position(|d| d.eq_ignore_ascii_case(letter)) {
                st.cfg.search.selected_drives.remove(pos);
            } else {
                st.cfg.search.selected_drives.push(letter.to_string());
            }
        }
        other if other.starts_with("sr_extp_") => {
            if let Ok(idx) = other[8..].parse::<usize>() {
                if let Some(&(_, exts)) = SKIP_EXT_PRESETS.get(idx) {
                    let all_present = exts.iter().all(|e| st.cfg.search.skip_exts.iter().any(|x| x.eq_ignore_ascii_case(e)));
                    if all_present {
                        st.cfg.search.skip_exts.retain(|x| !exts.iter().any(|e| x.eq_ignore_ascii_case(e)));
                    } else {
                        for &e in exts {
                            if !st.cfg.search.skip_exts.iter().any(|x| x.eq_ignore_ascii_case(e)) {
                                st.cfg.search.skip_exts.push(e.to_string());
                            }
                        }
                    }
                }
            }
        }
        other if other.starts_with("sr_namep_") => {
            if let Ok(idx) = other[9..].parse::<usize>() {
                if let Some(&pat) = SKIP_NAME_PRESETS.get(idx) {
                    if let Some(pos) = st.cfg.search.skip_names.iter().position(|x| x.eq_ignore_ascii_case(pat)) {
                        st.cfg.search.skip_names.remove(pos);
                    } else {
                        st.cfg.search.skip_names.push(pat.to_string());
                    }
                }
            }
        }
        // Tab 12: NTP
        "ntp_enabled" => st.cfg.ntp.enabled = !st.cfg.ntp.enabled,
        "ntp_auto" => st.cfg.ntp.auto_sync = !st.cfg.ntp.auto_sync,
        "ntp_lan_det" => st.cfg.ntp.lan_detect = !st.cfg.ntp.lan_detect,
        "ntp_interval" => {
            let opts = [1, 3, 6, 12, 24];
            let p = opts.iter().position(|&v| v == st.cfg.ntp.interval_hours).unwrap_or(2);
            st.cfg.ntp.interval_hours = opts[(p + 1) % opts.len()];
        }
        "ntp_speed" => {
            if st.async_busy {
                st.status_msg = t("已有后台任务正在进行，请稍候…").to_string();
                return;
            }
            st.async_busy = true;
            st.status_msg = t("正在后台测速与侦测内网 NTP 服务器，请稍候…").to_string();
            let custom_srvs = st.cfg.ntp.servers.clone();
            let lan_detect = st.cfg.ntp.lan_detect;
            let q = st.async_results.clone();
            let hwnd_raw = st.hwnd.0 as isize;
            let done_msg = t("NTP 服务器测速与层级检测完成").to_string();
            std::thread::spawn(move || {
                let mut srvs: Vec<String> = ntp::BUILTIN_SERVERS.iter().map(|s| s.to_string()).collect();
                for custom in &custom_srvs {
                    if !srvs.iter().any(|s| s.eq_ignore_ascii_case(custom)) {
                        srvs.push(custom.clone());
                    }
                }
                let res = ntp::probe_many(&srvs, ntp::DEFAULT_TIMEOUT_MS);
                let mut results: Vec<(String, String)> = res
                    .into_iter()
                    .map(|r| (r.server.clone(), format_ntp_probe(&r)))
                    .collect();
                let mut lan_servers = Vec::new();
                if lan_detect {
                    let lan = ntp::discover_lan_servers();
                    lan_servers = lan.iter().map(|r| r.server.clone()).collect();
                    for r in lan {
                        let formatted = format_ntp_probe(&r);
                        if let Some(existing) = results.iter_mut().find(|(s, _)| s == &r.server) {
                            existing.1 = formatted;
                        } else {
                            results.push((r.server, formatted));
                        }
                    }
                }
                q.lock().push(SettingsAsyncResult::NtpSpeed {
                    results,
                    lan_servers,
                    status: done_msg,
                });
                unsafe {
                    let _ = PostMessageW(HWND(hwnd_raw as *mut _), WM_SETTINGS_ASYNC_DONE, WPARAM(0), LPARAM(0));
                }
            });
        }
        "ntp_sync_now" => {
            if st.async_busy {
                st.status_msg = t("已有后台任务正在进行，请稍候…").to_string();
                return;
            }
            st.async_busy = true;
            st.status_msg = t("正在后台执行 NTP 对时，请稍候…").to_string();
            let mut ntp_cfg = st.cfg.ntp.clone();
            let q = st.async_results.clone();
            let hwnd_raw = st.hwnd.0 as isize;
            let ok_lbl = t("已完成独立提权系统校时").to_string();
            let ok_task_lbl = t("已通过已注册提权任务静默校时（无黑屏弹窗）").to_string();
            std::thread::spawn(move || {
                let status = if do_core::diagnostics::is_elevated() {
                    let r = ntp::sync_now(&mut ntp_cfg, true);
                    i18n::translate_runtime_msg(&r.detail)
                } else {
                    // Prefer already-registered elevated scheduled task to avoid UAC black-screen flash
                    let task_status = ntp::query_ntp_task(ntp_cfg.auto_sync, ntp_cfg.interval_hours, "");
                    let ran_task = if task_status.exists {
                        use std::os::windows::process::CommandExt;
                        let out = std::process::Command::new("schtasks")
                            .args(["/Run", "/TN", ntp::NTP_TASK_NAME])
                            .creation_flags(0x08000000)
                            .output();
                        matches!(out, Ok(o) if o.status.success())
                    } else {
                        false
                    };
                    if ran_task {
                        std::thread::sleep(std::time::Duration::from_millis(1600));
                        let latest = AppConfig::load();
                        ntp_cfg.records = latest.ntp.records;
                        ntp_cfg
                            .records
                            .last()
                            .map(|r| format!("{}: {} ({})", ok_task_lbl, r.detail, r.server))
                            .unwrap_or(ok_task_lbl)
                    } else {
                        let args = format!("--ntp-sync --data \"{}\"", app_info::data_dir().display());
                        match do_core::diagnostics::run_elevated_and_wait(&args, 15_000) {
                            Ok(_) => {
                                let latest = AppConfig::load();
                                ntp_cfg.records = latest.ntp.records;
                                ntp_cfg
                                    .records
                                    .last()
                                    .map(|r| format!("{}: {} ({})", ok_lbl, r.detail, r.server))
                                    .unwrap_or(ok_lbl)
                            }
                            Err(e) => {
                                let r = ntp::sync_now(&mut ntp_cfg, false);
                                format!("({}) {}", e, r.detail)
                            }
                        }
                    }
                };
                q.lock().push(SettingsAsyncResult::NtpSync { ntp: ntp_cfg, status });
                unsafe {
                    let _ = PostMessageW(HWND(hwnd_raw as *mut _), WM_SETTINGS_ASYNC_DONE, WPARAM(0), LPARAM(0));
                }
            });
        }
        "ntp_reg_task" => {
            let res: Result<(), String> = if do_core::diagnostics::is_elevated() {
                ntp::register_ntp_task_core(st.cfg.ntp.interval_hours, &app_info::data_dir())
                    .map_err(|e| e.to_string())
            } else {
                let rf = std::env::temp_dir().join(format!("da_ntask_{}.json", std::process::id()));
                let args = format!(
                    "--ntp-task register --hours {} --result \"{}\"",
                    st.cfg.ntp.interval_hours,
                    rf.display()
                );
                let out = match do_core::diagnostics::run_elevated_and_wait(&args, 15_000) {
                    Ok(code) => {
                        let parsed = std::fs::read_to_string(&rf)
                            .ok()
                            .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok());
                        if code == 0 || parsed.as_ref().and_then(|v| v.get("ok").and_then(|b| b.as_bool())).unwrap_or(false) {
                            Ok(())
                        } else {
                            Err(parsed
                                .and_then(|v| v.get("error").and_then(|e| e.as_str()).map(|s| s.to_string()))
                                .unwrap_or_else(|| format!("exit {}", code)))
                        }
                    }
                    Err(e) => Err(e),
                };
                let _ = std::fs::remove_file(&rf);
                out
            };
            match res {
                Ok(()) => {
                    st.cfg.ntp.task_registered = true;
                    st.cfg.ntp.task_hours = st.cfg.ntp.interval_hours;
                    st.status_msg = t("已注册后台自动对时任务（开机静默生效）").to_string();
                }
                Err(e) => st.status_msg = format!("{}{}", t("注册失败："), e),
            }
        }
        "ntp_del_task" => {
            let res: Result<(), String> = if do_core::diagnostics::is_elevated() {
                ntp::delete_ntp_task_core().map_err(|e| e.to_string())
            } else {
                let rf = std::env::temp_dir().join(format!("da_ntask_del_{}.json", std::process::id()));
                let args = format!("--ntp-task delete --result \"{}\"", rf.display());
                let out = match do_core::diagnostics::run_elevated_and_wait(&args, 15_000) {
                    Ok(code) if code == 0 => Ok(()),
                    Ok(code) => Err(format!("exit {}", code)),
                    Err(e) => Err(e),
                };
                let _ = std::fs::remove_file(&rf);
                out
            };
            match res {
                Ok(()) => {
                    st.cfg.ntp.task_registered = false;
                    st.status_msg = t("已停止并删除后台对时计划任务").to_string();
                }
                Err(e) => st.status_msg = format!("{}{}", t("删除失败："), e),
            }
        }
        "ntp_add_custom" => {
            if let Some(s) = dialogs::prompt_input(t("添加自定义 NTP 服务器"), t("输入域名或 IP："), "", false) {
                let t = s.trim().to_string();
                if !t.is_empty() && st.cfg.ntp.servers.len() < 8 {
                    st.cfg.ntp.servers.push(t);
                }
            }
        }
        other if other.starts_with("ntp_pin_lan_") => {
            if let Ok(i) = other[12..].parse::<usize>() {
                if let Some(srv) = st.ntp_lan_results.get(i).cloned() {
                    if st.cfg.ntp.lan_pinned == srv {
                        st.cfg.ntp.lan_pinned.clear();
                    } else {
                        st.cfg.ntp.lan_pinned = srv;
                    }
                }
            }
        }
        "ac_enabled" => st.cfg.auto_clicker.enabled = !st.cfg.auto_clicker.enabled,
        "ac_mode_window" => st.cfg.auto_clicker.mode = "window".to_string(),
        "ac_mode_cursor" => st.cfg.auto_clicker.mode = "cursor".to_string(),
        "ac_btn_left" => st.cfg.auto_clicker.button = "left".to_string(),
        "ac_btn_middle" => st.cfg.auto_clicker.button = "middle".to_string(),
        "ac_btn_right" => st.cfg.auto_clicker.button = "right".to_string(),
        "ac_btn_key" => st.cfg.auto_clicker.button = "key".to_string(),
        "ac_key_rec" => {
            st.recording_hk = Some("ac_target_key".to_string());
            st.win_recorder = None;
            st.status_msg = tr("请按下要连点的键盘按键（Esc 取消）…", "Press the target key to auto-press (Esc to cancel)…").to_string();
        }
        "ac_int_dec" => {
            let next = ((st.cfg.auto_clicker.interval_sec - 0.1) * 10.0).round() / 10.0;
            st.cfg.auto_clicker.interval_sec = next.clamp(0.05, 60.0);
        }
        "ac_int_inc" => {
            let next = ((st.cfg.auto_clicker.interval_sec + 0.1) * 10.0).round() / 10.0;
            st.cfg.auto_clicker.interval_sec = next.clamp(0.05, 60.0);
        }
        "ac_int_edit" => {
            if let Some(raw) = dialogs::prompt_input(
                tr("设置点击间隔（秒）", "Click Interval (Seconds)"),
                tr("输入每次点击间隔秒数（0.01 - 60.0）：", "Enter interval in seconds (0.01 - 60.0):"),
                &format!("{:.2}", st.cfg.auto_clicker.interval_sec),
                false,
            ) {
                if let Ok(v) = raw.trim().parse::<f64>() {
                    st.cfg.auto_clicker.interval_sec = v.clamp(0.01, 60.0);
                }
            }
        }
        "ac_jit_dec" => {
            st.cfg.auto_clicker.jitter_px = (st.cfg.auto_clicker.jitter_px - 10).clamp(0, 500);
        }
        "ac_jit_inc" => {
            st.cfg.auto_clicker.jitter_px = (st.cfg.auto_clicker.jitter_px + 10).clamp(0, 500);
        }
        "ac_jit_edit" => {
            if let Some(raw) = dialogs::prompt_input(
                tr("设置随机偏移像素", "Random Offset (Pixels)"),
                tr("输入随机偏移半径像素（0 表示不偏移，最大 500）：", "Enter random offset radius in px (0 = exact, max 500):"),
                &st.cfg.auto_clicker.jitter_px.to_string(),
                false,
            ) {
                if let Ok(v) = raw.trim().parse::<i32>() {
                    st.cfg.auto_clicker.jitter_px = v.clamp(0, 500);
                }
            }
        }
        "ac_toggle_now" => {
            match autoclicker::toggle(&st.cfg.auto_clicker) {
                Ok(_) => st.status_msg = autoclicker::status().last_message,
                Err(e) => st.status_msg = e,
            }
        }
        "ac_clear_lock" => {
            autoclicker::clear_locked_window();
            st.status_msg = autoclicker::status().last_message;
        }
        // Tab 13: Data & About
        "d_open_dir" => {
            let _ = shell_open("explorer.exe", "open", &app_info::data_dir().to_string_lossy());
        }
        "d_undo" => {
            match st.cfg.undo() {
                Ok(true) => st.status_msg = t("已恢复到上一个配置历史版本").to_string(),
                Ok(false) => st.status_msg = t("暂无可恢复的历史版本").to_string(),
                Err(e) => st.status_msg = format!("{}{}", t("恢复失败："), e),
            }
        }
        "d_reset" => {
            if dialogs::ask_yes_no(t("重置布局"), t("确定要将所有格子、页签和分类规则恢复为默认布局吗？（保留历史备份）")) {
                let _ = st.cfg.reset_layout();
                st.status_msg = t("已重置为默认布局").to_string();
            }
        }
        "d_bk_dir" => {
            if let Some(d) = dialogs::pick_folder_dialog_owned(st.hwnd, t("选择备份存放目录")) {
                let s = d.to_string_lossy().into_owned();
                st.cfg.general.backup_dir = s.clone();
                st.status_msg = format!("{}{}", t("已指定备份目录："), s);
            }
        }
        "d_bk_dir_reset" => {
            st.cfg.general.backup_dir.clear();
            st.status_msg = t("已恢复默认备份目录（数据目录\\backups）").to_string();
        }
        "d_bk_keep" => {
            if let Some(v) = dialogs::prompt_input(
                t("备份保留数量"),
                t("输入最多保留多少个备份记录（范围 1-100，超出将自动清理最早的备份）："),
                &st.cfg.general.backup_keep_count.to_string(),
                false,
            ) {
                if let Ok(n) = v.trim().parse::<i32>() {
                    st.cfg.general.backup_keep_count = n.clamp(1, 100);
                    st.status_msg = format!("{} {}", t("备份保留数量"), st.cfg.general.backup_keep_count);
                }
            }
        }
        "d_bk_now" => {
            match st.cfg.backup_config_and_notes() {
                Ok((dest, copied, kept)) => {
                    st.status_msg = format!(
                        "{}: {} -> {} ({})",
                        tr("备份成功", "Backup complete"),
                        copied,
                        dest.display(),
                        kept
                    );
                }
                Err(e) => {
                    st.status_msg = format!("{}{}", t("备份失败："), e);
                }
            }
        }
        "d_bk_open" => {
            let dir = st.cfg.effective_backup_dir();
            let _ = std::fs::create_dir_all(&dir);
            let _ = shell_open("explorer.exe", "open", &dir.to_string_lossy());
        }
        "d_bk_restore" => {
            let def_dir = st.cfg.effective_backup_dir();
            let picked = dialogs::pick_folder_dialog_owned(st.hwnd, t("选择要还原的备份目录（如 backup-...）"));
            if let Some(folder) = picked {
                match st.cfg.restore_from_backup_dir(&folder) {
                    Ok(n) => {
                        let _ = note_store::reload();
                        st.status_msg = format!(
                            "{}: {}",
                            tr("已还原设置/数据", "Restored items"),
                            n
                        );
                    }
                    Err(e) => {
                        st.status_msg = format!("{}{}", t("还原失败："), e);
                    }
                }
            } else {
                let _ = def_dir;
            }
        }
        // Tab 17: Wake-on-LAN
        "wol_enabled" => st.cfg.wol.enabled = !st.cfg.wol.enabled,
        "wol_tray" => st.cfg.wol.show_in_tray = !st.cfg.wol.show_in_tray,
        "wol_pkt_cycle" => {
            let cur = st.cfg.wol.packet_count.clamp(1, 5);
            st.cfg.wol.packet_count = if cur >= 5 { 1 } else { cur + 1 };
        }
        "wol_add" => {
            let def_bc = wol::list_local_ipv4_adapters()
                .into_iter()
                .find(|a| !a.is_virtual)
                .map(|a| a.subnet_broadcast.to_string())
                .unwrap_or_else(|| "255.255.255.255".to_string());
            if let Some(dev) = dialogs::edit_wol_device(None, &def_bc) {
                st.cfg.wol.devices.push(dev);
                st.sel_wol_idx = st.cfg.wol.devices.len() - 1;
                st.status_msg = tr("已新增唤醒设备（点击右下角「保存」持久化）", "Added WoL device (click Save to persist)").to_string();
            }
        }
        "wol_edit" => {
            if let Some(cur) = st.cfg.wol.devices.get(st.sel_wol_idx).cloned() {
                if let Some(updated) = dialogs::edit_wol_device(Some(&cur), &cur.broadcast) {
                    st.cfg.wol.devices[st.sel_wol_idx] = updated;
                    st.status_msg = tr("已更新唤醒设备（点击右下角「保存」生效）", "Updated WoL device (click Save to apply)").to_string();
                }
            }
        }
        "wol_del" => {
            if !st.cfg.wol.devices.is_empty() && st.sel_wol_idx < st.cfg.wol.devices.len() {
                let removed = st.cfg.wol.devices.remove(st.sel_wol_idx);
                if st.sel_wol_idx >= st.cfg.wol.devices.len() {
                    st.sel_wol_idx = st.cfg.wol.devices.len().saturating_sub(1);
                }
                st.wol_probes.remove(&removed.id);
                st.status_msg = format!("{}{}", tr("已删除设备：", "Removed device: "), removed.name);
            }
        }
        "wol_wake_one" => {
            if let Some(dev) = st.cfg.wol.devices.get(st.sel_wol_idx).cloned() {
                let wcfg = st.cfg.wol.clone();
                st.status_msg = format!("{}{}…", tr("正在发送唤醒并等待上线：", "Waking "), dev.name);
                let q = st.async_results.clone();
                let hwnd_raw = st.hwnd.0 as isize;
                std::thread::spawn(move || {
                    let (res, probe) = wol::wake_and_wait_online(&dev, &wcfg, 18);
                    let status = match (&res, &probe) {
                        (Ok(_), Some(wol::ProbeStatus::Online(ms))) => {
                            format!("✓ {} {} ({ms}ms)", dev.name, tr("已开机上线！", "is now online!"))
                        }
                        (Ok(msg), _) => format!("✓ {msg}"),
                        (Err(err), _) => format!("✗ {err}"),
                    };
                    q.lock().push(SettingsAsyncResult::WolWake {
                        status,
                        logs: wol::recent_logs(),
                        probe_update: probe.map(|ps| (dev.id, ps)),
                    });
                    unsafe {
                        let _ = PostMessageW(HWND(hwnd_raw as *mut _), WM_SETTINGS_ASYNC_DONE, WPARAM(0), LPARAM(0));
                    }
                });
            }
        }
        "wol_wake_all" => {
            let devs = st.cfg.wol.devices.clone();
            if devs.is_empty() {
                st.status_msg = tr("请先添加或扫描局域网设备", "No devices configured yet").to_string();
            } else {
                let wcfg = st.cfg.wol.clone();
                st.status_msg = format!("{} {} {}…", tr("正在唤醒全部", "Waking all"), devs.len(), tr("台设备", "device(s)"));
                let q = st.async_results.clone();
                let hwnd_raw = st.hwnd.0 as isize;
                std::thread::spawn(move || {
                    let mut ok = 0usize;
                    let mut fail = 0usize;
                    for d in &devs {
                        if wol::wake_device(d, &wcfg).is_ok() {
                            ok += 1;
                        } else {
                            fail += 1;
                        }
                    }
                    q.lock().push(SettingsAsyncResult::WolWake {
                        status: format!("{} {ok} · {} {fail}", tr("全部唤醒完成：成功", "Wake all done — OK:"), tr("失败", "Failed:")),
                        logs: wol::recent_logs(),
                        probe_update: None,
                    });
                    unsafe {
                        let _ = PostMessageW(HWND(hwnd_raw as *mut _), WM_SETTINGS_ASYNC_DONE, WPARAM(0), LPARAM(0));
                    }
                });
            }
        }
        "wol_probe_all" => {
            let devs = st.cfg.wol.devices.clone();
            if !devs.is_empty() {
                st.status_msg = tr("正在检测设备在线状态…", "Probing device online status…").to_string();
                let q = st.async_results.clone();
                let hwnd_raw = st.hwnd.0 as isize;
                std::thread::spawn(move || {
                    let mut results = Vec::new();
                    let mut online = 0usize;
                    for d in &devs {
                        let ps = wol::probe_device_online(d);
                        if matches!(ps, wol::ProbeStatus::Online(_)) {
                            online += 1;
                        }
                        results.push((d.id.clone(), ps));
                    }
                    q.lock().push(SettingsAsyncResult::WolProbe {
                        status: format!(
                            "{} {online}/{}",
                            tr("在线检测完成：在线", "Probe complete — Online:"),
                            devs.len()
                        ),
                        results,
                    });
                    unsafe {
                        let _ = PostMessageW(HWND(hwnd_raw as *mut _), WM_SETTINGS_ASYNC_DONE, WPARAM(0), LPARAM(0));
                    }
                });
            }
        }
        "wol_scan_lan" => {
            st.status_msg = tr("正在扫描局域网活跃设备…", "Scanning LAN for active devices…").to_string();
            let q = st.async_results.clone();
            let hwnd_raw = st.hwnd.0 as isize;
            std::thread::spawn(move || {
                let devices = wol::scan_lan_devices();
                let status = format!("{} {} {}", tr("扫描完成，发现", "Scan complete — found"), devices.len(), tr("台局域网设备", "device(s)"));
                q.lock().push(SettingsAsyncResult::WolScan { devices, status });
                unsafe {
                    let _ = PostMessageW(HWND(hwnd_raw as *mut _), WM_SETTINGS_ASYNC_DONE, WPARAM(0), LPARAM(0));
                }
            });
        }
        "wol_srv_toggle" => {
            st.cfg.wol.relay_server.enabled = !st.cfg.wol.relay_server.enabled;
            if st.cfg.wol.relay_server.enabled && st.cfg.wol.relay_server.token.trim().is_empty() {
                st.cfg.wol.relay_server.token = wol::generate_relay_token();
            }
            wol::sync_relay_server(&st.cfg.wol.relay_server);
            st.wol_logs = wol::recent_logs();
            st.status_msg = if st.cfg.wol.relay_server.enabled {
                tr("已启动本机唤醒中继服务（点击「保存」可开机自动启用）", "Local WoL relay server started (Save to persist)").to_string()
            } else {
                tr("已停止本机唤醒中继服务", "Local WoL relay server stopped").to_string()
            };
        }
        "wol_srv_cfg" => {
            if dialogs::edit_wol_relay_config("server", &mut st.cfg.wol) {
                if st.cfg.wol.relay_server.enabled {
                    wol::sync_relay_server(&st.cfg.wol.relay_server);
                    st.wol_logs = wol::recent_logs();
                }
                st.status_msg = tr("已更新本机中继服务配置（点击「保存」持久化）", "Updated local relay config (Save to persist)").to_string();
            }
        }
        "wol_srv_copy" => {
            let adapters = wol::list_local_ipv4_adapters();
            let ip = adapters
                .iter()
                .find(|a| a.is_tailscale)
                .or_else(|| adapters.iter().find(|a| !a.is_virtual))
                .map(|a| a.ip.to_string())
                .unwrap_or_else(|| "127.0.0.1".to_string());
            let url = format!("http://{}:{}", ip, st.cfg.wol.relay_server.port);
            let _ = do_core::screenshot::copy_text_to_clipboard(&url);
            st.status_msg = format!("{}{}", tr("已复制中继地址：", "Copied relay URL: "), url);
        }
        "wol_relay_cfg" => {
            if dialogs::edit_wol_relay_config("da_relay", &mut st.cfg.wol) {
                st.status_msg = tr("已更新远程桌面助手中继配置", "Updated remote relay settings").to_string();
            }
        }
        "wol_relay_test" => {
            let url = st.cfg.wol.da_relay_url.clone();
            let tok = st.cfg.wol.da_relay_token.clone();
            st.status_msg = tr("正在测试远程中继连通性…", "Testing remote relay…").to_string();
            let q = st.async_results.clone();
            let hwnd_raw = st.hwnd.0 as isize;
            std::thread::spawn(move || {
                let status = match wol::test_da_relay(&url, &tok) {
                    Ok(m) => m,
                    Err(e) => format!("✗ {e}"),
                };
                q.lock().push(SettingsAsyncResult::WolRelayTest { status });
                unsafe {
                    let _ = PostMessageW(HWND(hwnd_raw as *mut _), WM_SETTINGS_ASYNC_DONE, WPARAM(0), LPARAM(0));
                }
            });
        }
        "wol_ssh_cfg" => {
            if dialogs::edit_wol_relay_config("ssh", &mut st.cfg.wol) {
                st.status_msg = tr("已更新 SSH 中继配置", "Updated SSH relay settings").to_string();
            }
        }
        "wol_wh_cfg" => {
            if dialogs::edit_wol_relay_config("webhook", &mut st.cfg.wol) {
                st.status_msg = tr("已更新 Webhook 中继配置", "Updated Webhook relay settings").to_string();
            }
        }
        "wol_diag" => {
            dialogs::msg_info(
                tr("本机网卡 WoL 体检与配置指引", "Local NIC WoL Diagnostics"),
                &wol::local_wol_diagnostics_text(),
            );
        }
        other if other.starts_with("wol_pick_") => {
            if let Ok(i) = other[9..].parse::<usize>() {
                if i < st.cfg.wol.devices.len() {
                    st.sel_wol_idx = i;
                }
            }
        }
        _ => {}
    }
}

fn check_all_hotkey_conflicts(st: &mut SettingsState, clipboard_only: bool) {
    let mut specs: Vec<(String, String)> = Vec::new();
    if !clipboard_only {
        specs.push((t("显示/隐藏格子").to_string(), st.cfg.hotkeys.toggle.clone()));
        specs.push((t("立即整理").to_string(), st.cfg.hotkeys.organize.clone()));
        specs.push((t("新建便条").to_string(), st.cfg.hotkeys.new_note.clone()));
        specs.push((t("新建格子").to_string(), st.cfg.hotkeys.new_box.clone()));
        specs.push((t("快速搜索").to_string(), st.cfg.hotkeys.search.clone()));
        specs.push((t("区域截图（长截屏）").to_string(), st.cfg.screenshot.hotkey.clone()));
        specs.push((t("全屏截图").to_string(), st.cfg.screenshot.fullscreen_hotkey.clone()));
        specs.push((t("窗口截图").to_string(), st.cfg.screenshot.window_hotkey.clone()));
        specs.push((tr("区域录屏", "Screen Recording").to_string(), st.cfg.screenshot.rec_hotkey.clone()));
        specs.push((tr("显隐全部贴图", "Toggle All Pins").to_string(), st.cfg.screenshot.pin_toggle_all_hotkey.clone()));
        specs.push((tr("切换贴图穿透", "Toggle Pin Click-Through").to_string(), st.cfg.screenshot.pin_passthrough_hotkey.clone()));
    } else {
        for (i, s) in st.cfg.clipboard.slot_hotkeys.iter().enumerate() {
            specs.push((format!("{} {}", t("倒数第"), i + 1), s.clone()));
        }
    }
    let mut bad = 0usize;
    let mut out = Vec::new();
    for (label, s) in specs {
        let p = hotkeys::parse(&s);
        let msg = match p.result {
            ParseResult::Empty => t("未设置").to_string(),
            ParseResult::Ok => {
                if hotkeys::try_claim(p.mods, p.vk) {
                    t("可用").to_string()
                } else if st.own_hotkeys.iter().any(|own| hotkeys::same(own, &s)) {
                    t("可用（当前已生效）").to_string()
                } else {
                    bad += 1;
                    let rep = hotkeys::find_owner(p.mods, p.vk);
                    format!("{} → {}", t("已被占用"), rep.detail)
                }
            }
            _ => {
                bad += 1;
                p.error
            }
        };
        out.push((label, msg));
    }
    st.hotkey_conflicts = out;
    st.status_msg = if bad == 0 {
        t("检测通过：未发现快捷键冲突").to_string()
    } else {
        format!(
            "{} {} {}",
            tr("发现", "Found"),
            bad,
            tr("项快捷键异常或被占用，可点对应「找出占用者」定位", "hotkey conflict(s); click Find Owner to locate")
        )
    };
}

// =========================================================================
// Direct2D Rendering for All 13 Tabs
// =========================================================================

fn paint_settings(st: &mut SettingsState) {
    let mut crc = windows::Win32::Foundation::RECT::default();
    unsafe { let _ = GetClientRect(st.hwnd, &mut crc); }
    let sc = crate::d2d::effective_scale(st.hwnd);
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

    p.stroke_rounded_rect(0.5, 0.5, w - 1.0, h - 1.0, 8.0, pal.panel_border, 1.5, false);

    // Title bar (40px)
    p.draw_text(
        &format!(
            "{} · {}（v{} · {}）",
            app_info::display_name(),
            tr("设置", "Settings"),
            app_info::VERSION,
            app_info::EDITION
        ),
        18.0,
        0.0,
        w - 80.0,
        40.0,
        14.0,
        FontWeight::Bold,
        pal.text,
        TextAlign::Left,
        true,
        false,
    );
    let close_rc = RectF::new(w - 42.0, 6.0, 30.0, 28.0);
    p.draw_text("×", close_rc.x, close_rc.y, close_rc.w, close_rc.h, 16.0, FontWeight::Bold, pal.text_sub, TextAlign::Center, true, false);
    st.hits.push((HitControl::Click("close".to_string()), close_rc));

    // Left grouped sidebar navigation (Win11 Settings style) + right two-column content area
    let footer_h = 52.0;
    let fy = h - footer_h;
    let content_top = 46.0;
    let content_h = (fy - content_top).max(120.0);
    p.draw_line(16.0, 40.0, w - 16.0, 40.0, pal.divider.with_alpha(90), 1.0);

    let sb_x = 10.0;
    let sb_y = content_top;
    let sb_w = SIDEBAR_W;
    let sb_h = content_h - 6.0;
    p.fill_rounded_rect(sb_x, sb_y, sb_w, sb_h, 8.0, pal.panel_sub.with_alpha(150));
    p.draw_line(sb_x + sb_w + 8.0, content_top, sb_x + sb_w + 8.0, fy - 4.0, pal.divider.with_alpha(120), 1.0);

    let mut sb_total_h = 8.0f32;
    for (_, _, idxs) in NAV_GROUPS {
        sb_total_h += 18.0 + (idxs.len() as f32) * 23.0 + 4.0;
    }
    st.sidebar_max_scroll = (sb_total_h - sb_h).max(0.0);
    st.sidebar_scroll_y = st.sidebar_scroll_y.clamp(0.0, st.sidebar_max_scroll);

    p.push_clip(sb_x, sb_y, sb_w, sb_h);
    let mut ny = sb_y + 4.0 - st.sidebar_scroll_y;
    for (g_zh, g_en, idxs) in NAV_GROUPS {
        let g_lbl = tr(g_zh, g_en);
        p.draw_text(
            g_lbl,
            sb_x + 12.0,
            ny,
            sb_w - 20.0,
            17.0,
            9.5,
            FontWeight::SemiBold,
            pal.text_sub.with_alpha(190),
            TextAlign::Left,
            true,
            false,
        );
        ny += 18.0;
        for &tab_idx in *idxs {
            let label = tab_label(tab_idx);
            let cmd = format!("tab_{tab_idx}");
            let rrc = RectF::new(sb_x + 6.0, ny, sb_w - 12.0, 22.0);
            let active = tab_idx == st.active_tab;
            let hov = st.hover_cmd == cmd;
            if active {
                p.fill_rounded_rect(rrc.x, rrc.y, rrc.w, rrc.h, 5.0, pal.accent.with_alpha(38));
                p.fill_rounded_rect(rrc.x + 2.0, rrc.y + 4.0, 3.0, rrc.h - 8.0, 1.5, pal.accent);
            } else if hov {
                p.fill_rounded_rect(rrc.x, rrc.y, rrc.w, rrc.h, 5.0, pal.panel_border.with_alpha(80));
            }
            p.draw_text(
                label,
                rrc.x + 12.0,
                rrc.y,
                rrc.w - 18.0,
                rrc.h,
                11.0,
                if active { FontWeight::SemiBold } else { FontWeight::Normal },
                if active { pal.accent_text } else { pal.text_body },
                TextAlign::Left,
                true,
                false,
            );
            let vt = rrc.y.max(sb_y);
            let vb = (rrc.y + rrc.h).min(sb_y + sb_h);
            if vb > vt {
                st.hits.push((HitControl::Click(cmd), RectF::new(rrc.x, vt, rrc.w, vb - vt)));
            }
            ny += 23.0;
        }
        ny += 4.0;
    }
    p.pop_clip();

    if st.sidebar_max_scroll > 1.0 {
        let tx = sb_x + sb_w - 5.0;
        let ty = sb_y + 4.0;
        let th = (sb_h - 8.0).max(20.0);
        p.fill_rounded_rect(tx, ty, 3.0, th, 1.5, pal.panel_border.with_alpha(60));
        let thumb_h = ((sb_h / sb_total_h.max(1.0)) * th).clamp(24.0, th);
        let ratio = (st.sidebar_scroll_y / st.sidebar_max_scroll).clamp(0.0, 1.0);
        let thumb_y = ty + ratio * (th - thumb_h).max(0.0);
        p.fill_rounded_rect(tx, thumb_y, 3.0, thumb_h, 1.5, pal.text_sub.with_alpha(150));
    }

    // Two-column layout geometry inside right content viewport
    let col_gap = 20.0;
    let content_w = (w - CONTENT_X - 16.0).max(400.0);
    let col_w = (content_w - col_gap) * 0.5;
    let lx = CONTENT_X;
    let rx = lx + col_w + col_gap;
    let base_y = content_top + 6.0 - st.scroll_y;
    st.content_bottom_y = content_top + 280.0;

    let content_hits_start = st.hits.len();
    p.push_clip(CONTENT_X - 6.0, content_top, content_w + 12.0, content_h);
    match st.active_tab {
        0 => draw_tab_general(&p, st, lx, rx, base_y, col_w),
        1 => draw_tab_screenshot(&p, st, lx, rx, base_y, col_w),
        2 => draw_tab_clipboard(&p, st, lx, rx, base_y, col_w),
        3 => draw_tab_wallpaper(&p, st, lx, rx, base_y, col_w),
        4 => draw_tab_categories(&p, st, lx, rx, base_y, col_w),
        5 => draw_tab_pinboxes(&p, st, lx, rx, base_y, col_w),
        6 => draw_tab_notes(&p, st, lx, rx, base_y, col_w),
        7 => draw_tab_datetime(&p, st, lx, rx, base_y, col_w),
        8 => draw_tab_monitor(&p, st, lx, rx, base_y, col_w),
        9 => draw_tab_hotkeys(&p, st, lx, rx, base_y, col_w),
        10 => draw_tab_search(&p, st, lx, rx, base_y, col_w),
        11 => draw_tab_ntp(&p, st, lx, rx, base_y, col_w),
        12 => draw_tab_autoclicker(&p, st, lx, rx, base_y, col_w),
        13 => draw_tab_translate(&p, st, lx, rx, base_y, col_w),
        14 => draw_tab_quick_actions(&p, st, lx, rx, base_y, col_w),
        15 => draw_tab_reminders(&p, st, lx, rx, base_y, col_w),
        17 => draw_tab_wol(&p, st, lx, rx, base_y, col_w),
        _ => draw_tab_data_about(&p, st, lx, rx, base_y, col_w),
    }
    p.pop_clip();

    // Measure full unclipped content extent first so auto-fit height stays accurate,
    // then clip newly-added content hits strictly to the visible viewport `content_top..=fy`.
    let max_ctrl_bottom = st.hits[content_hits_start..]
        .iter()
        .map(|(_, rc)| rc.y + rc.h + st.scroll_y)
        .fold(st.content_bottom_y.max(content_top + 280.0), f32::max);
    clip_content_hits(&mut st.hits, content_hits_start, content_top, fy);

    p.draw_line(16.0, fy, w - 16.0, fy, pal.divider, 1.0);
    if !st.status_msg.is_empty() {
        p.draw_text(&st.status_msg, 18.0, fy + 10.0, w - 230.0, 32.0, 11.5, FontWeight::Normal, pal.accent_text, TextAlign::Left, true, false);
    }
    let save_rc = RectF::new(w - 190.0, fy + 10.0, 82.0, 32.0);
    let cancel_rc = RectF::new(w - 98.0, fy + 10.0, 80.0, 32.0);
    p.fill_rounded_rect(save_rc.x, save_rc.y, save_rc.w, save_rc.h, 6.0, pal.accent);
    p.draw_text(tr("保存", "Save"), save_rc.x, save_rc.y, save_rc.w, save_rc.h, 12.5, FontWeight::SemiBold, Rgba::rgb(255, 255, 255), TextAlign::Center, true, false);
    p.fill_rounded_rect(cancel_rc.x, cancel_rc.y, cancel_rc.w, cancel_rc.h, 6.0, pal.panel_sub);
    p.stroke_rounded_rect(cancel_rc.x, cancel_rc.y, cancel_rc.w, cancel_rc.h, 6.0, pal.panel_border, 1.0, false);
    let cancel_label = if st.last_saved_cfg.is_some() {
        tr("关闭", "Close")
    } else {
        tr("取消", "Cancel")
    };
    p.draw_text(cancel_label, cancel_rc.x, cancel_rc.y, cancel_rc.w, cancel_rc.h, 12.5, FontWeight::Normal, pal.text, TextAlign::Center, true, false);
    st.hits.push((HitControl::Click("save".to_string()), save_rc));
    st.hits.push((HitControl::Click("cancel".to_string()), cancel_rc));

    let _ = surf.end_draw();

    // Auto-fit window width (grouped sidebar + roomy 2-col area) & height within work area
    let desired_dip_w = 1140.0f32;
    let desired_dip_h = (max_ctrl_bottom + 24.0 + footer_h).max(640.0);
    let wa = work_area();
    let cur_phys_h = crc.bottom;
    let cur_phys_w = crc.right;
    let mut wrc = windows::Win32::Foundation::RECT::default();
    unsafe {
        let _ = windows::Win32::UI::WindowsAndMessaging::GetWindowRect(st.hwnd, &mut wrc);
    }
    let (new_x, new_y, target_phys_w, target_phys_h) =
        compute_autofit_bounds(wa, desired_dip_w, desired_dip_h, sc, wrc.left, wrc.top);
    let out_of_workarea = wrc.bottom > wa.bottom || wrc.top < wa.top;
    let size_changed = (target_phys_h - cur_phys_h).abs() > 6 || (target_phys_w - cur_phys_w).abs() > 6;
    let mut surf = surf;
    if (size_changed || (out_of_workarea && st.dragging_win.is_none())) && st.active_slider.is_none() {
        unsafe {
            let _ = SetWindowPos(
                st.hwnd,
                HWND::default(),
                new_x,
                new_y,
                target_phys_w,
                target_phys_h,
                SWP_NOACTIVATE | SWP_NOZORDER,
            );
            surf.resize(target_phys_w.max(1) as u32, target_phys_h.max(1) as u32);
            let _ = InvalidateRect(st.hwnd, None, false);
        }
        if size_changed {
            st.scroll_y = 0.0;
        }
    }
    st.surface = Some(surf);
}

fn clip_content_hits(
    hits: &mut Vec<(HitControl, RectF)>,
    start: usize,
    vis_top: f32,
    vis_bottom: f32,
) {
    if start >= hits.len() {
        return;
    }
    let mut write = start;
    for read in start..hits.len() {
        let rc = hits[read].1;
        let top = rc.y.max(vis_top);
        let bot = (rc.y + rc.h).min(vis_bottom);
        if bot > top {
            if write != read {
                hits.swap(write, read);
            }
            hits[write].1.y = top;
            hits[write].1.h = bot - top;
            write += 1;
        }
    }
    hits.truncate(write);
}

fn compute_autofit_bounds(
    wa: windows::Win32::Foundation::RECT,
    desired_dip_w: f32,
    desired_dip_h: f32,
    sc: f32,
    cur_left: i32,
    cur_top: i32,
) -> (i32, i32, i32, i32) {
    let wa_w = (wa.right - wa.left).max(640);
    let wa_h = (wa.bottom - wa.top).max(400);
    let max_phys_w = (wa_w - 16).max(640);
    let max_phys_h = (wa_h - 16).max(400);
    let target_phys_w = ((desired_dip_w * sc).round() as i32).min(max_phys_w);
    let target_phys_h = ((desired_dip_h * sc).round() as i32).min(max_phys_h);
    let min_x = (wa.left + 8).max(8);
    let min_y = (wa.top + 8).max(8);
    let max_x = (wa.right - target_phys_w - 8).max(min_x);
    let max_y = (wa.bottom - target_phys_h - 8).max(min_y);
    let new_x = cur_left.min(max_x).max(min_x);
    let new_y = cur_top.min(max_y).max(min_y);
    (new_x, new_y, target_phys_w, target_phys_h)
}

// --- Reusable widget primitives ---

fn section_title(p: &Painter, pal: &Palette, text: &str, x: f32, y: &mut f32, w: f32) {
    p.draw_text(text, x, *y, w, 22.0, 12.5, FontWeight::Bold, pal.accent_text, TextAlign::Left, true, false);
    *y += 26.0;
}

fn checkbox_row(p: &Painter, st: &mut SettingsState, cmd: &str, label: &str, checked: bool, x: f32, y: &mut f32, w: f32) {
    checkbox_row_warn(p, st, cmd, label, "", checked, x, y, w);
}

fn checkbox_row_warn(
    p: &Painter,
    st: &mut SettingsState,
    cmd: &str,
    label: &str,
    warn_tag: &str,
    checked: bool,
    x: f32,
    y: &mut f32,
    w: f32,
) {
    let pal = st.pal;
    let rc = RectF::new(x, *y, w, 24.0);
    if checked {
        p.fill_rounded_rect(x, *y + 4.0, 16.0, 16.0, 4.0, pal.accent);
        p.draw_text("✓", x, *y + 3.0, 16.0, 16.0, 11.0, FontWeight::Bold, Rgba::rgb(255, 255, 255), TextAlign::Center, true, false);
    } else {
        p.stroke_rounded_rect(x, *y + 4.0, 16.0, 16.0, 4.0, pal.panel_border, 1.3, false);
    }
    if warn_tag.is_empty() {
        p.draw_text(label, x + 24.0, *y, w - 24.0, 24.0, 12.0, FontWeight::Normal, pal.text, TextAlign::Left, true, false);
    } else {
        let (lw, _) = crate::d2d::measure_text(label, 12.0, FontWeight::Normal, w - 24.0);
        let text_w = lw.min((w - 24.0).max(40.0));
        p.draw_text(label, x + 24.0, *y, text_w + 4.0, 24.0, 12.0, FontWeight::Normal, pal.text, TextAlign::Left, true, false);
        let wx = x + 24.0 + text_w + 4.0;
        let rem_w = (x + w - wx).max(0.0);
        if rem_w > 12.0 {
            p.draw_text(warn_tag, wx, *y, rem_w, 24.0, 12.0, FontWeight::SemiBold, Rgba::rgb(0xDC, 0x26, 0x26), TextAlign::Left, true, false);
        }
    }
    st.hits.push((HitControl::Click(cmd.to_string()), rc));
    *y += 28.0;
}

fn button_rect(p: &Painter, st: &mut SettingsState, cmd: &str, label: &str, primary: bool, x: f32, y: f32, w: f32, h: f32) {
    let pal = st.pal;
    let rc = RectF::new(x, y, w, h);
    if primary {
        p.fill_rounded_rect(rc.x, rc.y, rc.w, rc.h, 6.0, pal.accent);
        p.draw_text(label, rc.x, rc.y, rc.w, rc.h, 11.5, FontWeight::SemiBold, Rgba::rgb(255, 255, 255), TextAlign::Center, true, false);
    } else {
        p.fill_rounded_rect(rc.x, rc.y, rc.w, rc.h, 6.0, pal.panel_sub);
        p.stroke_rounded_rect(rc.x, rc.y, rc.w, rc.h, 6.0, pal.panel_border, 1.0, false);
        p.draw_text(label, rc.x, rc.y, rc.w, rc.h, 11.5, FontWeight::Normal, pal.text, TextAlign::Center, true, false);
    }
    st.hits.push((HitControl::Click(cmd.to_string()), rc));
}

#[allow(clippy::too_many_arguments)]
fn slider_row(p: &Painter, st: &mut SettingsState, id: &str, label: &str, val: f64, min: f64, max: f64, val_text: &str, x: f32, y: &mut f32, w: f32) {
    let pal = st.pal;
    p.draw_text(label, x, *y, w - 64.0, 20.0, 11.5, FontWeight::Normal, pal.text_body, TextAlign::Left, true, false);
    p.draw_text(val_text, x + w - 64.0, *y, 64.0, 20.0, 11.5, FontWeight::SemiBold, pal.accent_text, TextAlign::Right, true, false);
    *y += 22.0;
    let track = RectF::new(x, *y + 6.0, w, 6.0);
    p.fill_rounded_rect(track.x, track.y, track.w, track.h, 3.0, pal.panel_sub);
    let frac = ((val - min) / (max - min).max(0.001)).clamp(0.0, 1.0) as f32;
    p.fill_rounded_rect(track.x, track.y, (track.w * frac).max(4.0), track.h, 3.0, pal.accent);
    let kx = track.x + track.w * frac;
    p.fill_ellipse(kx, track.y + 3.0, 7.0, 7.0, pal.accent);
    let hit = RectF::new(x, *y, w, 20.0);
    st.hits.push((HitControl::Slider { id: id.to_string(), rect: track, min, max }, hit));
    *y += 24.0;
}

fn hotkey_row(p: &Painter, st: &mut SettingsState, id: &str, label: &str, x: f32, y: &mut f32, w: f32) {
    let pal = st.pal;
    let val = get_hotkey_value(st, id);
    let recording = st.recording_hk.as_deref() == Some(id);
    p.draw_text(label, x, *y, 138.0, 26.0, 11.5, FontWeight::Normal, pal.text_body, TextAlign::Left, true, false);
    let box_rc = RectF::new(x + 140.0, *y, w - 226.0, 26.0);
    p.fill_rounded_rect(box_rc.x, box_rc.y, box_rc.w, box_rc.h, 5.0, pal.panel_sub);
    p.stroke_rounded_rect(box_rc.x, box_rc.y, box_rc.w, box_rc.h, 5.0, if recording { pal.accent } else { pal.panel_border }, if recording { 1.6 } else { 1.0 }, false);
    let disp = if recording { t("请按键…").to_string() } else if val.is_empty() { t("（未设置）").to_string() } else { val };
    p.draw_text(&disp, box_rc.x + 8.0, box_rc.y, box_rc.w - 16.0, 26.0, 11.5, FontWeight::SemiBold, if recording { pal.accent_text } else { pal.text }, TextAlign::Left, true, false);
    st.hits.push((HitControl::Click(format!("rec_{}", id)), box_rc));

    button_rect(p, st, &format!("hunt_{}", id), t("找出占用者"), false, x + w - 80.0, *y, 80.0, 26.0);
    *y += 32.0;
}

fn value_box(p: &Painter, st: &mut SettingsState, cmd: &str, label: &str, val: &str, placeholder: &str, x: f32, y: &mut f32, w: f32) {
    let pal = st.pal;
    p.draw_text(label, x, *y, w, 18.0, 11.5, FontWeight::Normal, pal.text_body, TextAlign::Left, true, false);
    *y += 20.0;
    let rc = RectF::new(x, *y, w, 28.0);
    p.fill_rounded_rect(rc.x, rc.y, rc.w, rc.h, 5.0, pal.panel_sub);
    p.stroke_rounded_rect(rc.x, rc.y, rc.w, rc.h, 5.0, pal.panel_border, 1.0, false);
    let (txt, col) = if val.trim().is_empty() {
        (placeholder, pal.text_sub)
    } else {
        (val, pal.text)
    };
    p.draw_text(txt, rc.x + 8.0, rc.y, rc.w - 16.0, 28.0, 11.5, FontWeight::Normal, col, TextAlign::Left, true, false);
    st.hits.push((HitControl::Click(cmd.to_string()), rc));
    *y += 34.0;
}

// =========================================================================
// 13 Tab Implementations
// =========================================================================

fn draw_tab_general(p: &Painter, st: &mut SettingsState, lx: f32, rx: f32, y0: f32, cw: f32) {
    let mut ly = y0;
    let mut ry = y0;
    let pal = st.pal;

    section_title(p, &pal, tr("界面语言", "Language"), lx, &mut ly, cw);
    button_rect(
        p,
        st,
        "g_lang_pick",
        &format!(
            "{}{}  ▾",
            tr("语言 / Language：", "Language: "),
            i18n::pref_display_name(&st.cfg.general.language)
        ),
        false,
        lx,
        ly,
        cw.min(310.0),
        28.0,
    );
    ly += 34.0;

    section_title(p, &pal, tr("启动与运行", "Startup & Behavior"), lx, &mut ly, cw);
    checkbox_row(p, st, "g_autostart", tr("开机自动启动", "Start automatically with Windows"), st.cfg.general.auto_start, lx, &mut ly, cw);
    checkbox_row(p, st, "g_autoorg", tr("启动时自动整理一次", "Auto-organize once on startup"), st.cfg.general.auto_organize_on_start, lx, &mut ly, cw);
    checkbox_row(p, st, "g_collect", tr("自动收纳新增文件（桌面变化时立即刷新）", "Auto-collect new desktop files"), st.cfg.general.auto_collect_new, lx, &mut ly, cw);
    checkbox_row(p, st, "g_tray", tr("显示托盘图标", "Show system tray icon"), st.cfg.general.show_tray_icon, lx, &mut ly, cw);
    checkbox_row(p, st, "g_paused", tr("暂停整理（临时冻结，格子保留现状）", "Pause organizing (freeze layout)"), st.cfg.general.paused, lx, &mut ly, cw);
    checkbox_row(p, st, "g_hidenative", tr("隐藏原生桌面图标（退出时自动恢复）", "Hide native desktop icons (restore on exit)"), st.cfg.general.hide_native_icons, lx, &mut ly, cw);
    checkbox_row(
        p,
        st,
        "g_dblclick_toggle",
        tr("双击桌面空白处隐藏所有格子并还原桌面图标（再双击恢复）", "Double-click empty desktop to hide boxes & restore icons (again to show)"),
        st.cfg.general.double_click_desktop_toggle,
        lx,
        &mut ly,
        cw,
    );
    checkbox_row_warn(
        p,
        st,
        "g_takeover_rc",
        tr("接管桌面空白处右键菜单", "Take over empty desktop right-click menu"),
        tr("【谨慎启用】", "[Use with caution]"),
        st.cfg.general.takeover_desktop_right_click,
        lx,
        &mut ly,
        cw,
    );
    checkbox_row(p, st, "g_single_click", tr("单击直接打开桌面格子里的文件/文件夹（默认双击）", "Single-click to open items in boxes"), st.cfg.general.single_click_open, lx, &mut ly, cw);

    ly += 10.0;
    section_title(p, &pal, tr("扫描范围", "Scan Scope"), lx, &mut ly, cw);
    checkbox_row(p, st, "g_public", tr("同时显示「公共桌面」里的条目", "Include Public Desktop items"), st.cfg.rules.include_public_desktop, lx, &mut ly, cw);
    checkbox_row(p, st, "g_hidden", tr("显示隐藏文件和系统文件", "Show hidden and system files"), st.cfg.rules.show_hidden, lx, &mut ly, cw);

    ly += 10.0;
    section_title(p, &pal, tr("网络代理（更新 / 翻译 / 天气 / 壁纸全局生效）", "Network Proxy (Global)"), lx, &mut ly, cw);
    let proxy_mode_lbl = match st.cfg.proxy.mode.as_str() {
        "custom" => tr("模式：自定义代理 (HTTP / SOCKS5)  ▾", "Mode: Custom Proxy (HTTP / SOCKS5)  ▾"),
        "off" => tr("模式：关闭代理（直连）  ▾", "Mode: Off (Direct)  ▾"),
        _ => tr("模式：跟随 Windows 系统代理（默认）  ▾", "Mode: Windows System Proxy (Default)  ▾"),
    };
    let test_w = 88.0f32;
    let pm_w = (cw - test_w - 8.0).max(160.0);
    button_rect(p, st, "g_proxy_mode", proxy_mode_lbl, false, lx, ly, pm_w, 28.0);
    button_rect(p, st, "g_proxy_test", tr("测试代理", "Test Proxy"), false, lx + pm_w + 8.0, ly, test_w, 28.0);
    ly += 34.0;
    if st.cfg.proxy.mode == "custom" {
        let cur_url = st.cfg.proxy.url.clone();
        value_box(
            p,
            st,
            "g_proxy_url",
            tr("代理地址（点击编辑，支持 http:// / socks5://）", "Proxy URL (click to edit, supports http:// / socks5://)"),
            &cur_url,
            tr("点击填写，例如 http://127.0.0.1:7890 或 socks5://127.0.0.1:10808", "Click to enter, e.g. http://127.0.0.1:7890"),
            lx,
            &mut ly,
            cw,
        );
    } else if st.cfg.proxy.mode == "system" {
        let sys_hint = match do_services::net::read_windows_system_proxy() {
            Some(u) => format!("{}{}", tr("当前已检测到系统代理：", "Detected system proxy: "), u),
            None => tr("当前系统未开启代理，将自动直连网络（开启系统代理后自动生效）", "No active Windows system proxy (using direct connection)").to_string(),
        };
        p.draw_text(&sys_hint, lx, ly, cw, 22.0, 10.8, FontWeight::Normal, pal.text_sub, TextAlign::Left, true, false);
        ly += 24.0;
    }

    ly += 10.0;
    section_title(p, &pal, tr("软件更新", "Software Updates"), lx, &mut ly, cw);
    checkbox_row(p, st, "g_check_update", tr("定期自动检查更新（可选择暂不更新）", "Check for updates automatically"), st.cfg.general.check_update, lx, &mut ly, cw);
    let upd_days = st.cfg.general.update_interval_days.max(1);
    let upd_lbl = if do_core::i18n::is_en() {
        format!("Check interval: Every {} day(s)  ▾", upd_days)
    } else {
        format!("检查频率：每 {} 天一次  ▾", upd_days)
    };
    let upd_rc = RectF::new(lx, ly, (cw - 116.0).min(268.0).max(160.0), 28.0);
    p.fill_rounded_rect(upd_rc.x, upd_rc.y, upd_rc.w, upd_rc.h, 6.0, pal.panel_sub);
    p.stroke_rounded_rect(upd_rc.x, upd_rc.y, upd_rc.w, upd_rc.h, 6.0, pal.panel_border, 1.0, false);
    p.draw_text(&upd_lbl, upd_rc.x + 10.0, upd_rc.y, upd_rc.w - 20.0, upd_rc.h, 11.5, FontWeight::Normal, pal.text, TextAlign::Left, true, false);
    st.hits.push((HitControl::Click("g_update_days".to_string()), upd_rc));
    button_rect(
        p,
        st,
        "g_preview_upd",
        tr("预览更新弹窗", "Preview Update UI"),
        false,
        upd_rc.x + upd_rc.w + 8.0,
        ly,
        (cw - (upd_rc.w + 8.0)).max(96.0),
        28.0,
    );
    ly += 38.0;

    // Scheduled Shutdown section
    section_title(p, &pal, tr("定时关机", "Scheduled Shutdown"), lx, &mut ly, cw);
    checkbox_row(
        p,
        st,
        "g_sd_en",
        tr("启用定时电源任务（关机 / 重启 / 睡眠 / 休眠）", "Enable scheduled power action (Shutdown / Restart / Sleep)"),
        st.cfg.shutdown.enabled,
        lx,
        &mut ly,
        cw,
    );
    let half_w = (cw - 8.0) * 0.5;
    let act_lbl = format!(
        "{}{}  ▾",
        tr("动作：", "Action: "),
        do_services::shutdown::action_label(&st.cfg.shutdown.action)
    );
    let mode_lbl = if st.cfg.shutdown.mode == "at_time" {
        tr("方式：指定时刻  ▾", "Mode: At Time  ▾")
    } else {
        tr("方式：倒计时  ▾", "Mode: Countdown  ▾")
    };
    button_rect(p, st, "g_sd_action", &act_lbl, false, lx, ly, half_w, 28.0);
    button_rect(p, st, "g_sd_mode", mode_lbl, false, lx + half_w + 8.0, ly, half_w, 28.0);
    ly += 34.0;

    if st.cfg.shutdown.mode == "at_time" {
        let time_lbl = format!(
            "{}{}  ▾",
            tr("执行时刻：", "Target Time: "),
            st.cfg.shutdown.time_hm
        );
        button_rect(p, st, "g_sd_time", &time_lbl, false, lx, ly, half_w, 28.0);
        if st.cfg.shutdown.enabled {
            button_rect(p, st, "g_sd_cancel", tr("立即取消定时", "Cancel Now"), false, lx + half_w + 8.0, ly, half_w, 28.0);
        }
        ly += 34.0;
        checkbox_row(
            p,
            st,
            "g_sd_repeat",
            tr("每天在此时间重复提醒执行", "Repeat daily at this time"),
            st.cfg.shutdown.repeat_daily,
            lx,
            &mut ly,
            cw,
        );
    } else {
        let min_lbl = if do_core::i18n::is_en() {
            format!("After: {} min  ▾", st.cfg.shutdown.minutes)
        } else {
            format!("倒计时：{} 分钟后  ▾", st.cfg.shutdown.minutes)
        };
        button_rect(p, st, "g_sd_mins", &min_lbl, false, lx, ly, half_w, 28.0);
        if st.cfg.shutdown.enabled {
            button_rect(p, st, "g_sd_cancel", tr("立即取消定时", "Cancel Now"), false, lx + half_w + 8.0, ly, half_w, 28.0);
        }
        ly += 34.0;
    }
    checkbox_row(
        p,
        st,
        "g_sd_warn",
        tr("执行前 60 秒弹窗提醒（可取消或延后 15 分钟）", "Show 60s warning before executing (Cancel / Snooze 15m)"),
        st.cfg.shutdown.warn_before,
        lx,
        &mut ly,
        cw,
    );
    if st.cfg.shutdown.enabled && st.cfg.shutdown.target_unix_ts > 0 {
        let now = do_services::shutdown::now_unix_ts();
        let rem = (st.cfg.shutdown.target_unix_ts - now).max(0);
        let clk = do_services::shutdown::format_target_clock(st.cfg.shutdown.target_unix_ts);
        let rem_s = do_services::shutdown::format_remaining(rem);
        let act_s = do_services::shutdown::action_label(&st.cfg.shutdown.action);
        let info = if do_core::i18n::is_en() {
            format!("⏰ Active: {} at {} (in {})", act_s, clk, rem_s)
        } else {
            format!("⏰ 已计划：{} 执行「{}」（剩余 {}）", clk, act_s, rem_s)
        };
        p.draw_text(&info, lx, ly, cw, 22.0, 11.2, FontWeight::SemiBold, pal.accent_text, TextAlign::Left, true, false);
        ly += 26.0;
    }
    st.content_bottom_y = st.content_bottom_y.max(ly + st.scroll_y + 18.0);

    // Right column: Theme presets + 5-color live preview + sliders + icon size
    section_title(p, &pal, tr("颜色与磨砂底板", "Theme & Acrylic Backdrop"), rx, &mut ry, cw);
    let preset = palette::find_preset(&st.cfg.appearance.theme);
    let drop_rc = RectF::new(rx, ry, cw, 32.0);
    p.fill_rounded_rect(drop_rc.x, drop_rc.y, drop_rc.w, drop_rc.h, 6.0, pal.panel_sub);
    p.stroke_rounded_rect(drop_rc.x, drop_rc.y, drop_rc.w, drop_rc.h, 6.0, pal.panel_border, 1.0, false);
    // Inline dual swatch
    p.fill_rounded_rect(drop_rc.x + 8.0, drop_rc.y + 7.0, 18.0, 18.0, 4.0, preset.swatch_bg);
    p.stroke_rounded_rect(drop_rc.x + 8.0, drop_rc.y + 7.0, 18.0, 18.0, 4.0, preset.swatch_border, 1.0, false);
    p.fill_ellipse(drop_rc.x + 22.0, drop_rc.y + 21.0, 5.0, 5.0, preset.swatch_accent);
    p.draw_text(&format!("{}  ▾", t(preset.name)), drop_rc.x + 34.0, drop_rc.y, drop_rc.w - 42.0, 32.0, 11.5, FontWeight::SemiBold, pal.text, TextAlign::Left, true, false);
    st.hits.push((HitControl::Click("g_theme_pick".to_string()), drop_rc));
    ry += 38.0;

    // 5-color swatch preview card + wallpaper tip
    p.fill_rounded_rect(rx, ry, cw, 56.0, 6.0, pal.panel_sub);
    let sws = [
        (tr("主色", "Bg"), pal.panel_bg),
        (tr("次底", "Sub"), pal.panel_sub),
        (tr("边框", "Border"), pal.panel_border),
        (tr("主字", "Text"), pal.text),
        (tr("强调", "Accent"), pal.accent),
    ];
    let sw_w = (cw - 20.0) / 5.0;
    for (i, (lbl, col)) in sws.iter().enumerate() {
        let sx = rx + 10.0 + (i as f32) * sw_w;
        p.fill_rounded_rect(sx, ry + 6.0, 16.0, 16.0, 4.0, *col);
        p.stroke_rounded_rect(sx, ry + 6.0, 16.0, 16.0, 4.0, pal.panel_border, 0.8, false);
        p.draw_text(lbl, sx + 20.0, ry + 6.0, sw_w - 22.0, 16.0, 10.0, FontWeight::Normal, pal.text_sub, TextAlign::Left, true, false);
    }
    p.draw_text(&format!("{}{}", tr("推荐壁纸：", "Recommended wallpaper: "), t(preset.wallpaper_tip)), rx + 10.0, ry + 30.0, cw - 20.0, 20.0, 10.5, FontWeight::Normal, pal.text_sub, TextAlign::Left, true, false);
    ry += 62.0;

    let tip_op = tr(
        "以下三项建议都透明，配合壁纸效果更好，不同的壁纸需配合相应的主题效果才完美。",
        "Tip: 0% opacity looks best with wallpapers; pair each wallpaper with a matching theme.",
    );
    let tip_fs = if crate::d2d::measure_text(tip_op, 10.5, FontWeight::Normal, 2000.0).0 > cw {
        9.2
    } else {
        10.5
    };
    p.draw_text(tip_op, rx, ry, cw, 18.0, tip_fs, FontWeight::Normal, pal.accent_text, TextAlign::Left, true, false);
    ry += 22.0;

    let go = st.cfg.appearance.opacity;
    let to = st.cfg.todos.opacity;
    let no = st.cfg.notes.opacity;
    let cr = st.cfg.appearance.corner_radius;
    slider_row(p, st, "grid_op", tr("格子底板不透明度", "Box Opacity"), go as f64, 0.0, 100.0, &format!("{}%", go), rx, &mut ry, cw);
    slider_row(p, st, "todo_op", tr("待办底板不透明度", "Todo Opacity"), to as f64, 0.0, 100.0, &format!("{}%", to), rx, &mut ry, cw);
    slider_row(p, st, "note_op", tr("便条纸不透明度", "Note Opacity"), no as f64, 0.0, 100.0, &format!("{}%", no), rx, &mut ry, cw);

    ry += 6.0;
    section_title(p, &pal, tr("全局字体", "Global Font"), rx, &mut ry, cw);
    let cur_font = if st.cfg.appearance.font_family.trim().is_empty() {
        format!("{} {}", crate::d2d::DEFAULT_FONT_FAMILY, tr("（默认）", "(Default)"))
    } else {
        st.cfg.appearance.font_family.clone()
    };
    button_rect(
        p,
        st,
        "g_font_pick",
        &format!("{}{}  ▾", tr("字体：", "Font: "), cur_font),
        false,
        rx,
        ry,
        cw - 86.0,
        28.0,
    );
    button_rect(p, st, "g_font_reset", tr("恢复默认", "Reset"), false, rx + cw - 80.0, ry, 80.0, 28.0);
    ry += 34.0;
    let tsc = st.cfg.appearance.text_scale * 100.0;
    slider_row(p, st, "text_scale", tr("全局字体大小", "Global Font Size"), tsc, 80.0, 160.0, &format!("{:.0}%", tsc), rx, &mut ry, cw);

    ry += 6.0;
    section_title(p, &pal, tr("界面缩放与图标", "UI Scale & Icons"), rx, &mut ry, cw);
    let fsc = st.cfg.appearance.font_scale * 100.0;
    let isc = st.cfg.appearance.icon_scale * 100.0;
    let gx = st.cfg.appearance.icon_gap_x;
    let gy = st.cfg.appearance.icon_gap_y;
    slider_row(p, st, "font_scale", tr("界面缩放", "UI Scale"), fsc, 80.0, 200.0, &format!("{:.0}%", fsc), rx, &mut ry, cw);
    slider_row(p, st, "icon_scale", tr("格子图标缩放", "Box Icon Scale"), isc, 80.0, 250.0, &format!("{:.0}%", isc), rx, &mut ry, cw);
    slider_row(p, st, "icon_gap_x", tr("图标左右间距", "Horizontal Icon Gap"), gx as f64, 0.0, 32.0, &format!("{} px", gx), rx, &mut ry, cw);
    slider_row(p, st, "icon_gap_y", tr("图标上下间距", "Vertical Icon Gap"), gy as f64, 0.0, 32.0, &format!("{} px", gy), rx, &mut ry, cw);
    slider_row(p, st, "corner_r", tr("格子圆角", "Box Corner Radius"), cr as f64, 0.0, 16.0, &format!("{} px", cr), rx, &mut ry, cw);
    let isz = st.cfg.appearance.icon_size;
    button_rect(p, st, "g_iconsz_pick", &format!("{}{} px  ▾", tr("基础图标尺寸：", "Base Icon Size: "), isz), false, rx, ry, 210.0, 28.0);
    ry += 36.0;
    checkbox_row(p, st, "g_snap", tr("拖动时靠近屏幕边缘自动吸附", "Snap to screen edges when dragging"), st.cfg.appearance.snap_to_edge, rx, &mut ry, cw);
    st.content_bottom_y = st.content_bottom_y.max(ry + st.scroll_y + 18.0);
}

fn draw_tab_screenshot(p: &Painter, st: &mut SettingsState, lx: f32, rx: f32, y0: f32, cw: f32) {
    let mut ly = y0;
    let mut ry = y0;
    let pal = st.pal;

    section_title(p, &pal, t("截图开关与快捷键"), lx, &mut ly, cw);
    checkbox_row(p, st, "s_enabled", t("启用截图（关掉后热键、托盘入口都不出现）"), st.cfg.screenshot.enabled, lx, &mut ly, cw);
    hotkey_row(p, st, "hk_shot", t("区域截图（长截屏）热键"), lx, &mut ly, cw);
    hotkey_row(p, st, "hk_shot_full", t("全屏截图热键"), lx, &mut ly, cw);
    hotkey_row(p, st, "hk_shot_win", t("窗口截图热键（智能识别）"), lx, &mut ly, cw);

    section_title(p, &pal, t("保存路径与格式"), lx, &mut ly, cw);

    let def_dir = format!("{}{}", t("默认："), screenshot::default_dir().display());
    let cur_dir = st.cfg.screenshot.save_dir.clone();
    value_box(p, st, "s_browse_dir", t("保存目录（点击选择）"), &cur_dir, &def_dir, lx, &mut ly, cw - 68.0);
    button_rect(p, st, "s_default_dir", t("默认"), false, lx + cw - 62.0, ly - 34.0, 62.0, 28.0);

    let tpl = st.cfg.screenshot.file_name.clone();
    value_box(p, st, "s_edit_tpl", t("文件名模板（不含扩展名）"), &tpl, "Screenshot_{yyyy}{MM}{dd}_{HH}{mm}{ss}", lx, &mut ly, cw);
    p.draw_text(&format!("{}{}", t("预览："), screenshot::preview_name(&st.cfg.screenshot)), lx, ly - 4.0, cw, 18.0, 10.5, FontWeight::Normal, pal.text_sub, TextAlign::Left, true, false);
    ly += 22.0;

    let fmt_lbl = if screenshot::is_jpeg(&st.cfg.screenshot.format) {
        t("图片格式：JPG（体积小） ▾")
    } else {
        t("图片格式：PNG（无损，推荐） ▾")
    };
    button_rect(p, st, "s_fmt_toggle", fmt_lbl, false, lx, ly, 230.0, 28.0);
    ly += 36.0;
    let jq = st.cfg.screenshot.jpg_quality;
    slider_row(p, st, "jpg_q", t("JPG 质量"), jq as f64, 30.0, 100.0, &format!("{}", jq), lx, &mut ly, cw);

    section_title(p, &pal, tr("贴图与录屏设置", "Pin & Screen Recording"), lx, &mut ly, cw);
    hotkey_row(p, st, "hk_rec", tr("区域录屏热键", "Screen Record Hotkey"), lx, &mut ly, cw);
    hotkey_row(p, st, "hk_pin_all", tr("显示/隐藏全部贴图热键", "Show/Hide All Pins Hotkey"), lx, &mut ly, cw);
    hotkey_row(p, st, "hk_pin_pass", tr("切换当前贴图鼠标穿透", "Toggle Pin Click-Through"), lx, &mut ly, cw);
    let rdir_def = format!("{}{}", tr("同截图目录：", "Same as Screenshots: "), screenshot::resolve_dir(&st.cfg.screenshot).display());
    let cur_rdir = st.cfg.screenshot.rec_save_dir.clone();
    value_box(p, st, "s_rec_browse_dir", tr("录屏保存目录（点击选择）", "Recording Folder (Click)"), &cur_rdir, &rdir_def, lx, &mut ly, cw - 68.0);
    button_rect(p, st, "s_rec_default_dir", t("默认"), false, lx + cw - 62.0, ly - 34.0, 62.0, 28.0);

    let rmode_lbl = if st.cfg.screenshot.rec_mode.eq_ignore_ascii_case("quick") {
        tr("录屏模式：快速录制（直接保存） ▾", "Record Mode: Quick (Save Directly) ▾")
    } else {
        tr("录屏模式：普通录制（预览剪辑导出） ▾", "Record Mode: Normal (Preview & Trim) ▾")
    };
    button_rect(p, st, "s_rec_mode_cycle", rmode_lbl, false, lx, ly, cw, 28.0);
    ly += 34.0;
    let rfmt_lbl = if st.cfg.screenshot.rec_format.eq_ignore_ascii_case("gif") {
        tr("默认格式：GIF 动图 ▾", "Default Format: GIF ▾")
    } else {
        tr("默认格式：MP4 视频 ▾", "Default Format: MP4 ▾")
    };
    let rfps_lbl = format!("{} {} FPS ▾", tr("默认帧率：", "Default FPS:"), st.cfg.screenshot.rec_fps);
    let half_w = ((cw - 8.0) * 0.5).max(110.0);
    button_rect(p, st, "s_rec_fmt_cycle", rfmt_lbl, false, lx, ly, half_w, 28.0);
    button_rect(p, st, "s_rec_fps_cycle", &rfps_lbl, false, lx + half_w + 8.0, ly, half_w, 28.0);
    ly += 36.0;

    section_title(p, &pal, t("标注与行为"), rx, &mut ry, cw);
    checkbox_row(p, st, "s_autosave", t("自动存盘（按左侧目录与文件名）"), st.cfg.screenshot.auto_save, rx, &mut ry, cw);
    checkbox_row(p, st, "s_copy", t("同时放进剪贴板（可直接 Ctrl+V）"), st.cfg.screenshot.copy_to_clipboard, rx, &mut ry, cw);
    checkbox_row(p, st, "s_cursor", t("把鼠标指针也画进图里"), st.cfg.screenshot.include_cursor, rx, &mut ry, cw);

    p.draw_text(t("画笔颜色"), rx, ry, cw, 20.0, 11.5, FontWeight::Normal, pal.text_body, TextAlign::Left, true, false);
    ry += 24.0;
    for (i, &(_, hex)) in SHOT_COLORS.iter().enumerate() {
        let rc = RectF::new(rx + (i as f32) * 32.0, ry, 24.0, 24.0);
        let col = Rgba::from_hex(hex).unwrap_or(Rgba::rgb(229, 57, 53));
        p.fill_rounded_rect(rc.x, rc.y, rc.w, rc.h, 5.0, col);
        if st.cfg.screenshot.annot_color.eq_ignore_ascii_case(hex) {
            p.stroke_rounded_rect(rc.x - 2.0, rc.y - 2.0, rc.w + 4.0, rc.h + 4.0, 6.0, pal.accent, 2.0, false);
        }
        st.hits.push((HitControl::Click(format!("s_col_{}", i)), rc));
    }
    ry += 36.0;
    let aw = st.cfg.screenshot.annot_width;
    let mb = st.cfg.screenshot.mosaic_block;
    slider_row(p, st, "annot_w", t("线条粗细"), aw as f64, 1.0, 12.0, &format!("{} px", aw), rx, &mut ry, cw);
    slider_row(p, st, "mosaic_b", t("马赛克块大小"), mb as f64, 4.0, 40.0, &format!("{} px", mb), rx, &mut ry, cw);

    section_title(p, &pal, tr("贴图与录屏选项", "Pin & Recording Options"), rx, &mut ry, cw);
    checkbox_row(p, st, "s_pin_top", tr("贴图默认窗口置顶（显示在最前面）", "Pin windows always on top by default"), st.cfg.screenshot.pin_default_topmost, rx, &mut ry, cw);
    checkbox_row(p, st, "s_pin_shadow", tr("贴图默认显示窗口阴影", "Pin windows show drop shadow by default"), st.cfg.screenshot.pin_default_shadow, rx, &mut ry, cw);
    checkbox_row(p, st, "s_rec_sys_audio", tr("录屏默认录制系统声音（仅 MP4 含音频）", "Record system audio by default (MP4)"), st.cfg.screenshot.rec_system_audio, rx, &mut ry, cw);
    checkbox_row(p, st, "s_rec_mic_audio", tr("录屏默认录制麦克风声音", "Record microphone audio by default"), st.cfg.screenshot.rec_mic_audio, rx, &mut ry, cw);
    checkbox_row(p, st, "s_rec_cursor", tr("录屏时包含鼠标指针", "Include mouse cursor during recording"), st.cfg.screenshot.rec_include_cursor, rx, &mut ry, cw);
    st.content_bottom_y = st.content_bottom_y.max(ly.max(ry) + st.scroll_y + 18.0);
}

fn draw_tab_clipboard(p: &Painter, st: &mut SettingsState, lx: f32, rx: f32, y0: f32, cw: f32) {
    let mut ly = y0;
    let mut ry = y0;
    let pal = st.pal;

    section_title(p, &pal, t("多粘贴板管理"), lx, &mut ly, cw);
    checkbox_row(p, st, "c_enabled", t("启用多粘贴板管理（支持文字和图片）"), st.cfg.clipboard.enabled, lx, &mut ly, cw);
    checkbox_row(p, st, "c_hold_ctrl", t("按住 Ctrl 不松时，连按数字可连续粘贴"), st.cfg.clipboard.hold_ctrl_paste, lx, &mut ly, cw);
    let cm = st.cfg.clipboard.max_items;
    slider_row(p, st, "clip_max", t("最多保存条数"), cm as f64, 1.0, 100.0, &format!("{} {}", cm, t("条")), lx, &mut ly, cw);

    p.draw_text(&format!("{}{} {}", t("当前已记录："), st.clipboard.count(), t("条")), lx, ly, cw, 22.0, 11.5, FontWeight::Normal, pal.text_sub, TextAlign::Left, true, false);
    ly += 28.0;
    button_rect(p, st, "c_clear", t("清空粘贴板历史"), false, lx, ly, 130.0, 28.0);
    button_rect(p, st, "c_check_conflicts", t("检测冲突"), true, lx + 142.0, ly, 114.0, 28.0);

    section_title(p, &pal, t("快捷粘贴热键（倒数第 1 ~ 10 条）"), rx, &mut ry, cw);
    for i in 0..10 {
        let lbl = if i == 0 {
            t("倒数第 1 条（最新）").to_string()
        } else {
            format!("{} {}", t("倒数第"), i + 1)
        };
        hotkey_row(p, st, &format!("hk_clip_{}", i), &lbl, rx, &mut ry, cw);
    }
}

fn draw_tab_wallpaper(p: &Painter, st: &mut SettingsState, lx: f32, rx: f32, y0: f32, cw: f32) {
    let mut ly = y0;
    let mut ry = y0;
    let pal = st.pal;

    section_title(p, &pal, t("必应每日壁纸"), lx, &mut ly, cw);
    checkbox_row(p, st, "w_enabled", t("启用每日壁纸"), st.cfg.wallpaper.enabled, lx, &mut ly, cw);
    checkbox_row(p, st, "w_pinned", t("固定当前这张（暂停自动切换）"), st.cfg.wallpaper.pinned, lx, &mut ly, cw);
    button_rect(p, st, "w_res_cycle", &format!("{}{} ▾", t("下载分辨率："), st.cfg.wallpaper.resolution), false, lx, ly, 190.0, 28.0);
    ly += 36.0;
    button_rect(p, st, "w_hist_cycle", &format!("{} {} {} ▾", t("后台补"), st.cfg.wallpaper.history_days, t("天历史")), false, lx, ly, 180.0, 28.0);
    button_rect(p, st, "w_keep_cycle", &format!("{} {} {} ▾", t("保留"), st.cfg.wallpaper.keep_months, t("个月")), false, lx + 190.0, ly, 140.0, 28.0);

    section_title(p, &pal, t("目录与操作"), rx, &mut ry, cw);
    let def_wp = format!("{}{}", t("默认："), wallpaper::default_dir().display());
    let cur_wp = st.cfg.wallpaper.dir.clone();
    value_box(p, st, "w_browse_dir", t("壁纸目录"), &cur_wp, &def_wp, rx, &mut ry, cw - 68.0);
    button_rect(p, st, "w_default_dir", t("默认"), false, rx + cw - 62.0, ry - 34.0, 62.0, 28.0);

    button_rect(p, st, "w_download", t("立即下载"), true, rx, ry, 92.0, 28.0);
    button_rect(p, st, "w_apply_today", t("换成今天"), false, rx + 100.0, ry, 92.0, 28.0);
    button_rect(p, st, "w_open_dir", t("打开目录"), false, rx + 200.0, ry, 92.0, 28.0);
    ry += 38.0;

    p.draw_text(&format!("{} {} · {}{}", t("已下载"), st.cfg.wallpaper.days.len(), t("最近结果："), i18n::translate_runtime_msg(&st.cfg.wallpaper.last_result)), lx, ry.max(ly + 42.0), cw * 2.0, 22.0, 11.5, FontWeight::SemiBold, pal.text_sub, TextAlign::Left, true, false);
    let mut by = ry.max(ly + 42.0) + 26.0;
    for d in st.cfg.wallpaper.days.iter().take(8) {
        let line = format!("{} · {}×{} · {}", d.date, d.w, d.h, d.title);
        p.draw_text(&line, lx, by, cw * 2.0, 20.0, 11.0, FontWeight::Normal, pal.text_body, TextAlign::Left, true, false);
        by += 22.0;
    }
}

fn draw_tab_categories(p: &Painter, st: &mut SettingsState, lx: f32, rx: f32, y0: f32, cw: f32) {
    let mut ly = y0;
    let mut ry = y0;
    let pal = st.pal;

    section_title(p, &pal, tr("页签顺序与显示状态", "Tab Order & Visibility"), lx, &mut ly, cw);
    let tabs: Vec<BoxSpec> = st.cfg.all_tab_boxes().into_iter().cloned().collect();
    if st.sel_cat_idx >= tabs.len() && !tabs.is_empty() {
        st.sel_cat_idx = tabs.len() - 1;
    }
    for (i, tb) in tabs.iter().enumerate() {
        let rc = RectF::new(lx, ly, cw, 26.0);
        if i == st.sel_cat_idx {
            p.fill_rounded_rect(rc.x, rc.y, rc.w, rc.h, 5.0, pal.accent.with_alpha(45));
        } else {
            p.fill_rounded_rect(rc.x, rc.y, rc.w, rc.h, 5.0, pal.panel_sub);
        }
        let kind_lbl = if tb.is_builtin_tab() { t("内置") } else { t("自定义") };
        let vis_mark = if tb.visible { "☑" } else { "☐" };
        let hide_tag = if tb.visible { "" } else { tr(" · 已隐藏", " · Hidden") };
        let txt_col = if tb.visible { pal.text } else { pal.text_sub };
        p.draw_text(
            &format!(
                "{} {} · {} ({}){}",
                vis_mark,
                i18n::box_display_name(&tb.name),
                kind_lbl,
                tb.kind,
                hide_tag
            ),
            rc.x + 8.0,
            rc.y,
            rc.w - 16.0,
            26.0,
            11.5,
            FontWeight::Normal,
            txt_col,
            TextAlign::Left,
            true,
            false,
        );
        st.hits.push((HitControl::Click(format!("cat_sel_{}", i)), rc));
        ly += 30.0;
    }
    button_rect(p, st, "cat_new", t("新建页签"), true, lx, ly + 4.0, 84.0, 28.0);
    button_rect(p, st, "cat_del", t("删除"), false, lx + 90.0, ly + 4.0, 56.0, 28.0);
    button_rect(p, st, "cat_up", t("↑ 上移"), false, lx + 152.0, ly + 4.0, 64.0, 28.0);
    button_rect(p, st, "cat_down", t("↓ 下移"), false, lx + 222.0, ly + 4.0, 64.0, 28.0);
    ly += 38.0;

    section_title(p, &pal, t("当前页签规则"), rx, &mut ry, cw);
    if let Some(tb) = tabs.get(st.sel_cat_idx) {
        checkbox_row(
            p,
            st,
            "cat_toggle_visible",
            tr("在桌面格子中显示此标签（默认显示）", "Show this tab in the desktop box (default on)"),
            tb.visible,
            rx,
            &mut ry,
            cw,
        );
        value_box(p, st, "cat_rename", t("页签名称"), &tb.name, t("分类名"), rx, &mut ry, cw);
        button_rect(p, st, "cat_kind_pick", &format!("{}{}  ▾", t("收集内容："), tb.kind), false, rx, ry, cw, 26.0);
        ry += 32.0;
        let view_mode = st.cfg.box_view_mode(&tb.id);
        p.draw_text(tr("查看方式：", "View Mode:"), rx, ry, 76.0, 26.0, 11.5, FontWeight::Normal, pal.text_sub, TextAlign::Left, true, false);
        let btn_w = ((cw - 90.0) / 3.0).max(58.0);
        button_rect(p, st, "cat_view_tiles", tr("平铺", "Tiles"), view_mode == do_core::config::BoxViewMode::Tiles, rx + 78.0, ry, btn_w, 26.0);
        button_rect(p, st, "cat_view_preview", tr("图片预览", "Preview"), view_mode == do_core::config::BoxViewMode::Preview, rx + 84.0 + btn_w, ry, btn_w, 26.0);
        button_rect(p, st, "cat_view_details", tr("详细信息", "Details"), view_mode == do_core::config::BoxViewMode::Details, rx + 90.0 + btn_w * 2.0, ry, btn_w, 26.0);
        ry += 32.0;
        if tb.kind == "system" {
            p.draw_text(
                tr(
                    "内置 8 项快捷系统入口：此电脑、网上邻居、回收站、我的文档、我的图片、我的下载、控制面板、上帝模式。",
                    "Built-in 8 system shortcuts: This PC, Network, Recycle Bin, Documents, Pictures, Downloads, Control Panel, God Mode.",
                ),
                rx,
                ry,
                cw,
                44.0,
                11.0,
                FontWeight::Normal,
                pal.text_sub,
                TextAlign::Left,
                false,
                true,
            );
            ry += 48.0;
        } else {
            value_box(p, st, "cat_edit_days", t("只收最近 N 天（0=不限）"), &tb.recent_days.to_string(), "0", rx, &mut ry, cw);
            value_box(p, st, "cat_edit_patterns", t("扩展名或通配符"), &tb.patterns.join(", "), t("例如 .pdf, *.docx"), rx, &mut ry, cw);
        }
    }
    ry += 12.0;
    section_title(p, &pal, t("主窗口行为"), rx, &mut ry, cw);
    checkbox_row(p, st, "cat_tab_hover", t("鼠标移到页签上就切换分类（不勾 = 单击切换）"), st.cfg.merged.tab_hover, rx, &mut ry, cw);
    checkbox_row(p, st, "cat_autosize", t("自动大小（宽度按条目数与页签数计算）"), st.cfg.merged.auto_size, rx, &mut ry, cw);
    checkbox_row(p, st, "cat_autoarr", t("自动排列（贴左上角，不压日期面板）"), st.cfg.merged.auto_arrange, rx, &mut ry, cw);
    st.content_bottom_y = st.content_bottom_y.max(ly.max(ry) + st.scroll_y + 18.0);
}

fn draw_tab_pinboxes(p: &Painter, st: &mut SettingsState, lx: f32, rx: f32, y0: f32, cw: f32) {
    let mut ly = y0;
    let mut ry = y0;
    let pal = st.pal;

    section_title(p, &pal, t("独立格子列表"), lx, &mut ly, cw);
    let pins: Vec<BoxSpec> = st.cfg.pin_boxes().into_iter().cloned().collect();
    if pins.is_empty() {
        p.draw_text(t("还没有独立格子，点下方「新建格子」添加"), lx, ly, cw, 24.0, 11.5, FontWeight::Normal, pal.text_sub, TextAlign::Left, true, false);
        ly += 30.0;
    } else {
        for (i, pb) in pins.iter().enumerate() {
            let rc = RectF::new(lx, ly, cw, 26.0);
            if i == st.sel_pin_box_idx {
                p.fill_rounded_rect(rc.x, rc.y, rc.w, rc.h, 5.0, pal.accent.with_alpha(45));
            } else {
                p.fill_rounded_rect(rc.x, rc.y, rc.w, rc.h, 5.0, pal.panel_sub);
            }
            let cnt = pb.pins.as_ref().map(|v| v.len()).unwrap_or(0);
            p.draw_text(&format!("{} · {} {}", pb.name, cnt, t("项")), rc.x + 8.0, rc.y, rc.w - 16.0, 26.0, 11.5, FontWeight::Normal, pal.text, TextAlign::Left, true, false);
            st.hits.push((HitControl::Click(format!("pin_sel_{}", i)), rc));
            ly += 30.0;
        }
    }
    button_rect(p, st, "pin_new", t("新建格子"), true, lx, ly + 4.0, 84.0, 28.0);
    button_rect(p, st, "pin_del", t("移除"), false, lx + 90.0, ly + 4.0, 62.0, 28.0);
    button_rect(p, st, "pin_up", t("↑ 上移"), false, lx + 158.0, ly + 4.0, 64.0, 28.0);
    button_rect(p, st, "pin_down", t("↓ 下移"), false, lx + 228.0, ly + 4.0, 64.0, 28.0);

    section_title(p, &pal, t("格子里的文件 / 文件夹"), rx, &mut ry, cw);
    if let Some(pb) = pins.get(st.sel_pin_box_idx) {
        let items = pb.pins.as_deref().unwrap_or(&[]);
        for (ii, pstr) in items.iter().take(10).enumerate() {
            let irc = RectF::new(rx, ry, cw, 22.0);
            if ii == st.sel_pin_item_idx {
                p.fill_rounded_rect(irc.x, irc.y, irc.w, irc.h, 4.0, pal.accent.with_alpha(38));
            }
            p.draw_text(pstr, irc.x + 6.0, irc.y, irc.w - 12.0, 22.0, 11.0, FontWeight::Normal, pal.text_body, TextAlign::Left, true, false);
            st.hits.push((HitControl::Click(format!("pin_item_{}", ii)), irc));
            ry += 23.0;
        }
        ry += 8.0;
        button_rect(p, st, "pin_add_files", t("添加文件…"), true, rx, ry, 88.0, 28.0);
        button_rect(p, st, "pin_add_folder", t("添加文件夹…"), false, rx + 94.0, ry, 96.0, 28.0);
        button_rect(p, st, "pin_del_item", t("移除选中"), false, rx + 196.0, ry, 76.0, 28.0);
        button_rect(p, st, "pin_clear", t("清空"), false, rx + 278.0, ry, 54.0, 28.0);
        ry += 38.0;
        let view_mode = st.cfg.box_view_mode(&pb.id);
        p.draw_text(tr("查看方式：", "View Mode:"), rx, ry, 76.0, 26.0, 11.5, FontWeight::Normal, pal.text_sub, TextAlign::Left, true, false);
        let btn_w = ((cw - 90.0) / 3.0).max(58.0);
        button_rect(p, st, "pin_view_tiles", tr("平铺", "Tiles"), view_mode == do_core::config::BoxViewMode::Tiles, rx + 78.0, ry, btn_w, 26.0);
        button_rect(p, st, "pin_view_preview", tr("图片预览", "Preview"), view_mode == do_core::config::BoxViewMode::Preview, rx + 84.0 + btn_w, ry, btn_w, 26.0);
        button_rect(p, st, "pin_view_details", tr("详细信息", "Details"), view_mode == do_core::config::BoxViewMode::Details, rx + 90.0 + btn_w * 2.0, ry, btn_w, 26.0);
        ry += 32.0;
    }
    st.content_bottom_y = st.content_bottom_y.max(ly.max(ry) + st.scroll_y + 18.0);
}

fn draw_tab_notes(p: &Painter, st: &mut SettingsState, lx: f32, _rx: f32, y0: f32, cw: f32) {
    let mut ly = y0;
    let pal = st.pal;

    section_title(p, &pal, t("密码与指纹（AES-256-GCM）"), lx, &mut ly, cw);
    let has_pwd = note_store::has_password();
    let state_txt = if !has_pwd {
        t("当前未加密（明文 notes.json）")
    } else if note_store::is_unlocked() {
        t("已加密（当前已解锁）")
    } else {
        t("已加密（当前已锁定）")
    };
    p.draw_text(state_txt, lx, ly, cw, 22.0, 11.5, FontWeight::SemiBold, pal.text, TextAlign::Left, true, false);
    ly += 26.0;
    if !has_pwd {
        button_rect(p, st, "n_set_pwd", t("设置密码…"), true, lx, ly, 110.0, 28.0);
    } else {
        button_rect(p, st, "n_chg_pwd", t("修改密码…"), false, lx, ly, 92.0, 28.0);
        button_rect(p, st, "n_rm_pwd", t("移除密码…"), false, lx + 98.0, ly, 92.0, 28.0);
        button_rect(p, st, "n_lock_now", t("立即锁定"), true, lx + 196.0, ly, 86.0, 28.0);
    }
    ly += 36.0;
    checkbox_row(p, st, "n_hello", t("允许用指纹 / Windows Hello 解锁"), st.cfg.notes.allow_hello, lx, &mut ly, cw);
    button_rect(p, st, "n_autolock", &format!("{} {} {}", t("闲置自动锁定："), st.cfg.notes.auto_lock_minutes, t("分钟（0=关）")), false, lx, ly, 230.0, 26.0);
    ly += 34.0;

    section_title(p, &pal, t("外观与数量"), lx, &mut ly, cw);
    for (i, &hex) in note_store::COLORS.iter().enumerate() {
        let rc = RectF::new(lx + (i as f32) * 32.0, ly, 24.0, 24.0);
        let col = Rgba::from_hex(hex).unwrap_or(Rgba::rgb(255, 243, 176));
        p.fill_rounded_rect(rc.x, rc.y, rc.w, rc.h, 5.0, col);
        if st.cfg.notes.default_color.eq_ignore_ascii_case(hex) {
            p.stroke_rounded_rect(rc.x - 2.0, rc.y - 2.0, rc.w + 4.0, rc.h + 4.0, 6.0, pal.accent, 2.0, false);
        }
        st.hits.push((HitControl::Click(format!("n_col_{}", i)), rc));
    }
    ly += 32.0;
    checkbox_row(p, st, "n_visible", t("在桌面上显示便条"), st.cfg.notes.visible, lx, &mut ly, cw);
    checkbox_row(p, st, "n_edit_on_create", t("新建后立刻打开编辑窗口"), st.cfg.notes.edit_on_create, lx, &mut ly, cw);
    let nm = st.cfg.notes.max_count;
    slider_row(p, st, "note_max", t("桌面最多显示便条张数"), nm as f64, 1.0, 10.0, &format!("{} {}", nm, t("张")), lx, &mut ly, cw);
}

fn start_weather_auto_locate(st: &mut SettingsState) {
    if st.async_busy {
        return;
    }
    st.cfg.weather.auto_locate = true;
    st.async_busy = true;
    st.status_msg = tr("正在通过网络自动定位当前城市…", "Auto-detecting current city…").to_string();
    let q = st.async_results.clone();
    let hwnd_raw = st.hwnd.0 as isize;
    std::thread::spawn(move || {
        let res = match weather::auto_detect_location() {
            Some(loc) => SettingsAsyncResult::WeatherLocate {
                city_code: loc.city_code.clone(),
                city: loc.city.clone(),
                auto_locate: true,
                status: if loc.region.is_empty() {
                    format!(
                        "{}{} ({})",
                        tr("已自动定位：", "Auto-located: "),
                        loc.city,
                        tr("点击「保存」生效", "Click Save to apply")
                    )
                } else {
                    format!(
                        "{}{} · {} ({})",
                        tr("已自动定位：", "Auto-located: "),
                        loc.city,
                        loc.region,
                        tr("点击「保存」生效", "Click Save to apply")
                    )
                },
            },
            None => SettingsAsyncResult::WeatherLocate {
                city_code: String::new(),
                city: String::new(),
                auto_locate: true,
                status: tr(
                    "自动定位失败，请检查网络或点击「搜索并切换城市…」手动指定",
                    "Auto-location failed. Check network or pick a city manually.",
                )
                .to_string(),
            },
        };
        q.lock().push(res);
        unsafe {
            let _ = PostMessageW(HWND(hwnd_raw as *mut _), WM_SETTINGS_ASYNC_DONE, WPARAM(0), LPARAM(0));
        }
    });
}

fn draw_tab_datetime(p: &Painter, st: &mut SettingsState, lx: f32, rx: f32, y0: f32, cw: f32) {
    let mut ly = y0;
    let mut ry = y0;
    let pal = st.pal;

    section_title(p, &pal, t("日期与待办面板"), lx, &mut ly, cw);
    checkbox_row(p, st, "dt_enabled", t("显示日期面板"), st.cfg.datetime.enabled, lx, &mut ly, cw);
    checkbox_row(p, st, "dt_todo_vis", t("显示待办窗口"), st.cfg.todos.panel_visible, lx, &mut ly, cw);
    checkbox_row(p, st, "dt_holiday", t("法定休息日提示（2025-2027 国办表）"), st.cfg.datetime.show_holiday, lx, &mut ly, cw);
    let m_lbl = match st.cfg.datetime.mode.as_str() {
        "week" => t("日期显示方式：周视图 ▾"),
        "month" => t("日期显示方式：月视图 ▾"),
        _ => t("日期显示方式：日视图 ▾"),
    };
    button_rect(p, st, "dt_mode_cycle", m_lbl, false, lx, ly, 196.0, 28.0);
    let wk_lbl = match st.cfg.datetime.week_start.as_str() {
        "monday" => tr("每周起始：周一 ▾", "Week Starts: Mon ▾"),
        "sunday" => tr("每周起始：周日 ▾", "Week Starts: Sun ▾"),
        _ => tr("每周起始：自动 ▾", "Week Starts: Auto ▾"),
    };
    button_rect(p, st, "dt_week_start", wk_lbl, false, lx + 206.0, ly, (cw - 206.0).max(120.0), 28.0);
    ly += 34.0;
    let hr_lbl = match st.cfg.datetime.holiday_region.as_str() {
        "cn" => tr("节假日地区：中国大陆（含调休） ▾", "Holidays: China (with workdays) ▾"),
        "none" => tr("节假日地区：不显示调休角标 ▾", "Holidays: Off ▾"),
        _ => tr("节假日地区：自动（仅中文显示中国调休） ▾", "Holidays: Auto (CN only for Chinese) ▾"),
    };
    button_rect(p, st, "dt_holiday_region", hr_lbl, false, lx, ly, cw, 28.0);
    ly += 36.0;

    let sc = st.cfg.datetime.scale * 100.0;
    let xr = st.cfg.datetime.x_ratio * 100.0;
    let yr = st.cfg.datetime.y_ratio * 100.0;
    slider_row(p, st, "dt_scale", t("面板缩放"), sc, 80.0, 240.0, &format!("{:.0}%", sc), lx, &mut ly, cw);
    slider_row(p, st, "dt_x", t("横向位置"), xr, 0.0, 100.0, &format!("{:.0}%", xr), lx, &mut ly, cw);
    slider_row(p, st, "dt_y", t("纵向位置"), yr, 0.0, 100.0, &format!("{:.0}%", yr), lx, &mut ly, cw);

    section_title(p, &pal, tr("天气与城市（支持地级市与全国县区）", "Weather & Location (Cities & Counties)"), rx, &mut ry, cw);
    checkbox_row(p, st, "w_wea_enabled", t("启用天气数据"), st.cfg.weather.enabled, rx, &mut ry, cw);
    checkbox_row(p, st, "dt_lunar", t("显示农历与节气"), st.cfg.datetime.show_lunar, rx, &mut ry, cw);
    checkbox_row(p, st, "dt_show_wea", t("显示 7 天天气条"), st.cfg.datetime.show_weather, rx, &mut ry, cw);
    ry += 4.0;

    // Current weather location status card
    let card_h = 64.0;
    p.fill_rounded_rect(rx, ry, cw, card_h, 8.0, pal.panel_sub);
    p.stroke_rounded_rect(rx, ry, cw, card_h, 8.0, pal.panel_border, 1.0, false);
    let is_auto = st.cfg.weather.auto_locate;
    let badge_lbl = if is_auto {
        tr("自动定位", "Auto")
    } else {
        tr("手动指定", "Manual")
    };
    let badge_w = if i18n::is_en() { 58.0 } else { 62.0 };
    let badge_bg = if is_auto {
        pal.accent.with_alpha(38)
    } else {
        pal.panel_border.with_alpha(110)
    };
    let badge_fg = if is_auto { pal.accent_text } else { pal.text_body };
    p.fill_rounded_rect(rx + 12.0, ry + 11.0, badge_w, 20.0, 5.0, badge_bg);
    p.draw_text(badge_lbl, rx + 12.0, ry + 11.0, badge_w, 20.0, 10.5, FontWeight::SemiBold, badge_fg, TextAlign::Center, true, false);

    let city_disp = if st.cfg.weather.city.trim().is_empty() {
        tr("自动定位（保存后获取）", "Auto-detect (pending)").to_string()
    } else {
        st.cfg.weather.city.clone()
    };
    let src_tag = if st.cfg.weather.city_code.starts_with("geo:") {
        tr("县区/全球", "County/Geo")
    } else if st.cfg.weather.city_code.is_empty() {
        tr("待定位", "Pending")
    } else {
        st.cfg.weather.city_code.as_str()
    };
    let tag_w = 78.0;
    p.draw_text(
        &city_disp,
        rx + 20.0 + badge_w,
        ry + 9.0,
        (cw - badge_w - tag_w - 32.0).max(80.0),
        24.0,
        13.5,
        FontWeight::SemiBold,
        pal.text,
        TextAlign::Left,
        true,
        false,
    );
    p.draw_text(src_tag, rx + cw - tag_w - 12.0, ry + 11.0, tag_w, 20.0, 10.0, FontWeight::Normal, pal.text_sub, TextAlign::Right, true, false);

    let guide_txt = if is_auto {
        tr(
            "默认按网络自动定位；如需更换其他城市，请点击下方「搜索并切换城市」",
            "Uses network auto-location. Click Search & Switch City below to override.",
        )
    } else {
        tr(
            "已固定为当前城市；可随时搜索切换，或点击「切换为自动定位」恢复",
            "Pinned manually. Search to switch or restore auto-location anytime.",
        )
    };
    p.draw_text(guide_txt, rx + 12.0, ry + 38.0, cw - 24.0, 18.0, 10.5, FontWeight::Normal, pal.text_sub, TextAlign::Left, true, false);
    ry += card_h + 10.0;

    // Prominent search + auto-locate action buttons
    let btn_gap = 8.0;
    let search_w = ((cw - btn_gap) * 0.58).round();
    let auto_w = cw - btn_gap - search_w;
    button_rect(
        p,
        st,
        "w_city_search",
        tr("搜索并切换城市…", "Search & Switch City…"),
        true,
        rx,
        ry,
        search_w,
        30.0,
    );
    let auto_lbl = if st.async_busy && st.status_msg.contains("定位") {
        tr("定位中…", "Locating…")
    } else if is_auto {
        tr("重新自动定位", "Re-locate Now")
    } else {
        tr("切换为自动定位", "Use Auto-Locate")
    };
    button_rect(p, st, "w_auto_locate", auto_lbl, false, rx + search_w + btn_gap, ry, auto_w, 30.0);
    ry += 40.0;

    let refresh_w = ((cw - btn_gap) * 0.60).round();
    let unit_w = cw - btn_gap - refresh_w;
    button_rect(
        p,
        st,
        "w_refresh_cycle",
        &format!("{}{} {} ▾", t("天气预报更新间隔："), st.cfg.weather.refresh_hours as i32, t("小时")),
        false,
        rx,
        ry,
        refresh_w,
        28.0,
    );
    let unit_lbl = if st.cfg.weather.temp_unit.eq_ignore_ascii_case("F") {
        tr("温度单位：°F ▾", "Temp Unit: °F ▾")
    } else {
        tr("温度单位：°C ▾", "Temp Unit: °C ▾")
    };
    button_rect(p, st, "w_temp_unit", unit_lbl, false, rx + refresh_w + btn_gap, ry, unit_w, 28.0);
}

fn draw_tab_monitor(p: &Painter, st: &mut SettingsState, lx: f32, rx: f32, y0: f32, cw: f32) {
    let mut ly = y0;
    let mut ry = y0;
    let pal = st.pal;

    section_title(p, &pal, t("资源监控模块（按需懒加载）"), lx, &mut ly, cw);
    checkbox_row(p, st, "m_enabled", t("在桌面上显示监控面板"), st.cfg.monitor.enabled, lx, &mut ly, cw);
    checkbox_row(p, st, "m_clock", t("时钟（时分秒 + 日期）"), st.cfg.monitor.group_enabled(do_core::config::MonitorGroup::Clock), lx, &mut ly, cw);
    checkbox_row(p, st, "m_cpu", t("处理器（负载环 + 温度 / 频率 / 风扇 / 功耗）"), st.cfg.monitor.group_enabled(do_core::config::MonitorGroup::Cpu), lx, &mut ly, cw);
    checkbox_row(p, st, "m_gpu", t("显卡（NVML / DXGI 温度 / 负载 / 显存 / 风扇）"), st.cfg.monitor.group_enabled(do_core::config::MonitorGroup::Gpu), lx, &mut ly, cw);
    checkbox_row(p, st, "m_mem", t("内存（已用 / 总量）"), st.cfg.monitor.group_enabled(do_core::config::MonitorGroup::Memory), lx, &mut ly, cw);
    checkbox_row(p, st, "m_net", t("网络（实时速率 + 60 秒曲线）"), st.cfg.monitor.group_enabled(do_core::config::MonitorGroup::Net), lx, &mut ly, cw);
    checkbox_row(p, st, "m_disk", tr("磁盘与存储（读写速率 / 空间占用）", "Disk & Storage (R/W Speed / Space)"), st.cfg.monitor.group_enabled(do_core::config::MonitorGroup::Disk), lx, &mut ly, cw);
    checkbox_row(p, st, "m_sys", tr("电源与系统（电池 / 运行时间 / 进程数）", "Power & System (Battery / Uptime / Procs)"), st.cfg.monitor.group_enabled(do_core::config::MonitorGroup::System), lx, &mut ly, cw);

    ly += 6.0;
    let enabled_cnt = st.cfg.monitor.enabled_metric_count();
    let total_cnt = do_core::config::MONITOR_METRICS.len();
    let layout_lbl = if st.cfg.monitor.columns == 2 {
        tr("双列紧凑", "2 Columns")
    } else {
        tr("单列纵向", "1 Column")
    };
    p.draw_text(
        &format!(
            "{} {}/{} {}  ·  {} {}",
            tr("已选指标：", "Metrics:"),
            enabled_cnt,
            total_cnt,
            tr("项（当前为默认或自定义配置）", "enabled"),
            tr("排列：", "Layout:"),
            layout_lbl
        ),
        lx,
        ly,
        cw,
        20.0,
        11.0,
        FontWeight::Normal,
        pal.text_sub,
        TextAlign::Left,
        true,
        false,
    );
    ly += 24.0;
    button_rect(
        p,
        st,
        "m_customize",
        tr("自定义显示内容、样式与排列…", "Customize Metrics, Styles & Layout…"),
        true,
        lx,
        ly,
        250.0,
        30.0,
    );
    button_rect(
        p,
        st,
        "m_reset_default",
        tr("恢复默认显示", "Reset Defaults"),
        false,
        lx + 260.0,
        ly,
        114.0,
        30.0,
    );

    section_title(p, &pal, t("缩放、位置与提权传感器"), rx, &mut ry, cw);
    let sc = st.cfg.monitor.scale * 100.0;
    let op = st.cfg.monitor.opacity;
    let xr = st.cfg.monitor.x_ratio * 100.0;
    let yr = st.cfg.monitor.y_ratio * 100.0;
    slider_row(p, st, "mon_scale", t("整体缩放"), sc, 70.0, 240.0, &format!("{:.0}%", sc), rx, &mut ry, cw);
    slider_row(p, st, "mon_op", t("底板浓度"), op as f64, 0.0, 100.0, &format!("{}%", op), rx, &mut ry, cw);
    slider_row(p, st, "mon_x", t("横向位置"), xr, 0.0, 100.0, &format!("{:.0}%", xr), rx, &mut ry, cw);
    slider_row(p, st, "mon_y", t("纵向位置"), yr, 0.0, 100.0, &format!("{:.0}%", yr), rx, &mut ry, cw);
    ry += 4.0;
    button_rect(
        p,
        st,
        "m_col_cycle",
        &format!(
            "{}{} ▾",
            tr("面板排列方式：", "Panel Arrangement: "),
            layout_lbl
        ),
        false,
        rx,
        ry,
        240.0,
        28.0,
    );
    ry += 36.0;
    let has_task = ntp::query_sensor_task();
    button_rect(
        p,
        st,
        "m_sensor_task",
        if has_task { t("停止传感器提权自启任务") } else { t("启用传感器随系统提权启动") },
        false,
        rx,
        ry,
        240.0,
        28.0,
    );
}

fn draw_tab_hotkeys(p: &Painter, st: &mut SettingsState, lx: f32, rx: f32, y0: f32, cw: f32) {
    let mut ly = y0;
    let mut ry = y0;
    let pal = st.pal;

    section_title(p, &pal, t("全局快捷键"), lx, &mut ly, cw);
    hotkey_row(p, st, "hk_toggle", t("显示 / 隐藏桌面格子"), lx, &mut ly, cw);
    hotkey_row(p, st, "hk_organize", t("立即整理一次"), lx, &mut ly, cw);
    hotkey_row(p, st, "hk_newnote", t("新建便条"), lx, &mut ly, cw);
    hotkey_row(p, st, "hk_newbox", t("新建一个格子"), lx, &mut ly, cw);
    ly += 8.0;
    button_rect(p, st, "hk_check_all", t("检测全部快捷键冲突"), true, lx, ly, 168.0, 28.0);

    section_title(p, &pal, t("使用说明与冲突排查"), rx, &mut ry, cw);
    p.draw_text(
        t("• 点击任意热键框后直接按下新的组合键即可录制（支持 Ctrl/Alt/Shift/Win + 字母/数字/功能键）。\n• 按 Backspace 或 Delete 可清空热键。\n• 截图热键请在「截图设置」页修改，搜索热键在「搜索」页，粘贴板热键在「粘贴板」页。\n• 点击「找出占用者」会主动观察前台与窗口变化定位占用该热键的软件。"),
        rx,
        ry,
        cw,
        150.0,
        11.5,
        FontWeight::Normal,
        pal.text_body,
        TextAlign::Left,
        false,
        true,
    );
    ry += 156.0;
    for (lbl, msg) in st.hotkey_conflicts.iter() {
        let line = format!("{}：{}", lbl, msg);
        let is_bad = msg.contains("已被占用") || msg.contains("冲突") || msg.contains("无效") || msg.contains("Occupied");
        let col = if is_bad { Rgba::rgb(0xDC, 0x26, 0x26) } else { pal.text_sub };
        let (_, th) = crate::d2d::measure_text(&line, 11.0, FontWeight::Normal, cw);
        let h = th.max(18.0) + 4.0;
        p.draw_text(&line, rx, ry, cw, h, 11.0, FontWeight::Normal, col, TextAlign::Left, false, true);
        ry += h + 2.0;
    }
    st.content_bottom_y = st.content_bottom_y.max(ly.max(ry) + st.scroll_y + 18.0);
}

fn draw_tab_search(p: &Painter, st: &mut SettingsState, lx: f32, rx: f32, y0: f32, cw: f32) {
    let mut ly = y0;
    let mut ry = y0;
    let pal = st.pal;

    section_title(p, &pal, t("内置全能极速搜索（零依赖）"), lx, &mut ly, cw);
    checkbox_row(p, st, "sr_enabled", t("启用快速搜索功能"), st.cfg.search.enabled, lx, &mut ly, cw);
    checkbox_row(p, st, "sr_dctrl", t("双击 Ctrl 唤起 / 收起搜索框"), st.cfg.search.double_ctrl, lx, &mut ly, cw);
    checkbox_row(p, st, "sr_drives", t("启用磁盘索引"), st.cfg.search.index_drives, lx, &mut ly, cw);
    checkbox_row(p, st, "sr_removable", t("包含 U 盘和外接移动硬盘（默认关闭）"), st.cfg.search.include_removable, lx, &mut ly, cw);

    // Dynamic drive checkboxes
    let mut dx = lx;
    for drv in st.drives.clone() {
        let checked = !st.cfg.search.custom_drives
            || st.cfg.search.selected_drives.iter().any(|s| s.eq_ignore_ascii_case(&drv.letter));
        let dw = 135.0;
        if dx + dw > lx + cw {
            dx = lx;
            ly += 26.0;
        }
        let mut tmp_y = ly;
        checkbox_row(p, st, &format!("sr_drv_{}", drv.letter), &i18n::translate_runtime_msg(&drv.display_text), checked, dx, &mut tmp_y, dw);
        dx += dw + 4.0;
    }
    ly += 34.0;

    p.draw_text(&format!("{}{}", t("索引状态："), i18n::translate_runtime_msg(&FastSearchEngine::instance().status_text())), lx, ly, cw, 20.0, 11.5, FontWeight::SemiBold, pal.accent_text, TextAlign::Left, true, false);
    ly += 22.0;
    if !st.drives_refreshed_note.is_empty() {
        p.draw_text(&st.drives_refreshed_note, lx, ly, cw, 18.0, 11.0, FontWeight::SemiBold, pal.accent_text, TextAlign::Left, true, false);
        ly += 20.0;
    }
    button_rect(p, st, "sr_rebuild", t("立即重建索引"), true, lx, ly, 114.0, 26.0);
    button_rect(p, st, "sr_refresh_drives", t("刷新磁盘"), false, lx + 122.0, ly, 102.0, 26.0);
    button_rect(p, st, "sr_edit_aliases", t("应用别名…"), false, lx + 232.0, ly, 96.0, 26.0);
    ly += 32.0;

    let cap_val = st.cfg.search.max_index_items.clamp(200_000, 10_000_000);
    let cap_lbl = if do_core::i18n::is_en() {
        format!("Max Index Capacity: {:.1}M items  ▾", (cap_val as f64) / 1_000_000.0)
    } else {
        format!("索引条数上限：{} 万条  ▾", cap_val / 10_000)
    };
    button_rect(p, st, "sr_max_items", &cap_lbl, false, lx, ly, cw.min(280.0), 26.0);
    ly += 34.0;

    // Direct visual list: Exclude Dirs
    let excl_total = st.cfg.search.exclude_dirs.len();
    let excl_vis = 5usize;
    st.sr_excl_scroll = st.sr_excl_scroll.min(excl_total.saturating_sub(excl_vis));
    let excl_range_txt = if excl_total > excl_vis {
        format!("{} ({} · {}-{})", t("已排除目录"), excl_total, st.sr_excl_scroll + 1, (st.sr_excl_scroll + excl_vis).min(excl_total))
    } else {
        format!("{} ({})", t("已排除目录"), excl_total)
    };
    p.draw_text(&excl_range_txt, lx, ly, cw - 208.0, 22.0, 11.5, FontWeight::SemiBold, pal.text, TextAlign::Left, true, false);
    button_rect(p, st, "sr_add_excl", t("+ 选目录"), false, lx + cw - 206.0, ly, 72.0, 22.0);
    button_rect(p, st, "sr_add_excl_kw", t("+ 输名称"), false, lx + cw - 130.0, ly, 72.0, 22.0);
    button_rect(p, st, "sr_excl_up", "▲", false, lx + cw - 54.0, ly, 25.0, 22.0);
    button_rect(p, st, "sr_excl_dn", "▼", false, lx + cw - 26.0, ly, 26.0, 22.0);
    ly += 26.0;

    let excl_box_h = 114.0;
    p.fill_rounded_rect(lx, ly, cw, excl_box_h, 6.0, pal.panel_sub);
    p.stroke_rounded_rect(lx, ly, cw, excl_box_h, 6.0, pal.panel_border, 1.0, false);
    if excl_total == 0 {
        p.draw_text(t("暂无排除目录（点击右上角“+ 选目录”或“+ 输名称”添加）"), lx + 10.0, ly + 8.0, cw - 20.0, 22.0, 11.0, FontWeight::Normal, pal.text_sub, TextAlign::Left, true, false);
    } else {
        for (slot, (idx, item)) in st.cfg.search.exclude_dirs.clone().into_iter().enumerate().skip(st.sr_excl_scroll).take(excl_vis).enumerate() {
            let row_y = ly + 4.0 + (slot as f32) * 21.5;
            p.draw_text(&item, lx + 8.0, row_y, cw - 40.0, 20.0, 11.0, FontWeight::Normal, pal.text_body, TextAlign::Left, true, false);
            let del_rc = RectF::new(lx + cw - 28.0, row_y + 1.0, 20.0, 18.0);
            p.fill_rounded_rect(del_rc.x, del_rc.y, del_rc.w, del_rc.h, 4.0, Rgba::argb(26, 220, 60, 60));
            p.draw_text("×", del_rc.x, del_rc.y, del_rc.w, del_rc.h, 11.5, FontWeight::Bold, Rgba::rgb(210, 60, 60), TextAlign::Center, true, false);
            st.hits.push((HitControl::Click(format!("sr_del_excl_{}", idx)), del_rc));
        }
    }
    ly += excl_box_h + 10.0;

    // Direct visual list: Extra Dirs & Portable App Dirs switcher
    let extra_n = st.cfg.search.extra_dirs.len();
    let port_n = st.cfg.search.portable_app_dirs.len();
    button_rect(p, st, "sr_sub_extra", &format!("{} ({})", t("额外目录"), extra_n), st.sr_sub_tab == 0, lx, ly, 102.0, 22.0);
    button_rect(p, st, "sr_sub_port", &format!("{} ({})", t("便携目录"), port_n), st.sr_sub_tab == 1, lx + 108.0, ly, 102.0, 22.0);
    button_rect(p, st, "sr_add_sub", t("+ 选目录"), false, lx + cw - 130.0, ly, 72.0, 22.0);
    button_rect(p, st, "sr_sub_up", "▲", false, lx + cw - 54.0, ly, 25.0, 22.0);
    button_rect(p, st, "sr_sub_dn", "▼", false, lx + cw - 26.0, ly, 26.0, 22.0);
    ly += 26.0;

    let sub_box_h = 70.0;
    p.fill_rounded_rect(lx, ly, cw, sub_box_h, 6.0, pal.panel_sub);
    p.stroke_rounded_rect(lx, ly, cw, sub_box_h, 6.0, pal.panel_border, 1.0, false);
    let (sub_items, del_prefix) = if st.sr_sub_tab == 0 {
        (st.cfg.search.extra_dirs.clone(), "sr_del_extra_")
    } else {
        (st.cfg.search.portable_app_dirs.clone(), "sr_del_port_")
    };
    let sub_vis = 3usize;
    st.sr_sub_scroll = st.sr_sub_scroll.min(sub_items.len().saturating_sub(sub_vis));
    if sub_items.is_empty() {
        let hint = if st.sr_sub_tab == 0 {
            t("暂无额外索引目录（用于补充索引未自动包含的特定文件夹）")
        } else {
            t("暂无便携目录（添加绿色免安装软件文件夹，搜索“应用”可直接启动）")
        };
        p.draw_text(hint, lx + 8.0, ly + 8.0, cw - 16.0, 44.0, 10.5, FontWeight::Normal, pal.text_sub, TextAlign::Left, false, true);
    } else {
        for (slot, (idx, item)) in sub_items.into_iter().enumerate().skip(st.sr_sub_scroll).take(sub_vis).enumerate() {
            let row_y = ly + 4.0 + (slot as f32) * 21.0;
            p.draw_text(&item, lx + 8.0, row_y, cw - 40.0, 20.0, 11.0, FontWeight::Normal, pal.text_body, TextAlign::Left, true, false);
            let del_rc = RectF::new(lx + cw - 28.0, row_y + 1.0, 20.0, 18.0);
            p.fill_rounded_rect(del_rc.x, del_rc.y, del_rc.w, del_rc.h, 4.0, Rgba::argb(26, 220, 60, 60));
            p.draw_text("×", del_rc.x, del_rc.y, del_rc.w, del_rc.h, 11.5, FontWeight::Bold, Rgba::rgb(210, 60, 60), TextAlign::Center, true, false);
            st.hits.push((HitControl::Click(format!("{}{}", del_prefix, idx)), del_rc));
        }
    }

    section_title(p, &pal, t("窗口与过滤规则"), rx, &mut ry, cw);
    checkbox_row(p, st, "sr_outside", t("点浮窗外面自动关闭"), st.cfg.search.close_on_outside_click, rx, &mut ry, cw);
    if let Some(ql_exe) = crate::search_window::resolve_quicklook_exe(&st.cfg.search.quicklook_dir) {
        let ql_running = do_core::native::is_quicklook_running();
        checkbox_row(
            p,
            st,
            "sr_quicklook",
            t("空格键使用 QuickLook 并排预览（未运行则自启）"),
            st.cfg.search.use_quicklook,
            rx,
            &mut ry,
            cw,
        );
        let state_txt = if ql_running { t("运行中") } else { t("未运行·将自动启动") };
        let has_manual = !st.cfg.search.quicklook_dir.is_empty();
        let info_w = if has_manual { cw - 140.0 } else { cw - 86.0 };
        p.draw_text(
            &format!("{} · {}", state_txt, ql_exe.to_string_lossy()),
            rx + 22.0,
            ry,
            info_w.max(120.0),
            20.0,
            10.5,
            FontWeight::Normal,
            pal.text_sub,
            TextAlign::Left,
            true,
            false,
        );
        button_rect(p, st, "sr_ql_dir", t("改目录…"), false, rx + cw - if has_manual { 134.0 } else { 78.0 }, ry - 2.0, 74.0, 22.0);
        if has_manual {
            button_rect(p, st, "sr_ql_dir_clear", t("清除"), false, rx + cw - 54.0, ry - 2.0, 50.0, 22.0);
        }
        ry += 26.0;
    } else {
        p.draw_text(
            t("未在系统中搜索到 QuickLook（若已安装绿色版可手动指定目录）"),
            rx,
            ry,
            cw - 94.0,
            22.0,
            10.5,
            FontWeight::Normal,
            pal.text_sub,
            TextAlign::Left,
            true,
            false,
        );
        button_rect(p, st, "sr_ql_dir", t("指定目录…"), false, rx + cw - 88.0, ry - 1.0, 84.0, 22.0);
        ry += 26.0;
    }
    hotkey_row(p, st, "hk_search", t("备用全局快捷键"), rx, &mut ry, cw);

    // Direct visual list: Skipped extensions as removable chips
    let exts = st.cfg.search.skip_exts.clone();
    let mut chip_rows: Vec<Vec<(usize, String, f32)>> = vec![Vec::new()];
    let mut cx_acc = 0.0f32;
    let max_row_w = cw - 14.0;
    for (idx, ext) in exts.iter().enumerate() {
        let chip_w = ((ext.chars().count() as f32) * 7.2 + 28.0).clamp(46.0, 140.0);
        if !chip_rows.last().unwrap().is_empty() && cx_acc + chip_w > max_row_w {
            chip_rows.push(Vec::new());
            cx_acc = 0.0;
        }
        chip_rows.last_mut().unwrap().push((idx, ext.clone(), chip_w));
        cx_acc += chip_w + 5.0;
    }
    let ext_vis_rows = 3usize;
    let total_ext_rows = chip_rows.len();
    st.sr_ext_scroll = st.sr_ext_scroll.min(total_ext_rows.saturating_sub(ext_vis_rows));
    let ext_hdr = if total_ext_rows > ext_vis_rows {
        format!("{} ({} · {}-{})", t("已跳过后缀"), exts.len(), st.sr_ext_scroll + 1, (st.sr_ext_scroll + ext_vis_rows).min(total_ext_rows))
    } else {
        format!("{} ({})", t("已跳过后缀（点标签可移除）"), exts.len())
    };
    p.draw_text(&ext_hdr, rx, ry, cw - 140.0, 22.0, 11.5, FontWeight::SemiBold, pal.text, TextAlign::Left, true, false);
    button_rect(p, st, "sr_add_ext", t("+ 添加后缀"), false, rx + cw - 138.0, ry, 80.0, 22.0);
    button_rect(p, st, "sr_ext_up", "▲", false, rx + cw - 54.0, ry, 25.0, 22.0);
    button_rect(p, st, "sr_ext_dn", "▼", false, rx + cw - 26.0, ry, 26.0, 22.0);
    ry += 26.0;

    let ext_box_h = 80.0;
    p.fill_rounded_rect(rx, ry, cw, ext_box_h, 6.0, pal.panel_sub);
    p.stroke_rounded_rect(rx, ry, cw, ext_box_h, 6.0, pal.panel_border, 1.0, false);
    if exts.is_empty() {
        p.draw_text(t("未设置跳过后缀（索引所有扩展名；可勾选下方预设或点 + 添加）"), rx + 10.0, ry + 10.0, cw - 20.0, 22.0, 11.0, FontWeight::Normal, pal.text_sub, TextAlign::Left, true, false);
    } else {
        for (slot, row_chips) in chip_rows.iter().skip(st.sr_ext_scroll).take(ext_vis_rows).enumerate() {
            let mut tx = rx + 7.0;
            let cy = ry + 6.0 + (slot as f32) * 24.0;
            for (idx, ext, chip_w) in row_chips {
                let chip_rc = RectF::new(tx, cy, *chip_w, 20.0);
                p.fill_rounded_rect(chip_rc.x, chip_rc.y, chip_rc.w, chip_rc.h, 10.0, pal.accent.with_alpha(26));
                p.stroke_rounded_rect(chip_rc.x, chip_rc.y, chip_rc.w, chip_rc.h, 10.0, pal.accent.with_alpha(95), 1.0, false);
                p.draw_text(&format!("{} ×", ext), chip_rc.x + 2.0, chip_rc.y, chip_rc.w - 4.0, chip_rc.h, 10.5, FontWeight::Normal, pal.accent_text, TextAlign::Center, true, false);
                st.hits.push((HitControl::Click(format!("sr_del_ext_{}", idx)), chip_rc));
                tx += *chip_w + 5.0;
            }
        }
    }
    ry += ext_box_h + 10.0;

    p.draw_text(t("常用跳过类型（一键勾选 / 取消，实时同步上方列表）："), rx, ry, cw, 20.0, 11.5, FontWeight::Normal, pal.text_body, TextAlign::Left, true, false);
    ry += 22.0;
    for (i, &(label, exts)) in SKIP_EXT_PRESETS.iter().enumerate() {
        let on = exts.iter().all(|e| st.cfg.search.skip_exts.iter().any(|x| x.eq_ignore_ascii_case(e)));
        checkbox_row(p, st, &format!("sr_extp_{}", i), &format!("{} ({})", t(label), exts.join(" ")), on, rx, &mut ry, cw);
    }
    ry += 4.0;
    p.draw_text(t("跳过常见噪音文件名："), rx, ry, cw, 20.0, 11.5, FontWeight::Normal, pal.text_body, TextAlign::Left, true, false);
    ry += 24.0;
    let mut nx = rx;
    for (i, &pat) in SKIP_NAME_PRESETS.iter().enumerate() {
        let on = st.cfg.search.skip_names.iter().any(|x| x.eq_ignore_ascii_case(pat));
        let mut ty = ry;
        checkbox_row(p, st, &format!("sr_namep_{}", i), pat, on, nx, &mut ty, 102.0);
        nx += 104.0;
    }
}

fn draw_tab_ntp(p: &Painter, st: &mut SettingsState, lx: f32, rx: f32, y0: f32, cw: f32) {
    let mut ly = y0;
    let mut ry = y0;
    let pal = st.pal;

    section_title(p, &pal, t("自动对时与后台任务"), lx, &mut ly, cw);
    checkbox_row(p, st, "ntp_enabled", t("启用 NTP 对时"), st.cfg.ntp.enabled, lx, &mut ly, cw);
    checkbox_row(p, st, "ntp_auto", t("后台自动对时（SYSTEM 计划任务）"), st.cfg.ntp.auto_sync, lx, &mut ly, cw);
    button_rect(p, st, "ntp_interval", &format!("{} {} {} ▾", t("对时间隔：每"), st.cfg.ntp.interval_hours, t("小时")), false, lx, ly, 180.0, 28.0);
    ly += 36.0;

    let tstat = ntp::query_ntp_task(st.cfg.ntp.task_registered, st.cfg.ntp.task_hours, &st.cfg.ntp.task_exe);
    p.draw_text(
        &format!(
            "{}{}",
            t("计划任务状态："),
            if tstat.exists {
                format!("{} {} {}", t("已启用（每"), tstat.interval_hours, t("小时）"))
            } else {
                t("未注册").to_string()
            }
        ),
        lx,
        ly,
        cw,
        20.0,
        11.5,
        FontWeight::SemiBold,
        pal.text,
        TextAlign::Left,
        true,
        false,
    );
    ly += 24.0;
    button_rect(p, st, "ntp_reg_task", t("启用/更新后台对时"), true, lx, ly, 146.0, 28.0);
    button_rect(p, st, "ntp_del_task", t("停止后台任务"), false, lx + 154.0, ly, 116.0, 28.0);
    ly += 38.0;

    section_title(p, &pal, t("最近对时记录"), lx, &mut ly, cw);
    for rec in st.cfg.ntp.records.iter().rev().take(6) {
        let line = format!("{} · {} · {}", rec.time, rec.server, i18n::translate_runtime_msg(&rec.detail));
        p.draw_text(&line, lx, ly, cw, 20.0, 10.5, FontWeight::Normal, pal.text_sub, TextAlign::Left, true, false);
        ly += 22.0;
    }

    section_title(p, &pal, t("服务器与测速"), rx, &mut ry, cw);
    button_rect(p, st, "ntp_speed", t("测速（含内网侦测）"), false, rx, ry, 156.0, 28.0);
    button_rect(p, st, "ntp_sync_now", t("立即对时"), true, rx + 164.0, ry, 92.0, 28.0);
    button_rect(p, st, "ntp_add_custom", t("+ 自定义"), false, rx + 264.0, ry, 84.0, 28.0);
    ry += 36.0;
    checkbox_row(p, st, "ntp_lan_det", t("自动侦测内网 NTP 服务器"), st.cfg.ntp.lan_detect, rx, &mut ry, cw);

    for &srv in ntp::BUILTIN_SERVERS {
        let rtt = st
            .ntp_speed_results
            .iter()
            .find(|(s, _)| s == srv)
            .map(|(_, r)| r.as_str())
            .unwrap_or("—");
        p.draw_text(&format!("{}   [{}]", srv, rtt), rx, ry, cw, 20.0, 11.0, FontWeight::Normal, pal.text_body, TextAlign::Left, true, false);
        ry += 22.0;
    }
    for srv in &st.cfg.ntp.servers {
        if ntp::BUILTIN_SERVERS.iter().any(|b| b.eq_ignore_ascii_case(srv)) {
            continue;
        }
        let rtt = st
            .ntp_speed_results
            .iter()
            .find(|(s, _)| s == srv)
            .map(|(_, r)| r.as_str())
            .unwrap_or("—");
        p.draw_text(&format!("{} ({})   [{}]", srv, t("自定义"), rtt), rx, ry, cw, 20.0, 11.0, FontWeight::Normal, pal.text_body, TextAlign::Left, true, false);
        ry += 22.0;
    }
    if !st.ntp_lan_results.is_empty() {
        ry += 6.0;
        p.draw_text(t("内网发现的 NTP 服务器（点击固定优先使用）："), rx, ry, cw, 20.0, 11.0, FontWeight::SemiBold, pal.accent_text, TextAlign::Left, true, false);
        ry += 22.0;
        for (i, srv) in st.ntp_lan_results.clone().iter().take(4).enumerate() {
            let pinned = st.cfg.ntp.lan_pinned == *srv;
            let rc = RectF::new(rx, ry, cw, 22.0);
            if pinned {
                p.fill_rounded_rect(rc.x, rc.y, rc.w, rc.h, 4.0, pal.accent.with_alpha(45));
            }
            let rtt = st
                .ntp_speed_results
                .iter()
                .find(|(s, _)| s == srv)
                .map(|(_, r)| r.as_str())
                .unwrap_or("—");
            p.draw_text(
                &format!("{} {}   [{}]", if pinned { "📌" } else { "•" }, srv, rtt),
                rc.x + 6.0,
                rc.y,
                rc.w - 12.0,
                22.0,
                11.0,
                FontWeight::Normal,
                pal.text_body,
                TextAlign::Left,
                true,
                false,
            );
            st.hits.push((HitControl::Click(format!("ntp_pin_lan_{}", i)), rc));
            ry += 24.0;
        }
    }
}

fn format_ntp_probe(r: &ntp::NtpQueryResult) -> String {
    if !r.ok {
        return t("超时").to_string();
    }
    let level = match r.stratum {
        1 => t("一级主时钟"),
        2 => t("二级"),
        3 => t("三级"),
        4..=15 => t("多级"),
        _ => t("未同步"),
    };
    format!("{} ms · S{} ({})", r.rtt_ms, r.stratum, level)
}

fn draw_radio_chip(
    p: &Painter,
    st: &mut SettingsState,
    cmd: &str,
    label: &str,
    selected: bool,
    x: f32,
    y: f32,
    w: f32,
) {
    let pal = st.pal;
    let rc = RectF::new(x, y, w, 26.0);
    let cx = x + 10.0;
    let cy = y + 13.0;
    p.stroke_ellipse(cx, cy, 7.0, 7.0, if selected { pal.accent } else { pal.panel_border }, 1.4);
    if selected {
        p.fill_ellipse(cx, cy, 3.8, 3.8, pal.accent);
    }
    p.draw_text(
        label,
        x + 22.0,
        y,
        w - 22.0,
        26.0,
        12.0,
        if selected { FontWeight::SemiBold } else { FontWeight::Normal },
        if selected { pal.text } else { pal.text_body },
        TextAlign::Left,
        true,
        false,
    );
    st.hits.push((HitControl::Click(cmd.to_string()), rc));
}

fn draw_tab_autoclicker(p: &Painter, st: &mut SettingsState, lx: f32, rx: f32, y0: f32, cw: f32) {
    let mut ly = y0;
    let mut ry = y0;
    let pal = st.pal;
    let ac = st.cfg.auto_clicker.clone();
    let status = autoclicker::status();

    // Left column: Mode, Target Button/Key, Interval, Actions
    section_title(p, &pal, tr("连点方式与触发设置", "Mode & Click Target"), lx, &mut ly, cw);
    checkbox_row(
        p,
        st,
        "ac_enabled",
        tr("启用鼠标连点全局快捷键", "Enable Auto Clicker Global Hotkeys"),
        ac.enabled,
        lx,
        &mut ly,
        cw,
    );

    let mode_w = (cw - 8.0) * 0.5;
    button_rect(
        p,
        st,
        "ac_mode_window",
        tr("固定窗口后台连点（不影响真鼠标）", "Background Window (Non-Intrusive)"),
        ac.mode != "cursor",
        lx,
        ly,
        mode_w,
        28.0,
    );
    button_rect(
        p,
        st,
        "ac_mode_cursor",
        tr("全局跟随当前鼠标位置", "Global At Cursor"),
        ac.mode == "cursor",
        lx + mode_w + 8.0,
        ly,
        mode_w,
        28.0,
    );
    ly += 38.0;

    // Radio group box
    let box_h = 144.0;
    p.fill_rounded_rect(lx, ly, cw, box_h, 7.0, pal.panel_sub.with_alpha(150));
    p.stroke_rounded_rect(lx, ly, cw, box_h, 7.0, pal.panel_border, 1.0, false);

    let r1_y = ly + 10.0;
    let col3 = (cw - 24.0) / 3.0;
    draw_radio_chip(p, st, "ac_btn_left", tr("鼠标左键", "Left Click"), ac.button == "left", lx + 12.0, r1_y, col3);
    draw_radio_chip(p, st, "ac_btn_middle", tr("鼠标中键", "Middle Click"), ac.button == "middle", lx + 12.0 + col3, r1_y, col3);
    draw_radio_chip(p, st, "ac_btn_right", tr("鼠标右键", "Right Click"), ac.button == "right", lx + 12.0 + col3 * 2.0, r1_y, col3);

    let r2_y = ly + 42.0;
    draw_radio_chip(p, st, "ac_btn_key", tr("键盘按键", "Keyboard Key"), ac.button == "key", lx + 12.0, r2_y, 108.0);
    let rec_key = st.recording_hk.as_deref() == Some("ac_target_key");
    let key_rc = RectF::new(lx + 124.0, r2_y, cw - 138.0, 26.0);
    p.fill_rounded_rect(key_rc.x, key_rc.y, key_rc.w, key_rc.h, 5.0, pal.panel_bg);
    p.stroke_rounded_rect(
        key_rc.x,
        key_rc.y,
        key_rc.w,
        key_rc.h,
        5.0,
        if rec_key { pal.accent } else { pal.panel_border },
        if rec_key { 1.6 } else { 1.0 },
        false,
    );
    let key_disp = if rec_key {
        tr("请按下任意目标按键…", "Press any target key…").to_string()
    } else if ac.key_spec.trim().is_empty() {
        tr("点击录制按键", "Click to record key").to_string()
    } else {
        ac.key_spec.clone()
    };
    p.draw_text(
        &key_disp,
        key_rc.x + 8.0,
        key_rc.y,
        key_rc.w - 16.0,
        key_rc.h,
        11.5,
        FontWeight::SemiBold,
        if rec_key { pal.accent_text } else { pal.text },
        TextAlign::Left,
        true,
        false,
    );
    st.hits.push((HitControl::Click("ac_key_rec".to_string()), key_rc));

    let r3_y = ly + 76.0;
    p.draw_text(
        tr("每次点击间隔时间：", "Click Interval:"),
        lx + 14.0,
        r3_y,
        122.0,
        26.0,
        11.5,
        FontWeight::Normal,
        pal.text_body,
        TextAlign::Left,
        true,
        false,
    );
    button_rect(p, st, "ac_int_dec", "- 0.1s", false, lx + 138.0, r3_y, 58.0, 26.0);
    let val_rc = RectF::new(lx + 202.0, r3_y, 76.0, 26.0);
    p.fill_rounded_rect(val_rc.x, val_rc.y, val_rc.w, val_rc.h, 5.0, pal.panel_bg);
    p.stroke_rounded_rect(val_rc.x, val_rc.y, val_rc.w, val_rc.h, 5.0, pal.panel_border, 1.0, false);
    p.draw_text(
        &format!("{:.2} s", ac.interval_sec),
        val_rc.x,
        val_rc.y,
        val_rc.w,
        val_rc.h,
        11.5,
        FontWeight::SemiBold,
        pal.text,
        TextAlign::Center,
        true,
        false,
    );
    st.hits.push((HitControl::Click("ac_int_edit".to_string()), val_rc));
    button_rect(p, st, "ac_int_inc", "+ 0.1s", false, lx + 284.0, r3_y, 58.0, 26.0);

    let r4_y = ly + 108.0;
    p.draw_text(
        tr("随机偏移像素半径：", "Random Offset (px):"),
        lx + 14.0,
        r4_y,
        122.0,
        26.0,
        11.5,
        FontWeight::Normal,
        pal.text_body,
        TextAlign::Left,
        true,
        false,
    );
    button_rect(p, st, "ac_jit_dec", "- 10px", false, lx + 138.0, r4_y, 58.0, 26.0);
    let jit_rc = RectF::new(lx + 202.0, r4_y, 76.0, 26.0);
    p.fill_rounded_rect(jit_rc.x, jit_rc.y, jit_rc.w, jit_rc.h, 5.0, pal.panel_bg);
    p.stroke_rounded_rect(jit_rc.x, jit_rc.y, jit_rc.w, jit_rc.h, 5.0, pal.panel_border, 1.0, false);
    p.draw_text(
        &format!("{} px", ac.jitter_px),
        jit_rc.x,
        jit_rc.y,
        jit_rc.w,
        jit_rc.h,
        11.5,
        FontWeight::SemiBold,
        pal.text,
        TextAlign::Center,
        true,
        false,
    );
    st.hits.push((HitControl::Click("ac_jit_edit".to_string()), jit_rc));
    button_rect(p, st, "ac_jit_inc", "+ 10px", false, lx + 284.0, r4_y, 58.0, 26.0);

    ly += box_h + 14.0;

    let toggle_lbl = if status.running {
        format!("{} ({})", tr("停止连点", "Stop Clicking"), ac.toggle_hotkey)
    } else {
        format!("{} ({})", tr("开始连点", "Start Clicking"), ac.toggle_hotkey)
    };
    let toggle_rc = RectF::new(lx, ly, 180.0, 32.0);
    let btn_bg = if status.running {
        Rgba::rgb(0xE5, 0x48, 0x4D)
    } else {
        pal.accent
    };
    p.fill_rounded_rect(toggle_rc.x, toggle_rc.y, toggle_rc.w, toggle_rc.h, 6.0, btn_bg);
    p.draw_text(
        &toggle_lbl,
        toggle_rc.x,
        toggle_rc.y,
        toggle_rc.w,
        toggle_rc.h,
        12.0,
        FontWeight::SemiBold,
        Rgba::rgb(255, 255, 255),
        TextAlign::Center,
        true,
        false,
    );
    st.hits.push((HitControl::Click("ac_toggle_now".to_string()), toggle_rc));

    button_rect(
        p,
        st,
        "ac_clear_lock",
        tr("清除锁定窗口", "Clear Locked Window"),
        false,
        lx + 190.0,
        ly,
        130.0,
        32.0,
    );

    // Right column: Hotkeys & Locked Window Status
    section_title(p, &pal, tr("快捷键设置与冲突检测", "Hotkeys & Conflict Check"), rx, &mut ry, cw);
    hotkey_row(p, st, "hk_ac_toggle", tr("开始 / 停止连点", "Start / Stop Clicking"), rx, &mut ry, cw);
    hotkey_row(p, st, "hk_ac_lock", tr("固定 / 锁定目标窗口", "Lock Target Window"), rx, &mut ry, cw);
    ry += 6.0;

    section_title(p, &pal, tr("当前锁定窗口与状态", "Locked Window & Status"), rx, &mut ry, cw);
    let card_h = 104.0;
    p.fill_rounded_rect(rx, ry, cw, card_h, 7.0, pal.panel_sub);
    p.stroke_rounded_rect(rx, ry, cw, card_h, 7.0, pal.panel_border, 1.0, false);

    let run_str = if status.running {
        format!(
            "● {}  ({} {} {})",
            tr("连点运行中", "Running"),
            tr("已触发", "Triggered"),
            status.click_count,
            tr("次", "times")
        )
    } else {
        format!(
            "○ {}  ({} {} {})",
            tr("已停止", "Stopped"),
            tr("上次累计", "Last count"),
            status.click_count,
            tr("次", "times")
        )
    };
    p.draw_text(
        &run_str,
        rx + 12.0,
        ry + 10.0,
        cw - 24.0,
        20.0,
        12.0,
        FontWeight::Bold,
        if status.running { Rgba::rgb(0x2E, 0xA0, 0x43) } else { pal.text },
        TextAlign::Left,
        true,
        false,
    );

    let lock_str = if status.locked_hwnd != 0 {
        format!(
            "{}{}  (HWND 0x{:X} · {}, {})",
            tr("锁定窗口：", "Locked: "),
            status.locked_title,
            status.locked_hwnd as usize,
            status.locked_x,
            status.locked_y
        )
    } else {
        format!(
            "{} ({})",
            tr("尚未锁定窗口 · 将鼠标移到目标窗口按", "Not locked · Hover target window & press"),
            ac.lock_hotkey
        )
    };
    p.draw_text(
        &lock_str,
        rx + 12.0,
        ry + 36.0,
        cw - 24.0,
        22.0,
        11.0,
        FontWeight::Normal,
        if status.locked_hwnd != 0 { pal.accent_text } else { pal.text_sub },
        TextAlign::Left,
        true,
        false,
    );

    let msg_str = if status.last_message.is_empty() {
        tr("提示：修改快捷键后请点右下角「保存」立即生效。", "Tip: Click Save below after changing hotkeys.")
    } else {
        &status.last_message
    };
    p.draw_text(
        msg_str,
        rx + 12.0,
        ry + 62.0,
        cw - 24.0,
        34.0,
        10.5,
        FontWeight::Normal,
        pal.text_sub,
        TextAlign::Left,
        false,
        true,
    );
    ry += card_h + 10.0;

    p.draw_text(
        tr(
            "• 使用流程：1) 将鼠标移到要点击的目标窗口位置，按 Ctrl+F8 锁定；2) 按 F8 开始连点，之后您可自由移动真实鼠标操作其他窗口；3) 目标窗口关闭或消失时连点会自动停止。",
            "• Usage: 1) Hover over target window & press Ctrl+F8 to lock; 2) Press F8 to start background clicking while your real mouse stays free; 3) Auto-stops if the locked window closes.",
        ),
        rx,
        ry,
        cw,
        66.0,
        11.0,
        FontWeight::Normal,
        pal.text_sub,
        TextAlign::Left,
        false,
        true,
    );
}

fn draw_tab_translate(p: &Painter, st: &mut SettingsState, lx: f32, rx: f32, y0: f32, cw: f32) {
    let mut ly = y0;
    let mut ry = y0;
    let pal = st.pal;

    // Left column: Enable & Hotkey
    section_title(p, &pal, tr("免费快捷翻译", "Free Quick Translate"), lx, &mut ly, cw);
    checkbox_row(
        p,
        st,
        "tr_enabled",
        tr("启用免费快捷翻译（支持全局热键与截图翻译）", "Enable Free Translate (Hotkey & Screenshot Translate)"),
        st.cfg.translate.enabled,
        lx,
        &mut ly,
        cw,
    );
    hotkey_row(
        p,
        st,
        "hk_translate",
        tr("打开翻译窗口快捷键（默认 Alt+T）", "Open Translate Window Hotkey (default Alt+T)"),
        lx,
        &mut ly,
        cw,
    );
    ly += 6.0;
    p.draw_text(
        tr(
            "完全免费、无需申请 API Key。采用 Google 免费翻译与 MyMemory 双通道自动兜底，支持中英文长文本自动分段翻译。",
            "100% free with no API key required. Uses Google free translate with automatic MyMemory fallback for reliable connectivity.",
        ),
        lx,
        ly,
        cw,
        48.0,
        11.0,
        FontWeight::Normal,
        pal.text_sub,
        TextAlign::Left,
        false,
        true,
    );
    ly += 56.0;
    button_rect(
        p,
        st,
        "tr_open_now",
        tr("立即打开翻译窗口", "Open Translate Window"),
        true,
        lx,
        ly,
        168.0,
        30.0,
    );

    // Right column: Translation Direction & Screenshot Translate Guide
    section_title(p, &pal, tr("语言互译模式", "Translation Direction"), rx, &mut ry, cw);
    let m = st.cfg.translate.mode.clone();
    checkbox_row(
        p,
        st,
        "tr_mode_auto",
        tr("智能识别（自动判断中文 ↔ 英文，推荐）", "Smart Auto (Detect ZH ↔ EN automatically)"),
        m != "zh2en" && m != "en2zh",
        rx,
        &mut ry,
        cw,
    );
    checkbox_row(
        p,
        st,
        "tr_mode_zh2en",
        tr("固定：中文 → 英文", "Fixed: Chinese → English"),
        m == "zh2en",
        rx,
        &mut ry,
        cw,
    );
    checkbox_row(
        p,
        st,
        "tr_mode_en2zh",
        tr("固定：英文 → 中文", "Fixed: English → Chinese"),
        m == "en2zh",
        rx,
        &mut ry,
        cw,
    );
    ry += 10.0;
    section_title(p, &pal, tr("截图翻译说明", "Screenshot Translate"), rx, &mut ry, cw);
    p.draw_text(
        tr(
            "1. 按区域截图快捷键框选屏幕上的外文或中文段落；\n2. 点击截图工具栏的「🌐 翻译」按钮（或按 Ctrl+T）；\n3. 程序将自动调用本地离线 OCR 识别图片中的文字，并立即弹出翻译窗口展示译文（按上述语言模式自动互译）。",
            "1. Press the region screenshot hotkey and drag over any text on screen;\n2. Click \"🌐 Trans\" on the toolbar (or press Ctrl+T);\n3. Offline Windows OCR extracts the text and opens the translation popup automatically.",
        ),
        rx,
        ry,
        cw,
        92.0,
        11.0,
        FontWeight::Normal,
        pal.text_sub,
        TextAlign::Left,
        false,
        true,
    );
}

fn draw_tab_quick_actions(p: &Painter, st: &mut SettingsState, lx: f32, rx: f32, y0: f32, cw: f32) {
    let mut ly = y0;
    let mut ry = y0;
    let pal = st.pal;

    // Left column: 1. One-Click Screen Off
    section_title(p, &pal, tr("一键熄屏", "One-Click Screen Off"), lx, &mut ly, cw);
    checkbox_row(
        p,
        st,
        "qa_screen_off_en",
        tr("启用快捷键一键熄屏 / 唤醒", "Enable Screen Off / Wake hotkey"),
        st.cfg.quick_actions.screen_off_enabled,
        lx,
        &mut ly,
        cw,
    );
    hotkey_row(
        p,
        st,
        "hk_qa_screen_off",
        tr("熄屏 / 亮屏快捷键（默认 Ctrl+Alt+F12）", "Screen Off Hotkey (default Ctrl+Alt+F12)"),
        lx,
        &mut ly,
        cw,
    );
    checkbox_row(
        p,
        st,
        "qa_screen_off_block_keys",
        tr(
            "熄屏期间屏蔽除熄屏快捷键以外的其他按键与组合键",
            "Block all other keys & combos while screen is off",
        ),
        st.cfg.quick_actions.screen_off_block_keys,
        lx,
        &mut ly,
        cw,
    );
    ly += 2.0;
    p.draw_text(
        tr(
            "按一次快捷键立即纯黑熄屏（移动鼠标不亮屏，后台继续运行），必须再次按同一快捷键恢复。开启「屏蔽其他按键」后，Esc、Alt+Tab、Alt+F4、Win、Ctrl+Shift+Esc 等均会被拦截（注：Ctrl+Alt+Del 受 Windows 内核安全机制保护，任何普通程序均无法拦截）。",
            "Press once to black out displays (mouse movement won't wake it); press the same hotkey again to restore. When key blocking is enabled, Esc, Alt+Tab, Alt+F4, Win, Ctrl+Shift+Esc, etc. are blocked (Note: Ctrl+Alt+Del is enforced by the Windows kernel and cannot be intercepted by user-mode apps).",
        ),
        lx,
        ly,
        cw,
        66.0,
        10.8,
        FontWeight::Normal,
        pal.text_sub,
        TextAlign::Left,
        false,
        true,
    );
    ly += 72.0;
    button_rect(
        p,
        st,
        "qa_test_screen_off",
        tr("测试立即熄屏", "Test Screen Off Now"),
        false,
        lx,
        ly,
        150.0,
        28.0,
    );

    // Right column: 2. Boss Key (Office / WPS New Document Disguise)
    section_title(p, &pal, tr("老板键（伪装新建文档）", "Boss Key (Fake Document)"), rx, &mut ry, cw);
    checkbox_row(
        p,
        st,
        "qa_boss_en",
        tr("启用老板键快捷切换", "Enable Boss Key toggle"),
        st.cfg.quick_actions.boss_key_enabled,
        rx,
        &mut ry,
        cw,
    );
    hotkey_row(
        p,
        st,
        "hk_qa_boss",
        tr("老板键快捷键（默认 Ctrl+Alt+F11）", "Boss Key Hotkey (default Ctrl+Alt+F11)"),
        rx,
        &mut ry,
        cw,
    );
    ry += 4.0;
    p.draw_text(
        tr("选择伪装文档界面样式：", "Disguise Interface Style:"),
        rx,
        ry,
        cw,
        20.0,
        11.5,
        FontWeight::SemiBold,
        pal.text,
        TextAlign::Left,
        true,
        false,
    );
    ry += 24.0;

    let is_wps = st.cfg.quick_actions.boss_style.eq_ignore_ascii_case("wps");
    checkbox_row(
        p,
        st,
        "qa_boss_style_office",
        tr("Microsoft Word (Office) 新建文档界面", "Microsoft Word (Office) New Document"),
        !is_wps,
        rx,
        &mut ry,
        cw,
    );
    checkbox_row(
        p,
        st,
        "qa_boss_style_wps",
        tr("WPS Office 文字新建文档界面", "WPS Office Writer New Document"),
        is_wps,
        rx,
        &mut ry,
        cw,
    );
    ry += 4.0;
    p.draw_text(
        tr(
            "按一次弹出仿真新建文档窗口并可直接打字输入；再次按老板键立即隐藏恢复原状。",
            "Press once to show a realistic editable document window; press again to hide and restore.",
        ),
        rx,
        ry,
        cw,
        40.0,
        11.0,
        FontWeight::Normal,
        pal.text_sub,
        TextAlign::Left,
        false,
        true,
    );
    ry += 48.0;
    button_rect(
        p,
        st,
        "qa_preview_boss",
        tr("预览老板键界面", "Preview Boss Window"),
        true,
        rx,
        ry,
        160.0,
        28.0,
    );
}

fn draw_tab_reminders(p: &Painter, st: &mut SettingsState, lx: f32, rx: f32, y0: f32, cw: f32) {
    let mut ly = y0;
    let mut ry = y0;
    let pal = st.pal;

    section_title(p, &pal, tr("定时提醒与倒计时角标", "Scheduled Reminders & Countdown"), lx, &mut ly, cw);
    checkbox_row(
        p,
        st,
        "rem_enabled",
        tr("启用后台定时提醒调度", "Enable background reminder scheduler"),
        st.cfg.reminders.enabled,
        lx,
        &mut ly,
        cw,
    );
    checkbox_row(
        p,
        st,
        "rem_sound",
        tr("到点时附加系统闹钟声音提醒", "Play sound alert when reminder triggers"),
        st.cfg.reminders.sound_enabled,
        lx,
        &mut ly,
        cw,
    );

    p.draw_text(
        tr("前 5 分钟倒计时角标位置：", "5-min Countdown Corner:"),
        lx,
        ly,
        170.0,
        24.0,
        11.5,
        FontWeight::Normal,
        pal.text_sub,
        TextAlign::Left,
        true,
        false,
    );
    ly += 24.0;
    let corners = [
        ("tl", tr("左上角", "Top-Left")),
        ("bl", tr("左下角", "Bottom-Left")),
        ("tr", tr("右上角", "Top-Right")),
        ("br", tr("右下角", "Bottom-Right")),
    ];
    let cb_w = ((cw - 18.0) / 4.0).max(58.0);
    for (i, (code, lbl)) in corners.iter().enumerate() {
        let active = st.cfg.reminders.corner == *code;
        button_rect(
            p,
            st,
            &format!("rem_corner_{}", code),
            lbl,
            active,
            lx + (i as f32) * (cb_w + 6.0),
            ly,
            cb_w,
            26.0,
        );
    }
    ly += 34.0;

    let presets_txt = st.cfg.reminders.presets.join(" / ");
    p.draw_text(
        &format!("{}{}", tr("预设名称：", "Presets: "), presets_txt),
        lx,
        ly,
        (cw - 108.0).max(100.0),
        26.0,
        11.5,
        FontWeight::Normal,
        pal.text_body,
        TextAlign::Left,
        true,
        false,
    );
    button_rect(
        p,
        st,
        "rem_edit_presets",
        tr("修改/增加预设…", "Edit Presets…"),
        false,
        lx + cw - 104.0,
        ly,
        104.0,
        26.0,
    );
    ly += 34.0;

    section_title(p, &pal, tr("闹钟列表", "Alarms & Timers"), lx, &mut ly, cw);
    let items_snap = st.cfg.reminders.items.clone();
    if st.sel_reminder_idx >= items_snap.len() && !items_snap.is_empty() {
        st.sel_reminder_idx = items_snap.len() - 1;
    }
    if items_snap.is_empty() {
        p.draw_text(
            tr("暂无定时提醒，可点下方「新增定时」或格子标题栏闹钟按钮快速添加", "No reminders yet. Click Add Alarm below or the clock button on any box."),
            lx,
            ly,
            cw,
            34.0,
            11.0,
            FontWeight::Normal,
            pal.text_sub,
            TextAlign::Left,
            false,
            true,
        );
        ly += 38.0;
    } else {
        for (i, item) in items_snap.iter().enumerate() {
            let rc = RectF::new(lx, ly, cw, 28.0);
            if i == st.sel_reminder_idx {
                p.fill_rounded_rect(rc.x, rc.y, rc.w, rc.h, 5.0, pal.accent.with_alpha(45));
            } else {
                p.fill_rounded_rect(rc.x, rc.y, rc.w, rc.h, 5.0, pal.panel_sub);
            }
            let mark = if item.enabled { "☑" } else { "☐" };
            let time_s = if item.is_oneshot && item.target_ts > 0 {
                use chrono::TimeZone;
                chrono::Local
                    .timestamp_opt(item.target_ts, 0)
                    .single()
                    .map(|dt| dt.format("%H:%M").to_string())
                    .unwrap_or_else(|| format!("{:02}:{:02}", item.hour, item.minute))
            } else {
                format!("{:02}:{:02}", item.hour, item.minute)
            };
            let rep_lbl = if item.is_oneshot {
                tr("倒计时(一次)", "Countdown")
            } else {
                do_services::reminders::repeat_label(&item.repeat)
            };
            let col = if item.enabled { pal.text } else { pal.text_sub };
            p.draw_text(
                &format!("{}  {} · {}  ({})", mark, time_s, item.name, rep_lbl),
                rc.x + 8.0,
                rc.y,
                rc.w - 16.0,
                28.0,
                11.5,
                FontWeight::Normal,
                col,
                TextAlign::Left,
                true,
                false,
            );
            st.hits.push((HitControl::Click(format!("rem_sel_{}", i)), rc));
            ly += 32.0;
        }
    }

    button_rect(p, st, "rem_new", tr("新增定时", "Add Alarm"), true, lx, ly + 4.0, 92.0, 28.0);
    button_rect(p, st, "rem_toggle_item", tr("启用/停用", "Toggle"), false, lx + 98.0, ly + 4.0, 84.0, 28.0);
    button_rect(p, st, "rem_del", tr("删除", "Delete"), false, lx + 188.0, ly + 4.0, 64.0, 28.0);
    ly += 38.0;

    // Right column: Selected reminder editing + Mobile-alarm-style Repeat options
    section_title(p, &pal, tr("当前提醒设置与重复规则", "Reminder Details & Repeat"), rx, &mut ry, cw);
    if let Some(item) = items_snap.get(st.sel_reminder_idx) {
        let time_s = format!("{:02}:{:02}", item.hour, item.minute);
        value_box(p, st, "rem_edit_time", tr("提醒时间 (24h)", "Time (24h)"), &time_s, "12:00", rx, &mut ry, cw);
        value_box(p, st, "rem_edit_name", tr("提醒名称", "Name"), &item.name, "吃饭 / 下班 / 开会", rx, &mut ry, cw);

        // Quick preset chips
        let mut px = rx;
        let presets_snap = st.cfg.reminders.presets.clone();
        for (pi, pname) in presets_snap.iter().take(5).enumerate() {
            let bw = ((pname.chars().count() as f32) * 14.0 + 22.0).clamp(52.0, 96.0);
            if px + bw > rx + cw {
                break;
            }
            let active = item.name == *pname;
            button_rect(p, st, &format!("rem_preset_pick_{}", pi), pname, active, px, ry, bw, 24.0);
            px += bw + 6.0;
        }
        ry += 32.0;

        section_title(p, &pal, tr("重复", "Repeat"), rx, &mut ry, cw);
        let repeat_rows: &[(&str, &str, &str)] = &[
            ("once", tr("仅一次", "Once"), ""),
            ("daily", tr("每天", "Every Day"), ""),
            (
                "legal_workday",
                tr("法定工作日", "Legal Workdays"),
                tr("周一到周五（除法定节假日），以及调休上班日。", "Mon-Fri excluding statutory holidays, plus adjusted workdays."),
            ),
            (
                "holiday_weekend",
                tr("节假日及周末", "Holidays & Weekends"),
                tr("法定节假日，以及周六和周日（除调休上班日）。", "Statutory holidays plus weekends excluding adjusted workdays."),
            ),
            ("alt_week", tr("单双休工作日", "Alternate Weekends"), ""),
            ("shift", tr("轮班制工作日", "Shift Workdays"), ""),
            ("custom", tr("自定义", "Custom"), ""),
        ];

        for &(code, title, desc) in repeat_rows {
            let selected = item.repeat == code;
            let row_h = if desc.is_empty() { 30.0 } else { 44.0 };
            let rc = RectF::new(rx, ry, cw, row_h);
            p.fill_rounded_rect(
                rc.x,
                rc.y,
                rc.w,
                rc.h,
                6.0,
                if selected { pal.accent.with_alpha(32) } else { pal.panel_sub },
            );
            p.draw_text(
                title,
                rc.x + 10.0,
                rc.y + 4.0,
                rc.w - 38.0,
                20.0,
                12.0,
                if selected { FontWeight::SemiBold } else { FontWeight::Normal },
                pal.text,
                TextAlign::Left,
                true,
                false,
            );
            if !desc.is_empty() {
                p.draw_text(
                    desc,
                    rc.x + 10.0,
                    rc.y + 22.0,
                    rc.w - 38.0,
                    18.0,
                    10.0,
                    FontWeight::Normal,
                    pal.text_sub,
                    TextAlign::Left,
                    true,
                    false,
                );
            }
            // Radio ring on right
            let rcx = rc.x + rc.w - 18.0;
            let rcy = rc.y + row_h * 0.5;
            if selected {
                p.stroke_ellipse(rcx, rcy, 7.0, 7.0, Rgba::rgb(0xE1, 0x3A, 0x3A), 3.0);
            } else {
                p.stroke_ellipse(rcx, rcy, 7.0, 7.0, pal.panel_border, 1.5);
            }
            st.hits.push((HitControl::Click(format!("rem_rep_{}", code)), rc));
            ry += row_h + 4.0;
        }

        if item.repeat == "alt_week" {
            checkbox_row(
                p,
                st,
                "rem_alt_odd",
                tr("单周周六上班（不勾 = 双周周六上班）", "Work Saturday on odd ISO weeks"),
                item.alt_week_odd,
                rx,
                &mut ry,
                cw,
            );
        } else if item.repeat == "shift" {
            button_rect(
                p,
                st,
                "rem_shift_rule",
                &format!(
                    "{}: {} {} / {} {}  ▾",
                    tr("轮班周期", "Shift Cycle"),
                    item.shift_work_days.max(1),
                    tr("天班", "work"),
                    item.shift_rest_days.max(1),
                    tr("天休", "rest")
                ),
                false,
                rx,
                ry,
                cw,
                26.0,
            );
            ry += 32.0;
        } else if item.repeat == "custom" {
            let wd_lbls = [
                tr("一", "M"),
                tr("二", "T"),
                tr("三", "W"),
                tr("四", "T"),
                tr("五", "F"),
                tr("六", "S"),
                tr("日", "S"),
            ];
            let bw = ((cw - 30.0) / 7.0).max(28.0);
            for (wi, wl) in wd_lbls.iter().enumerate() {
                button_rect(
                    p,
                    st,
                    &format!("rem_wd_{}", wi),
                    wl,
                    item.custom_days[wi],
                    rx + (wi as f32) * (bw + 5.0),
                    ry,
                    bw,
                    26.0,
                );
            }
            ry += 32.0;
        }
    }

    st.content_bottom_y = st.content_bottom_y.max(ly.max(ry) + st.scroll_y + 18.0);
}

fn draw_tab_data_about(p: &Painter, st: &mut SettingsState, lx: f32, rx: f32, y0: f32, cw: f32) {
    let mut ly = y0;
    let mut ry = y0;
    let pal = st.pal;

    section_title(p, &pal, tr("配置文件与版本", "Configuration & Version"), lx, &mut ly, cw);
    p.draw_text(&format!("{}{} {} ({})", tr("版本：", "Version: "), app_info::display_name(), app_info::VERSION, app_info::EDITION), lx, ly, cw, 22.0, 12.0, FontWeight::SemiBold, pal.text, TextAlign::Left, true, false);
    ly += 24.0;
    p.draw_text(&format!("{}{}", tr("配置路径：", "Config Path: "), st.cfg.path.display()), lx, ly, cw, 22.0, 11.0, FontWeight::Normal, pal.text_sub, TextAlign::Left, true, false);
    ly += 24.0;
    p.draw_text(&format!("{}{}", tr("历史快照：", "Snapshots: "), st.cfg.history_count()), lx, ly, cw, 22.0, 11.0, FontWeight::Normal, pal.text_sub, TextAlign::Left, true, false);
    ly += 30.0;

    button_rect(p, st, "d_open_dir", tr("打开配置文件夹", "Open Config Dir"), false, lx, ly, 122.0, 28.0);
    button_rect(p, st, "d_undo", tr("撤销上次修改", "Undo Last Edit"), false, lx + 130.0, ly, 108.0, 28.0);
    button_rect(p, st, "d_reset", tr("重置布局", "Reset Layout"), false, lx + 246.0, ly, 92.0, 28.0);
    ly += 40.0;

    section_title(p, &pal, tr("配置文件、便条与粘贴板备份", "Config, Notes & Clipboard Backup"), lx, &mut ly, cw);
    p.draw_text(tr("备份范围：网格布局（不含本机文件路径/内容）、设置、便条（含密钥）与粘贴板", "Scope: box layout, settings, notes (with key), and clipboard"), lx, ly, cw, 20.0, 11.0, FontWeight::Normal, pal.text_body, TextAlign::Left, true, false);
    ly += 24.0;
    let bk_dir = st.cfg.effective_backup_dir();
    let has_custom_bk = !st.cfg.general.backup_dir.trim().is_empty();
    p.draw_text(
        &format!("{}{}", tr("备份目录：", "Backup Dir: "), bk_dir.display()),
        lx,
        ly,
        cw - (if has_custom_bk { 148.0 } else { 94.0 }),
        22.0,
        11.0,
        FontWeight::Normal,
        pal.text_sub,
        TextAlign::Left,
        true,
        false,
    );
    button_rect(p, st, "d_bk_dir", tr("指定目录…", "Choose…"), false, lx + cw - (if has_custom_bk { 142.0 } else { 88.0 }), ly - 2.0, 86.0, 24.0);
    if has_custom_bk {
        button_rect(p, st, "d_bk_dir_reset", tr("默认", "Default"), false, lx + cw - 50.0, ly - 2.0, 50.0, 24.0);
    }
    ly += 30.0;

    let keep_n = st.cfg.general.backup_keep_count.clamp(1, 100);
    button_rect(p, st, "d_bk_keep", &format!("{}{} ▾", tr("保留记录数：", "Keep: "), keep_n), false, lx, ly, 134.0, 28.0);
    button_rect(p, st, "d_bk_now", tr("立即备份", "Backup Now"), true, lx + 140.0, ly, 88.0, 28.0);
    button_rect(p, st, "d_bk_restore", tr("还原备份…", "Restore…"), false, lx + 234.0, ly, 86.0, 28.0);
    button_rect(p, st, "d_bk_open", tr("打开目录", "Open Dir"), false, lx + 326.0, ly, 78.0, 28.0);
    ly += 36.0;

    // Right column: backup history list (replaces removed memory breakdown)
    section_title(p, &pal, tr("最近备份记录", "Recent Backups"), rx, &mut ry, cw);
    let records = st.cfg.list_backup_records();
    if records.is_empty() {
        p.draw_text(tr("暂无备份记录，点击左侧「立即备份」即可生成完整备份。", "No backups yet. Click Backup Now on the left."), rx, ry, cw, 22.0, 11.0, FontWeight::Normal, pal.text_sub, TextAlign::Left, true, false);
        ry += 26.0;
    } else {
        for (name, _, file_cnt) in records.iter().take(6) {
            p.fill_rounded_rect(rx, ry, cw, 24.0, 4.0, pal.panel_sub);
            p.draw_text(name, rx + 8.0, ry, cw - 76.0, 24.0, 11.0, FontWeight::Normal, pal.text, TextAlign::Left, true, false);
            p.draw_text(&format!("{} {}", file_cnt, tr("个文件", "files")), rx + cw - 68.0, ry, 60.0, 24.0, 10.5, FontWeight::SemiBold, pal.accent_text, TextAlign::Right, true, false);
            ry += 27.0;
        }
    }

    // Bottom Copyright Notice (tracked in content_bottom_y so the window auto-fits with no scrolling)
    let foot_y = ly.max(ry) + 14.0;
    let total_w = (rx + cw) - lx;
    let foot_h = 110.0;
    p.fill_rounded_rect(lx, foot_y, total_w, foot_h, 8.0, pal.panel_sub);
    p.stroke_rounded_rect(lx, foot_y, total_w, foot_h, 8.0, pal.panel_border, 1.0, false);
    p.draw_text(
        "© 2026 PowerPanda · Made by Xichen Studio · GNU GPL-3.0",
        lx + 14.0,
        foot_y + 10.0,
        total_w - 28.0,
        22.0,
        12.0,
        FontWeight::Bold,
        pal.text,
        TextAlign::Left,
        true,
        false,
    );
    p.draw_text(
        "WeChat: powerpanda",
        lx + 14.0,
        foot_y + 32.0,
        160.0,
        20.0,
        11.5,
        FontWeight::SemiBold,
        pal.text_body,
        TextAlign::Left,
        true,
        false,
    );
    let link_x = lx + 180.0;
    let link_w = (total_w - 194.0).max(200.0);
    p.draw_text(
        tr("官网: https://xxc666.com ↗", "Website: https://xxc666.com ↗"),
        link_x,
        foot_y + 32.0,
        link_w,
        20.0,
        11.5,
        FontWeight::SemiBold,
        pal.accent,
        TextAlign::Left,
        true,
        false,
    );
    st.hits.push((
        HitControl::Click("open_website".to_string()),
        RectF::new(link_x - 4.0, foot_y + 30.0, 260.0_f32.min(link_w), 24.0),
    ));
    // Feedback link -> GitHub Issues (clickable)
    let fb_y = foot_y + 54.0;
    let fb_prefix = tr("建议和问题反馈：", "Feedback & Issues: ");
    let prefix_w = crate::d2d::measure_text(fb_prefix, 11.0, FontWeight::SemiBold, 200.0).0 + 2.0;
    p.draw_text(
        fb_prefix,
        lx + 14.0,
        fb_y,
        prefix_w,
        20.0,
        11.0,
        FontWeight::SemiBold,
        pal.text_body,
        TextAlign::Left,
        true,
        false,
    );
    let gh_url = "https://github.com/xxc2011/DesktopAssistant/issues ↗";
    let gh_x = lx + 14.0 + prefix_w;
    let gh_w = crate::d2d::measure_text(gh_url, 11.0, FontWeight::SemiBold, 520.0).0 + 4.0;
    p.draw_text(
        gh_url,
        gh_x,
        fb_y,
        gh_w,
        20.0,
        11.0,
        FontWeight::SemiBold,
        pal.accent,
        TextAlign::Left,
        true,
        false,
    );
    st.hits.push((
        HitControl::Click("open_github".to_string()),
        RectF::new(gh_x - 2.0, fb_y - 1.0, gh_w + 4.0, 22.0),
    ));
    let fb_hint = tr(
        "（如运行有问题请附上导出的诊断信息）",
        "(attach exported diagnostics if reporting an issue)",
    );
    let hint_x = gh_x + gh_w + 4.0;
    let hint_w = (lx + total_w - 14.0 - hint_x).max(0.0);
    if hint_w > 60.0 {
        p.draw_text(
            fb_hint,
            hint_x,
            fb_y,
            hint_w,
            20.0,
            10.8,
            FontWeight::Normal,
            pal.text_body,
            TextAlign::Left,
            true,
            false,
        );
    }
    p.draw_text(
        tr(
            "本软件基于 GNU GPL-3.0 开源协议发布，任何修改或衍生分发均须保持开源（Licensed under GNU GPL-3.0）。",
            "Licensed under GNU GPL-3.0; any modified or derivative distribution must remain open source.",
        ),
        lx + 14.0,
        foot_y + 78.0,
        total_w - 28.0,
        24.0,
        11.0,
        FontWeight::Normal,
        pal.text_sub,
        TextAlign::Left,
        true,
        false,
    );
    st.content_bottom_y = foot_y + foot_h + st.scroll_y;
}

fn draw_tab_wol(p: &Painter, st: &mut SettingsState, lx: f32, rx: f32, y0: f32, cw: f32) {
    let mut ly = y0;
    let mut ry = y0;
    let pal = st.pal;

    // Left column: Devices + Wake actions + Recent logs
    section_title(p, &pal, tr("网络唤醒设备", "Wake-on-LAN Devices"), lx, &mut ly, cw);
    checkbox_row(p, st, "wol_enabled", tr("启用网络唤醒功能", "Enable Wake-on-LAN"), st.cfg.wol.enabled, lx, &mut ly, cw);
    checkbox_row(p, st, "wol_tray", tr("在托盘右键显示「网络唤醒」快捷子菜单", "Show Wake-on-LAN submenu in tray"), st.cfg.wol.show_in_tray, lx, &mut ly, cw);
    ly += 4.0;

    if st.cfg.wol.devices.is_empty() {
        p.fill_rounded_rect(lx, ly, cw, 64.0, 8.0, pal.panel_sub);
        p.stroke_rounded_rect(lx, ly, cw, 64.0, 8.0, pal.panel_border, 1.0, false);
        p.draw_text(
            tr(
                "尚未添加唤醒设备。\n可点击下方「扫描局域网」一键导入，或点「+ 新增」手动添加。",
                "No devices yet. Click Scan LAN to import or + Add manually.",
            ),
            lx + 14.0,
            ly + 14.0,
            cw - 28.0,
            38.0,
            11.0,
            FontWeight::Normal,
            pal.text_sub,
            TextAlign::Center,
            false,
            true,
        );
        ly += 74.0;
    } else {
        for (i, d) in st.cfg.wol.devices.iter().take(6).enumerate() {
            let row_h = 44.0;
            let rc = RectF::new(lx, ly, cw, row_h);
            let sel = i == st.sel_wol_idx;
            let cmd = format!("wol_pick_{i}");
            let hov = st.hover_cmd == cmd;
            let bg = if sel {
                pal.accent.with_alpha(36)
            } else if hov {
                pal.panel_border.with_alpha(70)
            } else {
                pal.panel_sub
            };
            p.fill_rounded_rect(rc.x, rc.y, rc.w, rc.h, 6.0, bg);
            p.stroke_rounded_rect(
                rc.x,
                rc.y,
                rc.w,
                rc.h,
                6.0,
                if sel { pal.accent.with_alpha(180) } else { pal.panel_border },
                1.0,
                false,
            );
            if sel {
                p.fill_rounded_rect(rc.x + 2.0, rc.y + 8.0, 3.0, row_h - 16.0, 1.5, pal.accent);
            }
            let status_dot = match st.wol_probes.get(&d.id) {
                Some(wol::ProbeStatus::Online(_)) => Rgba::rgb(0x16, 0xA3, 0x4A),
                Some(wol::ProbeStatus::Offline) => Rgba::rgb(0xDC, 0x26, 0x26),
                _ => pal.text_sub.with_alpha(130),
            };
            p.fill_ellipse(rc.x + 15.0, rc.y + 15.0, 4.0, 4.0, status_dot);
            let title_disp = if d.name.trim().is_empty() { d.mac.as_str() } else { d.name.as_str() };
            let badge_txt = wol::mode_label(&d.mode);
            let badge_w = 78.0;
            p.draw_text(
                title_disp,
                rc.x + 25.0,
                rc.y + 4.0,
                (cw - 36.0 - badge_w).max(60.0),
                18.0,
                12.0,
                if sel { FontWeight::Bold } else { FontWeight::SemiBold },
                pal.text,
                TextAlign::Left,
                true,
                false,
            );
            p.fill_rounded_rect(rc.x + rc.w - badge_w - 8.0, rc.y + 5.0, badge_w, 17.0, 4.0, pal.accent.with_alpha(26));
            p.draw_text(badge_txt, rc.x + rc.w - badge_w - 8.0, rc.y + 5.0, badge_w, 17.0, 9.5, FontWeight::SemiBold, pal.accent_text, TextAlign::Center, true, false);

            let sched_txt = if d.schedule_enabled {
                format!(" · ⏰ {} {}", d.schedule_time, wol::repeat_label(&d.schedule_repeat))
            } else {
                String::new()
            };
            let ping_txt = match st.wol_probes.get(&d.id) {
                Some(wol::ProbeStatus::Online(ms)) => format!(" · {ms}ms"),
                Some(wol::ProbeStatus::Offline) => format!(" · {}", tr("离线", "Offline")),
                _ => String::new(),
            };
            p.draw_text(
                &format!("{}{}{}", d.mac, sched_txt, ping_txt),
                rc.x + 25.0,
                rc.y + 23.0,
                cw - 34.0,
                16.0,
                10.0,
                FontWeight::Normal,
                pal.text_sub,
                TextAlign::Left,
                true,
                false,
            );
            st.hits.push((HitControl::Click(cmd), rc));
            ly += row_h + 5.0;
        }
        ly += 3.0;
    }

    // Wake action row 1
    let g = 6.0;
    let b1 = ((cw - g * 2.0) * 0.44).round();
    let b2 = ((cw - g * 2.0) * 0.28).round();
    let b3 = cw - g * 2.0 - b1 - b2;
    button_rect(p, st, "wol_wake_one", tr("⚡ 立即唤醒选中", "⚡ Wake Selected"), true, lx, ly, b1, 29.0);
    button_rect(p, st, "wol_wake_all", tr("全部唤醒", "Wake All"), false, lx + b1 + g, ly, b2, 29.0);
    button_rect(p, st, "wol_probe_all", tr("检测在线", "Probe"), false, lx + b1 + b2 + g * 2.0, ly, b3, 29.0);
    ly += 35.0;

    // Device CRUD + LAN scan row 2
    let bw = ((cw - g * 3.0) * 0.23).round();
    let scan_w = cw - g * 3.0 - bw * 3.0;
    button_rect(p, st, "wol_add", tr("+ 新增", "+ Add"), false, lx, ly, bw, 27.0);
    button_rect(p, st, "wol_edit", tr("编辑", "Edit"), false, lx + bw + g, ly, bw, 27.0);
    button_rect(p, st, "wol_del", tr("删除", "Delete"), false, lx + (bw + g) * 2.0, ly, bw, 27.0);
    button_rect(p, st, "wol_scan_lan", tr("扫描局域网", "Scan LAN"), false, lx + (bw + g) * 3.0, ly, scan_w, 27.0);
    ly += 37.0;

    // Recent wake logs
    section_title(p, &pal, tr("最近唤醒记录", "Recent Wake Logs"), lx, &mut ly, cw);
    if st.wol_logs.is_empty() {
        p.draw_text(tr("暂无唤醒记录", "No wake activity yet."), lx, ly, cw, 18.0, 10.5, FontWeight::Normal, pal.text_sub, TextAlign::Left, true, false);
        ly += 22.0;
    } else {
        for line in st.wol_logs.iter().take(4) {
            p.draw_text(line, lx, ly, cw, 18.0, 10.0, FontWeight::Normal, pal.text_body, TextAlign::Left, true, false);
            ly += 19.0;
        }
    }

    // Right column: Tailscale / Local Relay Server + Remote Relays + Diagnostics
    section_title(p, &pal, tr("Tailscale 与中继唤醒", "Tailscale & Relay Wake"), rx, &mut ry, cw);
    let adapters = wol::list_local_ipv4_adapters();
    let ts_ip = adapters.iter().find(|a| a.is_tailscale).map(|a| a.ip.to_string());
    let lan_info = adapters.iter().find(|a| !a.is_virtual);
    p.fill_rounded_rect(rx, ry, cw, 48.0, 7.0, pal.panel_sub);
    p.stroke_rounded_rect(rx, ry, cw, 48.0, 7.0, pal.panel_border, 1.0, false);
    let line1 = match ts_ip {
        Some(ref ip) => format!("{} {}", tr("✓ 本机 Tailscale IP：", "✓ Tailscale IP:"), ip),
        None => tr("• 本机未检测到 Tailscale（可仅用局域网或填写远程中继）", "• Tailscale not detected on this PC").to_string(),
    };
    let line2 = match lan_info {
        Some(a) => format!("LAN: {}  ·  MAC: {}", a.ip, if a.mac.is_empty() { "N/A" } else { &a.mac }),
        None => tr("未检测到活动物理网卡", "No active physical NIC detected").to_string(),
    };
    p.draw_text(&line1, rx + 10.0, ry + 6.0, cw - 20.0, 18.0, 10.5, FontWeight::SemiBold, if ts_ip.is_some() { Rgba::rgb(0x16, 0xA3, 0x4A) } else { pal.text_body }, TextAlign::Left, true, false);
    p.draw_text(&line2, rx + 10.0, ry + 25.0, cw - 20.0, 17.0, 10.0, FontWeight::Normal, pal.text_sub, TextAlign::Left, true, false);
    ry += 56.0;

    // Built-in local relay server
    let (srv_running, srv_addr) = wol::relay_server_status();
    checkbox_row(
        p,
        st,
        "wol_srv_toggle",
        if srv_running {
            tr("本机作为唤醒中继节点（运行中）", "Local WoL relay server (Running)")
        } else {
            tr("本机作为唤醒中继节点（供外网 Tailscale 调用）", "Host local WoL relay server (for Tailscale)")
        },
        st.cfg.wol.relay_server.enabled,
        rx,
        &mut ry,
        cw,
    );
    let srv_lbl = if srv_running {
        format!("{} http://{srv_addr}", tr("监听中：", "Listening:"))
    } else {
        format!("{}: {}", tr("端口", "Port"), st.cfg.wol.relay_server.port)
    };
    p.draw_text(&srv_lbl, rx + 24.0, ry - 4.0, cw - 24.0, 16.0, 10.0, FontWeight::Normal, pal.text_sub, TextAlign::Left, true, false);
    ry += 16.0;
    let hw = (cw - g) * 0.5;
    button_rect(p, st, "wol_srv_cfg", tr("配置中继服务 / 密钥", "Server / Token"), false, rx, ry, hw, 26.0);
    button_rect(p, st, "wol_srv_copy", tr("复制中继地址", "Copy Relay URL"), false, rx + hw + g, ry, hw, 26.0);
    ry += 38.0;

    // Remote Desktop Assistant Relay card
    let r_summary = if st.cfg.wol.da_relay_url.trim().is_empty() {
        tr("未配置（填入家里另一台电脑的 Tailscale IP:端口）", "Not set (remote Tailscale IP:port)").to_string()
    } else {
        st.cfg.wol.da_relay_url.clone()
    };
    p.draw_text(&format!("{} {}", tr("远程桌面助手中继：", "Remote DA Relay:"), r_summary), rx, ry, cw, 18.0, 10.5, FontWeight::Normal, pal.text_body, TextAlign::Left, true, false);
    ry += 20.0;
    button_rect(p, st, "wol_relay_cfg", tr("配置 Tailscale 中继", "Config Relay"), false, rx, ry, hw, 26.0);
    button_rect(p, st, "wol_relay_test", tr("测试连通性", "Test Relay"), false, rx + hw + g, ry, hw, 26.0);
    ry += 36.0;

    // SSH & Webhook relays
    let ssh_sum = if st.cfg.wol.ssh_host.trim().is_empty() {
        tr("未配置（适配群晖 NAS / Linux / OpenWrt）", "Not set (Synology/Linux/OpenWrt)").to_string()
    } else {
        format!("{}:{}", st.cfg.wol.ssh_host, st.cfg.wol.ssh_port)
    };
    p.draw_text(&format!("{} {}", tr("SSH 中继：", "SSH Relay:"), ssh_sum), rx, ry, cw, 18.0, 10.5, FontWeight::Normal, pal.text_body, TextAlign::Left, true, false);
    ry += 20.0;
    let wh_sum = if st.cfg.wol.webhook_url.trim().is_empty() {
        tr("未配置", "Unset").to_string()
    } else {
        st.cfg.wol.webhook_method.clone()
    };
    button_rect(p, st, "wol_ssh_cfg", tr("配置 SSH 中继…", "Config SSH…"), false, rx, ry, hw, 26.0);
    button_rect(p, st, "wol_wh_cfg", &format!("Webhook ({wh_sum})"), false, rx + hw + g, ry, hw, 26.0);
    ry += 38.0;

    // Packet count + Local diagnostics
    section_title(p, &pal, tr("发送参数与体检", "Send Options & Diagnostics"), rx, &mut ry, cw);
    button_rect(
        p,
        st,
        "wol_pkt_cycle",
        &format!("{}{} {} ▾", tr("魔术包连发：", "Burst: "), st.cfg.wol.packet_count, tr("次", "pkts")),
        false,
        rx,
        ry,
        hw,
        28.0,
    );
    button_rect(p, st, "wol_diag", tr("本机网卡体检与指引", "NIC Diagnostics"), false, rx + hw + g, ry, hw, 28.0);
    ry += 36.0;

    // Full-width two-column setup & testing guide card
    let guide_y = ly.max(ry) + 10.0;
    let total_w = (rx + cw) - lx;
    let guide_h = 252.0;
    p.fill_rounded_rect(lx, guide_y, total_w, guide_h, 8.0, pal.panel_sub);
    p.stroke_rounded_rect(lx, guide_y, total_w, guide_h, 8.0, pal.panel_border, 1.0, false);

    // Card header + quick LED tip badge
    p.fill_rounded_rect(lx + 12.0, guide_y + 11.0, 3.5, 16.0, 1.5, pal.accent);
    p.draw_text(
        tr("网络唤醒完整配置与测试指引", "Wake-on-LAN Setup & Testing Guide"),
        lx + 22.0,
        guide_y + 8.0,
        320.0,
        22.0,
        12.0,
        FontWeight::Bold,
        pal.text,
        TextAlign::Left,
        true,
        false,
    );
    let led_tip = tr(
        "关机看网口灯：亮/闪=供电正常 · 熄灭=ErP未关",
        "NIC LED off after shutdown = check BIOS ErP",
    );
    let led_w = if i18n::is_en() { 268.0 } else { 286.0 };
    let led_x = lx + total_w - led_w - 12.0;
    p.fill_rounded_rect(led_x, guide_y + 9.0, led_w, 20.0, 5.0, pal.accent.with_alpha(28));
    p.draw_text(
        led_tip,
        led_x + 6.0,
        guide_y + 9.0,
        led_w - 12.0,
        20.0,
        10.0,
        FontWeight::SemiBold,
        pal.accent_text,
        TextAlign::Center,
        true,
        false,
    );
    p.draw_line(lx + 12.0, guide_y + 37.0, lx + total_w - 12.0, guide_y + 37.0, pal.divider.with_alpha(110), 1.0);

    // Left guide column: Target PC 4-step checklist
    let col_in_gap = 24.0;
    let g_col_w = (total_w - 28.0 - col_in_gap) * 0.5;
    let glx = lx + 14.0;
    let grx = glx + g_col_w + col_in_gap;
    p.draw_line(
        glx + g_col_w + col_in_gap * 0.5,
        guide_y + 44.0,
        glx + g_col_w + col_in_gap * 0.5,
        guide_y + guide_h - 12.0,
        pal.divider.with_alpha(100),
        1.0,
    );

    let mut gly = guide_y + 44.0;
    p.draw_text(
        tr("一、目标电脑（被唤醒机）准备清单", "1. Target PC Checklist"),
        glx,
        gly,
        g_col_w,
        18.0,
        11.0,
        FontWeight::SemiBold,
        pal.accent_text,
        TextAlign::Left,
        true,
        false,
    );
    gly += 22.0;
    let left_items: [(&str, f32); 4] = [
        (
            tr(
                "1. 插有线网线：绝大多数 Wi-Fi 无线网卡不支持关机唤醒，请使用有线网口连接路由器或交换机。",
                "1. Use Ethernet: most Wi-Fi cards cannot wake from shutdown; connect via wired LAN.",
            ),
            34.0,
        ),
        (
            tr(
                "2. BIOS / UEFI 设置：开启 Wake on LAN / Power On By PCI-E；务必关闭 ErP Ready / EuP / Deep Sleep（否则关机后彻底断电）。",
                "2. BIOS/UEFI: enable Wake on LAN / Power On By PCI-E and disable ErP Ready / EuP / Deep Sleep.",
            ),
            36.0,
        ),
        (
            tr(
                "3. Windows 网卡与电源：设备管理器 → 有线网卡属性 →「电源管理」勾选允许唤醒与仅幻数据包；「高级」启用魔术封包唤醒与关机网络唤醒；控制面板 → 电源选项中取消勾选「启用快速启动」。",
                "3. Windows NIC & Power: enable Wake & Magic Packet in Device Manager (Power Mgmt + Advanced: Shutdown WoL); disable Fast Startup in Control Panel.",
            ),
            56.0,
        ),
        (
            tr(
                "4. 导入 MAC 与验证：开机时点上方「扫描局域网」一键导入；关机后保持插排通电，网口灯亮或微闪即可点「立即唤醒选中」。",
                "4. Scan & Test: click Scan LAN while target PC is on to import MAC; keep AC power on after shutdown, verify NIC LED, then Wake.",
            ),
            42.0,
        ),
    ];
    for (txt, h_est) in left_items {
        p.draw_text(txt, glx, gly, g_col_w, h_est, 10.3, FontWeight::Normal, pal.text_body, TextAlign::Left, false, true);
        gly += h_est + 4.0;
    }

    // Right guide column: Remote Tailscale / Relay guide
    let mut gry = guide_y + 44.0;
    p.draw_text(
        tr("二、外网 Tailscale / 中继唤醒指引", "2. Remote Tailscale & Relay Guide"),
        grx,
        gry,
        g_col_w,
        18.0,
        11.0,
        FontWeight::SemiBold,
        pal.accent_text,
        TextAlign::Left,
        true,
        false,
    );
    gry += 22.0;
    let right_items: [(&str, f32); 4] = [
        (
            tr(
                "• 原理说明：电脑关机后系统与 Tailscale 均已离线，且三层隧道不透传局域网广播，需由目标网段内的在线节点中继转发魔术包。",
                "• Why relay: Tailscale stops on shutdown and L3 tunnels do not pass L2 broadcasts; an online LAN peer must forward the packet.",
            ),
            36.0,
        ),
        (
            tr(
                "• 方式 A · 桌面助手中继（推荐）：目标局域网另一台常开电脑运行本软件并连 Tailscale → 开启「本机作为唤醒中继节点」→ 外出电脑在「配置 Tailscale 中继」填对端 IP:端口 与密钥，设备选「Tailscale 中继」（自动绕过代理直连）。",
                "• Option A (DA Relay, recommended): run Desktop Assistant + Tailscale on an always-on LAN PC, enable local relay server, then set its Tailscale IP:port & token on your remote PC (bypasses proxy).",
            ),
            56.0,
        ),
        (
            tr(
                "• 方式 B · 群晖 NAS / Linux / OpenWrt（SSH）：NAS 连 Tailscale 并配免密 SSH →「配置 SSH 中继」填 user@100.x.y.z（默认内置 synonet --wake / wakeonlan / ether-wake），设备选「SSH 中继」。",
                "• Option B (SSH Relay): connect Synology/Linux/OpenWrt via Tailscale with key-based SSH; set user@100.x.y.z (uses synonet --wake / wakeonlan / ether-wake).",
            ),
            44.0,
        ),
        (
            tr(
                "• 方式 C · Home Assistant / 路由器：在「Webhook」填入 URL 与模板（支持 {mac} {broadcast} {port}），设备选「Webhook」。",
                "• Option C (Webhook): configure URL & body template with {mac} {broadcast} {port} for Home Assistant or router APIs.",
            ),
            34.0,
        ),
    ];
    for (txt, h_est) in right_items {
        p.draw_text(txt, grx, gry, g_col_w, h_est, 10.3, FontWeight::Normal, pal.text_body, TextAlign::Left, false, true);
        gry += h_est + 4.0;
    }

    st.content_bottom_y = guide_y + guide_h + 8.0 + st.scroll_y;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clip_content_hits_blocks_footer_overlap_and_reverse_hits_save_first() {
        let content_top = 80.0;
        let fy = 448.0;
        let mut hits = vec![
            (HitControl::Click("close".to_string()), RectF::new(900.0, 6.0, 30.0, 28.0)),
            (HitControl::Click("tab_0".to_string()), RectF::new(16.0, 44.0, 60.0, 25.0)),
        ];
        let start = hits.len();
        // Scrolled completely above viewport -> must be dropped
        hits.push((HitControl::Click("above".to_string()), RectF::new(20.0, 40.0, 200.0, 24.0)));
        // Partially crossing top edge -> clipped to content_top
        hits.push((HitControl::Click("cross_top".to_string()), RectF::new(20.0, 70.0, 200.0, 24.0)));
        // Partially crossing footer edge -> clipped to fy
        hits.push((HitControl::Click("cross_bot".to_string()), RectF::new(760.0, 440.0, 120.0, 30.0)));
        // Overflowing directly over Save button in footer -> must be dropped
        hits.push((HitControl::Click("under_save".to_string()), RectF::new(760.0, 456.0, 120.0, 32.0)));

        clip_content_hits(&mut hits, start, content_top, fy);

        let save_rc = RectF::new(770.0, fy + 10.0, 82.0, 32.0);
        hits.push((HitControl::Click("save".to_string()), save_rc));

        // Header hits preserved untouched
        assert_eq!(hits[0].1.y, 6.0);
        assert_eq!(hits[1].1.y, 44.0);
        // Out-of-viewport items removed
        assert!(!hits.iter().any(|(c, _)| matches!(c, HitControl::Click(s) if s == "above" || s == "under_save")));
        // Crossing items clipped strictly inside [content_top, fy]
        let top_rc = hits.iter().find_map(|(c, r)| matches!(c, HitControl::Click(s) if s == "cross_top").then_some(*r)).unwrap();
        assert_eq!(top_rc.y, content_top);
        assert_eq!(top_rc.y + top_rc.h, 94.0);
        let bot_rc = hits.iter().find_map(|(c, r)| matches!(c, HitControl::Click(s) if s == "cross_bot").then_some(*r)).unwrap();
        assert_eq!(bot_rc.y, 440.0);
        assert_eq!(bot_rc.y + bot_rc.h, fy);

        // Clicking on Save button hits "save" via reverse scan
        let hit_cmd = hits
            .iter()
            .rev()
            .find(|(_, rc)| rc.contains(800.0, fy + 20.0))
            .map(|(c, _)| match c {
                HitControl::Click(s) => s.as_str(),
                _ => "",
            });
        assert_eq!(hit_cmd, Some("save"));
    }

    #[test]
    fn autofit_bounds_respects_workarea_and_clamps_origin_min_8() {
        // 1080p screen with 48px bottom taskbar -> work area height = 1032
        let wa = windows::Win32::Foundation::RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1032,
        };
        // High scale carried over from 4K (2.0x) and negative/offscreen origin
        let (nx, ny, tw, th) = compute_autofit_bounds(wa, 1020.0, 760.0, 2.0, -30, -20);
        assert_eq!(tw, 1904);
        assert_eq!(th, 1016);
        assert_eq!(nx, 8);
        assert_eq!(ny, 8);
        assert!(ny + th <= wa.bottom);
        assert!(nx + tw <= wa.right);

        // Window positioned too low near taskbar gets pulled up cleanly
        let (nx2, ny2, tw2, th2) = compute_autofit_bounds(wa, 960.0, 620.0, 1.25, 1400, 700);
        assert!(nx2 >= 8 && nx2 + tw2 <= wa.right - 8);
        assert!(ny2 >= 8 && ny2 + th2 <= wa.bottom - 8);
    }
}
