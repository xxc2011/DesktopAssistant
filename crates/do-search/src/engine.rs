use crate::pinyin::{self, CompiledTerm, PinyinDict};
use crate::preview;
use do_core::app_info;
use do_core::config::SearchCfg;
use do_core::desktop_model::wildcard_match;
use do_core::native::to_wide;
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use flate2::Compression;
use once_cell::sync::Lazy;
use parking_lot::RwLock;
use rayon::prelude::*;
use regex::Regex;
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FindClose, FindFirstFileExW, FindNextFileW, GetDriveTypeW, GetLogicalDrives,
    FindExInfoBasic, FindExSearchNameMatch, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT,
    FILE_ATTRIBUTE_SYSTEM, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
    FIND_FIRST_EX_LARGE_FETCH, OPEN_EXISTING, WIN32_FIND_DATAW,
};
use windows::Win32::System::Threading::{
    GetCurrentThread, SetThreadPriority, THREAD_MODE_BACKGROUND_BEGIN, THREAD_MODE_BACKGROUND_END,
};
use windows::Win32::System::IO::DeviceIoControl;

pub const CACHE_MAGIC_V4: i32 = 0x53485536; // "SHU6" (invalidates pre-v2.4.3 caches that excluded Program Files / AppData / Windows)
const CONTENT_CACHE_MAGIC_V1: i32 = 0x43435331; // "CCS1"
const CONTENT_CACHE_MAGIC: i32 = 0x43435332; // "CCS2" (includes negative empty-doc markers)
const CONTENT_CACHE_MAX_DOCS: usize = 2400;
const CONTENT_CACHE_DOC_CHARS: usize = 16_000;
const NAME_CHUNK_BITS: u32 = 18;
const NAME_CHUNK_SIZE: usize = 1 << NAME_CHUNK_BITS; // 256 KB
const CHUNK_BITS: u32 = 16;
const CHUNK_SIZE: usize = 1 << CHUNK_BITS; // 65,536
const DEFAULT_MAX_LIVE_ITEMS: usize = 5_000_000;
const UNKNOWN_SIZE: u32 = u32::MAX;

const FLAG_DIR: u8 = 0x01;
const FLAG_HAN: u8 = 0x02;
const FLAG_ROOT: u8 = 0x04;

const IO_REPARSE_TAG_MOUNT_POINT: u32 = 0xA000_0003;
const IO_REPARSE_TAG_SYMLINK: u32 = 0xA000_000C;
const IOCTL_STORAGE_QUERY_PROPERTY: u32 = 0x002D_1400;

/// Only truly unsearchable OS metadata / VCS / package-cache directories are hard-excluded.
/// User-visible exclusions (WinSxS, DriverStore, %TEMP%, cloud drives, etc.) live in
/// `SearchCfg::exclude_dirs` so users can inspect and customize them freely in Settings.
/// Program Files, Program Files (x86), ProgramData, AppData, Windows, and generic folder
/// names like `packages`/`temp`/`cache`/`obj` are NO LONGER hard-excluded.
const DEFAULT_EXCLUDED_DIR_NAMES: &[&str] = &[
    "$recycle.bin",
    "system volume information",
    "config.msi",
    "msocache",
    "perflogs",
    "recovery",
    "windows.old",
    ".git",
    ".hg",
    ".svn",
    "node_modules",
    "__pycache__",
    ".venv",
];

fn matches_exclude_path(full_lower: &str, name_lower: &str, ex_lower: &str) -> bool {
    let ex_clean = ex_lower.trim_end_matches('\\');
    if ex_clean.is_empty() {
        return false;
    }
    if ex_clean.contains('\\') || ex_clean.contains(':') {
        full_lower == ex_clean
            || (full_lower.len() > ex_clean.len()
                && full_lower.starts_with(ex_clean)
                && full_lower.as_bytes()[ex_clean.len()] == b'\\')
    } else if !name_lower.is_empty() {
        name_lower == ex_clean
    } else {
        let seg = format!(r"\{}\", ex_clean);
        let tail = format!(r"\{}", ex_clean);
        full_lower.contains(&seg) || full_lower.ends_with(&tail)
    }
}

fn collect_explicit_roots(cfg: &SearchCfg) -> Vec<String> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut out = Vec::new();
    for raw_dir in cfg
        .extra_dirs
        .iter()
        .chain(cfg.portable_app_dirs.iter())
        .chain(cfg.index_dirs.iter())
    {
        let cleaned = expand_env_vars(raw_dir.trim().trim_matches('"'));
        let cleaned = cleaned.trim().trim_end_matches(['\\', '/']);
        if cleaned.is_empty() {
            continue;
        }
        let norm_lo = cleaned.replace('/', "\\").to_ascii_lowercase();
        if seen.insert(norm_lo.clone()) {
            out.push(norm_lo);
        }
    }
    out
}

fn is_user_excluded_with_roots(
    sub_lo: &str,
    name_lo: &str,
    excl_dirs: &[String],
    explicit_roots: &[String],
) -> bool {
    if excl_dirs.is_empty() {
        return false;
    }
    let enclosing_len = explicit_roots
        .iter()
        .filter(|er| {
            sub_lo == er.as_str()
                || (sub_lo.len() > er.len()
                    && sub_lo.starts_with(er.as_str())
                    && sub_lo.as_bytes()[er.len()] == b'\\')
        })
        .map(|er| er.len())
        .max();
    excl_dirs.iter().any(|ex| {
        let ex_clean = ex.trim_end_matches('\\');
        if ex_clean.is_empty() {
            return false;
        }
        if let Some(er_len) = enclosing_len {
            if (ex_clean.contains('\\') || ex_clean.contains(':')) && ex_clean.len() <= er_len {
                return false;
            }
        }
        matches_exclude_path(sub_lo, name_lo, ex)
    })
}

fn system_noise_prefixes() -> &'static Vec<String> {
    static PREFIXES: Lazy<Vec<String>> = Lazy::new(|| {
        let mut out = Vec::new();
        for key in ["WINDIR", "ProgramFiles", "ProgramFiles(x86)", "ProgramData", "APPDATA", "LOCALAPPDATA"] {
            if let Ok(val) = std::env::var(key) {
                let mut s = val.trim().replace('/', "\\").to_ascii_lowercase();
                if !s.is_empty() {
                    if !s.ends_with('\\') {
                        s.push('\\');
                    }
                    out.push(s);
                }
            }
        }
        out
    });
    &PREFIXES
}

fn is_system_program_noise_path(path_lower: &str) -> bool {
    system_noise_prefixes()
        .iter()
        .any(|p| path_lower.starts_with(p.as_str()))
}

const DOC_BOOST_EXTS: &[&str] = &[
    ".doc", ".docx", ".xls", ".xlsx", ".ppt", ".pptx", ".pdf", ".wps", ".et", ".dps", ".txt",
    ".md", ".rtf", ".csv",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchTypeFilter {
    All = 0,
    FileOnly = 1,
    FolderOnly = 2,
    Document = 3,
    Image = 4,
    Archive = 5,
    Media = 6,
    Code = 7,
    RichDoc = 8,
    PlainDoc = 9,
    SearchableContent = 10,
    SourceCode = 11,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchTimeFilter {
    All = 0,
    Today = 1,
    Last7Days = 2,
    Last30Days = 3,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchSizeFilter {
    All = 0,
    Over1Mb = 1,
    Over10Mb = 2,
    Over100Mb = 3,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchSortBy {
    Relevance,
    Name,
    Size,
    Modified,
}

#[derive(Debug, Clone)]
pub struct SearchQueryOptions {
    pub query: String,
    pub type_filter: SearchTypeFilter,
    pub time_filter: SearchTimeFilter,
    pub size_filter: SearchSizeFilter,
    pub sort_by: SearchSortBy,
    pub descending: bool,
    pub prioritize_chinese_pinyin: bool,
    pub enable_pinyin: bool,
    pub limit: usize,
}

impl Default for SearchQueryOptions {
    fn default() -> Self {
        Self {
            query: String::new(),
            type_filter: SearchTypeFilter::All,
            time_filter: SearchTimeFilter::All,
            size_filter: SearchSizeFilter::All,
            sort_by: SearchSortBy::Modified,
            descending: true,
            prioritize_chinese_pinyin: true,
            enable_pinyin: true,
            limit: 500,
        }
    }
}

#[derive(Debug, Clone)]
pub struct DiskDirUsage {
    pub path: String,
    pub name: String,
    pub bytes: u64,
    pub file_count: u64,
}

#[derive(Debug, Clone)]
pub struct DiskFileUsage {
    pub path: String,
    pub name: String,
    pub bytes: u64,
    pub modified_unix: u32,
}

#[derive(Debug, Clone, Default)]
pub struct DiskSpaceReport {
    pub indexed_count: usize,
    pub indexed_drives: Vec<char>,
    pub top_dirs: Vec<DiskDirUsage>,
    pub top_files: Vec<DiskFileUsage>,
}

#[derive(Debug, Clone)]
pub struct WizEntry {
    pub path: String,
    pub name: String,
    pub is_dir: bool,
    pub bytes: u64,
    pub file_count: u64,
    pub modified_unix: u32,
    pub share_pct: f32,
}

#[derive(Debug, Clone)]
pub struct WizTypeStat {
    pub label: &'static str,
    pub bytes: u64,
    pub file_count: u64,
    pub share_pct: f32,
}

#[derive(Debug, Clone, Default)]
pub struct WizTreeView {
    pub current_root: String,
    pub parent_root: Option<String>,
    pub total_bytes: u64,
    pub total_files: u64,
    pub entries: Vec<WizEntry>,
    pub type_stats: Vec<WizTypeStat>,
    pub top_files: Vec<DiskFileUsage>,
    pub indexed_drives: Vec<char>,
    pub indexed_count: usize,
}

#[derive(Debug, Clone)]
pub struct SearchHit {
    pub name: String,
    pub full_path: String,
    pub dir_path: String,
    pub ext: String,
    pub is_dir: bool,
    pub size: u64,
    pub mod_sec: u32,
    pub score: i32,
    pub matched_line: String,
}

#[derive(Debug, Clone)]
pub struct DriveOption {
    pub root: String, // e.g. "C:\\"
    pub letter: String, // e.g. "C:"
    pub is_removable: bool,
    pub display_text: String,
}

#[repr(C, packed)]
#[derive(Clone, Copy)]
struct EntryScan {
    name_offset: u32,
    parent_id: i32,
    flags: u8,
}

struct Snapshot {
    #[allow(dead_code)]
    version: u64,
    name_chunks: Vec<Vec<u8>>,
    name_chunk_used: Vec<usize>,
    scan_chunks: Vec<Vec<EntryScan>>,
    mod_chunks: Vec<Vec<u32>>,
    size_chunks: Vec<Vec<u32>>,
    count: usize,
    live_count: usize,
}

impl Snapshot {
    fn empty() -> Self {
        Self {
            version: 0,
            name_chunks: Vec::new(),
            name_chunk_used: Vec::new(),
            scan_chunks: Vec::new(),
            mod_chunks: Vec::new(),
            size_chunks: Vec::new(),
            count: 0,
            live_count: 0,
        }
    }

    #[inline]
    fn get_scan(&self, idx: usize) -> EntryScan {
        self.scan_chunks[idx >> CHUNK_BITS][idx & (CHUNK_SIZE - 1)]
    }

    #[inline]
    fn get_mod(&self, idx: usize) -> u32 {
        self.mod_chunks[idx >> CHUNK_BITS][idx & (CHUNK_SIZE - 1)]
    }

    #[inline]
    fn get_size_packed(&self, idx: usize) -> u32 {
        self.size_chunks[idx >> CHUNK_BITS][idx & (CHUNK_SIZE - 1)]
    }

    fn name_slice(&self, name_offset: u32) -> (&str, usize, bool) {
        let chunk_idx = (name_offset >> NAME_CHUNK_BITS) as usize;
        let off = (name_offset & ((NAME_CHUNK_SIZE as u32) - 1)) as usize;
        let chunk = &self.name_chunks[chunk_idx];
        let b0 = chunk[off];
        let (utf8_len, traits, data_start) = if (b0 & 0x80) == 0 {
            (b0 as usize, chunk[off + 1], off + 2)
        } else {
            let hi = (b0 & 0x7F) as usize;
            let lo = chunk[off + 1] as usize;
            ((hi << 8) | lo, chunk[off + 2], off + 3)
        };
        let ext_len = (traits & 0x7F) as usize;
        let has_han = (traits & 0x80) != 0;
        let s = std::str::from_utf8(&chunk[data_start..data_start + utf8_len]).unwrap_or("");
        (s, ext_len, has_han)
    }

    fn build_full_path(&self, idx: usize) -> (String, String) {
        let mut parts: Vec<&str> = Vec::with_capacity(8);
        let mut cur = idx as i32;
        let mut guard = 0;
        while cur >= 0 && guard < 128 {
            let e = self.get_scan(cur as usize);
            let (name, _, _) = self.name_slice(e.name_offset);
            parts.push(name);
            cur = e.parent_id;
            guard += 1;
        }
        parts.reverse();
        if parts.is_empty() {
            return (String::new(), String::new());
        }
        let full = join_win_parts(&parts);
        let dir = if parts.len() > 1 {
            join_win_parts(&parts[..parts.len() - 1])
        } else {
            String::new()
        };
        (full, dir)
    }

    fn estimated_memory_mb(&self) -> f64 {
        let name_bytes: usize = self.name_chunks.iter().map(|c| c.len()).sum();
        let entry_bytes = self.count * (std::mem::size_of::<EntryScan>() + 8);
        (name_bytes + entry_bytes) as f64 / (1024.0 * 1024.0)
    }
}

fn join_win_parts(parts: &[&str]) -> String {
    let mut out = String::new();
    for (i, p) in parts.iter().enumerate() {
        if i > 0 && !out.ends_with('\\') {
            out.push('\\');
        }
        out.push_str(p);
    }
    out
}

#[inline]
fn pack_size(bytes: u64) -> u32 {
    (bytes as f32).to_bits()
}

#[inline]
fn unpack_size(packed: u32) -> u64 {
    if packed == UNKNOWN_SIZE {
        return 0;
    }
    let f = f32::from_bits(packed);
    if f <= 0.0 {
        0
    } else {
        (f as f64 + 0.5) as u64
    }
}

fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut h: u64 = 14695981039346656037;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(1099511628211);
    }
    h ^ (h >> 29)
}

// =========================================================================
// FastSearchEngine Singleton
// =========================================================================

pub struct FastSearchEngine {
    snap: RwLock<Arc<Snapshot>>,
    cfg: RwLock<SearchCfg>,
    scanning: AtomicBool,
    content_warming: AtomicBool,
    active_content_searches: AtomicU64,
    content_cache: RwLock<Arc<HashMap<String, (u32, String)>>>,
    status_text: RwLock<String>,
    version_counter: AtomicU64,
}

static INSTANCE: Lazy<FastSearchEngine> = Lazy::new(FastSearchEngine::new);

impl FastSearchEngine {
    fn new() -> Self {
        Self {
            snap: RwLock::new(Arc::new(Snapshot::empty())),
            cfg: RwLock::new(SearchCfg::default()),
            scanning: AtomicBool::new(false),
            content_warming: AtomicBool::new(false),
            active_content_searches: AtomicU64::new(0),
            content_cache: RwLock::new(Arc::new(HashMap::new())),
            status_text: RwLock::new("等待索引…".to_string()),
            version_counter: AtomicU64::new(1),
        }
    }

    pub fn instance() -> &'static Self {
        &INSTANCE
    }

    pub fn update_config(&self, cfg: SearchCfg) {
        *self.cfg.write() = cfg;
    }

    pub fn is_scanning(&self) -> bool {
        self.scanning.load(Ordering::Relaxed)
    }

    pub fn live_count(&self) -> usize {
        self.snap.read().live_count
    }

    /// Scans the in-memory file index for an exact case-insensitive filename match (e.g. `quicklook.exe`)
    /// and verifies the file exists on disk.
    pub fn find_exact_file_path(&self, file_name_lower: &str) -> Option<String> {
        let snap = self.snap.read().clone();
        for idx in 0..snap.count {
            let e = snap.get_scan(idx);
            if (e.flags & (FLAG_ROOT | FLAG_DIR)) != 0 {
                continue;
            }
            let (name, _, _) = snap.name_slice(e.name_offset);
            if name.eq_ignore_ascii_case(file_name_lower) {
                let (full_path, _) = snap.build_full_path(idx);
                if Path::new(&full_path).is_file() {
                    return Some(full_path);
                }
            }
        }
        None
    }

    pub fn estimated_memory_mb(&self) -> f64 {
        self.snap.read().estimated_memory_mb()
    }

    pub fn status_text(&self) -> String {
        self.status_text.read().clone()
    }

    pub fn cache_path() -> PathBuf {
        app_info::data_dir().join("search_index.bin")
    }

    pub fn content_cache_path() -> PathBuf {
        app_info::data_dir().join("content_index.bin")
    }

    pub fn start(&'static self, cfg: SearchCfg) {
        self.update_config(cfg);
        if !self.cfg.read().enabled {
            return;
        }
        let cpath = Self::content_cache_path();
        if let Ok(loaded_cc) = load_content_cache(&cpath) {
            *self.content_cache.write() = Arc::new(loaded_cc);
        }
        // Try load SHU5 cache first
        let cache = Self::cache_path();
        let need_rebuild = if let Ok(meta) = fs::metadata(&cache) {
            let age = meta
                .modified()
                .ok()
                .and_then(|t| SystemTime::now().duration_since(t).ok())
                .unwrap_or(Duration::from_secs(999_999));
            if let Ok(loaded) = load_cache_v4(&cache, self.next_ver()) {
                let cnt = loaded.live_count;
                *self.snap.write() = Arc::new(loaded);
                *self.status_text.write() = format!("已索引 {} 项（缓存）", cnt);
                cnt == 0 || age >= Duration::from_secs(7 * 24 * 3600)
            } else {
                true
            }
        } else {
            true
        };

        if need_rebuild {
            self.rebuild_async();
        } else if self.content_cache.read().len() < 1600 {
            self.warm_content_cache_async();
        }
    }

    pub fn rebuild_async(&'static self) {
        if self.scanning.swap(true, Ordering::SeqCst) {
            return;
        }
        let cfg = self.cfg.read().clone();
        let _ = thread::Builder::new()
            .name("fast-search-scan".to_string())
            .spawn(move || {
                let _bg = BgIoPriorityGuard::enter();
                *self.status_text.write() = "正在建立全盘快速索引…".to_string();
                let snap = scan_all(&cfg, self.next_ver());
                let cnt = snap.live_count;
                let _ = save_cache_v4(&Self::cache_path(), &snap);
                *self.snap.write() = Arc::new(snap);
                *self.status_text.write() = format!("已索引 {} 项", cnt);
                self.scanning.store(false, Ordering::SeqCst);
                crate::mem_trim::trim_working_set();
                self.warm_content_cache_async();
            });
    }

    pub fn warm_content_cache_async(&'static self) {
        if self.content_warming.swap(true, Ordering::SeqCst) {
            return;
        }
        let _ = thread::Builder::new()
            .name("fast-search-content-warm".to_string())
            .spawn(move || {
                let _bg = BgIoPriorityGuard::enter();
                // Skip spinning HDDs during background content pre-warming so large
                // mechanical drives never thrash on startup; HDD docs are still searched
                // on-demand whenever the user explicitly runs a content search.
                let pool: Vec<SearchHit> = self
                    .collect_content_candidates(&[], 1400, 500, 350)
                    .into_iter()
                    .filter(|h| !is_path_on_hdd(&h.full_path))
                    .collect();
                let prev = self.content_cache.read().clone();
                let mut map = HashMap::with_capacity(pool.len().min(CONTENT_CACHE_MAX_DOCS));
                let mut batch_num = 0usize;
                for chunk in pool.chunks(32) {
                    while self.active_content_searches.load(Ordering::Relaxed) > 0 {
                        thread::sleep(Duration::from_millis(80));
                    }
                    let extracted: Vec<(String, u32, String)> = chunk
                        .par_iter()
                        .map(|h| {
                            let key = h.full_path.to_ascii_lowercase();
                            if let Some((ms, txt)) = prev.get(&key) {
                                if *ms == h.mod_sec {
                                    return (key, *ms, txt.clone());
                                }
                            }
                            let txt = preview::extract_text_for_search(
                                Path::new(&h.full_path),
                                CONTENT_CACHE_DOC_CHARS,
                            )
                            .unwrap_or_default();
                            (key, h.mod_sec, txt)
                        })
                        .collect();
                    for (k, ms, t) in extracted {
                        if map.len() < CONTENT_CACHE_MAX_DOCS {
                            map.insert(k, (ms, t));
                        }
                    }
                    batch_num += 1;
                    if batch_num % 5 == 0 {
                        *self.content_cache.write() = Arc::new(map.clone());
                    }
                    if map.len() >= CONTENT_CACHE_MAX_DOCS {
                        break;
                    }
                    thread::sleep(Duration::from_millis(25));
                }
                let _ = save_content_cache(&Self::content_cache_path(), &map);
                *self.content_cache.write() = Arc::new(map);
                self.content_warming.store(false, Ordering::SeqCst);
                crate::mem_trim::trim_working_set();
            });
    }

    pub fn build_sync_for_roots(&self, roots: &[PathBuf]) {
        let ver = self.next_ver();
        let mut builder = IndexBuilder::new();
        for r in roots {
            if r.is_dir() {
                builder.scan_root(r);
            }
        }
        let snap = builder.finish(ver);
        let cnt = snap.live_count;
        *self.snap.write() = Arc::new(snap);
        *self.status_text.write() = format!("已索引 {} 项", cnt);
    }

    pub fn save_cache_to(&self, path: &Path) -> anyhow::Result<()> {
        let s = self.snap.read().clone();
        save_cache_v4(path, &s)
    }

    pub fn load_cache_from(&self, path: &Path) -> anyhow::Result<usize> {
        let s = load_cache_v4(path, self.next_ver())?;
        let cnt = s.live_count;
        *self.snap.write() = Arc::new(s);
        Ok(cnt)
    }

    /// Instant O(N) directory & large-file disk usage analysis powered by the in-memory search index.
    pub fn analyze_disk_space(
        &self,
        drive_filter: Option<char>,
        min_file_bytes: u64,
        top_dirs_limit: usize,
        top_files_limit: usize,
    ) -> DiskSpaceReport {
        let snap = self.snap.read().clone();
        if snap.count == 0 {
            return DiskSpaceReport::default();
        }
        let filter_upper = drive_filter.map(|c| c.to_ascii_uppercase());

        // Map root entries to their drive letter (e.g., "C:\\" -> 'C')
        let mut root_drive: HashMap<i32, char> = HashMap::new();
        let mut drives_set: Vec<char> = Vec::new();
        for idx in 0..snap.count {
            let e = snap.get_scan(idx);
            if (e.flags & FLAG_ROOT) != 0 {
                let (name, _, _) = snap.name_slice(e.name_offset);
                if let Some(ch) = name.chars().next().filter(|c| c.is_ascii_alphabetic()) {
                    let up = ch.to_ascii_uppercase();
                    root_drive.insert(idx as i32, up);
                    if !drives_set.contains(&up) {
                        drives_set.push(up);
                    }
                }
            }
        }
        drives_set.sort();

        // Compute depth & root drive per entry lazily via memoized array
        let mut entry_drive: Vec<u8> = vec![0; snap.count];
        let mut entry_depth: Vec<u8> = vec![0; snap.count];
        for idx in 0..snap.count {
            let e = snap.get_scan(idx);
            if (e.flags & FLAG_ROOT) != 0 {
                entry_drive[idx] = root_drive.get(&(idx as i32)).copied().unwrap_or('\0') as u8;
                entry_depth[idx] = 0;
            } else if e.parent_id >= 0 && (e.parent_id as usize) < idx {
                let p = e.parent_id as usize;
                entry_drive[idx] = entry_drive[p];
                entry_depth[idx] = entry_depth[p].saturating_add(1);
            } else {
                // Fallback walk if parent_id >= idx
                let mut cur = e.parent_id;
                let mut depth = 1u8;
                let mut drv = 0u8;
                let mut guard = 0;
                while cur >= 0 && guard < 64 {
                    let cu = cur as usize;
                    if cu >= snap.count {
                        break;
                    }
                    if entry_drive[cu] != 0 {
                        drv = entry_drive[cu];
                        depth = depth.saturating_add(entry_depth[cu]);
                        break;
                    }
                    let pe = snap.get_scan(cu);
                    if (pe.flags & FLAG_ROOT) != 0 {
                        drv = root_drive.get(&cur).copied().unwrap_or('\0') as u8;
                        break;
                    }
                    cur = pe.parent_id;
                    depth = depth.saturating_add(1);
                    guard += 1;
                }
                entry_drive[idx] = drv;
                entry_depth[idx] = depth;
            }
        }

        let mut dir_bytes: Vec<u64> = vec![0; snap.count];
        let mut dir_files: Vec<u64> = vec![0; snap.count];
        let mut big_files: Vec<(u64, usize)> = Vec::new();

        for idx in 0..snap.count {
            let e = snap.get_scan(idx);
            if (e.flags & (FLAG_DIR | FLAG_ROOT)) != 0 {
                continue;
            }
            if let Some(want) = filter_upper {
                if entry_drive[idx] != want as u8 {
                    continue;
                }
            }
            let sz = unpack_size(snap.get_size_packed(idx));
            if sz == 0 {
                continue;
            }
            if sz >= min_file_bytes {
                big_files.push((sz, idx));
            }
            // Propagate file size up to ancestor directories
            let mut cur = e.parent_id;
            let mut guard = 0;
            while cur >= 0 && guard < 64 {
                let cu = cur as usize;
                if cu >= snap.count {
                    break;
                }
                dir_bytes[cu] = dir_bytes[cu].saturating_add(sz);
                dir_files[cu] = dir_files[cu].saturating_add(1);
                let pe = snap.get_scan(cu);
                if (pe.flags & FLAG_ROOT) != 0 {
                    break;
                }
                cur = pe.parent_id;
                guard += 1;
            }
        }

        // Pick top folders (depth 1..=3 so users see actionable heavy folders, not just C:\)
        let mut dir_cands: Vec<(u64, usize)> = Vec::new();
        for idx in 0..snap.count {
            let e = snap.get_scan(idx);
            if (e.flags & FLAG_DIR) == 0 || (e.flags & FLAG_ROOT) != 0 {
                continue;
            }
            if let Some(want) = filter_upper {
                if entry_drive[idx] != want as u8 {
                    continue;
                }
            }
            let d = entry_depth[idx];
            if !(1..=3).contains(&d) {
                continue;
            }
            let b = dir_bytes[idx];
            if b >= 10 * 1024 * 1024 {
                dir_cands.push((b, idx));
            }
        }
        dir_cands.sort_by(|a, b| b.0.cmp(&a.0));
        dir_cands.truncate(top_dirs_limit);

        let top_dirs = dir_cands
            .into_iter()
            .map(|(bytes, idx)| {
                let (path, _) = snap.build_full_path(idx);
                let (name, _, _) = snap.name_slice(snap.get_scan(idx).name_offset);
                DiskDirUsage {
                    path,
                    name: name.to_string(),
                    bytes,
                    file_count: dir_files[idx],
                }
            })
            .collect();

        big_files.sort_by(|a, b| b.0.cmp(&a.0));
        big_files.truncate(top_files_limit);

        let top_files = big_files
            .into_iter()
            .map(|(bytes, idx)| {
                let (path, _) = snap.build_full_path(idx);
                let (name, _, _) = snap.name_slice(snap.get_scan(idx).name_offset);
                DiskFileUsage {
                    path,
                    name: name.to_string(),
                    bytes,
                    modified_unix: snap.get_mod(idx),
                }
            })
            .collect();

        DiskSpaceReport {
            indexed_count: snap.live_count,
            indexed_drives: drives_set,
            top_dirs,
            top_files,
        }
    }

    /// WizTree-style instant hierarchical disk usage analyzer powered by the in-memory index.
    /// When `root_path` is None/empty, displays all indexed drives (or top-level roots) with
    /// recursive sizes; when `root_path` is a folder path (e.g. `C:\` or `D:\Games`), lists its
    /// direct child folders & files sorted by size with percentage bars, file-type distribution,
    /// and largest files within that subtree.
    pub fn analyze_wiztree(&self, root_path: Option<&str>, top_files_limit: usize) -> WizTreeView {
        let snap = self.snap.read().clone();
        if snap.count == 0 {
            return WizTreeView::default();
        }

        let mut drives_set: Vec<char> = Vec::new();
        for idx in 0..snap.count {
            let e = snap.get_scan(idx);
            if (e.flags & FLAG_ROOT) != 0 {
                let (name, _, _) = snap.name_slice(e.name_offset);
                if let Some(ch) = name.chars().next().filter(|c| c.is_ascii_alphabetic()) {
                    let up = ch.to_ascii_uppercase();
                    if !drives_set.contains(&up) {
                        drives_set.push(up);
                    }
                }
            }
        }
        drives_set.sort();

        // Compute recursive byte/file totals for every directory node in one pass
        let mut dir_bytes: Vec<u64> = vec![0; snap.count];
        let mut dir_files: Vec<u64> = vec![0; snap.count];
        for idx in 0..snap.count {
            let e = snap.get_scan(idx);
            if (e.flags & (FLAG_DIR | FLAG_ROOT)) != 0 {
                continue;
            }
            let sz = unpack_size(snap.get_size_packed(idx));
            let mut cur = e.parent_id;
            let mut guard = 0;
            while cur >= 0 && guard < 64 {
                let cu = cur as usize;
                if cu >= snap.count {
                    break;
                }
                dir_bytes[cu] = dir_bytes[cu].saturating_add(sz);
                dir_files[cu] = dir_files[cu].saturating_add(1);
                let pe = snap.get_scan(cu);
                cur = pe.parent_id;
                guard += 1;
            }
        }

        // Locate target root node if specified
        let norm_root = root_path
            .map(|s| s.trim().trim_end_matches('\\').to_string())
            .filter(|s| !s.is_empty());

        let target_idx: Option<usize> = if let Some(ref want) = norm_root {
            let want_with_slash = if want.len() == 2 && want.ends_with(':') {
                format!("{}\\", want)
            } else {
                want.clone()
            };
            let mut found = None;
            for idx in 0..snap.count {
                let e = snap.get_scan(idx);
                if (e.flags & (FLAG_DIR | FLAG_ROOT)) == 0 {
                    continue;
                }
                let (full, _) = snap.build_full_path(idx);
                if full.trim_end_matches('\\').eq_ignore_ascii_case(want)
                    || full.eq_ignore_ascii_case(&want_with_slash)
                {
                    found = Some(idx);
                    break;
                }
            }
            found
        } else {
            None
        };

        // Mark which nodes are inside the target subtree (for file-type breakdown & top files)
        let mut in_subtree: Vec<bool> = vec![false; snap.count];
        if let Some(tidx) = target_idx {
            in_subtree[tidx] = true;
            for idx in 0..snap.count {
                if idx == tidx {
                    continue;
                }
                let e = snap.get_scan(idx);
                if e.parent_id >= 0 && (e.parent_id as usize) < idx {
                    in_subtree[idx] = in_subtree[e.parent_id as usize];
                } else {
                    let mut cur = e.parent_id;
                    let mut guard = 0;
                    while cur >= 0 && guard < 64 {
                        let cu = cur as usize;
                        if cu >= snap.count {
                            break;
                        }
                        if cu == tidx || in_subtree[cu] {
                            in_subtree[idx] = true;
                            break;
                        }
                        cur = snap.get_scan(cu).parent_id;
                        guard += 1;
                    }
                }
            }
        }

        // File type buckets (WizTree File Types view)
        // 0: 视频, 1: 压缩与镜像, 2: 安装包与程序, 3: 图片, 4: 文档与PDF, 5: 音频, 6: 代码与数据, 7: 其他
        const TYPE_LABELS: [&str; 8] = [
            "视频媒体",
            "压缩包/镜像",
            "程序/安装包",
            "图片素材",
            "文档/PDF",
            "音频音乐",
            "代码/日志",
            "其他文件",
        ];
        let mut type_bytes = [0u64; 8];
        let mut type_counts = [0u64; 8];
        let mut big_files: Vec<(u64, usize)> = Vec::new();

        for idx in 0..snap.count {
            if target_idx.is_some() && !in_subtree[idx] {
                continue;
            }
            let e = snap.get_scan(idx);
            if (e.flags & (FLAG_DIR | FLAG_ROOT)) != 0 {
                continue;
            }
            let sz = unpack_size(snap.get_size_packed(idx));
            if sz == 0 {
                continue;
            }
            let (name, ext_len, _) = snap.name_slice(e.name_offset);
            let ext = if ext_len > 0 && ext_len < name.len() {
                name[name.len() - ext_len..].to_ascii_lowercase()
            } else {
                String::new()
            };
            let bucket = match ext.as_str() {
                ".mp4" | ".mkv" | ".avi" | ".mov" | ".wmv" | ".flv" | ".webm" | ".m2ts" | ".m4v" => 0,
                ".zip" | ".rar" | ".7z" | ".tar" | ".gz" | ".xz" | ".iso" | ".wim" | ".esd" | ".vhd" | ".vhdx" | ".cab" => 1,
                ".exe" | ".msi" | ".msix" | ".dll" | ".pak" | ".appx" => 2,
                ".jpg" | ".jpeg" | ".png" | ".gif" | ".bmp" | ".webp" | ".psd" | ".raw" | ".heic" | ".tif" | ".tiff" | ".svg" => 3,
                ".pdf" | ".doc" | ".docx" | ".xls" | ".xlsx" | ".ppt" | ".pptx" | ".wps" | ".et" | ".dps" | ".txt" | ".md" | ".epub" => 4,
                ".mp3" | ".flac" | ".wav" | ".aac" | ".ogg" | ".m4a" | ".ape" => 5,
                ".rs" | ".cs" | ".cpp" | ".c" | ".h" | ".py" | ".js" | ".ts" | ".json" | ".xml" | ".sql" | ".db" | ".sqlite" | ".log" => 6,
                _ => 7,
            };
            type_bytes[bucket] = type_bytes[bucket].saturating_add(sz);
            type_counts[bucket] += 1;
            if sz >= 10 * 1024 * 1024 {
                big_files.push((sz, idx));
            }
        }

        // Collect immediate entries at target_idx (or all roots if None)
        let mut raw_entries: Vec<(u64, u64, usize, bool)> = Vec::new();
        let (current_root, parent_root, total_bytes, total_files) = if let Some(tidx) = target_idx {
            let (cur_path, par_path) = snap.build_full_path(tidx);
            let t_bytes = dir_bytes[tidx];
            let t_files = dir_files[tidx];
            let t_e = snap.get_scan(tidx);
            let parent = if (t_e.flags & FLAG_ROOT) != 0 {
                Some(String::new()) // back to all-drives overview
            } else {
                Some(par_path)
            };
            for idx in 0..snap.count {
                let e = snap.get_scan(idx);
                if e.parent_id == tidx as i32 {
                    let is_dir = (e.flags & FLAG_DIR) != 0;
                    let (b, fc) = if is_dir {
                        (dir_bytes[idx], dir_files[idx])
                    } else {
                        (unpack_size(snap.get_size_packed(idx)), 1)
                    };
                    if b > 0 || is_dir {
                        raw_entries.push((b, fc, idx, is_dir));
                    }
                }
            }
            (cur_path, parent, t_bytes, t_files)
        } else {
            let mut sum_b = 0u64;
            let mut sum_f = 0u64;
            for idx in 0..snap.count {
                let e = snap.get_scan(idx);
                if (e.flags & FLAG_ROOT) != 0 {
                    let b = dir_bytes[idx];
                    let fc = dir_files[idx];
                    sum_b = sum_b.saturating_add(b);
                    sum_f = sum_f.saturating_add(fc);
                    raw_entries.push((b, fc, idx, true));
                }
            }
            ("全部已索引磁盘".to_string(), None, sum_b, sum_f)
        };

        raw_entries.sort_by(|a, b| b.0.cmp(&a.0));
        raw_entries.truncate(160);

        let mut removed_bytes = 0u64;
        let mut removed_files = 0u64;
        let mut live_entries: Vec<WizEntry> = Vec::with_capacity(raw_entries.len().min(120));
        for (bytes, file_count, idx, is_dir) in raw_entries {
            let (path, _) = snap.build_full_path(idx);
            if !Path::new(&path).exists() {
                removed_bytes = removed_bytes.saturating_add(bytes);
                removed_files = removed_files.saturating_add(file_count);
                continue;
            }
            if live_entries.len() >= 120 {
                break;
            }
            let (name, _, _) = snap.name_slice(snap.get_scan(idx).name_offset);
            live_entries.push(WizEntry {
                path,
                name: name.to_string(),
                is_dir,
                bytes,
                file_count,
                modified_unix: snap.get_mod(idx),
                share_pct: 0.0,
            });
        }
        let adj_total_bytes = total_bytes.saturating_sub(removed_bytes);
        let adj_total_files = total_files.saturating_sub(removed_files);
        let denom = adj_total_bytes.max(1) as f64;
        for e in &mut live_entries {
            e.share_pct = ((e.bytes as f64 / denom) * 100.0) as f32;
        }
        let entries = live_entries;

        let mut type_stats: Vec<WizTypeStat> = (0..8)
            .filter(|&i| type_bytes[i] > 0)
            .map(|i| WizTypeStat {
                label: TYPE_LABELS[i],
                bytes: type_bytes[i],
                file_count: type_counts[i],
                share_pct: ((type_bytes[i] as f64 / denom) * 100.0) as f32,
            })
            .collect();
        type_stats.sort_by(|a, b| b.bytes.cmp(&a.bytes));

        big_files.sort_by(|a, b| b.0.cmp(&a.0));
        let mut top_files: Vec<DiskFileUsage> = Vec::with_capacity(top_files_limit);
        for (bytes, idx) in big_files {
            if top_files.len() >= top_files_limit {
                break;
            }
            let (path, _) = snap.build_full_path(idx);
            if !Path::new(&path).exists() {
                continue;
            }
            let (name, _, _) = snap.name_slice(snap.get_scan(idx).name_offset);
            top_files.push(DiskFileUsage {
                path,
                name: name.to_string(),
                bytes,
                modified_unix: snap.get_mod(idx),
            });
        }

        WizTreeView {
            current_root,
            parent_root,
            total_bytes: adj_total_bytes,
            total_files: adj_total_files,
            entries,
            type_stats,
            top_files,
            indexed_drives: drives_set,
            indexed_count: snap.live_count,
        }
    }

    /// Finds directories across ALL indexed drives whose exact folder name matches any name in `names_lower`.
    /// Useful for locating moved software data folders (e.g., `WeChat Files`, `Tencent Files`, `xwechat_files`).
    pub fn find_dirs_by_names(&self, names_lower: &[&str]) -> Vec<PathBuf> {
        let snap = self.snap.read().clone();
        if snap.count == 0 || names_lower.is_empty() {
            return Vec::new();
        }
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        for idx in 0..snap.count {
            let e = snap.get_scan(idx);
            if (e.flags & FLAG_DIR) == 0 || (e.flags & FLAG_ROOT) != 0 {
                continue;
            }
            let (name, _, _) = snap.name_slice(e.name_offset);
            if names_lower.iter().any(|t| name.eq_ignore_ascii_case(t)) {
                let (full, _) = snap.build_full_path(idx);
                let key = full.to_ascii_lowercase();
                if seen.insert(key) {
                    let p = PathBuf::from(&full);
                    if p.is_dir() {
                        out.push(p);
                    }
                }
            }
        }
        out
    }

    fn next_ver(&self) -> u64 {
        self.version_counter.fetch_add(1, Ordering::Relaxed)
    }

    /// Two-phase Lertaro file search
    pub fn search_files(&self, opts: &SearchQueryOptions) -> Vec<SearchHit> {
        let snap = self.snap.read().clone();
        if snap.count == 0 {
            return Vec::new();
        }
        let cfg = self.cfg.read().clone();
        let parsed = parse_query(&opts.query);
        let terms: Vec<CompiledTerm> = parsed.terms.iter().map(|t| CompiledTerm::compile(t)).collect();
        let joined = pinyin::try_join_ascii_terms(&terms);

        let now_sec = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs() as u32)
            .unwrap_or(0);
        let time_cutoff = match opts.time_filter {
            SearchTimeFilter::All => 0u32,
            SearchTimeFilter::Today => now_sec.saturating_sub(24 * 3600),
            SearchTimeFilter::Last7Days => now_sec.saturating_sub(7 * 24 * 3600),
            SearchTimeFilter::Last30Days => now_sec.saturating_sub(30 * 24 * 3600),
        };
        let min_size = match opts.size_filter {
            SearchSizeFilter::All => 0u64,
            SearchSizeFilter::Over1Mb => 1024 * 1024,
            SearchSizeFilter::Over10Mb => 10 * 1024 * 1024,
            SearchSizeFilter::Over100Mb => 100 * 1024 * 1024,
        };

        let skip_exts: HashSet<String> = cfg
            .skip_exts
            .iter()
            .map(|e| {
                let t = e.trim().to_ascii_lowercase();
                if t.starts_with('.') { t } else { format!(".{}", t) }
            })
            .filter(|e| e.len() > 1)
            .collect();
        let skip_names: Vec<String> = cfg
            .skip_names
            .iter()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        let excl_dirs: Vec<String> = cfg
            .exclude_dirs
            .iter()
            .map(|d| expand_env_vars(d).to_ascii_lowercase())
            .filter(|d| !d.is_empty())
            .collect();
        let explicit_roots = collect_explicit_roots(&cfg);

        // Phase 1: unique NameChunks coarse bitmap (if terms present)
        let mut all_bits: Vec<u64> = Vec::new();
        let mut any_bits: Vec<u64> = Vec::new();
        let words_per_chunk = (NAME_CHUNK_SIZE / 3 + 64) / 64;
        if !terms.is_empty() {
            let total_words = snap.name_chunks.len() * words_per_chunk;
            all_bits.resize(total_words, 0);
            if terms.len() > 1 {
                any_bits.resize(total_words, 0);
            }
            for (ci, chunk) in snap.name_chunks.iter().enumerate() {
                let chunk_used = snap
                    .name_chunk_used
                    .get(ci)
                    .copied()
                    .unwrap_or(chunk.len())
                    .min(chunk.len());
                let mut off = 0usize;
                while off < chunk_used && chunk[off] != 0 {
                    let b0 = chunk[off];
                    let (utf8_len, traits, data_start, next_off) = if (b0 & 0x80) == 0 {
                        let l = b0 as usize;
                        (l, chunk[off + 1], off + 2, off + 2 + l)
                    } else {
                        let l = (((b0 & 0x7F) as usize) << 8) | (chunk[off + 1] as usize);
                        (l, chunk[off + 2], off + 3, off + 3 + l)
                    };
                    if data_start + utf8_len > chunk.len() {
                        break;
                    }
                    let has_han = (traits & 0x80) != 0;
                    if let Ok(name) = std::str::from_utf8(&chunk[data_start..data_start + utf8_len])
                    {
                        let mut hit_count = 0usize;
                        for t in &terms {
                            if t.maybe_matches_utf8(name, has_han, opts.enable_pinyin) {
                                hit_count += 1;
                            }
                        }
                        let mut all_ok = hit_count == terms.len();
                        if !all_ok {
                            if let Some(ref jt) = joined {
                                if jt.maybe_matches_utf8(name, has_han, opts.enable_pinyin) {
                                    all_ok = true;
                                }
                            }
                        }
                        let bit_idx = ci * words_per_chunk * 64 + (off / 3);
                        let w = bit_idx >> 6;
                        let mask = 1u64 << (bit_idx & 63);
                        if all_ok {
                            all_bits[w] |= mask;
                        }
                        if terms.len() > 1 && hit_count > 0 {
                            any_bits[w] |= mask;
                        }
                    }
                    off = next_off;
                }
            }
        }

        // Phase 2: EntryScan pass + Lertaro scoring + multi-level ancestor fallback
        let mut results: Vec<(i64, u32, usize, bool)> = Vec::new(); // (score_or_rank, mod_sec, entry_idx, has_han)
        let mut ancestor_memo: HashMap<i32, u32> = HashMap::new();
        let multi_term = terms.len() > 1 && terms.len() <= 16;

        for idx in 0..snap.count {
            let e = snap.get_scan(idx);
            if (e.flags & FLAG_ROOT) != 0 {
                continue;
            }
            let is_dir = (e.flags & FLAG_DIR) != 0;
            let has_han = (e.flags & FLAG_HAN) != 0;

            if !terms.is_empty() {
                let ci = (e.name_offset >> NAME_CHUNK_BITS) as usize;
                let off = (e.name_offset & ((NAME_CHUNK_SIZE as u32) - 1)) as usize;
                let bit_idx = ci * words_per_chunk * 64 + (off / 3);
                let w = bit_idx >> 6;
                let mask = 1u64 << (bit_idx & 63);
                let in_all = (all_bits[w] & mask) != 0;
                let in_any = multi_term && e.parent_id >= 0 && (any_bits[w] & mask) != 0;
                if !in_all && !in_any {
                    continue;
                }
            }

            let mod_sec = snap.get_mod(idx);
            if time_cutoff > 0 && mod_sec < time_cutoff {
                continue;
            }
            let size = if is_dir {
                0
            } else {
                unpack_size(snap.get_size_packed(idx))
            };
            if min_size > 0 && (is_dir || size < min_size) {
                continue;
            }

            let (name, ext_len, _) = snap.name_slice(e.name_offset);
            let ext = if !is_dir && ext_len > 0 && ext_len < name.len() {
                name[name.len() - ext_len..].to_ascii_lowercase()
            } else {
                String::new()
            };

            if !matches_type_filter(opts.type_filter, is_dir, &ext) {
                continue;
            }
            if !parsed.ext_filters.is_empty()
                && (is_dir || !parsed.ext_filters.iter().any(|ef| ef == &ext))
            {
                continue;
            }
            if !is_dir && !skip_exts.is_empty() && skip_exts.contains(&ext) {
                continue;
            }
            if !skip_names.is_empty() && skip_names.iter().any(|pat| match_skip_name(name, pat)) {
                continue;
            }

            let score = if terms.is_empty() {
                let desc_time = matches!(opts.sort_by, SearchSortBy::Relevance) || opts.descending;
                let mod_part = if desc_time {
                    mod_sec as i64
                } else {
                    (u32::MAX - mod_sec) as i64
                };
                if opts.prioritize_chinese_pinyin && has_han {
                    (1i64 << 32) | mod_part
                } else {
                    mod_part
                }
            } else {
                let chars: Vec<char> = name.chars().take(512).collect();
                let chars_lower: Vec<char> = chars
                    .iter()
                    .map(|c| c.to_lowercase().next().unwrap_or(*c))
                    .collect();
                let mut total = 0i32;
                let mut missing_mask = 0u32;
                let mut any_hit = false;

                for (ti, t) in terms.iter().enumerate() {
                    let s = pinyin::score_single_term(
                        name,
                        &chars,
                        &chars_lower,
                        has_han,
                        t,
                        terms.len() == 1,
                        opts.enable_pinyin,
                    );
                    if s > 0 {
                        total += s;
                        any_hit = true;
                    } else if ti < 16 {
                        missing_mask |= 1u32 << ti;
                    } else {
                        missing_mask = u32::MAX;
                    }
                }

                if let Some(ref jt) = joined {
                    let js = pinyin::score_single_term(
                        name,
                        &chars,
                        &chars_lower,
                        has_han,
                        jt,
                        true,
                        opts.enable_pinyin,
                    );
                    if missing_mask == 0 {
                        total = total.max(js);
                    } else if js > 0 {
                        total = js;
                        missing_mask = 0;
                    }
                }

                let mut final_score = if missing_mask == 0 {
                    total
                        + if has_han && opts.prioritize_chinese_pinyin {
                            10_000
                        } else {
                            0
                        }
                } else if multi_term && any_hit && e.parent_id >= 0 {
                    let anc_mask = ancestor_match_mask(
                        &snap,
                        e.parent_id,
                        &terms,
                        opts.enable_pinyin,
                        &mut ancestor_memo,
                    );
                    if (missing_mask & !anc_mask) == 0 {
                        (total / 2).max(20)
                            + if has_han && opts.prioritize_chinese_pinyin {
                                5_000
                            } else {
                                0
                            }
                    } else {
                        0
                    }
                } else {
                    0
                };

                if final_score <= 0 {
                    continue;
                }
                if !is_dir && DOC_BOOST_EXTS.contains(&ext.as_str()) {
                    final_score += 12;
                }
                final_score as i64
            };

            results.push((score, mod_sec, idx, has_han));
        }

        // Build full paths and apply ExcludeDirs runtime filter
        let mut hits: Vec<SearchHit> = Vec::with_capacity(results.len().min(2048));
        // Pre-sort before materializing strings if huge and limit > 0
        match opts.sort_by {
            SearchSortBy::Relevance => {
                results.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
            }
            SearchSortBy::Modified => {
                results.sort_by(|a, b| {
                    let han_cmp = if opts.prioritize_chinese_pinyin {
                        b.3.cmp(&a.3)
                    } else {
                        std::cmp::Ordering::Equal
                    };
                    han_cmp.then_with(|| {
                        if opts.descending {
                            b.1.cmp(&a.1)
                        } else {
                            a.1.cmp(&b.1)
                        }
                    })
                });
            }
            SearchSortBy::Size => {
                results.sort_by(|a, b| {
                    let sa = unpack_size(snap.get_size_packed(a.2));
                    let sb = unpack_size(snap.get_size_packed(b.2));
                    if opts.descending {
                        sb.cmp(&sa)
                    } else {
                        sa.cmp(&sb)
                    }
                });
            }
            SearchSortBy::Name => {
                results.sort_by(|a, b| {
                    let na = snap.name_slice(snap.get_scan(a.2).name_offset).0;
                    let nb = snap.name_slice(snap.get_scan(b.2).name_offset).0;
                    if opts.descending {
                        nb.to_lowercase().cmp(&na.to_lowercase())
                    } else {
                        na.to_lowercase().cmp(&nb.to_lowercase())
                    }
                });
            }
        }

        let max_out = if opts.limit == 0 { usize::MAX } else { opts.limit };
        for (score, mod_sec, idx, _) in results {
            let (full_path, dir_path) = snap.build_full_path(idx);
            if !excl_dirs.is_empty() {
                let lower_full = full_path.to_ascii_lowercase();
                if is_user_excluded_with_roots(&lower_full, "", &excl_dirs, &explicit_roots) {
                    continue;
                }
            }
            let e = snap.get_scan(idx);
            let is_dir = (e.flags & FLAG_DIR) != 0;
            let (name, ext_len, _) = snap.name_slice(e.name_offset);
            let ext = if !is_dir && ext_len > 0 && ext_len < name.len() {
                name[name.len() - ext_len..].to_ascii_lowercase()
            } else {
                String::new()
            };
            let size = if is_dir {
                0
            } else {
                unpack_size(snap.get_size_packed(idx))
            };
            hits.push(SearchHit {
                name: name.to_string(),
                full_path,
                dir_path,
                ext,
                is_dir,
                size,
                mod_sec,
                score: score.min(i32::MAX as i64) as i32,
                matched_line: String::new(),
            });
            if hits.len() >= max_out {
                break;
            }
        }
        hits
    }

    fn collect_content_candidates(
        &self,
        ext_filters: &[String],
        rich_lim: usize,
        plain_lim: usize,
        code_lim: usize,
    ) -> Vec<SearchHit> {
        let mut pool: Vec<SearchHit> = if !ext_filters.is_empty() {
            let mut opts = SearchQueryOptions::default();
            opts.query = ext_filters
                .iter()
                .map(|e| format!("ext:{}", e))
                .collect::<Vec<_>>()
                .join(" ");
            opts.type_filter = SearchTypeFilter::SearchableContent;
            opts.sort_by = SearchSortBy::Modified;
            opts.descending = true;
            opts.prioritize_chinese_pinyin = false;
            opts.limit = rich_lim;
            self.search_files(&opts)
        } else {
            let mut rich_opts = SearchQueryOptions::default();
            rich_opts.type_filter = SearchTypeFilter::RichDoc;
            rich_opts.sort_by = SearchSortBy::Modified;
            rich_opts.descending = true;
            rich_opts.prioritize_chinese_pinyin = false;
            rich_opts.limit = rich_lim;
            let mut out = self.search_files(&rich_opts);

            let mut plain_opts = SearchQueryOptions::default();
            plain_opts.type_filter = SearchTypeFilter::PlainDoc;
            plain_opts.sort_by = SearchSortBy::Modified;
            plain_opts.descending = true;
            plain_opts.prioritize_chinese_pinyin = false;
            plain_opts.limit = plain_lim;
            out.extend(self.search_files(&plain_opts));

            let mut code_opts = SearchQueryOptions::default();
            code_opts.type_filter = SearchTypeFilter::SourceCode;
            code_opts.sort_by = SearchSortBy::Modified;
            code_opts.descending = true;
            code_opts.prioritize_chinese_pinyin = false;
            code_opts.limit = code_lim;
            out.extend(self.search_files(&code_opts));
            out
        };
        pool.retain(|h| !is_system_program_noise_path(&h.full_path.to_ascii_lowercase()));
        pool.sort_by(|a, b| b.mod_sec.cmp(&a.mod_sec));
        pool
    }

    /// Full-text content search using pre-warmed memory/disk cache + lock-free fast path + instant cancellation
    pub fn search_content(&self, raw_query: &str, use_regex: bool, limit: usize) -> Vec<SearchHit> {
        self.search_content_progressive(raw_query, use_regex, limit, None, 0, 6_000, |_| {})
    }

    pub fn search_content_cancellable(
        &self,
        raw_query: &str,
        use_regex: bool,
        limit: usize,
        cancel_seq: Option<&Arc<AtomicU64>>,
        my_seq: u64,
    ) -> Vec<SearchHit> {
        self.search_content_progressive(raw_query, use_regex, limit, cancel_seq, my_seq, 6_000, |_| {})
    }

    /// Two-phase content search:
    /// Phase 1 (< 50ms): searches all documents already in RAM content cache and streams hits via `on_partial`.
    /// Phase 2 (hard `max_live_ms` deadline): extracts remaining uncached candidates in bounded batches,
    /// caches both positive and empty negative results, streams newly found matches, and returns cleanly.
    pub fn search_content_progressive<F>(
        &self,
        raw_query: &str,
        use_regex: bool,
        limit: usize,
        cancel_seq: Option<&Arc<AtomicU64>>,
        my_seq: u64,
        max_live_ms: u64,
        mut on_partial: F,
    ) -> Vec<SearchHit>
    where
        F: FnMut(Vec<SearchHit>),
    {
        struct ActiveGuard<'a>(&'a AtomicU64);
        impl<'a> Drop for ActiveGuard<'a> {
            fn drop(&mut self) {
                self.0.fetch_sub(1, Ordering::Relaxed);
            }
        }
        self.active_content_searches.fetch_add(1, Ordering::Relaxed);
        let _active_guard = ActiveGuard(&self.active_content_searches);

        let q = raw_query.trim();
        if q.is_empty() {
            return Vec::new();
        }
        let parsed = parse_query(q);
        let effective_q = if !parsed.ext_filters.is_empty() && !use_regex {
            parsed.terms.join(" ")
        } else {
            q.to_string()
        };
        let (pattern, is_re) =
            if effective_q.len() >= 2 && effective_q.starts_with('/') && effective_q.ends_with('/') {
                (&effective_q[1..effective_q.len() - 1], true)
            } else {
                (effective_q.as_str(), use_regex)
            };
        let re = if is_re {
            Regex::new(&format!("(?i){}", pattern)).ok()
        } else {
            None
        };
        let needle_lower = pattern.to_lowercase();
        let needle_simp = crate::pinyin::to_simplified(&needle_lower).to_lowercase();
        let pure_case_invariant = !is_re && !needle_lower.bytes().any(|b| b.is_ascii_alphabetic());
        if needle_lower.is_empty() {
            return Vec::new();
        }

        let target_limit = if limit == 0 { 80 } else { limit };
        let searchable = self.collect_content_candidates(&parsed.ext_filters, 1400, 500, 350);
        let cache = self.content_cache.read().clone();

        let match_doc = |text: &str| -> Option<String> {
            if text.is_empty() {
                return None;
            }
            if pure_case_invariant {
                if !text.contains(&needle_lower)
                    && (needle_simp == needle_lower || !text.contains(&needle_simp))
                {
                    return None;
                }
            }
            let mut match_char_idx = 0usize;
            let matched = text.lines().find(|line| {
                if let Some(ref r) = re {
                    if let Some(m) = r.find(line) {
                        match_char_idx = line[..m.start()].chars().count();
                        return true;
                    }
                    false
                } else if pure_case_invariant {
                    if let Some(pos) = line.find(&needle_lower) {
                        match_char_idx = line[..pos].chars().count();
                        return true;
                    }
                    if needle_simp != needle_lower {
                        if let Some(pos) = line.find(&needle_simp) {
                            match_char_idx = line[..pos].chars().count();
                            return true;
                        }
                    }
                    false
                } else {
                    let lo = line.to_lowercase();
                    if let Some(pos) = lo.find(&needle_lower) {
                        match_char_idx = lo[..pos].chars().count();
                        return true;
                    }
                    if needle_simp != needle_lower {
                        if let Some(pos) = lo.find(&needle_simp) {
                            match_char_idx = lo[..pos].chars().count();
                            return true;
                        }
                    }
                    false
                }
            })?;
            Some(center_line_snippet(matched.trim(), match_char_idx, 160))
        };

        // Partition into RAM-cached docs (Phase 1, instant) vs uncached docs (Phase 2, bounded)
        let mut cached_docs: Vec<(SearchHit, String)> = Vec::new();
        let mut uncached_docs: Vec<SearchHit> = Vec::new();
        for h in searchable {
            let key = h.full_path.to_ascii_lowercase();
            if let Some((ms, txt)) = cache.get(&key) {
                if *ms == h.mod_sec {
                    if !txt.is_empty() {
                        cached_docs.push((h, txt.clone()));
                    }
                    continue;
                }
            }
            uncached_docs.push(h);
        }

        // Phase 1: Instant pure in-memory scan
        let mut hits: Vec<SearchHit> = cached_docs
            .into_par_iter()
            .filter_map(|(mut h, txt)| {
                if let Some(c) = cancel_seq {
                    if c.load(Ordering::Relaxed) != my_seq {
                        return None;
                    }
                }
                let snippet = match_doc(&txt)?;
                h.matched_line = snippet;
                Some(h)
            })
            .collect();

        if let Some(c) = cancel_seq {
            if c.load(Ordering::Relaxed) != my_seq {
                return Vec::new();
            }
        }
        hits.sort_by(|a, b| b.mod_sec.cmp(&a.mod_sec));
        if hits.len() >= target_limit || uncached_docs.is_empty() {
            hits.truncate(target_limit);
            return hits;
        }
        if !hits.is_empty() {
            on_partial(hits.clone());
        }

        // Phase 2: Bounded live extraction in small batches with hard wall-clock deadline
        let started = Instant::now();
        let deadline = Duration::from_millis(max_live_ms.max(1000));
        let mut last_emit = Instant::now();
        let mut newly_extracted: Vec<(String, u32, String)> = Vec::new();

        for chunk in uncached_docs.chunks(24) {
            if let Some(c) = cancel_seq {
                if c.load(Ordering::Relaxed) != my_seq {
                    return Vec::new();
                }
            }
            if started.elapsed() >= deadline || hits.len() >= target_limit {
                break;
            }
            let batch_res: Vec<((String, u32, String), Option<SearchHit>)> = chunk
                .par_iter()
                .filter_map(|h| {
                    if let Some(c) = cancel_seq {
                        if c.load(Ordering::Relaxed) != my_seq {
                            return None;
                        }
                    }
                    if started.elapsed() >= deadline {
                        return None;
                    }
                    let key = h.full_path.to_ascii_lowercase();
                    let extracted = preview::extract_text_for_search(
                        Path::new(&h.full_path),
                        CONTENT_CACHE_DOC_CHARS,
                    )
                    .unwrap_or_default();
                    let hit = match_doc(&extracted).map(|snip| {
                        let mut hh = h.clone();
                        hh.matched_line = snip;
                        hh
                    });
                    Some(((key, h.mod_sec, extracted), hit))
                })
                .collect();

            let mut added_hit = false;
            for (cache_rec, hit_opt) in batch_res {
                if newly_extracted.len() < 800 {
                    newly_extracted.push(cache_rec);
                }
                if let Some(hh) = hit_opt {
                    hits.push(hh);
                    added_hit = true;
                }
            }
            if added_hit && last_emit.elapsed() >= Duration::from_millis(280) {
                hits.sort_by(|a, b| b.mod_sec.cmp(&a.mod_sec));
                let mut snap_hits = hits.clone();
                snap_hits.truncate(target_limit);
                on_partial(snap_hits);
                last_emit = Instant::now();
            }
        }

        if let Some(c) = cancel_seq {
            if c.load(Ordering::Relaxed) != my_seq {
                return Vec::new();
            }
        }

        // Merge newly extracted (positive & empty negative) entries into RAM cache + persist async
        if !newly_extracted.is_empty() {
            let new_cnt = newly_extracted.len();
            let mut next_map = (*self.content_cache.read()).as_ref().clone();
            for (k, ms, t) in newly_extracted {
                if next_map.len() < CONTENT_CACHE_MAX_DOCS + 600 || next_map.contains_key(&k) {
                    next_map.insert(k, (ms, t));
                }
            }
            let arc_map = Arc::new(next_map);
            *self.content_cache.write() = arc_map.clone();
            if new_cnt >= 30 {
                let path = Self::content_cache_path();
                thread::spawn(move || {
                    let _ = save_content_cache(&path, &arc_map);
                });
            }
        }

        hits.sort_by(|a, b| b.mod_sec.cmp(&a.mod_sec));
        hits.truncate(target_limit);
        hits
    }
}

fn save_content_cache(path: &Path, map: &HashMap<String, (u32, String)>) -> anyhow::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = PathBuf::from(format!("{}.tmp", path.display()));
    {
        let mut f = File::create(&tmp)?;
        f.write_all(&CONTENT_CACHE_MAGIC.to_le_bytes())?;
        let mut gz = GzEncoder::new(f, Compression::fast());
        gz.write_all(&(map.len() as u32).to_le_bytes())?;
        for (p, (ms, txt)) in map {
            let pb = p.as_bytes();
            let tb = txt.as_bytes();
            gz.write_all(&(pb.len() as u32).to_le_bytes())?;
            gz.write_all(pb)?;
            gz.write_all(&ms.to_le_bytes())?;
            gz.write_all(&(tb.len() as u32).to_le_bytes())?;
            gz.write_all(tb)?;
        }
        gz.finish()?;
    }
    if path.exists() {
        let _ = fs::remove_file(path);
    }
    fs::rename(&tmp, path)?;
    Ok(())
}

fn load_content_cache(path: &Path) -> anyhow::Result<HashMap<String, (u32, String)>> {
    let mut f = File::open(path)?;
    let mut magic_buf = [0u8; 4];
    f.read_exact(&mut magic_buf)?;
    let magic = i32::from_le_bytes(magic_buf);
    if magic != CONTENT_CACHE_MAGIC && magic != CONTENT_CACHE_MAGIC_V1 {
        anyhow::bail!("content cache magic mismatch");
    }
    let mut gz = GzDecoder::new(f);
    let read_u32 = |r: &mut GzDecoder<File>| -> anyhow::Result<u32> {
        let mut b = [0u8; 4];
        r.read_exact(&mut b)?;
        Ok(u32::from_le_bytes(b))
    };
    let n = (read_u32(&mut gz)? as usize).min(CONTENT_CACHE_MAX_DOCS + 500);
    let mut map = HashMap::with_capacity(n);
    for _ in 0..n {
        let plen = (read_u32(&mut gz)? as usize).min(4096);
        let mut pbuf = vec![0u8; plen];
        gz.read_exact(&mut pbuf)?;
        let ms = read_u32(&mut gz)?;
        let tlen = (read_u32(&mut gz)? as usize).min(512 * 1024);
        let mut tbuf = vec![0u8; tlen];
        gz.read_exact(&mut tbuf)?;
        if let (Ok(p), Ok(t)) = (String::from_utf8(pbuf), String::from_utf8(tbuf)) {
            map.insert(p, (ms, t));
        }
    }
    Ok(map)
}

fn ancestor_match_mask(
    snap: &Snapshot,
    parent_id: i32,
    terms: &[CompiledTerm],
    enable_pinyin: bool,
    memo: &mut HashMap<i32, u32>,
) -> u32 {
    if parent_id < 0 {
        return 0;
    }
    if let Some(&cached) = memo.get(&parent_id) {
        return cached;
    }
    let e = snap.get_scan(parent_id as usize);
    let mut mask = if e.parent_id >= 0 {
        ancestor_match_mask(snap, e.parent_id, terms, enable_pinyin, memo)
    } else {
        0
    };
    let (name, _, has_han) = snap.name_slice(e.name_offset);
    for (ti, t) in terms.iter().enumerate().take(16) {
        if (mask & (1u32 << ti)) == 0 && t.maybe_matches_utf8(name, has_han, enable_pinyin) {
            mask |= 1u32 << ti;
        }
    }
    memo.insert(parent_id, mask);
    mask
}

struct ParsedQuery {
    ext_filters: Vec<String>,
    terms: Vec<String>,
}

fn parse_query(q: &str) -> ParsedQuery {
    let mut ext_filters = Vec::new();
    let mut terms = Vec::new();
    for raw in q.split(|c: char| c == ' ' || c == '\t') {
        let tok = raw.trim();
        if tok.is_empty() {
            continue;
        }
        if let Some(rest) = tok.strip_prefix("ext:").or_else(|| tok.strip_prefix("EXT:")) {
            for part in rest.split([';', ',', '|']) {
                let p = part.trim().to_ascii_lowercase();
                if !p.is_empty() {
                    let norm = if p.starts_with('.') { p } else { format!(".{}", p) };
                    ext_filters.push(norm);
                }
            }
        } else if tok.starts_with("*.") && tok.len() > 2 && !tok.contains('?') {
            ext_filters.push(tok[1..].to_ascii_lowercase());
        } else {
            terms.push(tok.to_string());
        }
    }
    ParsedQuery { ext_filters, terms }
}

fn matches_type_filter(tf: SearchTypeFilter, is_dir: bool, ext: &str) -> bool {
    match tf {
        SearchTypeFilter::All => true,
        SearchTypeFilter::FileOnly => !is_dir,
        SearchTypeFilter::FolderOnly => is_dir,
        SearchTypeFilter::Document => !is_dir && do_core::desktop_model::DOC_EXTS.contains(&ext),
        SearchTypeFilter::Image => !is_dir && do_core::desktop_model::IMAGE_EXTS.contains(&ext),
        SearchTypeFilter::Archive => !is_dir && do_core::desktop_model::ARCHIVE_EXTS.contains(&ext),
        SearchTypeFilter::Media => !is_dir && preview::is_media_ext(ext),
        SearchTypeFilter::Code => !is_dir && preview::is_code_or_text_ext(ext),
        SearchTypeFilter::RichDoc => !is_dir && preview::is_rich_doc_ext(ext),
        SearchTypeFilter::PlainDoc => !is_dir && preview::is_plain_doc_ext(ext),
        SearchTypeFilter::SearchableContent => !is_dir && preview::is_searchable_ext(ext),
        SearchTypeFilter::SourceCode => !is_dir && preview::is_source_code_ext(ext),
    }
}

fn center_line_snippet(line: &str, match_char_idx: usize, max_chars: usize) -> String {
    let chars: Vec<char> = line.chars().collect();
    if chars.len() <= max_chars {
        return line.to_string();
    }
    let half = max_chars / 3;
    let start = match_char_idx.saturating_sub(half);
    let end = (start + max_chars).min(chars.len());
    let start = end.saturating_sub(max_chars);
    let mut out = String::new();
    if start > 0 {
        out.push('…');
    }
    for &c in &chars[start..end] {
        out.push(c);
    }
    if end < chars.len() {
        out.push('…');
    }
    out
}

fn match_skip_name(name: &str, pat: &str) -> bool {
    if let Some(prefix) = pat.strip_suffix('*') {
        if !prefix.contains('*') && !prefix.contains('?') {
            return name.to_ascii_lowercase().starts_with(&prefix.to_ascii_lowercase());
        }
    }
    wildcard_match(name, pat)
}

fn expand_env_vars(s: &str) -> String {
    let mut out = String::new();
    let chars: Vec<char> = s.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '%' {
            if let Some(end) = chars[i + 1..].iter().position(|&c| c == '%') {
                let key: String = chars[i + 1..i + 1 + end].iter().collect();
                if let Ok(val) = std::env::var(&key) {
                    out.push_str(&val);
                } else {
                    out.push('%');
                    out.push_str(&key);
                    out.push('%');
                }
                i += end + 2;
                continue;
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

// =========================================================================
// Drives Discovery & USB BusType Detection
// =========================================================================

pub fn list_drives() -> Vec<DriveOption> {
    const DRIVE_REMOVABLE: u32 = 2;
    const DRIVE_FIXED: u32 = 3;
    let mask = unsafe { GetLogicalDrives() };
    let mut out = Vec::new();
    for i in 0..26u8 {
        if (mask & (1u32 << i)) == 0 {
            continue;
        }
        let ch = (b'A' + i) as char;
        let root = format!("{}:\\", ch);
        let wide = to_wide(&root);
        let dtype = unsafe { GetDriveTypeW(PCWSTR(wide.as_ptr())) };
        if dtype != DRIVE_FIXED && dtype != DRIVE_REMOVABLE {
            continue;
        }
        let is_rem = dtype == DRIVE_REMOVABLE || is_external_bus_drive(ch);
        let label = if is_rem { "可移动/外接磁盘" } else { "本地磁盘" };
        out.push(DriveOption {
            letter: format!("{}:", ch),
            display_text: format!("{}: ({})", ch, label),
            root,
            is_removable: is_rem,
        });
    }
    out
}

fn is_external_bus_drive(letter: char) -> bool {
    unsafe {
        let dev_path = to_wide(&format!(r"\\.\{}:", letter));
        let Ok(h) = CreateFileW(
            PCWSTR(dev_path.as_ptr()),
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            Default::default(),
            HANDLE::default(),
        ) else {
            return false;
        };
        #[repr(C)]
        struct StoragePropertyQuery {
            property_id: u32,
            query_type: u32,
            additional: [u8; 4],
        }
        let query = StoragePropertyQuery {
            property_id: 0, // StorageDeviceProperty
            query_type: 0,  // PropertyStandardQuery
            additional: [0; 4],
        };
        let mut out_buf = [0u8; 64];
        let mut ret = 0u32;
        let ok = DeviceIoControl(
            h,
            IOCTL_STORAGE_QUERY_PROPERTY,
            Some(&query as *const _ as *const _),
            std::mem::size_of::<StoragePropertyQuery>() as u32,
            Some(out_buf.as_mut_ptr() as *mut _),
            out_buf.len() as u32,
            Some(&mut ret),
            None,
        )
        .is_ok();
        let _ = CloseHandle(h);
        if ok && ret >= 32 {
            let bus_type = out_buf[28];
            // 4=1394, 7=USB, 12=SD, 13=MMC
            return matches!(bus_type, 4 | 7 | 12 | 13);
        }
        false
    }
}

/// RAII guard that lowers the current thread's disk & CPU scheduling priority to
/// Windows background mode so index scans never contend with foreground apps or HDD I/O.
struct BgIoPriorityGuard {
    active: bool,
}

impl BgIoPriorityGuard {
    fn enter() -> Self {
        let ok = unsafe { SetThreadPriority(GetCurrentThread(), THREAD_MODE_BACKGROUND_BEGIN).is_ok() };
        Self { active: ok }
    }
}

impl Drop for BgIoPriorityGuard {
    fn drop(&mut self) {
        if self.active {
            unsafe {
                let _ = SetThreadPriority(GetCurrentThread(), THREAD_MODE_BACKGROUND_END);
            }
        }
    }
}

static HDD_DRIVE_CACHE: Lazy<RwLock<HashMap<String, bool>>> =
    Lazy::new(|| RwLock::new(HashMap::new()));

/// Detects whether a drive letter (e.g. `"D:"`) is backed by a spinning HDD (seek penalty)
/// via `IOCTL_STORAGE_QUERY_PROPERTY(StorageDeviceSeekPenaltyProperty)`. Works without elevation.
pub fn is_hdd_drive(drive_letter: &str) -> bool {
    let key = drive_letter.trim_end_matches('\\').to_ascii_uppercase();
    if key.len() != 2 || key.as_bytes()[1] != b':' {
        return false;
    }
    if let Some(&cached) = HDD_DRIVE_CACHE.read().get(&key) {
        return cached;
    }
    let result = query_seek_penalty(&key);
    HDD_DRIVE_CACHE.write().insert(key, result);
    result
}

pub fn is_path_on_hdd(path: &str) -> bool {
    let b = path.as_bytes();
    if b.len() >= 2 && b[1] == b':' {
        is_hdd_drive(&path[..2])
    } else {
        false
    }
}

fn query_seek_penalty(drive_letter: &str) -> bool {
    const IOCTL_STORAGE_QUERY_PROPERTY: u32 = 0x002D_1400;
    let dev = to_wide(&format!(r"\\.\{}", drive_letter));
    unsafe {
        let Ok(h) = CreateFileW(
            PCWSTR(dev.as_ptr()),
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            Default::default(),
            HANDLE::default(),
        ) else {
            return false;
        };
        if h.is_invalid() {
            return false;
        }
        #[repr(C)]
        struct StoragePropertyQuery {
            property_id: u32,
            query_type: u32,
            additional: [u8; 4],
        }
        #[repr(C)]
        struct DeviceSeekPenaltyDescriptor {
            version: u32,
            size: u32,
            incurs_seek_penalty: u8,
            _pad: [u8; 3],
        }
        let query = StoragePropertyQuery {
            property_id: 7, // StorageDeviceSeekPenaltyProperty
            query_type: 0,  // PropertyStandardQuery
            additional: [0; 4],
        };
        let mut desc = DeviceSeekPenaltyDescriptor {
            version: 0,
            size: 0,
            incurs_seek_penalty: 0,
            _pad: [0; 3],
        };
        let mut ret = 0u32;
        let ok = DeviceIoControl(
            h,
            IOCTL_STORAGE_QUERY_PROPERTY,
            Some(&query as *const _ as *const _),
            std::mem::size_of::<StoragePropertyQuery>() as u32,
            Some(&mut desc as *mut _ as *mut _),
            std::mem::size_of::<DeviceSeekPenaltyDescriptor>() as u32,
            Some(&mut ret),
            None,
        )
        .is_ok();
        let _ = CloseHandle(h);
        ok && ret >= 9 && desc.incurs_seek_penalty != 0
    }
}

// =========================================================================
// Win32 FindFirstFileExW Scanner + IndexBuilder
// =========================================================================

struct IndexBuilder {
    name_chunks: Vec<Vec<u8>>,
    name_chunk_used: Vec<usize>,
    name_dedup: HashMap<u64, u32>,
    scan_chunks: Vec<Vec<EntryScan>>,
    mod_chunks: Vec<Vec<u32>>,
    size_chunks: Vec<Vec<u32>>,
    count: usize,
    live_count: usize,
    max_live_items: usize,
    visited_roots: HashSet<String>,
    explicit_roots: Vec<String>,
    excl_dirs: Vec<String>,
}

impl IndexBuilder {
    fn new() -> Self {
        Self::with_excludes(Vec::new(), DEFAULT_MAX_LIVE_ITEMS)
    }

    fn with_excludes(excl_dirs: Vec<String>, max_live_items: usize) -> Self {
        Self {
            name_chunks: vec![vec![0u8; NAME_CHUNK_SIZE]],
            name_chunk_used: vec![0],
            name_dedup: HashMap::with_capacity(65_536),
            scan_chunks: Vec::new(),
            mod_chunks: Vec::new(),
            size_chunks: Vec::new(),
            count: 0,
            live_count: 0,
            max_live_items: max_live_items.clamp(200_000, 10_000_000),
            visited_roots: HashSet::new(),
            explicit_roots: Vec::new(),
            excl_dirs,
        }
    }

    fn is_user_excluded(&self, sub_lo: &str, name_lo: &str) -> bool {
        is_user_excluded_with_roots(sub_lo, name_lo, &self.excl_dirs, &self.explicit_roots)
    }

    fn intern_name(&mut self, name: &str, is_dir: bool) -> (u32, bool) {
        let bytes = name.as_bytes();
        let utf8_len = bytes.len().min(0x7FFF);
        let slice = &bytes[..utf8_len];
        let has_han = PinyinDict::contains_han(name);
        let ext_len = if !is_dir {
            slice
                .iter()
                .rposition(|&b| b == b'.')
                .map(|p| utf8_len - p)
                .filter(|&l| l > 1 && l <= 127)
                .unwrap_or(0)
        } else {
            0
        };
        let traits = (ext_len as u8 & 0x7F) | if has_han { 0x80 } else { 0 };
        let key = fnv1a_64(slice) ^ ((traits as u64) << 56);
        if let Some(&off) = self.name_dedup.get(&key) {
            // Verify exact match to avoid hash collision
            let ci = (off >> NAME_CHUNK_BITS) as usize;
            let o = (off & ((NAME_CHUNK_SIZE as u32) - 1)) as usize;
            let chunk = &self.name_chunks[ci];
            let (l, tr, ds) = if (chunk[o] & 0x80) == 0 {
                (chunk[o] as usize, chunk[o + 1], o + 2)
            } else {
                (
                    (((chunk[o] & 0x7F) as usize) << 8) | (chunk[o + 1] as usize),
                    chunk[o + 2],
                    o + 3,
                )
            };
            if l == utf8_len && tr == traits && &chunk[ds..ds + l] == slice {
                return (off, has_han);
            }
        }

        let rec_len = (if utf8_len < 0x80 { 2 } else { 3 }) + utf8_len;
        let mut ci = self.name_chunks.len() - 1;
        if self.name_chunk_used[ci] + rec_len + 1 >= NAME_CHUNK_SIZE {
            self.name_chunks.push(vec![0u8; NAME_CHUNK_SIZE]);
            self.name_chunk_used.push(0);
            ci += 1;
        }
        let off = self.name_chunk_used[ci];
        let chunk = &mut self.name_chunks[ci];
        if utf8_len < 0x80 {
            chunk[off] = utf8_len as u8;
            chunk[off + 1] = traits;
            chunk[off + 2..off + 2 + utf8_len].copy_from_slice(slice);
        } else {
            chunk[off] = 0x80 | ((utf8_len >> 8) as u8);
            chunk[off + 1] = (utf8_len & 0xFF) as u8;
            chunk[off + 2] = traits;
            chunk[off + 3..off + 3 + utf8_len].copy_from_slice(slice);
        }
        self.name_chunk_used[ci] = off + rec_len;
        let packed_off = ((ci as u32) << NAME_CHUNK_BITS) | (off as u32);
        self.name_dedup.insert(key, packed_off);
        (packed_off, has_han)
    }

    fn push_entry(&mut self, name: &str, parent_id: i32, is_dir: bool, is_root: bool, mod_sec: u32, size_packed: u32) -> i32 {
        let (name_offset, has_han) = self.intern_name(name, is_dir);
        let mut flags = 0u8;
        if is_dir {
            flags |= FLAG_DIR;
        }
        if has_han {
            flags |= FLAG_HAN;
        }
        if is_root {
            flags |= FLAG_ROOT;
        }
        let idx = self.count;
        let ci = idx >> CHUNK_BITS;
        if ci >= self.scan_chunks.len() {
            self.scan_chunks.push(Vec::with_capacity(CHUNK_SIZE));
            self.mod_chunks.push(Vec::with_capacity(CHUNK_SIZE));
            self.size_chunks.push(Vec::with_capacity(CHUNK_SIZE));
        }
        self.scan_chunks[ci].push(EntryScan {
            name_offset,
            parent_id,
            flags,
        });
        self.mod_chunks[ci].push(mod_sec);
        self.size_chunks[ci].push(size_packed);
        self.count += 1;
        if !is_root {
            self.live_count += 1;
        }
        idx as i32
    }

    fn scan_root(&mut self, root: &Path) {
        self.scan_root_inner(root, false);
    }

    fn scan_root_explicit(&mut self, root: &Path) {
        self.scan_root_inner(root, true);
    }

    fn scan_root_inner(&mut self, root: &Path, explicit_user_root: bool) {
        let norm = root.to_string_lossy().replace('/', "\\");
        let norm = norm.trim_end_matches('\\').to_string();
        if norm.is_empty() || !self.visited_roots.insert(norm.to_ascii_lowercase()) {
            return;
        }
        let norm_lo = norm.to_ascii_lowercase();
        if explicit_user_root {
            self.explicit_roots.push(norm_lo.clone());
        } else {
            // If the user explicitly excluded this drive/root, skip it during automatic
            // drive scanning — but honor explicit `extra_dirs` / `portable_app_dirs` / `index_dirs`.
            if self.excl_dirs.iter().any(|ex| {
                let ex_clean = ex.trim_end_matches('\\');
                !ex_clean.is_empty() && (norm_lo == ex_clean || norm_lo.starts_with(&format!("{ex_clean}\\")))
            }) {
                return;
            }
        }
        // Fast path: for whole NTFS volumes (e.g. "D:", "E:", "C:"), try sequential
        // FSCTL_ENUM_USN_DATA MFT enumeration (Everything-style: ~2-4s on 4TB HDD with
        // near-zero random head seeking). Falls back seamlessly to FindFirstFileExW when
        // non-elevated or on non-NTFS volumes.
        if norm.len() == 2 && norm.as_bytes()[1] == b':' {
            if self.scan_volume_usn(&norm) {
                return;
            }
        }
        let root_id = self.push_entry(&norm, -1, true, true, 0, UNKNOWN_SIZE);
        let mut stack: Vec<(String, i32)> = vec![(norm, root_id)];
        while let Some((dir, pid)) = stack.pop() {
            if self.live_count >= self.max_live_items {
                break;
            }
            self.scan_dir_win32(&dir, pid, &mut stack);
        }
    }

    fn scan_volume_usn(&mut self, drive_letter: &str) -> bool {
        const FSCTL_ENUM_USN_DATA: u32 = 0x0009_00B3;
        const GENERIC_READ: u32 = 0x8000_0000;
        const FRN_MASK: u64 = 0x0000_FFFF_FFFF_FFFF;
        const NTFS_ROOT_FRN: u64 = 5;
        const FILE_ATTRIBUTE_OFFLINE: u32 = 0x0000_1000;
        const FILE_ATTRIBUTE_RECALL_ON_OPEN: u32 = 0x0004_0000;
        const FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS: u32 = 0x0040_0000;

        #[repr(C)]
        struct MftEnumDataV0 {
            start_frn: u64,
            low_usn: i64,
            high_usn: i64,
        }
        struct UsnEntry {
            frn: u64,
            name: String,
            is_dir: bool,
            is_sys: bool,
            mod_sec: u32,
        }

        let vol_path = to_wide(&format!(r"\\.\{}", drive_letter));
        let handle = unsafe {
            CreateFileW(
                PCWSTR(vol_path.as_ptr()),
                GENERIC_READ,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                None,
                OPEN_EXISTING,
                Default::default(),
                HANDLE::default(),
            )
        };
        let Ok(handle) = handle else {
            return false;
        };
        if handle.is_invalid() {
            return false;
        }

        let mut med = MftEnumDataV0 {
            start_frn: 0,
            low_usn: 0,
            high_usn: i64::MAX,
        };
        let mut buf = vec![0u8; 256 * 1024];
        let mut children: HashMap<u64, Vec<UsnEntry>> = HashMap::with_capacity(32_768);
        let mut total_recs = 0usize;

        loop {
            let mut returned = 0u32;
            let ok = unsafe {
                DeviceIoControl(
                    handle,
                    FSCTL_ENUM_USN_DATA,
                    Some(&med as *const _ as *const std::ffi::c_void),
                    std::mem::size_of::<MftEnumDataV0>() as u32,
                    Some(buf.as_mut_ptr() as *mut std::ffi::c_void),
                    buf.len() as u32,
                    Some(&mut returned),
                    None,
                )
                .is_ok()
            };
            if !ok || returned <= 8 {
                break;
            }
            let next_frn = u64::from_le_bytes(buf[0..8].try_into().unwrap());
            let mut off = 8usize;
            let limit = returned as usize;
            while off + 60 <= limit {
                let rec_len = u32::from_le_bytes(buf[off..off + 4].try_into().unwrap()) as usize;
                if rec_len < 60 || off + rec_len > limit {
                    break;
                }
                let major = u16::from_le_bytes(buf[off + 4..off + 6].try_into().unwrap());
                if major == 2 {
                    let frn = u64::from_le_bytes(buf[off + 8..off + 16].try_into().unwrap()) & FRN_MASK;
                    let pfrn = u64::from_le_bytes(buf[off + 16..off + 24].try_into().unwrap()) & FRN_MASK;
                    let ts = u64::from_le_bytes(buf[off + 32..off + 40].try_into().unwrap());
                    let attrs = u32::from_le_bytes(buf[off + 52..off + 56].try_into().unwrap());
                    let name_len = u16::from_le_bytes(buf[off + 56..off + 58].try_into().unwrap()) as usize;
                    let name_off = u16::from_le_bytes(buf[off + 58..off + 60].try_into().unwrap()) as usize;

                    let is_dir = (attrs & FILE_ATTRIBUTE_DIRECTORY.0) != 0;
                    let is_sys = (attrs & FILE_ATTRIBUTE_SYSTEM.0) != 0;
                    let is_cloud_placeholder = !is_dir
                        && (attrs
                            & (FILE_ATTRIBUTE_OFFLINE
                                | FILE_ATTRIBUTE_RECALL_ON_OPEN
                                | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS))
                            != 0;
                    if !is_cloud_placeholder
                        && name_len > 0
                        && name_off >= 60
                        && off + name_off + name_len <= off + rec_len
                    {
                        let raw = &buf[off + name_off..off + name_off + name_len];
                        let utf16: Vec<u16> = raw
                            .chunks_exact(2)
                            .map(|c| u16::from_le_bytes([c[0], c[1]]))
                            .collect();
                        let name = String::from_utf16_lossy(&utf16);
                        if !name.is_empty() && name != "." && name != ".." {
                            let mod_sec = filetime_to_unix_sec(ts as u32, (ts >> 32) as u32);
                            children.entry(pfrn).or_default().push(UsnEntry {
                                frn,
                                name,
                                is_dir,
                                is_sys,
                                mod_sec,
                            });
                            total_recs += 1;
                        }
                    }
                }
                off += rec_len;
            }
            if next_frn == med.start_frn {
                break;
            }
            med.start_frn = next_frn;
        }
        unsafe {
            let _ = CloseHandle(handle);
        }

        if total_recs == 0 || !children.contains_key(&NTFS_ROOT_FRN) {
            return false;
        }

        let root_id = self.push_entry(drive_letter, -1, true, true, 0, UNKNOWN_SIZE);
        let mut stack: Vec<(u64, String, i32)> = vec![(NTFS_ROOT_FRN, drive_letter.to_string(), root_id)];
        let mut visited_frns: HashSet<u64> = HashSet::with_capacity(16_384);
        visited_frns.insert(NTFS_ROOT_FRN);

        while let Some((dir_frn, dir_path, parent_id)) = stack.pop() {
            if self.live_count >= self.max_live_items {
                break;
            }
            let Some(list) = children.remove(&dir_frn) else {
                continue;
            };
            for e in list {
                if self.live_count >= self.max_live_items {
                    break;
                }
                if e.is_dir {
                    let lo = e.name.to_ascii_lowercase();
                    let sub_path = format!(r"{}\{}", dir_path, e.name);
                    let sub_lo = sub_path.to_ascii_lowercase();
                    let user_excl = self.is_user_excluded(&sub_lo, &lo);
                    if (e.is_sys && e.name.starts_with('$'))
                        || DEFAULT_EXCLUDED_DIR_NAMES.contains(&lo.as_str())
                        || user_excl
                    {
                        continue;
                    }
                    let id = self.push_entry(&e.name, parent_id, true, false, e.mod_sec, UNKNOWN_SIZE);
                    if !self.visited_roots.contains(&sub_lo) && visited_frns.insert(e.frn) {
                        stack.push((e.frn, sub_path, id));
                    }
                } else {
                    self.push_entry(&e.name, parent_id, false, false, e.mod_sec, UNKNOWN_SIZE);
                }
            }
        }
        true
    }

    fn scan_dir_win32(&mut self, dir: &str, parent_id: i32, stack: &mut Vec<(String, i32)>) {
        let search_pat = if dir.starts_with(r"\\?\") {
            format!(r"{}\*", dir)
        } else if dir.starts_with(r"\\") {
            format!(r"\\?\UNC\{}\*", &dir[2..])
        } else {
            format!(r"\\?\{}\*", dir)
        };
        let wide = to_wide(&search_pat);
        let mut fd = WIN32_FIND_DATAW::default();
        let h = unsafe {
            FindFirstFileExW(
                PCWSTR(wide.as_ptr()),
                FindExInfoBasic,
                &mut fd as *mut _ as *mut _,
                FindExSearchNameMatch,
                None,
                FIND_FIRST_EX_LARGE_FETCH,
            )
        };
        let Ok(handle) = h else {
            return;
        };

        loop {
            if self.live_count >= self.max_live_items {
                break;
            }
            let end = fd.cFileName.iter().position(|&c| c == 0).unwrap_or(fd.cFileName.len());
            let name = String::from_utf16_lossy(&fd.cFileName[..end]);
            if name != "." && name != ".." {
                let attrs = fd.dwFileAttributes;
                let is_dir = (attrs & FILE_ATTRIBUTE_DIRECTORY.0) != 0;
                let is_reparse = (attrs & FILE_ATTRIBUTE_REPARSE_POINT.0) != 0;
                let is_sys = (attrs & FILE_ATTRIBUTE_SYSTEM.0) != 0;
                // Skip pure cloud-only virtual placeholder files (e.g. un-downloaded WPSDrive / OneDrive stubs)
                // while still indexing locally downloaded files inside cloud sync folders.
                const FILE_ATTRIBUTE_OFFLINE: u32 = 0x0000_1000;
                const FILE_ATTRIBUTE_RECALL_ON_OPEN: u32 = 0x0004_0000;
                const FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS: u32 = 0x0040_0000;
                let is_cloud_placeholder = !is_dir
                    && (attrs
                        & (FILE_ATTRIBUTE_OFFLINE
                            | FILE_ATTRIBUTE_RECALL_ON_OPEN
                            | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS))
                        != 0;
                if is_cloud_placeholder {
                    if unsafe { FindNextFileW(handle, &mut fd).is_err() } {
                        break;
                    }
                    continue;
                }

                    let skip_dir = if is_dir {
                        let lo = name.to_ascii_lowercase();
                        // Skip junction / symlink reparse points, but ALLOW Cloud Filter (WPS Cloud / OneDrive)
                        let bad_reparse = is_reparse
                            && (fd.dwReserved0 == IO_REPARSE_TAG_MOUNT_POINT
                                || fd.dwReserved0 == IO_REPARSE_TAG_SYMLINK);
                        let sub_lo = format!(r"{}\{}", dir, name).to_ascii_lowercase();
                        let user_excl = self.is_user_excluded(&sub_lo, &lo);
                        bad_reparse
                            || (is_sys && name.starts_with('$'))
                            || DEFAULT_EXCLUDED_DIR_NAMES.contains(&lo.as_str())
                            || user_excl
                    } else {
                        false
                    };

                if !skip_dir {
                    let mod_sec = filetime_to_unix_sec(fd.ftLastWriteTime.dwLowDateTime, fd.ftLastWriteTime.dwHighDateTime);
                    let size_packed = if is_dir {
                        UNKNOWN_SIZE
                    } else {
                        let bytes = ((fd.nFileSizeHigh as u64) << 32) | (fd.nFileSizeLow as u64);
                        pack_size(bytes)
                    };
                    let id = self.push_entry(&name, parent_id, is_dir, false, mod_sec, size_packed);
                    if is_dir {
                        let sub = format!(r"{}\{}", dir, name);
                        if !self.visited_roots.contains(&sub.to_ascii_lowercase()) {
                            stack.push((sub, id));
                        }
                    }
                }
            }
            if unsafe { FindNextFileW(handle, &mut fd).is_err() } {
                break;
            }
        }
        unsafe {
            let _ = FindClose(handle);
        }
    }

    fn finish(self, version: u64) -> Snapshot {
        Snapshot {
            version,
            name_chunks: self.name_chunks,
            name_chunk_used: self.name_chunk_used,
            scan_chunks: self.scan_chunks,
            mod_chunks: self.mod_chunks,
            size_chunks: self.size_chunks,
            count: self.count,
            live_count: self.live_count,
        }
    }
}

fn filetime_to_unix_sec(lo: u32, hi: u32) -> u32 {
    let ft = ((hi as u64) << 32) | (lo as u64);
    let secs = ft / 10_000_000;
    if secs <= 11_644_473_600 {
        return 0;
    }
    let unix = secs - 11_644_473_600;
    if unix < 315_619_200 {
        0
    } else if unix >= u32::MAX as u64 {
        u32::MAX
    } else {
        unix as u32
    }
}

/// Computes a deterministic signature of all `SearchCfg` fields that affect
/// which files/directories enter the index. Used to trigger re-indexing when
/// the user updates extra dirs, portable dirs, drive selection, or exclusions.
pub fn index_config_signature(cfg: &SearchCfg) -> String {
    format!(
        "{}|{}|{}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{}",
        cfg.index_drives,
        cfg.custom_drives,
        cfg.include_removable,
        cfg.selected_drives,
        cfg.index_dirs,
        cfg.extra_dirs,
        cfg.portable_app_dirs,
        cfg.exclude_dirs,
        cfg.skip_exts,
        cfg.max_index_items
    )
}

fn scan_all(cfg: &SearchCfg, version: u64) -> Snapshot {
    let excl_dirs: Vec<String> = cfg
        .exclude_dirs
        .iter()
        .map(|d| expand_env_vars(d).trim().to_ascii_lowercase())
        .filter(|d| !d.is_empty())
        .collect();
    let mut builder = IndexBuilder::with_excludes(excl_dirs, cfg.max_index_items);
    let drives = list_drives();
    let allowed_drives: Vec<DriveOption> = if !cfg.index_drives {
        Vec::new()
    } else if cfg.custom_drives && !cfg.selected_drives.is_empty() {
        drives
            .into_iter()
            .filter(|d| {
                (!d.is_removable || cfg.include_removable)
                    && cfg
                        .selected_drives
                        .iter()
                        .any(|s| s.trim().eq_ignore_ascii_case(&d.letter) || s.trim().eq_ignore_ascii_case(&d.root))
            })
            .collect()
    } else {
        drives
            .into_iter()
            .filter(|d| !d.is_removable || cfg.include_removable)
            .collect()
    };

    // Priority user dirs first
    if let Ok(profile) = std::env::var("USERPROFILE") {
        let p = PathBuf::from(&profile);
        let p_drive = profile.chars().take(2).collect::<String>();
        let drive_ok = allowed_drives
            .iter()
            .any(|d| d.letter.eq_ignore_ascii_case(&p_drive));
        if drive_ok {
            for sub in ["Desktop", "Documents", "Pictures", "Downloads"] {
                let d = p.join(sub);
                if d.is_dir() {
                    builder.scan_root(&d);
                }
            }
        }
    }

    // Extra dirs, portable app dirs, and explicit index dirs (always scanned even if
    // whole-drive indexing is disabled or restricted to specific drives).
    let mut seen_custom: HashSet<String> = HashSet::new();
    for raw_dir in cfg
        .extra_dirs
        .iter()
        .chain(cfg.portable_app_dirs.iter())
        .chain(cfg.index_dirs.iter())
    {
        let cleaned = expand_env_vars(raw_dir.trim().trim_matches('"'));
        let cleaned = cleaned.trim().trim_end_matches(['\\', '/']);
        if cleaned.is_empty() {
            continue;
        }
        let key = cleaned.replace('/', "\\").to_ascii_lowercase();
        if !seen_custom.insert(key) {
            continue;
        }
        let p = PathBuf::from(cleaned);
        if p.is_dir() {
            builder.scan_root_explicit(&p);
        }
    }

    // Scan system C: and SSD drives before spinning HDDs so massive multi-TB HDDs
    // never exhaust MAX_LIVE_ITEMS before C:\Program Files and user drives are indexed.
    let mut c_drive = Vec::new();
    let mut ssd_drives = Vec::new();
    let mut hdd_drives = Vec::new();
    for d in allowed_drives {
        if d.letter.eq_ignore_ascii_case("C:") {
            c_drive.push(d);
        } else if is_hdd_drive(&d.letter) {
            hdd_drives.push(d);
        } else {
            ssd_drives.push(d);
        }
    }
    for d in c_drive
        .into_iter()
        .chain(ssd_drives.into_iter())
        .chain(hdd_drives.into_iter())
    {
        builder.scan_root(Path::new(&d.root));
    }

    builder.finish(version)
}

// =========================================================================
// SHU4 Binary Cache Serialization / Deserialization (100% compatible with C#)
// =========================================================================

fn save_cache_v4(path: &Path, snap: &Snapshot) -> anyhow::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = PathBuf::from(format!("{}.tmp", path.display()));
    {
        let mut f = File::create(&tmp)?;
        f.write_all(&CACHE_MAGIC_V4.to_le_bytes())?;
        let mut gz = GzEncoder::new(f, Compression::fast());

        gz.write_all(&(snap.name_chunks.len() as i32).to_le_bytes())?;
        for (ci, chunk) in snap.name_chunks.iter().enumerate() {
            let used = snap
                .name_chunk_used
                .get(ci)
                .copied()
                .unwrap_or_else(|| {
                    chunk
                        .iter()
                        .rposition(|&b| b != 0)
                        .map(|p| p + 1)
                        .unwrap_or(0)
                })
                .min(chunk.len());
            gz.write_all(&(used as i32).to_le_bytes())?;
            gz.write_all(&chunk[..used])?;
        }

        gz.write_all(&(snap.count as i32).to_le_bytes())?;
        let scan_chunk_count = (snap.count + CHUNK_SIZE - 1) >> CHUNK_BITS;
        for c in 0..scan_chunk_count {
            let n = CHUNK_SIZE.min(snap.count - (c << CHUNK_BITS));
            for i in 0..n {
                let e = snap.scan_chunks[c][i];
                let no = e.name_offset;
                let pid = e.parent_id;
                gz.write_all(&no.to_le_bytes())?;
                gz.write_all(&pid.to_le_bytes())?;
                gz.write_all(&[e.flags])?;
            }
            for i in 0..n {
                gz.write_all(&snap.mod_chunks[c][i].to_le_bytes())?;
            }
            for i in 0..n {
                gz.write_all(&snap.size_chunks[c][i].to_le_bytes())?;
            }
        }
        gz.finish()?;
    }
    if path.exists() {
        let _ = fs::remove_file(path);
    }
    fs::rename(&tmp, path)?;
    Ok(())
}

fn load_cache_v4(path: &Path, version: u64) -> anyhow::Result<Snapshot> {
    let mut f = File::open(path)?;
    let mut magic_buf = [0u8; 4];
    f.read_exact(&mut magic_buf)?;
    let magic = i32::from_le_bytes(magic_buf);
    if magic != CACHE_MAGIC_V4 {
        anyhow::bail!("search_index.bin 版本号不匹配 ({:#X})", magic);
    }
    let mut gz = GzDecoder::new(f);
    let read_i32 = |r: &mut GzDecoder<File>| -> anyhow::Result<i32> {
        let mut b = [0u8; 4];
        r.read_exact(&mut b)?;
        Ok(i32::from_le_bytes(b))
    };

    let name_chunk_count = read_i32(&mut gz)? as usize;
    let mut name_chunks = Vec::with_capacity(name_chunk_count);
    let mut name_chunk_used = Vec::with_capacity(name_chunk_count);
    for _ in 0..name_chunk_count {
        let used = read_i32(&mut gz)? as usize;
        if used > NAME_CHUNK_SIZE {
            anyhow::bail!("name chunk 长度越界");
        }
        let mut chunk = vec![0u8; NAME_CHUNK_SIZE];
        gz.read_exact(&mut chunk[..used])?;
        name_chunks.push(chunk);
        name_chunk_used.push(used);
    }

    let count = read_i32(&mut gz)? as usize;
    let scan_chunk_count = (count + CHUNK_SIZE - 1) >> CHUNK_BITS;
    let mut scan_chunks = Vec::with_capacity(scan_chunk_count);
    let mut mod_chunks = Vec::with_capacity(scan_chunk_count);
    let mut size_chunks = Vec::with_capacity(scan_chunk_count);
    let mut live_count = 0usize;

    for c in 0..scan_chunk_count {
        let n = CHUNK_SIZE.min(count - (c << CHUNK_BITS));
        let mut sc = Vec::with_capacity(n);
        let mut raw_sc = vec![0u8; n * 9];
        gz.read_exact(&mut raw_sc)?;
        for i in 0..n {
            let b = &raw_sc[i * 9..i * 9 + 9];
            let name_offset = u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
            let parent_id = i32::from_le_bytes([b[4], b[5], b[6], b[7]]);
            let flags = b[8];
            if (flags & FLAG_ROOT) == 0 {
                live_count += 1;
            }
            sc.push(EntryScan {
                name_offset,
                parent_id,
                flags,
            });
        }
        let mut mc = Vec::with_capacity(n);
        let mut raw_u32 = vec![0u8; n * 4];
        gz.read_exact(&mut raw_u32)?;
        for i in 0..n {
            mc.push(u32::from_le_bytes(raw_u32[i * 4..i * 4 + 4].try_into().unwrap()));
        }
        let mut szc = Vec::with_capacity(n);
        gz.read_exact(&mut raw_u32)?;
        for i in 0..n {
            szc.push(u32::from_le_bytes(raw_u32[i * 4..i * 4 + 4].try_into().unwrap()));
        }
        scan_chunks.push(sc);
        mod_chunks.push(mc);
        size_chunks.push(szc);
    }

    Ok(Snapshot {
        version,
        name_chunks,
        name_chunk_used,
        scan_chunks,
        mod_chunks,
        size_chunks,
        count,
        live_count,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cache_roundtrip_preserves_ascii_dirs_and_pinyin_paths() {
        let tmp = std::env::temp_dir().join(format!(
            "do_search_cache_rt_{}",
            std::time::SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let sub = tmp.join("ascii_folder");
        fs::create_dir_all(&sub).unwrap();
        let target_file = sub.join("关于代签收申请报告.xlsx");
        fs::write(&target_file, b"demo").unwrap();

        let eng = FastSearchEngine::new();
        eng.build_sync_for_roots(&[tmp.clone()]);
        let cache = tmp.join("test_idx.bin");
        eng.save_cache_to(&cache).unwrap();

        let eng2 = FastSearchEngine::new();
        eng2.update_config(SearchCfg {
            exclude_dirs: Vec::new(),
            ..Default::default()
        });
        let loaded = eng2.load_cache_from(&cache).unwrap();
        assert!(loaded >= 2);

        let hits = eng2.search_files(&SearchQueryOptions {
            query: "dqs".to_string(),
            limit: 50,
            ..Default::default()
        });
        assert_eq!(hits.len(), 1, "expected 1 hit for dqs after cache reload, got {:?}", hits);
        assert_eq!(hits[0].full_path, target_file.to_string_lossy().as_ref());
        assert_eq!(hits[0].dir_path, sub.to_string_lossy().as_ref());

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn program_files_and_boundary_excludes_work_correctly() {
        let tmp = std::env::temp_dir().join(format!(
            "do_search_scope_{}",
            std::time::SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let pf_bin = tmp.join("Program Files").join("AMD").join("RyzenMaster").join("bin");
        let tpl_dir = tmp.join("template");
        let temp_dir = tmp.join("temp");
        let pkg_dir = tmp.join("packages");
        let git_dir = tmp.join(".git");
        fs::create_dir_all(&pf_bin).unwrap();
        fs::create_dir_all(&tpl_dir).unwrap();
        fs::create_dir_all(&temp_dir).unwrap();
        fs::create_dir_all(&pkg_dir).unwrap();
        fs::create_dir_all(&git_dir).unwrap();

        let amd_tool = pf_bin.join("AMDBugReportTool.exe");
        let tpl_doc = tpl_dir.join("TemplateContract.docx");
        let temp_doc = temp_dir.join("TempNote.txt");
        let pkg_file = pkg_dir.join("core_module.rs");
        let git_file = git_dir.join("HEAD");
        fs::write(&amd_tool, b"mz").unwrap();
        fs::write(&tpl_doc, b"doc").unwrap();
        fs::write(&temp_doc, b"tmp").unwrap();
        fs::write(&pkg_file, b"rs").unwrap();
        fs::write(&git_file, b"ref").unwrap();

        let eng = FastSearchEngine::new();
        // Exclude only `<tmp>\temp` (must NOT exclude `<tmp>\template`)
        eng.update_config(SearchCfg {
            exclude_dirs: vec![temp_dir.to_string_lossy().to_string()],
            ..Default::default()
        });
        eng.build_sync_for_roots(&[tmp.clone()]);

        let q = |kw: &str| {
            eng.search_files(&SearchQueryOptions {
                query: kw.to_string(),
                limit: 20,
                ..Default::default()
            })
        };

        // 1. Program Files\AMD\RyzenMaster\bin\AMDBugReportTool.exe must be found!
        let h_amd = q("AMDBugReportTool");
        assert_eq!(h_amd.len(), 1, "expected AMDBugReportTool.exe, got {:?}", h_amd);
        assert_eq!(h_amd[0].full_path, amd_tool.to_string_lossy().as_ref());

        // 2. `packages` directory must be found (no longer hard-excluded)
        let h_pkg = q("core_module");
        assert_eq!(h_pkg.len(), 1);

        // 3. `<tmp>\template` must NOT be excluded by `<tmp>\temp`, while `<tmp>\temp` IS excluded
        let h_tpl = q("TemplateContract");
        assert_eq!(h_tpl.len(), 1);
        let h_tmp = q("TempNote");
        assert!(h_tmp.is_empty());

        // 4. `.git` remains hard-excluded
        let h_git = q("HEAD");
        assert!(h_git.is_empty());

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn portable_app_dirs_are_indexed_even_when_drives_disabled() {
        let tmp = std::env::temp_dir().join(format!("do_portable_idx_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        let pdir = tmp.join("PortableTools").join("DesktopOrganizer");
        fs::create_dir_all(&pdir).unwrap();
        let self_exe = pdir.join("DesktopAssistant.exe");
        fs::write(&self_exe, b"MZ").unwrap();

        let cfg = SearchCfg {
            index_drives: false,
            portable_app_dirs: vec![format!("\"{}\"", tmp.join("PortableTools").display())],
            ..Default::default()
        };
        let snap = scan_all(&cfg, 1);
        let eng = FastSearchEngine::new();
        eng.update_config(cfg);
        *eng.snap.write() = Arc::new(snap);

        let hits = eng.search_files(&SearchQueryOptions {
            query: "DesktopAssistant".to_string(),
            limit: 10,
            ..Default::default()
        });
        assert!(
            hits.iter().any(|h| h.full_path.eq_ignore_ascii_case(&self_exe.to_string_lossy())),
            "expected portable DesktopAssistant.exe in search hits, got {:?}",
            hits
        );

        let _ = fs::remove_dir_all(&tmp);
    }
}
