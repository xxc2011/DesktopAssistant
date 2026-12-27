//! Multi-language localization (`i18n`) engine.
//!
//! Startup behavior:
//! 1. Detects the Windows UI language (`GetUserDefaultUILanguage`).
//! 2. Matches any of the 11 Tier-1 supported languages (`zh-CN`, `zh-TW`, `en-US`,
//!    `ja-JP`, `ko-KR`, `es-ES`, `fr-FR`, `de-DE`, `pt-BR`, `ru-RU`, `it-IT`);
//!    defaults to English (`en-US`) when unmatched.
//! 3. Allows explicit override via `general.language` (`"auto"` or any BCP-47 code).

use chrono::{Datelike, NaiveDate, Weekday};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::OnceLock;
use windows::Win32::Globalization::GetUserDefaultUILanguage;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Lang {
    ZhCn = 0,
    ZhTw = 1,
    EnUs = 2,
    JaJp = 3,
    KoKr = 4,
    EsEs = 5,
    FrFr = 6,
    DeDe = 7,
    PtBr = 8,
    RuRu = 9,
    ItIt = 10,
}

pub const ALL_LANGS: &[Lang] = &[
    Lang::ZhCn,
    Lang::ZhTw,
    Lang::EnUs,
    Lang::JaJp,
    Lang::KoKr,
    Lang::EsEs,
    Lang::FrFr,
    Lang::DeDe,
    Lang::PtBr,
    Lang::RuRu,
    Lang::ItIt,
];

static CURRENT_LANG: AtomicU8 = AtomicU8::new(Lang::EnUs as u8);

static EN_DICT: OnceLock<HashMap<String, &'static str>> = OnceLock::new();
static ZH_TW_DICT: OnceLock<HashMap<String, &'static str>> = OnceLock::new();
static JA_DICT: OnceLock<HashMap<String, &'static str>> = OnceLock::new();
static KO_DICT: OnceLock<HashMap<String, &'static str>> = OnceLock::new();
static ES_DICT: OnceLock<HashMap<String, &'static str>> = OnceLock::new();
static FR_DICT: OnceLock<HashMap<String, &'static str>> = OnceLock::new();
static DE_DICT: OnceLock<HashMap<String, &'static str>> = OnceLock::new();
static PT_DICT: OnceLock<HashMap<String, &'static str>> = OnceLock::new();
static RU_DICT: OnceLock<HashMap<String, &'static str>> = OnceLock::new();
static IT_DICT: OnceLock<HashMap<String, &'static str>> = OnceLock::new();

fn parse_dict(raw: &str) -> HashMap<String, &'static str> {
    let parsed: HashMap<String, String> = serde_json::from_str(raw).unwrap_or_default();
    parsed
        .into_iter()
        .map(|(k, v)| {
            let leaked: &'static str = Box::leak(v.into_boxed_str());
            (k, leaked)
        })
        .collect()
}

fn en_dict() -> &'static HashMap<String, &'static str> {
    EN_DICT.get_or_init(|| parse_dict(crate::res_pack::load_str(crate::res_pack::ID_I18N_EN_US)))
}

fn lang_dict(lang: Lang) -> Option<&'static HashMap<String, &'static str>> {
    match lang {
        Lang::ZhCn => None,
        Lang::ZhTw => Some(ZH_TW_DICT.get_or_init(|| parse_dict(crate::res_pack::load_str(crate::res_pack::ID_I18N_ZH_TW)))),
        Lang::EnUs => Some(en_dict()),
        Lang::JaJp => Some(JA_DICT.get_or_init(|| parse_dict(crate::res_pack::load_str(crate::res_pack::ID_I18N_JA_JP)))),
        Lang::KoKr => Some(KO_DICT.get_or_init(|| parse_dict(crate::res_pack::load_str(crate::res_pack::ID_I18N_KO_KR)))),
        Lang::EsEs => Some(ES_DICT.get_or_init(|| parse_dict(crate::res_pack::load_str(crate::res_pack::ID_I18N_ES_ES)))),
        Lang::FrFr => Some(FR_DICT.get_or_init(|| parse_dict(crate::res_pack::load_str(crate::res_pack::ID_I18N_FR_FR)))),
        Lang::DeDe => Some(DE_DICT.get_or_init(|| parse_dict(crate::res_pack::load_str(crate::res_pack::ID_I18N_DE_DE)))),
        Lang::PtBr => Some(PT_DICT.get_or_init(|| parse_dict(crate::res_pack::load_str(crate::res_pack::ID_I18N_PT_BR)))),
        Lang::RuRu => Some(RU_DICT.get_or_init(|| parse_dict(crate::res_pack::load_str(crate::res_pack::ID_I18N_RU_RU)))),
        Lang::ItIt => Some(IT_DICT.get_or_init(|| parse_dict(crate::res_pack::load_str(crate::res_pack::ID_I18N_IT_IT)))),
    }
}

/// Maps a Windows `LANGID` to a supported `Lang`, defaulting to `Lang::EnUs` when unmatched.
pub fn match_windows_langid(langid: u16) -> Lang {
    let primary = langid & 0x03FF;
    let sub = (langid >> 10) & 0x3F;
    match primary {
        // LANG_CHINESE (0x04): 0x01=TW, 0x03=HK, 0x05=MO -> ZhTw; 0x02=CN, 0x04=SG -> ZhCn
        0x04 => match sub {
            0x01 | 0x03 | 0x05 => Lang::ZhTw,
            _ => Lang::ZhCn,
        },
        0x09 => Lang::EnUs, // English
        0x11 => Lang::JaJp, // Japanese
        0x12 => Lang::KoKr, // Korean
        0x0A => Lang::EsEs, // Spanish
        0x0C => Lang::FrFr, // French
        0x07 => Lang::DeDe, // German
        0x16 => Lang::PtBr, // Portuguese
        0x19 => Lang::RuRu, // Russian
        0x10 => Lang::ItIt, // Italian
        _ => Lang::EnUs,
    }
}

/// Detects the current Windows user interface language.
pub fn detect_system_lang() -> Lang {
    let langid = unsafe { GetUserDefaultUILanguage() };
    match_windows_langid(langid)
}

/// Resolves a preference string (`"auto"`, `""`, `"zh-CN"`, `"ja-JP"`, etc.) into a `Lang`.
pub fn resolve_lang(pref: &str) -> Lang {
    let p = pref.trim();
    if p.is_empty() || p.eq_ignore_ascii_case("auto") {
        return detect_system_lang();
    }
    let low = p.to_ascii_lowercase().replace('_', "-");
    if low == "zh-tw" || low == "zh-hk" || low == "zh-mo" || low.contains("hant") {
        Lang::ZhTw
    } else if low.starts_with("zh") {
        Lang::ZhCn
    } else if low.starts_with("ja") {
        Lang::JaJp
    } else if low.starts_with("ko") {
        Lang::KoKr
    } else if low.starts_with("es") {
        Lang::EsEs
    } else if low.starts_with("fr") {
        Lang::FrFr
    } else if low.starts_with("de") {
        Lang::DeDe
    } else if low.starts_with("pt") {
        Lang::PtBr
    } else if low.starts_with("ru") {
        Lang::RuRu
    } else if low.starts_with("it") {
        Lang::ItIt
    } else {
        Lang::EnUs
    }
}

/// Initializes or updates the active global language.
pub fn init_language(pref: &str) -> Lang {
    let lang = resolve_lang(pref);
    set_language(lang);
    lang
}

pub fn set_language(lang: Lang) {
    CURRENT_LANG.store(lang as u8, Ordering::Relaxed);
}

#[inline]
pub fn current() -> Lang {
    match CURRENT_LANG.load(Ordering::Relaxed) {
        0 => Lang::ZhCn,
        1 => Lang::ZhTw,
        2 => Lang::EnUs,
        3 => Lang::JaJp,
        4 => Lang::KoKr,
        5 => Lang::EsEs,
        6 => Lang::FrFr,
        7 => Lang::DeDe,
        8 => Lang::PtBr,
        9 => Lang::RuRu,
        10 => Lang::ItIt,
        _ => Lang::EnUs,
    }
}

#[inline]
pub fn is_en() -> bool {
    !is_zh()
}

#[inline]
pub fn is_zh() -> bool {
    matches!(current(), Lang::ZhCn | Lang::ZhTw)
}

#[inline]
pub fn is_zh_cn() -> bool {
    current() == Lang::ZhCn
}

/// Translates an inline Chinese/English string pair according to the active language.
/// For Tier-1 non-CN/non-EN languages, looks up `zh` in the active dictionary and falls back to `en`.
#[inline]
pub fn tr<'a>(zh: &'a str, en: &'a str) -> &'a str {
    let lang = current();
    match lang {
        Lang::ZhCn => zh,
        Lang::EnUs => en,
        _ => lang_dict(lang)
            .and_then(|d| d.get(zh).copied())
            .filter(|s| !s.is_empty())
            .unwrap_or(en),
    }
}

/// Looks up `zh` in the active language dictionary, falling back to `en-US.json`, then `zh`.
#[inline]
pub fn t<'a>(zh: &'a str) -> &'a str {
    let lang = current();
    match lang {
        Lang::ZhCn => zh,
        Lang::EnUs => en_dict().get(zh).copied().unwrap_or(zh),
        _ => lang_dict(lang)
            .and_then(|d| d.get(zh).copied())
            .filter(|s| !s.is_empty())
            .or_else(|| en_dict().get(zh).copied())
            .unwrap_or(zh),
    }
}

/// Translates built-in box/category tab names for display while preserving underlying config keys.
pub fn box_display_name(name: &str) -> String {
    if is_zh_cn() {
        return name.to_string();
    }
    let trimmed = name.trim();
    if trimmed.starts_with("最近 ") && trimmed.ends_with(" 天") {
        let inner = trimmed.trim_start_matches("最近 ").trim_end_matches(" 天").trim();
        return match current() {
            Lang::ZhTw => format!("最近 {} 天", inner),
            Lang::JaJp => format!("最近 {} 日", inner),
            Lang::KoKr => format!("최근 {}일", inner),
            Lang::EsEs => format!("Últimos {} días", inner),
            Lang::FrFr => format!("{} derniers jours", inner),
            Lang::DeDe => format!("Letzte {} Tage", inner),
            Lang::PtBr => format!("Últimos {} dias", inner),
            Lang::RuRu => format!("За {} дн.", inner),
            Lang::ItIt => format!("Ultimi {} giorni", inner),
            _ => format!("Recent {} Days", inner),
        };
    }
    let mapped = t(trimmed);
    if mapped != trimmed {
        return mapped.to_string();
    }
    match trimmed {
        "桌面" => tr("桌面", "Desktop").to_string(),
        "系统" => tr("系统", "System").to_string(),
        "程序" => tr("程序", "Programs").to_string(),
        "文档" => tr("文档", "Documents").to_string(),
        "文件夹" => tr("文件夹", "Folders").to_string(),
        "图片" => tr("图片", "Images").to_string(),
        "压缩包" => tr("压缩包", "Archives").to_string(),
        "其他" => tr("其他", "Other").to_string(),
        "常用文件" => tr("常用文件", "Pinned Files").to_string(),
        other => other.to_string(),
    }
}

/// Translates stored Chinese runtime status/record strings (NTP, wallpaper, etc.).
pub fn translate_runtime_msg(s: &str) -> String {
    if is_zh_cn() {
        return s.to_string();
    }
    s.replace("所有 NTP 服务器均无响应", tr("所有 NTP 服务器均无响应", "All NTP servers timed out"))
        .replace("已校准", tr("已校准", "Synced"))
        .replace("校准后残差", tr("校准后残差", "Residual"))
        .replace("延迟", tr("延迟", "RTT"))
        .replace("仅测偏差", tr("仅测偏差", "Offset"))
        .replace("成功 ", tr("成功 ", "OK "))
        .replace("，失败 ", tr("，失败 ", ", Failed "))
        .replace(" 张", tr(" 张", ""))
        .replace("可移动/外接磁盘", tr("可移动/外接磁盘", "Removable Disk"))
        .replace("本地磁盘", tr("本地磁盘", "Local Disk"))
        .replace("等待索引…", tr("等待索引…", "Waiting to index…"))
        .replace("正在建立全盘快速索引…", tr("正在建立全盘快速索引…", "Building fast disk index…"))
        .replace("已索引 ", tr("已索引 ", "Indexed "))
        .replace(" 项（缓存）", tr(" 项（缓存）", " items (cached)"))
        .replace(" 项", tr(" 项", " items"))
}

/// Translates Chinese weather condition phrases to the active UI language.
pub fn translate_weather_cond(cond: &str) -> String {
    if is_zh_cn() {
        return cond.to_string();
    }
    let c = cond.trim();
    if let Some(d) = lang_dict(current()).and_then(|m| m.get(c).copied()) {
        if !d.is_empty() {
            return d.to_string();
        }
    }
    let en = match c {
        "晴" => "Clear",
        "多云" => "Cloudy",
        "阴" => "Overcast",
        "阵雨" => "Shower",
        "雷阵雨" => "Thunderstorm",
        "小雨" => "Light Rain",
        "中雨" => "Moderate Rain",
        "大雨" => "Heavy Rain",
        "暴雨" => "Rainstorm",
        "雨夹雪" => "Sleet",
        "小雪" => "Light Snow",
        "中雪" => "Moderate Snow",
        "大雪" => "Heavy Snow",
        "雾" => "Fog",
        "霾" => "Haze",
        "扬沙" => "Dust",
        "沙尘暴" => "Sandstorm",
        "晴转多云" => "Clear to Cloudy",
        "多云转晴" => "Cloudy to Clear",
        "多云转阴" => "Cloudy to Overcast",
        "阴转多云" => "Overcast to Cloudy",
        "小雨转多云" => "Light Rain to Cloudy",
        "多云转小雨" => "Cloudy to Light Rain",
        other => {
            return other
                .replace("转", " → ")
                .replace("晴", tr("晴", "Clear"))
                .replace("多云", tr("多云", "Cloudy"))
                .replace("阴", tr("阴", "Overcast"))
                .replace("雷阵雨", tr("雷阵雨", "T-Storm"))
                .replace("阵雨", tr("阵雨", "Shower"))
                .replace("小雨", tr("小雨", "Light Rain"))
                .replace("中雨", tr("中雨", "Mod. Rain"))
                .replace("大雨", tr("大雨", "Heavy Rain"))
                .replace("小雪", tr("小雪", "Light Snow"))
                .replace("大雪", tr("大雪", "Heavy Snow"))
                .replace("雾", tr("雾", "Fog"))
                .replace("霾", tr("霾", "Haze"));
        }
    };
    if current() == Lang::EnUs {
        en.to_string()
    } else {
        tr(c, en).to_string()
    }
}

/// Translates major Chinese city names for non-Chinese UI display.
pub fn translate_city_name(city: &str) -> String {
    if is_zh() {
        return city.to_string();
    }
    match city.trim() {
        "北京" => "Beijing",
        "上海" => "Shanghai",
        "广州" => "Guangzhou",
        "深圳" => "Shenzhen",
        "杭州" => "Hangzhou",
        "南京" => "Nanjing",
        "成都" => "Chengdu",
        "重庆" => "Chongqing",
        "武汉" => "Wuhan",
        "西安" => "Xi'an",
        "苏州" => "Suzhou",
        "天津" => "Tianjin",
        "长沙" => "Changsha",
        "郑州" => "Zhengzhou",
        "青岛" => "Qingdao",
        "厦门" => "Xiamen",
        "宁波" => "Ningbo",
        "无锡" => "Wuxi",
        "佛山" => "Foshan",
        "东莞" => "Dongguan",
        "合肥" => "Hefei",
        "福州" => "Fuzhou",
        "济南" => "Jinan",
        "哈尔滨" => "Harbin",
        "长春" => "Changchun",
        "沈阳" => "Shenyang",
        "大连" => "Dalian",
        "昆明" => "Kunming",
        "贵阳" => "Guiyang",
        "南宁" => "Nanning",
        "海口" => "Haikou",
        "三亚" => "Sanya",
        "兰州" => "Lanzhou",
        "乌鲁木齐" => "Urumqi",
        "拉萨" => "Lhasa",
        "香港" => "Hong Kong",
        "澳门" => "Macau",
        "台北" => "Taipei",
        other => other,
    }
    .to_string()
}

// =========================================================================
// Regional Calendar & Weather Localization Helpers
// =========================================================================

pub fn weekday_short(wd: Weekday) -> &'static str {
    let idx = wd.num_days_from_monday() as usize;
    match current() {
        Lang::ZhCn | Lang::ZhTw => ["周一", "周二", "周三", "周四", "周五", "周六", "周日"][idx],
        Lang::JaJp => ["月", "火", "水", "木", "金", "土", "日"][idx],
        Lang::KoKr => ["월", "화", "수", "목", "금", "토", "일"][idx],
        Lang::EsEs => ["Lun", "Mar", "Mié", "Jue", "Vie", "Sáb", "Dom"][idx],
        Lang::FrFr => ["Lun", "Mar", "Mer", "Jeu", "Ven", "Sam", "Dim"][idx],
        Lang::DeDe => ["Mo", "Di", "Mi", "Do", "Fr", "Sa", "So"][idx],
        Lang::PtBr => ["Seg", "Ter", "Qua", "Qui", "Sex", "Sáb", "Dom"][idx],
        Lang::RuRu => ["Пн", "Вт", "Ср", "Чт", "Пт", "Сб", "Вс"][idx],
        Lang::ItIt => ["Lun", "Mar", "Mer", "Gio", "Ven", "Sab", "Dom"][idx],
        Lang::EnUs => ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"][idx],
    }
}

pub fn weekday_narrow(wd: Weekday) -> &'static str {
    let idx = wd.num_days_from_monday() as usize;
    match current() {
        Lang::ZhCn | Lang::ZhTw => ["一", "二", "三", "四", "五", "六", "日"][idx],
        _ => weekday_short(wd),
    }
}

pub fn weekday_long(wd: Weekday) -> &'static str {
    let idx = wd.num_days_from_monday() as usize;
    match current() {
        Lang::ZhCn | Lang::ZhTw => ["星期一", "星期二", "星期三", "星期四", "星期五", "星期六", "星期日"][idx],
        Lang::JaJp => ["月曜日", "火曜日", "水曜日", "木曜日", "金曜日", "土曜日", "日曜日"][idx],
        Lang::KoKr => ["월요일", "화요일", "수요일", "목요일", "금요일", "토요일", "일요일"][idx],
        Lang::EsEs => ["Lunes", "Martes", "Miércoles", "Jueves", "Viernes", "Sábado", "Domingo"][idx],
        Lang::FrFr => ["Lundi", "Mardi", "Mercredi", "Jeudi", "Vendredi", "Samedi", "Dimanche"][idx],
        Lang::DeDe => ["Montag", "Dienstag", "Mittwoch", "Donnerstag", "Freitag", "Samstag", "Sonntag"][idx],
        Lang::PtBr => ["Segunda", "Terça", "Quarta", "Quinta", "Sexta", "Sábado", "Domingo"][idx],
        Lang::RuRu => ["Понедельник", "Вторник", "Среда", "Четверг", "Пятница", "Суббота", "Воскресенье"][idx],
        Lang::ItIt => ["Lunedì", "Martedì", "Mercoledì", "Giovedì", "Venerdì", "Sabato", "Domenica"][idx],
        Lang::EnUs => ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"][idx],
    }
}

pub fn format_month_header(year: i32, month: u32) -> String {
    match current() {
        Lang::ZhCn | Lang::ZhTw | Lang::JaJp => format!("{}年{}月", year, month),
        Lang::KoKr => format!("{}년 {}월", year, month),
        _ => format!("{:04}-{:02}", year, month),
    }
}

pub fn format_day_big(month: u32, day: u32) -> String {
    match current() {
        Lang::ZhCn | Lang::ZhTw | Lang::JaJp => format!("{}月{}日", month, day),
        Lang::KoKr => format!("{}월 {}일", month, day),
        Lang::DeDe | Lang::RuRu | Lang::FrFr | Lang::EsEs | Lang::PtBr | Lang::ItIt => {
            format!("{:02}.{:02}", day, month)
        }
        Lang::EnUs => format!("{:02}/{:02}", month, day),
    }
}

pub fn format_monitor_date(date: NaiveDate) -> String {
    match current() {
        Lang::ZhCn | Lang::ZhTw | Lang::JaJp => {
            format!("{}月{}日 {}", date.month(), date.day(), weekday_long(date.weekday()))
        }
        Lang::KoKr => format!("{}월 {}일 {}", date.month(), date.day(), weekday_short(date.weekday())),
        Lang::DeDe | Lang::RuRu | Lang::FrFr | Lang::EsEs | Lang::PtBr | Lang::ItIt => {
            format!("{:02}/{:02} {}", date.day(), date.month(), weekday_short(date.weekday()))
        }
        Lang::EnUs => format!("{:02}/{:02} {}", date.month(), date.day(), weekday_short(date.weekday())),
    }
}

/// Returns `true` when Sunday should be the first column of the calendar.
pub fn effective_week_starts_sunday(pref: &str) -> bool {
    match pref.trim().to_ascii_lowercase().as_str() {
        "sunday" => true,
        "monday" => false,
        _ => matches!(current(), Lang::EnUs | Lang::JaJp | Lang::PtBr | Lang::ZhTw),
    }
}

/// Returns `true` when Chinese statutory holiday / workday badges should be shown.
pub fn effective_show_holiday(show_holiday: bool, region_pref: &str) -> bool {
    if !show_holiday {
        return false;
    }
    match region_pref.trim().to_ascii_lowercase().as_str() {
        "cn" => true,
        "none" => false,
        _ => matches!(current(), Lang::ZhCn | Lang::ZhTw),
    }
}

/// Returns `(city_code, city_name)` appropriate for first-run defaults in each language.
pub fn default_city_for_lang(lang: Lang) -> (&'static str, &'static str) {
    match lang {
        Lang::ZhCn => ("101280601", "深圳"),
        Lang::ZhTw => ("101340101", "台北"),
        Lang::EnUs => ("geo:40.7128,-74.0060", "New York"),
        Lang::JaJp => ("geo:35.6762,139.6503", "Tokyo"),
        Lang::KoKr => ("geo:37.5665,126.9780", "Seoul"),
        Lang::EsEs => ("geo:40.4168,-3.7038", "Madrid"),
        Lang::FrFr => ("geo:48.8566,2.3522", "Paris"),
        Lang::DeDe => ("geo:52.5200,13.4050", "Berlin"),
        Lang::PtBr => ("geo:-23.5505,-46.6333", "São Paulo"),
        Lang::RuRu => ("geo:55.7558,37.6173", "Moscow"),
        Lang::ItIt => ("geo:41.9028,12.4964", "Rome"),
    }
}

/// Returns `"F"` only for US English (`0x0409`), `"C"` everywhere else.
pub fn default_temp_unit_for_langid(langid: u16) -> &'static str {
    if langid == 0x0409 {
        "F"
    } else {
        "C"
    }
}

pub fn format_temp_num(celsius: i32, unit: &str) -> i32 {
    if unit.eq_ignore_ascii_case("F") {
        ((celsius * 9 + if celsius >= 0 { 2 } else { -2 }) / 5) + 32
    } else {
        celsius
    }
}

pub fn format_temp_str(raw_c: &str, unit: &str) -> String {
    let trimmed = raw_c.trim().trim_end_matches('°').trim_end_matches('C').trim();
    if let Ok(c) = trimmed.parse::<i32>() {
        let v = format_temp_num(c, unit);
        if unit.eq_ignore_ascii_case("F") {
            format!("{}°F", v)
        } else {
            format!("{}°", v)
        }
    } else if raw_c.trim().is_empty() {
        "—".to_string()
    } else {
        format!("{}°", trimmed)
    }
}

pub fn lang_code(lang: Lang) -> &'static str {
    match lang {
        Lang::ZhCn => "zh-CN",
        Lang::ZhTw => "zh-TW",
        Lang::EnUs => "en-US",
        Lang::JaJp => "ja-JP",
        Lang::KoKr => "ko-KR",
        Lang::EsEs => "es-ES",
        Lang::FrFr => "fr-FR",
        Lang::DeDe => "de-DE",
        Lang::PtBr => "pt-BR",
        Lang::RuRu => "ru-RU",
        Lang::ItIt => "it-IT",
    }
}

pub fn lang_native_label(lang: Lang) -> &'static str {
    match lang {
        Lang::ZhCn => "简体中文 (zh-CN)",
        Lang::ZhTw => "繁體中文 (zh-TW)",
        Lang::EnUs => "English (en-US)",
        Lang::JaJp => "日本語 (ja-JP)",
        Lang::KoKr => "한국어 (ko-KR)",
        Lang::EsEs => "Español (es-ES)",
        Lang::FrFr => "Français (fr-FR)",
        Lang::DeDe => "Deutsch (de-DE)",
        Lang::PtBr => "Português (pt-BR)",
        Lang::RuRu => "Русский (ru-RU)",
        Lang::ItIt => "Italiano (it-IT)",
    }
}

pub fn pref_display_name(pref: &str) -> String {
    let trimmed = pref.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("auto") {
        let sys = detect_system_lang();
        format!(
            "{} ({})",
            tr("跟随系统", "Follow System"),
            lang_native_label(sys)
        )
    } else {
        lang_native_label(resolve_lang(trimmed)).to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system_langid_matching_and_tier1_languages() {
        assert_eq!(match_windows_langid(0x0804), Lang::ZhCn);
        assert_eq!(match_windows_langid(0x0404), Lang::ZhTw);
        assert_eq!(match_windows_langid(0x0C04), Lang::ZhTw);
        assert_eq!(match_windows_langid(0x0409), Lang::EnUs);
        assert_eq!(match_windows_langid(0x0411), Lang::JaJp);
        assert_eq!(match_windows_langid(0x0412), Lang::KoKr);
        assert_eq!(match_windows_langid(0x0C0A), Lang::EsEs);
        assert_eq!(match_windows_langid(0x040C), Lang::FrFr);
        assert_eq!(match_windows_langid(0x0407), Lang::DeDe);
        assert_eq!(match_windows_langid(0x0416), Lang::PtBr);
        assert_eq!(match_windows_langid(0x0419), Lang::RuRu);
        assert_eq!(match_windows_langid(0x0410), Lang::ItIt);
        // Unsupported OS languages (e.g. Arabic 0x0401) default to English
        assert_eq!(match_windows_langid(0x0401), Lang::EnUs);

        assert_eq!(resolve_lang("en-US"), Lang::EnUs);
        assert_eq!(resolve_lang("zh-CN"), Lang::ZhCn);
        assert_eq!(resolve_lang("zh-TW"), Lang::ZhTw);
        assert_eq!(resolve_lang("ja-JP"), Lang::JaJp);
        assert_eq!(resolve_lang("fr-FR"), Lang::FrFr);

        let prev = current();
        set_language(Lang::EnUs);
        assert_eq!(tr("桌面助手", "Desktop Assistant"), "Desktop Assistant");
        assert_eq!(t("常规"), "General");
        assert_eq!(t("资源监控"), "Monitor");
        assert_eq!(t("处理器"), "CPU");
        assert!(!en_dict().is_empty());
        assert!(effective_week_starts_sunday("auto"));
        assert!(!effective_show_holiday(true, "auto"));
        assert!(effective_show_holiday(true, "cn"));

        set_language(Lang::DeDe);
        assert!(!effective_week_starts_sunday("auto"));
        assert!(!effective_show_holiday(true, "auto"));
        assert_eq!(format_temp_num(25, "F"), 77);

        set_language(Lang::ZhCn);
        assert_eq!(tr("桌面助手", "Desktop Assistant"), "桌面助手");
        assert_eq!(t("常规"), "常规");
        assert!(!effective_week_starts_sunday("auto"));
        assert!(effective_show_holiday(true, "auto"));

        // Verify all 9 newly added Tier-1 dictionaries load cleanly and translate core keys
        for &lang in ALL_LANGS {
            if matches!(lang, Lang::ZhCn | Lang::EnUs) {
                continue;
            }
            set_language(lang);
            let d = lang_dict(lang).expect("dictionary loaded");
            assert!(d.len() >= 1200, "dict {:?} too small: {}", lang, d.len());
            assert_ne!(t("保存"), "");
            assert_ne!(t("常规"), "");
        }
        set_language(prev);
    }
}
