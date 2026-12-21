use chrono::{Datelike, NaiveDate, Weekday};

const GAN: [&str; 10] = ["甲", "乙", "丙", "丁", "戊", "己", "庚", "辛", "壬", "癸"];
const ZHI: [&str; 12] = ["子", "丑", "寅", "卯", "辰", "巳", "午", "未", "申", "酉", "戌", "亥"];
const ANIMALS: [&str; 12] = ["鼠", "牛", "虎", "兔", "龙", "蛇", "马", "羊", "猴", "鸡", "狗", "猪"];
const MONTH_NAMES: [&str; 12] = [
    "正月", "二月", "三月", "四月", "五月", "六月", "七月", "八月", "九月", "十月", "冬月", "腊月",
];
const DAY_TENS: [&str; 4] = ["初", "十", "廿", "三"];
const DAY_NUMS: [&str; 10] = ["十", "一", "二", "三", "四", "五", "六", "七", "八", "九"];

const LUNAR_FESTIVALS: &[(u32, u32, &str)] = &[
    (1, 1, "春节"),
    (1, 15, "元宵"),
    (2, 2, "龙抬头"),
    (5, 5, "端午"),
    (7, 7, "七夕"),
    (7, 15, "中元"),
    (8, 15, "中秋"),
    (9, 9, "重阳"),
    (12, 8, "腊八"),
    (12, 23, "小年"),
];

const SOLAR_FESTIVALS: &[(u32, u32, &str)] = &[
    (1, 1, "元旦"),
    (2, 14, "情人节"),
    (3, 8, "妇女节"),
    (3, 12, "植树节"),
    (4, 1, "愚人节"),
    (5, 1, "劳动节"),
    (5, 4, "青年节"),
    (6, 1, "儿童节"),
    (7, 1, "建党节"),
    (8, 1, "建军节"),
    (9, 10, "教师节"),
    (10, 1, "国庆节"),
    (12, 25, "圣诞节"),
];

const SOLAR_TERM_C20: [f64; 24] = [
    6.11, 20.84, 4.6295, 19.4599, 6.3826, 21.4155, 5.59, 20.888, 6.318, 21.86, 6.5, 22.2, 7.928,
    23.65, 8.35, 23.95, 8.44, 23.822, 9.098, 24.118, 8.548, 23.838, 7.308, 22.588,
];

const SOLAR_TERM_C21: [f64; 24] = [
    5.4055, 20.12, 3.87, 18.73, 5.63, 20.646, 4.81, 20.1, 5.52, 21.04, 5.678, 21.37, 7.108, 22.83,
    7.5, 23.13, 7.646, 23.042, 8.318, 23.438, 7.438, 22.36, 7.18, 21.94,
];

const SOLAR_TERM_NAMES: [&str; 24] = [
    "小寒", "大寒", "立春", "雨水", "惊蛰", "春分", "清明", "谷雨", "立夏", "小满", "芒种", "夏至",
    "小暑", "大暑", "立秋", "处暑", "白露", "秋分", "寒露", "霜降", "立冬", "小雪", "大雪", "冬至",
];

/// Standard bit-packed Chinese lunisolar table (1900..=2100, 201 entries).
/// - bits 0..3: leap month (1..12, 0 if none)
/// - bits 4..15: month 12..1 length (bit 15 = month 1, 1 = 30 days, 0 = 29 days)
/// - bit 16: leap month length (1 = 30 days, 0 = 29 days)
/// Base date: 1900-01-31 = Lunar 1900-01-01.
#[rustfmt::skip]
const LUNAR_INFO: [u32; 201] = [
    0x04bd8, 0x04ae0, 0x0a570, 0x054d5, 0x0d260, 0x0d950, 0x16554, 0x056a0, 0x09ad0, 0x055d2, // 1900-1909
    0x04ae0, 0x0a5b6, 0x0a4d0, 0x0d250, 0x1d255, 0x0b540, 0x0d6a0, 0x0ada2, 0x095b0, 0x14977, // 1910-1919
    0x04970, 0x0a4b0, 0x0b4b5, 0x06a50, 0x06d40, 0x1ab54, 0x02b60, 0x09570, 0x052f2, 0x04970, // 1920-1929
    0x06566, 0x0d4a0, 0x0ea50, 0x06e95, 0x05ad0, 0x02b60, 0x186e3, 0x092e0, 0x1c8d7, 0x0c950, // 1930-1939
    0x0d4a0, 0x1d8a6, 0x0b550, 0x056a0, 0x1a5b4, 0x025d0, 0x092d0, 0x0d2b2, 0x0a950, 0x0b557, // 1940-1949
    0x06ca0, 0x0b550, 0x15355, 0x04da0, 0x0a5b0, 0x14573, 0x052b0, 0x0a9a8, 0x0e950, 0x06aa0, // 1950-1959
    0x0aea6, 0x0ab50, 0x04b60, 0x0aae4, 0x0a570, 0x05260, 0x0f263, 0x0d950, 0x05b57, 0x056a0, // 1960-1969
    0x096d0, 0x04dd5, 0x04ad0, 0x0a4d0, 0x0d4d4, 0x0d250, 0x0d558, 0x0b540, 0x0b6a0, 0x195a6, // 1970-1979
    0x095b0, 0x049b0, 0x0a974, 0x0a4b0, 0x0b27a, 0x06a50, 0x06d40, 0x0af46, 0x0ab60, 0x09570, // 1980-1989
    0x04af5, 0x04970, 0x064b0, 0x074a3, 0x0ea50, 0x06b58, 0x055c0, 0x0ab60, 0x096d5, 0x092e0, // 1990-1999
    0x0c960, 0x0d954, 0x0d4a0, 0x0da50, 0x07552, 0x056a0, 0x0abb7, 0x025d0, 0x092d0, 0x0cab5, // 2000-2009
    0x0a950, 0x0b4a0, 0x0baa4, 0x0ad50, 0x055d9, 0x04ba0, 0x0a5b0, 0x15176, 0x052b0, 0x0a930, // 2010-2019
    0x07954, 0x06aa0, 0x0ad50, 0x05b52, 0x04b60, 0x0a6e6, 0x0a4e0, 0x0d260, 0x0ea65, 0x0d530, // 2020-2029
    0x05aa0, 0x076a3, 0x096d0, 0x04afb, 0x04ad0, 0x0a4d0, 0x1d0b6, 0x0d250, 0x0d520, 0x0dd45, // 2030-2039
    0x0b5a0, 0x056d0, 0x055b2, 0x049b0, 0x0a577, 0x0a4b0, 0x0aa50, 0x1b255, 0x06d20, 0x0ada0, // 2040-2049
    0x14b63, 0x09370, 0x049f8, 0x04970, 0x064b0, 0x168a6, 0x0ea50, 0x06b20, 0x1a6c4, 0x0aae0, // 2050-2059
    0x0a2e0, 0x0d2e3, 0x0c960, 0x0d557, 0x0d4a0, 0x0da50, 0x05d55, 0x056a0, 0x0a6d0, 0x055d4, // 2060-2069
    0x052d0, 0x0a9b8, 0x0a950, 0x0b4a0, 0x0b6a6, 0x0ad50, 0x055a0, 0x0aba4, 0x0a5b0, 0x052b0, // 2070-2079
    0x0b273, 0x06930, 0x07337, 0x06aa0, 0x0ad50, 0x14b55, 0x04b60, 0x0a570, 0x054e4, 0x0d160, // 2080-2089
    0x0e968, 0x0d520, 0x0daa0, 0x16aa6, 0x056d0, 0x04ae0, 0x0a9d4, 0x0a2d0, 0x0d150, 0x0f252, // 2090-2099
    0x0d520, // 2100
];

fn leap_month(y: i32) -> u32 {
    LUNAR_INFO[(y - 1900) as usize] & 0xF
}

fn leap_days(y: i32) -> i64 {
    if leap_month(y) == 0 {
        0
    } else if (LUNAR_INFO[(y - 1900) as usize] & 0x10000) != 0 {
        30
    } else {
        29
    }
}

fn month_days(y: i32, m: u32) -> i64 {
    if (LUNAR_INFO[(y - 1900) as usize] & (0x10000 >> m)) != 0 {
        30
    } else {
        29
    }
}

fn year_days(y: i32) -> i64 {
    let mut sum = 348i64;
    let info = LUNAR_INFO[(y - 1900) as usize];
    let mut mask = 0x8000u32;
    while mask > 0x8 {
        if (info & mask) != 0 {
            sum += 1;
        }
        mask >>= 1;
    }
    sum + leap_days(y)
}

#[derive(Debug, Clone, Default)]
pub struct LunarInfo {
    pub text: String,
    pub month_text: String,
    pub day_text: String,
    pub gan_zhi: String,
    pub animal: String,
    pub jie_qi: String,
    pub festival: String,
    pub is_leap: bool,
    pub year: i32,
    pub month: u32,
    pub day: u32,
}

pub fn weekday_cn(d: NaiveDate) -> &'static str {
    match d.weekday() {
        Weekday::Sun => "周日",
        Weekday::Mon => "周一",
        Weekday::Tue => "周二",
        Weekday::Wed => "周三",
        Weekday::Thu => "周四",
        Weekday::Fri => "周五",
        Weekday::Sat => "周六",
    }
}

pub fn weekday_xingqi(d: NaiveDate) -> &'static str {
    match d.weekday() {
        Weekday::Sun => "星期日",
        Weekday::Mon => "星期一",
        Weekday::Tue => "星期二",
        Weekday::Wed => "星期三",
        Weekday::Thu => "星期四",
        Weekday::Fri => "星期五",
        Weekday::Sat => "星期六",
    }
}

fn day_name(day: u32) -> String {
    if day <= 10 {
        format!("{}{}", DAY_TENS[0], DAY_NUMS[(day % 10) as usize])
    } else if day < 20 {
        format!("{}{}", DAY_TENS[1], DAY_NUMS[(day - 10) as usize])
    } else if day == 20 {
        "二十".to_string()
    } else if day < 30 {
        format!("{}{}", DAY_TENS[2], DAY_NUMS[(day - 20) as usize])
    } else {
        "三十".to_string()
    }
}

fn month_name(month: u32, is_leap: bool) -> String {
    let idx = ((month.saturating_sub(1)) % 12) as usize;
    if is_leap {
        format!("闰{}", MONTH_NAMES[idx])
    } else {
        MONTH_NAMES[idx].to_string()
    }
}

pub fn gan_zhi_year(lunar_year: i32) -> String {
    let idx = ((lunar_year - 4).rem_euclid(60)) as usize;
    format!("{}{}", GAN[idx % 10], ZHI[idx % 12])
}

pub fn animal(lunar_year: i32) -> &'static str {
    let idx = ((lunar_year - 4).rem_euclid(12)) as usize;
    ANIMALS[idx]
}

pub fn gan_zhi_day(d: NaiveDate) -> String {
    let base = NaiveDate::from_ymd_opt(1900, 1, 1).unwrap();
    let days = (d - base).num_days();
    let idx = ((10 + days).rem_euclid(60)) as usize;
    format!("{}{}", GAN[idx % 10], ZHI[idx % 12])
}

pub fn solar_term(d: NaiveDate) -> &'static str {
    let year = d.year();
    let y = (year % 100) as f64;
    let cs = if year <= 2000 {
        &SOLAR_TERM_C20
    } else {
        &SOLAR_TERM_C21
    };
    let leap_count = ((y - 1.0) / 4.0).floor() as i32;
    for i in 0..24 {
        let base_val = y * 0.2422 + cs[i];
        let day = (base_val.floor() as i32) - leap_count;
        let month = (i / 2 + 1) as u32;
        if month == d.month() && day == d.day() as i32 {
            return SOLAR_TERM_NAMES[i];
        }
    }
    ""
}

pub fn festival(d: NaiveDate, lunar_month: u32, lunar_day: u32) -> &'static str {
    for &(m, dd, name) in LUNAR_FESTIVALS {
        if m == lunar_month && dd == lunar_day {
            return name;
        }
    }
    for &(m, dd, name) in SOLAR_FESTIVALS {
        if m == d.month() && dd == d.day() {
            return name;
        }
    }
    ""
}

pub fn to_lunar(d: NaiveDate) -> Option<(i32, u32, u32, bool)> {
    let base = NaiveDate::from_ymd_opt(1900, 1, 31)?;
    let mut offset = (d - base).num_days();
    if offset < 0 {
        return None;
    }

    let mut year = 1900;
    while year <= 2100 {
        let yd = year_days(year);
        if offset < yd {
            break;
        }
        offset -= yd;
        year += 1;
    }
    if year > 2100 {
        return None;
    }

    let leap = leap_month(year);
    let mut is_leap = false;
    let mut month = 1u32;
    while month <= 12 {
        let md = if is_leap {
            leap_days(year)
        } else {
            month_days(year, month)
        };
        if offset < md {
            break;
        }
        offset -= md;
        if leap > 0 && month == leap && !is_leap {
            is_leap = true;
        } else {
            if is_leap {
                is_leap = false;
            }
            month += 1;
        }
    }
    let day = (offset + 1) as u32;
    Some((year, month, day, is_leap))
}

pub fn get(date: NaiveDate) -> LunarInfo {
    let mut info = LunarInfo::default();
    let Some((ly, lm, ld, is_leap)) = to_lunar(date) else {
        return info;
    };
    info.year = ly;
    info.month = lm;
    info.day = ld;
    info.is_leap = is_leap;
    info.month_text = month_name(lm, is_leap);
    info.day_text = day_name(ld);
    info.text = format!("{}{}", info.month_text, info.day_text);
    info.gan_zhi = gan_zhi_year(ly);
    info.animal = animal(ly).to_string();
    info.jie_qi = solar_term(date).to_string();
    info.festival = festival(date, lm, ld).to_string();
    info
}
