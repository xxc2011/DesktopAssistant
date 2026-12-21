use chrono::Local;
use once_cell::sync::Lazy;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

pub const MODE_USER: &str = "user";
pub const MODE_PORTABLE: &str = "portable";
pub const MODE_CUSTOM: &str = "custom";

pub const CARRY_FILES: &[&str] = &[
    "config.csharp.json",
    "config.json",
    "notes.dat",
    "notes.key",
    "notes.hello",
    "notes.meta.json",
    "notes.json",
    "todos.json",
    "clipboard.json",
    "ntp-sync-result.json",
];

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ConfigChoice {
    #[serde(default = "default_mode")]
    pub mode: String,
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub ask_every_start: bool,
    #[serde(default)]
    pub chosen_at: String,
}

fn default_mode() -> String {
    MODE_USER.to_string()
}

impl Default for ConfigChoice {
    fn default() -> Self {
        Self {
            mode: MODE_USER.to_string(),
            path: String::new(),
            ask_every_start: false,
            chosen_at: String::new(),
        }
    }
}

static RESOLVED_CACHE: Lazy<Mutex<Option<PathBuf>>> = Lazy::new(|| Mutex::new(None));

pub fn user_dir() -> PathBuf {
    let appdata = std::env::var("APPDATA").unwrap_or_else(|_| {
        std::env::var("USERPROFILE")
            .map(|u| format!(r"{}\AppData\Roaming", u))
            .unwrap_or_else(|_| ".".to_string())
    });
    PathBuf::from(appdata).join("DesktopOrganizer")
}

pub fn portable_dir() -> PathBuf {
    crate::app_info::exe_dir().join("data")
}

pub fn pointer_path() -> PathBuf {
    user_dir().join("location.json")
}

pub fn invalidate_cache() {
    *RESOLVED_CACHE.lock() = None;
}

pub fn load_choice() -> Option<ConfigChoice> {
    let p = pointer_path();
    let text = fs::read_to_string(&p).ok()?;
    let trimmed = text.trim_start_matches('\u{feff}');
    serde_json::from_str::<ConfigChoice>(trimmed).ok()
}

pub fn save_choice(choice: &ConfigChoice) -> anyhow::Result<()> {
    let p = pointer_path();
    if let Some(parent) = p.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut c = choice.clone();
    if c.chosen_at.is_empty() {
        c.chosen_at = Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
    }
    let tmp = p.with_extension("json.tmp");
    let json = serde_json::to_string_pretty(&c)?;
    fs::write(&tmp, json.as_bytes())?;
    if p.exists() {
        let _ = fs::remove_file(&p);
    }
    fs::rename(&tmp, &p)?;
    invalidate_cache();
    Ok(())
}

pub fn resolve_choice_dir(choice: &ConfigChoice) -> PathBuf {
    match choice.mode.as_str() {
        MODE_PORTABLE => portable_dir(),
        MODE_CUSTOM if !choice.path.trim().is_empty() => PathBuf::from(choice.path.trim()),
        _ => user_dir(),
    }
}

pub fn effective_dir() -> PathBuf {
    if let Ok(env_dir) = std::env::var("DO_DATA_DIR") {
        let t = env_dir.trim();
        if !t.is_empty() {
            let p = PathBuf::from(t);
            let _ = fs::create_dir_all(&p);
            return p;
        }
    }

    let mut cache = RESOLVED_CACHE.lock();
    if let Some(ref p) = *cache {
        return p.clone();
    }

    let candidate = if let Some(choice) = load_choice() {
        resolve_choice_dir(&choice)
    } else {
        user_dir()
    };

    let resolved = if fs::create_dir_all(&candidate).is_ok() {
        candidate
    } else {
        let u = user_dir();
        let _ = fs::create_dir_all(&u);
        u
    };

    *cache = Some(resolved.clone());
    resolved
}

pub fn needs_ask() -> bool {
    const SUPPRESS_ENVS: &[&str] = &[
        "DO_DATA_DIR",
        "DO_DRYRUN",
        "DO_SHOT_DIR",
        "DO_SHOT_SETTINGS",
        "DO_SHOT_BOXES",
        "DO_SHOT_MONITOR",
        "DO_SHOT_DATETIME",
        "DO_SHOT_ICONS",
        "DO_SHOT_UNLOCK",
        "DO_SHOT_SETUP",
        "DO_SHOT_CFGLOC",
    ];
    for key in SUPPRESS_ENVS {
        if let Ok(v) = std::env::var(key) {
            if !v.trim().is_empty() {
                return false;
            }
        }
    }
    match load_choice() {
        None => true,
        Some(c) => c.ask_every_start,
    }
}

pub fn probe_writable(dir: &Path) -> Result<(), String> {
    if let Err(e) = fs::create_dir_all(dir) {
        return Err(format!("无法创建目录：{}", e));
    }
    let probe = dir.join(".do-write-probe");
    if let Err(e) = fs::write(&probe, b"ok") {
        return Err(format!("目录不可写：{}", e));
    }
    let _ = fs::remove_file(&probe);
    Ok(())
}

pub fn copy_data(from: &Path, to: &Path) -> anyhow::Result<usize> {
    if same_path(from, to) {
        return Ok(0);
    }
    fs::create_dir_all(to)?;
    let mut copied = 0usize;
    for name in CARRY_FILES {
        let src = from.join(name);
        if src.is_file() {
            let dst = to.join(name);
            fs::copy(&src, &dst)?;
            copied += 1;
        }
    }
    // Copy history/*.json
    let hist_src = from.join("history");
    if hist_src.is_dir() {
        let hist_dst = to.join("history");
        fs::create_dir_all(&hist_dst)?;
        if let Ok(rd) = fs::read_dir(&hist_src) {
            for ent in rd.flatten() {
                let p = ent.path();
                if p.is_file()
                    && p.extension()
                        .and_then(|e| e.to_str())
                        .map(|s| s.eq_ignore_ascii_case("json"))
                        .unwrap_or(false)
                {
                    if let Some(fname) = p.file_name() {
                        let _ = fs::copy(&p, hist_dst.join(fname));
                        copied += 1;
                    }
                }
            }
        }
    }
    Ok(copied)
}

pub fn same_path(a: &Path, b: &Path) -> bool {
    let na = normalize_path_str(a);
    let nb = normalize_path_str(b);
    na.eq_ignore_ascii_case(&nb)
}

fn normalize_path_str(p: &Path) -> String {
    let s = p.to_string_lossy().replace('/', "\\");
    s.trim_end_matches('\\').to_string()
}

pub fn describe_current() -> String {
    let dir = effective_dir();
    if let Ok(env) = std::env::var("DO_DATA_DIR") {
        if !env.trim().is_empty() {
            return format!("环境变量 DO_DATA_DIR（{}）", dir.display());
        }
    }
    match load_choice() {
        Some(c) => match c.mode.as_str() {
            MODE_PORTABLE => format!("程序运行目录（便携，{}）", dir.display()),
            MODE_CUSTOM => format!("指定目录（{}）", dir.display()),
            _ => format!("用户目录（默认，{}）", dir.display()),
        },
        None => format!("用户目录（默认，{}）", dir.display()),
    }
}
