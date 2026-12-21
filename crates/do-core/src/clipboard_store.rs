use crate::app_info;
use chrono::Local;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use uuid::Uuid;

pub const MIN_ITEMS: usize = 1;
pub const MAX_ITEMS_LIMIT: usize = 100;

pub fn clamp_max(n: i32) -> usize {
    n.clamp(MIN_ITEMS as i32, MAX_ITEMS_LIMIT as i32) as usize
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ClipboardEntry {
    #[serde(default = "default_kind")]
    pub kind: String,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub image_file: String,
    #[serde(default)]
    pub image_hash: String,
    #[serde(default)]
    pub width: i32,
    #[serde(default)]
    pub height: i32,
}

fn default_kind() -> String {
    "text".to_string()
}

impl ClipboardEntry {
    pub fn is_image(&self) -> bool {
        self.kind.eq_ignore_ascii_case("image")
    }

    pub fn preview(&self, max_chars: usize) -> String {
        if self.is_image() {
            format!("[图片 {}×{}]", self.width, self.height)
        } else {
            let one_line: String = self
                .text
                .replace('\r', " ")
                .replace('\n', " ")
                .trim()
                .chars()
                .take(max_chars)
                .collect();
            if one_line.is_empty() {
                "（空白文本）".to_string()
            } else {
                one_line
            }
        }
    }
}

pub struct ClipboardStore {
    inner: Mutex<Inner>,
}

struct Inner {
    max_items: usize,
    items: Vec<ClipboardEntry>,
}

impl Default for ClipboardStore {
    fn default() -> Self {
        Self::new()
    }
}

impl ClipboardStore {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(Inner {
                max_items: 10,
                items: Vec::new(),
            }),
        }
    }

    pub fn index_path() -> PathBuf {
        app_info::data_dir().join("clipboard.json")
    }

    pub fn images_dir() -> PathBuf {
        app_info::data_dir().join("clipboard_images")
    }

    pub fn image_full_path(file: &str) -> PathBuf {
        Self::images_dir().join(file)
    }

    pub fn load(&self, max_items: i32) {
        let mut st = self.inner.lock();
        st.max_items = clamp_max(max_items);
        st.items.clear();
        let path = Self::index_path();
        let Ok(raw) = fs::read_to_string(&path) else {
            return;
        };
        let cleaned = crate::config::strip_json_comments_and_trailing_commas(
            raw.trim_start_matches('\u{feff}'),
        );
        let Ok(arr) = serde_json::from_str::<Vec<serde_json::Value>>(&cleaned) else {
            return;
        };
        let img_dir = Self::images_dir();
        for v in arr {
            if let Some(s) = v.as_str() {
                if !s.is_empty() {
                    st.items.push(ClipboardEntry {
                        kind: "text".to_string(),
                        text: s.to_string(),
                        image_file: String::new(),
                        image_hash: String::new(),
                        width: 0,
                        height: 0,
                    });
                }
            } else if let Ok(ent) = serde_json::from_value::<ClipboardEntry>(v) {
                if ent.is_image() {
                    if !ent.image_file.is_empty() && img_dir.join(&ent.image_file).is_file() {
                        st.items.push(ent);
                    }
                } else if !ent.text.is_empty() {
                    st.items.push(ent);
                }
            }
        }
        Self::trim_locked(&mut st);
    }

    pub fn count(&self) -> usize {
        self.inner.lock().items.len()
    }

    pub fn all_reverse(&self) -> Vec<ClipboardEntry> {
        let st = self.inner.lock();
        st.items.iter().rev().cloned().collect()
    }

    pub fn get_reverse(&self, slot_1based: usize) -> Option<ClipboardEntry> {
        if slot_1based == 0 {
            return None;
        }
        let st = self.inner.lock();
        if slot_1based > st.items.len() {
            return None;
        }
        Some(st.items[st.items.len() - slot_1based].clone())
    }

    pub fn set_max_items(&self, max_items: i32) {
        let mut st = self.inner.lock();
        st.max_items = clamp_max(max_items);
        if Self::trim_locked(&mut st) {
            Self::save_locked(&st);
            Self::cleanup_unreferenced_images_locked(&st);
        }
    }

    pub fn record_text(&self, text: &str) -> bool {
        if text.is_empty() {
            return false;
        }
        let mut st = self.inner.lock();
        if let Some(last) = st.items.last() {
            if !last.is_image() && last.text == text {
                return false;
            }
        }
        if let Some(pos) = st
            .items
            .iter()
            .position(|e| !e.is_image() && e.text == text)
        {
            let ent = st.items.remove(pos);
            st.items.push(ent);
        } else {
            st.items.push(ClipboardEntry {
                kind: "text".to_string(),
                text: text.to_string(),
                image_file: String::new(),
                image_hash: String::new(),
                width: 0,
                height: 0,
            });
        }
        Self::trim_locked(&mut st);
        Self::save_locked(&st);
        Self::cleanup_unreferenced_images_locked(&st);
        true
    }

    pub fn record_image(&self, png_bytes: &[u8], width: i32, height: i32) -> bool {
        if png_bytes.is_empty() || width <= 0 || height <= 0 {
            return false;
        }
        let hash = sha256_upper_hex(png_bytes);
        let mut st = self.inner.lock();
        let img_dir = Self::images_dir();

        if let Some(last) = st.items.last() {
            if last.is_image()
                && last.image_hash.eq_ignore_ascii_case(&hash)
                && img_dir.join(&last.image_file).is_file()
            {
                return false;
            }
        }

        if let Some(pos) = st
            .items
            .iter()
            .position(|e| e.is_image() && e.image_hash.eq_ignore_ascii_case(&hash))
        {
            let existing = st.items.remove(pos);
            if img_dir.join(&existing.image_file).is_file() {
                st.items.push(existing);
                Self::trim_locked(&mut st);
                Self::save_locked(&st);
                return true;
            }
        }

        if fs::create_dir_all(&img_dir).is_err() {
            return false;
        }
        let fname = format!(
            "clip_{}_{}.png",
            Local::now().format("%Y%m%d_%H%M%S"),
            &Uuid::new_v4().simple().to_string()[..6]
        );
        if fs::write(img_dir.join(&fname), png_bytes).is_err() {
            return false;
        }
        st.items.push(ClipboardEntry {
            kind: "image".to_string(),
            text: String::new(),
            image_file: fname,
            image_hash: hash,
            width,
            height,
        });
        Self::trim_locked(&mut st);
        Self::save_locked(&st);
        Self::cleanup_unreferenced_images_locked(&st);
        true
    }

    pub fn activate_reverse(&self, slot_1based: usize) -> Option<ClipboardEntry> {
        if slot_1based == 0 {
            return None;
        }
        let mut st = self.inner.lock();
        if slot_1based > st.items.len() {
            return None;
        }
        let idx = st.items.len() - slot_1based;
        let ent = st.items.remove(idx);
        st.items.push(ent.clone());
        Self::save_locked(&st);
        Some(ent)
    }

    pub fn remove_reverse(&self, slot_1based: usize) -> bool {
        if slot_1based == 0 {
            return false;
        }
        let mut st = self.inner.lock();
        if slot_1based > st.items.len() {
            return false;
        }
        let idx = st.items.len() - slot_1based;
        st.items.remove(idx);
        Self::save_locked(&st);
        Self::cleanup_unreferenced_images_locked(&st);
        true
    }

    pub fn clear(&self) {
        let mut st = self.inner.lock();
        st.items.clear();
        Self::save_locked(&st);
        Self::cleanup_unreferenced_images_locked(&st);
    }

    fn trim_locked(st: &mut Inner) -> bool {
        if st.items.len() <= st.max_items {
            return false;
        }
        let drop_n = st.items.len() - st.max_items;
        st.items.drain(0..drop_n);
        true
    }

    fn save_locked(st: &Inner) {
        let path = Self::index_path();
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if let Ok(json) = serde_json::to_string_pretty(&st.items) {
            let tmp = PathBuf::from(format!("{}.tmp", path.display()));
            if fs::write(&tmp, json.as_bytes()).is_ok() {
                if path.exists() {
                    let _ = fs::remove_file(&path);
                }
                let _ = fs::rename(&tmp, &path);
            }
        }
    }

    fn cleanup_unreferenced_images_locked(st: &Inner) {
        let img_dir = Self::images_dir();
        if !img_dir.is_dir() {
            return;
        }
        let used: HashSet<String> = st
            .items
            .iter()
            .filter(|e| e.is_image() && !e.image_file.is_empty())
            .map(|e| e.image_file.to_ascii_lowercase())
            .collect();
        if let Ok(rd) = fs::read_dir(&img_dir) {
            for ent in rd.flatten() {
                let p = ent.path();
                if let Some(name) = p.file_name().and_then(|s| s.to_str()) {
                    if !used.contains(&name.to_ascii_lowercase()) {
                        let _ = fs::remove_file(&p);
                    }
                }
            }
        }
    }
}

pub fn sha256_upper_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let digest = hasher.finalize();
    let mut out = String::with_capacity(64);
    for b in digest {
        out.push_str(&format!("{:02X}", b));
    }
    out
}

/// Build bottom-up 32bpp BGRA `BITMAPINFOHEADER + pixels` for Win32 `CF_DIB (8)`.
/// Input `bgra_top_down` is `width * height * 4` bytes (B, G, R, A).
pub fn build_dib_bytes(width: u32, height: u32, bgra_top_down: &[u8]) -> Vec<u8> {
    let stride = (width as usize) * 4;
    let img_size = stride * (height as usize);
    let mut out = Vec::with_capacity(40 + img_size);
    // BITMAPINFOHEADER (40 bytes)
    out.extend_from_slice(&40u32.to_le_bytes()); // biSize
    out.extend_from_slice(&(width as i32).to_le_bytes()); // biWidth
    out.extend_from_slice(&(height as i32).to_le_bytes()); // biHeight (+ = bottom-up)
    out.extend_from_slice(&1u16.to_le_bytes()); // biPlanes
    out.extend_from_slice(&32u16.to_le_bytes()); // biBitCount
    out.extend_from_slice(&0u32.to_le_bytes()); // biCompression = BI_RGB
    out.extend_from_slice(&(img_size as u32).to_le_bytes()); // biSizeImage
    out.extend_from_slice(&0i32.to_le_bytes()); // biXPelsPerMeter
    out.extend_from_slice(&0i32.to_le_bytes()); // biYPelsPerMeter
    out.extend_from_slice(&0u32.to_le_bytes()); // biClrUsed
    out.extend_from_slice(&0u32.to_le_bytes()); // biClrImportant

    for y in (0..height as usize).rev() {
        let start = y * stride;
        let end = (start + stride).min(bgra_top_down.len());
        if start < bgra_top_down.len() {
            out.extend_from_slice(&bgra_top_down[start..end]);
            if end - start < stride {
                out.resize(out.len() + (stride - (end - start)), 0);
            }
        } else {
            out.resize(out.len() + stride, 0);
        }
    }
    out
}

pub fn load_png_as_dib(path: &Path) -> Option<Vec<u8>> {
    let bytes = fs::read(path).ok()?;
    let img = image::load_from_memory(&bytes).ok()?.to_rgba8();
    let (w, h) = img.dimensions();
    let mut bgra = Vec::with_capacity((w * h * 4) as usize);
    for px in img.pixels() {
        bgra.push(px[2]);
        bgra.push(px[1]);
        bgra.push(px[0]);
        bgra.push(px[3]);
    }
    Some(build_dib_bytes(w, h, &bgra))
}
