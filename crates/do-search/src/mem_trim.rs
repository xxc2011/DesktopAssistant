use chrono::Local;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};
use windows::Win32::System::Memory::SetProcessWorkingSetSizeEx;
use windows::Win32::System::ProcessStatus::{
    GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
};
use windows::Win32::System::Threading::GetCurrentProcess;

static SAMPLER_RUNNING: AtomicBool = AtomicBool::new(false);

pub fn mem_log_path() -> PathBuf {
    std::env::temp_dir().join("desktop-organizer-mem.log")
}

#[derive(Debug, Clone)]
pub struct MemoryStats {
    pub working_set_mb: f64,
    pub private_mb: f64,
    pub peak_ws_mb: f64,
}

pub fn query_memory() -> MemoryStats {
    unsafe {
        let mut pmc = PROCESS_MEMORY_COUNTERS_EX {
            cb: std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
            ..Default::default()
        };
        if GetProcessMemoryInfo(
            GetCurrentProcess(),
            &mut pmc as *mut _ as *mut PROCESS_MEMORY_COUNTERS,
            pmc.cb,
        )
        .is_ok()
        {
            return MemoryStats {
                working_set_mb: pmc.WorkingSetSize as f64 / (1024.0 * 1024.0),
                private_mb: pmc.PrivateUsage as f64 / (1024.0 * 1024.0),
                peak_ws_mb: pmc.PeakWorkingSetSize as f64 / (1024.0 * 1024.0),
            };
        }
    }
    MemoryStats {
        working_set_mb: 0.0,
        private_mb: 0.0,
        peak_ws_mb: 0.0,
    }
}

pub fn trim_working_set() {
    unsafe {
        let _ = SetProcessWorkingSetSizeEx(
            GetCurrentProcess(),
            usize::MAX,
            usize::MAX,
            Default::default(),
        );
    }
}

pub fn start_sampler() {
    if SAMPLER_RUNNING.swap(true, Ordering::SeqCst) {
        return;
    }
    let _ = thread::Builder::new()
        .name("idle-mem-sampler".to_string())
        .spawn(|| {
            let mut last_priv = -100.0f64;
            let mut last_write: Option<Instant> = None;
            while SAMPLER_RUNNING.load(Ordering::Relaxed) {
                let st = query_memory();
                if (st.private_mb - last_priv).abs() >= 10.0
                    || last_write.map_or(true, |t| t.elapsed() >= Duration::from_secs(120))
                {
                    last_priv = st.private_mb;
                    last_write = Some(Instant::now());
                    append_mem_log(&st);
                }
                for _ in 0..30 {
                    if !SAMPLER_RUNNING.load(Ordering::Relaxed) {
                        break;
                    }
                    thread::sleep(Duration::from_secs(1));
                }
            }
        });
}

pub fn stop_sampler() {
    SAMPLER_RUNNING.store(false, Ordering::SeqCst);
}

fn append_mem_log(st: &MemoryStats) {
    let p = mem_log_path();
    if fs::metadata(&p).map(|m| m.len() >= 2 * 1024 * 1024).unwrap_or(false) {
        let p1 = PathBuf::from(format!("{}.1", p.display()));
        let _ = fs::remove_file(&p1);
        let _ = fs::rename(&p, &p1);
    }
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&p) {
        let _ = writeln!(
            f,
            "[{}] WS={:.1}MB Private={:.1}MB Peak={:.1}MB",
            Local::now().format("%Y-%m-%d %H:%M:%S"),
            st.working_set_mb,
            st.private_mb,
            st.peak_ws_mb
        );
    }
}

#[derive(Debug, Clone)]
pub struct ModuleMemRow {
    pub name: String,
    pub detail: String,
    pub est_mb: f64,
}

pub fn build_breakdown(index_mb: f64, index_count: usize) -> (MemoryStats, Vec<ModuleMemRow>) {
    let st = query_memory();
    let rows = vec![
        ModuleMemRow {
            name: "快速搜索引擎索引".to_string(),
            detail: format!("{} 条（9B 紧凑结构 + UTF-8 去重块）", index_count),
            est_mb: index_mb,
        },
        ModuleMemRow {
            name: "Direct2D / DirectWrite 渲染表面".to_string(),
            detail: "原生 Win32 透明叠加层 + 字体字形缓存".to_string(),
            est_mb: (st.working_set_mb * 0.22).min(18.0),
        },
        ModuleMemRow {
            name: "图标与壁纸采样缓存".to_string(),
            detail: "桌面条目 Shell 图标 + 320px 壁纸亮度图".to_string(),
            est_mb: 2.4,
        },
        ModuleMemRow {
            name: "拼音词库（嵌入只读段）".to_string(),
            detail: "pinyin.bin 28,647 汉字（零堆分配）".to_string(),
            est_mb: 0.06,
        },
        ModuleMemRow {
            name: "便条 / 待办 / 多粘贴板状态".to_string(),
            detail: "加密元数据 + 历史索引".to_string(),
            est_mb: 0.5,
        },
        ModuleMemRow {
            name: "资源监控与传感器模块".to_string(),
            detail: "1Hz 采样器 + 60 秒环形历史".to_string(),
            est_mb: 0.4,
        },
        ModuleMemRow {
            name: "Rust 运行时与系统 DLL 映射".to_string(),
            detail: "无 .NET CLR / 无 WebView2 进程开销".to_string(),
            est_mb: (st.working_set_mb - index_mb - 12.0).max(4.0),
        },
        ModuleMemRow {
            name: "总计（进程私有工作集）".to_string(),
            detail: format!("峰值 {:.1} MB", st.peak_ws_mb),
            est_mb: st.private_mb,
        },
    ];
    (st, rows)
}
