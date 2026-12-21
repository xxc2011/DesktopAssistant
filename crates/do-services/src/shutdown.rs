//! Scheduled power actions (Shutdown / Restart / Sleep / Hibernate) using native Win32 Power APIs.

use anyhow::{anyhow, Result};
use chrono::{Local, TimeZone};
use do_core::config::ShutdownCfg;
use do_core::i18n::{is_en, tr};

/// Parses `"HH:MM"` (also tolerating full-width colon `"："`).
pub fn parse_hm(raw: &str) -> Option<(u32, u32)> {
    let cleaned = raw.trim().replace('：', ":");
    let (h_s, m_s) = cleaned.split_once(':')?;
    let h: u32 = h_s.trim().parse().ok()?;
    let m: u32 = m_s.trim().parse().ok()?;
    if h < 24 && m < 60 {
        Some((h, m))
    } else {
        None
    }
}

/// Normalizes `"HH:MM"` into two-digit padded string, e.g. `"9:5"` -> `"09:05"`.
pub fn format_hm(h: u32, m: u32) -> String {
    format!("{:02}:{:02}", h.min(23), m.min(59))
}

/// Computes the next target Unix timestamp (seconds) from `cfg` relative to `now_ts`.
pub fn compute_target_ts(cfg: &ShutdownCfg, now_ts: i64) -> Option<i64> {
    match cfg.mode.as_str() {
        "at_time" => {
            let (hh, mm) = parse_hm(&cfg.time_hm)?;
            let now_dt = Local.timestamp_opt(now_ts, 0).single()?;
            let today = now_dt.date_naive();
            let naive_today = today.and_hms_opt(hh, mm, 0)?;
            let dt_today = Local
                .from_local_datetime(&naive_today)
                .earliest()
                .or_else(|| Local.from_local_datetime(&naive_today).latest())?;
            let ts_today = dt_today.timestamp();
            if ts_today > now_ts + 5 {
                Some(ts_today)
            } else {
                let tomorrow = today.succ_opt()?;
                let naive_tmr = tomorrow.and_hms_opt(hh, mm, 0)?;
                let dt_tmr = Local
                    .from_local_datetime(&naive_tmr)
                    .earliest()
                    .or_else(|| Local.from_local_datetime(&naive_tmr).latest())?;
                Some(dt_tmr.timestamp())
            }
        }
        _ => {
            let mins = cfg.minutes.clamp(1, 1440) as i64;
            Some(now_ts + mins * 60)
        }
    }
}

/// Returns the current local Unix timestamp in seconds.
pub fn now_unix_ts() -> i64 {
    Local::now().timestamp()
}

/// Formats a target Unix timestamp into `"HH:MM"` (or `"明天 HH:MM"` if on the next day).
pub fn format_target_clock(target_ts: i64) -> String {
    let Some(dt) = Local.timestamp_opt(target_ts, 0).single() else {
        return String::new();
    };
    let today = Local::now().date_naive();
    if dt.date_naive() == today {
        dt.format("%H:%M").to_string()
    } else if is_en() {
        format!("Tomorrow {}", dt.format("%H:%M"))
    } else {
        format!("明天 {}", dt.format("%H:%M"))
    }
}

/// Formats remaining seconds into a human-readable bilingual duration string.
pub fn format_remaining(rem_secs: i64) -> String {
    let s = rem_secs.max(0);
    let h = s / 3600;
    let m = (s % 3600) / 60;
    let sec = s % 60;
    if is_en() {
        if h > 0 {
            format!("{}h {:02}m", h, m)
        } else if m > 0 {
            format!("{}m {:02}s", m, sec)
        } else {
            format!("{}s", sec)
        }
    } else if h > 0 {
        format!("{} 小时 {:02} 分", h, m)
    } else if m > 0 {
        format!("{} 分 {:02} 秒", m, sec)
    } else {
        format!("{} 秒", sec)
    }
}

/// Localized label for power action.
pub fn action_label(action: &str) -> &'static str {
    match action {
        "restart" => tr("重启电脑", "Restart PC"),
        "sleep" => tr("睡眠", "Sleep"),
        "hibernate" => tr("休眠", "Hibernate"),
        _ => tr("关机", "Shut Down"),
    }
}

/// Executes the requested power action using standard Windows power facilities
/// (without requesting `AdjustTokenPrivileges` / `ExitWindowsEx` imports).
pub fn execute_power_action(action: &str) -> Result<()> {
    use std::process::Command;
    use windows::Win32::System::Power::SetSuspendState;

    match action {
        "sleep" => unsafe {
            if !SetSuspendState(false, false, false).as_bool() {
                return Err(anyhow!(tr("进入睡眠失败", "Failed to enter Sleep")));
            }
        },
        "hibernate" => unsafe {
            if !SetSuspendState(true, false, false).as_bool() {
                return Err(anyhow!(tr(
                    "进入休眠失败（请确认系统已启用休眠功能）",
                    "Failed to Hibernate (please ensure hibernation is enabled in Windows)"
                )));
            }
        },
        "restart" => {
            let status = Command::new("shutdown.exe")
                .args(["/r", "/t", "0"])
                .status()
                .map_err(|e| anyhow!("shutdown.exe /r failed: {e}"))?;
            if !status.success() {
                return Err(anyhow!(tr("重启指令执行失败", "Restart command failed")));
            }
        }
        _ => {
            let status = Command::new("shutdown.exe")
                .args(["/s", "/t", "0"])
                .status()
                .map_err(|e| anyhow!("shutdown.exe /s failed: {e}"))?;
            if !status.success() {
                return Err(anyhow!(tr("关机指令执行失败", "Shutdown command failed")));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_hm() {
        assert_eq!(parse_hm("23:30"), Some((23, 30)));
        assert_eq!(parse_hm("08：05"), Some((8, 5)));
        assert_eq!(parse_hm("0:0"), Some((0, 0)));
        assert_eq!(parse_hm("24:00"), None);
        assert_eq!(parse_hm("12:60"), None);
        assert_eq!(parse_hm("invalid"), None);
    }

    #[test]
    fn test_compute_target_countdown() {
        let mut cfg = ShutdownCfg::default();
        cfg.mode = "countdown".to_string();
        cfg.minutes = 45;
        assert_eq!(compute_target_ts(&cfg, 1_700_000_000), Some(1_700_000_000 + 2700));
    }

    #[test]
    fn test_format_remaining_non_empty() {
        assert!(!format_remaining(3665).is_empty());
        assert!(!format_remaining(125).is_empty());
        assert!(!format_remaining(15).is_empty());
    }
}
