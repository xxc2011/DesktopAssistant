use crate::city_table;
use chrono::{Datelike, Duration, Local, NaiveDate};
use once_cell::sync::Lazy;
use parking_lot::Mutex;
use regex::Regex;
use std::collections::HashMap;
use std::io::Read;
use std::time::{Duration as StdDuration, Instant};

#[derive(Debug, Clone, Default)]
pub struct DayForecast {
    pub date: String,
    pub weather: String,
    pub temp_hi: Option<i32>,
    pub temp_lo: Option<i32>,
    pub wind: String,
}

#[derive(Debug, Clone, Default)]
pub struct CurrentWeather {
    pub city: String,
    pub temp: String,
    pub weather: String,
    pub wind: String,
    pub wind_level: String,
    pub humidity: String,
    pub aqi: String,
}

#[derive(Debug, Clone)]
pub struct WeatherReport {
    pub city: String,
    pub city_code: String,
    pub days: Vec<DayForecast>,
    pub current: Option<CurrentWeather>,
    pub updated_at: String,
    pub error: String,
    pub fetched_at: Instant,
    pub ok: bool,
}

struct WeatherCache {
    ttl: StdDuration,
    entries: HashMap<String, WeatherReport>,
}

static CACHE: Lazy<Mutex<WeatherCache>> = Lazy::new(|| {
    Mutex::new(WeatherCache {
        ttl: StdDuration::from_secs(3 * 3600),
        entries: HashMap::new(),
    })
});

pub fn set_ttl_hours(hours: f64) {
    let clamped = hours.max(0.05);
    CACHE.lock().ttl = StdDuration::from_secs_f64(clamped * 3600.0);
}

pub fn get_cached(city_code: &str) -> Option<WeatherReport> {
    let c = CACHE.lock();
    c.entries.get(city_code).cloned()
}

pub fn search_cities(query: &str) -> Vec<(&'static str, &'static str, &'static str)> {
    city_table::search_cities(query)
}

/// Percent-encode a UTF-8 string for URL query parameters.
fn url_encode_utf8(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 3);
    for b in s.as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*b as char);
            }
            b' ' => out.push_str("%20"),
            _ => out.push_str(&format!("%{:02X}", b)),
        }
    }
    out
}

/// Searches both the offline 287 prefecture-city table and Open-Meteo's online geocoding API
/// so users can select any Chinese county/district (县/区/县级市) or international town.
/// Returns `(code, display_name, region_subtitle)` where online entries use `"geo:lat,lon"`.
pub fn search_locations(query: &str) -> Vec<(String, String, String)> {
    let q = query.trim();
    let mut out: Vec<(String, String, String)> = Vec::new();
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();

    if !q.is_empty() {
        let lang = if do_core::i18n::is_en() { "en" } else { "zh" };
        let url = format!(
            "https://geocoding-api.open-meteo.com/v1/search?name={}&language={}&count=10",
            url_encode_utf8(q),
            lang
        );
        let agent = crate::net::build_agent(4, 6);
        if let Ok(resp) = agent.get(&url).call() {
            if let Ok(body) = resp.into_string() {
                if let Ok(v) = serde_json::from_str::<serde_json::Value>(&body) {
                    if let Some(arr) = v.get("results").and_then(|r| r.as_array()) {
                        for item in arr {
                            let name = item.get("name").and_then(|s| s.as_str()).unwrap_or("").trim();
                            let lat = item.get("latitude").and_then(|n| n.as_f64());
                            let lon = item.get("longitude").and_then(|n| n.as_f64());
                            if name.is_empty() || lat.is_none() || lon.is_none() {
                                continue;
                            }
                            let code = format!("geo:{:.4},{:.4}", lat.unwrap(), lon.unwrap());
                            let admin1 = item.get("admin1").and_then(|s| s.as_str()).unwrap_or("");
                            let admin2 = item.get("admin2").and_then(|s| s.as_str()).unwrap_or("");
                            let country = item.get("country").and_then(|s| s.as_str()).unwrap_or("");
                            let mut parts: Vec<&str> = Vec::new();
                            if !admin1.is_empty() && admin1 != name {
                                parts.push(admin1);
                            }
                            if !admin2.is_empty() && admin2 != name && admin2 != admin1 {
                                parts.push(admin2);
                            }
                            if parts.is_empty() && !country.is_empty() {
                                parts.push(country);
                            }
                            let region = if parts.is_empty() {
                                country.to_string()
                            } else {
                                parts.join(" · ")
                            };
                            let dedup_key = format!("{}|{}", name, region);
                            if seen.insert(dedup_key) {
                                out.push((code, name.to_string(), region));
                            }
                        }
                    }
                }
            }
        }
    }

    // Merge offline prefecture-level cities (fast & works offline)
    for (code, city, prov) in city_table::search_cities(q) {
        let key = format!("{}|{}", city, prov);
        if seen.insert(key) {
            out.push((code.to_string(), city.to_string(), prov.to_string()));
        }
    }
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GeoLocation {
    pub city_code: String,
    pub city: String,
    pub region: String,
}

fn match_cn_city_code(raw_city: &str) -> Option<(&'static str, &'static str, &'static str)> {
    let cleaned = raw_city
        .trim()
        .trim_end_matches('市')
        .trim_end_matches('区')
        .trim_end_matches('县')
        .trim();
    if cleaned.is_empty() {
        return None;
    }
    city_table::CITY_TABLE
        .iter()
        .find(|(_, c, _)| *c == cleaned)
        .copied()
}

fn geo_from_ip_fields(
    city: &str,
    region: &str,
    country: &str,
    country_code: &str,
    lat: f64,
    lon: f64,
) -> Option<GeoLocation> {
    let city_t = city.trim();
    if city_t.is_empty() || !lat.is_finite() || !lon.is_finite() {
        return None;
    }
    if country_code.eq_ignore_ascii_case("CN") {
        if let Some((code, norm_city, prov)) = match_cn_city_code(city_t) {
            return Some(GeoLocation {
                city_code: code.to_string(),
                city: norm_city.to_string(),
                region: prov.to_string(),
            });
        }
    }
    let reg = if !region.trim().is_empty() {
        region.trim().to_string()
    } else {
        country.trim().to_string()
    };
    Some(GeoLocation {
        city_code: format!("geo:{:.4},{:.4}", lat, lon),
        city: city_t.to_string(),
        region: reg,
    })
}

pub fn parse_weather_cn_ip_js(js: &str) -> Option<GeoLocation> {
    let id_re = Regex::new(r#"var\s+id\s*=\s*"(\d{9,})""#).ok()?;
    let addr_re = Regex::new(r#"var\s+addr\s*=\s*"([^"]*)""#).ok()?;
    let code = id_re.captures(js)?.get(1)?.as_str().trim().to_string();
    if code.is_empty() || !code.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let addr = addr_re
        .captures(js)
        .and_then(|c| c.get(1))
        .map(|m| m.as_str().trim())
        .unwrap_or("");
    let parts: Vec<&str> = addr
        .split(',')
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .collect();
    let (city, region) = match parts.as_slice() {
        [prov, city, dist, ..] => {
            let disp = if let Some((norm, _)) = city_table::find_by_code(&code) {
                norm.to_string()
            } else if *dist == *city {
                (*city).to_string()
            } else {
                format!("{}·{}", city, dist)
            };
            (disp, (*prov).to_string())
        }
        [prov, city] => ((*city).to_string(), (*prov).to_string()),
        [only] => ((*only).to_string(), String::new()),
        [] => {
            let (norm, prov) = city_table::find_by_code(&code)?;
            (norm.to_string(), prov.to_string())
        }
    };
    if city.is_empty() {
        return None;
    }
    Some(GeoLocation {
        city_code: code,
        city,
        region,
    })
}

pub fn parse_ip_api_json(body: &str) -> Option<GeoLocation> {
    let v: serde_json::Value = serde_json::from_str(body).ok()?;
    if v.get("status").and_then(|s| s.as_str()) != Some("success") {
        return None;
    }
    let city = v.get("city").and_then(|s| s.as_str()).unwrap_or("");
    let region = v.get("regionName").and_then(|s| s.as_str()).unwrap_or("");
    let country = v.get("country").and_then(|s| s.as_str()).unwrap_or("");
    let country_code = v.get("countryCode").and_then(|s| s.as_str()).unwrap_or("");
    let lat = v.get("lat").and_then(|n| n.as_f64())?;
    let lon = v.get("lon").and_then(|n| n.as_f64())?;
    geo_from_ip_fields(city, region, country, country_code, lat, lon)
}

fn parse_ipwho_json(body: &str) -> Option<GeoLocation> {
    let v: serde_json::Value = serde_json::from_str(body).ok()?;
    if v.get("success").and_then(|b| b.as_bool()) != Some(true) {
        return None;
    }
    let city = v.get("city").and_then(|s| s.as_str()).unwrap_or("");
    let region = v.get("region").and_then(|s| s.as_str()).unwrap_or("");
    let country = v.get("country").and_then(|s| s.as_str()).unwrap_or("");
    let country_code = v.get("country_code").and_then(|s| s.as_str()).unwrap_or("");
    let lat = v.get("latitude").and_then(|n| n.as_f64())?;
    let lon = v.get("longitude").and_then(|n| n.as_f64())?;
    geo_from_ip_fields(city, region, country, country_code, lat, lon)
}

/// Detects the user's current city automatically using 3 free, key-less IP geolocation
/// endpoints (preferring `weather.com.cn` inside China, then `ip-api.com`, then `ipwho.is`).
pub fn auto_detect_location() -> Option<GeoLocation> {
    // Source 1: weather.com.cn IP endpoint (returns native 9-digit CMA code in mainland China)
    if let Ok(js) = http_get_text_with_timeout("http://wgeo.weather.com.cn/ip/", true, 4, 6) {
        if let Some(loc) = parse_weather_cn_ip_js(&js) {
            return Some(loc);
        }
    }
    // Source 2: ip-api.com (global + zh-CN/en labels + coordinates)
    let lang = if do_core::i18n::is_en() { "en" } else { "zh-CN" };
    let ip_api_url = format!(
        "http://ip-api.com/json/?lang={}&fields=status,country,countryCode,regionName,city,lat,lon",
        lang
    );
    if let Ok(body) = http_get_text_with_timeout(&ip_api_url, false, 4, 6) {
        if let Some(loc) = parse_ip_api_json(&body) {
            return Some(loc);
        }
    }
    // Source 3: ipwho.is (HTTPS fallback)
    if let Ok(body) = http_get_text_with_timeout("https://ipwho.is/", false, 4, 6) {
        if let Some(loc) = parse_ipwho_json(&body) {
            return Some(loc);
        }
    }
    None
}

pub fn fetch(city_code: &str, city_fallback: &str, force: bool) -> WeatherReport {
    let default_pair = do_core::i18n::default_city_for_lang(do_core::i18n::detect_system_lang());
    let code = if city_code.trim().is_empty() {
        default_pair.0
    } else {
        city_code.trim()
    };

    if !force {
        let c = CACHE.lock();
        if let Some(rep) = c.entries.get(code) {
            if rep.ok && rep.fetched_at.elapsed() < c.ttl {
                return rep.clone();
            }
        }
    }

    if let Some(coords) = code.strip_prefix("geo:") {
        let rep = fetch_open_meteo(code, coords, city_fallback);
        if rep.ok {
            CACHE.lock().entries.insert(code.to_string(), rep.clone());
        }
        return rep;
    }

    let city_name = city_table::find_by_code(code)
        .map(|(c, _)| c.to_string())
        .unwrap_or_else(|| {
            if city_fallback.is_empty() {
                "深圳".to_string()
            } else {
                city_fallback.to_string()
            }
        });

    let mut days = Vec::new();
    let mut current = None;
    let mut errors = Vec::new();

    let url_7d = format!("http://www.weather.com.cn/weather/{}.shtml", code);
    match http_get_text(&url_7d, false) {
        Ok(html) => {
            days = parse_7d_html(&html);
        }
        Err(e) => errors.push(format!("7日预报失败: {}", e)),
    }
    if days.is_empty() {
        if let Ok(html) = http_get_text(&url_7d, false) {
            days = parse_7d_html(&html);
        }
    }

    let url_sk = format!("http://d1.weather.com.cn/sk_2d/{}.html", code);
    match http_get_text(&url_sk, true) {
        Ok(js) => {
            current = parse_current_js(&js);
        }
        Err(e) => errors.push(format!("实况失败: {}", e)),
    }

    // Fallback to Open-Meteo 7-day forecast if weather.com.cn 7d HTML was empty/unreachable
    if days.is_empty() {
        let q_name = current
            .as_ref()
            .filter(|c| !c.city.is_empty())
            .map(|c| c.city.clone())
            .unwrap_or_else(|| city_name.clone());
        let results = search_locations(&q_name);
        if let Some((geo_code, _, _)) = results.into_iter().find(|(c, _, _)| c.starts_with("geo:")) {
            if let Some(coords) = geo_code.strip_prefix("geo:") {
                let om = fetch_open_meteo(code, coords, &q_name);
                if !om.days.is_empty() {
                    days = om.days;
                }
                if current.is_none() {
                    current = om.current;
                }
            }
        }
    }

    let ok = !days.is_empty() || current.is_some();
    let rep = WeatherReport {
        city: current
            .as_ref()
            .filter(|c| !c.city.is_empty())
            .map(|c| c.city.clone())
            .unwrap_or(city_name),
        city_code: code.to_string(),
        days,
        current,
        updated_at: Local::now().format("%H:%M").to_string(),
        error: if ok { String::new() } else { errors.join("; ") },
        fetched_at: Instant::now(),
        ok,
    };

    // Only long-cache when 7-day forecast data is present so a transient 7d failure recovers quickly
    if rep.ok && !rep.days.is_empty() {
        CACHE.lock().entries.insert(code.to_string(), rep.clone());
    }
    rep
}

fn wmo_code_to_desc(code: i64) -> String {
    let (zh, en) = match code {
        0 => ("晴", "Clear"),
        1 => ("晴间多云", "Mostly Clear"),
        2 => ("多云", "Partly Cloudy"),
        3 => ("阴", "Overcast"),
        45 | 48 => ("雾", "Fog"),
        51 | 53 | 55 => ("毛毛雨", "Drizzle"),
        56 | 57 => ("冻雨", "Freezing Drizzle"),
        61 => ("小雨", "Light Rain"),
        63 => ("中雨", "Moderate Rain"),
        65 => ("大雨", "Heavy Rain"),
        66 | 67 => ("冻雨", "Freezing Rain"),
        71 => ("小雪", "Light Snow"),
        73 => ("中雪", "Moderate Snow"),
        75 => ("大雪", "Heavy Snow"),
        77 => ("雪粒", "Snow Grains"),
        80 => ("阵雨", "Rain Showers"),
        81 | 82 => ("强阵雨", "Heavy Showers"),
        85 | 86 => ("阵雪", "Snow Showers"),
        95 => ("雷阵雨", "Thunderstorm"),
        96 | 99 => ("雷阵雨伴冰雹", "Thunderstorm w/ Hail"),
        _ => ("多云", "Cloudy"),
    };
    do_core::i18n::tr(zh, en).to_string()
}

fn wind_deg_to_dir(deg: f64) -> &'static str {
    let dirs_zh = ["北风", "东北风", "东风", "东南风", "南风", "西南风", "西风", "西北风"];
    let dirs_en = ["N", "NE", "E", "SE", "S", "SW", "W", "NW"];
    let idx = (((deg % 360.0 + 360.0) % 360.0 + 22.5) / 45.0) as usize % 8;
    if do_core::i18n::is_en() {
        dirs_en[idx]
    } else {
        dirs_zh[idx]
    }
}

fn wind_kmh_to_level(kmh: f64) -> String {
    let lvl = match kmh {
        v if v < 1.0 => 0,
        v if v < 6.0 => 1,
        v if v < 12.0 => 2,
        v if v < 20.0 => 3,
        v if v < 29.0 => 4,
        v if v < 39.0 => 5,
        v if v < 50.0 => 6,
        v if v < 62.0 => 7,
        v if v < 75.0 => 8,
        _ => 9,
    };
    if do_core::i18n::is_en() {
        format!("Bft {}", lvl)
    } else {
        format!("{}级", lvl)
    }
}

fn fetch_open_meteo(full_code: &str, coords: &str, city_fallback: &str) -> WeatherReport {
    let city = if city_fallback.trim().is_empty() {
        full_code.to_string()
    } else {
        city_fallback.trim().to_string()
    };
    let mut parts = coords.split(',');
    let (Some(lat_s), Some(lon_s)) = (parts.next(), parts.next()) else {
        return WeatherReport {
            city,
            city_code: full_code.to_string(),
            days: Vec::new(),
            current: None,
            updated_at: Local::now().format("%H:%M").to_string(),
            error: "Invalid geo coordinates".to_string(),
            fetched_at: Instant::now(),
            ok: false,
        };
    };
    let url = format!(
        "https://api.open-meteo.com/v1/forecast?latitude={}&longitude={}&current=temperature_2m,relative_humidity_2m,weather_code,wind_speed_10m,wind_direction_10m&daily=weather_code,temperature_2m_max,temperature_2m_min&timezone=auto&forecast_days=7",
        lat_s.trim(),
        lon_s.trim()
    );
    let agent = crate::net::build_agent(6, 12);
    let body = match agent
        .get(&url)
        .call()
        .map_err(|e| e.to_string())
        .and_then(|r| r.into_string().map_err(|e| e.to_string()))
    {
        Ok(s) => s,
        Err(e) => {
            return WeatherReport {
                city,
                city_code: full_code.to_string(),
                days: Vec::new(),
                current: None,
                updated_at: Local::now().format("%H:%M").to_string(),
                error: format!("Open-Meteo failed: {}", e),
                fetched_at: Instant::now(),
                ok: false,
            };
        }
    };
    let Ok(v) = serde_json::from_str::<serde_json::Value>(&body) else {
        return WeatherReport {
            city,
            city_code: full_code.to_string(),
            days: Vec::new(),
            current: None,
            updated_at: Local::now().format("%H:%M").to_string(),
            error: "Invalid weather JSON".to_string(),
            fetched_at: Instant::now(),
            ok: false,
        };
    };

    let current = v.get("current").map(|c| {
        let temp = c
            .get("temperature_2m")
            .and_then(|n| n.as_f64())
            .map(|t| format!("{:.0}", t.round()))
            .unwrap_or_default();
        let wcode = c.get("weather_code").and_then(|n| n.as_i64()).unwrap_or(0);
        let rh = c
            .get("relative_humidity_2m")
            .and_then(|n| n.as_f64())
            .map(|h| format!("{:.0}%", h))
            .unwrap_or_default();
        let wspd = c.get("wind_speed_10m").and_then(|n| n.as_f64()).unwrap_or(0.0);
        let wdir = c.get("wind_direction_10m").and_then(|n| n.as_f64()).unwrap_or(0.0);
        CurrentWeather {
            city: city.clone(),
            temp,
            weather: wmo_code_to_desc(wcode),
            wind: wind_deg_to_dir(wdir).to_string(),
            wind_level: wind_kmh_to_level(wspd),
            humidity: rh,
            aqi: String::new(),
        }
    });

    let mut days = Vec::new();
    if let Some(daily) = v.get("daily") {
        let times = daily.get("time").and_then(|a| a.as_array());
        let codes = daily.get("weather_code").and_then(|a| a.as_array());
        let tmax = daily.get("temperature_2m_max").and_then(|a| a.as_array());
        let tmin = daily.get("temperature_2m_min").and_then(|a| a.as_array());
        if let Some(times) = times {
            for (i, dval) in times.iter().enumerate() {
                let date = dval.as_str().unwrap_or("").to_string();
                let wc = codes.and_then(|a| a.get(i)).and_then(|n| n.as_i64()).unwrap_or(0);
                let hi = tmax.and_then(|a| a.get(i)).and_then(|n| n.as_f64()).map(|x| x.round() as i32);
                let lo = tmin.and_then(|a| a.get(i)).and_then(|n| n.as_f64()).map(|x| x.round() as i32);
                days.push(DayForecast {
                    date,
                    weather: wmo_code_to_desc(wc),
                    temp_hi: hi,
                    temp_lo: lo,
                    wind: String::new(),
                });
            }
        }
    }

    let ok = !days.is_empty() || current.is_some();
    WeatherReport {
        city,
        city_code: full_code.to_string(),
        days,
        current,
        updated_at: Local::now().format("%H:%M").to_string(),
        error: if ok { String::new() } else { "No forecast data".to_string() },
        fetched_at: Instant::now(),
        ok,
    }
}

fn http_get_text(url: &str, with_referer: bool) -> anyhow::Result<String> {
    http_get_text_with_timeout(url, with_referer, 6, 14)
}

fn http_get_text_with_timeout(
    url: &str,
    with_referer: bool,
    connect_secs: u64,
    total_secs: u64,
) -> anyhow::Result<String> {
    let agent = crate::net::build_agent(connect_secs, total_secs);
    let mut req = agent
        .get(url)
        .set("User-Agent", "Mozilla/5.0 (Windows NT; Windows NT 10.0; zh-CN) WindowsPowerShell/5.1");
    if with_referer {
        req = req.set("Referer", "http://www.weather.com.cn/");
    }
    let resp = req.call()?;
    let mut bytes = Vec::new();
    resp.into_reader().take(2 * 1024 * 1024).read_to_end(&mut bytes)?;
    if let Ok(s) = std::str::from_utf8(&bytes) {
        return Ok(s.to_string());
    }
    let (cow, _, had_err) = encoding_rs::GBK.decode(&bytes);
    if !had_err {
        return Ok(cow.into_owned());
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

fn parse_7d_html(html: &str) -> Vec<DayForecast> {
    let slice = if let Some(idx) = html.find("t clearfix") {
        let rest = &html[idx..];
        let end = rest.char_indices().nth(20_000).map(|(i, _)| i).unwrap_or(rest.len());
        &rest[..end]
    } else {
        html
    };

    let li_re = Regex::new(r#"(?s)<li class="sky skyid lv\d(?: on)?">(.*?)</li>"#).unwrap();
    let h1_re = Regex::new(r#"<h1>(.*?)</h1>"#).unwrap();
    let day_num_re = Regex::new(r#"(\d{1,2})日"#).unwrap();
    let wea_re = Regex::new(r#"<p[^>]*title="([^"]*)"[^>]*class="wea""#).unwrap();
    let wea_re2 = Regex::new(r#"<p[^>]*class="wea"[^>]*title="([^"]*)""#).unwrap();
    let hi_re = Regex::new(r#"<span>(-?\d+)℃?</span>"#).unwrap();
    let lo_re = Regex::new(r#"<i>(-?\d+)℃?</i>"#).unwrap();
    let wind_re = Regex::new(r#"<span[^>]*title="([^"]*)""#).unwrap();
    let wind_lvl_re = Regex::new(r#"<i>([^<]*级)</i>"#).unwrap();

    let today = Local::now().date_naive();
    let mut out: Vec<(NaiveDate, DayForecast)> = Vec::new();

    for cap in li_re.captures_iter(slice) {
        let block = &cap[1];
        let Some(h1) = h1_re.captures(block).map(|c| c[1].to_string()) else {
            continue;
        };
        let Some(day_num) = day_num_re
            .captures(&h1)
            .and_then(|c| c[1].parse::<u32>().ok())
        else {
            continue;
        };
        // Resolve day_num in [today - 1 .. today + 8]
        let mut resolved = None;
        for delta in -1..=8 {
            let cand = today + Duration::days(delta);
            if cand.day() == day_num {
                resolved = Some(cand);
                break;
            }
        }
        let Some(dt) = resolved else {
            continue;
        };
        if dt < today {
            continue;
        }
        let weather = wea_re
            .captures(block)
            .or_else(|| wea_re2.captures(block))
            .map(|c| c[1].trim().to_string())
            .unwrap_or_default();
        let temp_hi = hi_re.captures(block).and_then(|c| c[1].parse::<i32>().ok());
        let temp_lo = lo_re.captures(block).and_then(|c| c[1].parse::<i32>().ok());
        let wind_dir = wind_re
            .captures(block)
            .map(|c| c[1].trim().to_string())
            .unwrap_or_default();
        let wind_lvl = wind_lvl_re
            .captures(block)
            .map(|c| c[1].trim().to_string())
            .unwrap_or_default();
        let wind = format!("{}{}", wind_dir, wind_lvl);

        out.push((
            dt,
            DayForecast {
                date: dt.format("%Y-%m-%d").to_string(),
                weather,
                temp_hi,
                temp_lo,
                wind,
            },
        ));
    }

    out.sort_by_key(|(d, _)| *d);
    out.into_iter().take(7).map(|(_, f)| f).collect()
}

fn parse_current_js(js: &str) -> Option<CurrentWeather> {
    let re = Regex::new(r#"(?s)var\s+dataSK\s*=\s*(\{.*?\})\s*(?:;|$)"#).ok()?;
    let caps = re.captures(js)?;
    let val: serde_json::Value = serde_json::from_str(&caps[1]).ok()?;
    let get_str = |k: &str| {
        val.get(k)
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string()
    };
    Some(CurrentWeather {
        city: get_str("cityname"),
        temp: get_str("temp"),
        weather: get_str("weather"),
        wind: get_str("WD"),
        wind_level: get_str("WS"),
        humidity: get_str("SD"),
        aqi: get_str("aqi"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_weather_cn_ip_js_parses_district_and_city() {
        let district_js = r#"var ip="14.154.125.231";var id="101280602";var addr="广东,深圳,罗湖";"#;
        let loc = parse_weather_cn_ip_js(district_js).unwrap();
        assert_eq!(loc.city_code, "101280602");
        assert_eq!(loc.city, "深圳·罗湖");
        assert_eq!(loc.region, "广东");

        let city_js = r#"var ip="1.2.3.4";var id="101010100";var addr="北京,北京";"#;
        let loc2 = parse_weather_cn_ip_js(city_js).unwrap();
        assert_eq!(loc2.city_code, "101010100");
        assert_eq!(loc2.city, "北京");
        assert_eq!(loc2.region, "北京");
    }

    #[test]
    fn parse_ip_api_json_matches_cn_table_and_overseas_geo() {
        let cn = r#"{"status":"success","country":"中国","countryCode":"CN","regionName":"广东","city":"深圳市","lat":22.5455,"lon":114.0683}"#;
        let loc_cn = parse_ip_api_json(cn).unwrap();
        assert_eq!(loc_cn.city_code, "101280601");
        assert_eq!(loc_cn.city, "深圳");
        assert_eq!(loc_cn.region, "广东");

        let overseas = r#"{"status":"success","country":"Japan","countryCode":"JP","regionName":"Tokyo","city":"Tokyo","lat":35.6762,"lon":139.6503}"#;
        let loc_jp = parse_ip_api_json(overseas).unwrap();
        assert_eq!(loc_jp.city_code, "geo:35.6762,139.6503");
        assert_eq!(loc_jp.city, "Tokyo");
        assert_eq!(loc_jp.region, "Tokyo");
    }

    #[test]
    #[ignore]
    fn probe_live_shenzhen_weather() {
        let rep = fetch("101280601", "深圳", true);
        println!(
            "ok={} city={} err={} days_len={} cur={:?}",
            rep.ok,
            rep.city,
            rep.error,
            rep.days.len(),
            rep.current.as_ref().map(|c| (&c.temp, &c.weather))
        );
        assert!(!rep.days.is_empty());
        assert!(rep.current.is_some());
    }
}
