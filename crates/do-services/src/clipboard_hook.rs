use do_core::clipboard_store::{self, ClipboardEntry, ClipboardStore};
use do_core::screenshot::set_clipboard_raw;
use image::{ImageBuffer, Rgba, RgbaImage};
use std::io::Cursor;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::thread;
use std::time::Duration;
use windows::Win32::Foundation::{HGLOBAL, HWND};
use windows::Win32::Graphics::Gdi::BITMAPINFOHEADER;
use windows::Win32::System::DataExchange::{
    AddClipboardFormatListener, CloseClipboard, GetClipboardData, GetClipboardSequenceNumber,
    IsClipboardFormatAvailable, OpenClipboard, RemoveClipboardFormatListener,
};
use windows::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP,
    VIRTUAL_KEY,
};

pub const WM_CLIPBOARDUPDATE: u32 = 0x031D;
const CF_DIB: u32 = 8;
const CF_UNICODETEXT: u32 = 13;

pub struct ClipboardHook {
    hwnd: HWND,
    suppress_seq: AtomicU32,
    pasting: AtomicBool,
}

impl ClipboardHook {
    pub fn attach(hwnd: HWND) -> Self {
        unsafe {
            let _ = AddClipboardFormatListener(hwnd);
        }
        Self {
            hwnd,
            suppress_seq: AtomicU32::new(0),
            pasting: AtomicBool::new(false),
        }
    }

    pub fn detach(&self) {
        if !self.hwnd.0.is_null() {
            unsafe {
                let _ = RemoveClipboardFormatListener(self.hwnd);
            }
        }
    }

    pub fn on_clipboard_update(&self, store: &ClipboardStore, enabled: bool) -> bool {
        if !enabled {
            return false;
        }
        let seq = unsafe { GetClipboardSequenceNumber() };
        let sup = self.suppress_seq.load(Ordering::Relaxed);
        if seq != 0 && seq == sup {
            return false;
        }

        if let Some(text) = read_clipboard_text(self.hwnd) {
            if !text.is_empty() {
                return store.record_text(&text);
            }
        }
        if let Some((png, w, h)) = read_clipboard_image_png(self.hwnd) {
            return store.record_image(&png, w as i32, h as i32);
        }
        false
    }

    pub fn set_entry_silent(&self, entry: &ClipboardEntry) -> bool {
        let ok = if entry.is_image() {
            let path = ClipboardStore::image_full_path(&entry.image_file);
            if let Some(dib) = clipboard_store::load_png_as_dib(&path) {
                set_clipboard_raw(self.hwnd, CF_DIB, &dib)
            } else {
                false
            }
        } else {
            let mut utf16: Vec<u16> = entry.text.encode_utf16().collect();
            utf16.push(0);
            let bytes: Vec<u8> = utf16.iter().flat_map(|w| w.to_le_bytes()).collect();
            set_clipboard_raw(self.hwnd, CF_UNICODETEXT, &bytes)
        };
        if ok {
            let seq = unsafe { GetClipboardSequenceNumber() };
            self.suppress_seq.store(seq, Ordering::SeqCst);
        }
        ok
    }

    pub fn paste_entry_async(&self, entry: ClipboardEntry, keep_held_ctrl: bool) {
        if self.pasting.swap(true, Ordering::SeqCst) {
            return;
        }
        let mut written = false;
        for _ in 0..10 {
            if self.set_entry_silent(&entry) {
                written = true;
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
        if written {
            // Wait briefly for Alt to be released
            for _ in 0..10 {
                let alt_down = (do_core::hotkeys::current_live_mods() & do_core::hotkeys::MOD_ALT) != 0
                    || unsafe { (GetKeyState(0x12) as u16 & 0x8000) != 0 };
                if !alt_down {
                    break;
                }
                thread::sleep(Duration::from_millis(20));
            }
            thread::sleep(Duration::from_millis(25));
            send_ctrl_v(keep_held_ctrl);
        }
        self.pasting.store(false, Ordering::SeqCst);
    }
}

impl Drop for ClipboardHook {
    fn drop(&mut self) {
        self.detach();
    }
}

fn send_ctrl_v(keep_held_ctrl: bool) {
    unsafe {
        let ctrl_down = (do_core::hotkeys::current_live_mods() & do_core::hotkeys::MOD_CONTROL) != 0
            || (((GetKeyState(0x11) as u16)
                | (GetKeyState(0xA2) as u16)
                | (GetKeyState(0xA3) as u16))
                & 0x8000
                != 0);

        let mut inputs: Vec<INPUT> = Vec::with_capacity(8);
        let key_evt = |vk: u16, up: bool| INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VIRTUAL_KEY(vk),
                    dwFlags: if up { KEYEVENTF_KEYUP } else { Default::default() },
                    ..Default::default()
                },
            },
        };

        // Release Alt & Shift so they don't interfere
        inputs.push(key_evt(0xA4, true)); // VK_LMENU
        inputs.push(key_evt(0xA5, true)); // VK_RMENU
        inputs.push(key_evt(0xA0, true)); // VK_LSHIFT
        inputs.push(key_evt(0xA1, true)); // VK_RSHIFT

        if keep_held_ctrl && ctrl_down {
            inputs.push(key_evt(b'V' as u16, false));
            inputs.push(key_evt(b'V' as u16, true));
        } else {
            inputs.push(key_evt(0xA2, false)); // VK_LCONTROL down
            inputs.push(key_evt(b'V' as u16, false));
            inputs.push(key_evt(b'V' as u16, true));
            inputs.push(key_evt(0xA2, true)); // VK_LCONTROL up
        }

        SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
    }
}

fn read_clipboard_text(owner: HWND) -> Option<String> {
    unsafe {
        if IsClipboardFormatAvailable(CF_UNICODETEXT).is_err() {
            return None;
        }
        if OpenClipboard(owner).is_err() {
            return None;
        }
        let result = (|| {
            let h = GetClipboardData(CF_UNICODETEXT).ok()?;
            let hg = HGLOBAL(h.0);
            let sz = GlobalSize(hg);
            if sz < 2 {
                return None;
            }
            let ptr = GlobalLock(hg) as *const u16;
            if ptr.is_null() {
                return None;
            }
            let max_words = sz / 2;
            let slice = std::slice::from_raw_parts(ptr, max_words);
            let end = slice.iter().position(|&w| w == 0).unwrap_or(max_words);
            let text = String::from_utf16_lossy(&slice[..end]);
            let _ = GlobalUnlock(hg);
            Some(text)
        })();
        let _ = CloseClipboard();
        result
    }
}

fn read_clipboard_image_png(owner: HWND) -> Option<(Vec<u8>, u32, u32)> {
    unsafe {
        if IsClipboardFormatAvailable(CF_DIB).is_err() {
            return None;
        }
        if OpenClipboard(owner).is_err() {
            return None;
        }
        let result = (|| {
            let h = GetClipboardData(CF_DIB).ok()?;
            let hg = HGLOBAL(h.0);
            let sz = GlobalSize(hg);
            if sz < std::mem::size_of::<BITMAPINFOHEADER>() {
                return None;
            }
            let ptr = GlobalLock(hg) as *const u8;
            if ptr.is_null() {
                return None;
            }
            let raw = std::slice::from_raw_parts(ptr, sz).to_vec();
            let _ = GlobalUnlock(hg);
            dib_to_png(&raw)
        })();
        let _ = CloseClipboard();
        result
    }
}

fn dib_to_png(dib: &[u8]) -> Option<(Vec<u8>, u32, u32)> {
    if dib.len() < 40 {
        return None;
    }
    let header_size = u32::from_le_bytes(dib[0..4].try_into().ok()?) as usize;
    let width = i32::from_le_bytes(dib[4..8].try_into().ok()?);
    let height_raw = i32::from_le_bytes(dib[8..12].try_into().ok()?);
    let bpp = u16::from_le_bytes(dib[14..16].try_into().ok()?);
    let compression = u32::from_le_bytes(dib[16..20].try_into().ok()?);

    if width <= 0 || height_raw == 0 || (bpp != 24 && bpp != 32) {
        return None;
    }
    // BI_RGB=0 or BI_BITFIELDS=3
    let extra_masks = if compression == 3 && header_size == 40 {
        12usize
    } else {
        0usize
    };
    let pixel_off = header_size + extra_masks;
    if pixel_off >= dib.len() {
        return None;
    }
    let w = width as u32;
    let h = height_raw.unsigned_abs();
    let bottom_up = height_raw > 0;
    let bytes_pp = (bpp / 8) as usize;
    let row_stride = ((w as usize) * bytes_pp + 3) & !3;

    let mut img: RgbaImage = ImageBuffer::new(w, h);
    let pixels = &dib[pixel_off..];
    for y in 0..h {
        let src_y = if bottom_up { (h - 1 - y) as usize } else { y as usize };
        let row_start = src_y * row_stride;
        if row_start + (w as usize) * bytes_pp > pixels.len() {
            break;
        }
        for x in 0..w {
            let o = row_start + (x as usize) * bytes_pp;
            let b = pixels[o];
            let g = pixels[o + 1];
            let r = pixels[o + 2];
            img.put_pixel(x, y, Rgba([r, g, b, 255]));
        }
    }
    let mut out = Cursor::new(Vec::new());
    img.write_to(&mut out, image::ImageFormat::Png).ok()?;
    Some((out.into_inner(), w, h))
}
