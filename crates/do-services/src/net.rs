//! Global HTTP/HTTPS/SOCKS5 proxy configuration & shared `ureq::Agent` builder.
//!
//! All online services (update checker, free translation, county weather, Bing daily
//! wallpaper, WebDAV sync) construct their HTTP clients through `crate::net` so that
//! configuring a proxy once fixes connectivity across the entire application.

use anyhow::{anyhow, Result};
use do_core::app_info;
use do_core::config::ProxyCfg;
use do_core::i18n::tr;
use once_cell::sync::Lazy;
use parking_lot::RwLock;
use std::time::{Duration, Instant};

static GLOBAL_PROXY: Lazy<RwLock<ProxyCfg>> = Lazy::new(|| RwLock::new(ProxyCfg::default()));

/// Updates the process-wide proxy configuration (called on startup and whenever Settings are saved).
pub fn set_proxy_config(cfg: &ProxyCfg) {
    *GLOBAL_PROXY.write() = cfg.clone();
}

/// Returns a snapshot of the current process-wide proxy configuration.
pub fn current_proxy_config() -> ProxyCfg {
    GLOBAL_PROXY.read().clone()
}

/// Normalizes a manual proxy URL: adds `http://` if the user omitted a scheme.
pub fn normalize_proxy_url(raw: &str) -> Option<String> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    let lower = s.to_ascii_lowercase();
    if lower.starts_with("http://")
        || lower.starts_with("https://")
        || lower.starts_with("socks5://")
        || lower.starts_with("socks5h://")
        || lower.starts_with("socks4://")
        || lower.starts_with("socks4a://")
        || lower.starts_with("socks://")
    {
        Some(s.to_string())
    } else {
        Some(format!("http://{s}"))
    }
}

/// Parses Windows `Internet Settings\ProxyServer` string, which may look like:
/// - `127.0.0.1:7890`
/// - `http://127.0.0.1:7890`
/// - `http=127.0.0.1:7890;https=127.0.0.1:7890`
/// - `socks=127.0.0.1:10808`
pub fn parse_windows_proxy_server(raw: &str) -> Option<String> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    if !s.contains('=') {
        return normalize_proxy_url(s);
    }
    let mut https_val: Option<&str> = None;
    let mut http_val: Option<&str> = None;
    let mut socks_val: Option<&str> = None;
    for part in s.split(';') {
        if let Some((k, v)) = part.split_once('=') {
            let key = k.trim().to_ascii_lowercase();
            let val = v.trim();
            if val.is_empty() {
                continue;
            }
            match key.as_str() {
                "https" => https_val = Some(val),
                "http" => http_val = Some(val),
                "socks" | "socks5" => socks_val = Some(val),
                _ => {}
            }
        }
    }
    if let Some(v) = https_val.or(http_val) {
        return normalize_proxy_url(v);
    }
    if let Some(v) = socks_val {
        let lower = v.to_ascii_lowercase();
        if lower.starts_with("socks") {
            return Some(v.to_string());
        }
        return Some(format!("socks5://{v}"));
    }
    None
}

/// Reads the current Windows system proxy from `HKCU\Software\Microsoft\Windows\CurrentVersion\Internet Settings`.
pub fn read_windows_system_proxy() -> Option<String> {
    use do_core::native::to_wide;
    use windows::core::PCWSTR;
    use windows::Win32::System::Registry::{
        RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ,
    };

    unsafe {
        let sub = to_wide(r"Software\Microsoft\Windows\CurrentVersion\Internet Settings");
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(HKEY_CURRENT_USER, PCWSTR(sub.as_ptr()), 0, KEY_READ, &mut hkey).is_err() {
            return None;
        }

        let en_name = to_wide("ProxyEnable");
        let mut en_val: u32 = 0;
        let mut en_cb: u32 = 4;
        let en_ok = RegQueryValueExW(
            hkey,
            PCWSTR(en_name.as_ptr()),
            None,
            None,
            Some(&mut en_val as *mut u32 as *mut u8),
            Some(&mut en_cb),
        )
        .is_ok();

        if !en_ok || en_val == 0 {
            let _ = RegCloseKey(hkey);
            return None;
        }

        let srv_name = to_wide("ProxyServer");
        let mut buf = vec![0u8; 1024];
        let mut cb = buf.len() as u32;
        let srv_ok = RegQueryValueExW(
            hkey,
            PCWSTR(srv_name.as_ptr()),
            None,
            None,
            Some(buf.as_mut_ptr()),
            Some(&mut cb),
        )
        .is_ok();
        let _ = RegCloseKey(hkey);

        if !srv_ok || cb < 2 {
            return None;
        }
        let u16_len = (cb as usize) / 2;
        let raw_u16: Vec<u16> = buf[..u16_len * 2]
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        let end = raw_u16.iter().position(|&c| c == 0).unwrap_or(raw_u16.len());
        let srv_str = String::from_utf16_lossy(&raw_u16[..end]);
        parse_windows_proxy_server(&srv_str)
    }
}

/// Resolves the effective proxy URL for a given `ProxyCfg`, or `None` for direct connection.
pub fn effective_proxy_url(cfg: &ProxyCfg) -> Option<String> {
    match cfg.mode.as_str() {
        "system" => read_windows_system_proxy(),
        "custom" => normalize_proxy_url(&cfg.url),
        _ => None,
    }
}

/// Builds a `ureq::Agent` configured with timeouts and the current global proxy settings.
pub fn build_agent(connect_secs: u64, total_secs: u64) -> ureq::Agent {
    build_agent_for(&current_proxy_config(), connect_secs, total_secs, None)
}

/// Builds a `ureq::Agent` with a custom `User-Agent` and the current global proxy settings.
pub fn build_agent_with_ua(connect_secs: u64, total_secs: u64, user_agent: &str) -> ureq::Agent {
    build_agent_for(&current_proxy_config(), connect_secs, total_secs, Some(user_agent))
}

fn sort_addrs_prefer_ipv4(addrs: &mut [std::net::SocketAddr]) {
    addrs.sort_by_key(|a| if a.is_ipv4() { 0u8 } else { 1u8 });
}

fn prefer_ipv4_resolver(netloc: &str) -> std::io::Result<Vec<std::net::SocketAddr>> {
    use std::net::ToSocketAddrs;
    let mut addrs: Vec<_> = netloc.to_socket_addrs()?.collect();
    sort_addrs_prefer_ipv4(&mut addrs);
    Ok(addrs)
}

/// Builds a `ureq::Agent` for a specific `ProxyCfg` (useful for testing unsaved proxy inputs).
pub fn build_agent_for(
    cfg: &ProxyCfg,
    connect_secs: u64,
    total_secs: u64,
    user_agent: Option<&str>,
) -> ureq::Agent {
    let mut b = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(connect_secs))
        .timeout(Duration::from_secs(total_secs))
        .resolver(prefer_ipv4_resolver);
    if let Some(ua) = user_agent {
        b = b.user_agent(ua);
    }
    if let Some(url) = effective_proxy_url(cfg) {
        if let Ok(proxy) = ureq::Proxy::new(&url) {
            b = b.proxy(proxy);
        }
    }
    b.build()
}

/// Tests connectivity to the update manifest endpoint using the provided `ProxyCfg`.
pub fn test_proxy(cfg: &ProxyCfg) -> Result<String> {
    let resolved = effective_proxy_url(cfg);
    if cfg.mode == "custom" && resolved.is_none() {
        return Err(anyhow!(tr(
            "请先填写代理地址（例如 http://127.0.0.1:7890 或 socks5://127.0.0.1:10808）",
            "Please enter a proxy URL first (e.g. http://127.0.0.1:7890 or socks5://127.0.0.1:10808)"
        )));
    }
    if let Some(ref u) = resolved {
        ureq::Proxy::new(u).map_err(|e| {
            anyhow!(
                "{}: {}",
                tr("代理地址格式无效", "Invalid proxy URL"),
                e
            )
        })?;
    }

    let agent = build_agent_for(cfg, 6, 10, Some(&format!("DesktopAssistant/{}", app_info::VERSION)));
    let started = Instant::now();
    let resp = agent
        .get(crate::updater::UPDATE_MANIFEST_URL)
        .set("Cache-Control", "no-cache")
        .call()
        .map_err(|e| anyhow!("{}: {}", tr("连接失败", "Connection failed"), e))?;
    let status = resp.status();
    let ms = started.elapsed().as_millis();
    let via = match resolved {
        Some(u) => format!("{} {}", tr("经由代理", "via"), u),
        None if cfg.mode == "system" => tr("系统未启用代理，已直连", "No system proxy active, direct").to_string(),
        None => tr("直连", "Direct").to_string(),
    };
    Ok(format!(
        "{} (HTTP {}, {} ms · {})",
        tr("✓ 连接成功", "✓ Connected"),
        status,
        ms,
        via
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_normalize_proxy_url() {
        assert_eq!(normalize_proxy_url(""), None);
        assert_eq!(
            normalize_proxy_url("127.0.0.1:7890"),
            Some("http://127.0.0.1:7890".to_string())
        );
        assert_eq!(
            normalize_proxy_url("socks5://127.0.0.1:10808"),
            Some("socks5://127.0.0.1:10808".to_string())
        );
        assert_eq!(
            normalize_proxy_url("http://user:pass@10.0.0.1:8080"),
            Some("http://user:pass@10.0.0.1:8080".to_string())
        );
    }

    #[test]
    fn test_parse_windows_proxy_server() {
        assert_eq!(
            parse_windows_proxy_server("127.0.0.1:7890"),
            Some("http://127.0.0.1:7890".to_string())
        );
        assert_eq!(
            parse_windows_proxy_server("http=127.0.0.1:7890;https=127.0.0.1:7891"),
            Some("http://127.0.0.1:7891".to_string())
        );
        assert_eq!(
            parse_windows_proxy_server("socks=127.0.0.1:10808"),
            Some("socks5://127.0.0.1:10808".to_string())
        );
    }

    #[test]
    fn test_sort_addrs_prefers_ipv4() {
        use std::net::SocketAddr;
        let v6: SocketAddr = "[2606:4700:3036::6815:9a3]:443".parse().unwrap();
        let v4_a: SocketAddr = "104.21.9.163:443".parse().unwrap();
        let v4_b: SocketAddr = "172.67.160.74:443".parse().unwrap();
        let mut addrs = vec![v6, v4_a, v4_b];
        sort_addrs_prefer_ipv4(&mut addrs);
        assert_eq!(addrs, vec![v4_a, v4_b, v6]);
    }
}
