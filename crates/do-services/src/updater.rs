//! Online update check & self-replacing `.exe` updater via `https://xxc666.com/version.js`.

use do_core::app_info;
use do_core::i18n::{is_en, tr};
use serde::Deserialize;
use std::fs;
use std::io::Read;
use std::path::PathBuf;
use std::time::Duration;

pub const UPDATE_MANIFEST_URL: &str = "https://xxc666.com/version.js";
pub const UPDATE_CHANGELOG_URL: &str = "https://xxc666.com/changelog-data.js";
pub const MAX_CHANGELOG_VERSIONS: usize = 3;

#[derive(Debug, Clone, Default)]
pub struct ReleaseEntry {
    pub version: String,
    pub date: String,
    pub title_zh: String,
    pub title_en: String,
    pub items_zh: Vec<String>,
    pub items_en: Vec<String>,
}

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
    /// Up to `MAX_CHANGELOG_VERSIONS` recent releases newer than the running version.
    #[serde(skip)]
    pub recent_releases: Vec<ReleaseEntry>,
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

fn extract_js_string(s: &str, start: usize) -> Option<(String, usize)> {
    let bytes = s.as_bytes();
    if bytes.get(start) != Some(&b'"') {
        return None;
    }
    let mut out = String::new();
    let mut i = start + 1;
    while i < bytes.len() {
        let ch = s[i..].chars().next()?;
        if ch == '\\' {
            i += 1;
            let esc = s.get(i..)?.chars().next()?;
            match esc {
                '"' => out.push('"'),
                '\\' => out.push('\\'),
                'n' => out.push('\n'),
                'r' => out.push('\r'),
                't' => out.push('\t'),
                other => out.push(other),
            }
            i += esc.len_utf8();
        } else if ch == '"' {
            return Some((out, i + 1));
        } else {
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    None
}

fn find_js_key_value_start(block: &str, key: &str) -> Option<usize> {
    let mut i = 0;
    let bytes = block.as_bytes();
    while i < bytes.len() {
        if bytes[i] == b'"' {
            if let Some((_, next)) = extract_js_string(block, i) {
                i = next;
                continue;
            }
            break;
        }
        if block[i..].starts_with(key) {
            let prev_ok = i == 0
                || !block[..i]
                    .chars()
                    .last()
                    .map(|c| c.is_ascii_alphanumeric() || c == '_')
                    .unwrap_or(false);
            let mut j = i + key.len();
            while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            if prev_ok && bytes.get(j) == Some(&b':') {
                j += 1;
                while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                    j += 1;
                }
                return Some(j);
            }
        }
        i += block[i..].chars().next().map(|c| c.len_utf8()).unwrap_or(1);
    }
    None
}

fn extract_js_string_field(block: &str, key: &str) -> String {
    let Some(pos) = find_js_key_value_start(block, key) else {
        return String::new();
    };
    extract_js_string(block, pos).map(|(v, _)| v).unwrap_or_default()
}

fn extract_js_string_array_field(block: &str, key: &str) -> Vec<String> {
    let Some(mut i) = find_js_key_value_start(block, key) else {
        return Vec::new();
    };
    let bytes = block.as_bytes();
    if bytes.get(i) != Some(&b'[') {
        return Vec::new();
    }
    i += 1;
    let mut out = Vec::new();
    while i < bytes.len() {
        while i < bytes.len() && (bytes[i].is_ascii_whitespace() || bytes[i] == b',') {
            i += 1;
        }
        if bytes.get(i) == Some(&b']') {
            break;
        }
        if bytes.get(i) == Some(&b'"') {
            if let Some((val, next)) = extract_js_string(block, i) {
                let t = val.trim();
                if !t.is_empty() {
                    out.push(t.to_string());
                }
                i = next;
                continue;
            }
        }
        i += block[i..].chars().next().map(|c| c.len_utf8()).unwrap_or(1);
    }
    out
}

/// Parses `window.DA_CHANGELOG` from `changelog-data.js` and returns up to `max_count`
/// releases where `local_ver < entry.version <= remote_ver`, ordered newest first.
pub fn parse_recent_releases(
    js_raw: &str,
    local_ver: &str,
    remote_ver: &str,
    max_count: usize,
) -> Vec<ReleaseEntry> {
    let Some(arr_pos) = js_raw
        .find("DA_CHANGELOG")
        .and_then(|p| js_raw[p..].find('[').map(|o| p + o))
    else {
        return Vec::new();
    };
    let slice = &js_raw[arr_pos..];
    let bytes = slice.as_bytes();
    let mut i = 1usize;
    let mut entries = Vec::new();
    while i < bytes.len() {
        while i < bytes.len() && bytes[i] != b'{' && bytes[i] != b']' {
            if bytes[i] == b'"' {
                if let Some((_, next)) = extract_js_string(slice, i) {
                    i = next;
                    continue;
                }
            }
            i += slice[i..].chars().next().map(|c| c.len_utf8()).unwrap_or(1);
        }
        if bytes.get(i) != Some(&b'{') {
            break;
        }
        let obj_start = i;
        let mut depth = 0i32;
        while i < bytes.len() {
            match bytes[i] {
                b'"' => {
                    if let Some((_, next)) = extract_js_string(slice, i) {
                        i = next;
                        continue;
                    }
                }
                b'{' => depth += 1,
                b'}' => {
                    depth -= 1;
                    if depth == 0 {
                        i += 1;
                        break;
                    }
                }
                _ => {}
            }
            i += slice[i..].chars().next().map(|c| c.len_utf8()).unwrap_or(1);
        }
        let block = &slice[obj_start..i];
        let version = extract_js_string_field(block, "version");
        if version.is_empty() {
            continue;
        }
        if is_newer(&version, local_ver) && !is_newer(&version, remote_ver) {
            entries.push(ReleaseEntry {
                version,
                date: extract_js_string_field(block, "date"),
                title_zh: extract_js_string_field(block, "titleZh"),
                title_en: extract_js_string_field(block, "titleEn"),
                items_zh: extract_js_string_array_field(block, "itemsZh"),
                items_en: extract_js_string_array_field(block, "itemsEn"),
            });
        }
    }
    entries.sort_by(|a, b| {
        if is_newer(&a.version, &b.version) {
            std::cmp::Ordering::Less
        } else if is_newer(&b.version, &a.version) {
            std::cmp::Ordering::Greater
        } else {
            std::cmp::Ordering::Equal
        }
    });
    entries.truncate(max_count);
    entries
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
    let mut info: UpdateInfo = serde_json::from_str(extract_json_object(&body))?;
    if is_newer(&info.version, app_info::VERSION) {
        let cl_url = format!("{UPDATE_CHANGELOG_URL}?t={ts}");
        if let Ok(cl_resp) = crate::net::build_agent(4, 6)
            .get(&cl_url)
            .set("User-Agent", &format!("DesktopAssistant/{}", app_info::VERSION))
            .set("Cache-Control", "no-cache")
            .call()
        {
            if let Ok(cl_body) = cl_resp.into_string() {
                info.recent_releases = parse_recent_releases(
                    &cl_body,
                    app_info::VERSION,
                    &info.version,
                    MAX_CHANGELOG_VERSIONS,
                );
            }
        }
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
    fn parse_recent_releases_filters_and_limits_to_three() {
        let js = r#"
window.DA_CHANGELOG = [
  { version: "v2.4.27", date: "2026-12-28", titleZh: "新版27", titleEn: "New 27", itemsZh: ["修复重命名", "多版本日志"], itemsEn: ["Rename fix"] },
  { version: "v2.4.26", date: "2026-12-28", titleZh: "新版26", titleEn: "New 26", itemsZh: ["任务栏图标"], itemsEn: ["Taskbar icon"] },
  { version: "v2.4.25", date: "2026-12-25", titleZh: "新版25", titleEn: "New 25", itemsZh: ["贴图与录屏"], itemsEn: ["Pin & Rec"] },
  { version: "v2.4.24", date: "2026-12-25", titleZh: "新版24", titleEn: "New 24", itemsZh: ["剪切兼容"], itemsEn: ["Cut fix"] },
  { version: "v2.4.23", date: "2026-12-25", titleZh: "新版23", titleEn: "New 23", itemsZh: ["图片预览"], itemsEn: ["Preview"] },
];
"#;
        // Gap of 4 versions -> returns only the newest 3 (27, 26, 25)
        let r3 = parse_recent_releases(js, "2.4.23", "2.4.27", MAX_CHANGELOG_VERSIONS);
        assert_eq!(
            r3.iter().map(|e| e.version.as_str()).collect::<Vec<_>>(),
            vec!["v2.4.27", "v2.4.26", "v2.4.25"]
        );
        assert_eq!(r3[0].items_zh, vec!["修复重命名", "多版本日志"]);

        // Gap of 1 version -> returns only 1 (27)
        let r1 = parse_recent_releases(js, "2.4.26", "2.4.27", MAX_CHANGELOG_VERSIONS);
        assert_eq!(r1.len(), 1);
        assert_eq!(r1[0].version, "v2.4.27");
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
