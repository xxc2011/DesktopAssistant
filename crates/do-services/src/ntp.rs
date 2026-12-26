use anyhow::{bail, Result};
use chrono::{DateTime, Datelike, Local, Timelike, Utc};
use do_core::app_info;
use do_core::config::{AppConfig, NtpCfg, NtpRecord, MAX_NTP_RECORDS};
use do_core::diag;
use do_core::native::to_wide;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs;
use std::net::{IpAddr, Ipv4Addr, ToSocketAddrs, UdpSocket};
use std::path::Path;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use windows::core::{BSTR, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, GetLastError, HANDLE, LUID, SYSTEMTIME};
use windows::Win32::NetworkManagement::IpHelper::{GetAdaptersInfo, IP_ADAPTER_INFO};
use windows::Win32::Security::{
    AdjustTokenPrivileges, LookupPrivilegeValueW, SE_PRIVILEGE_ENABLED, TOKEN_ADJUST_PRIVILEGES,
    TOKEN_PRIVILEGES, TOKEN_QUERY,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
};
use windows::Win32::System::Registry::{
    RegCloseKey, RegEnumKeyExW, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_LOCAL_MACHINE,
    KEY_READ, REG_VALUE_TYPE,
};
use windows::Win32::System::SystemInformation::SetSystemTime;
use windows::Win32::System::TaskScheduler::{
    ITaskService, TaskScheduler, TASK_CREATE_OR_UPDATE, TASK_LOGON_INTERACTIVE_TOKEN,
    TASK_LOGON_SERVICE_ACCOUNT,
};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows_core::VARIANT;

pub const NTP_EPOCH_OFFSET: f64 = 2_208_988_800.0;
pub const DEFAULT_TIMEOUT_MS: u64 = 1500;
pub const NTP_TASK_NAME: &str = "DesktopOrganizer-NtpSync";
pub const SENSOR_TASK_NAME: &str = "DesktopOrganizer-SensorHost";

pub const BUILTIN_SERVERS: &[&str] = &[
    "cn.pool.ntp.org",
    "ntp.tencent.com",
    "ntp1.tencent.com",
    "ntp2.tencent.com",
    "ntp.aliyun.com",
    "ntp1.aliyun.com",
    "ntp2.aliyun.com",
];

#[derive(Debug, Clone)]
pub struct NtpQueryResult {
    pub server: String,
    pub ok: bool,
    pub offset_ms: i64,
    pub rtt_ms: i32,
    pub stratum: u8,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NtpTaskResultFile {
    pub time: String,
    pub ok: bool,
    pub server: String,
    pub route: String,
    pub offset_ms: i64,
    pub rtt_ms: i32,
    pub detail: String,
    pub best_server: String,
    pub best_rtt_ms: i32,
    pub exe: String,
}

fn unix_now_secs() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

fn decode_ntp_timestamp(buf: &[u8]) -> f64 {
    let secs = u32::from_be_bytes([buf[0], buf[1], buf[2], buf[3]]) as f64;
    let frac = u32::from_be_bytes([buf[4], buf[5], buf[6], buf[7]]) as f64;
    if secs == 0.0 && frac == 0.0 {
        return 0.0;
    }
    (secs - NTP_EPOCH_OFFSET) + frac / 4_294_967_296.0
}

pub fn query_server(server: &str, timeout_ms: u64) -> NtpQueryResult {
    let host_port = if server.contains(':') {
        server.to_string()
    } else {
        format!("{}:123", server)
    };
    let addr = match host_port.to_socket_addrs().ok().and_then(|mut it| it.next()) {
        Some(a) => a,
        None => {
            return NtpQueryResult {
                server: server.to_string(),
                ok: false,
                offset_ms: 0,
                rtt_ms: -1,
                stratum: 0,
                detail: "DNS 解析失败".to_string(),
            };
        }
    };

    let bind_addr = if addr.is_ipv6() { "[::]:0" } else { "0.0.0.0:0" };
    let sock = match UdpSocket::bind(bind_addr) {
        Ok(s) => s,
        Err(e) => {
            return NtpQueryResult {
                server: server.to_string(),
                ok: false,
                offset_ms: 0,
                rtt_ms: -1,
                stratum: 0,
                detail: format!("UDP 绑定失败: {}", e),
            };
        }
    };
    let _ = sock.set_read_timeout(Some(Duration::from_millis(timeout_ms)));
    let _ = sock.set_write_timeout(Some(Duration::from_millis(timeout_ms)));

    let mut req = [0u8; 48];
    req[0] = 0x1B; // LI=0, VN=3, Mode=3 (client)
    let mut nonce = [0u8; 8];
    rand::rngs::OsRng.fill_bytes(&mut nonce);
    req[40..48].copy_from_slice(&nonce);

    let t1 = unix_now_secs();
    let sw = Instant::now();
    if let Err(e) = sock.send_to(&req, addr) {
        return NtpQueryResult {
            server: server.to_string(),
            ok: false,
            offset_ms: 0,
            rtt_ms: -1,
            stratum: 0,
            detail: format!("发送失败: {}", e),
        };
    }

    let mut resp = [0u8; 64];
    let n = match sock.recv(&mut resp) {
        Ok(n) => n,
        Err(e) => {
            return NtpQueryResult {
                server: server.to_string(),
                ok: false,
                offset_ms: 0,
                rtt_ms: -1,
                stratum: 0,
                detail: format!("超时或接收失败: {}", e),
            };
        }
    };
    let rtt_ms = sw.elapsed().as_millis() as i32;
    let t4 = unix_now_secs();

    if n < 48 {
        return NtpQueryResult {
            server: server.to_string(),
            ok: false,
            offset_ms: 0,
            rtt_ms,
            stratum: 0,
            detail: "响应报文过短".to_string(),
        };
    }

    let mode = resp[0] & 0x07;
    let stratum = resp[1];
    if mode != 4 {
        return NtpQueryResult {
            server: server.to_string(),
            ok: false,
            offset_ms: 0,
            rtt_ms,
            stratum,
            detail: format!("响应模式异常 (mode={})", mode),
        };
    }
    if stratum == 0 {
        let kod = String::from_utf8_lossy(&resp[12..16]).to_string();
        return NtpQueryResult {
            server: server.to_string(),
            ok: false,
            offset_ms: 0,
            rtt_ms,
            stratum,
            detail: format!("服务器拒绝 (KoD: {})", kod),
        };
    }
    if stratum > 15 {
        return NtpQueryResult {
            server: server.to_string(),
            ok: false,
            offset_ms: 0,
            rtt_ms,
            stratum,
            detail: format!("服务器未同步 (stratum={})", stratum),
        };
    }
    if &resp[24..32] != &nonce {
        return NtpQueryResult {
            server: server.to_string(),
            ok: false,
            offset_ms: 0,
            rtt_ms,
            stratum,
            detail: "Originate nonce 不匹配".to_string(),
        };
    }

    let t2 = decode_ntp_timestamp(&resp[32..40]);
    let t3 = decode_ntp_timestamp(&resp[40..48]);
    let offset_sec = if t2 > 0.0 {
        ((t2 - t1) + (t3 - t4)) / 2.0
    } else {
        t3 - (t1 + t4) / 2.0
    };
    let offset_ms = (offset_sec * 1000.0).round() as i64;

    NtpQueryResult {
        server: server.to_string(),
        ok: true,
        offset_ms,
        rtt_ms,
        stratum,
        detail: format!("偏差 {:+} ms · 延迟 {} ms (S{})", offset_ms, rtt_ms, stratum),
    }
}

pub fn probe_many(servers: &[String], timeout_ms: u64) -> Vec<NtpQueryResult> {
    if servers.is_empty() {
        return Vec::new();
    }
    let (tx, rx) = mpsc::channel();
    for s in servers {
        let srv = s.clone();
        let tx = tx.clone();
        thread::spawn(move || {
            let r = query_server(&srv, timeout_ms);
            let _ = tx.send(r);
        });
    }
    drop(tx);
    let mut results: Vec<NtpQueryResult> = rx.into_iter().collect();
    results.sort_by_key(|r| if r.ok { r.rtt_ms } else { i32::MAX });
    results
}

pub fn probe_best(cfg: &NtpCfg) -> Option<NtpQueryResult> {
    if !cfg.lan_pinned.trim().is_empty() {
        return Some(query_server(cfg.lan_pinned.trim(), DEFAULT_TIMEOUT_MS));
    }
    if !cfg.servers.is_empty() {
        let res = probe_many(&cfg.servers, DEFAULT_TIMEOUT_MS);
        if let Some(best) = res.into_iter().find(|r| r.ok) {
            return Some(best);
        }
    }
    let builtins: Vec<String> = BUILTIN_SERVERS.iter().map(|s| s.to_string()).collect();
    let res = probe_many(&builtins, DEFAULT_TIMEOUT_MS);
    res.into_iter().find(|r| r.ok)
}

pub fn set_system_time_utc(target: DateTime<Utc>) -> Result<()> {
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY,
            &mut token,
        )?;
        let mut luid = LUID::default();
        let priv_name = to_wide("SeSystemtimePrivilege");
        let ok_luid = LookupPrivilegeValueW(PCWSTR::null(), PCWSTR(priv_name.as_ptr()), &mut luid).is_ok();
        if ok_luid {
            let mut tp = TOKEN_PRIVILEGES {
                PrivilegeCount: 1,
                ..Default::default()
            };
            tp.Privileges[0].Luid = luid;
            tp.Privileges[0].Attributes = SE_PRIVILEGE_ENABLED;
            let _ = AdjustTokenPrivileges(token, false, Some(&tp), 0, None, None);
            let err = GetLastError().0;
            let _ = CloseHandle(token);
            if err == 1300 {
                bail!("缺少修改系统时间权限（需要管理员身份）");
            }
        } else {
            let _ = CloseHandle(token);
        }

        let st = SYSTEMTIME {
            wYear: target.year() as u16,
            wMonth: target.month() as u16,
            wDayOfWeek: target.weekday().num_days_from_sunday() as u16,
            wDay: target.day() as u16,
            wHour: target.hour() as u16,
            wMinute: target.minute() as u16,
            wSecond: target.second() as u16,
            wMilliseconds: (target.timestamp_subsec_millis() % 1000) as u16,
        };
        SetSystemTime(&st)?;
    }
    Ok(())
}

pub fn sync_now(cfg: &mut NtpCfg, apply_time: bool) -> NtpQueryResult {
    let Some(res) = probe_best(cfg) else {
        let fail = NtpQueryResult {
            server: String::new(),
            ok: false,
            offset_ms: 0,
            rtt_ms: -1,
            stratum: 0,
            detail: "所有 NTP 服务器均无响应".to_string(),
        };
        record_outcome(cfg, &fail, false);
        return fail;
    };

    if !res.ok {
        record_outcome(cfg, &res, false);
        return res;
    }

    let mut final_res = res.clone();
    if apply_time {
        let target = Utc::now() + chrono::Duration::milliseconds(res.offset_ms);
        match set_system_time_utc(target) {
            Ok(()) => {
                let verify = query_server(&res.server, DEFAULT_TIMEOUT_MS);
                if verify.ok && verify.offset_ms.abs() > 200 {
                    diag::event(&format!("NTP 校时后残差 {} ms ({})", verify.offset_ms, res.server));
                }
                final_res.detail = format!(
                    "已校准 {:+} ms · 延迟 {} ms{}",
                    res.offset_ms,
                    res.rtt_ms,
                    if verify.ok {
                        format!(" · 校准后残差 {:+} ms", verify.offset_ms)
                    } else {
                        String::new()
                    }
                );
            }
            Err(e) => {
                final_res.ok = false;
                final_res.detail = format!("测得 {:+} ms，但写入系统时间失败：{}", res.offset_ms, e);
            }
        }
    }

    record_outcome(cfg, &final_res, apply_time);
    final_res
}

fn record_outcome(cfg: &mut NtpCfg, res: &NtpQueryResult, _applied: bool) {
    let now = Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
    cfg.last_sync = now.clone();
    cfg.last_result = res.detail.clone();
    cfg.last_offset_ms = res.offset_ms;
    if res.ok {
        cfg.best_server = res.server.clone();
        cfg.best_rtt_ms = res.rtt_ms;
    }
    cfg.records.push(NtpRecord {
        time: now,
        server: res.server.clone(),
        offset_ms: res.offset_ms,
        rtt_ms: res.rtt_ms,
        ok: res.ok,
        detail: res.detail.clone(),
    });
    if cfg.records.len() > MAX_NTP_RECORDS {
        let drop_n = cfg.records.len() - MAX_NTP_RECORDS;
        cfg.records.drain(0..drop_n);
    }
}

pub fn run_task_sync(data_dir: &Path) -> Result<()> {
    let mut cfg = AppConfig::load_from_dir(data_dir);
    let res = sync_now(&mut cfg.ntp, true);
    let out = NtpTaskResultFile {
        time: Local::now().format("%Y-%m-%d %H:%M:%S").to_string(),
        ok: res.ok,
        server: res.server,
        route: "task".to_string(),
        offset_ms: res.offset_ms,
        rtt_ms: res.rtt_ms,
        detail: res.detail,
        best_server: cfg.ntp.best_server.clone(),
        best_rtt_ms: cfg.ntp.best_rtt_ms,
        exe: app_info::exe_path().to_string_lossy().into_owned(),
    };
    let path = data_dir.join("ntp-sync-result.json");
    fs::write(&path, serde_json::to_string_pretty(&out)?)?;
    Ok(())
}

pub fn import_task_result(cfg: &mut AppConfig) -> bool {
    let path = app_info::data_dir().join("ntp-sync-result.json");
    let Ok(raw) = fs::read_to_string(&path) else {
        return false;
    };
    let _ = fs::remove_file(&path);
    let Ok(res) = serde_json::from_str::<NtpTaskResultFile>(&raw) else {
        return false;
    };
    cfg.ntp.last_sync = res.time.clone();
    cfg.ntp.last_result = res.detail.clone();
    cfg.ntp.last_offset_ms = res.offset_ms;
    if res.ok && !res.best_server.is_empty() {
        cfg.ntp.best_server = res.best_server;
        cfg.ntp.best_rtt_ms = res.best_rtt_ms;
    }
    cfg.ntp.records.push(NtpRecord {
        time: res.time,
        server: res.server,
        offset_ms: res.offset_ms,
        rtt_ms: res.rtt_ms,
        ok: res.ok,
        detail: res.detail,
    });
    if cfg.ntp.records.len() > MAX_NTP_RECORDS {
        let drop_n = cfg.ntp.records.len() - MAX_NTP_RECORDS;
        cfg.ntp.records.drain(0..drop_n);
    }
    let _ = cfg.save(false);
    true
}

// =========================================================================
// LanNtp (4 discovery sources: LOGONSERVER, W32Time, DHCP Option 42, Gateways)
// =========================================================================

pub fn discover_lan_servers() -> Vec<NtpQueryResult> {
    let mut candidates: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut push = |host: String| {
        let t = host.trim().trim_start_matches('\\').to_string();
        if !t.is_empty() && seen.insert(t.to_ascii_lowercase()) {
            candidates.push(t);
        }
    };

    // 1. Domain controller (LOGONSERVER)
    if let Ok(dc) = std::env::var("LOGONSERVER") {
        let host = dc.trim().trim_start_matches('\\');
        let comp = std::env::var("COMPUTERNAME").unwrap_or_default();
        if !host.is_empty() && !host.eq_ignore_ascii_case(&comp) {
            push(host.to_string());
        }
    }

    // 2. W32Time configured servers (filtered to internal/private)
    if let Some(raw) = reg_hklm_sz(
        "SYSTEM\\CurrentControlSet\\Services\\W32Time\\Parameters",
        "NtpServer",
    ) {
        for tok in raw.split(|c: char| c.is_whitespace() || c == ';') {
            let host = tok.split(',').next().unwrap_or("").trim();
            if is_internal_host(host) {
                push(host.to_string());
            }
        }
    }

    // 3. DHCP Option 42
    for ip in read_dhcp_option_42() {
        push(ip);
    }

    // 4. Default gateways
    for gw in list_default_gateways() {
        push(gw);
    }

    probe_many(&candidates, 700)
        .into_iter()
        .filter(|r| r.ok)
        .collect()
}

fn is_internal_host(host: &str) -> bool {
    if host.is_empty() {
        return false;
    }
    if let Ok(ip) = host.parse::<Ipv4Addr>() {
        return is_private_ipv4(ip);
    }
    let lower = host.to_ascii_lowercase();
    if !lower.contains('.')
        || lower.ends_with(".local")
        || lower.ends_with(".lan")
        || lower.ends_with(".corp")
        || lower.ends_with(".internal")
        || lower.ends_with(".intranet")
        || lower.ends_with(".home.arpa")
    {
        if let Ok(addrs) = format!("{}:123", host).to_socket_addrs() {
            for a in addrs {
                if let IpAddr::V4(v4) = a.ip() {
                    if is_private_ipv4(v4) {
                        return true;
                    }
                }
            }
        }
    }
    false
}

fn is_private_ipv4(ip: Ipv4Addr) -> bool {
    ip.is_private() || ip.is_link_local() || ip.is_loopback()
}

fn reg_hklm_sz(subkey: &str, val_name: &str) -> Option<String> {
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

fn read_dhcp_option_42() -> Vec<String> {
    let mut ips = Vec::new();
    unsafe {
        let base = to_wide("SYSTEM\\CurrentControlSet\\Services\\Dhcp\\Parameters\\Options\\42");
        let mut root = HKEY::default();
        if RegOpenKeyExW(HKEY_LOCAL_MACHINE, PCWSTR(base.as_ptr()), 0, KEY_READ, &mut root).is_err() {
            return ips;
        }
        for idx in 0..32u32 {
            let mut name_buf = [0u16; 128];
            let mut name_len = name_buf.len() as u32;
            if RegEnumKeyExW(
                root,
                idx,
                windows::core::PWSTR(name_buf.as_mut_ptr()),
                &mut name_len,
                None,
                windows::core::PWSTR::null(),
                None,
                None,
            )
            .is_err()
            {
                break;
            }
            let sub = String::from_utf16_lossy(&name_buf[..name_len as usize]);
            let full = to_wide(&format!(
                "SYSTEM\\CurrentControlSet\\Services\\Dhcp\\Parameters\\Options\\42\\{}",
                sub
            ));
            let mut hsub = HKEY::default();
            if RegOpenKeyExW(HKEY_LOCAL_MACHINE, PCWSTR(full.as_ptr()), 0, KEY_READ, &mut hsub).is_ok() {
                let vn = to_wide("RegData");
                let mut size = 0u32;
                let mut kind = REG_VALUE_TYPE::default();
                if RegQueryValueExW(hsub, PCWSTR(vn.as_ptr()), None, Some(&mut kind), None, Some(&mut size)).is_ok()
                    && size >= 4
                {
                    let mut raw = vec![0u8; size as usize];
                    if RegQueryValueExW(
                        hsub,
                        PCWSTR(vn.as_ptr()),
                        None,
                        Some(&mut kind),
                        Some(raw.as_mut_ptr()),
                        Some(&mut size),
                    )
                    .is_ok()
                    {
                        for c in raw.chunks_exact(4) {
                            let ip = Ipv4Addr::new(c[0], c[1], c[2], c[3]);
                            if !ip.is_unspecified() {
                                ips.push(ip.to_string());
                            }
                        }
                    }
                }
                let _ = RegCloseKey(hsub);
            }
        }
        let _ = RegCloseKey(root);
    }
    ips
}

fn list_default_gateways() -> Vec<String> {
    let mut out = Vec::new();
    unsafe {
        let mut size = 0u32;
        let _ = GetAdaptersInfo(None, &mut size);
        if size == 0 {
            return out;
        }
        let mut buf = vec![0u8; size as usize];
        let ptr = buf.as_mut_ptr() as *mut IP_ADAPTER_INFO;
        if GetAdaptersInfo(Some(ptr), &mut size) == 0 {
            let mut cur = ptr;
            while !cur.is_null() {
                let gw_bytes = &(*cur).GatewayList.IpAddress.String;
                let end = gw_bytes.iter().position(|&b| b == 0).unwrap_or(gw_bytes.len());
                let gw_u8: Vec<u8> = gw_bytes[..end].iter().map(|&b| b as u8).collect();
                let gw = String::from_utf8_lossy(&gw_u8).trim().to_string();
                if !gw.is_empty() && gw != "0.0.0.0" {
                    out.push(gw);
                }
                cur = (*cur).Next;
            }
        }
    }
    out
}

// =========================================================================
// Task Schedulers (`Schedule.Service` COM for NTP & SensorHost)
// =========================================================================

#[derive(Debug, Clone, Default)]
pub struct TaskStatus {
    pub exists: bool,
    pub interval_hours: i32,
    pub exe_path: String,
    pub from_hint: bool,
}

pub fn query_ntp_task(hint_registered: bool, hint_hours: i32, hint_exe: &str) -> TaskStatus {
    if let Some(st) = query_task_com(NTP_TASK_NAME) {
        return st;
    }
    if task_exists_in_registry(NTP_TASK_NAME) {
        return TaskStatus {
            exists: true,
            interval_hours: hint_hours,
            exe_path: hint_exe.to_string(),
            from_hint: true,
        };
    }
    TaskStatus {
        exists: hint_registered,
        interval_hours: hint_hours,
        exe_path: hint_exe.to_string(),
        from_hint: true,
    }
}

pub fn query_sensor_task() -> bool {
    query_task_com(SENSOR_TASK_NAME).map(|s| s.exists).unwrap_or_else(|| task_exists_in_registry(SENSOR_TASK_NAME))
}

fn task_exists_in_registry(name: &str) -> bool {
    unsafe {
        let sk = to_wide(&format!(
            "SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\Schedule\\TaskCache\\Tree\\{}",
            name
        ));
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(HKEY_LOCAL_MACHINE, PCWSTR(sk.as_ptr()), 0, KEY_READ, &mut hkey).is_ok() {
            let _ = RegCloseKey(hkey);
            true
        } else {
            false
        }
    }
}

fn query_task_com(name: &str) -> Option<TaskStatus> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let svc: ITaskService = CoCreateInstance(&TaskScheduler, None, CLSCTX_INPROC_SERVER).ok()?;
        let empty = VARIANT::default();
        svc.Connect(&empty, &empty, &empty, &empty).ok()?;
        let root = svc.GetFolder(&BSTR::from("\\")).ok()?;
        let task = root.GetTask(&BSTR::from(name)).ok()?;
        let xml = task.Xml().ok()?.to_string();
        let hours = regex::Regex::new(r#"<Interval>PT(\d+)H</Interval>"#)
            .ok()
            .and_then(|re| re.captures(&xml))
            .and_then(|c| c[1].parse::<i32>().ok())
            .unwrap_or(0);
        let exe = regex::Regex::new(r#"<Command>(.*?)</Command>"#)
            .ok()
            .and_then(|re| re.captures(&xml))
            .map(|c| c[1].trim().to_string())
            .unwrap_or_default();
        Some(TaskStatus {
            exists: true,
            interval_hours: hours,
            exe_path: exe,
            from_hint: false,
        })
    }
}

pub fn register_ntp_task_core(hours: i32, data_dir: &Path) -> Result<()> {
    let exe = app_info::exe_path();
    let xml = format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.4" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <Principals>
    <Principal id="Author">
      <UserId>S-1-5-18</UserId>
      <RunLevel>HighestAvailable</RunLevel>
    </Principal>
  </Principals>
  <Triggers>
    <CalendarTrigger>
      <StartBoundary>2020-01-01T00:00:00</StartBoundary>
      <Repetition>
        <Interval>PT{hours}H</Interval>
        <StopAtDurationEnd>false</StopAtDurationEnd>
      </Repetition>
      <ScheduleByDay>
        <DaysInterval>1</DaysInterval>
      </ScheduleByDay>
    </CalendarTrigger>
  </Triggers>
  <Settings>
    <MultipleInstancesPolicy>StopExisting</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StartWhenAvailable>true</StartWhenAvailable>
    <ExecutionTimeLimit>PT10M</ExecutionTimeLimit>
    <Priority>7</Priority>
  </Settings>
  <Actions Context="Author">
    <Exec>
      <Command>{exe}</Command>
      <Arguments>--ntp-sync --data "{data}"</Arguments>
    </Exec>
  </Actions>
</Task>"#,
        hours = hours.clamp(1, 24),
        exe = xml_escape(&exe.to_string_lossy()),
        data = xml_escape(&data_dir.to_string_lossy()),
    );
    register_task_xml(NTP_TASK_NAME, &xml, TASK_LOGON_SERVICE_ACCOUNT)
}

pub fn delete_ntp_task_core() -> Result<()> {
    delete_task_com(NTP_TASK_NAME)
}

pub fn register_sensor_task_core(data_dir: &Path) -> Result<()> {
    let exe = app_info::exe_path();
    let user = std::env::var("USERNAME").unwrap_or_else(|_| "SYSTEM".to_string());
    let xml = format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.4" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <Principals>
    <Principal id="Author">
      <UserId>{user}</UserId>
      <LogonType>InteractiveToken</LogonType>
      <RunLevel>HighestAvailable</RunLevel>
    </Principal>
  </Principals>
  <Triggers>
    <LogonTrigger>
      <UserId>{user}</UserId>
      <Delay>PT10S</Delay>
    </LogonTrigger>
  </Triggers>
  <Settings>
    <MultipleInstancesPolicy>StopExisting</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StartWhenAvailable>false</StartWhenAvailable>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <Priority>6</Priority>
  </Settings>
  <Actions Context="Author">
    <Exec>
      <Command>{exe}</Command>
      <Arguments>--sensor-host --data "{data}"</Arguments>
    </Exec>
  </Actions>
</Task>"#,
        user = xml_escape(&user),
        exe = xml_escape(&exe.to_string_lossy()),
        data = xml_escape(&data_dir.to_string_lossy()),
    );
    register_task_xml(SENSOR_TASK_NAME, &xml, TASK_LOGON_INTERACTIVE_TOKEN)
}

pub fn delete_sensor_task_core() -> Result<()> {
    delete_task_com(SENSOR_TASK_NAME)
}

/// Checks `DesktopOrganizer-SensorHost` and `DesktopOrganizer-NtpSync` on startup.
/// If a task points to a previous version's executable (e.g. `DesktopOrganizer.exe`
/// or a different/missing path than the current `DesktopAssistant.exe`), stops and
/// deletes the legacy task so it cannot hijack the sensor pipe.
/// Returns the names of any deleted legacy tasks.
pub fn cleanup_legacy_tasks() -> Vec<String> {
    let cur = app_info::exe_path();
    let cur_norm = cur
        .to_string_lossy()
        .trim_matches('"')
        .to_ascii_lowercase();
    let mut removed = Vec::new();

    for name in [SENSOR_TASK_NAME, NTP_TASK_NAME] {
        let Some(st) = query_task_com(name) else {
            continue;
        };
        if !st.exists || st.exe_path.is_empty() {
            continue;
        }
        let task_exe = st.exe_path.trim().trim_matches('"').to_ascii_lowercase();
        if task_exe == cur_norm {
            continue;
        }
        // Only treat it as a legacy/stale task if it points to DesktopOrganizer.exe
        // or a different/non-existent executable path.
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        if name == SENSOR_TASK_NAME {
            let _ = std::process::Command::new("schtasks.exe")
                .args(["/End", "/TN", name])
                .creation_flags(CREATE_NO_WINDOW)
                .status();
        }
        let deleted = delete_task_com(name).is_ok()
            || std::process::Command::new("schtasks.exe")
                .args(["/Delete", "/TN", name, "/F"])
                .creation_flags(CREATE_NO_WINDOW)
                .status()
                .map(|s| s.success())
                .unwrap_or(false);
        if deleted {
            removed.push(format!("{name} ({})", st.exe_path));
        }
    }
    removed
}

fn register_task_xml(
    name: &str,
    xml: &str,
    logon: windows::Win32::System::TaskScheduler::TASK_LOGON_TYPE,
) -> Result<()> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let svc: ITaskService = CoCreateInstance(&TaskScheduler, None, CLSCTX_INPROC_SERVER)?;
        let empty = VARIANT::default();
        svc.Connect(&empty, &empty, &empty, &empty)?;
        let root = svc.GetFolder(&BSTR::from("\\"))?;
        root.RegisterTask(
            &BSTR::from(name),
            &BSTR::from(xml),
            TASK_CREATE_OR_UPDATE.0,
            &empty,
            &empty,
            logon,
            &empty,
        )?;
    }
    Ok(())
}

fn delete_task_com(name: &str) -> Result<()> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let svc: ITaskService = CoCreateInstance(&TaskScheduler, None, CLSCTX_INPROC_SERVER)?;
        let empty = VARIANT::default();
        svc.Connect(&empty, &empty, &empty, &empty)?;
        let root = svc.GetFolder(&BSTR::from("\\"))?;
        if let Ok(task) = root.GetTask(&BSTR::from(name)) {
            let _ = task.Stop(0);
        }
        let _ = root.DeleteTask(&BSTR::from(name), 0);
    }
    Ok(())
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}
