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

const ROW_SIG_SAMPLES: usize = 16;

fn scroll_interior_x_range(width: u32) -> (u32, u32) {
    if width < 48 {
        return (0, width);
    }
    let left = (width / 25).min(16);
    let right_margin = (width / 16).max(20).min(width / 3);
    let right = width.saturating_sub(right_margin);
    if right > left + 8 {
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
) -> (Vec<[u8; ROW_SIG_SAMPLES * 3]>, Vec<u16>) {
    let h = height as usize;
    let stride = (width as usize) * 4;
    let span = (x_end - x_start).max(1);
    let mut sigs = Vec::with_capacity(h);
    let mut detail = vec![0u16; h];
    let mut lumas = [0i32; ROW_SIG_SAMPLES];

    for y in 0..h {
        let row_off = y * stride;
        let mut sig = [0u8; ROW_SIG_SAMPLES * 3];
        let mut h_grad = 0u32;
        for s in 0..ROW_SIG_SAMPLES {
            let px_x = x_start + ((s as u32 * 2 + 1) * span) / ((ROW_SIG_SAMPLES as u32) * 2);
            let idx = row_off + (px_x.min(width - 1) as usize) * 4;
            let b = bgra[idx];
            let g = bgra[idx + 1];
            let r = bgra[idx + 2];
            sig[s * 3] = b;
            sig[s * 3 + 1] = g;
            sig[s * 3 + 2] = r;
            let luma = (r as i32 + g as i32 * 2 + b as i32) / 4;
            lumas[s] = luma;
            if s > 0 {
                h_grad += (luma - lumas[s - 1]).unsigned_abs();
            }
        }
        detail[y] = h_grad.min(u16::MAX as u32) as u16;
        sigs.push(sig);
    }
    for y in 1..h {
        let mut v_grad = 0u32;
        for k in 0..(ROW_SIG_SAMPLES * 3) {
            v_grad += (sigs[y][k] as i32 - sigs[y - 1][k] as i32).unsigned_abs();
        }
        detail[y] = detail[y].saturating_add((v_grad / 3).min(u16::MAX as u32) as u16);
    }
    (sigs, detail)
}

fn full_sig_row_diff(a: &[u8; ROW_SIG_SAMPLES * 3], b: &[u8; ROW_SIG_SAMPLES * 3]) -> f32 {
    let mut sum = 0u32;
    for k in 0..(ROW_SIG_SAMPLES * 3) {
        sum += (a[k] as i32 - b[k] as i32).unsigned_abs();
    }
    sum as f32 / (ROW_SIG_SAMPLES * 3) as f32
}

fn trimmed_sig_row_diff(a: &[u8; ROW_SIG_SAMPLES * 3], b: &[u8; ROW_SIG_SAMPLES * 3]) -> f32 {
    let mut cols = [0u16; ROW_SIG_SAMPLES];
    for s in 0..ROW_SIG_SAMPLES {
        let i = s * 3;
        cols[s] = (a[i] as i32 - b[i] as i32).unsigned_abs() as u16
            + (a[i + 1] as i32 - b[i + 1] as i32).unsigned_abs() as u16
            + (a[i + 2] as i32 - b[i + 2] as i32).unsigned_abs() as u16;
    }
    cols.sort_unstable();
    // Average the best 11 of 16 horizontal samples (~69% of interior row width) so localized
    // sub-scroll widgets, hover tooltips, or animated badges do not break whole-page alignment.
    const KEEP: usize = 11;
    let sum: u32 = cols[..KEEP].iter().map(|&v| v as u32).sum();
    sum as f32 / (KEEP * 3) as f32
}

fn exact_band_trimmed_mae(
    prev: &[u8],
    curr: &[u8],
    width: u32,
    x_start: u32,
    x_end: u32,
    dy: u32,
    band_start: u32,
    band_end: u32,
) -> f32 {
    let y0 = (band_start + 2).min(band_end.saturating_sub(1));
    let y1 = band_end.saturating_sub(2).max(y0 + 1);
    let step_y = ((y1 - y0) / 48).max(1);
    let span_x = (x_end - x_start).max(1);
    let step_x = (span_x / 48).max(1);
    let stride = (width as usize) * 4;

    let mut row_maes = Vec::with_capacity(56);
    let mut r = y0;
    while r < y1 {
        let p_off = ((r + dy) as usize) * stride;
        let c_off = (r as usize) * stride;
        let mut col_errs = [0u16; 56];
        let mut n = 0usize;
        let mut x = x_start;
        while x < x_end && n < col_errs.len() {
            let px = (x as usize) * 4;
            let pi = p_off + px;
            let ci = c_off + px;
            col_errs[n] = (prev[pi] as i32 - curr[ci] as i32).unsigned_abs() as u16
                + (prev[pi + 1] as i32 - curr[ci + 1] as i32).unsigned_abs() as u16
                + (prev[pi + 2] as i32 - curr[ci + 2] as i32).unsigned_abs() as u16;
            n += 1;
            x += step_x;
        }
        if n > 0 {
            let slice = &mut col_errs[..n];
            slice.sort_unstable();
            let keep = ((n * 70) / 100).max(1);
            let sum: u32 = slice[..keep].iter().map(|&v| v as u32).sum();
            row_maes.push(sum as f32 / (keep * 3) as f32);
        }
        r += step_y;
    }
    if row_maes.is_empty() {
        return 255.0;
    }
    row_maes.sort_by(|a, b| a.total_cmp(b));
    let keep_rows = ((row_maes.len() * 80) / 100).max(1);
    row_maes[..keep_rows].iter().sum::<f32>() / keep_rows as f32
}

/// Detects vertical scroll offset (`curr` scrolled down relative to `prev`) inside
/// top-down BGRA32 buffers of size `(width, height)`.
/// Handles tall `position: sticky` headers/footers, fixed background glow shifts,
/// edge scrollbars, and partial inner sub-scroll widgets by finding the strongest
/// contiguous matching band across interior horizontal samples.
pub fn find_vertical_overlap(prev: &[u8], curr: &[u8], width: u32, height: u32) -> ScrollOverlap {
    let expected = (width as usize) * (height as usize) * 4;
    if width < 4 || height < 12 || prev.len() < expected || curr.len() < expected {
        return ScrollOverlap::NoMatch;
    }

    let (x_start, x_end) = scroll_interior_x_range(width);
    let (p_sigs, p_detail) = build_row_signatures(prev, width, height, x_start, x_end);
    let (c_sigs, c_detail) = build_row_signatures(curr, width, height, x_start, x_end);

    // Check identical (dy == 0) across ALL interior columns so a scrolling nested
    // sub-container (like .sim-list) is never mistaken for page-bottom standstill.
    let h_us = height as usize;
    let id_y0 = h_us / 20;
    let id_y1 = (h_us - id_y0).max(id_y0 + 1);
    let mut id_sum = 0.0f32;
    let mut id_good = 0usize;
    let id_cnt = id_y1 - id_y0;
    for y in id_y0..id_y1 {
        let d = full_sig_row_diff(&p_sigs[y], &c_sigs[y]);
        id_sum += d;
        if d <= 3.0 {
            id_good += 1;
        }
    }
    if id_cnt > 0 && (id_sum / id_cnt as f32) <= 1.5 && id_good * 100 >= id_cnt * 96 {
        return ScrollOverlap::Identical;
    }

    let min_overlap = (height / 8).clamp(24, 72).min(height - 2);
    let max_dy = height - min_overlap;
    let min_band_rows = (min_overlap / 2).clamp(16, 48) as usize;

    #[derive(Clone, Copy)]
    struct Cand {
        dy: u32,
        band_start: u32,
        band_end: u32,
        tex_matched: u32,
        neg_mae_fixed: i64,
        overlap: u32,
    }
    let mut candidates: Vec<Cand> = Vec::new();

    for dy in 2..=max_dy {
        let overlap = (height - dy) as usize;

        // Scan `0..overlap` for the longest contiguous matching band (tolerate <= 2 bad rows gap
        // and tolerate slight fixed-backdrop glow changes up to <= 11.0 per channel).
        let mut best_start = 0usize;
        let mut best_end = 0usize;
        let mut best_len = 0usize;
        let mut best_tex = 0usize;
        let mut best_err_sum = 0.0f32;

        let mut cur_start = 0usize;
        let mut cur_active = false;
        let mut cur_good = 0usize;
        let mut cur_gap = 0usize;
        let mut cur_tex = 0usize;
        let mut cur_err_sum = 0.0f32;

        for r in 0..overlap {
            let err = trimmed_sig_row_diff(&p_sigs[r + dy as usize], &c_sigs[r]);
            if err <= 11.0 {
                if !cur_active {
                    cur_active = true;
                    cur_start = r;
                    cur_good = 0;
                    cur_tex = 0;
                    cur_err_sum = 0.0;
                }
                cur_gap = 0;
                cur_good += 1;
                cur_err_sum += err;
                if c_detail[r] >= 24 || p_detail[r + dy as usize] >= 24 {
                    cur_tex += 1;
                }
                let span = r - cur_start + 1;
                if cur_good > best_len || (cur_good == best_len && cur_tex > best_tex) {
                    best_len = cur_good;
                    best_start = cur_start;
                    best_end = cur_start + span;
                    best_tex = cur_tex;
                    best_err_sum = cur_err_sum;
                }
            } else if cur_active {
                cur_gap += 1;
                if cur_gap > 2 {
                    cur_active = false;
                }
            }
        }

        // Band must cover a meaningful fraction of the overlap (even with a tall sticky navbar)
        let req_len = min_band_rows.max((overlap * 42) / 100);
        if best_len < req_len {
            continue;
        }
        // Reject near-empty solid-background coincidences if textured rows exist elsewhere
        if best_tex == 0 {
            let total_tex: usize = (best_start..best_end)
                .filter(|&r| c_detail[r] >= 24 || p_detail[r + dy as usize] >= 24)
                .count();
            if total_tex > 0 {
                continue;
            }
        }

        let mean_err = best_err_sum / best_len as f32;
        if mean_err > 10.5 {
            continue;
        }

        candidates.push(Cand {
            dy,
            band_start: best_start as u32,
            band_end: best_end as u32,
            tex_matched: best_tex.max(1) as u32,
            neg_mae_fixed: -(mean_err * 1000.0) as i64,
            overlap: height - dy,
        });
    }

    if candidates.is_empty() {
        return ScrollOverlap::NoMatch;
    }

    candidates.sort_by(|a, b| {
        b.tex_matched
            .cmp(&a.tex_matched)
            .then_with(|| b.neg_mae_fixed.cmp(&a.neg_mae_fixed))
            .then_with(|| b.overlap.cmp(&a.overlap))
    });

    // Verify top candidates with dense trimmed pixel sampling inside the matched band
    let mut best: Option<(u32, f32, u32)> = None;
    for cand in candidates.iter().take(8) {
        let mae = exact_band_trimmed_mae(
            prev,
            curr,
            width,
            x_start,
            x_end,
            cand.dy,
            cand.band_start,
            cand.band_end,
        );
        if mae <= 10.0 {
            let replace = match best {
                None => true,
                Some((_, best_mae, best_ov)) => {
                    mae + 0.25 < best_mae || ((mae - best_mae).abs() <= 0.25 && cand.overlap > best_ov)
                }
            };
            if replace {
                best = Some((cand.dy, mae, cand.overlap));
            }
        }
    }

    match best {
        Some((dy, _, overlap)) => ScrollOverlap::Matched {
            overlap_rows: overlap,
            delta_y: dy,
        },
        None => ScrollOverlap::NoMatch,
    }
}

/// Incremental vertical long-screenshot stitcher sharing one seam algorithm across
/// live scrolling capture and batch unit tests.
pub struct ScrollStitcher {
    pub width: u32,
    pub frame_height: u32,
    pub max_height: u32,
    pub stitched: Vec<u8>,
    pub total_height: u32,
    pub frame_count: u32,
    last_frame: Vec<u8>,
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
        match find_vertical_overlap(&self.last_frame, &curr, self.width, self.frame_height) {
            ScrollOverlap::Identical => ScrollStepOutcome::Identical,
            ScrollOverlap::NoMatch => ScrollStepOutcome::NoOverlap,
            ScrollOverlap::Matched {
                overlap_rows,
                delta_y,
            } => {
                if delta_y == 0 || overlap_rows >= self.frame_height {
                    return ScrollStepOutcome::Identical;
                }
                let avail_rows = self.frame_height - overlap_rows;
                let room = self.max_height.saturating_sub(self.total_height);
                if room == 0 {
                    return ScrollStepOutcome::MaxHeightReached;
                }
                let take_rows = avail_rows.min(room);
                let stride = (self.width as usize) * 4;
                let start_off = (overlap_rows as usize) * stride;
                let copy_len = (take_rows as usize) * stride;
                self.stitched
                    .extend_from_slice(&curr[start_off..start_off + copy_len]);
                self.total_height += take_rows;
                self.frame_count += 1;
                self.last_frame = curr;
                ScrollStepOutcome::Appended {
                    delta_y: take_rows,
                    total_height: self.total_height,
                }
            }
        }
    }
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
    (stitcher.stitched, stitcher.total_height)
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
}
