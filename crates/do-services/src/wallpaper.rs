use anyhow::{bail, Result};
use chrono::{Datelike, Duration, Local, NaiveDate};
use do_core::app_info;
use do_core::config::{WallpaperCfg, WallpaperDay};
use do_core::native::to_wide;
use once_cell::sync::Lazy;
use parking_lot::Mutex;
use rand::Rng;
use regex::Regex;
use std::collections::HashMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration as StdDuration, SystemTime};
use windows::core::PCWSTR;
use windows::Win32::System::Registry::{
    RegCloseKey, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER,
    KEY_READ, KEY_WRITE, REG_BINARY, REG_SZ, REG_VALUE_TYPE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetSystemMetrics, SystemParametersInfoW, SM_CXSCREEN, SM_CYSCREEN, SPIF_SENDCHANGE,
    SPIF_UPDATEINIFILE, SPI_GETDESKWALLPAPER, SPI_SETDESKWALLPAPER,
};

pub static DRY_RUN: AtomicBool = AtomicBool::new(false);
static WORKER_BUSY: AtomicBool = AtomicBool::new(false);
static PROGRESS_TEXT: Lazy<Mutex<String>> = Lazy::new(|| Mutex::new(String::new()));

pub fn is_busy() -> bool {
    WORKER_BUSY.load(Ordering::Relaxed)
}

pub fn progress_text() -> String {
    PROGRESS_TEXT.lock().clone()
}

pub fn default_dir() -> PathBuf {
    app_info::data_dir().join("wallpapers")
}

pub fn resolve_dir(cfg: &WallpaperCfg) -> PathBuf {
    let raw = cfg.dir.trim().trim_matches('"').trim();
    if raw.is_empty() {
        default_dir()
    } else {
        PathBuf::from(raw)
    }
}

pub fn resolved_resolution(cfg: &WallpaperCfg) -> &'static str {
    match cfg.resolution.to_ascii_lowercase().as_str() {
        "4k" => "4k",
        "1080p" => "1080p",
        _ => unsafe {
            let w = GetSystemMetrics(SM_CXSCREEN);
            let h = GetSystemMetrics(SM_CYSCREEN);
            if w >= 3200 || h >= 1800 {
                "4k"
            } else {
                "1080p"
            }
        },
    }
}

pub fn can_switch(cfg: &WallpaperCfg) -> bool {
    cfg.enabled && !cfg.pinned && !cfg.days.is_empty()
}

pub fn should_roll_today(cfg: &WallpaperCfg) -> bool {
    if !cfg.enabled || cfg.pinned {
        return false;
    }
    let today = Local::now().format("%Y-%m-%d").to_string();
    cfg.current != today
}

pub fn reindex(cfg: &mut WallpaperCfg) {
    let root = resolve_dir(cfg);
    let mut existing: HashMap<String, WallpaperDay> = cfg
        .days
        .drain(..)
        .map(|d| (d.date.clone(), d))
        .collect();
    let mut found: Vec<WallpaperDay> = Vec::new();
    if let Ok(rd) = fs::read_dir(&root) {
        for ent in rd.flatten() {
            let mp = ent.path();
            if !mp.is_dir() {
                continue;
            }
            let Some(month_name) = mp.file_name().and_then(|s| s.to_str()) else {
                continue;
            };
            if let Ok(mrd) = fs::read_dir(&mp) {
                for fent in mrd.flatten() {
                    let fp = fent.path();
                    if !fp.is_file() {
                        continue;
                    }
                    let Some(stem) = fp.file_stem().and_then(|s| s.to_str()) else {
                        continue;
                    };
                    if fp.extension().and_then(|e| e.to_str()).map(|s| !s.eq_ignore_ascii_case("jpg")).unwrap_or(true) {
                        continue;
                    }
                    let rel = format!("{}/{}.jpg", month_name, stem);
                    let mut day = existing.remove(stem).unwrap_or(WallpaperDay {
                        date: stem.to_string(),
                        file: rel.clone(),
                        w: 0,
                        h: 0,
                        title: String::new(),
                    });
                    day.file = rel;
                    if day.w == 0 || day.h == 0 {
                        if let Ok((w, h)) = image::image_dimensions(&fp) {
                            day.w = w as i32;
                            day.h = h as i32;
                        }
                    }
                    found.push(day);
                }
            }
        }
    }
    found.sort_by(|a, b| b.date.cmp(&a.date));
    found.truncate(800);
    cfg.days = found;
}

pub fn download_day(root: &Path, date: NaiveDate, res: &str) -> Result<WallpaperDay> {
    let ym = date.format("%Y-%m").to_string();
    let date_str = date.format("%Y-%m-%d").to_string();
    let rel = format!("{}/{}.jpg", ym, date_str);
    let dest = root.join(&ym).join(format!("{}.jpg", date_str));

    if dest.is_file() && fs::metadata(&dest).map(|m| m.len() >= 20_480).unwrap_or(false) {
        let (w, h) = image::image_dimensions(&dest).unwrap_or((1920, 1080));
        return Ok(WallpaperDay {
            date: date_str,
            file: rel,
            w: w as i32,
            h: h as i32,
            title: String::new(),
        });
    }

    let page_url = format!(
        "https://bing.wdbyte.com/zh-cn/day/{:04}{:02}/{:02}.html",
        date.year(),
        date.month(),
        date.day()
    );
    let agent = crate::net::build_agent_with_ua(
        8,
        45,
        "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/126.0.0.0 Safari/537.36",
    );

    let html = agent.get(&page_url).timeout(StdDuration::from_secs(12)).call()?.into_string()?;
    let id_re = Regex::new(r#"cn\.bing\.com/th\?id=([A-Za-z0-9_.\-]+)"#).unwrap();
    let id = id_re
        .captures(&html)
        .map(|c| c[1].to_string())
        .ok_or_else(|| anyhow::anyhow!("未能从页面提取必应壁纸 ID"))?;
    let title_re = Regex::new(r#"<title>(.*?)\|"#,).unwrap();
    let title = title_re
        .captures(&html)
        .map(|c| c[1].trim().to_string())
        .unwrap_or_default();

    let img_url = if res == "4k" {
        format!("https://cn.bing.com/th?id={}&w=3840&h=2160&rs=1&c=4", id)
    } else {
        format!("https://cn.bing.com/th?id={}&pid=hp&w=1920", id)
    };

    let resp = agent.get(&img_url).call()?;
    let mut bytes = Vec::new();
    resp.into_reader().take(25 * 1024 * 1024).read_to_end(&mut bytes)?;
    if bytes.len() < 20_480 || bytes.len() < 3 || &bytes[0..3] != b"\xFF\xD8\xFF" {
        bail!("下载的图片不是有效 JPEG 或体积过小");
    }

    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)?;
    }
    let part = PathBuf::from(format!("{}.part", dest.display()));
    fs::write(&part, &bytes)?;
    if dest.exists() {
        let _ = fs::remove_file(&dest);
    }
    fs::rename(&part, &dest)?;

    let (w, h) = image::image_dimensions(&dest).unwrap_or((1920, 1080));
    Ok(WallpaperDay {
        date: date_str,
        file: rel,
        w: w as i32,
        h: h as i32,
        title,
    })
}

pub fn prune_old(root: &Path, keep_months: i32) -> usize {
    let keep = keep_months.clamp(1, 60) as i32;
    let today = Local::now().date_naive();
    let cur_total = today.year() * 12 + (today.month() as i32 - 1);
    let cutoff = cur_total - keep;
    let mut removed = 0usize;

    if let Ok(rd) = fs::read_dir(root) {
        for ent in rd.flatten() {
            let p = ent.path();
            if !p.is_dir() {
                continue;
            }
            let Some(name) = p.file_name().and_then(|s| s.to_str()) else {
                continue;
            };
            let parts: Vec<&str> = name.split('-').collect();
            if parts.len() == 2 {
                if let (Ok(y), Ok(m)) = (parts[0].parse::<i32>(), parts[1].parse::<i32>()) {
                    if (1..=12).contains(&m) && (y * 12 + (m - 1)) < cutoff {
                        if fs::remove_dir_all(&p).is_ok() {
                            removed += 1;
                        }
                    }
                }
            }
        }
    }
    removed
}

pub fn fetch_batch(cfg: &mut WallpaperCfg, days: i32, manual: bool) -> (usize, usize) {
    if DRY_RUN.load(Ordering::Relaxed) {
        return (0, 0);
    }
    if WORKER_BUSY.swap(true, Ordering::SeqCst) {
        return (0, 0);
    }
    let root = resolve_dir(cfg);
    let res = resolved_resolution(cfg);
    let today = Local::now().date_naive();
    let total = days.clamp(1, 60);
    let gap = if manual { 400 } else { 1200 };
    let mut ok_count = 0usize;
    let mut fail_count = 0usize;

    for i in 0..total {
        let d = today - Duration::days(i as i64);
        *PROGRESS_TEXT.lock() = format!("正在同步壁纸 {}/{}（{}）…", i + 1, total, d.format("%Y-%m-%d"));
        match download_day(&root, d, res) {
            Ok(day) => {
                if let Some(pos) = cfg.days.iter().position(|x| x.date == day.date) {
                    if day.title.is_empty() && !cfg.days[pos].title.is_empty() {
                        let old_title = cfg.days[pos].title.clone();
                        cfg.days[pos] = day;
                        cfg.days[pos].title = old_title;
                    } else {
                        cfg.days[pos] = day;
                    }
                } else {
                    cfg.days.push(day);
                }
                ok_count += 1;
            }
            Err(_) => {
                fail_count += 1;
            }
        }
        if i + 1 < total {
            thread::sleep(StdDuration::from_millis(gap));
        }
    }
    cfg.days.sort_by(|a, b| b.date.cmp(&a.date));
    cfg.days.truncate(800);
    let _ = prune_old(&root, cfg.keep_months);
    cfg.last_check = Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
    cfg.last_result = format!("成功 {} 张，失败 {} 张", ok_count, fail_count);
    *PROGRESS_TEXT.lock() = String::new();
    WORKER_BUSY.store(false, Ordering::SeqCst);
    (ok_count, fail_count)
}

pub fn pick_step(cfg: &WallpaperCfg, delta: i32) -> Option<WallpaperDay> {
    if cfg.days.is_empty() {
        return None;
    }
    let idx = cfg
        .days
        .iter()
        .position(|d| d.date == cfg.current)
        .unwrap_or(0) as i32;
    let n = cfg.days.len() as i32;
    let next = (idx + delta).rem_euclid(n) as usize;
    Some(cfg.days[next].clone())
}

pub fn pick_random(cfg: &WallpaperCfg) -> Option<WallpaperDay> {
    if cfg.days.is_empty() {
        return None;
    }
    if cfg.days.len() == 1 {
        return Some(cfg.days[0].clone());
    }
    let mut rng = rand::thread_rng();
    for _ in 0..8 {
        let cand = &cfg.days[rng.gen_range(0..cfg.days.len())];
        if cand.date != cfg.current {
            return Some(cand.clone());
        }
    }
    Some(cfg.days[0].clone())
}

pub fn apply_wallpaper_path(path: &Path) -> Result<()> {
    if DRY_RUN.load(Ordering::Relaxed) {
        return Ok(());
    }
    if !path.is_file() {
        bail!("壁纸文件不存在: {}", path.display());
    }
    let full = path.to_string_lossy().replace('/', "\\");
    if let Some(cur) = current_desktop_wallpaper() {
        if cur.eq_ignore_ascii_case(&full) {
            return Ok(());
        }
    }
    unsafe {
        // Set WallpaperStyle = "10" (Fill), TileWallpaper = "0"
        let subkey = to_wide("Control Panel\\Desktop");
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            0,
            KEY_WRITE,
            &mut hkey,
        )
        .is_ok()
        {
            let set_sz = |name: &str, val: &str| {
                let n = to_wide(name);
                let v = to_wide(val);
                let bytes = std::slice::from_raw_parts(v.as_ptr() as *const u8, v.len() * 2);
                let _ = RegSetValueExW(hkey, PCWSTR(n.as_ptr()), 0, REG_SZ, Some(bytes));
            };
            set_sz("WallpaperStyle", "10");
            set_sz("TileWallpaper", "0");
            let _ = RegCloseKey(hkey);
        }

        let wide = to_wide(&full);
        SystemParametersInfoW(
            SPI_SETDESKWALLPAPER,
            0,
            Some(wide.as_ptr() as *mut _),
            SPIF_UPDATEINIFILE | SPIF_SENDCHANGE,
        )?;
    }
    Ok(())
}

// =========================================================================
// WallpaperService (Current Wallpaper Path + Region Rec.709 Luma Sampler)
// =========================================================================

pub fn current_desktop_wallpaper() -> Option<String> {
    unsafe {
        let mut buf = [0u16; 520];
        if SystemParametersInfoW(
            SPI_GETDESKWALLPAPER,
            buf.len() as u32,
            Some(buf.as_mut_ptr() as *mut _),
            Default::default(),
        )
        .is_ok()
        {
            let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
            let s = String::from_utf16_lossy(&buf[..end]).trim().to_string();
            if !s.is_empty() && Path::new(&s).is_file() {
                return Some(s);
            }
        }
    }
    // Fallback: TranscodedImageCache
    if let Some(p) = read_transcoded_image_cache() {
        if Path::new(&p).is_file() {
            return Some(p);
        }
    }
    // Fallback: HKCU\Control Panel\Desktop\Wallpaper
    for (sub, val) in [
        ("Control Panel\\Desktop", "WallPaper"),
        ("Control Panel\\Desktop", "Wallpaper"),
    ] {
        if let Some(s) = reg_read_sz(sub, val) {
            if Path::new(&s).is_file() {
                return Some(s);
            }
        }
    }
    // Fallback: Windows active cached TranscodedWallpaper (always present even if source was moved)
    if let Ok(appdata) = std::env::var("APPDATA") {
        let tc = Path::new(&appdata)
            .join("Microsoft")
            .join("Windows")
            .join("Themes")
            .join("TranscodedWallpaper");
        if tc.is_file() {
            return Some(tc.to_string_lossy().into_owned());
        }
    }
    None
}

fn reg_read_sz(subkey: &str, val_name: &str) -> Option<String> {
    unsafe {
        let sk = to_wide(subkey);
        let vn = to_wide(val_name);
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(HKEY_CURRENT_USER, PCWSTR(sk.as_ptr()), 0, KEY_READ, &mut hkey).is_err() {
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

fn read_transcoded_image_cache() -> Option<String> {
    unsafe {
        let sk = to_wide("Control Panel\\Desktop");
        let vn = to_wide("TranscodedImageCache");
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(HKEY_CURRENT_USER, PCWSTR(sk.as_ptr()), 0, KEY_READ, &mut hkey).is_err() {
            return None;
        }
        let mut size = 0u32;
        let mut kind = REG_VALUE_TYPE::default();
        if RegQueryValueExW(hkey, PCWSTR(vn.as_ptr()), None, Some(&mut kind), None, Some(&mut size)).is_err()
            || kind != REG_BINARY
            || size < 32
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
        for off in [24usize, 8, 0] {
            if off >= raw.len() {
                continue;
            }
            let u16s: Vec<u16> = raw[off..]
                .chunks_exact(2)
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .take_while(|&w| w != 0)
                .collect();
            let s = String::from_utf16_lossy(&u16s);
            if s.len() >= 4 && s.chars().nth(1) == Some(':') {
                return Some(s);
            }
        }
        None
    }
}

struct CachedWallpaperImg {
    path: String,
    mtime: Option<SystemTime>,
    width: u32,
    height: u32,
    rgb: Vec<u8>,
}

static LUMA_CACHE: Lazy<Mutex<Option<CachedWallpaperImg>>> = Lazy::new(|| Mutex::new(None));

/// Sample average Rec.709 luminance in `[0.0, 1.0]` over normalized screen rect `(rx, ry, rw, rh)`.
/// Returns `-1.0` if wallpaper cannot be read.
pub fn region_luma(rx: f64, ry: f64, rw: f64, rh: f64) -> f64 {
    let Some(path) = current_desktop_wallpaper() else {
        return -1.0;
    };
    let mtime = fs::metadata(&path).and_then(|m| m.modified()).ok();
    let mut cache = LUMA_CACHE.lock();
    let need_reload = match cache.as_ref() {
        Some(c) => !c.path.eq_ignore_ascii_case(&path) || c.mtime != mtime,
        None => true,
    };
    if need_reload {
        let decoded = image::ImageReader::open(&path)
            .ok()
            .and_then(|r| r.with_guessed_format().ok())
            .and_then(|r| r.decode().ok());
        match decoded {
            Some(img) => {
                // Downscale once for fast, low-RAM luma sampling
                let thumb = img.thumbnail(320, 180).to_rgb8();
                let (w, h) = thumb.dimensions();
                *cache = Some(CachedWallpaperImg {
                    path,
                    mtime,
                    width: w,
                    height: h,
                    rgb: thumb.into_raw(),
                });
            }
            None => return -1.0,
        }
    }
    let Some(ref img) = *cache else {
        return -1.0;
    };
    if img.width == 0 || img.height == 0 {
        return -1.0;
    }

    let x0 = (rx.clamp(0.0, 1.0) * (img.width as f64)).floor() as u32;
    let y0 = (ry.clamp(0.0, 1.0) * (img.height as f64)).floor() as u32;
    let x1 = ((rx + rw).clamp(0.0, 1.0) * (img.width as f64)).ceil() as u32;
    let y1 = ((ry + rh).clamp(0.0, 1.0) * (img.height as f64)).ceil() as u32;
    let x1 = x1.max(x0 + 1).min(img.width);
    let y1 = y1.max(y0 + 1).min(img.height);

    let sx = ((x1 - x0) / 8).max(1);
    let sy = ((y1 - y0) / 8).max(1);
    let mut sum = 0.0f64;
    let mut cnt = 0u32;
    let mut y = y0;
    while y < y1 {
        let mut x = x0;
        while x < x1 {
            let idx = ((y * img.width + x) * 3) as usize;
            let r = img.rgb[idx] as f64;
            let g = img.rgb[idx + 1] as f64;
            let b = img.rgb[idx + 2] as f64;
            sum += (0.2126 * r + 0.7152 * g + 0.0722 * b) / 255.0;
            cnt += 1;
            x += sx;
        }
        y += sy;
    }
    if cnt == 0 {
        -1.0
    } else {
        sum / (cnt as f64)
    }
}
