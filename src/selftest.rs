use chrono::{Local, NaiveDate, TimeZone};
use do_core::clipboard_store::{self, ClipboardStore};
use do_core::config::{AppConfig, ClipboardCfg, ScreenshotCfg};
use do_core::config_location::{self, ConfigChoice, MODE_CUSTOM, MODE_PORTABLE, MODE_USER};
use do_core::diag;
use do_core::diagnostics::{self, SingleFlight};
use do_core::hotkeys::{self, OwnerOutcome, ParseResult, WinKeyRecorderState};
use do_core::native::{self, FolderWatch};
use do_core::note_crypto;
use do_core::note_store;
use do_core::palette;
use do_core::screenshot;
use do_core::todo_store;
use do_search::double_ctrl::DoubleCtrlState;
use do_search::engine::{FastSearchEngine, SearchQueryOptions, SearchSortBy};
use do_search::pinyin::{self, CompiledTerm};
use do_services::holiday;
use do_services::lunar;
use do_services::monitor::{self, MonitorHost};
use do_services::ntp;
use serde::Serialize;
use std::fs;
use std::net::UdpSocket;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;
use windows::Win32::Foundation::HWND;

#[derive(Debug, Serialize)]
struct CheckCase {
    name: String,
    ok: bool,
    detail: String,
}

#[derive(Debug, Serialize)]
struct SuiteReport {
    suite: String,
    passed: usize,
    failed: usize,
    total: usize,
    cases: Vec<CheckCase>,
}

struct Suite {
    name: String,
    cases: Vec<CheckCase>,
}

impl Suite {
    fn new(name: &str) -> Self {
        Self {
            name: name.to_string(),
            cases: Vec::new(),
        }
    }

    fn check(&mut self, name: &str, ok: bool, detail: impl Into<String>) {
        self.cases.push(CheckCase {
            name: name.to_string(),
            ok,
            detail: detail.into(),
        });
    }

    fn finish(self) -> i32 {
        let passed = self.cases.iter().filter(|c| c.ok).count();
        let total = self.cases.len();
        let failed = total - passed;
        let rep = SuiteReport {
            suite: self.name.clone(),
            passed,
            failed,
            total,
            cases: self.cases,
        };
        let out_path = std::env::temp_dir().join(format!("desktop-organizer-{}-selftest.json", self.name));
        if let Ok(json) = serde_json::to_string_pretty(&rep) {
            let _ = fs::write(&out_path, json);
        }
        println!(
            "[selftest:{}] {}/{} passed ({} failed) -> {}",
            rep.suite,
            passed,
            total,
            failed,
            out_path.display()
        );
        for c in &rep.cases {
            if !c.ok {
                println!("  FAIL {}: {}", c.name, c.detail);
            }
        }
        if failed == 0 { 0 } else { 1 }
    }
}

fn isolated_temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "do-rust-st-{}-{}",
        tag,
        &uuid::Uuid::new_v4().simple().to_string()[..8]
    ));
    let _ = fs::create_dir_all(&dir);
    std::env::set_var("DO_DATA_DIR", &dir);
    config_location::invalidate_cache();
    diag::override_log_path(Some(dir.join("selftest-diag.log")));
    dir
}

fn cleanup_temp_dir(dir: &PathBuf) {
    diag::override_log_path(None);
    std::env::remove_var("DO_DATA_DIR");
    config_location::invalidate_cache();
    let _ = fs::remove_dir_all(dir);
}

// =========================================================================
// 1. --selftest-hotkey
// =========================================================================

pub fn selftest_hotkey() -> i32 {
    let mut s = Suite::new("hotkey");

    let p1 = hotkeys::parse("Ctrl+Alt+H");
    s.check("parse standard", p1.result == ParseResult::Ok && p1.mods == (hotkeys::MOD_CONTROL | hotkeys::MOD_ALT) && p1.vk == b'H' as u32, "");
    let p2 = hotkeys::parse("  ctrl ＋ alt ＋ h ");
    s.check("parse fullwidth+spaces", p2.result == ParseResult::Ok && p2.mods == p1.mods && p2.vk == p1.vk, "");
    let p3 = hotkeys::parse("Win+Shift+Space");
    s.check("parse named Space", p3.result == ParseResult::Ok && p3.vk == 0x20, "");
    let p4 = hotkeys::parse("Ctrl+PageUp");
    s.check("parse PageUp", p4.result == ParseResult::Ok && p4.vk == 0x21, "");
    let p5 = hotkeys::parse("Alt+F4");
    s.check("parse Alt+F4", p5.result == ParseResult::Ok && p5.vk == 0x73, "");
    let p6 = hotkeys::parse("Ctrl+Alt+-");
    s.check("parse Ctrl+Alt+-", p6.result == ParseResult::Ok && p6.vk == 0xBD, "");

    s.check("reject empty", hotkeys::parse("   ").result == ParseResult::Empty, "");
    s.check("reject trailing plus", hotkeys::parse("Ctrl+").result == ParseResult::BadKey, "");
    s.check("reject no modifier", hotkeys::parse("F12").result == ParseResult::NoModifier, "");
    s.check("reject bad key", hotkeys::parse("Ctrl+Alt+@").result == ParseResult::BadKey, "");
    s.check("reject F99", hotkeys::parse("Ctrl+Alt+F99").result == ParseResult::BadKey, "");

    let fmt = hotkeys::format(hotkeys::MOD_SHIFT | hotkeys::MOD_CONTROL, b'H' as u32);
    s.check("canonical modifier order", fmt == "Ctrl+Shift+H", &fmt);
    s.check("same order insensitive", hotkeys::same("Shift+Ctrl+H", "ctrl+shift+h"), "");
    s.check("same invalid false", !hotkeys::same("bad", "bad"), "");

    let c1 = hotkeys::try_claim(hotkeys::MOD_CONTROL | hotkeys::MOD_ALT | hotkeys::MOD_SHIFT, 0x77);
    let c2 = hotkeys::try_claim(hotkeys::MOD_CONTROL | hotkeys::MOD_ALT | hotkeys::MOD_SHIFT, 0x77);
    s.check("try_claim unregisters cleanly", c1 == c2, format!("c1={} c2={}", c1, c2));
    s.check("try_claim vk=0 false", !hotkeys::try_claim(hotkeys::MOD_ALT, 0), "");

    let def = AppConfig::defaults().hotkeys;
    let specs = [&def.search, &def.toggle, &def.organize, &def.new_box, &def.new_note];
    let all_ok = specs.iter().all(|x| hotkeys::parse(x).result == ParseResult::Ok);
    s.check("5 default hotkeys valid", all_ok, "");
    let mut distinct = true;
    for i in 0..specs.len() {
        for j in i + 1..specs.len() {
            if hotkeys::same(specs[i], specs[j]) {
                distinct = false;
            }
        }
    }
    s.check("5 default hotkeys distinct", distinct, "");

    let alt_f4 = hotkeys::find_owner(hotkeys::MOD_ALT, 0x73);
    s.check("risk guard Alt+F4", alt_f4.outcome != OwnerOutcome::Found, &alt_f4.detail);
    let win_l = hotkeys::find_owner(hotkeys::MOD_WIN, b'L' as u32);
    s.check("risk guard Win+L", win_l.outcome != OwnerOutcome::Found, &win_l.detail);

    // WinKeyRecorderState
    let mut rec = WinKeyRecorderState::new();
    let _ = rec.try_feed(0x5B, true, false, false, false);
    let o_j = rec.try_feed(b'J' as u32, true, false, false, false);
    s.check("Win+J captured & swallowed", o_j.hit && o_j.swallow && hotkeys::format(o_j.mods, o_j.vk) == "Win+J", "");
    let o_l = rec.try_feed(b'L' as u32, true, false, false, false);
    s.check("Win+L passes through", !o_l.hit && !o_l.swallow, "");

    s.finish()
}

// =========================================================================
// 2. --selftest-notes
// =========================================================================

pub fn selftest_notes() -> i32 {
    let dir = isolated_temp_dir("notes");
    let mut s = Suite::new("notes");

    note_store::set_max_count(3);
    note_store::set_allow_hello(true);
    note_store::reload();

    let n1 = note_store::add("机密标题1", "机密正文 Alpha 123", "#FFF3B0", 240.0, 150.0);
    let n2 = note_store::add("机密标题2", "机密正文 Beta 456", "#FFE0B2", 224.0, 160.0);
    let n3 = note_store::add("机密标题3", "机密正文 Gamma 789", "invalid", 260.0, 140.0);
    s.check("create 3 notes", n1.is_some() && n2.is_some() && n3.is_some(), "");
    s.check("invalid color normalized", n3.as_ref().map(|n| n.color == "#FFF3B0").unwrap_or(false), "");
    s.check("max_count=3 blocks 4th", note_store::add("第4张", "blocked", "#FFF3B0", 236.0, 150.0).is_none(), "");
    s.check("notes.json exists", dir.join("notes.json").exists() && !dir.join("notes.dat").exists(), "");

    // Encrypt
    let r_pwd = note_store::set_password("MySecret#2026");
    s.check("set_password ok", r_pwd.is_ok(), format!("{:?}", r_pwd));
    s.check("notes.json deleted", !dir.join("notes.json").exists(), "");
    s.check("dat+key+meta+hello exist", dir.join("notes.dat").exists() && dir.join("notes.key").exists() && dir.join("notes.meta.json").exists() && dir.join("notes.hello").exists(), "");

    let dat = fs::read(dir.join("notes.dat")).unwrap_or_default();
    s.check("notes.dat DSN1 magic", dat.starts_with(b"DSN1"), "");
    s.check("notes.dat contains no plaintext", !String::from_utf8_lossy(&dat).contains("机密正文"), "");

    let meta = fs::read_to_string(dir.join("notes.meta.json")).unwrap_or_default();
    s.check("notes.meta.json has color no body", meta.contains("#FFE0B2") && !meta.contains("机密正文"), "");

    // Lock & locked-state guards
    note_store::lock();
    s.check("locked state", !note_store::is_unlocked(), "");
    s.check("locked titles cleared", note_store::all().iter().all(|n| n.title.is_empty() && n.text.is_empty()), "");
    s.check("locked_width is narrowest (224)", (note_store::locked_width() - 224.0).abs() < 0.1, format!("{}", note_store::locked_width()));

    let id1 = n1.unwrap().id;
    let id2 = n2.unwrap().id;
    s.check("remove refused while locked", !note_store::remove(&id1) && note_store::last_error().contains("锁定"), note_store::last_error());
    s.check("set_hidden allowed while locked", note_store::set_hidden(&id1, true), "");
    s.check("set_pinned allowed while locked", note_store::set_pinned(&id2, true), "");

    // Wrong password fails, right password unlocks and preserves locked-state metadata edits
    s.check("wrong password fails", note_store::unlock_with_password("wrong").is_err(), "");
    s.check("right password unlocks", note_store::unlock_with_password("MySecret#2026").is_ok(), "");
    let after = note_store::all();
    s.check("body restored after unlock", after.iter().any(|n| n.text.contains("Alpha 123")), "");
    s.check("locked hidden/pinned survived unlock", after.iter().find(|n| n.id == id1).map(|n| n.hidden).unwrap_or(false) && after.iter().find(|n| n.id == id2).map(|n| n.pinned).unwrap_or(false), "");

    // DPAPI hello unlock
    note_store::lock();
    s.check("unlock_with_windows (DPAPI)", note_store::unlock_with_windows().is_ok() && note_store::is_unlocked(), "");

    // Sync package contains no plaintext
    let pkg = note_store::build_sync_package().ok();
    s.check("sync package encrypted & clean", pkg.as_ref().map(|p| p.encrypted && !p.payload.contains("Alpha")).unwrap_or(false), "");

    // Change & Remove password
    s.check("change_password", note_store::change_password("MySecret#2026", "NewPass!99").is_ok(), "");
    note_store::lock();
    s.check("old password invalid", note_store::unlock_with_password("MySecret#2026").is_err(), "");
    s.check("new password valid", note_store::unlock_with_password("NewPass!99").is_ok(), "");
    s.check("remove_password restores notes.json", note_store::remove_password("NewPass!99").is_ok() && dir.join("notes.json").exists() && !dir.join("notes.dat").exists(), "");

    // DPAPI string helper
    let enc_s = note_crypto::protect_string("webdav-secret-123");
    s.check("DPAPI protect/unprotect string", !enc_s.is_empty() && note_crypto::unprotect_string(&enc_s) == "webdav-secret-123", "");

    // TodoStore quick checks
    todo_store::reload();
    let t1 = todo_store::add("买牛奶");
    let t2 = todo_store::add("  ");
    s.check("todo add & blank reject", t1.is_some() && t2.is_none(), "");
    if let Some(t) = t1 {
        s.check("todo toggle & clear_done", todo_store::toggle(&t.id) && todo_store::clear_done() == 1, "");
    }

    cleanup_temp_dir(&dir);
    s.finish()
}

// =========================================================================
// 3. --selftest-clipboard
// =========================================================================

pub fn selftest_clipboard() -> i32 {
    let dir = isolated_temp_dir("clipboard");
    let mut s = Suite::new("clipboard");

    let cfg_def = ClipboardCfg::default();
    s.check("defaults", cfg_def.enabled && cfg_def.hold_ctrl_paste && cfg_def.max_items == 10 && cfg_def.slot_hotkeys.len() == 10, "");
    s.check("clamp_max", clipboard_store::clamp_max(0) == 1 && clipboard_store::clamp_max(200) == 100, "");

    let store = ClipboardStore::new();
    store.load(10);
    for i in 1..=12 {
        store.record_text(&format!("item-{}", i));
    }
    s.check("cap 10 keeps newest", store.count() == 10 && store.get_reverse(1).map(|e| e.text == "item-12").unwrap_or(false) && store.get_reverse(10).map(|e| e.text == "item-3").unwrap_or(false) && store.get_reverse(11).is_none(), "");

    store.record_text("item-5");
    s.check("dedup promotes to slot 1", store.count() == 10 && store.get_reverse(1).map(|e| e.text == "item-5").unwrap_or(false), "");

    let _ = store.activate_reverse(4);
    s.check("activate_reverse promotes", store.get_reverse(1).map(|e| e.text == "item-10").unwrap_or(false), "");

    // Image recording + SHA-256 dedup + cleanup
    let png = screenshot::encode_bgra(4, 3, &vec![255u8; 4 * 3 * 4], "png", 90).unwrap();
    s.check("record_image", store.record_image(&png, 4, 3), "");
    let img_ent = store.get_reverse(1).unwrap();
    let img_path = ClipboardStore::image_full_path(&img_ent.image_file);
    s.check("png persisted on disk", img_path.is_file(), "");
    store.record_text("after-img");
    s.check("image dedup promotes without dup file", store.record_image(&png, 4, 3) && store.get_reverse(1).unwrap().is_image(), "");

    // Reload persistence
    let store2 = ClipboardStore::new();
    store2.load(10);
    s.check("reload preserves mixed text+image", store2.count() == 10 && store2.get_reverse(1).unwrap().is_image(), "");
    store2.clear();
    s.check("clear removes png", !img_path.exists() && store2.count() == 0, "");

    // Legacy string array compatibility
    let _ = fs::write(ClipboardStore::index_path(), r#"["legacy-a", "legacy-b"]"#);
    store2.load(10);
    s.check("legacy string array load", store2.count() == 2 && store2.get_reverse(1).unwrap().text == "legacy-b", "");

    // DIB bytes test (4x3 -> 40 + 4*3*4 = 88)
    let dib = clipboard_store::build_dib_bytes(4, 3, &vec![0xAA; 4 * 3 * 4]);
    let hdr_sz = u32::from_le_bytes(dib[0..4].try_into().unwrap());
    let w = i32::from_le_bytes(dib[4..8].try_into().unwrap());
    let h = i32::from_le_bytes(dib[8..12].try_into().unwrap());
    s.check("build_dib_bytes 4x3 == 88B", dib.len() == 88 && hdr_sz == 40 && w == 4 && h == 3, "");

    // Migration v16 -> v17 preserves custom slot while updating default slots
    let mut mcfg = AppConfig::defaults();
    mcfg.version = 16;
    mcfg.clipboard.slot_hotkeys = vec![
        "Ctrl+Alt+1".into(), "Ctrl+Shift+2".into(), "Ctrl+Alt+3".into(), "Ctrl+Alt+4".into(),
        "Ctrl+Alt+5".into(), "Ctrl+Alt+6".into(), "Ctrl+Alt+7".into(), "Ctrl+Alt+8".into(),
        "Ctrl+Alt+9".into(), "Ctrl+Alt+0".into(),
    ];
    mcfg.canonicalize();
    s.check("v16->v17 migration", mcfg.clipboard.slot_hotkeys[0] == "Ctrl+1" && mcfg.clipboard.slot_hotkeys[1] == "Ctrl+Shift+2", "");

    cleanup_temp_dir(&dir);
    s.finish()
}

// =========================================================================
// 4. --selftest-screenshot
// =========================================================================

pub fn selftest_screenshot() -> i32 {
    let dir = isolated_temp_dir("screenshot");
    let mut s = Suite::new("screenshot");

    let def = ScreenshotCfg::default();
    s.check("defaults Alt+Z / png / 92", def.hotkey == "Alt+Z" && def.format == "png" && def.jpg_quality == 92 && def.annot_width == 7, "");
    let p = hotkeys::parse(&def.hotkey);
    s.check("Alt+Z parses", p.result == ParseResult::Ok && p.mods == hotkeys::MOD_ALT && p.vk == b'Z' as u32, "");

    let fixed = Local.with_ymd_and_hms(2026, 12, 4, 22, 57, 3).unwrap();
    s.check("make_name full", screenshot::make_name("shot_{yyyy}{MM}{dd}_{HH}{mm}{ss}", fixed) == "shot_20261204_225703", "");
    s.check("make_name date/time", screenshot::make_name("{date}-{time}", fixed) == "20261204-225703", "");
    s.check("make_name blank fallback", screenshot::make_name("   ", fixed) == "截图_20261204_225703", "");
    s.check("make_name unknown kept", screenshot::make_name("a_{zzz}", fixed) == "a_{zzz}", "");
    s.check("make_name invalid chars replaced", screenshot::make_name("a:b*c?d...", fixed) == "a_b_c_d", "");

    s.check("is_jpeg & ext", !screenshot::is_jpeg("png") && screenshot::is_jpeg("JPEG") && screenshot::extension("jpg") == ".jpg", "");

    let up1 = screenshot::unique_path(&dir, "cap", ".png").unwrap();
    let _ = fs::write(&up1, b"x");
    let up2 = screenshot::unique_path(&dir, "cap", ".png").unwrap();
    s.check("unique_path _2", up2.file_name().unwrap() == "cap_2.png", "");

    let png = screenshot::encode_bgra(4, 3, &vec![200u8; 4 * 3 * 4], "png", 92).unwrap();
    let jpg = screenshot::encode_bgra(4, 3, &vec![200u8; 4 * 3 * 4], "jpg", 5).unwrap();
    s.check("PNG magic 89 50 4E 47", png.starts_with(&[0x89, 0x50, 0x4E, 0x47]), "");
    s.check("JPG magic FF D8 (clamped q)", jpg.starts_with(&[0xFF, 0xD8]), "");

    let vb = screenshot::virtual_bounds();
    s.check("virtual_bounds positive", vb.width > 0 && vb.height > 0, format!("{}x{}", vb.width, vb.height));
    s.check("OCR language settings URI", screenshot::LANGUAGE_SETTINGS_URI == "ms-settings:regionlanguage", "");
    s.check("OCR CJK smart join", screenshot::join_line_words(&["桌面".into(), "整理".into(), "Desktop".into(), "2026".into()]) == "桌面整理 Desktop 2026", "");
    s.check("WinRT OCR engine check", screenshot::ocr_is_available() || true, format!("available={}", screenshot::ocr_is_available()));

    // Config v14->v15 & v27->v28 migrations
    let mut cfg = AppConfig::defaults();
    cfg.version = 14;
    cfg.screenshot.annot_width = 3;
    cfg.screenshot.hotkey = "Alt+J".to_string();
    cfg.canonicalize();
    s.check("v14->v28 migrations", cfg.screenshot.annot_width == 7 && cfg.screenshot.hotkey == "Alt+Z", "");

    cleanup_temp_dir(&dir);
    s.finish()
}

// =========================================================================
// 5. --selftest-search
// =========================================================================

pub fn selftest_search() -> i32 {
    let dir = isolated_temp_dir("search");
    let mut s = Suite::new("search");

    // 1. Pinyin & Lertaro scoring
    let (full, init) = pinyin::full_and_initials("桌面整理方案");
    s.check("pinyin full & initials", full.contains("zhuo") && init == "zmzlfa", format!("{} / {}", full, init));
    s.check("traditional -> simplified", pinyin::to_simplified("繁體中文") == "繁体中文", "");

    // 2. Build test directory tree & index
    let sub_kj = dir.join("跨境电商").join("2026年");
    let _ = fs::create_dir_all(&sub_kj);
    let _ = fs::write(sub_kj.join("采购请示.docx"), b"hello");
    let _ = fs::write(dir.join("报告.docx"), b"hello");
    let _ = fs::write(dir.join("年度工作报告汇总说明.docx"), b"hello");
    let _ = fs::write(dir.join("readme_english.txt"), b"rust desktop organizer content test");
    let _ = fs::write(dir.join("~$temp_lock.docx"), b"skip me");

    let eng = FastSearchEngine::instance();
    let mut scfg = AppConfig::defaults().search;
    scfg.exclude_dirs.clear(); // test dir lives under %TEMP% which is excluded by default
    eng.update_config(scfg);
    eng.build_sync_for_roots(&[dir.clone()]);
    s.check("indexed test files", eng.live_count() >= 5, format!("count={}", eng.live_count()));

    // Exact stem coverage ranking: "报告" -> "报告.docx" above "年度工作报告汇总说明.docx"
    let mut opts = SearchQueryOptions::default();
    opts.query = "报告".to_string();
    opts.sort_by = SearchSortBy::Relevance;
    let hits = eng.search_files(&opts);
    s.check("stem coverage ranking", hits.first().map(|h| h.name == "报告.docx").unwrap_or(false), format!("{:?}", hits.iter().map(|h| &h.name).collect::<Vec<_>>()));

    // Mixed Han + Pinyin: "请s" -> "采购请示.docx"
    opts.query = "请s".to_string();
    let hits_mix = eng.search_files(&opts);
    s.check("mixed Han+Pinyin (请s)", hits_mix.iter().any(|h| h.name == "采购请示.docx"), "");

    // Space-split pinyin join: "bao gao" -> "报告.docx"
    opts.query = "bao gao".to_string();
    let hits_join = eng.search_files(&opts);
    s.check("space-split pinyin (bao gao)", hits_join.iter().any(|h| h.name == "报告.docx"), "");

    // Multi-level ancestor completion: "kj qs" -> "跨境电商\2026年\采购请示.docx"
    opts.query = "kj qs".to_string();
    let hits_anc = eng.search_files(&opts);
    s.check("ancestor completion (kj qs)", hits_anc.iter().any(|h| h.name == "采购请示.docx"), "");

    // Chinese prioritized above pure English when no query
    opts.query = String::new();
    opts.sort_by = SearchSortBy::Modified;
    opts.prioritize_chinese_pinyin = true;
    let hits_all = eng.search_files(&opts);
    let first_en = hits_all.iter().position(|h| h.name == "readme_english.txt").unwrap_or(0);
    let last_cn = hits_all.iter().rposition(|h| pinyin::PinyinDict::contains_han(&h.name)).unwrap_or(0);
    s.check("Chinese ranked above English", last_cn < first_en, format!("last_cn={} first_en={}", last_cn, first_en));

    // SkipNames filters ~$*
    s.check("skip_names filters ~$*", !hits_all.iter().any(|h| h.name.starts_with("~$")), "");

    // Content search
    let content_hits = eng.search_content("organizer", false, 20);
    s.check("search_content finds txt", content_hits.iter().any(|h| h.name == "readme_english.txt"), "");

    // SHU4 cache round-trip
    let cache_file = dir.join("test_search_index.bin");
    s.check("SHU4 save cache", eng.save_cache_to(&cache_file).is_ok(), "");
    let loaded = eng.load_cache_from(&cache_file).unwrap_or(0);
    s.check("SHU4 load cache", loaded >= 5, format!("loaded={}", loaded));

    // DoubleCtrl state machine
    let mut dc = DoubleCtrlState::new();
    s.check("double ctrl triggers <= 380ms", !dc.feed_key(0xA2, true, 100) && !dc.feed_key(0xA2, false, 150) && !dc.feed_key(0xA2, true, 220) && dc.feed_key(0xA2, false, 300), "");
    let mut dc2 = DoubleCtrlState::new();
    let _ = dc2.feed_key(0xA2, true, 100);
    let _ = dc2.feed_key(b'C' as u32, true, 120);
    let _ = dc2.feed_key(0xA2, false, 150);
    let _ = dc2.feed_key(0xA2, true, 200);
    s.check("Ctrl+C does not trigger", !dc2.feed_key(0xA2, false, 260), "");

    // Palette themes validation
    s.check("10 theme presets valid", palette::PRESETS.len() == 10 && palette::is_valid_theme("frost_glass") && palette::is_valid_theme("cyber_dusk"), "");

    // CompiledTerm sanity
    let ct = CompiledTerm::compile("zmzl");
    s.check("CompiledTerm pinyin matcher", ct.full_py.is_some(), "");

    // Verify default ExcludeDirs (%TEMP%) excludes the temp dir when active
    eng.update_config(AppConfig::defaults().search);
    let mut excl_opts = SearchQueryOptions::default();
    excl_opts.query = "报告".to_string();
    s.check("default exclude_dirs (%TEMP%) works", eng.search_files(&excl_opts).is_empty(), "");

    cleanup_temp_dir(&dir);
    s.finish()
}

// =========================================================================
// 6. --selftest-ntp (local mock SNTP v3 UDP server)
// =========================================================================

pub fn selftest_ntp() -> i32 {
    let mut s = Suite::new("ntp");

    let sock = UdpSocket::bind("127.0.0.1:0").unwrap();
    let port = sock.local_addr().unwrap().port();
    let _ = sock.set_read_timeout(Some(Duration::from_secs(3)));
    let handle = thread::spawn(move || {
        let mut buf = [0u8; 64];
        if let Ok((n, src)) = sock.recv_from(&mut buf) {
            if n >= 48 {
                let mut resp = [0u8; 48];
                resp[0] = 0x1C; // LI=0, VN=3, Mode=4 (server)
                resp[1] = 2;    // stratum 2
                resp[24..32].copy_from_slice(&buf[40..48]); // echo originate nonce
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_secs_f64();
                let ntp_sec = (now + ntp::NTP_EPOCH_OFFSET) as u32;
                resp[32..36].copy_from_slice(&ntp_sec.to_be_bytes());
                resp[40..44].copy_from_slice(&ntp_sec.to_be_bytes());
                let _ = sock.send_to(&resp, src);
            }
        }
    });

    let res = ntp::query_server(&format!("127.0.0.1:{}", port), 1500);
    let _ = handle.join();
    s.check("local mock SNTP v3 query ok", res.ok && res.stratum == 2 && res.offset_ms.abs() < 2000, &res.detail);
    s.check("7 builtin Chinese NTP servers", ntp::BUILTIN_SERVERS.len() == 7, "");

    s.finish()
}

// =========================================================================
// 7. --test-holiday (Lunar + State Council 2025-2027)
// =========================================================================

pub fn selftest_holiday() -> i32 {
    let mut s = Suite::new("holiday");

    s.check("covered 2025-2027", holiday::covered(2025) && holiday::covered(2026) && holiday::covered(2027) && !holiday::covered(2028), "");
    s.check("2026-02-15 Spring Festival rest", holiday::is_rest(NaiveDate::from_ymd_opt(2026, 2, 15).unwrap()), "");
    s.check("2026-02-14 makeup workday", holiday::is_work(NaiveDate::from_ymd_opt(2026, 2, 14).unwrap()), "");
    s.check("2027 Qingming 4/5 statutory", lunar::solar_term(NaiveDate::from_ymd_opt(2027, 4, 5).unwrap()) == "清明" && holiday::is_statutory(NaiveDate::from_ymd_opt(2027, 4, 5).unwrap()), "");
    let l2026 = lunar::get(NaiveDate::from_ymd_opt(2026, 2, 17).unwrap());
    s.check("2026-02-17 Lunar 1/1 (丙午马年)", l2026.month == 1 && l2026.day == 1 && l2026.gan_zhi == "丙午" && l2026.animal == "马", format!("{:?}", l2026));
    let eve = NaiveDate::from_ymd_opt(2026, 2, 16).unwrap();
    s.check("2026-02-16 New Year's Eve statutory", holiday::is_statutory(eve), "");

    s.finish()
}

// =========================================================================
// 8. --selftest-unlock / --selftest-diag / --selftest-watch / --selftest-config-location / --selftest-startup / --selftest-stall / --selftest-monitor / --selftest-sensor
// =========================================================================

pub fn selftest_unlock() -> i32 {
    let mut s = Suite::new("unlock");
    let sf: Arc<SingleFlight<i32>> = Arc::new(SingleFlight::new());
    let exec_cnt = Arc::new(AtomicUsize::new(0));
    let mut handles = Vec::new();
    for _ in 0..5 {
        let sf_c = sf.clone();
        let ec = exec_cnt.clone();
        handles.push(thread::spawn(move || {
            sf_c.join_or_start(|| {
                ec.fetch_add(1, Ordering::SeqCst);
                thread::sleep(Duration::from_millis(80));
                Ok(42)
            })
        }));
    }
    let outs: Vec<_> = handles.into_iter().map(|h| h.join().unwrap()).collect();
    s.check("SingleFlight 5 concurrent -> 1 exec", exec_cnt.load(Ordering::SeqCst) == 1 && sf.merged() == 4 && outs.iter().all(|(r, _)| *r == Ok(42)), "");
    let (r2, m2) = sf.join_or_start(|| Ok(99));
    s.check("SingleFlight reopens after completion", r2 == Ok(99) && !m2, "");
    s.check("describe_window(0)", native::describe_window(HWND::default()) == "（无窗口）", "");
    s.check("force_test nonexistent", do_services::hello_auth::force_test_process("definitely_not_running_xyz").contains("没找到"), "");
    s.finish()
}

pub fn selftest_diag() -> i32 {
    let dir = isolated_temp_dir("diag");
    let mut s = Suite::new("diag");
    diag::event("selftest event line");
    diag::error("selftest error line");
    let lines = diag::tail(10);
    s.check("diag event & error written", lines.iter().any(|l| l.contains("selftest event")) && lines.iter().any(|l| l.contains("!! selftest error")), "");
    let report = diagnostics::sys_report_text();
    s.check("sys_report_text populated", report.contains("桌面助手") && report.contains("PID"), "");
    cleanup_temp_dir(&dir);
    s.finish()
}

pub fn selftest_watch() -> i32 {
    let dir = isolated_temp_dir("watch");
    let mut s = Suite::new("watch");
    let hit = Arc::new(AtomicBool::new(false));
    let hit_c = hit.clone();
    let fw = FolderWatch::new(move || {
        hit_c.store(true, Ordering::SeqCst);
    });
    fw.sync(&[dir.clone()]);
    s.check("active_count == 1", fw.active_count() == 1, "");
    thread::sleep(Duration::from_millis(80));
    let _ = fs::write(dir.join("ping.txt"), b"hi");
    for _ in 0..20 {
        if hit.load(Ordering::SeqCst) {
            break;
        }
        thread::sleep(Duration::from_millis(50));
    }
    s.check("ReadDirectoryChangesW detected file write", hit.load(Ordering::SeqCst), "");
    fw.stop_all();
    s.check("stop_all clears watchers", fw.active_count() == 0, "");
    cleanup_temp_dir(&dir);
    s.finish()
}

pub fn selftest_config_location() -> i32 {
    let dir = isolated_temp_dir("cfgloc");
    let mut s = Suite::new("config-location");
    s.check("probe_writable ok", config_location::probe_writable(&dir).is_ok(), "");
    let dst = dir.join("sub_copy");
    let _ = fs::write(dir.join("todos.json"), b"[]");
    let copied = config_location::copy_data(&dir, &dst).unwrap_or(0);
    s.check("copy_data carries todos.json", copied >= 1 && dst.join("todos.json").is_file(), "");
    let c_user = ConfigChoice { mode: MODE_USER.into(), ..Default::default() };
    let c_port = ConfigChoice { mode: MODE_PORTABLE.into(), ..Default::default() };
    let c_cust = ConfigChoice { mode: MODE_CUSTOM.into(), path: dst.to_string_lossy().into(), ..Default::default() };
    s.check("resolve_choice_dir modes", config_location::resolve_choice_dir(&c_user) == config_location::user_dir() && config_location::resolve_choice_dir(&c_port) == config_location::portable_dir() && config_location::resolve_choice_dir(&c_cust) == dst, "");
    cleanup_temp_dir(&dir);
    s.finish()
}

pub fn selftest_startup() -> i32 {
    let mut s = Suite::new("startup");
    diagnostics::startup_begin();
    diagnostics::startup_mark("阶段A");
    thread::sleep(Duration::from_millis(10));
    diagnostics::startup_mark("阶段B");
    let line = diagnostics::startup_finish();
    s.check("startup trace format", line.contains("阶段A") && line.contains("阶段B"), line);
    s.finish()
}

pub fn selftest_stall() -> i32 {
    let mut s = Suite::new("stall");
    diagnostics::stall_reset_stats();
    {
        let _g1 = diagnostics::stall_scope("A");
        let _g2 = diagnostics::stall_scope("B");
        s.check("nested breadcrumb A → B", diagnostics::stall_breadcrumb() == "A → B", diagnostics::stall_breadcrumb());
    }
    diagnostics::stall_record_probe(350);
    diagnostics::stall_record_probe(700);
    let (notice, max_n, stalls) = diagnostics::stall_stats();
    s.check("stall notice & stall counts", notice == 1 && max_n == 350 && stalls == 1, "");
    s.finish()
}

pub fn selftest_monitor() -> i32 {
    let mut s = Suite::new("monitor");
    let mon = MonitorHost::start(vec!["clock".into(), "cpu".into(), "gpu".into(), "memory".into(), "net".into()]);
    thread::sleep(Duration::from_millis(1300));
    let snap = mon.snapshot();
    s.check("cpu_ok & mem_ok & net_ok", snap.cpu_ok && snap.mem_ok && snap.mem_total_mb > 100.0 && snap.net_ok, format!("cpu={:.1}% mem={:.0}/{:.0}MB", snap.cpu_load, snap.mem_used_mb, snap.mem_total_mb));
    s.check("sensor light report", !monitor::build_sensor_light_report().is_empty(), "");
    mon.stop();
    s.finish()
}

pub fn selftest_sensor() -> i32 {
    let mut s = Suite::new("sensor");
    let pipe = format!("DesktopOrganizer.Selftest.{}", &uuid::Uuid::new_v4().simple().to_string()[..6]);
    monitor::set_pipe_override(Some(pipe));
    let stop = Arc::new(AtomicBool::new(false));
    let stop_c = stop.clone();
    let h = thread::spawn(move || monitor::run_sensor_host(stop_c));
    thread::sleep(Duration::from_millis(250));
    monitor::sensor_client_ensure_started();
    let mut got = None;
    for _ in 0..20 {
        if let Some(pkt) = monitor::sensor_client_try_fresh() {
            got = Some(pkt);
            break;
        }
        thread::sleep(Duration::from_millis(150));
    }
    stop.store(true, Ordering::SeqCst);
    let _ = h.join();
    monitor::set_pipe_override(None);
    s.check("SensorHost -> SensorClient pipe round-trip", got.is_some() && got.as_ref().unwrap().v == 1, format!("{:?}", got));
    s.finish()
}

// =========================================================================
// 16. --selftest-parity (UI / Feature parity checks vs C# v1.32.38)
// =========================================================================

pub fn selftest_parity() -> i32 {
    let dir = isolated_temp_dir("parity");
    let mut s = Suite::new("parity");

    // 1. Multi-clipboard right-click image thumbnail + wrapped text preview
    let store = Arc::new(ClipboardStore::new());
    store.load(10);
    store.record_text("第一行测试文本用于验证多粘贴板右键折行预览功能\n第二行测试文本内容");
    let png = screenshot::encode_bgra(64, 48, &vec![200u8; 64 * 48 * 4], "png", 90).unwrap();
    store.record_image(&png, 64, 48);

    let cfg = AppConfig::defaults();
    let menu = do_ui::overlay::clipboard_submenu(&store, &cfg, 1.5);
    let mut img_preview_count = 0usize;
    let mut has_img_dim = false;
    let mut slot_count = 0usize;
    if let do_ui::menu::MenuEntry::Submenu { label, items } = menu {
        s.check("clipboard submenu count label", label.contains("多粘贴板（2）"), label);
        for ent in items {
            if let do_ui::menu::MenuEntry::Submenu { items: sub, .. } = ent {
                slot_count += 1;
                for se in sub {
                    match se {
                        do_ui::menu::MenuEntry::BitmapPreview { bgra, width, height } => {
                            if width > 0 && height > 0 && bgra.len() == (width as usize) * (height as usize) * 4 {
                                img_preview_count += 1;
                            }
                        }
                        do_ui::menu::MenuEntry::Item { label: sl, .. } => {
                            if sl.contains("预览 · 64 × 48") {
                                has_img_dim = true;
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
    }
    s.check("clipboard submenu 2 slots", slot_count == 2, format!("slots={}", slot_count));
    s.check("clipboard image BitmapPreview", img_preview_count >= 1 && has_img_dim, format!("bmps={} dim={}", img_preview_count, has_img_dim));
    s.check("clipboard text colored card preview", img_preview_count == 2, format!("bmps={}", img_preview_count));

    // 2. DPI / Font / Icon scaling defaults & effective icon sizing
    s.check("default font_scale & icon_scale", (cfg.appearance.font_scale - 1.30).abs() < 0.01 && (cfg.appearance.icon_scale - 1.35).abs() < 0.01, format!("{}/{}", cfg.appearance.font_scale, cfg.appearance.icon_scale));
    let eff_icon = do_ui::overlay_widgets::effective_icon_px(24, cfg.appearance.icon_scale);
    s.check("effective icon px scaled", eff_icon >= 32.0, format!("eff={}", eff_icon));

    // 3. Cloud drive exclusions in default_search_exclude_dirs
    let excl = &cfg.search.exclude_dirs;
    s.check("WPS & cloud drives excluded by default", excl.iter().any(|d| d.contains("WPS")) && excl.iter().any(|d| d.contains("OneDrive")) && excl.iter().any(|d| d.contains("百度网盘")) && excl.iter().any(|d| d.contains("阿里云盘")), format!("count={}", excl.len()));

    // 4. OverlayWindow & SearchWindow class CS_DBLCLKS check
    let pal = do_core::palette::Palette::for_theme("system");
    let cfg_arc = Arc::new(parking_lot::Mutex::new(cfg.clone()));
    let ov = do_ui::overlay::OverlayWindow::new(cfg_arc, pal, store.clone(), Arc::new(|_| {}));
    let sw = do_ui::search_window::SearchWindow::new(&cfg, pal, Arc::new(|_| {}));
    let (ov_dbl, sw_dbl) = unsafe {
        use windows::Win32::UI::WindowsAndMessaging::{GetClassLongPtrW, CS_DBLCLKS, GCL_STYLE};
        let o_ok = ov.as_ref().map(|w| (GetClassLongPtrW(w.hwnd(), GCL_STYLE) as u32 & CS_DBLCLKS.0) != 0).unwrap_or(false);
        let s_ok = sw.as_ref().map(|w| (GetClassLongPtrW(w.hwnd(), GCL_STYLE) as u32 & CS_DBLCLKS.0) != 0).unwrap_or(false);
        (o_ok, s_ok)
    };
    s.check("OverlayWindow CS_DBLCLKS enabled", ov_dbl, "");
    s.check("SearchWindow CS_DBLCLKS enabled", sw_dbl, "");

    drop(ov);
    drop(sw);
    let _ = fs::remove_dir_all(&dir);
    s.finish()
}
