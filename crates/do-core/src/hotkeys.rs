use parking_lot::Mutex;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;
use windows::core::PWSTR;
use windows::Win32::Foundation::{BOOL, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::ProcessStatus::EnumProcesses;
use windows::Win32::System::Threading::{
    GetCurrentProcessId, GetProcessTimes, OpenProcess, QueryFullProcessImageNameW,
    PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, RegisterHotKey, SendInput, UnregisterHotKey, HOT_KEY_MODIFIERS,
    INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, VIRTUAL_KEY,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, EnumWindows, GetForegroundWindow, GetWindowThreadProcessId, IsWindowVisible,
    SetWindowsHookExW, UnhookWindowsHookEx, HHOOK, KBDLLHOOKSTRUCT, WH_KEYBOARD_LL, WM_KEYDOWN,
    WM_KEYUP, WM_SYSKEYDOWN, WM_SYSKEYUP,
};

pub const MOD_ALT: u32 = 0x0001;
pub const MOD_CONTROL: u32 = 0x0002;
pub const MOD_SHIFT: u32 = 0x0004;
pub const MOD_WIN: u32 = 0x0008;
pub const WM_HOTKEY: u32 = 0x0312;
pub const PROBE_ID: i32 = 0x7FFE;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParseResult {
    Ok,
    Empty,
    BadModifier,
    BadKey,
    NoModifier,
}

#[derive(Debug, Clone)]
pub struct ParsedHotkey {
    pub result: ParseResult,
    pub mods: u32,
    pub vk: u32,
    pub error: String,
}

pub fn parse(text: &str) -> ParsedHotkey {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return ParsedHotkey {
            result: ParseResult::Empty,
            mods: 0,
            vk: 0,
            error: "未设置快捷键".to_string(),
        };
    }

    let normalized = trimmed
        .replace('＋', "+")
        .replace('　', "")
        .replace(' ', "");
    if normalized.is_empty() {
        return ParsedHotkey {
            result: ParseResult::Empty,
            mods: 0,
            vk: 0,
            error: "未设置快捷键".to_string(),
        };
    }

    let parts: Vec<&str> = normalized.split('+').collect();
    let mut mods = 0u32;
    let mut vk = 0u32;

    for (idx, raw) in parts.iter().enumerate() {
        if raw.is_empty() {
            // Trailing '+' or '++' -> bad key unless literal Plus
            return ParsedHotkey {
                result: ParseResult::BadKey,
                mods: 0,
                vk: 0,
                error: format!("快捷键「{}」缺少主键", trimmed),
            };
        }
        let lower = raw.to_ascii_lowercase();
        let is_last = idx + 1 == parts.len();
        if !is_last {
            match lower.as_str() {
                "ctrl" | "control" | "ctl" => mods |= MOD_CONTROL,
                "alt" => mods |= MOD_ALT,
                "shift" => mods |= MOD_SHIFT,
                "win" | "windows" | "meta" => mods |= MOD_WIN,
                _ => {
                    return ParsedHotkey {
                        result: ParseResult::BadModifier,
                        mods: 0,
                        vk: 0,
                        error: format!("无法识别的修饰键「{}」", raw),
                    };
                }
            }
        } else {
            // Last token might also be a lone modifier (missing primary key)
            if matches!(
                lower.as_str(),
                "ctrl" | "control" | "ctl" | "alt" | "shift" | "win" | "windows" | "meta"
            ) {
                return ParsedHotkey {
                    result: ParseResult::BadKey,
                    mods: 0,
                    vk: 0,
                    error: format!("快捷键「{}」缺少主键", trimmed),
                };
            }
            if let Some(code) = parse_key_name(raw) {
                vk = code;
            } else {
                return ParsedHotkey {
                    result: ParseResult::BadKey,
                    mods: 0,
                    vk: 0,
                    error: format!("无法识别的按键「{}」", raw),
                };
            }
        }
    }

    if vk == 0 {
        return ParsedHotkey {
            result: ParseResult::BadKey,
            mods: 0,
            vk: 0,
            error: format!("快捷键「{}」缺少主键", trimmed),
        };
    }
    if mods == 0 {
        return ParsedHotkey {
            result: ParseResult::NoModifier,
            mods: 0,
            vk,
            error: "全局快捷键至少需要一个修饰键（Ctrl / Alt / Shift / Win）".to_string(),
        };
    }

    ParsedHotkey {
        result: ParseResult::Ok,
        mods,
        vk,
        error: String::new(),
    }
}

/// Like `parse`, but also accepts bare Function keys (`F1`–`F24`) without modifiers.
pub fn parse_allow_fn_key(text: &str) -> ParsedHotkey {
    let p = parse(text);
    if p.result == ParseResult::NoModifier && (0x70..=0x87).contains(&p.vk) {
        return ParsedHotkey {
            result: ParseResult::Ok,
            mods: 0,
            vk: p.vk,
            error: String::new(),
        };
    }
    p
}

pub fn parse_key_name(raw: &str) -> Option<u32> {
    if raw.len() == 1 {
        let ch = raw.chars().next()?;
        if ch.is_ascii_alphabetic() {
            return Some(ch.to_ascii_uppercase() as u32);
        }
        if ch.is_ascii_digit() {
            return Some(ch as u32);
        }
        if ch == '-' {
            return Some(0xBD);
        }
    }
    let lower = raw.to_ascii_lowercase();
    if let Some(rest) = lower.strip_prefix('f') {
        if let Ok(n) = rest.parse::<u32>() {
            if (1..=24).contains(&n) {
                return Some(0x70 + n - 1);
            }
        }
    }
    match lower.as_str() {
        "space" | "空格" => Some(0x20),
        "enter" | "return" | "回车" => Some(0x0D),
        "tab" => Some(0x09),
        "esc" | "escape" => Some(0x1B),
        "backspace" => Some(0x08),
        "insert" | "ins" => Some(0x2D),
        "delete" | "del" => Some(0x2E),
        "home" => Some(0x24),
        "end" => Some(0x23),
        "pageup" | "pgup" => Some(0x21),
        "pagedown" | "pgdn" => Some(0x22),
        "left" => Some(0x25),
        "up" => Some(0x26),
        "right" => Some(0x27),
        "down" => Some(0x28),
        "plus" => Some(0xBB),
        "-" | "minus" | "oemminus" | "减号" => Some(0xBD),
        "comma" => Some(0xBC),
        "period" => Some(0xBE),
        "grave" => Some(0xC0),
        "leftbracket" => Some(0xDB),
        "rightbracket" => Some(0xDD),
        "semicolon" => Some(0xBA),
        "quote" => Some(0xDE),
        "slash" => Some(0xBF),
        "backslash" => Some(0xDC),
        _ => None,
    }
}

pub fn key_name(vk: u32) -> String {
    if (b'A' as u32..=b'Z' as u32).contains(&vk) || (b'0' as u32..=b'9' as u32).contains(&vk) {
        return (vk as u8 as char).to_string();
    }
    if (0x70..=0x87).contains(&vk) {
        return format!("F{}", vk - 0x70 + 1);
    }
    match vk {
        0x20 => "Space".to_string(),
        0x0D => "Enter".to_string(),
        0x09 => "Tab".to_string(),
        0x1B => "Esc".to_string(),
        0x08 => "Backspace".to_string(),
        0x2D => "Insert".to_string(),
        0x2E => "Delete".to_string(),
        0x24 => "Home".to_string(),
        0x23 => "End".to_string(),
        0x21 => "PageUp".to_string(),
        0x22 => "PageDown".to_string(),
        0x25 => "Left".to_string(),
        0x26 => "Up".to_string(),
        0x27 => "Right".to_string(),
        0x28 => "Down".to_string(),
        0xBB => "Plus".to_string(),
        0xBD => "-".to_string(),
        0xBC => "Comma".to_string(),
        0xBE => "Period".to_string(),
        0xC0 => "Grave".to_string(),
        0xDB => "LeftBracket".to_string(),
        0xDD => "RightBracket".to_string(),
        0xBA => "Semicolon".to_string(),
        0xDE => "Quote".to_string(),
        0xBF => "Slash".to_string(),
        0xDC => "Backslash".to_string(),
        _ => format!("VK_{:02X}", vk),
    }
}

pub fn format(mods: u32, vk: u32) -> String {
    let mut parts = Vec::new();
    if (mods & MOD_CONTROL) != 0 {
        parts.push("Ctrl".to_string());
    }
    if (mods & MOD_ALT) != 0 {
        parts.push("Alt".to_string());
    }
    if (mods & MOD_SHIFT) != 0 {
        parts.push("Shift".to_string());
    }
    if (mods & MOD_WIN) != 0 {
        parts.push("Win".to_string());
    }
    parts.push(key_name(vk));
    parts.join("+")
}

pub fn same_allow_fn(a: &str, b: &str) -> bool {
    let pa = parse_allow_fn_key(a);
    let pb = parse_allow_fn_key(b);
    pa.result == ParseResult::Ok
        && pb.result == ParseResult::Ok
        && pa.mods == pb.mods
        && pa.vk == pb.vk
}

pub fn same(a: &str, b: &str) -> bool {
    let pa = parse(a);
    let pb = parse(b);
    pa.result == ParseResult::Ok
        && pb.result == ParseResult::Ok
        && pa.mods == pb.mods
        && pa.vk == pb.vk
}

pub fn try_claim(mods: u32, vk: u32) -> bool {
    if vk == 0 || mods == 0 {
        return false;
    }
    unsafe {
        if RegisterHotKey(HWND::default(), PROBE_ID, HOT_KEY_MODIFIERS(mods), vk).is_ok() {
            let _ = UnregisterHotKey(HWND::default(), PROBE_ID);
            true
        } else {
            false
        }
    }
}

// =========================================================================
// HotkeyOwnerFinder (active observation)
// =========================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OwnerOutcome {
    Free,
    Found,
    Unknown,
}

#[derive(Debug, Clone)]
pub struct OwnerReport {
    pub outcome: OwnerOutcome,
    pub process_name: String,
    pub pid: u32,
    pub confidence: String,
    pub detail: String,
}

const KNOWN_GRABBERS: &[(&str, &str)] = &[
    ("sogou", "搜狗输入法"),
    ("wechat", "微信"),
    ("weixin", "微信"),
    ("qq", "QQ"),
    ("tim", "TIM"),
    ("snipaste", "Snipaste"),
    ("pixpin", "PixPin"),
    ("sharex", "ShareX"),
    ("powertoys", "PowerToys"),
    ("nvcontainer", "NVIDIA 覆盖层"),
    ("nvidia", "NVIDIA 覆盖层"),
    ("steam", "Steam"),
    ("obs64", "OBS Studio"),
    ("bandicam", "Bandicam"),
    ("dingtalk", "钉钉"),
    ("feishu", "飞书"),
    ("lark", "飞书"),
    ("everything", "Everything"),
    ("listary", "Listary"),
    ("utools", "uTools"),
    ("wox", "Wox"),
    ("flow.launcher", "Flow Launcher"),
    ("ditto", "Ditto"),
    ("copyq", "CopyQ"),
    ("wps", "WPS Office"),
    ("cloudmusic", "网易云音乐"),
    ("qqmusic", "QQ 音乐"),
    ("quicker", "Quicker"),
    ("youdaodict", "网易有道词典"),
    ("eudic", "欧路词典"),
    ("deepl", "DeepL"),
    ("fscapture", "FastStone Capture"),
    ("dopus", "Directory Opus"),
    ("potplayer", "PotPlayer"),
    ("clash", "Clash 代理"),
];

pub fn risky_reason(mods: u32, vk: u32) -> Option<&'static str> {
    if mods == MOD_ALT && vk == 0x73 {
        return Some("Alt+F4 会关闭当前前台窗口，不自动模拟按键探测");
    }
    if mods == MOD_WIN && (vk == b'L' as u32 || vk == b'l' as u32) {
        return Some("Win+L 会直接锁屏，不自动模拟按键探测");
    }
    None
}

pub fn find_owner(mods: u32, vk: u32) -> OwnerReport {
    if try_claim(mods, vk) {
        return OwnerReport {
            outcome: OwnerOutcome::Free,
            process_name: String::new(),
            pid: 0,
            confidence: String::new(),
            detail: "该热键当前未被其他程序占用".to_string(),
        };
    }

    if let Some(reason) = risky_reason(mods, vk) {
        return OwnerReport {
            outcome: OwnerOutcome::Unknown,
            process_name: String::new(),
            pid: 0,
            confidence: String::new(),
            detail: format!("{}。{}", reason, candidates_block()),
        };
    }

    let self_pid = unsafe { GetCurrentProcessId() };
    let before_wins = snapshot_windows();
    let before_cpu = snapshot_cpu();
    let before_fg = fg_pid();

    press_combo(mods, vk);

    let mut born: HashMap<u32, usize> = HashMap::new();
    let mut flipped: HashSet<u32> = HashSet::new();

    for round in 0..15 {
        thread::sleep(Duration::from_millis(40));
        let cur = snapshot_windows();
        for (hwnd, (pid, vis)) in &cur {
            if *pid == self_pid || !*vis {
                continue;
            }
            match before_wins.get(hwnd) {
                None => {
                    born.entry(*pid).or_insert(round);
                }
                Some((_, false)) => {
                    flipped.insert(*pid);
                }
                _ => {}
            }
        }
    }

    thread::sleep(Duration::from_millis(120));
    let after_cpu = snapshot_cpu();
    let after_fg = fg_pid();

    let mut scores: HashMap<u32, i32> = HashMap::new();
    for (pid, round) in &born {
        let pts = (100 - (*round as i32) * 5).max(60);
        *scores.entry(*pid).or_insert(0) += pts;
    }
    for pid in &flipped {
        *scores.entry(*pid).or_insert(0) += 75;
    }
    if after_fg != 0 && after_fg != self_pid && after_fg != before_fg {
        *scores.entry(after_fg).or_insert(0) += 50;
    }
    for (pid, after_ms) in &after_cpu {
        if *pid == self_pid {
            continue;
        }
        let before_ms = before_cpu.get(pid).copied().unwrap_or(0);
        let delta = after_ms.saturating_sub(before_ms);
        if delta >= 25 {
            let pts = ((delta / 8) as i32).min(40);
            *scores.entry(*pid).or_insert(0) += pts;
        }
    }

    if let Some((&best_pid, &best_score)) = scores.iter().max_by_key(|(_, &s)| s) {
        if best_score >= 35 {
            let name = process_display_name(best_pid);
            let conf = if best_score >= 90 {
                "高"
            } else if best_score >= 55 {
                "中"
            } else {
                "低"
            };
            return OwnerReport {
                outcome: OwnerOutcome::Found,
                process_name: name.clone(),
                pid: best_pid,
                confidence: conf.to_string(),
                detail: format!("疑似被「{}」(PID {}) 占用（置信度：{}）", name, best_pid, conf),
            };
        }
    }

    OwnerReport {
        outcome: OwnerOutcome::Unknown,
        process_name: String::new(),
        pid: 0,
        confidence: String::new(),
        detail: format!("未能直接定位占用者。{}", candidates_block()),
    }
}

pub fn active_grabber_candidates() -> String {
    candidates_block()
}

fn candidates_block() -> String {
    let mut found = Vec::new();
    let mut seen = HashSet::new();
    for pid in list_pids() {
        let name = process_display_name(pid);
        let lower = name.to_ascii_lowercase();
        for (pat, label) in KNOWN_GRABBERS {
            if lower.contains(pat) && seen.insert(*label) {
                found.push(format!("{} ({})", label, name));
            }
        }
    }
    if found.is_empty() {
        "请检查系统托盘中常驻软件的快捷键设置。".to_string()
    } else {
        format!("当前运行中的常见占用程序：{}", found.join("、"))
    }
}

fn press_combo(mods: u32, vk: u32) {
    let mut keys: Vec<u16> = Vec::new();
    if (mods & MOD_CONTROL) != 0 {
        keys.push(0x11);
    }
    if (mods & MOD_ALT) != 0 {
        keys.push(0x12);
    }
    if (mods & MOD_SHIFT) != 0 {
        keys.push(0x10);
    }
    if (mods & MOD_WIN) != 0 {
        keys.push(0x5B);
    }
    keys.push(vk as u16);

    let down: Vec<INPUT> = keys
        .iter()
        .map(|&k| INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VIRTUAL_KEY(k),
                    ..Default::default()
                },
            },
        })
        .collect();
    unsafe {
        SendInput(&down, std::mem::size_of::<INPUT>() as i32);
    }
    thread::sleep(Duration::from_millis(30));
    let up: Vec<INPUT> = keys
        .iter()
        .rev()
        .map(|&k| INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VIRTUAL_KEY(k),
                    dwFlags: KEYEVENTF_KEYUP,
                    ..Default::default()
                },
            },
        })
        .collect();
    unsafe {
        SendInput(&up, std::mem::size_of::<INPUT>() as i32);
    }
}

fn fg_pid() -> u32 {
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.0.is_null() {
            return 0;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        pid
    }
}

fn snapshot_windows() -> HashMap<isize, (u32, bool)> {
    let mut map = HashMap::new();
    unsafe extern "system" fn cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let map = &mut *(lparam.0 as *mut HashMap<isize, (u32, bool)>);
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        let vis = IsWindowVisible(hwnd).as_bool();
        map.insert(hwnd.0 as isize, (pid, vis));
        BOOL(1)
    }
    unsafe {
        let _ = EnumWindows(Some(cb), LPARAM(&mut map as *mut _ as isize));
    }
    map
}

fn list_pids() -> Vec<u32> {
    let mut buf = vec![0u32; 2048];
    let mut needed = 0u32;
    unsafe {
        if EnumProcesses(
            buf.as_mut_ptr(),
            (buf.len() * std::mem::size_of::<u32>()) as u32,
            &mut needed,
        )
        .is_ok()
        {
            let count = (needed as usize) / std::mem::size_of::<u32>();
            buf.truncate(count);
            buf
        } else {
            Vec::new()
        }
    }
}

fn snapshot_cpu() -> HashMap<u32, u64> {
    let mut map = HashMap::new();
    for pid in list_pids() {
        if pid == 0 {
            continue;
        }
        unsafe {
            if let Ok(h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
                let mut c = Default::default();
                let mut e = Default::default();
                let mut k = Default::default();
                let mut u = Default::default();
                if GetProcessTimes(h, &mut c, &mut e, &mut k, &mut u).is_ok() {
                    let kt = ((k.dwHighDateTime as u64) << 32) | (k.dwLowDateTime as u64);
                    let ut = ((u.dwHighDateTime as u64) << 32) | (u.dwLowDateTime as u64);
                    map.insert(pid, (kt + ut) / 10_000); // ms
                }
                let _ = windows::Win32::Foundation::CloseHandle(h);
            }
        }
    }
    map
}

pub fn process_display_name(pid: u32) -> String {
    unsafe {
        if let Ok(h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
            let mut buf = vec![0u16; 512];
            let mut len = buf.len() as u32;
            let ok = QueryFullProcessImageNameW(
                h,
                PROCESS_NAME_WIN32,
                PWSTR(buf.as_mut_ptr()),
                &mut len,
            )
            .is_ok();
            let _ = windows::Win32::Foundation::CloseHandle(h);
            if ok && len > 0 {
                let full = String::from_utf16_lossy(&buf[..len as usize]);
                if let Some(stem) = std::path::Path::new(&full)
                    .file_stem()
                    .and_then(|s| s.to_str())
                {
                    return stem.to_string();
                }
            }
        }
    }
    format!("PID {}", pid)
}

// =========================================================================
// WinKeyRecorderHook (WH_KEYBOARD_LL + Win+L passthrough + Start suppression)
// =========================================================================

pub struct WinKeyRecorderState {
    lwin_down: bool,
    rwin_down: bool,
    captured_during_win: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct FeedOutcome {
    pub hit: bool,
    pub swallow: bool,
    pub mods: u32,
    pub vk: u32,
}

impl Default for WinKeyRecorderState {
    fn default() -> Self {
        Self::new()
    }
}

impl WinKeyRecorderState {
    pub fn new() -> Self {
        Self {
            lwin_down: false,
            rwin_down: false,
            captured_during_win: false,
        }
    }

    pub fn try_feed(
        &mut self,
        vk: u32,
        is_down: bool,
        ctrl: bool,
        alt: bool,
        shift: bool,
    ) -> FeedOutcome {
        const VK_LWIN: u32 = 0x5B;
        const VK_RWIN: u32 = 0x5C;

        if vk == VK_LWIN {
            if is_down {
                self.lwin_down = true;
            } else {
                let was = self.captured_during_win;
                self.lwin_down = false;
                if !self.rwin_down {
                    self.captured_during_win = false;
                }
                if was {
                    suppress_start_menu();
                }
            }
            return FeedOutcome {
                hit: false,
                swallow: false,
                mods: 0,
                vk: 0,
            };
        }
        if vk == VK_RWIN {
            if is_down {
                self.rwin_down = true;
            } else {
                let was = self.captured_during_win;
                self.rwin_down = false;
                if !self.lwin_down {
                    self.captured_during_win = false;
                }
                if was {
                    suppress_start_menu();
                }
            }
            return FeedOutcome {
                hit: false,
                swallow: false,
                mods: 0,
                vk: 0,
            };
        }

        let win_down = self.lwin_down || self.rwin_down;
        if !win_down {
            return FeedOutcome {
                hit: false,
                swallow: false,
                mods: 0,
                vk: 0,
            };
        }

        // Ignore pure modifier keys
        if matches!(vk, 0x10 | 0x11 | 0x12 | 0xA0..=0xA5) {
            return FeedOutcome {
                hit: false,
                swallow: false,
                mods: 0,
                vk: 0,
            };
        }

        // Never intercept Win+L
        if vk == b'L' as u32 && !ctrl && !alt && !shift {
            return FeedOutcome {
                hit: false,
                swallow: false,
                mods: 0,
                vk: 0,
            };
        }

        if is_down {
            let mut mods = MOD_WIN;
            if ctrl {
                mods |= MOD_CONTROL;
            }
            if alt {
                mods |= MOD_ALT;
            }
            if shift {
                mods |= MOD_SHIFT;
            }
            self.captured_during_win = true;
            suppress_start_menu();
            FeedOutcome {
                hit: true,
                swallow: true,
                mods,
                vk,
            }
        } else if self.captured_during_win {
            FeedOutcome {
                hit: false,
                swallow: true,
                mods: 0,
                vk: 0,
            }
        } else {
            FeedOutcome {
                hit: false,
                swallow: false,
                mods: 0,
                vk: 0,
            }
        }
    }
}

fn suppress_start_menu() {
    crate::native::tap_vk(0xFC);
}

pub fn current_live_mods() -> u32 {
    SCREEN_OFF_BLOCKER.lock().cur_mods
}

type RecorderCb = Arc<dyn Fn(u32, u32) + Send + Sync>;

static RECORDER_STATE: once_cell::sync::Lazy<Mutex<WinKeyRecorderState>> =
    once_cell::sync::Lazy::new(|| Mutex::new(WinKeyRecorderState::new()));
static RECORDER_CB: once_cell::sync::Lazy<Mutex<Option<RecorderCb>>> =
    once_cell::sync::Lazy::new(|| Mutex::new(None));
static RECORDER_ACTIVE: AtomicBool = AtomicBool::new(false);

pub struct WinKeyRecorderHook {
    hook: HHOOK,
}

impl WinKeyRecorderHook {
    pub fn install(cb: RecorderCb) -> Option<Self> {
        *RECORDER_STATE.lock() = WinKeyRecorderState::new();
        *RECORDER_CB.lock() = Some(cb);
        RECORDER_ACTIVE.store(true, Ordering::SeqCst);
        unsafe {
            let hmod = GetModuleHandleW(None).ok()?;
            let hook = SetWindowsHookExW(WH_KEYBOARD_LL, Some(ll_proc), hmod, 0).ok()?;
            Some(Self { hook })
        }
    }
}

impl Drop for WinKeyRecorderHook {
    fn drop(&mut self) {
        RECORDER_ACTIVE.store(false, Ordering::SeqCst);
        *RECORDER_CB.lock() = None;
        unsafe {
            let _ = UnhookWindowsHookEx(self.hook);
        }
    }
}

unsafe extern "system" fn ll_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 && RECORDER_ACTIVE.load(Ordering::Relaxed) {
        let msg = wparam.0 as u32;
        let is_down = msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN;
        let is_up = msg == WM_KEYUP || msg == WM_SYSKEYUP;
        if is_down || is_up {
            let kb = &*(lparam.0 as *const KBDLLHOOKSTRUCT);
            let ctrl = (GetKeyState(0x11) as u16 & 0x8000) != 0;
            let alt = (GetKeyState(0x12) as u16 & 0x8000) != 0;
            let shift = (GetKeyState(0x10) as u16 & 0x8000) != 0;
            let out = RECORDER_STATE.lock().try_feed(kb.vkCode, is_down, ctrl, alt, shift);
            if out.hit {
                if let Some(cb) = RECORDER_CB.lock().clone() {
                    cb(out.mods, out.vk);
                }
            }
            if out.swallow {
                return LRESULT(1);
            }
        }
    }
    CallNextHookEx(HHOOK::default(), code, wparam, lparam)
}

struct FullscreenShotTarget {
    host_raw: isize,
    msg_id: u32,
    mods: u32,
    vk: u32,
    enabled: bool,
    last_fire: Option<std::time::Instant>,
}

static FULLSHOT_TARGET: once_cell::sync::Lazy<Mutex<FullscreenShotTarget>> =
    once_cell::sync::Lazy::new(|| {
        Mutex::new(FullscreenShotTarget {
            host_raw: 0,
            msg_id: 0,
            mods: 0,
            vk: 0,
            enabled: false,
            last_fire: None,
        })
    });

/// Low-level keyboard hook fallback so the fullscreen screenshot hotkey still
/// triggers even when a fullscreen DX12/UE5 game swallows `RegisterHotKey`.
pub struct FullscreenShotHook {
    hook: HHOOK,
}

impl FullscreenShotHook {
    pub fn install(host_hwnd: HWND, msg_id: u32) -> Option<Self> {
        {
            let mut t = FULLSHOT_TARGET.lock();
            t.host_raw = host_hwnd.0 as isize;
            t.msg_id = msg_id;
        }
        unsafe {
            let hmod = GetModuleHandleW(None).ok()?;
            let hook = SetWindowsHookExW(WH_KEYBOARD_LL, Some(fullshot_ll_proc), hmod, 0).ok()?;
            Some(Self { hook })
        }
    }

    pub fn update_hotkey(enabled: bool, hotkey: &str) {
        let parsed = parse(hotkey);
        let mut t = FULLSHOT_TARGET.lock();
        t.enabled = enabled && parsed.result == ParseResult::Ok && parsed.vk != 0;
        t.mods = parsed.mods;
        t.vk = parsed.vk;
    }
}

impl Drop for FullscreenShotHook {
    fn drop(&mut self) {
        FULLSHOT_TARGET.lock().enabled = false;
        unsafe {
            let _ = UnhookWindowsHookEx(self.hook);
        }
    }
}

unsafe extern "system" fn fullshot_ll_proc(
    code: i32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    const WM_KEYUP_MSG: u32 = 0x0101;
    const WM_SYSKEYUP_MSG: u32 = 0x0105;

    if code >= 0 {
        let msg = wparam.0 as u32;
        let kb = &*(lparam.0 as *const KBDLLHOOKSTRUCT);
        let is_down = msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN;
        let is_up = msg == WM_KEYUP_MSG || msg == WM_SYSKEYUP_MSG;

        // 1. Track live modifier bitmask & optional Screen-Off blackout key guard
        let mut block_key = false;
        let mut wake_target: Option<(isize, u32)> = None;
        let live_mods: u32;
        {
            let mut st = SCREEN_OFF_BLOCKER.lock();
            let is_mod = if is_up {
                st.set_mod(kb.vkCode, false)
            } else if is_down {
                st.set_mod(kb.vkCode, true)
            } else {
                false
            };
            live_mods = st.cur_mods;
            if st.active && is_down {
                block_key = true;
                if !is_mod
                    && kb.vkCode == st.wake_vk
                    && st.cur_mods == st.wake_mods
                    && st.installed_at.elapsed().as_millis() >= 280
                {
                    st.active = false;
                    wake_target = Some((st.host_raw, st.wake_msg_id));
                }
            }
        }
        if let Some((hwnd_raw, mid)) = wake_target {
            if hwnd_raw != 0 {
                let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(
                    HWND(hwnd_raw as *mut _),
                    mid,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
            return LRESULT(1);
        }
        if block_key {
            return LRESULT(1);
        }

        // 2. Fullscreen DX12/UE5 screenshot hotkey fallback
        if is_down {
            let mut fire: Option<(isize, u32)> = None;
            {
                let mut t = FULLSHOT_TARGET.lock();
                if t.enabled
                    && kb.vkCode == t.vk
                    && t.host_raw != 0
                    && live_mods == t.mods
                    && crate::native::is_foreground_fullscreen()
                {
                    if t.last_fire
                        .map_or(true, |prev| prev.elapsed().as_millis() >= 450)
                    {
                        t.last_fire = Some(std::time::Instant::now());
                        fire = Some((t.host_raw, t.msg_id));
                    }
                }
            }
            if let Some((hwnd_raw, mid)) = fire {
                let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(
                    HWND(hwnd_raw as *mut _),
                    mid,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
        }
    }
    CallNextHookEx(HHOOK::default(), code, wparam, lparam)
}

// =========================================================================
// ScreenOffKeyBlocker (RAII guard reusing FullscreenShotHook's WH_KEYBOARD_LL)
// =========================================================================

struct ScreenOffBlockerState {
    active: bool,
    host_raw: isize,
    wake_msg_id: u32,
    wake_mods: u32,
    wake_vk: u32,
    cur_mods: u32,
    installed_at: std::time::Instant,
}

impl ScreenOffBlockerState {
    fn set_mod(&mut self, vk: u32, down: bool) -> bool {
        let bit = match vk {
            0xA2 | 0xA3 | 0x11 => MOD_CONTROL,
            0xA4 | 0xA5 | 0x12 => MOD_ALT,
            0xA0 | 0xA1 | 0x10 => MOD_SHIFT,
            0x5B | 0x5C => MOD_WIN,
            _ => return false,
        };
        if down {
            self.cur_mods |= bit;
        } else {
            self.cur_mods &= !bit;
        }
        true
    }
}

static SCREEN_OFF_BLOCKER: once_cell::sync::Lazy<Mutex<ScreenOffBlockerState>> =
    once_cell::sync::Lazy::new(|| {
        Mutex::new(ScreenOffBlockerState {
            active: false,
            host_raw: 0,
            wake_msg_id: 0,
            wake_mods: 0,
            wake_vk: 0,
            cur_mods: 0,
            installed_at: std::time::Instant::now(),
        })
    });

/// RAII key-blocking guard active ONLY while One-Click Screen Off blackout is visible.
/// Reuses the existing `FullscreenShotHook` so no extra OS hook is installed.
pub struct ScreenOffKeyBlocker;

impl ScreenOffKeyBlocker {
    pub fn install(host_hwnd: HWND, wake_msg_id: u32, hotkey: &str) -> Option<Self> {
        let parsed = parse(hotkey);
        if parsed.result != ParseResult::Ok || parsed.vk == 0 {
            return None;
        }
        let mut st = SCREEN_OFF_BLOCKER.lock();
        st.active = true;
        st.host_raw = host_hwnd.0 as isize;
        st.wake_msg_id = wake_msg_id;
        st.wake_mods = parsed.mods;
        st.wake_vk = parsed.vk;
        st.cur_mods = 0;
        st.installed_at = std::time::Instant::now();
        Some(Self)
    }
}

impl Drop for ScreenOffKeyBlocker {
    fn drop(&mut self) {
        SCREEN_OFF_BLOCKER.lock().active = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn screen_off_blocker_tracks_modifiers_accurately() {
        let mut st = ScreenOffBlockerState {
            active: true,
            host_raw: 0,
            wake_msg_id: 1,
            wake_mods: MOD_CONTROL | MOD_ALT,
            wake_vk: 0x7B, // F12
            cur_mods: 0,
            installed_at: std::time::Instant::now(),
        };
        assert!(st.set_mod(0xA2, true)); // LCtrl down
        assert!(st.set_mod(0xA4, true)); // LAlt down
        assert_eq!(st.cur_mods, MOD_CONTROL | MOD_ALT);
        assert!(!st.set_mod(0x7B, true)); // F12 is not a modifier
        assert!(st.set_mod(0xA4, false)); // LAlt up
        assert_eq!(st.cur_mods, MOD_CONTROL);
    }
}
