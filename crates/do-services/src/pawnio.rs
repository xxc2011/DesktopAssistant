//! Native Rust client for the PawnIO signed kernel driver (`PawnIOLib.dll`).
//!
//! Embeds only the minimal signed `.bin` modules (~30 KB total) for AMD Ryzen
//! (Family 17h/19h+), Intel MSR, and Motherboard SuperIO (Nuvoton / ITE)
//! so `DesktopAssistant.exe --sensor-host` reads CPU temperature, package
//! power, voltage, and CPU fan RPM without any .NET/CLR dependency.

use std::ffi::{c_char, c_void, CString};
use std::path::PathBuf;
use std::time::Instant;

use libloading::Library;

type Handle = *mut c_void;
type HResult = i32;

type FnPawnioOpen = unsafe extern "system" fn(*mut Handle) -> HResult;
type FnPawnioLoad = unsafe extern "system" fn(Handle, *const u8, usize) -> HResult;
type FnPawnioExecute = unsafe extern "system" fn(
    Handle,
    *const c_char,
    *const u64,
    usize,
    *mut u64,
    usize,
    *mut usize,
) -> HResult;
type FnPawnioClose = unsafe extern "system" fn(Handle) -> HResult;

struct PawnIoApi {
    _lib: Library,
    open: FnPawnioOpen,
    load: FnPawnioLoad,
    execute: FnPawnioExecute,
    close: FnPawnioClose,
}

unsafe impl Send for PawnIoApi {}
unsafe impl Sync for PawnIoApi {}

impl PawnIoApi {
    fn try_load() -> Option<Self> {
        let mut candidates: Vec<PathBuf> = Vec::new();
        if let Ok(exe) = std::env::current_exe() {
            if let Some(dir) = exe.parent() {
                candidates.push(dir.join("PawnIOLib.dll"));
            }
        }
        candidates.push(PathBuf::from(r"C:\Program Files\PawnIO\PawnIOLib.dll"));
        if let Ok(pf) = std::env::var("ProgramFiles") {
            candidates.push(PathBuf::from(pf).join("PawnIO").join("PawnIOLib.dll"));
        }
        candidates.push(PathBuf::from("PawnIOLib.dll"));

        for path in candidates {
            if path.is_absolute() && !path.exists() {
                continue;
            }
            unsafe {
                if let Ok(lib) = Library::new(&path) {
                    let open = lib.get::<FnPawnioOpen>(b"pawnio_open\0").ok().map(|s| *s);
                    let load = lib.get::<FnPawnioLoad>(b"pawnio_load\0").ok().map(|s| *s);
                    let execute = lib
                        .get::<FnPawnioExecute>(b"pawnio_execute\0")
                        .ok()
                        .map(|s| *s);
                    let close = lib.get::<FnPawnioClose>(b"pawnio_close\0").ok().map(|s| *s);
                    if let (Some(open), Some(load), Some(execute), Some(close)) =
                        (open, load, execute, close)
                    {
                        return Some(Self {
                            _lib: lib,
                            open,
                            load,
                            execute,
                            close,
                        });
                    }
                }
            }
        }
        None
    }

    fn open_with_blob(&self, blob: &[u8]) -> Option<Handle> {
        if blob.is_empty() {
            return None;
        }
        unsafe {
            let mut h: Handle = std::ptr::null_mut();
            if (self.open)(&mut h) < 0 || h.is_null() {
                return None;
            }
            if (self.load)(h, blob.as_ptr(), blob.len()) < 0 {
                let _ = (self.close)(h);
                return None;
            }
            Some(h)
        }
    }

    fn exec(&self, h: Handle, name: &str, input: &[u64], out_len: usize) -> Option<Vec<u64>> {
        let cname = CString::new(name).ok()?;
        let mut out = vec![0u64; out_len.max(1)];
        let mut ret = 0usize;
        let hr = unsafe {
            (self.execute)(
                h,
                cname.as_ptr(),
                if input.is_empty() {
                    std::ptr::null()
                } else {
                    input.as_ptr()
                },
                input.len(),
                out.as_mut_ptr(),
                out_len,
                &mut ret,
            )
        };
        if hr >= 0 {
            out.truncate(ret);
            Some(out)
        } else {
            None
        }
    }

    fn close_handle(&self, h: Handle) {
        if !h.is_null() {
            unsafe {
                let _ = (self.close)(h);
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CpuBackendKind {
    AmdRyzen,
    Intel,
    None,
}

#[derive(Clone, Copy)]
enum SuperIoKind {
    Nuvoton { addr_port: u64, data_port: u64 },
    Ite { addr_port: u64, data_port: u64 },
}

pub struct PawnSample {
    pub temp: Option<f64>,
    pub power: Option<f64>,
    pub volt: Option<f64>,
    pub fan: Option<f64>,
    pub nofan: bool,
    pub hwok: bool,
}

pub struct PawnSensorEngine {
    api: PawnIoApi,
    cpu_handle: Handle,
    cpu_kind: CpuBackendKind,
    energy_unit: f64,
    tj_max: f64,
    prev_energy: Option<(u32, Instant)>,
    lpc_handle: Handle,
    superio: Option<SuperIoKind>,
    last_fan_at: Option<Instant>,
    cached_fan: Option<f64>,
}

unsafe impl Send for PawnSensorEngine {}

impl Drop for PawnSensorEngine {
    fn drop(&mut self) {
        self.api.close_handle(self.cpu_handle);
        self.api.close_handle(self.lpc_handle);
    }
}

fn detect_cpu_vendor() -> CpuBackendKind {
    #[cfg(target_arch = "x86_64")]
    {
        let r = unsafe { std::arch::x86_64::__cpuid(0) };
        let mut bytes = [0u8; 12];
        bytes[0..4].copy_from_slice(&r.ebx.to_le_bytes());
        bytes[4..8].copy_from_slice(&r.edx.to_le_bytes());
        bytes[8..12].copy_from_slice(&r.ecx.to_le_bytes());
        if &bytes == b"AuthenticAMD" {
            return CpuBackendKind::AmdRyzen;
        }
        if &bytes == b"GenuineIntel" {
            return CpuBackendKind::Intel;
        }
    }
    CpuBackendKind::None
}

impl PawnSensorEngine {
    pub fn try_init() -> Option<Self> {
        let api = PawnIoApi::try_load()?;
        let vendor = detect_cpu_vendor();

        let mut cpu_handle = std::ptr::null_mut();
        let mut cpu_kind = CpuBackendKind::None;
        let mut energy_unit = 0.0;
        let mut tj_max = 100.0;

        match vendor {
            CpuBackendKind::AmdRyzen => {
                if let Some(h) = api.open_with_blob(do_core::res_pack::load_bytes(
                    do_core::res_pack::ID_PAWNIO_AMD_FAMILY17,
                )) {
                    cpu_handle = h;
                    cpu_kind = CpuBackendKind::AmdRyzen;
                    if let Some(out) = api.exec(h, "ioctl_read_msr", &[0xC001_0299], 1) {
                        if let Some(&val) = out.first() {
                            let esu = ((val >> 8) & 0x1F) as i32;
                            energy_unit = 0.5_f64.powi(esu);
                        }
                    }
                }
            }
            CpuBackendKind::Intel => {
                if let Some(h) = api.open_with_blob(do_core::res_pack::load_bytes(
                    do_core::res_pack::ID_PAWNIO_INTEL_MSR,
                )) {
                    cpu_handle = h;
                    cpu_kind = CpuBackendKind::Intel;
                    if let Some(out) = api.exec(h, "ioctl_read_msr", &[0x1A2], 1) {
                        if let Some(&val) = out.first() {
                            let tj = ((val >> 16) & 0xFF) as f64;
                            if (60.0..=125.0).contains(&tj) {
                                tj_max = tj;
                            }
                        }
                    }
                    if let Some(out) = api.exec(h, "ioctl_read_msr", &[0x606], 1) {
                        if let Some(&val) = out.first() {
                            let esu = ((val >> 8) & 0x1F) as i32;
                            energy_unit = 0.5_f64.powi(esu);
                        }
                    }
                }
            }
            CpuBackendKind::None => {}
        }

        let mut lpc_handle = std::ptr::null_mut();
        let mut superio = None;
        if let Some(h) = api.open_with_blob(do_core::res_pack::load_bytes(
            do_core::res_pack::ID_PAWNIO_LPC_IO,
        )) {
            lpc_handle = h;
            superio = Self::probe_superio(&api, h);
        }

        if cpu_handle.is_null() && superio.is_none() {
            api.close_handle(lpc_handle);
            return None;
        }

        Some(Self {
            api,
            cpu_handle,
            cpu_kind,
            energy_unit,
            tj_max,
            prev_energy: None,
            lpc_handle,
            superio,
            last_fan_at: None,
            cached_fan: None,
        })
    }

    fn probe_superio(api: &PawnIoApi, h: Handle) -> Option<SuperIoKind> {
        for (slot, port) in [(0u64, 0x2Eu64), (1u64, 0x4Eu64)] {
            if api.exec(h, "ioctl_select_slot", &[slot], 1).is_none() {
                continue;
            }
            // Try Nuvoton / Winbond unlock (0x87, 0x87)
            let _ = api.exec(h, "ioctl_pio_outb", &[port, 0x87], 0);
            let _ = api.exec(h, "ioctl_pio_outb", &[port, 0x87], 0);
            if api.exec(h, "ioctl_find_bars", &[], 4).is_some() {
                let id_h = api
                    .exec(h, "ioctl_superio_inb", &[0x20], 1)
                    .and_then(|v| v.first().copied())
                    .unwrap_or(0xFF) as u16;
                let id_l = api
                    .exec(h, "ioctl_superio_inb", &[0x21], 1)
                    .and_then(|v| v.first().copied())
                    .unwrap_or(0xFF) as u16;
                let chip_id = (id_h << 8) | id_l;
                if chip_id != 0xFFFF
                    && chip_id != 0x0000
                    && matches!(
                        id_h,
                        0xC5 | 0xC8 | 0xC9 | 0xD1 | 0xD3 | 0xD4 | 0xD5 | 0xD8 | 0x52 | 0x88
                            | 0xA0 | 0xB4 | 0xC1 | 0xC3
                    )
                {
                    let _ = api.exec(h, "ioctl_superio_outb", &[0x07, 0x0B], 0);
                    let hi = api
                        .exec(h, "ioctl_superio_inb", &[0x60], 1)
                        .and_then(|v| v.first().copied())
                        .unwrap_or(0);
                    let lo = api
                        .exec(h, "ioctl_superio_inb", &[0x61], 1)
                        .and_then(|v| v.first().copied())
                        .unwrap_or(0);
                    let _ = api.exec(h, "ioctl_pio_outb", &[port, 0xAA], 0);
                    let base = ((hi << 8) | lo) & 0xFFF8;
                    if base != 0 {
                        return Some(SuperIoKind::Nuvoton {
                            addr_port: base + 5,
                            data_port: base + 6,
                        });
                    }
                } else {
                    let _ = api.exec(h, "ioctl_pio_outb", &[port, 0xAA], 0);
                }
            }

            // Try ITE unlock (0x87, 0x01, 0x55, 0x55/0xAA)
            let last = if port == 0x2E { 0x55 } else { 0xAA };
            let _ = api.exec(h, "ioctl_pio_outb", &[port, 0x87], 0);
            let _ = api.exec(h, "ioctl_pio_outb", &[port, 0x01], 0);
            let _ = api.exec(h, "ioctl_pio_outb", &[port, 0x55], 0);
            let _ = api.exec(h, "ioctl_pio_outb", &[port, last], 0);
            if api.exec(h, "ioctl_find_bars", &[], 4).is_some() {
                let id_h = api
                    .exec(h, "ioctl_superio_inb", &[0x20], 1)
                    .and_then(|v| v.first().copied())
                    .unwrap_or(0xFF) as u16;
                let id_l = api
                    .exec(h, "ioctl_superio_inb", &[0x21], 1)
                    .and_then(|v| v.first().copied())
                    .unwrap_or(0xFF) as u16;
                let chip_id = (id_h << 8) | id_l;
                if chip_id != 0xFFFF && chip_id != 0x0000 && matches!(id_h, 0x86 | 0x87) {
                    let _ = api.exec(h, "ioctl_superio_outb", &[0x07, 0x04], 0);
                    let hi = api
                        .exec(h, "ioctl_superio_inb", &[0x60], 1)
                        .and_then(|v| v.first().copied())
                        .unwrap_or(0);
                    let lo = api
                        .exec(h, "ioctl_superio_inb", &[0x61], 1)
                        .and_then(|v| v.first().copied())
                        .unwrap_or(0);
                    let _ = api.exec(h, "ioctl_superio_outb", &[0x02, 0x02], 0);
                    let base = ((hi << 8) | lo) & 0xFFF8;
                    if base != 0 {
                        return Some(SuperIoKind::Ite {
                            addr_port: base + 5,
                            data_port: base + 6,
                        });
                    }
                } else {
                    let _ = api.exec(h, "ioctl_superio_outb", &[0x02, 0x02], 0);
                }
            }
        }
        None
    }

    fn pio_inb(&self, port: u64) -> Option<u8> {
        self.api
            .exec(self.lpc_handle, "ioctl_pio_inb", &[port], 1)
            .and_then(|v| v.first().copied())
            .map(|b| (b & 0xFF) as u8)
    }

    fn pio_outb(&self, port: u64, val: u64) {
        let _ = self.api.exec(self.lpc_handle, "ioctl_pio_outb", &[port, val], 0);
    }

    fn read_nuvoton_reg(&self, addr_port: u64, data_port: u64, bank: u8, reg: u8) -> Option<u8> {
        self.pio_outb(addr_port, 0x4E);
        self.pio_outb(data_port, bank as u64);
        self.pio_outb(addr_port, reg as u64);
        self.pio_inb(data_port)
    }

    fn read_ite_reg(&self, addr_port: u64, data_port: u64, reg: u8) -> Option<u8> {
        self.pio_outb(addr_port, reg as u64);
        self.pio_inb(data_port)
    }

    fn sample_fan(&mut self) -> Option<f64> {
        let sio = self.superio?;
        if let Some(last) = self.last_fan_at {
            if last.elapsed().as_secs_f64() < 3.0 {
                return self.cached_fan;
            }
        }
        self.last_fan_at = Some(Instant::now());

        let rpm = match sio {
            SuperIoKind::Nuvoton { addr_port, data_port } => {
                let mut found = None;
                for i in 0..6u8 {
                    let hi = self.read_nuvoton_reg(addr_port, data_port, 4, 0xC0 + i * 2);
                    let lo = self.read_nuvoton_reg(addr_port, data_port, 4, 0xC1 + i * 2);
                    if let (Some(h), Some(l)) = (hi, lo) {
                        let val = ((h as u16) << 8) | (l as u16);
                        if (100..=15000).contains(&val) {
                            found = Some(val as f64);
                            break;
                        }
                    }
                }
                found
            }
            SuperIoKind::Ite { addr_port, data_port } => {
                let mut found = None;
                for (lo_reg, hi_reg) in [(0x0Du8, 0x18u8), (0x0Eu8, 0x19u8), (0x0Fu8, 0x1Au8)] {
                    let lo = self.read_ite_reg(addr_port, data_port, lo_reg);
                    let hi = self.read_ite_reg(addr_port, data_port, hi_reg);
                    if let (Some(l), Some(h)) = (lo, hi) {
                        let count = ((h as u16) << 8) | (l as u16);
                        if count > 0 && count < 0xFFFF {
                            let val = 1_350_000.0 / (count as f64 * 2.0);
                            if (100.0..=15000.0).contains(&val) {
                                found = Some(val.round());
                                break;
                            }
                        }
                    }
                }
                found
            }
        };

        if rpm.is_some() {
            self.cached_fan = rpm;
        }
        self.cached_fan
    }

    fn update_power(&mut self, energy_msr: u64) -> Option<f64> {
        if self.energy_unit <= 0.0 || self.cpu_handle.is_null() {
            return None;
        }
        let val = self
            .api
            .exec(self.cpu_handle, "ioctl_read_msr", &[energy_msr], 1)
            .and_then(|v| v.first().copied())?;
        let now = Instant::now();
        let cur = val as u32;
        let watts = if let Some((prev, prev_at)) = self.prev_energy {
            let dt = now.duration_since(prev_at).as_secs_f64();
            if dt >= 0.15 {
                let delta = cur.wrapping_sub(prev);
                let w = (delta as f64 * self.energy_unit) / dt;
                if (0.5..=500.0).contains(&w) {
                    Some(w)
                } else {
                    None
                }
            } else {
                None
            }
        } else {
            None
        };
        self.prev_energy = Some((cur, now));
        watts
    }

    pub fn sample(&mut self) -> PawnSample {
        let mut temp = None;
        let mut power = None;
        let mut volt = None;

        match self.cpu_kind {
            CpuBackendKind::AmdRyzen if !self.cpu_handle.is_null() => {
                if let Some(out) = self.api.exec(self.cpu_handle, "ioctl_read_smn", &[0x0005_9800], 1)
                {
                    if let Some(&val) = out.first() {
                        let raw = val as u32;
                        let mut t = (raw >> 21) as f64 * 0.125;
                        if (raw & (1 << 19)) != 0 {
                            t -= 49.0;
                        }
                        if (1.0..=125.0).contains(&t) {
                            temp = Some(t);
                        }
                    }
                }
                power = self.update_power(0xC001_029B);
            }
            CpuBackendKind::Intel if !self.cpu_handle.is_null() => {
                for msr in [0x1B1u64, 0x19Cu64] {
                    if let Some(out) = self.api.exec(self.cpu_handle, "ioctl_read_msr", &[msr], 1) {
                        if let Some(&val) = out.first() {
                            if (val & (1 << 31)) != 0 {
                                let dts = ((val >> 16) & 0x7F) as f64;
                                let t = self.tj_max - dts;
                                if (1.0..=125.0).contains(&t) {
                                    temp = Some(t);
                                    break;
                                }
                            }
                        }
                    }
                }
                power = self.update_power(0x611);
                if let Some(out) = self.api.exec(self.cpu_handle, "ioctl_read_msr", &[0x198], 1) {
                    if let Some(&val) = out.first() {
                        let v = ((val >> 32) & 0xFFFF) as f64 / 8192.0;
                        if (0.3..=2.5).contains(&v) {
                            volt = Some(v);
                        }
                    }
                }
            }
            _ => {}
        }

        let fan = self.sample_fan();
        let nofan = self.superio.is_none() && fan.is_none();
        let hwok = temp.is_some() || power.is_some() || fan.is_some();

        PawnSample {
            temp,
            power,
            volt,
            fan,
            nofan,
            hwok,
        }
    }
}

pub fn find_pawnio_dll() -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join("PawnIOLib.dll"));
        }
    }
    candidates.push(PathBuf::from(r"C:\Program Files\PawnIO\PawnIOLib.dll"));
    if let Ok(pf) = std::env::var("ProgramFiles") {
        candidates.push(PathBuf::from(pf).join("PawnIO").join("PawnIOLib.dll"));
    }
    for p in candidates {
        if p.exists() {
            return Some(p);
        }
    }
    None
}

pub fn diagnose_pawnio() -> String {
    use do_core::i18n::tr;
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    let dll_info = match find_pawnio_dll() {
        Some(p) => format!("{} ({})", tr("已找到", "Found"), p.display()),
        None => tr("未找到 PawnIOLib.dll", "PawnIOLib.dll not found").to_string(),
    };

    let svc_info = std::process::Command::new("sc.exe")
        .args(["query", "PawnIO"])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()
        .map(|o| {
            let txt = String::from_utf8_lossy(&o.stdout);
            if txt.contains("RUNNING") {
                tr("运行中 (RUNNING)", "Running (RUNNING)").to_string()
            } else if txt.contains("STOPPED") {
                tr("已安装但未运行 (STOPPED)", "Installed but stopped (STOPPED)").to_string()
            } else if o.status.success() {
                tr("已安装", "Installed").to_string()
            } else {
                tr("未安装或无法查询", "Not installed or unavailable").to_string()
            }
        })
        .unwrap_or_else(|| tr("查询失败", "Query failed").to_string());

    let probe_info = match PawnSensorEngine::try_init() {
        Some(mut eng) => {
            let s = eng.sample();
            format!(
                "{} (temp={}, fan={}, nofan={})",
                tr("初始化成功", "Init OK"),
                s.temp.map(|v| format!("{v:.1}°C")).unwrap_or_else(|| "—".to_string()),
                s.fan.map(|v| format!("{v:.0} RPM")).unwrap_or_else(|| "—".to_string()),
                s.nofan
            )
        }
        None => tr(
            "初始化失败（需管理员权限或驱动未就绪）",
            "Init failed (requires Admin or driver not ready)",
        )
        .to_string(),
    };

    format!(
        "{}: {svc_info} | DLL: {dll_info} | {}: {probe_info}",
        tr("PawnIO 驱动", "PawnIO Driver"),
        tr("直连探测", "Direct Probe")
    )
}
