//! Online update check & self-replacing `.exe` updater via `https://xxc666.com/version.js`.

use do_core::app_info;
use do_core::i18n::{is_en, tr};
use serde::Deserialize;
use std::fs;
use std::io::Read;
use std::path::PathBuf;
use std::time::Duration;

pub const UPDATE_MANIFEST_URL: &str = "https://xxc666.com/version.js";

#[derive(Debug, Clone, Deserialize)]
pub struct UpdateInfo {
    pub version: String,
    #[serde(default = "default_download_url")]
    pub url: String,
    #[serde(default)]
    pub download_url: String,
    #[serde(default)]
    pub notes_zh: String,
    #[serde(default)]
    pub notes_en: String,
}

impl UpdateInfo {
    /// Returns a direct `.exe` URL if `download_url` is set or `url` ends with `.exe`.
    pub fn direct_exe_url(&self) -> Option<&str> {
        let dl = self.download_url.trim();
        if !dl.is_empty() {
            return Some(dl);
        }
        let u = self.url.trim();
        if u.to_ascii_lowercase().ends_with(".exe") {
            return Some(u);
        }
        None
    }
}

fn default_download_url() -> String {
    "https://xxc666.com".to_string()
}

fn parse_semver(s: &str) -> Vec<u32> {
    s.trim()
        .trim_start_matches(['v', 'V'])
        .split('.')
        .map(|p| {
            p.chars()
                .take_while(|c| c.is_ascii_digit())
                .collect::<String>()
                .parse::<u32>()
                .unwrap_or(0)
        })
        .collect()
}

pub fn is_newer(remote: &str, local: &str) -> bool {
    let r = parse_semver(remote);
    let l = parse_semver(local);
    let len = r.len().max(l.len());
    for i in 0..len {
        let rv = *r.get(i).unwrap_or(&0);
        let lv = *l.get(i).unwrap_or(&0);
        if rv != lv {
            return rv > lv;
        }
    }
    false
}

fn extract_json_object(raw: &str) -> &str {
    match (raw.find('{'), raw.rfind('}')) {
        (Some(start), Some(end)) if start <= end => &raw[start..=end],
        _ => raw,
    }
}

pub fn check_update() -> anyhow::Result<Option<UpdateInfo>> {
    let agent = crate::net::build_agent(5, 8);
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let url = format!("{UPDATE_MANIFEST_URL}?t={ts}");
    let resp = agent
        .get(&url)
        .set("User-Agent", &format!("DesktopAssistant/{}", app_info::VERSION))
        .set("Cache-Control", "no-cache")
        .call()?;
    let body = resp.into_string()?;
    let info: UpdateInfo = serde_json::from_str(extract_json_object(&body))?;
    if is_newer(&info.version, app_info::VERSION) {
        Ok(Some(info))
    } else {
        Ok(None)
    }
}

pub fn format_prompt(info: &UpdateInfo) -> (String, String) {
    let title = tr("发现新版本", "Update Available").to_string();
    let notes = if is_en() {
        if !info.notes_en.is_empty() {
            &info.notes_en
        } else {
            &info.notes_zh
        }
    } else if !info.notes_zh.is_empty() {
        &info.notes_zh
    } else {
        &info.notes_en
    };
    let mut body = format!(
        "{}: v{}\n{}: v{}\n",
        tr("当前版本", "Current Version"),
        app_info::VERSION,
        tr("最新版本", "Latest Version"),
        info.version.trim_start_matches(['v', 'V'])
    );
    if !notes.trim().is_empty() {
        body.push_str(&format!("\n{}\n", notes.trim()));
    }
    let ask = if info.direct_exe_url().is_some() {
        tr(
            "是否立即自动下载更新并重启软件？",
            "Download, install update automatically, and restart now?",
        )
    } else {
        tr(
            "是否前往官网下载最新版本？",
            "Open the website to download the latest version?",
        )
    };
    body.push_str(&format!("\n{ask}"));
    (title, body)
}

/// Downloads the `.exe` from `exe_url` into memory while reporting `(downloaded_bytes, total_bytes)`
/// progress (`total_bytes` may be `0` if `Content-Length` is omitted) and verifies the PE header.
pub fn download_exe_with_progress(
    exe_url: &str,
    mut on_progress: impl FnMut(u64, u64),
) -> anyhow::Result<Vec<u8>> {
    let agent = crate::net::build_agent(10, 90);
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let sep = if exe_url.contains('?') { '&' } else { '?' };
    let bust_url = format!("{exe_url}{sep}_t={ts}");
    let resp = agent
        .get(&bust_url)
        .set("User-Agent", &format!("DesktopAssistant/{}", app_info::VERSION))
        .set("Cache-Control", "no-cache")
        .call()?;

    let total_bytes = resp
        .header("Content-Length")
        .and_then(|s| s.trim().parse::<u64>().ok())
        .unwrap_or(0);

    let mut reader = resp.into_reader().take(100 * 1024 * 1024);
    let cap = if total_bytes > 0 && total_bytes <= 64 * 1024 * 1024 {
        total_bytes as usize
    } else {
        14 * 1024 * 1024
    };
    let mut bytes = Vec::with_capacity(cap);
    let mut buf = [0u8; 65_536];
    on_progress(0, total_bytes);

    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        bytes.extend_from_slice(&buf[..n]);
        on_progress(bytes.len() as u64, total_bytes);
    }

    if bytes.len() < 1_000_000 || &bytes[..2] != b"MZ" {
        anyhow::bail!(
            "{}",
            tr(
                "下载的文件不是有效的 Windows 可执行程序",
                "Downloaded file is not a valid Windows executable"
            )
        );
    }

    Ok(bytes)
}

/// Writes verified PE bytes into `%TEMP%` and spawns the pure-Rust `--apply-update`
/// replacement helper for the running executable.
pub fn apply_downloaded_update(bytes: &[u8]) -> anyhow::Result<()> {
    if bytes.len() < 1_000_000 || &bytes[..2] != b"MZ" {
        anyhow::bail!(
            "{}",
            tr(
                "下载的文件不是有效的 Windows 可执行程序",
                "Downloaded file is not a valid Windows executable"
            )
        );
    }

    let tmp_dir = std::env::temp_dir();
    let staged_exe: PathBuf = tmp_dir.join("DesktopAssistant_update_new.exe");
    fs::write(&staged_exe, bytes)?;

    let current_exe = app_info::exe_path();
    let target_exe = canonical_update_target(&current_exe);
    if target_exe != current_exe {
        let old_exe = target_exe.with_extension("exe.old");
        let _ = fs::remove_file(&old_exe);
        let _ = fs::rename(&current_exe, &old_exe);
    }
    let pid = std::process::id();

    // Launch the newly downloaded binary in pure-Rust `--apply-update` mode so we never
    // need hidden PowerShell scripts (which frequently trigger Defender ML false positives).
    std::process::Command::new(&staged_exe)
        .args([
            "--apply-update",
            &pid.to_string(),
            &target_exe.to_string_lossy(),
        ])
        .spawn()?;

    Ok(())
}

/// Downloads the `.exe` from `exe_url` into `%TEMP%`, verifies it is a valid PE executable,
/// and spawns the pure-Rust `--apply-update` helper to replace the running binary and restart.
pub fn download_and_spawn_replace(exe_url: &str) -> anyhow::Result<()> {
    let bytes = download_exe_with_progress(exe_url, |_, _| {})?;
    apply_downloaded_update(&bytes)
}

/// If the currently running executable has a versioned filename like
/// `DesktopAssistant2.4.5.exe` or `DesktopAssistant-v2.3.4.exe`, returns
/// `<dir>\DesktopAssistant.exe` so auto-updating normalizes it back to the
/// canonical name; otherwise returns `running_exe` unchanged.
pub fn canonical_update_target(running_exe: &std::path::Path) -> PathBuf {
    let Some(fname) = running_exe.file_name().and_then(|s| s.to_str()) else {
        return running_exe.to_path_buf();
    };
    let lower = fname.to_ascii_lowercase();
    if lower != "desktopassistant.exe"
        && lower.starts_with("desktopassistant")
        && lower.ends_with(".exe")
    {
        if let Some(parent) = running_exe.parent() {
            return parent.join("DesktopAssistant.exe");
        }
    }
    running_exe.to_path_buf()
}

/// Pure-Rust in-place self-update helper invoked via:
/// `DesktopAssistant_update_new.exe --apply-update <old_pid> <target_exe>`
pub fn run_apply_update(old_pid: u32, target_exe: &std::path::Path) {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE};

    let tmp_dir = std::env::temp_dir();
    let log_path = tmp_dir.join("da_self_update.log");
    let mut log_buf = format!(
        "[{}] apply-update waiting for PID {} -> {}\n",
        chrono::Local::now().to_rfc3339(),
        old_pid,
        target_exe.display()
    );

    if old_pid != 0 {
        unsafe {
            if let Ok(h) = OpenProcess(PROCESS_SYNCHRONIZE, false, old_pid) {
                let _ = WaitForSingleObject(h, 15_000);
                let _ = CloseHandle(h);
            }
        }
    }
    std::thread::sleep(Duration::from_millis(350));

    let self_exe = app_info::exe_path();
    let old_exe = target_exe.with_extension("exe.old");
    let mut replaced = false;

    for i in 0..12 {
        match fs::copy(&self_exe, target_exe) {
            Ok(_) => {
                log_buf.push_str(&format!("Direct copy succeeded on attempt {i}\n"));
                replaced = true;
                break;
            }
            Err(e) => {
                log_buf.push_str(&format!("Direct copy attempt {i} failed: {e}\n"));
                let _ = fs::remove_file(&old_exe);
                if fs::rename(target_exe, &old_exe).is_ok() {
                    if fs::copy(&self_exe, target_exe).is_ok() {
                        log_buf.push_str(&format!("Rename-replace succeeded on attempt {i}\n"));
                        replaced = true;
                        break;
                    }
                }
                std::thread::sleep(Duration::from_millis(400));
            }
        }
    }

    log_buf.push_str(&format!("Replace ok={replaced}\n"));
    let _ = fs::write(&log_path, log_buf.as_bytes());

    let target_dir = target_exe
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| tmp_dir.clone());
    let _ = std::process::Command::new(target_exe)
        .current_dir(&target_dir)
        .spawn();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_comparison_works() {
        assert!(is_newer("2.3.4", "2.3.3"));
        assert!(is_newer("v2.4.0", "2.3.9"));
        assert!(!is_newer("2.3.3", "2.3.3"));
        assert!(!is_newer("2.3.2", "2.3.3"));
    }

    #[test]
    fn extract_json_from_js_manifest() {
        let js = "window.__DA_VERSION__ = {\"version\":\"2.3.4\",\"url\":\"https://xxc666.com\",\"download_url\":\"https://dl.xxc666.com/DesktopAssistant.exe\"};";
        let info: UpdateInfo = serde_json::from_str(extract_json_object(js)).unwrap();
        assert_eq!(info.version, "2.3.4");
        assert_eq!(info.direct_exe_url(), Some("https://dl.xxc666.com/DesktopAssistant.exe"));
    }

    #[test]
    fn versioned_exe_normalizes_to_canonical_name_on_update() {
        use std::path::Path;
        assert_eq!(
            canonical_update_target(Path::new(r"E:\tools\DesktopAssistant2.4.5.exe")),
            Path::new(r"E:\tools\DesktopAssistant.exe")
        );
        assert_eq!(
            canonical_update_target(Path::new(r"E:\tools\DesktopAssistant-v2.3.4.exe")),
            Path::new(r"E:\tools\DesktopAssistant.exe")
        );
        assert_eq!(
            canonical_update_target(Path::new(r"E:\tools\DesktopAssistant.exe")),
            Path::new(r"E:\tools\DesktopAssistant.exe")
        );
    }
}
