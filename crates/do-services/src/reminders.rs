use crate::holiday;
use chrono::{DateTime, Datelike, Local, NaiveDate, NaiveDateTime, NaiveTime, TimeZone};
use do_core::config::{AppConfig, ReminderItem, RemindersCfg};
use do_core::i18n::tr;
use parking_lot::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveCountdown {
    pub id: String,
    pub name: String,
    pub remaining_secs: i64,
    pub target_hhmm: String,
}

#[derive(Debug, Clone)]
pub struct FiredReminder {
    pub id: String,
    pub name: String,
    pub time_str: String,
}

#[derive(Debug, Default)]
pub struct ReminderTick {
    pub countdowns: Vec<ActiveCountdown>,
    pub fired: Vec<FiredReminder>,
    pub cfg_changed: bool,
}

pub fn repeat_label(code: &str) -> &'static str {
    match code {
        "once" => tr("仅一次", "Once"),
        "daily" => tr("每天", "Every Day"),
        "legal_workday" => tr("法定工作日", "Legal Workdays"),
        "holiday_weekend" => tr("节假日及周末", "Holidays & Weekends"),
        "alt_week" => tr("单双休工作日", "Alternate Weekends"),
        "shift" => tr("轮班制工作日", "Shift Workdays"),
        "custom" => tr("自定义", "Custom"),
        _ => tr("仅一次", "Once"),
    }
}

pub const REPEAT_CODES: &[&str] = &[
    "once",
    "daily",
    "legal_workday",
    "holiday_weekend",
    "alt_week",
    "shift",
    "custom",
];

pub fn matches_date(item: &ReminderItem, date: NaiveDate) -> bool {
    let wd = date.weekday().num_days_from_monday() as usize; // 0=Mon..6=Sun
    match item.repeat.as_str() {
        "once" | "daily" => true,
        "legal_workday" => {
            if holiday::is_work(date) {
                true
            } else if holiday::is_rest(date) {
                false
            } else {
                wd < 5
            }
        }
        "holiday_weekend" => {
            if holiday::is_rest(date) {
                true
            } else if holiday::is_work(date) {
                false
            } else {
                wd >= 5
            }
        }
        "alt_week" => {
            if wd < 5 {
                true
            } else if wd == 5 {
                let iso_week = date.iso_week().week();
                let is_odd = (iso_week % 2) == 1;
                is_odd == item.alt_week_odd
            } else {
                false
            }
        }
        "shift" => {
            let work = item.shift_work_days.max(1);
            let rest = item.shift_rest_days.max(1);
            let cycle = (work + rest) as i64;
            let anchor = NaiveDate::parse_from_str(item.shift_anchor_date.trim(), "%Y-%m-%d")
                .unwrap_or_else(|_| NaiveDate::from_ymd_opt(2026, 1, 1).unwrap());
            let delta = (date - anchor).num_days();
            let pos = ((delta % cycle) + cycle) % cycle;
            pos < work as i64
        }
        "custom" => item.custom_days.get(wd).copied().unwrap_or(false),
        _ => true,
    }
}

pub fn format_countdown(secs: i64) -> String {
    let s = secs.max(0);
    let m = s / 60;
    let rem = s % 60;
    format!("{:02}:{:02}", m, rem)
}

pub fn evaluate_reminders(cfg: &mut RemindersCfg, now: DateTime<Local>) -> ReminderTick {
    let mut tick = ReminderTick::default();
    if !cfg.enabled {
        return tick;
    }

    let now_ts = now.timestamp();
    let lead_secs = (cfg.lead_minutes.clamp(1, 60) as i64) * 60;
    let today = now.date_naive();
    let minute_key = now.format("%Y-%m-%d %H:%M").to_string();

    for item in &mut cfg.items {
        if !item.enabled {
            continue;
        }
        if item.is_oneshot && item.target_ts > 0 {
            let rem = item.target_ts - now_ts;
            if rem <= 0 {
                // Due or just passed within grace window (60s)
                if rem >= -60 && item.last_fired != minute_key {
                    item.last_fired = minute_key.clone();
                    item.enabled = false;
                    tick.cfg_changed = true;
                    let dt = Local.timestamp_opt(item.target_ts, 0).single().unwrap_or(now);
                    tick.fired.push(FiredReminder {
                        id: item.id.clone(),
                        name: item.name.clone(),
                        time_str: dt.format("%H:%M").to_string(),
                    });
                } else if rem < -60 {
                    item.enabled = false;
                    tick.cfg_changed = true;
                }
            } else if rem <= lead_secs {
                let dt = Local.timestamp_opt(item.target_ts, 0).single().unwrap_or(now);
                tick.countdowns.push(ActiveCountdown {
                    id: item.id.clone(),
                    name: item.name.clone(),
                    remaining_secs: rem,
                    target_hhmm: dt.format("%H:%M").to_string(),
                });
            }
            continue;
        }

        // Scheduled alarm item
        let Some(t) = NaiveTime::from_hms_opt(item.hour.min(23) as u32, item.minute.min(59) as u32, 0) else {
            continue;
        };

        // Check today & tomorrow for lead-time countdown
        for offset in [0i64, 1i64] {
            let Some(d) = today.checked_add_signed(chrono::Duration::days(offset)) else {
                continue;
            };
            if !matches_date(item, d) {
                continue;
            }
            let naive_dt = NaiveDateTime::new(d, t);
            let Some(target_dt) = Local.from_local_datetime(&naive_dt).single() else {
                continue;
            };
            let rem = target_dt.timestamp() - now_ts;
            if (-5..=0).contains(&rem) && item.last_fired != minute_key {
                item.last_fired = minute_key.clone();
                if item.repeat == "once" {
                    item.enabled = false;
                }
                tick.cfg_changed = true;
                tick.fired.push(FiredReminder {
                    id: item.id.clone(),
                    name: item.name.clone(),
                    time_str: format!("{:02}:{:02}", item.hour, item.minute),
                });
                break;
            } else if rem > 0 && rem <= lead_secs {
                tick.countdowns.push(ActiveCountdown {
                    id: item.id.clone(),
                    name: item.name.clone(),
                    remaining_secs: rem,
                    target_hhmm: format!("{:02}:{:02}", item.hour, item.minute),
                });
                break;
            }
        }
    }

    tick.countdowns.sort_by_key(|c| c.remaining_secs);
    tick
}

#[link(name = "winmm")]
extern "system" {
    fn PlaySoundW(pszSound: *const u16, hmod: isize, fdwSound: u32) -> i32;
}

const SND_SYNC: u32 = 0x0000;
const SND_ASYNC: u32 = 0x0001;
const SND_LOOP: u32 = 0x0008;
const SND_ALIAS: u32 = 0x0001_0000;

pub fn start_alarm_sound() {
    let alias: Vec<u16> = "SystemExclamation\0".encode_utf16().collect();
    unsafe {
        let ok = PlaySoundW(alias.as_ptr(), 0, SND_ALIAS | SND_ASYNC | SND_LOOP);
        if ok == 0 {
            let _ = PlaySoundW(std::ptr::null(), 0, SND_SYNC);
        }
    }
}

pub fn stop_alarm_sound() {
    unsafe {
        let _ = PlaySoundW(std::ptr::null(), 0, 0);
    }
}

static WORKER_STOP: AtomicBool = AtomicBool::new(false);
static LATEST_COUNTDOWNS: once_cell::sync::Lazy<Mutex<Vec<ActiveCountdown>>> =
    once_cell::sync::Lazy::new(|| Mutex::new(Vec::new()));
static PENDING_FIRED: once_cell::sync::Lazy<Mutex<Vec<FiredReminder>>> =
    once_cell::sync::Lazy::new(|| Mutex::new(Vec::new()));

pub fn latest_countdowns() -> Vec<ActiveCountdown> {
    LATEST_COUNTDOWNS.lock().clone()
}

pub fn take_pending_fired() -> Vec<FiredReminder> {
    let mut g = PENDING_FIRED.lock();
    std::mem::take(&mut *g)
}

pub fn stop_worker() {
    WORKER_STOP.store(true, Ordering::SeqCst);
    stop_alarm_sound();
}

/// Spawns the lightweight background reminder scheduler thread.
/// Evaluates active alarms & one-shot countdowns once per second without blocking the UI thread.
pub fn start_worker(
    cfg: Arc<Mutex<AppConfig>>,
    host_hwnd: isize,
    msg_countdown: u32,
    msg_fire: u32,
) {
    WORKER_STOP.store(false, Ordering::SeqCst);
    thread::spawn(move || {
        let mut last_had_countdown = false;
        while !WORKER_STOP.load(Ordering::SeqCst) {
            thread::sleep(Duration::from_secs(1));
            if WORKER_STOP.load(Ordering::SeqCst) {
                break;
            }
            let now = Local::now();
            let tick = {
                let mut g = cfg.lock();
                let res = evaluate_reminders(&mut g.reminders, now);
                if res.cfg_changed {
                    let _ = g.save(false);
                }
                res
            };

            let has_cd = !tick.countdowns.is_empty();
            if has_cd || last_had_countdown {
                *LATEST_COUNTDOWNS.lock() = tick.countdowns;
                last_had_countdown = has_cd;
                if host_hwnd != 0 {
                    unsafe {
                        let _ = PostMessageW(
                            HWND(host_hwnd as *mut _),
                            msg_countdown,
                            WPARAM(0),
                            LPARAM(0),
                        );
                    }
                }
            }

            if !tick.fired.is_empty() {
                PENDING_FIRED.lock().extend(tick.fired);
                if host_hwnd != 0 {
                    unsafe {
                        let _ = PostMessageW(
                            HWND(host_hwnd as *mut _),
                            msg_fire,
                            WPARAM(0),
                            LPARAM(0),
                        );
                    }
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oneshot_countdown_enters_lead_window_and_fires_once() {
        let now = Local::now();
        let mut cfg = RemindersCfg::default();
        cfg.items.push(ReminderItem {
            id: "r1".to_string(),
            name: "吃饭".to_string(),
            enabled: true,
            is_oneshot: true,
            target_ts: now.timestamp() + 180, // 3 minutes ahead (< 5m lead)
            ..Default::default()
        });

        let t1 = evaluate_reminders(&mut cfg, now);
        assert_eq!(t1.countdowns.len(), 1);
        assert_eq!(t1.countdowns[0].name, "吃饭");
        assert!(t1.fired.is_empty());

        let due_now = now + chrono::Duration::seconds(180);
        let t2 = evaluate_reminders(&mut cfg, due_now);
        assert_eq!(t2.fired.len(), 1);
        assert_eq!(t2.fired[0].name, "吃饭");
        assert!(!cfg.items[0].enabled);

        // Must not fire twice
        let t3 = evaluate_reminders(&mut cfg, due_now + chrono::Duration::seconds(1));
        assert!(t3.fired.is_empty());
    }

    #[test]
    fn repeat_modes_evaluate_correctly() {
        let mon = NaiveDate::from_ymd_opt(2026, 12, 21).unwrap();
        let sat = NaiveDate::from_ymd_opt(2026, 12, 26).unwrap();

        let mut item = ReminderItem {
            repeat: "legal_workday".to_string(),
            ..Default::default()
        };
        assert!(matches_date(&item, mon));
        assert!(!matches_date(&item, sat));

        item.repeat = "holiday_weekend".to_string();
        assert!(!matches_date(&item, mon));
        assert!(matches_date(&item, sat));

        item.repeat = "shift".to_string();
        item.shift_work_days = 2;
        item.shift_rest_days = 1;
        item.shift_anchor_date = "2026-12-21".to_string();
        assert!(matches_date(&item, mon));
        assert!(matches_date(&item, mon.succ_opt().unwrap()));
        assert!(!matches_date(&item, mon.checked_add_signed(chrono::Duration::days(2)).unwrap()));
    }
}
