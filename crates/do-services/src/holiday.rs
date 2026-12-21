use crate::lunar;
use chrono::{Datelike, Duration, NaiveDate};
use once_cell::sync::Lazy;
use std::collections::HashMap;

pub const FIRST_YEAR: i32 = 2025;
pub const LAST_YEAR: i32 = 2027;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HolidayKind {
    None,
    Rest,
    Work,
}

#[derive(Debug, Clone)]
pub struct HolidayDay {
    pub date: NaiveDate,
    pub kind: HolidayKind,
    pub name: String,
    pub short: String,
    pub index: i32,
    pub length: i32,
    pub statutory: bool,
}

impl HolidayDay {
    pub fn is_rest(&self) -> bool {
        self.kind == HolidayKind::Rest
    }

    pub fn is_work(&self) -> bool {
        self.kind == HolidayKind::Work
    }
}

#[derive(Debug, Clone)]
pub struct HolidaySpan {
    pub name: String,
    pub short: String,
    pub start: NaiveDate,
    pub end: NaiveDate,
}

impl HolidaySpan {
    pub fn days(&self) -> i32 {
        ((self.end - self.start).num_days() + 1) as i32
    }
}

type PlanRow = (i32, &'static str, &'static str, u32, u32, u32, u32, &'static str);

const PLAN: &[PlanRow] = &[
    // 2025
    (2025, "元旦", "元旦", 1, 1, 1, 1, ""),
    (2025, "春节", "春节", 1, 28, 2, 4, "1/26,2/8"),
    (2025, "清明节", "清明", 4, 4, 4, 6, ""),
    (2025, "劳动节", "五一", 5, 1, 5, 5, "4/27"),
    (2025, "端午节", "端午", 5, 31, 6, 2, ""),
    (2025, "国庆节、中秋节", "国庆", 10, 1, 10, 8, "9/28,10/11"),
    // 2026
    (2026, "元旦", "元旦", 1, 1, 1, 3, "1/4"),
    (2026, "春节", "春节", 2, 15, 2, 23, "2/14,2/28"),
    (2026, "清明节", "清明", 4, 4, 4, 6, ""),
    (2026, "劳动节", "五一", 5, 1, 5, 5, "5/9"),
    (2026, "端午节", "端午", 6, 19, 6, 21, ""),
    (2026, "中秋节", "中秋", 9, 25, 9, 27, ""),
    (2026, "国庆节", "国庆", 10, 1, 10, 7, "9/20,10/10"),
    // 2027
    (2027, "元旦", "元旦", 1, 1, 1, 3, ""),
    (2027, "春节", "春节", 2, 5, 2, 13, "1/31,2/14"),
    (2027, "清明节", "清明", 4, 3, 4, 5, ""),
    (2027, "劳动节", "五一", 5, 1, 5, 5, "5/8"),
    (2027, "端午节", "端午", 6, 9, 6, 9, ""),
    (2027, "中秋节", "中秋", 9, 15, 9, 15, ""),
    (2027, "国庆节", "国庆", 10, 1, 10, 7, "9/26,10/9"),
];

struct Built {
    map: HashMap<NaiveDate, HolidayDay>,
    spans: Vec<HolidaySpan>,
}

static BUILT: Lazy<Built> = Lazy::new(|| {
    let mut map = HashMap::new();
    let mut spans = Vec::new();
    for &(year, name, short, m1, d1, m2, d2, work) in PLAN {
        let (Some(start), Some(end)) = (
            NaiveDate::from_ymd_opt(year, m1, d1),
            NaiveDate::from_ymd_opt(year, m2, d2),
        ) else {
            continue;
        };
        if end < start {
            continue;
        }
        let span = HolidaySpan {
            name: name.to_string(),
            short: short.to_string(),
            start,
            end,
        };
        let len = span.days();
        spans.push(span);

        for i in 0..len {
            let d = start + Duration::days(i as i64);
            map.insert(
                d,
                HolidayDay {
                    date: d,
                    kind: HolidayKind::Rest,
                    name: name.to_string(),
                    short: short.to_string(),
                    index: i + 1,
                    length: len,
                    statutory: is_statutory(d),
                },
            );
        }

        for w in work.split(',').filter(|s| !s.trim().is_empty()) {
            let mut bits = w.trim().split('/');
            let (Some(wm), Some(wd)) = (
                bits.next().and_then(|s| s.parse::<u32>().ok()),
                bits.next().and_then(|s| s.parse::<u32>().ok()),
            ) else {
                continue;
            };
            let Some(wd_date) = NaiveDate::from_ymd_opt(year, wm, wd) else {
                continue;
            };
            map.entry(wd_date).or_insert(HolidayDay {
                date: wd_date,
                kind: HolidayKind::Work,
                name: name.to_string(),
                short: short.to_string(),
                index: 0,
                length: len,
                statutory: false,
            });
        }
    }
    spans.sort_by_key(|s| s.start);
    Built { map, spans }
});

pub fn covered(year: i32) -> bool {
    (FIRST_YEAR..=LAST_YEAR).contains(&year)
}

pub fn get(date: NaiveDate) -> Option<HolidayDay> {
    BUILT.map.get(&date).cloned()
}

pub fn is_rest(date: NaiveDate) -> bool {
    BUILT.map.get(&date).map(|h| h.is_rest()).unwrap_or(false)
}

pub fn is_work(date: NaiveDate) -> bool {
    BUILT.map.get(&date).map(|h| h.is_work()).unwrap_or(false)
}

pub fn spans(year: i32) -> Vec<HolidaySpan> {
    BUILT
        .spans
        .iter()
        .filter(|s| s.start.year() == year || s.end.year() == year)
        .cloned()
        .collect()
}

pub fn next(from: NaiveDate) -> Option<HolidaySpan> {
    BUILT.spans.iter().find(|s| s.start > from).cloned()
}

pub fn days_to_next(from: NaiveDate) -> i32 {
    next(from)
        .map(|s| (s.start - from).num_days() as i32)
        .unwrap_or(-1)
}

pub fn is_statutory(d: NaiveDate) -> bool {
    if d.month() == 1 && d.day() == 1 {
        return true;
    }
    if d.month() == 5 && (d.day() == 1 || d.day() == 2) {
        return true;
    }
    if d.month() == 10 && d.day() <= 3 {
        return true;
    }
    if lunar::solar_term(d) == "清明" {
        return true;
    }
    let info = lunar::get(d);
    if info.month == 0 || info.is_leap {
        return false;
    }
    if info.month == 5 && info.day == 5 {
        return true;
    }
    if info.month == 8 && info.day == 15 {
        return true;
    }
    if info.month == 1 && info.day <= 3 {
        return true;
    }
    if let Some(tomorrow) = d.succ_opt() {
        let next = lunar::get(tomorrow);
        if next.month == 1 && next.day == 1 && info.month == 12 {
            return true;
        }
    }
    false
}

pub fn cell_label(d: NaiveDate, first_of_run: bool) -> String {
    match get(d) {
        Some(h) if h.is_work() => "班".to_string(),
        Some(h) if h.is_rest() => {
            if first_of_run {
                h.short
            } else {
                "休".to_string()
            }
        }
        _ => String::new(),
    }
}
