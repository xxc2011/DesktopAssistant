use chrono::{DateTime, Local};
use do_core::native::to_wide;
use once_cell::sync::Lazy;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};
use std::ffi::{c_char, c_uint, c_void, CStr};
use std::fs::{self, OpenOptions};
use std::io::{BufRead, BufReader};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, LocalFree, HLOCAL, WAIT_ABANDONED, WAIT_OBJECT_0};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, IDXGIAdapter3, IDXGIFactory1, DXGI_MEMORY_SEGMENT_GROUP_LOCAL,
    DXGI_QUERY_VIDEO_MEMORY_INFO,
};
use windows::Win32::NetworkManagement::IpHelper::{FreeMibTable, GetIfTable2, MIB_IF_TABLE2};
use windows::Win32::NetworkManagement::Ndis::IfOperStatusUp;
use windows::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};
use windows::Win32::Storage::FileSystem::{
    GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDriveStringsW, WriteFile, PIPE_ACCESS_OUTBOUND,
};
use windows::Win32::System::Performance::{
    PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData, PdhGetFormattedCounterValue,
    PdhOpenQueryW, PDH_FMT_COUNTERVALUE, PDH_FMT_DOUBLE,
};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE, PIPE_TYPE_BYTE,
    PIPE_WAIT,
};
use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
use windows::Win32::System::ProcessStatus::{GetPerformanceInfo, PERFORMANCE_INFORMATION};
use windows::Win32::System::Registry::{
    RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_LOCAL_MACHINE, KEY_READ,
    REG_VALUE_TYPE,
};
use windows::Win32::System::SystemInformation::{
    GetSystemInfo, GetTickCount64, GlobalMemoryStatusEx, MEMORYSTATUSEX, SYSTEM_INFO,
};
use windows::Win32::System::Threading::{
    CreateEventW, CreateMutexW, GetSystemTimes, OpenEventW, OpenMutexW, ReleaseMutex, ResetEvent,
    SetEvent, WaitForSingleObject, EVENT_MODIFY_STATE, INFINITE, SYNCHRONIZATION_SYNCHRONIZE,
};

pub const DEFAULT_PIPE_NAME: &str = "DesktopOrganizer.Sensors.v1";
const SENSOR_STOP_EVENT_NAME: &str = r"Local\DesktopOrganizer.Sensors.Stop";
const MAIN_ALIVE_MUTEX_NAME: &str = r"Local\DesktopOrganizer.MainAlive";

/// RAII kernel mutex guard held by the main DesktopAssistant process (`1`) for its entire lifetime.
/// Because Windows marks a held mutex as `WAIT_ABANDONED` the instant the owning process exits,
/// crashes, or is terminated from Task Manager, `--sensor-host` (`2`) detects this immediately and exits too.
pub struct MainAliveGuard {
    handle_raw: isize,
}

impl Drop for MainAliveGuard {
    fn drop(&mut self) {
        if self.handle_raw != 0 {
            unsafe {
                let h = windows::Win32::Foundation::HANDLE(self.handle_raw as *mut _);
                let _ = ReleaseMutex(h);
                let _ = CloseHandle(h);
            }
        }
    }
}

pub fn acquire_main_alive_guard() -> Option<MainAliveGuard> {
    let name = to_wide(MAIN_ALIVE_MUTEX_NAME);
    unsafe {
        let sddl = to_wide("D:(A;;GA;;;AU)(A;;GA;;;BA)(A;;GA;;;SY)S:(ML;;NW;;;LW)");
        let mut sd = PSECURITY_DESCRIPTOR::default();
        let has_sd = ConvertStringSecurityDescriptorToSecurityDescriptorW(
            PCWSTR(sddl.as_ptr()),
            SDDL_REVISION_1,
            &mut sd,
            None,
        )
        .is_ok();
        let sa = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: if has_sd { sd.0 } else { std::ptr::null_mut() },
            bInheritHandle: false.into(),
        };
        let res = CreateMutexW(
            if has_sd { Some(&sa) } else { None },
            false,
            PCWSTR(name.as_ptr()),
        );
        if has_sd {
            let _ = LocalFree(HLOCAL(sd.0));
        }
        let h = res.ok()?;
        if h.is_invalid() {
            return None;
        }
        let _ = WaitForSingleObject(h, 400);
        Some(MainAliveGuard {
            handle_raw: h.0 as isize,
        })
    }
}

/// Watches the main process's kernel guard from `--sensor-host` (`2`) and exits immediately
/// whenever the main process (`1`) shuts down, updates, or is forcefully closed.
pub fn spawn_main_alive_watchdog(stop: Arc<AtomicBool>) {
    thread::Builder::new()
        .name("SensorMainWatchdog".to_string())
        .spawn(move || {
            let name = to_wide(MAIN_ALIVE_MUTEX_NAME);
            let deadline = Instant::now() + Duration::from_secs(8);
            let mut h_opt: Option<windows::Win32::Foundation::HANDLE> = None;
            while Instant::now() < deadline && !stop.load(Ordering::Relaxed) {
                unsafe {
                    if let Ok(h) = OpenMutexW(SYNCHRONIZATION_SYNCHRONIZE, false, PCWSTR(name.as_ptr())) {
                        if !h.is_invalid() {
                            h_opt = Some(h);
                            break;
                        }
                    }
                }
                thread::sleep(Duration::from_millis(120));
            }
            let Some(h) = h_opt else {
                // Main process is not running at all — do not linger as an orphan background process.
                stop.store(true, Ordering::SeqCst);
                std::process::exit(0);
            };
            unsafe {
                let wait_res = WaitForSingleObject(h, INFINITE);
                if wait_res == WAIT_OBJECT_0 || wait_res == WAIT_ABANDONED {
                    let _ = ReleaseMutex(h);
                    let _ = CloseHandle(h);
                    stop.store(true, Ordering::SeqCst);
                    std::process::exit(0);
                }
                let _ = CloseHandle(h);
            }
        })
        .ok();
}

/// Signals any running elevated `--sensor-host` process (including one launched via
/// Scheduled Task) to exit gracefully when the main DesktopAssistant app shuts down.
pub fn signal_sensor_host_shutdown() {
    let w = to_wide(SENSOR_STOP_EVENT_NAME);
    unsafe {
        if let Ok(h) = OpenEventW(EVENT_MODIFY_STATE, false, PCWSTR(w.as_ptr())) {
            if !h.is_invalid() {
                let _ = SetEvent(h);
                let _ = CloseHandle(h);
            }
        }
    }
}
pub const HISTORY_LENGTH: usize = 60;
const FRESH_MS: u64 = 3500;

static PIPE_OVERRIDE: Lazy<Mutex<Option<String>>> = Lazy::new(|| Mutex::new(None));

pub fn set_pipe_override(name: Option<String>) {
    *PIPE_OVERRIDE.lock() = name;
}

pub fn effective_pipe_name() -> String {
    if let Some(ref o) = *PIPE_OVERRIDE.lock() {
        if !o.trim().is_empty() {
            return o.clone();
        }
    }
    if let Ok(env) = std::env::var("DO_SENSOR_PIPE") {
        let t = env.trim();
        if !t.is_empty() {
            return t.to_string();
        }
    }
    DEFAULT_PIPE_NAME.to_string()
}

pub fn full_pipe_path() -> String {
    format!(r"\\.\pipe\{}", effective_pipe_name())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SensorPacket {
    pub v: i32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temp: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clock: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub power: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub volt: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fan: Option<f64>,
    #[serde(default)]
    pub nofan: bool,
    #[serde(default)]
    pub hwok: bool,
    #[serde(default)]
    pub note: String,
}

#[derive(Debug, Clone)]
pub struct NetAdapterInfo {
    pub alias: String,
    pub description: String,
    pub is_up: bool,
    pub is_hardware: bool,
    pub is_wireless: bool,
    pub is_tunnel: bool,
    pub rx_bytes: u64,
    pub tx_bytes: u64,
    pub down_bps: f64,
    pub up_bps: f64,
}

#[derive(Debug, Clone)]
pub struct DriveUsageInfo {
    pub letter: String,
    pub used_gb: f64,
    pub total_gb: f64,
    pub is_system: bool,
}

impl DriveUsageInfo {
    pub fn percent(&self) -> f64 {
        if self.total_gb > 0.0 {
            (self.used_gb / self.total_gb * 100.0).clamp(0.0, 100.0)
        } else {
            0.0
        }
    }
}

#[derive(Debug, Clone)]
pub struct MonitorSnapshot {
    pub at: DateTime<Local>,
    pub cpu_ok: bool,
    pub cpu_load: f64,
    pub cpu_temp: f64,
    pub cpu_temp_approx: bool,
    pub cpu_clock: f64,
    pub cpu_fan: f64,
    pub fan_unsupported: bool,
    pub cpu_power: f64,
    pub cpu_voltage: f64,
    pub cpu_cores: u32,
    pub cpu_name: String,

    pub mem_ok: bool,
    pub mem_used_mb: f64,
    pub mem_avail_mb: f64,
    pub mem_total_mb: f64,
    pub mem_commit_used_mb: f64,
    pub mem_commit_total_mb: f64,

    pub gpu_ok: bool,
    pub gpu_name: String,
    pub gpu_temp: f64,
    pub gpu_load: f64,
    pub gpu_mem_load: f64,
    pub gpu_mem_used_mb: f64,
    pub gpu_mem_total_mb: f64,
    pub gpu_fan_pct: f64,
    pub gpu_fan_rpm: f64,
    pub gpu_power_w: f64,
    pub gpu_clock_mhz: f64,

    pub net_ok: bool,
    pub net_down_bps: f64,
    pub net_up_bps: f64,
    pub net_adapter: String,
    pub net_adapter_mode: String,
    pub net_adapters: Vec<NetAdapterInfo>,
    pub net_rx_total_bytes: u64,
    pub net_tx_total_bytes: u64,

    pub disk_ok: bool,
    pub disk_read_bps: f64,
    pub disk_write_bps: f64,
    pub disk_active_pct: f64,
    pub disk_drives: Vec<DriveUsageInfo>,

    pub sys_ok: bool,
    pub battery_present: bool,
    pub battery_ac_online: bool,
    pub battery_charging: bool,
    pub battery_pct: f64,
    pub battery_life_sec: Option<u32>,
    pub sys_uptime_sec: u64,
    pub sys_processes: u32,
    pub sys_threads: u32,
    pub sys_handles: u32,

    pub cpu_history: Vec<f64>,
    pub cpu_temp_history: Vec<f64>,
    pub cpu_clock_history: Vec<f64>,
    pub cpu_fan_history: Vec<f64>,
    pub cpu_power_history: Vec<f64>,
    pub cpu_voltage_history: Vec<f64>,
    pub gpu_load_history: Vec<f64>,
    pub gpu_temp_history: Vec<f64>,
    pub gpu_vram_history: Vec<f64>,
    pub gpu_fan_history: Vec<f64>,
    pub gpu_mem_load_history: Vec<f64>,
    pub gpu_power_history: Vec<f64>,
    pub gpu_clock_history: Vec<f64>,
    pub mem_history: Vec<f64>,
    pub mem_commit_history: Vec<f64>,
    pub net_down_history: Vec<f64>,
    pub net_up_history: Vec<f64>,
    pub disk_read_history: Vec<f64>,
    pub disk_write_history: Vec<f64>,
    pub disk_active_history: Vec<f64>,

    pub hardware_engine_ok: bool,
    pub hardware_note: String,
}

impl Default for MonitorSnapshot {
    fn default() -> Self {
        Self {
            at: Local::now(),
            cpu_ok: false,
            cpu_load: 0.0,
            cpu_temp: f64::NAN,
            cpu_temp_approx: false,
            cpu_clock: f64::NAN,
            cpu_fan: f64::NAN,
            fan_unsupported: false,
            cpu_power: f64::NAN,
            cpu_voltage: f64::NAN,
            cpu_cores: read_cpu_cores(),
            cpu_name: read_cpu_brand(),
            mem_ok: false,
            mem_used_mb: 0.0,
            mem_avail_mb: 0.0,
            mem_total_mb: 0.0,
            mem_commit_used_mb: 0.0,
            mem_commit_total_mb: 0.0,
            gpu_ok: false,
            gpu_name: String::new(),
            gpu_temp: f64::NAN,
            gpu_load: f64::NAN,
            gpu_mem_load: f64::NAN,
            gpu_mem_used_mb: f64::NAN,
            gpu_mem_total_mb: f64::NAN,
            gpu_fan_pct: f64::NAN,
            gpu_fan_rpm: f64::NAN,
            gpu_power_w: f64::NAN,
            gpu_clock_mhz: f64::NAN,
            net_ok: false,
            net_down_bps: 0.0,
            net_up_bps: 0.0,
            net_adapter: String::new(),
            net_adapter_mode: "auto".to_string(),
            net_adapters: Vec::new(),
            net_rx_total_bytes: 0,
            net_tx_total_bytes: 0,
            disk_ok: false,
            disk_read_bps: f64::NAN,
            disk_write_bps: f64::NAN,
            disk_active_pct: f64::NAN,
            disk_drives: Vec::new(),
            sys_ok: false,
            battery_present: false,
            battery_ac_online: true,
            battery_charging: false,
            battery_pct: f64::NAN,
            battery_life_sec: None,
            sys_uptime_sec: 0,
            sys_processes: 0,
            sys_threads: 0,
            sys_handles: 0,
            cpu_history: Vec::new(),
            cpu_temp_history: Vec::new(),
            cpu_clock_history: Vec::new(),
            cpu_fan_history: Vec::new(),
            cpu_power_history: Vec::new(),
            cpu_voltage_history: Vec::new(),
            gpu_load_history: Vec::new(),
            gpu_temp_history: Vec::new(),
            gpu_vram_history: Vec::new(),
            gpu_fan_history: Vec::new(),
            gpu_mem_load_history: Vec::new(),
            gpu_power_history: Vec::new(),
            gpu_clock_history: Vec::new(),
            mem_history: Vec::new(),
            mem_commit_history: Vec::new(),
            net_down_history: Vec::new(),
            net_up_history: Vec::new(),
            disk_read_history: Vec::new(),
            disk_write_history: Vec::new(),
            disk_active_history: Vec::new(),
            hardware_engine_ok: false,
            hardware_note: String::new(),
        }
    }
}

impl MonitorSnapshot {
    pub fn mem_percent(&self) -> f64 {
        if self.mem_total_mb > 0.0 {
            (self.mem_used_mb / self.mem_total_mb * 100.0).clamp(0.0, 100.0)
        } else {
            0.0
        }
    }

    pub fn mem_commit_percent(&self) -> f64 {
        if self.mem_commit_total_mb > 0.0 {
            (self.mem_commit_used_mb / self.mem_commit_total_mb * 100.0).clamp(0.0, 100.0)
        } else {
            0.0
        }
    }

    pub fn gpu_vram_percent(&self) -> f64 {
        if self.gpu_mem_total_mb.is_finite()
            && self.gpu_mem_total_mb > 0.0
            && self.gpu_mem_used_mb.is_finite()
        {
            (self.gpu_mem_used_mb / self.gpu_mem_total_mb * 100.0).clamp(0.0, 100.0)
        } else {
            f64::NAN
        }
    }

    pub fn system_drive(&self) -> Option<&DriveUsageInfo> {
        self.disk_drives
            .iter()
            .find(|d| d.is_system)
            .or_else(|| self.disk_drives.first())
    }
}

pub fn fmt_bytes_total(bytes: u64) -> String {
    let b = bytes as f64;
    if b >= 1024.0 * 1024.0 * 1024.0 * 1024.0 {
        format!("{:.2} TB", b / (1024.0 * 1024.0 * 1024.0 * 1024.0))
    } else if b >= 1024.0 * 1024.0 * 1024.0 {
        format!("{:.1} GB", b / (1024.0 * 1024.0 * 1024.0))
    } else if b >= 1024.0 * 1024.0 {
        format!("{:.0} MB", b / (1024.0 * 1024.0))
    } else {
        format!("{:.0} KB", (b / 1024.0).max(0.0))
    }
}

pub fn fmt_uptime(sec: u64) -> String {
    let d = sec / 86400;
    let h = (sec % 86400) / 3600;
    let m = (sec % 3600) / 60;
    if d > 0 {
        format!("{}d {}h {}m", d, h, m)
    } else if h > 0 {
        format!("{}h {}m", h, m)
    } else {
        format!("{}m", m)
    }
}

pub fn fmt_fan(fan: f64, unsupported: bool) -> String {
    if fan.is_finite() && fan > 0.0 {
        format!("{:.0} RPM", fan)
    } else if unsupported {
        "本机不支持".to_string()
    } else {
        "—".to_string()
    }
}

pub fn fmt_temp(celsius: f64, approx: bool) -> String {
    if !celsius.is_finite() || celsius <= 0.0 {
        "—".to_string()
    } else if approx {
        format!("≈{:.0}°C", celsius)
    } else {
        format!("{:.0}°C", celsius)
    }
}

pub fn fmt_with_unit(v: f64, unit: &str) -> String {
    if !v.is_finite() {
        "—".to_string()
    } else if (v - v.round()).abs() < 0.05 {
        format!("{:.0}{}", v, unit)
    } else {
        format!("{:.1}{}", v, unit)
    }
}

pub fn fmt_net_rate(bps: f64) -> String {
    if bps >= 1024.0 * 1024.0 {
        format!("{:.1} MB/s", bps / (1024.0 * 1024.0))
    } else if bps >= 1024.0 {
        format!("{:.0} KB/s", bps / 1024.0)
    } else {
        format!("{:.0} B/s", bps.max(0.0))
    }
}

// =========================================================================
// CPU Brand, Nominal Clock, PDH Clock & Thermal Zone
// =========================================================================

fn read_cpu_cores() -> u32 {
    unsafe {
        let mut info = SYSTEM_INFO::default();
        GetSystemInfo(&mut info);
        info.dwNumberOfProcessors.max(1)
    }
}

fn read_cpu_brand() -> String {
    reg_hklm_str("HARDWARE\\DESCRIPTION\\System\\CentralProcessor\\0", "ProcessorNameString")
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|| "CPU".to_string())
}

fn read_cpu_nominal_mhz() -> f64 {
    unsafe {
        let sk = to_wide("HARDWARE\\DESCRIPTION\\System\\CentralProcessor\\0");
        let vn = to_wide("~MHz");
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(HKEY_LOCAL_MACHINE, PCWSTR(sk.as_ptr()), 0, KEY_READ, &mut hkey).is_err() {
            return 2500.0;
        }
        let mut val = 0u32;
        let mut size = std::mem::size_of::<u32>() as u32;
        let mut kind = REG_VALUE_TYPE::default();
        let ok = RegQueryValueExW(
            hkey,
            PCWSTR(vn.as_ptr()),
            None,
            Some(&mut kind),
            Some(&mut val as *mut u32 as *mut u8),
            Some(&mut size),
        )
        .is_ok();
        let _ = RegCloseKey(hkey);
        if ok && val > 100 {
            val as f64
        } else {
            2500.0
        }
    }
}

fn reg_hklm_str(subkey: &str, val_name: &str) -> Option<String> {
    unsafe {
        let sk = to_wide(subkey);
        let vn = to_wide(val_name);
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(HKEY_LOCAL_MACHINE, PCWSTR(sk.as_ptr()), 0, KEY_READ, &mut hkey).is_err() {
            return None;
        }
        let mut size = 0u32;
        let mut kind = REG_VALUE_TYPE::default();
        if RegQueryValueExW(hkey, PCWSTR(vn.as_ptr()), None, Some(&mut kind), None, Some(&mut size)).is_err()
            || size == 0
        {
            let _ = RegCloseKey(hkey);
            return None;
        }
        let mut raw = vec![0u8; size as usize];
        let ok = RegQueryValueExW(
            hkey,
            PCWSTR(vn.as_ptr()),
            None,
            Some(&mut kind),
            Some(raw.as_mut_ptr()),
            Some(&mut size),
        )
        .is_ok();
        let _ = RegCloseKey(hkey);
        if !ok {
            return None;
        }
        let u16s: Vec<u16> = raw
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .take_while(|&w| w != 0)
            .collect();
        Some(String::from_utf16_lossy(&u16s))
    }
}

struct PdhScalar {
    query: isize,
    counter: isize,
}

impl PdhScalar {
    fn open(path: &str) -> Option<Self> {
        unsafe {
            let mut query: isize = 0;
            if PdhOpenQueryW(PCWSTR::null(), 0, &mut query) != 0 {
                return None;
            }
            let wide = to_wide(path);
            let mut counter: isize = 0;
            if PdhAddEnglishCounterW(query, PCWSTR(wide.as_ptr()), 0, &mut counter) != 0 {
                let _ = PdhCloseQuery(query);
                return None;
            }
            let _ = PdhCollectQueryData(query);
            Some(Self { query, counter })
        }
    }

    fn sample(&self) -> Option<f64> {
        unsafe {
            if PdhCollectQueryData(self.query) != 0 {
                return None;
            }
            let mut val = PDH_FMT_COUNTERVALUE::default();
            if PdhGetFormattedCounterValue(self.counter, PDH_FMT_DOUBLE, None, &mut val) != 0 {
                return None;
            }
            let d = val.Anonymous.doubleValue;
            if d.is_finite() {
                Some(d)
            } else {
                None
            }
        }
    }
}

impl Drop for PdhScalar {
    fn drop(&mut self) {
        unsafe {
            let _ = PdhCloseQuery(self.query);
        }
    }
}

pub fn read_thermal_zone_celsius() -> Option<f64> {
    let pdh = PdhScalar::open(r"\Thermal Zone Information(*)\Temperature")?;
    let k = pdh.sample()?;
    let c = if k > 200.0 { k - 273.15 } else { k };
    if (15.0..=115.0).contains(&c) {
        Some(c)
    } else {
        None
    }
}

// =========================================================================
// GPU Probe (Dynamic NVML + DXGI fallback)
// =========================================================================

#[repr(C)]
struct NvmlUtilization {
    gpu: c_uint,
    memory: c_uint,
}

#[repr(C)]
struct NvmlMemory {
    total: u64,
    free: u64,
    used: u64,
}

struct NvmlApi {
    _lib: libloading::Library,
    device: *mut c_void,
    name: String,
    get_temp: unsafe extern "C" fn(*mut c_void, c_uint, *mut c_uint) -> c_uint,
    get_util: unsafe extern "C" fn(*mut c_void, *mut NvmlUtilization) -> c_uint,
    get_mem: unsafe extern "C" fn(*mut c_void, *mut NvmlMemory) -> c_uint,
    get_fan: Option<unsafe extern "C" fn(*mut c_void, *mut c_uint) -> c_uint>,
    get_power: Option<unsafe extern "C" fn(*mut c_void, *mut c_uint) -> c_uint>,
    get_clock: Option<unsafe extern "C" fn(*mut c_void, c_uint, *mut c_uint) -> c_uint>,
}

unsafe impl Send for NvmlApi {}

impl NvmlApi {
    fn try_load() -> Option<Self> {
        unsafe {
            let lib = libloading::Library::new("nvml.dll")
                .or_else(|_| {
                    libloading::Library::new(
                        r"C:\Windows\System32\nvml.dll",
                    )
                })
                .ok()?;

            let init: libloading::Symbol<unsafe extern "C" fn() -> c_uint> =
                lib.get(b"nvmlInit_v2").ok()?;
            if init() != 0 {
                return None;
            }
            let get_handle: libloading::Symbol<
                unsafe extern "C" fn(c_uint, *mut *mut c_void) -> c_uint,
            > = lib.get(b"nvmlDeviceGetHandleByIndex_v2").ok()?;
            let mut dev: *mut c_void = std::ptr::null_mut();
            if get_handle(0, &mut dev) != 0 || dev.is_null() {
                return None;
            }
            let get_name: libloading::Symbol<
                unsafe extern "C" fn(*mut c_void, *mut c_char, c_uint) -> c_uint,
            > = lib.get(b"nvmlDeviceGetName").ok()?;
            let mut buf = [0i8; 96];
            let name = if get_name(dev, buf.as_mut_ptr(), buf.len() as c_uint) == 0 {
                CStr::from_ptr(buf.as_ptr())
                    .to_string_lossy()
                    .trim()
                    .trim_start_matches("NVIDIA ")
                    .trim_start_matches("GeForce ")
                    .to_string()
            } else {
                "NVIDIA GPU".to_string()
            };

            let get_temp: unsafe extern "C" fn(*mut c_void, c_uint, *mut c_uint) -> c_uint =
                *lib.get(b"nvmlDeviceGetTemperature").ok()?;
            let get_util: unsafe extern "C" fn(*mut c_void, *mut NvmlUtilization) -> c_uint =
                *lib.get(b"nvmlDeviceGetUtilizationRates").ok()?;
            let get_mem: unsafe extern "C" fn(*mut c_void, *mut NvmlMemory) -> c_uint =
                *lib.get(b"nvmlDeviceGetMemoryInfo").ok()?;
            let get_fan: Option<unsafe extern "C" fn(*mut c_void, *mut c_uint) -> c_uint> =
                lib.get(b"nvmlDeviceGetFanSpeed").ok().map(|s| *s);
            let get_power: Option<unsafe extern "C" fn(*mut c_void, *mut c_uint) -> c_uint> =
                lib.get(b"nvmlDeviceGetPowerUsage").ok().map(|s| *s);
            let get_clock: Option<unsafe extern "C" fn(*mut c_void, c_uint, *mut c_uint) -> c_uint> =
                lib.get(b"nvmlDeviceGetClockInfo").ok().map(|s| *s);

            Some(Self {
                _lib: lib,
                device: dev,
                name,
                get_temp,
                get_util,
                get_mem,
                get_fan,
                get_power,
                get_clock,
            })
        }
    }

    fn sample(&self, snap: &mut MonitorSnapshot) -> bool {
        unsafe {
            snap.gpu_name = self.name.clone();
            let mut temp = 0u32;
            if (self.get_temp)(self.device, 0, &mut temp) == 0 {
                snap.gpu_temp = temp as f64;
            }
            let mut util = NvmlUtilization { gpu: 0, memory: 0 };
            if (self.get_util)(self.device, &mut util) == 0 {
                snap.gpu_load = util.gpu as f64;
                snap.gpu_mem_load = util.memory as f64;
            }
            let mut mem = NvmlMemory {
                total: 0,
                free: 0,
                used: 0,
            };
            if (self.get_mem)(self.device, &mut mem) == 0 && mem.total > 0 {
                snap.gpu_mem_used_mb = (mem.used as f64) / (1024.0 * 1024.0);
                snap.gpu_mem_total_mb = (mem.total as f64) / (1024.0 * 1024.0);
            }
            if let Some(f) = self.get_fan {
                let mut fan = 0u32;
                if f(self.device, &mut fan) == 0 {
                    snap.gpu_fan_pct = fan as f64;
                }
            }
            if let Some(f) = self.get_power {
                let mut mw = 0u32;
                if f(self.device, &mut mw) == 0 && mw > 0 {
                    snap.gpu_power_w = (mw as f64) / 1000.0;
                }
            }
            if let Some(f) = self.get_clock {
                let mut mhz = 0u32;
                if f(self.device, 0, &mut mhz) == 0 && mhz > 0 {
                    snap.gpu_clock_mhz = mhz as f64;
                }
            }
            snap.gpu_ok = snap.gpu_temp.is_finite()
                || snap.gpu_load.is_finite()
                || snap.gpu_mem_total_mb.is_finite();
            snap.gpu_ok
        }
    }
}

fn sample_dxgi_gpu(snap: &mut MonitorSnapshot) -> bool {
    unsafe {
        let Ok(factory) = CreateDXGIFactory1::<IDXGIFactory1>() else {
            return false;
        };
        let mut best: Option<(String, f64, f64)> = None;
        for idx in 0..8u32 {
            let Ok(adapter) = factory.EnumAdapters1(idx) else {
                break;
            };
            let Ok(desc) = adapter.GetDesc1() else {
                continue;
            };
            // Skip software adapter (Microsoft Basic Render Driver)
            if (desc.Flags & 2) != 0 {
                continue;
            }
            let end = desc.Description.iter().position(|&c| c == 0).unwrap_or(desc.Description.len());
            let name = String::from_utf16_lossy(&desc.Description[..end])
                .trim()
                .trim_start_matches("NVIDIA ")
                .trim_start_matches("AMD ")
                .trim_start_matches("Intel(R) ")
                .to_string();
            let total_mb = (desc.DedicatedVideoMemory as f64) / (1024.0 * 1024.0);
            let mut used_mb = f64::NAN;
            if let Ok(a3) = windows::core::Interface::cast::<IDXGIAdapter3>(&adapter) {
                let mut info = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
                if a3.QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, &mut info).is_ok() {
                    used_mb = (info.CurrentUsage as f64) / (1024.0 * 1024.0);
                }
            }
            // Prefer discrete GPU (VendorId NVIDIA=0x10DE / AMD=0x1002)
            let is_discrete = desc.VendorId == 0x10DE || desc.VendorId == 0x1002;
            if best.is_none() || is_discrete {
                best = Some((name, used_mb, total_mb));
                if is_discrete {
                    break;
                }
            }
        }
        if let Some((name, used, total)) = best {
            snap.gpu_name = name;
            snap.gpu_mem_used_mb = used;
            snap.gpu_mem_total_mb = total;
            snap.gpu_ok = total > 0.0;
            return snap.gpu_ok;
        }
        false
    }
}

/// Returns `true` if a hardware NVIDIA GPU (`VendorId == 0x10DE`) is present via DXGI.
pub fn has_nvidia_gpu() -> bool {
    unsafe {
        let Ok(factory) = CreateDXGIFactory1::<IDXGIFactory1>() else {
            return false;
        };
        for idx in 0..8u32 {
            let Ok(adapter) = factory.EnumAdapters1(idx) else {
                break;
            };
            let Ok(desc) = adapter.GetDesc1() else {
                continue;
            };
            if (desc.Flags & 2) != 0 {
                continue;
            }
            if desc.VendorId == 0x10DE {
                return true;
            }
        }
        false
    }
}

// =========================================================================
// SensorClient & SensorHost (Named Pipe NDJSON)
// =========================================================================

struct ClientState {
    started: bool,
    last_packet: Option<(SensorPacket, Instant)>,
}

static SENSOR_CLIENT: Lazy<Mutex<ClientState>> = Lazy::new(|| {
    Mutex::new(ClientState {
        started: false,
        last_packet: None,
    })
});

pub fn sensor_client_ensure_started() {
    let mut st = SENSOR_CLIENT.lock();
    if st.started {
        return;
    }
    st.started = true;
    drop(st);

    let _ = thread::Builder::new()
        .name("sensor-client".to_string())
        .spawn(|| loop {
            let pipe = full_pipe_path();
            match OpenOptions::new().read(true).open(&pipe) {
                Ok(file) => {
                    let reader = BufReader::new(file);
                    for line in reader.lines() {
                        match line {
                            Ok(txt) => {
                                if let Ok(pkt) = serde_json::from_str::<SensorPacket>(&txt) {
                                    if pkt.v == 1 {
                                        SENSOR_CLIENT.lock().last_packet = Some((pkt, Instant::now()));
                                    }
                                }
                            }
                            Err(_) => break,
                        }
                    }
                }
                Err(_) => {
                    thread::sleep(Duration::from_millis(1000));
                }
            }
        });
}

pub fn sensor_client_try_fresh() -> Option<SensorPacket> {
    let st = SENSOR_CLIENT.lock();
    let (ref pkt, at) = st.last_packet.as_ref()?;
    if at.elapsed() <= Duration::from_millis(FRESH_MS) {
        Some(pkt.clone())
    } else {
        None
    }
}

pub fn run_sensor_host(stop: Arc<AtomicBool>) {
    let pipe_path = full_pipe_path();
    let wide = to_wide(&pipe_path);
    let cpu_name = read_cpu_brand();
    let nominal_mhz = read_cpu_nominal_mhz();
    let pdh_perf = PdhScalar::open(r"\Processor Information(_Total)\% Processor Performance");
    let mut pawn = crate::pawnio::PawnSensorEngine::try_init();

    // Listen for graceful shutdown event signaled by the Medium-IL main process on Exit.
    let stop_evt_name = to_wide(SENSOR_STOP_EVENT_NAME);
    let stop_c = stop.clone();
    unsafe {
        let sddl = to_wide("D:(A;;GA;;;AU)(A;;GA;;;BA)(A;;GA;;;SY)S:(ML;;NW;;;LW)");
        let mut sd = PSECURITY_DESCRIPTOR::default();
        let has_sd = ConvertStringSecurityDescriptorToSecurityDescriptorW(
            PCWSTR(sddl.as_ptr()),
            SDDL_REVISION_1,
            &mut sd,
            None,
        )
        .is_ok();
        let sa = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: if has_sd { sd.0 } else { std::ptr::null_mut() },
            bInheritHandle: false.into(),
        };
        let hevt = CreateEventW(
            if has_sd { Some(&sa) } else { None },
            true,
            false,
            PCWSTR(stop_evt_name.as_ptr()),
        );
        if has_sd {
            let _ = LocalFree(HLOCAL(sd.0));
        }
        if let Ok(h) = hevt {
            if !h.is_invalid() {
                let _ = ResetEvent(h);
                let raw = h.0 as isize;
                thread::spawn(move || {
                    let h = windows::Win32::Foundation::HANDLE(raw as *mut _);
                    let _ = WaitForSingleObject(h, INFINITE);
                    let _ = CloseHandle(h);
                    stop_c.store(true, Ordering::SeqCst);
                    std::process::exit(0);
                });
            }
        }
    }

    while !stop.load(Ordering::Relaxed) {
        unsafe {
            // Allow Medium-IL (non-elevated) DesktopAssistant.exe to read from High-IL SensorHost pipe
            let sddl = to_wide("D:(A;;GA;;;AU)(A;;GA;;;BA)(A;;GA;;;SY)S:(ML;;NW;;;LW)");
            let mut sd = PSECURITY_DESCRIPTOR::default();
            let has_sd = ConvertStringSecurityDescriptorToSecurityDescriptorW(
                PCWSTR(sddl.as_ptr()),
                SDDL_REVISION_1,
                &mut sd,
                None,
            )
            .is_ok();
            let sa = SECURITY_ATTRIBUTES {
                nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: if has_sd { sd.0 } else { std::ptr::null_mut() },
                bInheritHandle: false.into(),
            };
            let hpipe = CreateNamedPipeW(
                PCWSTR(wide.as_ptr()),
                PIPE_ACCESS_OUTBOUND,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
                4,
                4096,
                4096,
                1000,
                if has_sd { Some(&sa) } else { None },
            );
            if has_sd {
                let _ = LocalFree(HLOCAL(sd.0));
            }
            if hpipe.is_invalid() {
                thread::sleep(Duration::from_secs(1));
                continue;
            }
            let _ = ConnectNamedPipe(hpipe, None);
            while !stop.load(Ordering::Relaxed) {
                let ps = pawn.as_mut().map(|e| e.sample());
                let temp = ps
                    .as_ref()
                    .and_then(|s| s.temp)
                    .or_else(read_thermal_zone_celsius);
                let clock = pdh_perf
                    .as_ref()
                    .and_then(|p| p.sample())
                    .filter(|&pct| pct > 1.0)
                    .map(|pct| nominal_mhz * pct / 100.0);
                let power = ps.as_ref().and_then(|s| s.power);
                let volt = ps.as_ref().and_then(|s| s.volt);
                let fan = ps.as_ref().and_then(|s| s.fan);
                let nofan = ps.as_ref().map(|s| s.nofan).unwrap_or(true);
                let pawn_ok = ps.as_ref().map(|s| s.hwok).unwrap_or(false);
                let pkt = SensorPacket {
                    v: 1,
                    name: Some(cpu_name.clone()),
                    temp,
                    clock,
                    power,
                    volt,
                    fan,
                    nofan,
                    hwok: pawn_ok || temp.is_some() || clock.is_some(),
                    note: if pawn_ok {
                        "PawnIO 内核传感器在线".to_string()
                    } else if temp.is_some() {
                        "仅 ACPI/PDH 可用".to_string()
                    } else {
                        "仅 ACPI/PDH 可用（未检测到 PawnIO）".to_string()
                    },
                };
                if let Ok(mut line) = serde_json::to_string(&pkt) {
                    line.push('\n');
                    let mut written = 0u32;
                    if WriteFile(hpipe, Some(line.as_bytes()), Some(&mut written), None).is_err() {
                        break;
                    }
                }
                thread::sleep(Duration::from_secs(1));
            }
            let _ = DisconnectNamedPipe(hpipe);
            let _ = CloseHandle(hpipe);
        }
    }
}

pub fn build_sensor_light_report() -> String {
    use do_core::i18n::tr;
    let mut out = String::new();
    out.push_str(&format!("CPU: {}\n", read_cpu_brand()));
    out.push_str(&format!(
        "{}: {:.0} MHz\n",
        tr("标称频率", "Nominal Clock"),
        read_cpu_nominal_mhz()
    ));
    out.push_str(&format!("{}\n", crate::pawnio::diagnose_pawnio()));
    match read_thermal_zone_celsius() {
        Some(c) => out.push_str(&format!(
            "{}: {:.1}°C\n",
            tr("ACPI ThermalZone 温度", "ACPI ThermalZone Temp"),
            c
        )),
        None => out.push_str(&format!(
            "{}: {}\n",
            tr("ACPI ThermalZone 温度", "ACPI ThermalZone Temp"),
            tr("不可读", "Unavailable")
        )),
    }
    if let Some(nv) = NvmlApi::try_load() {
        let mut s = MonitorSnapshot::default();
        nv.sample(&mut s);
        out.push_str(&format!(
            "NVML GPU: {} | {}: {} | {}: {:.0}% | {}: {:.0}/{:.0} MB\n",
            s.gpu_name,
            tr("温度", "Temp"),
            fmt_temp(s.gpu_temp, false),
            tr("负载", "Load"),
            s.gpu_load,
            tr("显存", "VRAM"),
            s.gpu_mem_used_mb,
            s.gpu_mem_total_mb
        ));
    } else {
        let mut s = MonitorSnapshot::default();
        if sample_dxgi_gpu(&mut s) {
            out.push_str(&format!(
                "DXGI GPU: {} | {}: {:.0}/{:.0} MB\n",
                s.gpu_name,
                tr("显存", "VRAM"),
                s.gpu_mem_used_mb,
                s.gpu_mem_total_mb
            ));
        } else {
            out.push_str(&format!(
                "{}\n",
                tr("GPU: 未检测到独立/集成显卡", "GPU: No dedicated/integrated GPU detected")
            ));
        }
    }
    let mem = sample_memory_info();
    if mem.total_mb > 0.0 {
        out.push_str(&format!(
            "{}: {:.0} / {:.0} MB\n",
            tr("内存", "Memory"),
            mem.used_mb,
            mem.total_mb
        ));
    }
    if let Some(pkt) = sensor_client_try_fresh() {
        out.push_str(&format!(
            "{}: {} (hwok={}, {}={}, {}={}, {}={}, note={})\n",
            tr("提权传感器宿主", "Elevated Sensor Host"),
            tr("在线", "Online"),
            pkt.hwok,
            tr("温度", "temp"),
            pkt.temp.map(|v| format!("{v:.1}°C")).unwrap_or_else(|| "—".to_string()),
            tr("功耗", "power"),
            pkt.power.map(|v| format!("{v:.1}W")).unwrap_or_else(|| "—".to_string()),
            tr("风扇", "fan"),
            pkt.fan.map(|v| format!("{v:.0} RPM")).unwrap_or_else(|| "—".to_string()),
            pkt.note
        ));
    } else {
        out.push_str(&format!(
            "{}: {}\n",
            tr("提权传感器宿主", "Elevated Sensor Host"),
            tr(
                "未连接（若主程序已提权则会使用进程内 PawnIO）",
                "Disconnected (in-process PawnIO used if elevated)"
            )
        ));
    }
    out
}

pub fn write_sensor_report(data_dir: &Path) {
    let text = build_sensor_light_report();
    let _ = fs::write(std::env::temp_dir().join("desktop-organizer-sensors.txt"), &text);
    let _ = fs::write(data_dir.join("sensors.txt"), &text);
}

// =========================================================================
// MonitorHost (1 Hz background sampler + ring buffers)
// =========================================================================

pub struct MonitorHost {
    modules: Vec<String>,
    net_target: Arc<Mutex<String>>,
    stop: Arc<AtomicBool>,
    paused: Arc<AtomicBool>,
    latest: Arc<Mutex<MonitorSnapshot>>,
}

impl MonitorHost {
    pub fn start(enabled_modules: Vec<String>) -> Self {
        Self::start_with_adapter(enabled_modules, "auto".to_string())
    }

    pub fn start_with_adapter(enabled_modules: Vec<String>, net_adapter: String) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let paused = Arc::new(AtomicBool::new(false));
        let latest = Arc::new(Mutex::new(MonitorSnapshot::default()));
        let norm_target = if net_adapter.trim().is_empty() {
            "auto".to_string()
        } else {
            net_adapter.trim().to_string()
        };
        let net_target = Arc::new(Mutex::new(norm_target));

        let stop_c = stop.clone();
        let paused_c = paused.clone();
        let latest_c = latest.clone();
        let net_target_c = net_target.clone();
        let mods = enabled_modules.clone();

        let _ = thread::Builder::new()
            .name("monitor-host".to_string())
            .spawn(move || {
                let want_cpu = mods.iter().any(|m| m == "cpu");
                let want_gpu = mods.iter().any(|m| m == "gpu");
                let want_mem = mods.iter().any(|m| m == "memory");
                let want_net = mods.iter().any(|m| m == "net");
                let want_disk = mods.iter().any(|m| m == "disk");
                let want_sys = mods.iter().any(|m| m == "system");

                if want_cpu {
                    sensor_client_ensure_started();
                }

                let cpu_brand = read_cpu_brand();
                let cpu_cores = read_cpu_cores();
                let nominal_mhz = read_cpu_nominal_mhz();
                let pdh_clock = if want_cpu {
                    PdhScalar::open(r"\Processor Information(_Total)\% Processor Performance")
                } else {
                    None
                };
                let nvml = if want_gpu { NvmlApi::try_load() } else { None };
                let pdh_gpu_load = if want_gpu && nvml.is_none() {
                    PdhScalar::open(r"\GPU Engine(*engtype_3D)\Utilization Percentage")
                } else {
                    None
                };
                let pdh_disk_read = if want_disk {
                    PdhScalar::open(r"\PhysicalDisk(_Total)\Disk Read Bytes/sec")
                } else {
                    None
                };
                let pdh_disk_write = if want_disk {
                    PdhScalar::open(r"\PhysicalDisk(_Total)\Disk Write Bytes/sec")
                } else {
                    None
                };
                let pdh_disk_active = if want_disk {
                    PdhScalar::open(r"\PhysicalDisk(_Total)\% Disk Time")
                } else {
                    None
                };

                let mut prev_sys = sample_sys_times();
                let mut prev_ifaces: HashMap<String, (u64, u64)> = if want_net {
                    sample_net_interfaces()
                        .into_iter()
                        .map(|a| (a.alias, (a.rx_bytes, a.tx_bytes)))
                        .collect()
                } else {
                    HashMap::new()
                };
                let mut prev_net_at = Instant::now();
                let mut last_net_mode = net_target_c.lock().clone();
                let mut last_auto_alias = String::new();
                let mut last_thermal: Option<Instant> = None;
                let mut cached_thermal: Option<f64> = None;
                let mut last_drives_at: Option<Instant> = None;
                let mut cached_drives: Vec<DriveUsageInfo> = Vec::new();
                let mut no_pipe_ticks: u32 = 0;
                let mut inproc_pawn: Option<crate::pawnio::PawnSensorEngine> = None;
                let mut inproc_pawn_tried = false;

                let mut cpu_hist: VecDeque<f64> = VecDeque::with_capacity(HISTORY_LENGTH + 1);
                let mut cpu_temp_hist: VecDeque<f64> = VecDeque::with_capacity(HISTORY_LENGTH + 1);
                let mut cpu_clock_hist: VecDeque<f64> = VecDeque::with_capacity(HISTORY_LENGTH + 1);
                let mut cpu_fan_hist: VecDeque<f64> = VecDeque::with_capacity(HISTORY_LENGTH + 1);
                let mut cpu_power_hist: VecDeque<f64> = VecDeque::with_capacity(HISTORY_LENGTH + 1);
                let mut cpu_volt_hist: VecDeque<f64> = VecDeque::with_capacity(HISTORY_LENGTH + 1);
                let mut gpu_load_hist: VecDeque<f64> = VecDeque::with_capacity(HISTORY_LENGTH + 1);
                let mut gpu_temp_hist: VecDeque<f64> = VecDeque::with_capacity(HISTORY_LENGTH + 1);
                let mut gpu_vram_hist: VecDeque<f64> = VecDeque::with_capacity(HISTORY_LENGTH + 1);
                let mut gpu_fan_hist: VecDeque<f64> = VecDeque::with_capacity(HISTORY_LENGTH + 1);
                let mut gpu_mem_load_hist: VecDeque<f64> = VecDeque::with_capacity(HISTORY_LENGTH + 1);
                let mut gpu_power_hist: VecDeque<f64> = VecDeque::with_capacity(HISTORY_LENGTH + 1);
                let mut gpu_clock_hist: VecDeque<f64> = VecDeque::with_capacity(HISTORY_LENGTH + 1);
                let mut mem_hist: VecDeque<f64> = VecDeque::with_capacity(HISTORY_LENGTH + 1);
                let mut mem_commit_hist: VecDeque<f64> = VecDeque::with_capacity(HISTORY_LENGTH + 1);
                let mut down_hist: VecDeque<f64> = VecDeque::with_capacity(HISTORY_LENGTH + 1);
                let mut up_hist: VecDeque<f64> = VecDeque::with_capacity(HISTORY_LENGTH + 1);
                let mut disk_read_hist: VecDeque<f64> = VecDeque::with_capacity(HISTORY_LENGTH + 1);
                let mut disk_write_hist: VecDeque<f64> = VecDeque::with_capacity(HISTORY_LENGTH + 1);
                let mut disk_active_hist: VecDeque<f64> = VecDeque::with_capacity(HISTORY_LENGTH + 1);

                while !stop_c.load(Ordering::Relaxed) {
                    if paused_c.load(Ordering::Relaxed) {
                        thread::sleep(Duration::from_millis(200));
                        continue;
                    }

                    let mut snap = MonitorSnapshot::default();
                    snap.at = Local::now();
                    snap.cpu_name = cpu_brand.clone();
                    snap.cpu_cores = cpu_cores;

                    if want_cpu {
                        let cur_sys = sample_sys_times();
                        let di = cur_sys.0.saturating_sub(prev_sys.0);
                        let dk = cur_sys.1.saturating_sub(prev_sys.1);
                        let du = cur_sys.2.saturating_sub(prev_sys.2);
                        let total = dk + du;
                        snap.cpu_load = if total > 0 {
                            ((1.0 - (di as f64) / (total as f64)) * 100.0).clamp(0.0, 100.0)
                        } else {
                            0.0
                        };
                        prev_sys = cur_sys;
                        snap.cpu_ok = true;

                        if let Some(pkt) = sensor_client_try_fresh() {
                            no_pipe_ticks = 0;
                            if inproc_pawn.is_some() {
                                inproc_pawn = None;
                            }
                            if let Some(t) = pkt.temp {
                                snap.cpu_temp = t;
                                snap.cpu_temp_approx = false;
                            }
                            if let Some(c) = pkt.clock {
                                snap.cpu_clock = c;
                            }
                            if let Some(p) = pkt.power {
                                snap.cpu_power = p;
                            }
                            if let Some(v) = pkt.volt {
                                snap.cpu_voltage = v;
                            }
                            if let Some(f) = pkt.fan {
                                snap.cpu_fan = f;
                            }
                            snap.fan_unsupported = pkt.nofan;
                            snap.hardware_engine_ok = pkt.hwok;
                            snap.hardware_note = pkt.note;
                        } else {
                            no_pipe_ticks = no_pipe_ticks.saturating_add(1);
                            if no_pipe_ticks >= 1 && !inproc_pawn_tried {
                                inproc_pawn_tried = true;
                                inproc_pawn = crate::pawnio::PawnSensorEngine::try_init();
                            }
                            if let Some(ref mut engine) = inproc_pawn {
                                let ps = engine.sample();
                                if let Some(t) = ps.temp {
                                    snap.cpu_temp = t;
                                    snap.cpu_temp_approx = false;
                                }
                                if let Some(p) = ps.power {
                                    snap.cpu_power = p;
                                }
                                if let Some(v) = ps.volt {
                                    snap.cpu_voltage = v;
                                }
                                if let Some(f) = ps.fan {
                                    snap.cpu_fan = f;
                                }
                                snap.fan_unsupported = ps.nofan;
                                snap.hardware_engine_ok = ps.hwok;
                                if ps.hwok {
                                    snap.hardware_note = "PawnIO 内核传感器在线".to_string();
                                }
                            }
                        }

                        if !snap.cpu_clock.is_finite() {
                            if let Some(pct) = pdh_clock.as_ref().and_then(|p| p.sample()) {
                                if pct > 1.0 {
                                    snap.cpu_clock = nominal_mhz * pct / 100.0;
                                }
                            } else {
                                snap.cpu_clock = nominal_mhz;
                            }
                        }

                        if !snap.cpu_temp.is_finite() {
                            if last_thermal.map_or(true, |t| t.elapsed() >= Duration::from_secs(8)) {
                                last_thermal = Some(Instant::now());
                                cached_thermal = read_thermal_zone_celsius();
                            }
                            if let Some(c) = cached_thermal {
                                snap.cpu_temp = c;
                                snap.cpu_temp_approx = true;
                            }
                        }

                        push_hist(&mut cpu_hist, snap.cpu_load);
                        push_hist(&mut cpu_temp_hist, snap.cpu_temp);
                        push_hist(&mut cpu_clock_hist, snap.cpu_clock / 1000.0);
                        push_hist(&mut cpu_fan_hist, snap.cpu_fan);
                        push_hist(&mut cpu_power_hist, snap.cpu_power);
                        push_hist(&mut cpu_volt_hist, snap.cpu_voltage);
                    }

                    if want_gpu {
                        if let Some(ref nv) = nvml {
                            nv.sample(&mut snap);
                        } else {
                            sample_dxgi_gpu(&mut snap);
                            if let Some(load) = pdh_gpu_load.as_ref().and_then(|p| p.sample()) {
                                snap.gpu_load = load.clamp(0.0, 100.0);
                                snap.gpu_ok = true;
                            }
                        }
                        if snap.gpu_ok {
                            push_hist(&mut gpu_load_hist, snap.gpu_load);
                            push_hist(&mut gpu_temp_hist, snap.gpu_temp);
                            push_hist(&mut gpu_vram_hist, snap.gpu_vram_percent());
                            let fan_val = if snap.gpu_fan_pct.is_finite() {
                                snap.gpu_fan_pct
                            } else {
                                snap.gpu_fan_rpm
                            };
                            push_hist(&mut gpu_fan_hist, fan_val);
                            push_hist(&mut gpu_mem_load_hist, snap.gpu_mem_load);
                            push_hist(&mut gpu_power_hist, snap.gpu_power_w);
                            push_hist(&mut gpu_clock_hist, snap.gpu_clock_mhz);
                        }
                    }

                    if want_mem {
                        let mem = sample_memory_info();
                        snap.mem_used_mb = mem.used_mb;
                        snap.mem_avail_mb = mem.avail_mb;
                        snap.mem_total_mb = mem.total_mb;
                        snap.mem_commit_used_mb = mem.commit_used_mb;
                        snap.mem_commit_total_mb = mem.commit_total_mb;
                        snap.mem_ok = mem.total_mb > 0.0;
                        if snap.mem_ok {
                            push_hist(&mut mem_hist, snap.mem_percent());
                            push_hist(&mut mem_commit_hist, snap.mem_commit_percent());
                        }
                    }

                    if want_net {
                        let cur_mode = net_target_c.lock().clone();
                        let mode_changed = cur_mode != last_net_mode;
                        if mode_changed {
                            last_net_mode = cur_mode.clone();
                            down_hist.clear();
                            up_hist.clear();
                        }

                        let mut ifaces = sample_net_interfaces();
                        let dt = prev_net_at.elapsed().as_secs_f64().max(0.2);
                        let mut next_prev: HashMap<String, (u64, u64)> = HashMap::with_capacity(ifaces.len());
                        for iface in &mut ifaces {
                            if let Some(&(prx, ptx)) = prev_ifaces.get(&iface.alias) {
                                iface.down_bps = iface.rx_bytes.saturating_sub(prx) as f64 / dt;
                                iface.up_bps = iface.tx_bytes.saturating_sub(ptx) as f64 / dt;
                            }
                            next_prev.insert(iface.alias.clone(), (iface.rx_bytes, iface.tx_bytes));
                        }
                        prev_ifaces = next_prev;
                        prev_net_at = Instant::now();

                        let (disp_name, down, up, rx_tot, tx_tot) =
                            resolve_net_selection(&ifaces, &cur_mode, &mut last_auto_alias);

                        snap.net_ok = true;
                        snap.net_adapter_mode = cur_mode;
                        snap.net_adapter = disp_name;
                        snap.net_adapters = ifaces;
                        if mode_changed {
                            snap.net_down_bps = 0.0;
                            snap.net_up_bps = 0.0;
                        } else {
                            snap.net_down_bps = down;
                            snap.net_up_bps = up;
                        }
                        snap.net_rx_total_bytes = rx_tot;
                        snap.net_tx_total_bytes = tx_tot;

                        push_hist(&mut down_hist, snap.net_down_bps);
                        push_hist(&mut up_hist, snap.net_up_bps);
                    }

                    if want_disk {
                        if let Some(r) = pdh_disk_read.as_ref().and_then(|p| p.sample()) {
                            snap.disk_read_bps = r.max(0.0);
                        }
                        if let Some(w) = pdh_disk_write.as_ref().and_then(|p| p.sample()) {
                            snap.disk_write_bps = w.max(0.0);
                        }
                        if let Some(a) = pdh_disk_active.as_ref().and_then(|p| p.sample()) {
                            snap.disk_active_pct = a.clamp(0.0, 100.0);
                        }
                        if last_drives_at.map_or(true, |t| t.elapsed() >= Duration::from_secs(10)) {
                            last_drives_at = Some(Instant::now());
                            cached_drives = sample_fixed_drives();
                        }
                        snap.disk_drives = cached_drives.clone();
                        snap.disk_ok = snap.disk_read_bps.is_finite()
                            || snap.disk_write_bps.is_finite()
                            || snap.disk_active_pct.is_finite()
                            || !snap.disk_drives.is_empty();
                        if snap.disk_ok {
                            push_hist(&mut disk_read_hist, snap.disk_read_bps);
                            push_hist(&mut disk_write_hist, snap.disk_write_bps);
                            push_hist(&mut disk_active_hist, snap.disk_active_pct);
                        }
                    }

                    if want_sys {
                        sample_system_info(&mut snap);
                    }

                    snap.cpu_history = cpu_hist.iter().copied().collect();
                    snap.cpu_temp_history = cpu_temp_hist.iter().copied().collect();
                    snap.cpu_clock_history = cpu_clock_hist.iter().copied().collect();
                    snap.cpu_fan_history = cpu_fan_hist.iter().copied().collect();
                    snap.cpu_power_history = cpu_power_hist.iter().copied().collect();
                    snap.cpu_voltage_history = cpu_volt_hist.iter().copied().collect();
                    snap.gpu_load_history = gpu_load_hist.iter().copied().collect();
                    snap.gpu_temp_history = gpu_temp_hist.iter().copied().collect();
                    snap.gpu_vram_history = gpu_vram_hist.iter().copied().collect();
                    snap.gpu_fan_history = gpu_fan_hist.iter().copied().collect();
                    snap.gpu_mem_load_history = gpu_mem_load_hist.iter().copied().collect();
                    snap.gpu_power_history = gpu_power_hist.iter().copied().collect();
                    snap.gpu_clock_history = gpu_clock_hist.iter().copied().collect();
                    snap.mem_history = mem_hist.iter().copied().collect();
                    snap.mem_commit_history = mem_commit_hist.iter().copied().collect();
                    snap.net_down_history = down_hist.iter().copied().collect();
                    snap.net_up_history = up_hist.iter().copied().collect();
                    snap.disk_read_history = disk_read_hist.iter().copied().collect();
                    snap.disk_write_history = disk_write_hist.iter().copied().collect();
                    snap.disk_active_history = disk_active_hist.iter().copied().collect();

                    *latest_c.lock() = snap;

                    for _ in 0..5 {
                        if stop_c.load(Ordering::Relaxed) {
                            break;
                        }
                        thread::sleep(Duration::from_millis(200));
                    }
                }
            });

        Self {
            modules: enabled_modules,
            net_target,
            stop,
            paused,
            latest,
        }
    }

    pub fn modules(&self) -> &[String] {
        &self.modules
    }

    pub fn set_net_adapter(&self, adapter: &str) {
        let norm = if adapter.trim().is_empty() {
            "auto".to_string()
        } else {
            adapter.trim().to_string()
        };
        *self.net_target.lock() = norm;
    }

    pub fn set_paused(&self, p: bool) {
        self.paused.store(p, Ordering::SeqCst);
    }

    pub fn snapshot(&self) -> MonitorSnapshot {
        self.latest.lock().clone()
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

impl Drop for MonitorHost {
    fn drop(&mut self) {
        self.stop();
    }
}

fn push_hist(q: &mut VecDeque<f64>, val: f64) {
    if q.len() >= HISTORY_LENGTH {
        q.pop_front();
    }
    q.push_back(if val.is_finite() { val } else { 0.0 });
}

fn sample_sys_times() -> (u64, u64, u64) {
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

struct MemorySampleInfo {
    used_mb: f64,
    avail_mb: f64,
    total_mb: f64,
    commit_used_mb: f64,
    commit_total_mb: f64,
}

fn sample_memory_info() -> MemorySampleInfo {
    unsafe {
        let mut ms = MEMORYSTATUSEX {
            dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
            ..Default::default()
        };
        if GlobalMemoryStatusEx(&mut ms).is_ok() {
            let mb = 1024.0 * 1024.0;
            let total_mb = (ms.ullTotalPhys as f64) / mb;
            let avail_mb = (ms.ullAvailPhys as f64) / mb;
            let commit_total_mb = (ms.ullTotalPageFile as f64) / mb;
            let commit_avail_mb = (ms.ullAvailPageFile as f64) / mb;
            MemorySampleInfo {
                used_mb: (total_mb - avail_mb).max(0.0),
                avail_mb: avail_mb.max(0.0),
                total_mb,
                commit_used_mb: (commit_total_mb - commit_avail_mb).max(0.0),
                commit_total_mb,
            }
        } else {
            MemorySampleInfo {
                used_mb: 0.0,
                avail_mb: 0.0,
                total_mb: 0.0,
                commit_used_mb: 0.0,
                commit_total_mb: 0.0,
            }
        }
    }
}

fn sample_fixed_drives() -> Vec<DriveUsageInfo> {
    let sys_letter = std::env::var("SystemDrive")
        .ok()
        .and_then(|s| s.chars().next())
        .map(|c| c.to_ascii_uppercase())
        .unwrap_or('C');

    let mut out = Vec::new();
    unsafe {
        let mut buf = vec![0u16; 512];
        let len = GetLogicalDriveStringsW(Some(&mut buf));
        if len == 0 {
            return out;
        }
        let slice = &buf[..(len as usize).min(buf.len())];
        for part in slice.split(|&w| w == 0) {
            if part.is_empty() {
                continue;
            }
            let root = String::from_utf16_lossy(part);
            let wroot = to_wide(&root);
            // DRIVE_FIXED == 3
            if GetDriveTypeW(PCWSTR(wroot.as_ptr())) != 3 {
                continue;
            }
            let mut free_avail = 0u64;
            let mut total_bytes = 0u64;
            let mut total_free = 0u64;
            if GetDiskFreeSpaceExW(
                PCWSTR(wroot.as_ptr()),
                Some(&mut free_avail),
                Some(&mut total_bytes),
                Some(&mut total_free),
            )
            .is_ok()
                && total_bytes > 0
            {
                let gb = 1024.0 * 1024.0 * 1024.0;
                let tot = (total_bytes as f64) / gb;
                let free = (total_free as f64) / gb;
                let letter_char = root.chars().next().unwrap_or('C').to_ascii_uppercase();
                let letter = format!("{}:", letter_char);
                out.push(DriveUsageInfo {
                    letter,
                    used_gb: (tot - free).max(0.0),
                    total_gb: tot,
                    is_system: letter_char == sys_letter,
                });
            }
        }
    }
    out
}

fn sample_system_info(snap: &mut MonitorSnapshot) {
    unsafe {
        snap.sys_uptime_sec = GetTickCount64() / 1000;
        let mut sps = SYSTEM_POWER_STATUS::default();
        if GetSystemPowerStatus(&mut sps).is_ok() {
            snap.battery_ac_online = sps.ACLineStatus == 1;
            snap.battery_present = (sps.BatteryFlag & 128) == 0 && sps.BatteryFlag != 255;
            snap.battery_charging = (sps.BatteryFlag & 8) != 0;
            if snap.battery_present && sps.BatteryLifePercent <= 100 {
                snap.battery_pct = sps.BatteryLifePercent as f64;
            }
            if snap.battery_present && sps.BatteryLifeTime != u32::MAX {
                snap.battery_life_sec = Some(sps.BatteryLifeTime);
            }
        }
        let mut pi = PERFORMANCE_INFORMATION {
            cb: std::mem::size_of::<PERFORMANCE_INFORMATION>() as u32,
            ..Default::default()
        };
        if GetPerformanceInfo(&mut pi, pi.cb).is_ok() {
            snap.sys_processes = pi.ProcessCount;
            snap.sys_threads = pi.ThreadCount;
            snap.sys_handles = pi.HandleCount;
        }
        snap.sys_ok = true;
    }
}

/// Evaluates whether `metric_id` has valid live data in `snap` and formats a short preview string.
pub fn preview_metric_value(snap: &MonitorSnapshot, metric_id: &str) -> (bool, String) {
    use do_core::i18n::{self, tr};
    match metric_id {
        "clock_time" => (true, snap.at.format("%H:%M:%S").to_string()),
        "clock_date" => {
            let dt = if i18n::is_en() {
                snap.at.format("%m/%d %a").to_string()
            } else {
                format!(
                    "{}月{}日 {}",
                    chrono::Datelike::month(&snap.at),
                    chrono::Datelike::day(&snap.at),
                    crate::lunar::weekday_xingqi(snap.at.date_naive())
                )
            };
            (true, dt)
        }
        "clock_lunar" => {
            let l = crate::lunar::get(snap.at.date_naive());
            (true, l.text)
        }
        "cpu_load" => (snap.cpu_ok, format!("{:.0}%", snap.cpu_load)),
        "cpu_temp" => (
            snap.cpu_temp.is_finite() && snap.cpu_temp > 0.0,
            fmt_temp(snap.cpu_temp, snap.cpu_temp_approx),
        ),
        "cpu_clock" => {
            let ghz = if snap.cpu_clock.is_finite() { snap.cpu_clock / 1000.0 } else { f64::NAN };
            (ghz.is_finite(), fmt_with_unit(ghz, " GHz"))
        }
        "cpu_fan" => (
            snap.cpu_fan.is_finite() && snap.cpu_fan > 0.0,
            fmt_fan(snap.cpu_fan, snap.fan_unsupported),
        ),
        "cpu_power" => (snap.cpu_power.is_finite(), fmt_with_unit(snap.cpu_power, " W")),
        "cpu_voltage" => {
            let ok = snap.cpu_voltage.is_finite();
            let txt = if ok { format!("{:.2} V", snap.cpu_voltage) } else { "—".to_string() };
            (ok, txt)
        }
        "cpu_cores" => (
            snap.cpu_cores > 0,
            format!("{} {}", snap.cpu_cores, tr("线程", "threads")),
        ),
        "gpu_temp" => (
            snap.gpu_temp.is_finite() && snap.gpu_temp > 0.0,
            fmt_temp(snap.gpu_temp, false),
        ),
        "gpu_load" => (snap.gpu_load.is_finite(), fmt_with_unit(snap.gpu_load, "%")),
        "gpu_vram" => {
            let ok = snap.gpu_mem_total_mb.is_finite() && snap.gpu_mem_total_mb > 0.0;
            let txt = if ok {
                let used = if snap.gpu_mem_used_mb.is_finite() { snap.gpu_mem_used_mb / 1024.0 } else { 0.0 };
                format!("{:.1}/{:.1} GB", used, snap.gpu_mem_total_mb / 1024.0)
            } else {
                "—".to_string()
            };
            (ok, txt)
        }
        "gpu_fan" => {
            if snap.gpu_fan_pct.is_finite() {
                (true, format!("{:.0}%", snap.gpu_fan_pct))
            } else if snap.gpu_fan_rpm.is_finite() {
                (true, format!("{:.0} RPM", snap.gpu_fan_rpm))
            } else {
                (false, "—".to_string())
            }
        }
        "gpu_mem_load" => (snap.gpu_mem_load.is_finite(), fmt_with_unit(snap.gpu_mem_load, "%")),
        "gpu_power" => (snap.gpu_power_w.is_finite(), fmt_with_unit(snap.gpu_power_w, " W")),
        "gpu_clock" => (
            snap.gpu_clock_mhz.is_finite(),
            if snap.gpu_clock_mhz.is_finite() {
                format!("{:.0} MHz", snap.gpu_clock_mhz)
            } else {
                "—".to_string()
            },
        ),
        "mem_phys" => (
            snap.mem_ok && snap.mem_total_mb > 0.0,
            if snap.mem_total_mb > 0.0 {
                format!("{:.1}/{:.1} GB ({:.0}%)", snap.mem_used_mb / 1024.0, snap.mem_total_mb / 1024.0, snap.mem_percent())
            } else {
                "—".to_string()
            },
        ),
        "mem_avail" => (
            snap.mem_ok && snap.mem_total_mb > 0.0,
            format!("{:.1} GB", snap.mem_avail_mb / 1024.0),
        ),
        "mem_commit" => (
            snap.mem_ok && snap.mem_commit_total_mb > 0.0,
            if snap.mem_commit_total_mb > 0.0 {
                format!("{:.1}/{:.1} GB ({:.0}%)", snap.mem_commit_used_mb / 1024.0, snap.mem_commit_total_mb / 1024.0, snap.mem_commit_percent())
            } else {
                "—".to_string()
            },
        ),
        "net_speed" => (
            snap.net_ok,
            format!("↓ {}  ↑ {}", fmt_net_rate(snap.net_down_bps), fmt_net_rate(snap.net_up_bps)),
        ),
        "net_down" => (snap.net_ok, fmt_net_rate(snap.net_down_bps)),
        "net_up" => (snap.net_ok, fmt_net_rate(snap.net_up_bps)),
        "net_adapter" => (
            !snap.net_adapter.is_empty(),
            if snap.net_adapter.is_empty() { "—".to_string() } else { snap.net_adapter.clone() },
        ),
        "net_traffic" => (
            snap.net_ok,
            format!(
                "↓ {} / ↑ {}",
                fmt_bytes_total(snap.net_rx_total_bytes),
                fmt_bytes_total(snap.net_tx_total_bytes)
            ),
        ),
        "disk_io" => {
            let ok = snap.disk_read_bps.is_finite() || snap.disk_write_bps.is_finite();
            let txt = if ok {
                format!(
                    "{}{} / {}{}",
                    tr("读 ", "R "),
                    fmt_net_rate(if snap.disk_read_bps.is_finite() { snap.disk_read_bps } else { 0.0 }),
                    tr("写 ", "W "),
                    fmt_net_rate(if snap.disk_write_bps.is_finite() { snap.disk_write_bps } else { 0.0 })
                )
            } else {
                "—".to_string()
            };
            (ok, txt)
        }
        "disk_active" => (
            snap.disk_active_pct.is_finite(),
            fmt_with_unit(snap.disk_active_pct, "%"),
        ),
        "disk_sys" => {
            if let Some(d) = snap.system_drive() {
                (true, format!("{} {:.0}/{:.0} GB ({:.0}%)", d.letter, d.used_gb, d.total_gb, d.percent()))
            } else {
                (false, "—".to_string())
            }
        }
        "disk_all" => {
            if snap.disk_drives.is_empty() {
                (false, "—".to_string())
            } else {
                let s: Vec<String> = snap
                    .disk_drives
                    .iter()
                    .take(4)
                    .map(|d| format!("{} {:.0}%", d.letter, d.percent()))
                    .collect();
                (true, s.join("  "))
            }
        }
        "sys_battery" => {
            if !snap.sys_ok {
                (false, "—".to_string())
            } else if !snap.battery_present {
                (true, tr("交流供电（无电池）", "AC Power (No Battery)").to_string())
            } else if snap.battery_pct.is_finite() {
                let st = if snap.battery_charging {
                    tr("充电中", "Charging")
                } else if snap.battery_ac_online {
                    tr("已接电源", "Plugged")
                } else {
                    tr("电池", "Battery")
                };
                (true, format!("{:.0}% · {}", snap.battery_pct, st))
            } else {
                (false, "—".to_string())
            }
        }
        "sys_uptime" => (snap.sys_ok, fmt_uptime(snap.sys_uptime_sec)),
        "sys_procs" => (
            snap.sys_ok && snap.sys_processes > 0,
            format!(
                "{}P / {}T / {}H",
                snap.sys_processes, snap.sys_threads, snap.sys_handles
            ),
        ),
        _ => (false, "—".to_string()),
    }
}

fn is_virtual_or_filter_name(alias: &str, desc: &str) -> (bool, bool) {
    let a = alias.to_ascii_lowercase();
    let d = desc.to_ascii_lowercase();
    let is_filter = a.contains("wfp")
        || a.contains("lightweight filter")
        || a.contains("qos packet scheduler")
        || d.contains("wfp")
        || d.contains("lightweight filter")
        || d.contains("qos packet scheduler")
        || d.contains("npcap");
    let is_virtual = a.contains("vethernet")
        || a.contains("vmware")
        || a.contains("virtualbox")
        || a.contains("hyper-v")
        || d.contains("virtual")
        || d.contains("vmware")
        || d.contains("hyper-v")
        || d.contains("tap-windows")
        || d.contains("wintun")
        || d.contains("wireguard")
        || d.contains("tailscale")
        || d.contains("zerotier")
        || d.contains("loopback");
    (is_filter, is_virtual)
}

fn utf16_z(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end]).trim().to_string()
}

pub fn sample_net_interfaces() -> Vec<NetAdapterInfo> {
    unsafe {
        let mut table: *mut MIB_IF_TABLE2 = std::ptr::null_mut();
        if GetIfTable2(&mut table).is_err() || table.is_null() {
            return Vec::new();
        }
        let count = (*table).NumEntries as usize;
        let rows = std::slice::from_raw_parts((*table).Table.as_ptr(), count);
        let mut list = Vec::new();
        let mut fallback = Vec::new();

        for row in rows {
            if row.Type == 24 {
                continue; // Skip loopback
            }
            let is_hw = (row.InterfaceAndOperStatusFlags._bitfield & 0x01) != 0;
            let is_filter_flag = (row.InterfaceAndOperStatusFlags._bitfield & 0x02) != 0;
            let alias = utf16_z(&row.Alias);
            let description = utf16_z(&row.Description);
            if alias.is_empty() {
                continue;
            }
            let (is_filter_name, is_virtual_name) = is_virtual_or_filter_name(&alias, &description);
            if is_filter_flag || is_filter_name {
                continue;
            }
            let info = NetAdapterInfo {
                alias,
                description,
                is_up: row.OperStatus == IfOperStatusUp,
                is_hardware: is_hw && !is_virtual_name,
                is_wireless: row.Type == 71,
                is_tunnel: row.Type == 131 || is_virtual_name,
                rx_bytes: row.InOctets,
                tx_bytes: row.OutOctets,
                down_bps: 0.0,
                up_bps: 0.0,
            };
            if is_hw {
                list.push(info);
            } else if info.is_up {
                fallback.push(info);
            }
        }
        FreeMibTable(table as *const _);

        let mut out = if list.is_empty() { fallback } else { list };
        // Deduplicate by alias, preferring up + higher traffic
        out.sort_by(|a, b| {
            b.is_up
                .cmp(&a.is_up)
                .then_with(|| b.is_hardware.cmp(&a.is_hardware))
                .then_with(|| (b.rx_bytes + b.tx_bytes).cmp(&(a.rx_bytes + a.tx_bytes)))
                .then_with(|| a.alias.cmp(&b.alias))
        });
        out.dedup_by(|a, b| a.alias.eq_ignore_ascii_case(&b.alias));
        out
    }
}

fn resolve_net_selection(
    ifaces: &[NetAdapterInfo],
    mode: &str,
    last_auto_alias: &mut String,
) -> (String, f64, f64, u64, u64) {
    use do_core::i18n::tr;
    if mode.eq_ignore_ascii_case("all") {
        let mut down = 0.0;
        let mut up = 0.0;
        let mut rx = 0u64;
        let mut tx = 0u64;
        for a in ifaces.iter().filter(|a| a.is_up && a.is_hardware && !a.is_tunnel) {
            down += a.down_bps;
            up += a.up_bps;
            rx = rx.saturating_add(a.rx_bytes);
            tx = tx.saturating_add(a.tx_bytes);
        }
        if rx == 0 && tx == 0 {
            for a in ifaces.iter().filter(|a| a.is_up) {
                down += a.down_bps;
                up += a.up_bps;
                rx = rx.saturating_add(a.rx_bytes);
                tx = tx.saturating_add(a.tx_bytes);
            }
        }
        return (
            tr("全部物理网卡", "All Adapters").to_string(),
            down,
            up,
            rx,
            tx,
        );
    }

    if !mode.eq_ignore_ascii_case("auto") && !mode.is_empty() {
        if let Some(a) = ifaces.iter().find(|a| a.alias == mode) {
            return (a.alias.clone(), a.down_bps, a.up_bps, a.rx_bytes, a.tx_bytes);
        }
    }

    // Smart auto-selection:
    // 1. Online physical (non-tunnel) adapter with live throughput (> 128 B/s)
    // 2. Keep previous auto adapter if still online & physical & no other physical adapter has clear higher traffic
    // 3. Online physical adapter with highest total bytes
    // 4. Fallback to any online adapter
    let up_ifaces: Vec<&NetAdapterInfo> = ifaces.iter().filter(|a| a.is_up).collect();
    if up_ifaces.is_empty() {
        if let Some(first) = ifaces.first() {
            *last_auto_alias = first.alias.clone();
            return (first.alias.clone(), 0.0, 0.0, first.rx_bytes, first.tx_bytes);
        }
        return (String::new(), 0.0, 0.0, 0, 0);
    }

    let phys_up: Vec<&NetAdapterInfo> = up_ifaces
        .iter()
        .copied()
        .filter(|a| a.is_hardware && !a.is_tunnel)
        .collect();
    let pool = if !phys_up.is_empty() { phys_up } else { up_ifaces };

    let active_best = pool
        .iter()
        .copied()
        .filter(|a| (a.down_bps + a.up_bps) > 128.0)
        .max_by(|a, b| {
            (a.down_bps + a.up_bps)
                .partial_cmp(&(b.down_bps + b.up_bps))
                .unwrap_or(std::cmp::Ordering::Equal)
        });

    let picked = if let Some(best) = active_best {
        // Hysteresis: keep current adapter if it also has meaningful traffic (> 25% of best)
        if let Some(cur) = pool.iter().copied().find(|a| a.alias == *last_auto_alias) {
            let cur_rate = cur.down_bps + cur.up_bps;
            let best_rate = best.down_bps + best.up_bps;
            if cur_rate > 128.0 && cur_rate * 2.0 >= best_rate {
                cur
            } else {
                best
            }
        } else {
            best
        }
    } else if let Some(cur) = pool.iter().copied().find(|a| a.alias == *last_auto_alias) {
        cur
    } else {
        pool.iter()
            .copied()
            .max_by_key(|a| a.rx_bytes.saturating_add(a.tx_bytes))
            .unwrap_or(pool[0])
    };

    *last_auto_alias = picked.alias.clone();
    (
        picked.alias.clone(),
        picked.down_bps,
        picked.up_bps,
        picked.rx_bytes,
        picked.tx_bytes,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_wfp_and_qos_filter_layers() {
        let (is_filter, _) = is_virtual_or_filter_name(
            "以太网 3-WFP Native MAC Layer LightWeight Filter-0000",
            "WFP Native MAC Layer LightWeight Filter",
        );
        assert!(is_filter);

        let (is_filter2, is_virt2) = is_virtual_or_filter_name(
            "以太网",
            "Realtek Gaming 2.5GbE Family Controller",
        );
        assert!(!is_filter2);
        assert!(!is_virt2);
    }

    #[test]
    fn smart_auto_prefers_active_physical_adapter() {
        let ifaces = vec![
            NetAdapterInfo {
                alias: "ZeroTier".to_string(),
                description: "ZeroTier Virtual Port".to_string(),
                is_up: true,
                is_hardware: false,
                is_wireless: false,
                is_tunnel: true,
                rx_bytes: 1_000_000,
                tx_bytes: 1_000_000,
                down_bps: 5000.0,
                up_bps: 5000.0,
            },
            NetAdapterInfo {
                alias: "以太网".to_string(),
                description: "Realtek PCIe GbE".to_string(),
                is_up: true,
                is_hardware: true,
                is_wireless: false,
                is_tunnel: false,
                rx_bytes: 500_000,
                tx_bytes: 200_000,
                down_bps: 2048.0,
                up_bps: 512.0,
            },
        ];
        let mut last = String::new();
        let (name, down, _, _, _) = resolve_net_selection(&ifaces, "auto", &mut last);
        assert_eq!(name, "以太网");
        assert!((down - 2048.0).abs() < 0.1);
    }
}
