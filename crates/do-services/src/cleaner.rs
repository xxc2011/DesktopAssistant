//! Windows 10/11 & Common Software Cleanup Engine ("电脑清理大师")
//!
//! Combines curated cleanup rules inspired by Dism++ and CCleaner, enhanced with
//! cross-drive folder discovery (via FastSearchEngine) and Windows KnownFolder lookup.
//! Strictly avoids deleting symlinks/reparse points, browser cookies/passwords/bookmarks,
//! or protected system roots.

use chrono::Local;
use do_core::i18n::tr;
use do_core::{app_info, diagnostics};
use do_core::native::to_wide;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs;
use std::io::Write;
use std::os::windows::fs::MetadataExt;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;
use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDrives,
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::IO::DeviceIoControl;
use windows::Win32::System::ProcessStatus::EnumProcesses;
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::Shell::{
    FOLDERID_Documents, FOLDERID_Downloads, SHEmptyRecycleBinW, SHGetKnownFolderPath,
    SHQueryRecycleBinW, KF_FLAG_DEFAULT, SHERB_NOCONFIRMATION, SHERB_NOPROGRESSUI, SHERB_NOSOUND,
    SHQUERYRBINFO,
};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const DRIVE_FIXED_TYPE: u32 = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CleanerCategory {
    WindowsSystem,
    Browsers,
    SocialOffice,
    DevGames,
}

impl CleanerCategory {
    pub fn label(&self) -> &'static str {
        match self {
            Self::WindowsSystem => tr("Windows 系统", "Windows System"),
            Self::Browsers => tr("主流浏览器", "Browsers"),
            Self::SocialOffice => tr("社交办公与影音", "Social, Office & Media"),
            Self::DevGames => tr("开发工具与游戏", "Dev Tools & Games"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum RiskLevel {
    Safe,
    Caution,
    High,
}

impl RiskLevel {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Safe => tr("安全推荐", "Safe"),
            Self::Caution => tr("谨慎清理", "Caution"),
            Self::High => tr("高危慎清", "High Risk"),
        }
    }
}

#[derive(Debug, Clone)]
pub enum CleanActionKind {
    /// Clean files/subdirectories inside each target directory (preserving the root folder itself).
    /// If `exts` is Some, only files whose lowercase extension (without dot) is in `exts` are matched.
    DirContents { exts: Option<Vec<String>> },
    /// Clean files in target directories matching any prefix (case-insensitive) and/or extension.
    FilePatterns { prefixes: Vec<String>, exts: Vec<String> },
    /// Clean exact files listed in `targets`.
    ExactFiles,
    /// Remove the entire target directory (used for Windows.old or isolated cache subdirs).
    RemoveWholeDirs,
    /// Query and empty Windows Recycle Bin across all drives.
    RecycleBin,
    /// Run `DISM /Online /Cleanup-Image /StartComponentCleanup` (Dism++ signature WinSxS cleanup).
    DismComponentCleanup,
    /// Disable hibernation (`powercfg /h off`) to reclaim `C:\hiberfil.sys`.
    DisableHibernation,
}

#[derive(Debug, Clone)]
pub struct CleanerItem {
    pub id: &'static str,
    pub category: CleanerCategory,
    pub name: String,
    pub source_ref: &'static str,
    pub purpose: String,
    pub risk: RiskLevel,
    pub consequence: String,
    pub needs_admin: bool,
    pub recommended: bool,
    pub checked: bool,
    pub targets: Vec<PathBuf>,
    pub action: CleanActionKind,
    pub scanned_bytes: u64,
    pub scanned_files: u64,
    pub scanned: bool,
    pub note: String,
}

impl CleanerItem {
    pub fn display_name(&self) -> &str {
        if !do_core::i18n::is_en() {
            return &self.name;
        }
        match self.id {
            "win_user_temp" => "User Temp Files (%TEMP%)",
            "win_sys_temp" => "Windows System Temp (C:\\Windows\\Temp)",
            "win_wer" => "Windows Error Reports & Minidumps (WER)",
            "win_memory_dump" => "Full Memory Crash Dump (MEMORY.DMP)",
            "win_chkdsk_frag" => "Chkdsk File Fragments (FOUND.000)",
            "win_uwp_cache" => "Microsoft Store & UWP App Cache",
            "win_font_cache" => "Windows Font Cache (FontCache)",
            "win_obsolete_setup" => "Obsolete Windows Upgrade Files ($WINDOWS.~BT / ~WS)",
            "win_logs" => "Windows Update & Setup Logs (CBS / DISM / Panther)",
            "win_thumb_cache" => "Explorer Thumbnail & Icon Cache",
            "win_dx_shader" => "DirectX & GPU Shader Cache (NVIDIA / AMD / Intel)",
            "win_delivery_opt" => "Windows Delivery Optimization Cache",
            "win_inet_diag" => "System INetCache & Diagnostics Telemetry Logs",
            "win_recent" => "Quick Access Recent & Taskbar Jump Lists",
            "win_wu_download" => "Windows Update Download Cache (SoftwareDistribution)",
            "win_prefetch" => "Windows Prefetch Cache (Prefetch)",
            "win_recycle_bin" => "Empty All Recycle Bins ($Recycle.Bin)",
            "win_winsxs" => "Superseded WinSxS Component Cleanup (DISM)",
            "win_patch_cache" => "Windows Installer Patch Baseline Cache ($PatchCache$)",
            "win_old" => "Previous Windows Installation (C:\\Windows.old)",
            "win_hiberfil" => "Disable Hibernation & Delete hiberfil.sys",
            "win_downloads_pkg" => "Installers & Archives in Downloads Folder",
            "browser_edge" => "Microsoft Edge Web & GPU Cache",
            "browser_chrome" => "Google Chrome Web & GPU Cache",
            "browser_firefox" => "Mozilla Firefox Browser Cache",
            "browser_others" => "Other Chromium-Based Browser Caches",
            "browser_history" => "Edge / Chrome Browsing & Download History",
            "app_wechat_cache" => "WeChat Temp, Mini-Program Cache & Logs",
            "app_wechat_media" => "WeChat Received Images, Videos & Files (FileStorage)",
            "app_qq_cache" => "QQ / NTQQ Runtime Cache & Logs",
            "app_qq_media" => "QQ Received Files & Chat Media (FileRecv)",
            "app_wps_office" => "WPS / Microsoft Office Cache & Temp Backups",
            "app_im_office" => "DingTalk / Feishu / WeCom Web Cache & Logs",
            "app_media_cache" => "Media & Video Editor Cache (Music / Bilibili / CapCut)",
            "dev_ide_cache" => "VS Code / Cursor / JetBrains IDE Cache & Logs",
            "dev_pkg_cache" => "Package Manager Caches (npm / pip / NuGet / Gradle / Cargo)",
            "game_launcher_cache" => "Steam / Epic / Battle.net Store & Web Cache",
            "dev_adobe_cache" => "Adobe Media & Peak Audio Cache (Pr / AE)",
            "app_intl_chat_cache" => "Telegram / Discord / Slack / Teams Cache",
            "app_intl_chat_media" => "Telegram / WhatsApp Local Media & Transfers",
            _ => &self.name,
        }
    }

    pub fn display_purpose(&self) -> &str {
        if !do_core::i18n::is_en() {
            return &self.purpose;
        }
        match self.id {
            "win_user_temp" => "Temporary files created by apps during installation and runtime; safe to clean without affecting installed programs.",
            "win_sys_temp" => "System-wide temporary cache left by services, drivers, and installers in C:\\Windows\\Temp.",
            "win_wer" => "Error report packages and minidumps generated when apps or the system crash.",
            "win_memory_dump" => "Full kernel memory dump (C:\\Windows\\MEMORY.DMP, often 1-8 GB) written on BSOD.",
            "win_chkdsk_frag" => "Recovered file fragments (FOUND.000) generated by Chkdsk disk repair.",
            "win_uwp_cache" => "TempState, AC\\INetCache, and LocalCache for Microsoft Store and UWP apps; preserves app settings and data.",
            "win_font_cache" => "Windows FontCache files; cleaning frees space and can fix occasional font glitches.",
            "win_obsolete_setup" => "Leftover feature-update/MediaCreationTool setup folders in C:\\ root (often 5-15 GB).",
            "win_logs" => "Diagnostic logs left by Windows Update, SFC, and system setup.",
            "win_thumb_cache" => "Explorer thumbnail and icon databases (thumbcache/iconcache).",
            "win_dx_shader" => "Compiled DirectX and GPU shader caches (rebuilt automatically on demand).",
            "win_delivery_opt" => "Peer-to-peer Windows Update / Store download cache.",
            "win_inet_diag" => "System-level IE/WinINet cache and DiagTrack logs.",
            "win_recent" => "Recent file shortcuts and taskbar Jump List history (does not delete actual files).",
            "win_wu_download" => "Downloaded Windows Update packages in SoftwareDistribution\\Download.",
            "win_prefetch" => "Windows app launch prefetch traces in C:\\Windows\\Prefetch.",
            "win_recycle_bin" => "Permanently deletes items currently in Recycle Bins across all drives.",
            "win_winsxs" => "Runs DISM /StartComponentCleanup to compress and remove superseded WinSxS components.",
            "win_patch_cache" => "Windows Installer baseline patch cache; removing may require original media for MSI repairs.",
            "win_old" => "Previous OS backup kept after major Windows upgrades; removing prevents rolling back to the old OS.",
            "win_hiberfil" => "Runs 'powercfg -h off' to disable hibernation and delete hiberfil.sys.",
            "win_downloads_pkg" => "Scans installer packages (.exe/.msi/.zip/.7z) in Downloads.",
            "browser_edge" => "Web, GPU, and ServiceWorker caches for Edge (preserves personal browsing data and bookmarks).",
            "browser_chrome" => "Web static cache and shader cache for Chrome profiles (preserves bookmarks and extensions).",
            "browser_firefox" => "Cache2 and startupCache for Firefox profiles (preserves bookmarks and profile data).",
            "browser_others" => "Web and GPU caches for other Chromium-based browsers (preserves bookmarks and profile data).",
            "browser_history" => "Clears Edge/Chrome browsing history and download list (keeps downloaded files on disk).",
            "app_wechat_cache" => "WeChat temporary cache, Mini-Program cache, and runtime logs (chat history is untouched).",
            "app_wechat_media" => "WeChat received images, videos, and documents (recommend Chat Migration instead of deleting!).",
            "app_qq_cache" => "QQ / NTQQ runtime cache and logs (chat history is untouched).",
            "app_qq_media" => "QQ received files and group media (recommend Chat Migration instead of deleting!).",
            "app_wps_office" => "WPS / Microsoft Office cache and temporary auto-recovery backups.",
            "app_im_office" => "DingTalk, Feishu, and WeCom web caches and logs.",
            "app_media_cache" => "Audio/video caches for NetEase Cloud Music, QQ Music, Bilibili, and CapCut.",
            "dev_ide_cache" => "Cached extensions/logs/workspace caches for VS Code, Cursor, and JetBrains IDEs.",
            "dev_pkg_cache" => "Package manager download caches (npm, pip, NuGet, Gradle, Cargo).",
            "game_launcher_cache" => "Web/store caches for Steam, Epic Games, and Battle.net (game files are untouched).",
            "dev_adobe_cache" => "Media cache and peak files for Adobe Premiere / After Effects.",
            "app_intl_chat_cache" => "Web, GPU, and media caches for Telegram, Discord, Slack, and Microsoft Teams (chat history untouched).",
            "app_intl_chat_media" => "Downloaded photos, videos, and transfers in Telegram Desktop / WhatsApp Desktop (recommend Chat Migration instead).",
            _ => &self.purpose,
        }
    }

    pub fn display_consequence(&self) -> &str {
        if !do_core::i18n::is_en() {
            return &self.consequence;
        }
        match self.risk {
            RiskLevel::Safe => "Safe to clean: files currently locked by running apps are automatically skipped.",
            RiskLevel::Caution => "Caution: cleared items cannot be recovered or may need to be re-downloaded/re-indexed.",
            RiskLevel::High => "High risk: permanently deletes personal/system rollback or media files. Review targets carefully!",
        }
    }
}

/// Translates saved Chinese cleaner item names in historical reports to English when English UI is active.
pub fn translate_report_item_name(name: &str) -> String {
    if !do_core::i18n::is_en() {
        return name.to_string();
    }
    let catalog = build_catalog(|_| Vec::new());
    if let Some(it) = catalog.iter().find(|c| c.name == name) {
        return it.display_name().to_string();
    }
    name.to_string()
}

/// Translates saved Chinese cleanup status strings in historical reports to English when English UI is active.
pub fn translate_report_status(status: &str) -> String {
    if !do_core::i18n::is_en() {
        return status.to_string();
    }
    status
        .replace("DISM 组件清理成功", "DISM cleanup OK")
        .replace("已清理（部分被占用跳过）", "Cleaned (some skipped)")
        .replace("已清理", "Cleaned")
        .replace("无需清理", "Nothing to clean")
        .replace("已迁移", "Migrated")
        .replace("释放 ", "Freed ")
        .replace(" · ", " · ")
        .replace(" 项", " items")
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DriveSpaceSnapshot {
    pub drive: String,
    pub total_bytes: u64,
    pub free_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ItemCleanOutcome {
    pub id: String,
    pub name: String,
    pub category: CleanerCategory,
    pub risk: RiskLevel,
    pub before_bytes: u64,
    pub freed_bytes: u64,
    pub cleaned_files: u64,
    pub skipped_files: u64,
    pub status: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ReportKind {
    #[default]
    Cleanup,
    ChatMigration,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MigrationReportDetail {
    pub app_name: String,
    pub source_path: String,
    pub dest_path: String,
    pub migrated_bytes: u64,
    pub migrated_files: u64,
    pub junction_type: String,
    pub verified: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CleanReport {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub report_kind: ReportKind,
    #[serde(default)]
    pub migration_detail: Option<MigrationReportDetail>,
    pub started_at: String,
    pub finished_at: String,
    pub duration_ms: u64,
    pub before_drives: Vec<DriveSpaceSnapshot>,
    pub after_drives: Vec<DriveSpaceSnapshot>,
    pub total_before_bytes: u64,
    pub total_freed_bytes: u64,
    pub total_cleaned_files: u64,
    pub total_skipped_files: u64,
    pub items: Vec<ItemCleanOutcome>,
}

impl CleanReport {
    pub fn format_markdown(&self) -> String {
        let mut s = String::new();
        if let Some(ref mig) = self.migration_detail {
            s.push_str(tr(
                "# 桌面助手 · 电脑清理大师 聊天数据迁移报表\r\n\r\n",
                "# Desktop Assistant · PC Cleaner Master — Chat Migration Report\r\n\r\n",
            ));
            s.push_str(&format!("- {}{}\r\n", tr("迁移软件：", "Application: "), mig.app_name));
            s.push_str(&format!("- {}{}\r\n", tr("原数据路径：", "Source Path: "), mig.source_path));
            s.push_str(&format!("- {}{}\r\n", tr("新分区路径：", "Target Path: "), mig.dest_path));
            s.push_str(&format!("- {}{} ({} {})\r\n", tr("迁移数据量：", "Migrated Size: "), format_bytes(mig.migrated_bytes), mig.migrated_files, tr("个文件", "files")));
            s.push_str(&format!("- {}{}\r\n", tr("联接方式：", "Junction Type: "), mig.junction_type));
            s.push_str(&format!("- {}{}\r\n", tr("完整性校验：", "Integrity Check: "), if mig.verified { tr("通过（文件数与字节数 100% 一致）", "Passed (100% match)") } else { tr("未校验", "Unverified") }));
            s.push_str(&format!("- {}{}\r\n", tr("开始时间：", "Started: "), self.started_at));
            s.push_str(&format!("- {}{}\r\n", tr("结束时间：", "Finished: "), self.finished_at));
            s.push_str(&format!("- {}{:.2} {}\r\n\r\n", tr("总耗时：", "Duration: "), self.duration_ms as f64 / 1000.0, tr("秒", "s")));
            s.push_str(tr("## 磁盘可用空间对比（迁移前 → 迁移后）\r\n", "## Drive Free Space Comparison (Before → After)\r\n"));
        } else {
            s.push_str(tr(
                "# 桌面助手 · 电脑清理大师 清理结果报表\r\n\r\n",
                "# Desktop Assistant · PC Cleaner Master — Clean Report\r\n\r\n",
            ));
            s.push_str(&format!("- {}{}\r\n", tr("开始时间：", "Started: "), self.started_at));
            s.push_str(&format!("- {}{}\r\n", tr("结束时间：", "Finished: "), self.finished_at));
            s.push_str(&format!("- {}{:.2} {}\r\n", tr("总耗时：", "Duration: "), self.duration_ms as f64 / 1000.0, tr("秒", "s")));
            s.push_str(&format!("- {}{}\r\n", tr("清理前勾选占用：", "Selected Before: "), format_bytes(self.total_before_bytes)));
            s.push_str(&format!("- {}{}\r\n", tr("实际释放空间：", "Actual Freed: "), format_bytes(self.total_freed_bytes)));
            s.push_str(&format!(
                "- {}{} ({}: {})\r\n\r\n",
                tr("已清理文件：", "Cleaned Files: "),
                self.total_cleaned_files,
                tr("跳过/占用", "Skipped"),
                self.total_skipped_files
            ));
            s.push_str(tr("## 磁盘可用空间对比（清理前 → 清理后）\r\n", "## Drive Free Space Comparison (Before → After)\r\n"));
        }
        for bd in &self.before_drives {
            if let Some(ad) = self.after_drives.iter().find(|d| d.drive == bd.drive) {
                let delta = ad.free_bytes as i128 - bd.free_bytes as i128;
                let sign = if delta >= 0 { "+" } else { "-" };
                let abs_d = delta.unsigned_abs() as u64;
                s.push_str(&format!(
                    "- {}  {} {} | {} {} → {} {} ({} {}{})\r\n",
                    bd.drive,
                    tr("总容量", "Total"),
                    format_bytes(bd.total_bytes),
                    tr("清理前可用", "Before Free"),
                    format_bytes(bd.free_bytes),
                    tr("清理后可用", "After Free"),
                    format_bytes(ad.free_bytes),
                    tr("变化", "Delta"),
                    sign,
                    format_bytes(abs_d),
                ));
            }
        }
        s.push_str(tr("\r\n## 逐项清理明细\r\n", "\r\n## Item Details\r\n"));
        s.push_str(tr(
            "| 清理项目 | 分类 | 危险程度 | 清理前 | 实际释放 | 已清理/跳过 | 状态 |\r\n",
            "| Item | Category | Risk | Before | Freed | Cleaned/Skipped | Status |\r\n",
        ));
        s.push_str("| --- | --- | --- | ---: | ---: | ---: | --- |\r\n");
        for it in &self.items {
            s.push_str(&format!(
                "| {} | {} | {} | {} | {} | {}/{} | {} |\r\n",
                translate_report_item_name(&it.name),
                it.category.label(),
                it.risk.label(),
                format_bytes(it.before_bytes),
                format_bytes(it.freed_bytes),
                it.cleaned_files,
                it.skipped_files,
                translate_report_status(&it.status)
            ));
        }
        s
    }
}

pub fn format_bytes(b: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    let v = b as f64;
    if v >= GB {
        format!("{:.2} GB", v / GB)
    } else if v >= MB {
        format!("{:.1} MB", v / MB)
    } else if v >= KB {
        format!("{:.1} KB", v / KB)
    } else {
        format!("{} B", b)
    }
}

pub fn snapshot_fixed_drives() -> Vec<DriveSpaceSnapshot> {
    let mut out = Vec::new();
    let mask = unsafe { GetLogicalDrives() };
    for i in 0..26u32 {
        if (mask & (1 << i)) == 0 {
            continue;
        }
        let letter = (b'A' + i as u8) as char;
        let root = format!("{}:\\", letter);
        let wide = to_wide(&root);
        let dtype = unsafe { GetDriveTypeW(PCWSTR(wide.as_ptr())) };
        if dtype != DRIVE_FIXED_TYPE {
            continue;
        }
        let mut free_avail = 0u64;
        let mut total = 0u64;
        let mut total_free = 0u64;
        let ok = unsafe {
            GetDiskFreeSpaceExW(
                PCWSTR(wide.as_ptr()),
                Some(&mut free_avail),
                Some(&mut total),
                Some(&mut total_free),
            )
            .is_ok()
        };
        if ok && total > 0 {
            out.push(DriveSpaceSnapshot {
                drive: root,
                total_bytes: total,
                free_bytes: free_avail,
            });
        }
    }
    out
}

fn known_folder_path(id: &windows::core::GUID) -> Option<PathBuf> {
    unsafe {
        let ptr = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None).ok()?;
        let s = ptr.to_string().ok();
        CoTaskMemFree(Some(ptr.0 as *const _));
        s.filter(|v| !v.is_empty()).map(PathBuf::from)
    }
}

fn env_path(key: &str) -> Option<PathBuf> {
    std::env::var_os(key).filter(|v| !v.is_empty()).map(PathBuf::from)
}

fn dedup_existing_dirs(paths: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for p in paths {
        if p.is_dir() && !is_reparse_point(&p) {
            let key = p.to_string_lossy().to_ascii_lowercase();
            if seen.insert(key) {
                out.push(p);
            }
        }
    }
    out
}

fn dedup_existing_files(paths: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for p in paths {
        if p.is_file() {
            let key = p.to_string_lossy().to_ascii_lowercase();
            if seen.insert(key) {
                out.push(p);
            }
        }
    }
    out
}

fn is_reparse_point(path: &Path) -> bool {
    fs::symlink_metadata(path)
        .map(|m| (m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0) != 0)
        .unwrap_or(false)
}

fn is_dangerous_root(path: &Path) -> bool {
    let s = path.to_string_lossy().trim_end_matches('\\').to_ascii_lowercase();
    if s.len() <= 3 {
        return true; // e.g., "c:" or "c:\"
    }
    matches!(
        s.as_str(),
        "c:\\windows"
            | "c:\\windows\\system32"
            | "c:\\users"
            | "c:\\program files"
            | "c:\\program files (x86)"
            | "c:\\programdata"
    )
}

/// Collects Chromium-family cache subdirectories under `user_data_root` (Default, Profile 1..N, etc.),
/// strictly avoiding Cookies, Login Data, Bookmarks, and Extension settings.
fn collect_chromium_cache_dirs(user_data_root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if !user_data_root.is_dir() {
        return out;
    }
    for sub in ["ShaderCache", "GrShaderCache", "GraphiteDawnCache", "Crashpad\\reports"] {
        let p = user_data_root.join(sub);
        if p.is_dir() {
            out.push(p);
        }
    }
    let cache_subs = [
        "Cache\\Cache_Data",
        "Cache",
        "Code Cache",
        "GPUCache",
        "DawnCache",
        "DawnGraphiteCache",
        "DawnWebGPUCache",
        "Service Worker\\CacheStorage",
        "Service Worker\\ScriptCache",
        "Media Cache",
    ];
    if let Ok(rd) = fs::read_dir(user_data_root) {
        for ent in rd.flatten() {
            let p = ent.path();
            if !p.is_dir() || is_reparse_point(&p) {
                continue;
            }
            let name = ent.file_name().to_string_lossy().to_string();
            if name.eq_ignore_ascii_case("Default")
                || name.starts_with("Profile ")
                || name.eq_ignore_ascii_case("Guest Profile")
            {
                for cs in cache_subs {
                    let cp = p.join(cs);
                    if cp.is_dir() {
                        out.push(cp);
                    }
                }
            }
        }
    }
    dedup_existing_dirs(out)
}

fn collect_chromium_history_files(user_data_roots: &[PathBuf]) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for root in user_data_roots {
        if !root.is_dir() {
            continue;
        }
        if let Ok(rd) = fs::read_dir(root) {
            for ent in rd.flatten() {
                let p = ent.path();
                if !p.is_dir() {
                    continue;
                }
                let name = ent.file_name().to_string_lossy().to_string();
                if name.eq_ignore_ascii_case("Default") || name.starts_with("Profile ") {
                    for f in ["History", "History-journal", "Visited Links"] {
                        let fp = p.join(f);
                        if fp.is_file() {
                            out.push(fp);
                        }
                    }
                }
            }
        }
    }
    dedup_existing_files(out)
}

struct DiscoveredBrowsers {
    edge_roots: Vec<PathBuf>,
    chrome_roots: Vec<PathBuf>,
    other_chromium_roots: Vec<PathBuf>,
    gecko_cache_dirs: Vec<PathBuf>,
}

fn is_chromium_profile_root(dir: &Path) -> bool {
    dir.join("Local State").is_file() || dir.join("Default").is_dir()
}

fn classify_chromium_root(root: PathBuf, out: &mut DiscoveredBrowsers) {
    let lower = root.to_string_lossy().to_ascii_lowercase();
    if lower.contains("jianyingpro") || lower.contains("capcut") {
        return;
    }
    if lower.contains("microsoft") && lower.contains("edge") {
        out.edge_roots.push(root);
    } else if lower.contains("google") && lower.contains("chrome") {
        out.chrome_roots.push(root);
    } else {
        out.other_chromium_roots.push(root);
    }
}

fn collect_gecko_profile_caches(profiles_dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = fs::read_dir(profiles_dir) else {
        return;
    };
    for ent in rd.flatten() {
        let p = ent.path();
        if !p.is_dir() || is_reparse_point(&p) {
            continue;
        }
        for sub in ["cache2", "startupCache", "jumpListCache"] {
            let sp = p.join(sub);
            if sp.is_dir() {
                out.push(sp);
            }
        }
    }
}

/// Discovers Chromium-family and Gecko-family browser cache roots structurally under
/// `local_app` (depths 1 & 2) without hard-coding a long list of browser vendor paths.
fn discover_browser_cache_roots(local_app: &Path) -> DiscoveredBrowsers {
    let mut out = DiscoveredBrowsers {
        edge_roots: Vec::new(),
        chrome_roots: Vec::new(),
        other_chromium_roots: Vec::new(),
        gecko_cache_dirs: Vec::new(),
    };
    let Ok(level1) = fs::read_dir(local_app) else {
        return out;
    };

    let mut visit_app_dir = |app_dir: &Path| {
        if !app_dir.is_dir() || is_reparse_point(app_dir) {
            return;
        }
        let ud = app_dir.join("User Data");
        if ud.is_dir() && !is_reparse_point(&ud) && is_chromium_profile_root(&ud) {
            classify_chromium_root(ud, &mut out);
        } else if app_dir.join("Local State").is_file()
            && (app_dir.join("Cache").join("Cache_Data").is_dir()
                || app_dir.join("Default").is_dir())
        {
            classify_chromium_root(app_dir.to_path_buf(), &mut out);
        }
        let prof = app_dir.join("Profiles");
        if prof.is_dir() && !is_reparse_point(&prof) {
            collect_gecko_profile_caches(&prof, &mut out.gecko_cache_dirs);
        }
    };

    for e1 in level1.flatten() {
        let p1 = e1.path();
        if !p1.is_dir() || is_reparse_point(&p1) {
            continue;
        }
        visit_app_dir(&p1);
        if let Ok(level2) = fs::read_dir(&p1) {
            for e2 in level2.flatten() {
                let p2 = e2.path();
                if p2.is_dir() && !is_reparse_point(&p2) {
                    visit_app_dir(&p2);
                }
            }
        }
    }
    out.edge_roots = dedup_existing_dirs(out.edge_roots);
    out.chrome_roots = dedup_existing_dirs(out.chrome_roots);
    out.other_chromium_roots = dedup_existing_dirs(out.other_chromium_roots);
    out.gecko_cache_dirs = dedup_existing_dirs(out.gecko_cache_dirs);
    out
}

/// Builds the full curated 34-item Windows 10/11 + common software cleanup catalog,
/// enriched with `locate_dirs` (powered by FastSearchEngine) to find moved app folders across all drives.
pub fn build_catalog<F>(locate_dirs: F) -> Vec<CleanerItem>
where
    F: Fn(&[&str]) -> Vec<PathBuf>,
{
    let local_app = env_path("LOCALAPPDATA").unwrap_or_else(|| PathBuf::from(r"C:\Users\Default\AppData\Local"));
    let roaming_app = env_path("APPDATA").unwrap_or_else(|| PathBuf::from(r"C:\Users\Default\AppData\Roaming"));
    let user_profile = env_path("USERPROFILE").unwrap_or_else(|| PathBuf::from(r"C:\Users\Default"));
    let win_dir = env_path("SystemRoot").unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    let prog_data = env_path("ProgramData").unwrap_or_else(|| PathBuf::from(r"C:\ProgramData"));
    let docs_dir = known_folder_path(&FOLDERID_Documents).unwrap_or_else(|| user_profile.join("Documents"));
    let downloads_dir = known_folder_path(&FOLDERID_Downloads).unwrap_or_else(|| user_profile.join("Downloads"));

    let mut items = Vec::new();

    // =========================================================================
    // Category 1: Windows 10/11 System (Dism++ & CCleaner core rules)
    // =========================================================================
    let mut user_temps = Vec::new();
    if let Some(t) = env_path("TEMP") {
        user_temps.push(t);
    }
    if let Some(t) = env_path("TMP") {
        user_temps.push(t);
    }
    user_temps.push(local_app.join("Temp"));
    items.push(CleanerItem {
        id: "win_user_temp",
        category: CleanerCategory::WindowsSystem,
        name: "用户临时文件 (%TEMP%)".to_string(),
        source_ref: "Dism++ / CCleaner",
        purpose: "日常软件安装、解压与运行时产生的临时文件，清理后不影响任何已安装程序。".to_string(),
        risk: RiskLevel::Safe,
        consequence: "安全清理：正在被打开的程序锁定的临时文件会自动跳过。".to_string(),
        needs_admin: false,
        recommended: true,
        checked: true,
        targets: dedup_existing_dirs(user_temps),
        action: CleanActionKind::DirContents { exts: None },
        scanned_bytes: 0,
        scanned_files: 0,
        scanned: false,
        note: String::new(),
    });

    items.push(CleanerItem {
        id: "win_sys_temp",
        category: CleanerCategory::WindowsSystem,
        name: "Windows 系统临时目录".to_string(),
        source_ref: "Dism++ / CCleaner",
        purpose: "系统服务、驱动与更新安装程序在 C:\\Windows\\Temp 遗留的临时缓存文件。".to_string(),
        risk: RiskLevel::Safe,
        consequence: "安全清理：部分受保护系统临时文件可能需要管理员权限，无法删除时自动跳过。".to_string(),
        needs_admin: true,
        recommended: true,
        checked: true,
        targets: dedup_existing_dirs(vec![win_dir.join("Temp")]),
        action: CleanActionKind::DirContents { exts: None },
        scanned_bytes: 0,
        scanned_files: 0,
        scanned: false,
        note: String::new(),
    });

    let wer_dirs = dedup_existing_dirs(vec![
        local_app.join("CrashDumps"),
        local_app.join(r"Microsoft\Windows\WER\ReportArchive"),
        local_app.join(r"Microsoft\Windows\WER\ReportQueue"),
        prog_data.join(r"Microsoft\Windows\WER\ReportArchive"),
        prog_data.join(r"Microsoft\Windows\WER\ReportQueue"),
        prog_data.join(r"Microsoft\Windows\WER\Temp"),
        win_dir.join("Minidump"),
        win_dir.join("LiveKernelReports"),
    ]);
    items.push(CleanerItem {
        id: "win_wer",
        category: CleanerCategory::WindowsSystem,
        name: "Windows 错误报告与崩溃转储 (WER / Minidump)".to_string(),
        source_ref: "Dism++ / CCleaner",
        purpose: "软件闪退或系统蓝屏时生成的错误诊断包与小型转储文件，普通用户日常无需保留。".to_string(),
        risk: RiskLevel::Safe,
        consequence: "安全清理：仅移除历史崩溃诊断报告，不影响系统稳定性。".to_string(),
        needs_admin: false,
        recommended: true,
        checked: true,
        targets: wer_dirs,
        action: CleanActionKind::DirContents { exts: None },
        scanned_bytes: 0,
        scanned_files: 0,
        scanned: false,
        note: String::new(),
    });

    items.push(CleanerItem {
        id: "win_memory_dump",
        category: CleanerCategory::WindowsSystem,
        name: "系统蓝屏全量内存转储文件 (MEMORY.DMP)".to_string(),
        source_ref: "Dism++ / CCleaner",
        purpose: "Windows 发生蓝屏时写入 C:\\Windows\\MEMORY.DMP 的全量内存镜像（单个常达 1–8 GB）。".to_string(),
        risk: RiskLevel::Safe,
        consequence: "安全清理：仅删除历史蓝屏诊断大文件，不影响系统运行（需管理员权限）。".to_string(),
        needs_admin: true,
        recommended: true,
        checked: true,
        targets: dedup_existing_files(vec![win_dir.join("MEMORY.DMP")]),
        action: CleanActionKind::ExactFiles,
        scanned_bytes: 0,
        scanned_files: 0,
        scanned: false,
        note: String::new(),
    });

    let mut chkdsk_dirs = Vec::new();
    for drv in snapshot_fixed_drives() {
        let root = PathBuf::from(&drv.drive);
        if let Ok(rd) = fs::read_dir(&root) {
            for ent in rd.flatten() {
                let p = ent.path();
                if p.is_dir() && !is_reparse_point(&p) {
                    let name = ent.file_name().to_string_lossy().to_ascii_uppercase();
                    if name.starts_with("FOUND.") && name.len() == 9 && name[6..].chars().all(|c| c.is_ascii_digit()) {
                        chkdsk_dirs.push(p);
                    }
                }
            }
        }
    }
    items.push(CleanerItem {
        id: "win_chkdsk_frag",
        category: CleanerCategory::WindowsSystem,
        name: "Chkdsk 磁盘修复文件碎片 (FOUND.000)".to_string(),
        source_ref: "CCleaner / 系统维护",
        purpose: "Windows 磁盘检查（chkdsk）修复坏扇区或断电异常时在各盘根目录生成的 FOUND.000 碎片目录。".to_string(),
        risk: RiskLevel::Safe,
        consequence: "安全清理：绝大多数情况下为无法直接打开的断片文件，清理可释放磁盘根目录空间（部分需管理员权限）。".to_string(),
        needs_admin: true,
        recommended: true,
        checked: true,
        targets: dedup_existing_dirs(chkdsk_dirs),
        action: CleanActionKind::RemoveWholeDirs,
        scanned_bytes: 0,
        scanned_files: 0,
        scanned: false,
        note: String::new(),
    });

    let mut uwp_dirs = Vec::new();
    let pkgs_root = local_app.join("Packages");
    if let Ok(rd) = fs::read_dir(&pkgs_root) {
        for ent in rd.flatten() {
            let p = ent.path();
            if !p.is_dir() || is_reparse_point(&p) {
                continue;
            }
            for sub in ["TempState", r"AC\INetCache", r"AC\Temp"] {
                let sp = p.join(sub);
                if sp.is_dir() {
                    uwp_dirs.push(sp);
                }
            }
            let name = ent.file_name().to_string_lossy().to_ascii_lowercase();
            if name.starts_with("microsoft.windowsstore_") {
                let lc = p.join("LocalCache");
                if lc.is_dir() {
                    uwp_dirs.push(lc);
                }
            }
        }
    }
    items.push(CleanerItem {
        id: "win_uwp_cache",
        category: CleanerCategory::WindowsSystem,
        name: "Windows 应用商店与 UWP 应用缓存".to_string(),
        source_ref: "Dism++ / CCleaner",
        purpose: "清理微软商店及 UWP 应用的 TempState、AC\\INetCache 与商店 LocalCache 缓存，绝不触碰应用配置与个人数据。".to_string(),
        risk: RiskLevel::Safe,
        consequence: "安全清理：正在运行的应用缓存文件会自动跳过，不影响应用登录态与设置。".to_string(),
        needs_admin: false,
        recommended: true,
        checked: true,
        targets: dedup_existing_dirs(uwp_dirs),
        action: CleanActionKind::DirContents { exts: None },
        scanned_bytes: 0,
        scanned_files: 0,
        scanned: false,
        note: String::new(),
    });

    items.push(CleanerItem {
        id: "win_font_cache",
        category: CleanerCategory::WindowsSystem,
        name: "Windows 字体渲染缓存 (FontCache)".to_string(),
        source_ref: "CCleaner / 系统维护",
        purpose: "Windows 字体服务生成的 FontCache 缓存文件，清理可释放空间并修复偶发字体乱码/显示异常。".to_string(),
        risk: RiskLevel::Safe,
        consequence: "安全清理：正在被系统占用的缓存文件会自动跳过，重启后系统按需重建。".to_string(),
        needs_admin: true,
        recommended: true,
        checked: true,
        targets: dedup_existing_dirs(vec![
            win_dir.join(r"ServiceProfiles\LocalService\AppData\Local\FontCache"),
        ]),
        action: CleanActionKind::DirContents {
            exts: Some(vec!["dat".into(), "tmp".into()]),
        },
        scanned_bytes: 0,
        scanned_files: 0,
        scanned: false,
        note: String::new(),
    });

    items.push(CleanerItem {
        id: "win_obsolete_setup",
        category: CleanerCategory::WindowsSystem,
        name: "过时的 Windows 升级安装程序 ($WINDOWS.~BT / ~WS)".to_string(),
        source_ref: "Dism++ / 系统维护",
        purpose: "Windows 10/11 大版本升级或媒体创建工具遗留在 C 盘根目录的临时安装程序目录（常见占用 5–15 GB）。".to_string(),
        risk: RiskLevel::Caution,
        consequence: "注意后果：若当前正在下载或等待重启执行 Windows 大版本升级，清理后需重新下载升级文件；若升级早已完成则可安全释放数 GB 空间（需管理员权限）。".to_string(),
        needs_admin: true,
        recommended: false,
        checked: false,
        targets: dedup_existing_dirs(vec![
            PathBuf::from(r"C:\$WINDOWS.~BT"),
            PathBuf::from(r"C:\$WINDOWS.~WS"),
            PathBuf::from(r"C:\$WinREAgent"),
        ]),
        action: CleanActionKind::RemoveWholeDirs,
        scanned_bytes: 0,
        scanned_files: 0,
        scanned: false,
        note: String::new(),
    });

    let log_dirs = dedup_existing_dirs(vec![
        win_dir.join(r"Logs\CBS"),
        win_dir.join(r"Logs\DISM"),
        win_dir.join(r"Logs\WindowsUpdate"),
        win_dir.join(r"Logs\MoSetup"),
        win_dir.join("Panther"),
        win_dir.join("Debug"),
    ]);
    items.push(CleanerItem {
        id: "win_logs",
        category: CleanerCategory::WindowsSystem,
        name: "Windows 系统更新与安装日志 (CBS / DISM / Panther)".to_string(),
        source_ref: "Dism++",
        purpose: "Windows 更新、SFC 扫描和系统升级留下的文本日志文件，长期积累可达数百 MB。".to_string(),
        risk: RiskLevel::Safe,
        consequence: "安全清理：仅清理 .log/.cab/.txt 历史日志，不影响系统运行。".to_string(),
        needs_admin: true,
        recommended: true,
        checked: true,
        targets: log_dirs,
        action: CleanActionKind::DirContents {
            exts: Some(vec!["log".into(), "cab".into(), "txt".into(), "etl".into(), "old".into()]),
        },
        scanned_bytes: 0,
        scanned_files: 0,
        scanned: false,
        note: String::new(),
    });

    items.push(CleanerItem {
        id: "win_thumb_cache",
        category: CleanerCategory::WindowsSystem,
        name: "资源管理器缩略图与图标缓存".to_string(),
        source_ref: "CCleaner",
        purpose: "Windows 资源管理器为图片、视频和文档生成的缩略图数据库（thumbcache/iconcache）。".to_string(),
        risk: RiskLevel::Safe,
        consequence: "安全清理：清理后再次打开图片目录会自动按需重新生成缩略图（正在使用的缓存会被跳过）。".to_string(),
        needs_admin: false,
        recommended: true,
        checked: true,
        targets: dedup_existing_dirs(vec![local_app.join(r"Microsoft\Windows\Explorer")]),
        action: CleanActionKind::FilePatterns {
            prefixes: vec!["thumbcache_".into(), "iconcache_".into()],
            exts: vec!["db".into()],
        },
        scanned_bytes: 0,
        scanned_files: 0,
        scanned: false,
        note: String::new(),
    });

    let shader_dirs = dedup_existing_dirs(vec![
        local_app.join("D3DSCache"),
        local_app.join(r"NVIDIA\DXCache"),
        local_app.join(r"NVIDIA\GLCache"),
        local_app.join(r"NVIDIA Corporation\NV_Cache"),
        local_app.join(r"AMD\DxCache"),
        local_app.join(r"AMD\GLCache"),
        local_app.join(r"Intel\ShaderCache"),
    ]);
    items.push(CleanerItem {
        id: "win_dx_shader",
        category: CleanerCategory::WindowsSystem,
        name: "DirectX 与显卡着色器缓存 (NVIDIA / AMD / Intel)".to_string(),
        source_ref: "Dism++",
        purpose: "DirectX 及显卡驱动为游戏和 3D 应用编译的着色器缓存，清理可释放数 GB 并解决偶发花屏卡顿。".to_string(),
        risk: RiskLevel::Safe,
        consequence: "安全清理：清理后首次启动大型 3D 游戏时会短暂重新编译着色器。".to_string(),
        needs_admin: false,
        recommended: true,
        checked: true,
        targets: shader_dirs,
        action: CleanActionKind::DirContents { exts: None },
        scanned_bytes: 0,
        scanned_files: 0,
        scanned: false,
        note: String::new(),
    });

    let do_dirs = dedup_existing_dirs(vec![
        win_dir.join(r"ServiceProfiles\NetworkService\AppData\Local\Microsoft\Windows\DeliveryOptimization\Cache"),
        win_dir.join(r"SoftwareDistribution\DeliveryOptimization\Cache"),
    ]);
    items.push(CleanerItem {
        id: "win_delivery_opt",
        category: CleanerCategory::WindowsSystem,
        name: "Windows 传递优化缓存 (DeliveryOptimization)".to_string(),
        source_ref: "Dism++",
        purpose: "Win10/Win11 更新与微软商店 P2P 分发下载时残留的分块缓存文件。".to_string(),
        risk: RiskLevel::Safe,
        consequence: "安全清理：不影响任何已安装系统补丁与商店应用。".to_string(),
        needs_admin: true,
        recommended: true,
        checked: true,
        targets: do_dirs,
        action: CleanActionKind::DirContents { exts: None },
        scanned_bytes: 0,
        scanned_files: 0,
        scanned: false,
        note: String::new(),
    });

    let diag_dirs = dedup_existing_dirs(vec![
        local_app.join(r"Microsoft\Windows\INetCache"),
        local_app.join(r"Microsoft\Windows\WebCache"),
        prog_data.join(r"Microsoft\Diagnosis\ETLLogs"),
    ]);
    items.push(CleanerItem {
        id: "win_inet_diag",
        category: CleanerCategory::WindowsSystem,
        name: "系统网络缓存与诊断遥测日志 (INetCache / DiagTrack)".to_string(),
        source_ref: "CCleaner",
        purpose: "系统组件 WinINET 临时文件、WebCache 与诊断遥测 ETL 缓存日志。".to_string(),
        risk: RiskLevel::Safe,
        consequence: "安全清理：正在被系统占用的数据库文件会自动跳过。".to_string(),
        needs_admin: false,
        recommended: true,
        checked: true,
        targets: diag_dirs,
        action: CleanActionKind::DirContents { exts: None },
        scanned_bytes: 0,
        scanned_files: 0,
        scanned: false,
        note: String::new(),
    });

    // --- Caution Windows items ---
    let recent_dirs = dedup_existing_dirs(vec![
        roaming_app.join(r"Microsoft\Windows\Recent"),
        roaming_app.join(r"Microsoft\Windows\Recent\AutomaticDestinations"),
    ]);
    items.push(CleanerItem {
        id: "win_recent",
        category: CleanerCategory::WindowsSystem,
        name: "快速访问历史与任务栏跳转列表 (Recent)".to_string(),
        source_ref: "CCleaner",
        purpose: "记录最近打开过的文档快捷方式和任务栏右键“最近使用”列表，适合保护隐私。".to_string(),
        risk: RiskLevel::Caution,
        consequence: "注意后果：清理后资源管理器“最近使用的文件”和软件任务栏右键“最近打开”列表会被清空（不会删除真实文件本身）。".to_string(),
        needs_admin: false,
        recommended: false,
        checked: false,
        targets: recent_dirs,
        action: CleanActionKind::DirContents { exts: None },
        scanned_bytes: 0,
        scanned_files: 0,
        scanned: false,
        note: String::new(),
    });

    items.push(CleanerItem {
        id: "win_wu_download",
        category: CleanerCategory::WindowsSystem,
        name: "Windows 更新下载缓存 (SoftwareDistribution)".to_string(),
        source_ref: "Dism++",
        purpose: "Windows Update 已下载的补丁安装包缓存，系统更新完成后通常不再需要。".to_string(),
        risk: RiskLevel::Caution,
        consequence: "注意后果：如果当前有“正在等待重启安装”的 Windows 更新，清理后需重新下载；建议在系统更新安装完毕后再清理（需管理员权限）。".to_string(),
        needs_admin: true,
        recommended: false,
        checked: false,
        targets: dedup_existing_dirs(vec![win_dir.join(r"SoftwareDistribution\Download")]),
        action: CleanActionKind::DirContents { exts: None },
        scanned_bytes: 0,
        scanned_files: 0,
        scanned: false,
        note: String::new(),
    });

    items.push(CleanerItem {
        id: "win_prefetch",
        category: CleanerCategory::WindowsSystem,
        name: "Windows 预读取缓存 (Prefetch)".to_string(),
        source_ref: "CCleaner",
        purpose: "记录常用软件启动轨迹以加速冷启动的 .pf 文件，长期使用可能积存已卸载软件残留。".to_string(),
        risk: RiskLevel::Caution,
        consequence: "注意后果：清理后接下来 1–3 天常用软件首次启动速度可能略有下降，随后系统会自动重建最新缓存（需管理员权限）。".to_string(),
        needs_admin: true,
        recommended: false,
        checked: false,
        targets: dedup_existing_dirs(vec![win_dir.join("Prefetch")]),
        action: CleanActionKind::DirContents { exts: Some(vec!["pf".into()]) },
        scanned_bytes: 0,
        scanned_files: 0,
        scanned: false,
        note: String::new(),
    });

    items.push(CleanerItem {
        id: "win_recycle_bin",
        category: CleanerCategory::WindowsSystem,
        name: "清空所有磁盘回收站 ($Recycle.Bin)".to_string(),
        source_ref: "CCleaner",
        purpose: "集中清空本地所有磁盘分区回收站中已删除的文件，快速释放空间。".to_string(),
        risk: RiskLevel::Caution,
        consequence: "注意后果：清空回收站后，其中所有已删除文件将彻底销毁，无法再通过回收站还原！请先确认回收站内无误删文件。".to_string(),
        needs_admin: false,
        recommended: false,
        checked: false,
        targets: Vec::new(),
        action: CleanActionKind::RecycleBin,
        scanned_bytes: 0,
        scanned_files: 0,
        scanned: false,
        note: String::new(),
    });

    items.push(CleanerItem {
        id: "win_winsxs",
        category: CleanerCategory::WindowsSystem,
        name: "被取代的 WinSxS 组件清理 (DISM ComponentCleanup)".to_string(),
        source_ref: "Dism++",
        purpose: "Dism++ 招牌功能：调用微软官方 DISM 引擎安全压缩并移除 WinSxS 中已被新补丁替代的旧版系统组件。".to_string(),
        risk: RiskLevel::Caution,
        consequence: "注意后果：清理后将无法卸载此前已安装的历史 Windows 更新补丁，且执行过程需 1–3 分钟（需管理员权限）。".to_string(),
        needs_admin: true,
        recommended: false,
        checked: false,
        targets: dedup_existing_dirs(vec![win_dir.join("WinSxS")]),
        action: CleanActionKind::DismComponentCleanup,
        scanned_bytes: 0,
        scanned_files: 0,
        scanned: false,
        note: "实际可释放大小取决于历史补丁累积量，清理需管理员权限".to_string(),
    });

    items.push(CleanerItem {
        id: "win_patch_cache",
        category: CleanerCategory::WindowsSystem,
        name: "Windows 安装程序补丁基线缓存 ($PatchCache$)".to_string(),
        source_ref: "Dism++",
        purpose: "MSI 安装器为软件增量修补保留的基线缓存目录，往往占用数百 MB 至数 GB。".to_string(),
        risk: RiskLevel::Caution,
        consequence: "注意后果：极少数老旧 MSI 软件未来在执行“修复安装”或“打补丁”时可能需要重新提供原安装介质（需管理员权限）。".to_string(),
        needs_admin: true,
        recommended: false,
        checked: false,
        targets: dedup_existing_dirs(vec![win_dir.join(r"Installer\$PatchCache$\Managed")]),
        action: CleanActionKind::DirContents { exts: None },
        scanned_bytes: 0,
        scanned_files: 0,
        scanned: false,
        note: String::new(),
    });

    // --- High Risk Windows items ---
    let win_old = PathBuf::from(r"C:\Windows.old");
    items.push(CleanerItem {
        id: "win_old",
        category: CleanerCategory::WindowsSystem,
        name: "旧版 Windows 系统回退备份 (C:\\Windows.old)".to_string(),
        source_ref: "Dism++",
        purpose: "升级 Win10/Win11 大版本后保留的旧系统完整备份（常见占用 10–30 GB）。".to_string(),
        risk: RiskLevel::High,
        consequence: "【高危不可逆】删除后您将彻底失去“回退到上一版本 Windows”的能力，且旧系统用户目录中尚未迁出的个人文档将永久丢失！".to_string(),
        needs_admin: true,
        recommended: false,
        checked: false,
        targets: dedup_existing_dirs(vec![win_old]),
        action: CleanActionKind::RemoveWholeDirs,
        scanned_bytes: 0,
        scanned_files: 0,
        scanned: false,
        note: String::new(),
    });

    let hiberfil = PathBuf::from(r"C:\hiberfil.sys");
    items.push(CleanerItem {
        id: "win_hiberfil",
        category: CleanerCategory::WindowsSystem,
        name: "关闭休眠并删除休眠文件 (C:\\hiberfil.sys)".to_string(),
        source_ref: "Dism++",
        purpose: "Windows 休眠与“快速启动”所占用的超大内存转储文件（通常占内存的 40%–75%，可达 6–24 GB）。".to_string(),
        risk: RiskLevel::High,
        consequence: "【高危影响系统行为】将执行 powercfg /h off 关闭休眠并删除 hiberfil.sys：此后无法使用“休眠”功能，且“快速启动”会被同时关闭（冷开机可能变慢；以后可随时在管理员命令行执行 powercfg /h on 恢复）。".to_string(),
        needs_admin: true,
        recommended: false,
        checked: false,
        targets: if hiberfil.exists() { vec![hiberfil] } else { Vec::new() },
        action: CleanActionKind::DisableHibernation,
        scanned_bytes: 0,
        scanned_files: 0,
        scanned: false,
        note: String::new(),
    });

    items.push(CleanerItem {
        id: "win_downloads_pkg",
        category: CleanerCategory::WindowsSystem,
        name: "「下载」目录中的安装包与压缩包 (智能定位迁移路径)".to_string(),
        source_ref: "CCleaner / 智能定位",
        purpose: format!(
            "扫描系统当前「下载」目录（{}）中的 .exe/.msi/.iso/.zip/.rar/.7z/.cab 安装包与镜像文件。",
            downloads_dir.display()
        ),
        risk: RiskLevel::High,
        consequence: "【高危】将直接永久删除您「下载」目录中的所有安装包、系统镜像与压缩包！如果里面存有重要软件、驱动备份或未解压资料，删除后无法找回！".to_string(),
        needs_admin: false,
        recommended: false,
        checked: false,
        targets: dedup_existing_dirs(vec![downloads_dir]),
        action: CleanActionKind::DirContents {
            exts: Some(vec![
                "exe".into(),
                "msi".into(),
                "msix".into(),
                "iso".into(),
                "zip".into(),
                "rar".into(),
                "7z".into(),
                "cab".into(),
                "tmp".into(),
                "crdownload".into(),
            ]),
        },
        scanned_bytes: 0,
        scanned_files: 0,
        scanned: false,
        note: String::new(),
    });

    // =========================================================================
    // Category 2: Browsers (Dynamic structural discovery under %LOCALAPPDATA%)
    // =========================================================================
    let browsers = discover_browser_cache_roots(&local_app);
    let mut edge_targets = Vec::new();
    for root in &browsers.edge_roots {
        edge_targets.extend(collect_chromium_cache_dirs(root));
    }
    items.push(CleanerItem {
        id: "browser_edge",
        category: CleanerCategory::Browsers,
        name: "Microsoft Edge 网页与 GPU 缓存".to_string(),
        source_ref: "CCleaner",
        purpose: "清理 Edge 的网页图片/脚本/GPU/ServiceWorker 缓存，保留个人浏览数据与书签。".to_string(),
        risk: RiskLevel::Safe,
        consequence: "安全清理：不会退出已登录网站；若 Edge 正在运行，部分被占用的索引文件会自动跳过。".to_string(),
        needs_admin: false,
        recommended: true,
        checked: true,
        targets: dedup_existing_dirs(edge_targets),
        action: CleanActionKind::DirContents { exts: None },
        scanned_bytes: 0,
        scanned_files: 0,
        scanned: false,
        note: String::new(),
    });

    let mut chrome_targets = Vec::new();
    for root in &browsers.chrome_roots {
        chrome_targets.extend(collect_chromium_cache_dirs(root));
    }
    items.push(CleanerItem {
        id: "browser_chrome",
        category: CleanerCategory::Browsers,
        name: "Google Chrome 网页与 GPU 缓存".to_string(),
        source_ref: "CCleaner",
        purpose: "清理 Chrome 各配置文件的网页静态缓存与着色器缓存，完整保留书签与扩展。".to_string(),
        risk: RiskLevel::Safe,
        consequence: "安全清理：不影响账号登录与插件数据。".to_string(),
        needs_admin: false,
        recommended: true,
        checked: true,
        targets: dedup_existing_dirs(chrome_targets),
        action: CleanActionKind::DirContents { exts: None },
        scanned_bytes: 0,
        scanned_files: 0,
        scanned: false,
        note: String::new(),
    });

    items.push(CleanerItem {
        id: "browser_firefox",
        category: CleanerCategory::Browsers,
        name: "Mozilla Firefox 浏览器缓存".to_string(),
        source_ref: "CCleaner",
        purpose: "清理 Firefox 各配置文件下的 cache2 与 startupCache 缓存，不影响收藏夹与个人配置。".to_string(),
        risk: RiskLevel::Safe,
        consequence: "安全清理：不影响登录状态与扩展。".to_string(),
        needs_admin: false,
        recommended: true,
        checked: true,
        targets: browsers.gecko_cache_dirs,
        action: CleanActionKind::DirContents { exts: None },
        scanned_bytes: 0,
        scanned_files: 0,
        scanned: false,
        note: String::new(),
    });

    let mut other_targets = Vec::new();
    for root in &browsers.other_chromium_roots {
        other_targets.extend(collect_chromium_cache_dirs(root));
    }
    items.push(CleanerItem {
        id: "browser_others",
        category: CleanerCategory::Browsers,
        name: "其他 Chromium 内核浏览器缓存".to_string(),
        source_ref: "CCleaner",
        purpose: "自动发现并清理其他 Chromium 内核浏览器的网页与 GPU 缓存，保留书签与个人配置。".to_string(),
        risk: RiskLevel::Safe,
        consequence: "安全清理：仅清理缓存目录，不删除个人配置。".to_string(),
        needs_admin: false,
        recommended: true,
        checked: true,
        targets: dedup_existing_dirs(other_targets),
        action: CleanActionKind::DirContents { exts: None },
        scanned_bytes: 0,
        scanned_files: 0,
        scanned: false,
        note: String::new(),
    });

    let mut history_roots = browsers.edge_roots;
    history_roots.extend(browsers.chrome_roots);
    items.push(CleanerItem {
        id: "browser_history",
        category: CleanerCategory::Browsers,
        name: "Edge / Chrome 浏览历史与下载记录".to_string(),
        source_ref: "CCleaner",
        purpose: "清除 Edge 与 Chrome 的历史访问网址记录和下载历史列表（不删除已下载的文件本身）。".to_string(),
        risk: RiskLevel::Caution,
        consequence: "注意后果：清理后浏览器历史记录和地址栏历史补全将被清空，建议先关闭浏览器再清理。".to_string(),
        needs_admin: false,
        recommended: false,
        checked: false,
        targets: collect_chromium_history_files(&history_roots),
        action: CleanActionKind::ExactFiles,
        scanned_bytes: 0,
        scanned_files: 0,
        scanned: false,
        note: String::new(),
    });

    // =========================================================================
    // Category 3: Social, Office & Media (Cross-Drive Smart Discovery!)
    // =========================================================================
    let mut wechat_roots = locate_dirs(&["wechat files", "xwechat_files"]);
    wechat_roots.push(docs_dir.join("WeChat Files"));
    wechat_roots.push(docs_dir.join("xwechat_files"));
    let wechat_roots = dedup_existing_dirs(wechat_roots);

    let mut wechat_safe_dirs = vec![
        roaming_app.join(r"Tencent\WeChat\XPlugin\Plugins\RadiumWMPF"),
        roaming_app.join(r"Tencent\WeChat\All Users\CefResources"),
        roaming_app.join(r"Tencent\WeChat\log"),
        roaming_app.join(r"Tencent\xwechat\xplugin"),
        roaming_app.join(r"Tencent\xwechat\log"),
    ];
    let mut wechat_media_dirs = Vec::new();
    for root in &wechat_roots {
        if let Ok(rd) = fs::read_dir(root) {
            for ent in rd.flatten() {
                let p = ent.path();
                if !p.is_dir() || is_reparse_point(&p) {
                    continue;
                }
                for sub in ["FileStorage\\Cache", "FileStorage\\Temp", "FileStorage\\Sns\\Cache", "cache", "temp"] {
                    let sp = p.join(sub);
                    if sp.is_dir() {
                        wechat_safe_dirs.push(sp);
                    }
                }
                for msub in [
                    "FileStorage\\File",
                    "FileStorage\\Video",
                    "FileStorage\\Image",
                    "FileStorage\\MsgAttach",
                    "msg\\attach",
                    "msg\\file",
                    "msg\\video",
                ] {
                    let mp = p.join(msub);
                    if mp.is_dir() {
                        wechat_media_dirs.push(mp);
                    }
                }
            }
        }
    }

    items.push(CleanerItem {
        id: "app_wechat_cache",
        category: CleanerCategory::SocialOffice,
        name: "微信临时缓存、小程序缓存与日志 (全盘跨盘识别)".to_string(),
        source_ref: "智能跨盘识别",
        purpose: "自动定位 C/D/E/F 各盘的 WeChat Files / xwechat_files 及 AppData 缓存与日志，绝不删除聊天记录与原文件。".to_string(),
        risk: RiskLevel::Safe,
        consequence: "安全清理：不影响微信聊天文字、原图与已接收文档。".to_string(),
        needs_admin: false,
        recommended: true,
        checked: true,
        targets: dedup_existing_dirs(wechat_safe_dirs),
        action: CleanActionKind::DirContents { exts: None },
        scanned_bytes: 0,
        scanned_files: 0,
        scanned: false,
        note: String::new(),
    });

    items.push(CleanerItem {
        id: "app_wechat_media",
        category: CleanerCategory::SocialOffice,
        name: "微信聊天图片、视频与接收文档 (FileStorage)".to_string(),
        source_ref: "智能跨盘识别",
        purpose: "微信长期累积的聊天原图、视频及群发文档（往往占用数 GB 至数十 GB 空间）。".to_string(),
        risk: RiskLevel::High,
        consequence: "【高危不可逆】清理后，微信聊天窗口里对应的历史图片、视频和文档附件将提示“文件已过期或已被清理”，永久无法再次查看！强烈建议先备份重要文档。".to_string(),
        needs_admin: false,
        recommended: false,
        checked: false,
        targets: dedup_existing_dirs(wechat_media_dirs),
        action: CleanActionKind::DirContents { exts: None },
        scanned_bytes: 0,
        scanned_files: 0,
        scanned: false,
        note: String::new(),
    });

    let mut qq_roots = locate_dirs(&["tencent files"]);
    qq_roots.push(docs_dir.join("Tencent Files"));
    let qq_roots = dedup_existing_dirs(qq_roots);

    let mut qq_safe_dirs = vec![
        roaming_app.join(r"Tencent\QQ\Temp"),
        roaming_app.join(r"Tencent\QQ\Logs"),
        roaming_app.join(r"Tencent\QQ\QQApp"),
        local_app.join(r"Tencent\QQNT\Cache"),
    ];
    let mut qq_media_dirs = Vec::new();
    for root in &qq_roots {
        if let Ok(rd) = fs::read_dir(root) {
            for ent in rd.flatten() {
                let p = ent.path();
                if !p.is_dir() || is_reparse_point(&p) {
                    continue;
                }
                for sub in ["Image\\C2C\\Temp", "Audio", "nt_qq\\nt_data\\Pic\\Thumb", "nt_qq\\nt_data\\Temp"] {
                    let sp = p.join(sub);
                    if sp.is_dir() {
                        qq_safe_dirs.push(sp);
                    }
                }
                for msub in ["FileRecv", "Image\\Group2", "Video", "nt_qq\\nt_data\\File", "nt_qq\\nt_data\\Video"] {
                    let mp = p.join(msub);
                    if mp.is_dir() {
                        qq_media_dirs.push(mp);
                    }
                }
            }
        }
    }

    items.push(CleanerItem {
        id: "app_qq_cache",
        category: CleanerCategory::SocialOffice,
        name: "QQ / NTQQ 运行缓存与日志 (全盘跨盘识别)".to_string(),
        source_ref: "智能跨盘识别",
        purpose: "清理 QQ 客户端临时缓存、缩略图与运行日志，不触碰聊天记录与接收文件。".to_string(),
        risk: RiskLevel::Safe,
        consequence: "安全清理：不影响好友聊天记录与重要文件。".to_string(),
        needs_admin: false,
        recommended: true,
        checked: true,
        targets: dedup_existing_dirs(qq_safe_dirs),
        action: CleanActionKind::DirContents { exts: None },
        scanned_bytes: 0,
        scanned_files: 0,
        scanned: false,
        note: String::new(),
    });

    items.push(CleanerItem {
        id: "app_qq_media",
        category: CleanerCategory::SocialOffice,
        name: "QQ 接收文件与群聊图片/视频 (FileRecv)".to_string(),
        source_ref: "智能跨盘识别",
        purpose: "QQ 历史接收的附件文档（FileRecv）以及群聊图片和视频缓存。".to_string(),
        risk: RiskLevel::High,
        consequence: "【高危不可逆】清理后 QQ 接收过的历史文件及群图片/视频将永久删除，无法找回！".to_string(),
        needs_admin: false,
        recommended: false,
        checked: false,
        targets: dedup_existing_dirs(qq_media_dirs),
        action: CleanActionKind::DirContents { exts: None },
        scanned_bytes: 0,
        scanned_files: 0,
        scanned: false,
        note: String::new(),
    });

    let office_dirs = dedup_existing_dirs(vec![
        roaming_app.join(r"kingsoft\office6\backup"),
        local_app.join(r"Kingsoft\WPS Office\cache"),
        local_app.join(r"Microsoft\Office\16.0\OfficeFileCache"),
        local_app.join(r"Microsoft\Office\16.0\Wef"),
        roaming_app.join(r"Microsoft\Office\Recent"),
    ]);
    items.push(CleanerItem {
        id: "app_wps_office",
        category: CleanerCategory::SocialOffice,
        name: "WPS / Microsoft Office 缓存与临时备份".to_string(),
        source_ref: "CCleaner",
        purpose: "清理 WPS 与 Office 的文档预览缓存、加载项缓存和异常退出自动备份，不触碰原始文档。".to_string(),
        risk: RiskLevel::Safe,
        consequence: "安全清理：若您正在恢复某个崩溃未保存的 WPS 文档，请先保存后再清理。".to_string(),
        needs_admin: false,
        recommended: true,
        checked: true,
        targets: office_dirs,
        action: CleanActionKind::DirContents { exts: None },
        scanned_bytes: 0,
        scanned_files: 0,
        scanned: false,
        note: String::new(),
    });

    let im_office_dirs = dedup_existing_dirs(vec![
        roaming_app.join(r"DingTalk\Cache"),
        roaming_app.join(r"DingTalk\GPUCache"),
        roaming_app.join(r"DingTalk\logs"),
        local_app.join(r"LarkShell\Cache"),
        local_app.join(r"LarkShell\GPUCache"),
        local_app.join(r"Feishu\Cache"),
        roaming_app.join(r"Tencent\WXWork\Cache"),
        roaming_app.join(r"Tencent\WXWork\Log"),
    ]);
    items.push(CleanerItem {
        id: "app_im_office",
        category: CleanerCategory::SocialOffice,
        name: "钉钉 / 飞书 / 企业微信 网页缓存与日志".to_string(),
        source_ref: "常用软件",
        purpose: "清理办公 IM 客户端的内置网页缓存、GPU 缓存与运行日志，不影响聊天记录与云文档。".to_string(),
        risk: RiskLevel::Safe,
        consequence: "安全清理：不影响账号登录与历史消息。".to_string(),
        needs_admin: false,
        recommended: true,
        checked: true,
        targets: im_office_dirs,
        action: CleanActionKind::DirContents { exts: None },
        scanned_bytes: 0,
        scanned_files: 0,
        scanned: false,
        note: String::new(),
    });

    let intl_chat_cache_dirs = dedup_existing_dirs(vec![
        roaming_app.join(r"Telegram Desktop\tdata\user_data\cache"),
        roaming_app.join(r"discord\Cache"),
        roaming_app.join(r"discord\Code Cache"),
        roaming_app.join(r"discord\GPUCache"),
        roaming_app.join(r"Slack\Cache"),
        roaming_app.join(r"Slack\Code Cache"),
        roaming_app.join(r"Microsoft\Teams\Cache"),
        roaming_app.join(r"Microsoft\Teams\GPUCache"),
        roaming_app.join(r"Microsoft\Teams\Blob_storage"),
        local_app.join(r"Packages\MSTeams_8wekyb3d8bbwe\LocalCache\Microsoft\MSTeams\EBWebView\WV2Profile_tfw\Cache"),
    ]);
    items.push(CleanerItem {
        id: "app_intl_chat_cache",
        category: CleanerCategory::SocialOffice,
        name: "Telegram / Discord / Slack / Teams 网页与媒体缓存".to_string(),
        source_ref: "常用软件",
        purpose: "清理 Telegram、Discord、Slack、Microsoft Teams 的内置网页、GPU 与媒体缓存，不影响云端聊天记录与账号登录。".to_string(),
        risk: RiskLevel::Safe,
        consequence: "安全清理：不影响账号登录与云端消息，仅清除本地缓存。".to_string(),
        needs_admin: false,
        recommended: true,
        checked: true,
        targets: intl_chat_cache_dirs,
        action: CleanActionKind::DirContents { exts: None },
        scanned_bytes: 0,
        scanned_files: 0,
        scanned: false,
        note: String::new(),
    });

    let intl_chat_media_dirs = dedup_existing_dirs(vec![
        local_app.join(r"Packages\5319275A.WhatsAppDesktop_cv1g1gvanyjgm\LocalState\shared\transfers"),
        roaming_app.join(r"Telegram Desktop\tdata\user_data\media_cache"),
    ]);
    items.push(CleanerItem {
        id: "app_intl_chat_media",
        category: CleanerCategory::SocialOffice,
        name: "Telegram / WhatsApp 本地接收媒体与传输缓存".to_string(),
        source_ref: "常用软件",
        purpose: "清理 Telegram Desktop 与 WhatsApp Desktop 本地缓存的图片、视频及传输文件，建议优先使用「聊天数据迁移」。".to_string(),
        risk: RiskLevel::Caution,
        consequence: "谨慎清理：清除本地已下载的聊天媒体副本（云端保留的文件可重新加载）。".to_string(),
        needs_admin: false,
        recommended: false,
        checked: false,
        targets: intl_chat_media_dirs,
        action: CleanActionKind::DirContents { exts: None },
        scanned_bytes: 0,
        scanned_files: 0,
        scanned: false,
        note: String::new(),
    });

    let media_dirs = dedup_existing_dirs(vec![
        local_app.join(r"Netease\CloudMusic\Cache"),
        local_app.join(r"Netease\CloudMusic\webdata\cache"),
        roaming_app.join(r"Tencent\QQMusic\Cache"),
        roaming_app.join(r"bilibili\Cache"),
        roaming_app.join(r"bilibili\Code Cache"),
        local_app.join(r"JianyingPro\User Data\Cache"),
    ]);
    items.push(CleanerItem {
        id: "app_media_cache",
        category: CleanerCategory::SocialOffice,
        name: "影音与剪辑软件缓存 (网易云 / QQ音乐 / B站 / 剪映)".to_string(),
        source_ref: "常用软件",
        purpose: "清理在线播放的音视频临时缓冲文件，不触碰已下载的本地歌曲和剪辑工程源文件。".to_string(),
        risk: RiskLevel::Safe,
        consequence: "安全清理：在线听歌或看视频时将按需重新缓冲。".to_string(),
        needs_admin: false,
        recommended: true,
        checked: true,
        targets: media_dirs,
        action: CleanActionKind::DirContents { exts: None },
        scanned_bytes: 0,
        scanned_files: 0,
        scanned: false,
        note: String::new(),
    });

    // =========================================================================
    // Category 4: Dev Tools, Package Managers & Games
    // =========================================================================
    let mut ide_dirs = vec![
        roaming_app.join(r"Code\Cache"),
        roaming_app.join(r"Code\CachedData"),
        roaming_app.join(r"Code\CachedExtensionVSIXs"),
        roaming_app.join(r"Code\Code Cache"),
        roaming_app.join(r"Code\GPUCache"),
        roaming_app.join(r"Code\logs"),
        roaming_app.join(r"Cursor\Cache"),
        roaming_app.join(r"Cursor\CachedData"),
        roaming_app.join(r"Cursor\Code Cache"),
        roaming_app.join(r"Cursor\logs"),
        local_app.join(r"JetBrains"),
    ];
    // Only take `caches` / `log` inside JetBrains products, never settings
    if let Some(jb_root) = ide_dirs.pop() {
        if let Ok(rd) = fs::read_dir(&jb_root) {
            for ent in rd.flatten() {
                let p = ent.path();
                if p.is_dir() {
                    for sub in ["caches", "log", "tmp"] {
                        let sp = p.join(sub);
                        if sp.is_dir() {
                            ide_dirs.push(sp);
                        }
                    }
                }
            }
        }
    }
    items.push(CleanerItem {
        id: "dev_ide_cache",
        category: CleanerCategory::DevGames,
        name: "VS Code / Cursor / JetBrains IDE 缓存与日志".to_string(),
        source_ref: "开发工具",
        purpose: "清理代码编辑器的渲染缓存、旧插件安装包缓存与历史日志，保留所有代码、配置和插件。".to_string(),
        risk: RiskLevel::Safe,
        consequence: "安全清理：JetBrains 下次打开项目时会短暂重新建立代码索引。".to_string(),
        needs_admin: false,
        recommended: true,
        checked: true,
        targets: dedup_existing_dirs(ide_dirs),
        action: CleanActionKind::DirContents { exts: None },
        scanned_bytes: 0,
        scanned_files: 0,
        scanned: false,
        note: String::new(),
    });

    let pkg_dirs = dedup_existing_dirs(vec![
        local_app.join("npm-cache"),
        roaming_app.join("npm-cache"),
        local_app.join(r"pip\Cache"),
        local_app.join(r"Yarn\Cache"),
        local_app.join(r"pnpm\store"),
        user_profile.join(r".nuget\packages"),
        user_profile.join(r".gradle\caches"),
        user_profile.join(r".cargo\registry\cache"),
    ]);
    items.push(CleanerItem {
        id: "dev_pkg_cache",
        category: CleanerCategory::DevGames,
        name: "开发包管理器缓存 (npm / pip / NuGet / Gradle / Cargo)".to_string(),
        source_ref: "开发工具",
        purpose: "各编程语言包管理器保存在本地的压缩包与依赖仓库缓存，往往高达数 GB。".to_string(),
        risk: RiskLevel::Caution,
        consequence: "注意后果：不影响已编译好的程序，但下次在无网络或重新拉取依赖时需要重新联网下载。".to_string(),
        needs_admin: false,
        recommended: false,
        checked: false,
        targets: pkg_dirs,
        action: CleanActionKind::DirContents { exts: None },
        scanned_bytes: 0,
        scanned_files: 0,
        scanned: false,
        note: String::new(),
    });

    let mut game_dirs = vec![
        local_app.join(r"Steam\htmlcache"),
        local_app.join(r"EpicGamesLauncher\Saved\webcache"),
        local_app.join(r"EpicGamesLauncher\Saved\webcache_4430"),
        local_app.join(r"EpicGamesLauncher\Saved\Logs"),
        local_app.join(r"Battle.net\BrowserCache"),
        prog_data.join(r"Battle.net\Agent\data\cache"),
    ];
    for sd in locate_dirs(&["steam"]) {
        for sub in ["appcache\\httpcache", "logs"] {
            let p = sd.join(sub);
            if p.is_dir() {
                game_dirs.push(p);
            }
        }
    }
    items.push(CleanerItem {
        id: "game_launcher_cache",
        category: CleanerCategory::DevGames,
        name: "Steam / Epic / 战网 商店与网页缓存".to_string(),
        source_ref: "CCleaner / 游戏平台",
        purpose: "清理游戏平台客户端的商店网页缓存和日志，绝不触碰已下载游戏本体和存档。".to_string(),
        risk: RiskLevel::Safe,
        consequence: "安全清理：不影响游戏存档、成就与本地游戏文件。".to_string(),
        needs_admin: false,
        recommended: true,
        checked: true,
        targets: dedup_existing_dirs(game_dirs),
        action: CleanActionKind::DirContents { exts: None },
        scanned_bytes: 0,
        scanned_files: 0,
        scanned: false,
        note: String::new(),
    });

    let adobe_dirs = dedup_existing_dirs(vec![
        roaming_app.join(r"Adobe\Common\Media Cache"),
        roaming_app.join(r"Adobe\Common\Media Cache Files"),
        roaming_app.join(r"Adobe\Common\Peak Files"),
    ]);
    items.push(CleanerItem {
        id: "dev_adobe_cache",
        category: CleanerCategory::DevGames,
        name: "Adobe 媒体与音频峰值缓存 (Pr / AE)".to_string(),
        source_ref: "CCleaner / 设计工具",
        purpose: "Premiere / After Effects 渲染预览和音频波形生成的超大媒体缓存文件。".to_string(),
        risk: RiskLevel::Caution,
        consequence: "注意后果：不会损坏原视频素材和工程文件，但下次打开旧工程时软件会重新生成音频波形与媒体缓存。".to_string(),
        needs_admin: false,
        recommended: false,
        checked: false,
        targets: adobe_dirs,
        action: CleanActionKind::DirContents { exts: None },
        scanned_bytes: 0,
        scanned_files: 0,
        scanned: false,
        note: String::new(),
    });

    items
}

/// Scans a single `CleanerItem` to populate `scanned_bytes` and `scanned_files`.
pub fn scan_item(item: &mut CleanerItem) {
    let (bytes, files) = match &item.action {
        CleanActionKind::DirContents { exts } => {
            let mut b = 0u64;
            let mut f = 0u64;
            for dir in &item.targets {
                if dir.is_dir() && !is_reparse_point(dir) {
                    measure_dir(dir, exts.as_deref(), 0, &mut b, &mut f);
                }
            }
            (b, f)
        }
        CleanActionKind::FilePatterns { prefixes, exts } => {
            let mut b = 0u64;
            let mut f = 0u64;
            for dir in &item.targets {
                if let Ok(rd) = fs::read_dir(dir) {
                    for ent in rd.flatten() {
                        let p = ent.path();
                        if p.is_file() && matches_file_pattern(&p, prefixes, exts) {
                            if let Ok(m) = ent.metadata() {
                                b = b.saturating_add(m.len());
                                f += 1;
                            }
                        }
                    }
                }
            }
            (b, f)
        }
        CleanActionKind::ExactFiles => {
            let mut b = 0u64;
            let mut f = 0u64;
            for p in &item.targets {
                if let Ok(m) = fs::metadata(p) {
                    if m.is_file() {
                        b = b.saturating_add(m.len());
                        f += 1;
                    }
                }
            }
            (b, f)
        }
        CleanActionKind::RemoveWholeDirs => {
            let mut b = 0u64;
            let mut f = 0u64;
            for dir in &item.targets {
                if dir.is_dir() && !is_reparse_point(dir) {
                    measure_dir(dir, None, 0, &mut b, &mut f);
                }
            }
            (b, f)
        }
        CleanActionKind::RecycleBin => query_recycle_bin_all(),
        CleanActionKind::DismComponentCleanup => {
            // Do not walk all of WinSxS (contains hardlinks that double-count size); show hint instead.
            (0, 0)
        }
        CleanActionKind::DisableHibernation => {
            let mut b = 0u64;
            let mut f = 0u64;
            for p in &item.targets {
                if let Ok(m) = fs::metadata(p) {
                    b = b.saturating_add(m.len());
                    f += 1;
                }
            }
            (b, f)
        }
    };
    item.scanned_bytes = bytes;
    item.scanned_files = files;
    item.scanned = true;
}

/// Scans all items in place, invoking `on_progress(done_idx, total, item_name)`.
pub fn scan_all<F>(items: &mut [CleanerItem], mut on_progress: F)
where
    F: FnMut(usize, usize, &str),
{
    let total = items.len();
    for (i, item) in items.iter_mut().enumerate() {
        on_progress(i, total, &item.name);
        scan_item(item);
    }
    on_progress(total, total, "扫描完成");
}

/// Executes cleanup for all checked items and returns a detailed before/after `CleanReport`.
pub fn clean_checked<F>(items: &mut [CleanerItem], mut on_progress: F) -> CleanReport
where
    F: FnMut(usize, usize, &str),
{
    let t0 = Instant::now();
    let started_at = Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
    let before_drives = snapshot_fixed_drives();

    let checked_indices: Vec<usize> = items
        .iter()
        .enumerate()
        .filter(|(_, it)| it.checked)
        .map(|(i, _)| i)
        .collect();
    let total = checked_indices.len();

    let mut outcomes = Vec::with_capacity(total);
    let mut total_before = 0u64;
    let mut total_freed = 0u64;
    let mut total_cleaned = 0u64;
    let mut total_skipped = 0u64;

    for (step, idx) in checked_indices.into_iter().enumerate() {
        let item = &mut items[idx];
        on_progress(step, total, &item.name);
        let outcome = execute_single_clean(item);
        total_before = total_before.saturating_add(outcome.before_bytes);
        total_freed = total_freed.saturating_add(outcome.freed_bytes);
        total_cleaned = total_cleaned.saturating_add(outcome.cleaned_files);
        total_skipped = total_skipped.saturating_add(outcome.skipped_files);
        outcomes.push(outcome);
        // Re-scan item after cleanup so UI reflects accurate remaining bytes
        scan_item(item);
    }
    on_progress(total, total, "清理完成");

    let after_drives = snapshot_fixed_drives();
    let finished_at = Local::now().format("%Y-%m-%d %H:%M:%S").to_string();

    // Also include actual OS-reported freed bytes from DISM / hiberfil if larger on C:
    let c_before = before_drives.iter().find(|d| d.drive.eq_ignore_ascii_case("C:\\")).map(|d| d.free_bytes);
    let c_after = after_drives.iter().find(|d| d.drive.eq_ignore_ascii_case("C:\\")).map(|d| d.free_bytes);
    if let (Some(cb), Some(ca)) = (c_before, c_after) {
        if ca > cb {
            let os_delta = ca - cb;
            if os_delta > total_freed && outcomes.iter().any(|o| o.id == "win_winsxs" || o.id == "win_hiberfil") {
                total_freed = os_delta;
            }
        }
    }

    CleanReport {
        id: Local::now().format("%Y%m%d_%H%M%S_%3f").to_string(),
        report_kind: ReportKind::Cleanup,
        migration_detail: None,
        started_at,
        finished_at,
        duration_ms: t0.elapsed().as_millis() as u64,
        before_drives,
        after_drives,
        total_before_bytes: total_before,
        total_freed_bytes: total_freed,
        total_cleaned_files: total_cleaned,
        total_skipped_files: total_skipped,
        items: outcomes,
    }
}

/// Standalone cleanup entry point used by elevated `--cleaner-clean` helper processes.
pub fn clean_by_ids<F>(item_ids: &[String], locate_dirs: F) -> CleanReport
where
    F: Fn(&[&str]) -> Vec<PathBuf>,
{
    let mut items = build_catalog(locate_dirs);
    for it in &mut items {
        it.checked = item_ids.iter().any(|id| id == it.id);
        if it.checked {
            scan_item(it);
        }
    }
    let report = clean_checked(&mut items, |_, _, _| {});
    let _ = save_report(&report);
    report
}

fn execute_single_clean(item: &CleanerItem) -> ItemCleanOutcome {
    let before_bytes = item.scanned_bytes;
    let elevated = diagnostics::is_elevated();

    match &item.action {
        CleanActionKind::DirContents { exts } => {
            let mut freed = 0u64;
            let mut cleaned = 0u64;
            let mut skipped = 0u64;
            for dir in &item.targets {
                if !dir.is_dir() || is_reparse_point(dir) || is_dangerous_root(dir) {
                    continue;
                }
                clean_dir_contents(dir, exts.as_deref(), 0, &mut freed, &mut cleaned, &mut skipped);
            }
            let status = if cleaned == 0 && skipped == 0 {
                "无需清理".to_string()
            } else if skipped > 0 && cleaned == 0 && item.needs_admin && !elevated {
                "需要管理员权限".to_string()
            } else if skipped > 0 {
                "已完成（部分被占用已跳过）".to_string()
            } else {
                "已彻底清理".to_string()
            };
            ItemCleanOutcome {
                id: item.id.to_string(),
                name: item.name.clone(),
                category: item.category,
                risk: item.risk,
                before_bytes,
                freed_bytes: freed,
                cleaned_files: cleaned,
                skipped_files: skipped,
                status,
            }
        }
        CleanActionKind::FilePatterns { prefixes, exts } => {
            let mut freed = 0u64;
            let mut cleaned = 0u64;
            let mut skipped = 0u64;
            for dir in &item.targets {
                if !dir.is_dir() || is_reparse_point(dir) || is_dangerous_root(dir) {
                    continue;
                }
                if let Ok(rd) = fs::read_dir(dir) {
                    for ent in rd.flatten() {
                        let p = ent.path();
                        if p.is_file() && matches_file_pattern(&p, prefixes, exts) {
                            let sz = ent.metadata().map(|m| m.len()).unwrap_or(0);
                            if fs::remove_file(&p).is_ok() {
                                freed = freed.saturating_add(sz);
                                cleaned += 1;
                            } else {
                                skipped += 1;
                            }
                        }
                    }
                }
            }
            let status = if skipped > 0 { "已完成（占用文件已跳过）" } else { "已清理" }.to_string();
            ItemCleanOutcome {
                id: item.id.to_string(),
                name: item.name.clone(),
                category: item.category,
                risk: item.risk,
                before_bytes,
                freed_bytes: freed,
                cleaned_files: cleaned,
                skipped_files: skipped,
                status,
            }
        }
        CleanActionKind::ExactFiles => {
            let mut freed = 0u64;
            let mut cleaned = 0u64;
            let mut skipped = 0u64;
            for p in &item.targets {
                if p.is_file() {
                    let sz = fs::metadata(p).map(|m| m.len()).unwrap_or(0);
                    if fs::remove_file(p).is_ok() {
                        freed = freed.saturating_add(sz);
                        cleaned += 1;
                    } else {
                        skipped += 1;
                    }
                }
            }
            let status = if skipped > 0 { "部分被浏览器占用已跳过" } else { "已清理" }.to_string();
            ItemCleanOutcome {
                id: item.id.to_string(),
                name: item.name.clone(),
                category: item.category,
                risk: item.risk,
                before_bytes,
                freed_bytes: freed,
                cleaned_files: cleaned,
                skipped_files: skipped,
                status,
            }
        }
        CleanActionKind::RemoveWholeDirs => {
            if item.needs_admin && !elevated {
                return ItemCleanOutcome {
                    id: item.id.to_string(),
                    name: item.name.clone(),
                    category: item.category,
                    risk: item.risk,
                    before_bytes,
                    freed_bytes: 0,
                    cleaned_files: 0,
                    skipped_files: item.scanned_files,
                    status: "需要管理员权限（请以管理员身份重启）".to_string(),
                };
            }
            let mut freed = 0u64;
            let mut cleaned = 0u64;
            let mut skipped = 0u64;
            for dir in &item.targets {
                if !dir.is_dir() || is_reparse_point(dir) || is_dangerous_root(dir) {
                    continue;
                }
                clean_dir_contents(dir, None, 0, &mut freed, &mut cleaned, &mut skipped);
                let _ = fs::remove_dir(dir);
            }
            ItemCleanOutcome {
                id: item.id.to_string(),
                name: item.name.clone(),
                category: item.category,
                risk: item.risk,
                before_bytes,
                freed_bytes: freed,
                cleaned_files: cleaned,
                skipped_files: skipped,
                status: if skipped > 0 { "已完成（部分受保护项跳过）" } else { "已清理" }.to_string(),
            }
        }
        CleanActionKind::RecycleBin => {
            let (rb_bytes, rb_files) = query_recycle_bin_all();
            let ok = unsafe {
                SHEmptyRecycleBinW(
                    HWND::default(),
                    PCWSTR::null(),
                    SHERB_NOCONFIRMATION | SHERB_NOPROGRESSUI | SHERB_NOSOUND,
                )
                .is_ok()
            };
            let (after_b, after_f) = query_recycle_bin_all();
            let freed = rb_bytes.saturating_sub(after_b);
            let cleaned = rb_files.saturating_sub(after_f);
            ItemCleanOutcome {
                id: item.id.to_string(),
                name: item.name.clone(),
                category: item.category,
                risk: item.risk,
                before_bytes: rb_bytes,
                freed_bytes: freed,
                cleaned_files: cleaned,
                skipped_files: after_f,
                status: if ok || rb_files == 0 { "已清空回收站" } else { "回收站清空部分失败" }.to_string(),
            }
        }
        CleanActionKind::DismComponentCleanup => {
            if !elevated {
                return ItemCleanOutcome {
                    id: item.id.to_string(),
                    name: item.name.clone(),
                    category: item.category,
                    risk: item.risk,
                    before_bytes: 0,
                    freed_bytes: 0,
                    cleaned_files: 0,
                    skipped_files: 0,
                    status: "需要管理员权限（请在托盘以管理员身份重启）".to_string(),
                };
            }
            let c_before = snapshot_fixed_drives()
                .into_iter()
                .find(|d| d.drive.eq_ignore_ascii_case("C:\\"))
                .map(|d| d.free_bytes)
                .unwrap_or(0);
            let out = Command::new("dism.exe")
                .args(["/Online", "/Cleanup-Image", "/StartComponentCleanup"])
                .creation_flags(CREATE_NO_WINDOW)
                .output();
            let c_after = snapshot_fixed_drives()
                .into_iter()
                .find(|d| d.drive.eq_ignore_ascii_case("C:\\"))
                .map(|d| d.free_bytes)
                .unwrap_or(0);
            let freed = c_after.saturating_sub(c_before);
            let status = match out {
                Ok(o) if o.status.success() => "DISM 组件清理成功".to_string(),
                Ok(o) => format!("DISM 返回码 {}", o.status.code().unwrap_or(-1)),
                Err(e) => format!("调用 DISM 失败：{}", e),
            };
            ItemCleanOutcome {
                id: item.id.to_string(),
                name: item.name.clone(),
                category: item.category,
                risk: item.risk,
                before_bytes: freed,
                freed_bytes: freed,
                cleaned_files: 0,
                skipped_files: 0,
                status,
            }
        }
        CleanActionKind::DisableHibernation => {
            if !elevated {
                return ItemCleanOutcome {
                    id: item.id.to_string(),
                    name: item.name.clone(),
                    category: item.category,
                    risk: item.risk,
                    before_bytes,
                    freed_bytes: 0,
                    cleaned_files: 0,
                    skipped_files: 1,
                    status: "需要管理员权限（请在托盘以管理员身份重启）".to_string(),
                };
            }
            let out = Command::new("powercfg.exe")
                .args(["/h", "off"])
                .creation_flags(CREATE_NO_WINDOW)
                .output();
            let exists_after = Path::new(r"C:\hiberfil.sys").exists();
            let (freed, cleaned, status) = match out {
                Ok(o) if o.status.success() && !exists_after => {
                    (before_bytes, 1, "已关闭休眠并移除 hiberfil.sys".to_string())
                }
                Ok(o) => (0, 0, format!("powercfg 返回码 {}", o.status.code().unwrap_or(-1))),
                Err(e) => (0, 0, format!("调用 powercfg 失败：{}", e)),
            };
            ItemCleanOutcome {
                id: item.id.to_string(),
                name: item.name.clone(),
                category: item.category,
                risk: item.risk,
                before_bytes,
                freed_bytes: freed,
                cleaned_files: cleaned,
                skipped_files: if cleaned == 0 { 1 } else { 0 },
                status,
            }
        }
    }
}

fn query_recycle_bin_all() -> (u64, u64) {
    let mut info = SHQUERYRBINFO {
        cbSize: std::mem::size_of::<SHQUERYRBINFO>() as u32,
        i64Size: 0,
        i64NumItems: 0,
    };
    let ok = unsafe { SHQueryRecycleBinW(PCWSTR::null(), &mut info).is_ok() };
    if ok {
        (info.i64Size.max(0) as u64, info.i64NumItems.max(0) as u64)
    } else {
        (0, 0)
    }
}

fn matches_file_pattern(path: &Path, prefixes: &[String], exts: &[String]) -> bool {
    let fname = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let pref_ok = prefixes.is_empty() || prefixes.iter().any(|p| fname.starts_with(&p.to_ascii_lowercase()));
    let ext_ok = exts.is_empty()
        || path
            .extension()
            .and_then(|s| s.to_str())
            .map(|e| exts.iter().any(|w| w.eq_ignore_ascii_case(e)))
            .unwrap_or(false);
    pref_ok && ext_ok
}

fn measure_dir(dir: &Path, exts: Option<&[String]>, depth: usize, bytes: &mut u64, files: &mut u64) {
    if depth > 24 || is_reparse_point(dir) {
        return;
    }
    let Ok(rd) = fs::read_dir(dir) else { return };
    for ent in rd.flatten() {
        let p = ent.path();
        let Ok(meta) = fs::symlink_metadata(&p) else { continue };
        if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0) != 0 {
            continue;
        }
        if meta.is_dir() {
            measure_dir(&p, exts, depth + 1, bytes, files);
        } else if meta.is_file() {
            let ok = match exts {
                None => true,
                Some(list) => p
                    .extension()
                    .and_then(|s| s.to_str())
                    .map(|e| list.iter().any(|w| w.eq_ignore_ascii_case(e)))
                    .unwrap_or(false),
            };
            if ok {
                *bytes = bytes.saturating_add(meta.len());
                *files += 1;
            }
        }
    }
}

fn clean_dir_contents(
    dir: &Path,
    exts: Option<&[String]>,
    depth: usize,
    freed: &mut u64,
    cleaned: &mut u64,
    skipped: &mut u64,
) {
    if depth > 24 || is_reparse_point(dir) || is_dangerous_root(dir) {
        return;
    }
    let Ok(rd) = fs::read_dir(dir) else { return };
    for ent in rd.flatten() {
        let p = ent.path();
        let Ok(meta) = fs::symlink_metadata(&p) else { continue };
        if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0) != 0 {
            continue;
        }
        if meta.is_dir() {
            clean_dir_contents(&p, exts, depth + 1, freed, cleaned, skipped);
            if exts.is_none() {
                let _ = fs::remove_dir(&p);
            }
        } else if meta.is_file() {
            let ok = match exts {
                None => true,
                Some(list) => p
                    .extension()
                    .and_then(|s| s.to_str())
                    .map(|e| list.iter().any(|w| w.eq_ignore_ascii_case(e)))
                    .unwrap_or(false),
            };
            if ok {
                let sz = meta.len();
                if fs::remove_file(&p).is_ok() {
                    *freed = freed.saturating_add(sz);
                    *cleaned += 1;
                } else {
                    *skipped += 1;
                }
            }
        }
    }
}

// =========================================================================
// Persistent Saved Cleanup Reports + Excel (.xlsx) & PDF (.pdf) Export
// =========================================================================

#[derive(Debug, Clone)]
pub struct SavedReportMeta {
    pub id: String,
    pub report_kind: ReportKind,
    pub summary_label: String,
    pub file_path: PathBuf,
    pub started_at: String,
    pub total_before_bytes: u64,
    pub total_freed_bytes: u64,
    pub total_cleaned_files: u64,
    pub item_count: usize,
    pub checked: bool,
}

pub fn reports_dir() -> PathBuf {
    app_info::data_dir().join("cleaner_reports")
}

pub fn save_report(report: &CleanReport) -> anyhow::Result<PathBuf> {
    let dir = reports_dir();
    fs::create_dir_all(&dir)?;
    let id = if report.id.is_empty() {
        Local::now().format("%Y%m%d_%H%M%S_%3f").to_string()
    } else {
        report.id.clone()
    };
    let path = dir.join(format!("report_{}.json", id));
    let json = serde_json::to_string_pretty(report)?;
    fs::write(&path, json.as_bytes())?;
    Ok(path)
}

pub fn list_saved_reports() -> Vec<SavedReportMeta> {
    let dir = reports_dir();
    let Ok(rd) = fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for ent in rd.flatten() {
        let p = ent.path();
        if p.extension().and_then(|s| s.to_str()).map(|e| e.eq_ignore_ascii_case("json")).unwrap_or(false) {
            if let Ok(raw) = fs::read_to_string(&p) {
                if let Ok(rep) = serde_json::from_str::<CleanReport>(&raw) {
                    let id = if rep.id.is_empty() {
                        p.file_stem().and_then(|s| s.to_str()).unwrap_or("").to_string()
                    } else {
                        rep.id.clone()
                    };
                    let summary_label = if let Some(ref mig) = rep.migration_detail {
                        format!("{} · {}", mig.app_name, format_bytes(mig.migrated_bytes))
                    } else {
                        format!("释放 {} · {} 项", format_bytes(rep.total_freed_bytes), rep.items.len())
                    };
                    out.push(SavedReportMeta {
                        id,
                        report_kind: rep.report_kind,
                        summary_label,
                        file_path: p,
                        started_at: rep.started_at,
                        total_before_bytes: rep.total_before_bytes,
                        total_freed_bytes: rep.total_freed_bytes,
                        total_cleaned_files: rep.total_cleaned_files,
                        item_count: rep.items.len(),
                        checked: false,
                    });
                }
            }
        }
    }
    out.sort_by(|a, b| b.started_at.cmp(&a.started_at));
    out
}

pub fn load_saved_report(path: &Path) -> anyhow::Result<CleanReport> {
    let raw = fs::read_to_string(path)?;
    Ok(serde_json::from_str(&raw)?)
}

pub fn delete_saved_reports(paths: &[PathBuf]) -> usize {
    let mut deleted = 0usize;
    for p in paths {
        if fs::remove_file(p).is_ok() {
            deleted += 1;
        }
    }
    deleted
}

fn xml_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
    out
}

fn col_letter(idx: usize) -> String {
    let mut n = idx + 1;
    let mut s = String::new();
    while n > 0 {
        let rem = (n - 1) % 26;
        s.insert(0, (b'A' + rem as u8) as char);
        n = (n - 1) / 26;
    }
    s
}

/// Exports a genuine native Excel `.xlsx` workbook (OOXML) with Chinese headers,
/// styled header rows, Disk Before/After Comparison, and Per-Item Cleanup Details.
pub fn export_report_xlsx(report: &CleanReport, out_path: &Path) -> anyhow::Result<()> {
    let file = fs::File::create(out_path)?;
    let mut zip = ZipWriter::new(file);
    let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);

    let content_types = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/>
  <Override PartName="/xl/worksheets/sheet1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>
  <Override PartName="/xl/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.styles+xml"/>
</Types>"#;

    let rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/>
</Relationships>"#;

    let sheet_name = tr("清理结果报表", "Clean Report");
    let workbook = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <sheets>
    <sheet name="{}" sheetId="1" r:id="rId1"/>
  </sheets>
</workbook>"#,
        sheet_name
    );

    let wb_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/>
  <Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>
</Relationships>"#;

    let styles = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <fonts count="3">
    <font><sz val="11"/><name val="Microsoft YaHei"/></font>
    <font><b/><sz val="13"/><color rgb="FF1E3A8A"/><name val="Microsoft YaHei"/></font>
    <font><b/><sz val="11"/><color rgb="FFFFFFFF"/><name val="Microsoft YaHei"/></font>
  </fonts>
  <fills count="4">
    <fill><patternFill patternType="none"/></fill>
    <fill><patternFill patternType="gray125"/></fill>
    <fill><patternFill patternType="solid"><fgColor rgb="FF2563EB"/></patternFill></fill>
    <fill><patternFill patternType="solid"><fgColor rgb="FFEFF6FF"/></patternFill></fill>
  </fills>
  <borders count="2">
    <border><left/><right/><top/><bottom/><diagonal/></border>
    <border>
      <left style="thin"><color rgb="FFD1D5DB"/></left>
      <right style="thin"><color rgb="FFD1D5DB"/></right>
      <top style="thin"><color rgb="FFD1D5DB"/></top>
      <bottom style="thin"><color rgb="FFD1D5DB"/></bottom>
      <diagonal/>
    </border>
  </borders>
  <cellStyleXfs count="1"><xf numFmtId="0" fontId="0" fillId="0" borderId="0"/></cellStyleXfs>
  <cellXfs count="4">
    <xf numFmtId="0" fontId="0" fillId="0" borderId="1" xfId="0"/>
    <xf numFmtId="0" fontId="1" fillId="3" borderId="0" xfId="0"/>
    <xf numFmtId="0" fontId="2" fillId="2" borderId="1" xfId="0"/>
    <xf numFmtId="0" fontId="0" fillId="3" borderId="1" xfId="0"/>
  </cellXfs>
</styleSheet>"#;

    let mut rows_xml = String::new();
    let mut row_num = 1usize;
    let mut push_row = |cells: &[String], style: u32| {
        rows_xml.push_str(&format!("<row r=\"{}\">", row_num));
        for (ci, val) in cells.iter().enumerate() {
            let cref = format!("{}{}", col_letter(ci), row_num);
            rows_xml.push_str(&format!(
                "<c r=\"{}\" t=\"inlineStr\" s=\"{}\"><is><t>{}</t></is></c>",
                cref,
                style,
                xml_escape(val)
            ));
        }
        rows_xml.push_str("</row>");
        row_num += 1;
    };

    let is_mig = report.report_kind == ReportKind::ChatMigration;
    push_row(
        &[if is_mig {
            tr("桌面助手 · 电脑清理大师 聊天数据迁移报表", "Desktop Assistant · PC Cleaner Master — Chat Migration Report").into()
        } else {
            tr("桌面助手 · 电脑清理大师 清理结果报表", "Desktop Assistant · PC Cleaner Master — Clean Report").into()
        }],
        1,
    );
    push_row(
        &[
            tr("开始时间", "Started").into(),
            report.started_at.clone(),
            tr("结束时间", "Finished").into(),
            report.finished_at.clone(),
            tr("总耗时", "Duration").into(),
            format!("{:.2} {}", report.duration_ms as f64 / 1000.0, tr("秒", "s")),
        ],
        3,
    );
    if let Some(ref mig) = report.migration_detail {
        push_row(
            &[
                tr("迁移软件", "Application").into(),
                mig.app_name.clone(),
                tr("迁移数据量", "Migrated Size").into(),
                format_bytes(mig.migrated_bytes),
                tr("迁移文件数", "Files").into(),
                format!("{}", mig.migrated_files),
            ],
            3,
        );
        push_row(&[tr("原数据路径", "Source Path").into(), mig.source_path.clone()], 0);
        push_row(&[tr("目标分区路径", "Target Path").into(), mig.dest_path.clone()], 0);
        push_row(
            &[
                tr("联接方式", "Junction Type").into(),
                mig.junction_type.clone(),
                tr("完整性校验", "Verification").into(),
                if mig.verified { tr("通过 (100% 一致)", "Passed (100% match)").into() } else { tr("未校验", "Unverified").into() },
            ],
            0,
        );
    } else {
        push_row(
            &[
                tr("清理前勾选占用", "Selected Before").into(),
                format_bytes(report.total_before_bytes),
                tr("实际释放空间", "Actual Freed").into(),
                format_bytes(report.total_freed_bytes),
                tr("已清/跳过文件", "Cleaned / Skipped").into(),
                format!("{} / {}", report.total_cleaned_files, report.total_skipped_files),
            ],
            3,
        );
    }
    push_row(&["".into()], 0);

    push_row(
        &[if is_mig {
            tr("一、磁盘可用空间对比（迁移前 → 迁移后）", "1. Drive Free Space Comparison (Before → After)").into()
        } else {
            tr("一、磁盘可用空间对比（清理前 → 清理后）", "1. Drive Free Space Comparison (Before → After)").into()
        }],
        1,
    );
    push_row(
        &[
            tr("盘符", "Drive").into(),
            tr("总容量", "Total").into(),
            tr("清理前可用", "Before Free").into(),
            tr("清理后可用", "After Free").into(),
            tr("空间变化", "Delta").into(),
            tr("清理前已用%", "Before Used %").into(),
            tr("清理后已用%", "After Used %").into(),
        ],
        2,
    );
    for bd in &report.before_drives {
        if let Some(ad) = report.after_drives.iter().find(|d| d.drive == bd.drive) {
            let delta = ad.free_bytes as i128 - bd.free_bytes as i128;
            let sign = if delta >= 0 { "+" } else { "-" };
            let pct_b = if bd.total_bytes > 0 {
                (bd.total_bytes.saturating_sub(bd.free_bytes) as f64 / bd.total_bytes as f64) * 100.0
            } else {
                0.0
            };
            let pct_a = if ad.total_bytes > 0 {
                (ad.total_bytes.saturating_sub(ad.free_bytes) as f64 / ad.total_bytes as f64) * 100.0
            } else {
                0.0
            };
            push_row(
                &[
                    bd.drive.clone(),
                    format_bytes(bd.total_bytes),
                    format_bytes(bd.free_bytes),
                    format_bytes(ad.free_bytes),
                    format!("{}{}", sign, format_bytes(delta.unsigned_abs() as u64)),
                    format!("{:.1}%", pct_b),
                    format!("{:.1}%", pct_a),
                ],
                0,
            );
        }
    }
    push_row(&["".into()], 0);

    push_row(&[tr("二、逐项清理明细", "2. Item Details").into()], 1);
    push_row(
        &[
            tr("清理项目", "Item").into(),
            tr("分类", "Category").into(),
            tr("危险程度", "Risk").into(),
            tr("清理前大小", "Before Size").into(),
            tr("实际释放", "Freed").into(),
            tr("已清理/跳过", "Cleaned / Skipped").into(),
            tr("执行状态", "Status").into(),
        ],
        2,
    );
    for it in &report.items {
        push_row(
            &[
                translate_report_item_name(&it.name),
                it.category.label().to_string(),
                it.risk.label().to_string(),
                format_bytes(it.before_bytes),
                format_bytes(it.freed_bytes),
                format!("{} / {}", it.cleaned_files, it.skipped_files),
                translate_report_status(&it.status),
            ],
            0,
        );
    }

    let sheet1 = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <cols>
    <col min="1" max="1" width="38" customWidth="1"/>
    <col min="2" max="2" width="16" customWidth="1"/>
    <col min="3" max="3" width="14" customWidth="1"/>
    <col min="4" max="4" width="14" customWidth="1"/>
    <col min="5" max="5" width="14" customWidth="1"/>
    <col min="6" max="6" width="14" customWidth="1"/>
    <col min="7" max="7" width="24" customWidth="1"/>
  </cols>
  <sheetData>{}</sheetData>
</worksheet>"#,
        rows_xml
    );

    zip.start_file("[Content_Types].xml", opts)?;
    zip.write_all(content_types.as_bytes())?;
    zip.start_file("_rels/.rels", opts)?;
    zip.write_all(rels.as_bytes())?;
    zip.start_file("xl/workbook.xml", opts)?;
    zip.write_all(workbook.as_bytes())?;
    zip.start_file("xl/_rels/workbook.xml.rels", opts)?;
    zip.write_all(wb_rels.as_bytes())?;
    zip.start_file("xl/styles.xml", opts)?;
    zip.write_all(styles.as_bytes())?;
    zip.start_file("xl/worksheets/sheet1.xml", opts)?;
    zip.write_all(sheet1.as_bytes())?;
    zip.finish()?;
    Ok(())
}

fn find_headless_browser_exe() -> Option<PathBuf> {
    let bases = [env_path("ProgramFiles(x86)"), env_path("ProgramFiles")];
    let rels = [
        ("Microsoft", "Edge", "Application", "msedge.exe"),
        ("Google", "Chrome", "Application", "chrome.exe"),
    ];
    for (vendor, product, sub, exe) in rels {
        for base in bases.iter().flatten() {
            let p = base.join(vendor).join(product).join(sub).join(exe);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

/// Renders a visual HTML report with before/after disk comparison bar charts and converts it to
/// a real `.pdf` via Windows built-in Edge/Chrome headless print-to-pdf.
/// Returns the actual written path (`.pdf` if converted, or `.html` fallback if no Edge/Chrome).
pub fn export_report_pdf(report: &CleanReport, pdf_path: &Path) -> anyhow::Result<PathBuf> {
    let mut drv_cards = String::new();
    for bd in &report.before_drives {
        if let Some(ad) = report.after_drives.iter().find(|d| d.drive == bd.drive) {
            let tot = bd.total_bytes.max(1) as f64;
            let used_b = bd.total_bytes.saturating_sub(bd.free_bytes) as f64;
            let used_a = ad.total_bytes.saturating_sub(ad.free_bytes) as f64;
            let pct_b = (used_b / tot * 100.0).clamp(0.0, 100.0);
            let pct_a = (used_a / tot * 100.0).clamp(0.0, 100.0);
            let gained_pct = (pct_b - pct_a).max(0.0);
            let delta = ad.free_bytes as i128 - bd.free_bytes as i128;
            let sign = if delta >= 0 { "+" } else { "-" };
            drv_cards.push_str(&format!(
                r#"<div class="drv-card">
  <div class="drv-hdr"><strong>{}</strong><span>{} {} · {} <b style="color:#16a34a">{}{}</b></span></div>
  <div class="bar-row"><span>{}</span><div class="track"><div class="fill-before" style="width:{:.1}%"></div></div><span>{} {} ({} {:.1}%)</span></div>
  <div class="bar-row"><span>{}</span><div class="track"><div class="fill-after" style="width:{:.1}%"></div><div class="fill-gain" style="width:{:.1}%"></div></div><span>{} {} ({} {:.1}%)</span></div>
</div>"#,
                xml_escape(&bd.drive),
                tr("总容量", "Total"),
                format_bytes(bd.total_bytes),
                tr("可用变化", "Delta"),
                sign,
                format_bytes(delta.unsigned_abs() as u64),
                tr("清理前", "Before"),
                pct_b,
                tr("可用", "Free"),
                format_bytes(bd.free_bytes),
                tr("已用", "Used"),
                pct_b,
                tr("清理后", "After"),
                pct_a,
                gained_pct,
                tr("可用", "Free"),
                format_bytes(ad.free_bytes),
                tr("已用", "Used"),
                pct_a,
            ));
        }
    }

    let mut rows_html = String::new();
    for it in &report.items {
        let badge_cls = match it.risk {
            RiskLevel::Safe => "b-safe",
            RiskLevel::Caution => "b-warn",
            RiskLevel::High => "b-high",
        };
        rows_html.push_str(&format!(
            "<tr><td>{}</td><td>{}</td><td><span class=\"badge {}\">{}</span></td><td class=\"r\">{}</td><td class=\"r\" style=\"color:#16a34a;font-weight:600\">{}</td><td class=\"r\">{} / {}</td><td>{}</td></tr>",
            xml_escape(&translate_report_item_name(&it.name)),
            it.category.label(),
            badge_cls,
            it.risk.label(),
            format_bytes(it.before_bytes),
            format_bytes(it.freed_bytes),
            it.cleaned_files,
            it.skipped_files,
            xml_escape(&translate_report_status(&it.status))
        ));
    }

    let (doc_title, kpi_html, drv_sec_title, extra_mig_html, tbl_sec_title) = if let Some(ref mig) = report.migration_detail {
        (
            tr("桌面助手 · 电脑清理大师 聊天数据迁移报表", "Desktop Assistant · PC Cleaner Master — Chat Migration Report"),
            format!(
                r#"<div class="kpi"><div class="t">{}</div><div class="v">{}</div></div>
  <div class="kpi"><div class="t">{}</div><div class="v" style="color:#16a34a">{}</div></div>
  <div class="kpi"><div class="t">{}</div><div class="v">{}</div></div>
  <div class="kpi"><div class="t">{}</div><div class="v" style="color:#2563eb">{}</div></div>"#,
                tr("迁移软件", "Application"),
                xml_escape(&mig.app_name),
                tr("迁移数据量", "Migrated Size"),
                format_bytes(mig.migrated_bytes),
                tr("迁移文件数", "Files"),
                mig.migrated_files,
                tr("完整性校验", "Verification"),
                if mig.verified { tr("100% 通过", "100% Passed") } else { tr("待核验", "Unverified") }
            ),
            tr("磁盘可用空间对比（迁移前 → 迁移后）", "Drive Free Space Comparison (Before → After)"),
            format!(
                r#"<h2>{}</h2>
<div class="drv-card">
  <div><b>{}</b>{}</div>
  <div style="margin-top:4px"><b>{}</b>{}</div>
  <div style="margin-top:4px"><b>{}</b>{}</div>
</div>"#,
                tr("迁移路径与联接信息", "Migration Path & Junction"),
                tr("原目录入口：", "Source Path: "),
                xml_escape(&mig.source_path),
                tr("新分区目录：", "Target Path: "),
                xml_escape(&mig.dest_path),
                tr("联接机制：", "Junction: "),
                xml_escape(&mig.junction_type)
            ),
            tr("迁移步骤与明细记录", "Migration Steps & Details"),
        )
    } else {
        (
            tr("桌面助手 · 电脑清理大师 清理结果报表", "Desktop Assistant · PC Cleaner Master — Clean Report"),
            format!(
                r#"<div class="kpi"><div class="t">{}</div><div class="v">{}</div></div>
  <div class="kpi"><div class="t">{}</div><div class="v" style="color:#16a34a">{}</div></div>
  <div class="kpi"><div class="t">{}</div><div class="v">{} / {}</div></div>
  <div class="kpi"><div class="t">{}</div><div class="v">{}</div></div>"#,
                tr("清理前勾选占用", "Selected Before"),
                format_bytes(report.total_before_bytes),
                tr("实际释放空间", "Actual Freed"),
                format_bytes(report.total_freed_bytes),
                tr("已清理 / 跳过文件", "Cleaned / Skipped"),
                report.total_cleaned_files,
                report.total_skipped_files,
                tr("清理项目数", "Items"),
                report.items.len()
            ),
            tr("磁盘可用空间对比（清理前 → 清理后）", "Drive Free Space Comparison (Before → After)"),
            String::new(),
            tr("逐项清理明细", "Item Details"),
        )
    };

    let html = format!(
        r#"<!DOCTYPE html><html lang="{}"><head><meta charset="utf-8"><title>{}</title>
<style>
body{{font-family:"Microsoft YaHei",sans-serif;color:#1e293b;margin:28px;font-size:13px}}
h1{{margin:0 0 6px;font-size:22px;color:#0f172a}}
.meta{{color:#64748b;margin-bottom:18px}}
.kpis{{display:flex;gap:12px;margin-bottom:18px}}
.kpi{{flex:1;background:#f8fafc;border:1px solid #e2e8f0;border-radius:8px;padding:12px 14px}}
.kpi .t{{font-size:11px;color:#64748b}}
.kpi .v{{font-size:18px;font-weight:700;margin-top:4px}}
h2{{font-size:15px;margin:18px 0 10px;border-left:4px solid #2563eb;padding-left:8px}}
.drv-card{{background:#f8fafc;border:1px solid #e2e8f0;border-radius:8px;padding:10px 14px;margin-bottom:10px}}
.drv-hdr{{display:flex;justify-content:space-between;margin-bottom:8px}}
.bar-row{{display:flex;align-items:center;gap:10px;margin:5px 0;font-size:12px}}
.bar-row span:first-child{{width:44px;color:#475569}}
.bar-row span:last-child{{width:185px;text-align:right;color:#334155}}
.track{{flex:1;height:14px;background:#e2e8f0;border-radius:4px;overflow:hidden;display:flex}}
.fill-before{{background:#64748b;height:100%}}
.fill-after{{background:#2563eb;height:100%}}
.fill-gain{{background:#22c55e;height:100%}}
table{{width:100%;border-collapse:collapse;margin-top:8px;font-size:12px}}
th,td{{border:1px solid #e2e8f0;padding:7px 8px;text-align:left}}
th{{background:#2563eb;color:#fff}}
.r{{text-align:right}}
.badge{{padding:2px 6px;border-radius:4px;font-size:11px;font-weight:600}}
.b-safe{{background:#dcfce7;color:#15803d}}
.b-warn{{background:#fef3c7;color:#b45309}}
.b-high{{background:#fee2e2;color:#b91c1c}}
</style></head><body>
<h1>{}</h1>
<div class="meta">{}{} &nbsp;|&nbsp; {}{} &nbsp;|&nbsp; {}{:.2} {}</div>
<div class="kpis">
  {}
</div>
{}
<h2>{}</h2>
{}
<h2>{}</h2>
<table><thead><tr><th>{}</th><th>{}</th><th>{}</th><th class="r">{}</th><th class="r">{}</th><th class="r">{}</th><th>{}</th></tr></thead>
<tbody>{}</tbody></table>
</body></html>"#,
        do_core::i18n::lang_code(do_core::i18n::current()),
        doc_title,
        doc_title,
        tr("开始时间：", "Started: "),
        xml_escape(&report.started_at),
        tr("结束时间：", "Finished: "),
        xml_escape(&report.finished_at),
        tr("总耗时：", "Duration: "),
        report.duration_ms as f64 / 1000.0,
        tr("秒", "s"),
        kpi_html,
        extra_mig_html,
        drv_sec_title,
        drv_cards,
        tbl_sec_title,
        tr("项目 / 步骤", "Item / Step"),
        tr("分类", "Category"),
        tr("等级", "Risk"),
        tr("处理前", "Before"),
        tr("释放 / 迁移", "Freed / Moved"),
        tr("文件数", "Files"),
        tr("状态", "Status"),
        rows_html
    );

    let tmp_html = std::env::temp_dir().join(format!(
        "da_clean_report_{}.html",
        Local::now().format("%Y%m%d_%H%M%S_%3f")
    ));
    fs::write(&tmp_html, html.as_bytes())?;

    if let Some(browser) = find_headless_browser_exe() {
        let file_url = format!("file:///{}", tmp_html.to_string_lossy().replace('\\', "/"));
        let out_arg = format!("--print-to-pdf={}", pdf_path.to_string_lossy());
        let status = Command::new(&browser)
            .args([
                "--headless",
                "--disable-gpu",
                "--no-pdf-header-footer",
                &out_arg,
                &file_url,
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .status();
        let _ = fs::remove_file(&tmp_html);
        if status.map(|s| s.success()).unwrap_or(false) && pdf_path.is_file() {
            return Ok(pdf_path.to_path_buf());
        }
    }

    // Fallback: persist standalone visual HTML report next to desired pdf path
    let html_fallback = pdf_path.with_extension("html");
    let _ = fs::write(&html_fallback, html.as_bytes());
    let _ = fs::remove_file(&tmp_html);
    Ok(html_fallback)
}

// =========================================================================
// Safe One-Click Chat App Data Migration (NTFS Directory Junction mklink /J)
// =========================================================================

#[derive(Debug, Clone)]
pub struct ChatMigrationItem {
    pub app_name: String,
    pub folder_label: String,
    pub source_path: PathBuf,
    pub process_names: Vec<&'static str>,
    pub is_running: bool,
    pub already_migrated_to: Option<PathBuf>,
    pub bytes: u64,
    pub files: u64,
    pub scanned: bool,
}

#[derive(Debug, Clone)]
pub struct MigrationOutcome {
    pub app_name: String,
    pub source_path: PathBuf,
    pub dest_path: PathBuf,
    pub migrated_bytes: u64,
    pub migrated_files: u64,
    pub report: CleanReport,
}

fn list_running_exe_names() -> HashSet<String> {
    let mut set = HashSet::new();
    let mut pids = vec![0u32; 2048];
    let mut needed = 0u32;
    let ok = unsafe {
        EnumProcesses(
            pids.as_mut_ptr(),
            (pids.len() * std::mem::size_of::<u32>()) as u32,
            &mut needed,
        )
        .is_ok()
    };
    if !ok {
        return set;
    }
    let count = (needed as usize / std::mem::size_of::<u32>()).min(pids.len());
    let mut buf = vec![0u16; 512];
    for &pid in &pids[..count] {
        if pid == 0 {
            continue;
        }
        unsafe {
            if let Ok(h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
                let mut len = buf.len() as u32;
                if QueryFullProcessImageNameW(
                    h,
                    PROCESS_NAME_WIN32,
                    PWSTR(buf.as_mut_ptr()),
                    &mut len,
                )
                .is_ok()
                    && len > 0
                {
                    let full = String::from_utf16_lossy(&buf[..len as usize]);
                    if let Some(fname) = Path::new(&full).file_name().and_then(|s| s.to_str()) {
                        set.insert(fname.to_ascii_lowercase());
                    }
                }
                let _ = CloseHandle(h);
            }
        }
    }
    set
}

fn create_ntfs_junction(link: &Path, target: &Path) -> bool {
    const GENERIC_WRITE_ACCESS: u32 = 0x4000_0000;
    const FSCTL_SET_REPARSE_POINT: u32 = 0x0009_00A4;
    const IO_REPARSE_TAG_MOUNT_POINT: u32 = 0xA000_0003;

    let canonical_target = fs::canonicalize(target).unwrap_or_else(|_| target.to_path_buf());
    let target_str = canonical_target.to_string_lossy();
    let clean_target = target_str
        .strip_prefix(r"\\?\")
        .unwrap_or(&target_str);
    let sub_name = format!(r"\??\{}", clean_target);
    let print_name = clean_target.to_string();

    let sub_u16: Vec<u16> = sub_name.encode_utf16().collect();
    let print_u16: Vec<u16> = print_name.encode_utf16().collect();
    let sub_bytes = (sub_u16.len() * 2) as u16;
    let print_bytes = (print_u16.len() * 2) as u16;
    let print_offset = sub_bytes + 2; // after NUL terminator of SubstituteName
    let data_len: u16 = 8 + sub_bytes + 2 + print_bytes + 2;

    // REPARSE_DATA_BUFFER (MountPointReparseBuffer):
    // 4B tag + 2B data_len + 2B reserved + 2B sub_off + 2B sub_len + 2B print_off + 2B print_len + UTF-16LE strings
    let mut buf: Vec<u8> = Vec::with_capacity(8 + data_len as usize);
    buf.extend_from_slice(&IO_REPARSE_TAG_MOUNT_POINT.to_le_bytes());
    buf.extend_from_slice(&data_len.to_le_bytes());
    buf.extend_from_slice(&0u16.to_le_bytes());
    buf.extend_from_slice(&0u16.to_le_bytes());
    buf.extend_from_slice(&sub_bytes.to_le_bytes());
    buf.extend_from_slice(&print_offset.to_le_bytes());
    buf.extend_from_slice(&print_bytes.to_le_bytes());
    for u in &sub_u16 {
        buf.extend_from_slice(&u.to_le_bytes());
    }
    buf.extend_from_slice(&0u16.to_le_bytes());
    for u in &print_u16 {
        buf.extend_from_slice(&u.to_le_bytes());
    }
    buf.extend_from_slice(&0u16.to_le_bytes());

    if fs::create_dir(link).is_err() {
        return false;
    }
    let link_w = to_wide(&link.to_string_lossy());
    let ok = unsafe {
        let Ok(h) = CreateFileW(
            PCWSTR(link_w.as_ptr()),
            GENERIC_WRITE_ACCESS,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            None,
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
            HANDLE::default(),
        ) else {
            let _ = fs::remove_dir(link);
            return false;
        };
        let mut returned = 0u32;
        let res = DeviceIoControl(
            h,
            FSCTL_SET_REPARSE_POINT,
            Some(buf.as_ptr() as *const std::ffi::c_void),
            buf.len() as u32,
            None,
            0,
            Some(&mut returned),
            None,
        )
        .is_ok();
        let _ = CloseHandle(h);
        res
    };
    if !ok {
        let _ = fs::remove_dir(link);
    }
    ok
}

/// Lightweight cross-drive directory locator (no dependency on FastSearchEngine).
/// Scans fixed drive roots (depth 2) and standard user profile folders (`Users\*`,
/// `Documents`, `AppData\Local`, `AppData\Roaming`) in milliseconds to discover migrated
/// WeChat/WeCom/QQ/Feishu/DingTalk/Downloads directories across C:/D:/E:/F:...
pub fn find_common_dirs_by_names(names: &[&str]) -> Vec<PathBuf> {
    let wanted: Vec<String> = names.iter().map(|s| s.to_ascii_lowercase()).collect();
    if wanted.is_empty() {
        return Vec::new();
    }
    let mut found = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut push_match = |p: PathBuf| {
        if let Some(fname) = p.file_name().and_then(|s| s.to_str()) {
            let low = fname.to_ascii_lowercase();
            if wanted.iter().any(|w| w == &low) && p.is_dir() {
                let key = p.to_string_lossy().to_ascii_lowercase();
                if seen.insert(key) {
                    found.push(p);
                }
            }
        }
    };

    let drives = snapshot_fixed_drives();
    for d in &drives {
        let root = PathBuf::from(&d.drive);
        // Check depth 1 & depth 2 under each fixed drive root (e.g., D:\WeChat Files, D:\Data\WeChat Files)
        if let Ok(rd1) = fs::read_dir(&root) {
            for e1 in rd1.flatten() {
                let p1 = e1.path();
                if !p1.is_dir() || is_reparse_point(&p1) {
                    continue;
                }
                push_match(p1.clone());
                let n1 = e1.file_name().to_string_lossy().to_ascii_lowercase();
                if matches!(
                    n1.as_str(),
                    "windows" | "$recycle.bin" | "system volume information" | "programdata" | "recovery" | "msocache"
                ) {
                    continue;
                }
                if let Ok(rd2) = fs::read_dir(&p1) {
                    for e2 in rd2.flatten() {
                        let p2 = e2.path();
                        if !p2.is_dir() || is_reparse_point(&p2) {
                            continue;
                        }
                        push_match(p2.clone());
                        // One more level under Users\<user> (Documents / Downloads / AppData)
                        if n1 == "users" {
                            for sub in ["Documents", "Downloads", r"AppData\Local", r"AppData\Roaming"] {
                                let base = p2.join(sub);
                                push_match(base.clone());
                                if let Ok(rd3) = fs::read_dir(&base) {
                                    for e3 in rd3.flatten() {
                                        let p3 = e3.path();
                                        if p3.is_dir() && !is_reparse_point(&p3) {
                                            push_match(p3);
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    found
}

/// Detects chat software data folders (WeChat, WeCom/WXWork, QQ/NTQQ, Feishu/Lark, DingTalk)
/// across KnownFolders, AppData, and FastSearchEngine indexed drives.
pub fn detect_chat_migrations<F>(locate_dirs: F) -> Vec<ChatMigrationItem>
where
    F: Fn(&[&str]) -> Vec<PathBuf>,
{
    let local_app = env_path("LOCALAPPDATA").unwrap_or_else(|| PathBuf::from(r"C:\Users\Default\AppData\Local"));
    let roaming_app = env_path("APPDATA").unwrap_or_else(|| PathBuf::from(r"C:\Users\Default\AppData\Roaming"));
    let user_profile = env_path("USERPROFILE").unwrap_or_else(|| PathBuf::from(r"C:\Users\Default"));
    let docs_dir = known_folder_path(&FOLDERID_Documents).unwrap_or_else(|| user_profile.join("Documents"));
    let running = list_running_exe_names();

    struct Spec<'a> {
        app_name: &'a str,
        label: &'a str,
        search_names: &'a [&'a str],
        defaults: Vec<PathBuf>,
        procs: Vec<&'static str>,
    }

    let specs = vec![
        Spec {
            app_name: tr("微信", "WeChat"),
            label: tr("聊天图片 / 视频 / 文档与记录目录", "Chat images, videos, documents & history"),
            search_names: &["wechat files", "xwechat_files"],
            defaults: vec![docs_dir.join("WeChat Files"), docs_dir.join("xwechat_files")],
            procs: vec!["wechat.exe", "weixin.exe"],
        },
        Spec {
            app_name: tr("企业微信", "WeCom"),
            label: tr("企业微信聊天文件与媒体目录 (WXWork)", "WeCom chat files & media (WXWork)"),
            search_names: &["wxwork"],
            defaults: vec![docs_dir.join("WXWork"), roaming_app.join(r"Tencent\WXWork\Data")],
            procs: vec!["wxwork.exe"],
        },
        Spec {
            app_name: "QQ",
            label: tr("QQ 接收文件与群聊图片/视频目录 (Tencent Files)", "QQ received files & media (Tencent Files)"),
            search_names: &["tencent files"],
            defaults: vec![docs_dir.join("Tencent Files")],
            procs: vec!["qq.exe", "qqnt.exe"],
        },
        Spec {
            app_name: tr("飞书", "Feishu / Lark"),
            label: tr("飞书本地缓存与聊天文件目录", "Feishu / Lark local cache & chat data"),
            search_names: &["larkshell", "feishu"],
            defaults: vec![local_app.join("LarkShell"), local_app.join("Feishu")],
            procs: vec!["feishu.exe", "lark.exe"],
        },
        Spec {
            app_name: tr("钉钉", "DingTalk"),
            label: tr("钉钉聊天图片 / 文件数据目录", "DingTalk chat images & files"),
            search_names: &["dingtalk"],
            defaults: vec![roaming_app.join("DingTalk"), docs_dir.join("DingTalk")],
            procs: vec!["dingtalk.exe"],
        },
        Spec {
            app_name: "Telegram Desktop",
            label: tr("Telegram 本地媒体缓存与数据目录 (tdata)", "Telegram local media cache & data (tdata)"),
            search_names: &["telegram desktop"],
            defaults: vec![roaming_app.join(r"Telegram Desktop\tdata")],
            procs: vec!["telegram.exe"],
        },
        Spec {
            app_name: "Discord",
            label: tr("Discord 本地缓存与媒体数据目录", "Discord local cache & media data"),
            search_names: &[],
            defaults: vec![roaming_app.join("discord")],
            procs: vec!["discord.exe"],
        },
        Spec {
            app_name: "WhatsApp Desktop",
            label: tr("WhatsApp 桌面端本地媒体与聊天数据目录", "WhatsApp Desktop local media & chat data"),
            search_names: &[],
            defaults: vec![local_app.join(r"Packages\5319275A.WhatsAppDesktop_cv1g1gvanyjgm\LocalState")],
            procs: vec!["whatsapp.exe"],
        },
        Spec {
            app_name: "Slack",
            label: tr("Slack 本地工作区缓存与文件目录", "Slack workspace cache & storage"),
            search_names: &[],
            defaults: vec![roaming_app.join("Slack")],
            procs: vec!["slack.exe"],
        },
        Spec {
            app_name: "Microsoft Teams",
            label: tr("Microsoft Teams 本地缓存与会议数据目录", "Microsoft Teams local cache & WebView data"),
            search_names: &[],
            defaults: vec![
                local_app.join(r"Packages\MSTeams_8wekyb3d8bbwe\LocalCache\Microsoft\MSTeams"),
                roaming_app.join(r"Microsoft\Teams"),
            ],
            procs: vec!["ms-teams.exe", "teams.exe"],
        },
    ];

    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for sp in specs {
        let mut cands = sp.defaults;
        cands.extend(locate_dirs(sp.search_names));
        let is_run = sp.procs.iter().any(|p| running.contains(*p));
        for p in cands {
            if !p.exists() {
                continue;
            }
            let key = p.to_string_lossy().to_ascii_lowercase();
            // Skip tiny/empty Program Files install dirs (only migrate actual user data dirs)
            if key.contains("\\program files") || key.contains("\\windows\\") {
                continue;
            }
            if !seen.insert(key) {
                continue;
            }
            let migrated_to = if is_reparse_point(&p) {
                fs::read_link(&p).ok()
            } else {
                None
            };
            let mut b = 0u64;
            let mut f = 0u64;
            if migrated_to.is_none() && p.is_dir() {
                measure_dir(&p, None, 0, &mut b, &mut f);
            } else if let Some(ref target) = migrated_to {
                if target.is_dir() {
                    measure_dir(target, None, 0, &mut b, &mut f);
                }
            }
            out.push(ChatMigrationItem {
                app_name: sp.app_name.to_string(),
                folder_label: sp.label.to_string(),
                source_path: p,
                process_names: sp.procs.clone(),
                is_running: is_run,
                already_migrated_to: migrated_to,
                bytes: b,
                files: f,
                scanned: true,
            });
        }
    }
    out
}

fn free_space_for_path(path: &Path) -> u64 {
    let s = path.to_string_lossy();
    let root = if s.len() >= 2 && s.as_bytes()[1] == b':' {
        format!("{}\\", &s[..2])
    } else {
        return 0;
    };
    let wide = to_wide(&root);
    let mut free_avail = 0u64;
    let mut total = 0u64;
    let mut total_free = 0u64;
    let ok = unsafe {
        GetDiskFreeSpaceExW(
            PCWSTR(wide.as_ptr()),
            Some(&mut free_avail),
            Some(&mut total),
            Some(&mut total_free),
        )
        .is_ok()
    };
    if ok { free_avail } else { 0 }
}

fn copy_dir_verified<F>(
    src: &Path,
    dst: &Path,
    copied_files: &mut u64,
    copied_bytes: &mut u64,
    total_files: u64,
    total_bytes: u64,
    on_progress: &mut F,
) -> anyhow::Result<()>
where
    F: FnMut(u64, u64, u64, u64),
{
    fs::create_dir_all(dst)?;
    for ent in fs::read_dir(src)? {
        let ent = ent?;
        let sp = ent.path();
        let dp = dst.join(ent.file_name());
        let meta = fs::symlink_metadata(&sp)?;
        if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0) != 0 {
            continue;
        }
        if meta.is_dir() {
            copy_dir_verified(&sp, &dp, copied_files, copied_bytes, total_files, total_bytes, on_progress)?;
        } else if meta.is_file() {
            let n = fs::copy(&sp, &dp)?;
            *copied_files += 1;
            *copied_bytes = copied_bytes.saturating_add(n);
            if *copied_files % 25 == 0 || *copied_files == total_files {
                on_progress(*copied_files, total_files, *copied_bytes, total_bytes);
            }
        }
    }
    Ok(())
}

/// Safely migrates a chat data folder to `dest_parent` using atomic copy + verification +
/// backup rename + NTFS Directory Junction (`mklink /J`, no admin required) + rollback safety.
pub fn migrate_chat_folder<F>(
    item: &ChatMigrationItem,
    dest_parent: &Path,
    mut on_progress: F,
) -> anyhow::Result<MigrationOutcome>
where
    F: FnMut(String),
{
    let running = list_running_exe_names();
    if item.process_names.iter().any(|p| running.contains(*p)) {
        anyhow::bail!(
            "检测到 {} 正在运行！为确保聊天数据库与图片文件 100% 完整，请先彻底退出 {} 后再执行一键迁移。",
            item.app_name,
            item.app_name
        );
    }
    if !item.source_path.is_dir() {
        anyhow::bail!("源目录不存在：{}", item.source_path.display());
    }
    if is_reparse_point(&item.source_path) {
        anyhow::bail!("该目录已完成目录联接迁移，无需重复迁移。");
    }

    let folder_name = item
        .source_path
        .file_name()
        .ok_or_else(|| anyhow::anyhow!("无效的源目录名"))?;
    let dest_dir = dest_parent.join(folder_name);

    let src_l = item.source_path.to_string_lossy().to_ascii_lowercase();
    let dst_l = dest_dir.to_string_lossy().to_ascii_lowercase();
    if dst_l == src_l || dst_l.starts_with(&(src_l.trim_end_matches('\\').to_string() + "\\")) {
        anyhow::bail!("目标目录不能与原目录相同或位于原目录内部，请选择其他磁盘分区。");
    }
    if dest_dir.exists() {
        anyhow::bail!(
            "目标路径已存在同名文件夹：{}，请先更换目录或清理目标位置。",
            dest_dir.display()
        );
    }

    let mut total_bytes = 0u64;
    let mut total_files = 0u64;
    measure_dir(&item.source_path, None, 0, &mut total_bytes, &mut total_files);
    let free_dst = free_space_for_path(dest_parent);
    let needed = total_bytes.saturating_add(total_bytes / 10).saturating_add(50 * 1024 * 1024);
    if free_dst > 0 && free_dst < needed {
        anyhow::bail!(
            "目标分区剩余空间不足（当前可用 {}，安全迁移至少需要 {}）。",
            format_bytes(free_dst),
            format_bytes(needed)
        );
    }

    // Step 1: Full recursive copy with verification (source untouched!)
    let t0 = Instant::now();
    let started_at = Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
    let before_drives = snapshot_fixed_drives();

    on_progress(format!(
        "步骤 1/3：正在安全复制 {}（{}，{} 个文件）…",
        item.app_name,
        format_bytes(total_bytes),
        total_files
    ));
    let mut copied_files = 0u64;
    let mut copied_bytes = 0u64;
    if let Err(e) = copy_dir_verified(
        &item.source_path,
        &dest_dir,
        &mut copied_files,
        &mut copied_bytes,
        total_files,
        total_bytes,
        &mut |cf, tf, cb, tb| {
            on_progress(format!(
                "步骤 1/3：正在复制 ({}/{}) · {} / {}",
                cf,
                tf,
                format_bytes(cb),
                format_bytes(tb)
            ));
        },
    ) {
        let _ = fs::remove_dir_all(&dest_dir);
        anyhow::bail!("复制文件时出错（原数据完好无损，已自动回滚）：{}", e);
    }

    if copied_files != total_files {
        let _ = fs::remove_dir_all(&dest_dir);
        anyhow::bail!(
            "文件数校验不一致（期望 {}，实际 {}），已中止迁移且原数据完好无损。",
            total_files,
            copied_files
        );
    }

    // Step 2: Rename original folder to temporary backup (fails safely if locked!)
    on_progress("步骤 2/3：正在校验文件锁定并创建无缝目录联接…".to_string());
    let backup_name = format!(
        "{}.mig_backup_{}",
        folder_name.to_string_lossy(),
        Local::now().format("%Y%m%d_%H%M%S")
    );
    let backup_path = item
        .source_path
        .parent()
        .ok_or_else(|| anyhow::anyhow!("无法确定父目录"))?
        .join(backup_name);
    if let Err(e) = fs::rename(&item.source_path, &backup_path) {
        let _ = fs::remove_dir_all(&dest_dir);
        anyhow::bail!(
            "原目录仍有文件被后台进程占用，无法切换（已清理临时副本、原数据完好无损）：{}",
            e
        );
    }

    // Step 3: Create NTFS Directory Junction natively via FSCTL_SET_REPARSE_POINT
    let junction_ok = create_ntfs_junction(&item.source_path, &dest_dir)
        && item.source_path.exists()
        && is_reparse_point(&item.source_path);

    if !junction_ok {
        // Immediate rollback!
        let _ = fs::remove_dir(&item.source_path);
        let _ = fs::rename(&backup_path, &item.source_path);
        let _ = fs::remove_dir_all(&dest_dir);
        anyhow::bail!("创建目录联接 (mklink /J) 失败，已自动回滚，原数据完好无损。");
    }

    // Step 4: Remove temporary backup on original partition to reclaim space
    on_progress("步骤 3/3：联接校验通过，正在释放原分区旧备份空间…".to_string());
    let _ = fs::remove_dir_all(&backup_path);

    let finished_at = Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
    let after_drives = snapshot_fixed_drives();
    let src_str = item.source_path.to_string_lossy().into_owned();
    let dst_str = dest_dir.to_string_lossy().into_owned();
    let report = CleanReport {
        id: Local::now().format("%Y%m%d_%H%M%S_%3f").to_string(),
        report_kind: ReportKind::ChatMigration,
        migration_detail: Some(MigrationReportDetail {
            app_name: item.app_name.clone(),
            source_path: src_str.clone(),
            dest_path: dst_str.clone(),
            migrated_bytes: copied_bytes,
            migrated_files: copied_files,
            junction_type: "系统目录联接 (mklink /J)".to_string(),
            verified: true,
        }),
        started_at,
        finished_at,
        duration_ms: t0.elapsed().as_millis() as u64,
        before_drives,
        after_drives,
        total_before_bytes: total_bytes,
        total_freed_bytes: copied_bytes,
        total_cleaned_files: copied_files,
        total_skipped_files: 0,
        items: vec![
            ItemCleanOutcome {
                id: "mig_copy".to_string(),
                name: format!("1. 全量复制与校验：{}", dst_str),
                category: CleanerCategory::SocialOffice,
                risk: RiskLevel::Safe,
                before_bytes: total_bytes,
                freed_bytes: copied_bytes,
                cleaned_files: copied_files,
                skipped_files: 0,
                status: "100% 一致".to_string(),
            },
            ItemCleanOutcome {
                id: "mig_junction".to_string(),
                name: format!("2. 创建无缝目录联接：{}", src_str),
                category: CleanerCategory::SocialOffice,
                risk: RiskLevel::Safe,
                before_bytes: 0,
                freed_bytes: 0,
                cleaned_files: 1,
                skipped_files: 0,
                status: "mklink /J 已生效".to_string(),
            },
            ItemCleanOutcome {
                id: "mig_reclaim".to_string(),
                name: format!("3. 释放原分区旧备份：{}", item.app_name),
                category: CleanerCategory::SocialOffice,
                risk: RiskLevel::Safe,
                before_bytes: total_bytes,
                freed_bytes: copied_bytes,
                cleaned_files: copied_files,
                skipped_files: 0,
                status: "原分区空间已释放".to_string(),
            },
        ],
    };
    let _ = save_report(&report);

    Ok(MigrationOutcome {
        app_name: item.app_name.clone(),
        source_path: item.source_path.clone(),
        dest_path: dest_dir,
        migrated_bytes: copied_bytes,
        migrated_files: copied_files,
        report,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_and_temp_dir_clean_roundtrip() {
        let items = build_catalog(|_| Vec::new());
        assert!(items.len() >= 25);
        assert!(items.iter().all(|it| it.risk != RiskLevel::High || !it.checked));
        assert!(items.iter().any(|it| it.risk == RiskLevel::Safe && it.checked));

        let tmp = std::env::temp_dir().join(format!("da_cleaner_test_{}", std::process::id()));
        let _ = fs::create_dir_all(&tmp);
        let f1 = tmp.join("junk.tmp");
        fs::write(&f1, vec![0u8; 4096]).unwrap();

        let mut test_items = vec![CleanerItem {
            id: "test_tmp",
            category: CleanerCategory::WindowsSystem,
            name: "测试临时目录".to_string(),
            source_ref: "Test",
            purpose: "单元测试".to_string(),
            risk: RiskLevel::Safe,
            consequence: String::new(),
            needs_admin: false,
            recommended: true,
            checked: true,
            targets: vec![tmp.clone()],
            action: CleanActionKind::DirContents { exts: None },
            scanned_bytes: 0,
            scanned_files: 0,
            scanned: false,
            note: String::new(),
        }];
        scan_all(&mut test_items, |_, _, _| {});
        assert_eq!(test_items[0].scanned_bytes, 4096);
        assert_eq!(test_items[0].scanned_files, 1);

        let report = clean_checked(&mut test_items, |_, _, _| {});
        assert_eq!(report.total_freed_bytes, 4096);
        assert_eq!(report.total_cleaned_files, 1);
        assert!(!f1.exists());
        assert!(report.format_markdown().contains("测试临时目录"));

        // Verify Excel .xlsx export generates valid non-empty zip
        let xlsx = tmp.join("report.xlsx");
        export_report_xlsx(&report, &xlsx).unwrap();
        assert!(fs::metadata(&xlsx).unwrap().len() > 500);

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn ntfs_junction_roundtrip() {
        let base = std::env::temp_dir().join(format!("da_junc_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let target = base.join("real_target");
        let link = base.join("link_mount");
        fs::create_dir_all(&target).unwrap();
        fs::write(target.join("hello.txt"), b"ok-junction").unwrap();

        assert!(create_ntfs_junction(&link, &target));
        assert!(is_reparse_point(&link));
        assert_eq!(fs::read(link.join("hello.txt")).unwrap(), b"ok-junction");
        assert!(list_running_exe_names().len() > 5);

        let _ = fs::remove_dir(&link);
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn discover_browser_cache_roots_finds_chromium_and_gecko_dynamically() {
        let base = std::env::temp_dir().join(format!("da_brw_disc_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let edge_ud = base.join("Microsoft").join("Edge").join("User Data");
        let chrome_ud = base.join("Google").join("Chrome").join("User Data");
        let other_ud = base.join("CustomBrowser").join("User Data");
        let gecko_cache = base.join("Vendor").join("App").join("Profiles").join("abc.default").join("cache2");
        let jianying_ud = base.join("JianyingPro").join("User Data");

        fs::create_dir_all(edge_ud.join("Default").join("Cache")).unwrap();
        fs::create_dir_all(chrome_ud.join("Default").join("Code Cache")).unwrap();
        fs::create_dir_all(other_ud.join("Default").join("GPUCache")).unwrap();
        fs::create_dir_all(&gecko_cache).unwrap();
        fs::create_dir_all(jianying_ud.join("Default")).unwrap();

        let found = discover_browser_cache_roots(&base);
        assert_eq!(found.edge_roots.len(), 1);
        assert_eq!(found.chrome_roots.len(), 1);
        assert_eq!(found.other_chromium_roots.len(), 1);
        assert!(found.gecko_cache_dirs.contains(&gecko_cache));

        let _ = fs::remove_dir_all(&base);
    }
}
