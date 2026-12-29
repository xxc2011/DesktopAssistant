use anyhow::Result;
use do_core::app_info;
use do_core::clipboard_store::ClipboardStore;
use do_core::config::{AppConfig, BoxSpec};
use do_core::config_location;
use do_core::desktop_model;
use do_core::diag;
use do_core::diagnostics;
use do_core::hotkeys::{self, ParseResult, WM_HOTKEY};
use do_core::i18n::{self, tr};
use do_core::native::{self, to_wide, DesktopRightClick, FolderWatch};
use do_core::note_store;
use do_core::palette::Palette;
use do_search::double_ctrl::DoubleCtrlHook;
use do_search::engine::FastSearchEngine;
use do_search::mem_trim;
use do_services::autoclicker;
use do_services::clipboard_hook::{ClipboardHook, WM_CLIPBOARDUPDATE};
use do_services::hello_auth;
use do_services::monitor::{self, MonitorHost};
use do_services::ntp;
use do_services::updater::{self, UpdateInfo};
use do_services::wallpaper;
use do_services::weather;
use do_ui::boss_window::{BlackoutWindow, BossWindow};
use do_ui::dialogs::{self, NoteEditOutcome};
use do_ui::menu::{show_popup_menu, MenuEntry, TrayIcon, WM_TRAY_ICON};
use do_ui::overlay::{
    OverlayAction, OverlayWindow, WM_OVERLAY_DESKTOP_RCLICK, WM_OVERLAY_REPAINT,
};
use do_ui::screenshot_window;
use do_ui::search_window::SearchWindow;
use do_ui::settings_window;
use parking_lot::Mutex;
use std::collections::VecDeque;
use std::sync::Arc;
use std::thread;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    RegisterHotKey, UnregisterHotKey, HOT_KEY_MODIFIERS,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW,
    GetWindowLongPtrW, KillTimer, PostMessageW, PostQuitMessage, RegisterClassW,
    RegisterWindowMessageW, SetTimer, SetWindowLongPtrW, TranslateMessage, GWLP_USERDATA, HMENU,
    MSG, WM_APP, WM_CLOSE, WM_ENDSESSION, WM_LBUTTONDBLCLK, WM_RBUTTONUP, WM_TIMER, WNDCLASSW,
};

const WM_CTRL_ACTION: u32 = WM_APP + 300;
const WM_CTRL_WEATHER_READY: u32 = WM_APP + 301;
const WM_CTRL_DESKTOP_CHANGED: u32 = WM_APP + 302;
const WM_CTRL_OPEN_SEARCH: u32 = WM_APP + 303;
const WM_CTRL_UPDATE_READY: u32 = WM_APP + 304;
const WM_CTRL_UPDATE_APPLIED: u32 = WM_APP + 305;
const WM_CTRL_PREVIEW_BOSS: u32 = WM_APP + 306;
const WM_CTRL_TEST_SCREEN_OFF: u32 = WM_APP + 307;
const WM_CTRL_FULLSCREEN_SHOT: u32 = WM_APP + 308;
const WM_CTRL_OPEN_TRANSLATE: u32 = WM_APP + 309;
const WM_CTRL_WAKE_SCREEN_OFF: u32 = WM_APP + 310;
const WM_CTRL_TOGGLE_OVERLAY: u32 = WM_APP + 311;
const WM_CTRL_REMINDER_COUNTDOWN: u32 = WM_APP + 312;
const WM_CTRL_REMINDER_FIRE: u32 = WM_APP + 313;

const TIMER_TEST_SCREEN_OFF: usize = 99;

const HK_TOGGLE: i32 = 1;
const HK_ORGANIZE: i32 = 2;
const HK_NEW_NOTE: i32 = 3;
const HK_SEARCH: i32 = 4;
const HK_NEW_BOX: i32 = 5;
const HK_SCREENSHOT: i32 = 6;
const HK_SCREENSHOT_FULL: i32 = 7;
const HK_SCREENSHOT_WIN: i32 = 8;
const HK_SCREEN_OFF: i32 = 11;
const HK_BOSS_KEY: i32 = 12;
const HK_TRANSLATE: i32 = 13;
const HK_CLICKER_TOGGLE: i32 = 9;
const HK_CLICKER_LOCK: i32 = 10;
const HK_REC: i32 = 14;
const HK_PIN_TOGGLE: i32 = 15;
const HK_PIN_PASSTHROUGH: i32 = 16;
const HK_CLIP_BASE: i32 = 100;

const TIMER_MONITOR_PUSH: usize = 201;
const TIMER_NATIVE_ICONS: usize = 202;
const TIMER_WALLPAPER_ROLL: usize = 203;
const TIMER_WEATHER_POLL: usize = 204;
const TIMER_SHUTDOWN_TICK: usize = 205;
const TIMER_UPDATE_POLL: usize = 206;

pub struct StartOptions {
    pub reset_layout: bool,
    pub open_settings: bool,
    pub settings_page: Option<String>,
    pub new_note: bool,
}

struct ControllerState {
    host_hwnd: HWND,
    cfg: Arc<Mutex<AppConfig>>,
    clipboard: Arc<ClipboardStore>,
    clipboard_hook: Option<ClipboardHook>,
    tray: TrayIcon,
    overlay: OverlayWindow,
    search: SearchWindow,
    monitor: Option<MonitorHost>,
    folder_watch: Option<FolderWatch>,
    pending_actions: Arc<Mutex<VecDeque<OverlayAction>>>,
    pending_weather: Arc<Mutex<Option<weather::WeatherReport>>>,
    screenshot_open: bool,
    ntp_syncing: bool,
    native_icon_fails: u32,
    boss_wnd: Option<BossWindow>,
    blackout_wnd: Option<BlackoutWindow>,
    last_full_shot: Option<std::time::Instant>,
    shutdown_warn_open: Arc<std::sync::atomic::AtomicBool>,
    taskbar_created_msg: u32,
    last_search_index_sig: String,
    last_weather_sig: (bool, bool, String),
}

pub fn run_app(opts: StartOptions) -> Result<()> {
    diagnostics::resource_watch_start();
    diagnostics::startup_mark("启动准备");

    // First-run / ask-every-start config location check
    if config_location::needs_ask() {
        if let Some((choice, copy)) = dialogs::show_config_location_dialog() {
            let old_dir = config_location::effective_dir();
            let new_dir = config_location::resolve_choice_dir(&choice);
            if copy {
                let _ = config_location::copy_data(&old_dir, &new_dir);
            }
            let _ = config_location::save_choice(&choice);
        }
    }

    let mut cfg_val = AppConfig::load();
    i18n::init_language(&cfg_val.general.language);
    if opts.reset_layout {
        let _ = cfg_val.reset_layout();
    }
    do_ui::d2d::set_global_font_scale(cfg_val.appearance.font_scale as f32);
    do_ui::d2d::set_global_font_family(&cfg_val.appearance.font_family);
    do_ui::d2d::set_global_text_scale(cfg_val.appearance.text_scale as f32);
    screenshot_window::ensure_shutter_sound_extracted();
    let pal = Palette::for_theme(&cfg_val.appearance.theme);
    do_ui::d2d::set_global_palette(pal);

    let clipboard = Arc::new(ClipboardStore::new());
    clipboard.load(cfg_val.clipboard.max_items);

    note_store::set_max_count(cfg_val.notes.max_count);
    note_store::set_allow_hello(cfg_val.notes.allow_hello);
    note_store::trim_to_max();
    diagnostics::startup_mark("读配置与便条");

    let cfg = Arc::new(Mutex::new(cfg_val));
    let pending_actions: Arc<Mutex<VecDeque<OverlayAction>>> = Arc::new(Mutex::new(VecDeque::new()));
    let pending_weather: Arc<Mutex<Option<weather::WeatherReport>>> = Arc::new(Mutex::new(None));

    // Create hidden host window for TrayIcon, WM_HOTKEY, WM_CLIPBOARDUPDATE, and timers
    let host_hwnd = create_host_window()?;
    let host_raw = host_hwnd.0 as isize;

    let actions_q = pending_actions.clone();
    let on_overlay_action = Arc::new(move |act: OverlayAction| {
        actions_q.lock().push_back(act);
        unsafe {
            let _ = PostMessageW(HWND(host_raw as *mut _), WM_CTRL_ACTION, WPARAM(0), LPARAM(0));
        }
    });

    let mut overlay = OverlayWindow::new(cfg.clone(), pal, clipboard.clone(), on_overlay_action)?;
    overlay.set_auto_start_flag(settings_window::get_auto_start());
    overlay.show();
    diagnostics::startup_mark("窗口显示");

    let (auto_org, first_run) = {
        let g = cfg.lock();
        (g.general.auto_organize_on_start, g.first_run)
    };
    if auto_org || first_run {
        overlay.refresh_items();
        overlay.arrange_if_needed();
        if first_run {
            let mut g = cfg.lock();
            g.first_run = false;
            let _ = g.save(false);
        }
    } else {
        overlay.refresh_items();
    }

    let cfg_for_limit = cfg.clone();
    let search = SearchWindow::new(
        &cfg.lock(),
        pal,
        Arc::new(move |new_lim: i32| {
            let mut g = cfg_for_limit.lock();
            g.search.result_limit = new_lim;
            let _ = g.save(false);
        }),
    )?;

    let tray = TrayIcon::new(host_hwnd);
    let clipboard_hook = Some(ClipboardHook::attach(host_hwnd));

    // Desktop right-click & double-click empty desktop low-level hook
    let ov_raw = overlay.hwnd().0 as isize;
    DesktopRightClick::set_dblclick_handler(Arc::new(move || unsafe {
        let _ = PostMessageW(
            HWND(host_raw as *mut _),
            WM_CTRL_TOGGLE_OVERLAY,
            WPARAM(0),
            LPARAM(0),
        );
    }));
    DesktopRightClick::start(Arc::new(move |sx, sy| unsafe {
        let _ = PostMessageW(
            HWND(ov_raw as *mut _),
            WM_OVERLAY_DESKTOP_RCLICK,
            WPARAM(sx as usize),
            LPARAM(sy as isize),
        );
    }));

    // Double-Ctrl hook -> opens/toggles SearchWindow
    let dc_enabled = {
        let g = cfg.lock();
        g.search.enabled && g.search.double_ctrl
    };
    DoubleCtrlHook::start(
        dc_enabled,
        Arc::new(move || unsafe {
            let _ = PostMessageW(
                HWND(host_raw as *mut _),
                WM_CTRL_OPEN_SEARCH,
                WPARAM(0),
                LPARAM(0),
            );
        }),
    );

    // Desktop folder watcher
    let fw = FolderWatch::new(move || unsafe {
        let _ = PostMessageW(
            HWND(host_raw as *mut _),
            WM_CTRL_DESKTOP_CHANGED,
            WPARAM(0),
            LPARAM(0),
        );
    });
    let watch_dirs = collect_watch_dirs(&cfg.lock());
    fw.sync(&watch_dirs);

    let taskbar_created_msg =
        unsafe { RegisterWindowMessageW(PCWSTR(to_wide("TaskbarCreated").as_ptr())) };
    let initial_search_sig = do_search::engine::index_config_signature(&cfg.lock().search);

    let initial_weather_sig = {
        let g = cfg.lock();
        (g.weather.enabled, g.weather.auto_locate, g.weather.city_code.clone())
    };
    let mut st = Box::new(ControllerState {
        host_hwnd,
        cfg: cfg.clone(),
        clipboard,
        clipboard_hook,
        tray,
        overlay,
        search,
        monitor: None,
        folder_watch: Some(fw),
        pending_actions,
        pending_weather,
        screenshot_open: false,
        ntp_syncing: false,
        native_icon_fails: 0,
        boss_wnd: None,
        blackout_wnd: None,
        last_full_shot: None,
        shutdown_warn_open: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        taskbar_created_msg,
        last_search_index_sig: initial_search_sig,
        last_weather_sig: initial_weather_sig,
    });

    // Sync global proxy early before any startup network calls (weather / wallpaper / update)
    do_services::net::set_proxy_config(&st.cfg.lock().proxy);

    // Sanitize stale scheduled shutdown timestamps on startup so old one-shot tasks never fire unexpectedly
    {
        let now = do_services::shutdown::now_unix_ts();
        let mut g = st.cfg.lock();
        if g.shutdown.enabled && g.shutdown.target_unix_ts <= now {
            if g.shutdown.mode == "at_time" && g.shutdown.repeat_daily {
                g.shutdown.target_unix_ts =
                    do_services::shutdown::compute_target_ts(&g.shutdown, now).unwrap_or(0);
            } else {
                g.shutdown.enabled = false;
                g.shutdown.target_unix_ts = 0;
            }
            let _ = g.save(false);
        }
    }

    let _fullshot_hook = hotkeys::FullscreenShotHook::install(host_hwnd, WM_CTRL_FULLSCREEN_SHOT);

    apply_runtime_settings(&mut st);
    diagnostics::startup_mark("首屏就绪");

    // Import SYSTEM NTP task result if present
    {
        let mut g = st.cfg.lock();
        ntp::import_task_result(&mut g);
    }

    // Background warmup: Windows Hello availability, Weather, Wallpaper, FastSearchEngine
    thread::spawn(|| {
        let _ = hello_auth::check_availability(false);
    });
    trigger_weather_refresh(&mut st, false);
    init_wallpaper_async(&st);
    {
        let ncfg = st.cfg.lock().ntp.clone();
        if ncfg.enabled && ncfg.auto_sync && !diagnostics::is_elevated() {
            thread::spawn(move || {
                if ntp::query_ntp_task(ncfg.task_registered, ncfg.task_hours, &ncfg.task_exe).exists {
                    use std::os::windows::process::CommandExt;
                    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
                    let _ = std::process::Command::new("schtasks.exe")
                        .args(["/Run", "/TN", ntp::NTP_TASK_NAME])
                        .creation_flags(CREATE_NO_WINDOW)
                        .output();
                }
            });
        }
    }

    {
        let scfg = st.cfg.lock().search.clone();
        let ql_dir = scfg.quicklook_dir.clone();
        if scfg.enabled {
            mem_trim::start_sampler();
            FastSearchEngine::instance().start(scfg);
        }
        thread::spawn(move || {
            for _ in 0..10 {
                if FastSearchEngine::instance().live_count() > 0 {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(400));
            }
            let _ = do_ui::search_window::resolve_quicklook_exe(&ql_dir);
        });
    }

    // Startup silent update check (always runs 5s after startup when auto-check is enabled)
    if st.cfg.lock().general.check_update {
        let cfg_ref = st.cfg.clone();
        let hwnd_val = host_hwnd.0 as isize;
        thread::spawn(move || {
            thread::sleep(std::time::Duration::from_secs(5));
            spawn_update_check_worker(cfg_ref, hwnd_val, false);
        });
    }

    // Timers
    unsafe {
        let ptr = &mut *st as *mut ControllerState;
        SetWindowLongPtrW(host_hwnd, GWLP_USERDATA, ptr as isize);
        let _ = SetTimer(host_hwnd, TIMER_MONITOR_PUSH, 1000, None);
        let _ = SetTimer(host_hwnd, TIMER_NATIVE_ICONS, 15_000, None);
        let _ = SetTimer(host_hwnd, TIMER_WALLPAPER_ROLL, 600_000, None);
        let _ = SetTimer(host_hwnd, TIMER_WEATHER_POLL, 1_800_000, None);
        let _ = SetTimer(host_hwnd, TIMER_SHUTDOWN_TICK, 5_000, None);
        let _ = SetTimer(host_hwnd, TIMER_UPDATE_POLL, 1_800_000, None);
    }
    do_services::reminders::start_worker(
        Arc::clone(&cfg),
        host_hwnd.0 as isize,
        WM_CTRL_REMINDER_COUNTDOWN,
        WM_CTRL_REMINDER_FIRE,
    );
    do_services::wol::sync_relay_server(&st.cfg.lock().wol.relay_server);

    diagnostics::startup_finish();

    // Post-startup CLI triggers & one-time first-run Settings guide
    if opts.new_note {
        new_note_action(&mut st);
    }
    if opts.open_settings {
        open_settings_action(&mut st, opts.settings_page.as_deref());
    } else {
        let show_first_guide = {
            let mut g = st.cfg.lock();
            if !g.general.first_run_guide_shown {
                g.general.first_run_guide_shown = true;
                let _ = g.save(false);
                true
            } else {
                false
            }
        };
        if show_first_guide {
            dialogs::msg_info(
                tr("欢迎使用桌面助手", "Welcome to Desktop Assistant"),
                tr(
                    "使用前请详细看看设置选项（如快捷键、搜索范围与索引上限、网络代理、定时关机、外观主题等），以便按您的习惯使用。\n\n点击「确定」后将自动打开设置窗口（此提示仅在首次运行时显示一次）。",
                    "Before using Desktop Assistant, please review the Settings options (hotkeys, search scope & index limit, network proxy, scheduled shutdown, theme, etc.).\n\nClick OK to open Settings automatically (shown once on first run).",
                ),
            );
            open_settings_action(&mut st, None);
        }
    }

    // Win32 message loop
    unsafe {
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, HWND::default(), 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    // Clean shutdown: restore native desktop icons, unregister hooks & hotkeys
    shutdown_clean(&mut st);
    Ok(())
}

fn create_host_window() -> Result<HWND> {
    unsafe {
        let hinst = GetModuleHandleW(None)?;
        let cls = to_wide("DesktopOrganizerHostWnd");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(host_wnd_proc),
            hInstance: hinst.into(),
            lpszClassName: PCWSTR(cls.as_ptr()),
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);
        let hwnd = CreateWindowExW(
            Default::default(),
            PCWSTR(cls.as_ptr()),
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
        )?;
        Ok(hwnd)
    }
}

unsafe extern "system" fn host_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut ControllerState;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let st = &mut *ptr;

    match msg {
        WM_HOTKEY => {
            let id = wparam.0 as i32;
            handle_hotkey(st, id);
            return LRESULT(0);
        }
        WM_CLIPBOARDUPDATE => {
            let enabled = st.cfg.lock().clipboard.enabled;
            if let Some(ref hook) = st.clipboard_hook {
                hook.on_clipboard_update(&st.clipboard, enabled);
            }
            if st.overlay.is_visible() {
                st.overlay.repaint();
            }
            return LRESULT(0);
        }
        WM_TRAY_ICON => {
            let evt = (lparam.0 & 0xFFFF) as u32;
            if evt == WM_LBUTTONDBLCLK {
                toggle_overlay(st);
            } else if evt == WM_RBUTTONUP {
                show_tray_menu(st);
            }
            return LRESULT(0);
        }
        WM_CTRL_ACTION => {
            loop {
                let next = st.pending_actions.lock().pop_front();
                match next {
                    Some(act) => handle_overlay_action(st, act),
                    None => break,
                }
            }
            return LRESULT(0);
        }
        WM_CTRL_WEATHER_READY => {
            if let Some(rep) = st.pending_weather.lock().take() {
                st.overlay.set_weather(rep);
            }
            return LRESULT(0);
        }
        WM_CTRL_DESKTOP_CHANGED => {
            let (auto_collect, paused) = {
                let g = st.cfg.lock();
                (g.general.auto_collect_new, g.general.paused)
            };
            if auto_collect && !paused {
                st.overlay.refresh_items();
            }
            return LRESULT(0);
        }
        WM_CTRL_OPEN_SEARCH => {
            if !native::is_foreground_fullscreen() && st.cfg.lock().search.enabled {
                st.search.toggle();
            }
            return LRESULT(0);
        }
        WM_CTRL_UPDATE_READY => {
            if lparam.0 != 0 {
                let boxed = unsafe { Box::from_raw(lparam.0 as *mut (bool, Result<Option<UpdateInfo>, String>)) };
                let (manual, res) = *boxed;
                match res {
                    Ok(Some(info)) => {
                        let hwnd_val = st.host_hwnd.0 as isize;
                        let on_restart: Arc<dyn Fn() + Send + Sync> = Arc::new(move || unsafe {
                            let _ = PostMessageW(
                                HWND(hwnd_val as *mut _),
                                WM_CTRL_UPDATE_APPLIED,
                                WPARAM(0),
                                LPARAM(0),
                            );
                        });
                        do_ui::update_window::open_update_prompt(info, manual, on_restart);
                    }
                    Ok(None) if manual => {
                        let msg = if do_core::i18n::is_en() {
                            format!("You are already on the latest version (v{}).", app_info::VERSION)
                        } else {
                            format!("当前已是最新版本（v{}）。", app_info::VERSION)
                        };
                        dialogs::msg_info(tr("检查更新", "Check for Updates"), &msg);
                    }
                    Err(e) if manual => {
                        let msg = format!("{}{}", tr("检查更新失败：", "Update check failed: "), e);
                        dialogs::msg_warn(tr("检查更新", "Check for Updates"), &msg);
                    }
                    _ => {}
                }
            }
            return LRESULT(0);
        }
        WM_CTRL_UPDATE_APPLIED => {
            if lparam.0 == 0 {
                unsafe { PostQuitMessage(0) };
                return LRESULT(0);
            }
            let boxed = unsafe { Box::from_raw(lparam.0 as *mut Result<(), (String, String)>) };
            match *boxed {
                Ok(()) => unsafe { PostQuitMessage(0) },
                Err((err, fallback_url)) => {
                    let msg = format!(
                        "{}{}\n\n{}",
                        tr("自动下载更新失败：", "Auto-update download failed: "),
                        err,
                        tr("是否打开官网手动下载？", "Open website to download manually?")
                    );
                    if dialogs::ask_yes_no(tr("自动更新", "Auto Update"), &msg) {
                        let _ = native::shell_open(&fallback_url, "open", "");
                    }
                }
            }
            return LRESULT(0);
        }
        WM_CTRL_PREVIEW_BOSS => {
            let style = if wparam.0 == 1 { "wps" } else { "office" };
            if st.boss_wnd.is_none() {
                st.boss_wnd = BossWindow::create(style);
            }
            if let Some(ref bw) = st.boss_wnd {
                bw.toggle(style);
            }
            return LRESULT(0);
        }
        WM_CTRL_TEST_SCREEN_OFF => {
            if st.blackout_wnd.is_none() {
                st.blackout_wnd = BlackoutWindow::create();
            }
            if let Some(ref mut bw) = st.blackout_wnd {
                bw.show();
                unsafe {
                    let _ = SetTimer(hwnd, TIMER_TEST_SCREEN_OFF, 2500, None);
                }
            }
            return LRESULT(0);
        }
        WM_CTRL_WAKE_SCREEN_OFF => {
            unsafe {
                let _ = KillTimer(hwnd, TIMER_TEST_SCREEN_OFF);
            }
            if let Some(ref mut bw) = st.blackout_wnd {
                bw.hide();
            }
            return LRESULT(0);
        }
        WM_CTRL_TOGGLE_OVERLAY => {
            toggle_overlay(st);
            return LRESULT(0);
        }
        WM_CTRL_OPEN_TRANSLATE => {
            let mode_override = match wparam.0 {
                1 => Some("zh2en"),
                2 => Some("en2zh"),
                0 => Some("auto"),
                _ => None,
            };
            open_translate_action(st, "", mode_override);
            return LRESULT(0);
        }
        WM_CTRL_FULLSCREEN_SHOT => {
            start_fullscreen_screenshot_action(st);
            return LRESULT(0);
        }
        WM_CTRL_REMINDER_COUNTDOWN => {
            st.overlay.repaint();
            return LRESULT(0);
        }
        WM_CTRL_REMINDER_FIRE => {
            st.overlay.repaint();
            let (sound, theme) = {
                let g = st.cfg.lock();
                (g.reminders.sound_enabled, g.appearance.theme.clone())
            };
            let fired = do_services::reminders::take_pending_fired();
            for item in fired {
                let n = item.name;
                let t = item.time_str;
                let th = theme.clone();
                thread::spawn(move || {
                    dialogs::show_reminder_alarm_popup(&n, &t, sound, &th);
                });
            }
            return LRESULT(0);
        }
        WM_TIMER => {
            if wparam.0 == TIMER_TEST_SCREEN_OFF {
                unsafe {
                    let _ = KillTimer(hwnd, TIMER_TEST_SCREEN_OFF);
                }
                if let Some(ref mut bw) = st.blackout_wnd {
                    bw.hide();
                }
                return LRESULT(0);
            }
            match wparam.0 {
                TIMER_MONITOR_PUSH => {
                    if let Some(ref mon) = st.monitor {
                        let snap = mon.snapshot();
                        st.overlay.set_monitor_snapshot(snap);
                    }
                    if let Some(notice) = autoclicker::take_auto_stop_notice() {
                        screenshot_window::show_toast_async(
                            tr("连点已自动停止", "Auto Clicker Stopped").to_string(),
                            notice.clone(),
                            4000,
                            true,
                        );
                        if st.cfg.lock().general.show_tray_icon {
                            st.tray.show_balloon(tr("鼠标连点", "Auto Clicker"), &notice);
                        }
                    }
                }
                TIMER_NATIVE_ICONS => {
                    if st.cfg.lock().general.hide_native_icons && st.overlay.is_visible() {
                        if native::set_native_icons_visible(false) {
                            st.native_icon_fails = 0;
                        } else {
                            st.native_icon_fails += 1;
                            if st.native_icon_fails >= 3 {
                                native::desktop_layer_invalidate();
                                st.native_icon_fails = 0;
                            }
                        }
                    }
                }
                TIMER_WALLPAPER_ROLL => {
                    if wallpaper::should_roll_today(&st.cfg.lock().wallpaper) {
                        init_wallpaper_async(st);
                    }
                }
                TIMER_WEATHER_POLL => {
                    trigger_weather_refresh(st, false);
                }
                TIMER_SHUTDOWN_TICK => {
                    check_scheduled_shutdown(st);
                    do_services::wol::tick_scheduled_wakes(&st.cfg);
                }
                TIMER_UPDATE_POLL => {
                    maybe_run_scheduled_update_check(st);
                }
                _ => {}
            }
            return LRESULT(0);
        }
        WM_CLOSE => {
            unsafe { PostQuitMessage(0) };
            return LRESULT(0);
        }
        WM_ENDSESSION => {
            if wparam.0 != 0 {
                shutdown_clean(st);
            }
            return LRESULT(0);
        }
        _ => {
            if msg != 0 && msg == st.taskbar_created_msg {
                let (show, tip) = (
                    st.cfg.lock().general.show_tray_icon,
                    format!("{} {}", app_info::display_name(), app_info::VERSION),
                );
                if show {
                    st.tray.readd(&tip);
                }
                return LRESULT(0);
            }
        }
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

fn apply_runtime_settings(st: &mut ControllerState) {
    let cfg = st.cfg.lock().clone();
    do_services::net::set_proxy_config(&cfg.proxy);
    i18n::init_language(&cfg.general.language);
    let pal = Palette::for_theme(&cfg.appearance.theme);
    do_ui::d2d::set_global_palette(pal);
    do_ui::d2d::set_global_font_scale(cfg.appearance.font_scale as f32);
    do_ui::d2d::set_global_font_family(&cfg.appearance.font_family);
    do_ui::d2d::set_global_text_scale(cfg.appearance.text_scale as f32);

    if settings_window::get_auto_start() != cfg.general.auto_start {
        settings_window::set_auto_start(cfg.general.auto_start);
    }
    st.overlay.set_auto_start_flag(cfg.general.auto_start);
    st.overlay.sync_dpi();
    st.overlay.set_palette(pal);
    st.search.update_theme_and_cfg(&cfg, pal);

    let next_search_sig = do_search::engine::index_config_signature(&cfg.search);
    if next_search_sig != st.last_search_index_sig {
        st.last_search_index_sig = next_search_sig;
        FastSearchEngine::instance().update_config(cfg.search.clone());
        if cfg.search.enabled {
            FastSearchEngine::instance().rebuild_async();
        }
    }

    let tip = format!("{} {}", app_info::display_name(), app_info::VERSION);
    st.tray.set_visible(cfg.general.show_tray_icon, &tip);

    let overlay_vis = st.overlay.is_visible();
    DesktopRightClick::set_enabled(cfg.general.takeover_desktop_right_click && overlay_vis);
    DesktopRightClick::set_dblclick_enabled(cfg.general.double_click_desktop_toggle);
    if !cfg.general.takeover_desktop_right_click || !overlay_vis {
        native::ensure_defview_visible();
    }
    let should_hide_native = cfg.general.hide_native_icons && overlay_vis;
    let _ = native::set_native_icons_visible(!should_hide_native);

    DoubleCtrlHook::set_enabled(cfg.search.enabled && cfg.search.double_ctrl);
    weather::set_ttl_hours(cfg.weather.refresh_hours);
    let next_weather_sig = (
        cfg.weather.enabled,
        cfg.weather.auto_locate,
        cfg.weather.city_code.clone(),
    );
    if next_weather_sig != st.last_weather_sig {
        st.last_weather_sig = next_weather_sig;
        if cfg.weather.enabled {
            trigger_weather_refresh(st, true);
        }
    }
    st.clipboard.set_max_items(cfg.clipboard.max_items);
    note_store::set_max_count(cfg.notes.max_count);
    note_store::set_allow_hello(cfg.notes.allow_hello);

    register_hotkeys(st, &cfg);
    let _ = ntp::cleanup_legacy_tasks();
    do_services::wol::sync_relay_server(&cfg.wol.relay_server);
    restart_monitor(st, &cfg);
}

fn unregister_all_hotkeys(hwnd: HWND) {
    unsafe {
        for id in [
            HK_TOGGLE,
            HK_ORGANIZE,
            HK_NEW_NOTE,
            HK_SEARCH,
            HK_NEW_BOX,
            HK_SCREENSHOT,
            HK_SCREENSHOT_FULL,
            HK_SCREENSHOT_WIN,
            HK_SCREEN_OFF,
            HK_BOSS_KEY,
            HK_TRANSLATE,
            HK_CLICKER_TOGGLE,
            HK_CLICKER_LOCK,
            HK_REC,
            HK_PIN_TOGGLE,
            HK_PIN_PASSTHROUGH,
        ] {
            let _ = UnregisterHotKey(hwnd, id);
        }
        for i in 0..10 {
            let _ = UnregisterHotKey(hwnd, HK_CLIP_BASE + i);
        }
    }
}

fn register_hotkeys(st: &ControllerState, cfg: &AppConfig) {
    let hwnd = st.host_hwnd;
    unregister_all_hotkeys(hwnd);
    let reg = |id: i32, spec: &str| {
        let p = hotkeys::parse(spec);
        if p.result == ParseResult::Ok {
            unsafe {
                if RegisterHotKey(hwnd, id, HOT_KEY_MODIFIERS(p.mods), p.vk).is_err() {
                    let cand = hotkeys::active_grabber_candidates();
                    diag::event(&format!("热键注册失败（可能冲突）: {} (id={}) | {}", spec, id, cand));
                }
            }
        }
    };
    reg(HK_TOGGLE, &cfg.hotkeys.toggle);
    reg(HK_ORGANIZE, &cfg.hotkeys.organize);
    reg(HK_NEW_NOTE, &cfg.hotkeys.new_note);
    reg(HK_NEW_BOX, &cfg.hotkeys.new_box);
    if cfg.search.enabled {
        reg(HK_SEARCH, &cfg.hotkeys.search);
    }
    if cfg.screenshot.enabled {
        reg(HK_SCREENSHOT, &cfg.screenshot.hotkey);
        reg(HK_SCREENSHOT_FULL, &cfg.screenshot.fullscreen_hotkey);
        reg(HK_SCREENSHOT_WIN, &cfg.screenshot.window_hotkey);
        reg(HK_REC, &cfg.screenshot.rec_hotkey);
        reg(HK_PIN_TOGGLE, &cfg.screenshot.pin_toggle_all_hotkey);
        reg(HK_PIN_PASSTHROUGH, &cfg.screenshot.pin_passthrough_hotkey);
    }
    hotkeys::FullscreenShotHook::update_hotkey(
        cfg.screenshot.enabled,
        &cfg.screenshot.fullscreen_hotkey,
    );
    if cfg.quick_actions.screen_off_enabled {
        reg(HK_SCREEN_OFF, &cfg.quick_actions.screen_off_hotkey);
    }
    if cfg.quick_actions.boss_key_enabled {
        reg(HK_BOSS_KEY, &cfg.quick_actions.boss_key_hotkey);
    }
    if cfg.translate.enabled {
        reg(HK_TRANSLATE, &cfg.translate.hotkey);
    }
    if cfg.clipboard.enabled {
        for (i, s) in cfg.clipboard.slot_hotkeys.iter().take(10).enumerate() {
            reg(HK_CLIP_BASE + i as i32, s);
        }
    }
    if cfg.auto_clicker.enabled {
        let reg_fn = |id: i32, spec: &str| {
            let p = hotkeys::parse_allow_fn_key(spec);
            if p.result == ParseResult::Ok {
                unsafe {
                    if RegisterHotKey(hwnd, id, HOT_KEY_MODIFIERS(p.mods), p.vk).is_err() {
                        let cand = hotkeys::active_grabber_candidates();
                        diag::event(&format!("热键注册失败（可能冲突）: {} (id={}) | {}", spec, id, cand));
                    }
                }
            }
        };
        reg_fn(HK_CLICKER_TOGGLE, &cfg.auto_clicker.toggle_hotkey);
        reg_fn(HK_CLICKER_LOCK, &cfg.auto_clicker.lock_hotkey);
    }
}

fn restart_monitor(st: &mut ControllerState, cfg: &AppConfig) {
    let wanted: Vec<String> = if cfg.monitor.enabled {
        cfg.monitor
            .enabled_module_ids()
            .into_iter()
            .map(|s| s.to_string())
            .collect()
    } else {
        Vec::new()
    };

    if wanted.is_empty() {
        st.monitor = None;
        return;
    }
    if let Some(ref m) = st.monitor {
        if m.modules() == wanted.as_slice() {
            m.set_net_adapter(&cfg.monitor.net_adapter);
            m.set_paused(!st.overlay.is_visible());
            return;
        }
    }
    st.monitor = Some(MonitorHost::start_with_adapter(
        wanted,
        cfg.monitor.net_adapter.clone(),
    ));
    // If running non-elevated and the elevated sensor host isn't connected yet:
    // 1. If scheduled task exists, silently trigger it without any UAC prompt.
    // 2. Otherwise, auto-elevate ONLY `--sensor-host --register-task` once per session.
    if !diagnostics::is_elevated() && monitor::sensor_client_try_fresh().is_none() {
        static AUTO_ELEVATE_TRIED: std::sync::atomic::AtomicBool =
            std::sync::atomic::AtomicBool::new(false);
        let parent_pid = std::process::id();
        thread::spawn(move || {
            // Brief grace wait so any exiting prior `--sensor-host` releases its instance before `/Run`.
            thread::sleep(std::time::Duration::from_millis(350));
            if ntp::query_sensor_task() {
                use std::os::windows::process::CommandExt;
                const CREATE_NO_WINDOW: u32 = 0x0800_0000;
                let run_task = || {
                    std::process::Command::new("schtasks.exe")
                        .args(["/Run", "/TN", ntp::SENSOR_TASK_NAME])
                        .creation_flags(CREATE_NO_WINDOW)
                        .status()
                        .map(|s| s.success())
                        .unwrap_or(false)
                };
                if run_task() {
                    thread::sleep(std::time::Duration::from_millis(2000));
                    if monitor::sensor_client_try_fresh().is_none() {
                        let _ = run_task();
                    }
                    return;
                }
            }
            if !AUTO_ELEVATE_TRIED.swap(true, std::sync::atomic::Ordering::SeqCst) {
                let extra = format!("--sensor-host --parent-pid {} --register-task", parent_pid);
                let _ = diagnostics::restart_as_admin(&extra);
            }
        });
    }
}

fn handle_hotkey(st: &mut ControllerState, id: i32) {
    if id != HK_SCREENSHOT_FULL && native::is_foreground_fullscreen() {
        return;
    }
    match id {
        HK_TOGGLE => toggle_overlay(st),
        HK_ORGANIZE => {
            if st.cfg.lock().general.hide_native_icons {
                native::desktop_layer_invalidate();
                let _ = native::set_native_icons_visible(false);
            }
            st.overlay.refresh_items();
        }
        HK_NEW_NOTE => new_note_action(st),
        HK_NEW_BOX => new_pin_box_action(st),
        HK_SEARCH => {
            if st.cfg.lock().search.enabled {
                st.search.toggle();
            }
        }
        HK_SCREENSHOT => start_screenshot_action(st),
        HK_SCREENSHOT_FULL => start_fullscreen_screenshot_action(st),
        HK_SCREENSHOT_WIN => start_window_screenshot_action(st),
        HK_REC => {
            let scfg = st.cfg.lock().screenshot.clone();
            if scfg.enabled {
                launch_recorder(scfg, None);
            }
        }
        HK_PIN_TOGGLE => do_ui::pin_window::toggle_all_visibility(),
        HK_PIN_PASSTHROUGH => do_ui::pin_window::toggle_passthrough_active(),
        HK_SCREEN_OFF => {
            unsafe {
                let _ = KillTimer(st.host_hwnd, TIMER_TEST_SCREEN_OFF);
            }
            if st.blackout_wnd.is_none() {
                st.blackout_wnd = BlackoutWindow::create();
            }
            let (block_keys, hk) = {
                let g = st.cfg.lock();
                (
                    g.quick_actions.screen_off_block_keys,
                    g.quick_actions.screen_off_hotkey.clone(),
                )
            };
            if let Some(ref mut bw) = st.blackout_wnd {
                let _ = bw.toggle(block_keys, st.host_hwnd, WM_CTRL_WAKE_SCREEN_OFF, &hk);
            }
        }
        HK_BOSS_KEY => {
            let style = st.cfg.lock().quick_actions.boss_style.clone();
            if st.boss_wnd.is_none() {
                st.boss_wnd = BossWindow::create(&style);
            }
            if let Some(ref bw) = st.boss_wnd {
                bw.toggle(&style);
            }
        }
        HK_TRANSLATE => {
            if st.cfg.lock().translate.enabled {
                open_translate_action(st, "", None);
            }
        }
        HK_CLICKER_TOGGLE => {
            let ac = st.cfg.lock().auto_clicker.clone();
            if ac.enabled {
                match autoclicker::toggle(&ac) {
                    Ok(started) => {
                        let st_info = autoclicker::status();
                        let title = if started {
                            tr("✓ 开始连点", "✓ Auto Clicker Started")
                        } else {
                            tr("已停止连点", "Auto Clicker Stopped")
                        };
                        screenshot_window::show_toast_async(
                            title.to_string(),
                            st_info.last_message,
                            3500,
                            !started,
                        );
                    }
                    Err(err) => {
                        screenshot_window::show_toast_async(
                            tr("无法开始连点", "Cannot Start Auto Clicker").to_string(),
                            err,
                            4000,
                            true,
                        );
                    }
                }
            }
        }
        HK_CLICKER_LOCK => {
            if st.cfg.lock().auto_clicker.enabled {
                match autoclicker::lock_window_under_cursor() {
                    Ok(info) => {
                        screenshot_window::show_toast_async(
                            tr("✓ 已锁定目标窗口", "✓ Target Window Locked").to_string(),
                            format!(
                                "{} (HWND 0x{:X} · {}, {})",
                                info.locked_title,
                                info.locked_hwnd as usize,
                                info.locked_x,
                                info.locked_y
                            ),
                            3800,
                            false,
                        );
                    }
                    Err(err) => {
                        screenshot_window::show_toast_async(
                            tr("锁定窗口失败", "Lock Failed").to_string(),
                            err,
                            4000,
                            true,
                        );
                    }
                }
            }
        }
        c if (HK_CLIP_BASE..HK_CLIP_BASE + 10).contains(&c) => {
            let slot = (c - HK_CLIP_BASE + 1) as usize;
            paste_clipboard_slot(st, slot);
        }
        _ => {}
    }
}

fn handle_overlay_action(st: &mut ControllerState, act: OverlayAction) {
    match act {
        OverlayAction::OpenSettings(page) => open_settings_action(st, page.as_deref()),
        OverlayAction::HideOverlay => toggle_overlay(st),
        OverlayAction::ExitApp => unsafe { PostQuitMessage(0) },
        OverlayAction::RefreshWeather => trigger_weather_refresh(st, true),
        OverlayAction::NtpSyncNow => run_ntp_sync_from_menu(st),
        OverlayAction::ShowSearch => {
            if st.cfg.lock().search.enabled {
                st.search.toggle();
            }
        }
        OverlayAction::QuickReminder => {
            let (presets, theme) = {
                let g = st.cfg.lock();
                (g.reminders.presets.clone(), g.appearance.theme.clone())
            };
            if let Some((hrs, mins, name)) = dialogs::show_quick_reminder_dialog(&presets, &theme) {
                let target_ts = chrono::Local::now().timestamp() + (hrs as i64) * 3600 + (mins as i64) * 60;
                let mut g = st.cfg.lock();
                g.reminders.enabled = true;
                g.reminders.items.push(do_core::config::ReminderItem {
                    id: uuid::Uuid::new_v4().simple().to_string()[..8].to_string(),
                    name,
                    enabled: true,
                    is_oneshot: true,
                    target_ts,
                    repeat: "once".to_string(),
                    ..Default::default()
                });
                let _ = g.save(false);
                drop(g);
                st.overlay.repaint();
            }
        }
        OverlayAction::OpenCleaner => {
            let pal = Palette::for_theme(&st.cfg.lock().appearance.theme);
            do_ui::cleaner_window::open_or_focus(pal);
        }
        OverlayAction::StartScreenshot => start_screenshot_action(st),
        OverlayAction::StartFullscreenScreenshot => start_fullscreen_screenshot_action(st),
        OverlayAction::StartWindowScreenshot => start_window_screenshot_action(st),
        OverlayAction::WallpaperStep(code) => handle_wallpaper_step(st, code),
        OverlayAction::MonitorConfigChanged => {
            let cfg = st.cfg.lock().clone();
            restart_monitor(st, &cfg);
        }
        OverlayAction::ElevateAsAdmin => elevate_sensor_host_action(st),
        OverlayAction::ToggleAutoStart => {
            let next = !settings_window::get_auto_start();
            settings_window::set_auto_start(next);
            {
                let mut g = st.cfg.lock();
                g.general.auto_start = next;
                let _ = g.save(false);
            }
            st.overlay.set_auto_start_flag(next);
        }
        OverlayAction::ToggleDesktopRightClick => {
            let next = {
                let mut g = st.cfg.lock();
                g.general.takeover_desktop_right_click = !g.general.takeover_desktop_right_click;
                let _ = g.save(false);
                g.general.takeover_desktop_right_click
            };
            DesktopRightClick::set_enabled(next && st.overlay.is_visible());
            if !next {
                native::ensure_defview_visible();
            }
        }
        OverlayAction::ClipboardActivate(slot) => {
            if let Some(ent) = st.clipboard.activate_reverse(slot) {
                if let Some(ref h) = st.clipboard_hook {
                    h.set_entry_silent(&ent);
                }
            }
        }
        OverlayAction::ClipboardPaste(slot) => paste_clipboard_slot(st, slot),
        OverlayAction::ClipboardRemove(slot) => {
            st.clipboard.remove_reverse(slot);
        }
        OverlayAction::ClipboardClear => {
            st.clipboard.clear();
        }
        OverlayAction::ConfigChanged => {
            apply_runtime_settings(st);
            st.overlay.refresh_items();
            st.overlay.repaint();
        }
    }
}

fn toggle_overlay(st: &mut ControllerState) {
    if st.overlay.is_visible() {
        st.overlay.hide();
        if let Some(ref m) = st.monitor {
            m.set_paused(true);
        }
        DesktopRightClick::set_enabled(false);
        native::ensure_defview_visible();
        let _ = native::set_native_icons_visible(true);
    } else {
        st.overlay.show();
        if let Some(ref m) = st.monitor {
            m.set_paused(false);
        }
        let (hide_native, takeover) = {
            let g = st.cfg.lock();
            (g.general.hide_native_icons, g.general.takeover_desktop_right_click)
        };
        if hide_native {
            let _ = native::set_native_icons_visible(false);
        }
        DesktopRightClick::set_enabled(takeover);
    }
}

fn open_settings_action(st: &mut ControllerState, page: Option<&str>) {
    // Keep global hotkeys active (including Alt+Z screenshot) while Settings is open.
    let snapshot = st.cfg.lock().clone();
    let cfg_arc = st.cfg.clone();
    let pending_q = st.pending_actions.clone();
    let host_raw = st.host_hwnd.0 as isize;
    let on_apply: Arc<dyn Fn(AppConfig) + Send + Sync> = Arc::new(move |new_cfg: AppConfig| {
        let _ = new_cfg.save(true);
        *cfg_arc.lock() = new_cfg;
        pending_q.lock().push_back(OverlayAction::ConfigChanged);
        unsafe {
            let _ = PostMessageW(
                HWND(host_raw as *mut _),
                WM_CTRL_ACTION,
                WPARAM(0),
                LPARAM(0),
            );
        }
    });
    let updated = settings_window::show_settings_window(
        &snapshot,
        st.clipboard.clone(),
        page,
        Some(on_apply),
    );
    if let Some(new_cfg) = updated {
        let _ = new_cfg.save(true);
        *st.cfg.lock() = new_cfg;
        apply_runtime_settings(st);
        st.overlay.refresh_items();
        st.overlay.repaint();
    } else {
        let cur = st.cfg.lock().clone();
        do_ui::d2d::set_global_font_scale(cur.appearance.font_scale as f32);
        do_ui::d2d::set_global_font_family(&cur.appearance.font_family);
        do_ui::d2d::set_global_text_scale(cur.appearance.text_scale as f32);
        register_hotkeys(st, &cur);
    }
    mem_trim::trim_working_set();
}

fn launch_recorder(scfg: do_core::config::ScreenshotCfg, region: Option<(i32, i32, u32, u32)>) {
    use std::sync::atomic::{AtomicBool, Ordering};
    static RECORDER_BUSY: AtomicBool = AtomicBool::new(false);
    if RECORDER_BUSY.swap(true, Ordering::SeqCst) {
        return;
    }
    thread::spawn(move || {
        do_ui::recorder_window::run_recorder(&scfg, region);
        RECORDER_BUSY.store(false, Ordering::SeqCst);
        mem_trim::trim_working_set();
    });
}

fn start_screenshot_action(st: &mut ControllerState) {
    if st.screenshot_open {
        return;
    }
    let scfg = st.cfg.lock().screenshot.clone();
    if !scfg.enabled {
        return;
    }
    st.screenshot_open = true;
    let mut pending_translate: Option<String> = None;
    let mut pending_record: Option<(i32, i32, u32, u32)> = None;
    if let Some(res) = screenshot_window::run_screenshot(&scfg) {
        let mut g = st.cfg.lock();
        g.screenshot.annot_color = res.updated_color;
        g.screenshot.annot_width = res.updated_width;
        if res.disable_ocr_tip {
            g.screenshot.ocr_success_tip = false;
        }
        let _ = g.save(false);
        pending_translate = res.translate_text;
        pending_record = res.record_region;
    }
    st.screenshot_open = false;
    if let Some(region) = pending_record {
        launch_recorder(scfg, Some(region));
    } else if let Some(txt) = pending_translate {
        open_translate_action(st, &txt, None);
    }
    mem_trim::trim_working_set();
}

fn open_translate_action(st: &ControllerState, initial_text: &str, mode_override: Option<&str>) {
    let mode = mode_override
        .map(|s| s.to_string())
        .unwrap_or_else(|| st.cfg.lock().translate.mode.clone());
    let text = initial_text.to_string();
    std::thread::spawn(move || {
        let _ = dialogs::show_translate_dialog(&text, &mode);
    });
}

fn check_scheduled_shutdown(st: &mut ControllerState) {
    use std::sync::atomic::Ordering;
    let sd = st.cfg.lock().shutdown.clone();
    if !sd.enabled || sd.target_unix_ts <= 0 {
        return;
    }
    let now = do_services::shutdown::now_unix_ts();
    let rem = sd.target_unix_ts - now;
    let threshold = if sd.warn_before { 60 } else { 0 };
    if rem > threshold {
        return;
    }
    if st.shutdown_warn_open.swap(true, Ordering::SeqCst) {
        return;
    }
    let cfg_ref = st.cfg.clone();
    let flag_ref = st.shutdown_warn_open.clone();
    let action = sd.action.clone();
    let warn = sd.warn_before;
    let countdown = rem.clamp(5, 60) as i32;

    std::thread::spawn(move || {
        let choice = if warn {
            dialogs::show_shutdown_warning_dialog(&action, countdown)
        } else {
            dialogs::ShutdownWarnChoice::Proceed
        };
        let now2 = do_services::shutdown::now_unix_ts();
        match choice {
            dialogs::ShutdownWarnChoice::Cancel => {
                let mut g = cfg_ref.lock();
                if g.shutdown.mode == "at_time" && g.shutdown.repeat_daily {
                    g.shutdown.target_unix_ts =
                        do_services::shutdown::compute_target_ts(&g.shutdown, now2 + 120).unwrap_or(0);
                } else {
                    g.shutdown.enabled = false;
                    g.shutdown.target_unix_ts = 0;
                }
                let _ = g.save(false);
            }
            dialogs::ShutdownWarnChoice::Snooze15 => {
                let mut g = cfg_ref.lock();
                g.shutdown.target_unix_ts = now2 + 15 * 60;
                let _ = g.save(false);
            }
            dialogs::ShutdownWarnChoice::Proceed => {
                {
                    let mut g = cfg_ref.lock();
                    if g.shutdown.mode == "at_time" && g.shutdown.repeat_daily {
                        g.shutdown.target_unix_ts =
                            do_services::shutdown::compute_target_ts(&g.shutdown, now2 + 120)
                                .unwrap_or(0);
                    } else {
                        g.shutdown.enabled = false;
                        g.shutdown.target_unix_ts = 0;
                    }
                    let _ = g.save(false);
                }
                if let Err(e) = do_services::shutdown::execute_power_action(&action) {
                    diag::event(&format!("定时电源操作执行失败: {}", e));
                    dialogs::msg_warn(
                        tr("定时关机执行失败", "Scheduled Power Action Failed"),
                        &e.to_string(),
                    );
                }
            }
        }
        flag_ref.store(false, Ordering::SeqCst);
    });
}

fn start_fullscreen_screenshot_action(st: &mut ControllerState) {
    if st.screenshot_open {
        return;
    }
    if st
        .last_full_shot
        .map_or(false, |t| t.elapsed().as_millis() < 450)
    {
        return;
    }
    st.last_full_shot = Some(std::time::Instant::now());
    let scfg = st.cfg.lock().screenshot.clone();
    if !scfg.enabled {
        return;
    }
    st.screenshot_open = true;
    let _ = screenshot_window::run_fullscreen_screenshot(&scfg);
    st.screenshot_open = false;
    mem_trim::trim_working_set();
}

fn start_window_screenshot_action(st: &mut ControllerState) {
    if st.screenshot_open {
        return;
    }
    let scfg = st.cfg.lock().screenshot.clone();
    if !scfg.enabled {
        return;
    }
    st.screenshot_open = true;
    let _ = screenshot_window::run_window_screenshot(&scfg);
    st.screenshot_open = false;
    mem_trim::trim_working_set();
}

fn paste_clipboard_slot(st: &ControllerState, slot: usize) {
    let keep_ctrl = st.cfg.lock().clipboard.hold_ctrl_paste;
    if let Some(ent) = st.clipboard.get_reverse(slot) {
        if let Some(ref h) = st.clipboard_hook {
            h.paste_entry_async(ent, keep_ctrl);
        }
    }
}

fn new_note_action(st: &mut ControllerState) {
    if note_store::has_password() && !note_store::is_unlocked() {
        if !dialogs::unlock_notes_interactive(st.overlay.hwnd()) {
            return;
        }
    }
    let (color, w, h, edit_on_create) = {
        let g = st.cfg.lock();
        (
            g.notes.default_color.clone(),
            g.notes.default_width,
            g.notes.default_height,
            g.notes.edit_on_create,
        )
    };
    match note_store::add("", "", &color, w, h) {
        Some(item) => {
            st.overlay.repaint();
            if edit_on_create {
                match dialogs::show_note_editor(&item) {
                    NoteEditOutcome::Saved(u) => {
                        note_store::update(&u);
                        st.overlay.repaint();
                    }
                    NoteEditOutcome::Deleted(id) => {
                        note_store::remove(&id);
                        st.overlay.repaint();
                    }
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

fn collect_watch_dirs(cfg: &AppConfig) -> Vec<std::path::PathBuf> {
    let mut dirs = vec![desktop_model::user_desktop_dir()];
    if cfg.rules.include_public_desktop {
        dirs.push(desktop_model::public_desktop_dir());
    }
    for b in &cfg.boxes {
        if let Some(ref pins) = b.pins {
            for p in pins {
                if let Some(parent) = std::path::Path::new(p).parent() {
                    if parent.exists() && !dirs.iter().any(|d| d == parent) && dirs.len() < 48 {
                        dirs.push(parent.to_path_buf());
                    }
                }
            }
        }
    }
    dirs
}

fn new_pin_box_action(st: &mut ControllerState) {
    let id = format!("pin_{}", &uuid::Uuid::new_v4().simple().to_string()[..6]);
    {
        let mut g = st.cfg.lock();
        g.boxes.push(BoxSpec {
            id,
            name: "新格子".to_string(),
            kind: "dir".to_string(),
            pins: Some(Vec::new()),
            x_ratio: 0.36,
            y_ratio: 0.08,
            width: 240.0,
            ..Default::default()
        });
        let _ = g.save(false);
    }
    st.overlay.refresh_items();
}

fn trigger_weather_refresh(st: &ControllerState, force: bool) {
    let (enabled, auto_locate, mut code, mut city) = {
        let g = st.cfg.lock();
        (
            g.weather.enabled,
            g.weather.auto_locate,
            g.weather.city_code.clone(),
            g.weather.city.clone(),
        )
    };
    if !enabled {
        return;
    }
    let slot = st.pending_weather.clone();
    let cfg_arc = st.cfg.clone();
    let host_raw = st.host_hwnd.0 as isize;
    thread::spawn(move || {
        if auto_locate || code.trim().is_empty() {
            if let Some(loc) = weather::auto_detect_location() {
                code = loc.city_code.clone();
                city = loc.city.clone();
                let mut g = cfg_arc.lock();
                if g.weather.auto_locate || g.weather.city_code.trim().is_empty() {
                    g.weather.city_code = loc.city_code;
                    g.weather.city = loc.city;
                    let _ = g.save(false);
                }
            } else if code.trim().is_empty() {
                let (def_code, def_city) =
                    do_core::i18n::default_city_for_lang(do_core::i18n::detect_system_lang());
                code = def_code.to_string();
                city = def_city.to_string();
            }
        }
        let rep = weather::fetch(&code, &city, force);
        if rep.ok {
            *slot.lock() = Some(rep);
            unsafe {
                let _ = PostMessageW(
                    HWND(host_raw as *mut _),
                    WM_CTRL_WEATHER_READY,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
        }
    });
}

fn init_wallpaper_async(st: &ControllerState) {
    let cfg_arc = st.cfg.clone();
    let ov_raw = st.overlay.hwnd().0 as isize;
    thread::spawn(move || {
        let mut wp = cfg_arc.lock().wallpaper.clone();
        if !wp.enabled {
            return;
        }
        wallpaper::reindex(&mut wp);
        let hist = wp.history_days.clamp(1, 60);
        // Fast pass: ensure today's wallpaper is ready and applied immediately.
        let _ = wallpaper::fetch_batch(&mut wp, 1, false);
        if !wp.pinned {
            if let Some(today) = wp.days.first().cloned() {
                let p = wallpaper::resolve_dir(&wp).join(&today.file);
                if wallpaper::apply_wallpaper_path(&p).is_ok() {
                    wp.current = today.date;
                }
            }
        }
        {
            let mut g = cfg_arc.lock();
            g.wallpaper = wp.clone();
            let _ = g.save(false);
        }
        unsafe {
            let _ = PostMessageW(HWND(ov_raw as *mut _), WM_OVERLAY_REPAINT, WPARAM(0), LPARAM(0));
        }

        // Background pass: download remaining history_days (default 30) gently without blocking UI.
        if hist > 1 && wp.days.len() < hist as usize {
            let (ok, _) = wallpaper::fetch_batch(&mut wp, hist, false);
            if ok > 0 {
                let mut g = cfg_arc.lock();
                if g.wallpaper.enabled {
                    g.wallpaper.days = wp.days;
                    if !g.wallpaper.pinned && g.wallpaper.current.is_empty() {
                        if let Some(today) = g.wallpaper.days.first() {
                            g.wallpaper.current = today.date.clone();
                        }
                    }
                    let _ = g.save(false);
                }
            }
            unsafe {
                let _ = PostMessageW(HWND(ov_raw as *mut _), WM_OVERLAY_REPAINT, WPARAM(0), LPARAM(0));
            }
        }
    });
}

fn handle_wallpaper_step(st: &mut ControllerState, code: i32) {
    if code == 2 {
        let mut g = st.cfg.lock();
        g.wallpaper.pinned = !g.wallpaper.pinned;
        let _ = g.save(false);
        drop(g);
        st.overlay.repaint();
        return;
    }
    let wp = st.cfg.lock().wallpaper.clone();
    if !wallpaper::can_switch(&wp) {
        return;
    }
    let picked = if code == 0 {
        wallpaper::pick_random(&wp)
    } else {
        wallpaper::pick_step(&wp, code)
    };
    if let Some(day) = picked {
        let path = wallpaper::resolve_dir(&wp).join(&day.file);
        let cfg_arc = st.cfg.clone();
        let ov_raw = st.overlay.hwnd().0 as isize;
        thread::spawn(move || {
            if wallpaper::apply_wallpaper_path(&path).is_ok() {
                let mut g = cfg_arc.lock();
                g.wallpaper.current = day.date;
                let _ = g.save(false);
                thread::sleep(std::time::Duration::from_millis(450));
                unsafe {
                    let _ = PostMessageW(
                        HWND(ov_raw as *mut _),
                        WM_OVERLAY_REPAINT,
                        WPARAM(0),
                        LPARAM(0),
                    );
                }
            }
        });
    }
}

fn run_ntp_sync_from_menu(st: &mut ControllerState) {
    if st.ntp_syncing {
        return;
    }
    st.ntp_syncing = true;
    let apply = diagnostics::is_elevated();
    if !apply {
        let data_arg = format!("--ntp-sync --data \"{}\"", app_info::data_dir().display());
        if diagnostics::restart_as_admin(&data_arg).is_ok() {
            st.ntp_syncing = false;
            if st.cfg.lock().general.show_tray_icon {
                st.tray.show_balloon("NTP 对时", "已启动提权子进程执行系统校时…");
            }
            return;
        }
    }
    let res = {
        let mut g = st.cfg.lock();
        let r = ntp::sync_now(&mut g.ntp, apply);
        let _ = g.save(false);
        r
    };
    st.ntp_syncing = false;
    let msg = if apply {
        res.detail
    } else {
        format!(
            "{}{}",
            tr("当前非管理员，仅测量时间偏差：", "Not running as administrator; offset measured only: "),
            res.detail
        )
    };
    if st.cfg.lock().general.show_tray_icon {
        st.tray.show_balloon(tr("NTP 对时", "NTP Time Sync"), &msg);
    } else {
        dialogs::msg_info(tr("NTP 对时", "NTP Time Sync"), &msg);
    }
}

fn elevate_sensor_host_action(st: &mut ControllerState) {
    if diagnostics::is_elevated() || monitor::sensor_client_try_fresh().is_some() {
        if st.cfg.lock().general.show_tray_icon {
            st.tray.show_balloon(
                tr("资源监控传感器", "Monitor Sensor"),
                tr("高权限传感器模块已在运行中，无需重启。", "Elevated sensor host is already running."),
            );
        }
        return;
    }

    // 1. If scheduled task already exists, run it silently without any UAC prompt!
    if ntp::query_sensor_task() {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let ok = std::process::Command::new("schtasks.exe")
            .args(["/Run", "/TN", ntp::SENSOR_TASK_NAME])
            .creation_flags(CREATE_NO_WINDOW)
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if ok {
            if st.cfg.lock().general.show_tray_icon {
                st.tray.show_balloon(
                    tr("资源监控传感器", "Monitor Sensor"),
                    tr("已静默拉起高权限传感器模块（免重启主程序）。", "Elevated sensor host started silently without restarting."),
                );
            }
            return;
        }
    }

    // 2. Otherwise elevate ONLY the lightweight `--sensor-host` child process (main app keeps running!)
    let extra = format!("--sensor-host --parent-pid {} --register-task", std::process::id());
    match diagnostics::restart_as_admin(&extra) {
        Ok(()) => {
            if st.cfg.lock().general.show_tray_icon {
                st.tray.show_balloon(
                    tr("资源监控传感器", "Monitor Sensor"),
                    tr("高权限传感器模块已独立启动，主程序无需重启。", "Elevated sensor host started independently."),
                );
            }
        }
        Err(e) => dialogs::msg_warn(tr("启动高权限传感器失败", "Failed to Start Elevated Sensor"), &e),
    }
}

/// Exact 21-item System Tray Menu matching `AppController.CreateTray()`
fn show_tray_menu(st: &mut ControllerState) {
    let cfg = st.cfg.lock().clone();
    let scale = do_ui::d2d::effective_scale(st.overlay.hwnd());
    let (notes_menu, note_ids) = do_ui::overlay::notes_submenu(scale);

    let mut entries = Vec::new();
    if cfg.shutdown.enabled && cfg.shutdown.target_unix_ts > 0 {
        let rem = (cfg.shutdown.target_unix_ts - do_services::shutdown::now_unix_ts()).max(0);
        let clk = do_services::shutdown::format_target_clock(cfg.shutdown.target_unix_ts);
        let act = do_services::shutdown::action_label(&cfg.shutdown.action);
        let rem_s = do_services::shutdown::format_remaining(rem);
        let lbl = if do_core::i18n::is_en() {
            format!("⏰ {}: {} ({}) — Click to Cancel", act, clk, rem_s)
        } else {
            format!("⏰ 定时{}：{}（剩 {} · 点击取消）", act, clk, rem_s)
        };
        entries.push(MenuEntry::item(9027, &lbl));
        entries.push(MenuEntry::sep());
    }
    entries.extend([
        MenuEntry::item(9001, tr("显示 / 隐藏桌面格子", "Show / Hide Desktop Boxes")),
        MenuEntry::item(9002, tr("立即整理", "Organize Now")),
        MenuEntry::item(9003, tr("按当前屏幕重排窗口", "Reflow Boxes to Screen")),
        MenuEntry::item(9004, tr("刷新天气", "Refresh Weather")),
    ]);
    if cfg.screenshot.enabled {
        entries.push(MenuEntry::item(9005, tr("区域截图（长截屏）…", "Region / Scrolling Screenshot…")));
        entries.push(MenuEntry::item(9022, tr("全屏截图", "Fullscreen Screenshot")));
        entries.push(MenuEntry::item(9024, tr("窗口截图（智能识别）", "Window Screenshot (Smart)")));
        entries.push(MenuEntry::item(9029, tr("🎥 区域录屏…", "🎥 Screen Recording…")));
        entries.push(MenuEntry::item(9030, tr("📌 显示 / 隐藏全部贴图", "📌 Show / Hide All Pins")));
    }
    entries.push(MenuEntry::checked(9006, tr("资源监控面板", "Resource Monitor"), cfg.monitor.enabled));
    if diagnostics::is_elevated() || monitor::sensor_client_try_fresh().is_some() {
        entries.push(MenuEntry::disabled(tr("✓ 监控传感器（管理员运行中）", "✓ Sensor Host (Running as Admin)")));
    } else {
        entries.push(MenuEntry::item(9007, tr("以管理员启动监控传感器（免重启）", "Start Sensor Host as Admin (No Restart)")));
    }
    if cfg.search.enabled {
        entries.push(MenuEntry::item(9008, tr("搜索文件…", "Search Files…")));
    }
    if cfg.translate.enabled {
        entries.push(MenuEntry::item(9026, tr("🌐 快捷翻译…", "🌐 Quick Translate…")));
    }
    entries.push(MenuEntry::item(9025, tr("电脑清理大师…", "PC Cleaner Master…")));
    if cfg.wol.enabled && cfg.wol.show_in_tray {
        let mut wol_entries: Vec<MenuEntry> = Vec::new();
        if cfg.wol.devices.is_empty() {
            wol_entries.push(MenuEntry::disabled(tr(
                "暂无设备（请在设置中添加或扫描）",
                "No devices (add or scan in Settings)",
            )));
        } else {
            for (i, d) in cfg.wol.devices.iter().take(32).enumerate() {
                let dname = if d.name.trim().is_empty() {
                    d.mac.as_str()
                } else {
                    d.name.as_str()
                };
                wol_entries.push(MenuEntry::item(
                    9200 + i as u32,
                    &format!("{}  ({})", dname, do_services::wol::mode_label(&d.mode)),
                ));
            }
            if cfg.wol.devices.len() >= 2 {
                wol_entries.push(MenuEntry::sep());
                wol_entries.push(MenuEntry::item(9198, tr("全部唤醒", "Wake All")));
            }
        }
        wol_entries.push(MenuEntry::sep());
        wol_entries.push(MenuEntry::item(9199, tr("网络唤醒设置…", "Wake-on-LAN Settings…")));
        entries.push(MenuEntry::submenu(tr("⚡ 网络唤醒", "⚡ Wake-on-LAN"), wol_entries));
    }
    entries.extend([
        MenuEntry::sep(),
        MenuEntry::checked(9010, tr("隐藏原生桌面图标", "Hide Native Desktop Icons"), cfg.general.hide_native_icons),
        MenuEntry::checked(
            9028,
            tr("接管桌面空白处右键", "Take Over Empty Desktop Right-Click"),
            cfg.general.takeover_desktop_right_click,
        ),
        MenuEntry::sep(),
        MenuEntry::item(9011, tr("新建便条", "New Note")),
        MenuEntry::item(9012, tr("锁定便条", "Lock Notes")),
        notes_menu,
        MenuEntry::sep(),
        MenuEntry::item(9015, tr("设置…", "Settings…")),
        MenuEntry::item(9016, tr("导出诊断信息…", "Export Diagnostics…")),
        MenuEntry::item(9017, tr("打开配置文件夹", "Open Config Folder")),
        MenuEntry::item(9031, tr("打开程序所在目录", "Open Program Folder")),
        MenuEntry::item(9018, tr("检查更新…", "Check for Updates…")),
        MenuEntry::sep(),
        MenuEntry::item(9099, tr("退出", "Exit")),
    ]);

    let pt = native::cursor_pos();
    if let Some(cmd) = show_popup_menu(st.host_hwnd, pt.x, pt.y, &entries) {
        match do_ui::overlay::handle_notes_menu_cmd(st.overlay.hwnd(), cmd, &note_ids) {
            do_ui::overlay::NotesMenuAction::Handled => {
                st.overlay.repaint();
                return;
            }
            do_ui::overlay::NotesMenuAction::CreateNewNote => {
                new_note_action(st);
                return;
            }
            do_ui::overlay::NotesMenuAction::OpenNoteSettings => {
                open_settings_action(st, Some(tr("便条", "Notes")));
                return;
            }
            do_ui::overlay::NotesMenuAction::NotHandled => {}
        }
        match cmd {
            9001 => toggle_overlay(st),
            9002 => {
                if st.cfg.lock().general.hide_native_icons {
                    native::desktop_layer_invalidate();
                    let _ = native::set_native_icons_visible(false);
                }
                st.overlay.refresh_items();
            }
            9003 => st.overlay.refit_to_screen(),
            9004 => trigger_weather_refresh(st, true),
            9005 => start_screenshot_action(st),
            9022 => start_fullscreen_screenshot_action(st),
            9024 => start_window_screenshot_action(st),
            9029 => {
                let scfg = st.cfg.lock().screenshot.clone();
                if scfg.enabled {
                    launch_recorder(scfg, None);
                }
            }
            9030 => do_ui::pin_window::toggle_all_visibility(),
            9006 => {
                {
                    let mut g = st.cfg.lock();
                    g.monitor.enabled = !g.monitor.enabled;
                    if g.monitor.enabled && g.monitor.enabled_module_ids().is_empty() {
                        g.monitor.show_clock = true;
                        g.monitor.show_cpu = true;
                        g.monitor.show_gpu = true;
                        g.monitor.show_memory = true;
                        g.monitor.show_net = true;
                    }
                    let _ = g.save(false);
                }
                let cur = st.cfg.lock().clone();
                restart_monitor(st, &cur);
                st.overlay.repaint();
            }
            9007 => elevate_sensor_host_action(st),
            9008 => st.search.toggle(),
            9026 => open_translate_action(st, "", None),
            9027 => {
                if dialogs::ask_yes_no(
                    tr("取消定时关机", "Cancel Scheduled Power Action"),
                    tr("确定要取消当前已设定的定时电源任务吗？", "Cancel the active scheduled power action?"),
                ) {
                    let mut g = st.cfg.lock();
                    g.shutdown.enabled = false;
                    g.shutdown.target_unix_ts = 0;
                    let _ = g.save(false);
                }
            }
            9025 => {
                let pal = Palette::for_theme(&st.cfg.lock().appearance.theme);
                do_ui::cleaner_window::open_or_focus(pal);
            }
            9199 => open_settings_action(st, Some(tr("网络唤醒", "Wake-on-LAN"))),
            9198 => {
                let wcfg = st.cfg.lock().wol.clone();
                let devs = wcfg.devices.clone();
                thread::spawn(move || {
                    for d in &devs {
                        let _ = do_services::wol::wake_device(d, &wcfg);
                    }
                });
            }
            c if (9200..9232).contains(&c) => {
                let idx = (c - 9200) as usize;
                let wcfg = st.cfg.lock().wol.clone();
                if let Some(dev) = wcfg.devices.get(idx).cloned() {
                    thread::spawn(move || {
                        let label = if dev.name.trim().is_empty() {
                            dev.mac.clone()
                        } else {
                            dev.name.clone()
                        };
                        match do_services::wol::wake_device(&dev, &wcfg) {
                            Ok(msg) => dialogs::msg_info(
                                tr("网络唤醒", "Wake-on-LAN"),
                                &format!("[{label}] {msg}"),
                            ),
                            Err(err) => dialogs::msg_warn(
                                tr("网络唤醒失败", "Wake-on-LAN Failed"),
                                &format!("[{label}] {err}"),
                            ),
                        }
                    });
                }
            }
            9010 => {
                let next = {
                    let mut g = st.cfg.lock();
                    g.general.hide_native_icons = !g.general.hide_native_icons;
                    let _ = g.save(false);
                    g.general.hide_native_icons
                };
                let _ = native::set_native_icons_visible(!next);
            }
            9028 => {
                let next = {
                    let mut g = st.cfg.lock();
                    g.general.takeover_desktop_right_click = !g.general.takeover_desktop_right_click;
                    let _ = g.save(false);
                    g.general.takeover_desktop_right_click
                };
                DesktopRightClick::set_enabled(next && st.overlay.is_visible());
                if !next {
                    native::ensure_defview_visible();
                }
            }
            9011 => new_note_action(st),
            9012 => {
                note_store::lock();
                st.overlay.repaint();
            }
            9015 => open_settings_action(st, None),
            9016 => {
                monitor::write_sensor_report(&app_info::data_dir());
                let report = monitor::build_sensor_light_report();
                match diagnostics::export_diagnostic_package(&report) {
                    Ok(zip_path) => {
                        let _ = native::open_in_explorer_select(&zip_path.to_string_lossy());
                    }
                    Err(e) => dialogs::msg_warn(tr("导出诊断包失败", "Failed to Export Diagnostics"), &e.to_string()),
                }
            }
            9017 => {
                let _ = native::shell_open("explorer.exe", "open", &app_info::data_dir().to_string_lossy());
            }
            9031 => {
                let _ = native::open_in_explorer_select(&app_info::exe_path().to_string_lossy());
            }
            9018 => {
                let cfg_ref = st.cfg.clone();
                let hwnd_val = st.host_hwnd.0 as isize;
                thread::spawn(move || {
                    spawn_update_check_worker(cfg_ref, hwnd_val, true);
                });
            }
            9099 => unsafe { PostQuitMessage(0) },
            _ => {}
        }
    }
}

fn spawn_update_check_worker(cfg_ref: Arc<Mutex<AppConfig>>, hwnd_val: isize, manual: bool) {
    let res = updater::check_update().map_err(|e| e.to_string());
    if res.is_ok() {
        let mut g = cfg_ref.lock();
        g.general.last_update_check_ts = chrono::Utc::now().timestamp();
        let _ = g.save(false);
    }
    if manual || matches!(res, Ok(Some(_))) {
        let ptr = Box::into_raw(Box::new((manual, res)));
        unsafe {
            let _ = PostMessageW(
                HWND(hwnd_val as *mut _),
                WM_CTRL_UPDATE_READY,
                WPARAM(0),
                LPARAM(ptr as isize),
            );
        }
    }
}

fn maybe_run_scheduled_update_check(st: &ControllerState) {
    let (enabled, interval_days, last_ts) = {
        let g = st.cfg.lock();
        (
            g.general.check_update,
            g.general.update_interval_days.max(1),
            g.general.last_update_check_ts,
        )
    };
    if !enabled {
        return;
    }
    let now_ts = chrono::Utc::now().timestamp();
    let interval_secs = (interval_days as i64) * 86_400;
    if now_ts - last_ts >= interval_secs {
        let cfg_ref = st.cfg.clone();
        let hwnd_val = st.host_hwnd.0 as isize;
        thread::spawn(move || {
            spawn_update_check_worker(cfg_ref, hwnd_val, false);
        });
    }
}

fn shutdown_clean(st: &mut ControllerState) {
    do_ui::pin_window::destroy_all();
    native::flush_ole_clipboard();
    autoclicker::stop();
    let _ = native::set_native_icons_visible(true);
    st.monitor = None;
    monitor::signal_sensor_host_shutdown();
    st.tray.remove();
    DoubleCtrlHook::stop();
    DesktopRightClick::stop();
    mem_trim::stop_sampler();
    do_services::reminders::stop_worker();
    do_services::wol::stop_relay_server();
    diagnostics::resource_watch_stop();
    diagnostics::stall_watch_stop();
    if let Some(ref fw) = st.folder_watch {
        fw.stop_all();
    }
    st.clipboard_hook = None;
    unregister_all_hotkeys(st.host_hwnd);
    let _ = st.cfg.lock().save(false);
    unsafe {
        let _ = KillTimer(st.host_hwnd, TIMER_MONITOR_PUSH);
        let _ = KillTimer(st.host_hwnd, TIMER_NATIVE_ICONS);
        let _ = KillTimer(st.host_hwnd, TIMER_WALLPAPER_ROLL);
        let _ = KillTimer(st.host_hwnd, TIMER_WEATHER_POLL);
        let _ = KillTimer(st.host_hwnd, TIMER_SHUTDOWN_TICK);
        let _ = KillTimer(st.host_hwnd, TIMER_UPDATE_POLL);
        SetWindowLongPtrW(st.host_hwnd, GWLP_USERDATA, 0);
        let _ = DestroyWindow(st.host_hwnd);
    }
}
