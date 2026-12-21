use crate::clipboard_store;
use crate::config::ScreenshotCfg;
use anyhow::{bail, Result};
use chrono::{DateTime, Local};
use image::{ImageBuffer, Rgba, RgbaImage};
use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;
use windows::core::{Interface, HSTRING, PCWSTR};
use windows::Globalization::Language;
use windows::Graphics::Imaging::{BitmapAlphaMode, BitmapPixelFormat, SoftwareBitmap};
use windows::Media::Ocr::OcrEngine;
use windows::Storage::Streams::DataWriter;
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Texture2D, D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT,
    D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_READ, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC,
    D3D11_USAGE_STAGING,
};
use windows::Win32::Graphics::Dxgi::{IDXGIDevice, IDXGIOutput1, IDXGIResource};
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC, GetDIBits,
    ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, SRCCOPY,
};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{
    DrawIconEx, GetCursorInfo, GetSystemMetrics, CURSORINFO, CURSOR_SHOWING, DI_NORMAL,
    SM_CXSCREEN, SM_CXVIRTUALSCREEN, SM_CYSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN,
    SM_YVIRTUALSCREEN, SW_SHOWNORMAL,
};

pub const LANGUAGE_SETTINGS_URI: &str = "ms-settings:regionlanguage";
const CF_DIB: u32 = 8;
const CF_UNICODETEXT: u32 = 13;

#[derive(Debug, Clone, Copy)]
pub struct VirtualBounds {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

pub fn virtual_bounds() -> VirtualBounds {
    unsafe {
        let mut x = GetSystemMetrics(SM_XVIRTUALSCREEN);
        let mut y = GetSystemMetrics(SM_YVIRTUALSCREEN);
        let mut w = GetSystemMetrics(SM_CXVIRTUALSCREEN);
        let mut h = GetSystemMetrics(SM_CYVIRTUALSCREEN);
        if w <= 0 || h <= 0 {
            x = 0;
            y = 0;
            w = GetSystemMetrics(SM_CXSCREEN).max(1920);
            h = GetSystemMetrics(SM_CYSCREEN).max(1080);
        }
        VirtualBounds {
            x,
            y,
            width: w,
            height: h,
        }
    }
}

#[derive(Debug, Clone)]
pub struct CapturedScreen {
    pub bounds: VirtualBounds,
    pub width: u32,
    pub height: u32,
    /// Top-down BGRA32 pixels (`width * height * 4`)
    pub bgra: Vec<u8>,
}

impl CapturedScreen {
    pub fn to_rgba_image(&self) -> RgbaImage {
        let mut img = ImageBuffer::new(self.width, self.height);
        for y in 0..self.height {
            for x in 0..self.width {
                let idx = ((y * self.width + x) * 4) as usize;
                let b = self.bgra[idx];
                let g = self.bgra[idx + 1];
                let r = self.bgra[idx + 2];
                img.put_pixel(x, y, Rgba([r, g, b, 255]));
            }
        }
        img
    }

    pub fn crop_bgra(&self, x: u32, y: u32, w: u32, h: u32) -> Vec<u8> {
        let x0 = x.min(self.width);
        let y0 = y.min(self.height);
        let w = w.min(self.width - x0);
        let h = h.min(self.height - y0);
        let mut out = vec![0u8; (w * h * 4) as usize];
        let src_stride = (self.width * 4) as usize;
        let dst_stride = (w * 4) as usize;
        for row in 0..h as usize {
            let s = (y0 as usize + row) * src_stride + (x0 as usize) * 4;
            let d = row * dst_stride;
            out[d..d + dst_stride].copy_from_slice(&self.bgra[s..s + dst_stride]);
        }
        out
    }
}

pub fn capture_screen(include_cursor: bool) -> Result<CapturedScreen> {
    if crate::native::is_foreground_fullscreen() {
        if let Ok(dxgi) = capture_screen_dxgi() {
            return Ok(dxgi);
        }
    }
    let b = virtual_bounds();
    if b.width <= 0 || b.height <= 0 {
        bail!("无效的虚拟屏幕尺寸");
    }
    unsafe {
        let screen_dc = GetDC(HWND::default());
        if screen_dc.is_invalid() {
            bail!("GetDC 失败");
        }
        let mem_dc = CreateCompatibleDC(screen_dc);
        let hbmp = CreateCompatibleBitmap(screen_dc, b.width, b.height);
        let old = SelectObject(mem_dc, hbmp);
        let _ = BitBlt(mem_dc, 0, 0, b.width, b.height, screen_dc, b.x, b.y, SRCCOPY);

        if include_cursor {
            let mut ci = CURSORINFO {
                cbSize: std::mem::size_of::<CURSORINFO>() as u32,
                ..Default::default()
            };
            if GetCursorInfo(&mut ci).is_ok()
                && (ci.flags.0 & CURSOR_SHOWING.0) != 0
                && !ci.hCursor.is_invalid()
            {
                let cx = ci.ptScreenPos.x - b.x;
                let cy = ci.ptScreenPos.y - b.y;
                if cx >= -64 && cx <= b.width + 64 && cy >= -64 && cy <= b.height + 64 {
                    let _ = DrawIconEx(mem_dc, cx, cy, ci.hCursor, 0, 0, 0, None, DI_NORMAL);
                }
            }
        }

        let mut bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: b.width,
                biHeight: -b.height, // top-down
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bgra = vec![0u8; (b.width as usize) * (b.height as usize) * 4];
        GetDIBits(
            mem_dc,
            hbmp,
            0,
            b.height as u32,
            Some(bgra.as_mut_ptr() as *mut _),
            &mut bmi,
            DIB_RGB_COLORS,
        );
        // Ensure opaque alpha
        for chunk in bgra.chunks_exact_mut(4) {
            chunk[3] = 255;
        }

        SelectObject(mem_dc, old);
        let _ = DeleteObject(hbmp);
        let _ = DeleteDC(mem_dc);
        ReleaseDC(HWND::default(), screen_dc);

        Ok(CapturedScreen {
            bounds: b,
            width: b.width as u32,
            height: b.height as u32,
            bgra,
        })
    }
}

/// Captures the primary display via DXGI Desktop Duplication, which succeeds
/// even for DX12 / UE5 exclusive-fullscreen games where GDI `BitBlt` returns black.
fn capture_screen_dxgi() -> Result<CapturedScreen> {
    unsafe {
        let mut device = None;
        let mut ctx = None;
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            None,
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut ctx),
        )?;
        let device = device.ok_or_else(|| anyhow::anyhow!("D3D11CreateDevice returned None"))?;
        let ctx = ctx.ok_or_else(|| anyhow::anyhow!("D3D11 context returned None"))?;
        let dxgi_dev: IDXGIDevice = device.cast()?;
        let adapter = dxgi_dev.GetAdapter()?;
        let output = adapter.EnumOutputs(0)?;
        let out_desc = output.GetDesc()?;
        let mr = out_desc.DesktopCoordinates;
        let out1: IDXGIOutput1 = output.cast()?;
        let dup = out1.DuplicateOutput(&device)?;

        let mut frame_res: Option<IDXGIResource> = None;
        let mut acquired = false;
        for _ in 0..5 {
            let mut info = Default::default();
            match dup.AcquireNextFrame(80, &mut info, &mut frame_res) {
                Ok(()) => {
                    if info.LastPresentTime != 0 {
                        acquired = true;
                        break;
                    }
                    let _ = dup.ReleaseFrame();
                    frame_res = None;
                }
                Err(_) => {
                    thread::sleep(Duration::from_millis(25));
                }
            }
        }
        if !acquired {
            bail!("DXGI AcquireNextFrame timeout");
        }
        let tex: ID3D11Texture2D = frame_res
            .ok_or_else(|| anyhow::anyhow!("missing DXGI frame resource"))?
            .cast()?;
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        tex.GetDesc(&mut desc);
        desc.Usage = D3D11_USAGE_STAGING;
        desc.BindFlags = 0;
        desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
        desc.MiscFlags = 0;

        let mut staging: Option<ID3D11Texture2D> = None;
        device.CreateTexture2D(&desc, None, Some(&mut staging))?;
        let staging = staging.ok_or_else(|| anyhow::anyhow!("CreateTexture2D staging None"))?;
        ctx.CopyResource(&staging, &tex);
        let _ = dup.ReleaseFrame();

        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        ctx.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
        let w = desc.Width as usize;
        let h = desc.Height as usize;
        let row_bytes = w * 4;
        let pitch = mapped.RowPitch as usize;
        let src_ptr = mapped.pData as *const u8;
        let mut bgra = vec![0u8; row_bytes * h];
        for r in 0..h {
            let src_row = std::slice::from_raw_parts(src_ptr.add(r * pitch), row_bytes);
            let dst_row = &mut bgra[r * row_bytes..(r + 1) * row_bytes];
            dst_row.copy_from_slice(src_row);
            for px in dst_row.chunks_exact_mut(4) {
                px[3] = 255;
            }
        }
        ctx.Unmap(&staging, 0);

        Ok(CapturedScreen {
            bounds: VirtualBounds {
                x: mr.left,
                y: mr.top,
                width: w as i32,
                height: h as i32,
            },
            width: w as u32,
            height: h as u32,
            bgra,
        })
    }
}

pub fn default_dir() -> PathBuf {
    let profile = std::env::var("USERPROFILE").unwrap_or_else(|_| r"C:\Users\Default".to_string());
    PathBuf::from(profile).join("Pictures")
}

pub fn resolve_dir(cfg: &ScreenshotCfg) -> PathBuf {
    let raw = cfg.save_dir.trim().trim_matches('"').trim();
    if raw.is_empty() {
        default_dir()
    } else {
        PathBuf::from(raw)
    }
}

pub fn is_jpeg(fmt: &str) -> bool {
    let f = fmt.trim().to_ascii_lowercase();
    f == "jpg" || f == "jpeg"
}

pub fn extension(fmt: &str) -> &'static str {
    if is_jpeg(fmt) {
        ".jpg"
    } else {
        ".png"
    }
}

pub fn make_name(pattern: &str, now: DateTime<Local>) -> String {
    let tpl = if pattern.trim().is_empty() {
        "截图_{yyyy}{MM}{dd}_{HH}{mm}{ss}"
    } else {
        pattern
    };
    let s = tpl
        .replace("{date}", &now.format("%Y%m%d").to_string())
        .replace("{time}", &now.format("%H%M%S").to_string())
        .replace("{yyyy}", &now.format("%Y").to_string())
        .replace("{yy}", &now.format("%y").to_string())
        .replace("{MM}", &now.format("%m").to_string())
        .replace("{dd}", &now.format("%d").to_string())
        .replace("{HH}", &now.format("%H").to_string())
        .replace("{mm}", &now.format("%M").to_string())
        .replace("{ss}", &now.format("%S").to_string())
        .replace("{fff}", &format!("{:03}", now.timestamp_subsec_millis()));

    let mut clean = String::with_capacity(s.len());
    for ch in s.chars() {
        if matches!(ch, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') || ch < '\x20' {
            clean.push('_');
        } else {
            clean.push(ch);
        }
    }
    let clean = clean.trim().trim_end_matches('.').to_string();
    if clean.is_empty() {
        format!("截图_{}", now.format("%Y%m%d_%H%M%S"))
    } else {
        clean
    }
}

pub fn preview_name(cfg: &ScreenshotCfg) -> String {
    format!("{}{}", make_name(&cfg.file_name, Local::now()), extension(&cfg.format))
}

pub fn unique_path(dir: &Path, base_name: &str, ext: &str) -> Result<PathBuf> {
    fs::create_dir_all(dir)?;
    let first = dir.join(format!("{}{}", base_name, ext));
    if !first.exists() {
        return Ok(first);
    }
    for i in 2..=9999 {
        let p = dir.join(format!("{}_{}{}", base_name, i, ext));
        if !p.exists() {
            return Ok(p);
        }
    }
    Ok(dir.join(format!("{}_{}{}", base_name, Local::now().timestamp_millis(), ext)))
}

pub fn encode_bgra(width: u32, height: u32, bgra: &[u8], format: &str, jpg_quality: i32) -> Result<Vec<u8>> {
    if width == 0 || height == 0 || bgra.len() < (width as usize) * (height as usize) * 4 {
        bail!("图像缓冲区无效");
    }
    let mut rgb_or_rgba = Vec::with_capacity((width * height * 4) as usize);
    for px in bgra.chunks_exact(4).take((width * height) as usize) {
        rgb_or_rgba.push(px[2]);
        rgb_or_rgba.push(px[1]);
        rgb_or_rgba.push(px[0]);
        rgb_or_rgba.push(255);
    }
    let img = RgbaImage::from_raw(width, height, rgb_or_rgba)
        .ok_or_else(|| anyhow::anyhow!("创建图像失败"))?;
    let mut out = Cursor::new(Vec::new());
    if is_jpeg(format) {
        let q = jpg_quality.clamp(30, 100) as u8;
        let dyn_img = image::DynamicImage::ImageRgba8(img).to_rgb8();
        let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, q);
        enc.encode_image(&dyn_img)?;
    } else {
        img.write_to(&mut out, image::ImageFormat::Png)?;
    }
    Ok(out.into_inner())
}

pub fn save_to_disk(width: u32, height: u32, bgra: &[u8], cfg: &ScreenshotCfg) -> Result<PathBuf> {
    let dir = resolve_dir(cfg);
    let base = make_name(&cfg.file_name, Local::now());
    let ext = extension(&cfg.format);
    let path = unique_path(&dir, &base, ext)?;
    let bytes = encode_bgra(width, height, bgra, &cfg.format, cfg.jpg_quality)?;
    fs::write(&path, bytes)?;
    Ok(path)
}

pub fn copy_bgra_to_clipboard(width: u32, height: u32, bgra: &[u8]) -> Result<()> {
    let dib = clipboard_store::build_dib_bytes(width, height, bgra);
    for _ in 0..5 {
        if set_clipboard_raw(HWND::default(), CF_DIB, &dib) {
            return Ok(());
        }
        thread::sleep(Duration::from_millis(60));
    }
    bail!("写入图像剪贴板失败")
}

pub fn copy_text_to_clipboard(text: &str) -> Result<()> {
    let mut utf16: Vec<u16> = text.encode_utf16().collect();
    utf16.push(0);
    let bytes: Vec<u8> = utf16.iter().flat_map(|w| w.to_le_bytes()).collect();
    for _ in 0..6 {
        if set_clipboard_raw(HWND::default(), CF_UNICODETEXT, &bytes) {
            return Ok(());
        }
        thread::sleep(Duration::from_millis(35));
    }
    bail!("写入文字剪贴板失败")
}

pub fn set_clipboard_raw(owner: HWND, format: u32, bytes: &[u8]) -> bool {
    unsafe {
        if OpenClipboard(owner).is_err() {
            return false;
        }
        let _ = EmptyClipboard();
        let ok = match GlobalAlloc(GMEM_MOVEABLE, bytes.len()) {
            Ok(hglobal) => {
                let ptr = GlobalLock(hglobal);
                if !ptr.is_null() {
                    std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr as *mut u8, bytes.len());
                    let _ = GlobalUnlock(hglobal);
                    let handle = windows::Win32::Foundation::HANDLE(hglobal.0);
                    SetClipboardData(format, handle).is_ok()
                } else {
                    false
                }
            }
            Err(_) => false,
        };
        let _ = CloseClipboard();
        ok
    }
}

// =========================================================================
// Offline WinRT OCR (`Windows.Media.Ocr.OcrEngine`)
// =========================================================================

#[derive(Debug)]
pub enum OcrError {
    LanguageMissing,
    Failed(String),
}

impl std::fmt::Display for OcrError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            OcrError::LanguageMissing => {
                write!(f, "系统未安装 Windows OCR 语言包，请在「语言和区域」中安装中文或英文语言包")
            }
            OcrError::Failed(msg) => write!(f, "{}", msg),
        }
    }
}

impl std::error::Error for OcrError {}

fn create_ocr_engine() -> std::result::Result<OcrEngine, OcrError> {
    if let Ok(lang) = Language::CreateLanguage(&HSTRING::from("zh-Hans-CN")) {
        if OcrEngine::IsLanguageSupported(&lang).unwrap_or(false) {
            if let Ok(eng) = OcrEngine::TryCreateFromLanguage(&lang) {
                return Ok(eng);
            }
        }
    }
    if let Ok(eng) = OcrEngine::TryCreateFromUserProfileLanguages() {
        return Ok(eng);
    }
    if let Ok(langs) = OcrEngine::AvailableRecognizerLanguages() {
        let n = langs.Size().unwrap_or(0);
        for i in 0..n {
            if let Ok(lang) = langs.GetAt(i) {
                if let Ok(eng) = OcrEngine::TryCreateFromLanguage(&lang) {
                    return Ok(eng);
                }
            }
        }
    }
    Err(OcrError::LanguageMissing)
}

pub fn ocr_is_available() -> bool {
    create_ocr_engine().is_ok()
}

pub fn open_language_settings() {
    unsafe {
        let op: Vec<u16> = "open\0".encode_utf16().collect();
        let uri: Vec<u16> = format!("{}\0", LANGUAGE_SETTINGS_URI)
            .encode_utf16()
            .collect();
        let _ = ShellExecuteW(
            HWND::default(),
            PCWSTR(op.as_ptr()),
            PCWSTR(uri.as_ptr()),
            None,
            None,
            SW_SHOWNORMAL,
        );
    }
}

pub fn recognize_bgra(width: u32, height: u32, bgra: &[u8]) -> std::result::Result<String, OcrError> {
    if width == 0 || height == 0 {
        return Ok(String::new());
    }
    let engine = create_ocr_engine()?;
    let max_dim = OcrEngine::MaxImageDimension().unwrap_or(4096);

    // Auto 2x upscale for small regions
    let (w, h, pixels) = if width < 400 || height < 160 {
        let mut scale = 2.0f64;
        if (width as f64) * scale > max_dim as f64 {
            scale = (max_dim as f64) / (width as f64);
        }
        if (height as f64) * scale > max_dim as f64 {
            scale = scale.min((max_dim as f64) / (height as f64));
        }
        if scale > 1.05 {
            let nw = ((width as f64) * scale).round() as u32;
            let nh = ((height as f64) * scale).round() as u32;
            let scaled = upscale_bgra_bilinear(width, height, bgra, nw, nh);
            (nw, nh, scaled)
        } else {
            (width, height, bgra.to_vec())
        }
    } else {
        (width, height, bgra.to_vec())
    };

    let writer = DataWriter::new().map_err(|e| OcrError::Failed(e.to_string()))?;
    writer
        .WriteBytes(&pixels)
        .map_err(|e| OcrError::Failed(e.to_string()))?;
    let buf = writer
        .DetachBuffer()
        .map_err(|e| OcrError::Failed(e.to_string()))?;

    let soft_bmp = SoftwareBitmap::CreateCopyWithAlphaFromBuffer(
        &buf,
        BitmapPixelFormat::Bgra8,
        w as i32,
        h as i32,
        BitmapAlphaMode::Premultiplied,
    )
    .map_err(|e| OcrError::Failed(e.to_string()))?;

    let res = engine
        .RecognizeAsync(&soft_bmp)
        .map_err(|e| OcrError::Failed(e.to_string()))?
        .get()
        .map_err(|e| OcrError::Failed(e.to_string()))?;

    let lines = res.Lines().map_err(|e| OcrError::Failed(e.to_string()))?;
    let mut out_lines = Vec::new();
    let count = lines.Size().unwrap_or(0);
    for i in 0..count {
        if let Ok(line) = lines.GetAt(i) {
            if let Ok(words) = line.Words() {
                let mut wvec = Vec::new();
                let wc = words.Size().unwrap_or(0);
                for j in 0..wc {
                    if let Ok(word) = words.GetAt(j) {
                        if let Ok(t) = word.Text() {
                            let s = t.to_string();
                            let trimmed = s.trim();
                            if !trimmed.is_empty() {
                                wvec.push(trimmed.to_string());
                            }
                        }
                    }
                }
                let joined = join_line_words(&wvec);
                if !joined.is_empty() {
                    out_lines.push(joined);
                }
            }
        }
    }
    Ok(out_lines.join("\r\n"))
}

pub fn join_line_words(words: &[String]) -> String {
    let mut out = String::new();
    for w in words {
        let t = w.trim();
        if t.is_empty() {
            continue;
        }
        if !out.is_empty() {
            let prev_last = out.chars().last().unwrap_or(' ');
            let next_first = t.chars().next().unwrap_or(' ');
            if !(is_cjk_or_punct(prev_last) && is_cjk_or_punct(next_first)) {
                out.push(' ');
            }
        }
        out.push_str(t);
    }
    out
}

fn is_cjk_or_punct(c: char) -> bool {
    let u = c as u32;
    (0x4E00..=0x9FFF).contains(&u)
        || (0x3400..=0x4DBF).contains(&u)
        || (0x3000..=0x303F).contains(&u)
        || (0xFF00..=0xFFEF).contains(&u)
}

fn upscale_bgra_bilinear(src_w: u32, src_h: u32, src: &[u8], dst_w: u32, dst_h: u32) -> Vec<u8> {
    let mut out = vec![0u8; (dst_w as usize) * (dst_h as usize) * 4];
    for y in 0..dst_h {
        let sy = ((y as f64) * (src_h as f64) / (dst_h as f64)).min((src_h - 1) as f64);
        let y0 = sy.floor() as u32;
        let y1 = (y0 + 1).min(src_h - 1);
        let fy = sy - (y0 as f64);
        for x in 0..dst_w {
            let sx = ((x as f64) * (src_w as f64) / (dst_w as f64)).min((src_w - 1) as f64);
            let x0 = sx.floor() as u32;
            let x1 = (x0 + 1).min(src_w - 1);
            let fx = sx - (x0 as f64);

            let idx00 = ((y0 * src_w + x0) * 4) as usize;
            let idx10 = ((y0 * src_w + x1) * 4) as usize;
            let idx01 = ((y1 * src_w + x0) * 4) as usize;
            let idx11 = ((y1 * src_w + x1) * 4) as usize;
            let dst_idx = ((y * dst_w + x) * 4) as usize;

            for c in 0..4 {
                let v00 = src[idx00 + c] as f64;
                let v10 = src[idx10 + c] as f64;
                let v01 = src[idx01 + c] as f64;
                let v11 = src[idx11 + c] as f64;
                let v0 = v00 + (v10 - v00) * fx;
                let v1 = v01 + (v11 - v01) * fx;
                let v = v0 + (v1 - v0) * fy;
                out[dst_idx + c] = v.round().clamp(0.0, 255.0) as u8;
            }
        }
    }
    out
}
