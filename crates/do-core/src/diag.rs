use chrono::Local;
use once_cell::sync::Lazy;
use parking_lot::Mutex;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

const MAX_BYTES: u64 = 2 * 1024 * 1024;

static GATE: Lazy<Mutex<()>> = Lazy::new(|| Mutex::new(()));
static OVERRIDE_PATH: Lazy<Mutex<Option<PathBuf>>> = Lazy::new(|| Mutex::new(None));

pub fn log_path() -> PathBuf {
    if let Some(ref p) = *OVERRIDE_PATH.lock() {
        return p.clone();
    }
    if let Ok(p) = std::env::var("DO_LOG") {
        let t = p.trim();
        if !t.is_empty() {
            return PathBuf::from(t);
        }
    }
    std::env::temp_dir().join("desktop-organizer-cs-diag.log")
}

pub fn override_log_path(path: Option<PathBuf>) {
    *OVERRIDE_PATH.lock() = path;
}

pub fn is_debug() -> bool {
    std::env::var("DO_DEBUG")
        .map(|v| v.trim() == "1")
        .unwrap_or(false)
}

pub fn reset() {
    if !is_debug() {
        return;
    }
    let _g = GATE.lock();
    let _ = fs::remove_file(log_path());
}

pub fn detail(msg: &str) {
    if is_debug() {
        append_line(msg);
    }
}

pub fn write(msg: &str) {
    detail(msg);
}

pub fn event(msg: &str) {
    append_line(msg);
}

pub fn error(msg: &str) {
    append_line(&format!("!! {}", msg));
}

fn append_line(msg: &str) {
    let _g = GATE.lock();
    let path = log_path();
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    rotate_if_needed(&path);
    let ts = Local::now().format("%Y-%m-%d %H:%M:%S%.3f");
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&path) {
        let _ = writeln!(f, "[{}] {}", ts, msg);
    }
}

fn rotate_if_needed(path: &Path) {
    let size = fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    if size < MAX_BYTES {
        return;
    }
    let p1 = PathBuf::from(format!("{}.1", path.display()));
    let p2 = PathBuf::from(format!("{}.2", path.display()));
    let _ = fs::remove_file(&p2);
    if p1.exists() {
        let _ = fs::rename(&p1, &p2);
    }
    let _ = fs::rename(path, &p1);
}

pub fn tail(max_lines: usize) -> Vec<String> {
    let path = log_path();
    let Ok(text) = fs::read_to_string(&path) else {
        return Vec::new();
    };
    let lines: Vec<String> = text.lines().map(|s| s.to_string()).collect();
    if lines.len() <= max_lines {
        lines
    } else {
        lines[lines.len() - max_lines..].to_vec()
    }
}
