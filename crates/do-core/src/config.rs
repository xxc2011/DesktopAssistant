use crate::app_info;
use crate::desktop_model;
use crate::palette;
use chrono::Local;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

pub const CURRENT_VERSION: i32 = 32;

/// Display mode for files inside a desktop grid box or category tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BoxViewMode {
    Tiles,
    Preview,
    Details,
}

impl BoxViewMode {
    pub fn from_str_lossy(s: &str) -> Self {
        if s.trim().eq_ignore_ascii_case("details") {
            Self::Details
        } else if s.trim().eq_ignore_ascii_case("preview") {
            Self::Preview
        } else {
            Self::Tiles
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Tiles => "tiles",
            Self::Preview => "preview",
            Self::Details => "details",
        }
    }

    pub fn next(self) -> Self {
        match self {
            Self::Tiles => Self::Preview,
            Self::Preview => Self::Details,
            Self::Details => Self::Tiles,
        }
    }
}
pub const MAX_HISTORY: usize = 10;
pub const MAX_NTP_RECORDS: usize = 30;

pub const CANONICAL_IDS: &[&str] = &[
    "system",
    "programs",
    "documents",
    "folders",
    "images",
    "archives",
    "recent",
    "other",
];

fn default_true() -> bool {
    true
}

fn default_screen_off_hk() -> String {
    "Ctrl+Alt+F12".to_string()
}

fn default_boss_key_hk() -> String {
    "Ctrl+Alt+F11".to_string()
}

fn default_boss_style() -> String {
    "office".to_string()
}

fn default_translate_hk() -> String {
    "Alt+T".to_string()
}

fn default_translate_mode() -> String {
    "auto".to_string()
}

fn default_proxy_mode() -> String {
    "system".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProxyCfg {
    /// "off" (direct), "system" (Windows Internet Settings), "custom" (manual HTTP/HTTPS/SOCKS5 URL)
    #[serde(default = "default_proxy_mode")]
    pub mode: String,
    /// Manual proxy URL, e.g. "http://127.0.0.1:7890" or "socks5://127.0.0.1:10808"
    #[serde(default)]
    pub url: String,
}

impl Default for ProxyCfg {
    fn default() -> Self {
        Self {
            mode: default_proxy_mode(),
            url: String::new(),
        }
    }
}

fn default_shutdown_mode() -> String {
    "countdown".to_string()
}

fn default_shutdown_action() -> String {
    "shutdown".to_string()
}

fn default_shutdown_minutes() -> i32 {
    60
}

fn default_shutdown_time() -> String {
    "23:30".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShutdownCfg {
    /// Whether scheduled power action is currently active
    #[serde(default)]
    pub enabled: bool,
    /// "countdown" (after N minutes) or "at_time" (at HH:MM)
    #[serde(default = "default_shutdown_mode")]
    pub mode: String,
    /// "shutdown" | "restart" | "sleep" | "hibernate"
    #[serde(default = "default_shutdown_action")]
    pub action: String,
    /// Minutes for countdown mode (1..=1440)
    #[serde(default = "default_shutdown_minutes")]
    pub minutes: i32,
    /// Clock time in "HH:MM" for at_time mode
    #[serde(default = "default_shutdown_time")]
    pub time_hm: String,
    /// Repeat every day (applies to at_time mode)
    #[serde(default)]
    pub repeat_daily: bool,
    /// Show 60-second confirmation popup before executing
    #[serde(default = "default_true")]
    pub warn_before: bool,
    /// Computed target Unix timestamp (seconds) when active; 0 if inactive
    #[serde(default)]
    pub target_unix_ts: i64,
}

impl Default for ShutdownCfg {
    fn default() -> Self {
        Self {
            enabled: false,
            mode: default_shutdown_mode(),
            action: default_shutdown_action(),
            minutes: default_shutdown_minutes(),
            time_hm: default_shutdown_time(),
            repeat_daily: false,
            warn_before: true,
            target_unix_ts: 0,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TranslateCfg {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_translate_hk")]
    pub hotkey: String,
    /// Translation mode: "auto" (Smart Auto Zh<->En), "zh2en", "en2zh"
    #[serde(default = "default_translate_mode")]
    pub mode: String,
}

impl Default for TranslateCfg {
    fn default() -> Self {
        Self {
            enabled: true,
            hotkey: default_translate_hk(),
            mode: default_translate_mode(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QuickActionCfg {
    #[serde(default = "default_true")]
    pub screen_off_enabled: bool,
    #[serde(default = "default_screen_off_hk")]
    pub screen_off_hotkey: String,
    /// When enabled, installs a low-level keyboard hook while screen-off blackout is active to
    /// block all other keys & combos except the configured screen-off hotkey itself.
    #[serde(default)]
    pub screen_off_block_keys: bool,
    #[serde(default = "default_true")]
    pub boss_key_enabled: bool,
    #[serde(default = "default_boss_key_hk")]
    pub boss_key_hotkey: String,
    #[serde(default = "default_boss_style")]
    pub boss_style: String,
}

impl Default for QuickActionCfg {
    fn default() -> Self {
        Self {
            screen_off_enabled: true,
            screen_off_hotkey: default_screen_off_hk(),
            screen_off_block_keys: false,
            boss_key_enabled: true,
            boss_key_hotkey: default_boss_key_hk(),
            boss_style: default_boss_style(),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WidgetPosSnap {
    pub x_ratio: f64,
    pub y_ratio: f64,
    #[serde(default)]
    pub anchor: String,
    #[serde(default)]
    pub margin_x: f64,
    #[serde(default)]
    pub margin_y: f64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ScreenLayoutSnapshot {
    #[serde(default)]
    pub merged: Option<WidgetPosSnap>,
    #[serde(default)]
    pub pin_boxes: HashMap<String, WidgetPosSnap>,
    #[serde(default)]
    pub datetime: Option<WidgetPosSnap>,
    #[serde(default)]
    pub todos: Option<WidgetPosSnap>,
    #[serde(default)]
    pub monitor: Option<WidgetPosSnap>,
    #[serde(default)]
    pub notes: HashMap<String, (f64, f64)>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppConfig {
    #[serde(default = "default_version")]
    pub version: i32,
    #[serde(default = "default_true")]
    pub first_run: bool,
    #[serde(default = "default_true")]
    pub overlay_enabled: bool,
    #[serde(default)]
    pub general: GeneralCfg,
    #[serde(default)]
    pub appearance: AppearanceCfg,
    #[serde(default)]
    pub rules: RulesCfg,
    #[serde(default)]
    pub search: SearchCfg,
    #[serde(default)]
    pub ntp: NtpCfg,
    #[serde(default)]
    pub wallpaper: WallpaperCfg,
    #[serde(default)]
    pub weather: WeatherCfg,
    #[serde(default)]
    pub datetime: DatetimeCfg,
    #[serde(default)]
    pub todos: TodosCfg,
    #[serde(default)]
    pub monitor: MonitorCfg,
    #[serde(default)]
    pub notes: NotesCfg,
    #[serde(default)]
    pub webdav: WebDavCfg,
    #[serde(default)]
    pub hotkeys: HotkeysCfg,
    #[serde(default)]
    pub screenshot: ScreenshotCfg,
    #[serde(default)]
    pub clipboard: ClipboardCfg,
    #[serde(default)]
    pub auto_clicker: AutoClickerCfg,
    #[serde(default)]
    pub quick_actions: QuickActionCfg,
    #[serde(default)]
    pub translate: TranslateCfg,
    #[serde(default)]
    pub proxy: ProxyCfg,
    #[serde(default)]
    pub shutdown: ShutdownCfg,
    #[serde(default)]
    pub reminders: RemindersCfg,
    #[serde(default)]
    pub wol: WolCfg,
    #[serde(default = "BoxSpec::default_merged")]
    pub merged: BoxSpec,
    #[serde(default = "default_boxes")]
    pub boxes: Vec<BoxSpec>,
    #[serde(default)]
    pub pinned: HashMap<String, String>,
    /// Per-resolution saved layout profiles (key e.g. `"3840x2160@150"`).
    /// Switching into a lower-res fullscreen game never overwrites the native profile.
    #[serde(default)]
    pub layout_profiles: HashMap<String, ScreenLayoutSnapshot>,

    #[serde(skip)]
    pub path: PathBuf,
    #[serde(skip)]
    pub layout_reset: bool,
}

fn default_version() -> i32 {
    11
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReminderItem {
    #[serde(default)]
    pub id: String,
    #[serde(default = "default_reminder_name")]
    pub name: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_reminder_hour")]
    pub hour: u8,
    #[serde(default = "default_reminder_minute")]
    pub minute: u8,
    /// `"once"` | `"daily"` | `"legal_workday"` | `"holiday_weekend"` | `"alt_week"` | `"shift"` | `"custom"`
    #[serde(default = "default_reminder_repeat")]
    pub repeat: String,
    /// Monday..Sunday flags for `"custom"` repeat mode.
    #[serde(default = "default_workdays")]
    pub custom_days: [bool; 7],
    /// For `"alt_week"`: whether odd ISO weeks include Saturday as a workday.
    #[serde(default)]
    pub alt_week_odd: bool,
    /// For `"shift"`: consecutive work days & rest days + anchor `YYYY-MM-DD`.
    #[serde(default = "default_shift_work")]
    pub shift_work_days: i32,
    #[serde(default = "default_shift_rest")]
    pub shift_rest_days: i32,
    #[serde(default)]
    pub shift_anchor_date: String,
    /// True for quick countdown one-shot reminders created from the box title bar.
    #[serde(default)]
    pub is_oneshot: bool,
    /// Target Unix timestamp (seconds) for one-shot countdowns.
    #[serde(default)]
    pub target_ts: i64,
    /// `"YYYY-MM-DD HH:MM"` of the last fire to prevent duplicate triggers within the same minute.
    #[serde(default)]
    pub last_fired: String,
}

fn default_reminder_name() -> String {
    "开会".to_string()
}
fn default_reminder_hour() -> u8 {
    12
}
fn default_reminder_minute() -> u8 {
    0
}
fn default_reminder_repeat() -> String {
    "once".to_string()
}
fn default_workdays() -> [bool; 7] {
    [true, true, true, true, true, false, false]
}
fn default_shift_work() -> i32 {
    3
}
fn default_shift_rest() -> i32 {
    1
}

impl Default for ReminderItem {
    fn default() -> Self {
        Self {
            id: uuid::Uuid::new_v4().simple().to_string()[..8].to_string(),
            name: default_reminder_name(),
            enabled: true,
            hour: 12,
            minute: 0,
            repeat: default_reminder_repeat(),
            custom_days: default_workdays(),
            alt_week_odd: false,
            shift_work_days: 3,
            shift_rest_days: 1,
            shift_anchor_date: String::new(),
            is_oneshot: false,
            target_ts: 0,
            last_fired: String::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RemindersCfg {
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// `"tl"` | `"bl"` | `"tr"` | `"br"`
    #[serde(default = "default_reminder_corner")]
    pub corner: String,
    #[serde(default = "default_lead_minutes")]
    pub lead_minutes: i32,
    #[serde(default = "default_true")]
    pub sound_enabled: bool,
    #[serde(default = "default_reminder_presets")]
    pub presets: Vec<String>,
    #[serde(default)]
    pub items: Vec<ReminderItem>,
}

fn default_reminder_corner() -> String {
    "br".to_string()
}
fn default_lead_minutes() -> i32 {
    5
}
fn default_reminder_presets() -> Vec<String> {
    vec!["吃饭".to_string(), "下班".to_string(), "开会".to_string()]
}

impl Default for RemindersCfg {
    fn default() -> Self {
        Self {
            enabled: true,
            corner: default_reminder_corner(),
            lead_minutes: default_lead_minutes(),
            sound_enabled: true,
            presets: default_reminder_presets(),
            items: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WolDevice {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub mac: String,
    #[serde(default = "default_wol_broadcast")]
    pub broadcast: String,
    #[serde(default = "default_wol_port")]
    pub port: u16,
    #[serde(default)]
    pub secure_on: String,
    #[serde(default)]
    pub check_host: String,
    #[serde(default)]
    pub check_port: u16,
    /// `"lan"` | `"da_relay"` | `"ssh"` | `"webhook"`
    #[serde(default = "default_wol_mode")]
    pub mode: String,
    #[serde(default)]
    pub group: String,
    /// Optional per-device override for Desktop Assistant relay URL.
    #[serde(default)]
    pub relay_url: String,
    /// Optional per-device override for SSH target (e.g. `admin@100.x.y.z`).
    #[serde(default)]
    pub ssh_target: String,
    #[serde(default)]
    pub schedule_enabled: bool,
    #[serde(default = "default_wol_sched_time")]
    pub schedule_time: String,
    /// `"daily"` | `"workdays"` | `"weekends"` | `"once"`
    #[serde(default = "default_wol_sched_repeat")]
    pub schedule_repeat: String,
    #[serde(default)]
    pub last_sched_date: String,
}

fn default_wol_broadcast() -> String {
    "255.255.255.255".to_string()
}
fn default_wol_port() -> u16 {
    9
}
fn default_wol_mode() -> String {
    "lan".to_string()
}
fn default_wol_sched_time() -> String {
    "08:50".to_string()
}
fn default_wol_sched_repeat() -> String {
    "workdays".to_string()
}

impl Default for WolDevice {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            mac: String::new(),
            broadcast: default_wol_broadcast(),
            port: default_wol_port(),
            secure_on: String::new(),
            check_host: String::new(),
            check_port: 0,
            mode: default_wol_mode(),
            group: String::new(),
            relay_url: String::new(),
            ssh_target: String::new(),
            schedule_enabled: false,
            schedule_time: default_wol_sched_time(),
            schedule_repeat: default_wol_sched_repeat(),
            last_sched_date: String::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WolRelayServerCfg {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_wol_bind")]
    pub bind_addr: String,
    #[serde(default = "default_wol_relay_port")]
    pub port: u16,
    #[serde(default)]
    pub token: String,
}

fn default_wol_bind() -> String {
    "0.0.0.0".to_string()
}
fn default_wol_relay_port() -> u16 {
    19527
}

impl Default for WolRelayServerCfg {
    fn default() -> Self {
        Self {
            enabled: false,
            bind_addr: default_wol_bind(),
            port: default_wol_relay_port(),
            token: String::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WolCfg {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_true")]
    pub show_in_tray: bool,
    #[serde(default = "default_wol_packet_count")]
    pub packet_count: u8,
    #[serde(default)]
    pub da_relay_url: String,
    #[serde(default)]
    pub da_relay_token: String,
    #[serde(default)]
    pub ssh_host: String,
    #[serde(default = "default_wol_ssh_port")]
    pub ssh_port: u16,
    #[serde(default)]
    pub ssh_key_path: String,
    #[serde(default = "default_wol_ssh_cmd")]
    pub ssh_cmd_template: String,
    #[serde(default)]
    pub webhook_url: String,
    #[serde(default = "default_wol_webhook_method")]
    pub webhook_method: String,
    #[serde(default)]
    pub webhook_header: String,
    #[serde(default = "default_wol_webhook_body")]
    pub webhook_body: String,
    #[serde(default)]
    pub relay_server: WolRelayServerCfg,
    #[serde(default)]
    pub devices: Vec<WolDevice>,
}

fn default_wol_packet_count() -> u8 {
    3
}
fn default_wol_ssh_port() -> u16 {
    22
}
fn default_wol_ssh_cmd() -> String {
    "synonet --wake {mac} || wakeonlan -i {broadcast} -p {port} {mac} || ether-wake {mac}"
        .to_string()
}
fn default_wol_webhook_method() -> String {
    "POST".to_string()
}
fn default_wol_webhook_body() -> String {
    r#"{"mac":"{mac}","broadcast":"{broadcast}","port":{port}}"#.to_string()
}

impl Default for WolCfg {
    fn default() -> Self {
        Self {
            enabled: true,
            show_in_tray: true,
            packet_count: default_wol_packet_count(),
            da_relay_url: String::new(),
            da_relay_token: String::new(),
            ssh_host: String::new(),
            ssh_port: default_wol_ssh_port(),
            ssh_key_path: String::new(),
            ssh_cmd_template: default_wol_ssh_cmd(),
            webhook_url: String::new(),
            webhook_method: default_wol_webhook_method(),
            webhook_header: String::new(),
            webhook_body: default_wol_webhook_body(),
            relay_server: WolRelayServerCfg::default(),
            devices: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GeneralCfg {
    #[serde(default)]
    pub auto_start: bool,
    #[serde(default = "default_true")]
    pub auto_organize_on_start: bool,
    #[serde(default = "default_true")]
    pub auto_collect_new: bool,
    #[serde(default = "default_true")]
    pub show_tray_icon: bool,
    #[serde(default = "default_lang")]
    pub language: String,
    #[serde(default = "default_true")]
    pub check_update: bool,
    #[serde(default = "default_update_interval_days")]
    pub update_interval_days: i32,
    #[serde(default)]
    pub last_update_check_ts: i64,
    #[serde(default = "default_true")]
    pub hide_native_icons: bool,
    #[serde(default)]
    pub takeover_desktop_right_click: bool,
    #[serde(default = "default_true")]
    pub double_click_desktop_toggle: bool,
    #[serde(default)]
    pub paused: bool,
    #[serde(default)]
    pub single_click_open: bool,
    #[serde(default)]
    pub backup_dir: String,
    #[serde(default = "default_backup_keep_count")]
    pub backup_keep_count: i32,
    /// Persisted one-time flag: defaults to `true` when deserializing existing user configs so
    /// upgrading users are not interrupted; set to `false` on brand-new `Default::default()` installs.
    #[serde(default = "default_true")]
    pub first_run_guide_shown: bool,
}

fn default_lang() -> String {
    "auto".to_string()
}

fn default_backup_keep_count() -> i32 {
    10
}

fn default_update_interval_days() -> i32 {
    7
}

impl Default for GeneralCfg {
    fn default() -> Self {
        Self {
            auto_start: false,
            auto_organize_on_start: true,
            auto_collect_new: true,
            show_tray_icon: true,
            language: default_lang(),
            check_update: true,
            update_interval_days: default_update_interval_days(),
            last_update_check_ts: 0,
            hide_native_icons: true,
            takeover_desktop_right_click: false,
            double_click_desktop_toggle: true,
            paused: false,
            single_click_open: false,
            backup_dir: String::new(),
            backup_keep_count: default_backup_keep_count(),
            first_run_guide_shown: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppearanceCfg {
    #[serde(default = "default_theme")]
    pub theme: String,
    #[serde(default)]
    pub opacity: i32,
    #[serde(default = "default_corner_radius")]
    pub corner_radius: i32,
    #[serde(default)]
    pub auto_hide_title: bool,
    #[serde(default = "default_item_view")]
    pub item_view: String,
    #[serde(default = "default_icon_size")]
    pub icon_size: i32,
    #[serde(default = "default_true")]
    pub snap_to_edge: bool,
    #[serde(default = "default_on")]
    pub animation: String,
    /// Global UI zoom scale (0.8..=2.0, default 1.30). Kept as `font_scale` in JSON for backwards compatibility.
    #[serde(default = "default_font_scale")]
    pub font_scale: f64,
    /// Custom global font family name (empty = default "Microsoft YaHei UI").
    #[serde(default)]
    pub font_family: String,
    /// Independent global text size multiplier (0.8..=1.6, default 1.0).
    #[serde(default = "default_text_scale")]
    pub text_scale: f64,
    #[serde(default = "default_icon_scale")]
    pub icon_scale: f64,
    #[serde(default = "default_icon_gap_x")]
    pub icon_gap_x: i32,
    #[serde(default = "default_icon_gap_y")]
    pub icon_gap_y: i32,
}

fn default_font_scale() -> f64 {
    1.30
}
fn default_text_scale() -> f64 {
    1.0
}
fn default_icon_scale() -> f64 {
    1.35
}
fn default_icon_gap_x() -> i32 {
    4
}
fn default_icon_gap_y() -> i32 {
    4
}

fn default_theme() -> String {
    "system".to_string()
}
fn default_corner_radius() -> i32 {
    8
}
fn default_item_view() -> String {
    "small_icon".to_string()
}
fn default_icon_size() -> i32 {
    24
}
fn default_on() -> String {
    "on".to_string()
}

impl Default for AppearanceCfg {
    fn default() -> Self {
        Self {
            theme: default_theme(),
            opacity: 0,
            corner_radius: 8,
            auto_hide_title: false,
            item_view: default_item_view(),
            icon_size: 24,
            snap_to_edge: true,
            animation: default_on(),
            font_scale: default_font_scale(),
            font_family: String::new(),
            text_scale: default_text_scale(),
            icon_scale: default_icon_scale(),
            icon_gap_x: default_icon_gap_x(),
            icon_gap_y: default_icon_gap_y(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RulesCfg {
    #[serde(default)]
    pub takeover_system_icons: bool,
    #[serde(default = "default_true")]
    pub include_public_desktop: bool,
    #[serde(default)]
    pub show_hidden: bool,
    #[serde(default = "default_other")]
    pub unmatched_box: String,
    #[serde(default = "default_batch_threshold")]
    pub batch_threshold: i32,
    #[serde(default = "default_custom_rules")]
    pub custom: Vec<RuleRow>,
}

fn default_other() -> String {
    "other".to_string()
}
fn default_batch_threshold() -> i32 {
    500
}

pub fn default_custom_rules() -> Vec<RuleRow> {
    vec![
        RuleRow {
            r#type: "ext".to_string(),
            value: desktop_model::PROGRAM_EXTS.join(","),
            target: "programs".to_string(),
            enabled: true,
        },
        RuleRow {
            r#type: "ext".to_string(),
            value: desktop_model::DOC_EXTS.join(","),
            target: "documents".to_string(),
            enabled: true,
        },
        RuleRow {
            r#type: "ext".to_string(),
            value: desktop_model::IMAGE_EXTS.join(","),
            target: "images".to_string(),
            enabled: true,
        },
        RuleRow {
            r#type: "ext".to_string(),
            value: desktop_model::ARCHIVE_EXTS.join(","),
            target: "archives".to_string(),
            enabled: true,
        },
    ]
}

impl Default for RulesCfg {
    fn default() -> Self {
        Self {
            takeover_system_icons: false,
            include_public_desktop: true,
            show_hidden: false,
            unmatched_box: default_other(),
            batch_threshold: 500,
            custom: default_custom_rules(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuleRow {
    #[serde(default = "default_ext_type")]
    pub r#type: String,
    #[serde(default)]
    pub value: String,
    #[serde(default = "default_other")]
    pub target: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

fn default_ext_type() -> String {
    "ext".to_string()
}

pub fn default_cloud_exclude_dirs() -> Vec<String> {
    vec![
        // WPS 网盘 / 金山文档
        r"%USERPROFILE%\WPS Cloud Files".to_string(),
        r"%LOCALAPPDATA%\Kingsoft\WPS Cloud Files".to_string(),
        "WPS Cloud Files".to_string(),
        "WPS网盘".to_string(),
        // OneDrive
        r"%USERPROFILE%\OneDrive".to_string(),
        "OneDrive".to_string(),
        // 百度网盘 / 阿里云盘 / 夸克网盘 / 坚果云 / 微云 / iCloud / Dropbox / Google Drive
        "BaiduNetdisk".to_string(),
        "百度网盘".to_string(),
        "AliyunDrive".to_string(),
        "阿里云盘".to_string(),
        "QuarkCloudDrive".to_string(),
        "夸克网盘".to_string(),
        "Nutstore".to_string(),
        "我的坚果云".to_string(),
        "坚果云".to_string(),
        "Weiyun".to_string(),
        "iCloudDrive".to_string(),
        "Dropbox".to_string(),
        "Google Drive".to_string(),
    ]
}

pub fn default_search_exclude_dirs() -> Vec<String> {
    let mut dirs = vec![
        r"%WINDIR%\WinSxS".to_string(),
        r"%WINDIR%\Installer".to_string(),
        r"%WINDIR%\servicing".to_string(),
        r"%WINDIR%\SoftwareDistribution".to_string(),
        r"%WINDIR%\assembly".to_string(),
        r"%WINDIR%\System32\DriverStore".to_string(),
        r"%WINDIR%\Prefetch".to_string(),
        r"%SystemDrive%\$WinREAgent".to_string(),
        r"%TEMP%".to_string(),
    ];
    dirs.extend(default_cloud_exclude_dirs());
    dirs
}

pub fn default_search_skip_names() -> Vec<String> {
    vec!["~$*".to_string()]
}

pub fn default_quick_filters() -> Vec<String> {
    vec![
        "最近文档||3|2|0".to_string(),
        "PDF 文档|*.pdf|0|0|0".to_string(),
        "图片||4|0|0".to_string(),
        "大文件 >10MB||1|0|2".to_string(),
    ]
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SearchCfg {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub index_dirs: Vec<String>,
    #[serde(default = "default_result_limit")]
    pub result_limit: i32,
    #[serde(default = "default_true")]
    pub pinyin: bool,
    #[serde(default = "default_true")]
    pub double_ctrl: bool,
    #[serde(default = "default_true")]
    pub index_drives: bool,
    #[serde(default)]
    pub custom_drives: bool,
    #[serde(default)]
    pub selected_drives: Vec<String>,
    #[serde(default)]
    pub include_removable: bool,
    #[serde(default)]
    pub extra_dirs: Vec<String>,
    #[serde(default = "default_search_exclude_dirs")]
    pub exclude_dirs: Vec<String>,
    #[serde(default)]
    pub skip_exts: Vec<String>,
    #[serde(default = "default_search_skip_names")]
    pub skip_names: Vec<String>,
    #[serde(default)]
    pub portable_app_dirs: Vec<String>,
    #[serde(default)]
    pub app_aliases: Vec<String>,
    #[serde(default = "default_quick_filters")]
    pub quick_filters: Vec<String>,
    #[serde(default)]
    pub use_everything: bool,
    #[serde(default)]
    pub everything_prompted: bool,
    #[serde(default)]
    pub everything_checked: bool,
    #[serde(default)]
    pub everything_state: String,
    #[serde(default)]
    pub everything_path: String,
    #[serde(default)]
    pub everything_version: String,
    #[serde(default)]
    pub everything_backend: String,
    #[serde(default)]
    pub everything_checked_at: String,
    #[serde(default)]
    pub window_locked: bool,
    #[serde(default = "default_true")]
    pub close_on_outside_click: bool,
    #[serde(default = "default_sort_rel")]
    pub sort: String,
    #[serde(default)]
    pub window_moved: bool,
    #[serde(default)]
    pub window_x_ratio: f64,
    #[serde(default)]
    pub window_y_ratio: f64,
    #[serde(default = "default_true")]
    pub use_quicklook: bool,
    #[serde(default)]
    pub quicklook_dir: String,
    /// Maximum file/folder entries held in the fast search index (default 5,000,000; 200k..=10M).
    #[serde(default = "default_max_index_items")]
    pub max_index_items: usize,
}

fn default_max_index_items() -> usize {
    5_000_000
}

fn default_result_limit() -> i32 {
    500
}
fn default_sort_rel() -> String {
    "relevance".to_string()
}

impl Default for SearchCfg {
    fn default() -> Self {
        Self {
            enabled: true,
            index_dirs: Vec::new(),
            result_limit: 500,
            pinyin: true,
            double_ctrl: true,
            index_drives: true,
            custom_drives: false,
            selected_drives: Vec::new(),
            include_removable: false,
            extra_dirs: Vec::new(),
            exclude_dirs: default_search_exclude_dirs(),
            skip_exts: Vec::new(),
            skip_names: default_search_skip_names(),
            portable_app_dirs: Vec::new(),
            app_aliases: Vec::new(),
            quick_filters: default_quick_filters(),
            use_everything: false,
            everything_prompted: false,
            everything_checked: false,
            everything_state: String::new(),
            everything_path: String::new(),
            everything_version: String::new(),
            everything_backend: String::new(),
            everything_checked_at: String::new(),
            window_locked: false,
            close_on_outside_click: true,
            sort: default_sort_rel(),
            window_moved: false,
            window_x_ratio: 0.0,
            window_y_ratio: 0.0,
            use_quicklook: true,
            quicklook_dir: String::new(),
            max_index_items: default_max_index_items(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NtpRecord {
    #[serde(default)]
    pub time: String,
    #[serde(default)]
    pub server: String,
    #[serde(default)]
    pub offset_ms: i64,
    #[serde(default)]
    pub rtt_ms: i32,
    #[serde(default)]
    pub ok: bool,
    #[serde(default)]
    pub detail: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NtpCfg {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_true")]
    pub auto_sync: bool,
    #[serde(default = "default_ntp_hours")]
    pub interval_hours: i32,
    #[serde(default)]
    pub servers: Vec<String>,
    #[serde(default = "default_true")]
    pub lan_detect: bool,
    #[serde(default)]
    pub lan_servers: Vec<String>,
    #[serde(default)]
    pub lan_pinned: String,
    #[serde(default)]
    pub best_server: String,
    #[serde(default = "default_neg_one")]
    pub best_rtt_ms: i32,
    #[serde(default)]
    pub last_sync: String,
    #[serde(default)]
    pub last_result: String,
    #[serde(default)]
    pub last_offset_ms: i64,
    #[serde(default)]
    pub task_registered: bool,
    #[serde(default)]
    pub task_hours: i32,
    #[serde(default)]
    pub task_exe: String,
    #[serde(default)]
    pub records: Vec<NtpRecord>,
}

fn default_ntp_hours() -> i32 {
    6
}
fn default_neg_one() -> i32 {
    -1
}

impl Default for NtpCfg {
    fn default() -> Self {
        Self {
            enabled: true,
            auto_sync: true,
            interval_hours: 6,
            servers: Vec::new(),
            lan_detect: true,
            lan_servers: Vec::new(),
            lan_pinned: String::new(),
            best_server: String::new(),
            best_rtt_ms: -1,
            last_sync: String::new(),
            last_result: String::new(),
            last_offset_ms: 0,
            task_registered: false,
            task_hours: 0,
            task_exe: String::new(),
            records: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WallpaperDay {
    #[serde(default)]
    pub date: String,
    #[serde(default)]
    pub file: String,
    #[serde(default)]
    pub w: i32,
    #[serde(default)]
    pub h: i32,
    #[serde(default)]
    pub title: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WallpaperCfg {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_wp_history")]
    pub history_days: i32,
    #[serde(default = "default_wp_keep")]
    pub keep_months: i32,
    #[serde(default = "default_wp_res")]
    pub resolution: String,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default)]
    pub current: String,
    #[serde(default)]
    pub last_check: String,
    #[serde(default)]
    pub last_result: String,
    #[serde(default)]
    pub dir: String,
    #[serde(default)]
    pub days: Vec<WallpaperDay>,
}

fn default_wp_history() -> i32 {
    30
}
fn default_wp_keep() -> i32 {
    12
}
fn default_wp_res() -> String {
    "auto".to_string()
}

impl Default for WallpaperCfg {
    fn default() -> Self {
        Self {
            enabled: false,
            history_days: 30,
            keep_months: 12,
            resolution: default_wp_res(),
            pinned: false,
            current: String::new(),
            last_check: String::new(),
            last_result: String::new(),
            dir: String::new(),
            days: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WeatherCfg {
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Auto-detect weather location via IP when the user has not chosen a city.
    #[serde(default)]
    pub auto_locate: bool,
    #[serde(default = "default_city_code")]
    pub city_code: String,
    #[serde(default = "default_city_name")]
    pub city: String,
    #[serde(default = "default_weather_hours")]
    pub refresh_hours: f64,
    /// Temperature display unit: `"C"` (Celsius, default) or `"F"` (Fahrenheit).
    #[serde(default = "default_temp_unit")]
    pub temp_unit: String,
}

fn default_city_code() -> String {
    String::new()
}
fn default_city_name() -> String {
    String::new()
}
fn default_weather_hours() -> f64 {
    3.0
}
fn default_temp_unit() -> String {
    "C".to_string()
}

impl Default for WeatherCfg {
    fn default() -> Self {
        Self {
            enabled: true,
            auto_locate: true,
            city_code: String::new(),
            city: String::new(),
            refresh_hours: 3.0,
            temp_unit: default_temp_unit(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DatetimeCfg {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_day")]
    pub mode: String,
    #[serde(default = "default_true")]
    pub show_lunar: bool,
    #[serde(default = "default_true")]
    pub show_weather: bool,
    #[serde(default = "default_true")]
    pub show_holiday: bool,
    /// First day of week: `"auto"` (locale-based), `"monday"`, or `"sunday"`.
    #[serde(default = "default_week_start")]
    pub week_start: String,
    /// Holiday & rest/work badge region: `"auto"` (China when zh-CN/zh-TW), `"cn"`, or `"none"`.
    #[serde(default = "default_holiday_region")]
    pub holiday_region: String,
    #[serde(default = "default_dt_x")]
    pub x_ratio: f64,
    #[serde(default = "default_dt_y")]
    pub y_ratio: f64,
    #[serde(default)]
    pub manual: bool,
    #[serde(default = "default_one_f64")]
    pub scale: f64,
    #[serde(default)]
    pub locked: bool,
    /// Smart edge anchor: `"tl"`, `"tr"`, `"bl"`, `"br"`, or `"free"`/`""`
    #[serde(default)]
    pub anchor: String,
    #[serde(default)]
    pub margin_x: f64,
    #[serde(default)]
    pub margin_y: f64,
}

fn default_day() -> String {
    "day".to_string()
}
fn default_week_start() -> String {
    "auto".to_string()
}
fn default_holiday_region() -> String {
    "auto".to_string()
}
fn default_dt_x() -> f64 {
    0.62
}
fn default_dt_y() -> f64 {
    0.06
}
fn default_one_f64() -> f64 {
    1.0
}

impl Default for DatetimeCfg {
    fn default() -> Self {
        Self {
            enabled: true,
            mode: default_day(),
            show_lunar: true,
            show_weather: true,
            show_holiday: true,
            week_start: default_week_start(),
            holiday_region: default_holiday_region(),
            x_ratio: 0.78,
            y_ratio: 0.015,
            manual: false,
            scale: 1.0,
            locked: false,
            anchor: "tr".to_string(),
            margin_x: 14.0,
            margin_y: 14.0,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TodosCfg {
    #[serde(default = "default_true")]
    pub panel_visible: bool,
    #[serde(default = "default_todo_x")]
    pub x_ratio: f64,
    #[serde(default = "default_todo_y")]
    pub y_ratio: f64,
    #[serde(default = "default_todo_w")]
    pub width: f64,
    #[serde(default)]
    pub folded: bool,
    #[serde(default = "default_todo_max")]
    pub max_items: i32,
    #[serde(default)]
    pub opacity: i32,
    #[serde(default)]
    pub locked: bool,
    #[serde(default)]
    pub anchor: String,
    #[serde(default)]
    pub margin_x: f64,
    #[serde(default)]
    pub margin_y: f64,
}

fn default_todo_x() -> f64 {
    0.30
}
fn default_todo_y() -> f64 {
    0.34
}
fn default_todo_w() -> f64 {
    320.0
}
fn default_todo_max() -> i32 {
    20
}

impl Default for TodosCfg {
    fn default() -> Self {
        Self {
            panel_visible: true,
            x_ratio: 0.30,
            y_ratio: 0.34,
            width: 320.0,
            folded: false,
            max_items: 20,
            opacity: 0,
            locked: false,
            anchor: "tr".to_string(),
            margin_x: 14.0,
            margin_y: 360.0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MetricStyle {
    Ring,
    Bar,
    Curve,
    Text,
}

impl MetricStyle {
    pub fn label_zh(&self) -> &'static str {
        match self {
            MetricStyle::Ring => "环形",
            MetricStyle::Bar => "条状",
            MetricStyle::Curve => "曲线",
            MetricStyle::Text => "数值",
        }
    }

    pub fn label_en(&self) -> &'static str {
        match self {
            MetricStyle::Ring => "Ring",
            MetricStyle::Bar => "Bar",
            MetricStyle::Curve => "Curve",
            MetricStyle::Text => "Text",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MonitorGroup {
    Clock,
    Cpu,
    Gpu,
    Memory,
    Net,
    Disk,
    System,
}

impl MonitorGroup {
    pub fn all() -> &'static [MonitorGroup] {
        &[
            MonitorGroup::Clock,
            MonitorGroup::Cpu,
            MonitorGroup::Gpu,
            MonitorGroup::Memory,
            MonitorGroup::Net,
            MonitorGroup::Disk,
            MonitorGroup::System,
        ]
    }

    pub fn id(&self) -> &'static str {
        match self {
            MonitorGroup::Clock => "clock",
            MonitorGroup::Cpu => "cpu",
            MonitorGroup::Gpu => "gpu",
            MonitorGroup::Memory => "memory",
            MonitorGroup::Net => "net",
            MonitorGroup::Disk => "disk",
            MonitorGroup::System => "system",
        }
    }

    pub fn label_zh(&self) -> &'static str {
        match self {
            MonitorGroup::Clock => "时钟与日期",
            MonitorGroup::Cpu => "处理器 (CPU)",
            MonitorGroup::Gpu => "显卡 (GPU)",
            MonitorGroup::Memory => "内存",
            MonitorGroup::Net => "网络",
            MonitorGroup::Disk => "磁盘与存储",
            MonitorGroup::System => "电源与系统",
        }
    }

    pub fn label_en(&self) -> &'static str {
        match self {
            MonitorGroup::Clock => "Clock & Date",
            MonitorGroup::Cpu => "Processor (CPU)",
            MonitorGroup::Gpu => "Graphics (GPU)",
            MonitorGroup::Memory => "Memory",
            MonitorGroup::Net => "Network",
            MonitorGroup::Disk => "Disk & Storage",
            MonitorGroup::System => "Power & System",
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct MonitorMetricMeta {
    pub id: &'static str,
    pub group: MonitorGroup,
    pub name_zh: &'static str,
    pub name_en: &'static str,
    pub short_zh: &'static str,
    pub short_en: &'static str,
    pub desc_zh: &'static str,
    pub desc_en: &'static str,
    pub styles: &'static [MetricStyle],
    pub default_enabled: bool,
    pub default_style: MetricStyle,
}

pub const MONITOR_METRICS: &[MonitorMetricMeta] = &[
    // --- 时钟与日期 ---
    MonitorMetricMeta {
        id: "clock_time",
        group: MonitorGroup::Clock,
        name_zh: "当前时间（时:分:秒）",
        name_en: "Current Time (HH:MM:SS)",
        short_zh: "时间",
        short_en: "Time",
        desc_zh: "大号数字时钟显示时分秒",
        desc_en: "Digital clock showing hours, minutes, and seconds",
        styles: &[MetricStyle::Text],
        default_enabled: true,
        default_style: MetricStyle::Text,
    },
    MonitorMetricMeta {
        id: "clock_date",
        group: MonitorGroup::Clock,
        name_zh: "公历日期与星期",
        name_en: "Date & Weekday",
        short_zh: "日期",
        short_en: "Date",
        desc_zh: "显示当前月/日与星期几",
        desc_en: "Current month/day and day of week",
        styles: &[MetricStyle::Text],
        default_enabled: true,
        default_style: MetricStyle::Text,
    },
    MonitorMetricMeta {
        id: "clock_lunar",
        group: MonitorGroup::Clock,
        name_zh: "农历日期",
        name_en: "Lunar Date",
        short_zh: "农历",
        short_en: "Lunar",
        desc_zh: "显示传统农历月份与日序（如冬月初二）",
        desc_en: "Traditional Chinese lunar calendar date",
        styles: &[MetricStyle::Text],
        default_enabled: false,
        default_style: MetricStyle::Text,
    },
    // --- 处理器 ---
    MonitorMetricMeta {
        id: "cpu_load",
        group: MonitorGroup::Cpu,
        name_zh: "CPU 总使用率",
        name_en: "CPU Usage",
        short_zh: "负载",
        short_en: "Load",
        desc_zh: "Windows GetSystemTimes 实时总负载百分比",
        desc_en: "Overall CPU utilization via GetSystemTimes",
        styles: &[MetricStyle::Ring, MetricStyle::Bar, MetricStyle::Curve, MetricStyle::Text],
        default_enabled: true,
        default_style: MetricStyle::Ring,
    },
    MonitorMetricMeta {
        id: "cpu_temp",
        group: MonitorGroup::Cpu,
        name_zh: "CPU 温度",
        name_en: "CPU Temperature",
        short_zh: "温度",
        short_en: "Temp",
        desc_zh: "PawnIO 内核传感器 / ACPI ThermalZone 温度",
        desc_en: "PawnIO kernel sensor / ACPI ThermalZone temperature",
        styles: &[MetricStyle::Bar, MetricStyle::Ring, MetricStyle::Curve, MetricStyle::Text],
        default_enabled: true,
        default_style: MetricStyle::Bar,
    },
    MonitorMetricMeta {
        id: "cpu_clock",
        group: MonitorGroup::Cpu,
        name_zh: "CPU 运行频率",
        name_en: "CPU Frequency",
        short_zh: "频率",
        short_en: "Clock",
        desc_zh: "PDH 性能计数器换算实时主频 (GHz)",
        desc_en: "Real-time CPU frequency via PDH performance counter",
        styles: &[MetricStyle::Bar, MetricStyle::Ring, MetricStyle::Curve, MetricStyle::Text],
        default_enabled: true,
        default_style: MetricStyle::Bar,
    },
    MonitorMetricMeta {
        id: "cpu_fan",
        group: MonitorGroup::Cpu,
        name_zh: "CPU 风扇转速",
        name_en: "CPU Fan Speed",
        short_zh: "风扇",
        short_en: "Fan",
        desc_zh: "SuperIO (Nuvoton / ITE) 主板风扇转速 (RPM)",
        desc_en: "SuperIO motherboard fan tachometer (RPM)",
        styles: &[MetricStyle::Bar, MetricStyle::Ring, MetricStyle::Curve, MetricStyle::Text],
        default_enabled: true,
        default_style: MetricStyle::Bar,
    },
    MonitorMetricMeta {
        id: "cpu_power",
        group: MonitorGroup::Cpu,
        name_zh: "CPU 封装功耗",
        name_en: "CPU Package Power",
        short_zh: "功耗",
        short_en: "Power",
        desc_zh: "PawnIO 读取 RAPL MSR 封装功率 (W)",
        desc_en: "CPU package power via RAPL MSR (W)",
        styles: &[MetricStyle::Bar, MetricStyle::Ring, MetricStyle::Curve, MetricStyle::Text],
        default_enabled: true,
        default_style: MetricStyle::Bar,
    },
    MonitorMetricMeta {
        id: "cpu_voltage",
        group: MonitorGroup::Cpu,
        name_zh: "CPU 核心电压",
        name_en: "CPU Core Voltage",
        short_zh: "电压",
        short_en: "Volt",
        desc_zh: "PawnIO 读取处理器 MSR 核心电压 (V)",
        desc_en: "CPU core voltage via MSR (V)",
        styles: &[MetricStyle::Bar, MetricStyle::Ring, MetricStyle::Curve, MetricStyle::Text],
        default_enabled: false,
        default_style: MetricStyle::Text,
    },
    MonitorMetricMeta {
        id: "cpu_cores",
        group: MonitorGroup::Cpu,
        name_zh: "逻辑核心数",
        name_en: "Logical Cores",
        short_zh: "核心",
        short_en: "Cores",
        desc_zh: "系统可用逻辑处理器线程数",
        desc_en: "Number of logical processor threads",
        styles: &[MetricStyle::Text],
        default_enabled: false,
        default_style: MetricStyle::Text,
    },
    // --- 显卡 ---
    MonitorMetricMeta {
        id: "gpu_temp",
        group: MonitorGroup::Gpu,
        name_zh: "GPU 温度",
        name_en: "GPU Temperature",
        short_zh: "温度",
        short_en: "Temp",
        desc_zh: "NVML 显卡核心温度 (°C)",
        desc_en: "NVML GPU core temperature (°C)",
        styles: &[MetricStyle::Bar, MetricStyle::Ring, MetricStyle::Curve, MetricStyle::Text],
        default_enabled: true,
        default_style: MetricStyle::Bar,
    },
    MonitorMetricMeta {
        id: "gpu_load",
        group: MonitorGroup::Gpu,
        name_zh: "GPU 核心负载",
        name_en: "GPU Core Load",
        short_zh: "负载",
        short_en: "Load",
        desc_zh: "NVML / DXGI PDH 3D 引擎实时利用率 (%)",
        desc_en: "NVML / PDH 3D engine GPU utilization (%)",
        styles: &[MetricStyle::Bar, MetricStyle::Ring, MetricStyle::Curve, MetricStyle::Text],
        default_enabled: true,
        default_style: MetricStyle::Bar,
    },
    MonitorMetricMeta {
        id: "gpu_vram",
        group: MonitorGroup::Gpu,
        name_zh: "显存占用",
        name_en: "GPU VRAM Usage",
        short_zh: "显存",
        short_en: "VRAM",
        desc_zh: "NVML / DXGI 专用显存已用 / 总容量",
        desc_en: "Dedicated video memory used / total",
        styles: &[MetricStyle::Bar, MetricStyle::Ring, MetricStyle::Curve, MetricStyle::Text],
        default_enabled: true,
        default_style: MetricStyle::Bar,
    },
    MonitorMetricMeta {
        id: "gpu_fan",
        group: MonitorGroup::Gpu,
        name_zh: "GPU 风扇转速",
        name_en: "GPU Fan Speed",
        short_zh: "风扇",
        short_en: "Fan",
        desc_zh: "NVML 显卡散热风扇转速百分比 / RPM",
        desc_en: "NVML GPU fan speed (% / RPM)",
        styles: &[MetricStyle::Bar, MetricStyle::Ring, MetricStyle::Curve, MetricStyle::Text],
        default_enabled: true,
        default_style: MetricStyle::Bar,
    },
    MonitorMetricMeta {
        id: "gpu_mem_load",
        group: MonitorGroup::Gpu,
        name_zh: "显存控制器负载",
        name_en: "VRAM Controller Load",
        short_zh: "显存带宽",
        short_en: "MemLoad",
        desc_zh: "NVML 显存读写带宽占用率 (%)",
        desc_en: "NVML memory controller utilization (%)",
        styles: &[MetricStyle::Bar, MetricStyle::Ring, MetricStyle::Curve, MetricStyle::Text],
        default_enabled: false,
        default_style: MetricStyle::Bar,
    },
    MonitorMetricMeta {
        id: "gpu_power",
        group: MonitorGroup::Gpu,
        name_zh: "GPU 实时功耗",
        name_en: "GPU Power Draw",
        short_zh: "功耗",
        short_en: "Power",
        desc_zh: "NVML 显卡整卡功耗 (W)",
        desc_en: "NVML board power draw (W)",
        styles: &[MetricStyle::Bar, MetricStyle::Ring, MetricStyle::Curve, MetricStyle::Text],
        default_enabled: false,
        default_style: MetricStyle::Bar,
    },
    MonitorMetricMeta {
        id: "gpu_clock",
        group: MonitorGroup::Gpu,
        name_zh: "GPU 核心频率",
        name_en: "GPU Core Clock",
        short_zh: "频率",
        short_en: "Clock",
        desc_zh: "NVML 显卡图形核心当前频率 (MHz)",
        desc_en: "NVML current graphics clock (MHz)",
        styles: &[MetricStyle::Bar, MetricStyle::Ring, MetricStyle::Curve, MetricStyle::Text],
        default_enabled: false,
        default_style: MetricStyle::Text,
    },
    // --- 内存 ---
    MonitorMetricMeta {
        id: "mem_phys",
        group: MonitorGroup::Memory,
        name_zh: "物理内存占用",
        name_en: "Physical Memory",
        short_zh: "内存",
        short_en: "RAM",
        desc_zh: "已用物理内存 / 总内存及占比",
        desc_en: "Used / Total physical RAM & percentage",
        styles: &[MetricStyle::Bar, MetricStyle::Ring, MetricStyle::Curve, MetricStyle::Text],
        default_enabled: true,
        default_style: MetricStyle::Bar,
    },
    MonitorMetricMeta {
        id: "mem_avail",
        group: MonitorGroup::Memory,
        name_zh: "可用物理内存",
        name_en: "Available Memory",
        short_zh: "可用",
        short_en: "Avail",
        desc_zh: "当前剩余可用物理内存容量 (GB)",
        desc_en: "Available physical memory (GB)",
        styles: &[MetricStyle::Bar, MetricStyle::Ring, MetricStyle::Text],
        default_enabled: false,
        default_style: MetricStyle::Text,
    },
    MonitorMetricMeta {
        id: "mem_commit",
        group: MonitorGroup::Memory,
        name_zh: "虚拟 / 提交内存",
        name_en: "Committed Memory",
        short_zh: "提交",
        short_en: "Commit",
        desc_zh: "Windows 页面文件与提交总量占用",
        desc_en: "Windows commit charge / pagefile usage",
        styles: &[MetricStyle::Bar, MetricStyle::Ring, MetricStyle::Curve, MetricStyle::Text],
        default_enabled: false,
        default_style: MetricStyle::Bar,
    },
    // --- 网络 ---
    MonitorMetricMeta {
        id: "net_speed",
        group: MonitorGroup::Net,
        name_zh: "实时网速（下载 + 上传）",
        name_en: "Network Speed (Down + Up)",
        short_zh: "速率",
        short_en: "Speed",
        desc_zh: "合并显示实时下行/上行速率与历史双线",
        desc_en: "Combined download & upload rate with dual trace",
        styles: &[MetricStyle::Curve, MetricStyle::Bar, MetricStyle::Text],
        default_enabled: true,
        default_style: MetricStyle::Curve,
    },
    MonitorMetricMeta {
        id: "net_down",
        group: MonitorGroup::Net,
        name_zh: "下载速率（独立）",
        name_en: "Download Rate",
        short_zh: "下载",
        short_en: "Down",
        desc_zh: "单独展示网络下行吞吐速率",
        desc_en: "Dedicated download throughput metric",
        styles: &[MetricStyle::Curve, MetricStyle::Bar, MetricStyle::Ring, MetricStyle::Text],
        default_enabled: false,
        default_style: MetricStyle::Curve,
    },
    MonitorMetricMeta {
        id: "net_up",
        group: MonitorGroup::Net,
        name_zh: "上传速率（独立）",
        name_en: "Upload Rate",
        short_zh: "上传",
        short_en: "Up",
        desc_zh: "单独展示网络上行吞吐速率",
        desc_en: "Dedicated upload throughput metric",
        styles: &[MetricStyle::Curve, MetricStyle::Bar, MetricStyle::Ring, MetricStyle::Text],
        default_enabled: false,
        default_style: MetricStyle::Curve,
    },
    MonitorMetricMeta {
        id: "net_adapter",
        group: MonitorGroup::Net,
        name_zh: "活动网卡名称",
        name_en: "Active Network Adapter",
        short_zh: "网卡",
        short_en: "Adapter",
        desc_zh: "当前流量最高的活动网络适配器别名",
        desc_en: "Name of the primary active network interface",
        styles: &[MetricStyle::Text],
        default_enabled: false,
        default_style: MetricStyle::Text,
    },
    MonitorMetricMeta {
        id: "net_traffic",
        group: MonitorGroup::Net,
        name_zh: "网卡累计收发流量",
        name_en: "Total Network Traffic",
        short_zh: "累计",
        short_en: "Total",
        desc_zh: "本机启动以来物理网卡累计接收/发送字节量",
        desc_en: "Cumulative bytes received & sent since boot",
        styles: &[MetricStyle::Text],
        default_enabled: false,
        default_style: MetricStyle::Text,
    },
    // --- 磁盘与存储 ---
    MonitorMetricMeta {
        id: "disk_io",
        group: MonitorGroup::Disk,
        name_zh: "磁盘读写速率",
        name_en: "Disk Read / Write Rate",
        short_zh: "读写",
        short_en: "R/W",
        desc_zh: "PDH 物理磁盘实时读取与写入速度 (MB/s)",
        desc_en: "PDH physical disk read & write throughput",
        styles: &[MetricStyle::Curve, MetricStyle::Bar, MetricStyle::Text],
        default_enabled: false,
        default_style: MetricStyle::Curve,
    },
    MonitorMetricMeta {
        id: "disk_active",
        group: MonitorGroup::Disk,
        name_zh: "磁盘活动时间",
        name_en: "Disk Active Time",
        short_zh: "繁忙",
        short_en: "Active",
        desc_zh: "PDH 物理磁盘读写忙碌时间百分比 (%)",
        desc_en: "Physical disk busy time percentage (%)",
        styles: &[MetricStyle::Bar, MetricStyle::Ring, MetricStyle::Curve, MetricStyle::Text],
        default_enabled: false,
        default_style: MetricStyle::Bar,
    },
    MonitorMetricMeta {
        id: "disk_sys",
        group: MonitorGroup::Disk,
        name_zh: "系统盘 (C:) 空间占用",
        name_en: "System Drive (C:) Usage",
        short_zh: "系统盘",
        short_en: "SysDisk",
        desc_zh: "系统所在分区已用容量与总容量",
        desc_en: "Used / total capacity on the system drive",
        styles: &[MetricStyle::Bar, MetricStyle::Ring, MetricStyle::Text],
        default_enabled: false,
        default_style: MetricStyle::Bar,
    },
    MonitorMetricMeta {
        id: "disk_all",
        group: MonitorGroup::Disk,
        name_zh: "全部本地分区概览",
        name_en: "All Fixed Drives Overview",
        short_zh: "各盘",
        short_en: "Drives",
        desc_zh: "列出所有固定逻辑磁盘盘符的空间占用",
        desc_en: "Storage usage summary for all fixed drives",
        styles: &[MetricStyle::Bar, MetricStyle::Text],
        default_enabled: false,
        default_style: MetricStyle::Text,
    },
    // --- 电源与系统 ---
    MonitorMetricMeta {
        id: "sys_battery",
        group: MonitorGroup::System,
        name_zh: "电池电量与电源状态",
        name_en: "Battery & Power Status",
        short_zh: "电池",
        short_en: "Battery",
        desc_zh: "电池剩余电量百分比、充电状态或交流供电",
        desc_en: "Battery percentage, charging, or AC power status",
        styles: &[MetricStyle::Bar, MetricStyle::Ring, MetricStyle::Text],
        default_enabled: false,
        default_style: MetricStyle::Bar,
    },
    MonitorMetricMeta {
        id: "sys_uptime",
        group: MonitorGroup::System,
        name_zh: "系统已运行时间",
        name_en: "System Uptime",
        short_zh: "运行",
        short_en: "Uptime",
        desc_zh: "自本次开机以来系统持续运行时间",
        desc_en: "Elapsed time since last system boot",
        styles: &[MetricStyle::Text],
        default_enabled: false,
        default_style: MetricStyle::Text,
    },
    MonitorMetricMeta {
        id: "sys_procs",
        group: MonitorGroup::System,
        name_zh: "进程 / 线程 / 句柄数",
        name_en: "Processes / Threads / Handles",
        short_zh: "进程",
        short_en: "Procs",
        desc_zh: "系统当前活动进程数、线程数与内核句柄总数",
        desc_en: "Active system processes, threads, and handle counts",
        styles: &[MetricStyle::Text],
        default_enabled: false,
        default_style: MetricStyle::Text,
    },
];

pub fn find_metric_meta(id: &str) -> Option<&'static MonitorMetricMeta> {
    MONITOR_METRICS.iter().find(|m| m.id == id)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MonitorMetricCfg {
    pub id: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_metric_style")]
    pub style: MetricStyle,
}

fn default_metric_style() -> MetricStyle {
    MetricStyle::Bar
}

pub fn default_monitor_metrics() -> Vec<MonitorMetricCfg> {
    MONITOR_METRICS
        .iter()
        .map(|m| MonitorMetricCfg {
            id: m.id.to_string(),
            enabled: m.default_enabled,
            style: m.default_style,
        })
        .collect()
}

fn default_mon_group_order() -> Vec<String> {
    MonitorGroup::all().iter().map(|g| g.id().to_string()).collect()
}

fn default_mon_columns() -> u8 {
    1
}

fn default_net_adapter() -> String {
    "auto".to_string()
}

fn default_mon_col_left() -> Vec<String> {
    vec![
        "clock".to_string(),
        "cpu".to_string(),
        "memory".to_string(),
        "system".to_string(),
    ]
}

fn default_mon_col_right() -> Vec<String> {
    vec![
        "gpu".to_string(),
        "net".to_string(),
        "disk".to_string(),
    ]
}

impl MonitorGroup {
    pub fn from_id(id: &str) -> Option<Self> {
        match id {
            "clock" => Some(MonitorGroup::Clock),
            "cpu" => Some(MonitorGroup::Cpu),
            "gpu" => Some(MonitorGroup::Gpu),
            "memory" => Some(MonitorGroup::Memory),
            "net" => Some(MonitorGroup::Net),
            "disk" => Some(MonitorGroup::Disk),
            "system" => Some(MonitorGroup::System),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MonitorCfg {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_mon_x")]
    pub x_ratio: f64,
    #[serde(default = "default_mon_y")]
    pub y_ratio: f64,
    #[serde(default = "default_mon_w")]
    pub width: f64,
    #[serde(default = "default_one_f64")]
    pub scale: f64,
    #[serde(default = "default_mon_opacity")]
    pub opacity: i32,
    #[serde(default)]
    pub locked: bool,
    #[serde(default)]
    pub anchor: String,
    #[serde(default)]
    pub margin_x: f64,
    #[serde(default)]
    pub margin_y: f64,
    #[serde(default)]
    pub sensor_autostart: bool,
    #[serde(default = "default_true")]
    pub show_clock: bool,
    #[serde(default = "default_true")]
    pub show_cpu: bool,
    #[serde(default = "default_true")]
    pub show_gpu: bool,
    #[serde(default = "default_true")]
    pub show_memory: bool,
    #[serde(default = "default_true")]
    pub show_net: bool,
    #[serde(default = "default_true")]
    pub show_disk: bool,
    #[serde(default = "default_true")]
    pub show_system: bool,
    #[serde(default = "default_mon_columns")]
    pub columns: u8,
    #[serde(default)]
    pub auto_hide_unavailable: bool,
    #[serde(default = "default_net_adapter")]
    pub net_adapter: String,
    #[serde(default = "default_mon_group_order")]
    pub group_order: Vec<String>,
    #[serde(default = "default_mon_col_left")]
    pub col_left: Vec<String>,
    #[serde(default = "default_mon_col_right")]
    pub col_right: Vec<String>,
    #[serde(default = "default_monitor_metrics")]
    pub metrics: Vec<MonitorMetricCfg>,
}

pub const MONITOR_MIN_WIDTH: f64 = 220.0;
pub const MONITOR_MAX_WIDTH: f64 = 620.0;
pub const MONITOR_MIN_SCALE: f64 = 0.7;
pub const MONITOR_MAX_SCALE: f64 = 2.4;

fn default_mon_x() -> f64 {
    0.80
}
fn default_mon_y() -> f64 {
    0.58
}
fn default_mon_w() -> f64 {
    300.0
}
fn default_mon_opacity() -> i32 {
    26
}

impl Default for MonitorCfg {
    fn default() -> Self {
        Self {
            enabled: true,
            x_ratio: 0.80,
            y_ratio: 0.58,
            width: 300.0,
            scale: 1.0,
            opacity: 26,
            locked: false,
            anchor: "br".to_string(),
            margin_x: 14.0,
            margin_y: 14.0,
            sensor_autostart: false,
            show_clock: true,
            show_cpu: true,
            show_gpu: true,
            show_memory: true,
            show_net: true,
            show_disk: true,
            show_system: true,
            columns: 1,
            auto_hide_unavailable: false,
            net_adapter: default_net_adapter(),
            group_order: default_mon_group_order(),
            col_left: default_mon_col_left(),
            col_right: default_mon_col_right(),
            metrics: default_monitor_metrics(),
        }
    }
}

impl MonitorCfg {
    pub fn ensure_metrics(&mut self) {
        self.columns = self.columns.clamp(1, 2);

        // Preserve user's group ordering and append any new groups
        let mut norm_groups: Vec<String> = Vec::with_capacity(MonitorGroup::all().len());
        for gid in &self.group_order {
            if let Some(g) = MonitorGroup::from_id(gid) {
                let id_s = g.id().to_string();
                if !norm_groups.contains(&id_s) {
                    norm_groups.push(id_s);
                }
            }
        }
        for g in MonitorGroup::all() {
            let id_s = g.id().to_string();
            if !norm_groups.contains(&id_s) {
                norm_groups.push(id_s);
            }
        }
        self.group_order = norm_groups;

        // Normalize manual two-column layout lists so each group appears in exactly one column
        let mut seen_col = HashSet::new();
        let mut left = Vec::new();
        for gid in &self.col_left {
            if let Some(g) = MonitorGroup::from_id(gid) {
                let s = g.id().to_string();
                if seen_col.insert(s.clone()) {
                    left.push(s);
                }
            }
        }
        let mut right = Vec::new();
        for gid in &self.col_right {
            if let Some(g) = MonitorGroup::from_id(gid) {
                let s = g.id().to_string();
                if seen_col.insert(s.clone()) {
                    right.push(s);
                }
            }
        }
        for g in MonitorGroup::all() {
            let s = g.id().to_string();
            if seen_col.insert(s.clone()) {
                if default_mon_col_right().contains(&s) {
                    right.push(s);
                } else {
                    left.push(s);
                }
            }
        }
        self.col_left = left;
        self.col_right = right;

        // Preserve user's metric ordering and append any newly introduced metrics
        let mut normalized: Vec<MonitorMetricCfg> = Vec::with_capacity(MONITOR_METRICS.len());
        let mut seen = HashSet::new();
        for existing in &self.metrics {
            if let Some(meta) = find_metric_meta(&existing.id) {
                if seen.insert(meta.id) {
                    let style = if meta.styles.contains(&existing.style) {
                        existing.style
                    } else {
                        meta.default_style
                    };
                    normalized.push(MonitorMetricCfg {
                        id: meta.id.to_string(),
                        enabled: existing.enabled,
                        style,
                    });
                }
            }
        }
        for meta in MONITOR_METRICS {
            if seen.insert(meta.id) {
                normalized.push(MonitorMetricCfg {
                    id: meta.id.to_string(),
                    enabled: meta.default_enabled,
                    style: meta.default_style,
                });
            }
        }
        self.metrics = normalized;
    }

    pub fn ordered_groups(&self) -> Vec<MonitorGroup> {
        let mut out = Vec::with_capacity(MonitorGroup::all().len());
        for gid in &self.group_order {
            if let Some(g) = MonitorGroup::from_id(gid) {
                if !out.contains(&g) {
                    out.push(g);
                }
            }
        }
        for g in MonitorGroup::all() {
            if !out.contains(g) {
                out.push(*g);
            }
        }
        out
    }

    pub fn move_group(&mut self, group: MonitorGroup, delta: isize) {
        self.ensure_metrics();
        let Some(pos) = self.group_order.iter().position(|id| id == group.id()) else {
            return;
        };
        let target = (pos as isize + delta).clamp(0, (self.group_order.len() as isize) - 1) as usize;
        if target != pos {
            self.group_order.swap(pos, target);
        }
    }

    pub fn ordered_groups_in_column(&self, right: bool) -> Vec<MonitorGroup> {
        let src = if right { &self.col_right } else { &self.col_left };
        src.iter().filter_map(|id| MonitorGroup::from_id(id)).collect()
    }

    pub fn is_group_in_right_col(&self, group: MonitorGroup) -> bool {
        self.col_right.iter().any(|id| id == group.id())
    }

    pub fn move_group_in_column(&mut self, group: MonitorGroup, delta: isize) {
        self.ensure_metrics();
        let target_list = if self.is_group_in_right_col(group) {
            &mut self.col_right
        } else {
            &mut self.col_left
        };
        let Some(pos) = target_list.iter().position(|id| id == group.id()) else {
            return;
        };
        let target = (pos as isize + delta).clamp(0, (target_list.len() as isize) - 1) as usize;
        if target != pos {
            target_list.swap(pos, target);
        }
    }

    pub fn swap_group_column(&mut self, group: MonitorGroup) {
        self.ensure_metrics();
        let gid = group.id().to_string();
        if let Some(pos) = self.col_left.iter().position(|id| id == &gid) {
            self.col_left.remove(pos);
            self.col_right.push(gid);
        } else if let Some(pos) = self.col_right.iter().position(|id| id == &gid) {
            self.col_right.remove(pos);
            self.col_left.push(gid);
        }
    }

    pub fn swap_groups_in_layout(&mut self, a: MonitorGroup, b: MonitorGroup) {
        self.ensure_metrics();
        if self.columns != 2 {
            let pa = self.group_order.iter().position(|id| id == a.id());
            let pb = self.group_order.iter().position(|id| id == b.id());
            if let (Some(i), Some(j)) = (pa, pb) {
                self.group_order.swap(i, j);
            }
            return;
        }
        let in_r_a = self.is_group_in_right_col(a);
        let in_r_b = self.is_group_in_right_col(b);
        if in_r_a == in_r_b {
            let list = if in_r_a { &mut self.col_right } else { &mut self.col_left };
            let pa = list.iter().position(|id| id == a.id());
            let pb = list.iter().position(|id| id == b.id());
            if let (Some(i), Some(j)) = (pa, pb) {
                list.swap(i, j);
            }
        }
    }

    pub fn place_group_before(&mut self, group: MonitorGroup, to_right: bool, before: Option<MonitorGroup>) {
        self.ensure_metrics();
        let gid = group.id().to_string();
        if before == Some(group) {
            return;
        }
        if self.columns != 2 {
            self.group_order.retain(|id| id != &gid);
            if let Some(anchor) = before {
                if let Some(pos) = self.group_order.iter().position(|id| id == anchor.id()) {
                    self.group_order.insert(pos, gid);
                    return;
                }
            }
            self.group_order.push(gid);
            return;
        }
        self.col_left.retain(|id| id != &gid);
        self.col_right.retain(|id| id != &gid);
        let dst = if to_right { &mut self.col_right } else { &mut self.col_left };
        if let Some(anchor) = before {
            if let Some(pos) = dst.iter().position(|id| id == anchor.id()) {
                dst.insert(pos, gid);
                return;
            }
        }
        dst.push(gid);
    }

    pub fn move_metric_in_group(&mut self, metric_id: &str, delta: isize) {
        self.ensure_metrics();
        let Some(meta) = find_metric_meta(metric_id) else {
            return;
        };
        let group_indices: Vec<usize> = self
            .metrics
            .iter()
            .enumerate()
            .filter_map(|(idx, m)| {
                find_metric_meta(&m.id).and_then(|mm| if mm.group == meta.group { Some(idx) } else { None })
            })
            .collect();
        let Some(gpos) = group_indices.iter().position(|&idx| self.metrics[idx].id == metric_id) else {
            return;
        };
        let target_gpos = (gpos as isize + delta).clamp(0, (group_indices.len() as isize) - 1) as usize;
        if target_gpos != gpos {
            self.metrics.swap(group_indices[gpos], group_indices[target_gpos]);
        }
    }

    pub fn metrics_in_group_for_ui(&self, group: MonitorGroup) -> Vec<(&'static MonitorMetricMeta, bool, MetricStyle)> {
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        for entry in &self.metrics {
            if let Some(meta) = find_metric_meta(&entry.id) {
                if meta.group == group && seen.insert(meta.id) {
                    let style = if meta.styles.contains(&entry.style) {
                        entry.style
                    } else {
                        meta.default_style
                    };
                    out.push((meta, entry.enabled, style));
                }
            }
        }
        for meta in MONITOR_METRICS {
            if meta.group == group && seen.insert(meta.id) {
                out.push((meta, meta.default_enabled, meta.default_style));
            }
        }
        out
    }

    pub fn ordered_enabled_metrics_in_group(&self, group: MonitorGroup) -> Vec<(&'static MonitorMetricMeta, MetricStyle)> {
        self.metrics_in_group_for_ui(group)
            .into_iter()
            .filter_map(|(meta, on, style)| if on { Some((meta, style)) } else { None })
            .collect()
    }

    pub fn metric_state(&self, id: &str) -> (bool, MetricStyle) {
        if let Some(entry) = self.metrics.iter().find(|m| m.id == id) {
            if let Some(meta) = find_metric_meta(id) {
                let style = if meta.styles.contains(&entry.style) {
                    entry.style
                } else {
                    meta.default_style
                };
                return (entry.enabled, style);
            }
            return (entry.enabled, entry.style);
        }
        if let Some(meta) = find_metric_meta(id) {
            (meta.default_enabled, meta.default_style)
        } else {
            (false, MetricStyle::Bar)
        }
    }

    pub fn set_metric_state(&mut self, id: &str, enabled: bool, style: MetricStyle) {
        self.ensure_metrics();
        if let Some(entry) = self.metrics.iter_mut().find(|m| m.id == id) {
            entry.enabled = enabled;
            if let Some(meta) = find_metric_meta(id) {
                if meta.styles.contains(&style) {
                    entry.style = style;
                }
                if enabled {
                    match meta.group {
                        MonitorGroup::Clock => self.show_clock = true,
                        MonitorGroup::Cpu => self.show_cpu = true,
                        MonitorGroup::Gpu => self.show_gpu = true,
                        MonitorGroup::Memory => self.show_memory = true,
                        MonitorGroup::Net => self.show_net = true,
                        MonitorGroup::Disk => self.show_disk = true,
                        MonitorGroup::System => self.show_system = true,
                    }
                }
            }
        }
    }

    pub fn group_enabled(&self, group: MonitorGroup) -> bool {
        let mod_on = match group {
            MonitorGroup::Clock => self.show_clock,
            MonitorGroup::Cpu => self.show_cpu,
            MonitorGroup::Gpu => self.show_gpu,
            MonitorGroup::Memory => self.show_memory,
            MonitorGroup::Net => self.show_net,
            MonitorGroup::Disk => self.show_disk,
            MonitorGroup::System => self.show_system,
        };
        if !mod_on {
            return false;
        }
        self.enabled_metrics_in_group(group).next().is_some()
    }

    pub fn enabled_metrics_in_group(&self, group: MonitorGroup) -> impl Iterator<Item = (&'static MonitorMetricMeta, MetricStyle)> + '_ {
        MONITOR_METRICS.iter().filter_map(move |meta| {
            if meta.group != group {
                return None;
            }
            let (on, style) = self.metric_state(meta.id);
            if on {
                Some((meta, style))
            } else {
                None
            }
        })
    }

    pub fn enabled_metric_count(&self) -> usize {
        MONITOR_METRICS
            .iter()
            .filter(|meta| {
                let mod_on = match meta.group {
                    MonitorGroup::Clock => self.show_clock,
                    MonitorGroup::Cpu => self.show_cpu,
                    MonitorGroup::Gpu => self.show_gpu,
                    MonitorGroup::Memory => self.show_memory,
                    MonitorGroup::Net => self.show_net,
                    MonitorGroup::Disk => self.show_disk,
                    MonitorGroup::System => self.show_system,
                };
                mod_on && self.metric_state(meta.id).0
            })
            .count()
    }

    pub fn toggle_group(&mut self, group: MonitorGroup) {
        self.ensure_metrics();
        let currently_on = self.group_enabled(group);
        let next = !currently_on;
        match group {
            MonitorGroup::Clock => self.show_clock = next,
            MonitorGroup::Cpu => self.show_cpu = next,
            MonitorGroup::Gpu => self.show_gpu = next,
            MonitorGroup::Memory => self.show_memory = next,
            MonitorGroup::Net => self.show_net = next,
            MonitorGroup::Disk => self.show_disk = next,
            MonitorGroup::System => self.show_system = next,
        }
        if next && self.ordered_enabled_metrics_in_group(group).is_empty() {
            let defaults: &[&str] = match group {
                MonitorGroup::Disk => &["disk_io", "disk_sys"],
                MonitorGroup::System => &["sys_battery", "sys_uptime"],
                _ => &[],
            };
            let mut any = false;
            for entry in &mut self.metrics {
                if let Some(meta) = find_metric_meta(&entry.id) {
                    if meta.group == group && (meta.default_enabled || defaults.contains(&meta.id)) {
                        entry.enabled = true;
                        any = true;
                    }
                }
            }
            if !any {
                for entry in &mut self.metrics {
                    if let Some(meta) = find_metric_meta(&entry.id) {
                        if meta.group == group {
                            entry.enabled = true;
                        }
                    }
                }
            }
        }
    }

    pub fn reset_metrics_to_default(&mut self) {
        self.metrics = default_monitor_metrics();
        self.group_order = default_mon_group_order();
        self.col_left = default_mon_col_left();
        self.col_right = default_mon_col_right();
        self.columns = 1;
        self.auto_hide_unavailable = false;
        self.net_adapter = default_net_adapter();
        self.show_clock = true;
        self.show_cpu = true;
        self.show_gpu = true;
        self.show_memory = true;
        self.show_net = true;
        self.show_disk = true;
        self.show_system = true;
    }

    pub fn enabled_module_ids(&self) -> Vec<&'static str> {
        let mut ids = Vec::with_capacity(7);
        if self.group_enabled(MonitorGroup::Clock) {
            ids.push("clock");
        }
        if self.group_enabled(MonitorGroup::Cpu) {
            ids.push("cpu");
        }
        if self.group_enabled(MonitorGroup::Gpu) {
            ids.push("gpu");
        }
        if self.group_enabled(MonitorGroup::Memory) {
            ids.push("memory");
        }
        if self.group_enabled(MonitorGroup::Net) {
            ids.push("net");
        }
        if self.group_enabled(MonitorGroup::Disk) {
            ids.push("disk");
        }
        if self.group_enabled(MonitorGroup::System) {
            ids.push("system");
        }
        ids
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NotesCfg {
    #[serde(default = "default_true")]
    pub visible: bool,
    #[serde(default = "default_note_color")]
    pub default_color: String,
    #[serde(default = "default_note_w")]
    pub default_width: f64,
    #[serde(default)]
    pub default_height: f64,
    #[serde(default)]
    pub auto_lock_minutes: i32,
    #[serde(default = "default_true")]
    pub allow_hello: bool,
    #[serde(default = "default_true")]
    pub edit_on_create: bool,
    #[serde(default = "default_note_max")]
    pub max_count: i32,
    #[serde(default)]
    pub opacity: i32,
}

fn default_note_color() -> String {
    "#FFF3B0".to_string()
}
fn default_note_w() -> f64 {
    236.0
}
fn default_note_max() -> i32 {
    3
}

impl Default for NotesCfg {
    fn default() -> Self {
        Self {
            visible: true,
            default_color: default_note_color(),
            default_width: 236.0,
            default_height: 0.0,
            auto_lock_minutes: 0,
            allow_hello: true,
            edit_on_create: true,
            max_count: 3,
            opacity: 0,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WebDavCfg {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub username: String,
    #[serde(default)]
    pub password: String,
    #[serde(default = "default_dav_dir")]
    pub remote_dir: String,
    #[serde(default)]
    pub auto_sync: bool,
    #[serde(default)]
    pub last_sync: String,
}

fn default_dav_dir() -> String {
    "DesktopOrganizer".to_string()
}

impl Default for WebDavCfg {
    fn default() -> Self {
        Self {
            enabled: false,
            url: String::new(),
            username: String::new(),
            password: String::new(),
            remote_dir: default_dav_dir(),
            auto_sync: false,
            last_sync: String::new(),
        }
    }
}

impl WebDavCfg {
    pub fn plain_password(&self) -> String {
        crate::note_crypto::unprotect_string(&self.password)
    }

    pub fn set_plain_password(&mut self, plain: &str) {
        self.password = crate::note_crypto::protect_string(plain);
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HotkeysCfg {
    #[serde(default = "default_hk_search")]
    pub search: String,
    #[serde(default = "default_hk_toggle")]
    pub toggle: String,
    #[serde(default = "default_hk_organize")]
    pub organize: String,
    #[serde(default = "default_hk_new_box")]
    pub new_box: String,
    #[serde(default = "default_hk_new_note")]
    pub new_note: String,
}

fn default_hk_search() -> String {
    "Ctrl+Alt+-".to_string()
}
fn default_hk_toggle() -> String {
    "Ctrl+Alt+F10".to_string()
}
fn default_hk_organize() -> String {
    "Ctrl+Alt+R".to_string()
}
fn default_hk_new_box() -> String {
    "Ctrl+Alt+N".to_string()
}
fn default_hk_new_note() -> String {
    "Ctrl+Alt+M".to_string()
}

impl Default for HotkeysCfg {
    fn default() -> Self {
        Self {
            search: default_hk_search(),
            toggle: default_hk_toggle(),
            organize: default_hk_organize(),
            new_box: default_hk_new_box(),
            new_note: default_hk_new_note(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScreenshotCfg {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_shot_hk")]
    pub hotkey: String,
    #[serde(default)]
    pub save_dir: String,
    #[serde(default = "default_shot_name")]
    pub file_name: String,
    #[serde(default = "default_shot_fmt")]
    pub format: String,
    #[serde(default = "default_jpg_q")]
    pub jpg_quality: i32,
    #[serde(default = "default_true")]
    pub auto_save: bool,
    #[serde(default = "default_true")]
    pub copy_to_clipboard: bool,
    #[serde(default)]
    pub include_cursor: bool,
    #[serde(default = "default_annot_color")]
    pub annot_color: String,
    #[serde(default = "default_annot_width")]
    pub annot_width: i32,
    #[serde(default = "default_mosaic")]
    pub mosaic_block: i32,
    #[serde(default = "default_true")]
    pub ocr_success_tip: bool,
    #[serde(default = "default_shot_full_hk")]
    pub fullscreen_hotkey: String,
    #[serde(default = "default_shot_win_hk")]
    pub window_hotkey: String,
    // Pin window defaults & hotkeys
    #[serde(default = "default_true")]
    pub pin_default_topmost: bool,
    #[serde(default = "default_true")]
    pub pin_default_shadow: bool,
    #[serde(default = "default_pin_wheel_step")]
    pub pin_wheel_step: i32,
    #[serde(default = "default_pin_passthrough_hk")]
    pub pin_passthrough_hotkey: String,
    #[serde(default = "default_pin_toggle_all_hk")]
    pub pin_toggle_all_hotkey: String,
    // Screen recording defaults & hotkeys
    #[serde(default = "default_rec_hk")]
    pub rec_hotkey: String,
    #[serde(default = "default_rec_mode")]
    pub rec_mode: String,
    #[serde(default = "default_rec_format")]
    pub rec_format: String,
    #[serde(default = "default_rec_fps")]
    pub rec_fps: i32,
    #[serde(default = "default_true")]
    pub rec_system_audio: bool,
    #[serde(default = "default_true")]
    pub rec_mic_audio: bool,
    #[serde(default = "default_true")]
    pub rec_include_cursor: bool,
    #[serde(default)]
    pub rec_save_dir: String,
}

fn default_shot_hk() -> String {
    "Alt+Z".to_string()
}
fn default_shot_full_hk() -> String {
    "Ctrl+Alt+X".to_string()
}
fn default_shot_win_hk() -> String {
    "Ctrl+Alt+Z".to_string()
}
fn default_pin_wheel_step() -> i32 {
    10
}
fn default_pin_passthrough_hk() -> String {
    "Ctrl+Alt+P".to_string()
}
fn default_pin_toggle_all_hk() -> String {
    "Ctrl+Alt+O".to_string()
}
fn default_rec_hk() -> String {
    "Ctrl+Alt+G".to_string()
}
fn default_rec_mode() -> String {
    "normal".to_string()
}
fn default_rec_format() -> String {
    "mp4".to_string()
}
fn default_rec_fps() -> i32 {
    24
}
fn default_shot_name() -> String {
    "截图_{yyyy}{MM}{dd}_{HH}{mm}{ss}".to_string()
}
fn default_shot_fmt() -> String {
    "png".to_string()
}
fn default_jpg_q() -> i32 {
    92
}
fn default_annot_color() -> String {
    "#E53935".to_string()
}
fn default_annot_width() -> i32 {
    7
}
fn default_mosaic() -> i32 {
    12
}

impl Default for ScreenshotCfg {
    fn default() -> Self {
        Self {
            enabled: true,
            hotkey: default_shot_hk(),
            save_dir: String::new(),
            file_name: default_shot_name(),
            format: default_shot_fmt(),
            jpg_quality: 92,
            auto_save: true,
            copy_to_clipboard: true,
            include_cursor: false,
            annot_color: default_annot_color(),
            annot_width: 7,
            mosaic_block: 12,
            ocr_success_tip: true,
            fullscreen_hotkey: default_shot_full_hk(),
            window_hotkey: default_shot_win_hk(),
            pin_default_topmost: true,
            pin_default_shadow: true,
            pin_wheel_step: 10,
            pin_passthrough_hotkey: default_pin_passthrough_hk(),
            pin_toggle_all_hotkey: default_pin_toggle_all_hk(),
            rec_hotkey: default_rec_hk(),
            rec_mode: default_rec_mode(),
            rec_format: default_rec_format(),
            rec_fps: 24,
            rec_system_audio: true,
            rec_mic_audio: true,
            rec_include_cursor: true,
            rec_save_dir: String::new(),
        }
    }
}

pub fn default_clipboard_slot_hotkeys() -> Vec<String> {
    vec![
        "Ctrl+1".to_string(),
        "Ctrl+2".to_string(),
        "Ctrl+3".to_string(),
        "Ctrl+4".to_string(),
        "Ctrl+5".to_string(),
        "Ctrl+6".to_string(),
        "Ctrl+7".to_string(),
        "Ctrl+8".to_string(),
        "Ctrl+9".to_string(),
        "Ctrl+0".to_string(),
    ]
}

fn default_clicker_mode() -> String {
    "window".to_string()
}
fn default_clicker_btn() -> String {
    "left".to_string()
}
fn default_clicker_key() -> String {
    "Space".to_string()
}
fn default_clicker_interval() -> f64 {
    0.3
}
fn default_clicker_jitter() -> i32 {
    50
}
fn default_clicker_toggle_hk() -> String {
    "F8".to_string()
}
fn default_clicker_lock_hk() -> String {
    "Ctrl+F8".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AutoClickerCfg {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_clicker_mode")]
    pub mode: String, // "window" (后台锁定窗口) | "cursor" (全局跟随鼠标)
    #[serde(default = "default_clicker_btn")]
    pub button: String, // "left" | "middle" | "right" | "key"
    #[serde(default = "default_clicker_key")]
    pub key_spec: String,
    #[serde(default = "default_clicker_interval")]
    pub interval_sec: f64,
    #[serde(default = "default_clicker_jitter")]
    pub jitter_px: i32,
    #[serde(default = "default_clicker_toggle_hk")]
    pub toggle_hotkey: String,
    #[serde(default = "default_clicker_lock_hk")]
    pub lock_hotkey: String,
}

impl Default for AutoClickerCfg {
    fn default() -> Self {
        Self {
            enabled: true,
            mode: default_clicker_mode(),
            button: default_clicker_btn(),
            key_spec: default_clicker_key(),
            interval_sec: default_clicker_interval(),
            jitter_px: default_clicker_jitter(),
            toggle_hotkey: default_clicker_toggle_hk(),
            lock_hotkey: default_clicker_lock_hk(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClipboardCfg {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_clip_max")]
    pub max_items: i32,
    #[serde(default = "default_true")]
    pub hold_ctrl_paste: bool,
    #[serde(default = "default_clipboard_slot_hotkeys")]
    pub slot_hotkeys: Vec<String>,
}

fn default_clip_max() -> i32 {
    10
}

impl Default for ClipboardCfg {
    fn default() -> Self {
        Self {
            enabled: true,
            max_items: 10,
            hold_ctrl_paste: true,
            slot_hotkeys: default_clipboard_slot_hotkeys(),
        }
    }
}

fn is_zero_f64(v: &f64) -> bool {
    *v == 0.0
}
fn is_false(v: &bool) -> bool {
    !*v
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BoxSpec {
    #[serde(default)]
    pub id: String,
    #[serde(default = "default_box_name")]
    pub name: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub patterns: Vec<String>,
    #[serde(default)]
    pub recent_days: i32,
    #[serde(default = "default_box_x")]
    pub x_ratio: f64,
    #[serde(default = "default_box_y")]
    pub y_ratio: f64,
    #[serde(default = "default_box_w")]
    pub width: f64,
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub height: f64,
    #[serde(default)]
    pub collapsed: bool,
    #[serde(default = "default_sort_name")]
    pub sort: String,
    #[serde(default = "default_item_view")]
    pub view: String,
    #[serde(default)]
    pub locked: bool,
    #[serde(default)]
    pub autohide: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub y_before_dock: Option<f64>,
    #[serde(default)]
    pub hide_when_empty: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pins: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub subfolders: bool,
    #[serde(default)]
    pub auto_size: bool,
    #[serde(default)]
    pub auto_arrange: bool,
    #[serde(default)]
    pub active_tab: String,
    #[serde(default)]
    pub max_rows: i32,
    #[serde(default, skip_serializing_if = "is_false")]
    pub tab_hover: bool,
    /// Whether this category tab is visible in the desktop box (defaults to `true`).
    #[serde(default = "default_true")]
    pub visible: bool,
}

fn default_box_name() -> String {
    "格子".to_string()
}
fn default_box_x() -> f64 {
    0.825
}
fn default_box_y() -> f64 {
    0.10
}
fn default_box_w() -> f64 {
    240.0
}
fn default_sort_name() -> String {
    "name".to_string()
}

impl Default for BoxSpec {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: default_box_name(),
            kind: "custom".to_string(),
            patterns: Vec::new(),
            recent_days: 0,
            x_ratio: 0.825,
            y_ratio: 0.10,
            width: 240.0,
            height: 0.0,
            collapsed: false,
            sort: default_sort_name(),
            view: default_item_view(),
            locked: false,
            autohide: false,
            y_before_dock: None,
            hide_when_empty: false,
            pins: None,
            path: None,
            subfolders: false,
            auto_size: false,
            auto_arrange: false,
            active_tab: String::new(),
            max_rows: 0,
            tab_hover: false,
            visible: true,
        }
    }
}

impl BoxSpec {
    pub fn default_merged() -> Self {
        Self {
            id: "merged".to_string(),
            name: "桌面".to_string(),
            kind: "merged".to_string(),
            x_ratio: 0.010,
            y_ratio: 0.015,
            width: 336.0,
            auto_size: true,
            auto_arrange: true,
            active_tab: "system".to_string(),
            sort: "name".to_string(),
            max_rows: 6,
            ..Default::default()
        }
    }

    pub fn is_pin_box(&self) -> bool {
        self.kind.eq_ignore_ascii_case("dir")
    }

    pub fn is_builtin_tab(&self) -> bool {
        matches!(
            self.id.as_str(),
            "system" | "programs" | "documents" | "folders" | "images" | "archives" | "recent" | "other"
        )
    }
}

pub fn default_system_box() -> BoxSpec {
    BoxSpec {
        id: "system".to_string(),
        name: "系统".to_string(),
        kind: "system".to_string(),
        visible: true,
        ..Default::default()
    }
}

pub fn default_boxes() -> Vec<BoxSpec> {
    vec![
        default_system_box(),
        BoxSpec {
            id: "programs".to_string(),
            name: "程序".to_string(),
            kind: "programs".to_string(),
            ..Default::default()
        },
        BoxSpec {
            id: "documents".to_string(),
            name: "文档".to_string(),
            kind: "documents".to_string(),
            ..Default::default()
        },
        BoxSpec {
            id: "folders".to_string(),
            name: "文件夹".to_string(),
            kind: "folders".to_string(),
            ..Default::default()
        },
        BoxSpec {
            id: "images".to_string(),
            name: "图片".to_string(),
            kind: "images".to_string(),
            view: "preview".to_string(),
            ..Default::default()
        },
        BoxSpec {
            id: "archives".to_string(),
            name: "压缩包".to_string(),
            kind: "archives".to_string(),
            ..Default::default()
        },
        BoxSpec {
            id: "recent".to_string(),
            name: "最近 7 天".to_string(),
            kind: "recent".to_string(),
            recent_days: 7,
            ..Default::default()
        },
        BoxSpec {
            id: "other".to_string(),
            name: "其他".to_string(),
            kind: "other".to_string(),
            ..Default::default()
        },
    ]
}

impl Default for AppConfig {
    fn default() -> Self {
        Self::defaults()
    }
}

impl AppConfig {
    pub fn defaults() -> Self {
        let sys_lang = crate::i18n::detect_system_lang();
        let weather = WeatherCfg {
            temp_unit: if !matches!(sys_lang, crate::i18n::Lang::ZhCn | crate::i18n::Lang::ZhTw) {
                let langid = unsafe { windows::Win32::Globalization::GetUserDefaultUILanguage() };
                crate::i18n::default_temp_unit_for_langid(langid).to_string()
            } else {
                default_temp_unit()
            },
            ..WeatherCfg::default()
        };
        let mut datetime = DatetimeCfg::default();
        if !matches!(sys_lang, crate::i18n::Lang::ZhCn | crate::i18n::Lang::ZhTw) {
            datetime.show_lunar = false;
        }
        Self {
            version: CURRENT_VERSION,
            first_run: false,
            overlay_enabled: true,
            general: GeneralCfg::default(),
            appearance: AppearanceCfg::default(),
            rules: RulesCfg::default(),
            search: SearchCfg::default(),
            ntp: NtpCfg::default(),
            wallpaper: WallpaperCfg::default(),
            weather,
            datetime,
            todos: TodosCfg::default(),
            monitor: MonitorCfg::default(),
            notes: NotesCfg::default(),
            webdav: WebDavCfg::default(),
            hotkeys: HotkeysCfg::default(),
            screenshot: ScreenshotCfg::default(),
            clipboard: ClipboardCfg::default(),
            auto_clicker: AutoClickerCfg::default(),
            quick_actions: QuickActionCfg::default(),
            translate: TranslateCfg::default(),
            proxy: ProxyCfg::default(),
            shutdown: ShutdownCfg::default(),
            reminders: RemindersCfg::default(),
            wol: WolCfg::default(),
            merged: BoxSpec::default_merged(),
            boxes: default_boxes(),
            pinned: HashMap::new(),
            layout_profiles: HashMap::new(),
            path: app_info::config_path(),
            layout_reset: false,
        }
    }

    /// Snapshots current panel/box/note coordinates into the per-resolution profile `sig`.
    pub fn capture_layout_profile(&mut self, sig: &str, notes: &[(String, f64, f64)]) {
        if sig.trim().is_empty() {
            return;
        }
        let mut pin_boxes = HashMap::new();
        for b in &self.boxes {
            if b.is_pin_box() {
                pin_boxes.insert(
                    b.id.clone(),
                    WidgetPosSnap {
                        x_ratio: b.x_ratio,
                        y_ratio: b.y_ratio,
                        anchor: String::new(),
                        margin_x: 0.0,
                        margin_y: 0.0,
                    },
                );
            }
        }
        let mut note_map = HashMap::new();
        for (id, xr, yr) in notes {
            note_map.insert(id.clone(), (*xr, *yr));
        }
        let snap = ScreenLayoutSnapshot {
            merged: Some(WidgetPosSnap {
                x_ratio: self.merged.x_ratio,
                y_ratio: self.merged.y_ratio,
                anchor: String::new(),
                margin_x: 0.0,
                margin_y: 0.0,
            }),
            pin_boxes,
            datetime: Some(WidgetPosSnap {
                x_ratio: self.datetime.x_ratio,
                y_ratio: self.datetime.y_ratio,
                anchor: self.datetime.anchor.clone(),
                margin_x: self.datetime.margin_x,
                margin_y: self.datetime.margin_y,
            }),
            todos: Some(WidgetPosSnap {
                x_ratio: self.todos.x_ratio,
                y_ratio: self.todos.y_ratio,
                anchor: self.todos.anchor.clone(),
                margin_x: self.todos.margin_x,
                margin_y: self.todos.margin_y,
            }),
            monitor: Some(WidgetPosSnap {
                x_ratio: self.monitor.x_ratio,
                y_ratio: self.monitor.y_ratio,
                anchor: self.monitor.anchor.clone(),
                margin_x: self.monitor.margin_x,
                margin_y: self.monitor.margin_y,
            }),
            notes: note_map,
        };
        // Keep at most 16 most recent profiles to prevent unbounded growth
        if !self.layout_profiles.contains_key(sig) && self.layout_profiles.len() >= 16 {
            if let Some(first_k) = self.layout_profiles.keys().next().cloned() {
                self.layout_profiles.remove(&first_k);
            }
        }
        self.layout_profiles.insert(sig.to_string(), snap);
    }

    /// Restores a previously saved layout profile for resolution signature `sig`.
    /// Returns the saved note positions if the profile exists.
    pub fn apply_layout_profile(&mut self, sig: &str) -> Option<HashMap<String, (f64, f64)>> {
        let snap = self.layout_profiles.get(sig)?.clone();
        if let Some(m) = snap.merged {
            self.merged.x_ratio = m.x_ratio;
            self.merged.y_ratio = m.y_ratio;
        }
        for b in &mut self.boxes {
            if let Some(p) = snap.pin_boxes.get(&b.id) {
                b.x_ratio = p.x_ratio;
                b.y_ratio = p.y_ratio;
            }
        }
        if let Some(d) = snap.datetime {
            self.datetime.x_ratio = d.x_ratio;
            self.datetime.y_ratio = d.y_ratio;
            self.datetime.anchor = d.anchor;
            self.datetime.margin_x = d.margin_x;
            self.datetime.margin_y = d.margin_y;
        }
        if let Some(t) = snap.todos {
            self.todos.x_ratio = t.x_ratio;
            self.todos.y_ratio = t.y_ratio;
            self.todos.anchor = t.anchor;
            self.todos.margin_x = t.margin_x;
            self.todos.margin_y = t.margin_y;
        }
        if let Some(mon) = snap.monitor {
            self.monitor.x_ratio = mon.x_ratio;
            self.monitor.y_ratio = mon.y_ratio;
            self.monitor.anchor = mon.anchor;
            self.monitor.margin_x = mon.margin_x;
            self.monitor.margin_y = mon.margin_y;
        }
        Some(snap.notes)
    }

    pub fn load() -> Self {
        let primary = app_info::config_path();
        let legacy = app_info::legacy_config_path();
        let target = if primary.exists() {
            primary.clone()
        } else if legacy.exists() {
            legacy
        } else {
            let mut cfg = Self::defaults();
            cfg.first_run = true;
            cfg.path = primary;
            let _ = cfg.save(false);
            return cfg;
        };

        match fs::read_to_string(&target) {
            Ok(raw) => {
                let cleaned = strip_json_comments_and_trailing_commas(raw.trim_start_matches('\u{feff}'));
                match serde_json::from_str::<AppConfig>(&cleaned) {
                    Ok(mut cfg) => {
                        cfg.path = primary;
                        let had_overlap = cfg
                            .boxes
                            .iter()
                            .any(|b| CANONICAL_IDS.contains(&b.id.as_str()));
                        if cfg.boxes.is_empty() || !had_overlap {
                            backup_file(&target, "legacy");
                            let keep_autostart = cfg.general.auto_start;
                            cfg = Self::defaults();
                            cfg.general.auto_start = keep_autostart;
                            cfg.layout_reset = true;
                        }
                        cfg.canonicalize();
                        let _ = cfg.save(false);
                        cfg
                    }
                    Err(e) => {
                        crate::diag::error(&format!("配置文件损坏: {}", e));
                        backup_file(&target, "corrupt");
                        let mut cfg = Self::defaults();
                        cfg.layout_reset = true;
                        cfg.path = primary;
                        let _ = cfg.save(false);
                        cfg
                    }
                }
            }
            Err(_) => {
                let mut cfg = Self::defaults();
                cfg.first_run = true;
                cfg.path = primary;
                let _ = cfg.save(false);
                cfg
            }
        }
    }

    pub fn load_from_dir(dir: &Path) -> Self {
        let path = dir.join("config.csharp.json");
        if let Ok(raw) = fs::read_to_string(&path) {
            let cleaned = strip_json_comments_and_trailing_commas(raw.trim_start_matches('\u{feff}'));
            if let Ok(mut cfg) = serde_json::from_str::<AppConfig>(&cleaned) {
                cfg.path = path;
                cfg.canonicalize();
                return cfg;
            }
        }
        let mut cfg = Self::defaults();
        cfg.path = path;
        cfg
    }

    pub fn canonicalize(&mut self) {
        // 1. Backfill missing built-in boxes
        let defaults = default_boxes();
        let existing: HashSet<String> = self.boxes.iter().map(|b| b.id.clone()).collect();
        let mut newly_added = HashSet::new();
        for def in defaults {
            if !existing.contains(&def.id) {
                newly_added.insert(def.id.clone());
                self.boxes.push(def);
            }
        }

        // Order adjustments for newly added built-in tabs
        if newly_added.contains("system") {
            if let Some(pos) = self.boxes.iter().position(|b| !b.is_pin_box() && b.id == "system") {
                let sys = self.boxes.remove(pos);
                self.boxes.insert(0, sys);
            }
        }
        if newly_added.contains("archives") {
            move_box_after(&mut self.boxes, "archives", "images");
        }
        if newly_added.contains("recent") {
            move_box_after(&mut self.boxes, "recent", "archives");
        }

        // 2. Pin box migration (v11 data-shape based)
        for b in &mut self.boxes {
            if b.kind.eq_ignore_ascii_case("dir") {
                let mut pins = b.pins.take().unwrap_or_default();
                if let Some(legacy_path) = b.path.take() {
                    let t = legacy_path.trim();
                    if !t.is_empty() {
                        pins.insert(0, t.to_string());
                    }
                }
                b.subfolders = false;
                let mut seen = HashSet::new();
                let mut deduped = Vec::new();
                for p in pins {
                    let norm = p.trim().replace('/', "\\").trim_end_matches('\\').to_string();
                    if norm.is_empty() {
                        continue;
                    }
                    let key = norm.to_ascii_lowercase();
                    if seen.insert(key) {
                        deduped.push(norm);
                    }
                }
                b.pins = Some(deduped);
            } else {
                b.pins = None;
                b.path = None;
            }

            if b.id == "other" {
                b.hide_when_empty = false;
            }
            if b.kind == "recent" {
                b.recent_days = b.recent_days.clamp(1, 365);
            } else {
                b.recent_days = b.recent_days.clamp(0, 365);
            }
            b.width = b.width.max(120.0);
            if b.height < 80.0 {
                b.height = 0.0;
            } else if b.height > 4000.0 {
                b.height = 4000.0;
            }
        }

        // Ensure built-in "system" tab exists at index 0 if absent
        if !self
            .boxes
            .iter()
            .any(|b| !b.is_pin_box() && (b.id == "system" || b.kind == "system"))
        {
            self.boxes.insert(0, default_system_box());
        }

        // Ensure at least one category tab stays visible
        if !self.boxes.iter().any(|b| !b.is_pin_box() && b.visible) {
            if let Some(first_tab) = self.boxes.iter_mut().find(|b| !b.is_pin_box()) {
                first_tab.visible = true;
            }
        }

        // Merged clamps
        self.merged.id = "merged".to_string();
        self.merged.kind = "merged".to_string();
        self.merged.width = self.merged.width.clamp(200.0, 760.0);
        if self.merged.max_rows == 0 {
            self.merged.max_rows = 6;
        }
        self.merged.max_rows = self.merged.max_rows.clamp(2, 12);
        if self.merged.active_tab.is_empty()
            || !self
                .boxes
                .iter()
                .any(|b| !b.is_pin_box() && b.visible && b.id == self.merged.active_tab)
        {
            self.merged.active_tab = self
                .boxes
                .iter()
                .find(|b| !b.is_pin_box() && b.visible)
                .map(|b| b.id.clone())
                .unwrap_or_else(|| "system".to_string());
        }

        // 3. Versioned migrations
        if self.version < 3 {
            self.general.hide_native_icons = true;
        }
        if self.version < 4 {
            if let Some(pos) = self.boxes.iter().position(|b| b.id == "other") {
                let other = self.boxes.remove(pos);
                self.boxes.push(other);
            }
        }
        if self.version < 14 {
            self.screenshot = ScreenshotCfg::default();
        }
        if self.version < 15 && self.screenshot.annot_width == 3 {
            self.screenshot.annot_width = 7;
        }
        if self.version < 16 {
            if self.clipboard.slot_hotkeys.len() != 10 {
                self.clipboard.slot_hotkeys = default_clipboard_slot_hotkeys();
            }
        }
        if self.version < 17 {
            let old_defaults = [
                "Ctrl+Alt+1",
                "Ctrl+Alt+2",
                "Ctrl+Alt+3",
                "Ctrl+Alt+4",
                "Ctrl+Alt+5",
                "Ctrl+Alt+6",
                "Ctrl+Alt+7",
                "Ctrl+Alt+8",
                "Ctrl+Alt+9",
                "Ctrl+Alt+0",
            ];
            let new_defaults = default_clipboard_slot_hotkeys();
            for (i, slot) in self.clipboard.slot_hotkeys.iter_mut().enumerate() {
                if i < 10 && slot.eq_ignore_ascii_case(old_defaults[i]) {
                    *slot = new_defaults[i].clone();
                }
            }
        }
        if self.version < 18 {
            self.search.use_everything = false;
            self.search.double_ctrl = true;
            self.search.index_drives = true;
        }
        if self.version < 19 {
            if self.search.exclude_dirs.is_empty() {
                self.search.exclude_dirs = default_search_exclude_dirs();
            }
            if self.search.skip_names.is_empty() {
                self.search.skip_names = default_search_skip_names();
            }
        }
        if self.version < 20 && self.hotkeys.search.eq_ignore_ascii_case("Ctrl+Space") {
            self.hotkeys.search = "Ctrl+Alt+-".to_string();
        }
        if self.version < 21 && self.screenshot.hotkey.eq_ignore_ascii_case("Ctrl+Alt+A") {
            self.screenshot.hotkey = "Alt+J".to_string();
        }
        if self.version < 25 && (1..=20).contains(&self.search.result_limit) {
            self.search.result_limit = 500;
        }
        if self.version < 27 {
            self.screenshot.ocr_success_tip = true;
        }
        if self.version < 28 && self.screenshot.hotkey.eq_ignore_ascii_case("Alt+J") {
            self.screenshot.hotkey = "Alt+Z".to_string();
        }
        if self.version < 29 {
            for d in default_cloud_exclude_dirs() {
                if !self
                    .search
                    .exclude_dirs
                    .iter()
                    .any(|x| x.eq_ignore_ascii_case(&d))
                {
                    self.search.exclude_dirs.push(d);
                }
            }
        }
        if self.version < 30 {
            // One-time migration: ensure built-in "system" tab is placed first (fixes v2.4.5 backfill order)
            if let Some(pos) = self.boxes.iter().position(|b| !b.is_pin_box() && b.id == "system") {
                if pos != 0 {
                    let sys = self.boxes.remove(pos);
                    self.boxes.insert(0, sys);
                }
            }
        }
        if self.version < 32 {
            // One-time migration: default built-in "images" category tab to image preview mode
            // (covers legacy `"small_icon"` / `"tiles"` / empty defaults in configs <= v31)
            for img_box in self
                .boxes
                .iter_mut()
                .filter(|b| !b.is_pin_box() && (b.id == "images" || b.kind == "images"))
            {
                if BoxViewMode::from_str_lossy(&img_box.view) == BoxViewMode::Tiles {
                    img_box.view = "preview".to_string();
                }
            }
        }
        self.version = CURRENT_VERSION;

        // 4. Value clamps & validations
        if !palette::is_valid_theme(&self.appearance.theme) {
            self.appearance.theme = "system".to_string();
        }
        self.appearance.opacity = self.appearance.opacity.clamp(0, 100);
        self.appearance.corner_radius = self.appearance.corner_radius.clamp(0, 16);
        if ![16, 24, 32, 48, 64, 80, 96].contains(&self.appearance.icon_size) {
            self.appearance.icon_size = 24;
        }
        self.appearance.font_scale = self.appearance.font_scale.clamp(0.8, 2.0);
        self.appearance.text_scale = self.appearance.text_scale.clamp(0.8, 1.6);
        self.appearance.font_family = self.appearance.font_family.trim().to_string();
        self.appearance.icon_scale = self.appearance.icon_scale.clamp(0.8, 2.5);
        self.appearance.icon_gap_x = self.appearance.icon_gap_x.clamp(0, 32);
        self.appearance.icon_gap_y = self.appearance.icon_gap_y.clamp(0, 32);

        // Clipboard slots always length 10
        let def_slots = default_clipboard_slot_hotkeys();
        while self.clipboard.slot_hotkeys.len() < 10 {
            let idx = self.clipboard.slot_hotkeys.len();
            self.clipboard.slot_hotkeys.push(def_slots[idx].clone());
        }
        self.clipboard.slot_hotkeys.truncate(10);
        self.clipboard.max_items = self.clipboard.max_items.clamp(1, 100);

        // Search clamps
        self.search.use_everything = false;
        if !matches!(
            self.search.sort.as_str(),
            "relevance" | "name" | "size" | "created" | "modified"
        ) {
            self.search.sort = "relevance".to_string();
        }
        if self.search.result_limit < 0 {
            self.search.result_limit = 500;
        }

        // NTP clamps
        if ![1, 3, 6, 12, 24].contains(&self.ntp.interval_hours) {
            self.ntp.interval_hours = 6;
        }
        self.ntp.servers = dedup_capped(&self.ntp.servers, 8);
        self.ntp.lan_servers = dedup_capped(&self.ntp.lan_servers, 8);
        if self.ntp.lan_pinned.len() > 253 {
            self.ntp.lan_pinned.truncate(253);
        }
        if self.ntp.best_rtt_ms < -1 {
            self.ntp.best_rtt_ms = -1;
        }
        self.ntp.task_hours = self.ntp.task_hours.clamp(0, 24);
        if self.ntp.records.len() > MAX_NTP_RECORDS {
            let drain = self.ntp.records.len() - MAX_NTP_RECORDS;
            self.ntp.records.drain(0..drain);
        }

        // Wallpaper clamps
        self.wallpaper.history_days = self.wallpaper.history_days.clamp(0, 60);
        self.wallpaper.keep_months = self.wallpaper.keep_months.clamp(1, 60);
        if !matches!(self.wallpaper.resolution.as_str(), "auto" | "1080p" | "4k") {
            self.wallpaper.resolution = "auto".to_string();
        }
        self.wallpaper.days.sort_by(|a, b| b.date.cmp(&a.date));
        self.wallpaper.days.truncate(800);

        // Weather & Datetime clamps
        self.weather.refresh_hours = self.weather.refresh_hours.clamp(1.0, 24.0);
        if self.weather.city_code.trim().is_empty() {
            self.weather.auto_locate = true;
        }
        // Wake-on-LAN clamps
        self.wol.packet_count = self.wol.packet_count.clamp(1, 5);
        if self.wol.relay_server.port == 0 {
            self.wol.relay_server.port = default_wol_relay_port();
        }
        self.wol.relay_server.port = self.wol.relay_server.port.clamp(1024, 65535);
        if self.wol.relay_server.bind_addr.trim().is_empty() {
            self.wol.relay_server.bind_addr = default_wol_bind();
        }
        if self.wol.ssh_port == 0 {
            self.wol.ssh_port = default_wol_ssh_port();
        }
        if self.wol.ssh_cmd_template.trim().is_empty() {
            self.wol.ssh_cmd_template = default_wol_ssh_cmd();
        }
        if !matches!(self.wol.webhook_method.as_str(), "GET" | "POST") {
            self.wol.webhook_method = default_wol_webhook_method();
        }
        for (i, d) in self.wol.devices.iter_mut().enumerate() {
            if d.id.trim().is_empty() {
                d.id = format!("wol_{}", i + 1);
            }
            if d.broadcast.trim().is_empty() {
                d.broadcast = default_wol_broadcast();
            }
            if d.port == 0 {
                d.port = default_wol_port();
            }
            if !matches!(d.mode.as_str(), "lan" | "da_relay" | "ssh" | "webhook") {
                d.mode = default_wol_mode();
            }
            if !matches!(
                d.schedule_repeat.as_str(),
                "daily" | "workdays" | "weekends" | "once"
            ) {
                d.schedule_repeat = default_wol_sched_repeat();
            }
            if d.schedule_time.trim().is_empty() {
                d.schedule_time = default_wol_sched_time();
            }
        }
        if !matches!(self.datetime.mode.as_str(), "day" | "week" | "month") {
            self.datetime.mode = "day".to_string();
        }
        self.datetime.scale = self.datetime.scale.clamp(0.8, 2.4);

        // Todos clamps
        self.todos.x_ratio = self.todos.x_ratio.clamp(0.0, 1.0);
        self.todos.y_ratio = self.todos.y_ratio.clamp(0.0, 1.0);
        self.todos.width = self.todos.width.clamp(220.0, 520.0);
        self.todos.max_items = self.todos.max_items.clamp(1, 20);
        self.todos.opacity = self.todos.opacity.clamp(0, 100);

        // Monitor clamps
        self.monitor.x_ratio = self.monitor.x_ratio.clamp(0.0, 1.0);
        self.monitor.y_ratio = self.monitor.y_ratio.clamp(0.0, 1.0);
        self.monitor.width = self.monitor.width.clamp(MONITOR_MIN_WIDTH, MONITOR_MAX_WIDTH);
        self.monitor.scale = self.monitor.scale.clamp(MONITOR_MIN_SCALE, MONITOR_MAX_SCALE);
        self.monitor.opacity = self.monitor.opacity.clamp(0, 100);
        self.monitor.ensure_metrics();

        // Notes clamps
        self.notes.default_width = self.notes.default_width.clamp(168.0, 520.0);
        self.notes.default_height = self.notes.default_height.clamp(0.0, 620.0);
        self.notes.auto_lock_minutes = self.notes.auto_lock_minutes.clamp(0, 240);
        self.notes.max_count = self.notes.max_count.clamp(1, 10);
        self.notes.opacity = self.notes.opacity.clamp(0, 100);

        // Screenshot clamps
        self.screenshot.jpg_quality = self.screenshot.jpg_quality.clamp(30, 100);
        self.screenshot.annot_width = self.screenshot.annot_width.clamp(1, 12);
        self.screenshot.mosaic_block = self.screenshot.mosaic_block.clamp(4, 40);

        // Backup clamps
        self.general.backup_keep_count = self.general.backup_keep_count.clamp(1, 100);
        self.search.max_index_items = self.search.max_index_items.clamp(200_000, 10_000_000);

        // AutoClicker clamps
        if !matches!(self.auto_clicker.mode.as_str(), "window" | "cursor") {
            self.auto_clicker.mode = "window".to_string();
        }
        if !matches!(self.auto_clicker.button.as_str(), "left" | "middle" | "right" | "key") {
            self.auto_clicker.button = "left".to_string();
        }
        self.auto_clicker.interval_sec = self.auto_clicker.interval_sec.clamp(0.01, 60.0);
        if !matches!(self.quick_actions.boss_style.as_str(), "office" | "wps") {
            self.quick_actions.boss_style = "office".to_string();
        }
        if !matches!(self.translate.mode.as_str(), "auto" | "zh2en" | "en2zh") {
            self.translate.mode = "auto".to_string();
        }
        if !matches!(self.proxy.mode.as_str(), "off" | "system" | "custom") {
            self.proxy.mode = "off".to_string();
        }
        self.proxy.url = self.proxy.url.trim().to_string();
        if !matches!(self.shutdown.mode.as_str(), "countdown" | "at_time") {
            self.shutdown.mode = "countdown".to_string();
        }
        if !matches!(
            self.shutdown.action.as_str(),
            "shutdown" | "restart" | "sleep" | "hibernate"
        ) {
            self.shutdown.action = "shutdown".to_string();
        }
        self.shutdown.minutes = self.shutdown.minutes.clamp(1, 1440);
        if self.shutdown.time_hm.trim().is_empty() {
            self.shutdown.time_hm = "23:30".to_string();
        }
        self.auto_clicker.jitter_px = self.auto_clicker.jitter_px.clamp(0, 500);
    }

    pub fn save(&self, push_history: bool) -> anyhow::Result<()> {
        let path = if self.path.as_os_str().is_empty() {
            app_info::config_path()
        } else {
            self.path.clone()
        };
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        if push_history && path.exists() {
            let _ = push_history_snapshot(&path);
        }
        let json = serde_json::to_string_pretty(self)?;
        let tmp = path.with_extension("json.tmp");
        fs::write(&tmp, json.as_bytes())?;
        if path.exists() {
            let _ = fs::remove_file(&path);
        }
        fs::rename(&tmp, &path)?;
        Ok(())
    }

    pub fn history_count(&self) -> usize {
        history_files(&self.path).len()
    }

    pub fn undo(&mut self) -> anyhow::Result<bool> {
        let files = history_files(&self.path);
        let Some(newest) = files.last() else {
            return Ok(false);
        };
        let raw = fs::read_to_string(newest)?;
        let mut restored: AppConfig = serde_json::from_str(&raw)?;
        restored.path = self.path.clone();
        restored.canonicalize();
        let _ = fs::remove_file(newest);
        *self = restored;
        self.save(false)?;
        Ok(true)
    }

    pub fn reset_layout(&mut self) -> anyhow::Result<()> {
        let _ = push_history_snapshot(&self.path);
        self.boxes = default_boxes();
        self.merged = BoxSpec::default_merged();
        self.rules = RulesCfg::default();
        self.pinned.clear();
        self.datetime.x_ratio = 0.78;
        self.datetime.y_ratio = 0.015;
        self.monitor.x_ratio = 0.80;
        self.monitor.y_ratio = 0.58;
        self.layout_reset = true;
        self.save(false)
    }

    /// Produces a cross-machine portable clone of `self`: preserves all grid box layouts,
    /// custom boxes, classification rules, and preferences, while stripping machine-local file
    /// paths/pinned items and enabling corner-docking for the target screen resolution.
    pub fn to_portable_backup_clone(&self) -> Self {
        let mut out = self.clone();
        out.pinned.clear();
        out.merged.pins = None;
        out.merged.path = None;
        for b in &mut out.boxes {
            b.pins = None;
            b.path = None;
        }
        out.wallpaper.current.clear();
        out.search.quicklook_dir.clear();
        out.general.backup_dir.clear();
        out.ntp.task_exe.clear();
        out.merged.x_ratio = 0.010;
        out.merged.y_ratio = 0.015;
        out.datetime.x_ratio = 0.78;
        out.datetime.y_ratio = 0.015;
        out.monitor.x_ratio = 0.80;
        out.monitor.y_ratio = 0.58;
        out.layout_reset = true;
        out
    }

    /// Visible category tabs shown in the main desktop organizer box.
    pub fn tab_boxes(&self) -> Vec<&BoxSpec> {
        self.boxes
            .iter()
            .filter(|b| !b.is_pin_box() && b.visible)
            .collect()
    }

    /// All category tabs (including hidden ones), used by Settings → Categories.
    pub fn all_tab_boxes(&self) -> Vec<&BoxSpec> {
        self.boxes.iter().filter(|b| !b.is_pin_box()).collect()
    }

    pub fn pin_boxes(&self) -> Vec<&BoxSpec> {
        self.boxes.iter().filter(|b| b.is_pin_box()).collect()
    }

    /// Resolves the effective view mode string (`"details"` or `"tiles"`/`"small_icon"`)
    /// for either the `"merged"` box (using its active tab) or an individual box ID.
    pub fn box_view_str(&self, bid: &str) -> &str {
        let target_id = if bid == "merged" {
            self.merged.active_tab.as_str()
        } else {
            bid
        };
        if let Some(b) = self.boxes.iter().find(|b| b.id == target_id) {
            if !b.view.trim().is_empty() {
                return b.view.as_str();
            }
        }
        self.appearance.item_view.as_str()
    }

    /// Returns the active [`BoxViewMode`] for a box or active category tab.
    pub fn box_view_mode(&self, bid: &str) -> BoxViewMode {
        BoxViewMode::from_str_lossy(self.box_view_str(bid))
    }

    /// Returns `true` when the target box or active category tab uses `"details"` view.
    pub fn box_view_is_details(&self, bid: &str) -> bool {
        self.box_view_mode(bid) == BoxViewMode::Details
    }

    /// Sets the [`BoxViewMode`] on a specific box or active category tab.
    pub fn set_box_view_mode(&mut self, bid: &str, mode: BoxViewMode) {
        let target_id = if bid == "merged" {
            self.merged.active_tab.clone()
        } else {
            bid.to_string()
        };
        if let Some(b) = self.boxes.iter_mut().find(|b| b.id == target_id) {
            b.view = mode.as_str().to_string();
        }
    }

    /// Sets the view mode (`"details"` or `"tiles"`) on a specific box or active category tab.
    pub fn set_box_view(&mut self, bid: &str, details: bool) {
        self.set_box_view_mode(
            bid,
            if details {
                BoxViewMode::Details
            } else {
                BoxViewMode::Tiles
            },
        );
    }

    pub fn effective_backup_dir(&self) -> PathBuf {
        let raw = self.general.backup_dir.trim();
        if raw.is_empty() {
            app_info::data_dir().join("backups")
        } else {
            PathBuf::from(raw)
        }
    }

    /// Lists `backup-*` folders inside the backup root, sorted newest-first.
    pub fn list_backup_records(&self) -> Vec<(String, PathBuf, usize)> {
        let root = self.effective_backup_dir();
        let Ok(rd) = fs::read_dir(&root) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for ent in rd.flatten() {
            let p = ent.path();
            if !p.is_dir() {
                continue;
            }
            let name = ent.file_name().to_string_lossy().into_owned();
            if !name.starts_with("backup-") {
                continue;
            }
            let file_cnt = fs::read_dir(&p)
                .map(|it| it.flatten().filter(|f| f.path().is_file()).count())
                .unwrap_or(0);
            out.push((name, p, file_cnt));
        }
        out.sort_by(|a, b| b.0.cmp(&a.0));
        out
    }

    /// Backs up configuration files and note data into a timestamped subfolder and prunes
    /// older backup records beyond `general.backup_keep_count`.
    pub fn backup_config_and_notes(&self) -> anyhow::Result<(PathBuf, usize, usize)> {
        let _ = self.save(false);
        let root = self.effective_backup_dir();
        fs::create_dir_all(&root)?;

        let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S").to_string();
        let mut dest = root.join(format!("backup-{}", stamp));
        let mut seq = 2u32;
        while dest.exists() {
            dest = root.join(format!("backup-{}-{}", stamp, seq));
            seq += 1;
        }
        fs::create_dir_all(&dest)?;

        let data_dir = app_info::data_dir();
        // Write portable config (grid layouts & rules preserved, local file paths/contents stripped)
        let portable_cfg = self.to_portable_backup_clone();
        let portable_json = serde_json::to_string_pretty(&portable_cfg)?;
        fs::write(dest.join("config.csharp.json"), portable_json.as_bytes())?;
        let mut copied = 1usize;

        const BACKUP_FILES: &[&str] = &[
            "location.json",
            "notes.json",
            "notes.dat",
            "notes.key",
            "notes.hello",
            "notes.meta.json",
            "todos.json",
            "clipboard.json",
        ];
        for fname in BACKUP_FILES {
            let src = data_dir.join(fname);
            if src.is_file() {
                fs::copy(&src, dest.join(fname))?;
                copied += 1;
            }
        }
        for sub_name in ["clipboard_images", "clipboard_imgs"] {
            let src_sub = data_dir.join(sub_name);
            if src_sub.is_dir() {
                let dst_sub = dest.join(sub_name);
                fs::create_dir_all(&dst_sub)?;
                if let Ok(rd) = fs::read_dir(&src_sub) {
                    for ent in rd.flatten() {
                        let p = ent.path();
                        if p.is_file() {
                            if let Some(fnm) = p.file_name() {
                                if fs::copy(&p, dst_sub.join(fnm)).is_ok() {
                                    copied += 1;
                                }
                            }
                        }
                    }
                }
            }
        }

        let keep = self.general.backup_keep_count.clamp(1, 100) as usize;
        let records = self.list_backup_records();
        let mut kept = records.len();
        for (_, old_dir, _) in records.into_iter().skip(keep) {
            if fs::remove_dir_all(&old_dir).is_ok() {
                kept = kept.saturating_sub(1);
            }
        }
        Ok((dest, copied, kept))
    }

    /// Restores a portable backup folder onto the current machine: preserves existing
    /// machine-specific paths, strips any stale file pins, enables corner docking for the
    /// current screen/taskbar, and restores notes, todos, and clipboard history.
    pub fn restore_from_backup_dir(&mut self, backup_folder: &Path) -> anyhow::Result<usize> {
        let cfg_src = if backup_folder.join("config.csharp.json").is_file() {
            backup_folder.join("config.csharp.json")
        } else if backup_folder.join("config.json").is_file() {
            backup_folder.join("config.json")
        } else {
            anyhow::bail!("所选备份目录中未找到 config.csharp.json 或 config.json");
        };

        let raw = fs::read_to_string(&cfg_src)?;
        let clean = strip_json_comments_and_trailing_commas(&raw);
        let mut restored: AppConfig = serde_json::from_str(&clean)?;
        restored.path = self.path.clone();
        restored.general.backup_dir = self.general.backup_dir.clone();
        restored.general.backup_keep_count = self.general.backup_keep_count;
        restored.pinned.clear();
        restored.merged.pins = None;
        restored.merged.path = None;
        for b in &mut restored.boxes {
            b.pins = None;
            b.path = None;
        }
        restored.layout_reset = true;
        restored.canonicalize();

        let data_dir = app_info::data_dir();
        fs::create_dir_all(&data_dir)?;
        let mut copied = 0usize;
        const RESTORE_FILES: &[&str] = &[
            "notes.json",
            "notes.dat",
            "notes.key",
            "notes.hello",
            "notes.meta.json",
            "todos.json",
            "clipboard.json",
        ];
        for fname in RESTORE_FILES {
            let src = backup_folder.join(fname);
            if src.is_file() {
                fs::copy(&src, data_dir.join(fname))?;
                copied += 1;
            }
        }
        for sub_name in ["clipboard_images", "clipboard_imgs"] {
            let src_sub = backup_folder.join(sub_name);
            if src_sub.is_dir() {
                let dst_sub = data_dir.join(sub_name);
                fs::create_dir_all(&dst_sub)?;
                if let Ok(rd) = fs::read_dir(&src_sub) {
                    for ent in rd.flatten() {
                        let p = ent.path();
                        if p.is_file() {
                            if let Some(fnm) = p.file_name() {
                                if fs::copy(&p, dst_sub.join(fnm)).is_ok() {
                                    copied += 1;
                                }
                            }
                        }
                    }
                }
            }
        }

        *self = restored;
        self.save(true)?;
        Ok(copied + 1)
    }
}

fn move_box_after(boxes: &mut Vec<BoxSpec>, id: &str, after_id: &str) {
    let Some(pos) = boxes.iter().position(|b| b.id == id) else {
        return;
    };
    let item = boxes.remove(pos);
    if let Some(after_pos) = boxes.iter().position(|b| b.id == after_id) {
        boxes.insert(after_pos + 1, item);
    } else {
        boxes.push(item);
    }
}

fn dedup_capped(list: &[String], cap: usize) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for s in list {
        let t = s.trim();
        if t.is_empty() {
            continue;
        }
        if seen.insert(t.to_ascii_lowercase()) {
            out.push(t.to_string());
            if out.len() >= cap {
                break;
            }
        }
    }
    out
}

fn backup_file(path: &Path, tag: &str) {
    let stamp = Local::now().format("%Y%m%d-%H%M%S");
    let bak = path.with_file_name(format!(
        "{}.{}-{}.json",
        path.file_stem().and_then(|s| s.to_str()).unwrap_or("config"),
        tag,
        stamp
    ));
    let _ = fs::copy(path, bak);
}

fn history_dir(cfg_path: &Path) -> PathBuf {
    cfg_path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join("history")
}

fn history_files(cfg_path: &Path) -> Vec<PathBuf> {
    let dir = history_dir(cfg_path);
    let Ok(rd) = fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = rd
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.is_file()
                && p.extension()
                    .and_then(|e| e.to_str())
                    .map(|s| s.eq_ignore_ascii_case("json"))
                    .unwrap_or(false)
        })
        .collect();
    files.sort();
    files
}

fn push_history_snapshot(cfg_path: &Path) -> anyhow::Result<()> {
    let dir = history_dir(cfg_path);
    fs::create_dir_all(&dir)?;
    let existing = history_files(cfg_path);
    let stamp = chrono::Utc::now().timestamp_millis();
    let dest = dir.join(format!("{}-{:04}.json", stamp, existing.len()));
    fs::copy(cfg_path, &dest)?;
    let mut all = history_files(cfg_path);
    while all.len() > MAX_HISTORY {
        let oldest = all.remove(0);
        let _ = fs::remove_file(oldest);
    }
    Ok(())
}

/// Strip `//` line comments, `/* */` block comments, and trailing commas before `}` or `]`
/// so we match .NET `ReadCommentHandling.Skip` + `AllowTrailingCommas = true`.
pub fn strip_json_comments_and_trailing_commas(input: &str) -> String {
    let bytes = input.as_bytes();
    let len = bytes.len();
    let mut no_comments = Vec::with_capacity(len);
    let mut i = 0;
    let mut in_str = false;
    while i < len {
        let b = bytes[i];
        if in_str {
            no_comments.push(b);
            if b == b'\\' && i + 1 < len {
                i += 1;
                no_comments.push(bytes[i]);
            } else if b == b'"' {
                in_str = false;
            }
            i += 1;
            continue;
        }
        if b == b'"' {
            in_str = true;
            no_comments.push(b);
            i += 1;
        } else if b == b'/' && i + 1 < len && bytes[i + 1] == b'/' {
            i += 2;
            while i < len && bytes[i] != b'\n' {
                i += 1;
            }
        } else if b == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < len && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(len);
        } else {
            no_comments.push(b);
            i += 1;
        }
    }

    // Remove trailing commas outside strings
    let mut out = Vec::with_capacity(no_comments.len());
    let mut j = 0;
    in_str = false;
    while j < no_comments.len() {
        let b = no_comments[j];
        if in_str {
            out.push(b);
            if b == b'\\' && j + 1 < no_comments.len() {
                j += 1;
                out.push(no_comments[j]);
            } else if b == b'"' {
                in_str = false;
            }
            j += 1;
            continue;
        }
        if b == b'"' {
            in_str = true;
            out.push(b);
            j += 1;
            continue;
        }
        if b == b',' {
            let mut k = j + 1;
            while k < no_comments.len() && no_comments[k].is_ascii_whitespace() {
                k += 1;
            }
            if k < no_comments.len() && (no_comments[k] == b'}' || no_comments[k] == b']') {
                j += 1;
                continue;
            }
        }
        out.push(b);
        j += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| input.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn monitor_cfg_defaults_match_legacy_modules() {
        let m = MonitorCfg::default();
        assert_eq!(
            m.enabled_module_ids(),
            vec!["clock", "cpu", "gpu", "memory", "net"]
        );
        assert_eq!(m.columns, 1);
        assert_eq!(m.metric_state("cpu_load"), (true, MetricStyle::Ring));
        assert_eq!(m.metric_state("cpu_temp"), (true, MetricStyle::Bar));
        assert_eq!(m.metric_state("mem_phys"), (true, MetricStyle::Bar));
        assert_eq!(m.metric_state("net_speed"), (true, MetricStyle::Curve));
        assert_eq!(m.metric_state("disk_io").0, false);
        assert_eq!(m.metric_state("sys_battery").0, false);
    }

    #[test]
    fn monitor_cfg_legacy_json_upgrades_cleanly() {
        let legacy = r#"{"enabled":true,"show_clock":true,"show_cpu":true,"show_gpu":false,"show_memory":true,"show_net":false}"#;
        let mut m: MonitorCfg = serde_json::from_str(legacy).unwrap();
        m.ensure_metrics();
        assert_eq!(m.enabled_module_ids(), vec!["clock", "cpu", "memory"]);
        assert_eq!(m.metrics.len(), MONITOR_METRICS.len());
    }

    #[test]
    fn monitor_cfg_ordering_and_styles_persist() {
        let mut m = MonitorCfg::default();
        m.move_group(MonitorGroup::Net, -2);
        let order: Vec<&str> = m.ordered_groups().into_iter().map(|g| g.id()).collect();
        assert_eq!(order[2], "net");

        m.move_metric_in_group("cpu_temp", -1);
        let cpu_ids: Vec<&str> = m
            .ordered_enabled_metrics_in_group(MonitorGroup::Cpu)
            .into_iter()
            .map(|(meta, _)| meta.id)
            .collect();
        assert_eq!(cpu_ids[0], "cpu_temp");
        assert_eq!(cpu_ids[1], "cpu_load");

        m.set_metric_state("cpu_temp", true, MetricStyle::Curve);
        assert_eq!(m.metric_state("cpu_temp"), (true, MetricStyle::Curve));

        m.ensure_metrics();
        let cpu_ids_after: Vec<&str> = m
            .ordered_enabled_metrics_in_group(MonitorGroup::Cpu)
            .into_iter()
            .map(|(meta, _)| meta.id)
            .collect();
        assert_eq!(cpu_ids_after[0], "cpu_temp");

        m.reset_metrics_to_default();
        assert_eq!(m.metric_state("cpu_temp"), (true, MetricStyle::Bar));
        assert_eq!(m.net_adapter, "auto");
    }

    #[test]
    fn monitor_cfg_manual_two_column_layout() {
        let mut m = MonitorCfg::default();
        m.columns = 2;
        m.ensure_metrics();
        assert!(!m.is_group_in_right_col(MonitorGroup::Cpu));
        assert!(m.is_group_in_right_col(MonitorGroup::Gpu));

        m.swap_group_column(MonitorGroup::Gpu);
        assert!(!m.is_group_in_right_col(MonitorGroup::Gpu));

        m.place_group_before(MonitorGroup::Memory, true, Some(MonitorGroup::Net));
        assert!(m.is_group_in_right_col(MonitorGroup::Memory));
        let right_ids: Vec<&str> = m
            .ordered_groups_in_column(true)
            .into_iter()
            .map(|g| g.id())
            .collect();
        let mem_pos = right_ids.iter().position(|&id| id == "memory").unwrap();
        let net_pos = right_ids.iter().position(|&id| id == "net").unwrap();
        assert!(mem_pos < net_pos);
    }

    #[test]
    fn auto_clicker_defaults_and_hotkeys_work() {
        let ac = AutoClickerCfg::default();
        assert!(ac.enabled);
        assert_eq!(ac.mode, "window");
        assert_eq!(ac.button, "left");
        assert!((ac.interval_sec - 0.3).abs() < 1e-6);
        assert_eq!(ac.jitter_px, 50);
        assert_eq!(ac.toggle_hotkey, "F8");
        assert_eq!(ac.lock_hotkey, "Ctrl+F8");

        let p1 = crate::hotkeys::parse_allow_fn_key(&ac.toggle_hotkey);
        assert_eq!(p1.result, crate::hotkeys::ParseResult::Ok);
        assert_eq!(p1.mods, 0);

        let p2 = crate::hotkeys::parse_allow_fn_key(&ac.lock_hotkey);
        assert_eq!(p2.result, crate::hotkeys::ParseResult::Ok);
        assert_eq!(p2.mods, crate::hotkeys::MOD_CONTROL);
    }

    #[test]
    fn layout_profile_roundtrip_preserves_4k_after_2k_edit() {
        let mut cfg = AppConfig::defaults();
        cfg.datetime.anchor = "tr".to_string();
        cfg.datetime.margin_x = 14.0;
        cfg.datetime.margin_y = 14.0;
        cfg.datetime.x_ratio = 0.85;
        cfg.monitor.anchor = "br".to_string();
        cfg.monitor.margin_x = 16.0;
        cfg.monitor.margin_y = 20.0;
        cfg.monitor.x_ratio = 0.82;
        cfg.monitor.y_ratio = 0.72;
        cfg.capture_layout_profile("3840x2160@150", &[("n1".to_string(), 0.88, 0.45)]);

        // Simulate user tweaking in 2K
        cfg.datetime.x_ratio = 0.70;
        cfg.monitor.x_ratio = 0.65;
        cfg.monitor.y_ratio = 0.50;
        cfg.monitor.anchor = "free".to_string();
        cfg.capture_layout_profile("2560x1440@100", &[("n1".to_string(), 0.60, 0.40)]);

        // Return to 4K -> original 4K layout & note position restored verbatim
        let notes = cfg.apply_layout_profile("3840x2160@150").unwrap();
        assert_eq!(cfg.datetime.anchor, "tr");
        assert!((cfg.datetime.x_ratio - 0.85).abs() < 1e-6);
        assert_eq!(cfg.monitor.anchor, "br");
        assert!((cfg.monitor.margin_x - 16.0).abs() < 1e-6);
        assert!((cfg.monitor.margin_y - 20.0).abs() < 1e-6);
        assert_eq!(notes.get("n1"), Some(&(0.88, 0.45)));
    }

    #[test]
    fn images_tab_defaults_and_migrates_to_preview_mode() {
        let fresh = AppConfig::defaults();
        assert_eq!(
            fresh
                .boxes
                .iter()
                .find(|b| !b.is_pin_box() && b.id == "images")
                .map(|b| b.view.as_str()),
            Some("preview")
        );

        let mut legacy = AppConfig::defaults();
        legacy.version = 30;
        if let Some(img) = legacy.boxes.iter_mut().find(|b| !b.is_pin_box() && b.id == "images") {
            img.view = "small_icon".to_string();
        }
        legacy.canonicalize();
        assert_eq!(legacy.version, CURRENT_VERSION);
        assert_eq!(
            legacy
                .boxes
                .iter()
                .find(|b| !b.is_pin_box() && b.id == "images")
                .map(|b| b.view.as_str()),
            Some("preview")
        );

        let mut v31_tiles = AppConfig::defaults();
        v31_tiles.version = 31;
        if let Some(img) = v31_tiles.boxes.iter_mut().find(|b| !b.is_pin_box() && b.id == "images") {
            img.view = "tiles".to_string();
        }
        v31_tiles.canonicalize();
        assert_eq!(v31_tiles.version, CURRENT_VERSION);
        assert_eq!(
            v31_tiles
                .boxes
                .iter()
                .find(|b| !b.is_pin_box() && b.id == "images")
                .map(|b| b.view.as_str()),
            Some("preview")
        );

        // Explicit details preference on an older config is preserved across migration
        let mut custom = AppConfig::defaults();
        custom.version = 31;
        if let Some(img) = custom.boxes.iter_mut().find(|b| !b.is_pin_box() && b.id == "images") {
            img.view = "details".to_string();
        }
        custom.canonicalize();
        assert_eq!(
            custom
                .boxes
                .iter()
                .find(|b| !b.is_pin_box() && b.id == "images")
                .map(|b| b.view.as_str()),
            Some("details")
        );
    }

    #[test]
    fn weather_defaults_to_auto_locate_and_preserves_legacy_manual_city() {
        let fresh = AppConfig::defaults();
        assert!(fresh.weather.auto_locate);
        assert!(fresh.weather.city_code.is_empty());

        let legacy: WeatherCfg =
            serde_json::from_str(r#"{"enabled":true,"city_code":"101010100","city":"北京"}"#)
                .unwrap();
        assert!(!legacy.auto_locate);
        assert_eq!(legacy.city_code, "101010100");
        assert_eq!(legacy.city, "北京");

        let mut empty_cfg = AppConfig::defaults();
        empty_cfg.weather =
            serde_json::from_str(r#"{"enabled":true,"city_code":"","city":""}"#).unwrap();
        empty_cfg.canonicalize();
        assert!(empty_cfg.weather.auto_locate);
    }

    #[test]
    fn wol_config_defaults_and_canonicalize() {
        let mut cfg = AppConfig::defaults();
        assert!(cfg.wol.enabled);
        assert!(cfg.wol.show_in_tray);
        assert_eq!(cfg.wol.packet_count, 3);
        assert!(!cfg.wol.relay_server.enabled);
        assert_eq!(cfg.wol.relay_server.port, 19527);

        cfg.wol.packet_count = 99;
        cfg.wol.relay_server.port = 0;
        cfg.wol.ssh_port = 0;
        cfg.wol.webhook_method = "INVALID".to_string();
        cfg.wol.devices.push(WolDevice {
            name: "NAS".to_string(),
            mac: "AA:BB:CC:DD:EE:FF".to_string(),
            port: 0,
            mode: "bad_mode".to_string(),
            schedule_repeat: "bad_rep".to_string(),
            broadcast: String::new(),
            ..Default::default()
        });
        cfg.canonicalize();
        assert_eq!(cfg.wol.packet_count, 5);
        assert_eq!(cfg.wol.relay_server.port, 19527);
        assert_eq!(cfg.wol.ssh_port, 22);
        assert_eq!(cfg.wol.webhook_method, "POST");
        assert_eq!(cfg.wol.devices[0].id, "wol_1");
        assert_eq!(cfg.wol.devices[0].port, 9);
        assert_eq!(cfg.wol.devices[0].mode, "lan");
        assert_eq!(cfg.wol.devices[0].schedule_repeat, "workdays");
        assert_eq!(cfg.wol.devices[0].broadcast, "255.255.255.255");
    }
}
