use do_core::native::to_wide;
use once_cell::sync::Lazy;
use parking_lot::Mutex;
use std::collections::{HashMap, HashSet};
use std::sync::mpsc;
use std::sync::Arc;
use std::thread;
use windows::core::PCWSTR;
use windows::Win32::Foundation::SIZE;
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC, GetDIBits,
    GetObjectW, ReleaseDC, SelectObject, BITMAP, BITMAPINFO, BITMAPINFOHEADER, BI_RGB,
    DIB_RGB_COLORS, HBITMAP,
};
use windows::Win32::Storage::FileSystem::{FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
use windows::Win32::UI::Shell::{
    IShellItemImageFactory, SHCreateItemFromParsingName, SHCreateItemInKnownFolder, SHGetFileInfoW,
    KF_FLAG_DEFAULT, SHFILEINFOW, SHGFI_ICON, SHGFI_LARGEICON, SHGFI_USEFILEATTRIBUTES,
    SIIGBF_BIGGERSIZEOK, SIIGBF_ICONONLY,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DestroyIcon, DrawIconEx, GetIconInfo, DI_NORMAL, HICON, ICONINFO,
};

#[derive(Debug, Clone)]
pub struct CachedIcon {
    pub width: u32,
    pub height: u32,
    /// Premultiplied top-down BGRA32 pixels
    pub bgra: Vec<u8>,
}

static ICON_CACHE: Lazy<Mutex<HashMap<String, Arc<CachedIcon>>>> =
    Lazy::new(|| Mutex::new(HashMap::new()));
static IN_FLIGHT: Lazy<Mutex<HashSet<String>>> = Lazy::new(|| Mutex::new(HashSet::new()));

type StaJob = Box<dyn FnOnce() + Send + 'static>;

static STA_QUEUE: Lazy<mpsc::Sender<StaJob>> = Lazy::new(|| {
    let (tx, rx) = mpsc::channel::<StaJob>();
    let rx = Arc::new(Mutex::new(rx));
    for i in 0..2 {
        let rx_c = rx.clone();
        let _ = thread::Builder::new()
            .name(format!("IconShellSta#{}", i))
            .spawn(move || unsafe {
                let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
                loop {
                    let job = {
                        let guard = rx_c.lock();
                        guard.recv().ok()
                    };
                    match job {
                        Some(f) => f(),
                        None => break,
                    }
                }
            });
    }
    tx
});

fn cache_key(path: &str, is_dir: bool) -> String {
    format!("{}:{}", if is_dir { "d" } else { "f" }, path.to_ascii_lowercase())
}

pub fn try_cached(path: &str, is_dir: bool) -> Option<Arc<CachedIcon>> {
    ICON_CACHE.lock().get(&cache_key(path, is_dir)).cloned()
}

pub fn request_async<F>(path: String, is_dir: bool, on_ready: F)
where
    F: FnOnce(Arc<CachedIcon>) + Send + 'static,
{
    let key = cache_key(&path, is_dir);
    if let Some(hit) = ICON_CACHE.lock().get(&key).cloned() {
        on_ready(hit);
        return;
    }
    {
        let mut inflight = IN_FLIGHT.lock();
        if !inflight.insert(key.clone()) {
            return;
        }
    }
    let _ = STA_QUEUE.send(Box::new(move || {
        let icon = extract_3tier(&path, is_dir);
        IN_FLIGHT.lock().remove(&key);
        if let Some(ic) = icon {
            let arc = Arc::new(ic);
            ICON_CACHE.lock().insert(key, arc.clone());
            on_ready(arc);
        }
    }));
}

pub fn extract_sync(path: &str, is_dir: bool) -> Option<Arc<CachedIcon>> {
    let key = cache_key(path, is_dir);
    if let Some(hit) = ICON_CACHE.lock().get(&key).cloned() {
        return Some(hit);
    }
    let (tx, rx) = mpsc::channel();
    let p = path.to_string();
    let _ = STA_QUEUE.send(Box::new(move || {
        let _ = tx.send(extract_3tier(&p, is_dir));
    }));
    let icon = rx.recv().ok().flatten()?;
    let arc = Arc::new(icon);
    ICON_CACHE.lock().insert(key, arc.clone());
    Some(arc)
}

fn extract_3tier(path: &str, is_dir: bool) -> Option<CachedIcon> {
    // Built-in virtual Windows Shell entries (`da-sys://...`): resolve via native KnownFolder COM API.
    if let Some(folder_id) = do_core::desktop_model::virtual_shell_icon_folder_id(path) {
        if let Some(ic) =
            extract_known_folder_image_factory(folder_id, 48).filter(|i| !is_blank(&i.bgra))
        {
            return Some(ic);
        }
    }
    // L2 first for sharper 48x48 icons on modern Windows
    if let Some(ic) = extract_shell_image_factory(path, 48).filter(|i| !is_blank(&i.bgra)) {
        return Some(ic);
    }
    // L1: SHGetFileInfoW direct
    if let Some(ic) = extract_shgetfileinfo(path, is_dir, false).filter(|i| !is_blank(&i.bgra)) {
        return Some(ic);
    }
    // L3: SHGetFileInfoW by file attributes/extension fallback
    extract_shgetfileinfo(path, is_dir, true).filter(|i| !is_blank(&i.bgra))
}

fn extract_known_folder_image_factory(
    folder_id: &windows::core::GUID,
    size: i32,
) -> Option<CachedIcon> {
    unsafe {
        let factory: IShellItemImageFactory =
            SHCreateItemInKnownFolder(folder_id, KF_FLAG_DEFAULT, PCWSTR::null()).ok()?;
        let hbmp = factory
            .GetImage(SIZE { cx: size, cy: size }, SIIGBF_ICONONLY | SIIGBF_BIGGERSIZEOK)
            .ok()?;
        let res = hbitmap_to_bgra(hbmp);
        let _ = DeleteObject(hbmp);
        res
    }
}

fn extract_shell_image_factory(path: &str, size: i32) -> Option<CachedIcon> {
    unsafe {
        let wide = to_wide(path);
        let factory: IShellItemImageFactory =
            SHCreateItemFromParsingName(PCWSTR(wide.as_ptr()), None).ok()?;
        let hbmp = factory
            .GetImage(SIZE { cx: size, cy: size }, SIIGBF_ICONONLY | SIIGBF_BIGGERSIZEOK)
            .ok()?;
        let res = hbitmap_to_bgra(hbmp);
        let _ = DeleteObject(hbmp);
        res
    }
}

fn extract_shgetfileinfo(path: &str, is_dir: bool, use_attrs: bool) -> Option<CachedIcon> {
    unsafe {
        let wide = to_wide(path);
        let mut sfi = SHFILEINFOW::default();
        let mut flags = SHGFI_ICON | SHGFI_LARGEICON;
        if use_attrs {
            flags |= SHGFI_USEFILEATTRIBUTES;
        }
        let attrs = if is_dir {
            FILE_ATTRIBUTE_DIRECTORY.0
        } else {
            FILE_ATTRIBUTE_NORMAL.0
        };
        let r = SHGetFileInfoW(
            PCWSTR(wide.as_ptr()),
            windows::Win32::Storage::FileSystem::FILE_FLAGS_AND_ATTRIBUTES(attrs),
            Some(&mut sfi),
            std::mem::size_of::<SHFILEINFOW>() as u32,
            flags,
        );
        if r == 0 || sfi.hIcon.is_invalid() {
            return None;
        }
        let res = hicon_to_bgra(sfi.hIcon);
        let _ = DestroyIcon(sfi.hIcon);
        res
    }
}

unsafe fn hicon_to_bgra(hicon: HICON) -> Option<CachedIcon> {
    let mut ii = ICONINFO::default();
    let mut w = 32i32;
    let mut h = 32i32;
    if GetIconInfo(hicon, &mut ii).is_ok() {
        if !ii.hbmColor.is_invalid() {
            let mut bm = BITMAP::default();
            if GetObjectW(
                ii.hbmColor,
                std::mem::size_of::<BITMAP>() as i32,
                Some(&mut bm as *mut _ as *mut _),
            ) > 0
            {
                w = bm.bmWidth.max(16);
                h = bm.bmHeight.abs().max(16);
            }
            let _ = DeleteObject(ii.hbmColor);
        }
        if !ii.hbmMask.is_invalid() {
            let _ = DeleteObject(ii.hbmMask);
        }
    }

    let screen_dc = GetDC(windows::Win32::Foundation::HWND::default());
    let mem_dc = CreateCompatibleDC(screen_dc);
    let hbmp = CreateCompatibleBitmap(screen_dc, w, h);
    let old = SelectObject(mem_dc, hbmp);

    // Draw icon onto transparent 32bpp DIB
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits_ptr: *mut core::ffi::c_void = std::ptr::null_mut();
    let dib = windows::Win32::Graphics::Gdi::CreateDIBSection(
        mem_dc,
        &bmi,
        DIB_RGB_COLORS,
        &mut bits_ptr,
        None,
        0,
    );
    let result = if let Ok(hdib) = dib {
        let prev = SelectObject(mem_dc, hdib);
        let len = (w as usize) * (h as usize) * 4;
        std::ptr::write_bytes(bits_ptr as *mut u8, 0, len);
        let _ = DrawIconEx(mem_dc, 0, 0, hicon, w, h, 0, None, DI_NORMAL);
        let mut bgra = std::slice::from_raw_parts(bits_ptr as *const u8, len).to_vec();
        fix_alpha_and_premultiply(&mut bgra);
        SelectObject(mem_dc, prev);
        let _ = DeleteObject(hdib);
        Some(CachedIcon {
            width: w as u32,
            height: h as u32,
            bgra,
        })
    } else {
        None
    };

    SelectObject(mem_dc, old);
    let _ = DeleteObject(hbmp);
    let _ = DeleteDC(mem_dc);
    ReleaseDC(windows::Win32::Foundation::HWND::default(), screen_dc);
    result
}

unsafe fn hbitmap_to_bgra(hbmp: HBITMAP) -> Option<CachedIcon> {
    let mut bm = BITMAP::default();
    if GetObjectW(
        hbmp,
        std::mem::size_of::<BITMAP>() as i32,
        Some(&mut bm as *mut _ as *mut _),
    ) == 0
    {
        return None;
    }
    let w = bm.bmWidth;
    let h = bm.bmHeight.abs();
    if w <= 0 || h <= 0 {
        return None;
    }
    let screen_dc = GetDC(windows::Win32::Foundation::HWND::default());
    let mut bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bgra = vec![0u8; (w as usize) * (h as usize) * 4];
    GetDIBits(
        screen_dc,
        hbmp,
        0,
        h as u32,
        Some(bgra.as_mut_ptr() as *mut _),
        &mut bmi,
        DIB_RGB_COLORS,
    );
    ReleaseDC(windows::Win32::Foundation::HWND::default(), screen_dc);
    fix_alpha_and_premultiply(&mut bgra);
    Some(CachedIcon {
        width: w as u32,
        height: h as u32,
        bgra,
    })
}

fn fix_alpha_and_premultiply(bgra: &mut [u8]) {
    let has_alpha = bgra.chunks_exact(4).any(|p| p[3] != 0);
    if !has_alpha {
        for p in bgra.chunks_exact_mut(4) {
            if p[0] != 0 || p[1] != 0 || p[2] != 0 {
                p[3] = 255;
            }
        }
    } else {
        // Premultiply for Direct2D `D2D1_ALPHA_MODE_PREMULTIPLIED`
        for p in bgra.chunks_exact_mut(4) {
            let a = p[3] as u16;
            if a < 255 {
                p[0] = ((p[0] as u16 * a) / 255) as u8;
                p[1] = ((p[1] as u16 * a) / 255) as u8;
                p[2] = ((p[2] as u16 * a) / 255) as u8;
            }
        }
    }
}

fn is_blank(bgra: &[u8]) -> bool {
    bgra.chunks_exact(4).all(|p| p[3] <= 8)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system_shortcuts_extract_non_blank_icons() {
        let items = do_core::desktop_model::system_shortcut_items();
        assert_eq!(items.len(), 8);
        for item in &items {
            let ic = extract_sync(&item.path, item.is_dir)
                .unwrap_or_else(|| panic!("missing icon for {} ({})", item.display_name, item.path));
            assert!(ic.width >= 16 && ic.height >= 16);
            assert!(!is_blank(&ic.bgra), "blank icon for {}", item.display_name);
        }
    }
}
