//! Comprehensive Wake-on-LAN (WoL) engine:
//! - Multi-adapter concurrent Magic Packet broadcast (supports SecureOn & directed subnet/DDNS)
//! - Built-in authenticated HTTP relay server (ideal for Tailscale / LAN cross-host wake)
//! - Remote relay client: Desktop Assistant Relay, SSH (Synology/Linux/OpenWrt), HTTP Webhook
//! - Fast LAN ARP discovery scanner & ICMP/TCP online probing
//! - Scheduled wake tick (daily / legal workdays / weekends & holidays / once)
//! - Local NIC WoL diagnostics & BIOS/Windows guidance

use crate::holiday;
use chrono::{Datelike, Local, NaiveDateTime, NaiveTime};
use do_core::config::{AppConfig, WolCfg, WolDevice, WolRelayServerCfg};
use do_core::i18n::tr;
use once_cell::sync::Lazy;
use parking_lot::Mutex;
use rand::RngCore;
use std::collections::{HashSet, VecDeque};
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream, ToSocketAddrs, UdpSocket};
use std::os::windows::process::CommandExt;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};
use windows::Win32::NetworkManagement::IpHelper::{
    GetAdaptersAddresses, GetIpNetTable, GAA_FLAG_INCLUDE_PREFIX, IP_ADAPTER_ADDRESSES_LH,
    MIB_IPNETTABLE,
};
use windows::Win32::Networking::WinSock::{AF_INET, SOCKADDR_IN};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const MAX_LOGS: usize = 30;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalAdapterInfo {
    pub name: String,
    pub description: String,
    pub ip: Ipv4Addr,
    pub subnet_broadcast: Ipv4Addr,
    pub mac: String,
    pub is_tailscale: bool,
    pub is_virtual: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LanDiscoveredDevice {
    pub ip: String,
    pub mac: String,
    pub hostname: String,
    pub subnet_broadcast: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProbeStatus {
    Unknown,
    Online(u32),
    Offline,
}

static WOL_LOGS: Lazy<Mutex<VecDeque<String>>> = Lazy::new(|| Mutex::new(VecDeque::new()));

struct RelayServerHandle {
    bind_addr: String,
    port: u16,
    token: String,
    stop: Arc<AtomicBool>,
    actual_port: u16,
}

static RELAY_SERVER: Lazy<Mutex<Option<RelayServerHandle>>> = Lazy::new(|| Mutex::new(None));

pub fn push_log(msg: impl AsRef<str>) {
    let ts = Local::now().format("%H:%M:%S");
    let line = format!("[{ts}] {}", msg.as_ref().trim());
    let mut g = WOL_LOGS.lock();
    g.push_front(line);
    while g.len() > MAX_LOGS {
        g.pop_back();
    }
}

pub fn recent_logs() -> Vec<String> {
    WOL_LOGS.lock().iter().cloned().collect()
}

pub fn mode_label(mode: &str) -> &'static str {
    match mode {
        "da_relay" => tr("Tailscale 中继", "DA Relay"),
        "ssh" => tr("SSH 中继", "SSH Relay"),
        "webhook" => tr("Webhook", "Webhook"),
        _ => tr("局域网直发", "LAN Direct"),
    }
}

pub fn repeat_label(code: &str) -> &'static str {
    match code {
        "daily" => tr("每天", "Every Day"),
        "weekends" => tr("周末节假日", "Weekends/Holidays"),
        "once" => tr("仅一次", "Once"),
        _ => tr("法定工作日", "Legal Workdays"),
    }
}

pub fn generate_relay_token() -> String {
    let mut buf = [0u8; 12];
    rand::thread_rng().fill_bytes(&mut buf);
    buf.iter().map(|b| format!("{b:02x}")).collect()
}

// =========================================================================
// MAC Parsing, Magic Packet & Template Expansion
// =========================================================================

pub fn parse_mac(raw: &str) -> Result<[u8; 6], String> {
    let cleaned: String = raw
        .chars()
        .filter(|c| !matches!(c, ':' | '-' | '.' | ' ' | '\t'))
        .collect();
    if cleaned.len() != 12 || !cleaned.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(tr(
            "MAC 地址格式无效，请输入 12 位十六进制字符（如 AA:BB:CC:DD:EE:FF）",
            "Invalid MAC address; expected 12 hex digits (e.g. AA:BB:CC:DD:EE:FF)",
        )
        .to_string());
    }
    let mut bytes = [0u8; 6];
    for i in 0..6 {
        bytes[i] = u8::from_str_radix(&cleaned[i * 2..i * 2 + 2], 16)
            .map_err(|e| format!("MAC parse error: {e}"))?;
    }
    if bytes == [0u8; 6] || bytes == [0xFFu8; 6] {
        return Err(tr(
            "MAC 地址不能为全 0 或全 FF",
            "MAC address cannot be all 00 or all FF",
        )
        .to_string());
    }
    Ok(bytes)
}

pub fn format_mac(bytes: &[u8; 6]) -> String {
    format!(
        "{:02X}:{:02X}:{:02X}:{:02X}:{:02X}:{:02X}",
        bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5]
    )
}

pub fn build_magic_packet(mac: [u8; 6], secure_on: Option<[u8; 6]>) -> Vec<u8> {
    let cap = if secure_on.is_some() { 108 } else { 102 };
    let mut pkt = Vec::with_capacity(cap);
    pkt.extend_from_slice(&[0xFFu8; 6]);
    for _ in 0..16 {
        pkt.extend_from_slice(&mac);
    }
    if let Some(pwd) = secure_on {
        pkt.extend_from_slice(&pwd);
    }
    pkt
}

pub fn expand_template(tpl: &str, mac: [u8; 6], broadcast: &str, port: u16) -> String {
    let mac_colon = format_mac(&mac);
    let mac_dash = format!(
        "{:02X}-{:02X}-{:02X}-{:02X}-{:02X}-{:02X}",
        mac[0], mac[1], mac[2], mac[3], mac[4], mac[5]
    );
    let mac_plain = format!(
        "{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        mac[0], mac[1], mac[2], mac[3], mac[4], mac[5]
    );
    tpl.replace("{mac}", &mac_colon)
        .replace("{mac_dash}", &mac_dash)
        .replace("{mac_plain}", &mac_plain)
        .replace("{broadcast}", broadcast.trim())
        .replace("{port}", &port.to_string())
}

// =========================================================================
// Local Adapter Inspection & Tailscale Detection
// =========================================================================

pub fn is_tailscale_ipv4(ip: Ipv4Addr) -> bool {
    let o = ip.octets();
    o[0] == 100 && (64..=127).contains(&o[1])
}

pub fn is_private_or_tailscale_ipv4(ip: Ipv4Addr) -> bool {
    let o = ip.octets();
    ip.is_loopback()
        || ip.is_private()
        || (o[0] == 100 && (64..=127).contains(&o[1]))
}

pub fn is_direct_private_url(url: &str) -> bool {
    let rest = url
        .trim()
        .strip_prefix("http://")
        .or_else(|| url.trim().strip_prefix("https://"))
        .unwrap_or(url.trim());
    let host_port = rest.split('/').next().unwrap_or("");
    let host = if host_port.starts_with('[') {
        host_port
            .strip_prefix('[')
            .and_then(|s| s.split(']').next())
            .unwrap_or("")
    } else {
        host_port.split(':').next().unwrap_or("")
    };
    if host.eq_ignore_ascii_case("localhost") {
        return true;
    }
    if let Ok(ip) = host.parse::<Ipv4Addr>() {
        return is_private_or_tailscale_ipv4(ip);
    }
    false
}

fn build_wol_http_agent(url: &str, connect_secs: u64, total_secs: u64) -> ureq::Agent {
    if is_direct_private_url(url) {
        ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(connect_secs))
            .timeout(Duration::from_secs(total_secs))
            .resolver(|netloc: &str| {
                let mut addrs: Vec<_> = netloc.to_socket_addrs()?.collect();
                addrs.sort_by_key(|a| if a.is_ipv4() { 0u8 } else { 1u8 });
                Ok(addrs)
            })
            .build()
    } else {
        crate::net::build_agent(connect_secs, total_secs)
    }
}

fn compute_broadcast(ip: Ipv4Addr, prefix_len: u8) -> Ipv4Addr {
    if prefix_len == 0 || prefix_len >= 32 {
        return Ipv4Addr::new(255, 255, 255, 255);
    }
    let ip_u = u32::from(ip);
    let mask = !0u32 << (32 - prefix_len);
    Ipv4Addr::from(ip_u | !mask)
}

unsafe fn pwstr_to_string(ptr: *mut u16) -> String {
    if ptr.is_null() {
        return String::new();
    }
    let mut len = 0usize;
    while *ptr.add(len) != 0 && len < 512 {
        len += 1;
    }
    String::from_utf16_lossy(std::slice::from_raw_parts(ptr, len))
}

pub fn list_local_ipv4_adapters() -> Vec<LocalAdapterInfo> {
    let mut out = Vec::new();
    unsafe {
        let mut size = 16_384u32;
        let mut buf = vec![0u8; size as usize];
        let mut ret = GetAdaptersAddresses(
            AF_INET.0 as u32,
            GAA_FLAG_INCLUDE_PREFIX,
            None,
            Some(buf.as_mut_ptr() as *mut IP_ADAPTER_ADDRESSES_LH),
            &mut size,
        );
        if ret == 111 /* ERROR_BUFFER_OVERFLOW */ {
            buf.resize(size.max(32_768) as usize, 0);
            ret = GetAdaptersAddresses(
                AF_INET.0 as u32,
                GAA_FLAG_INCLUDE_PREFIX,
                None,
                Some(buf.as_mut_ptr() as *mut IP_ADAPTER_ADDRESSES_LH),
                &mut size,
            );
        }
        if ret != 0 {
            return out;
        }
        let mut cur = buf.as_ptr() as *const IP_ADAPTER_ADDRESSES_LH;
        while !cur.is_null() {
            let ad = &*cur;
            // IfOperStatusUp == 1
            if ad.OperStatus.0 == 1 {
                let name = pwstr_to_string(ad.FriendlyName.0);
                let desc = pwstr_to_string(ad.Description.0);
                let mac_len = (ad.PhysicalAddressLength as usize).min(6);
                let mac = if mac_len == 6 {
                    let mut m = [0u8; 6];
                    m.copy_from_slice(&ad.PhysicalAddress[..6]);
                    format_mac(&m)
                } else {
                    String::new()
                };
                let lower = format!("{} {}", name, desc).to_ascii_lowercase();
                let mut u = ad.FirstUnicastAddress;
                while !u.is_null() {
                    let ua = &*u;
                    if !ua.Address.lpSockaddr.is_null()
                        && (*ua.Address.lpSockaddr).sa_family == AF_INET
                    {
                        let sin = &*(ua.Address.lpSockaddr as *const SOCKADDR_IN);
                        let ip = Ipv4Addr::from(u32::from_be(sin.sin_addr.S_un.S_addr));
                        if !ip.is_loopback() && !ip.is_link_local() {
                            let prefix = ua.OnLinkPrefixLength;
                            let is_ts = is_tailscale_ipv4(ip) || lower.contains("tailscale");
                            let is_virt = is_ts
                                || lower.contains("vmware")
                                || lower.contains("virtualbox")
                                || lower.contains("hyper-v")
                                || lower.contains("vethernet")
                                || lower.contains("zerotier")
                                || lower.contains("wintun")
                                || lower.contains("tap-")
                                || lower.contains("loopback")
                                || lower.contains("docker")
                                || lower.contains("wsl");
                            out.push(LocalAdapterInfo {
                                name: name.clone(),
                                description: desc.clone(),
                                ip,
                                subnet_broadcast: compute_broadcast(ip, prefix),
                                mac: mac.clone(),
                                is_tailscale: is_ts,
                                is_virtual: is_virt,
                            });
                        }
                    }
                    u = ua.Next;
                }
            }
            cur = ad.Next;
        }
    }
    out
}

pub fn local_wol_diagnostics_text() -> String {
    let adapters = list_local_ipv4_adapters();
    let mut s = String::new();
    let ts_ips: Vec<_> = adapters.iter().filter(|a| a.is_tailscale).collect();
    if let Some(ts) = ts_ips.first() {
        s.push_str(&format!(
            "{} {}\n\n",
            tr("✓ 已检测到 Tailscale IP：", "✓ Tailscale IP detected:"),
            ts.ip
        ));
    } else {
        s.push_str(&format!(
            "{}\n\n",
            tr(
                "• 未检测到 Tailscale 虚拟网卡（若需外网中继唤醒，请确保目标局域网有在线主机运行 Tailscale）。",
                "• Tailscale adapter not detected on this PC."
            )
        ));
    }

    s.push_str(tr("本机活动物理网卡：\n", "Active Physical Adapters:\n"));
    let mut phys_cnt = 0;
    for a in adapters.iter().filter(|a| !a.is_virtual) {
        phys_cnt += 1;
        s.push_str(&format!(
            "  - {} ({})\n    IP: {}  |  MAC: {}  |  {}: {}\n",
            a.name,
            a.description,
            a.ip,
            if a.mac.is_empty() { "N/A" } else { &a.mac },
            tr("广播", "Broadcast"),
            a.subnet_broadcast
        ));
    }
    if phys_cnt == 0 {
        s.push_str(tr("  （未检测到可用物理 IPv4 网卡）\n", "  (No active physical IPv4 adapters found)\n"));
    }

    s.push_str(&format!(
        "\n{}\n{}\n{}\n{}\n{}",
        tr("被唤醒电脑（目标机）需完成这 4 项设置：", "Target PC WoL Checklist:"),
        tr(
            "1. 插有线网线：绝大多数 Wi-Fi 无线网卡不支持关机唤醒，请使用有线网口连路由器。",
            "1. Wired LAN: most Wi-Fi cards cannot wake from shutdown; connect via Ethernet."
        ),
        tr(
            "2. BIOS/UEFI：开启 Wake on LAN / Power On by PCI-E（并关闭 ErP/EuP/Deep Sleep 深度省电）。",
            "2. BIOS/UEFI: Enable Wake on LAN / Power On by PCI-E (disable ErP/EuP/Deep Sleep)."
        ),
        tr(
            "3. Windows 设备管理器 → 有线网卡属性：「电源管理」勾选允许唤醒及仅幻数据包；「高级」启用魔术封包唤醒与关机网络唤醒。",
            "3. Device Manager → NIC Properties: enable Wake & Magic Packet (Power Mgmt) + Shutdown WoL (Advanced)."
        ),
        tr(
            "4. 电源选项关闭「快速启动」；关机后保持插排通电，若网口灯亮/微闪则说明网卡待机供电正常。",
            "4. Disable Windows Fast Startup; keep AC power on and check that the NIC LED stays lit/blinking after shutdown."
        )
    ));
    s
}

// =========================================================================
// Direct LAN Multi-NIC Magic Packet Broadcast
// =========================================================================

pub fn send_magic_packet_lan(
    mac_str: &str,
    broadcast: &str,
    port: u16,
    secure_on_str: &str,
    packet_count: u8,
) -> Result<String, String> {
    let mac = parse_mac(mac_str)?;
    let secure_on = if secure_on_str.trim().is_empty() {
        None
    } else {
        Some(parse_mac(secure_on_str)?)
    };
    let pkt = build_magic_packet(mac, secure_on);
    let port = if port == 0 { 9 } else { port };
    let count = packet_count.clamp(1, 5);
    let target_host = if broadcast.trim().is_empty() {
        "255.255.255.255"
    } else {
        broadcast.trim()
    };

    let target_addrs: Vec<SocketAddr> = format!("{target_host}:{port}")
        .to_socket_addrs()
        .map_err(|e| format!("{}: {e}", tr("无法解析目标地址", "Failed to resolve target")))?
        .filter(|a| a.is_ipv4())
        .collect();
    if target_addrs.is_empty() {
        return Err(tr("目标地址未解析出 IPv4", "Target did not resolve to IPv4").to_string());
    }

    let adapters: Vec<LocalAdapterInfo> = list_local_ipv4_adapters()
        .into_iter()
        .filter(|a| !a.is_virtual)
        .collect();

    let mut sent_nics = 0usize;
    let mut sent_pkts = 0usize;

    let send_via = |bind_ip: Ipv4Addr, extra_bcast: Option<Ipv4Addr>| -> usize {
        let Ok(sock) = UdpSocket::bind(SocketAddr::new(IpAddr::V4(bind_ip), 0)) else {
            return 0;
        };
        let _ = sock.set_broadcast(true);
        let mut dests: Vec<SocketAddr> = target_addrs.clone();
        if let Some(sb) = extra_bcast {
            let sa = SocketAddr::new(IpAddr::V4(sb), port);
            if !dests.contains(&sa) && target_host == "255.255.255.255" {
                dests.push(sa);
            }
        }
        let mut n = 0usize;
        for _ in 0..count {
            for d in &dests {
                if sock.send_to(&pkt, d).is_ok() {
                    n += 1;
                }
            }
        }
        n
    };

    if adapters.is_empty() {
        let n = send_via(Ipv4Addr::UNSPECIFIED, None);
        if n > 0 {
            sent_nics = 1;
            sent_pkts = n;
        }
    } else {
        for a in &adapters {
            let n = send_via(a.ip, Some(a.subnet_broadcast));
            if n > 0 {
                sent_nics += 1;
                sent_pkts += n;
            }
        }
        // Fallback to unspecified bind if binding physical NICs returned zero sends
        if sent_pkts == 0 {
            let n = send_via(Ipv4Addr::UNSPECIFIED, None);
            if n > 0 {
                sent_nics = 1;
                sent_pkts = n;
            }
        }
    }

    if sent_pkts == 0 {
        return Err(tr("魔术包发送失败（没有可用 UDP 出口）", "Failed to send Magic Packet").to_string());
    }
    Ok(format!(
        "{} {}（{} {}, {} {}）",
        tr("已广播唤醒包至", "Sent Magic Packet to"),
        format_mac(&mac),
        sent_nics,
        tr("块网卡", "NIC(s)"),
        sent_pkts,
        tr("个包", "pkt(s)")
    ))
}

// =========================================================================
// Unified Wake Entrypoint (LAN / Desktop Assistant Relay / SSH / Webhook)
// =========================================================================

pub fn wake_device(dev: &WolDevice, cfg: &WolCfg) -> Result<String, String> {
    let label = if dev.name.trim().is_empty() {
        dev.mac.as_str()
    } else {
        dev.name.as_str()
    };
    let res = match dev.mode.as_str() {
        "da_relay" => wake_via_da_relay(dev, cfg),
        "ssh" => wake_via_ssh(dev, cfg),
        "webhook" => wake_via_webhook(dev, cfg),
        _ => send_magic_packet_lan(
            &dev.mac,
            &dev.broadcast,
            dev.port,
            &dev.secure_on,
            cfg.packet_count,
        ),
    };
    match &res {
        Ok(msg) => push_log(format!("✓ [{label}] {msg}")),
        Err(err) => push_log(format!("✗ [{label}] {err}")),
    }
    res
}

fn normalize_base_url(raw: &str) -> String {
    let s = raw.trim().trim_end_matches('/');
    if s.is_empty() {
        String::new()
    } else if s.starts_with("http://") || s.starts_with("https://") {
        s.to_string()
    } else {
        format!("http://{s}")
    }
}

fn wake_via_da_relay(dev: &WolDevice, cfg: &WolCfg) -> Result<String, String> {
    let raw_url = if !dev.relay_url.trim().is_empty() {
        &dev.relay_url
    } else {
        &cfg.da_relay_url
    };
    let base = normalize_base_url(raw_url);
    if base.is_empty() {
        return Err(tr(
            "未配置桌面助手中继地址（例如 http://100.x.y.z:19527）",
            "Desktop Assistant relay URL is empty",
        )
        .to_string());
    }
    let _ = parse_mac(&dev.mac)?;
    let url = format!("{base}/wol");
    let body = serde_json::json!({
        "mac": dev.mac.trim(),
        "broadcast": if dev.broadcast.trim().is_empty() { "255.255.255.255" } else { dev.broadcast.trim() },
        "port": if dev.port == 0 { 9 } else { dev.port },
        "secure_on": dev.secure_on.trim(),
        "count": cfg.packet_count.clamp(1, 5),
    })
    .to_string();

    let agent = build_wol_http_agent(&url, 6, 12);
    let mut req = agent
        .post(&url)
        .set("Content-Type", "application/json");
    if !cfg.da_relay_token.trim().is_empty() {
        req = req.set("X-Wol-Token", cfg.da_relay_token.trim());
    }
    match req.send_string(&body) {
        Ok(resp) => {
            let status = resp.status();
            let text = resp.into_string().unwrap_or_default();
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) {
                if let Some(m) = v.get("message").and_then(|x| x.as_str()) {
                    return Ok(format!("{} {m}", tr("中继已转发：", "Relay forwarded:")));
                }
            }
            Ok(format!("{} (HTTP {status})", tr("中继唤醒已发送", "Relay wake sent")))
        }
        Err(ureq::Error::Status(code, resp)) => {
            let detail = resp.into_string().unwrap_or_default();
            Err(format!("{} HTTP {code}: {}", tr("中继拒绝请求", "Relay rejected"), detail.trim()))
        }
        Err(e) => Err(format!("{}: {e}", tr("连接中继失败", "Relay connection failed"))),
    }
}

pub fn test_da_relay(raw_url: &str, token: &str) -> Result<String, String> {
    let base = normalize_base_url(raw_url);
    if base.is_empty() {
        return Err(tr("请先填写中继地址", "Enter relay URL first").to_string());
    }
    let url = format!("{base}/health");
    let agent = build_wol_http_agent(&url, 5, 8);
    let started = Instant::now();
    let mut req = agent.get(&url);
    if !token.trim().is_empty() {
        req = req.set("X-Wol-Token", token.trim());
    }
    match req.call() {
        Ok(resp) => {
            let ms = started.elapsed().as_millis();
            Ok(format!(
                "{} (HTTP {}, {} ms)",
                tr("✓ 中继在线可用", "✓ Relay reachable"),
                resp.status(),
                ms
            ))
        }
        Err(ureq::Error::Status(code, _)) => {
            Err(format!("{} HTTP {code}", tr("中继返回异常状态", "Relay HTTP error")))
        }
        Err(e) => Err(format!("{}: {e}", tr("无法连接中继", "Failed to reach relay"))),
    }
}

fn find_ssh_exe() -> String {
    let sys_ssh = r"C:\Windows\System32\OpenSSH\ssh.exe";
    if std::path::Path::new(sys_ssh).exists() {
        sys_ssh.to_string()
    } else {
        "ssh".to_string()
    }
}

fn wake_via_ssh(dev: &WolDevice, cfg: &WolCfg) -> Result<String, String> {
    let mac = parse_mac(&dev.mac)?;
    let target = if !dev.ssh_target.trim().is_empty() {
        dev.ssh_target.trim()
    } else {
        cfg.ssh_host.trim()
    };
    if target.is_empty() {
        return Err(tr(
            "未配置 SSH 中继目标（例如 admin@100.x.y.z）",
            "SSH relay host is empty",
        )
        .to_string());
    }
    let port = if cfg.ssh_port == 0 { 22 } else { cfg.ssh_port };
    let bcast = if dev.broadcast.trim().is_empty() {
        "255.255.255.255"
    } else {
        dev.broadcast.trim()
    };
    let wol_port = if dev.port == 0 { 9 } else { dev.port };
    let cmd_str = expand_template(&cfg.ssh_cmd_template, mac, bcast, wol_port);

    let mut args = vec![
        "-o".to_string(),
        "BatchMode=yes".to_string(),
        "-o".to_string(),
        "ConnectTimeout=8".to_string(),
        "-o".to_string(),
        "StrictHostKeyChecking=accept-new".to_string(),
        "-p".to_string(),
        port.to_string(),
    ];
    if !cfg.ssh_key_path.trim().is_empty() {
        args.push("-i".to_string());
        args.push(cfg.ssh_key_path.trim().to_string());
    }
    args.push(target.to_string());
    args.push(cmd_str);

    let out = Command::new(find_ssh_exe())
        .args(&args)
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| format!("{}: {e}", tr("调用 ssh.exe 失败", "Failed to launch ssh.exe")))?;
    if out.status.success() {
        Ok(format!("{} {target}", tr("SSH 中继已执行唤醒 →", "SSH relay woke via")))
    } else {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
        let detail = if !stderr.is_empty() { stderr } else { stdout };
        Err(format!(
            "{} ({}): {}",
            tr("SSH 执行失败", "SSH command failed"),
            out.status.code().unwrap_or(-1),
            detail.chars().take(160).collect::<String>()
        ))
    }
}

fn wake_via_webhook(dev: &WolDevice, cfg: &WolCfg) -> Result<String, String> {
    let mac = parse_mac(&dev.mac)?;
    if cfg.webhook_url.trim().is_empty() {
        return Err(tr("未配置 Webhook URL", "Webhook URL is empty").to_string());
    }
    let bcast = if dev.broadcast.trim().is_empty() {
        "255.255.255.255"
    } else {
        dev.broadcast.trim()
    };
    let wol_port = if dev.port == 0 { 9 } else { dev.port };
    let url = expand_template(cfg.webhook_url.trim(), mac, bcast, wol_port);
    let body = expand_template(&cfg.webhook_body, mac, bcast, wol_port);
    let agent = build_wol_http_agent(&url, 6, 12);

    let is_get = cfg.webhook_method.eq_ignore_ascii_case("GET");
    let mut req = if is_get { agent.get(&url) } else { agent.post(&url) };
    let mut has_ct = false;
    for line in cfg.webhook_header.lines() {
        if let Some((k, v)) = line.split_once(':') {
            let kt = k.trim();
            let vt = v.trim();
            if !kt.is_empty() {
                if kt.eq_ignore_ascii_case("content-type") {
                    has_ct = true;
                }
                req = req.set(kt, vt);
            }
        }
    }
    if !is_get && !has_ct {
        req = req.set("Content-Type", "application/json");
    }

    let res = if is_get {
        req.call()
    } else {
        req.send_string(&body)
    };
    match res {
        Ok(resp) => Ok(format!(
            "{} (HTTP {})",
            tr("Webhook 唤醒已发送", "Webhook wake sent"),
            resp.status()
        )),
        Err(ureq::Error::Status(code, _)) => {
            Err(format!("{} HTTP {code}", tr("Webhook 返回错误", "Webhook HTTP error")))
        }
        Err(e) => Err(format!("{}: {e}", tr("Webhook 请求失败", "Webhook failed"))),
    }
}

// =========================================================================
// Built-in Authenticated HTTP Relay Server (for Tailscale / LAN)
// =========================================================================

pub fn relay_server_status() -> (bool, String) {
    let g = RELAY_SERVER.lock();
    if let Some(ref h) = *g {
        (true, format!("{}:{}", h.bind_addr, h.actual_port))
    } else {
        (false, String::new())
    }
}

pub fn stop_relay_server() {
    if let Some(h) = RELAY_SERVER.lock().take() {
        h.stop.store(true, Ordering::SeqCst);
    }
}

pub fn sync_relay_server(cfg: &WolRelayServerCfg) {
    if !cfg.enabled || cfg.token.trim().is_empty() {
        stop_relay_server();
        return;
    }
    let bind_addr = if cfg.bind_addr.trim().is_empty() {
        "0.0.0.0".to_string()
    } else {
        cfg.bind_addr.trim().to_string()
    };
    let port = if cfg.port == 0 { 19527 } else { cfg.port };
    let token = cfg.token.trim().to_string();

    let mut g = RELAY_SERVER.lock();
    if let Some(ref h) = *g {
        if h.bind_addr == bind_addr && h.port == port && h.token == token {
            return;
        }
        h.stop.store(true, Ordering::SeqCst);
        *g = None;
    }

    let listener = match TcpListener::bind(format!("{bind_addr}:{port}")) {
        Ok(l) => l,
        Err(e) => {
            push_log(format!(
                "✗ {}: {e}",
                tr("启动本机唤醒中继失败", "Failed to start WoL relay server")
            ));
            return;
        }
    };
    let actual_port = listener.local_addr().map(|a| a.port()).unwrap_or(port);
    let _ = listener.set_nonblocking(true);
    let stop = Arc::new(AtomicBool::new(false));
    let stop_bg = stop.clone();
    let tok_bg = token.clone();
    thread::Builder::new()
        .name("wol-relay-server".to_string())
        .spawn(move || {
            while !stop_bg.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((stream, peer)) => {
                        let tok = tok_bg.clone();
                        thread::spawn(move || handle_relay_conn(stream, peer, &tok));
                    }
                    Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(120));
                    }
                    Err(_) => {
                        thread::sleep(Duration::from_millis(200));
                    }
                }
            }
        })
        .ok();

    push_log(format!(
        "✓ {} {bind_addr}:{actual_port}",
        tr("本机唤醒中继已启动：", "WoL relay server started:")
    ));
    *g = Some(RelayServerHandle {
        bind_addr,
        port,
        token,
        stop,
        actual_port,
    });
}

fn handle_relay_conn(mut stream: TcpStream, peer: SocketAddr, expected_token: &str) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(4)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(4)));
    let mut buf = [0u8; 8192];
    let mut data = Vec::new();
    let mut header_end = None;
    let mut content_len = 0usize;

    loop {
        match stream.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                data.extend_from_slice(&buf[..n]);
                if header_end.is_none() {
                    if let Some(pos) = data.windows(4).position(|w| w == b"\r\n\r\n") {
                        let he = pos + 4;
                        header_end = Some(he);
                        let hdr_str = String::from_utf8_lossy(&data[..pos]);
                        for line in hdr_str.lines().skip(1) {
                            if let Some((k, v)) = line.split_once(':') {
                                if k.trim().eq_ignore_ascii_case("content-length") {
                                    content_len = v.trim().parse::<usize>().unwrap_or(0).min(16_384);
                                }
                            }
                        }
                    }
                }
                if let Some(he) = header_end {
                    if data.len() >= he + content_len {
                        break;
                    }
                }
                if data.len() > 32_768 {
                    break;
                }
            }
            Err(_) => break,
        }
    }

    let Some(he) = header_end else {
        return;
    };
    let hdr_str = String::from_utf8_lossy(&data[..he - 4]).into_owned();
    let body_bytes = &data[he..data.len().min(he + content_len)];
    let mut lines = hdr_str.lines();
    let req_line = lines.next().unwrap_or("");
    let mut parts = req_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let path = parts.next().unwrap_or("").split('?').next().unwrap_or("");

    let mut provided_token = String::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            let kt = k.trim();
            let vt = v.trim();
            if kt.eq_ignore_ascii_case("x-wol-token") {
                provided_token = vt.to_string();
            } else if kt.eq_ignore_ascii_case("authorization") {
                if let Some(b) = vt.strip_prefix("Bearer ").or_else(|| vt.strip_prefix("bearer ")) {
                    provided_token = b.trim().to_string();
                }
            }
        }
    }

    let write_json = |s: &mut TcpStream, code: u16, reason: &str, json_body: &str| {
        let resp = format!(
            "HTTP/1.1 {code} {reason}\r\nContent-Type: application/json; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            json_body.len(),
            json_body
        );
        let _ = s.write_all(resp.as_bytes());
        let _ = s.flush();
    };

    if method == "GET" && path == "/health" {
        let j = r#"{"ok":true,"service":"desktop-assistant-wol-relay"}"#;
        write_json(&mut stream, 200, "OK", j);
        return;
    }

    if method == "POST" && path == "/wol" {
        if provided_token.is_empty() || provided_token != expected_token {
            push_log(format!("✗ {} {}", tr("中继拒绝未授权请求：", "Relay unauthorized:"), peer.ip()));
            write_json(&mut stream, 401, "Unauthorized", r#"{"ok":false,"error":"unauthorized"}"#);
            return;
        }
        let Ok(v) = serde_json::from_slice::<serde_json::Value>(body_bytes) else {
            write_json(&mut stream, 400, "Bad Request", r#"{"ok":false,"error":"invalid_json"}"#);
            return;
        };
        let mac = v.get("mac").and_then(|x| x.as_str()).unwrap_or("");
        let broadcast = v
            .get("broadcast")
            .and_then(|x| x.as_str())
            .unwrap_or("255.255.255.255");
        let port = v.get("port").and_then(|x| x.as_u64()).unwrap_or(9) as u16;
        let secure_on = v.get("secure_on").and_then(|x| x.as_str()).unwrap_or("");
        let count = v.get("count").and_then(|x| x.as_u64()).unwrap_or(3) as u8;
        match send_magic_packet_lan(mac, broadcast, port, secure_on, count) {
            Ok(msg) => {
                push_log(format!("↪ {} ({}) → {msg}", tr("已中继唤醒", "Relayed wake"), peer.ip()));
                let j = serde_json::json!({ "ok": true, "message": msg }).to_string();
                write_json(&mut stream, 200, "OK", &j);
            }
            Err(err) => {
                let j = serde_json::json!({ "ok": false, "error": err }).to_string();
                write_json(&mut stream, 400, "Bad Request", &j);
            }
        }
        return;
    }

    write_json(&mut stream, 404, "Not Found", r#"{"ok":false,"error":"not_found"}"#);
}

// =========================================================================
// Fast LAN Device Scanner (UDP ARP poke + Win32 GetIpNetTable)
// =========================================================================

pub fn scan_lan_devices() -> Vec<LanDiscoveredDevice> {
    let phys_adapters: Vec<LocalAdapterInfo> = list_local_ipv4_adapters()
        .into_iter()
        .filter(|a| !a.is_virtual)
        .collect();

    // Poke each /24 subnet briefly with 1-byte UDP packets to warm Windows ARP cache
    let mut handles = Vec::new();
    for a in phys_adapters.iter().take(2) {
        let oct = a.ip.octets();
        let bind_ip = a.ip;
        handles.push(thread::spawn(move || {
            let Ok(sock) = UdpSocket::bind(SocketAddr::new(IpAddr::V4(bind_ip), 0)) else {
                return;
            };
            let _ = sock.set_nonblocking(true);
            for host in 1u8..=254 {
                if host == oct[3] {
                    continue;
                }
                let target = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(oct[0], oct[1], oct[2], host)), 9);
                let _ = sock.send_to(&[0u8], target);
            }
        }));
    }
    for h in handles {
        let _ = h.join();
    }
    thread::sleep(Duration::from_millis(650));

    let mut seen_macs = HashSet::new();
    let mut found = Vec::new();

    unsafe {
        let mut size = 0u32;
        let _ = GetIpNetTable(None, &mut size, false);
        if size == 0 {
            return found;
        }
        let mut buf = vec![0u8; (size + 256) as usize];
        let mut sz = buf.len() as u32;
        let ret = GetIpNetTable(
            Some(buf.as_mut_ptr() as *mut MIB_IPNETTABLE),
            &mut sz,
            false,
        );
        if ret != 0 {
            return found;
        }
        let table = &*(buf.as_ptr() as *const MIB_IPNETTABLE);
        let n = table.dwNumEntries as usize;
        let rows = std::slice::from_raw_parts(table.table.as_ptr(), n);
        for row in rows {
            // MIB_IPNET_TYPE_DYNAMIC = 3, MIB_IPNET_TYPE_STATIC = 4
            let row_type = row.Anonymous.dwType;
            if row_type != 3 && row_type != 4 {
                continue;
            }
            if row.dwPhysAddrLen < 6 {
                continue;
            }
            let ip = Ipv4Addr::from(u32::from_be(row.dwAddr));
            let o = ip.octets();
            if ip.is_loopback() || ip.is_multicast() || ip.is_broadcast() || ip.is_link_local() {
                continue;
            }
            if o[3] == 255 || is_tailscale_ipv4(ip) {
                continue;
            }
            let mut m = [0u8; 6];
            m.copy_from_slice(&row.bPhysAddr[..6]);
            // Filter out zero, broadcast, and multicast MACs
            if m == [0u8; 6] || m == [0xFFu8; 6] || (m[0] & 1) != 0 {
                continue;
            }
            let mac_str = format_mac(&m);
            if !seen_macs.insert(mac_str.clone()) {
                continue;
            }
            let bcast = Ipv4Addr::new(o[0], o[1], o[2], 255).to_string();
            found.push(LanDiscoveredDevice {
                ip: ip.to_string(),
                mac: mac_str,
                hostname: String::new(),
                subnet_broadcast: bcast,
            });
        }
    }

    found.sort_by_key(|d| {
        d.ip.parse::<Ipv4Addr>()
            .map(u32::from)
            .unwrap_or(u32::MAX)
    });
    found
}

// =========================================================================
// Online Status Probing & Wake-and-Wait
// =========================================================================

pub fn effective_probe_host(dev: &WolDevice) -> Option<String> {
    let ch = dev.check_host.trim();
    if !ch.is_empty() {
        return Some(ch.to_string());
    }
    let bc = dev.broadcast.trim();
    if !bc.is_empty() && !bc.ends_with(".255") {
        return Some(bc.to_string());
    }
    None
}

pub fn probe_device_online(dev: &WolDevice) -> ProbeStatus {
    let Some(host) = effective_probe_host(dev) else {
        return ProbeStatus::Unknown;
    };
    if dev.check_port > 0 {
        let addr_str = format!("{host}:{}", dev.check_port);
        let Ok(mut addrs) = addr_str.to_socket_addrs() else {
            return ProbeStatus::Offline;
        };
        let Some(sa) = addrs.find(|a| a.is_ipv4()).or_else(|| addr_str.to_socket_addrs().ok()?.next()) else {
            return ProbeStatus::Offline;
        };
        let started = Instant::now();
        return match TcpStream::connect_timeout(&sa, Duration::from_millis(1200)) {
            Ok(_) => ProbeStatus::Online(started.elapsed().as_millis() as u32),
            Err(_) => ProbeStatus::Offline,
        };
    }

    let started = Instant::now();
    let out = Command::new("ping.exe")
        .args(["-n", "1", "-w", "800", &host])
        .creation_flags(CREATE_NO_WINDOW)
        .output();
    match out {
        Ok(o) if o.status.success() => {
            let txt = String::from_utf8_lossy(&o.stdout);
            let ms = parse_ping_ms(&txt).unwrap_or_else(|| started.elapsed().as_millis() as u32);
            ProbeStatus::Online(ms)
        }
        _ => ProbeStatus::Offline,
    }
}

fn parse_ping_ms(output: &str) -> Option<u32> {
    let lower = output.to_ascii_lowercase();
    for marker in ["time=", "time<", "时间=", "时间<"] {
        if let Some(idx) = lower.find(marker) {
            let rest = &lower[idx + marker.len()..];
            let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
            if let Ok(v) = digits.parse::<u32>() {
                return Some(v.max(1));
            }
        }
    }
    None
}

pub fn wake_and_wait_online(
    dev: &WolDevice,
    cfg: &WolCfg,
    wait_secs: u64,
) -> (Result<String, String>, Option<ProbeStatus>) {
    let res = wake_device(dev, cfg);
    if res.is_err() || wait_secs == 0 || effective_probe_host(dev).is_none() {
        return (res, None);
    }
    let started = Instant::now();
    while started.elapsed().as_secs() < wait_secs {
        thread::sleep(Duration::from_secs(2));
        if let ProbeStatus::Online(ms) = probe_device_online(dev) {
            let secs = started.elapsed().as_secs();
            let name = if dev.name.is_empty() { &dev.mac } else { &dev.name };
            push_log(format!(
                "✓ [{name}] {} ({secs}s, {ms}ms)",
                tr("目标已开机上线", "Device is now online")
            ));
            return (res, Some(ProbeStatus::Online(ms)));
        }
    }
    (res, Some(ProbeStatus::Offline))
}

// =========================================================================
// Scheduled Wake Tick
// =========================================================================

pub fn should_fire_schedule(dev: &WolDevice, now: NaiveDateTime) -> bool {
    if !dev.schedule_enabled || dev.mac.trim().is_empty() {
        return false;
    }
    let Ok(target_time) = NaiveTime::parse_from_str(dev.schedule_time.trim(), "%H:%M") else {
        return false;
    };
    let cur_hhmm = now.format("%H:%M").to_string();
    let tgt_hhmm = target_time.format("%H:%M").to_string();
    if cur_hhmm != tgt_hhmm {
        return false;
    }
    let today = now.date();
    let today_s = today.format("%Y-%m-%d").to_string();
    if dev.last_sched_date == today_s {
        return false;
    }
    let wd = today.weekday().num_days_from_monday();
    match dev.schedule_repeat.as_str() {
        "once" | "daily" => true,
        "weekends" => {
            if holiday::is_rest(today) {
                true
            } else if holiday::is_work(today) {
                false
            } else {
                wd >= 5
            }
        }
        _ => {
            // "workdays"
            if holiday::is_work(today) {
                true
            } else if holiday::is_rest(today) {
                false
            } else {
                wd < 5
            }
        }
    }
}

pub fn tick_scheduled_wakes(cfg_arc: &Arc<Mutex<AppConfig>>) {
    let now = Local::now().naive_local();
    let today_s = now.format("%Y-%m-%d").to_string();
    let mut to_fire: Vec<(WolDevice, WolCfg)> = Vec::new();
    let mut changed = false;

    {
        let mut g = cfg_arc.lock();
        if !g.wol.enabled {
            return;
        }
        let wol_cfg_snap = g.wol.clone();
        for d in &mut g.wol.devices {
            if should_fire_schedule(d, now) {
                d.last_sched_date = today_s.clone();
                if d.schedule_repeat == "once" {
                    d.schedule_enabled = false;
                }
                to_fire.push((d.clone(), wol_cfg_snap.clone()));
                changed = true;
            }
        }
        if changed {
            let _ = g.save(false);
        }
    }

    for (dev, wcfg) in to_fire {
        thread::spawn(move || {
            let label = if dev.name.is_empty() {
                dev.mac.clone()
            } else {
                dev.name.clone()
            };
            push_log(format!("⏰ [{label}] {}", tr("触发定时唤醒", "Scheduled wake triggered")));
            let _ = wake_device(&dev, &wcfg);
        });
    }
}

// =========================================================================
// Tests
// =========================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveDate;

    #[test]
    fn parse_mac_and_magic_packet_variants() {
        let m1 = parse_mac("aa:bb:cc:dd:ee:ff").unwrap();
        let m2 = parse_mac("AA-BB-CC-DD-EE-FF").unwrap();
        let m3 = parse_mac("aabb.ccdd.eeff").unwrap();
        let m4 = parse_mac("aabbccddeeff").unwrap();
        assert_eq!(m1, [0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0xFF]);
        assert_eq!(m1, m2);
        assert_eq!(m2, m3);
        assert_eq!(m3, m4);
        assert_eq!(format_mac(&m1), "AA:BB:CC:DD:EE:FF");

        assert!(parse_mac("00:00:00:00:00:00").is_err());
        assert!(parse_mac("FF:FF:FF:FF:FF:FF").is_err());
        assert!(parse_mac("12:34").is_err());

        let pkt = build_magic_packet(m1, None);
        assert_eq!(pkt.len(), 102);
        assert_eq!(&pkt[..6], &[0xFF; 6]);
        assert_eq!(&pkt[6..12], &m1);
        assert_eq!(&pkt[96..102], &m1);

        let pwd = [1, 2, 3, 4, 5, 6];
        let pkt_sec = build_magic_packet(m1, Some(pwd));
        assert_eq!(pkt_sec.len(), 108);
        assert_eq!(&pkt_sec[102..108], &pwd);
    }

    #[test]
    fn expand_template_and_private_ip_detection() {
        let mac = [0xAA, 0xBB, 0xCC, 0x01, 0x02, 0x03];
        let s = expand_template(
            "wake {mac} {mac_dash} {mac_plain} {broadcast}:{port}",
            mac,
            "192.168.88.255",
            9,
        );
        assert_eq!(
            s,
            "wake AA:BB:CC:01:02:03 AA-BB-CC-01-02-03 aabbcc010203 192.168.88.255:9"
        );

        assert!(is_tailscale_ipv4("100.64.0.1".parse().unwrap()));
        assert!(is_tailscale_ipv4("100.127.255.254".parse().unwrap()));
        assert!(!is_tailscale_ipv4("100.63.255.255".parse().unwrap()));
        assert!(is_direct_private_url("http://100.90.10.20:19527/wol"));
        assert!(is_direct_private_url("http://192.168.88.10:19527/health"));
        assert!(!is_direct_private_url("https://xxc666.com/wol"));
    }

    #[test]
    fn scheduled_wake_matches_time_and_dedups_same_day() {
        let mut dev = WolDevice {
            name: "WorkPC".to_string(),
            mac: "AA:BB:CC:DD:EE:FF".to_string(),
            schedule_enabled: true,
            schedule_time: "08:50".to_string(),
            schedule_repeat: "daily".to_string(),
            ..Default::default()
        };
        let dt = NaiveDate::from_ymd_opt(2026, 12, 29)
            .unwrap()
            .and_hms_opt(8, 50, 12)
            .unwrap();
        assert!(should_fire_schedule(&dev, dt));
        dev.last_sched_date = "2026-12-29".to_string();
        assert!(!should_fire_schedule(&dev, dt));

        let wrong_t = NaiveDate::from_ymd_opt(2026, 12, 30)
            .unwrap()
            .and_hms_opt(8, 51, 0)
            .unwrap();
        assert!(!should_fire_schedule(&dev, wrong_t));
    }

    #[test]
    fn relay_server_health_and_token_auth_roundtrip() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);

        let token = "unit_test_secret_token_123";
        let cfg = WolRelayServerCfg {
            enabled: true,
            bind_addr: "127.0.0.1".to_string(),
            port,
            token: token.to_string(),
        };
        sync_relay_server(&cfg);
        let (running, addr) = relay_server_status();
        assert!(running);
        assert_eq!(addr, format!("127.0.0.1:{port}"));

        let health = test_da_relay(&format!("http://127.0.0.1:{port}"), token).unwrap();
        assert!(health.contains("200"));

        // Wrong token must return 401
        let agent = build_wol_http_agent(&format!("http://127.0.0.1:{port}/wol"), 3, 5);
        let bad = agent
            .post(&format!("http://127.0.0.1:{port}/wol"))
            .set("X-Wol-Token", "wrong")
            .send_string(r#"{"mac":"AA:BB:CC:DD:EE:FF"}"#);
        assert!(matches!(bad, Err(ureq::Error::Status(401, _))));

        stop_relay_server();
        assert!(!relay_server_status().0);
    }
}
