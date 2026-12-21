use anyhow::{anyhow, Context, Result};
use do_core::i18n::tr;

/// Result of a free translation call.
#[derive(Debug, Clone)]
pub struct TranslateResult {
    pub translated: String,
    pub source_lang: String,
    pub target_lang: String,
    pub engine: String,
}

/// Determine `(source_lang, target_lang)` pair for the given text and configured mode.
/// Modes:
/// - `"zh2en"`: Chinese -> English
/// - `"en2zh"`: English -> Chinese
/// - `"auto"` (default): Auto-detect whether text is primarily Chinese or English/other.
pub fn resolve_direction(text: &str, mode: &str) -> (&'static str, &'static str) {
    match mode {
        "zh2en" => ("zh-CN", "en"),
        "en2zh" => ("en", "zh-CN"),
        _ => {
            let mut cjk = 0usize;
            let mut latin = 0usize;
            for ch in text.chars() {
                if ('\u{4E00}'..='\u{9FFF}').contains(&ch)
                    || ('\u{3400}'..='\u{4DBF}').contains(&ch)
                    || ('\u{F900}'..='\u{FAFF}').contains(&ch)
                {
                    cjk += 1;
                } else if ch.is_ascii_alphabetic() {
                    latin += 1;
                }
            }
            if cjk > 0 && (latin == 0 || cjk * 3 >= latin) {
                ("zh-CN", "en")
            } else {
                ("en", "zh-CN")
            }
        }
    }
}

/// Human-readable bilingual label for a translation direction pair.
pub fn direction_label(sl: &str, tl: &str) -> String {
    match (sl, tl) {
        ("zh-CN", "en") => tr("中文 → 英文", "Chinese → English").to_string(),
        ("en", "zh-CN") => tr("英文 → 中文", "English → Chinese").to_string(),
        _ => format!("{sl} → {tl}"),
    }
}

/// Translate text using free, no-API-key endpoints:
/// 1) Google Translate GTX endpoint (fast, high quality).
/// 2) Automatic fallback to MyMemory free API (directly reachable without proxy in China).
pub fn translate_text(text: &str, mode: &str) -> Result<TranslateResult> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Ok(TranslateResult {
            translated: String::new(),
            source_lang: "auto".to_string(),
            target_lang: "auto".to_string(),
            engine: String::new(),
        });
    }

    let (sl, tl) = resolve_direction(trimmed, mode);

    match translate_via_google(trimmed, sl, tl) {
        Ok(out) if !out.trim().is_empty() => Ok(TranslateResult {
            translated: out,
            source_lang: sl.to_string(),
            target_lang: tl.to_string(),
            engine: "Google".to_string(),
        }),
        google_res => {
            let google_err = google_res
                .err()
                .map(|e| e.to_string())
                .unwrap_or_else(|| "empty response".to_string());
            match translate_via_mymemory(trimmed, sl, tl) {
                Ok(out) if !out.trim().is_empty() => Ok(TranslateResult {
                    translated: out,
                    source_lang: sl.to_string(),
                    target_lang: tl.to_string(),
                    engine: "MyMemory".to_string(),
                }),
                mm_res => {
                    let mm_err = mm_res
                        .err()
                        .map(|e| e.to_string())
                        .unwrap_or_else(|| "empty response".to_string());
                    Err(anyhow!(
                        "{} (Google: {}; MyMemory: {})",
                        tr(
                            "翻译服务暂时不可用，请检查网络连接后重试",
                            "Translation service is temporarily unavailable; please check your network and retry"
                        ),
                        google_err,
                        mm_err
                    ))
                }
            }
        }
    }
}

fn build_agent(timeout_secs: u64) -> ureq::Agent {
    crate::net::build_agent(4, timeout_secs)
}

fn url_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 2);
    for b in s.as_bytes() {
        match *b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*b as char);
            }
            _ => {
                out.push('%');
                let hi = b >> 4;
                let lo = b & 0x0F;
                out.push(HEX[hi as usize] as char);
                out.push(HEX[lo as usize] as char);
            }
        }
    }
    out
}

const HEX: &[u8; 16] = b"0123456789ABCDEF";

/// Split long text into UTF-8 safe chunks no larger than `max_chars` characters,
/// preferring line breaks, sentence boundaries, or spaces.
fn split_chunks(text: &str, max_chars: usize) -> Vec<String> {
    if text.chars().count() <= max_chars {
        return vec![text.to_string()];
    }
    let mut chunks = Vec::new();
    let mut current = String::new();
    let mut current_len = 0usize;

    for line in text.split_inclusive('\n') {
        let line_len = line.chars().count();
        if current_len + line_len <= max_chars {
            current.push_str(line);
            current_len += line_len;
            continue;
        }
        if !current.is_empty() {
            chunks.push(std::mem::take(&mut current));
            current_len = 0;
        }
        if line_len <= max_chars {
            current.push_str(line);
            current_len = line_len;
        } else {
            // Break overly long single line cleanly by char count
            let mut buf = String::new();
            let mut buf_len = 0usize;
            for ch in line.chars() {
                buf.push(ch);
                buf_len += 1;
                let is_boundary = matches!(
                    ch,
                    '.' | '!' | '?' | ';' | '。' | '！' | '？' | '；' | ' '
                );
                if buf_len >= max_chars || (buf_len >= max_chars * 3 / 4 && is_boundary) {
                    chunks.push(std::mem::take(&mut buf));
                    buf_len = 0;
                }
            }
            if !buf.is_empty() {
                current = buf;
                current_len = buf_len;
            }
        }
    }
    if !current.is_empty() {
        chunks.push(current);
    }
    chunks
}

fn translate_via_google(text: &str, sl: &str, tl: &str) -> Result<String> {
    let agent = build_agent(6);
    let chunks = split_chunks(text, 1200);
    let mut out = String::new();
    for chunk in chunks {
        let url = format!(
            "https://translate.googleapis.com/translate_a/single?client=gtx&sl={}&tl={}&dt=t&q={}",
            sl,
            tl,
            url_encode(&chunk)
        );
        let resp = agent
            .get(&url)
            .set(
                "User-Agent",
                "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36",
            )
            .call()
            .context("google request failed")?;
        let body = resp.into_string().context("google body read failed")?;
        let piece = parse_google_gtx(&body)?;
        out.push_str(&piece);
    }
    Ok(out)
}

fn parse_google_gtx(body: &str) -> Result<String> {
    let val: serde_json::Value = serde_json::from_str(body).context("google json parse failed")?;
    let outer = val
        .as_array()
        .and_then(|a| a.first())
        .and_then(|v| v.as_array())
        .ok_or_else(|| anyhow!("unexpected google response layout"))?;
    let mut out = String::new();
    for seg in outer {
        if let Some(s) = seg.as_array().and_then(|a| a.first()).and_then(|v| v.as_str()) {
            out.push_str(s);
        }
    }
    Ok(out)
}

fn translate_via_mymemory(text: &str, sl: &str, tl: &str) -> Result<String> {
    let agent = build_agent(8);
    let chunks = split_chunks(text, 420);
    let mut out = String::new();
    for (idx, chunk) in chunks.iter().enumerate() {
        let trimmed = chunk.trim();
        if trimmed.is_empty() {
            if idx > 0 {
                out.push('\n');
            }
            continue;
        }
        let url = format!(
            "https://api.mymemory.translated.net/get?q={}&langpair={}%7C{}",
            url_encode(trimmed),
            sl,
            tl
        );
        let resp = agent
            .get(&url)
            .set(
                "User-Agent",
                "Mozilla/5.0 (Windows NT 10.0; Win64; x64) DesktopAssistant/2.4",
            )
            .call()
            .context("mymemory request failed")?;
        let body = resp.into_string().context("mymemory body read failed")?;
        let piece = parse_mymemory(&body)?;
        if !out.is_empty() && !out.ends_with('\n') && !out.ends_with(' ') {
            out.push('\n');
        }
        out.push_str(&piece);
    }
    Ok(out)
}

fn parse_mymemory(body: &str) -> Result<String> {
    let val: serde_json::Value =
        serde_json::from_str(body).context("mymemory json parse failed")?;
    if let Some(status) = val.get("responseStatus").and_then(|v| v.as_i64()) {
        if status != 200 {
            let details = val
                .get("responseDetails")
                .and_then(|v| v.as_str())
                .unwrap_or("api error");
            return Err(anyhow!("mymemory status {}: {}", status, details));
        }
    }
    let translated = val
        .get("responseData")
        .and_then(|d| d.get("translatedText"))
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow!("missing translatedText"))?;
    Ok(translated.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_resolve_direction_modes() {
        assert_eq!(resolve_direction("你好世界", "auto"), ("zh-CN", "en"));
        assert_eq!(resolve_direction("Hello world", "auto"), ("en", "zh-CN"));
        assert_eq!(resolve_direction("在 Rust 中写代码", "auto"), ("zh-CN", "en"));
        assert_eq!(
            resolve_direction("This is a long English paragraph with 一词", "auto"),
            ("en", "zh-CN")
        );
        assert_eq!(resolve_direction("Hello world", "zh2en"), ("zh-CN", "en"));
        assert_eq!(resolve_direction("你好世界", "en2zh"), ("en", "zh-CN"));
    }

    #[test]
    fn test_parse_google_gtx_response() {
        let sample = r#"[[["Hello World","你好世界",null,null,10],["\nSecond line","\n第二行",null,null,10]],null,"zh-CN"]"#;
        let out = parse_google_gtx(sample).unwrap();
        assert_eq!(out, "Hello World\nSecond line");
    }

    #[test]
    fn test_parse_mymemory_response() {
        let sample = r#"{"responseData":{"translatedText":"Hello world","match":1},"responseStatus":200}"#;
        let out = parse_mymemory(sample).unwrap();
        assert_eq!(out, "Hello world");
    }

    #[test]
    fn test_split_chunks_utf8_safe() {
        let long = "这是一段很长的中文测试文本。".repeat(40);
        let chunks = split_chunks(&long, 100);
        assert!(chunks.len() > 1);
        for c in &chunks {
            assert!(c.chars().count() <= 100);
        }
        assert_eq!(chunks.concat(), long);
    }
}
