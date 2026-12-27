use once_cell::sync::Lazy;
use parking_lot::Mutex;
use std::collections::HashMap;
use windows::core::PCWSTR;
use windows::Win32::Foundation::LPARAM;
use windows::Win32::Globalization::{LCMapStringEx, LCMAP_SIMPLIFIED_CHINESE};

const RANGE_START: u32 = 12295; // U+3007 '〇'
const RANGE_END: u32 = 40941; // U+9FED
const RANGE_LEN: usize = (RANGE_END - RANGE_START + 1) as usize; // 28647

pub struct PinyinDict {
    data: &'static [u8],
    syllables: Vec<&'static str>,
    multi_table_offset: usize,
    char_table_offset: usize,
}

static DICT: Lazy<PinyinDict> = Lazy::new(|| {
    let data = do_core::res_pack::load_bytes(do_core::res_pack::ID_PINYIN_BIN);
    if data.len() < 16 {
        return PinyinDict {
            data: &[],
            syllables: Vec::new(),
            multi_table_offset: 0,
            char_table_offset: 0,
        };
    }
    let num_syllables = u16::from_le_bytes([data[0], data[1]]) as usize;
    let multi_off = u32::from_le_bytes([data[2], data[3], data[4], data[5]]) as usize;
    let char_off = u32::from_le_bytes([data[6], data[7], data[8], data[9]]) as usize;

    let mut syllables = Vec::with_capacity(num_syllables);
    let mut pos = 16usize;
    for _ in 0..num_syllables {
        let len = data[pos] as usize;
        pos += 1;
        let s = std::str::from_utf8(&data[pos..pos + len]).unwrap_or("");
        syllables.push(s);
        pos += len;
    }

    PinyinDict {
        data,
        syllables,
        multi_table_offset: multi_off,
        char_table_offset: char_off,
    }
});

impl PinyinDict {
    #[inline]
    pub fn is_han(c: char) -> bool {
        let u = c as u32;
        (0x4E00..=0x9FFF).contains(&u)
            || (0x3400..=0x4DBF).contains(&u)
            || u == 0x3007
    }

    #[inline]
    pub fn contains_han(s: &str) -> bool {
        s.chars().any(Self::is_han)
    }

    /// Returns up to 8 readings for `c` (ordered most common first).
    pub fn readings(&self, c: char, common_only: bool, out: &mut [&'static str; 8]) -> usize {
        let u = c as u32;
        if !(RANGE_START..=RANGE_END).contains(&u) {
            return 0;
        }
        let idx = (u - RANGE_START) as usize;
        if idx >= RANGE_LEN {
            return 0;
        }
        let off = self.char_table_offset + idx * 2;
        if off + 2 > self.data.len() {
            return 0;
        }
        let val = u16::from_le_bytes([self.data[off], self.data[off + 1]]);
        if val == 0xFFFF {
            return 0;
        }
        if val < 0x8000 {
            if let Some(&s) = self.syllables.get(val as usize) {
                out[0] = s;
                return 1;
            }
            return 0;
        }
        let word_idx = (val - 0x8000) as usize;
        let byte_off = self.multi_table_offset + word_idx * 2;
        if byte_off + 2 > self.data.len() {
            return 0;
        }
        let cnt = u16::from_le_bytes([self.data[byte_off], self.data[byte_off + 1]]) as usize;
        let limit = if common_only { cnt.min(2) } else { cnt }.min(8);
        let mut n = 0usize;
        for i in 0..limit {
            let p = byte_off + 2 + i * 2;
            if p + 2 > self.data.len() {
                break;
            }
            let si = u16::from_le_bytes([self.data[p], self.data[p + 1]]) as usize;
            if let Some(&s) = self.syllables.get(si) {
                out[n] = s;
                n += 1;
            }
        }
        n
    }

    pub fn primary_reading(&self, c: char) -> Option<&'static str> {
        let mut buf = [""; 8];
        if self.readings(c, true, &mut buf) > 0 {
            Some(buf[0])
        } else {
            None
        }
    }
}

pub fn dict() -> &'static PinyinDict {
    &DICT
}

pub fn full_and_initials(text: &str) -> (String, String) {
    let d = dict();
    let mut full = String::with_capacity(text.len() * 2);
    let mut initials = String::with_capacity(text.len());
    for ch in text.chars() {
        if let Some(py) = d.primary_reading(ch) {
            full.push_str(py);
            if let Some(first) = py.chars().next() {
                initials.push(first);
            }
        } else if ch.is_ascii_alphanumeric() {
            let lo = ch.to_ascii_lowercase();
            full.push(lo);
            initials.push(lo);
        }
    }
    (full, initials)
}

// =========================================================================
// Simplified <-> Traditional Conversion via Win32 LCMapStringEx
// =========================================================================

static SIMP_CACHE: Lazy<Mutex<HashMap<String, String>>> = Lazy::new(|| Mutex::new(HashMap::new()));

pub fn to_simplified(input: &str) -> String {
    if !PinyinDict::contains_han(input) {
        return input.to_string();
    }
    {
        let c = SIMP_CACHE.lock();
        if let Some(hit) = c.get(input) {
            return hit.clone();
        }
    }
    let mapped = lc_map_simplified(input);
    {
        let mut c = SIMP_CACHE.lock();
        if c.len() >= 4096 {
            c.clear();
        }
        c.insert(input.to_string(), mapped.clone());
    }
    mapped
}

fn lc_map_simplified(input: &str) -> String {
    unsafe {
        let locale: Vec<u16> = "zh-CN\0".encode_utf16().collect();
        let src: Vec<u16> = input.encode_utf16().collect();
        if src.is_empty() {
            return String::new();
        }
        let needed = LCMapStringEx(
            PCWSTR(locale.as_ptr()),
            LCMAP_SIMPLIFIED_CHINESE,
            &src,
            None,
            None,
            None,
            LPARAM(0),
        );
        if needed <= 0 {
            return input.to_string();
        }
        let mut dst = vec![0u16; needed as usize];
        let got = LCMapStringEx(
            PCWSTR(locale.as_ptr()),
            LCMAP_SIMPLIFIED_CHINESE,
            &src,
            Some(&mut dst),
            None,
            None,
            LPARAM(0),
        );
        if got <= 0 {
            input.to_string()
        } else {
            String::from_utf16_lossy(&dst[..got as usize])
        }
    }
}

// =========================================================================
// TextBoundary
// =========================================================================

#[derive(Clone, Copy, PartialEq, Eq)]
enum CharClass {
    Separator,
    Lower,
    Upper,
    Digit,
    Uncased,
}

#[inline]
fn char_class(c: char) -> CharClass {
    if c.is_ascii_lowercase() {
        CharClass::Lower
    } else if c.is_ascii_uppercase() {
        CharClass::Upper
    } else if c.is_ascii_digit() {
        CharClass::Digit
    } else if c.is_alphabetic() {
        if c.is_lowercase() {
            CharClass::Lower
        } else if c.is_uppercase() {
            CharClass::Upper
        } else {
            CharClass::Uncased
        }
    } else {
        CharClass::Separator
    }
}

pub fn is_boundary(chars: &[char], idx: usize, uncased_is_boundary: bool) -> bool {
    if idx == 0 || idx >= chars.len() {
        return true;
    }
    let prev = char_class(chars[idx - 1]);
    let cur = char_class(chars[idx]);
    if prev == CharClass::Separator || cur == CharClass::Separator {
        return true;
    }
    if prev == CharClass::Uncased || cur == CharClass::Uncased {
        return if prev == CharClass::Uncased && cur == CharClass::Uncased {
            uncased_is_boundary
        } else {
            true
        };
    }
    if (prev == CharClass::Digit) != (cur == CharClass::Digit) {
        return true;
    }
    if prev == CharClass::Lower && cur == CharClass::Upper {
        return true;
    }
    false
}

// =========================================================================
// 64-bit Bit-Parallel NFA PinyinTermMatcher
// =========================================================================

pub fn is_pinyin_term(term: &str) -> bool {
    let b = term.as_bytes();
    if b.len() < 2 || b.len() > 63 {
        return false;
    }
    let mut has_alpha = false;
    for &c in b {
        if c.is_ascii_lowercase() {
            has_alpha = true;
        } else if !c.is_ascii_digit() {
            return false;
        }
    }
    has_alpha
}

pub fn is_mixed_term(term: &str) -> bool {
    let mut has_han = false;
    let mut has_alpha = false;
    for c in term.chars() {
        if PinyinDict::is_han(c) {
            has_han = true;
        } else if c.is_ascii_alphabetic() {
            has_alpha = true;
        }
        if has_han && has_alpha {
            return true;
        }
    }
    false
}

#[derive(Clone)]
pub struct PinyinTermMatcher {
    at: [u64; 128],
    len: usize,
    done_bit: u64,
    common_only: bool,
}

impl PinyinTermMatcher {
    pub fn new(folded_ascii: &str, common_only: bool) -> Option<Self> {
        if !is_pinyin_term(folded_ascii) {
            return None;
        }
        let mut at = [0u64; 128];
        for (i, &b) in folded_ascii.as_bytes().iter().enumerate() {
            if (b as usize) < 128 {
                at[b as usize] |= 1u64 << i;
                if b == b'v' {
                    at[b'u' as usize] |= 1u64 << i;
                }
            }
        }
        let len = folded_ascii.len();
        Some(Self {
            at,
            len,
            done_bit: 1u64 << len,
            common_only,
        })
    }

    #[inline]
    fn consume_reading(&self, states: u64, reading: &str) -> u64 {
        let mut acc = 0u64;
        let mut cur = states;
        for &b in reading.as_bytes() {
            let mask = if (b as usize) < 128 { self.at[b as usize] } else { 0 };
            cur = (cur & mask) << 1;
            if cur == 0 {
                break;
            }
            acc |= cur;
        }
        acc
    }

    #[inline]
    fn step_char(&self, states: u64, ch: char) -> u64 {
        if ch.is_ascii() {
            let lo = ch.to_ascii_lowercase() as usize;
            return (states & self.at[lo]) << 1;
        }
        let mut buf = [""; 8];
        let n = dict().readings(ch, self.common_only, &mut buf);
        if n == 0 {
            return 0;
        }
        let mut next = 0u64;
        for &r in &buf[..n] {
            next |= self.consume_reading(states, r);
        }
        next
    }

    /// Coarse zero-alloc check on UTF-8 filename slice
    pub fn matches_str(&self, name: &str) -> bool {
        let mut states = 0u64;
        for ch in name.chars() {
            states = self.step_char(states | 1, ch);
            if (states & self.done_bit) != 0 {
                return true;
            }
        }
        false
    }

    /// Exact `[start, end)` char index match span (preferring earliest start, then shortest span)
    pub fn find_chars(&self, chars: &[char]) -> Option<(usize, usize)> {
        let limit = chars.len().min(512);
        for start in 0..limit {
            let mut states = 1u64;
            for end in start..limit {
                states = self.step_char(states, chars[end]);
                if states == 0 {
                    break;
                }
                if (states & self.done_bit) != 0 {
                    return Some((start, end + 1));
                }
            }
        }
        None
    }

    pub fn len(&self) -> usize {
        self.len
    }
}

// =========================================================================
// Compiled Term & Lertaro Scoring
// =========================================================================

#[derive(Clone)]
pub struct CompiledTerm {
    pub raw: String,
    pub folded: String,
    pub simplified: String,
    pub has_han: bool,
    pub is_mixed: bool,
    pub full_py: Option<PinyinTermMatcher>,
    pub common_py: Option<PinyinTermMatcher>,
}

impl CompiledTerm {
    pub fn compile(raw: &str) -> Self {
        let folded = raw.to_lowercase();
        let has_han = PinyinDict::contains_han(&folded);
        let simplified = if has_han {
            to_simplified(&folded)
        } else {
            folded.clone()
        };
        let is_mixed = has_han && is_mixed_term(&folded);
        let full_py = if !has_han && is_pinyin_term(&folded) {
            PinyinTermMatcher::new(&folded, false)
        } else {
            None
        };
        let common_py = if !has_han && is_pinyin_term(&folded) {
            PinyinTermMatcher::new(&folded, true)
        } else {
            None
        };
        Self {
            raw: raw.to_string(),
            folded,
            simplified,
            has_han,
            is_mixed,
            full_py,
            common_py,
        }
    }

    pub fn maybe_matches_utf8(&self, name: &str, has_han_in_name: bool, enable_pinyin: bool) -> bool {
        if contains_ascii_or_unicode_icase(name, &self.folded) {
            return true;
        }
        if self.has_han && has_han_in_name {
            let simp_name = to_simplified(name);
            if contains_ascii_or_unicode_icase(&simp_name, &self.simplified) {
                return true;
            }
            if enable_pinyin && self.is_mixed {
                let chars: Vec<char> = name.chars().collect();
                if try_match_mixed(&chars, &self.folded).is_some() {
                    return true;
                }
            }
        }
        if enable_pinyin && has_han_in_name {
            if let Some(ref m) = self.full_py {
                if m.matches_str(name) {
                    return true;
                }
            }
        }
        false
    }
}

pub fn try_join_ascii_terms(terms: &[CompiledTerm]) -> Option<CompiledTerm> {
    if terms.len() < 2 {
        return None;
    }
    let mut joined = String::new();
    for t in terms {
        if t.folded.is_empty() || !t.folded.bytes().all(|b| b.is_ascii_lowercase()) {
            return None;
        }
        joined.push_str(&t.folded);
    }
    if (2..=63).contains(&joined.len()) {
        Some(CompiledTerm::compile(&joined))
    } else {
        None
    }
}

fn contains_ascii_or_unicode_icase(haystack: &str, needle_lower: &str) -> bool {
    if needle_lower.is_ascii() && haystack.is_ascii() {
        haystack
            .to_ascii_lowercase()
            .contains(needle_lower)
    } else {
        haystack.to_lowercase().contains(needle_lower)
    }
}

fn find_char_substr_icase(chars_lower: &[char], needle: &[char]) -> Option<usize> {
    if needle.is_empty() || needle.len() > chars_lower.len() {
        return None;
    }
    chars_lower
        .windows(needle.len())
        .position(|w| w == needle)
}

/// Exact Lertaro single-term scoring matching `PinyinMatcher.ScoreSingleTerm`
pub fn score_single_term(
    name: &str,
    chars: &[char],
    chars_lower: &[char],
    has_han_in_name: bool,
    term: &CompiledTerm,
    is_lone_term: bool,
    enable_pinyin: bool,
) -> i32 {
    if chars.is_empty() || term.folded.is_empty() {
        return 0;
    }
    let stem = chars
        .iter()
        .rposition(|&c| c == '.')
        .filter(|&p| p > 0 && p + 1 < chars.len())
        .unwrap_or(chars.len());
    let stem_safe = stem.max(1);

    // 1. Literal match (direct or simplified Han fallback)
    let needle_chars: Vec<char> = term.folded.chars().collect();
    let lit_idx = find_char_substr_icase(chars_lower, &needle_chars).or_else(|| {
        if term.has_han && has_han_in_name {
            let sn: Vec<char> = to_simplified(name).to_lowercase().chars().collect();
            let st: Vec<char> = term.simplified.chars().collect();
            find_char_substr_icase(&sn, &st)
        } else {
            None
        }
    });

    if let Some(idx) = lit_idx {
        let match_end = idx + needle_chars.len();
        let at_start = idx == 0;
        let at_end = match_end == stem || match_end == chars.len();
        let at_boundary = at_start || is_boundary(chars, idx, false);

        let base = if at_start && at_end {
            160
        } else if at_boundary {
            if at_start { 132 } else { 112 }
        } else {
            76 - (idx as i32).min(20)
        };
        let cov = (25 * needle_chars.len().min(stem_safe) / stem_safe) as i32;
        return base + cov + if has_han_in_name { 24 } else { 0 };
    }

    if !enable_pinyin || !has_han_in_name {
        return 0;
    }

    // 2. Pinyin match
    if let Some(ref full_m) = term.full_py {
        if let Some((ps, pe)) = full_m.find_chars(chars) {
            let common = term
                .common_py
                .as_ref()
                .and_then(|cm| cm.find_chars(chars))
                .is_some();
            let span_len = pe - ps;
            let is_initials = span_len == term.folded.len();
            let (tier_bonus, rare_penalty) = if !common {
                (0, -12)
            } else if is_initials {
                (24, 0)
            } else {
                (16, 0)
            };
            let at_start = ps == 0;
            let at_boundary = at_start || is_boundary(chars, ps, true);
            let pos_bonus = if at_start {
                26
            } else if at_boundary {
                16
            } else {
                4
            };
            let cov = (25 * span_len.min(stem_safe) / stem_safe) as i32;
            let whole_bonus = if at_start && span_len >= stem {
                if is_lone_term { 40 } else { 24 }
            } else {
                0
            };
            return 80 + pos_bonus + rare_penalty + tier_bonus + cov + whole_bonus;
        }
    }

    // 3. Mixed Han + Pinyin match (e.g., "请s", "桌面zl")
    if term.is_mixed {
        if let Some((ms, me)) = try_match_mixed(chars, &term.folded) {
            let at_start = ms == 0;
            let at_boundary = at_start || is_boundary(chars, ms, true);
            let pos_bonus = if at_start {
                24
            } else if at_boundary {
                14
            } else {
                4
            };
            let cov = (25 * (me - ms).min(stem_safe) / stem_safe) as i32;
            return 96 + pos_bonus + cov;
        }
    }

    0
}

fn try_match_mixed(chars: &[char], folded: &str) -> Option<(usize, usize)> {
    // Split folded into alternating literal (non-ASCII-alpha) and ASCII-alpha runs
    enum Seg {
        Lit(Vec<char>),
        Ascii(String),
    }
    let mut segs: Vec<Seg> = Vec::new();
    let mut cur_lit = Vec::new();
    let mut cur_asc = String::new();
    for c in folded.chars() {
        if c.is_ascii_lowercase() {
            if !cur_lit.is_empty() {
                segs.push(Seg::Lit(std::mem::take(&mut cur_lit)));
            }
            cur_asc.push(c);
        } else {
            if !cur_asc.is_empty() {
                segs.push(Seg::Ascii(std::mem::take(&mut cur_asc)));
            }
            cur_lit.push(c);
        }
    }
    if !cur_lit.is_empty() {
        segs.push(Seg::Lit(cur_lit));
    }
    if !cur_asc.is_empty() {
        segs.push(Seg::Ascii(cur_asc));
    }
    if segs.len() < 2 {
        return None;
    }

    let chars_lower: Vec<char> = chars.iter().map(|c| c.to_lowercase().next().unwrap_or(*c)).collect();
    let mut cursor = 0usize;
    let mut first_start = None;

    for seg in &segs {
        match seg {
            Seg::Lit(lit) => {
                let rel = find_char_substr_icase(&chars_lower[cursor..], lit)?;
                let pos = cursor + rel;
                if first_start.is_none() {
                    first_start = Some(pos);
                }
                cursor = pos + lit.len();
            }
            Seg::Ascii(asc) => {
                if asc.len() == 1 {
                    let target = asc.as_bytes()[0];
                    let mut matched = None;
                    for i in cursor..chars.len() {
                        let ch = chars[i];
                        if ch.is_ascii() && (ch.to_ascii_lowercase() as u8) == target {
                            matched = Some(i);
                            break;
                        }
                        let mut buf = [""; 8];
                        let n = dict().readings(ch, false, &mut buf);
                        if buf[..n].iter().any(|r| r.as_bytes().first() == Some(&target)) {
                            matched = Some(i);
                            break;
                        }
                    }
                    let pos = matched?;
                    if first_start.is_none() {
                        first_start = Some(pos);
                    }
                    cursor = pos + 1;
                } else {
                    let m = PinyinTermMatcher::new(asc, false)?;
                    let (ps, pe) = m.find_chars(&chars[cursor..])?;
                    if first_start.is_none() {
                        first_start = Some(cursor + ps);
                    }
                    cursor += pe;
                }
            }
        }
    }

    Some((first_start.unwrap_or(0), cursor))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pinyin_nfa_and_mixed_scoring() {
        let m_full = PinyinTermMatcher::new("zhuomian", false).unwrap();
        assert!(m_full.matches_str("桌面整理.exe"));
        let m_init = PinyinTermMatcher::new("zmzl", false).unwrap();
        assert!(m_init.matches_str("桌面整理.exe"));
        assert!(!m_init.matches_str("设置中心.exe"));

        // Mixed Han + Pinyin
        let t_mix = CompiledTerm::compile("桌面zl");
        assert!(t_mix.is_mixed);
        let n1 = "桌面整理.exe";
        let c1: Vec<char> = n1.chars().collect();
        let cl1: Vec<char> = c1.iter().map(|c| c.to_lowercase().next().unwrap_or(*c)).collect();
        assert!(score_single_term(n1, &c1, &cl1, true, &t_mix, true, true) > 0);

        // Traditional -> Simplified via LCMapStringEx
        assert_eq!(to_simplified("繁體桌面"), "繁体桌面");

        // Multi-word ASCII join ("xin jian" -> "xinjian")
        let terms = vec![CompiledTerm::compile("xin"), CompiledTerm::compile("jian")];
        let joined = try_join_ascii_terms(&terms).unwrap();
        assert_eq!(joined.folded, "xinjian");
        let n2 = "新建文本文档.txt";
        let c2: Vec<char> = n2.chars().collect();
        let cl2: Vec<char> = c2.iter().map(|c| c.to_lowercase().next().unwrap_or(*c)).collect();
        assert!(score_single_term(n2, &c2, &cl2, true, &joined, true, true) > 0);
    }
}
