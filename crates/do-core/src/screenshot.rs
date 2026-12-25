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

/// Captures a specific screen-coordinate rectangle `(x, y, width, height)` in
/// top-down BGRA32 format using GDI `BitBlt` (ideal for fast scrolling capture).
pub fn capture_region_bgra(x: i32, y: i32, width: u32, height: u32) -> Result<Vec<u8>> {
    if width == 0 || height == 0 {
        bail!("无效的截图区域尺寸");
    }
    let w = width as i32;
    let h = height as i32;
    unsafe {
        let screen_dc = GetDC(HWND::default());
        if screen_dc.is_invalid() {
            bail!("GetDC 失败");
        }
        let mem_dc = CreateCompatibleDC(screen_dc);
        let hbmp = CreateCompatibleBitmap(screen_dc, w, h);
        let old = SelectObject(mem_dc, hbmp);
        let _ = BitBlt(mem_dc, 0, 0, w, h, screen_dc, x, y, SRCCOPY);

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
        let mut bgra = vec![0u8; (width as usize) * (height as usize) * 4];
        GetDIBits(
            mem_dc,
            hbmp,
            0,
            height,
            Some(bgra.as_mut_ptr() as *mut _),
            &mut bmi,
            DIB_RGB_COLORS,
        );
        for chunk in bgra.chunks_exact_mut(4) {
            chunk[3] = 255;
        }

        SelectObject(mem_dc, old);
        let _ = DeleteObject(hbmp);
        let _ = DeleteDC(mem_dc);
        ReleaseDC(HWND::default(), screen_dc);
        Ok(bgra)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollOverlap {
    Identical,
    Matched { overlap_rows: u32, delta_y: u32 },
    NoMatch,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollStepOutcome {
    Identical,
    Appended { delta_y: u32, total_height: u32 },
    NoOverlap,
    MaxHeightReached,
}

const ROW_TILES: usize = 64;
const QUARTERS: usize = 4;
const TILES_PER_QUARTER: usize = ROW_TILES / QUARTERS;

#[derive(Clone, Copy)]
struct TileSig {
    mean_b: u8,
    mean_g: u8,
    mean_r: u8,
    min_luma: u8,
    max_luma: u8,
}

type RowTiles = [TileSig; ROW_TILES];

fn scroll_interior_x_range(width: u32) -> (u32, u32) {
    if width < 48 {
        return (0, width);
    }
    let left = (width / 28).clamp(4, 16);
    let right_margin = (width / 18).clamp(18, 40).min(width / 3);
    let right = width.saturating_sub(right_margin);
    if right > left + 16 {
        (left, right)
    } else {
        (0, width)
    }
}

fn build_row_signatures(
    bgra: &[u8],
    width: u32,
    height: u32,
    x_start: u32,
    x_end: u32,
) -> (Vec<RowTiles>, Vec<u16>) {
    let h = height as usize;
    let stride = (width as usize) * 4;
    let span = (x_end - x_start).max(1);
    let mut sigs = Vec::with_capacity(h);
    let mut detail = vec![0u16; h];

    let empty_tile = TileSig {
        mean_b: 0,
        mean_g: 0,
        mean_r: 0,
        min_luma: 0,
        max_luma: 0,
    };

    for y in 0..h {
        let row_off = y * stride;
        let mut row = [empty_tile; ROW_TILES];
        let mut tile_contrast_sum = 0u32;
        let mut prev_luma_mean = 0i32;

        for t in 0..ROW_TILES {
            let tx0 = x_start + (t as u32 * span) / ROW_TILES as u32;
            let mut tx1 = x_start + ((t as u32 + 1) * span) / ROW_TILES as u32;
            if tx1 <= tx0 {
                tx1 = (tx0 + 1).min(width);
            }
            let mut sb = 0u32;
            let mut sg = 0u32;
            let mut sr = 0u32;
            let mut min_l = 255u8;
            let mut max_l = 0u8;
            let mut cnt = 0u32;

            // Visit every pixel in the tile (or step 2 only on ultra-wide >2000px tiles)
            let tile_w = tx1 - tx0;
            let step = if tile_w > 32 { 2 } else { 1 };
            let mut x = tx0;
            while x < tx1 {
                let idx = row_off + (x.min(width - 1) as usize) * 4;
                let b = bgra[idx];
                let g = bgra[idx + 1];
                let r = bgra[idx + 2];
                sb += b as u32;
                sg += g as u32;
                sr += r as u32;
                let luma = ((r as u32 + g as u32 * 2 + b as u32) >> 2) as u8;
                if luma < min_l {
                    min_l = luma;
                }
                if luma > max_l {
                    max_l = luma;
                }
                cnt += 1;
                x += step;
            }
            let cnt = cnt.max(1);
            let mb = (sb / cnt) as u8;
            let mg = (sg / cnt) as u8;
            let mr = (sr / cnt) as u8;
            let l_mean = (mr as i32 + mg as i32 * 2 + mb as i32) / 4;
            tile_contrast_sum += (max_l.saturating_sub(min_l)) as u32;
            if t > 0 {
                tile_contrast_sum += (l_mean - prev_luma_mean).unsigned_abs();
            }
            prev_luma_mean = l_mean;

            row[t] = TileSig {
                mean_b: mb,
                mean_g: mg,
                mean_r: mr,
                min_luma: min_l,
                max_luma: max_l,
            };
        }
        detail[y] = (tile_contrast_sum / 8).min(u16::MAX as u32) as u16;
        sigs.push(row);
    }
    (sigs, detail)
}

#[inline]
fn quarter_diffs(a: &RowTiles, b: &RowTiles) -> [f32; QUARTERS] {
    let mut out = [0.0f32; QUARTERS];
    for q in 0..QUARTERS {
        let base = q * TILES_PER_QUARTER;
        let mut sum = 0u32;
        for t in base..(base + TILES_PER_QUARTER) {
            let ta = &a[t];
            let tb = &b[t];
            sum += (ta.mean_b as i32 - tb.mean_b as i32).unsigned_abs()
                + (ta.mean_g as i32 - tb.mean_g as i32).unsigned_abs()
                + (ta.mean_r as i32 - tb.mean_r as i32).unsigned_abs()
                + (ta.min_luma as i32 - tb.min_luma as i32).unsigned_abs()
                + (ta.max_luma as i32 - tb.max_luma as i32).unsigned_abs();
        }
        out[q] = sum as f32 / (TILES_PER_QUARTER * 5) as f32;
    }
    out
}

fn full_row_tile_diff(a: &RowTiles, b: &RowTiles) -> f32 {
    let q = quarter_diffs(a, b);
    (q[0] + q[1] + q[2] + q[3]) * 0.25
}

fn consensus3_row_tile_diff(a: &RowTiles, b: &RowTiles) -> f32 {
    let mut q = quarter_diffs(a, b);
    q.sort_by(|x, y| x.total_cmp(y));
    // Average best 3 of 4 horizontal quarters (tolerates 1 sub-scroll column like .sim-list,
    // while checking 100% of tiles inside each of the 3 quarters so thin text strokes never hide).
    (q[0] + q[1] + q[2]) / 3.0
}

/// Fast motion-stabilization check between two quick consecutive captures (`~85ms` apart)
/// so smooth-scroll easing in Chrome / WPS / Edge finishes before stitching.
pub fn frames_almost_equal(a: &[u8], b: &[u8], width: u32, height: u32) -> bool {
    let expected = (width as usize) * (height as usize) * 4;
    if width < 4 || height < 8 || a.len() < expected || b.len() < expected {
        return false;
    }
    let (x_start, x_end) = scroll_interior_x_range(width);
    let step_y = (height / 48).max(1);
    let step_x = ((x_end - x_start) / 48).max(1);
    let stride = (width as usize) * 4;

    let mut diff_sum = 0u64;
    let mut bad_px = 0u64;
    let mut total_px = 0u64;
    let mut y = height / 16;
    let y_end = (height - height / 16).max(y + 1);
    while y < y_end {
        let row_off = (y as usize) * stride;
        let mut x = x_start;
        while x < x_end {
            let idx = row_off + (x as usize) * 4;
            let db = (a[idx] as i32 - b[idx] as i32).unsigned_abs();
            let dg = (a[idx + 1] as i32 - b[idx + 1] as i32).unsigned_abs();
            let dr = (a[idx + 2] as i32 - b[idx + 2] as i32).unsigned_abs();
            let mx = db.max(dg).max(dr);
            diff_sum += (db + dg + dr) as u64;
            if mx > 12 {
                bad_px += 1;
            }
            total_px += 1;
            x += step_x;
        }
        y += step_y;
    }
    if total_px == 0 {
        return false;
    }
    let mae = diff_sum as f32 / (total_px * 3) as f32;
    mae <= 1.5 && (bad_px * 100) <= total_px * 2
}

struct ExactVerifyResult {
    mae: f32,
    mismatch_ratio: f32,
    ink_row_ok_pct: f32,
}

fn exact_band_verify(
    prev: &[u8],
    curr: &[u8],
    width: u32,
    x_start: u32,
    x_end: u32,
    dy: u32,
    band_start: u32,
    band_end: u32,
    c_detail: &[u16],
    p_detail: &[u16],
) -> ExactVerifyResult {
    let y0 = (band_start + 1).min(band_end.saturating_sub(1));
    let y1 = band_end.saturating_sub(1).max(y0 + 1);
    // Dense row coverage (every row for bands <= 220px, at least 180 rows for tall bands)
    let step_y = ((y1 - y0) / 180).max(1);
    let span_x = (x_end - x_start).max(1);
    let stride = (width as usize) * 4;
    let pts_per_q = 48usize;

    let mut q_err_sum = [0u64; QUARTERS];
    let mut q_bad_px = [0u64; QUARTERS];
    let mut q_total_px = [0u64; QUARTERS];

    let mut ink_total = 0u32;
    let mut ink_ok = 0u32;

    let mut r = y0;
    while r < y1 {
        let p_off = ((r + dy) as usize) * stride;
        let c_off = (r as usize) * stride;
        let is_ink_row = c_detail[r as usize] >= 16 || p_detail[(r + dy) as usize] >= 16;

        let mut row_q_err = [0u32; QUARTERS];
        for q in 0..QUARTERS {
            let qx0 = x_start + (q as u32 * span_x) / QUARTERS as u32;
            let qx1 = x_start + ((q as u32 + 1) * span_x) / QUARTERS as u32;
            let q_span = (qx1 - qx0).max(1);
            let mut qe = 0u32;
            for k in 0..pts_per_q {
                let x = qx0 + ((k as u32 * 2 + 1) * q_span) / (pts_per_q as u32 * 2);
                let px = (x.min(width - 1) as usize) * 4;
                let pi = p_off + px;
                let ci = c_off + px;
                let db = (prev[pi] as i32 - curr[ci] as i32).unsigned_abs();
                let dg = (prev[pi + 1] as i32 - curr[ci + 1] as i32).unsigned_abs();
                let dr = (prev[pi + 2] as i32 - curr[ci + 2] as i32).unsigned_abs();
                let sum = db + dg + dr;
                qe += sum;
                q_err_sum[q] += sum as u64;
                if db.max(dg).max(dr) > 22 {
                    q_bad_px[q] += 1;
                }
                q_total_px[q] += 1;
            }
            row_q_err[q] = qe;
        }

        if is_ink_row {
            ink_total += 1;
            let mut q_norm = [0.0f32; QUARTERS];
            for q in 0..QUARTERS {
                q_norm[q] = row_q_err[q] as f32 / (pts_per_q * 3) as f32;
            }
            q_norm.sort_by(|a, b| a.total_cmp(b));
            if ((q_norm[0] + q_norm[1] + q_norm[2]) / 3.0) <= 8.0 {
                ink_ok += 1;
            }
        }
        r += step_y;
    }

    let mut q_stats: [(f32, f32); QUARTERS] = [(255.0, 1.0); QUARTERS];
    for q in 0..QUARTERS {
        if q_total_px[q] > 0 {
            let mae = q_err_sum[q] as f32 / (q_total_px[q] * 3) as f32;
            let mis = q_bad_px[q] as f32 / q_total_px[q] as f32;
            q_stats[q] = (mae, mis);
        }
    }
    q_stats.sort_by(|a, b| a.0.total_cmp(&b.0));

    let best3_mae = (q_stats[0].0 + q_stats[1].0 + q_stats[2].0) / 3.0;
    let best3_mis = (q_stats[0].1 + q_stats[1].1 + q_stats[2].1) / 3.0;
    let ink_pct = if ink_total > 0 {
        (ink_ok as f32 * 100.0) / ink_total as f32
    } else {
        100.0
    };

    ExactVerifyResult {
        mae: best3_mae,
        mismatch_ratio: best3_mis,
        ink_row_ok_pct: ink_pct,
    }
}

fn detect_static_bottom_trim(
    p_sigs: &[RowTiles],
    c_sigs: &[RowTiles],
    c_detail: &[u16],
    height: u32,
    dy: u32,
    band_end: u32,
) -> u32 {
    let overlap = height.saturating_sub(dy);
    let max_bot = (height / 5).min(140);
    let h_us = height as usize;
    let min_y = h_us.saturating_sub(max_bot as usize);

    let mut static_rows = 0usize;
    let mut has_edge_detail = false;
    let mut y = h_us;
    while y > min_y {
        let idx = y - 1;
        let id_err = full_row_tile_diff(&p_sigs[idx], &c_sigs[idx]);
        if id_err <= 2.2 {
            if c_detail[idx] >= 10
                || (idx > 0 && full_row_tile_diff(&c_sigs[idx], &c_sigs[idx - 1]) >= 5.0)
            {
                has_edge_detail = true;
            }
            static_rows += 1;
            y -= 1;
        } else {
            break;
        }
    }
    if !has_edge_detail || static_rows < 2 {
        return 0;
    }
    let candidate_trim = static_rows as u32;
    // Confirm the matched scrolled band stopped before those bottom border rows
    // and that scrolled content at `overlap - candidate_trim` actually differs from `prev`'s bottom.
    if band_end <= overlap + 2 {
        let check_p = (height - 1) as usize;
        let check_c = overlap.saturating_sub(1) as usize;
        if check_c < check_p && full_row_tile_diff(&p_sigs[check_p], &c_sigs[check_c]) <= 2.2 {
            // Even the scrolled document row matches the bottom color identically -> plain background, don't trim
            let border_p = height.saturating_sub(candidate_trim) as usize;
            let border_c = overlap.saturating_sub(candidate_trim) as usize;
            if full_row_tile_diff(&p_sigs[border_p], &c_sigs[border_c]) <= 2.2 {
                return 0;
            }
        }
        return candidate_trim;
    }
    0
}

/// Detects vertical scroll offset (`curr` scrolled down relative to `prev`) inside
/// top-down BGRA32 buffers of size `(width, height)`.
/// Uses 64-tile per-row mean/min/max-luma signatures across 4 horizontal quarters so:
/// - sparse text lines (WPS / Word / PDF) never falsely match on empty paper margins;
/// - sticky navbars, static bottom scrollbars/borders, and localized inner sub-scrolls
///   (e.g. webpage simulator lists) are handled cleanly across any application.
pub fn find_vertical_overlap(prev: &[u8], curr: &[u8], width: u32, height: u32) -> ScrollOverlap {
    let (res, _) = find_vertical_overlap_with_trim(prev, curr, width, height);
    res
}

fn find_vertical_overlap_with_trim(
    prev: &[u8],
    curr: &[u8],
    width: u32,
    height: u32,
) -> (ScrollOverlap, u32) {
    let expected = (width as usize) * (height as usize) * 4;
    if width < 4 || height < 12 || prev.len() < expected || curr.len() < expected {
        return (ScrollOverlap::NoMatch, 0);
    }

    let (x_start, x_end) = scroll_interior_x_range(width);
    let (p_sigs, p_detail) = build_row_signatures(prev, width, height, x_start, x_end);
    let (c_sigs, c_detail) = build_row_signatures(curr, width, height, x_start, x_end);

    // Check identical (dy == 0) across ALL 4 horizontal quarters so localized scrolling
    // (like an embedded list) never triggers a false page-bottom stop.
    let h_us = height as usize;
    let id_y0 = h_us / 20;
    let id_y1 = (h_us - id_y0).max(id_y0 + 1);
    let mut id_sum = 0.0f32;
    let mut id_good = 0usize;
    let id_cnt = id_y1 - id_y0;
    for y in id_y0..id_y1 {
        let d = full_row_tile_diff(&p_sigs[y], &c_sigs[y]);
        id_sum += d;
        if d <= 2.6 {
            id_good += 1;
        }
    }
    if id_cnt > 0 && (id_sum / id_cnt as f32) <= 1.6 && id_good * 100 >= id_cnt * 96 {
        return (ScrollOverlap::Identical, 0);
    }

    let min_overlap = (height / 8).clamp(24, 72).min(height - 2);
    let max_dy = height - min_overlap;
    let min_band_rows = (min_overlap / 2).clamp(18, 48) as usize;

    #[derive(Clone, Copy)]
    struct Cand {
        dy: u32,
        band_start: u32,
        band_end: u32,
        ink_matched: u32,
        neg_mae_fixed: i64,
        overlap: u32,
    }
    let mut candidates: Vec<Cand> = Vec::new();

    for dy in 2..=max_dy {
        let overlap = (height - dy) as usize;

        let mut best_start = 0usize;
        let mut best_end = 0usize;
        let mut best_len = 0usize;
        let mut best_ink = 0usize;
        let mut best_err_sum = 0.0f32;

        let mut cur_start = 0usize;
        let mut cur_active = false;
        let mut cur_good = 0usize;
        let mut cur_gap = 0usize;
        let mut cur_ink = 0usize;
        let mut cur_err_sum = 0.0f32;

        for r in 0..overlap {
            let err = consensus3_row_tile_diff(&p_sigs[r + dy as usize], &c_sigs[r]);
            if err <= 10.5 {
                if !cur_active {
                    cur_active = true;
                    cur_start = r;
                    cur_good = 0;
                    cur_ink = 0;
                    cur_err_sum = 0.0;
                }
                cur_gap = 0;
                cur_good += 1;
                cur_err_sum += err;
                if c_detail[r] >= 14 || p_detail[r + dy as usize] >= 14 {
                    cur_ink += 1;
                }
                let span = r - cur_start + 1;
                if cur_good > best_len || (cur_good == best_len && cur_ink > best_ink) {
                    best_len = cur_good;
                    best_start = cur_start;
                    best_end = cur_start + span;
                    best_ink = cur_ink;
                    best_err_sum = cur_err_sum;
                }
            } else if cur_active {
                cur_gap += 1;
                if cur_gap > 2 {
                    cur_active = false;
                }
            }
        }

        let req_len = min_band_rows.max((overlap * 42) / 100);
        if best_len < req_len {
            continue;
        }
        let total_ink_rows: usize = (best_start..best_end)
            .filter(|&r| c_detail[r] >= 14 || p_detail[r + dy as usize] >= 14)
            .count();
        if total_ink_rows > 0 && best_ink * 100 < total_ink_rows * 85 {
            continue;
        }

        let mean_err = best_err_sum / best_len as f32;
        if mean_err > 9.0 {
            continue;
        }

        candidates.push(Cand {
            dy,
            band_start: best_start as u32,
            band_end: best_end as u32,
            ink_matched: best_ink.max(1) as u32,
            neg_mae_fixed: -(mean_err * 1000.0) as i64,
            overlap: height - dy,
        });
    }

    if candidates.is_empty() {
        return (ScrollOverlap::NoMatch, 0);
    }

    // Prefer tightest tile-match accuracy & highest ink coverage so a weak accidental alignment
    // with slightly more blank margin cannot outrank the true sharp alignment.
    candidates.sort_by(|a, b| {
        b.neg_mae_fixed
            .cmp(&a.neg_mae_fixed)
            .then_with(|| b.ink_matched.cmp(&a.ink_matched))
            .then_with(|| b.overlap.cmp(&a.overlap))
    });

    let mut best: Option<(u32, f32, u32, u32, u32)> = None;
    for cand in candidates.iter().take(12) {
        let vr = exact_band_verify(
            prev,
            curr,
            width,
            x_start,
            x_end,
            cand.dy,
            cand.band_start,
            cand.band_end,
            &c_detail,
            &p_detail,
        );
        if vr.mae <= 6.5 && vr.mismatch_ratio <= 0.048 && vr.ink_row_ok_pct >= 88.0 {
            let replace = match best {
                None => true,
                Some((_, best_mae, best_ov, _, _)) => {
                    vr.mae + 0.25 < best_mae
                        || ((vr.mae - best_mae).abs() <= 0.25 && cand.overlap > best_ov)
                }
            };
            if replace {
                best = Some((cand.dy, vr.mae, cand.overlap, cand.ink_matched, cand.band_end));
            }
        }
    }

    match best {
        Some((dy, _, overlap, _, band_end)) => {
            let bot_trim = detect_static_bottom_trim(&p_sigs, &c_sigs, &c_detail, height, dy, band_end);
            (
                ScrollOverlap::Matched {
                    overlap_rows: overlap,
                    delta_y: dy,
                },
                bot_trim,
            )
        }
        None => (ScrollOverlap::NoMatch, 0),
    }
}

#[derive(Clone)]
struct StitchSnapshot {
    stitched_len: usize,
    total_height: u32,
    bot_trim: u32,
    pending_bottom_cap: Vec<u8>,
    last_frame: Vec<u8>,
}

/// Incremental vertical long-screenshot stitcher sharing one seam algorithm across
/// live scrolling capture and batch unit tests. Automatically trims repeating static
/// bottom borders/scrollbars across intermediate frames and re-attaches once at the end.
/// Also supports live horizontal width adjustment and upward scroll rewinding while dragging.
pub struct ScrollStitcher {
    pub width: u32,
    pub frame_height: u32,
    pub max_height: u32,
    pub stitched: Vec<u8>,
    pub total_height: u32,
    pub frame_count: u32,
    last_frame: Vec<u8>,
    bot_trim: u32,
    pending_bottom_cap: Vec<u8>,
    history: Vec<StitchSnapshot>,
}

impl ScrollStitcher {
    pub fn new(width: u32, frame_height: u32, first_frame: Vec<u8>, max_height: u32) -> Self {
        Self {
            width,
            frame_height,
            max_height: max_height.max(frame_height),
            stitched: first_frame.clone(),
            total_height: frame_height,
            frame_count: 1,
            last_frame: first_frame,
            bot_trim: 0,
            pending_bottom_cap: Vec::new(),
            history: Vec::new(),
        }
    }

    pub fn push_frame(&mut self, curr: Vec<u8>) -> ScrollStepOutcome {
        if self.total_height >= self.max_height {
            return ScrollStepOutcome::MaxHeightReached;
        }
        let expected = (self.width as usize) * (self.frame_height as usize) * 4;
        if curr.len() < expected {
            return ScrollStepOutcome::NoOverlap;
        }
        let (ov, detected_trim) =
            find_vertical_overlap_with_trim(&self.last_frame, &curr, self.width, self.frame_height);
        match ov {
            ScrollOverlap::Identical => ScrollStepOutcome::Identical,
            ScrollOverlap::NoMatch => ScrollStepOutcome::NoOverlap,
            ScrollOverlap::Matched {
                overlap_rows,
                delta_y,
            } => {
                if delta_y == 0 || overlap_rows >= self.frame_height {
                    return ScrollStepOutcome::Identical;
                }
                if self.history.len() >= 32 {
                    self.history.remove(0);
                }
                self.history.push(StitchSnapshot {
                    stitched_len: self.stitched.len(),
                    total_height: self.total_height,
                    bot_trim: self.bot_trim,
                    pending_bottom_cap: self.pending_bottom_cap.clone(),
                    last_frame: self.last_frame.clone(),
                });

                let stride = (self.width as usize) * 4;
                let active_trim = if self.bot_trim == 0 && detected_trim > 0 {
                    // First time seeing a static bottom border: peel it off frame0 so it stays held
                    // until finalize() and never repeats mid-document.
                    let peel_bytes = (detected_trim as usize) * stride;
                    if self.stitched.len() > peel_bytes {
                        self.stitched.truncate(self.stitched.len() - peel_bytes);
                        self.total_height -= detected_trim;
                        self.bot_trim = detected_trim;
                    }
                    self.bot_trim
                } else {
                    self.bot_trim
                };

                let seam_row = overlap_rows.saturating_sub(active_trim);
                let end_row = self.frame_height.saturating_sub(active_trim);
                if end_row <= seam_row {
                    self.history.pop();
                    return ScrollStepOutcome::Identical;
                }
                let avail_rows = end_row - seam_row;
                let room = self.max_height.saturating_sub(self.total_height + active_trim);
                if room == 0 {
                    self.history.pop();
                    return ScrollStepOutcome::MaxHeightReached;
                }
                let take_rows = avail_rows.min(room);
                let start_off = (seam_row as usize) * stride;
                let copy_len = (take_rows as usize) * stride;
                self.stitched
                    .extend_from_slice(&curr[start_off..start_off + copy_len]);
                self.total_height += take_rows;
                if active_trim > 0 {
                    let cap_start = (end_row as usize) * stride;
                    let cap_len = (active_trim as usize) * stride;
                    self.pending_bottom_cap.clear();
                    self.pending_bottom_cap
                        .extend_from_slice(&curr[cap_start..cap_start + cap_len]);
                }
                self.frame_count += 1;
                self.last_frame = curr;
                ScrollStepOutcome::Appended {
                    delta_y: take_rows,
                    total_height: self.total_height + active_trim,
                }
            }
        }
    }

    /// Handles upward wheel scrolling while the user still holds Left Mouse Button:
    /// if previously scrolled down, cleanly rewinds rows off the bottom; if at top,
    /// prepends newly exposed upper rows seamlessly.
    pub fn push_frame_up(&mut self, curr: Vec<u8>) -> ScrollStepOutcome {
        let expected = (self.width as usize) * (self.frame_height as usize) * 4;
        if curr.len() < expected {
            return ScrollStepOutcome::NoOverlap;
        }
        // First check if curr restores an exact recent downward snapshot
        if let Some(pos) = self.history.iter().rposition(|snap| {
            find_vertical_overlap(&snap.last_frame, &curr, self.width, self.frame_height)
                == ScrollOverlap::Identical
        }) {
            let snap = self.history.swap_remove(pos);
            self.history.truncate(pos);
            self.stitched.truncate(snap.stitched_len);
            self.total_height = snap.total_height;
            self.bot_trim = snap.bot_trim;
            self.pending_bottom_cap = snap.pending_bottom_cap;
            self.last_frame = curr;
            self.frame_count = self.frame_count.saturating_sub(1).max(1);
            return ScrollStepOutcome::Appended {
                delta_y: 0,
                total_height: self.total_height + self.bot_trim,
            };
        }

        // Swapped comparison `(curr, last_frame)` finds how many pixels content scrolled DOWN
        // inside the viewport (meaning viewport moved UP by `delta_y`).
        let (ov, _) =
            find_vertical_overlap_with_trim(&curr, &self.last_frame, self.width, self.frame_height);
        match ov {
            ScrollOverlap::Identical => ScrollStepOutcome::Identical,
            ScrollOverlap::NoMatch => ScrollStepOutcome::NoOverlap,
            ScrollOverlap::Matched { delta_y, .. } => {
                if delta_y == 0 {
                    return ScrollStepOutcome::Identical;
                }
                let stride = (self.width as usize) * 4;
                let min_body_h = self.frame_height.saturating_sub(self.bot_trim);
                if self.total_height > min_body_h {
                    // Rewind previously appended bottom rows cleanly
                    let max_rewind = self.total_height - min_body_h;
                    let rewind = delta_y.min(max_rewind);
                    let cut_bytes = (rewind as usize) * stride;
                    if self.stitched.len() > cut_bytes {
                        self.stitched.truncate(self.stitched.len() - cut_bytes);
                        self.total_height -= rewind;
                        if self.bot_trim > 0 {
                            let cap_start = (min_body_h as usize) * stride;
                            let cap_len = (self.bot_trim as usize) * stride;
                            if curr.len() >= cap_start + cap_len {
                                self.pending_bottom_cap.clear();
                                self.pending_bottom_cap
                                    .extend_from_slice(&curr[cap_start..cap_start + cap_len]);
                            }
                        }
                    }
                    self.frame_count = self.frame_count.saturating_sub(1).max(1);
                    self.last_frame = curr;
                    ScrollStepOutcome::Appended {
                        delta_y: rewind,
                        total_height: self.total_height + self.bot_trim,
                    }
                } else {
                    // Prepend newly revealed rows onto the TOP
                    let room = self.max_height.saturating_sub(self.total_height + self.bot_trim);
                    if room == 0 {
                        return ScrollStepOutcome::MaxHeightReached;
                    }
                    let take_rows = delta_y.min(room);
                    let copy_len = (take_rows as usize) * stride;
                    let mut prepended = Vec::with_capacity(copy_len + self.stitched.len());
                    prepended.extend_from_slice(&curr[..copy_len]);
                    prepended.extend_from_slice(&self.stitched);
                    self.stitched = prepended;
                    self.total_height += take_rows;
                    self.frame_count += 1;
                    self.last_frame = curr;
                    ScrollStepOutcome::Appended {
                        delta_y: take_rows,
                        total_height: self.total_height + self.bot_trim,
                    }
                }
            }
        }
    }

    /// Adjusts width and horizontal X anchor seamlessly while the user drags horizontally
    /// with Left Mouse Button held down, preserving all already-stitched content in overlap.
    pub fn sync_horizontal_bounds(
        &mut self,
        cur_abs_x: &mut i32,
        new_abs_x: i32,
        new_width: u32,
        fresh_frame: &[u8],
    ) {
        if *cur_abs_x == new_abs_x && self.width == new_width {
            return;
        }
        if new_width < 4
            || fresh_frame.len() < (new_width as usize) * (self.frame_height as usize) * 4
        {
            return;
        }
        let old_x0 = *cur_abs_x;
        let old_w = self.width;
        let old_x1 = old_x0 + old_w as i32;
        let new_x1 = new_abs_x + new_width as i32;
        let ix0 = old_x0.max(new_x0_or(new_abs_x));
        let ix1 = old_x1.min(new_x1);

        let remap_buf = |buf: &[u8], rows: u32, fill_src: &[u8], fill_rows: u32| -> Vec<u8> {
            let old_stride = (old_w as usize) * 4;
            let new_stride = (new_width as usize) * 4;
            let mut out = vec![0u8; (rows as usize) * new_stride];
            for r in 0..rows as usize {
                let dst_row = &mut out[r * new_stride..(r + 1) * new_stride];
                let fill_r = r.min((fill_rows as usize).saturating_sub(1));
                let fr = &fill_src[fill_r * new_stride..(fill_r + 1) * new_stride];
                dst_row.copy_from_slice(fr);
                if ix1 > ix0 {
                    let src_row = &buf[r * old_stride..(r + 1) * old_stride];
                    let src_sx = (ix0 - old_x0) as usize * 4;
                    let dst_sx = (ix0 - new_abs_x) as usize * 4;
                    let copy_bytes = (ix1 - ix0) as usize * 4;
                    dst_row[dst_sx..dst_sx + copy_bytes]
                        .copy_from_slice(&src_row[src_sx..src_sx + copy_bytes]);
                }
            }
            out
        };

        self.stitched = remap_buf(&self.stitched, self.total_height, fresh_frame, self.frame_height);
        self.last_frame = fresh_frame[..(new_width as usize) * (self.frame_height as usize) * 4].to_vec();
        if self.bot_trim > 0 && !self.pending_bottom_cap.is_empty() {
            let cap_start = (self.frame_height.saturating_sub(self.bot_trim) as usize)
                * (new_width as usize)
                * 4;
            self.pending_bottom_cap = fresh_frame[cap_start..].to_vec();
        }
        self.history.clear();
        self.width = new_width;
        *cur_abs_x = new_abs_x;
    }

    /// Consumes the stitcher and attaches any held static bottom border once at the end.
    pub fn finalize(mut self) -> (Vec<u8>, u32) {
        if self.bot_trim > 0 && !self.pending_bottom_cap.is_empty() {
            self.stitched.extend_from_slice(&self.pending_bottom_cap);
            self.total_height += self.bot_trim;
        }
        (self.stitched, self.total_height)
    }
}

#[inline]
fn new_x0_or(x: i32) -> i32 {
    x
}

/// Stitches an ordered sequence of vertically scrolled BGRA frames into one tall image.
pub fn stitch_scroll_frames(
    frames: &[Vec<u8>],
    width: u32,
    height: u32,
    max_height: u32,
) -> (Vec<u8>, u32) {
    if frames.is_empty() || width == 0 || height == 0 {
        return (Vec::new(), 0);
    }
    let mut stitcher = ScrollStitcher::new(width, height, frames[0].clone(), max_height);
    for frame in &frames[1..] {
        if let ScrollStepOutcome::MaxHeightReached = stitcher.push_frame(frame.clone()) {
            break;
        }
    }
    stitcher.finalize()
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

fn create_ocr_engine_with_lang(lang_tag: Option<&str>) -> std::result::Result<OcrEngine, OcrError> {
    if let Some(tag) = lang_tag.map(str::trim).filter(|s| !s.is_empty()) {
        if let Ok(lang) = Language::CreateLanguage(&HSTRING::from(tag)) {
            if OcrEngine::IsLanguageSupported(&lang).unwrap_or(false) {
                if let Ok(eng) = OcrEngine::TryCreateFromLanguage(&lang) {
                    return Ok(eng);
                }
            }
        }
    }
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

fn create_ocr_engine() -> std::result::Result<OcrEngine, OcrError> {
    create_ocr_engine_with_lang(None)
}

/// Lists installed Windows OCR languages as `(bcp47_tag, display_name)`.
pub fn available_ocr_languages() -> Vec<(String, String)> {
    let mut out = Vec::new();
    if let Ok(langs) = OcrEngine::AvailableRecognizerLanguages() {
        let n = langs.Size().unwrap_or(0);
        for i in 0..n {
            if let Ok(lang) = langs.GetAt(i) {
                let tag = lang.LanguageTag().map(|s| s.to_string()).unwrap_or_default();
                let name = lang.DisplayName().map(|s| s.to_string()).unwrap_or_else(|_| tag.clone());
                if !tag.is_empty() {
                    out.push((tag, name));
                }
            }
        }
    }
    out
}

#[derive(Debug, Clone)]
pub struct OcrWordBox {
    pub text: String,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub line_idx: usize,
}

/// Runs Windows OCR returning `(plain_text, word_boxes, tab_separated_table_text)`.
pub fn recognize_bgra_layout(
    width: u32,
    height: u32,
    bgra: &[u8],
    lang_tag: Option<&str>,
) -> std::result::Result<(String, Vec<OcrWordBox>, String), OcrError> {
    if width == 0 || height == 0 {
        return Ok((String::new(), Vec::new(), String::new()));
    }
    let engine = create_ocr_engine_with_lang(lang_tag)?;
    let max_dim = OcrEngine::MaxImageDimension().unwrap_or(4096);

    let (w, h, scale_x, scale_y, pixels) = if width < 400 || height < 160 {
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
            (
                nw,
                nh,
                (width as f32) / (nw.max(1) as f32),
                (height as f32) / (nh.max(1) as f32),
                scaled,
            )
        } else {
            (width, height, 1.0, 1.0, bgra.to_vec())
        }
    } else {
        (width, height, 1.0, 1.0, bgra.to_vec())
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
    let mut boxes = Vec::new();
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
                                if let Ok(br) = word.BoundingRect() {
                                    boxes.push(OcrWordBox {
                                        text: trimmed.to_string(),
                                        x: br.X * scale_x,
                                        y: br.Y * scale_y,
                                        w: br.Width * scale_x,
                                        h: br.Height * scale_y,
                                        line_idx: i as usize,
                                    });
                                }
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
    let table_text = format_ocr_as_table(&boxes);
    Ok((out_lines.join("\r\n"), boxes, table_text))
}

/// Groups OCR word boxes by horizontal baseline into tab-separated table rows.
pub fn format_ocr_as_table(boxes: &[OcrWordBox]) -> String {
    if boxes.is_empty() {
        return String::new();
    }
    let avg_h = (boxes.iter().map(|b| b.h.max(8.0)).sum::<f32>() / boxes.len() as f32).max(10.0);
    let y_tol = avg_h * 0.55;
    let mut sorted: Vec<&OcrWordBox> = boxes.iter().collect();
    sorted.sort_by(|a, b| {
        let ay = a.y + a.h * 0.5;
        let by = b.y + b.h * 0.5;
        ay.partial_cmp(&by).unwrap_or(std::cmp::Ordering::Equal)
    });

    let mut rows: Vec<(f32, Vec<&OcrWordBox>)> = Vec::new();
    for b in sorted {
        let cy = b.y + b.h * 0.5;
        if let Some((row_y, row_items)) = rows.last_mut() {
            if (cy - *row_y).abs() <= y_tol {
                row_items.push(b);
                continue;
            }
        }
        rows.push((cy, vec![b]));
    }

    let mut lines_out = Vec::new();
    for (_, mut row) in rows {
        row.sort_by(|a, b| a.x.partial_cmp(&b.x).unwrap_or(std::cmp::Ordering::Equal));
        let mut cells: Vec<String> = Vec::new();
        let mut cur = String::new();
        let mut prev_right = 0.0f32;
        for (idx, w) in row.iter().enumerate() {
            let gap = if idx == 0 { 0.0 } else { w.x - prev_right };
            if idx > 0 && gap > avg_h * 1.15 {
                if !cur.is_empty() {
                    cells.push(std::mem::take(&mut cur));
                }
            } else if idx > 0 && !cur.is_empty() {
                let prev_last = cur.chars().last().unwrap_or(' ');
                let next_first = w.text.chars().next().unwrap_or(' ');
                if !(is_cjk_or_punct(prev_last) && is_cjk_or_punct(next_first)) {
                    cur.push(' ');
                }
            }
            cur.push_str(&w.text);
            prev_right = w.x + w.w;
        }
        if !cur.is_empty() {
            cells.push(cur);
        }
        lines_out.push(cells.join("\t"));
    }
    lines_out.join("\r\n")
}

/// Decodes all QR codes present in a BGRA32 image buffer.
pub fn decode_qr_from_bgra(width: u32, height: u32, bgra: &[u8]) -> Vec<String> {
    if width < 8 || height < 8 || bgra.len() < (width as usize) * (height as usize) * 4 {
        return Vec::new();
    }
    let mut gray = Vec::with_capacity((width as usize) * (height as usize));
    for px in bgra.chunks_exact(4).take((width as usize) * (height as usize)) {
        let y = (px[2] as u32 * 299 + px[1] as u32 * 587 + px[0] as u32 * 114) / 1000;
        gray.push(y as u8);
    }
    let luma = image::GrayImage::from_raw(width, height, gray);
    let Some(img) = luma else {
        return Vec::new();
    };
    let mut prepared = rqrr::PreparedImage::prepare(img);
    let grids = prepared.detect_grids();
    let mut out = Vec::new();
    for grid in grids {
        if let Ok((_meta, content)) = grid.decode() {
            if !content.is_empty() {
                out.push(content);
            }
        }
    }
    out
}

pub fn rotate_bgra_cw(w: u32, h: u32, bgra: &[u8]) -> (u32, u32, Vec<u8>) {
    let nw = h;
    let nh = w;
    let mut out = vec![0u8; (nw as usize) * (nh as usize) * 4];
    for y in 0..h as usize {
        for x in 0..w as usize {
            let si = (y * (w as usize) + x) * 4;
            let dx = (h as usize) - 1 - y;
            let dy = x;
            let di = (dy * (nw as usize) + dx) * 4;
            out[di..di + 4].copy_from_slice(&bgra[si..si + 4]);
        }
    }
    (nw, nh, out)
}

pub fn rotate_bgra_ccw(w: u32, h: u32, bgra: &[u8]) -> (u32, u32, Vec<u8>) {
    let nw = h;
    let nh = w;
    let mut out = vec![0u8; (nw as usize) * (nh as usize) * 4];
    for y in 0..h as usize {
        for x in 0..w as usize {
            let si = (y * (w as usize) + x) * 4;
            let dx = y;
            let dy = (w as usize) - 1 - x;
            let di = (dy * (nw as usize) + dx) * 4;
            out[di..di + 4].copy_from_slice(&bgra[si..si + 4]);
        }
    }
    (nw, nh, out)
}

pub fn flip_bgra_h(w: u32, h: u32, bgra: &[u8]) -> Vec<u8> {
    let mut out = vec![0u8; bgra.len()];
    let wu = w as usize;
    for y in 0..h as usize {
        for x in 0..wu {
            let si = (y * wu + x) * 4;
            let di = (y * wu + (wu - 1 - x)) * 4;
            out[di..di + 4].copy_from_slice(&bgra[si..si + 4]);
        }
    }
    out
}

pub fn flip_bgra_v(w: u32, h: u32, bgra: &[u8]) -> Vec<u8> {
    let mut out = vec![0u8; bgra.len()];
    let stride = (w as usize) * 4;
    let hu = h as usize;
    for y in 0..hu {
        let s = y * stride;
        let d = (hu - 1 - y) * stride;
        out[d..d + stride].copy_from_slice(&bgra[s..s + stride]);
    }
    out
}

/// Applies non-destructive display filters (grayscale, invert, brightness percentage delta).
pub fn apply_pin_effects(src_bgra: &[u8], grayscale: bool, invert: bool, brightness_pct: i32) -> Vec<u8> {
    let mut out = src_bgra.to_vec();
    let bright_delta = (brightness_pct.clamp(-80, 120) as f32) * 2.55;
    if !grayscale && !invert && brightness_pct == 0 {
        return out;
    }
    for px in out.chunks_exact_mut(4) {
        let mut b = px[0] as f32;
        let mut g = px[1] as f32;
        let mut r = px[2] as f32;
        if grayscale {
            let y = 0.299 * r + 0.587 * g + 0.114 * b;
            r = y;
            g = y;
            b = y;
        }
        if invert {
            r = 255.0 - r;
            g = 255.0 - g;
            b = 255.0 - b;
        }
        if brightness_pct != 0 {
            r = (r + bright_delta).clamp(0.0, 255.0);
            g = (g + bright_delta).clamp(0.0, 255.0);
            b = (b + bright_delta).clamp(0.0, 255.0);
        }
        px[0] = b.round() as u8;
        px[1] = g.round() as u8;
        px[2] = r.round() as u8;
    }
    out
}

/// Stitches multiple BGRA images horizontally or vertically with a configurable pixel gap.
pub fn stitch_pin_images(
    images: &[(u32, u32, Vec<u8>)],
    horizontal: bool,
    gap: u32,
) -> Option<(u32, u32, Vec<u8>)> {
    if images.is_empty() {
        return None;
    }
    let gap = gap.min(64);
    let (out_w, out_h) = if horizontal {
        let w = images.iter().map(|i| i.0).sum::<u32>()
            + gap * (images.len().saturating_sub(1) as u32);
        let h = images.iter().map(|i| i.1).max().unwrap_or(1);
        (w, h)
    } else {
        let w = images.iter().map(|i| i.0).max().unwrap_or(1);
        let h = images.iter().map(|i| i.1).sum::<u32>()
            + gap * (images.len().saturating_sub(1) as u32);
        (w, h)
    };
    if out_w == 0 || out_h == 0 {
        return None;
    }
    // White canvas background (opaque BGRA)
    let mut out = vec![255u8; (out_w as usize) * (out_h as usize) * 4];
    let mut cursor = 0u32;
    for (iw, ih, buf) in images {
        let ox = if horizontal { cursor } else { 0 };
        let oy = if horizontal { 0 } else { cursor };
        for y in 0..*ih {
            let src_off = (y as usize) * (*iw as usize) * 4;
            let dst_off = ((oy + y) as usize * (out_w as usize) + (ox as usize)) * 4;
            let copy_bytes = (*iw as usize) * 4;
            if src_off + copy_bytes <= buf.len() && dst_off + copy_bytes <= out.len() {
                out[dst_off..dst_off + copy_bytes].copy_from_slice(&buf[src_off..src_off + copy_bytes]);
            }
        }
        cursor += if horizontal { *iw + gap } else { *ih + gap };
    }
    Some((out_w, out_h, out))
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

#[cfg(test)]
mod tests {
    use super::*;

    fn make_synthetic_page(w: u32, total_h: u32) -> Vec<u8> {
        let mut buf = vec![0u8; (w as usize) * (total_h as usize) * 4];
        for y in 0..total_h {
            for x in 0..w {
                let idx = ((y * w + x) * 4) as usize;
                // Rich non-repeating band pattern + text-like horizontal stripes
                let stripe = if (y / 22 + x / 17) % 3 == 0 { 40u8 } else { 0u8 };
                let bar = if x > 24 && x < w - 30 && (y % 29) < 8 {
                    ((y * 13 + x * 5) % 180) as u8
                } else {
                    235u8.saturating_sub(stripe)
                };
                buf[idx] = bar.wrapping_add((y % 113) as u8);
                buf[idx + 1] = (240u8.saturating_sub((y * 3 % 150) as u8)).saturating_sub(stripe / 2);
                buf[idx + 2] = ((x * 7 + y * 5) % 220) as u8;
                buf[idx + 3] = 255;
            }
        }
        buf
    }

    fn slice_frame(page: &[u8], w: u32, y_off: u32, h: u32) -> Vec<u8> {
        let stride = (w as usize) * 4;
        let s = (y_off as usize) * stride;
        let e = s + (h as usize) * stride;
        page[s..e].to_vec()
    }

    #[test]
    fn identical_frames_are_detected() {
        let page = make_synthetic_page(320, 400);
        let f0 = slice_frame(&page, 320, 0, 240);
        let f1 = f0.clone();
        assert_eq!(find_vertical_overlap(&f0, &f1, 320, 240), ScrollOverlap::Identical);
    }

    #[test]
    fn overlap_ignores_moving_right_scrollbar_and_stitches_exact_height() {
        let w = 320u32;
        let frame_h = 200u32;
        let total_h = 470u32;
        let page = make_synthetic_page(w, total_h);

        let mut f0 = slice_frame(&page, w, 0, frame_h);
        let mut f1 = slice_frame(&page, w, 90, frame_h);
        let mut f2 = slice_frame(&page, w, 190, frame_h);
        let mut f3 = slice_frame(&page, w, 270, frame_h);

        // Paint completely different scrollbar thumbs on the rightmost 14px of each frame
        for (idx_f, f) in [&mut f0, &mut f1, &mut f2, &mut f3].into_iter().enumerate() {
            for y in 0..frame_h {
                for x in (w - 14)..w {
                    let p = ((y * w + x) * 4) as usize;
                    f[p] = ((idx_f * 70 + 30) % 255) as u8;
                    f[p + 1] = ((idx_f * 40 + 80) % 255) as u8;
                    f[p + 2] = 20;
                }
            }
        }

        assert_eq!(
            find_vertical_overlap(&f0, &f1, w, frame_h),
            ScrollOverlap::Matched {
                overlap_rows: 110,
                delta_y: 90
            }
        );

        let (stitched, stitched_h) = stitch_scroll_frames(&[f0, f1, f2, f3.clone(), f3], w, frame_h, 2000);
        assert_eq!(stitched_h, total_h);
        assert_eq!(stitched.len(), (w as usize) * (total_h as usize) * 4);
    }

    #[test]
    fn unrelated_frames_return_no_match() {
        let w = 240u32;
        let h = 180u32;
        let a = vec![10u8; (w * h * 4) as usize];
        let mut b = vec![240u8; (w * h * 4) as usize];
        for y in 0..h {
            for x in 0..w {
                let p = ((y * w + x) * 4) as usize;
                b[p] = ((x * 19 + y * 31) % 255) as u8;
                b[p + 1] = ((x * 7 + y * 13) % 255) as u8;
                b[p + 2] = ((x * 11 + y * 3) % 255) as u8;
            }
        }
        assert_eq!(find_vertical_overlap(&a, &b, w, h), ScrollOverlap::NoMatch);
    }

    #[test]
    fn sticky_header_and_partial_nested_box_still_stitch_cleanly() {
        let w = 480u32;
        let frame_h = 360u32;
        let sticky_h = 90u32; // 25% of frame height (like frosted sticky navbar on scaled display)
        let page = make_synthetic_page(w, 900);

        let mut f0 = slice_frame(&page, w, 0, frame_h);
        let mut f1 = slice_frame(&page, w, 160, frame_h);

        // Stamp a completely opaque fixed sticky header on top 90px of both frames
        for f in [&mut f0, &mut f1] {
            for y in 0..sticky_h {
                for x in 0..w {
                    let p = ((y * w + x) * 4) as usize;
                    f[p] = 35;
                    f[p + 1] = 28;
                    f[p + 2] = 22;
                }
            }
        }
        // Also simulate a nested left-side box (~22% width) changing independently in f1
        for y in 120..300 {
            for x in 30..130 {
                let p = ((y * w + x) * 4) as usize;
                f1[p] = ((x + y) % 250) as u8;
                f1[p + 1] = 200;
                f1[p + 2] = 40;
            }
        }

        assert_eq!(
            find_vertical_overlap(&f0, &f1, w, frame_h),
            ScrollOverlap::Matched {
                overlap_rows: 200,
                delta_y: 160
            }
        );

        // Also verify: if outer page is stationary (dy=0) while ONLY an inner nested list
        // scrolls, it must NOT return Identical (so auto-scroll waits for wheel chaining).
        let mut f_sub_only = f0.clone();
        for y in 120..300 {
            for x in 40..160 {
                let p = ((y * w + x) * 4) as usize;
                f_sub_only[p] = 250;
                f_sub_only[p + 1] = ((x + y) % 240) as u8;
                f_sub_only[p + 2] = 15;
            }
        }
        assert_ne!(find_vertical_overlap(&f0, &f_sub_only, w, frame_h), ScrollOverlap::Identical);
    }

    #[test]
    fn sparse_green_paper_text_and_static_bottom_border_stitch_without_splitting_lines() {
        // Simulates WPS Writer: pastel green background with thin dark horizontal text bands
        // occupying only ~15% of rows + a static 12px window border/scrollbar at bottom.
        let w = 640u32;
        let doc_h = 820u32;
        let frame_h = 340u32;
        let border_h = 12u32;
        let body_h = frame_h - border_h;

        let mut page = vec![0u8; (w as usize) * (doc_h as usize) * 4];
        for y in 0..doc_h {
            for x in 0..w {
                let p = ((y * w + x) * 4) as usize;
                // Pastel green paper: B=198, G=224, R=200
                let (mut b, mut g, mut r) = (198u8, 224u8, 200u8);
                // Distinct paragraph lines spaced every 34px (each line has unique char pattern)
                if y % 34 >= 8 && y % 34 <= 20 && x >= 80 && x <= 540 {
                    let line_id = y / 34;
                    // Distinct per-line glyph mask so different lines never look alike
                    if ((x + line_id * 37) / 7 + (y % 5)) % 3 == 0 {
                        b = 25;
                        g = 30;
                        r = 25;
                    }
                }
                page[p] = b;
                page[p + 1] = g;
                page[p + 2] = r;
                page[p + 3] = 255;
            }
        }

        let make_wps_frame = |y_off: u32| -> Vec<u8> {
            let mut f = slice_frame(&page, w, y_off, frame_h);
            // Overwrite bottom 12px with a static gray/blue WPS frame + scrollbar
            for y in body_h..frame_h {
                for x in 0..w {
                    let p = ((y * w + x) * 4) as usize;
                    if y == body_h {
                        f[p] = 230;
                        f[p + 1] = 140;
                        f[p + 2] = 60;
                    } else {
                        f[p] = 210;
                        f[p + 1] = 210;
                        f[p + 2] = 210;
                    }
                }
            }
            f
        };

        let f0 = make_wps_frame(0);
        let f1 = make_wps_frame(140);
        let f2 = make_wps_frame(280);
        let f3 = make_wps_frame(420);

        assert_eq!(
            find_vertical_overlap(&f0, &f1, w, frame_h),
            ScrollOverlap::Matched {
                overlap_rows: 200,
                delta_y: 140
            }
        );

        let (stitched, total_h) = stitch_scroll_frames(&[f0, f1, f2, f3], w, frame_h, 4000);
        // Expected height: 420 + 340 = 760, with NO static bottom border baked mid-image!
        assert_eq!(total_h, 760);
        // Verify row 330 (right where frame0's bottom border used to sit) is NOT gray/blue border!
        let mid_px = ((330 * w + 320) * 4) as usize;
        assert_eq!(stitched[mid_px + 1], 224);
    }

    #[test]
    fn upward_rewind_and_horizontal_width_resize_work_seamlessly() {
        let w = 360u32;
        let frame_h = 220u32;
        let page = make_synthetic_page(w + 80, 600);
        let f0 = slice_frame(&page, w + 80, 0, frame_h);
        let crop_w = |src: &[u8], ox: u32, cw: u32| -> Vec<u8> {
            let mut out = vec![0u8; (cw as usize) * (frame_h as usize) * 4];
            for r in 0..frame_h as usize {
                let s = r * ((w + 80) as usize) * 4 + (ox as usize) * 4;
                let d = r * (cw as usize) * 4;
                out[d..d + (cw as usize) * 4].copy_from_slice(&src[s..s + (cw as usize) * 4]);
            }
            out
        };

        let mut stitcher = ScrollStitcher::new(w, frame_h, crop_w(&f0, 0, w), 2000);
        let f1 = slice_frame(&page, w + 80, 100, frame_h);
        let f2 = slice_frame(&page, w + 80, 200, frame_h);
        assert!(matches!(stitcher.push_frame(crop_w(&f1, 0, w)), ScrollStepOutcome::Appended { .. }));
        assert!(matches!(stitcher.push_frame(crop_w(&f2, 0, w)), ScrollStepOutcome::Appended { .. }));
        assert_eq!(stitcher.total_height, 420);

        // Scroll back up to f1 -> should cleanly rewind back to height 320
        assert!(matches!(stitcher.push_frame_up(crop_w(&f1, 0, w)), ScrollStepOutcome::Appended { .. }));
        assert_eq!(stitcher.total_height, 320);

        // Widen horizontally while holding mouse button
        let mut cur_x = 100;
        let f1_wide = crop_w(&f1, 0, w + 60);
        stitcher.sync_horizontal_bounds(&mut cur_x, 100, w + 60, &f1_wide);
        assert_eq!(stitcher.width, w + 60);
        assert_eq!(stitcher.stitched.len(), ((w + 60) as usize) * 320 * 4);
    }

    #[test]
    fn pin_image_transforms_effects_and_stitch_work() {
        // 2x3 image
        let src = vec![
            10, 20, 30, 255, 40, 50, 60, 255,
            70, 80, 90, 255, 100, 110, 120, 255,
            130, 140, 150, 255, 160, 170, 180, 255,
        ];
        let (rw, rh, cw) = rotate_bgra_cw(2, 3, &src);
        assert_eq!((rw, rh), (3, 2));
        let (bw, bh, back) = rotate_bgra_ccw(rw, rh, &cw);
        assert_eq!((bw, bh), (2, 3));
        assert_eq!(back, src);

        let fh = flip_bgra_h(2, 3, &src);
        assert_eq!(flip_bgra_h(2, 3, &fh), src);
        let fv = flip_bgra_v(2, 3, &src);
        assert_eq!(flip_bgra_v(2, 3, &fv), src);

        let inv = apply_pin_effects(&src, false, true, 0);
        assert_eq!(inv[0], 245);
        assert_eq!(inv[1], 235);
        assert_eq!(inv[2], 225);

        let (sw, sh, stitched) = stitch_pin_images(&[(2, 3, src.clone()), (2, 3, src)], true, 2).unwrap();
        assert_eq!((sw, sh), (6, 3));
        assert_eq!(stitched.len(), 6 * 3 * 4);
    }

    #[test]
    fn ocr_table_formatter_groups_columns_with_tabs() {
        let boxes = vec![
            OcrWordBox { text: "Name".into(), x: 10.0, y: 10.0, w: 30.0, h: 14.0, line_idx: 0 },
            OcrWordBox { text: "Size".into(), x: 120.0, y: 11.0, w: 30.0, h: 14.0, line_idx: 0 },
            OcrWordBox { text: "foo.png".into(), x: 10.0, y: 36.0, w: 40.0, h: 14.0, line_idx: 1 },
            OcrWordBox { text: "12 KB".into(), x: 120.0, y: 36.0, w: 35.0, h: 14.0, line_idx: 1 },
        ];
        assert_eq!(format_ocr_as_table(&boxes), "Name\tSize\r\nfoo.png\t12 KB");
    }
}
