use anyhow::{anyhow, Result};
use do_core::config::ScreenshotCfg;
use do_core::native::to_wide;
use do_core::screenshot as shot_core;
use flate2::read::DeflateDecoder;
use flate2::write::DeflateEncoder;
use flate2::Compression;
use image::codecs::gif::{GifEncoder, Repeat};
use image::{Delay, Frame, RgbaImage};
use parking_lot::Mutex;
use std::fs::{self, File};
use std::io::{BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};
use windows::core::PCWSTR;
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetDC, ReleaseDC,
    SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HDC, SRCCOPY,
};
use windows::Win32::Media::Audio::{
    eCapture, eConsole, eRender, IAudioCaptureClient, IAudioClient, IMMDeviceEnumerator,
    MMDeviceEnumerator, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_LOOPBACK, WAVEFORMATEX,
    WAVEFORMATEXTENSIBLE,
};
use windows::Win32::Media::MediaFoundation::{
    IMFAttributes, IMFSinkWriter, MFCreateAttributes, MFCreateMediaType, MFCreateMemoryBuffer,
    MFCreateSample, MFCreateSinkWriterFromURL, MFMediaType_Audio, MFMediaType_Video, MFShutdown,
    MFStartup, MFVideoFormat_H264, MFVideoFormat_RGB32, MFVideoInterlace_Progressive,
    MFAudioFormat_AAC, MFAudioFormat_PCM, MFSTARTUP_FULL, MF_LOW_LATENCY,
    MF_MT_AUDIO_AVG_BYTES_PER_SECOND, MF_MT_AUDIO_BITS_PER_SAMPLE, MF_MT_AUDIO_NUM_CHANNELS,
    MF_MT_AUDIO_SAMPLES_PER_SECOND, MF_MT_AVG_BITRATE, MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE,
    MF_MT_INTERLACE_MODE, MF_MT_MAJOR_TYPE, MF_MT_PIXEL_ASPECT_RATIO, MF_MT_SUBTYPE,
    MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, MF_SINK_WRITER_DISABLE_THROTTLING, MF_VERSION,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL,
    COINIT_MULTITHREADED,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DrawIconEx, GetCursorInfo, GetIconInfo, CURSORINFO, CURSOR_SHOWING, DI_NORMAL, ICONINFO,
};

pub const AUDIO_SAMPLE_RATE: u32 = 48_000;
pub const AUDIO_CHANNELS: u16 = 2;

#[derive(Debug, Clone)]
pub struct RecordOptions {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub fps: i32,
    pub capture_sys_audio: bool,
    pub capture_mic_audio: bool,
    pub include_cursor: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct FrameIndex {
    pub pts_ms: u64,
    pub offset: u64,
    pub len: usize,
}

pub struct RecordedClip {
    pub width: u32,
    pub height: u32,
    pub fps: i32,
    pub duration_ms: u64,
    pub frames: Vec<FrameIndex>,
    pub sys_pcm: Vec<i16>,
    pub mic_pcm: Vec<i16>,
    temp_dir: PathBuf,
    frames_path: PathBuf,
}

impl Drop for RecordedClip {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.temp_dir);
    }
}

/// Persistent sequential/random frame reader that keeps one File handle open
/// and caches the most recently decompressed frame offset (instant 0ms hit for
/// consecutive identical frames).
pub struct ClipFrameReader {
    file: BufReader<File>,
    width: u32,
    height: u32,
    last_offset: u64,
    last_len: usize,
    last_bgra: Vec<u8>,
}

impl ClipFrameReader {
    pub fn decode_entry(&mut self, entry: &FrameIndex) -> Option<&[u8]> {
        if entry.len == 0 {
            return None;
        }
        if !self.last_bgra.is_empty()
            && self.last_offset == entry.offset
            && self.last_len == entry.len
        {
            return Some(&self.last_bgra);
        }
        self.file.seek(SeekFrom::Start(entry.offset)).ok()?;
        let mut compressed = vec![0u8; entry.len];
        self.file.read_exact(&mut compressed).ok()?;
        let mut dec = DeflateDecoder::new(&compressed[..]);
        let expected = (self.width as usize) * (self.height as usize) * 4;
        self.last_bgra.clear();
        self.last_bgra.reserve(expected);
        dec.read_to_end(&mut self.last_bgra).ok()?;
        if self.last_bgra.len() == expected {
            self.last_offset = entry.offset;
            self.last_len = entry.len;
            Some(&self.last_bgra)
        } else {
            self.last_bgra.clear();
            self.last_len = 0;
            None
        }
    }
}

impl RecordedClip {
    pub fn open_reader(&self) -> Option<ClipFrameReader> {
        let f = File::open(&self.frames_path).ok()?;
        Some(ClipFrameReader {
            file: BufReader::with_capacity(256 * 1024, f),
            width: self.width,
            height: self.height,
            last_offset: u64::MAX,
            last_len: 0,
            last_bgra: Vec::new(),
        })
    }

    pub fn decode_frame(&self, idx: usize) -> Option<Vec<u8>> {
        let entry = self.frames.get(idx)?;
        let mut reader = self.open_reader()?;
        reader.decode_entry(entry).map(|s| s.to_vec())
    }

    pub fn frame_index_at_ms(&self, ms: u64) -> usize {
        if self.frames.is_empty() {
            return 0;
        }
        match self.frames.binary_search_by_key(&ms, |f| f.pts_ms) {
            Ok(i) => i,
            Err(i) => i.saturating_sub(1).min(self.frames.len() - 1),
        }
    }

    pub fn has_sys_audio(&self) -> bool {
        !self.sys_pcm.is_empty()
    }

    pub fn has_mic_audio(&self) -> bool {
        !self.mic_pcm.is_empty()
    }
}

pub struct RecordingHandle {
    paused: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    elapsed_ms: Arc<AtomicU64>,
    frame_count: Arc<AtomicU64>,
    worker: Mutex<Option<thread::JoinHandle<Result<RecordedClip>>>>,
}

impl RecordingHandle {
    pub fn set_paused(&self, p: bool) {
        self.paused.store(p, Ordering::SeqCst);
    }

    pub fn is_paused(&self) -> bool {
        self.paused.load(Ordering::Relaxed)
    }

    pub fn elapsed_ms(&self) -> u64 {
        self.elapsed_ms.load(Ordering::Relaxed)
    }

    pub fn frame_count(&self) -> u64 {
        self.frame_count.load(Ordering::Relaxed)
    }

    pub fn stop(self) -> Result<RecordedClip> {
        self.stop.store(true, Ordering::SeqCst);
        let handle = self
            .worker
            .lock()
            .take()
            .ok_or_else(|| anyhow!("录屏工作线程不存在"))?;
        handle
            .join()
            .map_err(|_| anyhow!("录屏工作线程异常退出"))?
    }
}

pub fn resolve_record_dir(cfg: &ScreenshotCfg) -> PathBuf {
    let raw = cfg.rec_save_dir.trim().trim_matches('"').trim();
    if raw.is_empty() {
        shot_core::resolve_dir(cfg)
    } else {
        PathBuf::from(raw)
    }
}

pub fn default_record_filename(ext: &str) -> String {
    let now = chrono::Local::now();
    format!("录屏_{}.{}", now.format("%Y%m%d_%H%M%S"), ext)
}

pub fn start_recording(opts: RecordOptions) -> Result<RecordingHandle> {
    let w = (opts.width & !1).max(2);
    let h = (opts.height & !1).max(2);
    let fps = opts.fps.clamp(5, 60);
    let paused = Arc::new(AtomicBool::new(false));
    let stop = Arc::new(AtomicBool::new(false));
    let elapsed_ms = Arc::new(AtomicU64::new(0));
    let frame_count = Arc::new(AtomicU64::new(0));

    let p_c = paused.clone();
    let s_c = stop.clone();
    let e_c = elapsed_ms.clone();
    let fc_c = frame_count.clone();

    let worker = thread::Builder::new()
        .name("ScreenRecorder".to_string())
        .spawn(move || run_capture_session(opts, w, h, fps, p_c, s_c, e_c, fc_c))?;

    Ok(RecordingHandle {
        paused,
        stop,
        elapsed_ms,
        frame_count,
        worker: Mutex::new(Some(worker)),
    })
}

#[allow(clippy::too_many_arguments)]
fn run_capture_session(
    opts: RecordOptions,
    w: u32,
    h: u32,
    fps: i32,
    paused: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    elapsed_ms: Arc<AtomicU64>,
    frame_count: Arc<AtomicU64>,
) -> Result<RecordedClip> {
    let stamp = format!(
        "da_rec_{}_{}",
        std::process::id(),
        chrono::Local::now().timestamp_millis()
    );
    let temp_dir = std::env::temp_dir().join(stamp);
    fs::create_dir_all(&temp_dir)?;
    let frames_path = temp_dir.join("frames.dat");
    let mut writer = BufWriter::new(File::create(&frames_path)?);

    let sys_pcm_arc = Arc::new(Mutex::new(Vec::<i16>::new()));
    let mic_pcm_arc = Arc::new(Mutex::new(Vec::<i16>::new()));

    let mut audio_threads = Vec::new();
    if opts.capture_sys_audio {
        let stop_a = stop.clone();
        let pause_a = paused.clone();
        let out_a = sys_pcm_arc.clone();
        audio_threads.push(
            thread::Builder::new()
                .name("WasapiSysLoopback".into())
                .spawn(move || capture_wasapi_audio(true, pause_a, stop_a, out_a))
                .ok(),
        );
    }
    if opts.capture_mic_audio {
        let stop_a = stop.clone();
        let pause_a = paused.clone();
        let out_a = mic_pcm_arc.clone();
        audio_threads.push(
            thread::Builder::new()
                .name("WasapiMicCapture".into())
                .spawn(move || capture_wasapi_audio(false, pause_a, stop_a, out_a))
                .ok(),
        );
    }

    let frame_period = Duration::from_nanos(1_000_000_000u64 / (fps as u64));
    let mut frames = Vec::new();
    let mut cursor_offset = 0u64;
    let mut prev_raw: Vec<u8> = Vec::new();
    let mut prev_offset = 0u64;
    let mut prev_len = 0usize;
    let mut active_ms = 0u64;
    let mut last_tick = Instant::now();

    unsafe {
        let screen_dc = GetDC(HWND::default());
        let mem_dc = CreateCompatibleDC(screen_dc);
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w as i32,
                biHeight: -(h as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
        let hbmp = CreateDIBSection(mem_dc, &bmi, DIB_RGB_COLORS, &mut bits, None, 0)?;
        let old = SelectObject(mem_dc, hbmp);
        let raw_len = (w as usize) * (h as usize) * 4;

        let mut next_deadline = Instant::now();
        while !stop.load(Ordering::Relaxed) {
            let now = Instant::now();
            let dt = now.saturating_duration_since(last_tick);
            last_tick = now;

            if paused.load(Ordering::Relaxed) {
                thread::sleep(Duration::from_millis(40));
                next_deadline = Instant::now();
                continue;
            }

            active_ms += dt.as_millis() as u64;
            elapsed_ms.store(active_ms, Ordering::Relaxed);

            let _ = BitBlt(
                mem_dc,
                0,
                0,
                w as i32,
                h as i32,
                screen_dc,
                opts.x,
                opts.y,
                SRCCOPY,
            );
            if opts.include_cursor {
                draw_cursor_onto_dc(mem_dc, opts.x, opts.y, w as i32, h as i32);
            }

            if !bits.is_null() {
                let slice = std::slice::from_raw_parts_mut(bits as *mut u8, raw_len);
                for px in slice.chunks_exact_mut(4) {
                    px[3] = 255;
                }
                // Zero-cost duplicate frame detection: avoid compressing & writing static frames
                if prev_len > 0 && prev_raw.len() == raw_len && slice == prev_raw.as_slice() {
                    frames.push(FrameIndex {
                        pts_ms: active_ms,
                        offset: prev_offset,
                        len: prev_len,
                    });
                    frame_count.store(frames.len() as u64, Ordering::Relaxed);
                } else {
                    if prev_raw.len() != raw_len {
                        prev_raw.resize(raw_len, 0);
                    }
                    prev_raw.copy_from_slice(slice);
                    let mut enc = DeflateEncoder::new(Vec::with_capacity(raw_len / 8), Compression::fast());
                    enc.write_all(slice)?;
                    let compressed = enc.finish()?;
                    let clen = compressed.len();
                    writer.write_all(&compressed)?;
                    prev_offset = cursor_offset;
                    prev_len = clen;
                    frames.push(FrameIndex {
                        pts_ms: active_ms,
                        offset: cursor_offset,
                        len: clen,
                    });
                    cursor_offset += clen as u64;
                    frame_count.store(frames.len() as u64, Ordering::Relaxed);
                }
            }

            next_deadline += frame_period;
            let after = Instant::now();
            if next_deadline > after {
                thread::sleep(next_deadline - after);
            } else {
                next_deadline = after;
            }
        }

        SelectObject(mem_dc, old);
        let _ = DeleteObject(hbmp);
        let _ = DeleteDC(mem_dc);
        ReleaseDC(HWND::default(), screen_dc);
    }

    writer.flush()?;
    drop(writer);
    for th in audio_threads.into_iter().flatten() {
        let _ = th.join();
    }

    let sys_pcm = std::mem::take(&mut *sys_pcm_arc.lock());
    let mic_pcm = std::mem::take(&mut *mic_pcm_arc.lock());

    Ok(RecordedClip {
        width: w,
        height: h,
        fps,
        duration_ms: active_ms.max(100),
        frames,
        sys_pcm,
        mic_pcm,
        temp_dir,
        frames_path,
    })
}

unsafe fn draw_cursor_onto_dc(dc: HDC, rx: i32, ry: i32, rw: i32, rh: i32) {
    let mut ci = CURSORINFO {
        cbSize: std::mem::size_of::<CURSORINFO>() as u32,
        ..Default::default()
    };
    if GetCursorInfo(&mut ci).is_ok() && (ci.flags.0 & CURSOR_SHOWING.0) != 0 && !ci.hCursor.is_invalid() {
        let mut ii = ICONINFO::default();
        let (hx, hy) = if GetIconInfo(ci.hCursor, &mut ii).is_ok() {
            if !ii.hbmMask.is_invalid() {
                let _ = DeleteObject(ii.hbmMask);
            }
            if !ii.hbmColor.is_invalid() {
                let _ = DeleteObject(ii.hbmColor);
            }
            (ii.xHotspot as i32, ii.yHotspot as i32)
        } else {
            (0, 0)
        };
        let cx = ci.ptScreenPos.x - rx - hx;
        let cy = ci.ptScreenPos.y - ry - hy;
        if cx > -48 && cy > -48 && cx < rw + 48 && cy < rh + 48 {
            let _ = DrawIconEx(dc, cx, cy, ci.hCursor, 0, 0, 0, None, DI_NORMAL);
        }
    }
}

fn capture_wasapi_audio(
    loopback: bool,
    paused: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    out_pcm: Arc<Mutex<Vec<i16>>>,
) {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let res: Result<()> = (|| {
            let enumerator: IMMDeviceEnumerator =
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
            let flow = if loopback { eRender } else { eCapture };
            let device = enumerator.GetDefaultAudioEndpoint(flow, eConsole)?;
            let client: IAudioClient = device.Activate(CLSCTX_ALL, None)?;
            let wf_ptr = client.GetMixFormat()?;
            if wf_ptr.is_null() {
                return Ok(());
            }
            let wf: WAVEFORMATEX = *wf_ptr;
            let is_float = if wf.wFormatTag == 3 {
                true
            } else if wf.wFormatTag == 0xFFFE {
                let ext = &*(wf_ptr as *const WAVEFORMATEXTENSIBLE);
                // KSDATAFORMAT_SUBTYPE_IEEE_FLOAT starts with Data1 == 3
                ext.SubFormat.data1 == 3
            } else {
                false
            };
            let src_rate = wf.nSamplesPerSec.max(8000);
            let src_ch = wf.nChannels.max(1) as usize;
            let src_bits = wf.wBitsPerSample;

            let flags = if loopback {
                AUDCLNT_STREAMFLAGS_LOOPBACK
            } else {
                0
            };
            client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 10_000_000, 0, wf_ptr, None)?;
            CoTaskMemFree(Some(wf_ptr as *const _));

            let cap: IAudioCaptureClient = client.GetService()?;
            client.Start()?;

            let bytes_per_sample = (src_bits / 8).max(1) as usize;
            let block_bytes = src_ch * bytes_per_sample;
            let mut frac_pos = 0.0f64;
            let step = (src_rate as f64) / (AUDIO_SAMPLE_RATE as f64);

            while !stop.load(Ordering::Relaxed) {
                thread::sleep(Duration::from_millis(12));
                loop {
                    let pkt = cap.GetNextPacketSize().unwrap_or(0);
                    if pkt == 0 {
                        break;
                    }
                    let mut pdata: *mut u8 = std::ptr::null_mut();
                    let mut nframes = 0u32;
                    let mut dflags = 0u32;
                    if cap
                        .GetBuffer(&mut pdata, &mut nframes, &mut dflags, None, None)
                        .is_err()
                    {
                        break;
                    }
                    if !paused.load(Ordering::Relaxed) && nframes > 0 && !pdata.is_null() {
                        let silent = (dflags & 0x2) != 0; // AUDCLNT_BUFFERFLAGS_SILENT
                        let mut chunk = Vec::with_capacity((nframes as usize) * 2);
                        if silent {
                            let est_out = (((nframes as f64) - frac_pos) / step).ceil().max(0.0) as usize;
                            for _ in 0..est_out {
                                chunk.push(0);
                                chunk.push(0);
                            }
                            frac_pos = 0.0;
                        } else {
                            let raw = std::slice::from_raw_parts(pdata, (nframes as usize) * block_bytes);
                            let sample_at = |fi: usize, ch: usize| -> i16 {
                                let c = ch.min(src_ch - 1);
                                let off = fi * block_bytes + c * bytes_per_sample;
                                if off + bytes_per_sample > raw.len() {
                                    return 0;
                                }
                                if is_float && bytes_per_sample == 4 {
                                    let f = f32::from_le_bytes([
                                        raw[off],
                                        raw[off + 1],
                                        raw[off + 2],
                                        raw[off + 3],
                                    ]);
                                    (f.clamp(-1.0, 1.0) * 32767.0).round() as i16
                                } else if bytes_per_sample == 2 {
                                    i16::from_le_bytes([raw[off], raw[off + 1]])
                                } else if bytes_per_sample >= 3 {
                                    let v = i32::from_le_bytes([
                                        0,
                                        raw[off],
                                        raw[off + 1],
                                        raw[off + 2],
                                    ]) >> 16;
                                    v as i16
                                } else {
                                    0
                                }
                            };
                            while frac_pos < (nframes as f64) {
                                let i0 = (frac_pos.floor() as usize).min(nframes as usize - 1);
                                let l = sample_at(i0, 0);
                                let r = if src_ch >= 2 { sample_at(i0, 1) } else { l };
                                chunk.push(l);
                                chunk.push(r);
                                frac_pos += step;
                            }
                            frac_pos -= nframes as f64;
                        }
                        if !chunk.is_empty() {
                            out_pcm.lock().extend_from_slice(&chunk);
                        }
                    }
                    let _ = cap.ReleaseBuffer(nframes);
                }
            }
            let _ = client.Stop();
            Ok(())
        })();
        let _ = res;
        CoUninitialize();
    }
}

#[derive(Debug, Clone)]
pub struct ExportParams {
    pub format: String,
    pub trim_start_ms: u64,
    pub trim_end_ms: u64,
    pub speed: f32,
    pub sys_vol: f32,
    pub mic_vol: f32,
}

impl Default for ExportParams {
    fn default() -> Self {
        Self {
            format: "mp4".to_string(),
            trim_start_ms: 0,
            trim_end_ms: u64::MAX,
            speed: 1.0,
            sys_vol: 1.0,
            mic_vol: 1.0,
        }
    }
}

pub fn export_clip(clip: &RecordedClip, params: &ExportParams, out_path: &Path) -> Result<()> {
    export_clip_with_progress(clip, params, out_path, |_, _| {})
}

pub fn export_clip_with_progress(
    clip: &RecordedClip,
    params: &ExportParams,
    out_path: &Path,
    mut on_progress: impl FnMut(usize, usize),
) -> Result<()> {
    if let Some(par) = out_path.parent() {
        fs::create_dir_all(par)?;
    }
    if params.format.trim().eq_ignore_ascii_case("gif") {
        export_gif_with_progress(clip, params, out_path, &mut on_progress)
    } else {
        export_mp4_with_progress(clip, params, out_path, &mut on_progress)
    }
}

pub fn export_gif(clip: &RecordedClip, params: &ExportParams, out_path: &Path) -> Result<()> {
    export_gif_with_progress(clip, params, out_path, &mut |_, _| {})
}

fn downscale_bgra_to_rgba(src: &[u8], sw: u32, sh: u32, dw: u32, dh: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity((dw as usize) * (dh as usize) * 4);
    if dw == sw && dh == sh {
        for px in src.chunks_exact(4) {
            out.extend_from_slice(&[px[2], px[1], px[0], 255]);
        }
        return out;
    }
    for y in 0..dh {
        let sy = ((y as u64) * (sh as u64) / (dh as u64)).min((sh - 1) as u64) as usize;
        let row_off = sy * (sw as usize) * 4;
        for x in 0..dw {
            let sx = ((x as u64) * (sw as u64) / (dw as u64)).min((sw - 1) as u64) as usize;
            let off = row_off + sx * 4;
            out.extend_from_slice(&[src[off + 2], src[off + 1], src[off], 255]);
        }
    }
    out
}

pub fn export_gif_with_progress(
    clip: &RecordedClip,
    params: &ExportParams,
    out_path: &Path,
    on_progress: &mut impl FnMut(usize, usize),
) -> Result<()> {
    let start_ms = params.trim_start_ms.min(clip.duration_ms);
    let end_ms = params.trim_end_ms.min(clip.duration_ms).max(start_ms + 50);
    let speed = params.speed.clamp(0.25, 4.0);

    let sel_indices: Vec<usize> = clip
        .frames
        .iter()
        .enumerate()
        .filter(|(_, f)| f.pts_ms >= start_ms && f.pts_ms <= end_ms)
        .map(|(i, _)| i)
        .collect();
    if sel_indices.is_empty() {
        return Err(anyhow!("所选时间段内没有可导出的视频帧"));
    }

    // Coalesce consecutive identical frame offsets so static portions cost 0 quantization time
    let mut coalesced: Vec<(usize, u32)> = Vec::with_capacity(sel_indices.len());
    let fallback_step = (1000 / clip.fps.max(1) as u64).max(20);
    for (k, &idx) in sel_indices.iter().enumerate() {
        let f = &clip.frames[idx];
        let next_pts = if k + 1 < sel_indices.len() {
            clip.frames[sel_indices[k + 1]].pts_ms
        } else {
            f.pts_ms + fallback_step
        };
        let dt_ms = (((next_pts.saturating_sub(f.pts_ms)).max(20) as f32) / speed)
            .round()
            .clamp(20.0, 2000.0) as u32;
        if let Some((last_idx, last_dt)) = coalesced.last_mut() {
            if clip.frames[*last_idx].offset == f.offset && (*last_dt + dt_ms) <= 6000 {
                *last_dt += dt_ms;
                continue;
            }
        }
        coalesced.push((idx, dt_ms));
    }

    // Cap GIF dimensions cleanly to 1280px longest side for fast encoding & crisp size
    let max_dim = 1280u32;
    let (dw, dh) = if clip.width > max_dim || clip.height > max_dim {
        let ratio = (max_dim as f32 / clip.width.max(1) as f32)
            .min(max_dim as f32 / clip.height.max(1) as f32);
        (
            ((clip.width as f32 * ratio).round() as u32).max(2),
            ((clip.height as f32 * ratio).round() as u32).max(2),
        )
    } else {
        (clip.width, clip.height)
    };

    let mut reader = clip
        .open_reader()
        .ok_or_else(|| anyhow!("无法读取临时录屏帧文件"))?;
    let file = BufWriter::with_capacity(512 * 1024, File::create(out_path)?);
    let mut enc = GifEncoder::new_with_speed(file, 25);
    enc.set_repeat(Repeat::Infinite)?;

    let total = coalesced.len();
    for (done, (idx, dt_ms)) in coalesced.into_iter().enumerate() {
        on_progress(done, total);
        let entry = &clip.frames[idx];
        let Some(bgra) = reader.decode_entry(entry) else {
            continue;
        };
        let rgba = downscale_bgra_to_rgba(bgra, clip.width, clip.height, dw, dh);
        let img = RgbaImage::from_raw(dw, dh, rgba).ok_or_else(|| anyhow!("创建 GIF 帧失败"))?;
        enc.encode_frame(Frame::from_parts(
            img,
            0,
            0,
            Delay::from_numer_denom_ms(dt_ms, 1),
        ))?;
    }
    on_progress(total, total);
    Ok(())
}

pub fn mix_audio_range(
    clip: &RecordedClip,
    start_ms: u64,
    end_ms: u64,
    speed: f32,
    sys_vol: f32,
    mic_vol: f32,
) -> Vec<i16> {
    let has_sys = !clip.sys_pcm.is_empty() && sys_vol > 0.01;
    let has_mic = !clip.mic_pcm.is_empty() && mic_vol > 0.01;
    if !has_sys && !has_mic {
        return Vec::new();
    }
    let ch = AUDIO_CHANNELS as usize;
    let samples_per_ms = (AUDIO_SAMPLE_RATE as f64) / 1000.0;
    let start_frame = ((start_ms as f64) * samples_per_ms).round() as usize;
    let end_frame = ((end_ms as f64) * samples_per_ms).round() as usize;
    let total_frames = end_frame.saturating_sub(start_frame);
    if total_frames == 0 {
        return Vec::new();
    }
    let spd = speed.clamp(0.25, 4.0) as f64;
    let out_frames = ((total_frames as f64) / spd).round().max(1.0) as usize;
    let mut mixed = Vec::with_capacity(out_frames * ch);
    for of in 0..out_frames {
        let sf = start_frame + (((of as f64) * spd).round() as usize);
        for c in 0..ch {
            let s_idx = sf * ch + c;
            let sv = if has_sys && s_idx < clip.sys_pcm.len() {
                (clip.sys_pcm[s_idx] as f32) * sys_vol
            } else {
                0.0
            };
            let mv = if has_mic && s_idx < clip.mic_pcm.len() {
                (clip.mic_pcm[s_idx] as f32) * mic_vol
            } else {
                0.0
            };
            mixed.push((sv + mv).clamp(-32768.0, 32767.0).round() as i16);
        }
    }
    mixed
}

pub fn export_mp4(clip: &RecordedClip, params: &ExportParams, out_path: &Path) -> Result<()> {
    export_mp4_with_progress(clip, params, out_path, &mut |_, _| {})
}

pub fn export_mp4_with_progress(
    clip: &RecordedClip,
    params: &ExportParams,
    out_path: &Path,
    on_progress: &mut impl FnMut(usize, usize),
) -> Result<()> {
    let start_ms = params.trim_start_ms.min(clip.duration_ms);
    let end_ms = params.trim_end_ms.min(clip.duration_ms).max(start_ms + 50);
    let speed = params.speed.clamp(0.25, 4.0);

    let sel_indices: Vec<usize> = clip
        .frames
        .iter()
        .enumerate()
        .filter(|(_, f)| f.pts_ms >= start_ms && f.pts_ms <= end_ms)
        .map(|(i, _)| i)
        .collect();
    if sel_indices.is_empty() {
        return Err(anyhow!("所选时间段内没有可导出的视频帧"));
    }

    let mixed_audio = mix_audio_range(
        clip,
        start_ms,
        end_ms,
        speed,
        params.sys_vol,
        params.mic_vol,
    );

    let w = clip.width;
    let h = clip.height;
    let fps = clip.fps.clamp(5, 60) as u32;
    let total = sel_indices.len();
    let row_bytes = (w as usize) * 4;
    let frame_bytes = row_bytes * (h as usize);
    let base_pts = clip.frames[sel_indices[0]].pts_ms;

    // Background prefetcher: keeps 1 persistent File handle & pre-flips frames ahead of MF encoder
    let mut reader = clip
        .open_reader()
        .ok_or_else(|| anyhow!("无法读取临时录屏帧文件"))?;
    let frame_meta: Vec<FrameIndex> = sel_indices.iter().map(|&i| clip.frames[i]).collect();
    let (tx, rx) = std::sync::mpsc::sync_channel::<Option<(i64, i64, Arc<Vec<u8>>)>>(4);
    let prefetcher = thread::Builder::new()
        .name("RecFramePrefetch".into())
        .spawn(move || {
            let mut last_offset = u64::MAX;
            let mut last_len = 0usize;
            let mut last_flipped = Arc::new(Vec::<u8>::new());
            for k in 0..frame_meta.len() {
                let entry = &frame_meta[k];
                let pts_ms = entry.pts_ms.saturating_sub(base_pts);
                let next_ms = if k + 1 < frame_meta.len() {
                    frame_meta[k + 1].pts_ms.saturating_sub(base_pts)
                } else {
                    pts_ms + (1000 / fps as u64)
                };
                let mf_pts = (((pts_ms as f64) / (speed as f64)) * 10_000.0).round() as i64;
                let mf_dur = ((((next_ms.saturating_sub(pts_ms)).max(10) as f64) / (speed as f64))
                    * 10_000.0)
                    .round() as i64;

                let flipped_arc = if !last_flipped.is_empty()
                    && last_offset == entry.offset
                    && last_len == entry.len
                {
                    last_flipped.clone()
                } else if let Some(bgra) = reader.decode_entry(entry) {
                    let mut flipped = vec![0u8; frame_bytes];
                    for y in 0..h as usize {
                        let src_y = (h as usize) - 1 - y;
                        let s = src_y * row_bytes;
                        let d = y * row_bytes;
                        flipped[d..d + row_bytes].copy_from_slice(&bgra[s..s + row_bytes]);
                    }
                    let arc = Arc::new(flipped);
                    last_offset = entry.offset;
                    last_len = entry.len;
                    last_flipped = arc.clone();
                    arc
                } else {
                    continue;
                };
                if tx.send(Some((mf_pts, mf_dur, flipped_arc))).is_err() {
                    break;
                }
            }
            let _ = tx.send(None);
        })?;

    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        MFStartup(MF_VERSION, MFSTARTUP_FULL)?;
        let res: Result<()> = (|| {
            let url = to_wide(&out_path.to_string_lossy());
            let mut attrs: Option<IMFAttributes> = None;
            MFCreateAttributes(&mut attrs, 3)?;
            if let Some(ref a) = attrs {
                let _ = a.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 1);
                let _ = a.SetUINT32(&MF_SINK_WRITER_DISABLE_THROTTLING, 1);
                let _ = a.SetUINT32(&MF_LOW_LATENCY, 1);
            }
            let writer: IMFSinkWriter =
                MFCreateSinkWriterFromURL(PCWSTR(url.as_ptr()), None, attrs.as_ref())?;

            let bitrate = ((w as u64) * (h as u64) * (fps as u64) / 4).clamp(800_000, 14_000_000) as u32;

            // 1. Video stream (H.264 output, RGB32 bottom-up input)
            let out_vtype = MFCreateMediaType()?;
            out_vtype.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            out_vtype.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)?;
            out_vtype.SetUINT32(&MF_MT_AVG_BITRATE, bitrate)?;
            out_vtype.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
            out_vtype.SetUINT64(&MF_MT_FRAME_SIZE, ((w as u64) << 32) | (h as u64))?;
            out_vtype.SetUINT64(&MF_MT_FRAME_RATE, ((fps as u64) << 32) | 1u64)?;
            out_vtype.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, (1u64 << 32) | 1u64)?;
            let video_stream = writer.AddStream(&out_vtype)?;

            let in_vtype = MFCreateMediaType()?;
            in_vtype.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            in_vtype.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)?;
            in_vtype.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
            in_vtype.SetUINT64(&MF_MT_FRAME_SIZE, ((w as u64) << 32) | (h as u64))?;
            in_vtype.SetUINT64(&MF_MT_FRAME_RATE, ((fps as u64) << 32) | 1u64)?;
            in_vtype.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, (1u64 << 32) | 1u64)?;
            writer.SetInputMediaType(video_stream, &in_vtype, None)?;

            // 2. Optional Audio stream (AAC output, PCM16 48kHz stereo input)
            let audio_stream = if !mixed_audio.is_empty() {
                let out_atype = MFCreateMediaType()?;
                out_atype.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
                out_atype.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_AAC)?;
                out_atype.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, AUDIO_CHANNELS as u32)?;
                out_atype.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, AUDIO_SAMPLE_RATE)?;
                out_atype.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
                out_atype.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, 24_000)?;
                if let Ok(as_idx) = writer.AddStream(&out_atype) {
                    let in_atype = MFCreateMediaType()?;
                    in_atype.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
                    in_atype.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM)?;
                    in_atype.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, AUDIO_CHANNELS as u32)?;
                    in_atype.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, AUDIO_SAMPLE_RATE)?;
                    in_atype.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
                    if writer.SetInputMediaType(as_idx, &in_atype, None).is_ok() {
                        Some(as_idx)
                    } else {
                        None
                    }
                } else {
                    None
                }
            } else {
                None
            };

            writer.BeginWriting()?;

            let ch = AUDIO_CHANNELS as usize;
            let total_audio_samples = mixed_audio.len() / ch;
            let chunk_frames = 1024usize;
            let mut audio_pos = 0usize;

            let flush_audio_until = |target_100ns: i64, audio_pos: &mut usize| -> Result<()> {
                let Some(as_idx) = audio_stream else {
                    return Ok(());
                };
                while *audio_pos < total_audio_samples {
                    let t_100ns = ((*audio_pos as i64) * 10_000_000) / (AUDIO_SAMPLE_RATE as i64);
                    if t_100ns > target_100ns {
                        break;
                    }
                    let n = (total_audio_samples - *audio_pos).min(chunk_frames);
                    let byte_len = n * ch * 2;
                    let mbuf = MFCreateMemoryBuffer(byte_len as u32)?;
                    let mut dst_ptr: *mut u8 = std::ptr::null_mut();
                    mbuf.Lock(&mut dst_ptr, None, None)?;
                    let src_bytes = std::slice::from_raw_parts(
                        mixed_audio[*audio_pos * ch..].as_ptr() as *const u8,
                        byte_len,
                    );
                    std::ptr::copy_nonoverlapping(src_bytes.as_ptr(), dst_ptr, byte_len);
                    mbuf.Unlock()?;
                    mbuf.SetCurrentLength(byte_len as u32)?;

                    let sample = MFCreateSample()?;
                    sample.AddBuffer(&mbuf)?;
                    let d_100ns = ((n as i64) * 10_000_000) / (AUDIO_SAMPLE_RATE as i64);
                    sample.SetSampleTime(t_100ns)?;
                    sample.SetSampleDuration(d_100ns)?;
                    writer.WriteSample(as_idx, &sample)?;
                    *audio_pos += n;
                }
                Ok(())
            };

            let mut done = 0usize;
            while let Ok(Some((mf_pts, mf_dur, flipped_bgra))) = rx.recv() {
                on_progress(done, total);
                flush_audio_until(mf_pts, &mut audio_pos)?;

                let mbuf = MFCreateMemoryBuffer(frame_bytes as u32)?;
                let mut dst_ptr: *mut u8 = std::ptr::null_mut();
                mbuf.Lock(&mut dst_ptr, None, None)?;
                std::ptr::copy_nonoverlapping(flipped_bgra.as_ptr(), dst_ptr, frame_bytes);
                mbuf.Unlock()?;
                mbuf.SetCurrentLength(frame_bytes as u32)?;

                let sample = MFCreateSample()?;
                sample.AddBuffer(&mbuf)?;
                sample.SetSampleTime(mf_pts)?;
                sample.SetSampleDuration(mf_dur)?;
                writer.WriteSample(video_stream, &sample)?;
                done += 1;
            }
            flush_audio_until(i64::MAX / 2, &mut audio_pos)?;
            on_progress(total, total);
            writer.Finalize()?;
            Ok(())
        })();
        drop(rx);
        let _ = prefetcher.join();
        let _ = MFShutdown();
        CoUninitialize();
        res
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gif_and_mp4_export_synthetic_clip() {
        let stamp = format!("da_rec_test_{}", std::process::id());
        let temp_dir = std::env::temp_dir().join(stamp);
        fs::create_dir_all(&temp_dir).unwrap();
        let frames_path = temp_dir.join("frames.dat");
        let w = 64u32;
        let h = 48u32;
        let mut frames = Vec::new();
        let mut offset = 0u64;
        let mut f = File::create(&frames_path).unwrap();
        for i in 0..4u64 {
            let mut raw = vec![0u8; (w * h * 4) as usize];
            for px in raw.chunks_exact_mut(4) {
                px[0] = (i * 50) as u8;
                px[1] = 120;
                px[2] = 220;
                px[3] = 255;
            }
            let mut enc = DeflateEncoder::new(Vec::new(), Compression::fast());
            enc.write_all(&raw).unwrap();
            let comp = enc.finish().unwrap();
            f.write_all(&comp).unwrap();
            frames.push(FrameIndex {
                pts_ms: i * 100,
                offset,
                len: comp.len(),
            });
            offset += comp.len() as u64;
        }
        drop(f);

        let clip = RecordedClip {
            width: w,
            height: h,
            fps: 10,
            duration_ms: 400,
            frames,
            sys_pcm: vec![1200i16; 48_000],
            mic_pcm: vec![-600i16; 48_000],
            temp_dir: temp_dir.clone(),
            frames_path,
        };

        let gif_out = std::env::temp_dir().join(format!("da_rec_out_{}.gif", std::process::id()));
        export_gif(&clip, &ExportParams { format: "gif".into(), ..Default::default() }, &gif_out).unwrap();
        assert!(fs::metadata(&gif_out).unwrap().len() > 100);
        let _ = fs::remove_file(&gif_out);

        let mp4_out = std::env::temp_dir().join(format!("da_rec_out_{}.mp4", std::process::id()));
        export_mp4(&clip, &ExportParams::default(), &mp4_out).unwrap();
        assert!(fs::metadata(&mp4_out).unwrap().len() > 500);
        let _ = fs::remove_file(&mp4_out);
    }
}
