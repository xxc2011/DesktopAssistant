use crate::config::{AppConfig, BoxSpec, RuleRow};
use chrono::{DateTime, Local};
use regex::Regex;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;
const FILE_ATTRIBUTE_SYSTEM: u32 = 0x4;

pub const IGNORED_NAMES: &[&str] = &["desktop.ini", "thumbs.db", ".ds_store"];

pub const PROGRAM_EXTS: &[&str] = &[
    ".lnk", ".exe", ".com", ".bat", ".cmd", ".msi", ".msp", ".pif", ".url", ".appref-ms", ".scr",
    ".ps1", ".vbs", ".vbe", ".js", ".wsf", ".hta", ".jar", ".reg",
];

pub const DOC_EXTS: &[&str] = &[
    ".doc", ".docx", ".dot", ".dotx", ".dotm", ".docm", ".rtf", ".txt", ".md", ".markdown", ".wps",
    ".wpt", ".odt", ".pages", ".tex", ".xls", ".xlsx", ".xlsm", ".xlsb", ".xlt", ".csv", ".tsv",
    ".et", ".ett", ".ods", ".numbers", ".ppt", ".pptx", ".pptm", ".pps", ".ppsx", ".pot", ".dps",
    ".dpt", ".odp", ".key", ".pdf", ".epub", ".mobi", ".azw3", ".chm", ".djvu", ".xps", ".json",
    ".xml", ".yaml", ".yml", ".ini", ".log", ".xmind", ".mmap", ".vsd", ".vsdx",
];

pub const IMAGE_EXTS: &[&str] = &[
    ".png", ".jpg", ".jpeg", ".jpe", ".jfif", ".bmp", ".dib", ".gif", ".webp", ".tif", ".tiff",
    ".ico", ".svg", ".heic", ".heif", ".avif", ".psd", ".psb", ".ai", ".eps", ".raw", ".cr2",
    ".nef", ".arw", ".dds", ".emf", ".wmf", ".apng",
];

/// Returns `true` if `path` has an image file extension listed in [`IMAGE_EXTS`].
pub fn is_image_file_path(path: &str) -> bool {
    let ext = std::path::Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| format!(".{}", s.to_ascii_lowercase()));
    ext.as_deref()
        .map_or(false, |e| IMAGE_EXTS.iter().any(|&k| k == e))
}

pub const ARCHIVE_EXTS: &[&str] = &[
    ".zip", ".zipx", ".rar", ".7z", ".tar", ".gz", ".tgz", ".bz2", ".tbz2", ".xz", ".txz", ".zst",
    ".lz", ".lzma", ".cab", ".arj", ".lzh", ".lha", ".ace", ".z", ".iso", ".img", ".001", ".r00",
    ".r01", ".sfx", ".pak",
];

#[derive(Debug, Clone)]
pub struct DesktopItem {
    pub path: String,
    pub name: String,
    pub display_name: String,
    pub ext: String,
    pub is_dir: bool,
    pub size: u64,
    pub mtime: DateTime<Local>,
    pub missing: bool,
}

impl DesktopItem {
    pub fn from_path(path: &Path) -> Option<Self> {
        let meta = fs::metadata(path).ok()?;
        let name = path.file_name()?.to_string_lossy().into_owned();
        let is_dir = meta.is_dir();
        let ext = if is_dir {
            String::new()
        } else {
            path.extension()
                .map(|e| format!(".{}", e.to_string_lossy().to_ascii_lowercase()))
                .unwrap_or_default()
        };
        let display_name = if !is_dir && (ext == ".lnk" || ext == ".url") {
            path.file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| name.clone())
        } else {
            name.clone()
        };
        let mtime = meta
            .modified()
            .ok()
            .map(DateTime::<Local>::from)
            .unwrap_or_else(Local::now);
        Some(Self {
            path: path.to_string_lossy().into_owned(),
            name,
            display_name,
            ext,
            is_dir,
            size: if is_dir { 0 } else { meta.len() },
            mtime,
            missing: false,
        })
    }

    pub fn missing_placeholder(path: &str) -> Self {
        let p = Path::new(path);
        let name = p
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.to_string());
        Self {
            path: path.to_string(),
            display_name: name.clone(),
            name,
            ext: p
                .extension()
                .map(|e| format!(".{}", e.to_string_lossy().to_ascii_lowercase()))
                .unwrap_or_default(),
            is_dir: false,
            size: 0,
            mtime: DateTime::<Local>::from(SystemTime::UNIX_EPOCH),
            missing: true,
        }
    }
}

pub const SHELL_THIS_PC: &str = "da-sys://this-pc";
pub const SHELL_NETWORK: &str = "da-sys://network";
pub const SHELL_RECYCLE_BIN: &str = "da-sys://recycle-bin";
pub const SHELL_CONTROL_PANEL: &str = "da-sys://control-panel";
pub const SHELL_GOD_MODE: &str = "da-sys://god-mode";

const GOD_MODE_CLSID: windows::core::GUID =
    windows::core::GUID::from_u128(0xED7BA470_8E54_465E_825C_99712043E01C);

pub fn is_virtual_shell_path(path: &str) -> bool {
    path.to_ascii_lowercase().starts_with("da-sys://")
}

/// Maps a built-in virtual system entry URI to its native Windows `FOLDERID_*` GUID
/// (for native Shell icon lookup and PIDL opening).
pub fn virtual_shell_icon_folder_id(path: &str) -> Option<&'static windows::core::GUID> {
    use windows::Win32::UI::Shell::{
        FOLDERID_ComputerFolder, FOLDERID_ControlPanelFolder, FOLDERID_NetworkFolder,
        FOLDERID_RecycleBinFolder,
    };
    if path.eq_ignore_ascii_case(SHELL_THIS_PC) {
        Some(&FOLDERID_ComputerFolder)
    } else if path.eq_ignore_ascii_case(SHELL_NETWORK) {
        Some(&FOLDERID_NetworkFolder)
    } else if path.eq_ignore_ascii_case(SHELL_RECYCLE_BIN) {
        Some(&FOLDERID_RecycleBinFolder)
    } else if path.eq_ignore_ascii_case(SHELL_CONTROL_PANEL)
        || path.eq_ignore_ascii_case(SHELL_GOD_MODE)
    {
        Some(&FOLDERID_ControlPanelFolder)
    } else {
        None
    }
}

/// Opens a desktop item path, including built-in virtual Windows Shell entries (`da-sys://...`).
pub fn open_desktop_item_path(path: &str) {
    use windows::Win32::UI::Shell::{
        FOLDERID_ComputerFolder, FOLDERID_ControlPanelFolder, FOLDERID_NetworkFolder,
        FOLDERID_RecycleBinFolder,
    };
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return;
    }
    if trimmed.eq_ignore_ascii_case(SHELL_THIS_PC) {
        let _ = crate::native::open_known_folder_id(&FOLDERID_ComputerFolder);
    } else if trimmed.eq_ignore_ascii_case(SHELL_NETWORK) {
        let _ = crate::native::open_known_folder_id(&FOLDERID_NetworkFolder);
    } else if trimmed.eq_ignore_ascii_case(SHELL_RECYCLE_BIN) {
        let _ = crate::native::open_known_folder_id(&FOLDERID_RecycleBinFolder);
    } else if trimmed.eq_ignore_ascii_case(SHELL_CONTROL_PANEL) {
        let _ = crate::native::open_known_folder_id(&FOLDERID_ControlPanelFolder);
    } else if trimmed.eq_ignore_ascii_case(SHELL_GOD_MODE) {
        let _ = crate::native::open_shell_clsid(&GOD_MODE_CLSID);
    } else {
        let _ = crate::native::shell_open(trimmed, "open", "");
    }
}

fn known_user_folder(folder_id: &windows::core::GUID, fallback_sub: &str) -> String {
    if let Some(real) = crate::native::known_folder_path(folder_id) {
        return real.to_string_lossy().into_owned();
    }
    let profile = std::env::var("USERPROFILE").unwrap_or_else(|_| r"C:\Users\Default".to_string());
    PathBuf::from(profile)
        .join(fallback_sub)
        .to_string_lossy()
        .into_owned()
}

/// Returns the 8 built-in entries displayed in the "系统 / System" desktop tab in fixed order:
/// This PC, Network, Recycle Bin, Documents, Pictures, Downloads, Control Panel, God Mode.
pub fn system_shortcut_items() -> Vec<DesktopItem> {
    use crate::i18n::tr;
    use windows::Win32::UI::Shell::{FOLDERID_Documents, FOLDERID_Downloads, FOLDERID_Pictures};
    let now = Local::now();
    let mk = |path: String, label: &str| DesktopItem {
        path,
        name: label.to_string(),
        display_name: label.to_string(),
        ext: String::new(),
        is_dir: true,
        size: 0,
        mtime: now,
        missing: false,
    };

    let docs = known_user_folder(&FOLDERID_Documents, "Documents");
    let pics = known_user_folder(&FOLDERID_Pictures, "Pictures");
    let dls = known_user_folder(&FOLDERID_Downloads, "Downloads");

    vec![
        mk(SHELL_THIS_PC.to_string(), tr("此电脑", "This PC")),
        mk(SHELL_NETWORK.to_string(), tr("网上邻居", "Network")),
        mk(SHELL_RECYCLE_BIN.to_string(), tr("回收站", "Recycle Bin")),
        mk(docs, tr("我的文档", "Documents")),
        mk(pics, tr("我的图片", "Pictures")),
        mk(dls, tr("我的下载", "Downloads")),
        mk(SHELL_CONTROL_PANEL.to_string(), tr("控制面板", "Control Panel")),
        mk(SHELL_GOD_MODE.to_string(), tr("上帝模式", "God Mode")),
    ]
}

pub fn user_desktop_dir() -> PathBuf {
    if let Some(real) = crate::native::read_shell_folder_path(false, "Desktop") {
        return real;
    }
    let profile = std::env::var("USERPROFILE").unwrap_or_else(|_| r"C:\Users\Default".to_string());
    PathBuf::from(profile).join("Desktop")
}

pub fn public_desktop_dir() -> PathBuf {
    if let Some(real) = crate::native::read_shell_folder_path(true, "Common Desktop") {
        return real;
    }
    let pub_dir = std::env::var("PUBLIC").unwrap_or_else(|_| r"C:\Users\Public".to_string());
    PathBuf::from(pub_dir).join("Desktop")
}

pub fn scan_desktop(include_public: bool, show_hidden: bool) -> Vec<DesktopItem> {
    let mut dirs = vec![user_desktop_dir()];
    if include_public {
        dirs.push(public_desktop_dir());
    }
    let mut seen = HashSet::new();
    let mut items = Vec::new();
    for dir in dirs {
        let Ok(rd) = fs::read_dir(&dir) else {
            continue;
        };
        for ent in rd.flatten() {
            let path = ent.path();
            let Some(fname) = path.file_name().and_then(|s| s.to_str()) else {
                continue;
            };
            let lower = fname.to_ascii_lowercase();
            if IGNORED_NAMES.contains(&lower.as_str()) {
                continue;
            }
            if !show_hidden {
                if let Ok(meta) = ent.metadata() {
                    let attrs = meta.file_attributes();
                    if (attrs & (FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_SYSTEM)) != 0 {
                        continue;
                    }
                }
            }
            let key = path.to_string_lossy().to_ascii_lowercase();
            if !seen.insert(key) {
                continue;
            }
            if let Some(it) = DesktopItem::from_path(&path) {
                items.push(it);
            }
        }
    }
    items
}

pub fn scan_folder(root: &Path, recursive: bool, show_hidden: bool) -> Vec<DesktopItem> {
    const MAX_DEPTH: usize = 6;
    const CAP: usize = 4000;
    let mut out = Vec::new();
    let mut stack = vec![(root.to_path_buf(), 0usize)];
    while let Some((dir, depth)) = stack.pop() {
        let Ok(rd) = fs::read_dir(&dir) else {
            continue;
        };
        for ent in rd.flatten() {
            if out.len() >= CAP {
                return out;
            }
            let path = ent.path();
            let Some(fname) = path.file_name().and_then(|s| s.to_str()) else {
                continue;
            };
            if IGNORED_NAMES.contains(&fname.to_ascii_lowercase().as_str()) {
                continue;
            }
            let meta = match ent.metadata() {
                Ok(m) => m,
                Err(_) => continue,
            };
            if !show_hidden {
                let attrs = meta.file_attributes();
                if (attrs & (FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_SYSTEM)) != 0 {
                    continue;
                }
            }
            if let Some(item) = DesktopItem::from_path(&path) {
                if recursive && item.is_dir && depth < MAX_DEPTH {
                    stack.push((path, depth + 1));
                }
                out.push(item);
            }
        }
    }
    out
}

pub fn build_pinned(pins: &[String]) -> Vec<DesktopItem> {
    let mut out = Vec::with_capacity(pins.len());
    for p in pins {
        let path = Path::new(p);
        if let Some(item) = DesktopItem::from_path(path) {
            out.push(item);
        } else {
            out.push(DesktopItem::missing_placeholder(p));
        }
    }
    out
}

pub fn organize(cfg: &mut AppConfig, items: &[DesktopItem]) -> HashMap<String, Vec<DesktopItem>> {
    let mut map: HashMap<String, Vec<DesktopItem>> = HashMap::new();
    for b in &cfg.boxes {
        if !b.is_pin_box() {
            map.insert(b.id.clone(), Vec::new());
        }
    }

    // Remove expired pinned overrides
    let present: HashSet<String> = items.iter().map(|i| i.path.to_ascii_lowercase()).collect();
    cfg.pinned
        .retain(|k, _| present.contains(&k.to_ascii_lowercase()));

    let valid_ids: HashSet<&str> = cfg
        .boxes
        .iter()
        .filter(|b| !b.is_pin_box() && b.kind != "system")
        .map(|b| b.id.as_str())
        .collect();

    for item in items {
        let base_target = find_base_box(cfg, item, &valid_ids);
        if let Some(list) = map.get_mut(&base_target) {
            list.push(item.clone());
        } else if let Some(list) = map.get_mut("other") {
            list.push(item.clone());
        } else if let Some((_, first_list)) = map.iter_mut().find(|(k, _)| {
            cfg.boxes
                .iter()
                .find(|b| &b.id == *k)
                .map(|b| b.kind != "system")
                .unwrap_or(true)
        }) {
            // Never silently drop any desktop file even if the user removed the "other" tab
            first_list.push(item.clone());
        }

        // Additive overlay tabs (custom / recent)
        for spec in &cfg.boxes {
            if spec.is_pin_box() || spec.kind == "system" {
                continue;
            }
            if !matches!(spec.kind.as_str(), "custom" | "recent") {
                continue;
            }
            if spec.id == base_target {
                continue;
            }
            if matches_box_rule(spec, item) {
                if let Some(list) = map.get_mut(&spec.id) {
                    list.push(item.clone());
                }
            }
        }
    }

    for spec in &cfg.boxes {
        if spec.kind == "system" {
            // Populate built-in 8 system entries in fixed curated order
            map.insert(spec.id.clone(), system_shortcut_items());
        } else if let Some(list) = map.get_mut(&spec.id) {
            sort_items(list, &spec.sort);
        }
    }

    map
}

fn find_base_box(cfg: &AppConfig, item: &DesktopItem, valid_ids: &HashSet<&str>) -> String {
    // 1. Manual pin override
    if let Some((_, target)) = cfg
        .pinned
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(&item.path))
    {
        if let Some(resolved) = resolve_target(target, valid_ids) {
            return resolved;
        }
    }

    // 2. Custom rules
    for rule in &cfg.rules.custom {
        if !rule.enabled {
            continue;
        }
        if matches_custom_rule(rule, item) {
            if let Some(resolved) = resolve_target(&rule.target, valid_ids) {
                return resolved;
            }
        }
    }

    // 3. Built-in classification
    let builtin = if item.is_dir {
        "folders"
    } else if PROGRAM_EXTS.contains(&item.ext.as_str()) {
        "programs"
    } else if DOC_EXTS.contains(&item.ext.as_str()) {
        "documents"
    } else if IMAGE_EXTS.contains(&item.ext.as_str()) {
        "images"
    } else if ARCHIVE_EXTS.contains(&item.ext.as_str()) {
        "archives"
    } else {
        cfg.rules.unmatched_box.as_str()
    };

    resolve_target(builtin, valid_ids).unwrap_or_else(|| "other".to_string())
}

fn resolve_target(raw: &str, valid_ids: &HashSet<&str>) -> Option<String> {
    let alias = match raw.to_ascii_lowercase().as_str() {
        "apps" | "app" | "shortcuts" | "programs" => "programs",
        "docs" | "doc" | "documents" => "documents",
        "dirs" | "dir" | "folders" => "folders",
        "pics" | "photos" | "images" => "images",
        "zips" | "archive" | "archives" => "archives",
        "recent" => "recent",
        "other" | "misc" => "other",
        _ => raw,
    };
    if valid_ids.contains(alias) {
        Some(alias.to_string())
    } else {
        None
    }
}

fn matches_custom_rule(rule: &RuleRow, item: &DesktopItem) -> bool {
    let val = rule.value.trim();
    if val.is_empty() {
        return false;
    }
    match rule.r#type.to_ascii_lowercase().as_str() {
        "ext" => {
            if item.is_dir || item.ext.is_empty() {
                return false;
            }
            val.split([',', ';', ' '])
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
                .any(|e| {
                    let norm = if e.starts_with('.') {
                        e.to_ascii_lowercase()
                    } else {
                        format!(".{}", e.to_ascii_lowercase())
                    };
                    norm == item.ext
                })
        }
        "contains" => val
            .split([',', ';'])
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .any(|pat| wildcard_match(&item.name, pat)),
        "regex" => Regex::new(val)
            .map(|re| re.is_match(&item.name))
            .unwrap_or(false),
        "kind" => match val.to_ascii_lowercase().as_str() {
            "dir" | "folder" => item.is_dir,
            "file" => !item.is_dir,
            _ => false,
        },
        "mtime" => {
            if let Ok(days) = val.parse::<i64>() {
                let age = Local::now().signed_duration_since(item.mtime).num_days();
                age <= days
            } else {
                false
            }
        }
        "path" => item
            .path
            .to_ascii_lowercase()
            .contains(&val.to_ascii_lowercase()),
        _ => false,
    }
}

pub fn matches_box_rule(spec: &BoxSpec, item: &DesktopItem) -> bool {
    let has_recent = spec.recent_days > 0;
    let has_patterns = spec.patterns.iter().any(|p| !p.trim().is_empty());
    if !has_recent && !has_patterns {
        return false;
    }
    if has_recent {
        let cutoff = Local::now() - chrono::Duration::days(spec.recent_days as i64);
        if item.mtime < cutoff {
            return false;
        }
    }
    if has_patterns {
        let ok = spec.patterns.iter().any(|raw| {
            let p = raw.trim();
            if p.is_empty() {
                return false;
            }
            if p.starts_with('.') && !p.contains('*') && !p.contains('?') {
                item.ext.eq_ignore_ascii_case(p)
            } else if p.contains('*') || p.contains('?') {
                wildcard_match(&item.name, p)
            } else {
                item.name
                    .to_ascii_lowercase()
                    .contains(&p.to_ascii_lowercase())
            }
        });
        if !ok {
            return false;
        }
    }
    true
}

pub fn wildcard_match(text: &str, pattern: &str) -> bool {
    let t: Vec<char> = text.to_lowercase().chars().collect();
    let p: Vec<char> = pattern.to_lowercase().chars().collect();
    let (mut ti, mut pi) = (0usize, 0usize);
    let (mut star_idx, mut match_idx) = (None, 0usize);

    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            ti += 1;
            pi += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star_idx = Some(pi);
            match_idx = ti;
            pi += 1;
        } else if let Some(si) = star_idx {
            pi = si + 1;
            match_idx += 1;
            ti = match_idx;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

pub fn sort_items(items: &mut [DesktopItem], mode: &str) {
    match mode.to_ascii_lowercase().as_str() {
        "type" => items.sort_by(|a, b| {
            a.is_dir
                .cmp(&b.is_dir)
                .reverse()
                .then_with(|| a.ext.cmp(&b.ext))
                .then_with(|| {
                    a.display_name
                        .to_lowercase()
                        .cmp(&b.display_name.to_lowercase())
                })
        }),
        "mtime" => items.sort_by(|a, b| b.mtime.cmp(&a.mtime)),
        "size" => items.sort_by(|a, b| b.size.cmp(&a.size)),
        _ => items.sort_by(|a, b| {
            a.display_name
                .to_lowercase()
                .cmp(&b.display_name.to_lowercase())
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{AppConfig, BoxSpec, RuleRow};
    use crate::palette::{Palette, PRESETS};
    use chrono::Duration;

    fn mk_item(name: &str, is_dir: bool, days_ago: i64, size: u64) -> DesktopItem {
        let ext = if is_dir {
            String::new()
        } else {
            Path::new(name)
                .extension()
                .map(|e| format!(".{}", e.to_string_lossy().to_ascii_lowercase()))
                .unwrap_or_default()
        };
        let display_name = if ext == ".lnk" {
            name.trim_end_matches(".lnk").to_string()
        } else {
            name.to_string()
        };
        DesktopItem {
            path: format!(r"C:\Users\test\Desktop\{}", name),
            name: name.to_string(),
            display_name,
            ext,
            is_dir,
            size,
            mtime: Local::now() - Duration::days(days_ago),
            missing: false,
        }
    }

    #[test]
    fn organize_classifies_builtins_pins_rules_and_overlays() {
        let mut cfg = AppConfig::defaults();
        cfg.rules.custom.push(RuleRow {
            r#type: "ext".into(),
            value: ".rs".into(),
            target: "documents".into(),
            enabled: true,
        });
        cfg.rules.custom.push(RuleRow {
            r#type: "regex".into(),
            value: "^SPEC_.*\\.bin$".into(),
            target: "archives".into(),
            enabled: true,
        });
        cfg.boxes.push(BoxSpec {
            id: "tab_pdf".into(),
            name: "PDF 专题".into(),
            kind: "custom".into(),
            patterns: vec![".pdf".into()],
            recent_days: 0,
            ..Default::default()
        });
        cfg.pinned.insert(
            r"C:\Users\test\Desktop\override.txt".to_ascii_lowercase(),
            "programs".into(),
        );

        let items = vec![
            mk_item("Chrome.lnk", false, 30, 2048),
            mk_item("报告.pdf", false, 2, 102400),
            mk_item("photo.png", false, 10, 50000),
            mk_item("backup.zip", false, 40, 999999),
            mk_item("Projects", true, 1, 0),
            mk_item("main.rs", false, 20, 1200),
            mk_item("SPEC_01.bin", false, 20, 4000),
            mk_item("override.txt", false, 20, 300),
            mk_item("unknown.xyz", false, 20, 100),
        ];

        let buckets = organize(&mut cfg, &items);
        assert!(buckets["programs"].iter().any(|i| i.name == "Chrome.lnk"));
        assert!(buckets["programs"].iter().any(|i| i.name == "override.txt"));
        assert!(buckets["documents"].iter().any(|i| i.name == "报告.pdf"));
        assert!(buckets["documents"].iter().any(|i| i.name == "main.rs"));
        assert!(buckets["images"].iter().any(|i| i.name == "photo.png"));
        assert!(buckets["archives"].iter().any(|i| i.name == "backup.zip"));
        assert!(buckets["archives"].iter().any(|i| i.name == "SPEC_01.bin"));
        assert!(buckets["folders"].iter().any(|i| i.name == "Projects"));
        assert!(buckets["other"].iter().any(|i| i.name == "unknown.xyz"));
        // Additive overlays: recent (<= 7 days) & custom PDF tab
        assert!(buckets["recent"].iter().any(|i| i.name == "报告.pdf"));
        assert!(buckets["recent"].iter().any(|i| i.name == "Projects"));
        assert!(!buckets["recent"].iter().any(|i| i.name == "backup.zip"));
        assert!(buckets["tab_pdf"].iter().any(|i| i.name == "报告.pdf"));
    }

    #[test]
    fn wildcard_and_sort_work() {
        assert!(wildcard_match("2026_季度报告.docx", "*报告*.docx"));
        assert!(wildcard_match("a1b.txt", "a?b.txt"));
        assert!(!wildcard_match("a12b.txt", "a?b.txt"));

        let mut list = vec![
            mk_item("z.txt", false, 1, 100),
            mk_item("a.txt", false, 5, 500),
            mk_item("Folder", true, 3, 0),
        ];
        sort_items(&mut list, "type");
        assert!(list[0].is_dir);
        sort_items(&mut list, "size");
        assert_eq!(list[0].name, "a.txt");
        sort_items(&mut list, "name");
        assert_eq!(list[0].name, "a.txt");
    }

    #[test]
    fn config_v1_migration_and_json_comments() {
        let legacy = r#"
        {
          // trailing comment + trailing comma compatibility
          "version": 1,
          "appearance": { "theme": "dark", "opacity": 80, },
          "boxes": [
            { "id": "programs", "name": "应用", "kind": "programs" },
          ],
        }
        "#;
        let stripped = crate::config::strip_json_comments_and_trailing_commas(legacy);
        let mut cfg: AppConfig = serde_json::from_str(&stripped).expect("legacy json parse");
        cfg.canonicalize();
        assert_eq!(cfg.version, crate::config::CURRENT_VERSION);
        assert!(cfg.boxes.iter().any(|b| b.id == "recent"));
        assert_eq!(PRESETS.len(), 10);
        let pal = Palette::for_theme("glass_dark");
        assert!(pal.accent.a == 255);
    }

    #[test]
    fn system_tab_defaults_and_visibility_toggle_work() {
        let mut cfg = AppConfig::defaults();
        // Default tab order: "system" is first and active by default
        let tabs = cfg.tab_boxes();
        assert!(tabs.len() >= 2);
        assert_eq!(tabs[0].id, "system");
        assert_eq!(tabs[1].id, "programs");
        assert_eq!(cfg.merged.active_tab, "system");
        assert!(tabs.iter().all(|b| b.visible));

        // Legacy v2.4.4 upgrade (no "system" tab yet) inserts "system" at position 0
        let mut legacy = AppConfig::defaults();
        legacy.version = 29;
        legacy.boxes.retain(|b| b.id != "system");
        legacy.canonicalize();
        assert_eq!(legacy.tab_boxes()[0].id, "system");

        // v2.4.5 upgrade (where backfill appended "system" to the end) migrates "system" to position 0
        let mut v245 = AppConfig::defaults();
        v245.version = 29;
        let sys = v245.boxes.remove(0);
        v245.boxes.push(sys);
        v245.canonicalize();
        assert_eq!(v245.tab_boxes()[0].id, "system");
        assert_eq!(v245.version, crate::config::CURRENT_VERSION);

        // Once migrated (version == CURRENT_VERSION), manual user reordering is preserved
        let sys_moved = v245.boxes.remove(0);
        v245.boxes.insert(2, sys_moved);
        v245.canonicalize();
        assert_eq!(v245.tab_boxes()[2].id, "system");

        // System tab populates the 8 curated system entries in exact order
        let buckets = organize(&mut cfg, &[]);
        let sys_items = &buckets["system"];
        assert_eq!(sys_items.len(), 8);
        assert_eq!(sys_items[0].path, SHELL_THIS_PC);
        assert_eq!(sys_items[1].path, SHELL_NETWORK);
        assert_eq!(sys_items[2].path, SHELL_RECYCLE_BIN);
        assert_eq!(sys_items[6].path, SHELL_CONTROL_PANEL);
        assert_eq!(sys_items[7].path, SHELL_GOD_MODE);

        // Hiding "system" removes it from tab_boxes() while keeping it in all_tab_boxes()
        cfg.merged.active_tab = "system".to_string();
        cfg.boxes[0].visible = false;
        cfg.canonicalize();
        assert!(!cfg.tab_boxes().iter().any(|b| b.id == "system"));
        assert!(cfg.all_tab_boxes().iter().any(|b| b.id == "system"));
        assert_eq!(cfg.merged.active_tab, "programs");
    }
}
