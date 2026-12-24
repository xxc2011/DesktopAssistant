use crate::config_location;
use serde::Serialize;
use std::fs;
use std::path::PathBuf;

pub const APP_NAME: &str = "DesktopAssistant";
pub const DISPLAY_NAME: &str = "桌面助手";

pub fn display_name() -> &'static str {
    crate::i18n::tr("桌面助手", "Desktop Assistant")
}
pub const VERSION: &str = "2.4.18";
pub const EDITION: &str = "Rust / Win32 + Direct2D";
pub const BUILD_DATE: &str = "2026-12-24";
pub const COPYRIGHT: &str = "© 2026 PowerPanda · Made by Xichen Studio · Licensed under GNU GPL-3.0 | https://xxc666.com";

pub fn data_dir() -> PathBuf {
    config_location::effective_dir()
}

pub fn config_path() -> PathBuf {
    data_dir().join("config.csharp.json")
}

pub fn legacy_config_path() -> PathBuf {
    data_dir().join("config.json")
}

pub fn exe_path() -> PathBuf {
    std::env::current_exe().unwrap_or_else(|_| PathBuf::from("DesktopAssistant.exe"))
}

pub fn exe_dir() -> PathBuf {
    exe_path()
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| PathBuf::from("."))
}

#[derive(Debug, Serialize)]
pub struct SelfCheckReport {
    pub app: String,
    pub edition: String,
    pub version: String,
    pub build_date: String,
    pub runtime: String,
    pub config_path: String,
    pub os: String,
}

pub fn write_self_check() -> anyhow::Result<PathBuf> {
    let report = SelfCheckReport {
        app: APP_NAME.to_string(),
        edition: EDITION.to_string(),
        version: VERSION.to_string(),
        build_date: BUILD_DATE.to_string(),
        runtime: format!("Rust {} ({})", env!("CARGO_PKG_VERSION"), std::env::consts::ARCH),
        config_path: config_path().to_string_lossy().into_owned(),
        os: format!("{} {}", std::env::consts::OS, std::env::consts::ARCH),
    };
    let out = std::env::temp_dir().join("desktop-organizer-cs-selfcheck.json");
    let json = serde_json::to_string_pretty(&report)?;
    fs::write(&out, json)?;
    Ok(out)
}
