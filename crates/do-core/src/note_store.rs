use crate::app_info;
use crate::note_crypto;
use anyhow::{bail, Result};
use base64::Engine;
use chrono::{DateTime, Datelike, Local, NaiveDateTime, Utc};
use once_cell::sync::Lazy;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use uuid::Uuid;

pub const MAX_NOTES: usize = 200;
pub const MAX_TEXT_LENGTH: usize = 20_000;
pub const DEFAULT_WIDTH: f64 = 236.0;
pub const DEFAULT_HEIGHT: f64 = 150.0;

pub const COLORS: &[&str] = &[
    "#FFF3B0", "#FFE0B2", "#FFCDD2", "#E1F5FE", "#C8E6C9", "#D1C4E9", "#F5F5F5", "#D7CCC8",
];

pub fn normalize_color(raw: &str) -> String {
    let s = raw.trim().trim_start_matches('#');
    if s.len() == 6 && s.chars().all(|c| c.is_ascii_hexdigit()) {
        format!("#{}", s.to_ascii_uppercase())
    } else {
        COLORS[0].to_string()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NoteItem {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub text: String,
    #[serde(default = "default_color")]
    pub color: String,
    #[serde(default = "default_x_ratio")]
    pub x_ratio: f64,
    #[serde(default = "default_y_ratio")]
    pub y_ratio: f64,
    #[serde(default = "default_width")]
    pub width: f64,
    #[serde(default = "default_height")]
    pub height: f64,
    #[serde(default)]
    pub folded: bool,
    #[serde(default)]
    pub display_height: f64,
    #[serde(default)]
    pub hidden: bool,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default = "now_local_naive")]
    pub created_at: NaiveDateTime,
    #[serde(default = "now_local_naive")]
    pub updated_at: NaiveDateTime,

    #[serde(skip)]
    pub loaded: bool,
}

fn default_color() -> String {
    COLORS[0].to_string()
}
fn default_x_ratio() -> f64 {
    0.30
}
fn default_y_ratio() -> f64 {
    0.18
}
fn default_width() -> f64 {
    DEFAULT_WIDTH
}
fn default_height() -> f64 {
    DEFAULT_HEIGHT
}
fn now_local_naive() -> NaiveDateTime {
    Local::now().naive_local()
}

impl NoteItem {
    pub fn preview(&self) -> String {
        if !self.loaded {
            return "（已锁定）".to_string();
        }
        let src = if !self.title.trim().is_empty() {
            self.title.trim()
        } else {
            self.text.lines().find(|l| !l.trim().is_empty()).unwrap_or("")
        };
        let s = src.trim();
        if s.is_empty() {
            "（空白便条）".to_string()
        } else {
            s.chars().take(40).collect()
        }
    }

    pub fn time_text(&self) -> String {
        let today = Local::now().date_naive();
        let d = self.updated_at.date();
        if d == today {
            self.updated_at.format("%H:%M").to_string()
        } else if d.year() == today.year() {
            format!("{}/{}", d.month(), d.day())
        } else {
            self.updated_at.format("%Y/%m/%d").to_string()
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NoteMeta {
    pub id: String,
    pub color: String,
    pub x_ratio: f64,
    pub y_ratio: f64,
    pub width: f64,
    pub height: f64,
    pub folded: bool,
    pub display_height: f64,
    pub created_at: NaiveDateTime,
    pub updated_at: NaiveDateTime,
    pub hidden: bool,
    pub pinned: bool,
}

impl From<&NoteItem> for NoteMeta {
    fn from(n: &NoteItem) -> Self {
        Self {
            id: n.id.clone(),
            color: n.color.clone(),
            x_ratio: n.x_ratio,
            y_ratio: n.y_ratio,
            width: n.width,
            height: n.height,
            folded: n.folded,
            display_height: n.display_height,
            created_at: n.created_at,
            updated_at: n.updated_at,
            hidden: n.hidden,
            pinned: n.pinned,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MetaFile {
    pub version: i32,
    pub updated: DateTime<Utc>,
    pub notes: Vec<NoteMeta>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SyncPackage {
    pub version: i32,
    pub app: String,
    pub updated: DateTime<Utc>,
    pub machine: String,
    pub encrypted: bool,
    pub payload: String,
    pub key: String,
}

struct StoreState {
    loaded_dir: Option<PathBuf>,
    items: Vec<NoteItem>,
    has_password: bool,
    master_key: Option<Vec<u8>>,
    allow_hello: bool,
    max_count: usize,
    updated: DateTime<Utc>,
    last_error: String,
    change_seq: u64,
}

static STORE: Lazy<Mutex<StoreState>> = Lazy::new(|| {
    Mutex::new(StoreState {
        loaded_dir: None,
        items: Vec::new(),
        has_password: false,
        master_key: None,
        allow_hello: true,
        max_count: 3,
        updated: DateTime::<Utc>::from_timestamp(0, 0).unwrap(),
        last_error: String::new(),
        change_seq: 0,
    })
});

fn paths(dir: &Path) -> (PathBuf, PathBuf, PathBuf, PathBuf, PathBuf) {
    (
        dir.join("notes.json"),
        dir.join("notes.dat"),
        dir.join("notes.key"),
        dir.join("notes.hello"),
        dir.join("notes.meta.json"),
    )
}

fn atomic_write(path: &Path, bytes: &[u8]) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = PathBuf::from(format!("{}.tmp", path.display()));
    fs::write(&tmp, bytes)?;
    if path.exists() {
        let _ = fs::remove_file(path);
    }
    fs::rename(&tmp, path)?;
    Ok(())
}

fn ensure_loaded_locked(st: &mut StoreState) {
    let dir = app_info::data_dir();
    if st.loaded_dir.as_ref() == Some(&dir) {
        return;
    }
    load_core_locked(st, dir);
}

fn load_core_locked(st: &mut StoreState, dir: PathBuf) {
    st.loaded_dir = Some(dir.clone());
    st.items.clear();
    if let Some(mut mk) = st.master_key.take() {
        note_crypto::zeroize(&mut mk);
    }
    st.last_error.clear();

    let (json_path, dat_path, key_path, _hello_path, meta_path) = paths(&dir);
    st.has_password = key_path.exists() && dat_path.exists();

    if st.has_password {
        if meta_path.exists() {
            match fs::read_to_string(&meta_path)
                .ok()
                .and_then(|s| serde_json::from_str::<MetaFile>(s.trim_start_matches('\u{feff}')).ok())
            {
                Some(meta) => {
                    st.updated = meta.updated;
                    st.items = meta
                        .notes
                        .into_iter()
                        .map(|m| NoteItem {
                            id: m.id,
                            title: String::new(),
                            text: String::new(),
                            color: normalize_color(&m.color),
                            x_ratio: m.x_ratio,
                            y_ratio: m.y_ratio,
                            width: m.width,
                            height: m.height,
                            folded: m.folded,
                            display_height: m.display_height,
                            hidden: m.hidden,
                            pinned: m.pinned,
                            created_at: m.created_at,
                            updated_at: m.updated_at,
                            loaded: false,
                        })
                        .collect();
                }
                None => {
                    backup_corrupt(&meta_path);
                }
            }
        }
    } else if json_path.exists() {
        match fs::read_to_string(&json_path) {
            Ok(raw) => {
                let cleaned = crate::config::strip_json_comments_and_trailing_commas(
                    raw.trim_start_matches('\u{feff}'),
                );
                match serde_json::from_str::<Vec<NoteItem>>(&cleaned) {
                    Ok(mut list) => {
                        for n in &mut list {
                            n.color = normalize_color(&n.color);
                            n.loaded = true;
                        }
                        st.items = list;
                        st.updated = fs::metadata(&json_path)
                            .and_then(|m| m.modified())
                            .map(DateTime::<Utc>::from)
                            .unwrap_or_else(|_| Utc::now());
                    }
                    Err(_) => {
                        backup_corrupt(&json_path);
                    }
                }
            }
            Err(_) => {
                backup_corrupt(&json_path);
            }
        }
    }
}

fn backup_corrupt(path: &Path) {
    if !path.exists() {
        return;
    }
    let stamp = Local::now().format("%Y%m%d-%H%M%S");
    let bak = PathBuf::from(format!("{}.corrupt-{}", path.display(), stamp));
    let _ = fs::copy(path, bak);
}

fn save_locked(st: &mut StoreState) -> Result<()> {
    let dir = st.loaded_dir.clone().unwrap_or_else(app_info::data_dir);
    let (json_path, dat_path, _key_path, _hello_path, meta_path) = paths(&dir);
    st.updated = Utc::now();

    if st.has_password {
        // Always write notes.meta.json (even while locked so drags/hides/pins persist)
        let meta = MetaFile {
            version: 1,
            updated: st.updated,
            notes: st.items.iter().map(NoteMeta::from).collect(),
        };
        let meta_bytes = serde_json::to_vec_pretty(&meta)?;
        atomic_write(&meta_path, &meta_bytes)?;

        let Some(ref mk) = st.master_key else {
            return Ok(());
        };
        let plain = serde_json::to_vec_pretty(&st.items)?;
        let enc = note_crypto::pack_data(mk, &plain)?;
        atomic_write(&dat_path, &enc)?;
    } else {
        let plain = serde_json::to_vec_pretty(&st.items)?;
        atomic_write(&json_path, &plain)?;
    }
    Ok(())
}

pub fn reload() {
    let mut st = STORE.lock();
    let dir = app_info::data_dir();
    load_core_locked(&mut st, dir);
}

pub fn has_password() -> bool {
    let mut st = STORE.lock();
    ensure_loaded_locked(&mut st);
    st.has_password
}

pub fn is_unlocked() -> bool {
    let mut st = STORE.lock();
    ensure_loaded_locked(&mut st);
    !st.has_password || st.master_key.is_some()
}

pub fn allow_hello() -> bool {
    STORE.lock().allow_hello
}

pub fn set_allow_hello(allow: bool) {
    STORE.lock().allow_hello = allow;
}

pub fn hello_enrolled() -> bool {
    let dir = app_info::data_dir();
    dir.join("notes.hello").exists()
}

pub fn max_count() -> usize {
    STORE.lock().max_count
}

pub fn set_max_count(n: i32) {
    STORE.lock().max_count = n.clamp(1, 10) as usize;
}

pub fn last_error() -> String {
    STORE.lock().last_error.clone()
}

pub fn change_seq() -> u64 {
    STORE.lock().change_seq
}

pub fn updated_utc() -> DateTime<Utc> {
    let mut st = STORE.lock();
    ensure_loaded_locked(&mut st);
    st.updated
}

pub fn all() -> Vec<NoteItem> {
    let mut st = STORE.lock();
    ensure_loaded_locked(&mut st);
    st.items.clone()
}

pub fn visible_notes() -> Vec<NoteItem> {
    all().into_iter().filter(|n| !n.hidden).collect()
}

pub fn hidden_notes() -> Vec<NoteItem> {
    all().into_iter().filter(|n| n.hidden).collect()
}

pub fn visible_count() -> usize {
    let mut st = STORE.lock();
    ensure_loaded_locked(&mut st);
    st.items.iter().filter(|n| !n.hidden).count()
}

pub fn locked_width() -> f64 {
    let mut st = STORE.lock();
    ensure_loaded_locked(&mut st);
    st.items
        .iter()
        .filter(|n| n.width > 0.0)
        .map(|n| n.width)
        .fold(f64::INFINITY, f64::min)
        .min(DEFAULT_WIDTH)
        .max(168.0)
}

pub fn add(title: &str, text: &str, color: &str, width: f64, height: f64) -> Option<NoteItem> {
    let mut st = STORE.lock();
    ensure_loaded_locked(&mut st);
    if st.has_password && st.master_key.is_none() {
        st.last_error = "便条已锁定，请先解锁再新建".to_string();
        return None;
    }
    let vis = st.items.iter().filter(|n| !n.hidden).count();
    if vis >= st.max_count {
        st.last_error = format!("桌面最多同时显示 {} 张便条", st.max_count);
        return None;
    }
    if st.items.len() >= MAX_NOTES {
        st.last_error = format!("便条总数已达上限（{}）", MAX_NOTES);
        return None;
    }
    let now = Local::now().naive_local();
    let id = format!(
        "n{}{}",
        now.format("%y%m%d%H%M%S"),
        &Uuid::new_v4().simple().to_string()[..4]
    );
    let y = 0.30 + (vis as f64 * 0.03).min(0.40);
    let clipped_text: String = text.chars().take(MAX_TEXT_LENGTH).collect();
    let item = NoteItem {
        id,
        title: title.to_string(),
        text: clipped_text,
        color: normalize_color(color),
        x_ratio: 0.62,
        y_ratio: y,
        width: if width >= 168.0 { width } else { DEFAULT_WIDTH },
        height: if height >= 0.0 { height } else { DEFAULT_HEIGHT },
        folded: false,
        display_height: 0.0,
        hidden: false,
        pinned: false,
        created_at: now,
        updated_at: now,
        loaded: true,
    };
    st.items.push(item.clone());
    st.last_error.clear();
    let _ = save_locked(&mut st);
    st.change_seq += 1;
    Some(item)
}

pub fn update(item: &NoteItem) -> bool {
    let mut st = STORE.lock();
    ensure_loaded_locked(&mut st);
    if st.has_password && st.master_key.is_none() {
        return false;
    }
    if let Some(existing) = st.items.iter_mut().find(|n| n.id == item.id) {
        let mut updated = item.clone();
        updated.color = normalize_color(&updated.color);
        updated.text = updated.text.chars().take(MAX_TEXT_LENGTH).collect();
        updated.updated_at = Local::now().naive_local();
        updated.loaded = true;
        *existing = updated;
        let _ = save_locked(&mut st);
        st.change_seq += 1;
        true
    } else {
        false
    }
}

pub fn update_geometry(id: &str, x_ratio: f64, y_ratio: f64, width: f64, height: f64, folded: bool, display_height: f64) {
    let mut st = STORE.lock();
    ensure_loaded_locked(&mut st);
    let unlocked = !st.has_password || st.master_key.is_some();
    if let Some(n) = st.items.iter_mut().find(|n| n.id == id) {
        n.x_ratio = x_ratio.clamp(0.0, 1.0);
        n.y_ratio = y_ratio.clamp(0.0, 1.0);
        if unlocked {
            n.width = width.clamp(168.0, 520.0);
            n.height = height.clamp(0.0, 620.0);
            n.folded = folded;
            n.display_height = display_height;
        }
        let _ = save_locked(&mut st);
    }
}

pub fn set_hidden(id: &str, hidden: bool) -> bool {
    let mut st = STORE.lock();
    ensure_loaded_locked(&mut st);
    if !hidden {
        let vis = st.items.iter().filter(|n| !n.hidden).count();
        let already_visible = st.items.iter().any(|n| n.id == id && !n.hidden);
        if !already_visible && vis >= st.max_count {
            st.last_error = format!("桌面最多同时显示 {} 张便条", st.max_count);
            return false;
        }
    }
    if let Some(n) = st.items.iter_mut().find(|n| n.id == id) {
        n.hidden = hidden;
        st.last_error.clear();
        let _ = save_locked(&mut st);
        st.change_seq += 1;
        true
    } else {
        false
    }
}

pub fn set_pinned(id: &str, pinned: bool) -> bool {
    let mut st = STORE.lock();
    ensure_loaded_locked(&mut st);
    if let Some(n) = st.items.iter_mut().find(|n| n.id == id) {
        n.pinned = pinned;
        let _ = save_locked(&mut st);
        st.change_seq += 1;
        true
    } else {
        false
    }
}

pub fn remove(id: &str) -> bool {
    let mut st = STORE.lock();
    ensure_loaded_locked(&mut st);
    if st.has_password && st.master_key.is_none() {
        st.last_error = "便条已锁定，请先解锁再删除".to_string();
        return false;
    }
    let before = st.items.len();
    st.items.retain(|n| n.id != id);
    if st.items.len() != before {
        st.last_error.clear();
        let _ = save_locked(&mut st);
        st.change_seq += 1;
        true
    } else {
        false
    }
}

pub fn trim_to_max() {
    let mut st = STORE.lock();
    ensure_loaded_locked(&mut st);
    let mut visible_indices: Vec<(usize, NaiveDateTime)> = st
        .items
        .iter()
        .enumerate()
        .filter(|(_, n)| !n.hidden)
        .map(|(i, n)| (i, n.created_at))
        .collect();
    if visible_indices.len() <= st.max_count {
        return;
    }
    // Keep newest max_count; hide oldest
    visible_indices.sort_by_key(|(_, dt)| *dt);
    let hide_count = visible_indices.len() - st.max_count;
    for (idx, _) in visible_indices.into_iter().take(hide_count) {
        st.items[idx].hidden = true;
    }
    let _ = save_locked(&mut st);
    st.change_seq += 1;
}

pub fn lock() {
    let mut st = STORE.lock();
    ensure_loaded_locked(&mut st);
    if !st.has_password {
        return;
    }
    if let Some(mut mk) = st.master_key.take() {
        note_crypto::zeroize(&mut mk);
    }
    for n in &mut st.items {
        n.title.clear();
        n.text.clear();
        n.loaded = false;
    }
    st.change_seq += 1;
}

pub fn set_password(password: &str) -> Result<()> {
    if password.is_empty() {
        bail!("密码不能为空");
    }
    let mut st = STORE.lock();
    ensure_loaded_locked(&mut st);
    if st.has_password {
        bail!("已经设置了密码，请使用修改密码");
    }
    let dir = st.loaded_dir.clone().unwrap_or_else(app_info::data_dir);
    let (json_path, _dat_path, key_path, hello_path, _meta_path) = paths(&dir);

    let mk = note_crypto::random_bytes(note_crypto::KEY_SIZE);
    let key_blob = note_crypto::pack_key(password, &mk)?;
    atomic_write(&key_path, &key_blob)?;

    if st.allow_hello {
        if let Ok(hello_blob) = note_crypto::pack_hello(&mk) {
            let _ = atomic_write(&hello_path, &hello_blob);
        }
    }

    st.has_password = true;
    st.master_key = Some(mk);
    save_locked(&mut st)?;
    let _ = fs::remove_file(&json_path);
    st.change_seq += 1;
    Ok(())
}

pub fn change_password(old_password: &str, new_password: &str) -> Result<()> {
    if new_password.is_empty() {
        bail!("新密码不能为空");
    }
    let mut st = STORE.lock();
    ensure_loaded_locked(&mut st);
    if !st.has_password {
        bail!("当前未设置密码");
    }
    let dir = st.loaded_dir.clone().unwrap_or_else(app_info::data_dir);
    let (_json_path, _dat_path, key_path, hello_path, _meta_path) = paths(&dir);
    let key_blob = fs::read(&key_path)?;
    let mk = note_crypto::unpack_key(old_password, &key_blob)?;
    let new_blob = note_crypto::pack_key(new_password, &mk)?;
    atomic_write(&key_path, &new_blob)?;
    if hello_path.exists() {
        if let Ok(hb) = note_crypto::pack_hello(&mk) {
            let _ = atomic_write(&hello_path, &hb);
        }
    }
    if st.master_key.is_none() {
        apply_master_key_locked(&mut st, mk)?;
    } else {
        let mut mk = mk;
        note_crypto::zeroize(&mut mk);
    }
    Ok(())
}

pub fn remove_password(password: &str) -> Result<()> {
    let mut st = STORE.lock();
    ensure_loaded_locked(&mut st);
    if !st.has_password {
        return Ok(());
    }
    let dir = st.loaded_dir.clone().unwrap_or_else(app_info::data_dir);
    let (_json_path, dat_path, key_path, hello_path, meta_path) = paths(&dir);
    let key_blob = fs::read(&key_path)?;
    let mk = note_crypto::unpack_key(password, &key_blob)?;
    apply_master_key_locked(&mut st, mk)?;

    st.has_password = false;
    if let Some(mut k) = st.master_key.take() {
        note_crypto::zeroize(&mut k);
    }
    save_locked(&mut st)?;
    let _ = fs::remove_file(&dat_path);
    let _ = fs::remove_file(&key_path);
    let _ = fs::remove_file(&hello_path);
    let _ = fs::remove_file(&meta_path);
    st.change_seq += 1;
    Ok(())
}

pub fn unlock_with_password(password: &str) -> Result<()> {
    let mut st = STORE.lock();
    ensure_loaded_locked(&mut st);
    if !st.has_password {
        return Ok(());
    }
    let dir = st.loaded_dir.clone().unwrap_or_else(app_info::data_dir);
    let key_path = dir.join("notes.key");
    let key_blob = fs::read(&key_path)?;
    let mk = note_crypto::unpack_key(password, &key_blob)?;
    apply_master_key_locked(&mut st, mk)?;
    Ok(())
}

pub fn unlock_with_windows() -> Result<()> {
    let mut st = STORE.lock();
    ensure_loaded_locked(&mut st);
    if !st.has_password {
        return Ok(());
    }
    if !st.allow_hello {
        bail!("已关闭 Windows Hello / 指纹解锁");
    }
    let dir = st.loaded_dir.clone().unwrap_or_else(app_info::data_dir);
    let hello_path = dir.join("notes.hello");
    if !hello_path.exists() {
        bail!("尚未在本机启用 Windows Hello 解锁，请先用密码解锁一次");
    }
    let blob = fs::read(&hello_path)?;
    let mk = note_crypto::unpack_hello(&blob)?;
    apply_master_key_locked(&mut st, mk)?;
    Ok(())
}

pub fn revoke_hello() {
    let dir = app_info::data_dir();
    let _ = fs::remove_file(dir.join("notes.hello"));
}

fn apply_master_key_locked(st: &mut StoreState, mk: Vec<u8>) -> Result<()> {
    let dir = st.loaded_dir.clone().unwrap_or_else(app_info::data_dir);
    let (_json_path, dat_path, _key_path, hello_path, _meta_path) = paths(&dir);
    let dat_blob = fs::read(&dat_path)?;
    let plain = note_crypto::unpack_data(&mk, &dat_blob)?;
    let mut decrypted: Vec<NoteItem> = serde_json::from_slice(&plain)?;

    // Merge locked-state metadata edits back so drags/hides/pins while locked aren't lost
    let locked_meta: HashMap<String, NoteItem> = st
        .items
        .iter()
        .map(|n| (n.id.clone(), n.clone()))
        .collect();

    for n in &mut decrypted {
        n.color = normalize_color(&n.color);
        n.loaded = true;
        if let Some(m) = locked_meta.get(&n.id) {
            n.x_ratio = m.x_ratio;
            n.y_ratio = m.y_ratio;
            if m.width > 0.0 {
                n.width = m.width;
            }
            n.height = m.height;
            n.folded = m.folded;
            n.display_height = m.display_height;
            n.hidden = m.hidden;
            n.pinned = m.pinned;
        }
    }

    if st.allow_hello && !hello_path.exists() {
        if let Ok(hb) = note_crypto::pack_hello(&mk) {
            let _ = atomic_write(&hello_path, &hb);
        }
    }

    st.items = decrypted;
    st.master_key = Some(mk);
    let _ = save_locked(st);
    st.change_seq += 1;
    Ok(())
}

pub fn build_sync_package() -> Result<SyncPackage> {
    let mut st = STORE.lock();
    ensure_loaded_locked(&mut st);
    let dir = st.loaded_dir.clone().unwrap_or_else(app_info::data_dir);
    let (json_path, dat_path, key_path, _hello_path, _meta_path) = paths(&dir);
    let machine = std::env::var("COMPUTERNAME").unwrap_or_else(|_| "PC".to_string());
    let b64 = base64::engine::general_purpose::STANDARD;

    if st.has_password {
        let dat = fs::read(&dat_path)?;
        let key = fs::read(&key_path)?;
        Ok(SyncPackage {
            version: 1,
            app: "DesktopOrganizer.Notes".to_string(),
            updated: st.updated,
            machine,
            encrypted: true,
            payload: b64.encode(dat),
            key: b64.encode(key),
        })
    } else {
        let plain = if json_path.exists() {
            fs::read(&json_path)?
        } else {
            serde_json::to_vec(&st.items)?
        };
        Ok(SyncPackage {
            version: 1,
            app: "DesktopOrganizer.Notes".to_string(),
            updated: st.updated,
            machine,
            encrypted: false,
            payload: b64.encode(plain),
            key: String::new(),
        })
    }
}

pub fn apply_sync_package(pkg: &SyncPackage, force: bool) -> Result<bool> {
    let mut st = STORE.lock();
    ensure_loaded_locked(&mut st);
    if !force && pkg.updated <= st.updated {
        return Ok(false);
    }
    let dir = st.loaded_dir.clone().unwrap_or_else(app_info::data_dir);
    let (json_path, dat_path, key_path, hello_path, _meta_path) = paths(&dir);
    let b64 = base64::engine::general_purpose::STANDARD;
    let payload_bytes = b64.decode(&pkg.payload)?;

    if pkg.encrypted {
        let key_bytes = b64.decode(&pkg.key)?;
        atomic_write(&dat_path, &payload_bytes)?;
        atomic_write(&key_path, &key_bytes)?;
        let _ = fs::remove_file(&json_path);
        st.has_password = true;
        st.updated = pkg.updated;
        if let Some(mk) = st.master_key.clone() {
            if apply_master_key_locked(&mut st, mk).is_err() {
                if let Some(mut k) = st.master_key.take() {
                    note_crypto::zeroize(&mut k);
                }
                let _ = fs::remove_file(&hello_path);
                for n in &mut st.items {
                    n.title.clear();
                    n.text.clear();
                    n.loaded = false;
                }
            }
        }
    } else {
        let mut items: Vec<NoteItem> = serde_json::from_slice(&payload_bytes)?;
        for n in &mut items {
            n.color = normalize_color(&n.color);
            n.loaded = true;
        }
        atomic_write(&json_path, &payload_bytes)?;
        st.items = items;
        st.has_password = false;
        if let Some(mut k) = st.master_key.take() {
            note_crypto::zeroize(&mut k);
        }
        st.updated = pkg.updated;
        let _ = fs::remove_file(&dat_path);
        let _ = fs::remove_file(&key_path);
        let _ = fs::remove_file(&hello_path);
    }
    st.change_seq += 1;
    Ok(true)
}

pub fn describe_files() -> String {
    let dir = app_info::data_dir();
    let (json_p, dat_p, key_p, hello_p, meta_p) = paths(&dir);
    let mut parts = Vec::new();
    for (name, p) in [
        ("notes.json", &json_p),
        ("notes.dat", &dat_p),
        ("notes.key", &key_p),
        ("notes.hello", &hello_p),
        ("notes.meta.json", &meta_p),
    ] {
        if let Ok(m) = fs::metadata(p) {
            parts.push(format!("{} ({} B)", name, m.len()));
        }
    }
    if parts.is_empty() {
        "尚无便条文件".to_string()
    } else {
        parts.join(" · ")
    }
}
