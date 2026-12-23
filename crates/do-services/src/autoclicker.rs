//! Background-window & cursor auto-clicker service.
//!
//! - In `"window"` mode, sends `WM_*BUTTONDOWN` / `WM_*BUTTONUP` or `WM_KEYDOWN` / `WM_KEYUP`
//!   directly via `PostMessageW` to the locked `HWND` at client-relative `(x, y)` coordinates,
//!   so the user's real mouse remains completely free and the target window does not need focus.
//! - Automatically stops when the locked window is closed or hidden (`!IsWindow` / `!IsWindowVisible`).

use do_core::config::AutoClickerCfg;
use do_core::hotkeys;
use do_core::i18n::tr;
use once_cell::sync::Lazy;
use parking_lot::Mutex;
use rand::Rng;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::ScreenToClient;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    MapVirtualKeyW, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT,
    KEYEVENTF_KEYUP, MAPVK_VK_TO_VSC, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP,
    MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP,
    MOUSEINPUT, VIRTUAL_KEY,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetAncestor, GetClientRect, GetCursorPos, GetWindowTextW, GetWindowThreadProcessId, IsWindow,
    IsWindowVisible, PostMessageW, SetCursorPos, WindowFromPoint, GA_ROOT, WM_KEYDOWN, WM_KEYUP,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MBUTTONUP, WM_RBUTTONDOWN, WM_RBUTTONUP,
};

#[derive(Debug, Clone)]
pub struct AutoClickerStatus {
    pub running: bool,
    pub click_count: u64,
    pub locked_hwnd: isize,
    pub locked_title: String,
    pub locked_x: i32,
    pub locked_y: i32,
    pub last_message: String,
}

impl Default for AutoClickerStatus {
    fn default() -> Self {
        Self {
            running: false,
            click_count: 0,
            locked_hwnd: 0,
            locked_title: String::new(),
            locked_x: 0,
            locked_y: 0,
            last_message: String::new(),
        }
    }
}

struct ClickerRuntime {
    status: AutoClickerStatus,
    locked_root_hwnd: isize,
    stop_flag: Option<Arc<AtomicBool>>,
    auto_stop_notice: Option<String>,
}

static CLICKER: Lazy<Mutex<ClickerRuntime>> = Lazy::new(|| {
    Mutex::new(ClickerRuntime {
        status: AutoClickerStatus::default(),
        locked_root_hwnd: 0,
        stop_flag: None,
        auto_stop_notice: None,
    })
});

fn read_window_title(hwnd: HWND) -> String {
    unsafe {
        let mut buf = [0u16; 256];
        let len = GetWindowTextW(hwnd, &mut buf);
        if len > 0 {
            String::from_utf16_lossy(&buf[..len as usize]).trim().to_string()
        } else {
            String::new()
        }
    }
}

/// Locks the window and client-relative coordinates currently under the mouse cursor.
pub fn lock_window_under_cursor() -> Result<AutoClickerStatus, String> {
    unsafe {
        let mut pt = POINT::default();
        if GetCursorPos(&mut pt).is_err() {
            return Err(tr("无法获取当前鼠标坐标", "Failed to read cursor position").to_string());
        }
        let hwnd = WindowFromPoint(pt);
        if hwnd.0.is_null() || !IsWindow(hwnd).as_bool() {
            return Err(tr("鼠标下未检测到有效窗口", "No valid window found under cursor").to_string());
        }

        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == std::process::id() {
            return Err(tr(
                "请将鼠标悬停在需要连点的目标外部窗口上，再按锁定快捷键",
                "Hover the cursor over the external target window before locking",
            )
            .to_string());
        }

        let root = GetAncestor(hwnd, GA_ROOT);
        let title_hwnd = if !root.0.is_null() { root } else { hwnd };
        let mut title = read_window_title(title_hwnd);
        if title.is_empty() {
            title = read_window_title(hwnd);
        }
        if title.is_empty() {
            title = format!("HWND 0x{:X}", hwnd.0 as usize);
        }

        let mut client_pt = pt;
        let _ = ScreenToClient(hwnd, &mut client_pt);

        let mut rt = CLICKER.lock();
        rt.status.locked_hwnd = hwnd.0 as isize;
        rt.locked_root_hwnd = title_hwnd.0 as isize;
        rt.status.locked_title = title.clone();
        rt.status.locked_x = client_pt.x;
        rt.status.locked_y = client_pt.y;
        rt.status.last_message = format!(
            "{}{} ({}, {})",
            tr("已锁定窗口：", "Locked: "),
            title,
            client_pt.x,
            client_pt.y
        );
        Ok(rt.status.clone())
    }
}

pub fn clear_locked_window() {
    stop();
    let mut rt = CLICKER.lock();
    rt.status.locked_hwnd = 0;
    rt.locked_root_hwnd = 0;
    rt.status.locked_title.clear();
    rt.status.locked_x = 0;
    rt.status.locked_y = 0;
    rt.status.last_message = tr("已清除锁定窗口", "Cleared locked window").to_string();
}

pub fn status() -> AutoClickerStatus {
    CLICKER.lock().status.clone()
}

pub fn take_auto_stop_notice() -> Option<String> {
    CLICKER.lock().auto_stop_notice.take()
}

pub fn stop() {
    let mut rt = CLICKER.lock();
    if let Some(flag) = rt.stop_flag.take() {
        flag.store(true, Ordering::SeqCst);
    }
    if rt.status.running {
        rt.status.running = false;
        rt.status.last_message = format!(
            "{}（{} {} {}）",
            tr("已停止连点", "Stopped"),
            tr("共触发", "Total"),
            rt.status.click_count,
            tr("次", "clicks")
        );
    }
}

pub fn toggle(cfg: &AutoClickerCfg) -> Result<bool, String> {
    let is_running = CLICKER.lock().status.running;
    if is_running {
        stop();
        Ok(false)
    } else {
        start(cfg)?;
        Ok(true)
    }
}

pub fn start(cfg: &AutoClickerCfg) -> Result<(), String> {
    stop();

    let is_window_mode = cfg.mode != "cursor";
    let key_vk: u32 = if cfg.button == "key" {
        hotkeys::parse_key_name(&cfg.key_spec).ok_or_else(|| {
            format!(
                "{}{}",
                tr("无法识别的键盘按键：", "Unrecognized key: "),
                cfg.key_spec
            )
        })?
    } else {
        0
    };

    let (target_hwnd_raw, root_hwnd_raw, cx, cy) = {
        let mut rt = CLICKER.lock();
        if is_window_mode {
            let h = rt.status.locked_hwnd;
            let rh = rt.locked_root_hwnd;
            if h == 0 || !unsafe { IsWindow(HWND(h as *mut _)).as_bool() } {
                rt.status.locked_hwnd = 0;
                rt.locked_root_hwnd = 0;
                rt.status.locked_title.clear();
                let msg = format!(
                    "{} ({})",
                    tr("请先将鼠标移到目标窗口并按快捷键锁定窗口", "Lock a target window first using"),
                    cfg.lock_hotkey
                );
                rt.status.last_message = msg.clone();
                return Err(msg);
            }
            (h, rh, rt.status.locked_x, rt.status.locked_y)
        } else {
            (0, 0, 0, 0)
        }
    };

    let interval = Duration::from_secs_f64(cfg.interval_sec.clamp(0.01, 60.0));
    let jitter_px = cfg.jitter_px.clamp(0, 500);
    let button = cfg.button.clone();
    let stop_flag = Arc::new(AtomicBool::new(false));
    let stop_c = stop_flag.clone();

    {
        let mut rt = CLICKER.lock();
        rt.status.running = true;
        rt.status.click_count = 0;
        rt.status.last_message = if is_window_mode {
            format!("{}{}", tr("后台连点中：", "Clicking window: "), rt.status.locked_title)
        } else {
            tr("全局跟随鼠标连点中…", "Clicking at cursor…").to_string()
        };
        rt.auto_stop_notice = None;
        rt.stop_flag = Some(stop_flag);
    }

    let _ = thread::Builder::new()
        .name("auto-clicker".to_string())
        .spawn(move || {
            let mut rng = rand::thread_rng();
            while !stop_c.load(Ordering::Relaxed) {
                let (dx, dy) = if jitter_px > 0 && button != "key" {
                    (
                        rng.gen_range(-jitter_px..=jitter_px),
                        rng.gen_range(-jitter_px..=jitter_px),
                    )
                } else {
                    (0, 0)
                };

                if is_window_mode {
                    let hwnd = HWND(target_hwnd_raw as *mut _);
                    let root = HWND(root_hwnd_raw as *mut _);
                    let alive = unsafe {
                        IsWindow(hwnd).as_bool()
                            && (root_hwnd_raw == 0
                                || (IsWindow(root).as_bool() && IsWindowVisible(root).as_bool()))
                    };
                    if !alive {
                        let mut rt = CLICKER.lock();
                        rt.status.running = false;
                        rt.status.locked_hwnd = 0;
                        rt.locked_root_hwnd = 0;
                        rt.status.locked_title.clear();
                        rt.stop_flag = None;
                        let msg = tr(
                            "目标窗口已关闭或消失，连点已自动停止",
                            "Target window closed or vanished; auto-clicker stopped",
                        )
                        .to_string();
                        rt.status.last_message = msg.clone();
                        rt.auto_stop_notice = Some(msg);
                        break;
                    }
                    let (tx, ty) = clamp_to_client(hwnd, cx + dx, cy + dy);
                    post_window_click(hwnd, &button, key_vk, tx, ty);
                } else {
                    if (dx != 0 || dy != 0) && button != "key" {
                        unsafe {
                            let mut pt = POINT::default();
                            if GetCursorPos(&mut pt).is_ok() {
                                let _ = SetCursorPos(pt.x + dx, pt.y + dy);
                                send_global_input(&button, key_vk);
                                let _ = SetCursorPos(pt.x, pt.y);
                            } else {
                                send_global_input(&button, key_vk);
                            }
                        }
                    } else {
                        send_global_input(&button, key_vk);
                    }
                }

                {
                    let mut rt = CLICKER.lock();
                    if !rt.status.running {
                        break;
                    }
                    rt.status.click_count += 1;
                }

                let start_wait = Instant::now();
                while start_wait.elapsed() < interval {
                    if stop_c.load(Ordering::Relaxed) {
                        break;
                    }
                    let rem = interval.saturating_sub(start_wait.elapsed());
                    thread::sleep(rem.min(Duration::from_millis(15)));
                }
            }
        });

    Ok(())
}

fn clamp_to_client(hwnd: HWND, x: i32, y: i32) -> (i32, i32) {
    unsafe {
        let mut rc = RECT::default();
        if GetClientRect(hwnd, &mut rc).is_ok() && rc.right > 0 && rc.bottom > 0 {
            (
                x.clamp(0, (rc.right - 1).max(0)),
                y.clamp(0, (rc.bottom - 1).max(0)),
            )
        } else {
            (x.max(0), y.max(0))
        }
    }
}

fn make_lparam_xy(x: i32, y: i32) -> LPARAM {
    let lx = (x as i16 as u16) as usize;
    let ly = (y as i16 as u16) as usize;
    LPARAM(((ly << 16) | lx) as isize)
}

fn post_window_click(hwnd: HWND, button: &str, key_vk: u32, x: i32, y: i32) {
    unsafe {
        if button == "key" {
            let scan = MapVirtualKeyW(key_vk, MAPVK_VK_TO_VSC) & 0xFF;
            let lp_down = (1u32 | (scan << 16)) as isize;
            let lp_up = (1u32 | (scan << 16) | (1 << 30) | (1 << 31)) as isize;
            let _ = PostMessageW(hwnd, WM_KEYDOWN, WPARAM(key_vk as usize), LPARAM(lp_down));
            thread::sleep(Duration::from_millis(15));
            let _ = PostMessageW(hwnd, WM_KEYUP, WPARAM(key_vk as usize), LPARAM(lp_up));
            return;
        }

        let lp = make_lparam_xy(x, y);
        let (msg_down, w_down, msg_up) = match button {
            "middle" => (WM_MBUTTONDOWN, 0x0010usize, WM_MBUTTONUP),
            "right" => (WM_RBUTTONDOWN, 0x0002usize, WM_RBUTTONUP),
            _ => (WM_LBUTTONDOWN, 0x0001usize, WM_LBUTTONUP),
        };
        let _ = PostMessageW(hwnd, msg_down, WPARAM(w_down), lp);
        thread::sleep(Duration::from_millis(15));
        let _ = PostMessageW(hwnd, msg_up, WPARAM(0), lp);
    }
}

fn send_global_input(button: &str, key_vk: u32) {
    unsafe {
        if button == "key" {
            let scan = MapVirtualKeyW(key_vk, MAPVK_VK_TO_VSC) as u16;
            let down = INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: VIRTUAL_KEY(key_vk as u16),
                        wScan: scan,
                        ..Default::default()
                    },
                },
            };
            let up = INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: VIRTUAL_KEY(key_vk as u16),
                        wScan: scan,
                        dwFlags: KEYEVENTF_KEYUP,
                        ..Default::default()
                    },
                },
            };
            let _ = SendInput(&[down], std::mem::size_of::<INPUT>() as i32);
            thread::sleep(Duration::from_millis(15));
            let _ = SendInput(&[up], std::mem::size_of::<INPUT>() as i32);
            return;
        }

        let (flag_down, flag_up) = match button {
            "middle" => (MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP),
            "right" => (MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP),
            _ => (MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP),
        };
        let down = INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dwFlags: flag_down,
                    dwExtraInfo: do_core::native::AUTOCLICKER_MOUSE_TAG,
                    ..Default::default()
                },
            },
        };
        let up = INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dwFlags: flag_up,
                    dwExtraInfo: do_core::native::AUTOCLICKER_MOUSE_TAG,
                    ..Default::default()
                },
            },
        };
        let _ = SendInput(&[down], std::mem::size_of::<INPUT>() as i32);
        thread::sleep(Duration::from_millis(15));
        let _ = SendInput(&[up], std::mem::size_of::<INPUT>() as i32);
    }
}
