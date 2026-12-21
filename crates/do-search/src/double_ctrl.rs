use once_cell::sync::Lazy;
use parking_lot::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Arc;
use std::thread;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::SystemInformation::GetTickCount64;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, GetMessageW, PostThreadMessageW, SetWindowsHookExW,
    TranslateMessage, UnhookWindowsHookEx, HHOOK, KBDLLHOOKSTRUCT, MSG, WH_KEYBOARD_LL, WM_KEYDOWN,
    WM_KEYUP, WM_QUIT, WM_SYSKEYDOWN, WM_SYSKEYUP,
};

pub const THRESHOLD_MS: u64 = 380;

pub struct DoubleCtrlState {
    ctrl_down: bool,
    other_key_during_ctrl: bool,
    last_pure_ctrl_up_tick: u64,
}

impl Default for DoubleCtrlState {
    fn default() -> Self {
        Self::new()
    }
}

impl DoubleCtrlState {
    pub fn new() -> Self {
        Self {
            ctrl_down: false,
            other_key_during_ctrl: false,
            last_pure_ctrl_up_tick: 0,
        }
    }

    pub fn feed_key(&mut self, vk: u32, is_down: bool, now_ms: u64) -> bool {
        let is_ctrl = matches!(vk, 0x11 | 0xA2 | 0xA3);
        if is_ctrl {
            if is_down {
                if !self.ctrl_down {
                    self.ctrl_down = true;
                    self.other_key_during_ctrl = false;
                }
            } else if self.ctrl_down {
                self.ctrl_down = false;
                if !self.other_key_during_ctrl {
                    if self.last_pure_ctrl_up_tick > 0
                        && now_ms.saturating_sub(self.last_pure_ctrl_up_tick) <= THRESHOLD_MS
                    {
                        self.last_pure_ctrl_up_tick = 0;
                        return true;
                    }
                    self.last_pure_ctrl_up_tick = now_ms;
                } else {
                    self.last_pure_ctrl_up_tick = 0;
                }
            }
            return false;
        }

        if is_down {
            if self.ctrl_down {
                self.other_key_during_ctrl = true;
            }
            self.last_pure_ctrl_up_tick = 0;
        }
        false
    }
}

type TriggerCb = Arc<dyn Fn() + Send + Sync>;

static DC_STATE: Lazy<Mutex<DoubleCtrlState>> = Lazy::new(|| Mutex::new(DoubleCtrlState::new()));
static DC_CB: Lazy<Mutex<Option<TriggerCb>>> = Lazy::new(|| Mutex::new(None));
static DC_ENABLED: AtomicBool = AtomicBool::new(false);
static DC_TID: AtomicU32 = AtomicU32::new(0);

pub struct DoubleCtrlHook;

impl DoubleCtrlHook {
    pub fn start(enabled: bool, on_trigger: TriggerCb) {
        *DC_CB.lock() = Some(on_trigger);
        DC_ENABLED.store(enabled, Ordering::SeqCst);
        if DC_TID.load(Ordering::SeqCst) != 0 {
            return;
        }
        let _ = thread::Builder::new()
            .name("double-ctrl-hook".to_string())
            .spawn(|| unsafe {
                DC_TID.store(GetCurrentThreadId(), Ordering::SeqCst);
                let hmod = GetModuleHandleW(None).unwrap_or_default();
                let hook = SetWindowsHookExW(WH_KEYBOARD_LL, Some(kb_proc), hmod, 0);
                let mut msg = MSG::default();
                while GetMessageW(&mut msg, HWND::default(), 0, 0).as_bool() {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
                if let Ok(h) = hook {
                    let _ = UnhookWindowsHookEx(h);
                }
                DC_TID.store(0, Ordering::SeqCst);
            });
    }

    pub fn set_enabled(enabled: bool) {
        DC_ENABLED.store(enabled, Ordering::SeqCst);
        if !enabled {
            *DC_STATE.lock() = DoubleCtrlState::new();
        }
    }

    pub fn stop() {
        DC_ENABLED.store(false, Ordering::SeqCst);
        let tid = DC_TID.load(Ordering::SeqCst);
        if tid != 0 {
            unsafe {
                let _ = PostThreadMessageW(tid, WM_QUIT, WPARAM(0), LPARAM(0));
            }
        }
    }
}

unsafe extern "system" fn kb_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 && DC_ENABLED.load(Ordering::Relaxed) {
        let msg = wparam.0 as u32;
        let is_down = msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN;
        let is_up = msg == WM_KEYUP || msg == WM_SYSKEYUP;
        if is_down || is_up {
            let kb = &*(lparam.0 as *const KBDLLHOOKSTRUCT);
            let now = GetTickCount64();
            let triggered = DC_STATE.lock().feed_key(kb.vkCode, is_down, now);
            if triggered {
                if let Some(cb) = DC_CB.lock().clone() {
                    thread::spawn(move || cb());
                }
            }
        }
    }
    CallNextHookEx(HHOOK::default(), code, wparam, lparam)
}
