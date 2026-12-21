use do_core::hotkeys::process_display_name;
use do_core::native::{self, describe_window, try_force_foreground, window_class_name};
use once_cell::sync::Lazy;
use parking_lot::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};
use windows::core::HSTRING;
use windows::Security::Credentials::UI::{
    UserConsentVerificationResult, UserConsentVerifier, UserConsentVerifierAvailability,
};
use windows::Win32::Foundation::{BOOL, HWND, LPARAM, WPARAM};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, EnumChildWindows, EnumWindows, GetForegroundWindow, GetWindowRect,
    GetWindowThreadProcessId, IsWindowVisible, PeekMessageW, PostMessageW, TranslateMessage, MSG,
    PM_REMOVE, SC_CLOSE, WM_CHAR, WM_CLOSE, WM_KEYDOWN, WM_KEYUP, WM_SYSCOMMAND,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HelloAvailability {
    Available,
    NotConfigured,
    DeviceNotPresent,
    Unavailable,
    Unknown,
}

static HELLO_CACHE: Lazy<Mutex<Option<(HelloAvailability, Instant)>>> = Lazy::new(|| Mutex::new(None));
const CACHE_TTL: Duration = Duration::from_secs(300);

/// Runs a blocking WinRT async `.get()` call on an MTA worker thread while keeping the calling
/// Win32 UI thread's message loop pumping, preventing UI freezes / hourglass / DWM black ghost windows.
fn run_winrt_with_pump<T, F>(timeout: Duration, work: F) -> Option<T>
where
    T: Send + 'static,
    F: FnOnce() -> T + Send + 'static,
{
    let done = Arc::new(AtomicBool::new(false));
    let slot: Arc<Mutex<Option<T>>> = Arc::new(Mutex::new(None));
    let done_w = done.clone();
    let slot_w = slot.clone();
    let _ = thread::Builder::new()
        .name("winrt-hello-worker".to_string())
        .spawn(move || {
            let com_ok = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).is_ok() };
            let out = work();
            *slot_w.lock() = Some(out);
            done_w.store(true, Ordering::Release);
            if com_ok {
                unsafe {
                    CoUninitialize();
                }
            }
        });

    let start = Instant::now();
    while !done.load(Ordering::Acquire) && start.elapsed() < timeout {
        unsafe {
            let mut msg = MSG::default();
            let mut pumped = 0usize;
            while pumped < 64 && PeekMessageW(&mut msg, HWND::default(), 0, 0, PM_REMOVE).as_bool() {
                if msg.message == windows::Win32::UI::WindowsAndMessaging::WM_QUIT {
                    // Re-post quit so the outer main loop handles shutdown cleanly
                    windows::Win32::UI::WindowsAndMessaging::PostQuitMessage(msg.wParam.0 as i32);
                    return None;
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
                pumped += 1;
            }
        }
        if !done.load(Ordering::Acquire) {
            thread::sleep(Duration::from_millis(15));
        }
    }
    let out = slot.lock().take();
    out
}

pub fn check_availability(force: bool) -> HelloAvailability {
    if !force {
        let g = HELLO_CACHE.lock();
        if let Some((st, at)) = *g {
            if at.elapsed() < CACHE_TTL {
                return st;
            }
        }
    }
    let avail = match run_winrt_with_pump(Duration::from_secs(3), || {
        UserConsentVerifier::CheckAvailabilityAsync().and_then(|op| op.get())
    }) {
        Some(Ok(UserConsentVerifierAvailability::Available)) => HelloAvailability::Available,
        Some(Ok(UserConsentVerifierAvailability::DeviceNotPresent)) => {
            HelloAvailability::DeviceNotPresent
        }
        Some(Ok(UserConsentVerifierAvailability::NotConfiguredForUser)) => {
            HelloAvailability::NotConfigured
        }
        Some(Ok(_)) => HelloAvailability::Unavailable,
        _ => HelloAvailability::Unknown,
    };
    *HELLO_CACHE.lock() = Some((avail, Instant::now()));
    avail
}

pub fn verify_sync(message: &str, anchor: HWND) -> Result<bool, String> {
    // Never force-activate the fullscreen WS_EX_NOACTIVATE desktop overlay window
    if !anchor.0.is_null() {
        let cls = window_class_name(anchor);
        if !cls.eq_ignore_ascii_case("DesktopOrganizerOverlayWnd") {
            let _ = try_force_foreground(anchor);
        }
    }
    let chaser = HelloFocusChaser::start();
    let msg_owned = message.to_string();
    let res = run_winrt_with_pump(Duration::from_secs(90), move || {
        let msg = HSTRING::from(msg_owned);
        UserConsentVerifier::RequestVerificationAsync(&msg).and_then(|op| op.get())
    });
    chaser.stop();
    match res {
        Some(Ok(UserConsentVerificationResult::Verified)) => Ok(true),
        Some(Ok(UserConsentVerificationResult::Canceled)) => Ok(false),
        Some(Ok(other)) => Err(format!("Windows Hello 未通过 ({:?})", other)),
        Some(Err(e)) => Err(format!("Windows Hello 调用失败: {}", e)),
        None => Err("Windows Hello 验证超时或已取消".to_string()),
    }
}

// =========================================================================
// HelloFocusChaser
// =========================================================================

const CRED_CLASSES: &[&str] = &[
    "Credential Dialog Xaml Host",
    "CredentialDialogXamlHost",
    "Credential Dialog Host",
    "CredentialDialogUserControlHost",
];

pub struct HelloFocusChaser {
    stop: Arc<AtomicBool>,
}

impl HelloFocusChaser {
    pub fn start() -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let stop_c = stop.clone();
        let _ = thread::Builder::new()
            .name("hello-focus".to_string())
            .spawn(move || {
                let start = Instant::now();
                let mut settled_since: Option<Instant> = None;
                while !stop_c.load(Ordering::Relaxed) && start.elapsed() < Duration::from_secs(20) {
                    let hosts = find_cred_windows();
                    if let Some(&hwnd) = hosts.first() {
                        let fg = unsafe { GetForegroundWindow() };
                        if fg == hwnd {
                            if let Some(s) = settled_since {
                                if s.elapsed() >= Duration::from_millis(800) {
                                    break;
                                }
                            } else {
                                settled_since = Some(Instant::now());
                            }
                        } else {
                            settled_since = None;
                            let _ = try_force_foreground(hwnd);
                        }
                    }
                    thread::sleep(Duration::from_millis(60));
                }
            });
        Self { stop }
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

impl Drop for HelloFocusChaser {
    fn drop(&mut self) {
        self.stop();
    }
}

pub fn find_cred_windows() -> Vec<HWND> {
    let mut out = Vec::new();
    unsafe extern "system" fn cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
        if !IsWindowVisible(hwnd).as_bool() {
            return BOOL(1);
        }
        let cls = window_class_name(hwnd);
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        let proc_name = process_display_name(pid);
        let is_host = CRED_CLASSES.iter().any(|c| c.eq_ignore_ascii_case(&cls))
            || proc_name.eq_ignore_ascii_case("CredentialUIBroker")
            || proc_name.eq_ignore_ascii_case("LogonUI");
        if is_host {
            let list = &mut *(lparam.0 as *mut Vec<HWND>);
            list.push(hwnd);
        }
        BOOL(1)
    }
    unsafe {
        let _ = EnumWindows(Some(cb), LPARAM(&mut out as *mut _ as isize));
    }
    out
}

pub fn close_host_windows(wait_ms: u64) -> usize {
    let wins = find_cred_windows();
    let count = wins.len();
    for hwnd in &wins {
        unsafe {
            let _ = PostMessageW(*hwnd, WM_CLOSE, WPARAM(0), LPARAM(0));
            let _ = PostMessageW(*hwnd, WM_SYSCOMMAND, WPARAM(SC_CLOSE as usize), LPARAM(0));
            post_esc(*hwnd);
        }
    }
    if count > 0 {
        thread::sleep(Duration::from_millis(wait_ms));
        for hwnd in find_cred_windows() {
            let _ = try_force_foreground(hwnd);
            do_core::native::tap_vk(0x1B);
            unsafe {
                post_esc(hwnd);
            }
        }
    }
    count
}

unsafe fn post_esc(hwnd: HWND) {
    let _ = PostMessageW(hwnd, WM_KEYDOWN, WPARAM(0x1B), LPARAM(0));
    let _ = PostMessageW(hwnd, WM_CHAR, WPARAM(0x1B), LPARAM(0));
    let _ = PostMessageW(hwnd, WM_KEYUP, WPARAM(0x1B), LPARAM(0));
    unsafe extern "system" fn child_cb(child: HWND, _: LPARAM) -> BOOL {
        let _ = PostMessageW(child, WM_KEYDOWN, WPARAM(0x1B), LPARAM(0));
        let _ = PostMessageW(child, WM_KEYUP, WPARAM(0x1B), LPARAM(0));
        BOOL(1)
    }
    let _ = EnumChildWindows(hwnd, Some(child_cb), LPARAM(0));
}

pub fn dump_visible_windows() -> Vec<String> {
    let mut out = Vec::new();
    unsafe extern "system" fn cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
        if !IsWindowVisible(hwnd).as_bool() {
            return BOOL(1);
        }
        let mut rc = windows::Win32::Foundation::RECT::default();
        if GetWindowRect(hwnd, &mut rc).is_ok()
            && (rc.right - rc.left) >= 120
            && (rc.bottom - rc.top) >= 80
        {
            let list = &mut *(lparam.0 as *mut Vec<String>);
            if list.len() < 14 {
                list.push(describe_window(hwnd));
            }
        }
        BOOL(1)
    }
    unsafe {
        let _ = EnumWindows(Some(cb), LPARAM(&mut out as *mut _ as isize));
    }
    out
}

pub fn force_test_process(proc_name: &str) -> String {
    let mut target = HWND::default();
    let mut ctx = (proc_name.to_string(), &mut target);
    unsafe extern "system" fn cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
        if !IsWindowVisible(hwnd).as_bool() {
            return BOOL(1);
        }
        let (ref want, ref mut out) = *(lparam.0 as *mut (String, &mut HWND));
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if process_display_name(pid).eq_ignore_ascii_case(want) {
            **out = hwnd;
            return BOOL(0);
        }
        BOOL(1)
    }
    unsafe {
        let _ = EnumWindows(Some(cb), LPARAM(&mut ctx as *mut _ as isize));
    }
    if target.0.is_null() {
        format!("没找到进程「{}」的可见窗口", proc_name)
    } else {
        let ok = native::try_force_foreground(target);
        format!("窗口 {} 拉到前台: {}", describe_window(target), ok)
    }
}
