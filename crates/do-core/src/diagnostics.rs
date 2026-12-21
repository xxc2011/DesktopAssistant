use crate::{app_info, config_location, diag, note_store};
use chrono::Local;
use once_cell::sync::Lazy;
use parking_lot::{Condvar, Mutex};
use std::collections::VecDeque;
use std::fs::{self, File};
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND};
use windows::Win32::Security::{
    GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY,
};
use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows::Win32::System::Threading::{
    GetCurrentProcess, GetExitCodeProcess, GetProcessIoCounters, GetSystemTimes, OpenProcessToken,
    WaitForSingleObject, IO_COUNTERS,
};
use windows::Win32::UI::Shell::{ShellExecuteExW, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW};
use windows::Win32::UI::WindowsAndMessaging::{
    GetSystemMetrics, SM_CMONITORS, SM_CXSCREEN, SM_CYSCREEN, SW_HIDE, SW_SHOWNORMAL,
};
use zip::write::SimpleFileOptions;
use zip::ZipWriter;

// =========================================================================
// Elevation
// =========================================================================

static ELEVATED_CACHE: Lazy<bool> = Lazy::new(|| unsafe {
    let mut token = HANDLE::default();
    if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
        return false;
    }
    let mut elev = TOKEN_ELEVATION::default();
    let mut size = 0u32;
    let ok = GetTokenInformation(
        token,
        TokenElevation,
        Some(&mut elev as *mut _ as *mut _),
        std::mem::size_of::<TOKEN_ELEVATION>() as u32,
        &mut size,
    )
    .is_ok();
    let _ = CloseHandle(token);
    ok && elev.TokenIsElevated != 0
});

pub fn is_elevated() -> bool {
    *ELEVATED_CACHE
}

pub fn restart_as_admin(extra_args: &str) -> Result<(), String> {
    let exe = app_info::exe_path();
    let verb: Vec<u16> = "runas\0".encode_utf16().collect();
    let file: Vec<u16> = format!("{}\0", exe.display()).encode_utf16().collect();
    let params: Vec<u16> = format!("{}\0", extra_args).encode_utf16().collect();
    let mut sei = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        lpVerb: PCWSTR(verb.as_ptr()),
        lpFile: PCWSTR(file.as_ptr()),
        lpParameters: if extra_args.is_empty() {
            PCWSTR::null()
        } else {
            PCWSTR(params.as_ptr())
        },
        nShow: if extra_args.starts_with("--") { SW_HIDE.0 } else { SW_SHOWNORMAL.0 },
        hwnd: HWND::default(),
        ..Default::default()
    };
    unsafe {
        if ShellExecuteExW(&mut sei).is_ok() {
            Ok(())
        } else {
            let err = windows::Win32::Foundation::GetLastError().0;
            if err == 1223 {
                Err("已取消管理员授权".to_string())
            } else {
                Err(format!("以管理员身份启动失败 (错误码 {})", err))
            }
        }
    }
}

/// Runs a standalone elevated helper invocation of `DesktopAssistant.exe` with `extra_args`,
/// waits up to `timeout_ms` for completion without restarting the main application, and returns
/// the helper's exit code.
pub fn run_elevated_and_wait(extra_args: &str, timeout_ms: u32) -> Result<u32, String> {
    let exe = app_info::exe_path();
    let verb: Vec<u16> = "runas\0".encode_utf16().collect();
    let file: Vec<u16> = format!("{}\0", exe.display()).encode_utf16().collect();
    let params: Vec<u16> = format!("{}\0", extra_args).encode_utf16().collect();
    let mut sei = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS,
        lpVerb: PCWSTR(verb.as_ptr()),
        lpFile: PCWSTR(file.as_ptr()),
        lpParameters: if extra_args.is_empty() {
            PCWSTR::null()
        } else {
            PCWSTR(params.as_ptr())
        },
        nShow: SW_HIDE.0,
        hwnd: HWND::default(),
        ..Default::default()
    };
    unsafe {
        if ShellExecuteExW(&mut sei).is_err() {
            let err = windows::Win32::Foundation::GetLastError().0;
            return if err == 1223 {
                Err("已取消管理员授权".to_string())
            } else {
                Err(format!("以管理员身份启动失败 (错误码 {})", err))
            };
        }
        let mut code = 0u32;
        if !sei.hProcess.is_invalid() {
            let _ = WaitForSingleObject(sei.hProcess, timeout_ms);
            let _ = GetExitCodeProcess(sei.hProcess, &mut code);
            let _ = CloseHandle(sei.hProcess);
        }
        Ok(code)
    }
}

// =========================================================================
// SingleFlight<T>
// =========================================================================

pub struct SingleFlight<T: Clone + Send + 'static> {
    state: Mutex<SfState<T>>,
    cv: Condvar,
    merged_count: AtomicU64,
}

struct SfState<T> {
    in_flight: bool,
    generation: u64,
    last_result: Option<Result<T, String>>,
}

impl<T: Clone + Send + 'static> Default for SingleFlight<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T: Clone + Send + 'static> SingleFlight<T> {
    pub fn new() -> Self {
        Self {
            state: Mutex::new(SfState {
                in_flight: false,
                generation: 0,
                last_result: None,
            }),
            cv: Condvar::new(),
            merged_count: AtomicU64::new(0),
        }
    }

    pub fn merged(&self) -> u64 {
        self.merged_count.load(Ordering::Relaxed)
    }

    pub fn join_or_start<F>(&self, body: F) -> (Result<T, String>, bool)
    where
        F: FnOnce() -> Result<T, String>,
    {
        let mut st = self.state.lock();
        if st.in_flight {
            let target_gen = st.generation;
            self.merged_count.fetch_add(1, Ordering::Relaxed);
            while st.in_flight && st.generation == target_gen {
                self.cv.wait(&mut st);
            }
            let res = st
                .last_result
                .clone()
                .unwrap_or_else(|| Err("SingleFlight 结果丢失".to_string()));
            return (res, true);
        }

        st.in_flight = true;
        st.generation += 1;
        st.last_result = None;
        drop(st);

        let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(body))
            .unwrap_or_else(|_| Err("SingleFlight 执行发生 panic".to_string()));

        let mut st = self.state.lock();
        st.in_flight = false;
        st.last_result = Some(res.clone());
        self.cv.notify_all();
        (res, false)
    }
}

// =========================================================================
// StartupTrace
// =========================================================================

struct TraceState {
    started: Option<Instant>,
    marks: Vec<(String, u128)>,
    finished: bool,
}

static TRACE: Lazy<Mutex<TraceState>> = Lazy::new(|| {
    Mutex::new(TraceState {
        started: None,
        marks: Vec::new(),
        finished: false,
    })
});

pub fn startup_begin() {
    let mut st = TRACE.lock();
    st.started = Some(Instant::now());
    st.marks.clear();
    st.finished = false;
}

pub fn startup_mark(label: &str) {
    let mut st = TRACE.lock();
    let Some(t0) = st.started else { return };
    if st.finished {
        return;
    }
    st.marks.push((label.to_string(), t0.elapsed().as_millis()));
}

pub fn startup_finish() -> String {
    let mut st = TRACE.lock();
    let Some(t0) = st.started else {
        return String::new();
    };
    if st.finished {
        return String::new();
    }
    st.finished = true;
    let total = t0.elapsed().as_millis();
    let parts: Vec<String> = st
        .marks
        .iter()
        .map(|(k, ms)| format!("{} {}ms", k, ms))
        .collect();
    let line = format!("启动耗时 共 {}ms [{}]", total, parts.join(" → "));
    diag::event(&line);
    line
}

pub fn startup_snapshot() -> Vec<(String, u128)> {
    TRACE.lock().marks.clone()
}

// =========================================================================
// ResourceWatch
// =========================================================================

#[derive(Debug, Clone, Copy)]
pub struct ResSample {
    pub sys_cpu: f64,
    pub io_mb_s: f64,
    pub drift_ms: u64,
}

static RES_RUNNING: AtomicBool = AtomicBool::new(false);
static RES_SAMPLES: Lazy<Mutex<VecDeque<ResSample>>> = Lazy::new(|| Mutex::new(VecDeque::with_capacity(24)));

pub fn resource_watch_start() {
    if RES_RUNNING.swap(true, Ordering::SeqCst) {
        return;
    }
    let _ = thread::Builder::new()
        .name("resource-watch".to_string())
        .spawn(|| {
            let mut prev_sys = read_system_times();
            let mut prev_io = read_process_io();
            let mut last_drift_log: Option<Instant> = None;

            while RES_RUNNING.load(Ordering::Relaxed) {
                let t0 = Instant::now();
                thread::sleep(Duration::from_millis(500));
                let elapsed = t0.elapsed().as_millis() as u64;
                let drift = elapsed.saturating_sub(500);

                let cur_sys = read_system_times();
                let cur_io = read_process_io();

                let sys_cpu = compute_sys_cpu(prev_sys, cur_sys);
                let io_bytes = cur_io.saturating_sub(prev_io);
                let io_mb_s = (io_bytes as f64) / (1024.0 * 1024.0) / ((elapsed.max(1) as f64) / 1000.0);

                prev_sys = cur_sys;
                prev_io = cur_io;

                {
                    let mut q = RES_SAMPLES.lock();
                    if q.len() >= 20 {
                        q.pop_front();
                    }
                    q.push_back(ResSample {
                        sys_cpu,
                        io_mb_s,
                        drift_ms: drift,
                    });
                }

                if drift >= 800 && last_drift_log.map_or(true, |t| t.elapsed() >= Duration::from_secs(3)) {
                    last_drift_log = Some(Instant::now());
                    diag::event(&format!(
                        "系统调度抖动 {}ms (CPU {:.0}%, IO {:.1} MB/s)",
                        drift, sys_cpu, io_mb_s
                    ));
                }
            }
        });
}

pub fn resource_watch_stop() {
    RES_RUNNING.store(false, Ordering::SeqCst);
}

pub fn resource_watch_summary() -> String {
    let q = RES_SAMPLES.lock();
    if q.is_empty() {
        return "无采样".to_string();
    }
    let n = q.len() as f64;
    let avg_cpu = q.iter().map(|s| s.sys_cpu).sum::<f64>() / n;
    let max_drift = q.iter().map(|s| s.drift_ms).max().unwrap_or(0);
    let avg_io = q.iter().map(|s| s.io_mb_s).sum::<f64>() / n;
    format!(
        "近10s 系统CPU均值 {:.0}% · 最大调度抖动 {}ms · IO {:.1}MB/s",
        avg_cpu, max_drift, avg_io
    )
}

fn read_system_times() -> (u64, u64, u64) {
    unsafe {
        let mut idle = Default::default();
        let mut kernel = Default::default();
        let mut user = Default::default();
        if GetSystemTimes(Some(&mut idle), Some(&mut kernel), Some(&mut user)).is_ok() {
            let f = |ft: windows::Win32::Foundation::FILETIME| {
                ((ft.dwHighDateTime as u64) << 32) | (ft.dwLowDateTime as u64)
            };
            (f(idle), f(kernel), f(user))
        } else {
            (0, 0, 0)
        }
    }
}

fn compute_sys_cpu(prev: (u64, u64, u64), cur: (u64, u64, u64)) -> f64 {
    let di = cur.0.saturating_sub(prev.0);
    let dk = cur.1.saturating_sub(prev.1);
    let du = cur.2.saturating_sub(prev.2);
    let total = dk + du;
    if total == 0 {
        0.0
    } else {
        ((1.0 - (di as f64) / (total as f64)) * 100.0).clamp(0.0, 100.0)
    }
}

fn read_process_io() -> u64 {
    unsafe {
        let mut io = IO_COUNTERS::default();
        if GetProcessIoCounters(GetCurrentProcess(), &mut io).is_ok() {
            io.ReadTransferCount + io.WriteTransferCount
        } else {
            0
        }
    }
}

// =========================================================================
// StallWatch
// =========================================================================

static STALL_BREADCRUMBS: Lazy<Mutex<Vec<String>>> = Lazy::new(|| Mutex::new(Vec::new()));
static STALL_LAST_MARK: Lazy<Mutex<String>> = Lazy::new(|| Mutex::new(String::new()));
static STALL_NOTICE_COUNT: AtomicU64 = AtomicU64::new(0);
static STALL_MAX_NOTICE_MS: AtomicU64 = AtomicU64::new(0);
static STALL_COUNT: AtomicU64 = AtomicU64::new(0);
static STALL_RUNNING: AtomicBool = AtomicBool::new(false);

pub struct StallScopeGuard;

impl Drop for StallScopeGuard {
    fn drop(&mut self) {
        let mut s = STALL_BREADCRUMBS.lock();
        s.pop();
    }
}

pub fn stall_scope(what: &str) -> StallScopeGuard {
    STALL_BREADCRUMBS.lock().push(what.to_string());
    StallScopeGuard
}

pub fn stall_mark(what: &str) {
    *STALL_LAST_MARK.lock() = what.to_string();
}

pub fn stall_breadcrumb() -> String {
    let stack = STALL_BREADCRUMBS.lock();
    if !stack.is_empty() {
        return stack.join(" → ");
    }
    STALL_LAST_MARK.lock().clone()
}

pub fn stall_record_probe(latency_ms: u64) {
    if (250..600).contains(&latency_ms) {
        STALL_NOTICE_COUNT.fetch_add(1, Ordering::Relaxed);
        STALL_MAX_NOTICE_MS.fetch_max(latency_ms, Ordering::Relaxed);
    } else if latency_ms >= 600 {
        STALL_COUNT.fetch_add(1, Ordering::Relaxed);
        let bc = stall_breadcrumb();
        let ws_mb = process_working_set_mb();
        let mem = system_memory_percent();
        diag::event(&format!(
            "界面卡顿 {}ms | 位置={} | 内存={}%(本进程 {:.1}MB) | {}",
            latency_ms,
            if bc.is_empty() { "空闲" } else { &bc },
            mem,
            ws_mb,
            resource_watch_summary()
        ));
    }
}

pub fn stall_stats() -> (u64, u64, u64) {
    (
        STALL_NOTICE_COUNT.load(Ordering::Relaxed),
        STALL_MAX_NOTICE_MS.load(Ordering::Relaxed),
        STALL_COUNT.load(Ordering::Relaxed),
    )
}

pub fn stall_reset_stats() {
    STALL_NOTICE_COUNT.store(0, Ordering::Relaxed);
    STALL_MAX_NOTICE_MS.store(0, Ordering::Relaxed);
    STALL_COUNT.store(0, Ordering::Relaxed);
}

pub fn stall_watch_start_with_ping<F>(ping_ui: F)
where
    F: Fn() -> bool + Send + Sync + 'static,
{
    if STALL_RUNNING.swap(true, Ordering::SeqCst) {
        return;
    }
    let ping = Arc::new(ping_ui);
    let _ = thread::Builder::new()
        .name("stall-watch".to_string())
        .spawn(move || {
            while STALL_RUNNING.load(Ordering::Relaxed) {
                thread::sleep(Duration::from_millis(400));
                if !STALL_RUNNING.load(Ordering::Relaxed) {
                    break;
                }
                let t0 = Instant::now();
                let ok = ping();
                let ms = t0.elapsed().as_millis() as u64;
                if !ok {
                    stall_record_probe(8000);
                } else {
                    stall_record_probe(ms);
                }
            }
        });
}

pub fn stall_watch_stop() {
    STALL_RUNNING.store(false, Ordering::SeqCst);
}

pub fn process_working_set_mb() -> f64 {
    unsafe {
        let mut pmc = PROCESS_MEMORY_COUNTERS {
            cb: std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
            ..Default::default()
        };
        if GetProcessMemoryInfo(GetCurrentProcess(), &mut pmc, pmc.cb).is_ok() {
            (pmc.WorkingSetSize as f64) / (1024.0 * 1024.0)
        } else {
            0.0
        }
    }
}

pub fn system_memory_percent() -> u32 {
    unsafe {
        let mut ms = MEMORYSTATUSEX {
            dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
            ..Default::default()
        };
        if GlobalMemoryStatusEx(&mut ms).is_ok() {
            ms.dwMemoryLoad
        } else {
            0
        }
    }
}

// =========================================================================
// CrashGuard + SysReport + DiagnosticPackage
// =========================================================================

pub fn install_crash_guard(args: &[String]) {
    let args_owned = args.to_vec();
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let msg = format!("{}", info);
        let crash_path = write_crash_log("fatal", &msg);
        diag::error(&format!("致命异常: {} -> {:?}", msg, crash_path));
        prev(info);

        if should_auto_restart(&args_owned) {
            thread::sleep(Duration::from_millis(400));
            let exe = app_info::exe_path();
            let _ = std::process::Command::new(exe).arg("--restarted").spawn();
        }
    }));
}

fn should_auto_restart(args: &[String]) -> bool {
    if std::env::var("DO_NO_RESTART").map(|v| v == "1").unwrap_or(false) {
        return false;
    }
    if std::env::var("DO_DRYRUN").map(|v| v == "1").unwrap_or(false) {
        return false;
    }
    if args.iter().any(|a| {
        a == "--restarted"
            || a.starts_with("--selftest")
            || a.starts_with("--test-")
            || a.starts_with("--probe")
            || a.starts_with("--shot-")
            || a.starts_with("--ntp-")
            || a.starts_with("--sensor-")
            || a == "--heal-capture"
            || a == "--seed-notes"
            || a == "--screenshot"
    }) {
        return false;
    }
    recent_crash_count_10m() < 3
}

fn crash_dir() -> PathBuf {
    app_info::data_dir().join("crash")
}

fn recent_crash_count_10m() -> usize {
    let dir = crash_dir();
    let Ok(rd) = fs::read_dir(&dir) else {
        return 0;
    };
    let cutoff = std::time::SystemTime::now() - Duration::from_secs(600);
    rd.flatten()
        .filter(|e| {
            e.metadata()
                .and_then(|m| m.modified())
                .map(|t| t >= cutoff)
                .unwrap_or(false)
        })
        .count()
}

pub fn write_crash_log(kind: &str, detail: &str) -> PathBuf {
    let dir = crash_dir();
    let _ = fs::create_dir_all(&dir);
    let stamp = Local::now().format("%Y%m%d-%H%M%S");
    let path = dir.join(format!("crash-{}-{}.log", stamp, kind));
    let mut text = String::new();
    text.push_str(&sys_report_text());
    text.push_str("\n=== 异常详情 ===\n");
    text.push_str(detail);
    text.push_str("\n\n=== 最近 80 行诊断日志 ===\n");
    for l in diag::tail(80) {
        text.push_str(&l);
        text.push('\n');
    }
    let _ = fs::write(&path, text.as_bytes());
    path
}

fn read_reg_sz(subkey: &str, value_name: &str) -> Option<String> {
    use windows::Win32::System::Registry::{
        RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_LOCAL_MACHINE, KEY_READ, REG_SZ,
    };
    unsafe {
        let sk: Vec<u16> = subkey.encode_utf16().chain(std::iter::once(0)).collect();
        let vn: Vec<u16> = value_name.encode_utf16().chain(std::iter::once(0)).collect();
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            windows::core::PCWSTR(sk.as_ptr()),
            0,
            KEY_READ,
            &mut hkey,
        )
        .is_err()
        {
            return None;
        }
        let mut buf = [0u16; 512];
        let mut cb = (buf.len() * 2) as u32;
        let mut ty = REG_SZ;
        let ok = RegQueryValueExW(
            hkey,
            windows::core::PCWSTR(vn.as_ptr()),
            None,
            Some(&mut ty),
            Some(buf.as_mut_ptr() as *mut u8),
            Some(&mut cb),
        )
        .is_ok();
        let _ = RegCloseKey(hkey);
        if ok && cb >= 2 {
            let len = (cb as usize / 2).saturating_sub(1);
            let s = String::from_utf16_lossy(&buf[..len]).trim().to_string();
            if !s.is_empty() {
                return Some(s);
            }
        }
        None
    }
}

fn describe_windows_and_hardware() -> String {
    use crate::i18n::tr;
    use windows::Win32::Globalization::GetUserDefaultLocaleName;
    use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};

    let prod = read_reg_sz(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion", "ProductName")
        .unwrap_or_else(|| "Windows".to_string());
    let disp = read_reg_sz(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion", "DisplayVersion")
        .unwrap_or_default();
    let build = read_reg_sz(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion", "CurrentBuildNumber")
        .unwrap_or_default();
    let cpu = read_reg_sz(r"HARDWARE\DESCRIPTION\System\CentralProcessor\0", "ProcessorNameString")
        .unwrap_or_else(|| std::env::var("PROCESSOR_IDENTIFIER").unwrap_or_default());
    let mb_mfg = read_reg_sz(r"HARDWARE\DESCRIPTION\System\BIOS", "BaseBoardManufacturer")
        .unwrap_or_default();
    let mb_prod = read_reg_sz(r"HARDWARE\DESCRIPTION\System\BIOS", "BaseBoardProduct")
        .unwrap_or_default();

    let sys_locale = unsafe {
        let mut buf = [0u16; 85];
        let n = GetUserDefaultLocaleName(&mut buf);
        if n > 1 {
            String::from_utf16_lossy(&buf[..(n as usize - 1)])
        } else {
            "unknown".to_string()
        }
    };
    let app_lang = crate::i18n::lang_code(crate::i18n::current());

    let ram_str = unsafe {
        let mut ms = MEMORYSTATUSEX {
            dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
            ..Default::default()
        };
        if GlobalMemoryStatusEx(&mut ms).is_ok() && ms.ullTotalPhys > 0 {
            let total_gb = ms.ullTotalPhys as f64 / (1024.0 * 1024.0 * 1024.0);
            let avail_gb = ms.ullAvailPhys as f64 / (1024.0 * 1024.0 * 1024.0);
            let used_gb = (total_gb - avail_gb).max(0.0);
            format!(
                "{:.1} / {:.1} GB ({}% {})",
                used_gb,
                total_gb,
                ms.dwMemoryLoad,
                tr("已用", "used")
            )
        } else {
            tr("未知", "Unknown").to_string()
        }
    };

    let disk_free = |path_str: &str| -> String {
        let w: Vec<u16> = path_str.encode_utf16().chain(std::iter::once(0)).collect();
        let mut free_avail = 0u64;
        let mut total = 0u64;
        let ok = unsafe {
            GetDiskFreeSpaceExW(
                windows::core::PCWSTR(w.as_ptr()),
                Some(&mut free_avail),
                Some(&mut total),
                None,
            )
            .is_ok()
        };
        if ok && total > 0 {
            format!(
                "{:.1} / {:.1} GB {}",
                free_avail as f64 / (1024.0 * 1024.0 * 1024.0),
                total as f64 / (1024.0 * 1024.0 * 1024.0),
                tr("可用", "free")
            )
        } else {
            tr("未知", "Unknown").to_string()
        }
    };

    format!(
        "{}: {} {} (Build {})\n{}: {} | {}: {}\n{}: {}\n{}: {} {}\n{}: {}\n{}: C:\\ {} | {}: {}",
        tr("系统", "OS"),
        prod,
        disp,
        build,
        tr("系统语言", "OS Locale"),
        sys_locale,
        tr("软件语言", "App Language"),
        app_lang,
        tr("处理器", "CPU"),
        cpu.trim(),
        tr("主板", "Motherboard"),
        mb_mfg.trim(),
        mb_prod.trim(),
        tr("整机内存", "System RAM"),
        ram_str,
        tr("磁盘空间", "Disk Space"),
        disk_free("C:\\"),
        tr("数据盘", "Data Drive"),
        disk_free(&app_info::data_dir().to_string_lossy())
    )
}

fn describe_scheduled_tasks() -> String {
    use crate::i18n::tr;
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let mut lines = Vec::new();
    for tn in ["DesktopOrganizer-SensorHost", "DesktopOrganizer-NtpSync"] {
        let out = std::process::Command::new("schtasks.exe")
            .args(["/Query", "/TN", tn, "/V", "/FO", "LIST"])
            .creation_flags(CREATE_NO_WINDOW)
            .output();
        match out {
            Ok(o) if o.status.success() => {
                let txt = String::from_utf8_lossy(&o.stdout);
                let mut cmd = String::new();
                let mut state = String::new();
                for l in txt.lines() {
                    let lt = l.trim();
                    if let Some(rest) = lt.strip_prefix("Task To Run:").or_else(|| lt.strip_prefix("要运行的任务:")) {
                        cmd = rest.trim().to_string();
                    } else if let Some(rest) = lt.strip_prefix("Status:").or_else(|| lt.strip_prefix("状态:")) {
                        state = rest.trim().to_string();
                    }
                }
                lines.push(format!(
                    "  - {tn}: {} [{}={state}] {cmd}",
                    tr("已注册", "Registered"),
                    tr("状态", "Status")
                ));
            }
            _ => lines.push(format!("  - {tn}: {}", tr("未注册", "Not registered"))),
        }
    }
    format!("{}:\n{}", tr("计划任务", "Scheduled Tasks"), lines.join("\n"))
}

fn describe_data_inventory() -> String {
    use crate::i18n::tr;
    let dir = app_info::data_dir();
    let mut items = Vec::new();
    for name in [
        "config.csharp.json",
        "notes.meta.json",
        "todos.json",
        "clipboard.json",
        "search_index.bin",
        "content_index.bin",
    ] {
        let p = dir.join(name);
        if let Ok(m) = fs::metadata(&p) {
            items.push(format!("  - {name}: {} KB", (m.len() + 1023) / 1024));
        } else {
            items.push(format!("  - {name}: {}", tr("(不存在)", "(missing)")));
        }
    }
    let rep_cnt = fs::read_dir(dir.join("cleaner_reports"))
        .map(|rd| rd.flatten().count())
        .unwrap_or(0);
    let wp_cnt = fs::read_dir(dir.join("wallpapers"))
        .map(|rd| rd.flatten().count())
        .unwrap_or(0);
    items.push(format!(
        "  - cleaner_reports/: {} {}",
        rep_cnt,
        tr("项", "items")
    ));
    items.push(format!(
        "  - wallpapers/: {} {}",
        wp_cnt,
        tr("个月份目录", "month folders")
    ));
    format!("{}:\n{}", tr("数据文件清单", "Data Files"), items.join("\n"))
}

fn redact_config_json(raw: &[u8]) -> Vec<u8> {
    fn mask_val(v: &mut serde_json::Value) {
        match v {
            serde_json::Value::Object(map) => {
                for (k, val) in map.iter_mut() {
                    let kl = k.to_ascii_lowercase();
                    if (kl.contains("password") || kl.contains("secret") || kl.contains("token") || kl.contains("api_key"))
                        && val.as_str().map(|s| !s.is_empty()).unwrap_or(false)
                    {
                        *val = serde_json::Value::String(
                            crate::i18n::tr("***(已脱敏)", "***(redacted)").to_string(),
                        );
                    } else {
                        mask_val(val);
                    }
                }
            }
            serde_json::Value::Array(arr) => {
                for item in arr.iter_mut() {
                    mask_val(item);
                }
            }
            _ => {}
        }
    }
    if let Ok(mut v) = serde_json::from_slice::<serde_json::Value>(raw) {
        mask_val(&mut v);
        if let Ok(pretty) = serde_json::to_vec_pretty(&v) {
            return pretty;
        }
    }
    raw.to_vec()
}

pub fn sys_report_text() -> String {
    use crate::i18n::tr;
    let (w, h, mons) = unsafe {
        (
            GetSystemMetrics(SM_CXSCREEN),
            GetSystemMetrics(SM_CYSCREEN),
            GetSystemMetrics(SM_CMONITORS),
        )
    };
    let dpi = crate::native::get_system_dpi();
    format!(
        "{}: {} v{} ({} | build {})\n{}: {}\n{}: {}\n{}: PID {} | {}: {} | {}: {:.1} MB\n{}\n{}: {}x{} ({} {}, DPI {} / {:.0}%)\n{}: {}\n{}: {}\n{}\n{}\n{}",
        tr("应用", "App"),
        tr(app_info::DISPLAY_NAME, "Desktop Assistant"),
        app_info::VERSION,
        app_info::EDITION,
        app_info::BUILD_DATE,
        tr("程序路径", "Executable"),
        app_info::exe_path().display(),
        tr("时间", "Time"),
        Local::now().format("%Y-%m-%d %H:%M:%S"),
        tr("进程", "Process"),
        std::process::id(),
        tr("提权", "Elevated"),
        if is_elevated() {
            tr("是（管理员）", "Yes (Admin)")
        } else {
            tr("否（普通用户）", "No (Standard)")
        },
        tr("内存", "Memory"),
        process_working_set_mb(),
        describe_windows_and_hardware(),
        tr("屏幕", "Display"),
        w,
        h,
        mons,
        tr("台显示器", "monitors"),
        dpi,
        (dpi as f64) * 100.0 / 96.0,
        tr("数据目录", "Data Dir"),
        config_location::describe_current(),
        tr("便条文件", "Notes Files"),
        note_store::describe_files(),
        describe_scheduled_tasks(),
        describe_data_inventory(),
        resource_watch_summary()
    )
}

fn build_module_diagnostics(sensor_light_report: &str) -> String {
    use crate::i18n::tr;
    let dir = app_info::data_dir();
    let cfg_val: Option<serde_json::Value> = fs::read(dir.join("config.csharp.json"))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok());

    let get_bool = |path: &[&str], def: bool| -> bool {
        let mut cur = match cfg_val.as_ref() {
            Some(v) => v,
            None => return def,
        };
        for k in path {
            match cur.get(*k) {
                Some(next) => cur = next,
                None => return def,
            }
        }
        cur.as_bool().unwrap_or(def)
    };
    let get_str = |path: &[&str]| -> String {
        let mut cur = match cfg_val.as_ref() {
            Some(v) => v,
            None => return String::new(),
        };
        for k in path {
            match cur.get(*k) {
                Some(next) => cur = next,
                None => return String::new(),
            }
        }
        cur.as_str().unwrap_or("").to_string()
    };

    let mut out = String::new();
    out.push_str(&format!(
        "=== {} v{} {} ===\n{}: {}\n\n",
        tr(app_info::DISPLAY_NAME, "Desktop Assistant"),
        app_info::VERSION,
        tr("各模块健康诊断", "Module Health Diagnostics"),
        tr("生成时间", "Generated"),
        Local::now().format("%Y-%m-%d %H:%M:%S")
    ));

    // [1] 配置与桌面网格
    let cfg_ok = cfg_val.is_some();
    let hide_icons = get_bool(&["general", "hide_native_icons"], false);
    let lang = get_str(&["general", "language"]);
    out.push_str(&format!(
        "{}\n  - {}: {}\n  - {}: {} | {}: {}\n  - {}: {}\n\n",
        tr("[1] 桌面网格与配置", "[1] Desktop Grid & Config"),
        tr("配置文件解析", "Config Parse"),
        if cfg_ok {
            tr("正常", "OK")
        } else {
            tr("异常（未找到或解析失败）", "Error (missing or invalid JSON)")
        },
        tr("界面语言", "UI Language"),
        if lang.is_empty() { "auto" } else { &lang },
        tr("隐藏系统桌面图标", "Hide Native Desktop Icons"),
        hide_icons,
        tr("数据目录", "Data Dir"),
        config_location::describe_current()
    ));

    // [2] 资源监控
    let mon_en = get_bool(&["monitor", "enabled"], true);
    let has_pawn = sensor_light_report.contains("初始化成功")
        || sensor_light_report.contains("Init OK")
        || sensor_light_report.contains("PawnIO 内核传感器在线");
    out.push_str(&format!(
        "{}\n  - {}: {} | {}: {} | {}: {}\n",
        tr("[2] 资源监控与传感器", "[2] Resource Monitor & Sensors"),
        tr("启用状态", "Enabled"),
        mon_en,
        tr("当前提权", "Elevated"),
        if is_elevated() { tr("是", "Yes") } else { tr("否", "No") },
        tr("PawnIO 可用", "PawnIO Ready"),
        if has_pawn {
            tr("是", "Yes")
        } else {
            tr("否（将回落至 ACPI/PDH）", "No (falling back to ACPI/PDH)")
        }
    ));
    for line in sensor_light_report.lines() {
        out.push_str(&format!("  - {line}\n"));
    }
    out.push('\n');

    // [3] 搜索与索引
    let search_en = get_bool(&["search", "enabled"], true);
    let idx_kb = fs::metadata(dir.join("search_index.bin")).map(|m| m.len() / 1024).unwrap_or(0);
    let cidx_kb = fs::metadata(dir.join("content_index.bin")).map(|m| m.len() / 1024).unwrap_or(0);
    out.push_str(&format!(
        "{}\n  - {}: {} | {}: {} KB | {}: {} KB\n\n",
        tr("[3] 文件搜索与内容索引", "[3] Search & Content Index"),
        tr("启用状态", "Enabled"),
        search_en,
        tr("文件索引", "File Index"),
        idx_kb,
        tr("内容索引", "Content Index"),
        cidx_kb
    ));

    // [4] 剪贴板
    let clip_en = get_bool(&["clipboard", "enabled"], true);
    let clip_kb = fs::metadata(dir.join("clipboard.json")).map(|m| m.len() / 1024).unwrap_or(0);
    out.push_str(&format!(
        "{}\n  - {}: {} | {}: {} KB\n\n",
        tr("[4] 剪贴板与连贴", "[4] Clipboard & Sequential Paste"),
        tr("启用状态", "Enabled"),
        clip_en,
        tr("历史文件", "History File"),
        clip_kb
    ));

    // [5] 加密便条与待办
    let todo_kb = fs::metadata(dir.join("todos.json")).map(|m| m.len() / 1024).unwrap_or(0);
    out.push_str(&format!(
        "{}\n  - {}: {}\n  - {}: {} KB\n\n",
        tr("[5] 加密便条与待办", "[5] Encrypted Notes & Todos"),
        tr("便条状态", "Notes Files"),
        note_store::describe_files(),
        tr("待办文件", "Todos File"),
        todo_kb
    ));

    // [6] 天气与日历
    let city = get_str(&["weather", "city"]);
    let w_en = get_bool(&["weather", "enabled"], true);
    out.push_str(&format!(
        "{}\n  - {}: {} | {}: {}\n\n",
        tr("[6] 日历与天气", "[6] Calendar & Weather"),
        tr("天气启用", "Weather Enabled"),
        w_en,
        tr("当前城市", "City"),
        if city.is_empty() {
            tr("(未设置)", "(unset)")
        } else {
            &city
        }
    ));

    // [7] 每日壁纸
    let wp_en = get_bool(&["wallpaper", "enabled"], false);
    let wp_dirs = fs::read_dir(dir.join("wallpapers")).map(|rd| rd.flatten().count()).unwrap_or(0);
    out.push_str(&format!(
        "{}\n  - {}: {} | {}: {} {}\n\n",
        tr("[7] 每日壁纸", "[7] Daily Wallpaper"),
        tr("自动壁纸启用", "Auto Wallpaper Enabled"),
        wp_en,
        tr("已缓存月份目录", "Cached Month Folders"),
        wp_dirs,
        tr("个", "")
    ));

    // [8] NTP 与计划任务
    let ntp_en = get_bool(&["ntp", "enabled"], false);
    out.push_str(&format!(
        "{}\n  - {}: {}\n{}\n\n",
        tr("[8] NTP 对时与计划任务", "[8] NTP Sync & Scheduled Tasks"),
        tr("自动对时启用", "Auto NTP Enabled"),
        ntp_en,
        describe_scheduled_tasks()
    ));

    // [9] 电脑清理大师
    let rep_cnt = fs::read_dir(dir.join("cleaner_reports")).map(|rd| rd.flatten().count()).unwrap_or(0);
    out.push_str(&format!(
        "{}\n  - {}: {} {}\n\n",
        tr("[9] 电脑清理大师", "[9] PC Cleaner Master"),
        tr("历史清理报表数", "Saved Clean Reports"),
        rep_cnt,
        tr("份", "")
    ));

    // [10] 最近错误/警告日志摘要
    let recent = diag::tail(60);
    let errs: Vec<&String> = recent
        .iter()
        .filter(|l| l.contains("失败") || l.contains("异常") || l.contains("错误") || l.contains("ERR") || l.contains("WARN") || l.contains("panic") || l.contains("failed"))
        .collect();
    out.push_str(&format!(
        "{} ({} {})\n",
        tr("[10] 最近错误/警告摘要", "[10] Recent Errors / Warnings"),
        errs.len(),
        tr("条命中（近 60 条日志）", "matches in last 60 log lines")
    ));
    if errs.is_empty() {
        out.push_str(&format!(
            "  - {}\n",
            tr("无明显错误或异常记录", "No errors or warnings found")
        ));
    } else {
        for e in errs.into_iter().rev().take(15) {
            out.push_str(&format!("  - {e}\n"));
        }
    }
    out
}

pub fn export_diagnostic_package(sensor_light_report: &str) -> anyhow::Result<PathBuf> {
    use crate::i18n::{is_en, tr};
    let stamp = Local::now().format("%Y%m%d-%H%M%S");
    let file_name = if is_en() {
        format!("DesktopAssistant-Diagnostics-{}.zip", stamp)
    } else {
        format!("桌面助手-诊断-{}.zip", stamp)
    };
    let desktop = crate::desktop_model::user_desktop_dir();
    let out_path = if desktop.is_dir() {
        desktop.join(&file_name)
    } else {
        app_info::data_dir().join(&file_name)
    };

    let file = File::create(&out_path)?;
    let mut zip = ZipWriter::new(file);
    let opts = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);

    zip.start_file(tr("说明.txt", "README.txt"), opts)?;
    let readme = if is_en() {
        format!(
            "{} Diagnostics Package (v{} · {})\r\nExported: {}\r\n\r\nContents:\r\n- module-diagnostics.txt: Health summary of all 9 core modules + recent errors/warnings (check this first)\r\n- system-environment.txt: Windows version, CPU/Motherboard, elevation, scheduled tasks, data files & memory trend\r\n- sensor-diagnostics.txt: Live CPU/GPU/Memory and PawnIO kernel driver probe results\r\n- config-redacted.json: Active configuration with passwords/tokens redacted\r\n- notes.meta.json / todos.json: Note metadata & todo list (encrypted note ciphertexts and wallpapers excluded)\r\n- logs/: Recent runtime logs (diag.log)\r\n- crashes/: Latest crash logs (if any)\r\n",
            "Desktop Assistant",
            app_info::VERSION,
            app_info::EDITION,
            Local::now().format("%Y-%m-%d %H:%M:%S")
        )
    } else {
        format!(
            "桌面助手诊断包 ({} v{} · {})\r\n导出时间: {}\r\n\r\n包含内容:\r\n- 模块诊断.txt: 9 大核心模块健康状态 + 近 60 条日志错误摘要（排查问题首选查看此文件）\r\n- 系统与环境.txt: Windows 版本、CPU/主板硬件、进程提权状态、计划任务、数据文件清单及内存趋势\r\n- 传感器诊断.txt: 实时 CPU/GPU/内存与 PawnIO 驱动探测结果\r\n- 配置_已脱敏.json: 当前生效配置（已自动隐藏密码/密钥字段）\r\n- notes.meta.json / todos.json: 便条元数据与待办列表（已排除加密便条密文与壁纸图片）\r\n- 日志/: 最近运行日志 (diag.log)\r\n- 崩溃/: 最近崩溃记录（如有）\r\n",
            app_info::DISPLAY_NAME,
            app_info::VERSION,
            app_info::EDITION,
            Local::now().format("%Y-%m-%d %H:%M:%S")
        )
    };
    zip.write_all(readme.as_bytes())?;

    zip.start_file(tr("模块诊断.txt", "module-diagnostics.txt"), opts)?;
    zip.write_all(build_module_diagnostics(sensor_light_report).as_bytes())?;

    zip.start_file(tr("系统与环境.txt", "system-environment.txt"), opts)?;
    zip.write_all(sys_report_text().as_bytes())?;

    zip.start_file(tr("传感器诊断.txt", "sensor-diagnostics.txt"), opts)?;
    zip.write_all(sensor_light_report.as_bytes())?;

    let data_dir = app_info::data_dir();
    if let Ok(bytes) = fs::read(data_dir.join("config.csharp.json")) {
        zip.start_file(tr("配置_已脱敏.json", "config-redacted.json"), opts)?;
        zip.write_all(&redact_config_json(&bytes))?;
    }

    for name in ["notes.meta.json", "todos.json"] {
        let p = data_dir.join(name);
        if let Ok(bytes) = fs::read(&p) {
            zip.start_file(name, opts)?;
            zip.write_all(&bytes)?;
        }
    }

    // Logs
    let log_dir = tr("日志", "logs");
    let log_base = diag::log_path();
    for (suffix, fname) in [
        ("", "diag.log"),
        (".1", "diag.log.1"),
        (".2", "diag.log.2"),
    ] {
        let p = PathBuf::from(format!("{}{}", log_base.display(), suffix));
        if let Ok(bytes) = fs::read(&p) {
            zip.start_file(format!("{log_dir}/{fname}"), opts)?;
            zip.write_all(&bytes)?;
        }
    }

    // Up to 5 latest crash logs
    let crash_zip_dir = tr("崩溃", "crashes");
    let cdir = crash_dir();
    if let Ok(rd) = fs::read_dir(&cdir) {
        let mut crashes: Vec<PathBuf> = rd.flatten().map(|e| e.path()).filter(|p| p.is_file()).collect();
        crashes.sort();
        crashes.reverse();
        for p in crashes.into_iter().take(5) {
            if let (Some(fname), Ok(bytes)) = (p.file_name().and_then(|s| s.to_str()), fs::read(&p)) {
                zip.start_file(format!("{crash_zip_dir}/{fname}"), opts)?;
                zip.write_all(&bytes)?;
            }
        }
    }

    zip.finish()?;
    Ok(out_path)
}
