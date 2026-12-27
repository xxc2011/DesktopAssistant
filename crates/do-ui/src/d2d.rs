use anyhow::Result;
use do_core::native::to_wide;
use do_core::palette::{self, Palette, Rgba};
use once_cell::sync::Lazy;
use parking_lot::Mutex;
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use windows::core::{Interface, PCWSTR};
use windows::Win32::Foundation::{HWND, POINT, RECT, SIZE};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_FIGURE_BEGIN_FILLED,
    D2D1_FIGURE_BEGIN_HOLLOW, D2D1_FIGURE_END_CLOSED, D2D1_FIGURE_END_OPEN, D2D1_PIXEL_FORMAT,
    D2D_POINT_2F, D2D_RECT_F, D2D_SIZE_U,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1Bitmap, ID2D1DCRenderTarget, ID2D1Factory, ID2D1HwndRenderTarget,
    ID2D1RenderTarget, ID2D1SolidColorBrush, ID2D1StrokeStyle, D2D1_ARC_SEGMENT, D2D1_ARC_SIZE_LARGE,
    D2D1_ARC_SIZE_SMALL, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, D2D1_BITMAP_PROPERTIES,
    D2D1_CAP_STYLE_ROUND, D2D1_DASH_STYLE_DASH, D2D1_DASH_STYLE_SOLID,
    D2D1_DRAW_TEXT_OPTIONS_CLIP, D2D1_ELLIPSE, D2D1_FACTORY_TYPE_MULTI_THREADED,
    D2D1_HWND_RENDER_TARGET_PROPERTIES, D2D1_LINE_JOIN_ROUND, D2D1_PRESENT_OPTIONS_NONE,
    D2D1_RENDER_TARGET_PROPERTIES, D2D1_RENDER_TARGET_TYPE_DEFAULT, D2D1_ROUNDED_RECT,
    D2D1_STROKE_STYLE_PROPERTIES, D2D1_SWEEP_DIRECTION_CLOCKWISE,
    D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteFontCollection, IDWriteTextFormat,
    IDWriteTextLayout, DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL,
    DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_BOLD, DWRITE_FONT_WEIGHT_NORMAL,
    DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
    DWRITE_PARAGRAPH_ALIGNMENT_NEAR, DWRITE_TEXT_ALIGNMENT_CENTER,
    DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_ALIGNMENT_TRAILING, DWRITE_TRIMMING,
    DWRITE_TRIMMING_GRANULARITY_CHARACTER, DWRITE_WORD_WRAPPING_NO_WRAP,
    DWRITE_WORD_WRAPPING_WRAP,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, SelectObject, BITMAPINFO,
    BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION, DIB_RGB_COLORS, HBITMAP, HDC, HGDIOBJ,
};
use windows::Win32::UI::WindowsAndMessaging::{GetClientRect, UpdateLayeredWindow, ULW_ALPHA};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TextAlign {
    Left,
    Center,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FontWeight {
    Normal,
    SemiBold,
    Bold,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct FormatKey {
    size_tenths: u32,
    weight: FontWeight,
    align: TextAlign,
    vcenter: bool,
    wrap: bool,
}

struct Factories {
    d2d: ID2D1Factory,
    dwrite: IDWriteFactory,
    formats: Mutex<HashMap<FormatKey, IDWriteTextFormat>>,
    dash_style: Option<ID2D1StrokeStyle>,
    round_style: Option<ID2D1StrokeStyle>,
}

unsafe impl Send for Factories {}
unsafe impl Sync for Factories {}

static FACTORIES: Lazy<Factories> = Lazy::new(|| unsafe {
    let d2d: ID2D1Factory =
        D2D1CreateFactory(D2D1_FACTORY_TYPE_MULTI_THREADED, None).expect("D2D1CreateFactory");
    let dwrite: IDWriteFactory =
        DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED).expect("DWriteCreateFactory");

    let dash_props = D2D1_STROKE_STYLE_PROPERTIES {
        startCap: D2D1_CAP_STYLE_ROUND,
        endCap: D2D1_CAP_STYLE_ROUND,
        dashCap: D2D1_CAP_STYLE_ROUND,
        lineJoin: D2D1_LINE_JOIN_ROUND,
        miterLimit: 10.0,
        dashStyle: D2D1_DASH_STYLE_DASH,
        dashOffset: 0.0,
    };
    let dash_style = d2d.CreateStrokeStyle(&dash_props, None).ok();

    let round_props = D2D1_STROKE_STYLE_PROPERTIES {
        startCap: D2D1_CAP_STYLE_ROUND,
        endCap: D2D1_CAP_STYLE_ROUND,
        dashCap: D2D1_CAP_STYLE_ROUND,
        lineJoin: D2D1_LINE_JOIN_ROUND,
        miterLimit: 10.0,
        dashStyle: D2D1_DASH_STYLE_SOLID,
        dashOffset: 0.0,
    };
    let round_style = d2d.CreateStrokeStyle(&round_props, None).ok();

    Factories {
        d2d,
        dwrite,
        formats: Mutex::new(HashMap::new()),
        dash_style,
        round_style,
    }
});

pub fn d2d_factory() -> &'static ID2D1Factory {
    &FACTORIES.d2d
}

pub fn dwrite_factory() -> &'static IDWriteFactory {
    &FACTORIES.dwrite
}

pub const DEFAULT_FONT_FAMILY: &str = "Microsoft YaHei UI";

static GLOBAL_FONT_FAMILY: Lazy<Mutex<String>> =
    Lazy::new(|| Mutex::new(DEFAULT_FONT_FAMILY.to_string()));
static TEXT_SCALE_BITS: AtomicU32 = AtomicU32::new(1.0f32.to_bits());

pub fn set_global_font_family(family: &str) {
    let trimmed = family.trim();
    let next = if trimmed.is_empty() {
        DEFAULT_FONT_FAMILY
    } else {
        trimmed
    };
    let mut cur = GLOBAL_FONT_FAMILY.lock();
    if cur.as_str() != next {
        *cur = next.to_string();
        drop(cur);
        FACTORIES.formats.lock().clear();
    }
}

pub fn global_font_family() -> String {
    GLOBAL_FONT_FAMILY.lock().clone()
}

pub fn set_global_text_scale(scale: f32) {
    let clamped = scale.clamp(0.8, 1.6);
    let prev = f32::from_bits(TEXT_SCALE_BITS.load(Ordering::Relaxed));
    if (prev - clamped).abs() > 0.001 {
        TEXT_SCALE_BITS.store(clamped.to_bits(), Ordering::Relaxed);
        FACTORIES.formats.lock().clear();
    }
}

pub fn global_text_scale() -> f32 {
    f32::from_bits(TEXT_SCALE_BITS.load(Ordering::Relaxed)).clamp(0.8, 1.6)
}

/// Enumerates all installed Windows font families via DirectWrite, preferring localized zh-CN
/// display names when available (falling back to en-US / first entry), deduplicated and sorted
/// with `Microsoft YaHei UI` pinned at the top.
pub fn list_installed_font_families() -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    unsafe {
        let mut coll: Option<IDWriteFontCollection> = None;
        if FACTORIES
            .dwrite
            .GetSystemFontCollection(&mut coll, false)
            .is_ok()
        {
            if let Some(c) = coll {
                let count = c.GetFontFamilyCount();
                let zh_locale = to_wide("zh-cn");
                let en_locale = to_wide("en-us");
                for i in 0..count {
                    let Ok(fam) = c.GetFontFamily(i) else { continue };
                    let Ok(fnames) = fam.GetFamilyNames() else { continue };
                    let mut idx = 0u32;
                    let mut exists = windows::Win32::Foundation::BOOL(0);
                    let pick_idx = if fnames
                        .FindLocaleName(PCWSTR(zh_locale.as_ptr()), &mut idx, &mut exists)
                        .is_ok()
                        && exists.as_bool()
                    {
                        idx
                    } else if fnames
                        .FindLocaleName(PCWSTR(en_locale.as_ptr()), &mut idx, &mut exists)
                        .is_ok()
                        && exists.as_bool()
                    {
                        idx
                    } else {
                        0
                    };
                    if let Ok(len) = fnames.GetStringLength(pick_idx) {
                        if len > 0 && len < 256 {
                            let mut buf = vec![0u16; (len as usize) + 1];
                            if fnames.GetString(pick_idx, &mut buf).is_ok() {
                                let s = String::from_utf16_lossy(&buf[..len as usize])
                                    .trim()
                                    .to_string();
                                if !s.is_empty() && !s.starts_with('@') {
                                    let key = s.to_ascii_lowercase();
                                    if seen.insert(key) {
                                        names.push(s);
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    names.sort_by(|a, b| a.to_lowercase().cmp(&b.to_lowercase()));
    // Pin default Microsoft YaHei UI first for quick access
    if let Some(pos) = names
        .iter()
        .position(|n| n.eq_ignore_ascii_case(DEFAULT_FONT_FAMILY))
    {
        let def = names.remove(pos);
        names.insert(0, def);
    } else {
        names.insert(0, DEFAULT_FONT_FAMILY.to_string());
    }
    names
}

pub fn text_format(
    size: f32,
    weight: FontWeight,
    align: TextAlign,
    vcenter: bool,
    wrap: bool,
) -> IDWriteTextFormat {
    let eff_size = (size * global_text_scale()).max(6.0);
    let key = FormatKey {
        size_tenths: (eff_size * 10.0).round() as u32,
        weight,
        align,
        vcenter,
        wrap,
    };
    let mut cache = FACTORIES.formats.lock();
    if let Some(fmt) = cache.get(&key) {
        return fmt.clone();
    }
    let family = global_font_family();
    let fmt = build_text_format(&family, eff_size, weight, align, vcenter, wrap);
    cache.insert(key, fmt.clone());
    fmt
}

pub fn build_text_format(
    family: &str,
    size: f32,
    weight: FontWeight,
    align: TextAlign,
    vcenter: bool,
    wrap: bool,
) -> IDWriteTextFormat {
    let family_eff = if family.trim().is_empty() {
        DEFAULT_FONT_FAMILY
    } else {
        family.trim()
    };
    let font = to_wide(family_eff);
    let locale = to_wide("zh-CN");
    let w = match weight {
        FontWeight::Normal => DWRITE_FONT_WEIGHT_NORMAL,
        FontWeight::SemiBold => DWRITE_FONT_WEIGHT_SEMI_BOLD,
        FontWeight::Bold => DWRITE_FONT_WEIGHT_BOLD,
    };
    unsafe {
        let f = FACTORIES
            .dwrite
            .CreateTextFormat(
                PCWSTR(font.as_ptr()),
                None,
                w,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                size.max(6.0),
                PCWSTR(locale.as_ptr()),
            )
            .or_else(|_| {
                let fallback = to_wide(DEFAULT_FONT_FAMILY);
                FACTORIES.dwrite.CreateTextFormat(
                    PCWSTR(fallback.as_ptr()),
                    None,
                    w,
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    size.max(6.0),
                    PCWSTR(locale.as_ptr()),
                )
            })
            .expect("CreateTextFormat");
        let _ = f.SetTextAlignment(match align {
            TextAlign::Left => DWRITE_TEXT_ALIGNMENT_LEADING,
            TextAlign::Center => DWRITE_TEXT_ALIGNMENT_CENTER,
            TextAlign::Right => DWRITE_TEXT_ALIGNMENT_TRAILING,
        });
        let _ = f.SetParagraphAlignment(if vcenter {
            DWRITE_PARAGRAPH_ALIGNMENT_CENTER
        } else {
            DWRITE_PARAGRAPH_ALIGNMENT_NEAR
        });
        let _ = f.SetWordWrapping(if wrap {
            DWRITE_WORD_WRAPPING_WRAP
        } else {
            DWRITE_WORD_WRAPPING_NO_WRAP
        });
        let trim = DWRITE_TRIMMING {
            granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
            delimiter: 0,
            delimiterCount: 0,
        };
        if let Ok(ellipsis) = FACTORIES.dwrite.CreateEllipsisTrimmingSign(&f) {
            let _ = f.SetTrimming(&trim, &ellipsis);
        }
        f
    }
}

pub fn measure_text(text: &str, size: f32, weight: FontWeight, max_w: f32) -> (f32, f32) {
    if text.is_empty() {
        return (0.0, size * 1.3);
    }
    let fmt = text_format(size, weight, TextAlign::Left, false, max_w < 10_000.0);
    let wide: Vec<u16> = text.encode_utf16().collect();
    unsafe {
        if let Ok(layout) = FACTORIES
            .dwrite
            .CreateTextLayout(&wide, &fmt, max_w, 4096.0)
        {
            let mut m = Default::default();
            if layout.GetMetrics(&mut m).is_ok() {
                return (m.widthIncludingTrailingWhitespace.ceil(), m.height.ceil());
            }
        }
    }
    ((text.chars().count() as f32) * size * 0.6, size * 1.35)
}

static FONT_SCALE_BITS: AtomicU32 = AtomicU32::new(1.30f32.to_bits());

pub fn set_global_font_scale(scale: f32) {
    let clamped = scale.clamp(0.8, 2.0);
    FONT_SCALE_BITS.store(clamped.to_bits(), Ordering::Relaxed);
}

pub fn global_font_scale() -> f32 {
    f32::from_bits(FONT_SCALE_BITS.load(Ordering::Relaxed)).clamp(0.8, 2.0)
}

static GLOBAL_PALETTE: Lazy<Mutex<Palette>> =
    Lazy::new(|| Mutex::new(Palette::for_theme("glass_dark")));

pub fn set_global_palette(pal: Palette) {
    *GLOBAL_PALETTE.lock() = pal;
}

pub fn global_palette() -> Palette {
    *GLOBAL_PALETTE.lock()
}

pub fn window_dpi(hwnd: HWND) -> f32 {
    unsafe {
        if !hwnd.0.is_null() {
            let d = GetDpiForWindow(hwnd);
            if d > 0 {
                return d as f32;
            }
        }
    }
    do_core::native::get_system_dpi() as f32
}

pub fn window_scale(hwnd: HWND) -> f32 {
    window_dpi(hwnd) / 96.0
}

pub fn effective_dpi(hwnd: HWND) -> f32 {
    window_dpi(hwnd) * global_font_scale()
}

pub fn effective_scale(hwnd: HWND) -> f32 {
    effective_dpi(hwnd) / 96.0
}

#[inline]
pub fn to_d2d_color(c: Rgba) -> D2D1_COLOR_F {
    let (r, g, b, a) = c.to_f32_rgba();
    D2D1_COLOR_F { r, g, b, a }
}

// =========================================================================
// LayeredSurface (Per-pixel alpha UpdateLayeredWindow + Direct2D DC Target)
// =========================================================================

pub struct LayeredSurface {
    hdc: HDC,
    hbmp: HBITMAP,
    old_obj: HGDIOBJ,
    bits: *mut u8,
    width: i32,
    height: i32,
    rt: ID2D1DCRenderTarget,
}

impl LayeredSurface {
    pub fn new(width: i32, height: i32) -> Result<Self> {
        let w = width.max(1);
        let h = height.max(1);
        unsafe {
            let props = D2D1_RENDER_TARGET_PROPERTIES {
                r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: 96.0,
                dpiY: 96.0,
                ..Default::default()
            };
            let rt = d2d_factory().CreateDCRenderTarget(&props)?;
            // ClearType on a premultiplied-alpha UpdateLayeredWindow target produces broken/hollow
            // subpixel fringes over transparent areas; Grayscale AA yields crisp solid glyphs.
            rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            let hdc = CreateCompatibleDC(HDC::default());
            let (hbmp, old_obj, bits) = create_dib_into_dc(hdc, w, h)?;
            Ok(Self {
                hdc,
                hbmp,
                old_obj,
                bits,
                width: w,
                height: h,
                rt,
            })
        }
    }

    pub fn width(&self) -> i32 {
        self.width
    }

    pub fn height(&self) -> i32 {
        self.height
    }

    pub fn resize(&mut self, width: i32, height: i32) -> Result<()> {
        let w = width.max(1);
        let h = height.max(1);
        if w == self.width && h == self.height {
            return Ok(());
        }
        unsafe {
            SelectObject(self.hdc, self.old_obj);
            let _ = DeleteObject(self.hbmp);
            let (hbmp, old_obj, bits) = create_dib_into_dc(self.hdc, w, h)?;
            self.hbmp = hbmp;
            self.old_obj = old_obj;
            self.bits = bits;
            self.width = w;
            self.height = h;
        }
        Ok(())
    }

    pub fn begin_draw(&self) -> Result<ID2D1RenderTarget> {
        unsafe {
            let len = (self.width as usize) * (self.height as usize) * 4;
            std::ptr::write_bytes(self.bits, 0, len);
            let rc = RECT {
                left: 0,
                top: 0,
                right: self.width,
                bottom: self.height,
            };
            self.rt.BindDC(self.hdc, &rc)?;
            self.rt.BeginDraw();
            self.rt.Clear(Some(&D2D1_COLOR_F {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 0.0,
            }));
            Ok(self.rt.cast()?)
        }
    }

    pub fn end_and_present(&self, hwnd: HWND, x: i32, y: i32) -> Result<()> {
        unsafe {
            self.rt.EndDraw(None, None)?;
            let dst_pt = POINT { x, y };
            let src_pt = POINT { x: 0, y: 0 };
            let sz = SIZE {
                cx: self.width,
                cy: self.height,
            };
            let blend = BLENDFUNCTION {
                BlendOp: 0, // AC_SRC_OVER
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: 1, // AC_SRC_ALPHA
            };
            let _ = UpdateLayeredWindow(
                hwnd,
                HDC::default(),
                Some(&dst_pt),
                Some(&sz),
                self.hdc,
                Some(&src_pt),
                windows::Win32::Foundation::COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            );
        }
        Ok(())
    }

    pub fn set_dpi(&self, dpi: f32) {
        unsafe {
            self.rt.SetDpi(dpi, dpi);
        }
    }

    /// Finish Direct2D drawing on this offscreen DIB and copy out straight BGRA32 pixels
    /// (with opaque alpha = 255 when composited over an opaque background).
    pub fn end_and_copy_bgra(&self) -> Result<Vec<u8>> {
        unsafe {
            self.rt.EndDraw(None, None)?;
            let len = (self.width as usize) * (self.height as usize) * 4;
            let src = std::slice::from_raw_parts(self.bits, len);
            let mut out = vec![0u8; len];
            for i in (0..len).step_by(4) {
                let b = src[i];
                let g = src[i + 1];
                let r = src[i + 2];
                let a = src[i + 3];
                if a == 255 || a == 0 {
                    out[i] = b;
                    out[i + 1] = g;
                    out[i + 2] = r;
                    out[i + 3] = a;
                } else {
                    let af = a as f32 / 255.0;
                    out[i] = ((b as f32 / af).min(255.0)) as u8;
                    out[i + 1] = ((g as f32 / af).min(255.0)) as u8;
                    out[i + 2] = ((r as f32 / af).min(255.0)) as u8;
                    out[i + 3] = a;
                }
            }
            Ok(out)
        }
    }
}

impl Drop for LayeredSurface {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.hdc, self.old_obj);
            let _ = DeleteObject(self.hbmp);
            let _ = DeleteDC(self.hdc);
        }
    }
}

unsafe fn create_dib_into_dc(hdc: HDC, w: i32, h: i32) -> Result<(HBITMAP, HGDIOBJ, *mut u8)> {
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
    let mut bits: *mut c_void = std::ptr::null_mut();
    let hbmp = CreateDIBSection(hdc, &bmi, DIB_RGB_COLORS, &mut bits, None, 0)?;
    let old = SelectObject(hdc, hbmp);
    Ok((hbmp, old, bits as *mut u8))
}

// =========================================================================
// HwndSurface (Hardware-accelerated ID2D1HwndRenderTarget for Tool Windows)
// =========================================================================

pub struct HwndSurface {
    rt: ID2D1HwndRenderTarget,
    hwnd: HWND,
    width: u32,
    height: u32,
    scaled: bool,
}

impl HwndSurface {
    pub fn new(hwnd: HWND, width: u32, height: u32) -> Result<Self> {
        let dpi = effective_dpi(hwnd);
        Self::new_with_dpi(hwnd, width, height, dpi, true)
    }

    pub fn new_unscaled(hwnd: HWND, width: u32, height: u32) -> Result<Self> {
        Self::new_with_dpi(hwnd, width, height, 96.0, false)
    }

    fn new_with_dpi(hwnd: HWND, width: u32, height: u32, dpi: f32, scaled: bool) -> Result<Self> {
        let w = width.max(1);
        let h = height.max(1);
        unsafe {
            let rt_props = D2D1_RENDER_TARGET_PROPERTIES {
                dpiX: dpi,
                dpiY: dpi,
                ..Default::default()
            };
            let hwnd_props = D2D1_HWND_RENDER_TARGET_PROPERTIES {
                hwnd,
                pixelSize: D2D_SIZE_U { width: w, height: h },
                presentOptions: D2D1_PRESENT_OPTIONS_NONE,
            };
            let rt = d2d_factory().CreateHwndRenderTarget(&rt_props, &hwnd_props)?;
            Ok(Self {
                rt,
                hwnd,
                width: w,
                height: h,
                scaled,
            })
        }
    }

    pub fn set_dpi(&self, dpi: f32) {
        unsafe {
            self.rt.SetDpi(dpi, dpi);
        }
    }

    pub fn resize(&mut self, width: u32, height: u32) {
        let w = width.max(1);
        let h = height.max(1);
        if w == self.width && h == self.height {
            return;
        }
        self.width = w;
        self.height = h;
        unsafe {
            let _ = self.rt.Resize(&D2D_SIZE_U { width: w, height: h });
        }
    }

    pub fn begin_draw(&self, bg: Rgba) -> Result<ID2D1RenderTarget> {
        unsafe {
            if !self.hwnd.0.is_null() {
                let mut crc = RECT::default();
                if GetClientRect(self.hwnd, &mut crc).is_ok() {
                    let cw = crc.right.max(1) as u32;
                    let ch = crc.bottom.max(1) as u32;
                    let cur_sz = self.rt.GetPixelSize();
                    if cur_sz.width != cw || cur_sz.height != ch {
                        let _ = self.rt.Resize(&D2D_SIZE_U { width: cw, height: ch });
                    }
                }
                if self.scaled {
                    let dpi = effective_dpi(self.hwnd);
                    self.rt.SetDpi(dpi, dpi);
                }
            }
            self.rt.BeginDraw();
            self.rt.Clear(Some(&to_d2d_color(bg)));
            Ok(self.rt.cast()?)
        }
    }

    pub fn end_draw(&self) -> Result<()> {
        unsafe {
            self.rt.EndDraw(None, None)?;
        }
        Ok(())
    }
}

// =========================================================================
// Rich Direct2D Drawing Helpers
// =========================================================================

pub struct Painter<'a> {
    pub rt: &'a ID2D1RenderTarget,
}

impl<'a> Painter<'a> {
    pub fn new(rt: &'a ID2D1RenderTarget) -> Self {
        Self { rt }
    }

    fn brush(&self, color: Rgba) -> Option<ID2D1SolidColorBrush> {
        unsafe { self.rt.CreateSolidColorBrush(&to_d2d_color(color), None).ok() }
    }

    pub fn fill_rect(&self, x: f32, y: f32, w: f32, h: f32, color: Rgba) {
        if color.a == 0 || w <= 0.0 || h <= 0.0 {
            return;
        }
        if let Some(b) = self.brush(color) {
            let r = D2D_RECT_F {
                left: x,
                top: y,
                right: x + w,
                bottom: y + h,
            };
            unsafe {
                self.rt.FillRectangle(&r, &b);
            }
        }
    }

    pub fn fill_rounded_rect(&self, x: f32, y: f32, w: f32, h: f32, radius: f32, color: Rgba) {
        if color.a == 0 || w <= 0.0 || h <= 0.0 {
            return;
        }
        if let Some(b) = self.brush(color) {
            let rr = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: x,
                    top: y,
                    right: x + w,
                    bottom: y + h,
                },
                radiusX: radius,
                radiusY: radius,
            };
            unsafe {
                self.rt.FillRoundedRectangle(&rr, &b);
            }
        }
    }

    pub fn stroke_rounded_rect(
        &self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        radius: f32,
        color: Rgba,
        stroke_w: f32,
        dashed: bool,
    ) {
        if color.a == 0 || w <= 0.0 || h <= 0.0 {
            return;
        }
        if let Some(b) = self.brush(color) {
            let rr = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: x,
                    top: y,
                    right: x + w,
                    bottom: y + h,
                },
                radiusX: radius,
                radiusY: radius,
            };
            let style = if dashed {
                FACTORIES.dash_style.as_ref()
            } else {
                None
            };
            unsafe {
                self.rt.DrawRoundedRectangle(&rr, &b, stroke_w, style);
            }
        }
    }

    /// v1.32.37 Frosted Glass Panel with alpha=1 hit layer, rounded rect, 1px inner sheen & theme border
    pub fn fill_frosted_panel(
        &self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        radius: f32,
        opacity_pct: i32,
        pal: &Palette,
        drop_highlight: bool,
    ) {
        let op = opacity_pct.clamp(0, 100);
        // Ensure at least alpha=1 so WS_EX_LAYERED captures mouse hit-testing
        let bg_alpha = if op == 0 {
            1u8
        } else {
            ((op as f32 / 100.0) * 245.0).round().clamp(1.0, 248.0) as u8
        };
        self.fill_rounded_rect(x, y, w, h, radius, pal.panel_bg.with_alpha(bg_alpha));

        // 1px subtle glass inner highlight sheen when opacity >= 15%
        if op >= 15 {
            let sheen = if pal.is_dark {
                Rgba::argb(28, 255, 255, 255)
            } else {
                Rgba::argb(120, 255, 255, 255)
            };
            self.stroke_rounded_rect(x + 1.0, y + 1.0, (w - 2.0).max(1.0), (h - 2.0).max(1.0), (radius - 1.0).max(0.0), sheen, 1.0, false);
        }

        let border = if drop_highlight {
            pal.accent
        } else if op == 0 {
            pal.border_clear
        } else {
            palette::mix(pal.border_clear, pal.panel_border, op as f64 / 100.0)
        };
        let bw = if drop_highlight { 2.0 } else { 1.0 };
        self.stroke_rounded_rect(x + 0.5, y + 0.5, (w - 1.0).max(1.0), (h - 1.0).max(1.0), radius, border, bw, false);
    }

    pub fn draw_line(&self, x1: f32, y1: f32, x2: f32, y2: f32, color: Rgba, stroke_w: f32) {
        if color.a == 0 {
            return;
        }
        if let Some(b) = self.brush(color) {
            unsafe {
                self.rt.DrawLine(
                    D2D_POINT_2F { x: x1, y: y1 },
                    D2D_POINT_2F { x: x2, y: y2 },
                    &b,
                    stroke_w,
                    FACTORIES.round_style.as_ref(),
                );
            }
        }
    }

    pub fn fill_ellipse(&self, cx: f32, cy: f32, rx: f32, ry: f32, color: Rgba) {
        if color.a == 0 || rx <= 0.0 || ry <= 0.0 {
            return;
        }
        if let Some(b) = self.brush(color) {
            let el = D2D1_ELLIPSE {
                point: D2D_POINT_2F { x: cx, y: cy },
                radiusX: rx,
                radiusY: ry,
            };
            unsafe {
                self.rt.FillEllipse(&el, &b);
            }
        }
    }

    pub fn stroke_ellipse(&self, cx: f32, cy: f32, rx: f32, ry: f32, color: Rgba, stroke_w: f32) {
        if color.a == 0 || rx <= 0.0 || ry <= 0.0 {
            return;
        }
        if let Some(b) = self.brush(color) {
            let el = D2D1_ELLIPSE {
                point: D2D_POINT_2F { x: cx, y: cy },
                radiusX: rx,
                radiusY: ry,
            };
            unsafe {
                self.rt.DrawEllipse(&el, &b, stroke_w, None);
            }
        }
    }

    /// Circular progress arc starting at 12 o'clock (-90°), fraction in `0.0..=1.0`
    pub fn draw_progress_arc(
        &self,
        cx: f32,
        cy: f32,
        radius: f32,
        fraction: f32,
        color: Rgba,
        stroke_w: f32,
    ) {
        let f = fraction.clamp(0.0, 1.0);
        if f <= 0.005 {
            return;
        }
        if f >= 0.995 {
            self.stroke_ellipse(cx, cy, radius, radius, color, stroke_w);
            return;
        }
        let start_angle = -std::f32::consts::FRAC_PI_2;
        let end_angle = start_angle + f * std::f32::consts::TAU;
        let sx = cx + radius * start_angle.cos();
        let sy = cy + radius * start_angle.sin();
        let ex = cx + radius * end_angle.cos();
        let ey = cy + radius * end_angle.sin();

        unsafe {
            let Ok(geo) = d2d_factory().CreatePathGeometry() else { return };
            let Ok(sink) = geo.Open() else { return };
            sink.BeginFigure(D2D_POINT_2F { x: sx, y: sy }, D2D1_FIGURE_BEGIN_HOLLOW);
            sink.AddArc(&D2D1_ARC_SEGMENT {
                point: D2D_POINT_2F { x: ex, y: ey },
                size: windows::Win32::Graphics::Direct2D::Common::D2D_SIZE_F {
                    width: radius,
                    height: radius,
                },
                rotationAngle: 0.0,
                sweepDirection: D2D1_SWEEP_DIRECTION_CLOCKWISE,
                arcSize: if f > 0.5 {
                    D2D1_ARC_SIZE_LARGE
                } else {
                    D2D1_ARC_SIZE_SMALL
                },
            });
            sink.EndFigure(D2D1_FIGURE_END_OPEN);
            let _ = sink.Close();
            if let Some(b) = self.brush(color) {
                self.rt
                    .DrawGeometry(&geo, &b, stroke_w, FACTORIES.round_style.as_ref());
            }
        }
    }

    pub fn draw_polyline(&self, pts: &[(f32, f32)], color: Rgba, stroke_w: f32) {
        if pts.len() < 2 || color.a == 0 {
            return;
        }
        unsafe {
            let Ok(geo) = d2d_factory().CreatePathGeometry() else { return };
            let Ok(sink) = geo.Open() else { return };
            sink.BeginFigure(
                D2D_POINT_2F {
                    x: pts[0].0,
                    y: pts[0].1,
                },
                D2D1_FIGURE_BEGIN_HOLLOW,
            );
            for &(px, py) in &pts[1..] {
                sink.AddLine(D2D_POINT_2F { x: px, y: py });
            }
            sink.EndFigure(D2D1_FIGURE_END_OPEN);
            let _ = sink.Close();
            if let Some(b) = self.brush(color) {
                self.rt
                    .DrawGeometry(&geo, &b, stroke_w, FACTORIES.round_style.as_ref());
            }
        }
    }

    pub fn fill_polygon(&self, pts: &[(f32, f32)], color: Rgba) {
        if pts.len() < 3 || color.a == 0 {
            return;
        }
        unsafe {
            let Ok(geo) = d2d_factory().CreatePathGeometry() else { return };
            let Ok(sink) = geo.Open() else { return };
            sink.BeginFigure(
                D2D_POINT_2F {
                    x: pts[0].0,
                    y: pts[0].1,
                },
                D2D1_FIGURE_BEGIN_FILLED,
            );
            for &(px, py) in &pts[1..] {
                sink.AddLine(D2D_POINT_2F { x: px, y: py });
            }
            sink.EndFigure(D2D1_FIGURE_END_CLOSED);
            let _ = sink.Close();
            if let Some(b) = self.brush(color) {
                self.rt.FillGeometry(&geo, &b, None);
            }
        }
    }

    pub fn draw_text_family(
        &self,
        family: &str,
        text: &str,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        size: f32,
        weight: FontWeight,
        color: Rgba,
        align: TextAlign,
        vcenter: bool,
        wrap: bool,
    ) {
        if text.is_empty() || color.a == 0 || w <= 0.0 || h <= 0.0 {
            return;
        }
        let fmt = build_text_format(family, size, weight, align, vcenter, wrap);
        let wide: Vec<u16> = text.encode_utf16().collect();
        if let Some(b) = self.brush(color) {
            let rc = D2D_RECT_F {
                left: x,
                top: y,
                right: x + w,
                bottom: y + h,
            };
            unsafe {
                self.rt
                    .DrawText(&wide, &fmt, &rc, &b, D2D1_DRAW_TEXT_OPTIONS_CLIP, Default::default());
            }
        }
    }

    pub fn draw_text(
        &self,
        text: &str,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        size: f32,
        weight: FontWeight,
        color: Rgba,
        align: TextAlign,
        vcenter: bool,
        wrap: bool,
    ) {
        if text.is_empty() || color.a == 0 || w <= 0.0 || h <= 0.0 {
            return;
        }
        let fmt = text_format(size, weight, align, vcenter, wrap);
        let wide: Vec<u16> = text.encode_utf16().collect();
        if let Some(b) = self.brush(color) {
            let rc = D2D_RECT_F {
                left: x,
                top: y,
                right: x + w,
                bottom: y + h,
            };
            unsafe {
                self.rt
                    .DrawText(&wide, &fmt, &rc, &b, D2D1_DRAW_TEXT_OPTIONS_CLIP, windows::Win32::Graphics::DirectWrite::DWRITE_MEASURING_MODE_NATURAL);
            }
        }
    }

    /// Crisp single-offset drop shadow text (avoids 4-way halo double-vision blur on HiDPI)
    pub fn draw_glow_text(
        &self,
        text: &str,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        size: f32,
        weight: FontWeight,
        fg: Rgba,
        glow: Rgba,
        align: TextAlign,
        vcenter: bool,
        wrap: bool,
    ) {
        if glow.a > 8 {
            let sa = ((glow.a as f32) * 0.72).round().clamp(0.0, 220.0) as u8;
            self.draw_text(
                text,
                x + 0.5,
                y + 0.85,
                w,
                h,
                size,
                weight,
                glow.with_alpha(sa),
                align,
                vcenter,
                wrap,
            );
        }
        self.draw_text(text, x, y, w, h, size, weight, fg, align, vcenter, wrap);
    }

    pub fn draw_bgra_bitmap(
        &self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        src_w: u32,
        src_h: u32,
        bgra: &[u8],
        opacity: f32,
    ) {
        if src_w == 0 || src_h == 0 || bgra.len() < (src_w as usize) * (src_h as usize) * 4 {
            return;
        }
        unsafe {
            let props = D2D1_BITMAP_PROPERTIES {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: 96.0,
                dpiY: 96.0,
            };
            let bmp: windows::core::Result<ID2D1Bitmap> = self.rt.CreateBitmap(
                D2D_SIZE_U {
                    width: src_w,
                    height: src_h,
                },
                Some(bgra.as_ptr() as *const _),
                src_w * 4,
                &props,
            );
            if let Ok(b) = bmp {
                let dst = D2D_RECT_F {
                    left: x,
                    top: y,
                    right: x + w,
                    bottom: y + h,
                };
                self.rt.DrawBitmap(
                    &b,
                    Some(&dst),
                    opacity.clamp(0.0, 1.0),
                    D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                    None,
                );
            }
        }
    }

    pub fn push_clip(&self, x: f32, y: f32, w: f32, h: f32) {
        unsafe {
            let rc = D2D_RECT_F {
                left: x,
                top: y,
                right: x + w,
                bottom: y + h,
            };
            self.rt
                .PushAxisAlignedClip(&rc, windows::Win32::Graphics::Direct2D::D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
        }
    }

    pub fn pop_clip(&self) {
        unsafe {
            self.rt.PopAxisAlignedClip();
        }
    }

    /// Crisp vector weather glyph matching `Ui/WeatherGlyph.cs`
    pub fn draw_weather_glyph(&self, weather: &str, x: f32, y: f32, size: f32, accent: Rgba, fg: Rgba) {
        let cx = x + size * 0.5;
        let cy = y + size * 0.5;
        let r = size * 0.24;
        if weather.contains('雷') {
            self.fill_ellipse(cx - r * 0.4, cy - r * 0.3, r * 1.0, r * 0.7, fg.with_alpha(200));
            self.fill_ellipse(cx + r * 0.5, cy - r * 0.2, r * 0.85, r * 0.65, fg.with_alpha(200));
            let bolt = [
                (cx + 1.0, cy - 1.0),
                (cx - 3.0, cy + r * 1.1),
                (cx + 1.0, cy + r * 1.1),
                (cx - 1.0, cy + r * 2.1),
            ];
            self.draw_polyline(&bolt, Rgba::rgb(0xFB, 0xBF, 0x24), 1.8);
        } else if weather.contains('雪') {
            self.fill_ellipse(cx, cy - r * 0.35, r * 1.1, r * 0.72, fg.with_alpha(190));
            for dx in [-r * 0.7, 0.0, r * 0.7] {
                self.fill_ellipse(cx + dx, cy + r * 1.15, 1.8, 1.8, Rgba::rgb(0xBF, 0xDB, 0xFE));
            }
        } else if weather.contains('雨') {
            self.fill_ellipse(cx - r * 0.3, cy - r * 0.35, r * 1.0, r * 0.7, fg.with_alpha(200));
            self.fill_ellipse(cx + r * 0.45, cy - r * 0.25, r * 0.85, r * 0.62, fg.with_alpha(200));
            for dx in [-r * 0.6, 0.0, r * 0.6] {
                self.draw_line(
                    cx + dx,
                    cy + r * 0.55,
                    cx + dx - 1.8,
                    cy + r * 1.5,
                    accent,
                    1.6,
                );
            }
        } else if weather.contains('雾') || weather.contains('霾') {
            for i in 0..3 {
                let ly = cy - r * 0.8 + (i as f32) * (r * 0.8);
                self.draw_line(x + size * 0.16, ly, x + size * 0.84, ly, fg.with_alpha(190), 2.0);
            }
        } else if weather.contains('云') || weather.contains('阴') {
            if weather.contains("多云") {
                self.fill_ellipse(cx + r * 0.55, cy - r * 0.55, r * 0.75, r * 0.75, Rgba::rgb(0xFB, 0xBF, 0x24));
            }
            self.fill_ellipse(cx - r * 0.3, cy + r * 0.15, r * 1.05, r * 0.72, fg.with_alpha(210));
            self.fill_ellipse(cx + r * 0.5, cy + r * 0.25, r * 0.85, r * 0.62, fg.with_alpha(210));
        } else {
            // Sunny
            let sun = Rgba::rgb(0xFB, 0xBF, 0x24);
            self.fill_ellipse(cx, cy, r * 0.95, r * 0.95, sun);
            for i in 0..8 {
                let ang = (i as f32) * std::f32::consts::FRAC_PI_4;
                self.draw_line(
                    cx + ang.cos() * (r * 1.35),
                    cy + ang.sin() * (r * 1.35),
                    cx + ang.cos() * (r * 1.8),
                    cy + ang.sin() * (r * 1.8),
                    sun,
                    1.5,
                );
            }
        }
    }
}

/// Suppress unused import warnings for IDWriteTextLayout
#[allow(dead_code)]
fn _keep_layout(_: Option<IDWriteTextLayout>) {}
