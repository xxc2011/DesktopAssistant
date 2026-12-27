#![windows_subsystem = "windows"]

mod controller;
mod selftest;

use do_core::app_info;
use do_core::config::AppConfig;
use do_core::config_location;
use do_core::diagnostics;
use do_core::hotkeys::{self, ParseResult};
use do_core::native::{self, to_wide, DesktopRightClick};
use do_core::note_store;
use do_services::hello_auth;
use do_services::monitor;
use do_services::ntp;
use do_services::wallpaper;
use do_ui::dialogs;
use do_ui::screenshot_window;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS};
use windows::Win32::System::Console::{AttachConsole, ATTACH_PARENT_PROCESS};
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::WindowsAndMessaging::FindWindowW;

fn attach_parent_console() {
    unsafe {
        let _ = AttachConsole(ATTACH_PARENT_PROCESS);
    }
}

fn arg_value(args: &[String], flag: &str) -> Option<String> {
    args.windows(2)
        .find(|w| w[0].eq_ignore_ascii_case(flag))
        .map(|w| w[1].clone())
}

fn is_self_test_mode(args: &[String]) -> bool {
    let Some(first) = args.get(1) else {
        return false;
    };
    if first.eq_ignore_ascii_case("--test-wallpaper") {
        return false;
    }
    first.starts_with("--selftest") || first.starts_with("--test-") || first.starts_with("--probe")
}

fn main() {
    // Initialize the main UI thread as STA (Single-Threaded Apartment) before any COM/Shell
    // call runs, so `IFileOpenDialog` / `IContextMenu` / OLE dialogs never deadlock on MTA.
    unsafe {
        let _ = windows::Win32::System::Com::CoInitializeEx(
            None,
            windows::Win32::System::Com::COINIT_APARTMENTTHREADED,
        );
    }
    // Clean up any leftover `.exe.old` or staged updater binary from a previous self-update.
    let old_exe = app_info::exe_path().with_extension("exe.old");
    if old_exe.exists() {
        let _ = std::fs::remove_file(&old_exe);
    }
    let staged_exe = std::env::temp_dir().join("DesktopAssistant_update_new.exe");
    if staged_exe.exists() && staged_exe != app_info::exe_path() {
        let _ = std::fs::remove_file(&staged_exe);
    }
    diagnostics::startup_begin();
    do_core::i18n::init_language("auto");
    let args: Vec<String> = std::env::args().collect();
    diagnostics::install_crash_guard(&args);

    let dry_run = std::env::var("DO_DRYRUN").is_ok()
        || std::env::var("DO_SHOT_DIR").is_ok()
        || std::env::var("DO_SHOT_SETTINGS").is_ok()
        || is_self_test_mode(&args);
    wallpaper::DRY_RUN.store(dry_run, Ordering::SeqCst);

    // Optional --data override before dispatching any subcommand
    if let Some(d) = arg_value(&args, "--data") {
        std::env::set_var("DO_DATA_DIR", d);
        config_location::invalidate_cache();
    }

    // ---------------------------------------------------------------------
    // Pre-mutex CLI dispatchers (matching Program.cs 100%)
    // ---------------------------------------------------------------------
    if let Some(cmd) = args.get(1).map(|s| s.as_str()) {
        match cmd {
            "--apply-update" => {
                let old_pid = args.get(2).and_then(|s| s.parse::<u32>().ok()).unwrap_or(0);
                if let Some(target) = args.get(3) {
                    do_services::updater::run_apply_update(old_pid, std::path::Path::new(target));
                }
                return;
            }
            "-v" | "--version" | "--self-check" => {
                attach_parent_console();
                let out = app_info::write_self_check();
                println!(
                    "{} {} ({}) | build {}",
                    app_info::DISPLAY_NAME,
                    app_info::VERSION,
                    app_info::EDITION,
                    app_info::BUILD_DATE
                );
                println!("config: {}", app_info::config_path().display());
                if let Ok(p) = out {
                    println!("selfcheck: {}", p.display());
                }
                match do_core::res_pack::verify_all_embedded() {
                    Ok((count, bytes)) => {
                        println!("rsrc_pack: ok ({count} items, {bytes} bytes)");
                    }
                    Err(missing) => {
                        eprintln!("rsrc_pack: MISSING {} resource(s):", missing.len());
                        for (id, rel_path) in missing {
                            eprintln!("  - {id} ({rel_path})");
                        }
                        std::process::exit(1);
                    }
                }
                return;
            }
            "--screenshot" => {
                let mut cfg = AppConfig::load();
                if let Some(res) = screenshot_window::run_screenshot(&cfg.screenshot) {
                    cfg.screenshot.annot_color = res.updated_color;
                    cfg.screenshot.annot_width = res.updated_width;
                    if res.disable_ocr_tip {
                        cfg.screenshot.ocr_success_tip = false;
                    }
                    let _ = cfg.save(false);
                }
                return;
            }
            "--sensor-host" => {
                if let Some(pipe) = arg_value(&args, "--pipe") {
                    monitor::set_pipe_override(Some(pipe));
                }
                if args.iter().any(|a| a == "--register-task")
                    && do_core::diagnostics::is_elevated()
                {
                    let _ = ntp::register_sensor_task_core(&app_info::data_dir());
                }
                monitor::write_sensor_report(&app_info::data_dir());
                let stop = Arc::new(AtomicBool::new(false));
                monitor::spawn_main_alive_watchdog(stop.clone());
                if let Some(ppid) = arg_value(&args, "--parent-pid").and_then(|s| s.parse::<u32>().ok()) {
                    let stop_c = stop.clone();
                    std::thread::spawn(move || {
                        use windows::Win32::System::Threading::{
                            OpenProcess, WaitForSingleObject, INFINITE, PROCESS_SYNCHRONIZE,
                        };
                        unsafe {
                            if let Ok(h) = OpenProcess(PROCESS_SYNCHRONIZE, false, ppid) {
                                let _ = WaitForSingleObject(h, INFINITE);
                                let _ = CloseHandle(h);
                                stop_c.store(true, Ordering::SeqCst);
                                std::process::exit(0);
                            }
                        }
                    });
                }
                monitor::run_sensor_host(stop);
                return;
            }
            "--preview-update" => {
                let cfg = AppConfig::load();
                do_core::i18n::init_language(&cfg.general.language);
                let pal = do_core::palette::Palette::for_theme(&cfg.appearance.theme);
                do_ui::d2d::set_global_palette(pal);
                do_ui::d2d::set_global_font_scale(cfg.appearance.font_scale as f32);
                do_ui::d2d::set_global_font_family(&cfg.appearance.font_family);
                do_ui::d2d::set_global_text_scale(cfg.appearance.text_scale as f32);
                do_ui::update_window::open_update_preview(true);
                return;
            }
            "--ntp-sync" => {
                let _ = ntp::run_task_sync(&app_info::data_dir());
                return;
            }
            "--cleaner-clean" => {
                let ids_raw = arg_value(&args, "--ids").unwrap_or_default();
                let wanted: std::collections::HashSet<&str> = ids_raw
                    .split(',')
                    .map(|s| s.trim())
                    .filter(|s| !s.is_empty())
                    .collect();
                let mut items = do_services::cleaner::build_catalog(
                    do_services::cleaner::find_common_dirs_by_names,
                );
                for it in &mut items {
                    it.checked = wanted.contains(it.id);
                    if it.checked {
                        do_services::cleaner::scan_item(it);
                    }
                }
                let report = do_services::cleaner::clean_checked(&mut items, |_, _, _| {});
                if let Some(out) = arg_value(&args, "--out") {
                    if let Ok(json) = serde_json::to_string_pretty(&report) {
                        let _ = std::fs::write(out, json);
                    }
                }
                return;
            }
            "--ntp-task" => {
                let op = args.get(2).map(|s| s.as_str()).unwrap_or("");
                let hours = arg_value(&args, "--hours")
                    .and_then(|s| s.parse::<i32>().ok())
                    .unwrap_or(6);
                let res = if op == "delete" {
                    ntp::delete_ntp_task_core()
                } else {
                    ntp::register_ntp_task_core(hours, &app_info::data_dir())
                };
                if let Some(rf) = arg_value(&args, "--result") {
                    let body = serde_json::json!({
                        "ok": res.is_ok(),
                        "error": res.as_ref().err().map(|e| e.to_string()).unwrap_or_default()
                    });
                    let _ = std::fs::write(rf, body.to_string());
                }
                std::process::exit(if res.is_ok() { 0 } else { 1 });
            }
            "--sensor-task" => {
                let op = args.get(2).map(|s| s.as_str()).unwrap_or("");
                let res = if op == "delete" {
                    ntp::delete_sensor_task_core()
                } else {
                    ntp::register_sensor_task_core(&app_info::data_dir())
                };
                if let Some(rf) = arg_value(&args, "--result") {
                    let body = serde_json::json!({
                        "ok": res.is_ok(),
                        "error": res.as_ref().err().map(|e| e.to_string()).unwrap_or_default()
                    });
                    let _ = std::fs::write(rf, body.to_string());
                }
                std::process::exit(if res.is_ok() { 0 } else { 1 });
            }
            "--ntp-status" => {
                attach_parent_console();
                let cfg = AppConfig::load();
                let t = ntp::query_ntp_task(
                    cfg.ntp.task_registered,
                    cfg.ntp.task_hours,
                    &cfg.ntp.task_exe,
                );
                let out = format!(
                    "elevated={} exe={} task_exists={} hours={} from_hint={}\n",
                    diagnostics::is_elevated(),
                    app_info::exe_path().display(),
                    t.exists,
                    t.interval_hours,
                    t.from_hint
                );
                print!("{}", out);
                if let Some(f) = arg_value(&args, "--out") {
                    let _ = std::fs::write(f, out);
                }
                return;
            }
            "--test-ntp" => {
                attach_parent_console();
                let apply = args.iter().any(|a| a == "--apply");
                let mut cfg = AppConfig::load();
                let res = ntp::sync_now(&mut cfg.ntp, apply);
                let _ = cfg.save(false);
                println!("NTP sync ok={} server={} detail={}", res.ok, res.server, res.detail);
                std::process::exit(if res.ok { 0 } else { 1 });
            }
            "--test-wallpaper" => {
                attach_parent_console();
                let days = arg_value(&args, "--days")
                    .and_then(|s| s.parse::<i32>().ok())
                    .unwrap_or(2);
                let mut cfg = AppConfig::load();
                if let Some(d) = arg_value(&args, "--dir") {
                    cfg.wallpaper.dir = d;
                }
                if let Some(r) = arg_value(&args, "--res") {
                    cfg.wallpaper.resolution = r;
                }
                let (ok, fail) = wallpaper::fetch_batch(&mut cfg.wallpaper, days, true);
                println!("Wallpaper batch ok={} fail={} total={}", ok, fail, cfg.wallpaper.days.len());
                if args.iter().any(|a| a == "--apply") {
                    if let Some(first) = cfg.wallpaper.days.first() {
                        let p = wallpaper::resolve_dir(&cfg.wallpaper).join(&first.file);
                        let _ = wallpaper::apply_wallpaper_path(&p);
                    }
                }
                return;
            }
            "--export-diag" => {
                attach_parent_console();
                let cfg = do_core::config::AppConfig::load();
                do_core::i18n::init_language(&cfg.general.language);
                monitor::write_sensor_report(&app_info::data_dir());
                let rep = monitor::build_sensor_light_report();
                match diagnostics::export_diagnostic_package(&rep) {
                    Ok(p) => println!("{}", p.display()),
                    Err(e) => {
                        eprintln!("export failed: {}", e);
                        std::process::exit(1);
                    }
                }
                return;
            }
            "--heal-capture" => {
                attach_parent_console();
                let res = DesktopRightClick::release_stuck_desktop_capture();
                println!("capture={}", res);
                std::process::exit(if res == "(无)" { 0 } else { 1 });
            }
            "--close-cred" => {
                let n = hello_auth::close_host_windows(700);
                attach_parent_console();
                println!("closed {}", n);
                return;
            }
            "--probe-sensors" => {
                attach_parent_console();
                println!("{}", monitor::build_sensor_light_report());
                return;
            }
            "--probe-fg" => {
                attach_parent_console();
                if let Some(proc_name) = args.get(2) {
                    println!("{}", hello_auth::force_test_process(proc_name));
                } else {
                    for w in hello_auth::dump_visible_windows() {
                        println!("  {}", w);
                    }
                }
                return;
            }
            "--probe-hello" => {
                attach_parent_console();
                println!("Windows Hello availability: {:?}", hello_auth::check_availability(true));
                return;
            }
            "--probe-hotkey" => {
                attach_parent_console();
                let owners = args.iter().any(|a| a == "--owners");
                let specs: Vec<String> = args
                    .iter()
                    .skip(2)
                    .filter(|a| !a.starts_with("--"))
                    .cloned()
                    .collect();
                let targets = if specs.is_empty() {
                    let h = AppConfig::load().hotkeys;
                    vec![h.search, h.toggle, h.organize, h.new_box, h.new_note]
                } else {
                    specs
                };
                let mut any_bad = false;
                for sp in targets {
                    let p = hotkeys::parse(&sp);
                    if p.result != ParseResult::Ok {
                        println!("BAD   {}: {}", sp, p.error);
                        any_bad = true;
                    } else if hotkeys::try_claim(p.mods, p.vk) {
                        println!("FREE  {}", sp);
                    } else {
                        any_bad = true;
                        if owners {
                            let rep = hotkeys::find_owner(p.mods, p.vk);
                            println!("TAKEN {}: {}", sp, rep.detail);
                        } else {
                            println!("TAKEN {}", sp);
                        }
                    }
                }
                std::process::exit(if any_bad { 1 } else { 0 });
            }
            "--seed-notes" => {
                let mode = args.get(2).map(|s| s.as_str()).unwrap_or("-");
                note_store::reload();
                let _ = note_store::add("示例便条", "这是一条测试便条内容。", "#FFF3B0", 236.0, 150.0);
                if let Some(pwd) = mode.strip_prefix("open:") {
                    let _ = note_store::set_password(pwd);
                } else if let Some(pwd) = mode.strip_prefix("locked:") {
                    let _ = note_store::set_password(pwd);
                    note_store::lock();
                }
                return;
            }
            // All self-test suites
            "--selftest-hotkey" => { attach_parent_console(); std::process::exit(selftest::selftest_hotkey()); }
            "--selftest-notes" => { attach_parent_console(); std::process::exit(selftest::selftest_notes()); }
            "--selftest-clipboard" => { attach_parent_console(); std::process::exit(selftest::selftest_clipboard()); }
            "--selftest-screenshot" => { attach_parent_console(); std::process::exit(selftest::selftest_screenshot()); }
            "--selftest-search" => { attach_parent_console(); std::process::exit(selftest::selftest_search()); }
            "--selftest-ntp" => { attach_parent_console(); std::process::exit(selftest::selftest_ntp()); }
            "--test-holiday" => { attach_parent_console(); std::process::exit(selftest::selftest_holiday()); }
            "--selftest-unlock" => { attach_parent_console(); std::process::exit(selftest::selftest_unlock()); }
            "--selftest-diag" => { attach_parent_console(); std::process::exit(selftest::selftest_diag()); }
            "--selftest-watch" => { attach_parent_console(); std::process::exit(selftest::selftest_watch()); }
            "--selftest-config-location" => { attach_parent_console(); std::process::exit(selftest::selftest_config_location()); }
            "--selftest-startup" => { attach_parent_console(); std::process::exit(selftest::selftest_startup()); }
            "--selftest-stall" => { attach_parent_console(); std::process::exit(selftest::selftest_stall()); }
            "--selftest-monitor" => { attach_parent_console(); std::process::exit(selftest::selftest_monitor()); }
            "--selftest-sensor" => { attach_parent_console(); std::process::exit(selftest::selftest_sensor()); }
            "--selftest-parity" => { attach_parent_console(); std::process::exit(selftest::selftest_parity()); }
            "--selftest-all" => {
                attach_parent_console();
                let results = [
                    selftest::selftest_hotkey(),
                    selftest::selftest_notes(),
                    selftest::selftest_clipboard(),
                    selftest::selftest_screenshot(),
                    selftest::selftest_search(),
                    selftest::selftest_ntp(),
                    selftest::selftest_holiday(),
                    selftest::selftest_unlock(),
                    selftest::selftest_diag(),
                    selftest::selftest_watch(),
                    selftest::selftest_config_location(),
                    selftest::selftest_startup(),
                    selftest::selftest_stall(),
                    selftest::selftest_monitor(),
                    selftest::selftest_sensor(),
                    selftest::selftest_parity(),
                ];
                let failed = results.iter().filter(|&&c| c != 0).count();
                println!("\n=== ALL SELFTEST SUITES COMPLETE: {}/{} passed ===", results.len() - failed, results.len());
                std::process::exit(if failed == 0 { 0 } else { 1 });
            }
            _ => {}
        }
    }

    // ---------------------------------------------------------------------
    // Single-Instance Mutex (bypassable with DO_ALLOW_MULTI=1 + DO_DATA_DIR)
    // ---------------------------------------------------------------------
    let multi_for_test = std::env::var("DO_ALLOW_MULTI").map(|v| v == "1").unwrap_or(false)
        && std::env::var("DO_DATA_DIR")
            .map(|v| !v.trim().is_empty())
            .unwrap_or(false);

    let mutex_handle = if !multi_for_test {
        let name = to_wide("Local\\DesktopOrganizer.Rust.SingleInstance");
        let host_cls = to_wide("DesktopOrganizerHostWnd");
        let overlay_cls = to_wide("DesktopOrganizerOverlayWnd");
        let wait_pid = arg_value(&args, "--wait-pid").and_then(|s| s.parse::<u32>().ok());
        if let Some(wpid) = wait_pid {
            use windows::Win32::System::Threading::{OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE};
            unsafe {
                if let Ok(h) = OpenProcess(PROCESS_SYNCHRONIZE, false, wpid) {
                    let _ = WaitForSingleObject(h, 5000);
                    let _ = CloseHandle(h);
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(120));
        }
        unsafe {
            let already_wnd = FindWindowW(PCWSTR(host_cls.as_ptr()), PCWSTR::null())
                .map(|h| !h.0.is_null())
                .unwrap_or(false)
                || FindWindowW(PCWSTR(overlay_cls.as_ptr()), PCWSTR::null())
                    .map(|h| !h.0.is_null())
                    .unwrap_or(false);
            let res = CreateMutexW(None, true, PCWSTR(name.as_ptr()));
            let err = GetLastError();
            let already_mutex = res.is_err()
                || err == ERROR_ALREADY_EXISTS
                || err == ERROR_ACCESS_DENIED;
            if already_wnd || already_mutex {
                if let Ok(hm) = res {
                    let _ = CloseHandle(hm);
                }
                let is_autostart = args.iter().any(|a| a == "--autostart");
                let early_boot = windows::Win32::System::SystemInformation::GetTickCount64() < 180_000;
                if !is_autostart && !early_boot {
                    dialogs::msg_info(
                        do_core::app_info::display_name(),
                        do_core::i18n::tr(
                            "桌面助手已经在运行了，无法重复启动。\n（请在任务栏右下角托盘图标中找到它）",
                            "Desktop Assistant is already running.\n(Find its icon in the system tray at the bottom-right corner.)",
                        ),
                    );
                }
                return;
            }
            res.ok()
        }
    } else {
        None
    };

    let start_opts = controller::StartOptions {
        reset_layout: args.iter().any(|a| a == "--reset-layout"),
        open_settings: args.iter().any(|a| a == "--settings"),
        settings_page: arg_value(&args, "--settings-page"),
        new_note: args.iter().any(|a| a == "--new-note"),
    };

    let _main_alive_guard = if !multi_for_test {
        monitor::acquire_main_alive_guard()
    } else {
        None
    };

    if !check_system_runtime_deps() {
        if let Some(h) = mutex_handle {
            unsafe {
                let _ = CloseHandle(h);
            }
        }
        return;
    }

    if let Err(e) = controller::run_app(start_opts) {
        do_core::diag::error(&format!("主循环异常退出: {}", e));
        dialogs::msg_warn(
            do_core::i18n::tr("桌面助手异常", "Desktop Assistant Error"),
            &format!(
                "{}{}",
                do_core::i18n::tr("程序遇到意外错误：", "Unexpected error: "),
                e
            ),
        );
    }

    if let Some(h) = mutex_handle {
        unsafe {
            let _ = CloseHandle(h);
        }
    }
    let _ = PathBuf::new();
    let _ = native::dpi_scale();
}

fn check_system_runtime_deps() -> bool {
    use windows::Win32::Foundation::FreeLibrary;
    use windows::Win32::System::LibraryLoader::LoadLibraryW;

    // CRT is statically linked (+crt-static), so VC++ Redistributable (vcruntime140.dll)
    // is NOT required and launches silently without prompting. Only verify core Windows OS DLLs.
    const REQUIRED_OS_DLLS: &[(&str, &str)] = &[
        ("d2d1.dll", "Direct2D 图形渲染组件"),
        ("dwrite.dll", "DirectWrite 字体渲染组件"),
        ("dxgi.dll", "DXGI 显示基础组件"),
        ("pdh.dll", "Windows 性能计数器组件"),
    ];

    let mut missing_os: Vec<String> = Vec::new();
    for &(dll, desc) in REQUIRED_OS_DLLS {
        let wide = to_wide(dll);
        let loaded = unsafe { LoadLibraryW(PCWSTR(wide.as_ptr())) };
        match loaded {
            Ok(h) if !h.0.is_null() => unsafe {
                let _ = FreeLibrary(h);
            },
            _ => missing_os.push(format!("• {}（{}）", dll, desc)),
        }
    }

    if !missing_os.is_empty() {
        let msg = format!(
            "当前系统缺少以下基础运行组件：\n{}\n\n是否立即打开微软官方页面下载补充？",
            missing_os.join("\n")
        );
        if dialogs::ask_yes_no("缺少系统运行组件", &msg) {
            let _ = native::shell_open(
                "https://learn.microsoft.com/zh-cn/cpp/windows/latest-supported-vc-redist",
                "open",
                "",
            );
        }
        return false;
    }

    // Only check NVIDIA driver component nvml.dll when an NVIDIA GPU is actually present
    if do_services::monitor::has_nvidia_gpu() {
        let nvml_ok = ["nvml.dll", r"C:\Windows\System32\nvml.dll"]
            .iter()
            .any(|cand| {
                let wide = to_wide(cand);
                match unsafe { LoadLibraryW(PCWSTR(wide.as_ptr())) } {
                    Ok(h) if !h.0.is_null() => {
                        unsafe {
                            let _ = FreeLibrary(h);
                        }
                        true
                    }
                    _ => false,
                }
            });
        if !nvml_ok {
            let msg = "检测到当前电脑配有 NVIDIA 显卡，但未找到驱动组件 nvml.dll（资源监控将无法读取 N 卡温度与占用率）。\n\n是否前往 NVIDIA 官网下载安装官方显卡驱动？（点「否」将继续启动程序）";
            if dialogs::ask_yes_no("NVIDIA 显卡驱动提示", msg) {
                let _ = native::shell_open(
                    "https://www.nvidia.cn/Download/index.aspx",
                    "open",
                    "",
                );
            }
        }
    }

    true
}
